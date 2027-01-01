//! Windows' media sessions (GSMTC) for the music built-in, on an MTA thread of its own. SMTC
//! raises its events on system threads: the handlers only mark what changed and set one event,
//! and this thread (asleep in `WaitForMultipleObjects` otherwise: no polling) waits ~80 ms for the
//! rest of the burst, reads only what was marked, and hands a reading to the plugin's thread when
//! it differs from the last one. Every async WinRT call is bounded and cancelled on expiry (and
//! the synchronous AppInfo lookup waited for on a capped helper thread), so a hung app can't hold
//! the thread, and the run's `Stop` ends it (handlers unregistered first). Should the thread end
//! any other way, the plugin is told nothing plays.
//! `--media-check` prints what the same reads see, without titles.
//! `subscribe`/`unsubscribe` and `thumbnail` follow PixelPerch (MIT); see THIRD-PARTY-NOTICES.md.

use super::art::{Art, MAX_SOURCE_BYTES};
use super::model::{ArtLook, Cmd, Controls, Reading, Snap, app_name, updated_ms};
use super::{Inbox, Source};
use crate::diag::{self, ART_BYTES, ART_READS, SMTC_READINGS, SMTC_SESSIONS_CREATED, SMTC_SESSIONS_LIVE, SMTC_SYNCS, SMTC_WAKES};
use shima_core::time::{mono_ms, wall_ms};
use shima_core::validate::{MAX_RATE, MIN_RATE};
use shima_plugin::{Stop, Waker};
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;
use windows::ApplicationModel::AppInfo;
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionMediaProperties as Props, GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::DataReader;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_FAILED, WAIT_OBJECT_0};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject};
use windows::core::{HSTRING, Interface, RuntimeType};
use windows_future::{AsyncOperationCompletedHandler, AsyncStatus, IAsyncOperation};

/// What changed, set by the event handlers: the manager's list (or its current session)...
const SESSIONS: u8 = 1;
/// ...and, per session, its properties, playback info and timeline.
const MEDIA: u8 = 1;
const PLAYBACK: u8 = 2;
const TIMELINE: u8 = 4;
/// Events come in bursts (a browser sends metadata, state, timeline and art together).
const DEBOUNCE_MS: u32 = 80;
/// Any one WinRT call: past it the call is cancelled and its result ignored.
const CALL_MS: u32 = 2_000;
/// `RequestAsync` failing (no media service yet): tries, this far apart.
const CONNECT_TRIES: u32 = 5;
const CONNECT_RETRY_MS: u32 = 60_000;
/// AppInfo helper threads alive in the process: one that hangs can only be left behind, and a
/// re-enabled built-in starts a new run with an empty name cache. Process-wide (the one static of
/// the built-in) because those threads outlive the run that started them.
static APPINFO_LIVE: AtomicUsize = AtomicUsize::new(0);
const APPINFO_MAX: usize = 2;

/// A Win32 event (auto-reset unless `manual`), closed when the last handle to it goes.
struct Event(HANDLE);

// An event handle may be set and waited on from any thread.
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    fn new(manual: bool) -> Option<Event> {
        unsafe { CreateEventW(None, manual, false, None) }.ok().map(Event)
    }

    fn set(&self) {
        unsafe {
            let _ = SetEvent(self.0);
        }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// `op`'s result within [`CALL_MS`] (or until `stop` is set); cancelled when it takes longer.
fn finish<T: RuntimeType + 'static>(op: windows::core::Result<IAsyncOperation<T>>, stop: HANDLE) -> Option<T> {
    let op = op.ok()?;
    if op.Status().ok()? == AsyncStatus::Started {
        // Shared with the handler: it may still fire after a timeout, so it owns a handle too.
        let done = Arc::new(Event::new(true)?);
        let d = done.clone();
        op.SetCompleted(&AsyncOperationCompletedHandler::new(move |_, _| {
            d.set();
            Ok(())
        }))
        .ok()?;
        if unsafe { WaitForMultipleObjects(&[done.0, stop], false, CALL_MS) } != WAIT_OBJECT_0 {
            let _ = op.Cancel();
            return None;
        }
    }
    op.GetResults().ok()
}

/// Shared with the plugin's thread (commands) and the event handlers (wake-ups).
struct Shared {
    wake: Event,
    commands: Mutex<Vec<(u64, Cmd)>>,
}

/// The [`Source`] of the music built-in on Windows.
#[derive(Default)]
pub struct Smtc {
    shared: Option<Arc<Shared>>,
}

