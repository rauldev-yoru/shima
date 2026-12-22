//! LRCLIB (https://lrclib.net/docs), portable: the requests one lookup makes and what their
//! answers mean, over a [`Fetch`] (WinHTTP on Windows, a fake in tests). At most
//! [`MAX_REQUESTS`] per track, one at a time: `/api/get` with title, artist, album and duration
//! (LRCLIB matches the duration within ±2 s); on 404 one `/api/v2/search` (no lyrics in it) and
//! `/api/get/{id}` of the one candidate that clearly wins ([`matching::pick`]). Only
//! `syncedLyrics` count: plain lyrics are never shown as synced. Requests go [`SPACING`] apart, as
//! LRCLIB asks; 429/503 wait the `Retry-After` they ask for (plus jitter) instead.

use super::matching::{self, Candidate, Pick, Query, capped};
use serde::Deserialize;
use shima_plugin::Stop;
use std::time::Duration;

pub const HOST: &str = "lrclib.net";
pub const MAX_REQUESTS: usize = 3;
/// A `Retry-After` longer than this ends the lookup (tried again on the track's next play).
pub const MAX_RETRY_AFTER_S: u64 = 60;
/// The response bodies we read: a record with lyrics is a few KiB, a search page of 20 smaller.
pub const MAX_BODY: usize = 512 * 1024;
/// Between one request and the next (LRCLIB's docs ask for 200-500 ms).
pub const SPACING: Duration = Duration::from_millis(250);

/// One HTTP answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub retry_after_s: Option<u64>,
    pub body: Vec<u8>,
}

/// HTTPS GETs to [`HOST`]; `Err` = no answer (offline, DNS, TLS, timeout).
pub trait Fetch: Send {
    fn get(&mut self, path_and_query: &str) -> Result<Reply, String>;

    /// The run's stop: an answer still being read is dropped once it is set.
    fn stop_with(&mut self, _stop: Stop) {}
}

/// What a lookup found.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Found {
        id: u64,
        lrc: String,
    },
    /// LRCLIB has no synced lyrics we can trust for it (cached for a while).
    NotFound,
    /// Two different songs score alike (cached like `NotFound`).
    Ambiguous,
    /// No usable answer now (offline, throttled, server error): nothing cached. A `Retry-After`
    /// not waited out holds every lookup back that long.
    Unavailable {
        retry_after_s: Option<u64>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    id: u64,
    #[serde(default)]
    track_name: String,
    #[serde(default)]
    artist_name: String,
    #[serde(default)]
    duration: f64,
    #[serde(default)]
    instrumental: bool,
    #[serde(default)]
    synced_lyrics: Option<String>,
    #[serde(default)]
    has_synced_lyrics: bool,
}

impl Record {
    fn candidate(&self) -> Candidate {
        let synced = self.has_synced_lyrics || self.synced_lyrics.as_deref().is_some_and(|s| !s.trim().is_empty());
        Candidate { id: self.id, track: capped(&self.track_name), artist: capped(&self.artist_name), duration_s: self.duration, instrumental: self.instrumental, synced }
    }
}

/// Percent-encoding of a query value (UTF-8, unreserved characters kept).
fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

/// `/api/get` with the track's signature.
pub fn get_path(q: &Query) -> String {
    let album = if q.album.is_empty() { String::new() } else { format!("&album_name={}", enc(&q.album)) };
    format!("/api/get?track_name={}&artist_name={}{album}&duration={}", enc(&q.titles[0]), enc(&q.artists[0]), q.duration_s)
}

/// One request within the budget, [`SPACING`] after the previous one; 429/503 wait their
/// `Retry-After` (plus up to 30 % jitter) and count again. `wait` returns `false` when the lookup
/// must stop (the run ended, the user turned online lyrics off, a newer track).
struct Budget<'a> {
    fetch: &'a mut dyn Fetch,
    wait: &'a mut dyn FnMut(Duration) -> bool,
    left: usize,
    jitter: f64,
    /// The last `Retry-After` the lookup did not wait out.
    retry: Option<u64>,
    /// Whether the next request may go at once (the first, or one after a `Retry-After`).
    rested: bool,
}

impl Budget<'_> {
    fn get(&mut self, path: &str) -> Option<Reply> {
        while self.left > 0 {
            if !std::mem::replace(&mut self.rested, false) && !(self.wait)(SPACING) {
                return None;
            }
            self.left -= 1;
            let r = self.fetch.get(path).ok()?;
            if !matches!(r.status, 429 | 503) {
                return Some(r);
            }
            let after = r.retry_after_s.unwrap_or(1);
            self.retry = Some(after);
            if after > MAX_RETRY_AFTER_S || self.left == 0 || !(self.wait)(Duration::from_secs_f64(after as f64 * (1.0 + 0.3 * self.jitter))) {
                return None;
            }
            (self.retry, self.rested) = (None, true);
        }
        None
    }
}

