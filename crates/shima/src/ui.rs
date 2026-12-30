//! What the live island shows and what a click on it does, without Windows: which surface is up
//! (closed pill, expanded page, alert banner, the first-use question of a URI scheme), its frame
//! from the core layout, the effect of a click and the mouse's hover intent. The island performs
//! the effects (Win32) and animates the shape; the tests here run on Linux with fake text metrics.

use crate::host::{Face, HOST_SOURCE, Health};
use crate::strings;
use shima_core::alerts::{Live, MuteFor};
use shima_core::layout::{self, Anim, BannerState, Body, Ctx, Frame, NodeBox, Target, TextMeasure};
use shima_core::pill::Owner;
use shima_core::theme::Theme;
use shima_core::time::{Clock, LocalFormat};
use shima_core::view::{Action, Page, Tone};
use std::collections::HashMap;

/// Source of the control pipe's dev-only `raise`.
pub const DEV_SOURCE: &str = "@dev";
/// How long "Posponer" puts an alert off.
pub const SNOOZE_MS: i64 = 15 * 60_000;
/// After the mouse leaves, how long the island waits before it closes what the hover opened.
pub const LEAVE_GRACE_MS: u32 = 300;
/// The same while the first-use question is up: it is shorter than the page it came from, and if
/// Windows counts that as a leave under a still pointer the question must not cancel itself.
pub const CONFIRM_GRACE_MS: u32 = 1_500;
/// A node changing on screen restarts its bounded animation (pulse, sweep) at most this often.
pub const RESTART_GAP_MS: i64 = 60_000;

/// Since when each node on screen animates, by [`layout::Anim::changed`] key (monotonic ms).
/// A node that changes on screen starts its pulse or sweep again, but at most once per
/// [`RESTART_GAP_MS`]: a plugin updating a pulsing dot every second must not keep the island
/// drawing frames for ever.
#[derive(Clone, Debug, Default)]
pub struct NodeClock {
    t0: HashMap<String, i64>,
    restarted: HashMap<String, i64>,
}

impl NodeClock {
    /// `keys` changed on screen at `now_ms`.
    pub fn changed(&mut self, keys: impl IntoIterator<Item = String>, now_ms: i64) {
        // Past the longest bounded animation an entry changes nothing: keep the maps small.
        self.t0.retain(|_, t| now_ms - *t < layout::INDETERMINATE_MS);
        self.restarted.retain(|_, t| now_ms - *t < RESTART_GAP_MS);
        for k in keys {
            if !self.restarted.contains_key(&k) {
                self.restarted.insert(k.clone(), now_ms);
                self.t0.insert(k, now_ms);
            }
        }
    }

    /// A new surface appeared: what is on it counts from its appearance (the restart budget
    /// stays).
    pub fn appeared(&mut self) {
        self.t0.clear();
    }

    /// Ms since each node restarted, for [`layout::Anim::changed`].
    pub fn ages(&self, now_ms: i64) -> HashMap<String, i64> {
        self.t0.iter().map(|(k, t)| (k.clone(), now_ms - t)).collect()
    }
}

/// Hover intent (D22): the island opens only once the pointer rests on it for the system's hover
/// time, and closes a short grace after it leaves. A pass on the way to the browser's tabs
/// neither opens it nor starts on-demand plugins (those start on a real expand only).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Intent {
    #[default]
    Out,
    /// Over the island, not resting yet.
    Arriving,
    In,
    /// Left; closes when the grace runs out unless the pointer comes back.
    Leaving,
}

/// What the island does after an [`Intent`] transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntentStep {
    None,
    /// Wait for the hover time (TME_HOVER, or a timer when the pipe hovers).
    WaitHover,
    /// The hover settled: [`Ui::enter`].
    Enter,
    /// Back within the grace: keep everything open.
    CancelGrace,
    /// Arm the [`leave_grace_ms`] timer.
    StartGrace,
    /// The grace ran out: [`Ui::leave`].
    Leave,
}

impl Intent {
    /// The pointer moved over the island.
    pub fn moved(&mut self) -> IntentStep {
        let (next, step) = match *self {
            Intent::Out => (Intent::Arriving, IntentStep::WaitHover),
            Intent::Leaving => (Intent::In, IntentStep::CancelGrace),
            same => (same, IntentStep::None),
        };
        *self = next;
        step
    }

    /// It rested for the hover time.
    pub fn rested(&mut self) -> IntentStep {
        if *self != Intent::Arriving {
            return IntentStep::None;
        }
        *self = Intent::In;
        IntentStep::Enter
    }

    /// It left the island.
    pub fn left(&mut self) -> IntentStep {
        match *self {
            Intent::Arriving => {
                *self = Intent::Out;
                IntentStep::None
            }
            Intent::In => {
                *self = Intent::Leaving;
                IntentStep::StartGrace
            }
            _ => IntentStep::None,
        }
    }

