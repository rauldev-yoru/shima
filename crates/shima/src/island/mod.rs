//! The resident island (Windows only): a borderless topmost tool window that never activates,
//! drawn with Direct2D into a DirectComposition swap chain. No webview, no egui, no global hooks.
//!
//! * Per-monitor-v2 DPI aware (manifest + runtime call); top-centre of the PRIMARY monitor, in the
//!   user's style: a notch flush with its top edge (drawn from just above it, so no seam shows)
//!   or the island floating below it; a style change applies at once.
//! * Fixed-size window that holds the tallest surface; a window region that follows the current
//!   shape (the notch's flares included: Windows shows nothing outside it) makes everything else
//!   click-through (hit testing goes to the windows below).
//! * What it shows comes from `crate::ui` over the plugin host: the pill's owner (or the clock),
//!   the expanded view with one tab per plugin, the alert banner, the first-use question of a
//!   URI scheme. A change is laid out again only when it touches what is on screen, and drawn
//!   only when the frame differs.
//! * Input: hover intent (`crate::ui::Intent`) from TrackMouseEvent(TME_HOVER | TME_LEAVE) on our
//!   own window with the system's hover time, and a short grace timer after the mouse leaves;
//!   clicks resolved by position on the frame on screen (press and release on the same box),
//!   attributed to the banner alert that frame showed and ignored for 400 ms after the banner
//!   changes under the pointer; a hovered banner holds its time. A click before the hover time
//!   counts as a resting pointer, so every page the mouse opened closes when it leaves; only the
//!   pipe's `expand` stays, until the mouse has been on it. WM_MOUSEACTIVATE answers
//!   MA_NOACTIVATE, so the island never takes focus (no Esc to close a page: leaving closes it).
//! * Idle renders nothing: the message loop blocks in GetMessage; a frame loop (paced by
//!   DwmFlush) runs only while the shape springs or a bounded pulse/sweep is on screen; host-
//!   advanced values (the clock's minute, countdowns, a banner leaving, staleness) arm one one-shot
//!   timer. A time set, a zone or regional-format change and a resume from sleep lay out again
//!   and re-arm it (timers don't run while asleep). With animations off (Settings >
//!   Accessibility), and for a plugin's update of the page on screen, the shape jumps to its
//!   target in one frame.
//! * Hides (`SW_HIDE`) while a full-screen app holds its monitor (`fullscreen`): no frame, no
//!   host timer, alerts wait (busy), plugins keep running; comes back without activating, topmost
//!   again, at its current shape. Locked or with the display off it draws nothing either. The
//!   control pipe's `suspend` hides it and frees the pipe for a dev build (PC test harness), and
//!   the tray menu's "Ocultar isla" hides it until "Mostrar isla" (or the next start).
//! * A tray icon (`tray`): settings, hide/show, start with Windows, quit; a red dot while a
//!   critical alert waits for a hidden island. A second start of shima.exe asks this one to open
//!   the settings (a start by Windows' `Run` just ends).
//! * Hosts the installed plugins the user approved (and `--plugin` folders with `SHIMA_DEV=1`);
//!   shima-settings tells it what changed through the control pipe (`reload`,
//!   `settings-changed`, `island-settings`). The plugins' threads fill the host's [`Inbox`]
//!   and post ONE `WM_APP_PLUGIN` per batch; each message drains a bounded batch and a
//!   low-priority timer continues a backlog, so input, paint and timers keep their turn.

pub mod effects;
pub mod fullscreen;
pub mod locale;
pub mod paint;
pub mod pipe;
pub mod render;
pub mod selftest;
pub mod tray;

use crate::fullscreen::Why;
use crate::host::spawn_win::WinBackend;
use crate::host::{Clock, Host, Inbox, Options};
use crate::install::Roots;
use crate::model::{
    Command, D3dDriver, IslandArgs, Morph, Region, Shape, Snapshot, Style, SystemEvent, ack_json, canvas_dips, canvas_px, error_json, pill, region_px, shape_rect_dips,
    target_shape, top_margin, window_origin,
};
use crate::tray::TrayCmd;
use crate::ui::{DEV_SOURCE, Effect, Intent, IntentStep, NodeClock, Scene, Surface, Ui, banner_id};
use paint::{Body, Painter};
use render::GpuTarget;
use serde_json::json;
use shima_core::alerts::{Live, Presence};
use shima_core::layout::{Anim, Frame, NodeBox};
use shima_core::theme::Theme;
use shima_core::time;
use shima_core::validate;
use shima_core::view::{Action, AlertSpec, Severity};
use shima_store::island::Notice;
use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, RGN_ERROR, RGN_OR,
    SetWindowRgn,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{HPOWERNOTIFY, POWERBROADCAST_SETTING, RegisterPowerSettingNotification, UnregisterPowerSettingNotification};
use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::SystemServices::GUID_SESSION_DISPLAY_STATUS;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadDescription};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_CANCEL, TME_HOVER, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::Shell::ABN_FULLSCREENAPP;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

const SURFACE_TIMER: usize = 1;
const PLUGIN_TIMER: usize = 2;
/// Continues draining a plugin backlog; WM_TIMER comes after input and paint.
const PLUGIN_DRAIN_TIMER: usize = 3;
/// The pipe's `hover on` waits the hover time on this timer (no real mouse to rest).
const HOVER_TIMER: usize = 4;
const GRACE_TIMER: usize = 5;
/// A full-screen trigger waits this long for the burst it belongs to (a window going full screen
/// moves and resizes several times), then the verdict is checked once more after
/// [`FS_RECHECK_MS`] (a browser finishes going full screen late).
const FS_TIMER: usize = 6;
const FS_DEBOUNCE_MS: u32 = 150;
const FS_RECHECK_TIMER: usize = 7;
const FS_RECHECK_MS: u32 = 500;
/// Hidden while Windows reports no foreground window even at the recheck: one more look after
/// this long, when a lasting "none" (the game closed) shows the island again.
const FS_SETTLE_TIMER: usize = 9;
const FS_SETTLE_MS: u32 = 1_000;
/// Session notifications refused early in a sign-in (Remote Desktop Services not started yet,
/// `RPC_S_INVALID_BINDING`) are retried on this timer, [`WTS_RETRIES`] times.
const WTS_TIMER: usize = 8;
const WTS_RETRY_MS: u32 = 2_000;
const WTS_RETRIES: u32 = 5;
const RPC_S_INVALID_BINDING: u32 = 1702;

/// Which look at the foreground window a full-screen timer asks for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FsPass {
    First,
    Recheck,
    /// No foreground window for a second now: it isn't a switch under way.
    Settle,
}
const WM_MOUSEHOVER: u32 = 0x02A1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_PLUGIN: u32 = WM_APP + 2;
const PBT_APMRESUMEAUTOMATIC: usize = 0x12;
/// `sim intl`: Windows refuses to post WM_SETTINGCHANGE (sync-only), so the pipe posts this one,
/// routed to the same handler.
const WM_APP_SIM_SETTINGCHANGE: u32 = WM_APP + 4;
/// `sim display-off|on`: the real notice carries a pointer (sync-only), so this one, `wParam` =
/// 1 for off, goes to the same handler.
const WM_APP_SIM_DISPLAY: u32 = WM_APP + 7;
/// While an alert waits out Windows' busy state (full screen, presentation): nothing tells us
/// when it ends.
const PRESENCE_RECHECK_MS: i64 = 60_000;
/// After the banner changes (or a question appears) under the pointer, a click within this is
/// ignored there: it was aimed at what the user saw before.
const INPUT_GUARD: Duration = Duration::from_millis(400);

