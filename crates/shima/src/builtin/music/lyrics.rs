//! Synced lyrics for the music built-in: which lyrics go with the shown track and the thread that
//! finds them. Sources in order: a `.lrc` file in the user's folder, the cache, then (only with
//! the "Letras en línea" setting on) LRCLIB. The thread is the built-in's own
//! (`builtin-music-lyrics`): it sleeps on a condition variable until a track arrives, reads the
//! folder and the cache at once, waits [`DEBOUNCE`] before going online (skipping through tracks
//! sends nothing), makes one lookup at a time and ends with the run's `Stop`. The plugin's thread
//! keeps what is shown and the user's per-song choices ([`super::cache::Overrides`]). A new
//! track's first view waits up to [`WAIT_MS`] for the thread's first answer, which never needs the
//! network (it is local, cached, the offer, or "looking online"), so a track change is one view.

use super::cache::{Cache, Cached, Overrides};
use super::lrclib::{self, Fetch, Outcome};
use super::matching::{self, Query};
use super::model::Snap;
use shima_core::view::LyricLine;
use shima_plugin::{Stop, Value, Waker};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long a new track's first view waits for the thread's first answer: the window its art
/// may wait too ([`ART_WAIT_MS`](super::model::ART_WAIT_MS)).
pub const WAIT_MS: i64 = super::model::ART_WAIT_MS;
/// After a track change, the lookup waits this long for the user to stay on it.
pub const DEBOUNCE: Duration = Duration::from_millis(1_500);
/// The offset buttons' step and the most they add up to.
pub const STEP_MS: i32 = 500;
const MAX_OFFSET_MS: i32 = 30_000;
/// A local folder: files looked at, and the size of one `.lrc` read.
const MAX_FILES: usize = 10_000;
const MAX_LRC_BYTES: u64 = 256 * 1024;
/// The longest `Retry-After` honoured: a bigger one would keep online lyrics off until a restart.
const MAX_HOLD_S: u64 = 3_600;

/// The built-in's lyrics settings (manifest `music.json`).
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub online: bool,
    pub in_pill: bool,
    pub folder: Option<PathBuf>,
}

impl Settings {
    pub fn from(v: &Value) -> Settings {
        Settings {
            online: v["lyricsOnline"].as_bool().unwrap_or(false),
            in_pill: v["lyricsInPill"].as_bool().unwrap_or(true),
            folder: v["lyricsFolder"].as_str().map(str::trim).filter(|f| !f.is_empty()).map(PathBuf::from),
        }
    }
}

/// One track to find lyrics for.
#[derive(Clone, Debug)]
struct Job {
    /// The key answers and choices go under (see [`Track::key`]).
    key: String,
    /// Every key the cache may hold the track under ([`Query::keys`]).
    keys: Vec<String>,
    query: Query,
    folder: Option<PathBuf>,
    pin: Option<u64>,
    blocked: Vec<u64>,
}

/// What the thread found for a track.
#[derive(Clone, Debug, PartialEq)]
enum Found {
    Lines {
        lines: Vec<LyricLine>,
        id: Option<u64>,
    },
    Missing,
    /// Nothing local or cached, and online lyrics are off: the page offers to turn them on.
    Consent,
    /// Nothing local or cached: the lookup goes online (shows nothing until it answers).
    Looking,
    /// Asked, no answer yet.
    Pending,
}

#[derive(Default)]
struct Slot {
    job: Option<Job>,
    done: Option<(String, Found)>,
    /// Log lines for the plugin's thread (the lyrics thread has no host to log through).
    notes: Vec<String>,
    stop: bool,
}

type Shared = Arc<(Mutex<Slot>, Condvar)>;

fn lock(s: &Shared) -> std::sync::MutexGuard<'_, Slot> {
    s.0.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Wake the thread to end.
fn end(s: &Shared) {
    lock(s).stop = true;
    s.1.notify_all();
}

/// What woke the thread.
enum Wake {
    Job(Job),
    Stop,
    Timeout,
}

