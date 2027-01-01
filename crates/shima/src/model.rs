//! Portable island core: shapes and their spring animation, control-pipe protocol, command
//! line. What the island shows and how clicks act is `crate::ui`.
//!
//! No Windows types here, so everything is unit-tested on Linux (`cargo test`). The Windows
//! island (`crate::island`) only turns these numbers into a window region and Direct2D drawing.

use crate::ui::Surface;
use shima_core::alerts::Presence;
use shima_core::layout::{BANNER_H, BANNER_W, PAGE_MAX_H, PAGE_W, PILL_H, PILL_W};
pub use shima_core::settings::Style;
use shima_core::view::Severity;
use std::path::PathBuf;

/// Distance of the island style's top edge from the top of the monitor (DIPs).
pub const ISLAND_TOP_MARGIN: f32 = 6.0;
/// Extra room around the largest shape for spring overshoot (fraction).
pub const OVERSHOOT_ROOM: f32 = 0.12;
/// The notch is drawn from this far above the monitor's edge: its top edge then lies outside the
/// canvas, so no anti-aliased row can show a light seam there at 125 % or 150 %.
pub const NOTCH_BLEED: f32 = 1.0;
/// The widest flare (the open notch): the canvas keeps room for it on both sides.
pub const FLARE_MAX: f32 = 12.0;

/// The island's shape in DIPs. `r` rounds all four corners of the island style and only the
/// bottom ones of the notch; `flare` is the notch's concave top corners (0 on the island).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub w: f32,
    pub h: f32,
    pub r: f32,
    pub flare: f32,
}

/// Where the style puts the shape's top edge (DIPs below the monitor's top).
pub fn top_margin(style: Style) -> f32 {
    match style {
        Style::Notch => 0.0,
        Style::Island => ISLAND_TOP_MARGIN,
    }
}

/// The shape `surface`, laid out at `w` x `h` with the layout's corner `radius`, takes in `style`.
/// The notch's radii and flares grow with the surface: closed, banner, banner with its actions
/// (and the scheme question, a card of the same size), page.
pub fn target_shape(style: Style, surface: Surface, w: f32, h: f32, radius: f32) -> Shape {
    let (r, flare) = match (style, surface) {
        (Style::Island, _) => (radius, 0.0),
        (Style::Notch, Surface::Pill) => (14.0, 8.0),
        // The layout grows the banner to its actions only while it is hovered.
        (Style::Notch, Surface::Banner) if h <= BANNER_H => (20.0, 10.0),
        (Style::Notch, Surface::Banner | Surface::Confirm) => (22.0, 10.0),
        (Style::Notch, Surface::Page) => (24.0, FLARE_MAX),
    };
    Shape { w, h, r, flare }
}

/// The closed pill (the island's resting shape) in `style`.
pub fn pill(style: Style) -> Shape {
    target_shape(style, Surface::Pill, PILL_W, PILL_H, PILL_H / 2.0)
}

/// Fixed window size (DIPs) that holds the largest surface (the expanded view at its tallest)
/// plus overshoot and the notch's flares in either style, so the window never resizes while
/// animating or when the style changes (only its hit-test region changes).
pub fn canvas_dips() -> (f32, f32) {
    let w = PILL_W.max(PAGE_W).max(BANNER_W);
    ((w * (1.0 + OVERSHOOT_ROOM) + 2.0 * FLARE_MAX).ceil(), (ISLAND_TOP_MARGIN + PAGE_MAX_H * (1.0 + OVERSHOOT_ROOM)).ceil())
}

/// Canvas size in physical pixels for a DPI.
pub fn canvas_px(dpi: u32) -> (i32, i32) {
    let s = dpi as f32 / 96.0;
    let (w, h) = canvas_dips();
    ((w * s).ceil() as i32, (h * s).ceil() as i32)
}

/// Shape body rectangle inside the canvas, in DIPs: (left, top, right, bottom). Centred
/// horizontally, hanging from the style's top margin; the notch's flares lie outside it.
pub fn shape_rect_dips(s: Shape, style: Style) -> (f32, f32, f32, f32) {
    let (cw, _) = canvas_dips();
    let (left, top) = ((cw - s.w) / 2.0, top_margin(style));
    (left, top, left + s.w, top + s.h)
}

/// Window position (physical px) for a monitor rect (physical px): top-centre.
pub fn window_origin(mon_left: i32, mon_top: i32, mon_right: i32, canvas_w_px: i32) -> (i32, i32) {
    let cx = (mon_left + mon_right) / 2;
    (cx - canvas_w_px / 2, mon_top)
}

/// The body's corner radius as drawn: never more than half its width or height.
pub(crate) fn body_radius(s: Shape) -> f32 {
    s.r.min(s.w / 2.0).min(s.h / 2.0).max(0.0)
}

/// The notch's flare as drawn: never deeper than the body's straight side.
fn flare_depth(s: Shape) -> f32 {
    s.flare.min(s.h - body_radius(s)).max(0.0)
}

/// Is `(x, y)` (DIPs, canvas coordinates) within `tol` of the body? The notch's top corners are
/// square (they are the monitor's edge), the island's are rounded like the bottom ones.
fn in_body(s: Shape, style: Style, x: f32, y: f32, tol: f32) -> bool {
    let (l, t, r, b) = shape_rect_dips(s, style);
    let rad = body_radius(s);
    let cx = x.clamp(l + rad, r - rad);
    let cy = match style {
        Style::Notch => y.min(b - rad),
        Style::Island => y.clamp(t + rad, b - rad),
    };
    (x - cx).hypot(y - cy) <= rad + tol
}

/// Is `(x, y)` (DIPs, canvas coordinates) inside what is painted: the body plus, for the notch,
/// its flares (the area between the monitor's edge, the body's side and the concave arc), grown
/// by `tol` for anti-aliasing.
pub fn shape_drawn(s: Shape, style: Style, x: f32, y: f32, tol: f32) -> bool {
    let body = in_body(s, style, x, y, tol);
    if body || style == Style::Island {
        return body;
    }
    let (l, t, r, _) = shape_rect_dips(s, style);
    let f = flare_depth(s);
    let outside_arc = |centre_x: f32| (x - centre_x).hypot(y - (t + f)) >= f - tol;
    let left = (l - f - tol..=l).contains(&x) && outside_arc(l - f);
    let right = (r..=r + f + tol).contains(&x) && outside_arc(r + f);
    f > 0.0 && y <= t + f + tol && (left || right)
}