/// Look `q` up. `pin`: the record the user kept for this track (tried first); `blocked`: ids the
/// user marked wrong; `jitter` in 0..1 spreads the Retry-After waits.
pub fn lookup(fetch: &mut dyn Fetch, q: &Query, pin: Option<u64>, blocked: &[u64], jitter: f64, wait: &mut dyn FnMut(Duration) -> bool) -> Outcome {
    let mut b = Budget { fetch, wait, left: MAX_REQUESTS, jitter, retry: None, rested: true };
    let outcome = ask(&mut b, q, pin, blocked);
    match outcome {
        Outcome::Unavailable { .. } => Outcome::Unavailable { retry_after_s: b.retry },
        o => o,
    }
}

fn ask(b: &mut Budget, q: &Query, pin: Option<u64>, blocked: &[u64]) -> Outcome {
    let unavailable = Outcome::Unavailable { retry_after_s: None };
    let found = |r: Record| Outcome::Found { id: r.id, lrc: r.synced_lyrics.unwrap_or_default() };
    let record = |reply: &Reply| serde_json::from_slice::<Record>(&reply.body).ok();
    if let Some(id) = pin.filter(|id| !blocked.contains(id)) {
        match b.get(&format!("/api/get/{id}")) {
            Some(r) if r.status == 200 => {
                if let Some(rec) = record(&r).filter(|x| x.candidate().synced && !x.instrumental) {
                    return found(rec);
                }
            }
            Some(r) if r.status == 404 => {}
            _ => return unavailable,
        }
    }
    match b.get(&get_path(q)) {
        Some(r) if r.status == 200 => match record(&r) {
            Some(rec) if !blocked.contains(&rec.id) && matching::score(q, &rec.candidate()).is_some_and(|s| s >= matching::MIN_SCORE) => return found(rec),
            Some(_) => {}
            None => return unavailable,
        },
        Some(r) if r.status == 404 => {}
        _ => return unavailable,
    }
    let search = format!("/api/v2/search?track_name={}&artist_name={}", enc(&q.titles[0]), enc(&q.artists[0]));
    let list: Vec<Record> = match b.get(&search) {
        Some(r) if r.status == 200 => match serde_json::from_slice(&r.body) {
            Ok(l) => l,
            Err(_) => return unavailable,
        },
        Some(r) if r.status == 404 => Vec::new(),
        _ => return unavailable,
    };
    let cands: Vec<Candidate> = list.iter().map(Record::candidate).collect();
    let id = match matching::pick(q, &cands, blocked) {
        Pick::One(id) => id,
        Pick::None => return Outcome::NotFound,
        Pick::Ambiguous => return Outcome::Ambiguous,
    };
    match b.get(&format!("/api/get/{id}")) {
        Some(r) if r.status == 200 => match record(&r) {
            Some(rec) if rec.candidate().synced && !rec.instrumental => found(rec),
            Some(_) => Outcome::NotFound,
            None => unavailable,
        },
        Some(r) if r.status == 404 => Outcome::NotFound,
        _ => unavailable,
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Scripted answers by path prefix, every request recorded.
    #[derive(Default)]
    pub struct FakeFetch {
        pub answers: VecDeque<(&'static str, Result<Reply, String>)>,
        pub asked: Vec<String>,
    }

    impl Fetch for FakeFetch {
        fn get(&mut self, path: &str) -> Result<Reply, String> {
            self.asked.push(path.to_owned());
            match self.answers.front() {
                Some((prefix, _)) if path.starts_with(prefix) => self.answers.pop_front().map_or(Err("none".into()), |a| a.1),
                _ => Err(format!("unexpected {path}")),
            }
        }
    }

    pub fn ok(json: &str) -> Result<Reply, String> {
        Ok(Reply { status: 200, retry_after_s: None, body: json.as_bytes().to_vec() })
    }

    pub fn status(code: u16, retry: Option<u64>) -> Result<Reply, String> {
        Ok(Reply { status: code, retry_after_s: retry, body: br#"{"statusCode":0}"#.to_vec() })
    }

    // Made-up track and lyrics.
    pub const LRC: &str = "[00:01.00]una línea inventada\n[00:03.00]otra línea";

    pub fn record(id: u64, artist: &str, secs: u32, synced: bool) -> String {
        let lyrics = if synced { format!("{LRC:?}") } else { "null".into() };
        format!(
            r#"{{"id":{id},"trackName":"Lucky Day","artistName":"{artist}","albumName":"","duration":{secs},"instrumental":false,"plainLyrics":"x","syncedLyrics":{lyrics}}}"#
        )
    }

    fn query() -> Query {
        matching::query("Velvet Comet - Lucky Day (Official Audio)", "Velvet Comet", "Some Album", 248_000).unwrap()
    }

    fn run(f: &mut FakeFetch, pin: Option<u64>, blocked: &[u64]) -> (Outcome, Vec<Duration>) {
        let mut waits = Vec::new();
        let o = lookup(f, &query(), pin, blocked, 0.0, &mut |d| {
            waits.push(d);
            true
        });
        (o, waits)
    }

    #[test]
    fn a_signature_hit_is_one_request_with_every_field() {
        let mut f = FakeFetch { answers: [("/api/get?", ok(&record(5, "Velvet Comet", 248, true)))].into(), ..FakeFetch::default() };
        assert_eq!(run(&mut f, None, &[]).0, Outcome::Found { id: 5, lrc: LRC.into() });
        assert_eq!(f.asked, ["/api/get?track_name=Lucky%20Day&artist_name=Velvet%20Comet&album_name=Some%20Album&duration=248"]);
    }

    #[test]
    fn a_miss_searches_once_and_fetches_the_one_clear_winner_within_three_requests() {
        let search = r#"[{"id":8,"trackName":"Lucky Day","artistName":"Velvet Comet","duration":247,"instrumental":false,"hasSyncedLyrics":true},
            {"id":9,"trackName":"Lucky Day (Live)","artistName":"Velvet Comet","duration":248,"instrumental":false,"hasSyncedLyrics":true}]"#;
        let mut f = FakeFetch {
            answers: [("/api/get?", status(404, None)), ("/api/v2/search?", ok(search)), ("/api/get/8", ok(&record(8, "Velvet Comet", 247, true)))].into(),
            ..FakeFetch::default()
        };
        assert_eq!(run(&mut f, None, &[]), (Outcome::Found { id: 8, lrc: LRC.into() }, vec![SPACING; 2]), "spaced as LRCLIB asks");
        assert_eq!(f.asked.len(), MAX_REQUESTS);
        // A stop (or the setting turned off) during the spacing: no second request.
        let mut f = FakeFetch { answers: [("/api/get?", status(404, None))].into(), ..FakeFetch::default() };
        assert_eq!(lookup(&mut f, &query(), None, &[], 0.0, &mut |_| false), Outcome::Unavailable { retry_after_s: None });
        assert_eq!(f.asked.len(), 1);
        // Plain lyrics only: never shown as synced.
        let mut f = FakeFetch { answers: [("/api/get?", ok(&record(5, "Velvet Comet", 248, false))), ("/api/v2/search?", ok("[]"))].into(), ..FakeFetch::default() };
        assert_eq!(run(&mut f, None, &[]).0, Outcome::NotFound);
    }

    #[test]
    fn retry_after_is_honoured_and_counts_and_offline_caches_nothing() {
        let mut f = FakeFetch { answers: [("/api/get?", status(429, Some(7))), ("/api/get?", ok(&record(5, "Velvet Comet", 248, true)))].into(), ..FakeFetch::default() };
        let (o, waits) = run(&mut f, None, &[]);
        assert_eq!((o, waits), (Outcome::Found { id: 5, lrc: LRC.into() }, vec![Duration::from_secs(7)]));
        let mut f = FakeFetch { answers: [("/api/get?", status(429, Some(3_600)))].into(), ..FakeFetch::default() };
        assert_eq!(run(&mut f, None, &[]), (Outcome::Unavailable { retry_after_s: Some(3_600) }, vec![]), "an hour: give up for now");
        let mut f = FakeFetch::default();
        assert_eq!(run(&mut f, None, &[]).0, Outcome::Unavailable { retry_after_s: None });
        assert_eq!(f.asked.len(), 1, "no answer: no second request");
        // WinHTTP follows no redirect: a 3xx is an answer we can't use, never another host.
        let mut f = FakeFetch { answers: [("/api/get?", status(301, None))].into(), ..FakeFetch::default() };
        assert_eq!(run(&mut f, None, &[]).0, Outcome::Unavailable { retry_after_s: None });
        assert_eq!(f.asked.len(), 1);
    }

    #[test]
    fn a_pinned_record_comes_first_and_a_blocked_one_never_counts() {
        let mut f = FakeFetch { answers: [("/api/get/42", ok(&record(42, "Velvet Comet", 248, true)))].into(), ..FakeFetch::default() };
        assert_eq!(run(&mut f, Some(42), &[]).0, Outcome::Found { id: 42, lrc: LRC.into() });
        let mut f = FakeFetch { answers: [("/api/get?", ok(&record(5, "Velvet Comet", 248, true))), ("/api/v2/search?", ok("[]"))].into(), ..FakeFetch::default() };
        assert_eq!(run(&mut f, None, &[5]).0, Outcome::NotFound);
    }
}