impl Source for Smtc {
    fn start(&mut self, inbox: Inbox, waker: Waker, stop: Stop) {
        let Some(wake) = Event::new(false) else { return };
        let shared = Arc::new(Shared { wake, commands: Mutex::default() });
        self.shared = Some(shared.clone());
        let _ = std::thread::Builder::new().name("builtin-music-smtc".into()).spawn(move || {
            let ran = catch_unwind(AssertUnwindSafe(|| {
                if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
                    return;
                }
                // `stop` lives here, so its event stays valid while the thread waits on it.
                if let Some(stop_event) = stop.event() {
                    let reader = Reader {
                        shared,
                        inbox: inbox.clone(),
                        waker: waker.clone(),
                        stop: stop_event,
                        art: Art::new().ok(),
                        list: Vec::new(),
                        names: HashMap::new(),
                        next_key: 1,
                        last: None,
                    };
                    reader.run();
                }
                unsafe { CoUninitialize() };
            }));
            // Any other end (a panic, no media service after the retries) must not leave the last
            // view saying "playing" for the rest of the run: nothing is playing as far as we know.
            if ran.is_err() || !stop.is_set() {
                *inbox.lock().unwrap_or_else(PoisonError::into_inner) = Some(Reading::default());
                waker.wake();
            }
        });
    }

    fn command(&mut self, key: u64, cmd: Cmd) {
        if let Some(s) = &self.shared {
            s.commands.lock().unwrap_or_else(PoisonError::into_inner).push((key, cmd));
            s.wake.set();
        }
    }
}

/// A session and what was read of it.
struct Tracked {
    session: Session,
    tokens: [i64; 3],
    dirty: Arc<AtomicU8>,
    snap: Snap,
    art: ArtLook<Arc<str>>,
}

struct Reader {
    shared: Arc<Shared>,
    inbox: Inbox,
    waker: Waker,
    stop: HANDLE,
    art: Option<Art>,
    list: Vec<Tracked>,
    /// [`registered_name`] per AUMID, looked up once per run.
    names: HashMap<String, Option<String>>,
    next_key: u64,
    last: Option<Reading>,
}

/// Wait on the stop event for `ms`; `true` once it is set.
fn stopped(stop: HANDLE, ms: u32) -> bool {
    unsafe { WaitForSingleObject(stop, ms) == WAIT_OBJECT_0 }
}

fn connect(stop: HANDLE) -> Option<Manager> {
    for _ in 0..CONNECT_TRIES {
        if let Some(m) = finish(Manager::RequestAsync(), stop) {
            return Some(m);
        }
        if stopped(stop, CONNECT_RETRY_MS) {
            return None;
        }
    }
    None
}

