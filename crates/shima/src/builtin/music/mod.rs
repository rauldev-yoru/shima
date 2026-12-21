//! Built-in `music`: the session Windows' media controls (SMTC) report, on the pill and its page.
//! A thread of its own ([`Source`]; on Windows `smtc`, an MTA thread woken only by SMTC events)
//! reads the sessions and hands each reading to the plugin's thread, which picks the session to
//! show, extrapolates its position and publishes a view only when what is shown changes
//! ([`model`]). The host advances the position on the page; the pill shows the art and the title
//! (and a pause glyph while paused) and never ticks. A pause shows only once it lasts
//! [`model::SETTLE_MS`] (a track change passes through Changing first), and a new track's first view
//! waits up to [`model::ART_WAIT_MS`] for its art; both wait on this thread's own tick deadline.
//! Controls go to the shown session only. A track this run saw pause keeps the pill for
//! [`HOLD_MS`] from when it paused, then the view stops claiming it, so the clock comes back; one
//! already paused when the run first read it never claims it.

#[cfg(windows)]
pub mod art;
pub mod model;
#[cfg(windows)]
pub mod smtc;

use model::{Cmd, Model, Reading, Shown, command_id};
use shima_core::time::{mono_ms, wall_ms};
use shima_core::validate::{MAX_RATE, MAX_TEXT_BYTES, MAX_VIEW_BYTES, MIN_RATE};
use shima_core::view::*;
use shima_plugin::{Host, InitializeParams, Link, Plugin, Stop, Waker};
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
}

/// The hold: [`HOLD_MS`], or [`HOLD_ENV`] in a dev run.
pub fn hold_ms(dev: Option<&str>, env: Option<&str>) -> i64 {
    env.filter(|_| dev == Some("1")).and_then(|v| v.parse().ok()).filter(|&v: &i64| v > 0).unwrap_or(HOLD_MS)
}

impl Music {
    pub fn new(source: Box<dyn Source>, hold_ms: i64, now: fn() -> i64, mono: fn() -> i64) -> Music {
        Music { source, inbox: Arc::default(), model: Model::new(hold_ms), es: true, now, mono }
    }

    /// The delay to the next [`Plugin::tick`]: a held-back reading's deadline or the end of a hold.
    fn next(&self) -> Option<Duration> {
        self.model.due().map(|t| Duration::from_millis((t - (self.mono)()).max(0) as u64))
    }
}

impl Plugin for Music {
    fn start(&mut self, host: &mut Host, init: &InitializeParams) -> Option<Duration> {
        self.es = super::is_es(&init.locale);
        self.source.start(self.inbox.clone(), host.waker(), host.stop());
        host.update(view(self.model.shown.as_ref(), false, self.es));
        None
    }

    fn woken(&mut self, host: &mut Host) -> Option<Duration> {
        let reading = self.inbox.lock().unwrap_or_else(PoisonError::into_inner).take();
        let mono = (self.mono)();
        if let Some(r) = reading
            && self.model.read(&r, (self.now)(), mono)
        {
            host.update(view(self.model.shown.as_ref(), self.model.claims(mono), self.es));
        }
        self.next()
    }

    fn tick(&mut self, host: &mut Host) -> Option<Duration> {
        let mono = (self.mono)();
        if self.model.tick((self.now)(), mono) {
            host.update(view(self.model.shown.as_ref(), self.model.claims(mono), self.es));
        }
        self.next()
    }