/// Wait for a job, the stop or `until`.
fn wait(s: &Shared, until: Option<Instant>) -> Wake {
    let mut g = lock(s);
    loop {
        if g.stop {
            return Wake::Stop;
        }
        if let Some(j) = g.job.take() {
            return Wake::Job(j);
        }
        let now = Instant::now();
        g = match until {
            Some(t) if now >= t => return Wake::Timeout,
            Some(t) => s.1.wait_timeout(g, t - now).unwrap_or_else(PoisonError::into_inner).0,
            None => s.1.wait(g).unwrap_or_else(PoisonError::into_inner),
        };
    }
}

/// The `.lrc` in `folder` named `<Artist> - <Title>.lrc` for `q`, parsed (`None` if none has
/// lines); `skipped` counts the files named so that are in no encoding we read.
fn local(folder: &Path, q: &Query, skipped: &mut usize) -> Option<Vec<LyricLine>> {
    let rd = std::fs::read_dir(folder).ok()?;
    rd.filter_map(|e| e.ok()).take(MAX_FILES).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lrc"))).find_map(|p| {
        let stem = p.file_stem()?.to_str()?;
        if !q.names_file(stem) {
            return None;
        }
        let Some(text) = read_lrc(&p)? else {
            *skipped += 1;
            return None;
        };
        let lines = super::lrc::parse(&text);
        (!lines.is_empty()).then_some(lines)
    })
}

/// A `.lrc`'s text (`None` when unreadable or over [`MAX_LRC_BYTES`], read through one handle
/// with the cap so a file growing meanwhile can't pass it): UTF-16 with its byte-order mark,
/// else UTF-8. `Some(None)` for any other encoding (ANSI, Shift-JIS): shown anyway it would be
/// replacement characters, worse than no lyrics.
fn read_lrc(p: &Path) -> Option<Option<String>> {
    let mut b = Vec::new();
    std::fs::File::open(p).ok()?.take(MAX_LRC_BYTES + 1).read_to_end(&mut b).ok()?;
    if b.len() as u64 > MAX_LRC_BYTES {
        return None;
    }
    let utf16 = |b: &[u8], be: bool| {
        let (pairs, odd) = b[2..].as_chunks::<2>();
        if !odd.is_empty() {
            return None;
        }
        let units: Vec<u16> = pairs.iter().map(|&c| if be { u16::from_be_bytes(c) } else { u16::from_le_bytes(c) }).collect();
        String::from_utf16(&units).ok()
    };
    let bom = b.get(..2).map(|x| [x[0], x[1]]);
    Some(match bom {
        Some([0xFF, 0xFE]) => utf16(&b, false),
        Some([0xFE, 0xFF]) => utf16(&b, true),
        _ => String::from_utf8(b).ok(),
    })
}

/// Fetches only while online lyrics stay on: a request in flight finishes, no other starts.
struct Gate<'a> {
    fetch: &'a mut dyn Fetch,
    online: &'a AtomicBool,
}

impl Fetch for Gate<'_> {
    fn get(&mut self, path: &str) -> Result<lrclib::Reply, String> {
        if !self.online.load(Ordering::Acquire) {
            return Err("online lyrics turned off".into());
        }
        self.fetch.get(path)
    }
}