/// The window region in canvas pixels. Windows shows nothing of a window outside its region
/// (DirectComposition content included), so it covers every painted pixel, and those take clicks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// The body: (left, top, right, bottom, ellipse size) for `CreateRoundRectRgn`, 1 px larger
    /// for the anti-aliased rim. The notch's starts above the window so its top corners fall
    /// outside it (the window clips its region): a flat top and a rounded bottom.
    pub body: (i32, i32, i32, i32, i32),
    /// The notch's flares: a rectangle (left, top, right, bottom) across the top of the body,
    /// OR-ed into it. The bit of it under each concave arc is transparent but takes clicks.
    pub flares: Option<(i32, i32, i32, i32)>,
}

/// The [`Region`] of `s` in `style` at `scale`.
pub fn region_px(s: Shape, style: Style, scale: f32) -> Region {
    let (l, t, r, b) = shape_rect_dips(s, style);
    let rad = (body_radius(s) * scale).round() as i32;
    let f = flare_depth(s);
    let (fw, fb) = (((f * scale).ceil() as i32), ((t + f) * scale).ceil() as i32);
    let (l, t, r, b) = ((l * scale).floor() as i32, (t * scale).floor() as i32, (r * scale).ceil() as i32, (b * scale).ceil() as i32);
    match style {
        Style::Notch => Region { body: (l - 1, t - rad - 2, r + 2, b + 2, 2 * rad + 2), flares: (f > 0.0).then_some((l - fw - 1, t, r + fw + 2, fb + 1)) },
        Style::Island => Region { body: (l - 1, t - 1, r + 2, b + 2, 2 * rad + 2), flares: None },
    }
}

/// One step of an outline: lines and circular arcs (`cw`: clockwise on screen, y down).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Line(f32, f32),
    Arc { x: f32, y: f32, r: f32, cw: bool },
}

/// The notch's closed outline for a body at (`l`, `t`): it starts [`NOTCH_BLEED`] above the top
/// edge at the left flare, runs down the concave flare, the side, the rounded bottom, back up and
/// out along the right flare, and closes above the edge. Returns the start point and the steps
/// (an arc of radius 0 is a point: no flare, or square bottom corners).
pub fn notch_outline(s: Shape, l: f32, t: f32) -> ((f32, f32), [Seg; 9]) {
    let (r, b) = (l + s.w, t + s.h);
    let (rad, f) = (body_radius(s), flare_depth(s));
    let top = t - NOTCH_BLEED;
    let segs = [
        Seg::Line(l - f, t),
        Seg::Arc { x: l, y: t + f, r: f, cw: true },
        Seg::Line(l, b - rad),
        Seg::Arc { x: l + rad, y: b, r: rad, cw: false },
        Seg::Line(r - rad, b),
        Seg::Arc { x: r, y: b - rad, r: rad, cw: false },
        Seg::Line(r, t + f),
        Seg::Arc { x: r + f, y: t, r: f, cw: true },
        Seg::Line(r + f, top),
    ];
    ((l - f, top), segs)
}

// ---------------------------------------------------------------- spring

/// Damped spring (semi-implicit Euler with small fixed sub-steps).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub stiffness: f32,
    pub damping: f32,
}

/// Default tuning: slight overshoot (~5 %), settles in ~0.45 s.
pub const STIFFNESS: f32 = 320.0;
pub const DAMPING: f32 = 26.0;

impl Spring {
    pub fn at(v: f32) -> Self {
        Self { value: v, velocity: 0.0, target: v, stiffness: STIFFNESS, damping: DAMPING }
    }

    pub fn settled(&self) -> bool {
        let scale = self.target.abs().max(1.0);
        (self.value - self.target).abs() < 0.002 * scale && self.velocity.abs() < 0.02 * scale
    }

    /// Advance by `dt` seconds. Snaps to the target once settled.
    pub fn step(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, 0.1);
        let n = (dt / (1.0 / 480.0)).ceil().max(1.0) as u32;
        let h = dt / n as f32;
        for _ in 0..n {
            let a = -self.stiffness * (self.value - self.target) - self.damping * self.velocity;
            self.velocity += a * h;
            self.value += self.velocity * h;
        }
        if self.settled() {
            self.value = self.target;
            self.velocity = 0.0;
        }
    }
}

/// The island's animated geometry: one spring per dimension. The flare has no spring of its own:
/// it follows the height's progress, so it never overshoots into the monitor's edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Morph {
    pub w: Spring,
    pub h: Spring,
    pub r: Spring,
    /// Flare at the start of the transition and at its target; the height it started from.
    flare: (f32, f32),
    h0: f32,
}

impl Morph {
    pub fn new(s: Shape) -> Self {
        Self { w: Spring::at(s.w), h: Spring::at(s.h), r: Spring::at(s.r), flare: (s.flare, s.flare), h0: s.h }
    }
    pub fn set_target(&mut self, s: Shape) {
        (self.flare, self.h0) = ((self.shape().flare, s.flare), self.h.value);
        self.w.target = s.w;
        self.h.target = s.h;
        self.r.target = s.r;
    }
    pub fn target(&self) -> Shape {
        Shape { w: self.w.target, h: self.h.target, r: self.r.target, flare: self.flare.1 }
    }
    pub fn step(&mut self, dt: f32) {
        self.w.step(dt);
        self.h.step(dt);
        self.r.step(dt);
    }
    pub fn settled(&self) -> bool {
        self.w.settled() && self.h.settled() && self.r.settled()
    }
    pub fn shape(&self) -> Shape {
        let span = self.h.target - self.h0;
        let t = if span.abs() < 1e-3 { 1.0 } else { ((self.h.value - self.h0) / span).clamp(0.0, 1.0) };
        let flare = self.flare.0 + (self.flare.1 - self.flare.0) * t;
        Shape { w: self.w.value.max(1.0), h: self.h.value.max(1.0), r: self.r.value.max(0.0), flare }
    }
    /// 0..1: how close the current shape is to the target (content fades in with it).
    pub fn closeness(&self, from: Shape) -> f32 {
        let span = (self.w.target - from.w).abs() + (self.h.target - from.h).abs();
        if span < 1e-3 {
            return 1.0;
        }
        let left = (self.w.target - self.w.value).abs() + (self.h.target - self.h.value).abs();
        (1.0 - left / span).clamp(0.0, 1.0)
    }
}