impl Reader {
    fn run(mut self) {
        let Some(manager) = connect(self.stop) else { return };
        let flags = Arc::new(AtomicU8::new(SESSIONS));
        let handler = || {
            let (f, s) = (flags.clone(), self.shared.clone());
            move || {
                diag::bump(&diag::SMTC_EVENTS_SESSIONS);
                f.fetch_or(SESSIONS, Ordering::AcqRel);
                s.wake.set();
                Ok(())
            }
        };
        let (on_sessions, on_current) = (handler(), handler());
        let tokens = [
            manager.SessionsChanged(&TypedEventHandler::new(move |_, _| on_sessions())).unwrap_or_default(),
            manager.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| on_current())).unwrap_or_default(),
        ];
        loop {
            if flags.swap(0, Ordering::AcqRel) != 0 {
                self.sync(&manager);
            }
            // Clicks first: they never wait behind reads of a slow session.
            self.run_commands();
            self.read_marked();
            self.publish(&manager);
            let due = self.list.iter().filter_map(|t| t.art.due).min();
            let timeout = due.map_or(INFINITE, |d| (d - mono_ms()).clamp(0, i64::from(u32::MAX - 1)) as u32);
            let woke = unsafe { WaitForMultipleObjects(&[self.stop, self.shared.wake.0], false, timeout) };
            diag::bump(&SMTC_WAKES);
            if woke == WAIT_OBJECT_0 || woke == WAIT_FAILED || (woke.0 == WAIT_OBJECT_0.0 + 1 && stopped(self.stop, DEBOUNCE_MS)) {
                break;
            }
        }
        for t in self.list.drain(..) {
            unsubscribe(&t);
        }
        let _ = manager.RemoveSessionsChanged(tokens[0]);
        let _ = manager.RemoveCurrentSessionChanged(tokens[1]);
    }

    /// Follow the manager's list: new sessions get handlers (and are read whole), gone ones lose them.
    fn sync(&mut self, manager: &Manager) {
        diag::bump(&SMTC_SYNCS);
        let Ok(sessions) = manager.GetSessions() else { return };
        let mut old = std::mem::take(&mut self.list);
        for s in sessions {
            if let Some(i) = old.iter().position(|t| t.session == s) {
                self.list.push(old.swap_remove(i));
                continue;
            }
            let dirty = Arc::new(AtomicU8::new(MEDIA | PLAYBACK | TIMELINE));
            let tokens = subscribe(&s, &dirty, &self.shared);
            let app = s.SourceAppUserModelId().map(|h| h.to_string_lossy()).unwrap_or_default();
            let registered_name = self.names.entry(app.clone()).or_insert_with(|| registered_name(&app, self.stop)).clone();
            let snap = Snap { key: self.next_key, app, registered_name, rate: 1.0, ..Snap::default() };
            self.next_key += 1;
            diag::bump(&SMTC_SESSIONS_CREATED);
            self.list.push(Tracked { session: s, tokens, dirty, snap, art: ArtLook::default() });
        }
        old.iter().for_each(unsubscribe);
        diag::set(&SMTC_SESSIONS_LIVE, self.list.len() as u64);
    }

    fn read_marked(&mut self) {
        let now = mono_ms();
        for t in &mut self.list {
            let mut d = t.dirty.swap(0, Ordering::AcqRel);
            if t.art.due.is_some_and(|due| due <= now) {
                d |= MEDIA;
            }
            if d & MEDIA != 0 {
                read_media(t, self.art.as_mut(), self.stop, now);
            }
            if d & PLAYBACK != 0 {
                read_playback(&t.session, &mut t.snap);
            }
            // With the state: an app that pauses without a timeline event still gets its current one.
            if d & (PLAYBACK | TIMELINE) != 0 {
                read_timeline(&t.session, &mut t.snap);
            }
        }
    }

    /// Controls the plugin asked for, each to the session it names; never waited for.
    fn run_commands(&mut self) {
        let cmds = std::mem::take(&mut *self.shared.commands.lock().unwrap_or_else(PoisonError::into_inner));
        for (key, cmd) in cmds {
            if let Some(t) = self.list.iter().find(|t| t.snap.key == key) {
                let _ = match cmd {
                    Cmd::Prev => t.session.TrySkipPreviousAsync(),
                    Cmd::Toggle => t.session.TryTogglePlayPauseAsync(),
                    Cmd::Next => t.session.TrySkipNextAsync(),
                };
            }
        }
    }

    fn publish(&mut self, manager: &Manager) {
        let current = manager.GetCurrentSession().ok().and_then(|c| self.list.iter().find(|t| t.session == c).map(|t| t.snap.key));
        let r = Reading { sessions: self.list.iter().map(|t| Snap { art: t.art.shown.clone(), art_pending: t.art.pending(), ..t.snap.clone() }).collect(), current };
        if self.last.as_ref() != Some(&r) {
            diag::bump(&SMTC_READINGS);
            *self.inbox.lock().unwrap_or_else(PoisonError::into_inner) = Some(r.clone());
            self.waker.wake();
            self.last = Some(r);
        }
    }
}

/// The name Windows registers for a packaged app (AUMID `<package family>!<app id>`); `None` for a
/// loose exe, which is never looked into. `AppInfo` answers only synchronously, so the lookup runs
/// on a short-lived MTA thread of its own, waited for like an async call ([`CALL_MS`] or `stop`);
/// past that its answer is dropped and the name falls back to [`super::model::app_name`]'s table,
/// as it does while [`APPINFO_MAX`] earlier lookups are still hung.
fn registered_name(aumid: &str, stop: HANDLE) -> Option<String> {
    if !aumid.contains('!') {
        return None;
    }
    let done = Arc::new(Event::new(true)?);
    if APPINFO_LIVE.fetch_add(1, Ordering::AcqRel) >= APPINFO_MAX {
        APPINFO_LIVE.fetch_sub(1, Ordering::AcqRel);
        return None;
    }
    let slot = Arc::new(Mutex::new(None));
    let (d, s, id) = (done.clone(), slot.clone(), HSTRING::from(aumid));
    let spawned = std::thread::Builder::new().name("builtin-music-appinfo".into()).spawn(move || {
        if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok() {
            let name = AppInfo::GetFromAppUserModelId(&id).and_then(|i| i.DisplayInfo()).and_then(|i| i.DisplayName());
            *s.lock().unwrap_or_else(PoisonError::into_inner) = name.ok().map(|n| n.to_string_lossy());
            unsafe { CoUninitialize() };
        }
        APPINFO_LIVE.fetch_sub(1, Ordering::AcqRel);
        d.set();
    });
    if spawned.is_err() {
        APPINFO_LIVE.fetch_sub(1, Ordering::AcqRel);
        return None;
    }
    if unsafe { WaitForMultipleObjects(&[done.0, stop], false, CALL_MS) } != WAIT_OBJECT_0 {
        return None;
    }
    slot.lock().unwrap_or_else(PoisonError::into_inner).take()
}

