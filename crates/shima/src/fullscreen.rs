//! Does a full-screen app hold the island's monitor? The portable rule behind hiding the island
//! (`SW_HIDE`) over games, videos and presentations: window facts in, hide/show out, so every
//! case is tested on Linux. The Windows side (`crate::island::fullscreen`) reads the facts of
//! the foreground window when a WinEvent hook fires and applies the verdict.
//!
//! Adapted from PixelPerch's `screen_state` / `is_fullscreen` (MIT, Rover1218; see
//! THIRD-PARTY-NOTICES.md): a window that covers the whole monitor is full screen unless it is a
//! framed maximized window (with an auto-hidden taskbar a maximized window covers the monitor
//! too); the desktop and the shell's own windows never are; a small topmost window (picture in
//! picture) brought to the front doesn't end it.
//!
//! Windows' "exclusive Direct3D app" state only reinforces the rule: it is session-wide, so it
//! hides the island only when the front window on the island's monitor fills at least
//! [`D3D_MIN_COVERAGE`] of it. No foreground window keeps the last verdict while a switch is under
//! way, but not for good: the last look after a trigger (about a second later) shows the island,
//! or it would stay hidden after a game closes with nothing taking the foreground.

/// A rectangle in physical pixels (`RECT`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn covers(&self, o: &Rect) -> bool {
        self.left <= o.left && self.top <= o.top && self.right >= o.right && self.bottom >= o.bottom
    }

    /// The share of `o`'s area this rectangle covers (0..=1).
    pub fn coverage_of(&self, o: &Rect) -> f64 {
        let w = (self.right.min(o.right) - self.left.max(o.left)).max(0) as f64;
        let h = (self.bottom.min(o.bottom) - self.top.max(o.top)).max(0) as f64;
        let area = ((o.right - o.left).max(0) as f64) * ((o.bottom - o.top).max(0) as f64);
        if area == 0.0 { 0.0 } else { w * h / area }
    }
}

/// How much of the island's monitor the front window must cover before Windows' "exclusive
/// Direct3D app" state (session-wide, it doesn't say which window or monitor) may hide the island:
/// a game in exclusive mode fills its monitor; a dialog or launcher in front of it doesn't.
pub const D3D_MIN_COVERAGE: f64 = 0.95;

/// Classes of the shell's own windows: they cover a monitor (the desktop) or come and go over a
/// full-screen app (Start, search, Alt+Tab, Task View) without being one.
pub const SHELL_CLASSES: [&str; 8] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
    "XamlExplorerHostIslandWindow",
    "MultitaskingViewFrame",
    "ForegroundStaging",
];

/// What the island reads of the foreground window (its root).
#[derive(Clone, Debug, PartialEq)]
pub struct Window<'a> {
    pub class: &'a str,
    /// Belongs to Shima's own process.
    pub ours: bool,
    /// `DWMWA_CLOAKED`: on another virtual desktop, a suspended UWP app.
    pub cloaked: bool,
    /// `MonitorFromWindow` is the island's monitor.
    pub on_island_monitor: bool,
    pub rect: Rect,
    /// `IsZoomed`.
    pub zoomed: bool,
    /// Has a caption or a sizing border.
    pub framed: bool,
    /// `WS_EX_TOPMOST`.
    pub topmost: bool,
}

pub struct Facts<'a> {
    /// `None` while Windows has no foreground window (between two activations, or after the
    /// full-screen app closed and nothing took its place).
    pub foreground: Option<Window<'a>>,
    /// The island's monitor, whole (`rcMonitor`, not the work area).
    pub monitor: Rect,
    /// `QUNS_RUNNING_D3D_FULL_SCREEN`: an exclusive-mode Direct3D app runs.
    pub d3d_full_screen: bool,
    /// The island is hidden for full screen right now.
    pub hidden: bool,
    /// The last look after a trigger (about a second later): no foreground window by now is not a
    /// switch under way.
    pub settled: bool,
}

