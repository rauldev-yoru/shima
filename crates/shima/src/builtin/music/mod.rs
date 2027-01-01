//! Built-in `music`: the session Windows' media controls (SMTC) report, on the pill and its page.
//! A thread of its own ([`Source`]; on Windows `smtc`, an MTA thread woken only by SMTC events)
//! reads the sessions and hands each reading to the plugin's thread, which picks the session to
//! show, extrapolates its position and publishes a view only when what is shown changes
//! ([`model`]). The host advances the position on the page; the pill shows the art and the title
//! (and a pause glyph while paused) and never ticks. A pause shows only once it lasts
//! [`model::SETTLE_MS`] (a track change passes through Changing first), and a new track's first view
//! waits up to [`model::ART_WAIT_MS`] for its art, then up to [`lyrics::WAIT_MS`] for its lyrics'
//! first answer; all wait on this thread's own tick deadline, so a track change is one view.
//! Controls go to the shown session only. A track this run saw pause keeps the pill for
//! [`HOLD_MS`] from when it paused, then the view stops claiming it, so the clock comes back; one
//! already paused when the run first read it never claims it.
//!
//! Synced lyrics ([`lyrics`]) ride on the page's `now_playing` (`lyrics`): the host advances them
//! on the progress bar's clock and, with "Letras en la pastilla", shows the line being sung on the
//! pill. With online lyrics off and nothing local or cached, the page offers to turn them on.

#[cfg(windows)]
pub mod art;
pub mod cache;
#[cfg(windows)]
mod http;
pub mod lrc;
pub mod lrclib;
pub mod lyrics;
pub mod matching;
pub mod model;
#[cfg(windows)]
pub mod smtc;

use cache::{Cache, Overrides};
use lrclib::Fetch;
use lyrics::{Act, Settings, Show};
use model::{Cmd, Model, Reading, Shown, command_id};
use shima_core::time::{mono_ms, wall_ms};
use shima_core::validate::{MAX_LYRIC_LINES, MAX_LYRICS_BYTES, MAX_RATE, MAX_TEXT_BYTES, MAX_VIEW_BYTES, MIN_RATE};
use shima_core::view::*;
use shima_plugin::{Host, InitializeParams, Link, Plugin, Stop, Value, Waker};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

pub const ID: &str = "music";
/// M3: a paused track owns the pill this long.
pub const HOLD_MS: i64 = 5 * 60 * 1000;
/// Dev runs (`SHIMA_DEV=1`) may shorten the hold so a test sees it run out.
pub const HOLD_ENV: &str = "SHIMA_DEV_MUSIC_HOLD_MS";
/// Pill relevance while playing / paused within the hold: above plugins' usual 10 while playing.
const PLAYING_RELEVANCE: u8 = 40;
const PAUSED_RELEVANCE: u8 = 10;
/// The SDK adds `shima`/`rev`; the host refuses views over [`MAX_VIEW_BYTES`].
const VIEW_BUDGET: usize = MAX_VIEW_BYTES - 512;

/// The latest reading, for the plugin's thread.
pub type Inbox = Arc<Mutex<Option<Reading>>>;

/// Where readings come from.
pub trait Source: Send {
    /// Start reading on a thread of its own: each new reading goes into `inbox`, then
    /// `waker.wake()`; the thread ends once `stop` is set.
    fn start(&mut self, inbox: Inbox, waker: Waker, stop: Stop);
    /// Send `cmd` to the session `key` of a reading, without waiting.
    fn command(&mut self, key: u64, cmd: Cmd);
}

pub struct Music {
    source: Box<dyn Source>,
    inbox: Inbox,
    model: Model,
    es: bool,
    /// Wall ms (positions) and monotonic ms (the hold).
    now: fn() -> i64,
    mono: fn() -> i64,
    lyrics: lyrics::Lyrics,
    /// The lyrics thread's cache and LRCLIB client, until `start` hands them over.
    lookup: Option<(Cache, Box<dyn Fetch>)>,
    /// When the published lyrics window runs out (monotonic ms): see [`view`].
    window_due: Option<i64>,
    /// A change not published yet: the new track's view waits for its lyrics' first answer.
    owed: bool,
}

/// The hold: [`HOLD_MS`], or [`HOLD_ENV`] in a dev run.
pub fn hold_ms(dev: Option<&str>, env: Option<&str>) -> i64 {
    env.filter(|_| dev == Some("1")).and_then(|v| v.parse().ok()).filter(|&v: &i64| v > 0).unwrap_or(HOLD_MS)
}

impl Music {
    /// `cache` and `fetch`: where the lyrics thread keeps and looks lyrics up.
    pub fn new(source: Box<dyn Source>, hold_ms: i64, now: fn() -> i64, mono: fn() -> i64, cache: Cache, fetch: Box<dyn Fetch>) -> Music {
        let lyrics = lyrics::Lyrics::new(Settings::from(&Value::Null), Overrides::load(None));
        Music { source, inbox: Arc::default(), model: Model::new(hold_ms), es: true, now, mono, lyrics, lookup: Some((cache, fetch)), window_due: None, owed: false }
    }

    /// The delay to the next [`Plugin::tick`]: a held-back reading's deadline, the end of a hold,
    /// of the published lyrics window or of an owed view's wait for its lyrics.
    fn next(&self) -> Option<Duration> {
        let lyrics = self.lyrics.due().filter(|_| self.owed);
        [self.model.due(), self.window_due, lyrics].into_iter().flatten().min().map(|t| Duration::from_millis((t - (self.mono)()).max(0) as u64))
    }

    /// Publish what changed (`changed`, or a view still owed) unless the shown track's lyrics
    /// are about to answer: then their answer or deadline publishes it, both at once.
    fn flush(&mut self, host: &mut Host, changed: bool) {
        self.owed |= changed;
        if self.owed && !self.lyrics.holds((self.mono)()) {
            self.publish(host);
        }
    }

