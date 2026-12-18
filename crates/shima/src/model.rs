//! Portable island core: modes, shape targets, spring animation, control-pipe protocol, command
//! line.
//!
//! No Windows types here, so everything is unit-tested on Linux (`cargo test`). The Windows
//! island (`crate::island`) only turns these numbers into a window region and Direct2D drawing.

use shima_core::layout::{BANNER_H, BANNER_W, PAGE_MIN_H, PAGE_R, PAGE_W, PILL_H, PILL_W};
use std::path::PathBuf;

/// What the island shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Small capsule: clock + status dot.
    Collapsed,
    /// Larger rounded panel (hover or `expand`).
    Expanded,
    /// Medium capsule with a red dot and a message (`alert`).
    Alert,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Collapsed => "collapsed",
            Mode::Expanded => "expanded",
            Mode::Alert => "alert",
        }
    }

    /// Target shape in DIPs (width, height, corner radius), from the core layout's surfaces.
    pub fn shape(self) -> Shape {
        match self {
            Mode::Collapsed => Shape { w: PILL_W, h: PILL_H, r: PILL_H / 2.0 },
            Mode::Expanded => Shape { w: PAGE_W, h: PAGE_MIN_H, r: PAGE_R },
            Mode::Alert => Shape { w: BANNER_W, h: BANNER_H, r: BANNER_H / 2.0 },
        }
    }
}

/// Distance of the island's top edge from the top of the monitor (DIPs).
pub const TOP_MARGIN: f32 = 6.0;
/// Extra room around the largest shape for spring overshoot (fraction).
pub const OVERSHOOT_ROOM: f32 = 0.12;

/// Rounded-rectangle shape in DIPs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub w: f32,
    pub h: f32,
    pub r: f32,
}

/// Fixed window size (DIPs) that holds every shape plus overshoot, so the window never
/// resizes while animating (only its hit-test region changes).
pub fn canvas_dips() -> (f32, f32) {
    let (mut w, mut h) = (0.0f32, 0.0f32);
    for m in [Mode::Collapsed, Mode::Expanded, Mode::Alert] {
        let s = m.shape();
        w = w.max(s.w);
        h = h.max(s.h);
    }
    ((w * (1.0 + OVERSHOOT_ROOM)).ceil(), (TOP_MARGIN + h * (1.0 + OVERSHOOT_ROOM)).ceil())
}

/// Canvas size in physical pixels for a DPI.
pub fn canvas_px(dpi: u32) -> (i32, i32) {
    let s = dpi as f32 / 96.0;
    let (w, h) = canvas_dips();
    ((w * s).ceil() as i32, (h * s).ceil() as i32)
}

/// Shape rectangle inside the canvas, in DIPs: (left, top, right, bottom). Centred
/// horizontally, hanging from `TOP_MARGIN`.
pub fn shape_rect_dips(s: Shape) -> (f32, f32, f32, f32) {
    let (cw, _) = canvas_dips();
    let left = (cw - s.w) / 2.0;
    (left, TOP_MARGIN, left + s.w, TOP_MARGIN + s.h)
}

/// Window position (physical px) for a monitor rect (physical px): top-centre.
pub fn window_origin(mon_left: i32, mon_top: i32, mon_right: i32, canvas_w_px: i32) -> (i32, i32) {
    let cx = (mon_left + mon_right) / 2;
    (cx - canvas_w_px / 2, mon_top)
}

/// Is `(x, y)` (DIPs, canvas coordinates) inside the rounded shape?
pub fn shape_contains(s: Shape, x: f32, y: f32) -> bool {
    let (l, t, r, b) = shape_rect_dips(s);
    if x < l || x > r || y < t || y > b {
        return false;
    }
    let rad = s.r.min(s.w / 2.0).min(s.h / 2.0).max(0.0);
    let cx = x.clamp(l + rad, r - rad);
    let cy = y.clamp(t + rad, b - rad);
    (x - cx).hypot(y - cy) <= rad + 1e-3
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

/// The island's animated geometry: one spring per dimension.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Morph {
    pub w: Spring,
    pub h: Spring,
    pub r: Spring,
}