/// Why the island shows or hides (the pipe's `fs_reason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// No foreground window: the last verdict stands (a switch is under way); once settled, the
    /// island shows.
    NoForeground,
    Ours,
    Cloaked,
    Shell,
    OtherMonitor,
    /// Smaller than the monitor (a normal or maximized window with the taskbar showing).
    NotCovering,
    /// Covers the monitor but is a framed maximized window (auto-hidden taskbar).
    Maximized,
    /// Covers the monitor: borderless game, F11, full-screen video, a slide show.
    Covers,
    /// Windows says an exclusive-mode Direct3D app runs and the front window fills nearly all of
    /// the island's monitor ([`D3D_MIN_COVERAGE`]).
    D3d,
    /// A small topmost window came to the front over a full-screen app.
    OverFullScreen,
}

impl Why {
    pub fn as_str(self) -> &'static str {
        match self {
            Why::NoForeground => "no-foreground",
            Why::Ours => "ours",
            Why::Cloaked => "cloaked",
            Why::Shell => "shell",
            Why::OtherMonitor => "other-monitor",
            Why::NotCovering => "not-covering",
            Why::Maximized => "maximized",
            Why::Covers => "covers",
            Why::D3d => "d3d",
            Why::OverFullScreen => "over-full-screen",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub hide: bool,
    pub why: Why,
}

pub fn decide(f: &Facts) -> Verdict {
    let v = |hide, why| Verdict { hide, why };
    let Some(w) = &f.foreground else { return v(f.hidden && !f.settled, Why::NoForeground) };
    if w.ours {
        return v(false, Why::Ours);
    }
    if w.cloaked {
        return v(false, Why::Cloaked);
    }
    if SHELL_CLASSES.contains(&w.class) {
        return v(false, Why::Shell);
    }
    if !w.on_island_monitor {
        return v(false, Why::OtherMonitor);
    }
    let covers = w.rect.covers(&f.monitor);
    // A browser going full screen from maximized keeps the maximized flag: no frame and exactly
    // the monitor is still full screen.
    if covers && (!w.zoomed || (!w.framed && w.rect == f.monitor)) {
        return v(true, Why::Covers);
    }
    if f.d3d_full_screen && w.rect.coverage_of(&f.monitor) >= D3D_MIN_COVERAGE {
        return v(true, Why::D3d);
    }
    if covers {
        return v(false, Why::Maximized);
    }
    if f.hidden && w.topmost {
        return v(true, Why::OverFullScreen);
    }
    v(false, Why::NotCovering)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: Rect = Rect { left: 0, top: 0, right: 2560, bottom: 1440 };
    /// The work area above a 48 px taskbar.
    const WORK: Rect = Rect { left: 0, top: 0, right: 2560, bottom: 1392 };

    fn game() -> Window<'static> {
        Window { class: "UnityWndClass", ours: false, cloaked: false, on_island_monitor: true, rect: MON, zoomed: false, framed: false, topmost: false }
    }

    fn verdict(w: Window, d3d: bool, hidden: bool) -> (bool, &'static str) {
        let v = decide(&Facts { foreground: Some(w), monitor: MON, d3d_full_screen: d3d, hidden, settled: false });
        (v.hide, v.why.as_str())
    }

    #[test]
    fn a_borderless_window_covering_the_monitor_hides_the_island() {
        assert_eq!(verdict(game(), false, false), (true, "covers"));
        // Larger than the monitor (a game's window with its border pushed off screen) too.
        assert_eq!(verdict(Window { rect: Rect { left: -8, top: -8, right: 2568, bottom: 1448 }, ..game() }, false, false), (true, "covers"));
    }

