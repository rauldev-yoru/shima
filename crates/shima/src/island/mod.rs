//! The resident island (Windows only): a borderless topmost tool window that never activates,
//! drawn with Direct2D into a DirectComposition swap chain. No webview, no egui, no global hooks.
//!
//! * Per-monitor-v2 DPI aware (manifest + runtime call); top-centre of the PRIMARY monitor.
//! * Fixed-size window that holds the tallest surface; a window region that follows the current
//!   shape makes everything outside it click-through (hit testing goes to the windows below).
//! * What it shows comes from `crate::ui` over the plugin host: the pill's owner (or the clock),
//!   the expanded view with one tab per plugin, the alert banner, the first-use question of a
//!   URI scheme. A change is laid out again only when it touches what is on screen, and drawn
//!   only when the frame differs.
//! * Input: hover intent (`crate::ui::Intent`) from TrackMouseEvent(TME_HOVER | TME_LEAVE) on our
//!   own window with the system's hover time, and a short grace timer after the mouse leaves;
//!   clicks resolved by position on the frame on screen (press and release on the same box),
//!   attributed to the banner alert that frame showed and ignored for 400 ms after the banner
//!   changes under the pointer; a hovered banner holds its time. WM_MOUSEACTIVATE answers
//!   MA_NOACTIVATE, so the island never takes focus.
//! * Idle renders nothing: the message loop blocks in GetMessage; a frame loop (paced by
//!   DwmFlush) runs only while the shape springs or a bounded pulse/sweep is on screen; host-
//!   advanced values (the clock's minute, countdowns, a banner leaving, staleness) arm one one-shot
//!   timer. A time set, a zone or regional-format change and a resume from sleep lay out again
//!   and re-arm it (timers don't run while asleep). With animations off (Settings >
//!   Accessibility) the shape jumps to its target in one frame.
//! * Hosts the installed plugins the user approved (and `--plugin` folders with `SHIMA_DEV=1`);
//!   shima-settings tells it what changed through the control pipe (`reload`,
//!   `settings-changed`, `island-settings`). The plugins' threads fill the host's [`Inbox`]
//!   and post ONE `WM_APP_PLUGIN` per batch; each message drains a bounded batch and a
//!   low-priority timer continues a backlog, so input, paint and timers keep their turn.

pub mod effects;
pub mod locale;
pub mod paint;
pub mod pipe;
pub mod render;
pub mod selftest;

use crate::host::spawn_win::WinBackend;
use crate::host::{Clock, Host, Inbox, Options};
use crate::model::{
    Command, D3dDriver, IslandArgs, Morph, PILL, Shape, Snapshot, SystemEvent, TOP_MARGIN, ack_json, canvas_dips, canvas_px, error_json, shape_rect_dips, window_origin,
};
use crate::ui::{DEV_SOURCE, Effect, Intent, IntentStep, LEAVE_GRACE_MS, NodeClock, Scene, Surface, Ui, banner_id};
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
use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, SetWindowRgn};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_HOVER, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