struct App {
    hwnd: HWND,
    driver: D3dDriver,
    args: IslandArgs,
    /// `None` after a lost device until the next frame recreates it.
    gpu: Option<GpuTarget>,
    /// One log line per GPU incident, not one per frame while it lasts.
    gpu_error_logged: bool,
    painter: Painter,
    /// The user's clock and date formats.
    local: locale::WinFormat,
    theme: Theme,
    reduced_motion: bool,
    /// The user's "Estilo" (shima-settings): notch flush with the edge, or the floating island.
    style: Style,
    dpi: u32,
    origin: (i32, i32),
    canvas: (i32, i32),
    ui: Ui,
    morph: Morph,
    /// Shape when the current transition started (the content fades in with it).
    from: Shape,
    surface: Surface,
    frame: Frame,
    /// What the frame shows besides itself: the page's plugin (visibility), when it goes stale,
    /// the banner's alert ([`banner_id`]).
    visible: Option<String>,
    stale_at: Option<i64>,
    banner: Option<String>,
    /// The banner alert whose time the pointer holds ([`shima_core::alerts::AlertQueue::hold`]).
    held: Option<String>,
    /// Windows' notification state, read on every refresh and timer, never per animation frame.
    presence: Presence,
    /// When the surface on screen appeared: pulses and sweeps count from it, or from when their
    /// node last changed on screen.
    content_t0: Instant,
    nodes: NodeClock,
    intent: Intent,
    /// The box under WM_LBUTTONDOWN: a click is a press and a release on the same box.
    pressed: Option<NodeBox>,
    /// Where the mouse is (client px) while over the island: hover follows what a refresh puts
    /// under it.
    pointer: Option<(i32, i32)>,
    /// Clicks on the banner or the question wait until then ([`INPUT_GUARD`]).
    armed_at: Instant,
    tracking: bool,
    region: Option<Region>,
    last_tick: Instant,
    frames_total: u64,
    frames_since_idle: u64,
    timer_frames: u64,
    /// When the one-shot surface timer fires (Unix ms).
    timer_due: Option<i64>,
    last_frame_ms: i64,
    system_events: u64,
    animations: u64,
    anim_started: Instant,
    anim_frames: u64,
    last_anim_ms: u32,
    last_anim_frames: u64,
    snap: Arc<Mutex<Snapshot>>,
    host: Host<WinBackend>,
    inbox: Inbox,
    /// Monotonic + wall time for the plugin host.
    ticks: Clock,
    /// Host changes already looked at.
    epoch: u64,
    /// The pipe's `plugins` answer, refreshed after every plugin event or timer.
    plugins_json: Arc<Mutex<String>>,
    /// Pipe commands waiting for the UI thread.
    cmds: pipe::Inbox,
    /// Failed opens and copies coming back from their threads.
    report: effects::Report,
    quitting: bool,
    /// Full-screen hooks; `None` once the window closes.
    fs: Option<fullscreen::Watch>,
    /// Dev `sim foreground <hwnd>`: judged instead of the foreground window.
    fs_target: Option<HWND>,
    fs_hidden: bool,
    fs_events: u64,
    fs_evals: u64,
    fs_reason: Why,
    /// `suspend`: hidden, the pipe's name given up until the harness resumes it.
    suspended: bool,
    locked: bool,
    display_off: bool,
    /// The next frame shows the target shape at once (no spring) after a pause.
    jump: bool,
    /// Cursor (screen px) at the last button press or release: a click that shrank the surface
    /// under a still pointer is not a leave ([`crate::ui::pointer_left`]).
    click_at: Option<(i32, i32)>,
    power: Option<HPOWERNOTIFY>,
    /// Session-notification registrations still to try ([`WTS_TIMER`]); 0 once done or given up.
    wts_left: u32,
    /// The notification-area icon; `None` if it could not be created, and once the window closes.
    tray: Option<tray::Tray>,
    /// The tray menu's "Ocultar isla": hidden until "Mostrar isla"; a restart shows it again.
    user_hidden: bool,
    /// Where this island's `Run` value lives (the tray menu's "Iniciar con Windows").
    install: std::result::Result<Roots, String>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// The monitor the island lives on: where `layout` puts it and what the full-screen rule and
/// its hooks compare against.
struct IslandMonitor {
    handle: HMONITOR,
    /// The whole monitor (`rcMonitor`), not its work area.
    rect: RECT,
    dpi: u32,
}

/// The primary monitor, for now (choosing one is a later setting: only this changes then).
fn island_monitor() -> IslandMonitor {
    unsafe {
        let handle = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(handle, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        IslandMonitor { handle, rect: mi.rcMonitor, dpi: dx.max(96) }
    }
}

/// The local clock now (Unix ms shifted by the zone), for the clock, `time` nodes and quiet hours.
/// Read from Windows every time, so a new time zone counts at once.
fn local_ms() -> i64 {
    let t = unsafe { GetLocalTime() };
    let n = |v: u16| i64::from(v);
    time::civil_ms(n(t.wYear), n(t.wMonth), n(t.wDay), n(t.wHour), n(t.wMinute), n(t.wSecond), n(t.wMilliseconds))
}

/// Everything one layout produced.
struct Composed {
    surface: Surface,
    frame: Frame,
    visible: Option<String>,
    stale_at: Option<i64>,
    banner: Option<String>,
}

/// Where `frame`'s top-left corner goes (DIPs): centred, hanging from the style's top margin.
fn origin_of(frame: &Frame, style: Style) -> (f32, f32) {
    ((canvas_dips().0 - frame.w) / 2.0, top_margin(style))
}

fn dev_alert(sev: Severity, key: &str) -> Option<AlertSpec> {
    let v = json!({"key": key, "severity": sev, "title": format!("Alerta de prueba ({key})"), "body": "Enviada por el pipe de control",
        "actions": [{"id": "open", "text": "Abrir", "kind": "open_url", "url": "https://example.org/"},
                    {"id": "copy", "text": "Copiar", "kind": "copy", "text_to_copy": key}]});
    serde_json::from_value(v).ok()
}

impl App {
    fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    /// Shape rect in canvas pixels.
    fn shape_px(&self) -> (i32, i32, i32, i32) {
        let (l, t, r, b) = shape_rect_dips(self.morph.shape(), self.style);
        let s = self.scale();
        ((l * s).floor() as i32, (t * s).floor() as i32, (r * s).ceil() as i32, (b * s).ceil() as i32)
    }

    /// Where the frame's top-left corner goes (DIPs): centred, hanging from the top margin.
    fn frame_origin(&self) -> (f32, f32) {
        origin_of(&self.frame, self.style)
    }

    /// The clickable box of `frame` under client pixel (`x`, `y`).
    fn box_at(&self, frame: &Frame, x: i32, y: i32) -> Option<NodeBox> {
        let (s, (ox, oy)) = (self.scale(), origin_of(frame, self.style));
        frame.hit(x as f32 / s - ox, y as f32 / s - oy).cloned()
    }

    /// Build the [`Scene`] from the host and run `f` with it and the UI state. Advances the
    /// alert queue (a banner's time running out) as a side effect.
    fn with_scene<R>(&mut self, f: impl FnOnce(&mut Ui, &Scene, &Host<WinBackend>) -> R) -> R {
        let now = self.ticks.now();
        let local = local_ms();
        let local_min = (local / 60_000).rem_euclid(24 * 60) as u16;
        let banner: Option<(Live, usize)> = self.host.alerts.banner(now.wall, local_min, self.presence).map(|(l, n)| (l.clone(), n));
        let clock = time::Clock { now_ms: now.wall, utc_offset_min: ((local - now.wall) as f64 / 60_000.0).round() as i32 };
        let changed = self.nodes.ages(now.mono);
        let anim = (!self.reduced_motion).then(|| Anim { t: self.content_t0.elapsed().as_millis() as i64, changed: &changed });
        let faces = self.host.faces();
        let scene = Scene {
            faces: &faces,
            owner: self.host.owner(),
            banner: banner.as_ref().map(|(l, n)| (l, *n)),
            listed: self.host.alerts.listed(),
            clock,
            local: &self.local,
            theme: &self.theme,
            measure: &self.painter,
            anim,
        };
        f(&mut self.ui, &scene, &self.host)
    }

    fn compose(&mut self) -> Composed {
        crate::diag::bump(&crate::diag::COMPOSES);
        self.with_scene(|ui, s, _| {
            let (surface, frame) = ui.compose(s);
            Composed { surface, frame, visible: ui.visible_plugin(s).map(str::to_owned), stale_at: ui.stale_at(s), banner: s.banner.map(|(l, _)| banner_id(l)) }
        })
    }

    fn gpu_error(&mut self, msg: String) {
        if !self.gpu_error_logged {
            log(&msg);
            self.gpu_error_logged = true;
        }
    }

    /// Draw one frame. A lost device is released and recreated (DComp allows one target per
    /// window, so the old one goes first) and the frame drawn again once.
    fn render(&mut self) {
        let shape = self.morph.shape();
        let (l, t, _, _) = shape_rect_dips(shape, self.style);
        let body = Body { x: l, y: t, shape, style: self.style };
        let (origin, alpha) = (self.frame_origin(), self.morph.closeness(self.from));
        for attempt in 0..2 {
            if self.gpu.is_none() {
                match GpuTarget::new(self.hwnd, self.canvas.0, self.canvas.1, self.driver) {
                    Ok(g) => self.gpu = Some(g),
                    Err(e) => {
                        self.gpu_error(format!("GPU target recreation failed: {e}"));
                        break;
                    }
                }
            }
            let (painter, frame, theme) = (&self.painter, &self.frame, &self.theme);
            let Some(gpu) = self.gpu.as_mut() else { break };
            match gpu.render(self.dpi as f32, |rt, brush| painter.draw(rt, brush, frame, theme, origin, Some(body), alpha)) {
                Ok(()) => {
                    self.gpu_error_logged = false;
                    break;
                }
                Err(e) if attempt == 0 && render::device_lost(&e) => {
                    self.gpu = None;
                    self.gpu_error(format!("device lost, recreating: {e}"));
                }
                Err(e) => {
                    self.gpu_error(format!("render failed: {e}"));
                    break;
                }
            }
        }
        self.frames_total += 1;
        self.frames_since_idle += 1;
        self.last_frame_ms = self.ticks.now().wall;
        self.update_region();
    }

    /// Window region = current shape ([`region_px`]: the body, plus the notch's flares, which
    /// would not show outside it): outside it the window takes no mouse input, so clicks reach
    /// whatever is below. On a GDI failure the old region stays and the next frame retries: a
    /// null region would make the whole canvas take clicks.
    fn update_region(&mut self) {
        let key = region_px(self.morph.shape(), self.style, self.scale());
        if self.region == Some(key) {
            return;
        }
        let (l, t, r, b, e) = key.body;
        unsafe {
            let rgn = CreateRoundRectRgn(l, t, r, b, e, e);
            if rgn.is_invalid() {
                return;
            }
            let mut ok = true;
            if let Some((l, t, r, b)) = key.flares {
                let band = CreateRectRgn(l, t, r, b);
                ok = !band.is_invalid() && CombineRgn(Some(rgn), Some(rgn), Some(band), RGN_OR) != RGN_ERROR;
                if !band.is_invalid() {
                    let _ = DeleteObject(band.into());
                }
            }
            // Only a region the system took is its to free.
            if ok && SetWindowRgn(self.hwnd, Some(rgn), false) != 0 {
                self.region = Some(key);
            } else {
                let _ = DeleteObject(rgn.into());
            }
        }
    }

    fn animating(&self) -> bool {
        !self.paused() && (!self.morph.settled() || self.frame.animating)
    }

    /// Why the window is hidden, if it is.
    fn hidden(&self) -> Option<&'static str> {
        if self.suspended {
            Some("suspended")
        } else if self.fs_hidden {
            Some("fullscreen")
        } else if self.user_hidden {
            Some("user")
        } else {
            None
        }
    }

    /// Nothing to draw: hidden, the session locked or the display off. Host-advanced timers stop;
    /// plugins keep running and the next refresh after it catches up.
    fn paused(&self) -> bool {
        self.hidden().is_some() || self.locked || self.display_off
    }

    /// Apply a change of what hides the island or stops its drawing (`was`: paused before it).
    fn reconsider(&mut self, was: bool) {
        let hide = self.hidden().is_some();
        unsafe {
            let shown = IsWindowVisible(self.hwnd).as_bool();
            if hide && shown {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            } else if !hide && !shown {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.topmost();
            }
        }
        match (was, self.paused()) {
            (false, true) => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), SURFACE_TIMER);
                }
                self.timer_due = None;
                // A page's plugin stops working for a page nobody sees.
                if self.visible.take().is_some() {
                    self.host.set_visible(None, self.ticks.now());
                }
                if hide {
                    self.presence = Presence::Busy;
                }
            }
            (true, false) => {
                // Back where it should be at once, drawn again whatever the last frame was.
                self.jump = true;
                self.frame = Frame::default();
                self.refresh();
            }
            _ => {}
        }
        self.publish();
    }

    fn topmost(&self) {
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// A full-screen trigger: judge again once the burst settles.
    fn fs_trigger(&mut self, foreground_changed: bool) {
        self.fs_events += 1;
        if foreground_changed && let Some(fs) = self.fs.as_mut() {
            fs.rehook();
        }
        self.fs_schedule();
    }

    fn fs_schedule(&self) {
        unsafe {
            SetTimer(Some(self.hwnd), FS_TIMER, FS_DEBOUNCE_MS, None);
        }
    }

    /// Read the foreground window and hide or show; a first look after a trigger arms a recheck,
    /// and a recheck that still finds no foreground window while hidden arms one last look.
    fn fs_evaluate(&mut self, pass: FsPass) {
        // Monitors or the foreground window's monitor may change without a foreground event (a
        // display unplugged, the PC woke up): the location hook follows what is judged now.
        if self.fs_target.is_none()
            && let Some(fs) = self.fs.as_mut()
        {
            fs.rehook();
        }
        let v = fullscreen::read(self.fs_target, self.fs_hidden, pass == FsPass::Settle);
        (self.fs_evals, self.fs_reason) = (self.fs_evals + 1, v.why);
        if v.hide != self.fs_hidden {
            let was = self.paused();
            self.fs_hidden = v.hide;
            log(&format!("full screen: {} ({})", if v.hide { "hidden" } else { "shown" }, v.why.as_str()));
            self.reconsider(was);
        }
        let next = match pass {
            FsPass::First => Some((FS_RECHECK_TIMER, FS_RECHECK_MS)),
            FsPass::Recheck if v.why == Why::NoForeground && self.fs_hidden => Some((FS_SETTLE_TIMER, FS_SETTLE_MS)),
            _ => None,
        };
        if let Some((id, ms)) = next {
            unsafe {
                SetTimer(Some(self.hwnd), id, ms, None);
            }
        }
        self.publish();
    }

    /// The pipe's `suspend` (`on`), or its end: the pipe thread's resume, or the tray's "Mostrar
    /// isla" (which wakes the pipe thread too). The pipe thread reports again once it has its
    /// name back, so an end may come twice.
    fn suspend(&mut self, on: bool) {
        if on == self.suspended {
            return;
        }
        if !on {
            // `island-settings` notices sent meanwhile went to whoever held the pipe's name. Still
            // paused here, so the new style is drawn once, when the island shows again.
            self.reread_island_settings();
        }
        let was = self.paused();
        self.suspended = on;
        log(if on { "suspended by the control pipe" } else { "resumed" });
        self.reconsider(was);
        if !on {
            self.fs_schedule();
        }
    }

    /// The user signs out or Windows shuts down: Windows ends the process right after this
    /// returns, so plugins are stopped now, not after their shutdown grace.
    fn end_session(&mut self) {
        let t = Instant::now();
        self.quitting = true;
        self.host.stop_now(self.ticks.now());
        log(&format!("session ending: plugins stopped in {} ms", t.elapsed().as_millis()));
        self.close();
    }

    /// One more try at the session notifications ([`WTS_TIMER`]).
    fn wts_retry(&mut self) {
        self.wts_left = self.wts_left.saturating_sub(1);
        let r = unsafe { WTSRegisterSessionNotification(self.hwnd, NOTIFY_FOR_THIS_SESSION) };
        let tries = WTS_RETRIES - self.wts_left;
        match &r {
            Ok(()) => log(&format!("session notifications registered at retry {tries}")),
            Err(e) if self.wts_left == 0 => log(&format!("session notifications unavailable after {tries} retries: {e}")),
            Err(_) => return,
        }
        self.wts_left = 0;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), WTS_TIMER);
        }
    }

    /// Unregister what names the window, then destroy it (the message loop ends).
    fn close(&mut self) {
        self.fs = None;
        // No ghost icon left in the notification area.
        self.tray = None;
        unsafe {
            if let Some(p) = self.power.take() {
                let _ = UnregisterPowerSettingNotification(p);
            }
            let _ = WTSUnRegisterSessionNotification(self.hwnd);
            let _ = DestroyWindow(self.hwnd);
        }
    }

    /// Lay out what is on screen again and draw it if it changed (springing to a new shape when
    /// its size did). Returns whether a frame was drawn.
    fn refresh(&mut self) -> bool {
        self.refresh_with(false)
    }

    /// [`Self::refresh`]; `content`: what changed came by itself (a plugin update, a timer), not
    /// from the user.
    fn refresh_with(&mut self, content: bool) -> bool {
        if self.paused() {
            // Nothing is shown or advanced: the refresh when the pause ends catches up.
            self.publish();
            return false;
        }
        self.presence = match self.args.presence {
            Some(p) => p,
            None if self.host.alerts.live().is_empty() => Presence::Free,
            None => effects::presence(),
        };
        let mut c = self.compose();
        if c.banner != self.banner || (c.surface == Surface::Confirm && self.surface != Surface::Confirm) {
            // What a click lands on changed under the pointer (a banner's time ran out, a crit took
            // over, the question appeared): the old alert's mute menu goes, and a click aimed at
            // what was there before doesn't land on what is there now.
            self.armed_at = Instant::now() + INPUT_GUARD;
            if std::mem::take(&mut self.ui.mute_menu) {
                c = self.compose();
            }
        }
        // Hovered: the banner's time stops while the user reads or reaches for a control.
        self.hold((self.ui.hovering && c.surface == Surface::Banner).then(|| c.banner.clone()).flatten());
        if let Some((x, y)) = self.pointer {
            // The boxes may have moved under a resting pointer (a plugin update, a new surface).
            let hover = self.box_at(&c.frame, x, y).map(|b| b.id);
            if hover != self.ui.hover {
                self.ui.hover = hover;
                c = self.compose();
            }
        }
        let appeared = c.surface != self.surface;
        let changed = appeared || c.frame != self.frame;
        let (before, after) = ((self.surface, self.visible.as_deref()), (c.surface, c.visible.as_deref()));
        let same_page = content && after.0 == Surface::Page && before == after;
        let snap = crate::ui::snaps(before, after, content, self.morph.settled());
        if appeared {
            self.content_t0 = Instant::now();
            self.nodes.appeared();
        }
        let target = target_shape(self.style, c.surface, c.frame.w, c.frame.h, c.frame.radius);
        (self.surface, self.frame, self.stale_at, self.banner) = (c.surface, c.frame, c.stale_at, c.banner);
        if c.visible != self.visible {
            self.host.set_visible(c.visible.as_deref(), self.ticks.now());
            self.visible = c.visible;
        }
        let was_animating = self.animating();
        let reshaped = target != self.morph.target();
        if std::mem::take(&mut self.jump) || (reshaped && (self.reduced_motion || snap)) {
            // No spring: the next frame shows the new shape whole.
            (self.morph, self.from) = (Morph::new(target), target);
        } else if reshaped {
            if !same_page {
                // A plugin update during the user's spring (opening, a tab) retargets it without
                // fading the content out again.
                self.from = self.morph.shape();
            }
            self.morph.set_target(target);
        }
        let drawn = if self.animating() {
            if !was_animating {
                self.animations += 1;
                self.last_tick = Instant::now();
                self.anim_started = self.last_tick;
                self.anim_frames = 0;
            }
            false
        } else if changed {
            self.render();
            true
        } else {
            false
        };
        if reshaped && !self.animating() {
            self.pointer_check();
        }
        self.arm_surface_timer();
        self.publish();
        drawn
    }

    /// The window region changed (SetWindowRgn) under a pointer that stayed still: Windows may send
    /// no WM_MOUSELEAVE for that (it does for a window shown, hidden or moved), so a page closed
    /// under a resting pointer never got its leave. Look where the cursor is; a pointer found over
    /// the island is left alone ([`crate::ui::pointer_left`]).
    fn pointer_check(&mut self) {
        let mut p = POINT::default();
        if self.paused() || unsafe { GetCursorPos(&mut p) }.is_err() {
            return;
        }
        let over = unsafe { WindowFromPoint(p) } == self.hwnd;
        if crate::ui::pointer_left(over, self.tracking, self.click_at, (p.x, p.y)) {
            // Its WM_MOUSELEAVE may still come: cancelled, so the leave happens once. TME_CANCEL
            // names every kind of tracking it cancels.
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_CANCEL | TME_LEAVE | TME_HOVER,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            self.mouse_leave();
        }
    }

    /// Hold the banner alert `next` (`<source>/<key>`) and release the one held before.
    fn hold(&mut self, next: Option<String>) {
        if next == self.held {
            return;
        }
        let now = self.ticks.now().wall;
        for (id, on) in [(self.held.take(), false), (next.clone(), true)] {
            if let Some((plugin, key)) = id.as_deref().and_then(|i| i.split_once('/')) {
                self.host.alerts.hold(plugin, key, on, now);
            }
        }
        self.held = next;
    }

    /// One animation frame (the shape springs, or a pulse/sweep moves).
    fn tick(&mut self) {
        let now = Instant::now();
        let dt = (now - self.last_tick).as_secs_f32().min(1.0 / 30.0);
        self.last_tick = now;
        self.morph.step(dt);
        if self.frame.animating {
            let c = self.compose();
            if c.surface != self.surface || c.banner != self.banner {
                // Something else is on screen now (a banner's time ran out mid-pulse): lay it out
                // properly instead of drawing its frame into the old shape.
                self.refresh();
                return;
            }
            self.frame = c.frame;
        }
        self.render();
        self.anim_frames += 1;
        if !self.animating() {
            // Settled: the island is idle from here on.
            self.frames_since_idle = 0;
            self.last_anim_ms = self.anim_started.elapsed().as_millis() as u32;
            self.last_anim_frames = self.anim_frames;
            self.arm_surface_timer();
            self.pointer_check();
        }
        self.publish();
    }

    /// One one-shot timer for whatever changes on screen by itself next: the clock's minute, a
    /// countdown, the banner's time, a snooze or quiet hours ending, the page turning stale.
    fn arm_surface_timer(&mut self) {
        let now = self.ticks.now().wall;
        let local_min = (local_ms() / 60_000).rem_euclid(24 * 60) as u16;
        let waiting = self.banner.is_none() && self.host.alerts.live().len() > self.host.alerts.listed();
        let recheck = waiting.then_some(now + PRESENCE_RECHECK_MS);
        let alerts = self.host.alerts.next_deadline(now, local_min);
        let next = [self.frame.next_change, alerts, self.stale_at, recheck].into_iter().flatten().min();
        self.timer_due = next;
        unsafe {
            match next {
                Some(t) => {
                    SetTimer(Some(self.hwnd), SURFACE_TIMER, (t - now).clamp(1, i32::MAX as i64) as u32, None);
                }
                None => {
                    let _ = KillTimer(Some(self.hwnd), SURFACE_TIMER);
                }
            }
        }
    }

    fn publish(&self) {
        let (l, t, r, b) = self.shape_px();
        let (ox, oy) = self.origin;
        let crit_waiting = self.hidden().is_some() && self.host.alerts.waiting_crit();
        if let Some(tray) = &self.tray {
            tray.set_look(crit_waiting, self.user_hidden);
        }
        if let Ok(mut s) = self.snap.lock() {
            *s = Snapshot {
                mode: self.surface.as_str(),
                animating: self.animating(),
                hovering: self.ui.hovering,
                window: (ox, oy, ox + self.canvas.0, oy + self.canvas.1),
                shape: (ox + l, oy + t, ox + r, oy + b),
                dpi: self.dpi,
                frames_rendered_total: self.frames_total,
                frames_since_idle: self.frames_since_idle,
                guard_until_ms: self.armed_at.checked_duration_since(Instant::now()).map(|d| self.ticks.now().wall + d.as_millis() as i64),
                timer_frames: self.timer_frames,
                timer_due_ms: self.timer_due,
                last_frame_ms: self.last_frame_ms,
                system_events: self.system_events,
                animations_started: self.animations,
                last_anim_ms: self.last_anim_ms,
                last_anim_frames: self.last_anim_frames,
                pid: std::process::id(),
                renderer: match self.driver {
                    D3dDriver::Warp => "d2d-dcomp-warp",
                    D3dDriver::Hardware => "d2d-dcomp-hw",
                },
                owner: self.host.owner().plugin.map(str::to_owned),
                tab: self.visible.clone(),
                banner: self.banner.clone(),
                high_contrast: self.theme.hc,
                reduced_motion: self.reduced_motion,
                style: self.style,
                presence: match self.presence {
                    Presence::Free => "free",
                    Presence::QuietTime => "quiet",
                    Presence::Busy => "busy",
                },
                lyrics_requests: crate::builtin::music::lyrics_requests(),
                hidden: self.hidden(),
                locked: self.locked,
                display_off: self.display_off,
                fs_events: self.fs_events,
                fs_evals: self.fs_evals,
                fs_hook_calls: fullscreen::HOOK_CALLS.load(std::sync::atomic::Ordering::Relaxed),
                fs_location_hook: self.fs.as_ref().is_some_and(fullscreen::Watch::location_hooked),
                fs_reason: self.fs_reason.as_str(),
                crit_waiting,
                window_visible: unsafe { IsWindowVisible(self.hwnd) }.as_bool(),
                topmost: unsafe { GetWindowLongW(self.hwnd, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0 != 0,
                tray: match &self.tray {
                    Some(t) if t.added() => "added",
                    Some(_) => "failed",
                    None => "none",
                },
                tray_adds: self.tray.as_ref().map_or(0, tray::Tray::adds),
                tray_dot: self.tray.as_ref().is_some_and(tray::Tray::dot),
                tray_guid: self.tray.as_ref().map(tray::Tray::guid).unwrap_or_default(),
                diag: crate::diag::Diag::default(),
            };
        }
    }

    /// Place the window on the primary monitor at its DPI. Display, DPI and work-area changes
    /// all land here, often several for one change (a new primary sends each): only a real move
    /// or resize does anything.
    fn layout(&mut self) {
        let IslandMonitor { rect: mon, dpi, .. } = island_monitor();
        let canvas = canvas_px(dpi);
        let origin = window_origin(mon.left, mon.top, mon.right, canvas.0);
        if (dpi, canvas, origin) == (self.dpi, self.canvas, self.origin) {
            return;
        }
        (self.dpi, self.canvas, self.origin) = (dpi, canvas, origin);
        if let Some(t) = self.tray.as_mut() {
            t.reload_icons();
        }
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), self.origin.0, self.origin.1, self.canvas.0, self.canvas.1, SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        }
        if let Some(gpu) = self.gpu.as_mut()
            && let Err(e) = gpu.resize(self.canvas.0, self.canvas.1)
        {
            // Lost device or not, a fresh target at the new size is the way back.
            self.gpu = None;
            self.gpu_error(format!("resize failed, recreating: {e}"));
        }
        self.region = None;
        if !self.paused() {
            self.render();
        }
        self.pointer_check();
        self.publish();
    }

    /// Quiet hours, plugin order and style from `settings.json`.
    fn reread_island_settings(&mut self) {
        let style = self.host.island_settings().style.get();
        self.set_style(style);
    }

    /// The user picked another style: the new shape and anchor show at once (no spring across
    /// styles: the top edge would have to move), the window and its size stay.
    fn set_style(&mut self, style: Style) {
        if style == self.style {
            return;
        }
        (self.style, self.jump, self.frame) = (style, true, Frame::default());
        self.refresh();
    }

    /// High contrast or the animation setting changed: everything is drawn again. These messages
    /// also come for other changes (the regional format, environment, taskbar): then the surface
    /// is only laid out again, and drawn if its text changed (a 12 h clock turned 24 h).
    fn restyle(&mut self) {
        let look = effects::system_look();
        if look != (self.theme, self.reduced_motion) {
            (self.theme, self.reduced_motion) = look;
            self.frame = Frame::default();
        }
        self.refresh();
    }

    /// The time, its zone or format changed, or the PC woke up: lay out again (the clock reads
    /// Windows each time) and re-arm the one-shot timer on the next minute. Waking up, a new work
    /// area (taskbar, primary monitor) or an unlock may also have changed what is full screen.
    fn system_event(&mut self, e: SystemEvent) {
        self.system_events += 1;
        let was = self.paused();
        match e {
            SystemEvent::Intl => self.restyle(),
            SystemEvent::TimeChange => {
                self.refresh();
            }
            SystemEvent::Resume => {
                // Another app may have taken the topmost band while the PC slept.
                if self.hidden().is_none() {
                    self.topmost();
                }
                self.refresh();
                self.fs_schedule();
            }
            SystemEvent::WorkArea => {
                self.layout();
                self.fs_schedule();
            }
            SystemEvent::Lock(on) => {
                self.locked = on;
                self.reconsider(was);
                self.fs_schedule();
            }
            SystemEvent::DisplayOff(on) => {
                self.display_off = on;
                self.reconsider(was);
            }
            SystemEvent::EndSession => {
                self.end_session();
                return;
            }
            SystemEvent::TaskbarCreated => {
                if let Some(t) = self.tray.as_mut() {
                    let ok = t.add();
                    log(&format!("taskbar created: tray icon added again: {ok}"));
                }
            }
        }
        self.publish();
    }

    /// The tray menu as it would open now.
    fn tray_menu(&self) -> Vec<Option<crate::tray::Item>> {
        let autostart = self.install.as_ref().is_ok_and(crate::install::win::autostart);
        crate::tray::menu(crate::strings::lang(), self.user_hidden || self.suspended, autostart, self.installed().is_some())
    }

    /// The installed `shima.exe`, if there is one ("Iniciar con Windows" always starts that one).
    fn installed(&self) -> Option<std::path::PathBuf> {
        self.install.as_ref().ok().map(Roots::exe).filter(|p| p.is_file())
    }

    /// A tray menu entry (a click, or the dev pipe's `tray <name>`); returns what it did.
    fn tray_command(&mut self, c: TrayCmd) -> String {
        match c {
            TrayCmd::Settings => {
                effects::launch_settings(None);
                "settings".into()
            }
            TrayCmd::Hide | TrayCmd::Show => {
                if c == TrayCmd::Show && self.suspended {
                    pipe::end_suspend();
                    self.suspend(false);
                }
                let was = self.paused();
                self.user_hidden = c == TrayCmd::Hide;
                log(if self.user_hidden { "hidden from the tray menu" } else { "shown from the tray menu" });
                self.reconsider(was);
                c.name().into()
            }
            TrayCmd::Autostart => match self.toggle_autostart() {
                Ok(on) => format!("autostart {}", if on { "on" } else { "off" }),
                Err(e) => format!("denied: {e}"),
            },
            TrayCmd::Quit => {
                log("quit from the tray menu");
                self.quit();
                "quit".into()
            }
        }
    }

    /// "Iniciar con Windows": the `Run` value for the INSTALLED exe (whichever copy runs: a loose
    /// copy in `Run` would outlive it and `--uninstall` would not remove it), written or removed.
    /// A dev island only touches a test install's key: a test run must never change the user's
    /// startup.
    fn toggle_autostart(&self) -> std::result::Result<bool, String> {
        let roots = self.install.as_ref().map_err(Clone::clone)?;
        if self.args.dev && roots.is_real() {
            return Err(format!("dev island: set {} and {} to try it", crate::install::ROOT_ENV, crate::install::REG_ENV));
        }
        let exe = self.installed().ok_or_else(|| crate::strings::tray_no_install(crate::strings::lang()))?;
        let on = !crate::install::win::autostart(roots);
        crate::install::win::set_autostart(roots, on.then_some(exe.as_path()))?;
        log(&format!("start with Windows: {}", if on { "on" } else { "off" }));
        Ok(on)
    }

    /// After plugin work: re-arm the one-shot timer for the next protocol deadline, refresh the
    /// pipe's view of the plugins, redraw when what changed is on screen, and finish a pending
    /// quit once no plugin process is left.
    fn after_plugins(&mut self) {
        let now = self.ticks.now();
        unsafe {
            match self.host.next_deadline(now) {
                Some(t) => {
                    SetTimer(Some(self.hwnd), PLUGIN_TIMER, (t - now.mono).clamp(1, i32::MAX as i64) as u32, None);
                }
                None => {
                    let _ = KillTimer(Some(self.hwnd), PLUGIN_TIMER);
                }
            }
        }
        if let Ok(mut j) = self.plugins_json.lock() {
            *j = self.host.status_json();
        }
        let changes = self.host.take_changes();
        let owner = self.host.owner().plugin.map(str::to_owned);
        let shown = |p: &str, pill: bool| match self.surface {
            Surface::Pill => pill && owner.as_deref() == Some(p),
            Surface::Page => self.visible.as_deref() == Some(p),
            _ => false,
        };
        let touched = changes.epoch != self.epoch || changes.views.iter().any(|(p, d)| shown(p, d.pill) && !d.is_empty());
        self.epoch = changes.epoch;
        if !self.reduced_motion {
            self.restart_changed_nodes(&changes);
        }
        if touched && !self.quitting {
            self.refresh_with(true);
        }
        if self.quitting && self.host.all_stopped() && self.fs.is_some() {
            self.close();
        }
    }

    /// Nodes that changed on screen animate from now (a pulse arriving on a page already shown),
    /// within [`NodeClock`]'s budget.
    fn restart_changed_nodes(&mut self, changes: &crate::host::Changes) {
        let now = self.ticks.now().mono;
        for (plugin, d) in &changes.views {
            match self.surface {
                Surface::Page if self.visible.as_deref() == Some(plugin) => self.nodes.changed(d.nodes.iter().cloned(), now),
                Surface::Pill if self.host.owner().plugin == Some(plugin) => self.nodes.changed(d.pill_nodes.iter().cloned(), now),
                _ => {}
            }
        }
    }

    /// One bounded batch of plugin events; a backlog continues on the drain timer.
    fn drain_plugins(&mut self) {
        let more = self.inbox.drain(&mut self.host, &self.ticks);
        unsafe {
            if more {
                SetTimer(Some(self.hwnd), PLUGIN_DRAIN_TIMER, USER_TIMER_MINIMUM, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), PLUGIN_DRAIN_TIMER);
            }
        }
        self.after_plugins();
    }

    /// `quit`: plugins get `shutdown`, then EOF, then their Job is killed; the window goes once
    /// none is left (at most shutdown 2 s + exit grace 3 s).
    fn quit(&mut self) {
        self.quitting = true;
        self.host.shutdown(self.ticks.now());
        self.after_plugins();
    }

    /// A click on the box `id` of what is on screen (the pipe's dev `invoke`). Returns what it
    /// did, for the pipe.
    fn click(&mut self, id: &str) -> std::result::Result<String, String> {
        let b = self.frame.boxes.iter().find(|b| b.id == id).cloned().ok_or_else(|| format!("no box {id:?} on the {} surface", self.surface.as_str()))?;
        Ok(self.click_box(b))
    }

    /// A click on `b`, attributed to what the frame on screen showed (its surface and banner
    /// alert).
    fn click_box(&mut self, b: NodeBox) -> String {
        let early = self.intent.clicked();
        if early {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), HOVER_TIMER);
            }
            self.ui.touched();
        }
        let (surface, shown) = (self.surface, self.banner.clone());
        let effect = self.with_scene(|ui, s, host| ui.click(&b, surface, shown.as_deref(), s, |p, scheme| host.scheme_confirmed(p, scheme)));
        let done = self.perform(effect);
        if early {
            // touched() turned hovering on: a banner shows its actions and holds its time even
            // when the click's effect draws nothing (Settings).
            self.refresh();
        }
        done
    }

    /// The left button went down at client pixel (`x`, `y`).
    fn press(&mut self, x: i32, y: i32) {
        self.pressed = self.box_at(&self.frame, x, y);
    }

    /// The real mouse pressed or released its button here (not the pipe's `tap`): remember where.
    fn note_click(&mut self) {
        let mut c = POINT::default();
        self.click_at = unsafe { GetCursorPos(&mut c) }.ok().map(|()| (c.x, c.y));
    }

    /// The left button came up at (`x`, `y`): a click when it is on the box it went down on,
    /// resolved by position on the frame on screen. Returns what it did.
    fn release(&mut self, x: i32, y: i32) -> String {
        let pressed = self.pressed.take();
        if matches!(self.surface, Surface::Banner | Surface::Confirm) && Instant::now() < self.armed_at {
            return "ignored: the surface just changed under the pointer".into();
        }
        match (pressed, self.box_at(&self.frame, x, y)) {
            (Some(p), Some(b)) if p == b => self.click_box(b),
            _ => "none".into(),
        }
    }

    /// The pipe's `tap`: (`x`, `y`) in DIPs from the frame's corner, as `boxes` reports them.
    fn tap(&mut self, x: f32, y: f32) -> String {
        let (s, (ox, oy)) = (self.scale(), self.frame_origin());
        let (px, py) = (((x + ox) * s).round() as i32, ((y + oy) * s).round() as i32);
        self.press(px, py);
        self.release(px, py)
    }

    /// May `plugin` run `a`? Dev alerts (pipe `raise`) carry no manifest: only the schema rules.
    fn allowed(&self, plugin: &str, a: &Action) -> std::result::Result<(), String> {
        if plugin == DEV_SOURCE && self.args.dev {
            return validate::check_action(a, None).map_err(|e| e.to_string());
        }
        self.host.allow(plugin, a)
    }

    /// Carry out a click's effect; returns a short description (`dry:` when `--dev-dry-effects`
    /// held it back, `denied:` when the action failed its checks).
    fn perform(&mut self, e: Effect) -> String {
        let now = self.ticks.now();
        let dry = self.args.dry_effects;
        let done = match e {
            Effect::None => "none".into(),
            Effect::Redraw => {
                self.refresh();
                "redraw".into()
            }
            Effect::Expand => {
                self.host.demand(now);
                self.after_plugins();
                self.refresh();
                "expand".into()
            }
            Effect::OpenUrl { plugin, url } => match self.allowed(&plugin, &Action::OpenUrl { url: url.clone() }) {
                Err(why) => format!("denied: {why}"),
                Ok(()) if dry => format!("dry:open_url {url}"),
                Ok(()) => {
                    effects::open(url.clone(), plugin, self.report.clone());
                    format!("open_url {url}")
                }
            },
            Effect::OpenUri { plugin, uri, remember } => {
                let scheme = uri.split_once(':').map_or("", |(s, _)| s).to_ascii_lowercase();
                // No handler registered for the scheme: the shell would launch nothing, or take
                // the string for something else. A dry run reports it instead of refusing.
                let registered = effects::registered(&scheme);
                let verdict = match self.allowed(&plugin, &Action::OpenUri { uri: uri.clone() }) {
                    Ok(()) if !registered && !dry => {
                        self.host.action_failed(&plugin, crate::strings::open_failed(crate::strings::lang(), &scheme), now);
                        Err(format!("{scheme} is not a registered URL protocol on this PC"))
                    }
                    v => v,
                };
                if let (Ok(()), Some(scheme)) = (&verdict, &remember)
                    && let Err(why) = self.host.confirm_scheme(&plugin, scheme)
                {
                    log(&format!("could not remember {scheme}: for {plugin}: {why}"));
                }
                self.refresh();
                match verdict {
                    Err(why) => format!("denied: {why}"),
                    Ok(()) if dry => format!("dry:open_uri {uri} remembered={} registered={registered}", remember.is_some()),
                    Ok(()) => {
                        effects::open(uri.clone(), plugin, self.report.clone());
                        format!("open_uri {uri}")
                    }
                }
            }
            Effect::Copy { plugin, text, sensitive } => match self.allowed(&plugin, &Action::Copy { text_to_copy: text.clone(), sensitive }) {
                Err(why) => format!("denied: {why}"),
                Ok(()) if dry => format!("dry:copy {} bytes sensitive={sensitive}", text.len()),
                Ok(()) => {
                    effects::copy(text, sensitive, plugin, self.report.clone());
                    "copy".into()
                }
            },
            Effect::Invoke { plugin, id } => {
                let r = self.host.invoke(&plugin, &id, now);
                self.after_plugins();
                r.map_or_else(|e| format!("denied: {e}"), |()| format!("invoke {plugin} {id}"))
            }
            Effect::Settings { open } => {
                let done = open.as_ref().map_or_else(|| "settings".into(), |id| format!("settings --open {id}"));
                effects::launch_settings(open);
                done
            }
            Effect::Dismiss { plugin, key } => {
                self.host.dismiss(&plugin, &key, now);
                self.refresh();
                format!("dismiss {plugin}/{key}")
            }
            Effect::Snooze { plugin, key } => {
                self.host.snooze(&plugin, &key, now.wall + crate::ui::SNOOZE_MS);
                self.refresh();
                format!("snooze {plugin}/{key}")
            }
            Effect::Mute { plugin, key, for_ } => {
                let r = self.host.mute(&plugin, &key, for_, now);
                self.refresh();
                r.map_or_else(|e| format!("mute failed: {e}"), |()| format!("mute {plugin}/{key} {for_:?}"))
            }
        };
        self.publish();
        done
    }

    /// Act on a hover-intent transition. `pipe`: the dev pipe's hover, which has no real mouse to
    /// rest, so a timer of the same hover time stands in for WM_MOUSEHOVER.
    fn on_intent(&mut self, step: IntentStep, pipe: bool) {
        unsafe {
            match step {
                IntentStep::WaitHover if pipe => {
                    SetTimer(Some(self.hwnd), HOVER_TIMER, effects::hover_time_ms(), None);
                }
                IntentStep::Enter => {
                    let e = self.with_scene(|ui, s, _| ui.enter(s));
                    self.perform(e);
                }
                IntentStep::StartGrace => {
                    SetTimer(Some(self.hwnd), GRACE_TIMER, crate::ui::leave_grace_ms(self.surface), None);
                }
                IntentStep::CancelGrace => {
                    let _ = KillTimer(Some(self.hwnd), GRACE_TIMER);
                }
                IntentStep::Leave => {
                    self.ui.leave();
                    self.refresh();
                }
                IntentStep::WaitHover | IntentStep::None => {}
            }
        }
        self.publish();
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        if !self.tracking {
            // TME_HOVER is one-shot: asked for only while the intent waits for the pointer to rest.
            let flags = if self.intent == Intent::Out { TME_HOVER | TME_LEAVE } else { TME_LEAVE };
            let mut tme =
                TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: flags, hwndTrack: self.hwnd, dwHoverTime: effects::hover_time_ms() };
            self.tracking = unsafe { TrackMouseEvent(&mut tme) }.is_ok();
            let step = self.intent.moved();
            self.on_intent(step, false);
        }
        self.pointer = Some((x, y));
        let hit = self.box_at(&self.frame, x, y).map(|b| b.id);
        if hit != self.ui.hover {
            self.ui.hover = hit;
            self.refresh();
        }
    }

    fn mouse_leave(&mut self) {
        (self.tracking, self.click_at) = (false, None);
        (self.pressed, self.pointer) = (None, None);
        self.ui.hover = None;
        let step = self.intent.left();
        self.on_intent(step, false);
        self.refresh();
    }

    /// One pipe command on the UI thread; returns the pipe's answer.
    fn command(&mut self, c: &Command) -> String {
        if c.dev_only() && !self.args.dev {
            return error_json("dev only: start the island with SHIMA_DEV=1");
        }
        let now = self.ticks.now();
        let done = |r: std::result::Result<(), String>| r.map_or_else(|e| error_json(&e), |()| ack_json(c));
        let reply = match c {
            Command::Quit => {
                self.quit();
                return ack_json(c);
            }
            Command::View(id) => return self.host.view_json(id).unwrap_or_else(|| error_json("no view")),
            Command::Boxes => {
                let boxes: Vec<_> = self
                    .frame
                    .boxes
                    .iter()
                    .map(|b| json!({"id": b.id, "label": b.label, "clickable": b.target.is_some(), "rect": [b.rect.x, b.rect.y, b.rect.w, b.rect.h]}))
                    .collect();
                return json!({"ok": true, "surface": self.surface.as_str(), "boxes": boxes}).to_string();
            }
            Command::Expand => {
                let owner = self.host.owner().plugin.map(str::to_owned);
                let e = self.ui.expand(owner.as_deref(), true);
                self.perform(e);
                ack_json(c)
            }
            Command::Collapse => {
                self.ui.collapse();
                self.refresh();
                ack_json(c)
            }
            Command::Invoke(id) => return self.click(id).map_or_else(|e| error_json(&e), |effect| json!({"ok": true, "cmd": "invoke", "effect": effect}).to_string()),
            Command::Tap(x, y) => {
                let effect = self.tap(*x, *y);
                json!({"ok": true, "cmd": "tap", "effect": effect}).to_string()
            }
            Command::Hover(true) => {
                let step = self.intent.moved();
                self.on_intent(step, true);
                ack_json(c)
            }
            Command::Hover(false) => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), HOVER_TIMER);
                }
                let step = self.intent.left();
                self.on_intent(step, true);
                ack_json(c)
            }
            Command::Raise(sev, key, plugin) => {
                let Some(spec) = dev_alert(*sev, key) else { return error_json("bad alert") };
                if plugin.as_deref().is_some_and(|p| !self.host.loaded(p)) {
                    return error_json("no such plugin");
                }
                let source = plugin.as_deref().unwrap_or(DEV_SOURCE);
                let r = self.host.alerts.raise(source, self.host.rank(source), spec, &[], now.wall);
                self.refresh();
                json!({"ok": true, "cmd": "raise", "result": format!("{r:?}")}).to_string()
            }
            Command::Notice(Notice::Reload(id)) => done(self.host.reload(id, now)),
            Command::Notice(Notice::SettingsChanged(id)) => done(self.host.settings_changed(id, now)),
            Command::Notice(Notice::IslandSettings) => {
                self.reread_island_settings();
                ack_json(c)
            }
            Command::Notice(Notice::Rescan) => done(self.host.rescan(now)),
            Command::Suspend(_) => {
                self.suspend(true);
                return ack_json(c);
            }
            Command::OpenSettings => {
                effects::launch_settings(None);
                return ack_json(c);
            }
            Command::Tray(t) => {
                let effect = self.tray_command(*t);
                format!(r#"{{"ok":true,"cmd":"tray","effect":{}}}"#, json_str(&effect))
            }
            Command::TrayMenu => {
                let items: Vec<String> = self
                    .tray_menu()
                    .into_iter()
                    .map(|i| {
                        i.map_or_else(
                            || r#"{"separator":true}"#.to_owned(),
                            |i| format!(r#"{{"cmd":"{}","label":{},"checked":{},"enabled":{}}}"#, i.cmd.name(), json_str(&i.label), i.checked, i.enabled),
                        )
                    })
                    .collect();
                return format!(r#"{{"ok":true,"cmd":"tray","items":[{}]}}"#, items.join(","));
            }
            Command::FsTarget(t) => {
                self.fs_target = t.map(|h| HWND(h as usize as *mut _));
                self.fs_schedule();
                return ack_json(c);
            }
            Command::Sim(e) => {
                // The real message, through the window procedure, like the system sends it.
                let (msg, wp) = match *e {
                    SystemEvent::TimeChange => (WM_TIMECHANGE, 0),
                    SystemEvent::Resume => (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC),
                    SystemEvent::Intl => (WM_APP_SIM_SETTINGCHANGE, 0),
                    SystemEvent::WorkArea => (WM_APP_SIM_SETTINGCHANGE, SPI_SETWORKAREA.0 as usize),
                    SystemEvent::Lock(on) => (WM_WTSSESSION_CHANGE, if on { WTS_SESSION_LOCK } else { WTS_SESSION_UNLOCK } as usize),
                    SystemEvent::DisplayOff(off) => (WM_APP_SIM_DISPLAY, off as usize),
                    SystemEvent::EndSession => (WM_ENDSESSION, 1),
                    SystemEvent::TaskbarCreated => (tray::taskbar_created(), 0),
                };
                // Explorer announces a new taskbar to the tray icon's owner window.
                let to = match (*e, &self.tray) {
                    (SystemEvent::TaskbarCreated, Some(t)) => t.owner(),
                    (SystemEvent::TaskbarCreated, None) => return error_json("no tray icon"),
                    _ => self.hwnd,
                };
                let posted = unsafe { PostMessageW(Some(to), msg, WPARAM(wp), LPARAM(0)) };
                return posted.map_or_else(|e| error_json(&e.to_string()), |()| ack_json(c));
            }
            // Answered by the pipe thread itself.
            Command::State | Command::Ping | Command::Plugins | Command::JobCheck(_) => ack_json(c),
        };
        self.after_plugins();
        reply
    }
}

