//! The resident island (Windows only): a borderless topmost tool window that never activates,
//! drawn with Direct2D into a DirectComposition swap chain. No webview, no egui, no global hooks.
//!
//! * Per-monitor-v2 DPI aware (manifest + runtime call); top-centre of the PRIMARY monitor.
//! * Fixed-size window that holds the largest shape; a window region that follows the current
//!   shape makes everything outside it click-through (hit testing goes to the windows below).
//! * Hover via WM_MOUSEMOVE + TrackMouseEvent(TME_LEAVE) on our own window only.
//! * Idle renders nothing: the message loop blocks in GetMessage; a frame loop (paced by
//!   DwmFlush) runs only while a spring animates. The clock redraws once per minute.
//! * Hosts the installed plugins the user approved (and `--plugin` folders with `SHIMA_DEV=1`);
//!   shima-settings tells it what changed through the control pipe (`reload`,
//!   `settings-changed`, `island-settings`).
//!   The plugins' reader/Job threads fill the host's [`Inbox`]
//!   and post ONE `WM_APP_PLUGIN` per batch; each message drains a bounded batch and a
//!   low-priority timer continues a backlog, so input, paint and timers keep their turn. A
//!   one-shot timer covers protocol deadlines, so idle plugins cost the island nothing. Views
//!   and alerts are kept in the host's model; the island paints them from F2d on.

pub mod paint;
pub mod pipe;
pub mod render;
pub mod selftest;

use crate::host::spawn_win::WinBackend;
use crate::host::{Clock, Host, Inbox, Options};
use crate::model::{Command, D3dDriver, Island, IslandArgs, Mode, Snapshot, ack_json, canvas_px, error_json, shape_rect_dips, window_origin};
use render::{Fonts, GpuTarget, Scene};
use shima_core::time;
use shima_store::island::Notice;
use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, SetWindowRgn};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

const CLOCK_TIMER: usize = 1;
const PLUGIN_TIMER: usize = 2;
/// Continues draining a plugin backlog; WM_TIMER comes after input and paint.
const PLUGIN_DRAIN_TIMER: usize = 3;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_PLUGIN: u32 = WM_APP + 2;

struct App {
    hwnd: HWND,
    island: Island,
    driver: D3dDriver,
    /// `None` after a lost device until the next frame recreates it.
    gpu: Option<GpuTarget>,
    /// One log line per GPU incident, not one per frame while it lasts.
    gpu_error_logged: bool,
    fonts: Fonts,
    dpi: u32,
    origin: (i32, i32),
    canvas: (i32, i32),
    clock: String,
    last_tick: Instant,
    tracking: bool,
    region: Option<(i32, i32, i32, i32, i32)>,
    frames_total: u64,
    frames_since_idle: u64,
    clock_frames: u64,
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
    /// The pipe's `plugins` answer, refreshed after every plugin event or timer.
    plugins_json: Arc<Mutex<String>>,
    /// Pipe commands waiting for the UI thread.
    cmds: pipe::Inbox,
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

/// "HH:MM" now, and ms until it changes (+50 ms slack so the minute has turned).
fn now_clock() -> (String, u32) {
    let t = unsafe { GetLocalTime() };
    let n = |v: u16| i64::from(v);
    let local = time::civil_ms(n(t.wYear), n(t.wMonth), n(t.wDay), n(t.wHour), n(t.wMinute), n(t.wSecond), n(t.wMilliseconds));
    (time::clock_text(local, 0), (time::next_minute(local) - local + 50) as u32)
}

impl App {
    fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    /// Shape rect in canvas pixels.
    fn shape_px(&self) -> (i32, i32, i32, i32) {
        let (l, t, r, b) = shape_rect_dips(self.island.morph.shape());
        let s = self.scale();
        ((l * s).floor() as i32, (t * s).floor() as i32, (r * s).ceil() as i32, (b * s).ceil() as i32)
    }

