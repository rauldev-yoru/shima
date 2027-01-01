//! What the music built-in shows, portable and tested on Linux: which media session (the one that
//! started playing last, else Windows' current one, else the last active), where it is (Windows
//! reports a timeline snapshot, so the position is extrapolated), when the view must be published
//! again (track, state, controls or art changed, or a jump past the jitter window) and when a paused
//! track stops claiming the pill. A player changing tracks reports a brief Changing or pause first,
//! and browsers send a new track's art a moment after its title: [`Model::read`] holds such a
//! reading back for a bounded time ([`SETTLE_MS`], [`ART_WAIT_MS`]) so neither shows as a frame of
//! its own. Positions are wall ms (Windows anchors the timeline in UTC);
//! deadlines and "since when" are monotonic ms, so a clock step neither stretches nor ends them.
//!
//! `estimate_position`, `steady_position`, `pick_session`, `choose_art`, `app_name` and
//! `artist_and_album` are adapted from PixelPerch (MIT, © 2026 Rover1218,
//! `src/music/{timeline,panel,session}.rs`); see THIRD-PARTY-NOTICES.md.

use std::collections::HashMap;
use std::sync::Arc;

/// A transport control of the shown session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    Prev,
    Toggle,
    Next,
}

impl Cmd {
    const ALL: [(Cmd, &'static str); 3] = [(Cmd::Prev, "prev"), (Cmd::Toggle, "toggle"), (Cmd::Next, "next")];

    fn name(self) -> &'static str {
        Cmd::ALL.iter().find(|(c, _)| *c == self).map_or("", |(_, n)| n)
    }
}

/// Which buttons the session's app enables.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Controls {
    pub prev: bool,
    pub toggle: bool,
    pub next: bool,
}

/// One media session as the source read it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snap {
    /// The source's handle of the session object, stable while it lives (commands go to it).
    pub key: u64,
    /// The app's AppUserModelID.
    pub app: String,
    /// The name Windows registers for a packaged app (looked up once per session), see [`app_name`].
    pub registered_name: Option<String>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub controls: Controls,
    /// 1 when the app reports none.
    pub rate: f64,
    /// Timeline relative to its start; `duration_ms` 0 = no timeline (live streams).
    pub position_ms: i64,
    pub duration_ms: i64,
    /// When `position_ms` was true (Unix ms), see [`updated_ms`].
    pub updated_ms: i64,
    /// `data:image/jpeg;base64,...`, 96 px.
    pub art: Option<Arc<str>>,
    /// The source is still looking for this track's art (see [`ArtLook::pending`]).
    pub art_pending: bool,
}

/// One reading of every session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    pub sessions: Vec<Snap>,
    /// Windows' current session.
    pub current: Option<u64>,
}

/// 100 ns ticks between 1601-01-01 (WinRT `DateTime`) and 1970-01-01.
const EPOCH_1601_TICKS: i64 = 116_444_736_000_000_000;

/// `LastUpdatedTime` (WinRT ticks since 1601) as Unix ms; `now` when unset, before 1970 or in the
/// future (some apps leave it empty, and a clock step must not run the time ahead).
pub fn updated_ms(ticks_1601: i64, now_ms: i64) -> i64 {
    let ms = ticks_1601.saturating_sub(EPOCH_1601_TICKS) / 10_000;
    if ticks_1601 <= EPOCH_1601_TICKS || ms > now_ms { now_ms } else { ms }
}

/// Where playback is at `now_ms`: frozen unless playing, advancing by elapsed time × rate, never
/// before the reported position nor past the end.
pub fn estimate_position(s: &Snap, now_ms: i64) -> i64 {
    let mut pos = s.position_ms.max(0);
    if s.playing && s.rate.is_finite() && s.rate > 0.0 {
        pos = pos.saturating_add(((now_ms - s.updated_ms).max(0) as f64 * s.rate) as i64);
    }
    if s.duration_ms > 0 { pos.min(s.duration_ms) } else { pos }
}

/// How far back a late position report may pull the shown time before it counts as a seek.
pub const BACK_JITTER_MS: i64 = 1_500;

/// The position to show: while playing, a small step back (a report arriving late) keeps what is
/// shown; a real seek moves at once.
pub fn steady_position(shown: i64, estimate: i64, playing: bool) -> i64 {
    if playing && estimate < shown && shown - estimate <= BACK_JITTER_MS { shown } else { estimate }
}

/// A session as the picker sees it.
struct Candidate {
    key: u64,
    playing: bool,
    /// When it last started playing or changed track (monotonic ms).
    active_ms: i64,
}

/// Which session to show: a playing one (the most recently started), else Windows' current one,
/// else the most recently active.
fn pick_session(list: &[Candidate], current: Option<u64>) -> Option<usize> {
    list.iter()
        .enumerate()
        .max_by_key(|(_, s)| {
            let is_current = current == Some(s.key);
            (s.playing, !s.playing && is_current, s.active_ms, is_current)
        })
        .map(|(i, _)| i)
}