// ---------------------------------------------------------------- control pipe protocol

use crate::tray::TrayCmd;
use shima_store::island::Notice;

/// One request line of the island's pipe: a fixed allowlist, anything else is refused.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    State,
    Expand,
    Collapse,
    Quit,
    Ping,
    /// Plugin states (answered by the pipe thread, like `state`).
    Plugins,
    /// `view <id>`: the plugin's last applied view (debugging).
    View(String),
    /// The boxes of what is on screen (id, label, rect, clickable): what `invoke` can click.
    Boxes,
    /// From shima-settings: `reload <id>`, `settings-changed <id>`, `island-settings`.
    Notice(Notice),
    /// `job-check <pid>`: does that process run inside a plugin's Job? (shima-settings refuses a
    /// hand-off from one; answered by the pipe thread.)
    JobCheck(u32),
    /// Dev only (`SHIMA_DEV=1`): click box `<id>`, the mouse arriving on / leaving the island
    /// (through the same hover intent as the real one), raise an alert from the pipe (`raise <sev>
    /// <key> [<plugin>]`: on behalf of a loaded plugin, so its banner offers mute), press and
    /// release the button at `tap <x> <y>` (DIPs from the shape's corner, like `boxes`; the same
    /// path as the mouse's WM_LBUTTONDOWN/UP: by position, behind the input guard). Agents drive
    /// the island with these instead of the user's mouse.
    Invoke(String),
    Hover(bool),
    Raise(Severity, String, Option<String>),
    Tap(f32, f32),
    /// Dev only: `sim <event>` posts that system message to the island's own window (see
    /// [`SystemEvent`]; the ones Windows won't let anyone post, as a private message to the same
    /// handler), so a test can watch the island react without touching the user's settings,
    /// locking the session or turning the screen off.
    Sim(SystemEvent),
    /// Dev only: `sim foreground <hwnd>|off`: judge full screen on that window as if it were the
    /// foreground one (`off`: the real one again), through the same reading and debounce as a
    /// hook event. A test window can't take the foreground from the user without input.
    FsTarget(Option<u64>),
    /// `suspend <ms>`: hide and give up the pipe's name (so a dev build can start) until the
    /// resume event named in the answer is set, or `ms` ran out, whichever comes first. The PC test
    /// harness pauses the user's daily island with it. Not dev only: the daily island runs
    /// without `SHIMA_DEV`.
    Suspend(u32),
    /// `open-settings`: start shima-settings, as the tray icon's click does. A second start of
    /// `shima.exe` asks the running island with it (after passing on its foreground right).
    OpenSettings,
    /// Dev only: `tray <settings|hide|show|autostart|quit>` runs that tray-menu entry through the
    /// same function as the menu; `tray menu` answers the entries as the menu would show them.
    Tray(TrayCmd),
    TrayMenu,
}

/// The longest `suspend`: a harness that died without resuming leaves the island hidden no
/// longer than this.
pub const MAX_SUSPEND_MS: u32 = 30 * 60_000;

/// System messages the island reacts to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemEvent {
    /// WM_TIMECHANGE (the time was set, or the time zone changed).
    TimeChange,
    /// WM_POWERBROADCAST / PBT_APMRESUMEAUTOMATIC (timers don't advance while asleep).
    Resume,
    /// WM_SETTINGCHANGE "intl" (Settings > Time & language: 12/24 h, the date format).
    Intl,
    /// WM_SETTINGCHANGE / SPI_SETWORKAREA: the taskbar or the primary monitor moved.
    WorkArea,
    /// WM_WTSSESSION_CHANGE: the session was locked / unlocked.
    Lock(bool),
    /// PBT_POWERSETTINGCHANGE / GUID_SESSION_DISPLAY_STATUS: the display went off / on.
    DisplayOff(bool),
    /// WM_ENDSESSION: the user signs out or Windows shuts down.
    EndSession,
    /// The registered `TaskbarCreated` message: Explorer (re)started, the tray icon is added again.
    TaskbarCreated,
}

/// A box id as `invoke` takes it: printable, no spaces.
fn token(s: &str) -> Option<String> {
    (!s.is_empty() && s.len() <= 256 && !s.chars().any(|c| c.is_whitespace() || c.is_control())).then(|| s.to_owned())
}