const SURFACE_TIMER: usize = 1;
const PLUGIN_TIMER: usize = 2;
/// Continues draining a plugin backlog; WM_TIMER comes after input and paint.
const PLUGIN_DRAIN_TIMER: usize = 3;
/// The pipe's `hover on` waits the hover time on this timer (no real mouse to rest).
const HOVER_TIMER: usize = 4;
const GRACE_TIMER: usize = 5;
const WM_MOUSEHOVER: u32 = 0x02A1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_PLUGIN: u32 = WM_APP + 2;
const PBT_APMRESUMEAUTOMATIC: usize = 0x12;
/// `sim intl`: Windows refuses to post WM_SETTINGCHANGE (sync-only), so the pipe posts this one,
/// routed to the same handler.
const WM_APP_SIM_SETTINGCHANGE: u32 = WM_APP + 4;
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
    region: Option<(i32, i32, i32, i32, i32)>,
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
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn primary_monitor() -> (RECT, u32) {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(hmon, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (mi.rcMonitor, dx.max(96))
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

/// Where `frame`'s top-left corner goes (DIPs): centred, hanging from the top margin.
fn origin_of(frame: &Frame) -> (f32, f32) {
    ((canvas_dips().0 - frame.w) / 2.0, TOP_MARGIN)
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
        let (l, t, r, b) = shape_rect_dips(self.morph.shape());
        let s = self.scale();
        ((l * s).floor() as i32, (t * s).floor() as i32, (r * s).ceil() as i32, (b * s).ceil() as i32)
    }

    /// Where the frame's top-left corner goes (DIPs): centred, hanging from the top margin.
    fn frame_origin(&self) -> (f32, f32) {
        origin_of(&self.frame)
    }

    /// The clickable box of `frame` under client pixel (`x`, `y`).
    fn box_at(&self, frame: &Frame, x: i32, y: i32) -> Option<NodeBox> {
        let (s, (ox, oy)) = (self.scale(), origin_of(frame));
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
        let (l, t, _, _) = shape_rect_dips(shape);
        let body = Body { x: l, y: t, w: shape.w, h: shape.h, r: shape.r };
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

    /// Window region = current shape (+1 px for the anti-aliased rim): outside it the window
    /// takes no mouse input, so clicks reach whatever is below.
    fn update_region(&mut self) {
        let (l, t, r, b) = self.shape_px();
        let rad = (self.morph.shape().r * self.scale()).round() as i32;
        let key = (l, t, r, b, rad);
        if self.region == Some(key) {
            return;
        }
        unsafe {
            let rgn = CreateRoundRectRgn(l - 1, t - 1, r + 2, b + 2, 2 * rad + 2, 2 * rad + 2);
            if SetWindowRgn(self.hwnd, Some(rgn), false) != 0 {
                self.region = Some(key);
            }
        }
    }

    fn animating(&self) -> bool {
        !self.morph.settled() || self.frame.animating
    }

    /// Lay out what is on screen again and draw it if it changed (springing to a new shape when
    /// its size did). Returns whether a frame was drawn.
    fn refresh(&mut self) -> bool {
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
        if appeared {
            self.content_t0 = Instant::now();
            self.nodes.appeared();
        }
        let target = Shape { w: c.frame.w, h: c.frame.h, r: c.frame.radius };
        (self.surface, self.frame, self.stale_at, self.banner) = (c.surface, c.frame, c.stale_at, c.banner);
        if c.visible != self.visible {
            self.host.set_visible(c.visible.as_deref(), self.ticks.now());
            self.visible = c.visible;
        }
        let was_animating = self.animating();
        if target != self.morph.target() && self.reduced_motion {
            // No spring: the next frame shows the new shape whole.
            (self.morph, self.from) = (Morph::new(target), target);
        } else if target != self.morph.target() {
            self.from = self.morph.shape();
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
        self.arm_surface_timer();
        self.publish();
        drawn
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
                presence: match self.presence {
                    Presence::Free => "free",
                    Presence::QuietTime => "quiet",
                    Presence::Busy => "busy",
                },
                lyrics_requests: crate::builtin::music::lyrics_requests(),
            };
        }
    }

    fn layout(&mut self) {
        let (mon, dpi) = primary_monitor();
        self.dpi = dpi;
        self.canvas = canvas_px(dpi);
        self.origin = window_origin(mon.left, mon.top, mon.right, self.canvas.0);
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
        self.render();
        self.publish();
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
    /// Windows each time) and re-arm the one-shot timer on the next minute.
    fn system_event(&mut self, e: SystemEvent) {
        self.system_events += 1;
        match e {
            SystemEvent::Intl => self.restyle(),
            SystemEvent::TimeChange | SystemEvent::Resume => {
                self.refresh();
            }
        }
        self.publish();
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
            self.refresh();
        }
        if self.quitting && self.host.all_stopped() {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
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
        let (surface, shown) = (self.surface, self.banner.clone());
        let effect = self.with_scene(|ui, s, host| ui.click(&b, surface, shown.as_deref(), s, |p, scheme| host.scheme_confirmed(p, scheme)));
        self.perform(effect)
    }

    /// The left button went down at client pixel (`x`, `y`).
    fn press(&mut self, x: i32, y: i32) {
        self.pressed = self.box_at(&self.frame, x, y);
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
                    SetTimer(Some(self.hwnd), GRACE_TIMER, LEAVE_GRACE_MS, None);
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
        self.tracking = false;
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
                let e = self.ui.expand(owner.as_deref(), false);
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
                self.host.island_settings();
                ack_json(c)
            }
            Command::Notice(Notice::Rescan) => done(self.host.rescan(now)),
            Command::Sim(e) => {
                // The real message, through the window procedure, like the system sends it.
                let (msg, wp) = match e {
                    SystemEvent::TimeChange => (WM_TIMECHANGE, 0),
                    SystemEvent::Resume => (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC),
                    SystemEvent::Intl => (WM_APP_SIM_SETTINGCHANGE, 0),
                };
                let posted = unsafe { PostMessageW(Some(self.hwnd), msg, WPARAM(wp), LPARAM(0)) };
                return posted.map_or_else(|e| error_json(&e.to_string()), |()| ack_json(c));
            }
            // Answered by the pipe thread itself.
            Command::State | Command::Ping | Command::Plugins | Command::JobCheck(_) => ack_json(c),
        };
        self.after_plugins();
        reply
    }
}

pub(crate) fn log(msg: &str) {
    use std::io::Write;
    let path = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("shima-island.log")));
    if let Some(p) = path
        && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p)
    {
        let _ = writeln!(f, "{msg}");
    }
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
            with_app(|a| a.press(x, y));
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = point(lp);
            with_app(|a| a.release(x, y));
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
            with_app(|a| {
                if a.refresh() {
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
            with_app(|a| a.system_event(SystemEvent::Intl));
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
            with_app(|a| a.layout());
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
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // Images and plugin SVGs are decoded with WIC (COM), made on first use.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    // Single instance + control channel: the first pipe instance belongs to us.
    let pipe_handle = match pipe::create() {
        Ok(h) => h,
        Err(e) => {
            log(&format!("control pipe unavailable (another shima running?): {e}"));
            return Err(e);
        }
    };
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
    let (mon, dpi) = primary_monitor();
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
        dpi,
        origin,
        canvas,
        ui: Ui::default(),
        morph: Morph::new(PILL),
        from: PILL,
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
    };
    APP.with(|a| *a.borrow_mut() = Some(app));
    with_app(|a| {
        a.refresh();
        a.render();
        // The first frame is start-up, not idle work.
        a.frames_since_idle = 0;
        a.publish();
        a.after_plugins();
    });
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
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