/// The art pipeline's cap on one encoded picture: with base64 it fits a view once with room to
/// spare; twice (pill and page) only when smaller (see `view`).
pub const MAX_ART_BYTES: usize = 12 * 1024;

/// Looks for art a player sends after the title: this many reads, [`ART_RETRY_MS`] apart.
pub const ART_RETRIES: u8 = 4;
pub const ART_RETRY_MS: i64 = 700;
/// Thumbnail reads per track on later property events (an app may swap a track's picture once);
/// past them a chatty app costs no more 2 MB reads and hashes.
pub const ART_EVENT_READS: u8 = 4;

/// Source pixels allowed when WIC must hold the whole picture to decode it (see
/// [`decodes_streaming`]). Measured on the PC at 4096²: a progressive JPEG raised the island's
/// private bytes by ~104 MB and a 16-bit interlaced PNG by ~49 MB for the decode (a baseline JPEG
/// +7 MB, a plain 16-bit PNG +1 MB); at this cap they stay near +15 MB.
pub const MAX_WHOLE_PX: u64 = 1536 * 1536;

/// Whether WIC decodes `b` without holding the whole picture: a baseline JPEG (decoded already
/// scaled down) or a non-interlaced PNG (row by row). Anything else, an unreadable header
/// included, gets [`MAX_WHOLE_PX`].
pub fn decodes_streaming(b: &[u8]) -> bool {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return b.get(12..16) == Some(b"IHDR") && b.get(28) == Some(&0);
    }
    if !b.starts_with(&[0xFF, 0xD8]) {
        return false;
    }
    // Markers up to the frame header: its type says baseline (C0/C1) or not.
    let mut i = 2;
    while let (Some(&0xFF), Some(&m)) = (b.get(i), b.get(i + 1)) {
        match m {
            0xFF => i += 1,
            0xC0 | 0xC1 => return true,
            0xC2 | 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF | 0xD9 | 0xDA => return false,
            0x01 | 0xD0..=0xD8 => i += 2,
            _ => match b.get(i + 2..i + 4) {
                Some(&[hi, lo]) => i += 2 + usize::from(u16::from_be_bytes([hi, lo])),
                _ => return false,
            },
        }
    }
    false
}

/// The picture to show once the thumbnail was `read` again: not the last track's (`before`) until
/// the last look (`settled`), and what is shown (`current`) stays when nothing was read.
pub fn choose_art<T: PartialEq>(read: Option<T>, current: Option<T>, before: Option<&T>, settled: bool) -> Option<T> {
    match read {
        None => current,
        Some(a) if !settled && before == Some(&a) => current,
        Some(a) => Some(a),
    }
}

/// Late art of one session: browsers send the title first and the thumbnail a moment later
/// without another event, and until then still report the last track's.
#[derive(Debug, Default)]
pub struct ArtLook<T> {
    pub shown: Option<T>,
    before: Option<T>,
    tries: u8,
    event_reads: u8,
    /// When to read again (monotonic ms).
    pub due: Option<i64>,
}

impl<T: PartialEq + Clone> ArtLook<T> {
    /// A new track: what was shown becomes the picture not to trust yet.
    pub fn new_track(&mut self, now_ms: i64) {
        self.before = self.shown.take().or(self.before.take());
        self.tries = 0;
        self.event_reads = 0;
        self.due = Some(now_ms);
    }

    /// Whether a properties event of the same track reads the thumbnail: always while a look is
    /// due, then at most [`ART_EVENT_READS`] times.
    pub fn wants_read(&mut self) -> bool {
        if self.due.is_some() {
            return true;
        }
        let more = self.event_reads < ART_EVENT_READS;
        self.event_reads += u8::from(more);
        more
    }

    /// The properties could not be read: still a look, so a failing session is neither read
    /// again at once nor more than [`ART_RETRIES`] times.
    pub fn missed(&mut self, now_ms: i64) {
        if self.due.is_some() {
            self.read(None, now_ms);
        }
    }

    /// No picture for this track yet, and more looks to come.
    pub fn pending(&self) -> bool {
        self.shown.is_none() && self.due.is_some()
    }

    /// The thumbnail was read (`None` = none or unreadable); schedules the next look.
    pub fn read(&mut self, read: Option<T>, now_ms: i64) {
        let settled = self.tries >= ART_RETRIES;
        self.shown = choose_art(read, self.shown.take(), self.before.as_ref(), settled);
        self.tries = self.tries.saturating_add(1);
        self.due = (self.tries <= ART_RETRIES).then_some(now_ms + ART_RETRY_MS);
    }
}

/// A friendly name for an AppUserModelID: the name Windows registers for a packaged app, else a
/// known player or browser, else the exe's stem as it is (`player-rs.exe` → `player-rs`). No other
/// process is ever opened to name it.
pub fn app_name(app: &str, registered: Option<&str>) -> String {
    if let Some(name) = registered.map(str::trim).filter(|n| !n.is_empty()) {
        return name.to_owned();
    }
    if let Some(name) = known_app(app) {
        return name.to_owned();
    }
    let last = app.rsplit(['!', '\\', '/']).next().unwrap_or(app);
    let stem = if last.to_ascii_lowercase().ends_with(".exe") { &last[..last.len() - 4] } else { last };
    stem.to_owned()
}