/// The thread's loop: one job at a time, the newest wins.
fn work(shared: Shared, cache: Cache, mut fetch: Box<dyn Fetch>, online: Arc<AtomicBool>, wake: Box<dyn Fn() + Send>, now_ms: fn() -> i64) {
    let post = |key: &str, found: Found| {
        lock(&shared).done = Some((key.to_owned(), found));
        wake();
    };
    let note = |line: String| {
        lock(&shared).notes.push(line);
        wake();
    };
    // Each kind of note once per run: a count, never a path or a title.
    let (mut noted_skip, mut noted_hold) = (false, false);
    let mut not_before: Option<Instant> = None;
    let mut next = None;
    loop {
        let job = match next.take().map_or_else(|| wait(&shared, None), Wake::Job) {
            Wake::Job(j) => j,
            _ => return,
        };
        let mut skipped = 0;
        let in_folder = job.folder.as_deref().and_then(|f| local(f, &job.query, &mut skipped));
        if skipped > 0 && !std::mem::replace(&mut noted_skip, true) {
            note(format!("{skipped} .lrc file(s) skipped: neither UTF-8 nor UTF-16 with a byte-order mark"));
        }
        if let Some(lines) = in_folder {
            post(&job.key, Found::Lines { lines, id: None });
            continue;
        }
        let cached: Vec<(&String, Cached)> = job.keys.iter().filter_map(|k| cache.read(k, now_ms()).map(|c| (k, c))).collect();
        let hit = cached.iter().find_map(|(k, c)| match c {
            Cached::Found { id, lrc } if !job.blocked.contains(id) => Some((*k, *id, lrc)),
            _ => None,
        });
        if let Some((key, id, lrc)) = hit {
            let lines = super::lrc::parse(lrc);
            // Lyrics with no timed line (a record whose `syncedLyrics` is empty or unreadable)
            // are none: kept as a negative, which expires, instead of an empty page for good.
            let found = if lines.is_empty() {
                cache.write(key, None, now_ms());
                Found::Missing
            } else {
                Found::Lines { lines, id: Some(id) }
            };
            post(&job.key, found);
            continue;
        }
        if !cached.is_empty() {
            post(&job.key, Found::Missing);
            continue;
        }
        if !online.load(Ordering::Acquire) {
            post(&job.key, Found::Consent);
            continue;
        }
        // Ends the first view's wait now rather than at WAIT_MS: the network can't make it.
        post(&job.key, Found::Looking);
        // Online: only once the user stays on the track, and past any Retry-After.
        let until = (Instant::now() + DEBOUNCE).max(not_before.unwrap_or_else(Instant::now));
        match wait(&shared, Some(until)) {
            Wake::Job(j) => {
                next = Some(j);
                continue;
            }
            Wake::Stop => return,
            Wake::Timeout => {}
        }
        let mut newer = None;
        let jitter = f64::from(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos() % 1000)) / 1000.0;
        let outcome = lrclib::lookup(&mut Gate { fetch: fetch.as_mut(), online: &online }, &job.query, job.pin, &job.blocked, jitter, &mut |d| match wait(
            &shared,
            Some(Instant::now() + d),
        ) {
            Wake::Timeout => online.load(Ordering::Acquire),
            Wake::Job(j) => {
                newer = Some(j);
                false
            }
            Wake::Stop => false,
        });
        let found = match outcome {
            Outcome::Found { id, lrc } => match super::lrc::parse(&lrc) {
                lines if lines.is_empty() => {
                    cache.write(&job.key, None, now_ms());
                    Found::Missing
                }
                lines => {
                    cache.write(&job.key, Some((id, &lrc)), now_ms());
                    Found::Lines { lines, id: Some(id) }
                }
            },
            Outcome::NotFound | Outcome::Ambiguous => {
                cache.write(&job.key, None, now_ms());
                Found::Missing
            }
            Outcome::Unavailable { retry_after_s } => {
                if retry_after_s.is_some_and(|s| s > MAX_HOLD_S) && !std::mem::replace(&mut noted_hold, true) {
                    note(format!("LRCLIB asked to wait over {MAX_HOLD_S} s: holding lookups back {MAX_HOLD_S} s"));
                }
                not_before = retry_after_s.map(|s| Instant::now() + Duration::from_secs(s.min(MAX_HOLD_S)));
                if online.load(Ordering::Acquire) { Found::Missing } else { Found::Consent }
            }
        };
        post(&job.key, found);
        next = newer;
    }
}

/// What the view shows of the shown track's lyrics.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Show<'a> {
    None,
    Lines {
        lines: &'a [LyricLine],
        offset_ms: i32,
        pill: bool,
        track: u64,
    },
    /// The one-click opt-in to online lyrics.
    Offer {
        track: u64,
    },
}

/// The lyrics of the shown track, kept on the plugin's thread.
struct Track {
    /// The key of the user's choices and of the thread's answers: the first of `keys` a choice
    /// was saved under, else the track's own.
    key: String,
    keys: Vec<String>,
    query: Query,
    /// Bumped per track: the page's commands carry it, so a click acts on the song it showed.
    n: u64,
    state: Found,
    /// Until when (monotonic ms) the first view waits for the first answer.
    until: i64,
}