fn subscribe(s: &Session, dirty: &Arc<AtomicU8>, shared: &Arc<Shared>) -> [i64; 3] {
    let mark = |bit: u8, events: &'static AtomicU64| {
        let (d, sh) = (dirty.clone(), shared.clone());
        move || {
            diag::bump(events);
            d.fetch_or(bit, Ordering::AcqRel);
            sh.wake.set();
            Ok(())
        }
    };
    let (m, p, t) = (mark(MEDIA, &diag::SMTC_EVENTS_MEDIA), mark(PLAYBACK, &diag::SMTC_EVENTS_PLAYBACK), mark(TIMELINE, &diag::SMTC_EVENTS_TIMELINE));
    [
        s.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| m())).unwrap_or_default(),
        s.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| p())).unwrap_or_default(),
        s.TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| t())).unwrap_or_default(),
    ]
}

fn unsubscribe(t: &Tracked) {
    let _ = t.session.RemoveMediaPropertiesChanged(t.tokens[0]);
    let _ = t.session.RemovePlaybackInfoChanged(t.tokens[1]);
    let _ = t.session.RemoveTimelinePropertiesChanged(t.tokens[2]);
}

fn text(h: windows::core::Result<windows::core::HSTRING>) -> String {
    h.map(|h| h.to_string_lossy()).unwrap_or_default()
}

fn read_media(t: &mut Tracked, art: Option<&mut Art>, stop: HANDLE, now: i64) {
    let Some(p) = finish(t.session.TryGetMediaPropertiesAsync(), stop) else {
        t.art.missed(now);
        return;
    };
    let track = (text(p.Title()), text(p.Artist()), text(p.AlbumTitle()));
    if track != (t.snap.title.clone(), t.snap.artist.clone(), t.snap.album.clone()) {
        (t.snap.title, t.snap.artist, t.snap.album) = track;
        t.art.new_track(now);
    }
    if !t.art.wants_read() {
        return;
    }
    let read = art.and_then(|a| thumbnail(&p, stop).and_then(|b| a.uri(&b)));
    t.art.read(read, now);
}

/// The thumbnail's bytes, at most [`MAX_SOURCE_BYTES`].
fn thumbnail(p: &Props, stop: HANDLE) -> Option<Vec<u8>> {
    diag::bump(&ART_READS);
    let stream = finish(p.Thumbnail().ok()?.OpenReadAsync(), stop)?;
    let size = stream.Size().ok().filter(|&s| s > 0 && s <= MAX_SOURCE_BYTES)? as u32;
    let reader = DataReader::CreateDataReader(&stream).ok()?;
    let n = finish(reader.LoadAsync(size).and_then(|op| op.cast::<IAsyncOperation<u32>>()), stop)?;
    let mut buf = vec![0u8; n as usize];
    reader.ReadBytes(&mut buf).ok()?;
    diag::add(&ART_BYTES, u64::from(n));
    Some(buf)
}

fn read_playback(s: &Session, snap: &mut Snap) {
    let Ok(i) = s.GetPlaybackInfo() else { return };
    snap.playing = i.PlaybackStatus().is_ok_and(|st| st == Status::Playing);
    if let Ok(c) = i.Controls() {
        snap.controls =
            Controls { prev: c.IsPreviousEnabled().unwrap_or(false), toggle: c.IsPlayPauseToggleEnabled().unwrap_or(false), next: c.IsNextEnabled().unwrap_or(false) };
    }
    // Clamped like the view's, so the model extrapolates as the host does.
    snap.rate = i.PlaybackRate().and_then(|r| r.Value()).ok().filter(|r| r.is_finite() && *r > 0.0).map_or(1.0, |r| r.clamp(MIN_RATE, MAX_RATE));
}