/// One line of the island's log: `%LOCALAPPDATA%\Shima\logs\island.log` (never next to the exe,
/// which may sit in a read-only or shared folder), rotated like the plugin logs, so a run of days
/// can't fill the disk. Each line is written through at once: nothing to flush on the way out.
pub(crate) fn log(msg: &str) {
    static LOG: std::sync::OnceLock<crate::host::log::SharedLog> = std::sync::OnceLock::new();
    let l = LOG.get_or_init(|| crate::host::log::RotatingLog::open(&shima_store::Store::from_env().island_logs_dir(), "island"));
    crate::host::log::write(l, "island", msg);
}

/// `s` as a JSON string literal (fixed replies built with `format!`: `json!` costs size per site).
fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// Run `f` on the app unless it is already borrowed (re-entrant message) or missing.
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn point(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            let (x, y) = point(lp);
            with_app(|a| a.mouse_move(x, y));
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with_app(|a| a.mouse_leave());
            LRESULT(0)
        }
        WM_MOUSEHOVER => {
            with_app(|a| {
                let step = a.intent.rested();
                a.on_intent(step, false);
            });
            LRESULT(0)
        }
        WM_TIMER if wp.0 == HOVER_TIMER || wp.0 == GRACE_TIMER => {
            unsafe {
                let _ = KillTimer(Some(hwnd), wp.0);
            }
            with_app(|a| {
                let step = if wp.0 == HOVER_TIMER { a.intent.rested() } else { a.intent.grace_over() };
                a.on_intent(step, wp.0 == HOVER_TIMER);
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lp);
            // A press can come with no move before it (the island grew under a still pointer):
            // tracking starts here, so the leave of what this click opens still comes.
            with_app(|a| {
                a.note_click();
                a.mouse_move(x, y);
                a.press(x, y);
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = point(lp);
            with_app(|a| {
                a.note_click();
                a.release(x, y)
            });
            LRESULT(0)
        }
        effects::WM_APP_EFFECT => {
            with_app(|a| {
                let now = a.ticks.now();
                for f in a.report.take() {
                    a.host.action_failed(&f.plugin, f.title, now);
                }
                a.refresh();
            });
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if with_app(|a| a.ui.hover.is_some()) == Some(true) {
                unsafe {
                    if let Ok(hand) = LoadCursorW(None, IDC_HAND) {
                        SetCursor(Some(hand));
                    }
                }
                return LRESULT(1);
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_TIMER if wp.0 == SURFACE_TIMER => {
            crate::diag::bump(&crate::diag::SURFACE_TIMER_FIRES);
            with_app(|a| {
                if a.refresh_with(true) {
                    a.timer_frames += 1;
                    a.publish();
                }
            });
            LRESULT(0)
        }
        WM_APP_PLUGIN => {
            with_app(|a| a.drain_plugins());
            LRESULT(0)
        }
        WM_TIMER if wp.0 == PLUGIN_DRAIN_TIMER => {
            with_app(|a| a.drain_plugins());
            LRESULT(0)
        }
        WM_TIMER if wp.0 == PLUGIN_TIMER => {
            with_app(|a| {
                a.host.on_timer(a.ticks.now());
                a.after_plugins();
            });
            LRESULT(0)
        }
        pipe::WM_APP_CMD => {
            with_app(|a| {
                let queued: Vec<_> = a.cmds.lock().map(|mut q| q.drain(..).collect()).unwrap_or_default();
                for (c, reply) in queued {
                    let _ = reply.send(a.command(&c));
                }
            });
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_APP_SIM_SETTINGCHANGE => {
            let e = if wp.0 == SPI_SETWORKAREA.0 as usize { SystemEvent::WorkArea } else { SystemEvent::Intl };
            with_app(|a| a.system_event(e));
            LRESULT(0)
        }
        WM_WTSSESSION_CHANGE if wp.0 == WTS_SESSION_LOCK as usize || wp.0 == WTS_SESSION_UNLOCK as usize => {
            with_app(|a| a.system_event(SystemEvent::Lock(wp.0 == WTS_SESSION_LOCK as usize)));
            LRESULT(0)
        }
        WM_POWERBROADCAST if wp.0 == PBT_POWERSETTINGCHANGE as usize => {
            // SAFETY: for PBT_POWERSETTINGCHANGE lParam points to the setting, valid for this call.
            let s = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
            if s.PowerSetting == GUID_SESSION_DISPLAY_STATUS && s.DataLength >= 1 {
                // 0 off, 1 on, 2 dimmed (still visible).
                let off = s.Data[0] == 0;
                with_app(|a| a.system_event(SystemEvent::DisplayOff(off)));
            }
            LRESULT(1)
        }
        WM_APP_SIM_DISPLAY => {
            with_app(|a| a.system_event(SystemEvent::DisplayOff(wp.0 != 0)));
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wp.0 != 0 {
                with_app(|a| a.system_event(SystemEvent::EndSession));
            }
            LRESULT(0)
        }
        fullscreen::WM_APP_FS => {
            with_app(|a| a.fs_trigger(wp.0 == 1));
            LRESULT(0)
        }
        fullscreen::WM_APP_APPBAR => {
            if wp.0 == ABN_FULLSCREENAPP as usize {
                with_app(|a| a.fs_trigger(false));
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == FS_TIMER || wp.0 == FS_RECHECK_TIMER || wp.0 == FS_SETTLE_TIMER => {
            unsafe {
                let _ = KillTimer(Some(hwnd), wp.0);
            }
            let pass = match wp.0 {
                FS_TIMER => FsPass::First,
                FS_RECHECK_TIMER => FsPass::Recheck,
                _ => FsPass::Settle,
            };
            with_app(|a| a.fs_evaluate(pass));
            LRESULT(0)
        }
        WM_TIMER if wp.0 == WTS_TIMER => {
            with_app(|a| a.wts_retry());
            LRESULT(0)
        }
        pipe::WM_APP_RESUMED if wp.0 == pipe::RESUMED_BY_OTHER => {
            with_app(|a| {
                log("suspend over: another Shima of this install took the control pipe meanwhile; quitting instead of showing a second island");
                a.quit()
            });
            LRESULT(0)
        }
        pipe::WM_APP_RESUMED => {
            with_app(|a| {
                // Already shown (without its pipe, or by the tray): only the pipe is news.
                if wp.0 == 0 && !a.suspended {
                    log("control pipe back after a suspend");
                }
                a.suspend(false)
            });
            LRESULT(0)
        }
        WM_SYSCOLORCHANGE | WM_THEMECHANGED => {
            with_app(|a| a.restyle());
            LRESULT(0)
        }
        WM_TIMECHANGE => {
            with_app(|a| a.system_event(SystemEvent::TimeChange));
            LRESULT(0)
        }
        WM_POWERBROADCAST if wp.0 == PBT_APMRESUMEAUTOMATIC => {
            with_app(|a| a.system_event(SystemEvent::Resume));
            LRESULT(1)
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE => {
            // Monitors changed: what can cover the island's monitor (and where it is) too.
            with_app(|a| {
                a.layout();
                a.fs_schedule();
            });
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

fn animating() -> bool {
    APP.with(|a| a.try_borrow().ok().and_then(|g| g.as_ref().map(App::animating)).unwrap_or(false))
}

/// Island mode (the default when shima.exe starts without a subcommand). Returns the exit code.
pub fn run(driver: D3dDriver, args: &IslandArgs) -> i32 {
    match run_inner(driver, args) {
        Ok(()) => 0,
        Err(e) => {
            log(&format!("island failed: {e}"));
            1
        }
    }
}

fn run_inner(driver: D3dDriver, args: &IslandArgs) -> Result<()> {
    if shima_store::winio::elevated() {
        // Every plugin it starts would run as administrator too.
        return Err(windows::core::Error::new(E_ACCESSDENIED, "started as administrator: not running; start Shima without elevation"));
    }
    unsafe {
        // std names only the threads it spawns: the soak sampler attributes CPU by thread name.
        let _ = SetThreadDescription(GetCurrentThread(), w!("ui"));
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // Images and plugin SVGs are decoded with WIC (COM), made on first use.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    // Single instance + control channel: the first pipe instance belongs to us.
    let pipe_handle = match pipe::create() {
        Ok(h) => h,
        Err(e) if pipe::name_taken(&e) => {
            second_start(args.autostart, &e);
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    if args.autostart {
        log("started with Windows");
    }
    let exe = std::env::current_exe().and_then(std::fs::canonicalize).map(|p| crate::install::plain(&p));
    // What an update left behind (a moved-aside exe), in this exe's own folder only.
    if let Some(dir) = exe.as_ref().ok().and_then(|p| p.parent()) {
        crate::install::win::remove_leftovers(dir);
    }
    let install = crate::install::win::roots();
    if let Ok(r) = &install {
        crate::install::win::remove_stale_uninstall_copies(&r.temp);
    }
    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None)? }.into();
    let class = w!("Shima.Island");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst,
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
        lpszClassName: class,
        ..Default::default()
    };
    if unsafe { RegisterClassExW(&wc) } == 0 {
        return Err(windows::core::Error::from_thread());
    }
    let IslandMonitor { rect: mon, dpi, .. } = island_monitor();
    let canvas = canvas_px(dpi);
    let origin = window_origin(mon.left, mon.top, mon.right, canvas.0);
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
            class,
            w!("Shima"),
            WS_POPUP,
            origin.0,
            origin.1,
            canvas.0,
            canvas.1,
            None,
            None,
            Some(hinst),
            None,
        )?
    };
    let gpu = GpuTarget::new(hwnd, canvas.0, canvas.1, driver)?;
    let tray = exe
        .as_ref()
        .map_err(|e| e.to_string())
        .and_then(|p| tray::Tray::new(hinst, p).map_err(|e| e.to_string()))
        .inspect_err(|e| log(&format!("no tray icon: {e}")))
        .ok();
    let fs = fullscreen::Watch::start(hwnd);
    if !fs.complete() {
        log("full screen: some hooks could not be set; hiding over full screen may react late");
    }
    // Lock / unlock and display off / on (the current display state arrives at once).
    let wts_pending = match unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) } {
        Err(e) if e.code() == windows::core::HRESULT::from_win32(RPC_S_INVALID_BINDING) => true,
        Err(e) => {
            log(&format!("session notifications unavailable: {e}"));
            false
        }
        Ok(()) => false,
    };
    let power = unsafe {
        RegisterPowerSettingNotification(HANDLE(hwnd.0), &GUID_SESSION_DISPLAY_STATUS, DEVICE_NOTIFY_WINDOW_HANDLE)
            .inspect_err(|e| log(&format!("display notifications unavailable: {e}")))
            .ok()
    };
    let snap = Arc::new(Mutex::new(Snapshot::default()));
    let hw = hwnd.0 as isize;
    let (inbox, sink) = Inbox::new(move || unsafe {
        let _ = PostMessageW(Some(HWND(hw as *mut _)), WM_APP_PLUGIN, WPARAM(0), LPARAM(0));
    });
    let backend = WinBackend::new(sink.clone()).map_err(|e| windows::core::Error::new(E_FAIL, e.to_string()))?;
    let mut opts = Options { builtins: crate::builtin::all(), ..Options::default() };
    if let Some(ms) = args.ping_idle_ms {
        opts.timeouts.ping_idle_ms = ms;
    }
    let style = opts.store.island_settings().style.get();
    let mut host = Host::new(backend, sink, opts);
    let ticks = Clock::default();
    for e in host.discover(ticks.now()) {
        log(&format!("plugin {e}"));
    }
    for dir in &args.plugins {
        match host.add(dir, ticks.now()) {
            Ok(()) => log(&format!("dev plugin {} loaded WITHOUT consent (--plugin)", dir.display())),
            Err(e) => log(&format!("plugin {}: {e}", dir.display())),
        }
    }
    let plugins_json = Arc::new(Mutex::new(host.status_json()));
    let cmds = pipe::Inbox::default();
    let (theme, reduced_motion) = effects::system_look();
    let app = App {
        hwnd,
        driver,
        args: args.clone(),
        gpu: Some(gpu),
        gpu_error_logged: false,
        painter: Painter::new()?,
        local: locale::WinFormat::user(),
        theme,
        reduced_motion,
        style,
        dpi,
        origin,
        canvas,
        ui: Ui::default(),
        morph: Morph::new(pill(style)),
        from: pill(style),
        surface: Surface::Pill,
        frame: Frame::default(),
        visible: None,
        stale_at: None,
        banner: None,
        held: None,
        presence: Presence::Free,
        content_t0: Instant::now(),
        nodes: NodeClock::default(),
        intent: Intent::Out,
        pressed: None,
        pointer: None,
        armed_at: Instant::now(),
        tracking: false,
        region: None,
        last_tick: Instant::now(),
        frames_total: 0,
        frames_since_idle: 0,
        timer_frames: 0,
        timer_due: None,
        last_frame_ms: 0,
        system_events: 0,
        animations: 0,
        anim_started: Instant::now(),
        anim_frames: 0,
        last_anim_ms: 0,
        last_anim_frames: 0,
        snap: snap.clone(),
        host,
        inbox,
        ticks,
        epoch: 0,
        plugins_json: plugins_json.clone(),
        cmds: cmds.clone(),
        report: effects::Report::new(hwnd),
        quitting: false,
        fs: Some(fs),
        fs_target: None,
        fs_hidden: false,
        fs_events: 0,
        fs_evals: 0,
        fs_reason: Why::NoForeground,
        suspended: false,
        locked: false,
        display_off: false,
        jump: false,
        click_at: None,
        power,
        wts_left: if wts_pending { WTS_RETRIES } else { 0 },
        tray,
        user_hidden: false,
        install,
    };
    APP.with(|a| *a.borrow_mut() = Some(app));
    if wts_pending {
        unsafe {
            SetTimer(Some(hwnd), WTS_TIMER, WTS_RETRY_MS, None);
        }
    }
    with_app(|a| {
        a.refresh();
        a.render();
        // The first frame is start-up, not idle work.
        a.frames_since_idle = 0;
        if let Some(t) = a.tray.as_mut()
            && !t.add()
        {
            // No taskbar yet (an early autostart): Explorer's TaskbarCreated adds it.
            log("tray icon not added yet: waiting for the taskbar");
        }
        a.publish();
        a.after_plugins();
    });
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
    // Started over a game (autostart while one runs): hidden from the first look.
    with_app(|a| a.fs_evaluate(FsPass::Recheck));
    let (ph, hw) = (pipe_handle.0 as isize, hwnd.0 as isize);
    std::thread::Builder::new()
        .name("shima-control-pipe".into())
        .spawn(move || pipe::serve(ph, hw, snap, plugins_json, cmds))
        .map_err(|_| windows::core::Error::from_hresult(E_FAIL))?;

    message_loop();
    // Release DComp/D3D/D2D objects here, on the UI thread, not from TLS destructors during
    // ExitProcess (driver teardown under the loader lock).
    APP.with(|a| drop(a.borrow_mut().take()));
    Ok(())
}

/// Another island owns the control pipe. Started by Windows' `Run` (a duplicate entry, a second
/// sign-in path): nothing to do. Started by the user (Start menu, Explorer): the running island
/// opens the settings, with the foreground right this start was given passed on to it.
fn second_start(autostart: bool, why: &windows::core::Error) {
    if autostart {
        log(&format!("started with Windows while another Shima runs ({why}): nothing to do"));
        return;
    }
    // Only this program, or the installed one, gets the right to take the foreground: the pipe's
    // server is whoever Windows says it is, its exe compared as a whole path.
    let asked = shima_store::island::request_checked("open-settings", |pid| {
        let ok = shima_store::winio::image_path(pid).is_some_and(|img| our_program(&img));
        if ok {
            unsafe {
                let _ = AllowSetForegroundWindow(pid);
            }
        }
        ok
    });
    let answer = match asked {
        Ok(Some((_, Some(reply)))) => reply,
        Ok(Some((pid, None))) => format!("the pipe's server (pid {pid}) is not this Shima: nothing asked"),
        Ok(None) => "it ended meanwhile".into(),
        Err(e) => e.to_string(),
    };
    log(&format!("already running ({why}): asked it to open the settings: {answer}"));
}

/// `img` is this program or the installed one (links and junctions resolved on both sides).
pub(crate) fn our_program(img: &std::path::Path) -> bool {
    use crate::install::{canon, same_path};
    let me = std::env::current_exe().map(|p| canon(&p)).ok();
    let installed = crate::install::win::roots().ok().map(|r| canon(&r.exe()));
    let img = canon(img);
    me.iter().chain(&installed).any(|p| same_path(&img, p))
}

fn message_loop() {
    let mut msg = MSG::default();
    loop {
        if animating() {
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        return;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            with_app(|a| a.tick());
            unsafe {
                let _ = DwmFlush();
            }
        } else {
            let r = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if r.0 <= 0 {
                return;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