/// A command of the lyrics' controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Turn online lyrics on (the host stores the setting).
    Enable,
    /// What is shown changed.
    Changed,
}

pub struct Lyrics {
    shared: Shared,
    online: Arc<AtomicBool>,
    pub settings: Settings,
    overrides: Overrides,
    track: Option<Track>,
    n: u64,
}

impl Lyrics {
    pub fn new(settings: Settings, overrides: Overrides) -> Lyrics {
        let online = Arc::new(AtomicBool::new(settings.online));
        Lyrics { shared: Shared::default(), online, settings, overrides, track: None, n: 0 }
    }

    /// Start the thread (once per run); it ends with `stop`. An error means no lyrics this run.
    pub fn start(&self, cache: Cache, mut fetch: Box<dyn Fetch>, waker: Waker, stop: &Stop, now_ms: fn() -> i64) -> std::io::Result<()> {
        let shared = self.shared.clone();
        stop.on_set(move || end(&shared));
        fetch.stop_with(stop.clone());
        self.spawn(cache, fetch, Box::new(move || waker.wake()), now_ms)
    }

    fn spawn(&self, cache: Cache, fetch: Box<dyn Fetch>, wake: Box<dyn Fn() + Send>, now_ms: fn() -> i64) -> std::io::Result<()> {
        let (shared, online) = (self.shared.clone(), self.online.clone());
        std::thread::Builder::new().name("builtin-music-lyrics".into()).spawn(move || work(shared, cache, fetch, online, wake, now_ms)).map(drop)
    }

    fn submit(&mut self) {
        let Some(t) = self.track.as_mut() else { return };
        let song = self.overrides.song(&t.key);
        if song.hidden {
            t.state = Found::Missing;
            return;
        }
        let job = Job { key: t.key.clone(), keys: t.keys.clone(), query: t.query.clone(), folder: self.settings.folder.clone(), pin: song.pin, blocked: song.blocked };
        lock(&self.shared).job = Some(job);
        self.shared.1.notify_all();
    }

    /// Follow the shown track (`None`: nothing shown) at `mono_ms`; `true` when what is shown changed.
    pub fn follow(&mut self, snap: Option<&Snap>, mono_ms: i64) -> bool {
        let q = snap.and_then(|s| matching::query(&s.title, &s.artist, &s.album, s.duration_ms));
        let keys = q.as_ref().map(Query::keys);
        // The same song read with its length in the neighbouring 2 s step is the same track.
        let same = match (&keys, &self.track) {
            (Some(k), Some(t)) => k.contains(&t.key),
            (None, None) => true,
            _ => false,
        };
        if same {
            return false;
        }
        let shown = !matches!(self.show(), Show::None);
        self.n += 1;
        let (n, overrides) = (self.n, &self.overrides);
        self.track = q.zip(keys).map(|(query, keys)| Track { key: overrides.key_of(&keys), keys, query, n, state: Found::Pending, until: mono_ms + WAIT_MS });
        self.submit();
        shown
    }

    /// Take the thread's answer: `None` when there is none for the shown track, else whether it
    /// changed what is shown ("looking online" after "asked" shows nothing either way).
    pub fn take_done(&mut self) -> Option<bool> {
        let (key, found) = lock(&self.shared).done.take()?;
        // An answer already on its way when the user marked the song's lyrics wrong.
        if self.overrides.song(&key).hidden {
            return None;
        }
        let t = self.track.as_mut().filter(|t| t.key == key)?;
        let online = self.settings.online;
        let visible = |f: &Found| matches!(f, Found::Lines { .. }) || (*f == Found::Consent && !online);
        let before = std::mem::replace(&mut t.state, found);
        Some(before != t.state && (visible(&before) || visible(&t.state)))
    }

    /// Whether the shown track's first view still waits for the thread at `mono_ms`.
    pub fn holds(&self, mono_ms: i64) -> bool {
        self.due().is_some_and(|t| mono_ms < t)
    }

    /// When the first view stops waiting (monotonic ms), while it does.
    pub fn due(&self) -> Option<i64> {
        self.track.as_ref().filter(|t| t.state == Found::Pending).map(|t| t.until)
    }