    #[test]
    fn covering_the_work_area_is_not_full_screen() {
        // A maximized window with the taskbar showing: its frame pokes past the work area only.
        let max = Window { class: "Chrome_WidgetWin_1", rect: Rect { left: -8, top: -8, right: 2568, bottom: WORK.bottom + 8 }, zoomed: true, framed: true, ..game() };
        assert_eq!(verdict(max.clone(), false, false), (false, "not-covering"));
        assert_eq!(verdict(Window { rect: WORK, zoomed: false, framed: false, ..max }, false, false), (false, "not-covering"));
    }

    #[test]
    fn a_framed_maximized_window_over_an_auto_hidden_taskbar_stays_maximized() {
        let max = Window { class: "Notepad", rect: Rect { left: -8, top: -8, right: 2568, bottom: 1448 }, zoomed: true, framed: true, ..game() };
        assert_eq!(verdict(max.clone(), false, false), (false, "maximized"));
        // The browser's F11 from maximized: still zoomed, no frame, exactly the monitor.
        assert_eq!(verdict(Window { rect: MON, framed: false, ..max.clone() }, false, false), (true, "covers"));
        // Zoomed without a frame but larger than the monitor is still a maximized window.
        assert_eq!(verdict(Window { framed: false, ..max }, false, false), (false, "maximized"));
    }

    #[test]
    fn the_shell_our_own_cloaked_and_other_monitor_windows_never_hide_it() {
        for class in SHELL_CLASSES {
            assert_eq!(verdict(Window { class, ..game() }, false, true), (false, "shell"), "{class}");
        }
        assert_eq!(verdict(Window { ours: true, ..game() }, true, false), (false, "ours"));
        assert_eq!(verdict(Window { cloaked: true, ..game() }, true, false), (false, "cloaked"));
        // Full screen on the second monitor: the island on the primary stays, even for exclusive D3D.
        assert_eq!(verdict(Window { on_island_monitor: false, ..game() }, true, false), (false, "other-monitor"));
    }

    #[test]
    fn exclusive_d3d_reinforces_only_when_the_front_window_fills_the_islands_monitor() {
        // A launcher or dialog in front of an exclusive-mode game: Windows' state alone is not enough.
        let small = Window { rect: Rect { left: 100, top: 100, right: 900, bottom: 700 }, ..game() };
        assert_eq!(verdict(small.clone(), true, false), (false, "not-covering"));
        assert_eq!(verdict(small, false, false), (false, "not-covering"));
        // Nearly the whole monitor (a game's client area, a few pixels short): hidden.
        let almost = Window { rect: Rect { left: 0, top: 0, right: 2560, bottom: 1400 }, ..game() };
        assert!(almost.rect.coverage_of(&MON) >= D3D_MIN_COVERAGE);
        assert_eq!(verdict(almost.clone(), true, false), (true, "d3d"));
        assert_eq!(verdict(almost, false, false), (false, "not-covering"));
        let off_screen = Rect { left: 5000, top: 0, right: 6000, bottom: 100 };
        assert_eq!(off_screen.coverage_of(&MON), 0.0);
    }

    #[test]
    fn a_small_topmost_window_over_full_screen_keeps_it_hidden_and_a_switch_keeps_the_last_verdict() {
        let pip = Window { rect: Rect { left: 2000, top: 1000, right: 2500, bottom: 1300 }, topmost: true, ..game() };
        assert_eq!(verdict(pip.clone(), false, true), (true, "over-full-screen"));
        assert_eq!(verdict(pip, false, false), (false, "not-covering"), "a topmost window alone hides nothing");
        for hidden in [false, true] {
            let v = decide(&Facts { foreground: None, monitor: MON, d3d_full_screen: false, hidden, settled: false });
            assert_eq!((v.hide, v.why), (hidden, Why::NoForeground));
        }
        // Still no foreground window a second later: the game closed, the island comes back.
        let v = decide(&Facts { foreground: None, monitor: MON, d3d_full_screen: false, hidden: true, settled: true });
        assert_eq!((v.hide, v.why), (false, Why::NoForeground));
    }
}