impl Command {
    pub fn parse(line: &str) -> Option<Self> {
        if let Some(n) = Notice::parse(line) {
            return Some(Self::Notice(n));
        }
        let line = line.trim();
        let (verb, arg) = line.split_once(' ').map_or((line, None), |(v, a)| (v, Some(a.trim())));
        match (verb.to_ascii_lowercase().as_str(), arg) {
            ("view", Some(id)) => shima_core::manifest::id_ok(id).then(|| Self::View(id.to_owned())),
            ("invoke", Some(id)) => token(id).map(Self::Invoke),
            ("job-check", Some(pid)) => pid.parse().ok().map(Self::JobCheck),
            ("tap", Some(a)) => {
                let (x, y) = a.split_once(' ')?;
                let coord = |v: &str| v.trim().parse::<f32>().ok().filter(|v| v.is_finite() && (0.0..=4096.0).contains(v));
                Some(Self::Tap(coord(x)?, coord(y)?))
            }
            ("sim", Some("timechange")) => Some(Self::Sim(SystemEvent::TimeChange)),
            ("sim", Some("resume")) => Some(Self::Sim(SystemEvent::Resume)),
            ("sim", Some("intl")) => Some(Self::Sim(SystemEvent::Intl)),
            ("sim", Some("workarea")) => Some(Self::Sim(SystemEvent::WorkArea)),
            ("sim", Some("lock")) => Some(Self::Sim(SystemEvent::Lock(true))),
            ("sim", Some("unlock")) => Some(Self::Sim(SystemEvent::Lock(false))),
            ("sim", Some("display-off")) => Some(Self::Sim(SystemEvent::DisplayOff(true))),
            ("sim", Some("display-on")) => Some(Self::Sim(SystemEvent::DisplayOff(false))),
            ("sim", Some("endsession")) => Some(Self::Sim(SystemEvent::EndSession)),
            ("sim", Some("taskbar-created")) => Some(Self::Sim(SystemEvent::TaskbarCreated)),
            ("sim", Some("foreground off")) => Some(Self::FsTarget(None)),
            ("sim", Some(a)) => a.strip_prefix("foreground ").and_then(|h| h.parse().ok()).filter(|&h| h != 0).map(|h| Self::FsTarget(Some(h))),
            ("suspend", Some(ms)) => ms.parse().ok().filter(|ms| (1..=MAX_SUSPEND_MS).contains(ms)).map(Self::Suspend),
            ("tray", Some("menu")) => Some(Self::TrayMenu),
            ("tray", Some(c)) => TrayCmd::parse(c).map(Self::Tray),
            ("hover", Some("on")) => Some(Self::Hover(true)),
            ("hover", Some("off")) => Some(Self::Hover(false)),
            ("raise", Some(a)) => {
                let mut parts = a.split(' ');
                let (sev, key, plugin) = (parts.next()?, parts.next()?, parts.next());
                if parts.next().is_some() || plugin.is_some_and(|p| !shima_core::manifest::id_ok(p)) {
                    return None;
                }
                let sev = serde_json::from_value(serde_json::Value::String(sev.into())).ok()?;
                token(key).filter(|k| !k.contains('/')).map(|k| Self::Raise(sev, k, plugin.map(str::to_owned)))
            }
            (v, None) => match v {
                "state" => Some(Self::State),
                "expand" => Some(Self::Expand),
                "collapse" => Some(Self::Collapse),
                "quit" => Some(Self::Quit),
                "ping" => Some(Self::Ping),
                "plugins" => Some(Self::Plugins),
                "boxes" => Some(Self::Boxes),
                "open-settings" => Some(Self::OpenSettings),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Expand => "expand",
            Self::Collapse => "collapse",
            Self::Quit => "quit",
            Self::Ping => "ping",
            Self::Plugins => "plugins",
            Self::View(_) => "view",
            Self::Boxes => "boxes",
            Self::Invoke(_) => "invoke",
            Self::Hover(_) => "hover",
            Self::Raise(..) => "raise",
            Self::Tap(..) => "tap",
            Self::Sim(_) | Self::FsTarget(_) => "sim",
            Self::Suspend(_) => "suspend",
            Self::OpenSettings => "open-settings",
            Self::Tray(_) | Self::TrayMenu => "tray",
            Self::JobCheck(_) => "job-check",
            Self::Notice(Notice::Reload(_)) => shima_store::island::RELOAD,
            Self::Notice(Notice::SettingsChanged(_)) => shima_store::island::SETTINGS_CHANGED,
            Self::Notice(Notice::IslandSettings) => shima_store::island::ISLAND_SETTINGS,
            Self::Notice(Notice::Rescan) => shima_store::island::RESCAN,
        }
    }

    /// Commands that act like the user's mouse: refused unless the island runs with `SHIMA_DEV=1`.
    pub fn dev_only(&self) -> bool {
        matches!(self, Self::Invoke(_) | Self::Hover(_) | Self::Raise(..) | Self::Tap(..) | Self::Sim(_) | Self::FsTarget(_) | Self::Tray(_) | Self::TrayMenu)
    }
}

/// What `state` answers. Filled by the UI thread, read by the pipe thread.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// Surface on screen: `pill`, `page`, `banner`, `confirm`.
    pub mode: &'static str,
    pub animating: bool,
    pub hovering: bool,
    /// Window rect, physical px (left, top, right, bottom).
    pub window: (i32, i32, i32, i32),
    /// Current shape rect, physical px, screen coordinates.
    pub shape: (i32, i32, i32, i32),
    pub dpi: u32,
    pub frames_rendered_total: u64,
    /// Frames since the island last settled (0 = nothing drawn while idle).
    pub frames_since_idle: u64,
    /// Until when clicks on the banner or the question are ignored after it changed (Unix ms;
    /// `None` = not armed): a test waits for it instead of guessing the 400 ms.
    pub guard_until_ms: Option<i64>,
    /// Frames drawn by a one-shot timer (the clock's minute, a countdown, a banner leaving).
    pub timer_frames: u64,
    /// When that timer fires next (Unix ms; `None` = not armed).
    pub timer_due_ms: Option<i64>,
    /// When the last frame was drawn (Unix ms): the clock's land on the minute.
    pub last_frame_ms: i64,
    /// System time / format / resume messages handled ([`SystemEvent`]).
    pub system_events: u64,
    pub animations_started: u64,
    /// Duration and frame count of the last animation that settled.
    pub last_anim_ms: u32,
    pub last_anim_frames: u64,
    pub pid: u32,
    pub renderer: &'static str,
    /// Pill owner, open tab, the banner's alert (`plugin/key`).
    pub owner: Option<String>,
    pub tab: Option<String>,
    pub banner: Option<String>,
    pub high_contrast: bool,
    pub reduced_motion: bool,
    /// The user's style: `notch` or `island` (`shape_rect` is the body: the notch's flares lie
    /// outside it).
    pub style: Style,
    /// What the banner sees: `free`, `quiet` (Focus: only crit pops) or `busy` (a full-screen
    /// app on the island's monitor, presentation, locked: nothing pops).
    pub presence: &'static str,
    /// Requests this process sent to lrclib.net (online lyrics): 0 while they are off.
    pub lyrics_requests: u64,
    /// Why the window is hidden: `fullscreen`, `suspended` (the PC test harness), `user` (the tray
    /// menu's "Ocultar isla"), or `None`.
    pub hidden: Option<&'static str>,
    /// The session is locked / the display is off: nothing is drawn and no timer runs.
    pub locked: bool,
    pub display_off: bool,
    /// Full-screen triggers received (hook events that passed their filters, the shell's
    /// full-screen notice; not the dev `sim foreground`) and verdicts reached; the last one's
    /// reason ([`crate::fullscreen::Why`]).
    pub fs_events: u64,
    pub fs_evals: u64,
    /// Every hook callback, before the filters (what watching costs).
    pub fs_hook_calls: u64,
    /// The foreground window's location hook is set (not while that window is on another
    /// monitor or is the shell's).
    pub fs_location_hook: bool,
    pub fs_reason: &'static str,
    /// A critical alert waits for the banner (held back over full screen).
    pub crit_waiting: bool,
    /// What Windows says of the window: shown, and topmost.
    pub window_visible: bool,
    pub topmost: bool,
    /// The tray icon: `added`, `failed` (no taskbar yet: added when Explorer announces one) or
    /// `none` (it could not be created); how many times it was added (Explorer restarts add one);
    /// whether it shows the crit dot; its GUID (derived from the exe's path).
    pub tray: &'static str,
    pub tray_adds: u64,
    pub tray_dot: bool,
    pub tray_guid: String,
    /// [`crate::diag`]'s counters, read when `state` is answered.
    pub diag: crate::diag::Diag,
}