/// The label of a known player or browser behind an AppUserModelID.
fn known_app(app: &str) -> Option<&'static str> {
    let lower = app.to_ascii_lowercase();
    // First match wins: WebView2 (`msedgewebview2.exe`) hosts some other app and must not read as
    // Edge; which app is unknowable without opening its process, so it gets a neutral label.
    const KNOWN: [(&str, &str); 12] = [
        ("msedgewebview2", "WebView2"),
        ("spotify", "Spotify"),
        ("chrome", "Chrome"),
        ("msedge", "Edge"),
        ("opera", "Opera"),
        ("brave", "Brave"),
        ("vivaldi", "Vivaldi"),
        ("308046b0af4a39cb", "Firefox"),
        ("firefox", "Firefox"),
        ("zunemusic", "Media Player"),
        ("applemusic", "Apple Music"),
        ("youtube", "YouTube"),
    ];
    KNOWN.iter().find(|(k, _)| lower.contains(k)).map(|(_, name)| *name)
}

/// What kind of app an AppUserModelID is, for diagnostics: a known player or browser, else only
/// `packaged` or `exe` (never the app's own name).
pub fn app_class(app: &str) -> &'static str {
    known_app(app).unwrap_or(if app.contains('!') { "packaged" } else { "exe" })
}

/// Apple Music for Windows puts "Artist — Album" in the artist and leaves the album empty; only
/// spaced em or en dashes split, so "AC-DC" stays whole.
pub fn artist_and_album(app: &str, artist: &str, album: &str) -> (String, String) {
    let whole = (artist.to_owned(), album.to_owned());
    if !album.is_empty() || !app.to_ascii_lowercase().contains("applemusic") {
        return whole;
    }
    [" \u{2014} ", " \u{2013} "]
        .iter()
        .find_map(|sep| artist.split_once(sep))
        .map(|(a, b)| (a.trim().to_owned(), b.trim().to_owned()))
        .filter(|(a, _)| !a.is_empty())
        .unwrap_or(whole)
}

/// The artist as shown: YouTube's auto-generated "<Artist> - Topic" channels lose the suffix;
/// everything else is shown as the app sent it (titles too, M5).
pub fn clean_artist(artist: &str) -> &str {
    artist.strip_suffix(" - Topic").unwrap_or(artist).trim()
}

/// What a session was last time: to tell when it started playing or changed track.
struct Seen {
    playing: bool,
    track: (String, String, String),
    /// Monotonic ms.
    active_ms: i64,
    /// When this run saw it stop playing (monotonic ms); `None` while playing or when it was
    /// already paused at its first reading (a pause from before this run claims nothing).
    paused_ms: Option<i64>,
}

fn track(s: &Snap) -> (String, String, String) {
    (s.title.clone(), s.artist.clone(), s.album.clone())
}

/// The session on screen and what was published about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub snap: Snap,
    /// Bumped whenever another session is shown: command ids carry it, so a click meant for the
    /// previous session never reaches the new one.
    pub epoch: u64,
    /// The position published and when (Unix ms).
    pub pos_ms: i64,
    pub at_ms: i64,
    /// Since when the shown track is not playing (monotonic ms).
    pub paused_since: Option<i64>,
    /// The reported position of a pause that came without a new timeline: until the app reports
    /// another one, the page stays where the host was showing it.
    pub stale_anchor: Option<i64>,
}

impl Shown {
    /// The position the host is showing now (it extrapolates what was published).
    pub fn expected(&self, now_ms: i64) -> i64 {
        let s = Snap { position_ms: self.pos_ms, updated_ms: self.at_ms, ..self.snap.clone() };
        estimate_position(&s, now_ms)
    }
}

/// How long the last playing view stays while the shown session is not playing (or changes track
/// while not playing): a player changing tracks reports Changing or a brief pause in between, which
/// would flash the paused pill. A pause still there after it is published; its hold counts from
/// when it started.
pub const SETTLE_MS: i64 = 1_000;
/// How long a new track's first view waits for art the source is still looking for, so the art
/// doesn't cost a second publish.
pub const ART_WAIT_MS: i64 = 300;

/// The built-in's state between readings.
pub struct Model {
    hold_ms: i64,
    seen: HashMap<u64, Seen>,
    /// What the published view shows.
    pub shown: Option<Shown>,
    epoch: u64,
    /// Whether the last published view claims the pill.
    claimed: bool,
    /// The latest reading held back, and until when (monotonic ms) the pause or the art may wait.
    /// The wall ms it was read at goes with it: a pause without a new timeline froze then.
    settling: Option<(Reading, i64)>,
    pause_until: Option<i64>,
    art_until: Option<i64>,
}