    /// What the thread asked to log since the last call.
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut lock(&self.shared).notes)
    }

    /// New settings; `true` when what is shown may change (looked up again if needed).
    pub fn set(&mut self, s: Settings) -> bool {
        if s == self.settings {
            return false;
        }
        // A new folder may hold this track's file; online lyrics just turned on may find it.
        let folder = s.folder != self.settings.folder;
        let online = s.online && !self.settings.online;
        self.online.store(s.online, Ordering::Release);
        self.settings = s;
        if folder || (online && self.track.as_ref().is_some_and(|t| !matches!(t.state, Found::Lines { .. }))) {
            self.submit();
        }
        true
    }

    /// The lyrics' controls (`lyrics.<verb>.<track>`); `None` when `id` is not one of them or
    /// names a track no longer shown.
    pub fn action(&mut self, id: &str, now_ms: i64) -> Option<Act> {
        let (verb, n) = id.strip_prefix("lyrics.")?.split_once('.')?;
        let t = self.track.as_mut().filter(|t| n.parse() == Ok(t.n))?;
        let (key, id) = (
            t.key.clone(),
            match t.state {
                Found::Lines { id, .. } => id,
                _ => None,
            },
        );
        match verb {
            "enable" => return Some(Act::Enable),
            "earlier" | "later" => {
                let step = if verb == "earlier" { STEP_MS } else { -STEP_MS };
                self.overrides.change(&key, now_ms, |s| {
                    s.offset_ms = (s.offset_ms + step).clamp(-MAX_OFFSET_MS, MAX_OFFSET_MS);
                    s.pin = id.or(s.pin);
                });
            }
            "wrong" => {
                self.overrides.change(&key, now_ms, |s| {
                    s.hidden = true;
                    s.blocked.extend(id.filter(|id| !s.blocked.contains(id)));
                });
                // A lookup still waiting for the thread would show them again.
                let mut slot = lock(&self.shared);
                if slot.job.as_ref().is_some_and(|j| j.key == key) {
                    slot.job = None;
                }
                t.state = Found::Missing;
            }
            _ => return None,
        }
        Some(Act::Changed)
    }

    pub fn show(&self) -> Show<'_> {
        let Some(t) = &self.track else { return Show::None };
        match &t.state {
            Found::Lines { lines, .. } => Show::Lines { lines, offset_ms: self.overrides.song(&t.key).offset_ms, pill: self.settings.in_pill, track: t.n },
            Found::Consent if !self.settings.online => Show::Offer { track: t.n },
            _ => Show::None,
        }
    }
}

/// `lyrics.<verb>.<track>`: the command id of a lyrics control.
pub fn command(verb: &str, track: u64) -> String {
    format!("lyrics.{verb}.{track}")
}

#[cfg(test)]
mod tests {
    use super::super::lrclib::tests::{FakeFetch, ok, record};
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// A fake fetch shared with the test, counting requests.
    #[derive(Clone, Default)]
    struct Counted(Arc<Mutex<FakeFetch>>, Arc<AtomicUsize>);

    impl Fetch for Counted {
        fn get(&mut self, path: &str) -> Result<lrclib::Reply, String> {
            self.1.fetch_add(1, Ordering::AcqRel);
            self.0.lock().unwrap().get(path)
        }
    }