    /// Publish the view; a lyrics window cut to fit is published again before the position
    /// reaches its end.
    fn publish(&mut self, host: &mut Host) {
        let (now, mono) = ((self.now)(), (self.mono)());
        let shown = self.model.shown.as_ref();
        let show = self.lyrics.show();
        let v = view(shown, now, self.model.claims(mono), self.es, show);
        self.window_due = window_due(&v, shown, show, now, mono);
        self.owed = false;
        crate::diag::bump(&crate::diag::MUSIC_VIEWS);
        crate::diag::set_music_shown_app(shown.map_or("", |s| model::app_class(&s.snap.app)));
        host.update(v);
    }

    /// The lyrics follow the shown track; `true` when that changed what is shown.
    fn follow(&mut self) -> bool {
        self.lyrics.follow(self.model.shown.as_ref().map(|s| &s.snap), (self.mono)())
    }
}

impl Plugin for Music {
    fn start(&mut self, host: &mut Host, init: &InitializeParams) -> Option<Duration> {
        self.es = super::is_es(&init.locale);
        let overrides = init.plugin.data_dir.as_deref().map(|d| std::path::Path::new(d).join("lyrics.json"));
        self.lyrics = lyrics::Lyrics::new(Settings::from(&init.settings), Overrides::load(overrides));
        if let Some((cache, fetch)) = self.lookup.take()
            && let Err(e) = self.lyrics.start(cache, fetch, host.waker(), &host.stop(), self.now)
        {
            host.log("warn", &format!("lyrics thread not started: {e}"));
        }
        self.source.start(self.inbox.clone(), host.waker(), host.stop());
        self.publish(host);
        None
    }

    fn woken(&mut self, host: &mut Host) -> Option<Duration> {
        let reading = self.inbox.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(r) = &reading {
            crate::diag::set(&crate::diag::MUSIC_SESSIONS, r.sessions.len() as u64);
        }
        let mono = (self.mono)();
        let read = reading.is_some_and(|r| self.model.read(&r, (self.now)(), mono));
        let lyrics = self.follow() | self.lyrics.take_done().unwrap_or(false);
        for line in self.lyrics.take_notes() {
            host.log("info", &line);
        }
        self.flush(host, read || lyrics);
        self.next()
    }

    fn tick(&mut self, host: &mut Host) -> Option<Duration> {
        let mono = (self.mono)();
        let window = self.window_due.is_some_and(|t| t <= mono);
        let changed = self.model.tick((self.now)(), mono) | self.follow() | window;
        self.flush(host, changed);
        self.next()
    }

    fn hot_reload(&self) -> bool {
        true
    }

    fn settings_changed(&mut self, host: &mut Host, settings: &Value) {
        let changed = self.lyrics.set(Settings::from(settings));
        self.flush(host, changed);
    }

    fn action(&mut self, host: &mut Host, id: &str) -> bool {
        if let Some((key, cmd)) = self.model.command(id) {
            self.source.command(key, cmd);
        }
        match self.lyrics.action(id, (self.now)()) {
            // The host stores it as the user's setting and hands it back (`settings_changed`).
            Some(Act::Enable) => {
                if let Err(e) = host.set_setting("lyricsOnline", Value::Bool(true)) {
                    host.log("warn", &format!("online lyrics not turned on: {}", e.message));
                }
            }
            Some(Act::Changed) => self.flush(host, true),
            None => {}
        }
        // A click on a session or track no longer shown (or a button its app disabled) is ours, just stale.
        id.split_once('.').is_some_and(|(n, _)| ["prev", "toggle", "next", "lyrics"].contains(&n))
    }
}