impl Morph {
    pub fn new(s: Shape) -> Self {
        Self { w: Spring::at(s.w), h: Spring::at(s.h), r: Spring::at(s.r) }
    }
    pub fn set_target(&mut self, s: Shape) {
        self.w.target = s.w;
        self.h.target = s.h;
        self.r.target = s.r;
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
        Shape { w: self.w.value.max(1.0), h: self.h.value.max(1.0), r: self.r.value.max(0.0) }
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

// ---------------------------------------------------------------- island state machine

/// Island state (UI thread). Hover expansion collapses on mouse leave; pipe commands are sticky.
#[derive(Clone, Debug)]
pub struct Island {
    pub mode: Mode,
    pub morph: Morph,
    /// Shape when the current transition started (for content fade).
    pub from: Shape,
    /// Expanded because the mouse is over it (not because of a command).
    pub hover_expanded: bool,
    pub hovering: bool,
}

impl Default for Island {
    fn default() -> Self {
        Self::new()
    }
}

impl Island {
    pub fn new() -> Self {
        let s = Mode::Collapsed.shape();
        Self { mode: Mode::Collapsed, morph: Morph::new(s), from: s, hover_expanded: false, hovering: false }
    }

    /// Switch mode. Returns true when an animation has to run.
    pub fn set_mode(&mut self, m: Mode) -> bool {
        if m == self.mode {
            return false;
        }
        self.mode = m;
        self.from = self.morph.shape();
        self.morph.set_target(m.shape());
        !self.morph.settled()
    }

    pub fn apply(&mut self, c: &Command) -> bool {
        match c {
            Command::Expand => {
                self.hover_expanded = false;
                self.set_mode(Mode::Expanded)
            }
            Command::Collapse => {
                self.hover_expanded = false;
                self.set_mode(Mode::Collapsed)
            }
            Command::Alert => {
                self.hover_expanded = false;
                self.set_mode(Mode::Alert)
            }
            _ => false,
        }
    }

    pub fn mouse_enter(&mut self) -> bool {
        self.hovering = true;
        if self.mode == Mode::Collapsed {
            self.hover_expanded = true;
            return self.set_mode(Mode::Expanded);
        }
        false
    }

    pub fn mouse_leave(&mut self) -> bool {
        self.hovering = false;
        if self.mode == Mode::Expanded && self.hover_expanded {
            self.hover_expanded = false;
            return self.set_mode(Mode::Collapsed);
        }
        false
    }

    pub fn animating(&self) -> bool {
        !self.morph.settled()
    }
}

// ---------------------------------------------------------------- control pipe protocol

use shima_store::island::Notice;
pub use shima_store::island::PIPE_NAME;

/// One request line of the island's pipe: a fixed allowlist, anything else is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    State,
    Expand,
    Collapse,
    Alert,
    Quit,
    Ping,
    /// Plugin states (answered by the pipe thread, like `state`).
    Plugins,
    /// `view <id>`: the plugin's last applied view (debugging).
    View(String),
    /// From shima-settings: `reload <id>`, `settings-changed <id>`, `island-settings`.
    Notice(Notice),
}

impl Command {
    pub fn parse(line: &str) -> Option<Self> {
        if let Some(n) = Notice::parse(line) {
            return Some(Self::Notice(n));
        }
        if let Some(id) = line.trim().strip_prefix("view ") {
            return shima_core::manifest::id_ok(id).then(|| Self::View(id.to_owned()));
        }
        match line.trim().to_ascii_lowercase().as_str() {
            "state" => Some(Self::State),
            "expand" => Some(Self::Expand),
            "collapse" => Some(Self::Collapse),
            "alert" => Some(Self::Alert),
            "quit" => Some(Self::Quit),
            "ping" => Some(Self::Ping),
            "plugins" => Some(Self::Plugins),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Expand => "expand",
            Self::Collapse => "collapse",
            Self::Alert => "alert",
            Self::Quit => "quit",
            Self::Ping => "ping",
            Self::Plugins => "plugins",
            Self::View(_) => "view",
            Self::Notice(Notice::Reload(_)) => shima_store::island::RELOAD,
            Self::Notice(Notice::SettingsChanged(_)) => shima_store::island::SETTINGS_CHANGED,
            Self::Notice(Notice::IslandSettings) => shima_store::island::ISLAND_SETTINGS,
        }
    }
}

/// What `state` answers. Filled by the UI thread, read by the pipe thread.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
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
    /// Frames drawn because the clock's minute changed.
    pub clock_frames: u64,
    pub animations_started: u64,
    /// Duration and frame count of the last animation that settled.
    pub last_anim_ms: u32,
    pub last_anim_frames: u64,
    pub pid: u32,
    pub renderer: &'static str,
}