    fn scene(&self) -> Scene {
        Scene { shape: self.island.morph.shape(), mode: self.island.mode, content_alpha: self.island.morph.closeness(self.island.from), clock: self.clock.clone() }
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
        let scene = self.scene();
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
            let Some(gpu) = self.gpu.as_mut() else { break };
            match gpu.render(self.dpi as f32, &self.fonts, &scene) {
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
        self.update_region();
    }

    /// Window region = current shape (+1 px for the anti-aliased rim): outside it the window
    /// takes no mouse input, so clicks reach whatever is below.
    fn update_region(&mut self) {
        let (l, t, r, b) = self.shape_px();
        let rad = (self.island.morph.shape().r * self.scale()).round() as i32;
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

    fn publish(&self) {
        let (l, t, r, b) = self.shape_px();
        let (ox, oy) = self.origin;
        if let Ok(mut s) = self.snap.lock() {
            *s = Snapshot {
                mode: self.island.mode.as_str(),
                animating: self.island.animating(),
                hovering: self.island.hovering,
                window: (ox, oy, ox + self.canvas.0, oy + self.canvas.1),
                shape: (ox + l, oy + t, ox + r, oy + b),
                dpi: self.dpi,
                frames_rendered_total: self.frames_total,
                frames_since_idle: self.frames_since_idle,
                clock_frames: self.clock_frames,
                animations_started: self.animations,
                last_anim_ms: self.last_anim_ms,
                last_anim_frames: self.last_anim_frames,
                pid: std::process::id(),
                renderer: match self.driver {
                    D3dDriver::Warp => "d2d-dcomp-warp",
                    D3dDriver::Hardware => "d2d-dcomp-hw",
                },
            };
        }
    }

    /// Call after a state change: start the frame loop (or draw once if nothing animates).
    fn changed(&mut self, animate: bool) {
        if self.island.mode == Mode::Expanded {
            self.host.demand(self.ticks.now());
            self.after_plugins();
        }
        if animate {
            self.animations += 1;
            self.last_tick = Instant::now();
            self.anim_started = self.last_tick;
            self.anim_frames = 0;
        } else {
            self.render();
        }
        self.publish();
    }

    /// One animation frame.
    fn tick(&mut self) {
        let now = Instant::now();
        let dt = (now - self.last_tick).as_secs_f32().min(1.0 / 30.0);
        self.last_tick = now;
        self.island.morph.step(dt);
        self.render();
        self.anim_frames += 1;
        if !self.island.animating() {
            // Settled: the island is idle from here on.
            self.frames_since_idle = 0;
            self.last_anim_ms = self.anim_started.elapsed().as_millis() as u32;
            self.last_anim_frames = self.anim_frames;
        }
        self.publish();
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

    /// After plugin work: re-arm the one-shot timer for the next protocol deadline, refresh the
    /// pipe's view of the plugins, and finish a pending quit once no plugin process is left.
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
        if self.quitting && self.host.all_stopped() {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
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

    /// One pipe command on the UI thread; returns the pipe's answer.
    fn command(&mut self, c: &Command) -> String {
        let now = self.ticks.now();
        let done = |r: std::result::Result<(), String>| r.map_or_else(|e| error_json(&e), |()| ack_json(c));
        let reply = match c {
            Command::Quit => {
                self.quit();
                return ack_json(c);
            }
            Command::View(id) => return self.host.view_json(id).unwrap_or_else(|| error_json("no view")),
            Command::Notice(Notice::Reload(id)) => done(self.host.reload(id, now)),
            Command::Notice(Notice::SettingsChanged(id)) => done(self.host.settings_changed(id, now)),
            Command::Notice(Notice::IslandSettings) => {
                self.host.island_settings();
                ack_json(c)
            }
            _ => {
                let anim = self.island.apply(c);
                self.changed(anim);
                return ack_json(c);
            }
        };
        self.after_plugins();
        reply
    }

    fn arm_clock(&self, ms: u32) {
        unsafe {
            SetTimer(Some(self.hwnd), CLOCK_TIMER, ms, None);
        }
    }
}

fn log(msg: &str) {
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

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            with_app(|a| {
                if !a.tracking {
                    let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    a.tracking = unsafe { TrackMouseEvent(&mut tme) }.is_ok();
                    let anim = a.island.mouse_enter();
                    a.changed(anim);
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with_app(|a| {
                a.tracking = false;
                let anim = a.island.mouse_leave();
                a.changed(anim);
            });
            LRESULT(0)
        }
        WM_TIMER if wp.0 == CLOCK_TIMER => {
            with_app(|a| {
                let (txt, next) = now_clock();
                if txt != a.clock {
                    a.clock = txt;
                    if !a.island.animating() {
                        a.clock_frames += 1;
                        a.render();
                        a.publish();
                    }
                }
                a.arm_clock(next);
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
    APP.with(|a| a.try_borrow().ok().and_then(|g| g.as_ref().map(|a| a.island.animating())).unwrap_or(false))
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
    let mut opts = Options::default();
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
    let (clock, next) = now_clock();
    let app = App {
        hwnd,
        island: Island::new(),
        driver,
        gpu: Some(gpu),
        gpu_error_logged: false,
        fonts: Fonts::new()?,
        dpi,
        origin,
        canvas,
        clock,
        last_tick: Instant::now(),
        tracking: false,
        region: None,
        frames_total: 0,
        frames_since_idle: 0,
        clock_frames: 0,
        animations: 0,
        anim_started: Instant::now(),
        anim_frames: 0,
        last_anim_ms: 0,
        last_anim_frames: 0,
        snap: snap.clone(),
        host,
        inbox,
        ticks,
        plugins_json: plugins_json.clone(),
        cmds: cmds.clone(),
        quitting: false,
    };
    APP.with(|a| *a.borrow_mut() = Some(app));
    with_app(|a| {
        a.render();
        // The first frame is start-up, not idle work.
        a.frames_since_idle = 0;
        a.publish();
        a.arm_clock(next);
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