impl Model {
    /// `hold_ms`: how long a paused track keeps the pill (M3: 5 min).
    pub fn new(hold_ms: i64) -> Model {
        Model { hold_ms, seen: HashMap::new(), shown: None, epoch: 0, claimed: false, settling: None, pause_until: None, art_until: None }
    }

    /// Take a reading at `now_ms` (wall) / `mono_ms` (monotonic); `true` = publish the view again.
    /// A reading that must wait (see [`SETTLE_MS`], [`ART_WAIT_MS`]) is published by
    /// [`Model::tick`] at [`Model::due`] unless a later reading replaces it.
    pub fn read(&mut self, r: &Reading, now_ms: i64, mono_ms: i64) -> bool {
        let mut seen = HashMap::with_capacity(r.sessions.len());
        for s in &r.sessions {
            let old = self.seen.remove(&s.key);
            let active_ms = match &old {
                Some(o) if !s.playing || (o.playing && o.track == track(s)) => o.active_ms,
                _ => mono_ms,
            };
            let paused_ms = match &old {
                _ if s.playing => None,
                Some(o) if o.playing => Some(mono_ms),
                Some(o) => o.paused_ms,
                None => None,
            };
            seen.insert(s.key, Seen { playing: s.playing, track: track(s), active_ms, paused_ms });
        }
        self.seen = seen;
        self.show(r, now_ms, now_ms, mono_ms)
    }

    /// The view for `r`, read at `read_ms` (its sessions already seen): published now, or held back.
    fn show(&mut self, r: &Reading, read_ms: i64, now_ms: i64, mono_ms: i64) -> bool {
        self.settling = None;
        let list: Vec<Candidate> = r.sessions.iter().map(|s| Candidate { key: s.key, playing: s.playing, active_ms: self.seen[&s.key].active_ms }).collect();
        let Some(i) = pick_session(&list, r.current) else {
            (self.pause_until, self.art_until) = (None, None);
            return self.shown.take().is_some() | self.claim(mono_ms);
        };
        let snap = r.sessions[i].clone();
        if self.wait(&snap, mono_ms).is_some_and(|until| mono_ms < until) {
            self.settling = Some((r.clone(), read_ms));
            return false;
        }
        (self.pause_until, self.art_until) = (None, None);
        let same = self.shown.as_ref().filter(|s| s.snap.key == snap.key);
        // Not every app reports a timeline when it pauses: the one it has is from while it played.
        let stale_anchor = same.and_then(|o| match () {
            _ if snap.playing => None,
            _ if o.snap.playing => (snap.position_ms == o.snap.position_ms).then_some(snap.position_ms),
            _ => o.stale_anchor.filter(|&a| a == snap.position_ms),
        });
        let estimate = match (same, stale_anchor) {
            (Some(o), Some(_)) => o.expected(read_ms),
            _ => estimate_position(&snap, now_ms),
        };
        let changed = match same {
            None => {
                self.epoch += 1;
                crate::diag::bump(&crate::diag::MUSIC_EPOCHS);
                true
            }
            Some(old) => {
                let o = &old.snap;
                let moved = (estimate - old.expected(now_ms)).abs() > BACK_JITTER_MS;
                moved
                    || (&o.app, &o.title, &o.artist, &o.album, o.playing, o.controls, &o.art)
                        != (&snap.app, &snap.title, &snap.artist, &snap.album, snap.playing, snap.controls, &snap.art)
                    || o.duration_ms != snap.duration_ms
                    || o.rate != snap.rate
            }
        };
        // A pause this run didn't see happen is already past the hold.
        let paused_since = (!snap.playing).then(|| self.seen[&snap.key].paused_ms.unwrap_or(mono_ms.saturating_sub(self.hold_ms)));
        let (pos_ms, at_ms) = match same {
            Some(old) if !changed => (old.pos_ms, old.at_ms),
            Some(old) => (steady_position(old.expected(now_ms), estimate, snap.playing), now_ms),
            None => (estimate, now_ms),
        };
        self.shown = Some(Shown { snap, epoch: self.epoch, pos_ms, at_ms, paused_since, stale_anchor });
        changed | self.claim(mono_ms)
    }

    /// Until when `snap` waits before it is published (monotonic ms): a pause (or a track change
    /// while not playing) after the published view, or a new playing track whose art is on its way.
    /// Each deadline is set once and kept while the reason lasts, so waiting stays bounded.
    fn wait(&mut self, snap: &Snap, mono_ms: i64) -> Option<i64> {
        let shown = self.shown.as_ref().map(|s| &s.snap);
        let new_track = shown.is_none_or(|o| o.key != snap.key || track(o) != track(snap));
        let pausing = !snap.playing && shown.is_some_and(|o| o.playing || new_track);
        self.pause_until = pausing.then(|| self.pause_until.unwrap_or(mono_ms + SETTLE_MS));
        let art_due = snap.playing && new_track && snap.art.is_none() && snap.art_pending;
        self.art_until = art_due.then(|| self.art_until.unwrap_or(mono_ms + ART_WAIT_MS));
        self.pause_until.or(self.art_until)
    }