impl Snapshot {
    pub fn to_json(&self) -> String {
        let r = |t: (i32, i32, i32, i32)| format!("{{\"left\":{},\"top\":{},\"right\":{},\"bottom\":{}}}", t.0, t.1, t.2, t.3);
        format!(
            "{{\"mode\":\"{}\",\"animating\":{},\"hovering\":{},\"window_rect\":{},\"shape_rect\":{},\"dpi\":{},\"frames_rendered_total\":{},\"frames_since_idle\":{},\"clock_frames\":{},\"animations_started\":{},\"last_anim_ms\":{},\"last_anim_frames\":{},\"pid\":{},\"renderer\":\"{}\"}}",
            self.mode,
            self.animating,
            self.hovering,
            r(self.window),
            r(self.shape),
            self.dpi,
            self.frames_rendered_total,
            self.frames_since_idle,
            self.clock_frames,
            self.animations_started,
            self.last_anim_ms,
            self.last_anim_frames,
            self.pid,
            self.renderer
        )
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

/// Island mode arguments: `[--d3d warp|hw] [--plugin <dir>]... [--dev-ping-idle-ms <ms>]`.
/// Installed plugins are discovered and run with the user's consent; `--plugin <dir>` is a dev
/// path that loads a folder WITHOUT consent, so it is refused unless `SHIMA_DEV=1`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IslandArgs {
    pub d3d: Option<String>,
    pub plugins: Vec<PathBuf>,
    /// Dev/test only: ping a silent plugin after this instead of 60 s (hang detection in tests).
    pub ping_idle_ms: Option<i64>,
}

impl IslandArgs {
    /// `SHIMA_DEV=1` allows `--plugin`.
    pub const DEV_ENV: &str = "SHIMA_DEV";