    fn action(&mut self, _host: &mut Host, id: &str) -> bool {
        if let Some((key, cmd)) = self.model.command(id) {
            self.source.command(key, cmd);
        }
        // A click on a session no longer shown (or a button its app disabled) is ours, just stale.
        id.split_once('.').is_some_and(|(n, _)| ["prev", "toggle", "next"].contains(&n))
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

/// The whole view: the shown session on the pill (when `claim`) and on the page, or "nothing
/// playing". The art goes on the pill too while the view stays under the host's 32 KiB.
pub fn view(shown: Option<&Shown>, claim: bool, es: bool) -> View {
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
    let np = NowPlaying {
        title: cut(&title_text),
        artist: (!artist.is_empty()).then(|| cut(artist)),
        art: art(48),
        position_s: Some(s.pos_ms.max(0) as f64 / 1000.0),
        duration_s: (p.duration_ms > 0).then(|| p.duration_ms as f64 / 1000.0),
        playing,
        rate: (playing && p.rate.is_finite() && p.rate > 0.0 && p.rate != 1.0).then_some(p.rate.clamp(MIN_RATE, MAX_RATE)),
        lyric_line: None,
        prev: on(p.controls.prev, Cmd::Prev),
        toggle: on(p.controls.toggle, Cmd::Toggle),
        next: on(p.controls.next, Cmd::Next),
    };
    let mut body = vec![node(Some(format!("np{}", s.epoch)), Kind::NowPlaying(np))];
    // An untitled track already shows the app's name as its title.
    if !untitled {
        body.push(text(&app, TextStyle::Caption, Tone::Tertiary));
    }
    let mut v = View { pages: vec![page(body)], ..base };
    // Sized apart (`,"pill":` joins them) rather than cloning the view: cheaper in code size.
    let len = |x: serde_json::Result<Vec<u8>>| x.map_or(usize::MAX, |b| b.len());
    let over = |v: &View, pill: Option<&Pill>| len(serde_json::to_vec(v)).saturating_add(pill.map_or(0, |p| len(serde_json::to_vec(p)).saturating_add(8))) > VIEW_BUDGET;
    let pill = claim.then(|| {
        let glyph = || node(None, Kind::Icon(Icon { glyph: "MusicNote".into(), tone: Tone::Neutral, size: 16, label: Some(alt.into()) }));
        let mut pill = Pill {
            relevance: if playing { PLAYING_RELEVANCE } else { PAUSED_RELEVANCE },
            leading: Some(art(24).map_or_else(glyph, |i| node(None, Kind::Image(i)))),
            center: Some(text(&title_text, TextStyle::Body, Tone::Neutral)),
            // Paused within the hold: the pill says so (a state change already republishes the view).
            trailing: (!playing).then(|| {
                node(None, Kind::Icon(Icon { glyph: "Pause".into(), tone: Tone::Tertiary, size: 16, label: Some((if es { "En pausa" } else { "Paused" }).into()) }))
            }),
            minimal: None,
            action: Some(Action::OpenPage { page: ID.into() }),
        };
        if over(&v, Some(&pill)) {
            pill.leading = Some(glyph());
        }
        pill
    });
    // Still over (art past the pipeline's cap, long texts): the page goes without it too.
    if over(&v, pill.as_ref())
        && let Kind::NowPlaying(np) = &mut v.pages[0].body[0].kind
    {
        np.art = None;
    }
    v.pill = pill;
    v
}

/// No SMTC off Windows: the page says nothing is playing.
#[cfg(not(windows))]
struct NoSource;

#[cfg(not(windows))]
impl Source for NoSource {
    fn start(&mut self, _: Inbox, _: Waker, _: Stop) {}
    fn command(&mut self, _: u64, _: Cmd) {}
}

pub fn run(link: Link) -> i32 {
    let hold = hold_ms(std::env::var("SHIMA_DEV").ok().as_deref(), std::env::var(HOLD_ENV).ok().as_deref());
    #[cfg(windows)]
    let source: Box<dyn Source> = Box::new(smtc::Smtc::default());
    #[cfg(not(windows))]
    let source: Box<dyn Source> = Box::new(NoSource);
    shima_plugin::serve(ID, env!("CARGO_PKG_VERSION"), Music::new(source, hold, wall_ms, mono_ms), link)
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
        let s = shown(Snap { art: Some(art_uri(9 * 1024)), title: "唱".repeat(300), ..playing(1) });
        let (size, v) = validated(&view(Some(&s), true, true));
        assert!(size <= MAX_VIEW_BYTES, "{size}");
        let pill = v.pill.unwrap();
        assert!(matches!(pill.leading.unwrap().kind, Kind::Image(_)), "the art fits twice");
        assert!(pill.trailing.is_none(), "no pause glyph while playing");
        let Kind::NowPlaying(np) = &v.pages[0].body[0].kind else { panic!() };
        assert_eq!((np.artist.as_deref(), np.next.as_deref(), np.toggle.as_deref()), (Some("Fixture"), None, Some("toggle.3")));
        assert!(np.art.is_some() && np.rate.is_none());
        // The largest art the pipeline lets through only fits once: the pill gets the glyph.
        let big = shown(Snap { art: Some(art_uri(model::MAX_ART_BYTES)), ..playing(1) });
        let (size, v) = validated(&view(Some(&big), true, true));
        assert!(size <= MAX_VIEW_BYTES && matches!(v.pill.unwrap().leading.unwrap().kind, Kind::Icon(_)));
        // Paused: a trailing pause glyph. Untitled: the app's name is the title, not repeated below.
        let paused = shown(Snap { playing: false, title: " ".into(), ..playing(1) });
        let (_, v) = validated(&view(Some(&paused), true, true));
        let Some(Node { kind: Kind::Icon(i), .. }) = v.pill.unwrap().trailing else { panic!("no pause glyph") };
        assert_eq!((i.glyph.as_str(), i.label.as_deref()), ("Pause", Some("En pausa")));
        assert_eq!(v.pages[0].body.len(), 1, "no caption repeating the app's name");
        // Nothing playing: no pill claim at all, the page says so.
        let (_, v) = validated(&view(None, false, true));
        assert!(v.pill.is_none() && matches!(v.pages[0].body[0].kind, Kind::Empty(_)));
    }

    #[test]
    fn hostile_titles_lose_their_control_characters_and_the_view_stays_under_the_cap() {
        let hostile = "\u{1}\"".repeat(2_000);
        let s = shown(Snap { title: hostile.clone(), artist: hostile.clone(), registered_name: Some(hostile), art: Some(art_uri(model::MAX_ART_BYTES)), ..playing(1) });
        let (size, v) = validated(&view(Some(&s), true, true));
        assert!(size <= MAX_VIEW_BYTES, "{size}");
        let Kind::NowPlaying(np) = &v.pages[0].body[0].kind else { panic!() };
        assert!(!np.title.chars().any(char::is_control) && np.title.len() == MAX_TEXT_BYTES);
        // Art past the pipeline's cap would not fit even once: the page goes without it too.
        let s = shown(Snap { art: Some(art_uri(24 * 1024)), ..s.snap.clone() });
        let (size, v) = validated(&view(Some(&s), true, true));
        let Kind::NowPlaying(np) = &v.pages[0].body[0].kind else { panic!() };
        assert!(size <= MAX_VIEW_BYTES && np.art.is_none() && v.pill.is_some(), "{size}");
    }

    #[test]
    fn the_built_in_publishes_on_changes_sends_controls_to_the_shown_session_and_gives_the_pill_back() {
        let fake = Fake::default();
        let out = Arc::new(Mutex::new(Vec::<u8>::new()));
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
        let (mut feed, link) = shima_plugin::link(Box::new(Out(out.clone())));
        let plugin = Music::new(Box::new(fake.clone()), 60_000, now, now);
        let t = std::thread::spawn(move || shima_plugin::serve(ID, "0", plugin, link));
        feed.send(br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"host":{"name":"t","version":"0"},"plugin":{"id":"music"},"capabilities":{},"locale":"es-PE","theme":"dark"}}"#).unwrap();
        feed.send(br#"{"jsonrpc":"2.0","method":"initialized"}"#).unwrap();
        let views = || -> Vec<View> {
            let o = out.lock().unwrap();
            String::from_utf8_lossy(&o)
                .lines()
                .filter(|l| l.contains("ui/update"))
                .map(|l| serde_json::from_value(serde_json::from_str::<serde_json::Value>(l).unwrap()["params"].take()).unwrap())
                .collect()
        };
        let wait = |n: usize| {
            let end = std::time::Instant::now() + Duration::from_secs(5);
            while views().len() < n && std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(5));
            }
            views()
        };
        let until_started = std::time::Instant::now() + Duration::from_secs(5);
        while fake.to_plugin.lock().unwrap().is_none() && std::time::Instant::now() < until_started {
            std::thread::sleep(Duration::from_millis(5));
        }
        fake.push(Reading { sessions: vec![playing(9)], current: Some(9) });
        let v = wait(2);
        let np_id = v[1].pages[0].body[0].id.clone().unwrap();
        let epoch = np_id.trim_start_matches("np");
        // The same reading again (a burst of events): nothing new.
        fake.push(Reading { sessions: vec![playing(9)], current: Some(9) });
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(views().len(), 2);
        feed.send(format!(r#"{{"jsonrpc":"2.0","id":2,"method":"action/invoke","params":{{"id":"toggle.{epoch}"}}}}"#).as_bytes()).unwrap();
        feed.send(br#"{"jsonrpc":"2.0","id":3,"method":"action/invoke","params":{"id":"toggle.999"}}"#).unwrap();
        // Paused, then the hold (60 s here) runs out: the view stops claiming the pill and the
        // clock owns it even with music first in the user's order.
        // Published once it lasts SETTLE_MS: the same reading again after it (the clock is the test's).
        fake.push(Reading { sessions: vec![Snap { playing: false, ..playing(9) }], current: Some(9) });
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(views().len(), 2, "not at once");
        NOW.fetch_add(model::SETTLE_MS, Ordering::AcqRel);
        fake.push(Reading { sessions: vec![Snap { playing: false, ..playing(9) }], current: Some(9) });
        let v = wait(3);
        assert_eq!(v[2].pill.as_ref().map(|p| p.relevance), Some(PAUSED_RELEVANCE));
        NOW.fetch_add(60_000, Ordering::AcqRel);
        fake.push(Reading { sessions: vec![Snap { playing: false, ..playing(9) }], current: Some(9) });
        let v = wait(4);
        let mut board = PillBoard::default();
        board.set_order(&[ID.into(), "clock".into()]);
        board.set("clock", Some(0), 0);
        board.set(ID, v[3].pill.as_ref().map(|p| p.relevance), 1);
        assert_eq!(board.owner().plugin, Some("clock"));
        assert_eq!(*fake.commands.lock().unwrap(), vec![(9, Cmd::Toggle)], "the stale id reached nothing");
        feed.close();
        assert_eq!(t.join().unwrap(), 0);
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while !fake.thread_ended.load(Ordering::Acquire) && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(fake.thread_ended.load(Ordering::Acquire), "the source's thread ends with the run");
        assert!(v.iter().all(|v| validated(v).0 <= MAX_VIEW_BYTES));
    }

    #[test]
    fn only_a_dev_run_may_shorten_the_hold() {
        assert_eq!(hold_ms(Some("1"), Some("8000")), 8_000);
        assert_eq!(hold_ms(None, Some("8000")), HOLD_MS);
        assert_eq!(hold_ms(Some("1"), Some("-5")), HOLD_MS);
    }
}