    /// Whether the shown track claims the pill at `mono_ms` (playing, or paused for less than the hold).
    pub fn claims(&self, mono_ms: i64) -> bool {
        self.shown.as_ref().is_some_and(|s| s.paused_since.is_none_or(|t| mono_ms - t < self.hold_ms))
    }

    /// Updates the published claim; `true` when it changed.
    fn claim(&mut self, mono_ms: i64) -> bool {
        let c = self.claims(mono_ms);
        std::mem::replace(&mut self.claimed, c) != c
    }

    /// Called at [`Model::due`]: `true` = publish (a held-back reading's wait or the hold ran out).
    pub fn tick(&mut self, now_ms: i64, mono_ms: i64) -> bool {
        if self.pause_until.or(self.art_until).is_some_and(|t| t <= mono_ms)
            && let Some((r, read_ms)) = self.settling.take()
        {
            return self.show(&r, read_ms, now_ms, mono_ms);
        }
        self.claim(mono_ms)
    }

    /// The next deadline (monotonic ms): a held-back reading's, or when a paused track's claim runs out.
    pub fn due(&self) -> Option<i64> {
        let settle = self.settling.as_ref().and(self.pause_until.or(self.art_until));
        let hold = self.shown.as_ref().and_then(|s| s.paused_since).filter(|_| self.claimed).map(|t| t + self.hold_ms);
        settle.into_iter().chain(hold).min()
    }

    /// The control a `command` id asks for, on the session the clicked view showed.
    pub fn command(&self, id: &str) -> Option<(u64, Cmd)> {
        let (name, epoch) = id.split_once('.')?;
        let cmd = Cmd::ALL.iter().find(|(_, n)| *n == name)?.0;
        let s = self.shown.as_ref().filter(|s| epoch.parse() == Ok(s.epoch))?;
        let c = s.snap.controls;
        let enabled = match cmd {
            Cmd::Prev => c.prev,
            Cmd::Toggle => c.toggle,
            Cmd::Next => c.next,
        };
        enabled.then_some((s.snap.key, cmd))
    }
}