impl Snapshot {
    pub fn to_json(&self) -> String {
        let r = |t: (i32, i32, i32, i32)| serde_json::json!({"left": t.0, "top": t.1, "right": t.2, "bottom": t.3});
        let mut j = serde_json::json!({
            "mode": self.mode,
            "animating": self.animating,
            "hovering": self.hovering,
            "window_rect": r(self.window),
            "shape_rect": r(self.shape),
            "dpi": self.dpi,
            "frames_rendered_total": self.frames_rendered_total,
            "frames_since_idle": self.frames_since_idle,
            "guard_until_ms": self.guard_until_ms,
            "timer_frames": self.timer_frames,
            "timer_due_ms": self.timer_due_ms,
            "last_frame_ms": self.last_frame_ms,
            "system_events": self.system_events,
            "animations_started": self.animations_started,
            "last_anim_ms": self.last_anim_ms,
            "last_anim_frames": self.last_anim_frames,
            "pid": self.pid,
            "renderer": self.renderer,
            "owner": self.owner,
            "tab": self.tab,
            "banner": self.banner,
            "high_contrast": self.high_contrast,
            "reduced_motion": self.reduced_motion,
            "style": self.style.as_str(),
            "presence": self.presence,
            "lyrics_requests": self.lyrics_requests,
            "hidden": self.hidden,
            "locked": self.locked,
            "display_off": self.display_off,
            "fs_events": self.fs_events,
            "fs_evals": self.fs_evals,
            "fs_hook_calls": self.fs_hook_calls,
            "fs_location_hook": self.fs_location_hook,
            "fs_reason": self.fs_reason,
            "crit_waiting": self.crit_waiting,
            "window_visible": self.window_visible,
            "topmost": self.topmost,
            "tray": self.tray,
            "tray_adds": self.tray_adds,
            "tray_dot": self.tray_dot,
            "tray_guid": self.tray_guid,
        });
        if let Some(m) = j.as_object_mut() {
            m.extend(self.diag.counts.iter().map(|&(k, n)| (k.to_owned(), n.into())));
            m.insert("music_shown_app".into(), self.diag.music_shown_app.into());
        }
        j.to_string()
    }
}

/// Reply for a non-`state` command.
pub fn ack_json(c: &Command) -> String {
    format!("{{\"ok\":true,\"cmd\":\"{}\"}}", c.name())
}

pub fn error_json(msg: &str) -> String {
    let esc: String = msg.chars().filter(|c| *c != '"' && *c != '\\' && !c.is_control()).collect();
    format!("{{\"ok\":false,\"error\":\"{esc}\"}}")
}

// ---------------------------------------------------------------- D3D driver

/// Direct3D 11 device type for the island's swap chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum D3dDriver {
    /// Software rasteriser, the default: for a pill-sized surface it costs far less RAM than a GPU
    /// driver (measured ~6 MB vs ~57 MB private idle) at a similar CPU cost per frame.
    Warp,
    Hardware,
}

impl D3dDriver {
    pub const ENV: &str = "SHIMA_D3D";

    /// `--d3d <v>` wins over `SHIMA_D3D`; unset or empty = [`D3dDriver::Warp`].
    pub fn select(arg: Option<&str>, env: Option<&str>) -> Result<Self, String> {
        let v = arg.or(env.filter(|e| !e.trim().is_empty())).map(|s| s.trim().to_ascii_lowercase());
        match v.as_deref() {
            None | Some("warp") => Ok(Self::Warp),
            Some("hw" | "hardware") => Ok(Self::Hardware),
            Some(other) => Err(format!("unknown D3D driver {other:?} (use warp or hw)")),
        }
    }
}

// ---------------------------------------------------------------- command line

/// Island mode arguments: `[--d3d warp|hw] [--plugin <dir>]... [--dev-ping-idle-ms <ms>]
/// [--dev-dry-effects] [--dev-presence free|quiet|busy]`. Installed plugins are discovered and run with the user's consent;
/// `--plugin <dir>` is a dev path that loads a folder WITHOUT consent, so it is refused unless
/// `SHIMA_DEV=1`, like the control pipe's dev commands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IslandArgs {
    pub d3d: Option<String>,
    pub plugins: Vec<PathBuf>,
    /// Dev/test only: ping a silent plugin after this instead of 60 s (hang detection in tests).
    pub ping_idle_ms: Option<i64>,
    /// Dev/test only: open_url / open_uri / copy are reported, not performed (a test on the
    /// user's PC must not open apps or overwrite the clipboard).
    pub dry_effects: bool,
    /// `SHIMA_DEV=1`: the pipe's dev commands work.
    pub dev: bool,
    /// Dev/test only: Windows' notification state as given, not read (a test on a PC whose user
    /// is in a full-screen app still sees banners pop).
    pub presence: Option<Presence>,
    /// `--autostart`: Windows started it (the `Run` value). Logged; and when another island
    /// already runs, this start ends quietly instead of opening the settings.
    pub autostart: bool,
}

impl IslandArgs {
    /// `SHIMA_DEV=1` allows `--plugin`.
    pub const DEV_ENV: &str = "SHIMA_DEV";