    /// `dev`: [`Self::DEV_ENV`] is `1`.
    pub fn parse(args: &[String], dev: bool) -> Result<Self, String> {
        let mut out = IslandArgs::default();
        let mut it = args.iter();
        while let Some(flag) = it.next() {
            let mut value = || it.next().cloned().ok_or_else(|| format!("{flag} needs a value"));
            match flag.as_str() {
                "--d3d" => out.d3d = Some(value()?),
                "--plugin" if !dev => return Err(format!("--plugin loads a folder WITHOUT consent: development only, set {}=1", Self::DEV_ENV)),
                "--plugin" => out.plugins.push(value()?.into()),
                "--dev-ping-idle-ms" => out.ping_idle_ms = Some(value()?.parse().ok().filter(|&v: &i64| v > 0).ok_or("--dev-ping-idle-ms takes a positive number")?),
                other => {
                    return Err(format!(
                        "unknown argument {other}; use --d3d, --plugin <dir>, --selftest <dir>, --identity-check <out>, --plugin-check <dir> or --settings"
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

    #[test]
    fn d3d_driver_defaults_to_warp_and_flag_beats_env() {
        assert_eq!(D3dDriver::select(None, None), Ok(D3dDriver::Warp));
        assert_eq!(D3dDriver::select(None, Some("HW")), Ok(D3dDriver::Hardware));
        assert_eq!(D3dDriver::select(Some("warp"), Some("hw")), Ok(D3dDriver::Warp));
        assert_eq!(D3dDriver::select(None, Some(" ")), Ok(D3dDriver::Warp));
        assert!(D3dDriver::select(Some("auto"), None).is_err());
    }

    #[test]
    fn island_args_take_repeated_plugins_and_reject_unknown_flags() {
        let a = |v: &[&str]| IslandArgs::parse(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>(), true);
        let got = a(&["--plugin", "a", "--d3d", "hw", "--plugin", "b", "--dev-ping-idle-ms", "1000"]).unwrap();
        assert_eq!(got, IslandArgs { d3d: Some("hw".into()), plugins: vec!["a".into(), "b".into()], ping_idle_ms: Some(1000) });
        assert!(a(&["--plugin"]).is_err());
        assert!(a(&["--dev-ping-idle-ms", "0"]).is_err());
        assert!(a(&["--bogus"]).is_err());
        let err = IslandArgs::parse(&["--plugin".into(), "a".into()], false).unwrap_err();
        assert!(err.contains("SHIMA_DEV=1"), "a dev plugin skips consent: refused outside dev runs");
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
    fn settled_island_does_not_animate() {
        let mut i = Island::new();
        assert!(!i.animating());
        assert!(!i.set_mode(Mode::Collapsed));
        assert!(i.set_mode(Mode::Expanded));
        for _ in 0..120 {
            i.morph.step(1.0 / 60.0);
        }
        assert!(!i.animating());
        assert_eq!(i.morph.shape(), Mode::Expanded.shape());
    }

    #[test]
    fn hover_expands_and_leave_collapses_only_hover_expansion() {
        let mut i = Island::new();
        assert!(i.mouse_enter());
        assert_eq!(i.mode, Mode::Expanded);
        i.morph.step(0.05);
        assert!(i.mouse_leave());
        assert_eq!(i.mode, Mode::Collapsed);
        // pipe expand is sticky
        i.apply(&Command::Expand);
        i.mouse_enter();
        assert!(!i.mouse_leave());
        assert_eq!(i.mode, Mode::Expanded);
        // alert is not replaced by hover
        i.apply(&Command::Alert);
        i.mouse_enter();
        assert_eq!(i.mode, Mode::Alert);
    }

    #[test]
    fn canvas_holds_overshoot() {
        let (w, h) = canvas_dips();
        let e = Mode::Expanded.shape();
        assert!(w >= e.w * 1.1);
        assert!(h >= TOP_MARGIN + e.h * 1.1);
        assert_eq!(canvas_px(96), (w as i32, h as i32));
        assert_eq!(canvas_px(144).0, (w * 1.5).ceil() as i32);
    }

    #[test]
    fn shape_hit_test_excludes_corners() {
        let s = Mode::Collapsed.shape();
        let (l, t, r, b) = shape_rect_dips(s);
        assert!(shape_contains(s, (l + r) / 2.0, (t + b) / 2.0));
        assert!(!shape_contains(s, l + 0.5, t + 0.5), "rounded corner is outside");
        assert!(!shape_contains(s, l - 1.0, t + 10.0));
        assert!(!shape_contains(s, (l + r) / 2.0, b + 1.0));
    }

    #[test]
    fn window_is_top_centre() {
        assert_eq!(window_origin(0, 0, 2560, 480), (1040, 0));
        assert_eq!(window_origin(-1920, 0, 0, 480), (-1200, 0));
    }

    #[test]
    fn commands_are_an_allowlist() {
        for c in ["state", "expand", "collapse", "alert", "quit", "ping", "plugins", "view hello", "reload hello", "settings-changed hello", "island-settings"] {
            assert_eq!(Command::parse(c).map(|c| c.name()), c.split(' ').next(), "{c}");
        }
        assert_eq!(Command::parse(" EXPAND\r\n"), Some(Command::Expand));
        assert_eq!(Command::parse("view ../x"), None);
        assert_eq!(Command::parse("rm -rf"), None);
        assert_eq!(ack_json(&Command::Expand), "{\"ok\":true,\"cmd\":\"expand\"}");
        assert_eq!(error_json("bad \"x\""), "{\"ok\":false,\"error\":\"bad x\"}");
    }

    #[test]
    fn snapshot_json_has_contract_fields() {
        let s = Snapshot { mode: "collapsed", dpi: 144, frames_rendered_total: 3, ..Default::default() };
        let j = s.to_json();
        for k in ["\"mode\":\"collapsed\"", "\"window_rect\":{", "\"dpi\":144", "\"frames_rendered_total\":3", "\"frames_since_idle\":0"] {
            assert!(j.contains(k), "{k} in {j}");
        }
    }

    #[test]
    fn closeness_goes_zero_to_one() {
        let mut i = Island::new();
        i.set_mode(Mode::Expanded);
        assert!(i.morph.closeness(i.from) < 0.01);
        for _ in 0..120 {
            i.morph.step(1.0 / 60.0);
        }
        assert_eq!(i.morph.closeness(i.from), 1.0);
    }
}