/// The `command` id of `cmd` for the session shown as generation `epoch`.
pub fn command_id(cmd: Cmd, epoch: u64) -> String {
    format!("{}.{epoch}", cmd.name())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn snap(key: u64, playing: bool) -> Snap {
        Snap { key, app: format!("app{key}"), title: format!("t{key}"), playing, rate: 1.0, duration_ms: 200_000, ..Snap::default() }
    }

    fn reading(sessions: Vec<Snap>, current: Option<u64>) -> Reading {
        Reading { sessions, current }
    }

    #[test]
    fn position_extrapolates_from_the_snapshot_at_its_rate_frozen_when_paused_and_clamped() {
        let s = Snap { playing: true, position_ms: 30_000, duration_ms: 200_000, updated_ms: 1_000, rate: 1.0, ..Snap::default() };
        assert_eq!(estimate_position(&s, 11_000), 40_000);
        assert_eq!(estimate_position(&Snap { rate: 1.5, ..s.clone() }, 11_000), 45_000);
        assert_eq!(estimate_position(&Snap { playing: false, ..s.clone() }, 61_000), 30_000);
        assert_eq!(estimate_position(&s, 900_000), 200_000, "never past the end");
        assert_eq!(estimate_position(&s, 500), 30_000, "a clock before the snapshot doesn't go back");
        for rate in [f64::NAN, f64::INFINITY, -1.0, 0.0] {
            assert_eq!(estimate_position(&Snap { rate, ..s.clone() }, 11_000), 30_000);
        }
    }

    #[test]
    fn last_updated_time_converts_from_1601_and_falls_back_to_now() {
        let now = 1_800_000_000_000;
        let ticks = |unix_ms: i64| unix_ms * 10_000 + EPOCH_1601_TICKS;
        assert_eq!(updated_ms(ticks(now - 61_000), now), now - 61_000);
        assert_eq!(updated_ms(0, now), now, "unset");
        assert_eq!(updated_ms(ticks(now + 5_000), now), now, "future");
    }

    #[test]
    fn late_corrections_never_tick_back_but_a_seek_moves_at_once() {
        assert_eq!(steady_position(69_100, 68_800, true), 69_100);
        assert_eq!(steady_position(69_100, 69_400, true), 69_400);
        assert_eq!(steady_position(69_100, 69_100 - BACK_JITTER_MS - 1, true), 69_100 - BACK_JITTER_MS - 1);
        assert_eq!(steady_position(69_100, 68_800, false), 68_800);
    }

    #[test]
    fn the_playing_session_that_started_last_wins_then_windows_current_then_the_last_active() {
        // A real PC (F3 probe): Edge playing (Windows' current), a music app, Chrome and a
        // WebView2 paused.
        let edge = Snap { app: "MSEdge".into(), ..snap(1, true) };
        let paused = [
            Snap { app: "player-rs.exe".into(), ..snap(2, false) },
            Snap { app: "Chrome".into(), ..snap(3, false) },
            Snap { app: "msedgewebview2.exe".into(), ..snap(4, false) },
        ];
        let mut m = Model::new(300_000);
        let all = |e: Snap| reading([vec![e], paused.to_vec()].concat(), Some(1));
        m.read(&all(edge.clone()), 0, 0);
        assert_eq!(m.shown.as_ref().map(|s| s.snap.key), Some(1));
        // The app starts playing later: it started last, so it wins although Edge is current.
        let mut player = paused.to_vec();
        player[0].playing = true;
        m.read(&reading([vec![edge.clone()], player].concat(), Some(1)), 1_000, 1_000);
        assert_eq!(m.shown.as_ref().map(|s| s.snap.key), Some(2));
        // Nothing plays: Windows' current one; without one, the last active.
        m.read(&reading(vec![Snap { playing: false, ..edge }, paused[0].clone(), paused[1].clone()], Some(3)), 2_000, 2_000);
        m.tick(3_000, 3_000);
        assert_eq!(m.shown.as_ref().map(|s| s.snap.key), Some(3));
        m.read(&reading(vec![snap(1, false), snap(2, false)], None), 3_000, 3_000);
        m.tick(4_000, 4_000);
        assert_eq!(m.shown.as_ref().map(|s| s.snap.key), Some(2), "the player was active last");
    }

    #[test]
    fn steady_playback_and_re_anchoring_publish_nothing_but_a_seek_or_a_change_does() {
        let mut m = Model::new(300_000);
        let at = |pos: i64, t: i64| Snap { position_ms: pos, updated_ms: t, ..snap(1, true) };
        let mut updates = usize::from(m.read(&reading(vec![at(0, 0)], None), 0, 0));
        // A player re-anchors every 5 s (late by up to 1 s) for a minute.
        for t in (5_000..=60_000).step_by(5_000) {
            updates += usize::from(m.read(&reading(vec![at(t - 1_000, t)], None), t + 200, t + 200));
        }
        assert_eq!(updates, 1, "only the first reading");
        assert!(m.read(&reading(vec![at(10_000, 61_000)], None), 61_000, 61_000), "seek back 51 s");
        assert!(m.read(&reading(vec![Snap { title: "other".into(), ..at(0, 62_000) }], None), 62_000, 62_000));
        // Burst of the same reading (Chrome sends metadata, state, timeline and art together).
        let same = reading(vec![Snap { title: "other".into(), ..at(0, 62_000) }], None);
        assert!((0..4).all(|i| !m.read(&same, 62_100 + i, 62_100 + i)));
    }

    #[test]
    fn a_pause_without_a_new_timeline_stays_where_the_host_was_until_the_app_reports_one() {
        let mut m = Model::new(300_000);
        let at = |pos: i64, t: i64, playing: bool| Snap { position_ms: pos, updated_ms: t, ..snap(1, playing) };
        m.read(&reading(vec![at(10_000, 0, true)], None), 0, 0);
        // Paused 60 s later; the app's timeline is still the one from 0:10.
        assert!(!m.read(&reading(vec![at(10_000, 0, false)], None), 60_000, 60_000));
        assert!(m.tick(60_000 + SETTLE_MS, 60_000 + SETTLE_MS));
        assert_eq!(m.shown.as_ref().map(|s| s.pos_ms), Some(70_000), "not back to the 0:10 anchor, nor on past the pause");
        assert!(!m.read(&reading(vec![at(10_000, 0, false)], None), 90_000, 90_000));
        assert_eq!(m.shown.as_ref().map(|s| s.expected(90_000)), Some(70_000), "frozen while paused");
        // The app reports a new timeline (a seek while paused): that wins.
        m.read(&reading(vec![at(30_000, 92_000, false)], None), 95_000, 95_000);
        assert_eq!(m.shown.as_ref().map(|s| (s.pos_ms, s.stale_anchor)), Some((30_000, None)));
    }

    #[test]
    fn a_paused_track_keeps_the_pill_for_the_hold_then_claims_nothing() {
        let mut m = Model::new(300_000);
        assert!(m.read(&reading(vec![snap(1, true)], None), 0, 0));
        assert!(m.claims(0) && m.due().is_none());
        // The wall clock steps back an hour: the hold runs on the monotonic one.
        assert!(!m.read(&reading(vec![snap(1, false)], None), 10_000 - 3_600_000, 10_000), "held back for SETTLE_MS");
        assert!(m.tick(0, 10_000 + SETTLE_MS));
        assert_eq!(m.due(), Some(310_000));
        assert!(!m.tick(0, 309_999));
        assert!(m.tick(0, 310_000) && !m.claims(310_000) && m.due().is_none());
        assert!(m.read(&reading(vec![snap(1, true)], None), 400_000, 400_000), "playing again claims it");
    }

    #[test]
    fn a_pause_this_run_did_not_see_claims_no_pill() {
        // First reading of the run (start, restart, re-enable): already paused.
        let mut m = Model::new(300_000);
        m.read(&reading(vec![snap(1, false)], None), 0, 0);
        assert!(m.shown.is_some() && !m.claims(0) && m.due().is_none());
        assert!(super::super::view(m.shown.as_ref(), 0, m.claims(0), true, super::super::lyrics::Show::None).pill.is_none());
        // A switch to a session that was paused all along: no pill either.
        let mut m = Model::new(300_000);
        m.read(&reading(vec![snap(1, true), snap(2, false)], Some(2)), 0, 0);
        m.read(&reading(vec![snap(2, false)], Some(2)), 1_000, 1_000);
        m.tick(2_000, 2_000);
        assert_eq!(m.shown.as_ref().map(|s| s.snap.key), Some(2));
        assert!(!m.claims(2_000));
    }

    #[test]
    fn a_track_change_through_changing_publishes_only_the_new_track_playing() {
        let mut m = Model::new(300_000);
        let a = Snap { art: Some("a".into()), ..snap(1, true) };
        assert!(m.read(&reading(vec![a.clone()], None), 0, 0));
        // YouTube: Changing (not playing) with the new title and no art yet, then B plays 400 ms later.
        let changing = Snap { title: "B".into(), playing: false, art_pending: true, ..a.clone() };
        let b = Snap { title: "B".into(), art: Some("b".into()), ..a.clone() };
        let t = 10_000;
        let mut published = Vec::new();
        for (snap, at) in [(changing.clone(), t), (changing, t + 100), (b.clone(), t + 400), (b, t + 450)] {
            if m.read(&reading(vec![snap], None), at, at) {
                published.push(m.shown.clone().unwrap());
            }
            assert!(m.due().is_none_or(|d| d <= t + SETTLE_MS), "bounded wait");
            assert!(m.shown.as_ref().is_some_and(|s| s.snap.playing), "never a paused view");
        }
        assert!(!m.tick(t + SETTLE_MS, t + SETTLE_MS), "nothing left to publish");
        assert_eq!(published.len(), 1);
        assert_eq!((published[0].snap.title.as_str(), published[0].snap.playing, published[0].snap.art.as_deref()), ("B", true, Some("b")));
    }

    #[test]
    fn a_pause_that_stays_is_published_after_the_settle_time_and_holds_from_when_it_started() {
        let mut m = Model::new(300_000);
        m.read(&reading(vec![snap(1, true)], None), 0, 0);
        let t = 20_000;
        assert!(!m.read(&reading(vec![snap(1, false)], None), t, t));
        assert_eq!(m.due(), Some(t + SETTLE_MS));
        assert!(!m.tick(t + SETTLE_MS - 1, t + SETTLE_MS - 1) && m.shown.as_ref().is_some_and(|s| s.snap.playing));
        assert!(m.tick(t + SETTLE_MS, t + SETTLE_MS));
        let s = m.shown.as_ref().unwrap();
        assert_eq!((s.snap.playing, s.paused_since), (false, Some(t)));
        assert!(m.claims(t + SETTLE_MS) && m.due() == Some(t + 300_000), "the hold counts from the pause, not +SETTLE_MS");
    }

    #[test]
    fn a_new_tracks_first_view_waits_briefly_for_its_art() {
        let mut m = Model::new(300_000);
        m.read(&reading(vec![Snap { art: Some("a".into()), ..snap(1, true) }], None), 0, 0);
        let pending = Snap { title: "B".into(), art_pending: true, ..snap(1, true) };
        assert!(!m.read(&reading(vec![pending.clone()], None), 1_000, 1_000));
        assert_eq!(m.due(), Some(1_000 + ART_WAIT_MS));
        // The art arrives 200 ms later: one publish, with it.
        assert!(m.read(&reading(vec![Snap { art: Some("b".into()), art_pending: false, ..pending.clone() }], None), 1_200, 1_200));
        assert_eq!(m.shown.as_ref().and_then(|s| s.snap.art.as_deref()), Some("b"));
        assert!(!m.tick(1_300, 1_300) && m.due().is_none());
        // Art that doesn't come in time: the new title goes out with the glyph at the deadline.
        let c = Snap { title: "C".into(), ..pending };
        assert!(!m.read(&reading(vec![c.clone()], None), 2_000, 2_000));
        assert!(!m.read(&reading(vec![c], None), 2_200, 2_200), "the deadline stays where it was");
        assert!(m.tick(2_000 + ART_WAIT_MS, 2_000 + ART_WAIT_MS));
        assert_eq!(m.shown.as_ref().map(|s| (s.snap.title.as_str(), s.snap.art.is_none())), Some(("C", true)));
    }

    #[test]
    fn commands_reach_only_the_session_the_clicked_view_showed_and_its_enabled_buttons() {
        let mut m = Model::new(300_000);
        let c = Controls { prev: false, toggle: true, next: true };
        m.read(&reading(vec![Snap { controls: c, ..snap(7, true) }], None), 0, 0);
        let epoch = m.shown.as_ref().unwrap().epoch;
        assert_eq!(m.command(&command_id(Cmd::Next, epoch)), Some((7, Cmd::Next)));
        assert_eq!(m.command(&command_id(Cmd::Prev, epoch)), None, "disabled by the app");
        m.read(&reading(vec![snap(8, true)], None), 1_000, 1_000);
        assert_eq!(m.command(&command_id(Cmd::Next, epoch)), None, "a click on the previous session's view");
    }

    #[test]
    fn late_art_is_read_again_and_the_last_tracks_picture_is_not_taken_for_the_new_one() {
        let mut a: ArtLook<&str> = ArtLook::default();
        a.read(Some("old"), 0);
        a.new_track(1_000);
        a.read(Some("old"), 1_000);
        assert_eq!((a.shown, a.due), (None, Some(1_700)), "still the last track's picture");
        a.read(Some("new"), 1_700);
        assert_eq!(a.shown, Some("new"));
        for t in 0..3 {
            a.read(None, 2_400 + t * 700);
        }
        assert_eq!((a.shown, a.due), (Some("new"), None), "bounded: no more looks");
    }

    #[test]
    fn failed_property_reads_count_as_looks_and_events_read_the_thumbnail_a_bounded_number_of_times() {
        let mut a: ArtLook<&str> = ArtLook::default();
        a.new_track(0);
        let mut looks = 0;
        while a.due.is_some() {
            a.missed(looks * ART_RETRY_MS);
            looks += 1;
        }
        assert_eq!(looks, i64::from(ART_RETRIES) + 1, "a session failing at once is not read in a loop");
        a.missed(10_000);
        assert_eq!(a.due, None);
        // A chatty app, same track: a few event reads (a swapped picture), then none.
        assert_eq!((0..10).filter(|_| a.wants_read()).count(), usize::from(ART_EVENT_READS));
        a.new_track(20_000);
        assert!(a.wants_read(), "a new track looks again");
    }

    #[test]
    fn only_baseline_jpegs_and_plain_pngs_count_as_decoded_streaming() {
        let png = |interlace: u8| [&b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR"[..], &[0, 0, 16, 0, 0, 0, 16, 0, 16, 2, 0, 0, interlace]].concat();
        assert!(decodes_streaming(&png(0)));
        assert!(!decodes_streaming(&png(1)), "interlaced");
        // SOI, an APP0 segment, a fill byte, then the frame header.
        let jpeg = |sof: u8| [&[0xFF, 0xD8, 0xFF, 0xE0, 0, 4, b'J', b'F', 0xFF, 0xFF, sof, 0, 11][..], &[8; 9]].concat();
        assert!(decodes_streaming(&jpeg(0xC0)));
        assert!(!decodes_streaming(&jpeg(0xC2)), "progressive");
        assert!(!decodes_streaming(&jpeg(0xC2)[..10]), "cut before the frame header");
        assert!(!decodes_streaming(&[0xFF, 0xD8, 0x00, 0xFF, 0xC0]), "garbage where a marker goes");
        assert!(!decodes_streaming(b"GIF89a") && !decodes_streaming(b"BM"));
    }

    #[test]
    fn names_and_artists_are_shown_as_sent_except_topic_and_apple_musics_join() {
        assert_eq!(app_name("MSEdge", None), "Edge");
        assert_eq!(app_name("msedgewebview2.exe", None), "WebView2", "checked before msedge");
        assert_eq!(app_name("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", None), "Spotify");
        assert_eq!(app_name("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", Some("Spotify Premium")), "Spotify Premium");
        assert_eq!(app_name("Contoso.Player_8wekyb3d8bbwe!App", Some(" ")), "App", "an empty registered name falls back");
        assert_eq!(app_name("player-rs.exe", None), "player-rs");
        assert_eq!(app_name("C:\\Tools\\Player.EXE", None), "Player");
        assert_eq!(app_name("Shima.SmtcFixture", None), "Shima.SmtcFixture");
        // Diagnostics name only the kind of app.
        let classes = ["MSEdge", "Contoso.Player_8wekyb3d8bbwe!App", "player-rs.exe"].map(app_class);
        assert_eq!(classes, ["Edge", "packaged", "exe"]);
        assert_eq!(clean_artist("Artist - Topic"), "Artist");
        assert_eq!(clean_artist("Artist - Topical"), "Artist - Topical");
        let apple = "AppleInc.AppleMusicWin_nzyj5cx40ttqa!App";
        assert_eq!(artist_and_album(apple, "Kumo \u{2014} Sora", ""), ("Kumo".into(), "Sora".into()));
        assert_eq!(artist_and_album(apple, "AC-DC", ""), ("AC-DC".into(), String::new()));
        assert_eq!(artist_and_album("Spotify.exe", "Kumo \u{2014} Sora", ""), ("Kumo \u{2014} Sora".into(), String::new()));
    }
}