    /// `dev`: [`Self::DEV_ENV`] is `1`.
    pub fn parse(args: &[String], dev: bool) -> Result<Self, String> {
        let mut out = IslandArgs { dev, ..IslandArgs::default() };
        let mut it = args.iter();
        while let Some(flag) = it.next() {
            let mut value = || it.next().cloned().ok_or_else(|| format!("{flag} needs a value"));
            match flag.as_str() {
                "--d3d" => out.d3d = Some(value()?),
                "--autostart" => out.autostart = true,
                "--plugin" if !dev => return Err(format!("--plugin loads a folder WITHOUT consent: development only, set {}=1", Self::DEV_ENV)),
                "--plugin" => out.plugins.push(value()?.into()),
                "--dev-ping-idle-ms" => out.ping_idle_ms = Some(value()?.parse().ok().filter(|&v: &i64| v > 0).ok_or("--dev-ping-idle-ms takes a positive number")?),
                "--dev-dry-effects" if !dev => return Err(format!("--dev-dry-effects is for test runs: set {}=1", Self::DEV_ENV)),
                "--dev-dry-effects" => out.dry_effects = true,
                "--dev-presence" if !dev => return Err(format!("--dev-presence is for test runs: set {}=1", Self::DEV_ENV)),
                "--dev-presence" => {
                    out.presence = Some(match value()?.as_str() {
                        "free" => Presence::Free,
                        "quiet" => Presence::QuietTime,
                        "busy" => Presence::Busy,
                        _ => return Err("--dev-presence takes free, quiet or busy".into()),
                    })
                }
                other => {
                    return Err(format!(
                        "unknown argument {other}; use --d3d, --plugin <dir>, --autostart, --selftest <dir>, --identity-check <out>, --clock-check, --plugin-check <dir>, --install, --uninstall or --settings"
                    ));
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shima_core::layout::BANNER_EXPANDED_H;

    #[test]
    fn d3d_driver_defaults_to_warp_and_flag_beats_env() {
        assert_eq!(D3dDriver::select(None, None), Ok(D3dDriver::Warp));
        assert_eq!(D3dDriver::select(None, Some("HW")), Ok(D3dDriver::Hardware));
        assert_eq!(D3dDriver::select(Some("warp"), Some("hw")), Ok(D3dDriver::Warp));
        assert_eq!(D3dDriver::select(None, Some(" ")), Ok(D3dDriver::Warp));
        assert!(D3dDriver::select(Some("auto"), None).is_err());
    }

    #[test]
    fn island_args_take_repeated_plugins_and_dev_flags_only_in_dev_runs() {
        let a = |v: &[&str], dev| IslandArgs::parse(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>(), dev);
        let got = a(&["--plugin", "a", "--d3d", "hw", "--plugin", "b", "--dev-ping-idle-ms", "1000", "--dev-dry-effects", "--dev-presence", "free", "--autostart"], true)
            .unwrap();
        let want = IslandArgs {
            d3d: Some("hw".into()),
            plugins: vec!["a".into(), "b".into()],
            ping_idle_ms: Some(1000),
            dry_effects: true,
            dev: true,
            presence: Some(Presence::Free),
            autostart: true,
        };
        assert_eq!(got, want);
        assert!(a(&["--autostart"], false).unwrap().autostart, "Windows starts the daily island with it");
        assert!(a(&["--plugin"], true).is_err());
        assert!(a(&["--dev-ping-idle-ms", "0"], true).is_err());
        assert!(a(&["--bogus"], true).is_err());
        for dev_only in [&["--plugin", "a"][..], &["--dev-dry-effects"], &["--dev-presence", "free"]] {
            assert!(a(dev_only, false).unwrap_err().contains("SHIMA_DEV=1"), "{dev_only:?} skips consent or effects: refused outside dev runs");
        }
    }

    #[test]
    fn spring_settles_with_small_overshoot() {
        let mut s = Spring::at(0.0);
        s.target = 100.0;
        let mut peak = 0.0f32;
        let mut t = 0.0;
        while !s.settled() && t < 3.0 {
            s.step(1.0 / 60.0);
            peak = peak.max(s.value);
            t += 1.0 / 60.0;
        }
        assert!(s.settled(), "settles");
        assert_eq!(s.value, 100.0);
        assert!(t < 1.0, "settles under 1 s, took {t}");
        assert!(peak > 100.0 && peak < 110.0, "overshoot within room, peak {peak}");
        assert!(peak - 100.0 < OVERSHOOT_ROOM * 100.0);
    }

    #[test]
    fn spring_is_frame_rate_independent() {
        let run = |fps: f32| {
            let mut s = Spring::at(0.0);
            s.target = 1.0;
            let mut t = 0.0;
            while t < 0.2 {
                s.step(1.0 / fps);
                t += 1.0 / fps;
            }
            s.value
        };
        assert!((run(60.0) - run(144.0)).abs() < 0.05);
    }

    #[test]
    fn morph_reaches_its_target_and_closeness_goes_zero_to_one() {
        let mut m = Morph::new(pill(Style::Island));
        let from = m.shape();
        let tall = Shape { w: PAGE_W, h: PAGE_MAX_H, r: 26.0, flare: 0.0 };
        m.set_target(tall);
        assert!(!m.settled() && m.closeness(from) < 0.01);
        for _ in 0..120 {
            m.step(1.0 / 60.0);
        }
        assert!(m.settled());
        assert_eq!((m.shape(), m.closeness(from)), (tall, 1.0));
    }

    #[test]
    fn canvas_holds_the_tallest_surface_with_overshoot_and_flares_in_both_styles() {
        let (w, h) = canvas_dips();
        assert!(w >= PAGE_W * 1.1 + 2.0 * FLARE_MAX);
        assert!(h >= ISLAND_TOP_MARGIN + PAGE_MAX_H * 1.1);
        assert_eq!(canvas_px(96), (w as i32, h as i32));
        assert_eq!(canvas_px(144).0, (w * 1.5).ceil() as i32);
        for style in [Style::Notch, Style::Island] {
            let page = target_shape(style, Surface::Page, PAGE_W * 1.1, PAGE_MAX_H * 1.1, 26.0);
            let (l, _, r, b) = shape_rect_dips(page, style);
            assert!(l - page.flare >= 0.0 && r + page.flare <= w && b <= h, "{style:?}");
        }
    }

    #[test]
    fn the_notch_hangs_from_the_edge_and_the_island_floats() {
        assert_eq!((top_margin(Style::Notch), top_margin(Style::Island)), (0.0, 6.0));
        assert_eq!(pill(Style::Notch), Shape { w: 180.0, h: 34.0, r: 14.0, flare: 8.0 });
        assert_eq!(pill(Style::Island), Shape { w: 180.0, h: 34.0, r: 17.0, flare: 0.0 });
        let n = |surface, w, h| {
            let s = target_shape(Style::Notch, surface, w, h, 24.0);
            (s.r, s.flare)
        };
        assert_eq!(n(Surface::Banner, BANNER_W, BANNER_H), (20.0, 10.0));
        assert_eq!(n(Surface::Banner, BANNER_W, BANNER_EXPANDED_H), (22.0, 10.0));
        assert_eq!(n(Surface::Confirm, BANNER_W, BANNER_EXPANDED_H), (22.0, 10.0), "the scheme question");
        assert_eq!(n(Surface::Page, PAGE_W, 200.0), (24.0, 12.0));
        assert_eq!(target_shape(Style::Island, Surface::Page, PAGE_W, 200.0, 26.0), Shape { w: PAGE_W, h: 200.0, r: 26.0, flare: 0.0 });
        for s in [
            pill(Style::Notch),
            target_shape(Style::Notch, Surface::Banner, BANNER_W, BANNER_EXPANDED_H, 24.0),
            target_shape(Style::Notch, Surface::Page, PAGE_W, PAGE_MAX_H, 26.0),
        ] {
            assert_eq!(shape_rect_dips(s, Style::Notch).1, 0.0, "every notch surface starts at the monitor's edge");
        }
    }

    /// Does the region (`CreateRoundRectRgn` OR the flares' `CreateRectRgn`) take a click at pixel
    /// (`x`, `y`)? Right and bottom are exclusive; the corners are quarter ellipses `e` across.
    fn region_takes(region: Region, x: f32, y: f32) -> bool {
        let (l, t, r, b, e) = region.body;
        let (l, t, r, b, h) = (l as f32, t as f32, r as f32, b as f32, e as f32 / 2.0);
        let body = (l..r).contains(&x) && (t..b).contains(&y) && (x - x.clamp(l + h, r - h)).hypot(y - y.clamp(t + h, b - h)) <= h;
        body || region.flares.is_some_and(|(l, t, r, b)| (l as f32..r as f32).contains(&x) && (t as f32..b as f32).contains(&y))
    }

    #[test]
    fn the_notch_takes_clicks_on_its_body_and_flares() {
        let s = pill(Style::Notch);
        let (l, t, r, b) = shape_rect_dips(s, Style::Notch);
        let region = region_px(s, Style::Notch, 1.0);
        assert!(region_takes(region, l + 0.2, t + 0.2), "flat top: its corners are the body's");
        assert!(region_takes(region, (l + r) / 2.0, t));
        assert!(!region_takes(region, l + 0.5, b - 0.5), "rounded bottom corner");
        assert!(region_takes(region, l - 3.0, t + 0.5), "the flare shows only inside the region, so it takes clicks");
        assert!(!region_takes(region, l - s.flare - 2.0, t + 0.5) && !region_takes(region, l - 3.0, t + s.flare + 2.0), "nothing past the flare");
        assert!(shape_drawn(s, Style::Notch, l - 3.0, t + 0.5, 0.0), "the flare is drawn");
        assert!(!shape_drawn(s, Style::Notch, l - 1.0, t + 7.0, 0.0), "below the flare's arc");
        assert!(!shape_drawn(s, Style::Notch, l - s.flare - 1.0, t + 0.5, 0.0), "beyond the flare");
        let i = pill(Style::Island);
        let (l, t, ..) = shape_rect_dips(i, Style::Island);
        assert_eq!(region_px(i, Style::Island, 1.0).flares, None);
        assert!(!region_takes(region_px(i, Style::Island, 1.0), l + 0.5, t + 0.5), "the island's corners stay round");
        assert!(!shape_drawn(i, Style::Island, l - 1.0, t + 1.0, 0.5));
    }

    #[test]
    fn the_notch_outline_bleeds_above_the_edge_and_stays_inside_its_silhouette() {
        // A very short shape mid-spring (shorter than its radius plus flare) must keep a valid path.
        let short = Shape { w: 40.0, h: 10.0, r: 14.0, flare: 8.0 };
        for s in [pill(Style::Notch), target_shape(Style::Notch, Surface::Page, PAGE_W, 240.0, 26.0), short] {
            let (l, t, ..) = shape_rect_dips(s, Style::Notch);
            let ((x0, y0), segs) = notch_outline(s, l, t);
            assert_eq!(y0, -NOTCH_BLEED, "starts above the edge, outside the canvas");
            assert!(matches!(segs.last(), Some(&Seg::Line(_, y)) if y == -NOTCH_BLEED), "closes above the edge");
            let points = segs.iter().map(|g| match *g {
                Seg::Line(x, y) | Seg::Arc { x, y, .. } => (x, y),
            });
            for (x, y) in points.chain([(x0, y0)]) {
                assert!(shape_drawn(s, Style::Notch, x, y, 1e-3), "{s:?}: ({x}, {y}) outside the drawn silhouette");
            }
            assert!(segs.iter().all(|g| !matches!(g, Seg::Arc { r, .. } if *r < 0.0)), "{s:?}: no negative radius");
        }
    }

    #[test]
    fn the_region_holds_every_painted_pixel_at_every_dpi_with_a_flat_top_above_the_window() {
        for (dpi, style) in [96u32, 120, 144, 192].into_iter().flat_map(|d| [(d, Style::Notch), (d, Style::Island)]) {
            let sc = dpi as f32 / 96.0;
            let surfaces =
                [pill(style), target_shape(style, Surface::Banner, BANNER_W, BANNER_EXPANDED_H, 24.0), target_shape(style, Surface::Page, PAGE_W, 333.3, 26.0)];
            for s in surfaces {
                let (l, _, r, b) = shape_rect_dips(s, style);
                let region = region_px(s, style, sc);
                let (_, rt, _, _, e) = region.body;
                // Every pixel the shape touches (its anti-aliased edge too) is inside the region,
                // or Windows clips it off the screen.
                let (x0, x1, y1) = (((l - s.flare) * sc) as i32 - 2, ((r + s.flare) * sc) as i32 + 2, (b * sc) as i32 + 2);
                for (px, py) in (x0..x1).flat_map(|x| (0..y1).map(move |y| (x, y))) {
                    let (x, y) = ((px as f32 + 0.5) / sc, (py as f32 + 0.5) / sc);
                    if shape_drawn(s, style, x, y, 0.75 / sc) {
                        assert!(region_takes(region, px as f32 + 0.5, py as f32 + 0.5), "{dpi} {style:?} {s:?}: painted pixel ({px}, {py}) outside the region");
                    }
                }
                match style {
                    Style::Notch => assert!(rt + e / 2 <= 0, "{dpi}: the rounded top corners are above the window: flat top"),
                    Style::Island => assert_eq!(rt, (ISLAND_TOP_MARGIN * sc).floor() as i32 - 1),
                }
            }
        }
    }

    #[test]
    fn the_flare_follows_the_height_and_the_top_edge_never_moves() {
        let mut m = Morph::new(pill(Style::Notch));
        let open = target_shape(Style::Notch, Surface::Page, PAGE_W, 240.0, 26.0);
        m.set_target(open);
        let mut flares = vec![m.shape().flare];
        for _ in 0..90 {
            m.step(1.0 / 60.0);
            let s = m.shape();
            assert!((8.0..=12.0).contains(&s.flare), "no overshoot into the edge: {}", s.flare);
            assert_eq!(shape_rect_dips(s, Style::Notch).1, 0.0);
            flares.push(s.flare);
        }
        assert!(m.settled() && m.shape() == open);
        assert_eq!((flares[0], *flares.last().unwrap()), (8.0, 12.0));
        // Retargeted mid-spring (closed again): it heads back from where it is, not from 12.
        let mut m = Morph::new(pill(Style::Notch));
        m.set_target(open);
        for _ in 0..6 {
            m.step(1.0 / 60.0);
        }
        let mid = m.shape().flare;
        m.set_target(pill(Style::Notch));
        assert_eq!(m.shape().flare, mid);
    }

    #[test]
    fn window_is_top_centre() {
        assert_eq!(window_origin(0, 0, 2560, 480), (1040, 0));
        assert_eq!(window_origin(-1920, 0, 0, 480), (-1200, 0));
    }

    #[test]
    fn commands_are_an_allowlist() {
        for c in [
            "state",
            "expand",
            "collapse",
            "quit",
            "ping",
            "plugins",
            "boxes",
            "view hello",
            "reload hello",
            "settings-changed hello",
            "island-settings",
            "rescan",
            "sim resume",
            "sim lock",
            "sim display-off",
            "sim endsession",
            "sim taskbar-created",
            "suspend 60000",
            "open-settings",
            "tray menu",
            "tray hide",
        ] {
            assert_eq!(Command::parse(c).map(|c| c.name()), c.split(' ').next(), "{c}");
        }
        assert_eq!(Command::parse("tray autostart"), Some(Command::Tray(TrayCmd::Autostart)));
        assert!(Command::parse("tray quit").unwrap().dev_only() && Command::parse("tray menu").unwrap().dev_only());
        // A second start of shima.exe (no SHIMA_DEV) asks the running island for its settings.
        assert!(!Command::parse("open-settings").unwrap().dev_only());
        assert_eq!(Command::parse(" EXPAND\r\n"), Some(Command::Expand));
        assert_eq!(Command::parse("invoke tab:hello"), Some(Command::Invoke("tab:hello".into())));
        assert_eq!(Command::parse("raise crit disk"), Some(Command::Raise(Severity::Crit, "disk".into(), None)));
        assert_eq!(Command::parse("raise warn disk hello"), Some(Command::Raise(Severity::Warn, "disk".into(), Some("hello".into()))));
        assert!(Command::parse("invoke tab:hello").unwrap().dev_only());
        assert_eq!(Command::parse("tap 120 18.5"), Some(Command::Tap(120.0, 18.5)));
        assert_eq!(Command::parse("job-check 4242"), Some(Command::JobCheck(4242)));
        assert_eq!(Command::parse("sim foreground 132456"), Some(Command::FsTarget(Some(132456))));
        assert_eq!(Command::parse("sim foreground off"), Some(Command::FsTarget(None)));
        assert!(Command::parse("sim foreground off").unwrap().dev_only());
        assert_eq!(Command::parse("sim workarea"), Some(Command::Sim(SystemEvent::WorkArea)));
        assert_eq!(Command::parse("sim display-on"), Some(Command::Sim(SystemEvent::DisplayOff(false))));
        // The daily island runs without SHIMA_DEV: the harness must be able to pause it.
        assert!(!Command::parse("suspend 1000").unwrap().dev_only());
        for bad in [
            "view ../x",
            "rm -rf",
            "alert",
            "raise fatal x",
            "raise warn a/b",
            "raise warn a @shima",
            "raise warn a b c",
            "hover maybe",
            "sim sleep",
            "invoke",
            "tap 1",
            "tap NaN 2",
            "job-check -1",
            "sim foreground 0",
            "sim foreground me",
            "suspend 0",
            "suspend 1800001",
            "suspend",
            "tray",
            "tray reboot",
            "open-settings now",
        ] {
            assert_eq!(Command::parse(bad), None, "{bad}");
        }
        assert_eq!(ack_json(&Command::Expand), "{\"ok\":true,\"cmd\":\"expand\"}");
        assert_eq!(error_json("bad \"x\""), "{\"ok\":false,\"error\":\"bad x\"}");
    }

    #[test]
    fn snapshot_json_has_contract_fields() {
        let s = Snapshot { mode: "pill", dpi: 144, frames_rendered_total: 3, owner: Some("hello".into()), ..Default::default() };
        let j: serde_json::Value = serde_json::from_str(&s.to_json()).unwrap();
        assert_eq!(j["style"], "island");
        assert_eq!((&j["mode"], &j["dpi"], &j["frames_since_idle"], &j["owner"]), (&"pill".into(), &144.into(), &0.into(), &"hello".into()));
        assert!(j["window_rect"]["left"].is_i64());
        assert_eq!((&j["surface_timer_fires"], &j["smtc_sessions_created"], &j["music_shown_app"]), (&0.into(), &0.into(), &serde_json::Value::Null));
    }
}