    pub fn grace_over(&mut self) -> IntentStep {
        if *self != Intent::Leaving {
            return IntentStep::None;
        }
        *self = Intent::Out;
        IntentStep::Leave
    }

    /// A click before the hover time ran out: clicking is intent enough, so the island counts the
    /// pointer as resting ([`Ui::touched`]) and its leave closes what the click opened. Returns
    /// whether that happened.
    pub fn clicked(&mut self) -> bool {
        let early = *self == Intent::Arriving;
        if early {
            *self = Intent::In;
        }
        early
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Pill,
    Page,
    Banner,
    Confirm,
}

impl Surface {
    pub fn as_str(self) -> &'static str {
        match self {
            Surface::Pill => "pill",
            Surface::Page => "page",
            Surface::Banner => "banner",
            Surface::Confirm => "confirm",
        }
    }
}

/// An `open_uri` waiting for the user's first-use answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub plugin: String,
    pub name: String,
    pub scheme: String,
    pub uri: String,
}

/// How a banner's alert is told apart from the next one (`<source>/<key>`): a click counts only
/// for the alert whose frame the user saw.
pub fn banner_id(l: &Live) -> String {
    format!("{}/{}", l.plugin, l.spec.key)
}

/// Whether a new shape size shows at once instead of springing to it. `content`: the change came
/// from a plugin update or a timer, not from the user; `settled`: the user's own spring (opening,
/// a tab) is over. New content on the page already on screen only repaints: a spring fades the
/// content out and back in, and a polled page whose height flips read as flicker on every poll.
/// Mid-spring it retargets instead, so an opening is never cut short.
pub fn snaps(before: (Surface, Option<&str>), after: (Surface, Option<&str>), content: bool, settled: bool) -> bool {
    content && settled && after.0 == Surface::Page && before == after
}

/// How long the hover intent waits after a leave on `surface`.
pub fn leave_grace_ms(surface: Surface) -> u32 {
    if surface == Surface::Confirm { CONFIRM_GRACE_MS } else { LEAVE_GRACE_MS }
}

/// Whether the island, looking at the cursor after its shape changed (Windows sends no message
/// for that), counts the pointer as gone: `over` its window or not, `tracking` its leave. Only a
/// leave is made up, never an arrival: a still pointer the island grew under made no move toward
/// it, so it neither opens a page nor holds a banner until it really moves. A click that shrank
/// the surface (the question, a shorter page) under a pointer still at `click_at` is not a leave
/// either: Windows' own WM_MOUSELEAVE comes with its first move, since TME_LEAVE stays armed.
pub fn pointer_left(over: bool, tracking: bool, click_at: Option<(i32, i32)>, cursor: (i32, i32)) -> bool {
    !over && tracking && click_at != Some(cursor)
}

/// The island's interaction state (the shape's animation lives in the island).
#[derive(Clone, Debug, Default)]
pub struct Ui {
    pub expanded: bool,
    /// Opened by the pipe's `expand`: a leave doesn't close it until the mouse has been on it (it
    /// is then the mouse's, like every page a hover or a click opened).
    pub pinned: bool,
    /// The mouse is over the island (a banner then shows its actions).
    pub hovering: bool,
    pub mute_menu: bool,
    /// Box id under the mouse.
    pub hover: Option<String>,
    /// Plugin whose tab is open.
    pub tab: Option<String>,
    /// Page shown per plugin (`open_page`, or a click on its open tab), else its first.
    pub pages: HashMap<String, String>,
    pub question: Option<Question>,
}

/// Everything else a frame depends on.
pub struct Scene<'a> {
    pub faces: &'a [Face<'a>],
    pub owner: Owner<'a>,
    /// The alert on the banner and how many wait behind it.
    pub banner: Option<(&'a Live, usize)>,
    /// Live alerts off the banner (the pill's badge).
    pub listed: usize,
    pub clock: Clock,
    /// How the clock and dates read (Windows' formats in the island).
    pub local: &'a dyn LocalFormat,
    pub theme: &'a Theme,
    pub measure: &'a dyn TextMeasure,
    /// See [`Ctx::anim`].
    pub anim: Option<Anim<'a>>,
}

/// What a click asks of the island.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    None,
    /// Only the interaction state changed: compose again.
    Redraw,
    /// Expanded (the island starts on-demand plugins and animates).
    Expand,
    OpenUrl {
        plugin: String,
        url: String,
    },
    /// `remember`: the scheme the user just confirmed, to keep in the plugin's consent record.
    OpenUri {
        plugin: String,
        uri: String,
        remember: Option<String>,
    },
    Copy {
        plugin: String,
        text: String,
        sensitive: bool,
    },
    Invoke {
        plugin: String,
        id: String,
    },
    /// Open shima-settings, on this plugin when given.
    Settings {
        open: Option<String>,
    },
    Dismiss {
        plugin: String,
        key: String,
    },
    Snooze {
        plugin: String,
        key: String,
    },
    Mute {
        plugin: String,
        key: String,
        for_: MuteFor,
    },
}