/// At most [`MAX_TEXT_BYTES`], without control characters: JSON escapes each as 6 bytes, so a
/// hostile title could otherwise push the view past the host's cap.
fn cut(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    let mut end = s.len().min(MAX_TEXT_BYTES);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

fn node(id: Option<String>, kind: Kind) -> Node {
    Node { id, kind }
}

fn text(t: &str, style: TextStyle, tone: Tone) -> Node {
    node(None, Kind::Text(Text { text: cut(t), style, tone, weight: Weight::Regular, max_lines: 1, align: Align::Start, max_chars: None }))
}

/// The view's `now_playing` (the page's first node).
fn now_playing(v: &mut View) -> Option<&mut NowPlaying> {
    match &mut v.pages.first_mut()?.body.first_mut()?.kind {
        Kind::NowPlaying(np) => Some(np),
        _ => None,
    }
}

/// Bytes a lyric line adds to the view (its JSON and a comma).
fn line_bytes(l: &LyricLine) -> usize {
    serde_json::to_vec(l).map_or(usize::MAX, |b| b.len()) + 1
}

/// The lines around position `media_ms` that fit `room` bytes and the view's caps: from the line
/// before the one being sung (the page shows it) forward, then further back.
fn lyrics_window(lines: &[LyricLine], media_ms: i64, room: usize) -> (usize, usize) {
    let room = room.min(MAX_LYRICS_BYTES - LYRICS_OVERHEAD);
    let at = lines.partition_point(|l| i64::from(l.t_ms) <= media_ms);
    let (mut lo, mut hi, mut used) = (at.saturating_sub(2).min(lines.len()), at.saturating_sub(2).min(lines.len()), 0usize);
    while hi < lines.len() && hi - lo < MAX_LYRIC_LINES && used + line_bytes(&lines[hi]) <= room {
        used += line_bytes(&lines[hi]);
        hi += 1;
    }
    while lo > 0 && hi - lo < MAX_LYRIC_LINES && used + line_bytes(&lines[lo - 1]) <= room {
        used += line_bytes(&lines[lo - 1]);
        lo -= 1;
    }
    (lo, hi)
}

/// `{"lines":[],"offset_ms":-30000,"pill":false}` around the lines.
const LYRICS_OVERHEAD: usize = 48;
/// The lyrics window is cut down to this many lines before any art goes.
const MIN_WINDOW: usize = 24;

/// When `v`, published at `now_ms` / `mono_ms`, must go out again because its lyrics window runs
/// out: two lines before the end of a window cut short (none when it ends with the song). Taken
/// from the position the view itself carries, so the next window starts further on.
fn window_due(v: &View, shown: Option<&Shown>, show: Show, now_ms: i64, mono_ms: i64) -> Option<i64> {
    let (Some(s), Show::Lines { lines, offset_ms, .. }) = (shown, show) else { return None };
    let sent = match &v.pages.first()?.body.first()?.kind {
        Kind::NowPlaying(np) => &np.lyrics.as_ref()?.lines,
        _ => return None,
    };
    let media = s.expected(now_ms) + i64::from(offset_ms);
    let edge = i64::from(sent.get(sent.len().checked_sub(2)?)?.t_ms);
    // A window too short to reach past the position would only be sent again unchanged.
    if !s.snap.playing || sent.last() == lines.last() || edge <= media {
        return None;
    }
    Some(mono_ms + ((edge - media) as f64 / s.snap.rate.clamp(MIN_RATE, MAX_RATE)) as i64)
}

/// The whole view at `now_ms`: the shown session on the pill (when `claim`) and on the page, or
/// "nothing playing"; its lyrics or the offer to look them up online. The position is where the
/// host must show it now: the host anchors every view it receives at its arrival, so a republish
/// with an older position would set the bar and the lyrics back. Over the host's 32 KiB, in this
/// order (D26): the lyrics are cut to a window around the position (the plugin publishes again
/// before it runs out) down to [`MIN_WINDOW`] lines, the pill's art becomes a glyph, the page's
/// art goes.
pub fn view(shown: Option<&Shown>, now_ms: i64, claim: bool, es: bool, lyrics: Show) -> View {
    let title = if es { "Música" } else { "Music" };
    let page = |body| Page { id: ID.into(), title: title.into(), icon: Some(IconRef { glyph: "MusicNote".into(), tone: Tone::Neutral }), attention: false, body };
    let base = View { shima: VIEW_SCHEMA.into(), plugin: String::new(), rev: 0, locale: None, stale_after_s: None, pill: None, pages: Vec::new() };
    let Some(s) = shown else {
        let empty = node(
            None,
            Kind::Empty(Empty {
                text: (if es { "Nada sonando" } else { "Nothing playing" }).into(),
                icon: Some(IconRef { glyph: "MusicNote".into(), tone: Tone::Tertiary }),
            }),
        );
        return View { pages: vec![page(vec![empty])], ..base };
    };
    let p = &s.snap;
    let app = model::app_name(&p.app, p.registered_name.as_deref());
    let (artist, _) = model::artist_and_album(&p.app, &p.artist, &p.album);
    let artist = model::clean_artist(&artist);
    let untitled = cut(&p.title).trim().is_empty();
    let title_text = if untitled { app.clone() } else { p.title.clone() };
    let alt = if es { "Carátula" } else { "Album art" };
    let art = |size| p.art.as_ref().map(|src| Image { src: src.to_string(), size, shape: ImageShape::Rounded, alt: Some(alt.into()) });
    let on = |enabled: bool, cmd| enabled.then(|| command_id(cmd, s.epoch));
    let playing = p.playing;
    let position = s.expected(now_ms);
    let (all, offset_ms) = match lyrics {
        Show::Lines { lines, offset_ms, .. } => (lines, offset_ms),
        _ => (&[][..], 0),
    };
    let np = NowPlaying {
        title: cut(&title_text),
        artist: (!artist.is_empty()).then(|| cut(artist)),
        art: art(48),
        position_s: Some(position.max(0) as f64 / 1000.0),
        duration_s: (p.duration_ms > 0).then(|| p.duration_ms as f64 / 1000.0),
        playing,
        rate: (playing && p.rate.is_finite() && p.rate > 0.0 && p.rate != 1.0).then_some(p.rate.clamp(MIN_RATE, MAX_RATE)),
        lyric_line: None,
        lyrics: match lyrics {
            Show::Lines { offset_ms, pill, .. } => Some(Lyrics { lines: Vec::new(), offset_ms, pill }),
            _ => None,
        },
        prev: on(p.controls.prev, Cmd::Prev),
        toggle: on(p.controls.toggle, Cmd::Toggle),
        next: on(p.controls.next, Cmd::Next),
    };
    let mut body = vec![node(Some(format!("np{}", s.epoch)), Kind::NowPlaying(np))];
    // An untitled track already shows the app's name as its title.
    if !untitled {
        body.push(text(&app, TextStyle::Caption, Tone::Tertiary));
    }
    body.extend(lyric_controls(lyrics, es));
    let mut v = View { pages: vec![page(body)], ..base };
    // Sized apart (`,"pill":` joins them) rather than cloning the view: cheaper in code size.
    let len = |x: serde_json::Result<Vec<u8>>| x.map_or(usize::MAX, |b| b.len());
    let size = |v: &View, pill: Option<&Pill>| len(serde_json::to_vec(v)).saturating_add(pill.map_or(0, |p| len(serde_json::to_vec(p)).saturating_add(8)));
    let glyph = || node(None, Kind::Icon(Icon { glyph: "MusicNote".into(), tone: Tone::Neutral, size: 16, label: Some(alt.into()) }));
    let mut pill = claim.then(|| Pill {
        relevance: if playing { PLAYING_RELEVANCE } else { PAUSED_RELEVANCE },
        leading: Some(art(24).map_or_else(glyph, |i| node(None, Kind::Image(i)))),
        center: Some(text(&title_text, TextStyle::Body, Tone::Neutral)),
        // Paused within the hold: the pill says so (a state change already republishes the view).
        trailing: (!playing).then(|| {
            node(None, Kind::Icon(Icon { glyph: "Pause".into(), tone: Tone::Tertiary, size: 16, label: Some((if es { "En pausa" } else { "Paused" }).into()) }))
        }),
        minimal: None,
        action: Some(Action::OpenPage { page: ID.into() }),
    });
    let media = position + i64::from(offset_ms);
    let fit = |v: &View, pill: Option<&Pill>| {
        let room = VIEW_BUDGET.checked_sub(size(v, pill));
        let w = room.map_or((0, 0), |room| lyrics_window(all, media, room));
        (w, room.is_some() && w.1 - w.0 >= all.len().min(MIN_WINDOW))
    };
    // Lines out of sight go first; then the pill's art, then the page's (D26).
    let (mut window, mut fits) = fit(&v, pill.as_ref());
    if !fits && let Some(p) = pill.as_mut().filter(|p| p.leading.as_ref().is_some_and(|n| matches!(n.kind, Kind::Image(_)))) {
        p.leading = Some(glyph());
        (window, fits) = fit(&v, pill.as_ref());
    }
    if !fits && let Some(np) = now_playing(&mut v) {
        np.art = None;
        window = fit(&v, pill.as_ref()).0;
    }
    if let Some(l) = now_playing(&mut v).and_then(|np| np.lyrics.as_mut()) {
        l.lines = all[window.0..window.1].to_vec();
    }
    v.pill = pill;
    v
}

/// Under the track: "−0,5 s" / "+0,5 s" / "Letra equivocada" for lyrics shown (L8), or the
/// one-click offer to look them up online, saying what that sends (L4).
fn lyric_controls(lyrics: Show, es: bool) -> Vec<Node> {
    let button = |id: &str, text: &str, label: &str, cmd: String, style| {
        node(Some(id.into()), Kind::Button(Button { text: Some(text.into()), icon: None, action: Action::Command { id: cmd }, style, label: Some(label.into()) }))
    };
    let t = |a: &'static str, b: &'static str| if es { a } else { b };
    match lyrics {
        // The offsets share one half of the row, so "Letra equivocada" gets the other whole.
        Show::Lines { track, .. } => {
            let row = |children| node(None, Kind::Stack(Stack { dir: Dir::H, gap: Gap::S, align: Align::Start, children }));
            vec![row(vec![
                row(vec![
                    button("lyrics-later", "−0,5 s", t("Atrasar la letra 0,5 s", "Show lyrics 0.5 s later"), lyrics::command("later", track), ButtonStyle::Neutral),
                    button(
                        "lyrics-earlier",
                        "+0,5 s",
                        t("Adelantar la letra 0,5 s", "Show lyrics 0.5 s earlier"),
                        lyrics::command("earlier", track),
                        ButtonStyle::Neutral,
                    ),
                ]),
                button(
                    "lyrics-wrong",
                    t("Letra equivocada", "Wrong lyrics"),
                    t("Letra equivocada: no mostrarla más", "Wrong lyrics: hide them"),
                    lyrics::command("wrong", track),
                    ButtonStyle::Neutral,
                ),
            ])]
        }
        Show::Offer { track } => vec![
            node(
                None,
                Kind::Text(Text {
                    text: t(
                        "Letras sincronizadas desde lrclib.net: se envía el título, el artista, el álbum y la duración de lo que suena, y tu IP.",
                        "Synced lyrics from lrclib.net: sends the title, artist, album and length of what plays, and your IP.",
                    )
                    .into(),
                    style: TextStyle::Caption,
                    tone: Tone::Secondary,
                    weight: Weight::Regular,
                    max_lines: 3,
                    align: Align::Start,
                    max_chars: None,
                }),
            ),
            button(
                "lyrics-enable",
                t("Activar letras", "Turn on lyrics"),
                t("Activar letras en línea (lrclib.net)", "Turn on online lyrics (lrclib.net)"),
                lyrics::command("enable", track),
                ButtonStyle::Primary,
            ),
        ],
        Show::None => Vec::new(),
    }
}

/// No SMTC off Windows: the page says nothing is playing.
#[cfg(not(windows))]
struct NoSource;

#[cfg(not(windows))]
impl Source for NoSource {
    fn start(&mut self, _: Inbox, _: Waker, _: Stop) {}
    fn command(&mut self, _: u64, _: Cmd) {}
}

/// No HTTP client off Windows: online lookups find nothing.
#[cfg(not(windows))]
struct NoNetwork;

#[cfg(not(windows))]
impl Fetch for NoNetwork {
    fn get(&mut self, _: &str) -> Result<lrclib::Reply, String> {
        Err("no network off Windows".into())
    }
}

/// Requests this process sent to LRCLIB, for the control pipe's `state` (privacy check on the PC).
#[cfg(windows)]
pub fn lyrics_requests() -> u64 {
    http::REQUESTS.load(std::sync::atomic::Ordering::Acquire)
}

/// LRCLIB asks clients to name themselves: app, version and homepage.
pub fn user_agent() -> String {
    format!("Shima/{} (https://github.com/rauldev-yoru/shima)", env!("CARGO_PKG_VERSION"))
}

pub fn run(link: Link) -> i32 {
    let hold = hold_ms(std::env::var("SHIMA_DEV").ok().as_deref(), std::env::var(HOLD_ENV).ok().as_deref());
    let cache = Cache::new(shima_store::Store::from_env().plugins_dir().join(ID).join("lyrics"), cache::CACHE_CAP);
    #[cfg(windows)]
    let (source, fetch): (Box<dyn Source>, Box<dyn Fetch>) =
        (Box::new(smtc::Smtc::default()), Box::new(http::WinHttp::new(&user_agent(), option_env!("SHIMA_LRCLIB_APP_ID"))));
    #[cfg(not(windows))]
    let (source, fetch): (Box<dyn Source>, Box<dyn Fetch>) = (Box::new(NoSource), Box::new(NoNetwork));
    shima_plugin::serve(ID, env!("CARGO_PKG_VERSION"), Music::new(source, hold, wall_ms, mono_ms, cache, fetch), link)
}

#[cfg(test)]
mod tests {
    use super::model::{Controls, Snap};
    use super::*;
    use shima_core::pill::PillBoard;
    use shima_core::validate::parse_view;
    use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

    static NOW: AtomicI64 = AtomicI64::new(1_800_000_000_000);
    fn now() -> i64 {
        NOW.load(Ordering::Acquire)
    }

    /// Readings and commands through shared handles the test drives.
    #[derive(Clone, Default)]
    struct Fake {
        to_plugin: Arc<Mutex<Option<(Inbox, Waker)>>>,
        commands: Arc<Mutex<Vec<(u64, Cmd)>>>,
        thread_ended: Arc<AtomicBool>,
    }

    impl Fake {
        fn push(&self, r: Reading) {
            let g = self.to_plugin.lock().unwrap();
            let (inbox, waker) = g.as_ref().unwrap();
            *inbox.lock().unwrap() = Some(r);
            waker.wake();
        }
    }

    impl Source for Fake {
        fn start(&mut self, inbox: Inbox, waker: Waker, stop: Stop) {
            *self.to_plugin.lock().unwrap() = Some((inbox, waker));
            let ended = self.thread_ended.clone();
            std::thread::spawn(move || {
                while !stop.wait(Duration::from_secs(5)) {}
                ended.store(true, Ordering::Release);
            });
        }
        fn command(&mut self, key: u64, cmd: Cmd) {
            self.commands.lock().unwrap().push((key, cmd));
        }
    }

    /// A 96 px JPEG data URI at the size cap of the art pipeline (worst case).
    fn art_uri(jpeg_bytes: usize) -> Arc<str> {
        use base64::Engine;
        let mut b = vec![0xFF, 0xD8, 0xFF, 0xC0, 0, 17, 8, 0, 96, 0, 96, 3];
        b.resize(jpeg_bytes, 0x55);
        format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(b)).into()
    }

    fn playing(key: u64) -> Snap {
        Snap {
            key,
            app: "Shima.SmtcFixture".into(),
            title: "Shima Test".into(),
            artist: "Fixture - Topic".into(),
            playing: true,
            rate: 1.0,
            duration_ms: 180_000,
            updated_ms: now(),
            controls: Controls { prev: true, toggle: true, next: false },
            ..Snap::default()
        }
    }

    fn shown(snap: Snap) -> Shown {
        Shown { snap, epoch: 3, pos_ms: 1_000, at_ms: now(), paused_since: None, stale_anchor: None }
    }

    fn validated(v: &View) -> (usize, View) {
        let bytes = serde_json::to_vec(&View { rev: 1, ..v.clone() }).unwrap();
        (bytes.len(), parse_view(&bytes, None).unwrap().view)
    }

    #[test]
    fn the_view_has_the_art_on_pill_and_page_under_32_kib_and_only_enabled_buttons() {
        let s = shown(Snap { art: Some(art_uri(9 * 1024)), title: "歌".repeat(300), ..playing(1) });
        let (size, v) = validated(&view(Some(&s), now(), true, true, Show::None));
        assert!(size <= MAX_VIEW_BYTES, "{size}");
        let pill = v.pill.unwrap();
        assert!(matches!(pill.leading.unwrap().kind, Kind::Image(_)), "the art fits twice");
        assert!(pill.trailing.is_none(), "no pause glyph while playing");
        let Kind::NowPlaying(np) = &v.pages[0].body[0].kind else { panic!() };
        assert_eq!((np.artist.as_deref(), np.next.as_deref(), np.toggle.as_deref()), (Some("Fixture"), None, Some("toggle.3")));
        assert!(np.art.is_some() && np.rate.is_none());
        // The largest art the pipeline lets through only fits once: the pill gets the glyph.
        let big = shown(Snap { art: Some(art_uri(model::MAX_ART_BYTES)), ..playing(1) });
        let (size, v) = validated(&view(Some(&big), now(), true, true, Show::None));
        assert!(size <= MAX_VIEW_BYTES && matches!(v.pill.unwrap().leading.unwrap().kind, Kind::Icon(_)));
        // Paused: a trailing pause glyph. Untitled: the app's name is the title, not repeated below.
        let paused = shown(Snap { playing: false, title: " ".into(), ..playing(1) });
        let (_, v) = validated(&view(Some(&paused), now(), true, true, Show::None));
        let Some(Node { kind: Kind::Icon(i), .. }) = v.pill.unwrap().trailing else { panic!("no pause glyph") };
        assert_eq!((i.glyph.as_str(), i.label.as_deref()), ("Pause", Some("En pausa")));
        assert_eq!(v.pages[0].body.len(), 1, "no caption repeating the app's name");
        // Nothing playing: no pill claim at all, the page says so.
        let (_, v) = validated(&view(None, now(), false, true, Show::None));
        assert!(v.pill.is_none() && matches!(v.pages[0].body[0].kind, Kind::Empty(_)));
    }

    #[test]
    fn hostile_titles_lose_their_control_characters_and_the_view_stays_under_the_cap() {
        let hostile = "\u{1}\"".repeat(2_000);
        let s = shown(Snap { title: hostile.clone(), artist: hostile.clone(), registered_name: Some(hostile), art: Some(art_uri(model::MAX_ART_BYTES)), ..playing(1) });
        let (size, v) = validated(&view(Some(&s), now(), true, true, Show::None));
        assert!(size <= MAX_VIEW_BYTES, "{size}");
        let Kind::NowPlaying(np) = &v.pages[0].body[0].kind else { panic!() };
        assert!(!np.title.chars().any(char::is_control) && np.title.len() == MAX_TEXT_BYTES);
        // Art past the pipeline's cap would not fit even once: the page goes without it too.
        let s = shown(Snap { art: Some(art_uri(24 * 1024)), ..s.snap.clone() });
        let (size, v) = validated(&view(Some(&s), now(), true, true, Show::None));
        let Kind::NowPlaying(np) = &v.pages[0].body[0].kind else { panic!() };
        assert!(size <= MAX_VIEW_BYTES && np.art.is_none() && v.pill.is_some(), "{size}");
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("shima-music-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// Lines the plugin wrote.
    #[derive(Clone, Default)]
    struct Out(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Out {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// LRCLIB answers shared with the test, every request counted.
    #[derive(Clone, Default)]
    struct Net(Arc<Mutex<lrclib::tests::FakeFetch>>);

    impl Fetch for Net {
        fn get(&mut self, path: &str) -> Result<lrclib::Reply, String> {
            self.0.lock().unwrap().get(path)
        }
    }

    /// The built-in served in-process like the island does, with a fake source and network.
    struct Rig {
        fake: Fake,
        net: Net,
        out: Out,
        feed: shima_plugin::Feed,
        thread: std::thread::JoinHandle<i32>,
        cache: std::path::PathBuf,
    }

    impl Rig {
        fn new(name: &str) -> Rig {
            Rig::with_clock(name, now)
        }

        /// `clock` is the plugin's wall and monotonic clock.
        fn with_clock(name: &str, clock: fn() -> i64) -> Rig {
            let (fake, net, out) = (Fake::default(), Net::default(), Out::default());
            let (mut feed, link) = shima_plugin::link(Box::new(out.clone()));
            let cache = tmp(name);
            let plugin = Music::new(Box::new(fake.clone()), 60_000, clock, clock, Cache::new(cache.clone(), 1 << 20), Box::new(net.clone()));
            let thread = std::thread::spawn(move || shima_plugin::serve(ID, "0", plugin, link));
            feed.send(br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"host":{"name":"t","version":"0"},"plugin":{"id":"music"},"capabilities":{},"locale":"es-PE","theme":"dark","settings":{"lyricsOnline":false}}}"#).unwrap();
            feed.send(br#"{"jsonrpc":"2.0","method":"initialized"}"#).unwrap();
            let until_started = std::time::Instant::now() + Duration::from_secs(5);
            while fake.to_plugin.lock().unwrap().is_none() && std::time::Instant::now() < until_started {
                std::thread::sleep(Duration::from_millis(5));
            }
            Rig { fake, net, out, feed, thread, cache }
        }

        fn lines(&self) -> Vec<serde_json::Value> {
            String::from_utf8_lossy(&self.out.0.lock().unwrap()).lines().map(|l| serde_json::from_str(l).unwrap()).collect()
        }

        fn views(&self) -> Vec<View> {
            self.lines().into_iter().filter(|l| l["method"] == "ui/update").map(|mut l| serde_json::from_value(l["params"].take()).unwrap()).collect()
        }

        /// The views once one satisfies `done` (or after 10 s).
        fn wait(&self, done: impl Fn(&[View]) -> bool) -> Vec<View> {
            let end = std::time::Instant::now() + Duration::from_secs(10);
            while !done(&self.views()) && std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(5));
            }
            self.views()
        }

        fn end(self) {
            self.feed.close();
            assert_eq!(self.thread.join().unwrap(), 0);
            let end = std::time::Instant::now() + Duration::from_secs(5);
            while !self.fake.thread_ended.load(Ordering::Acquire) && std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(self.fake.thread_ended.load(Ordering::Acquire), "the source's thread ends with the run");
            let _ = std::fs::remove_dir_all(self.cache);
        }
    }

    /// The node `id` of the page, nested stacks included.
    fn find<'a>(v: &'a View, id: &str) -> Option<&'a Node> {
        fn walk<'a>(n: &'a Node, id: &str) -> Option<&'a Node> {
            match &n.kind {
                _ if n.id.as_deref() == Some(id) => Some(n),
                Kind::Stack(s) => s.children.iter().find_map(|c| walk(c, id)),
                _ => None,
            }
        }
        v.pages.iter().flat_map(|p| &p.body).find_map(|n| walk(n, id))
    }

    fn has_box(v: &View, id: &str) -> bool {
        find(v, id).is_some()
    }

    /// The command a button of the page sends.
    fn command_of(v: &View, id: &str) -> String {
        match find(v, id).map(|n| &n.kind) {
            Some(Kind::Button(Button { action: Action::Command { id }, .. })) => id.clone(),
            _ => panic!("no button {id}"),
        }
    }

    #[test]
    fn the_built_in_publishes_on_changes_sends_controls_to_the_shown_session_and_gives_the_pill_back() {
        let mut r = Rig::new("plugin");
        r.fake.push(Reading { sessions: vec![playing(9)], current: Some(9) });
        // Online lyrics off and nothing local or cached: the page offers them, nothing was sent.
        let v = r.wait(|v| v.last().is_some_and(|v| has_box(v, "lyrics-enable")));
        let np_id = v.last().unwrap().pages[0].body[0].id.clone().unwrap();
        let epoch = np_id.trim_start_matches("np");
        assert!(r.net.0.lock().unwrap().asked.is_empty(), "no request while online lyrics are off");
        let base = v.len();
        // The same reading again (a burst of events): nothing new.
        r.fake.push(Reading { sessions: vec![playing(9)], current: Some(9) });
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(r.views().len(), base);
        r.feed.send(format!(r#"{{"jsonrpc":"2.0","id":2,"method":"action/invoke","params":{{"id":"toggle.{epoch}"}}}}"#).as_bytes()).unwrap();
        r.feed.send(br#"{"jsonrpc":"2.0","id":3,"method":"action/invoke","params":{"id":"toggle.999"}}"#).unwrap();
        // Paused, then the hold (60 s here) runs out: the view stops claiming the pill and the
        // clock owns it even with music first in the user's order.
        // Published once it lasts SETTLE_MS: the same reading again after it (the clock is the test's).
        r.fake.push(Reading { sessions: vec![Snap { playing: false, ..playing(9) }], current: Some(9) });
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(r.views().len(), base, "not at once");
        NOW.fetch_add(model::SETTLE_MS, Ordering::AcqRel);
        r.fake.push(Reading { sessions: vec![Snap { playing: false, ..playing(9) }], current: Some(9) });
        let v = r.wait(|v| v.len() > base);
        assert_eq!(v[base].pill.as_ref().map(|p| p.relevance), Some(PAUSED_RELEVANCE));
        NOW.fetch_add(60_000, Ordering::AcqRel);
        r.fake.push(Reading { sessions: vec![Snap { playing: false, ..playing(9) }], current: Some(9) });
        let v = r.wait(|v| v.len() > base + 1);
        let mut board = PillBoard::default();
        board.set_order(&[ID.into(), "clock".into()]);
        board.set("clock", Some(0), 0);
        board.set(ID, v[base + 1].pill.as_ref().map(|p| p.relevance), 1);
        assert_eq!(board.owner().plugin, Some("clock"));
        assert_eq!(*r.fake.commands.lock().unwrap(), vec![(9, Cmd::Toggle)], "the stale id reached nothing");
        assert!(v.iter().all(|v| validated(v).0 <= MAX_VIEW_BYTES));
        r.end();
    }

    #[test]
    fn the_offer_turns_online_lyrics_on_through_the_hosts_settings_and_the_lines_follow() {
        let mut r = Rig::new("offer");
        r.fake.push(Reading { sessions: vec![playing(9)], current: Some(9) });
        let v = r.wait(|v| v.last().is_some_and(|v| has_box(v, "lyrics-enable")));
        let enable = command_of(v.last().unwrap(), "lyrics-enable");
        // A made-up record for the fixture's made-up track.
        let rec = r#"{"id":77,"trackName":"Shima Test","artistName":"Fixture","albumName":"","duration":180,"instrumental":false,"syncedLyrics":"[00:00.50]una\n[00:02.00]dos"}"#;
        r.net.0.lock().unwrap().answers.push_back(("/api/get?", lrclib::tests::ok(rec)));
        r.feed.send(format!(r#"{{"jsonrpc":"2.0","id":5,"method":"action/invoke","params":{{"id":"{enable}"}}}}"#).as_bytes()).unwrap();
        // The plugin asks the host to store the setting; the host answers and hands it back.
        let end = std::time::Instant::now() + Duration::from_secs(5);
        let id = loop {
            if let Some(l) = r.lines().into_iter().find(|l| l["method"] == "settings/set") {
                assert_eq!((&l["params"]["key"], &l["params"]["value"]), (&serde_json::json!("lyricsOnline"), &serde_json::json!(true)));
                break l["id"].clone();
            }
            assert!(std::time::Instant::now() < end, "no settings/set");
            std::thread::sleep(Duration::from_millis(5));
        };
        r.feed.send(format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{}}}}"#).as_bytes()).unwrap();
        r.feed.send(br#"{"jsonrpc":"2.0","method":"settings/changed","params":{"settings":{"lyricsOnline":true,"lyricsInPill":true}}}"#).unwrap();
        let v = r.wait(|v| v.last().is_some_and(|v| has_box(v, "lyrics-wrong")));
        let Kind::NowPlaying(np) = &v.last().unwrap().pages[0].body[0].kind else { panic!() };
        let l = np.lyrics.as_ref().expect("lyrics on the page");
        assert_eq!((l.lines.len(), l.pill, l.offset_ms), (2, true, 0));
        assert_eq!(r.net.0.lock().unwrap().asked.len(), 1, "one request, after the user's click");
        r.end();
    }

    /// Its own clock: the other rigs' tests move theirs.
    static CLOCK: AtomicI64 = AtomicI64::new(1_900_000_000_000);
    fn clock() -> i64 {
        CLOCK.load(Ordering::Acquire)
    }

    #[test]
    fn a_settings_change_lyrics_arriving_and_an_offset_click_mid_song_keep_the_position_continuous() {
        let mut r = Rig::with_clock("anchor", clock);
        let position = |v: &View| match &v.pages[0].body[0].kind {
            Kind::NowPlaying(np) => np.position_s.unwrap(),
            _ => panic!(),
        };
        // Playing from 0:10; steady playback sends no reading after this one.
        r.fake.push(Reading { sessions: vec![Snap { position_ms: 10_000, updated_ms: clock(), ..playing(9) }], current: Some(9) });
        let v = r.wait(|v| v.last().is_some_and(|v| has_box(v, "lyrics-enable")));
        assert_eq!(position(v.last().unwrap()), 10.0);
        // A minute later the user turns online lyrics on: the republish says 1:10, not 0:10.
        let rec = r#"{"id":77,"trackName":"Shima Test","artistName":"Fixture","albumName":"","duration":180,"instrumental":false,"syncedLyrics":"[00:00.50]una\n[01:40.00]dos"}"#;
        r.net.0.lock().unwrap().answers.push_back(("/api/get?", lrclib::tests::ok(rec)));
        CLOCK.fetch_add(60_000, Ordering::AcqRel);
        let base = r.views().len();
        r.feed.send(br#"{"jsonrpc":"2.0","method":"settings/changed","params":{"settings":{"lyricsOnline":true,"lyricsInPill":true}}}"#).unwrap();
        let v = r.wait(|v| v.len() > base);
        assert_eq!(position(&v[base]), 70.0);
        // The lyrics arrive 30 s later (the lookup waits DEBOUNCE first): 1:40.
        CLOCK.fetch_add(30_000, Ordering::AcqRel);
        let v = r.wait(|v| v.last().is_some_and(|v| has_box(v, "lyrics-earlier")));
        assert_eq!(position(v.last().unwrap()), 100.0);
        // An offset click 20 s later: 2:00, with the new offset.
        CLOCK.fetch_add(20_000, Ordering::AcqRel);
        let base = v.len();
        let earlier = command_of(v.last().unwrap(), "lyrics-earlier");
        r.feed.send(format!(r#"{{"jsonrpc":"2.0","id":7,"method":"action/invoke","params":{{"id":"{earlier}"}}}}"#).as_bytes()).unwrap();
        let v = r.wait(|v| v.len() > base);
        let Kind::NowPlaying(np) = &v[base].pages[0].body[0].kind else { panic!() };
        assert_eq!((np.position_s, np.lyrics.as_ref().map(|l| l.offset_ms)), (Some(120.0), Some(500)));
        r.end();
    }

    /// A clock that never moves: only the lyrics' answers can end a wait, never its deadline.
    fn still() -> i64 {
        2_000_000_000_000
    }

    /// The views a track change publishes once the rig's first view went out: `done` says when
    /// they are complete; then nothing more may come.
    fn track_change(r: &Rig, done: impl Fn(&[View]) -> bool) -> Vec<View> {
        // Past the SDK's update interval, so two publishes can't merge into one.
        std::thread::sleep(shima_plugin::UPDATE_INTERVAL * 2);
        let base = r.views().len();
        r.fake.push(Reading { sessions: vec![Snap { updated_ms: still(), art: Some(art_uri(1024)), ..playing(9) }], current: Some(9) });
        r.wait(|v| done(&v[base..]));
        std::thread::sleep(shima_plugin::UPDATE_INTERVAL * 2);
        r.views().split_off(base)
    }

    #[test]
    fn with_online_lyrics_off_a_track_change_is_one_view_with_the_offer() {
        let r = Rig::with_clock("one-offer", still);
        let v = track_change(&r, |v| !v.is_empty());
        assert_eq!(v.len(), 1, "one publish");
        assert!(has_box(&v[0], "lyrics-enable") && v[0].pill.is_some());
        assert!(r.net.0.lock().unwrap().asked.is_empty());
        r.end();
    }

    #[test]
    fn a_cached_track_change_is_one_view_with_its_lyrics() {
        let r = Rig::with_clock("one-cached", still);
        let s = playing(9);
        let key = matching::query(&s.title, &s.artist, &s.album, s.duration_ms).unwrap().key();
        Cache::new(r.cache.clone(), 1 << 20).write(&key, Some((77, "[00:00.50]una\n[00:02.00]dos")), still());
        let v = track_change(&r, |v| !v.is_empty());
        assert_eq!(v.len(), 1, "one publish");
        let Kind::NowPlaying(np) = &v[0].pages[0].body[0].kind else { panic!() };
        assert_eq!(np.lyrics.as_ref().map(|l| l.lines.len()), Some(2));
        r.end();
    }

    #[test]
    fn an_online_lookup_publishes_the_track_at_once_and_its_lyrics_when_the_network_answers() {
        let mut r = Rig::with_clock("online-miss", still);
        r.feed.send(br#"{"jsonrpc":"2.0","method":"settings/changed","params":{"settings":{"lyricsOnline":true,"lyricsInPill":true}}}"#).unwrap();
        let rec = r#"{"id":77,"trackName":"Shima Test","artistName":"Fixture","albumName":"","duration":180,"instrumental":false,"syncedLyrics":"[00:00.50]una\n[00:02.00]dos"}"#;
        r.net.0.lock().unwrap().answers.push_back(("/api/get?", lrclib::tests::ok(rec)));
        let v = track_change(&r, |v| v.iter().any(|v| has_box(v, "lyrics-wrong")));
        assert_eq!(v.len(), 2, "the track, then its lyrics");
        assert!(v[0].pill.is_some() && !has_box(&v[0], "lyrics-enable") && !has_box(&v[0], "lyrics-wrong"));
        assert_eq!(r.net.0.lock().unwrap().asked.len(), 1);
        r.end();
    }

    #[test]
    fn a_view_with_lyrics_and_art_stays_under_32_kib_cutting_the_lyrics_then_the_pill_art_then_the_page_art() {
        // ~20 KiB of made-up Japanese lines (300).
        let lines: Vec<LyricLine> = (0..300).map(|i| LyricLine { t_ms: i * 1_000, text: format!("{i} 星の降る坂道をゆっくり歩いていく") }).collect();
        let show = Show::Lines { lines: &lines, offset_ms: 0, pill: true, track: 1 };
        let at = |art: usize| Shown { pos_ms: 100_000, ..shown(Snap { art: Some(art_uri(art)), ..playing(1) }) };
        let sent = |v: &View| match &v.pages[0].body[0].kind {
            Kind::NowPlaying(np) => (np.art.is_some(), np.lyrics.as_ref().unwrap().lines.clone()),
            _ => panic!(),
        };
        let pill_art = |v: &View| matches!(v.pill.as_ref().unwrap().leading.as_ref().unwrap().kind, Kind::Image(_));
        // Art that fits twice: only lines out of sight go, both arts stay.
        let (size, v) = validated(&view(Some(&at(9 * 1024)), now(), true, true, show));
        let (page_art, w) = sent(&v);
        assert!(size <= MAX_VIEW_BYTES && pill_art(&v) && page_art, "{size}");
        assert!(w.len() < lines.len() && w.len() >= MIN_WINDOW, "{}", w.len());
        assert!(w[0].t_ms <= 99_000 && w.last().unwrap().t_ms > 100_000, "a window around the position");
        assert!(has_box(&v, "lyrics-later") && has_box(&v, "lyrics-earlier") && has_box(&v, "lyrics-wrong"));
        // The largest art the pipeline lets through: twice leaves no room for MIN_WINDOW lines, the pill gets the glyph.
        let (size, v) = validated(&view(Some(&at(model::MAX_ART_BYTES)), now(), true, true, show));
        let (page_art, w) = sent(&v);
        assert!(size <= MAX_VIEW_BYTES && !pill_art(&v) && page_art && w.len() >= MIN_WINDOW, "{size} {}", w.len());
        // Past the pipeline's cap, the window would be tiny: the page's art goes too.
        let (size, v) = validated(&view(Some(&at(22 * 1024)), now(), true, true, show));
        let (page_art, w) = sent(&v);
        assert!(size <= MAX_VIEW_BYTES && !pill_art(&v) && !page_art && w.len() >= MIN_WINDOW, "{size}");
    }

    #[test]
    fn a_republish_long_after_the_last_reading_sends_the_position_of_now_and_its_window_lies_ahead() {
        let lines: Vec<LyricLine> = (0..300).map(|i| LyricLine { t_ms: i * 1_000, text: format!("{i} 星の降る坂道をゆっくり歩いていく") }).collect();
        let show = Show::Lines { lines: &lines, offset_ms: 0, pill: true, track: 1 };
        // Anchored at 0:40 a minute ago (no reading since: steady playback publishes nothing).
        let s = Shown { pos_ms: 40_000, at_ms: now() - 60_000, ..shown(Snap { art: Some(art_uri(model::MAX_ART_BYTES)), ..playing(1) }) };
        let mono = 5_000;
        let v = view(Some(&s), now(), true, true, show);
        let Kind::NowPlaying(np) = &v.pages[0].body[0].kind else { panic!() };
        assert_eq!(np.position_s, Some(100.0), "where the host must show it now, not the old anchor");
        let w = &np.lyrics.as_ref().unwrap().lines;
        assert!(w[0].t_ms <= 99_000 && w.last().unwrap().t_ms > 100_000, "the window around now");
        let due = window_due(&v, Some(&s), show, now(), mono).expect("a window cut short");
        assert!(due > mono, "no immediate republish");
        assert_eq!(due, mono + i64::from(w[w.len() - 2].t_ms) - 100_000);
    }
    #[test]
    fn only_a_dev_run_may_shorten_the_hold() {
        assert_eq!(hold_ms(Some("1"), Some("8000")), 8_000);
        assert_eq!(hold_ms(None, Some("8000")), HOLD_MS);
        assert_eq!(hold_ms(Some("1"), Some("-5")), HOLD_MS);
    }
}