    // Made-up songs.
    fn snap(title: &str, artist: &str) -> Snap {
        Snap { title: title.into(), artist: artist.into(), duration_ms: 248_000, ..Snap::default() }
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("shima-lyrics-worker-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn now() -> i64 {
        1_800_000_000_000
    }

    /// The thread's next answer for the shown track other than "looking online", within 10 s.
    fn answered(l: &mut Lyrics) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if l.take_done().is_some() && l.track.as_ref().is_some_and(|t| t.state != Found::Looking) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn nothing_leaves_the_pc_while_online_lyrics_are_off_a_local_file_wins_and_a_second_play_is_a_cache_hit() {
        let dir = tmp("privacy");
        let fetch = Counted::default();
        let mut l = Lyrics::new(Settings { online: false, in_pill: true, folder: None }, Overrides::load(None));
        l.spawn(Cache::new(dir.join("cache"), 1 << 20), Box::new(fetch.clone()), Box::new(|| {}), now).unwrap();
        l.follow(Some(&snap("Lucky Day", "Velvet Comet")), 0);
        assert!(answered(&mut l));
        assert!(matches!(l.show(), Show::Offer { .. }), "the page offers it");
        assert_eq!(fetch.1.load(Ordering::Acquire), 0, "no request with the setting off");
        // Turned on (the offer's click goes through the host's settings): one lookup.
        fetch.0.lock().unwrap().answers.push_back(("/api/get?", ok(&record(5, "Velvet Comet", 248, true))));
        assert!(l.set(Settings { online: true, in_pill: true, folder: None }));
        assert!(answered(&mut l));
        assert!(matches!(l.show(), Show::Lines { lines, .. } if lines.len() == 2));
        assert_eq!(fetch.1.load(Ordering::Acquire), 1);
        // Another track and back: the cache answers, no request.
        l.follow(Some(&snap("Otra", "Nadie")), 0);
        l.follow(Some(&snap("Lucky Day", "Velvet Comet")), 0);
        assert!(answered(&mut l));
        assert!(matches!(l.show(), Show::Lines { .. }));
        assert_eq!(fetch.1.load(Ordering::Acquire), 1, "a cache hit");
        // A local file named after the track wins over the cache and the network.
        let folder = dir.join("lrc");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("velvet comet - Lucky Day.lrc"), "[00:01.00]línea local inventada").unwrap();
        l.set(Settings { online: true, in_pill: true, folder: Some(folder) });
        assert!(answered(&mut l));
        assert!(matches!(l.show(), Show::Lines { lines, .. } if lines[0].text == "línea local inventada"));
        assert_eq!(fetch.1.load(Ordering::Acquire), 1);
        end(&l.shared);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_new_tracks_first_view_waits_for_the_first_answer_at_most_wait_ms() {
        // No thread: the answers are the test's.
        let mut l = Lyrics::new(Settings { online: true, in_pill: true, folder: None }, Overrides::load(None));
        let answer = |l: &mut Lyrics, found: Found| {
            let key = l.track.as_ref().unwrap().key.clone();
            lock(&l.shared).done = Some((key, found));
            l.take_done()
        };
        l.follow(Some(&snap("Lucky Day", "Velvet Comet")), 1_000);
        assert_eq!(l.due(), Some(1_000 + WAIT_MS));
        assert!(l.holds(1_149) && l.show() == Show::None);
        // A cache or folder hit 150 ms later: shown, and the wait is over.
        let lines = vec![LyricLine { t_ms: 1_000, text: "x".into() }];
        assert_eq!(answer(&mut l, Found::Lines { lines, id: None }), Some(true));
        assert!(!l.holds(1_150) && l.due().is_none());
        // Going online ends the wait at once and shows nothing new; the network's answer shows later.
        l.follow(Some(&snap("Rain", "Kumo")), 2_000);
        assert_eq!(answer(&mut l, Found::Looking), Some(false));
        assert!(!l.holds(2_001));
        assert_eq!(answer(&mut l, Found::Missing), Some(false), "nothing found: still nothing to show");
        // An answer that never comes in time: the view goes out at WAIT_MS.
        l.follow(Some(&snap("Glass", "Hoshizora")), 3_000);
        assert!(l.holds(3_000 + WAIT_MS - 1) && !l.holds(3_000 + WAIT_MS));
        // A hidden song decides at once.
        l.overrides.change(&l.track.as_ref().unwrap().key.clone(), 0, |s| s.hidden = true);
        l.follow(Some(&snap("Otra", "Nadie")), 4_000);
        l.follow(Some(&snap("Glass", "Hoshizora")), 4_000);
        assert!(l.due().is_none());
    }

    #[test]
    fn the_offset_and_wrong_lyrics_are_kept_per_song_and_a_stale_click_does_nothing() {
        let dir = tmp("choices");
        let path = dir.join("lyrics.json");
        let mut l = Lyrics::new(Settings { online: true, in_pill: true, folder: None }, Overrides::load(Some(path.clone())));
        l.follow(Some(&snap("Lucky Day", "Velvet Comet")), 0);
        let key = l.track.as_ref().unwrap().key.clone();
        lock(&l.shared).done = Some((key.clone(), Found::Lines { lines: vec![LyricLine { t_ms: 1_000, text: "x".into() }], id: Some(5) }));
        assert_eq!(l.take_done(), Some(true));
        let Show::Lines { track, .. } = l.show() else { panic!() };
        assert_eq!(l.action(&command("earlier", track), 1), Some(Act::Changed));
        assert_eq!(l.action(&command("later", track + 1), 2), None, "a click meant for another track");
        assert!(matches!(l.show(), Show::Lines { offset_ms: 500, .. }));
        assert_eq!(l.action(&command("wrong", track), 3), Some(Act::Changed));
        assert_eq!(l.show(), Show::None);
        // The lookup still queued for the song is dropped, an answer already on its way ignored.
        assert!(lock(&l.shared).job.is_none());
        lock(&l.shared).done = Some((key.clone(), Found::Lines { lines: vec![LyricLine { t_ms: 1_000, text: "x".into() }], id: Some(6) }));
        assert!(l.take_done().is_none() && l.show() == Show::None);
        // Played again (or after a restart): hidden without a lookup, the record blocked for that song only.
        let mut again = Lyrics::new(l.settings.clone(), Overrides::load(Some(path)));
        again.follow(Some(&snap("Lucky Day", "Velvet Comet")), 0);
        assert!(lock(&again.shared).job.is_none() && again.show() == Show::None);
        let song = again.overrides.song(&key);
        assert_eq!((song.offset_ms, song.pin, song.blocked), (500, Some(5), vec![5]));
        again.follow(Some(&snap("Otra", "Velvet Comet")), 0);
        assert!(lock(&again.shared).job.as_ref().is_some_and(|j| j.blocked.is_empty()), "another song may use record 5");
        assert_eq!(again.action(&command("bogus", 1), 4), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn snap_ms(title: &str, artist: &str, duration_ms: i64) -> Snap {
        Snap { duration_ms, ..snap(title, artist) }
    }

    #[test]
    fn a_length_read_in_the_neighbouring_2_s_step_is_the_same_song() {
        let dir = tmp("step");
        let cache = Cache::new(dir.join("cache"), 1 << 20);
        let path = dir.join("lyrics.json");
        let (early, late) = (snap_ms("Lucky Day", "Velvet Comet", 249_400), snap_ms("Lucky Day", "Velvet Comet", 249_600));
        let key = |s: &Snap| matching::query(&s.title, &s.artist, &s.album, s.duration_ms).unwrap().key();
        assert_ne!(key(&early), key(&late));
        // Cached under one step, found from the other.
        cache.write(&key(&early), Some((5, "[00:01.00]inventada")), now());
        let mut l = Lyrics::new(Settings { online: false, in_pill: true, folder: None }, Overrides::load(Some(path.clone())));
        l.spawn(Cache::new(dir.join("cache"), 1 << 20), Box::new(Counted::default()), Box::new(|| {}), now).unwrap();
        l.follow(Some(&late), 0);
        assert!(answered(&mut l));
        let Show::Lines { track, .. } = l.show() else { panic!("{:?}", l.show()) };
        assert!(!l.follow(Some(&early), 0), "the same track, nothing looked up again");
        // The offset saved on one reading applies to the other.
        l.action(&command("earlier", track), 1);
        let mut again = Lyrics::new(l.settings.clone(), Overrides::load(Some(path)));
        again.spawn(cache, Box::new(Counted::default()), Box::new(|| {}), now).unwrap();
        again.follow(Some(&early), 0);
        assert!(answered(&mut again));
        assert!(matches!(again.show(), Show::Lines { offset_ms: 500, .. }));
        // And "wrong" too.
        let Show::Lines { track, .. } = again.show() else { panic!() };
        again.action(&command("wrong", track), 2);
        let mut third = Lyrics::new(again.settings.clone(), Overrides::load(Some(dir.join("lyrics.json"))));
        third.follow(Some(&late), 0);
        assert!(lock(&third.shared).job.is_none() && third.show() == Show::None);
        end(&l.shared);
        end(&again.shared);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn lyrics_without_a_timed_line_count_as_none_and_are_cached_so() {
        let dir = tmp("empty");
        let cache = Cache::new(dir.join("cache"), 1 << 20);
        let lucky = snap("Lucky Day", "Velvet Comet");
        let lucky_key = matching::query(&lucky.title, &lucky.artist, "", lucky.duration_ms).unwrap().key();
        cache.write(&lucky_key, Some((5, "plain text, no stamps")), now());
        let fetch = Counted::default();
        let unreadable = r#"{"id":6,"trackName":"Rain","artistName":"Kumo","duration":248,"instrumental":false,"hasSyncedLyrics":true,"syncedLyrics":"[aa:bb]x"}"#;
        fetch.0.lock().unwrap().answers.push_back(("/api/get?", ok(unreadable)));
        let mut l = Lyrics::new(Settings { online: true, in_pill: true, folder: None }, Overrides::load(None));
        l.spawn(Cache::new(dir.join("cache"), 1 << 20), Box::new(fetch.clone()), Box::new(|| {}), now).unwrap();
        // From the cache: no page of "…" for good, a negative that expires instead.
        l.follow(Some(&lucky), 0);
        assert!(answered(&mut l));
        assert_eq!((l.show(), cache.read(&lucky_key, now())), (Show::None, Some(Cached::Missing)));
        // From LRCLIB: the same, and the next play asks nothing.
        l.follow(Some(&snap("Rain", "Kumo")), 0);
        assert!(answered(&mut l));
        assert_eq!((l.show(), fetch.1.load(Ordering::Acquire)), (Show::None, 1));
        l.follow(Some(&lucky), 0);
        l.follow(Some(&snap("Rain", "Kumo")), 0);
        assert!(answered(&mut l));
        assert_eq!(fetch.1.load(Ordering::Acquire), 1, "cached as none");
        end(&l.shared);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_local_lrc_reads_as_utf_16_with_its_mark_and_any_other_encoding_is_skipped_and_counted() {
        let dir = tmp("encodings");
        let folder = dir.join("lrc");
        std::fs::create_dir_all(&folder).unwrap();
        let text = "[00:01.00]ほしの うた";
        let le: Vec<u8> = [0xFF, 0xFE].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let be: Vec<u8> = [0xFE, 0xFF].into_iter().chain(text.encode_utf16().flat_map(u16::to_be_bytes)).collect();
        std::fs::write(folder.join("Velvet Comet - Lucky Day.lrc"), le).unwrap();
        std::fs::write(folder.join("Kumo - Rain.lrc"), be).unwrap();
        // Shift-JIS "あ": not UTF-8.
        std::fs::write(folder.join("Hoshizora - Glass.lrc"), b"[00:01.00]\x82\xa0").unwrap();
        let mut l = Lyrics::new(Settings { online: false, in_pill: true, folder: Some(folder) }, Overrides::load(None));
        l.spawn(Cache::new(dir.join("cache"), 1 << 20), Box::new(Counted::default()), Box::new(|| {}), now).unwrap();
        for (title, artist) in [("Lucky Day", "Velvet Comet"), ("Rain", "Kumo")] {
            l.follow(Some(&snap(title, artist)), 0);
            assert!(answered(&mut l));
            assert!(matches!(l.show(), Show::Lines { lines, .. } if lines[0].text == "ほしの うた"), "{title}");
        }
        l.follow(Some(&snap("Glass", "Hoshizora")), 0);
        assert!(answered(&mut l));
        assert!(matches!(l.show(), Show::Offer { .. }), "never shown with replacement characters");
        assert_eq!(l.take_notes(), ["1 .lrc file(s) skipped: neither UTF-8 nor UTF-16 with a byte-order mark"]);
        l.follow(Some(&snap("Otra", "Nadie")), 0);
        l.follow(Some(&snap("Glass", "Hoshizora")), 0);
        assert!(answered(&mut l));
        assert!(l.take_notes().is_empty(), "logged once per run");
        end(&l.shared);
        let _ = std::fs::remove_dir_all(dir);
    }
}