fn scheme_of(uri: &str) -> &str {
    uri.split_once(':').map_or("", |(s, _)| s)
}

impl Ui {
    pub fn surface(&self, s: &Scene) -> Surface {
        match () {
            _ if self.question.is_some() => Surface::Confirm,
            _ if self.expanded => Surface::Page,
            _ if s.banner.is_some() => Surface::Banner,
            _ => Surface::Pill,
        }
    }

    /// Index of the open tab: the chosen plugin, else the first ([`Self::expand`] chooses the
    /// pill's owner).
    pub fn active(&self, faces: &[Face]) -> Option<usize> {
        let chosen = self.tab.as_deref().and_then(|id| faces.iter().position(|f| f.id == id));
        (!faces.is_empty()).then(|| chosen.unwrap_or(0))
    }

    fn page_of<'v>(&self, f: &Face<'v>) -> Option<&'v Page> {
        let pages = &f.view?.pages;
        self.pages.get(f.id).and_then(|id| pages.iter().find(|p| &p.id == id)).or(pages.first())
    }

    /// The plugin whose page is on screen (for `host/visibility`).
    pub fn visible_plugin<'f>(&self, s: &Scene<'f>) -> Option<&'f str> {
        (self.surface(s) == Surface::Page).then(|| self.active(s.faces).map(|i| s.faces[i].id)).flatten()
    }

    /// The surface and its frame.
    pub fn compose(&self, s: &Scene) -> (Surface, Frame) {
        let surface = self.surface(s);
        let lang = strings::lang();
        let ctx =
            |received_ms: i64| Ctx { theme: s.theme, measure: s.measure, clock: s.clock, local: s.local, received_ms, lang, hover: self.hover.as_deref(), anim: s.anim };
        let frame = match surface {
            Surface::Pill => {
                let face = s.owner.plugin.and_then(|p| s.faces.iter().find(|f| f.id == p));
                layout::pill(face.and_then(|f| f.view), s.owner.others, s.listed, &ctx(face.map_or(0, |f| f.received_ms)))
            }
            Surface::Page => self.page(s, ctx),
            Surface::Banner => {
                let (live, waiting) = s.banner.expect("banner surface has an alert");
                let mutable = live.plugin != HOST_SOURCE && live.plugin != DEV_SOURCE;
                layout::banner(&live.spec, waiting, BannerState { expanded: self.hovering, mute_menu: self.mute_menu, mutable }, &ctx(0))
            }
            Surface::Confirm => {
                let q = self.question.as_ref().expect("confirm surface has a question");
                let slashes = q.uri.split_once(':').is_some_and(|(_, rest)| rest.starts_with("//"));
                let shown = format!("{}:{}", q.scheme, if slashes { "//" } else { "" });
                layout::confirm(&strings::scheme_question(lang, &shown, &q.name), &strings::scheme_note(lang), &ctx(0))
            }
        };
        (surface, frame)
    }

    fn page<'c>(&self, s: &Scene, ctx: impl Fn(i64) -> Ctx<'c>) -> Frame {
        let l = strings::lang();
        let Some(active) = self.active(s.faces) else {
            return layout::page(&[], 0, Body::Empty { glyph: "Puzzle", tone: Tone::Tertiary, text: &strings::no_plugins(l) }, &ctx(0));
        };
        let tabs: Vec<_> =
            s.faces.iter().enumerate().map(|(i, f)| layout::plugin_tab(f.id, f.name, f.view, (i == active).then(|| self.page_of(f)).flatten(), f.svg.clone())).collect();
        let f = &s.faces[active];
        let empty = |glyph, text: &str| layout::page(&tabs, active, Body::Empty { glyph, tone: Tone::Tertiary, text }, &ctx(f.received_ms));
        match (f.health, f.view, self.page_of(f)) {
            (Health::Running, Some(view), Some(page)) => {
                let stale = view.stale_after_s.is_some_and(|st| s.clock.now_ms - f.received_ms >= i64::from(st) * 1000);
                layout::page(&tabs, active, Body::Page { view, page, stale }, &ctx(f.received_ms))
            }
            (Health::Running, Some(_), None) => empty("Info", &strings::no_expanded_view(l, f.name)),
            (Health::Running | Health::Starting, None, _) | (Health::Starting, Some(_), _) => empty("Processing", &strings::starting(l, f.name)),
            (Health::Restarting, ..) => empty("Sync", &strings::restarting(l, f.name)),
            // The banner's crit glyph and tone: a failure reads the same wherever it shows.
            (Health::Failed, ..) => {
                layout::page(&tabs, active, Body::Empty { glyph: "Error", tone: Tone::Crit, text: &strings::plugin_failed(l, f.name) }, &ctx(f.received_ms))
            }
            (Health::NeedsSettings, ..) => empty("Settings", &strings::needs_settings_page(l, f.name)),
            (Health::Stopped, ..) => empty("Puzzle", &strings::stopped(l)),
        }
    }

    /// When the visible page turns stale (it then shows "desactualizado").
    pub fn stale_at(&self, s: &Scene) -> Option<i64> {
        let f = &s.faces[self.active(s.faces)?];
        let at = f.received_ms + i64::from(f.view?.stale_after_s?) * 1000;
        (self.surface(s) == Surface::Page && at > s.clock.now_ms).then_some(at)
    }

    /// Open the expanded view, on `plugin`'s tab when given; `pin`: the pipe's `expand`, which a
    /// leave doesn't close. Everything the mouse opens (hover, banner, `open_page`) closes on leave.
    pub fn expand(&mut self, plugin: Option<&str>, pin: bool) -> Effect {
        if let Some(p) = plugin {
            self.tab = Some(p.to_owned());
        }
        self.pinned |= pin;
        if self.expanded {
            return Effect::Redraw;
        }
        self.expanded = true;
        Effect::Expand
    }

    pub fn collapse(&mut self) {
        (self.expanded, self.pinned, self.mute_menu, self.question) = (false, false, false, None);
    }

    /// The mouse acted on the island before its hover settled ([`Intent::clicked`]): it is over
    /// it, and a pinned page becomes the mouse's.
    pub fn touched(&mut self) {
        (self.hovering, self.pinned) = (true, false);
    }

    /// The mouse came in: a closed pill opens on its owner's tab (its `open_page` if it has one),
    /// a banner shows its actions, and a pinned page becomes the mouse's (leaving it closes it:
    /// the way back to the pill from the pipe's `expand`).
    pub fn enter(&mut self, s: &Scene) -> Effect {
        (self.hovering, self.pinned) = (true, false);
        match self.surface(s) {
            Surface::Pill => {
                let owner = s.owner.plugin.and_then(|p| s.faces.iter().find(|f| f.id == p));
                if let Some(f) = owner
                    && let Some(Action::OpenPage { page }) = f.view.and_then(|v| v.pill.as_ref()).and_then(|p| p.action.as_ref())
                {
                    self.pages.insert(f.id.to_owned(), page.clone());
                }
                self.expand(owner.map(|f| f.id), false)
            }
            _ => Effect::Redraw,
        }
    }

    /// The mouse left: what it opened closes, and an unanswered question counts as Cancel.
    pub fn leave(&mut self) {
        (self.hovering, self.hover, self.mute_menu, self.question) = (false, None, false, None);
        if !self.pinned {
            self.expanded = false;
        }
    }

    /// A click on `b` (a box of the frame of `surface`, which showed the banner alert `shown`).
    /// `confirmed(plugin, scheme)`: the user already let that plugin open that scheme.
    pub fn click(&mut self, b: &NodeBox, surface: Surface, shown: Option<&str>, s: &Scene, confirmed: impl Fn(&str, &str) -> bool) -> Effect {
        let Some(target) = &b.target else { return Effect::None };
        if surface == Surface::Banner && s.banner.map(|(l, _)| banner_id(l)).as_deref() != shown {
            // Its time ran out or another alert took over since that frame: the click was meant
            // for an alert that is gone (never mute, dismiss or act on the new one).
            self.mute_menu = false;
            return Effect::Redraw;
        }
        let alert = s.banner.filter(|_| surface == Surface::Banner).map(|(l, _)| (l.plugin.clone(), l.spec.key.clone()));
        match target {
            Target::Tab(i) => {
                let Some(f) = s.faces.get(*i) else { return Effect::None };
                let pages = f.view.map_or(&[][..], |v| &v.pages[..]);
                if self.active(s.faces) == Some(*i) && pages.len() > 1 {
                    // Several pages: a click on the open tab shows the next one.
                    let cur = self.page_of(f).and_then(|p| pages.iter().position(|q| q.id == p.id)).unwrap_or(0);
                    self.pages.insert(f.id.to_owned(), pages[(cur + 1) % pages.len()].id.clone());
                }
                self.tab = Some(f.id.to_owned());
                Effect::Redraw
            }
            Target::Settings => Effect::Settings { open: None },
            Target::OpenAlert => {
                let Some((plugin, key)) = alert else { return Effect::None };
                if plugin != HOST_SOURCE {
                    return self.expand(Some(&plugin), false);
                }
                // A host alert is about the plugin named after the dot of its key; missing
                // settings are fixed in shima-settings, a failure is read on its tab.
                match key.split_once('.') {
                    Some(("settings", id)) => Effect::Settings { open: Some(id.to_owned()) },
                    Some((_, id)) => self.expand(Some(id), false),
                    None => Effect::None,
                }
            }
            Target::MuteMenu => {
                self.mute_menu = true;
                Effect::Redraw
            }
            Target::Back => {
                self.mute_menu = false;
                Effect::Redraw
            }
            Target::Snooze | Target::Dismiss | Target::Mute(_) => {
                self.mute_menu = false;
                let Some((plugin, key)) = alert else { return Effect::None };
                match target {
                    Target::Snooze => Effect::Snooze { plugin, key },
                    Target::Mute(f) => Effect::Mute { plugin, key, for_: *f },
                    _ => Effect::Dismiss { plugin, key },
                }
            }
            Target::Confirm(open) => {
                let Some(q) = self.question.take() else { return Effect::None };
                if *open { Effect::OpenUri { plugin: q.plugin, uri: q.uri, remember: Some(q.scheme) } } else { Effect::Redraw }
            }
            Target::Action(a) => {
                let plugin = match surface {
                    Surface::Banner => alert.map(|(p, _)| p),
                    Surface::Page => self.active(s.faces).map(|i| s.faces[i].id.to_owned()),
                    _ => None,
                };
                let Some(plugin) = plugin else { return Effect::None };
                self.action(plugin, a, s, confirmed)
            }
        }
    }

    fn action(&mut self, plugin: String, a: &Action, s: &Scene, confirmed: impl Fn(&str, &str) -> bool) -> Effect {
        match a {
            Action::OpenUrl { url } => Effect::OpenUrl { plugin, url: url.clone() },
            Action::OpenUri { uri } if confirmed(&plugin, scheme_of(uri)) => Effect::OpenUri { plugin, uri: uri.clone(), remember: None },
            Action::OpenUri { uri } => {
                let name = s.faces.iter().find(|f| f.id == plugin).map_or(plugin.clone(), |f| f.name.to_owned());
                self.question = Some(Question { plugin, name, scheme: scheme_of(uri).to_ascii_lowercase(), uri: uri.clone() });
                Effect::Redraw
            }
            Action::Copy { text_to_copy, sensitive } => Effect::Copy { plugin, text: text_to_copy.clone(), sensitive: *sensitive },
            Action::Command { id } => Effect::Invoke { plugin, id: id.clone() },
            Action::OpenPage { page } => {
                self.pages.insert(plugin.clone(), page.clone());
                self.expand(Some(&plugin), false)
            }
            // Host verbs are banner controls (layout::Target); elsewhere they do nothing.
            Action::Host { .. } => Effect::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use shima_core::alerts::{AlertQueue, Presence};
    use shima_core::layout::fake::FakeMeasure;
    use shima_core::layout::{BANNER_OPEN_ID, CONFIRM_OPEN_ID, SETTINGS_ID};
    use shima_core::pill::PillBoard;
    use shima_core::time::Plain;
    use shima_core::validate::parse_view;
    use shima_core::view::View;

    const NOW: i64 = 1_800_000_000_000;

    fn view(v: serde_json::Value) -> View {
        parse_view(&serde_json::to_vec(&v).unwrap(), Some(&["demo"])).unwrap().view
    }

    fn hello() -> View {
        view(json!({"shima": "view/1", "rev": 1, "stale_after_s": 60, "pill": {"relevance": 10, "center": {"type": "text", "text": "Hola"}},
            "pages": [{"id": "main", "title": "Hello", "body": [
                {"type": "button", "id": "open", "text": "Abrir", "action": {"kind": "open_uri", "uri": "demo://x"}},
                {"type": "button", "id": "reset", "text": "Reiniciar", "action": {"kind": "command", "id": "hello.reset"}}]}]}))
    }

    struct World {
        views: Vec<View>,
        pills: PillBoard,
        theme: Theme,
    }

    impl World {
        fn new() -> Self {
            let mut pills = PillBoard::default();
            pills.set("hello", Some(10), NOW);
            pills.set("other", Some(5), NOW);
            let other =
                view(json!({"shima": "view/1", "rev": 1, "pill": {"relevance": 5, "center": {"type": "text", "text": "x"}}, "pages": [{"id": "o", "title": "O"}]}));
            World { views: vec![hello(), other], pills, theme: Theme::dark() }
        }

        fn faces(&self, health: Health) -> Vec<Face<'_>> {
            vec![
                Face { id: "hello", name: "Hello", health: Health::Running, view: Some(&self.views[0]), received_ms: NOW, svg: None },
                Face { id: "other", name: "Other", health, view: Some(&self.views[1]), received_ms: NOW, svg: None },
            ]
        }
    }

    fn scene<'a>(w: &'a World, alerts: &'a mut AlertQueue, faces: &'a [Face<'a>], now: i64) -> Scene<'a> {
        let banner = alerts.banner(now, 12 * 60, Presence::Free);
        Scene {
            faces,
            owner: w.pills.owner(),
            banner,
            listed: 0,
            clock: Clock { now_ms: now, utc_offset_min: -300 },
            local: &Plain,
            theme: &w.theme,
            measure: &FakeMeasure,
            anim: None,
        }
    }

    fn click(ui: &mut Ui, s: &Scene, id: &str, confirmed: bool) -> Effect {
        let (surface, frame) = ui.compose(s);
        let b = frame.boxes.iter().find(|b| b.id == id).unwrap_or_else(|| panic!("no box {id} on {surface:?}")).clone();
        let shown = s.banner.map(|(l, _)| banner_id(l));
        ui.click(&b, surface, shown.as_deref(), s, |_, _| confirmed)
    }

    #[test]
    fn a_click_on_a_banner_that_changed_since_its_frame_acts_on_neither_alert() {
        let (w, mut q) = (World::new(), AlertQueue::default());
        alert(&mut q, "hello", "a", "warn");
        alert(&mut q, "other", "b", "warn");
        let faces = w.faces(Health::Running);
        let mut ui = Ui { hovering: true, ..Ui::default() };
        let s = scene(&w, &mut q, &faces, NOW);
        let shown = s.banner.map(|(l, _)| banner_id(l));
        assert_eq!(click(&mut ui, &s, "banner:mute", true), Effect::Redraw);
        let (_, menu) = ui.compose(&s);
        let forever = menu.boxes.iter().find(|b| b.id == "banner:mute-forever").expect("A's mute menu").clone();
        // A's time runs out between the two clicks: the island now holds B.
        let s = scene(&w, &mut q, &faces, NOW + shima_core::alerts::MIN_BANNER_MS);
        assert_eq!(s.banner.map(|(l, _)| banner_id(l)).as_deref(), Some("other/b"));
        assert_eq!(ui.click(&forever, Surface::Banner, shown.as_deref(), &s, |_, _| true), Effect::Redraw);
        assert!(!ui.mute_menu, "B shows without A's menu");
    }

    #[test]
    fn a_pulse_restarts_only_for_its_own_change_and_at_most_once_a_minute() {
        let pill = |dot: &str, text: &str, rev: u64| {
            view(json!({"shima": "view/1", "rev": rev, "pill": {"relevance": 10,
                "leading": {"type": "dot", "tone": "ok", "pulse": true, "label": dot}, "center": {"type": "text", "text": text}}}))
        };
        let theme = Theme::dark();
        for dot_changes in [false, true] {
            let (mut slot, mut nodes) = (shima_core::diff::ViewSlot::default(), NodeClock::default());
            // A new snapshot every second: "0 %", "1 %", "2 %" (and a new dot label each time).
            for s in 0..3u64 {
                let dot = if dot_changes { format!("estado {s}") } else { "estado".into() };
                let d = slot.apply(pill(&dot, &format!("{s} %"), s + 1), NOW).unwrap();
                nodes.changed(d.pill_nodes, s as i64 * 1000);
            }
            // Three 900 ms pulses from the first snapshot are over at 2.7 s.
            let now = 2_701;
            let ages = nodes.ages(now);
            let clock = Clock { now_ms: NOW, utc_offset_min: -300 };
            let ctx = Ctx {
                theme: &theme,
                measure: &FakeMeasure,
                clock,
                local: &Plain,
                received_ms: NOW,
                lang: strings::lang(),
                hover: None,
                anim: Some(Anim { t: now, changed: &ages }),
            };
            assert!(!layout::pill(slot.view.as_ref(), 0, 0, &ctx).animating, "dot_changes={dot_changes}");
        }
    }

    #[test]
    fn hover_opens_the_owners_tab_and_leaving_closes_it() {
        let (w, mut q) = (World::new(), AlertQueue::default());
        let faces = w.faces(Health::Running);
        let s = scene(&w, &mut q, &faces, NOW);
        let mut ui = Ui::default();
        assert_eq!(ui.compose(&s).0, Surface::Pill);
        assert_eq!(ui.enter(&s), Effect::Expand);
        assert_eq!((ui.surface(&s), ui.visible_plugin(&s)), (Surface::Page, Some("hello")));
        ui.leave();
        assert_eq!(ui.surface(&s), Surface::Pill);
    }

    #[test]
    fn a_banner_clicked_before_the_hover_settled_closes_its_page_on_leave() {
        // F5c: a banner clicked before the hover time ran out (not hovering yet) opened a page no
        // leave closed.
        let (w, mut q) = (World::new(), AlertQueue::default());
        alert(&mut q, "hello", "disk", "warn");
        let faces = w.faces(Health::Running);
        let s = scene(&w, &mut q, &faces, NOW);
        let mut ui = Ui::default();
        assert_eq!(click(&mut ui, &s, BANNER_OPEN_ID, true), Effect::Expand);
        ui.leave();
        assert_eq!(ui.surface(&s), Surface::Banner);
    }

    #[test]
    fn a_click_that_shrank_the_island_under_a_still_pointer_is_not_a_leave() {
        // F5c: the question (shorter than its page) cancelled itself once its spring settled.
        assert!(!pointer_left(false, true, Some((10, 20)), (10, 20)), "not moved since the click");
        assert!(pointer_left(false, true, Some((10, 20)), (11, 20)), "moved");
        assert!(pointer_left(false, true, None, (10, 20)), "no click");
        assert!(leave_grace_ms(Surface::Confirm) > leave_grace_ms(Surface::Page));
    }

    #[test]
    fn a_still_pointer_the_island_grew_under_is_not_a_hover() {
        // F5c pc-island: the island growing under a resting cursor counted as a hover, opened the
        // page by itself and started onDemand plugins.
        assert!(!pointer_left(true, false, None, (10, 20)));
        assert!(!pointer_left(true, true, None, (10, 20)));
    }

    #[test]
    fn the_pipes_expand_stays_until_the_mouse_has_been_on_it() {
        let (w, mut q) = (World::new(), AlertQueue::default());
        let faces = w.faces(Health::Running);
        let s = scene(&w, &mut q, &faces, NOW);
        let mut ui = Ui::default();
        ui.expand(Some("hello"), true);
        click(&mut ui, &s, "tab:other", true);
        ui.leave();
        assert_eq!(ui.surface(&s), Surface::Page, "pinned");
        assert_eq!(ui.enter(&s), Effect::Redraw);
        ui.leave();
        assert_eq!(ui.surface(&s), Surface::Pill, "hovered, then left");
        ui.expand(None, true);
        ui.touched();
        ui.leave();
        assert_eq!(ui.surface(&s), Surface::Pill, "clicked before the hover settled, then left");
    }

    #[test]
    fn only_a_plugins_update_of_the_page_on_screen_skips_the_spring() {
        let page = (Surface::Page, Some("homelab"));
        assert!(snaps(page, page, true, true));
        assert!(!snaps(page, page, true, false), "the user's spring (opening, a tab) is still running");
        assert!(!snaps(page, page, false, true), "the user's click on the page springs");
        assert!(!snaps((Surface::Page, Some("music")), page, true, true), "another tab");
        assert!(!snaps((Surface::Pill, None), page, true, true), "the page appearing");
        assert!(!snaps((Surface::Pill, None), (Surface::Pill, None), true, true), "the pill keeps its spring");
    }

    #[test]
    fn a_first_use_scheme_asks_in_the_island_then_opens_and_is_remembered() {
        let (w, mut q) = (World::new(), AlertQueue::default());
        let faces = w.faces(Health::Running);
        let s = scene(&w, &mut q, &faces, NOW);
        let mut ui = Ui::default();
        ui.expand(Some("hello"), false);
        assert_eq!(click(&mut ui, &s, "open", false), Effect::Redraw);
        assert_eq!(ui.compose(&s).0, Surface::Confirm);
        assert_eq!(click(&mut ui, &s, CONFIRM_OPEN_ID, false), Effect::OpenUri { plugin: "hello".into(), uri: "demo://x".into(), remember: Some("demo".into()) });
        assert_eq!(ui.compose(&s).0, Surface::Page);
        assert_eq!(click(&mut ui, &s, "open", true), Effect::OpenUri { plugin: "hello".into(), uri: "demo://x".into(), remember: None });
        assert_eq!(click(&mut ui, &s, "reset", true), Effect::Invoke { plugin: "hello".into(), id: "hello.reset".into() });
        assert_eq!(click(&mut ui, &s, SETTINGS_ID, true), Effect::Settings { open: None });
    }

    #[test]
    fn tabs_show_each_plugins_state_and_the_stale_mark() {
        let (w, mut q) = (World::new(), AlertQueue::default());
        let faces = w.faces(Health::Failed);
        let s = scene(&w, &mut q, &faces, NOW + 61_000);
        let mut ui = Ui::default();
        ui.expand(Some("hello"), false);
        let texts = |f: &Frame| f.prims.iter().filter_map(|p| if let layout::Prim::Text { text, .. } = p { Some(text.clone()) } else { None }).collect::<Vec<_>>();
        assert!(texts(&ui.compose(&s).1).contains(&"desactualizado".into()));
        assert_eq!(click(&mut ui, &s, "tab:other", true), Effect::Redraw);
        assert!(texts(&ui.compose(&s).1).iter().any(|t| t == "El plugin «Other» falló"));
        assert_eq!(ui.visible_plugin(&s), Some("other"));
    }

    fn alert(q: &mut AlertQueue, source: &str, key: &str, severity: &str) {
        q.raise(source, 0, serde_json::from_value(json!({"key": key, "severity": severity, "title": "t"})).unwrap(), &[], NOW);
    }

    #[test]
    fn the_banner_maps_its_controls_to_the_alert_and_only_a_plugin_alert_offers_mute() {
        let (w, mut q) = (World::new(), AlertQueue::default());
        alert(&mut q, "hello", "disk", "warn");
        let faces = w.faces(Health::Running);
        let s = scene(&w, &mut q, &faces, NOW);
        let mut ui = Ui { hovering: true, ..Ui::default() };
        assert_eq!(click(&mut ui, &s, "banner:mute", true), Effect::Redraw);
        let muted = Effect::Mute { plugin: "hello".into(), key: "disk".into(), for_: MuteFor::EightHours };
        assert_eq!(click(&mut ui, &s, "banner:mute-8h", true), muted);
        assert_eq!(click(&mut ui, &s, "banner:snooze", true), Effect::Snooze { plugin: "hello".into(), key: "disk".into() });
        let mut q = AlertQueue::default();
        alert(&mut q, HOST_SOURCE, "failed.other", "warn");
        let s = scene(&w, &mut q, &faces, NOW);
        assert!(!ui.compose(&s).1.boxes.iter().any(|b| b.id == "banner:mute"), "the host keeps no mute rules");
    }

    #[test]
    fn an_alert_command_action_invokes_the_plugin_with_its_opaque_command_id() {
        let (w, mut q) = (World::new(), AlertQueue::default());
        let a = json!({"key": "job", "severity": "warn", "title": "t", "actions": [{"id": "retry", "text": "Retry", "kind": "command", "command": "job:retry/42"}]});
        let spec = shima_core::validate::parse_alert(&serde_json::to_vec(&a).unwrap(), None).unwrap();
        q.raise("hello", 0, spec, &[], NOW);
        let faces = w.faces(Health::Running);
        let s = scene(&w, &mut q, &faces, NOW);
        let mut ui = Ui { hovering: true, ..Ui::default() };
        assert_eq!(click(&mut ui, &s, "action:retry", true), Effect::Invoke { plugin: "hello".into(), id: "job:retry/42".into() });
    }

    #[test]
    fn a_host_alert_opens_the_failed_plugins_tab_or_the_missing_settings() {
        let (w, mut q) = (World::new(), AlertQueue::default());
        alert(&mut q, HOST_SOURCE, "failed.other", "warn");
        let faces = w.faces(Health::Failed);
        let s = scene(&w, &mut q, &faces, NOW);
        let mut ui = Ui::default();
        assert_eq!(click(&mut ui, &s, BANNER_OPEN_ID, true), Effect::Expand);
        assert_eq!(ui.visible_plugin(&s), Some("other"));
        let mut q = AlertQueue::default();
        alert(&mut q, HOST_SOURCE, "settings.other", "warn");
        let s = scene(&w, &mut q, &faces, NOW);
        let mut ui = Ui::default();
        assert_eq!(click(&mut ui, &s, BANNER_OPEN_ID, true), Effect::Settings { open: Some("other".into()) });
    }

    #[test]
    fn a_passing_pointer_opens_nothing_and_a_resting_one_opens_until_the_grace_after_it_leaves() {
        let mut i = Intent::default();
        assert_eq!((i.moved(), i.left(), i.rested()), (IntentStep::WaitHover, IntentStep::None, IntentStep::None), "a pass never enters");
        assert_eq!((i.moved(), i.moved(), i.rested()), (IntentStep::WaitHover, IntentStep::None, IntentStep::Enter));
        assert_eq!((i.left(), i.moved()), (IntentStep::StartGrace, IntentStep::CancelGrace), "back within the grace: stays open");
        assert_eq!((i.grace_over(), i.left(), i.grace_over()), (IntentStep::None, IntentStep::StartGrace, IntentStep::Leave));
        assert_eq!(i, Intent::Out);
        // A click before the hover time: resting from now on, so its leave starts the grace.
        assert_eq!((i.clicked(), i.moved(), i.clicked(), i.left()), (false, IntentStep::WaitHover, true, IntentStep::StartGrace));
    }
}