fn read_timeline(s: &Session, snap: &mut Snap) {
    let Ok(tl) = s.GetTimelineProperties() else { return };
    let ticks = |r: windows::core::Result<windows::Foundation::TimeSpan>| r.map_or(0, |t| t.Duration);
    let (start, end, pos) = (ticks(tl.StartTime()), ticks(tl.EndTime()), ticks(tl.Position()));
    // Values from another process: any i64.
    snap.position_ms = pos.saturating_sub(start).max(0) / 10_000;
    snap.duration_ms = end.saturating_sub(start).max(0) / 10_000;
    snap.updated_ms = updated_ms(tl.LastUpdatedTime().map_or(0, |d| d.UniversalTime), wall_ms());
}

/// `shima.exe --media-check`: one JSON line per session and pass (two passes 2 s apart), with
/// app ids and names, states, booleans and numbers only: never a title, an artist or the art itself.
pub fn check() -> i32 {
    let t0 = Instant::now();
    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
        println!("{{\"error\":\"CoInitializeEx\"}}");
        return 1;
    }
    let Some(never) = Event::new(true) else { return 1 };
    let Some(manager) = finish(Manager::RequestAsync(), never.0) else {
        println!("{{\"error\":\"RequestAsync failed or timed out\",\"ms\":{}}}", t0.elapsed().as_millis());
        return 1;
    };
    let request_ms = t0.elapsed().as_millis();
    let sessions: Vec<Session> = manager.GetSessions().map(|v| v.into_iter().collect()).unwrap_or_default();
    let aumid = |s: &Session| serde_json::to_string(&text(s.SourceAppUserModelId())).unwrap_or_default();
    let current = manager.GetCurrentSession().ok().map_or("null".into(), |s| aumid(&s));
    println!("{{\"request_ms\":{request_ms},\"sessions\":{},\"current\":{current}}}", sessions.len());
    let art = Art::new().ok();
    for pass in 1..=2 {
        for s in &sessions {
            let mut snap = Snap::default();
            read_playback(s, &mut snap);
            read_timeline(s, &mut snap);
            const STATUS: [&str; 6] = ["closed", "opened", "changing", "stopped", "playing", "paused"];
            let status = s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).ok().and_then(|st| STATUS.get(st.0 as usize)).unwrap_or(&"unknown");
            let c = snap.controls;
            let mut line = format!(
                "{{\"pass\":{pass},\"aumid\":{},\"status\":\"{status}\",\"playing\":{},\"rate\":{},\"controls\":{{\"prev\":{},\"toggle\":{},\"next\":{}}},\"timeline\":{{\"position_ms\":{},\"duration_ms\":{},\"age_ms\":{}}}",
                aumid(s),
                snap.playing,
                snap.rate,
                c.prev,
                c.toggle,
                c.next,
                snap.position_ms,
                snap.duration_ms,
                wall_ms() - snap.updated_ms
            );
            if pass == 1 {
                let t = Instant::now();
                let id = text(s.SourceAppUserModelId());
                let name = app_name(&id, registered_name(&id, never.0).as_deref());
                line += &format!(",\"app\":{},\"name_ms\":{}", serde_json::to_string(&name).unwrap_or_default(), t.elapsed().as_millis());
                let t = Instant::now();
                match finish(s.TryGetMediaPropertiesAsync(), never.0) {
                    Some(p) => {
                        let has = |h| !text(h).trim().is_empty();
                        line += &format!(
                            ",\"title\":{},\"artist\":{},\"album\":{},\"props_ms\":{}",
                            has(p.Title()),
                            has(p.Artist()),
                            has(p.AlbumTitle()),
                            t.elapsed().as_millis()
                        );
                        let t = Instant::now();
                        let bytes = thumbnail(&p, never.0);
                        let read_ms = t.elapsed().as_millis();
                        let t = Instant::now();
                        let enc = bytes.as_ref().zip(art.as_ref()).map(|(b, a)| a.jpeg_with_size(b));
                        line += &match (&bytes, enc) {
                            (None, _) => ",\"thumbnail\":null".into(),
                            (Some(b), Some(Ok((jpeg, (w, h))))) => format!(
                                ",\"thumbnail\":{{\"bytes\":{},\"read_ms\":{read_ms},\"px\":[{w},{h}],\"decoded\":true,\"jpeg_bytes\":{},\"art_ms\":{}}}",
                                b.len(),
                                jpeg.len(),
                                t.elapsed().as_millis()
                            ),
                            (Some(b), _) => format!(",\"thumbnail\":{{\"bytes\":{},\"read_ms\":{read_ms},\"decoded\":false}}", b.len()),
                        };
                    }
                    None => line += ",\"props\":null",
                }
            }
            println!("{line}}}");
        }
        if pass == 1 {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }
    println!("{{\"total_ms\":{}}}", t0.elapsed().as_millis());
    0
}
