//! LRCLIB over WinHTTP: Windows' own HTTP stack (its TLS, certificate store and the user's proxy
//! settings), no extra dependency in the exe. Synchronous on the lyrics thread with every phase
//! bounded ([`TIMEOUTS_MS`], [`BODY_DEADLINE`] for a whole answer); the session opens on the first
//! request, so while online lyrics are off no session or connection is opened (`winhttp.dll`
//! itself is linked and loaded with the exe). No redirects (a 3xx would open a connection to a
//! host the manifest doesn't declare: it ends as an unusable answer) and no cookies (they would
//! tie the lookups together).

use super::lrclib::{Fetch, HOST, MAX_BODY, Reply};
use shima_plugin::Stop;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR, w};

/// Requests sent to LRCLIB by this process, for the control pipe's `state` (a privacy check on the
/// PC: none while online lyrics are off). Process-wide on purpose: a count of what left the PC
/// outlives the run that sent it; nothing reads it back to decide anything.
pub(super) static REQUESTS: AtomicU64 = AtomicU64::new(0);

/// Resolve, connect, send, receive (ms). The receive timeout is per read: a server sending a
/// byte every few seconds never trips it, so a whole answer also has [`BODY_DEADLINE`].
const TIMEOUTS_MS: [i32; 4] = [5_000, 5_000, 5_000, 10_000];
const BODY_DEADLINE: Duration = Duration::from_secs(20);

/// A WinHTTP handle, closed on drop.
struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

// A WinHTTP handle may be used and closed from any thread (one at a time here: the lyrics thread).
unsafe impl Send for Handle {}

fn open(h: *mut c_void) -> Result<Handle, String> {
    if h.is_null() { Err(format!("winhttp: {}", windows::core::Error::from_thread())) } else { Ok(Handle(h)) }
}

pub struct WinHttp {
    agent: HSTRING,
    /// `Lrclib-App-Id` (optional, public: LRCLIB's registered client id).
    app_id: Option<String>,
    /// The connection, then its session (closed in that order).
    session: Option<(Handle, Handle)>,
    stop: Option<Stop>,
}

impl WinHttp {
    pub fn new(agent: &str, app_id: Option<&str>) -> WinHttp {
        WinHttp { agent: HSTRING::from(agent), app_id: app_id.filter(|a| !a.is_empty()).map(str::to_owned), session: None, stop: None }
    }

    /// The session and its connection to [`HOST`], opened once.
    fn connect(&mut self) -> Result<*mut c_void, String> {
        if self.session.is_none() {
            let s = open(unsafe { WinHttpOpen(&self.agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0) })?;
            let [r, c, snd, rcv] = TIMEOUTS_MS;
            unsafe { WinHttpSetTimeouts(s.0, r, c, snd, rcv) }.map_err(|e| e.to_string())?;
            let conn = open(unsafe { WinHttpConnect(s.0, &HSTRING::from(HOST), INTERNET_DEFAULT_HTTPS_PORT, 0) })?;
            self.session = Some((conn, s));
        }
        Ok(self.session.as_ref().map_or(std::ptr::null_mut(), |(c, _)| c.0))
    }

    fn number(req: &Handle, what: u32) -> Option<u32> {
        let (mut v, mut len) = (0u32, 4u32);
        unsafe { WinHttpQueryHeaders(req.0, what | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some((&mut v as *mut u32).cast()), &mut len, std::ptr::null_mut()) }
            .ok()?;
        Some(v)
    }
}

impl Fetch for WinHttp {
    fn get(&mut self, path: &str) -> Result<Reply, String> {
        let conn = self.connect()?;
        let req = open(unsafe { WinHttpOpenRequest(conn, w!("GET"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE) })?;
        let off = WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES;
        unsafe { WinHttpSetOption(Some(req.0.cast_const()), WINHTTP_OPTION_DISABLE_FEATURE, Some(&off.to_ne_bytes())) }.map_err(|e| e.to_string())?;
        if let Some(id) = &self.app_id {
            let header: Vec<u16> = format!("Lrclib-App-Id: {id}").encode_utf16().collect();
            unsafe { WinHttpAddRequestHeaders(req.0, &header, WINHTTP_ADDREQ_FLAG_ADD) }.map_err(|e| e.to_string())?;
        }
        REQUESTS.fetch_add(1, Ordering::AcqRel);
        unsafe { WinHttpSendRequest(req.0, None, None, 0, 0, 0) }.map_err(|e| e.to_string())?;
        unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) }.map_err(|e| e.to_string())?;
        let status = Self::number(&req, WINHTTP_QUERY_STATUS_CODE).unwrap_or(0) as u16;
        let retry_after_s = Self::number(&req, WINHTTP_QUERY_RETRY_AFTER).map(u64::from);
        let mut body = Vec::new();
        let mut buf = vec![0u8; 16 * 1024];
        let deadline = Instant::now() + BODY_DEADLINE;
        loop {
            if Instant::now() >= deadline {
                return Err(format!("answer slower than {} s", BODY_DEADLINE.as_secs()));
            }
            if self.stop.as_ref().is_some_and(Stop::is_set) {
                return Err("run stopped".into());
            }
            let mut read = 0u32;
            unsafe { WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut read) }.map_err(|e| e.to_string())?;
            if read == 0 {
                break;
            }
            if body.len() + read as usize > MAX_BODY {
                return Err(format!("answer over {MAX_BODY} bytes"));
            }
            body.extend_from_slice(&buf[..read as usize]);
        }
        Ok(Reply { status, retry_after_s, body })
    }

    fn stop_with(&mut self, stop: Stop) {
        self.stop = Some(stop);
    }
}
