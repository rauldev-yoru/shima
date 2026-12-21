//! Windows backend: each plugin runs in its own Job Object from its first instruction
//! (`CreateProcessW` + `STARTUPINFOEX` with `PROC_THREAD_ATTRIBUTE_JOB_LIST`, inheriting only its
//! three pipe ends through `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`, `CREATE_NO_WINDOW`). Job limits:
//! kill on close, no crash dialog, memory of the whole Job, hard CPU cap, process count. One IOCP
//! thread for every Job reports memory-limit hits; the process's exit comes from a thread-pool
//! wait on its handle (IOCP job messages are not guaranteed). The host writes stdin through an
//! overlapped pipe end with a deadline, so a plugin that stops reading never blocks the UI thread.

use super::log::SharedLog;
use super::{Backend, Child, Event, Input, Key, Sink, SpawnSpec, WRITE_TIMEOUT_MS, command_line, spawn_readers};
use shima_store::winio::{UserOnly, wait_io};
use std::ffi::{OsStr, c_void};
use std::fs::File;
use std::io::ErrorKind;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::FromRawHandle;
use windows::Win32::Foundation::{
    CloseHandle, E_ACCESSDENIED, GENERIC_READ, HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, INVALID_HANDLE_VALUE, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
    WIN32_ERROR,
};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, FILE_WRITE_ATTRIBUTES, OPEN_EXISTING, PIPE_ACCESS_OUTBOUND,
    SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows::Win32::System::IO::{CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED};
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Pipes::{CreateNamedPipeW, CreatePipe, GetNamedPipeClientProcessId, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT};
use windows::Win32::System::SystemServices::JOB_OBJECT_MSG_JOB_MEMORY_LIMIT;
use windows::Win32::System::Threading::*;
use windows::core::{PCWSTR, PWSTR};

/// Room for the host's lines (a few hundred bytes each) while the plugin is busy elsewhere.
const STDIN_BUFFER: u32 = 64 * 1024;

/// Held by whoever creates a process in shima.exe, from the moment the spawner makes a plugin's
/// inheritable pipe ends until they are closed after `CreateProcessW` (which the antivirus may
/// hold for seconds). Any other process created meanwhile with handle inheritance on (std's
/// `Command`, possibly the shell's handlers) would inherit those ends and keep the plugin's
/// pipes open past its death; `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` only limits OUR child.
pub static CREATE_PROCESS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Raw values of every open plugin Job handle, for the control pipe's check ([`JobHandle`]
/// keeps it: listed while open, unlisted under the lock before it closes, so a check never uses
/// a closed or reused handle).
static JOBS: std::sync::Mutex<Vec<isize>> = std::sync::Mutex::new(Vec::new());

/// A plugin's Job, listed in [`JOBS`] from before its first process starts until it closes.
struct JobHandle(Owned);

impl JobHandle {
    fn new(job: Owned) -> Self {
        if let Ok(mut jobs) = JOBS.lock() {
            jobs.push(job.0.0 as isize);
        }
        JobHandle(job)
    }

    fn handle(&self) -> HANDLE {
        self.0.0
    }
}

impl Drop for JobHandle {
    fn drop(&mut self) {
        // Runs before the inner Owned closes the handle.
        if let Ok(mut jobs) = JOBS.lock() {
            jobs.retain(|&j| j != self.0.0.0 as isize);
        }
    }
}

/// Whether process `pid` runs inside a plugin's Job (any of its processes). Fails closed: a
/// process that can't be opened counts as one.
pub fn in_plugin_job(pid: u32) -> bool {
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else { return true };
    let process = Owned(process);
    let Ok(jobs) = JOBS.lock() else { return true };
    jobs.iter().any(|&job| {
        let mut inside = windows::core::BOOL::default();
        unsafe { IsProcessInJob(process.0, Some(HANDLE(job as *mut c_void)), &mut inside) }.is_err() || inside.as_bool()
    })
}

/// A handle closed on drop unless released.
struct Owned(HANDLE);

impl Owned {
    fn release(self) -> HANDLE {
        let h = self.0;
        std::mem::forget(self);
        h
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

/// Completion keys carry the plugin slot and its start number.
fn encode(k: Key) -> usize {
    (k.slot << 32) | k.run as usize
}

fn decode(v: usize) -> Key {
    Key { slot: v >> 32, run: (v & 0xFFFF_FFFF) as u32 }
}

pub struct WinBackend {
    iocp: HANDLE,
}

// The IOCP handle is only passed to SetInformationJobObject, from the spawner thread.
unsafe impl Send for WinBackend {}

impl WinBackend {
    /// Creates the shared IOCP and its thread (blocked in `GetQueuedCompletionStatus`: no CPU idle).
    pub fn new(sink: Sink) -> std::io::Result<Self> {
        let iocp = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, None, 0, 1) }?;
        let raw = iocp.0 as isize;
        std::thread::Builder::new().name("plugin-jobs".into()).stack_size(64 * 1024).spawn(move || {
            let port = HANDLE(raw as *mut c_void);
            loop {
                let (mut msg, mut key, mut ov) = (0u32, 0usize, std::ptr::null_mut::<OVERLAPPED>());
                if unsafe { GetQueuedCompletionStatus(port, &mut msg, &mut key, &mut ov, u32::MAX) }.is_err() {
                    return;
                }
                if msg == JOB_OBJECT_MSG_JOB_MEMORY_LIMIT {
                    sink(Event { key: decode(key), input: Input::MemoryLimit });
                }
            }
        })?;
        Ok(WinBackend { iocp })
    }
}

fn set<T>(job: HANDLE, class: JOBOBJECTINFOCLASS, info: &T) -> windows::core::Result<()> {
    unsafe { SetInformationJobObject(job, class, info as *const T as *const c_void, std::mem::size_of::<T>() as u32) }
}

fn inheritable() -> SECURITY_ATTRIBUTES {
    SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: std::ptr::null_mut(), bInheritHandle: true.into() }
}

/// stdout/stderr: (host read end, inheritable write end for the child).
fn output_pipe() -> windows::core::Result<(Owned, Owned)> {
    let (mut r, mut w) = (HANDLE::default(), HANDLE::default());
    unsafe { CreatePipe(&mut r, &mut w, Some(&inheritable()), 0)? };
    let (r, w) = (Owned(r), Owned(w));
    unsafe { SetHandleInformation(r.0, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0))? };
    Ok((r, w))
}

/// The plugin's stdin: an outbound named pipe whose host end is overlapped (an anonymous pipe
/// can't be) and whose read end, inheritable, goes to the child. The name is 128 random bits and
/// the DACL admits only the current user, so no other user can squat the name or connect in the
/// gap between creating the pipe and opening its client end; that the client is this process is
/// then checked, not assumed. (A process of the same user can reach the pipe anyway, through
/// shima.exe's handles: that is not a boundary.)
fn stdin_pipe(sd: &UserOnly) -> windows::core::Result<(Owned, Owned)> {
    let mut nonce = [0u8; 16];
    unsafe { BCryptGenRandom(None, &mut nonce, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok()?;
    let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let name = wide(OsStr::new(&format!(r"\\.\pipe\shima-plugin-{hex}")));
    let ours = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_OUTBOUND | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            STDIN_BUFFER,
            0,
            0,
            Some(&sd.attributes()),
        )
    };
    if ours == INVALID_HANDLE_VALUE {
        return Err(windows::core::Error::from_thread());
    }
    let ours = Owned(ours);
    // Not overlapped: language runtimes read stdin with plain blocking reads. Anonymous
    // impersonation level: whoever serves this name can't act as us with the handle.
    let theirs = unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            GENERIC_READ.0 | FILE_WRITE_ATTRIBUTES.0,
            FILE_SHARE_NONE,
            Some(&inheritable()),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
            None,
        )?
    };
    let theirs = Owned(theirs);
    let mut client = 0u32;
    unsafe { GetNamedPipeClientProcessId(ours.0, &mut client)? };
    if client != std::process::id() {
        return Err(E_ACCESSDENIED.into());
    }
    Ok((ours, theirs))
}

fn job(key: Key, spec: &SpawnSpec, iocp: HANDLE) -> windows::core::Result<Owned> {
    let job = Owned(unsafe { CreateJobObjectW(None, PCWSTR::null())? });
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // Memory caps the whole plugin (decision P8), all its processes together.
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION | JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    limits.BasicLimitInformation.ActiveProcessLimit = spec.limits.processes;
    limits.JobMemoryLimit = spec.limits.memory_mb as usize * 1024 * 1024;
    set(job.0, JobObjectExtendedLimitInformation, &limits)?;
    let cpu = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION {
        ControlFlags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
        // In 1/100 of a percent of the whole machine.
        Anonymous: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0 { CpuRate: spec.limits.cpu_percent * 100 },
    };
    set(job.0, JobObjectCpuRateControlInformation, &cpu)?;
    let port = JOBOBJECT_ASSOCIATE_COMPLETION_PORT { CompletionKey: encode(key) as *mut c_void, CompletionPort: iocp };
    set(job.0, JobObjectAssociateCompletionPortInformation, &port)?;
    Ok(job)
}

/// What the exit wait's callback needs; owned by the [`WinChild`] and freed only after the wait
/// is unregistered (with no callback left running).
struct ExitCtx {
    key: Key,
    sink: Sink,
}

unsafe extern "system" fn on_exit(ctx: *mut c_void, _timed_out: bool) {
    let ctx = unsafe { &*(ctx as *const ExitCtx) };
    (ctx.sink)(Event { key: ctx.key, input: Input::Exited });
}

pub struct WinChild {
    pid: u32,
    process: Owned,
    /// Dropping the last handle kills whatever is left in the Job (KILL_ON_JOB_CLOSE).
    job: JobHandle,
    stdin: Option<Owned>,
    /// Signals the overlapped stdin writes.
    written: Owned,
    exit_wait: HANDLE,
    exit_ctx: *mut ExitCtx,
}

// Created on the spawner thread, then owned and used only by the UI thread: kernel handles and
// the exit context (freed in Drop after the wait is unregistered) don't care which thread.
unsafe impl Send for WinChild {}

impl Backend for WinBackend {
    type Child = WinChild;

    fn spawn(&self, key: Key, spec: &SpawnSpec, sink: &Sink, log: &SharedLog) -> std::io::Result<WinChild> {
        let job = JobHandle::new(job(key, spec, self.iocp)?);
        // Declared before the handles: dropped after them, so it is released only once our copies
        // of the child's ends are closed (on success and on every early return).
        let creating = CREATE_PROCESS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (in_w, in_r) = stdin_pipe(&UserOnly::new()?)?;
        let written = Owned(unsafe { CreateEventW(None, true, false, PCWSTR::null())? });
        let (out_r, out_w) = output_pipe()?;
        let (err_r, err_w) = output_pipe()?;
        let inherit = [in_r.0, out_w.0, err_w.0];
        let jobs = [job.handle()];

        let mut size = 0usize;
        let _ = unsafe { InitializeProcThreadAttributeList(None, 2, None, &mut size) };
        let mut attrs = vec![0u8; size];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(attrs.as_mut_ptr() as *mut c_void);
        unsafe {
            InitializeProcThreadAttributeList(Some(list), 2, None, &mut size)?;
        }
        let created = (|| -> windows::core::Result<PROCESS_INFORMATION> {
            unsafe {
                UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    Some(inherit.as_ptr() as *const c_void),
                    std::mem::size_of_val(&inherit),
                    None,
                    None,
                )?;
                UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                    Some(jobs.as_ptr() as *const c_void),
                    std::mem::size_of_val(&jobs),
                    None,
                    None,
                )?;
            }
            let si = STARTUPINFOEXW {
                StartupInfo: STARTUPINFOW {
                    cb: std::mem::size_of::<STARTUPINFOEXW>() as u32,
                    dwFlags: STARTF_USESTDHANDLES,
                    hStdInput: in_r.0,
                    hStdOutput: out_w.0,
                    hStdError: err_w.0,
                    ..Default::default()
                },
                lpAttributeList: list,
            };
            let app = wide(spec.program.as_os_str());
            let mut cmd: Vec<u16> = command_line(&spec.program.to_string_lossy(), spec.args).encode_utf16().chain(Some(0)).collect();
            let dir = wide(spec.dir.as_os_str());
            let mut pi = PROCESS_INFORMATION::default();
            unsafe {
                CreateProcessW(
                    PCWSTR(app.as_ptr()),
                    Some(PWSTR(cmd.as_mut_ptr())),
                    None,
                    None,
                    true,
                    EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW,
                    None,
                    PCWSTR(dir.as_ptr()),
                    &si.StartupInfo,
                    &mut pi,
                )?;
            }
            Ok(pi)
        })();
        unsafe { DeleteProcThreadAttributeList(list) };
        let pi = created?;
        drop(Owned(pi.hThread));
        // The child's ends now live in the child; closing ours lets stdout/stderr reach EOF.
        drop((in_r, out_w, err_w));
        drop(creating);
        let (stdout, stderr) = unsafe { (File::from_raw_handle(out_r.release().0), File::from_raw_handle(err_r.release().0)) };
        let mut child =
            WinChild { pid: pi.dwProcessId, process: Owned(pi.hProcess), job, stdin: Some(in_w), written, exit_wait: HANDLE::default(), exit_ctx: std::ptr::null_mut() };
        let ctx = Box::into_raw(Box::new(ExitCtx { key, sink: sink.clone() }));
        child.exit_ctx = ctx;
        unsafe { RegisterWaitForSingleObject(&mut child.exit_wait, child.process.0, Some(on_exit), Some(ctx as *const c_void), INFINITE, WT_EXECUTEONLYONCE)? };
        spawn_readers(key, stdout, stderr, spec.budget, sink, log)?;
        Ok(child)
    }
}

impl Child for WinChild {
    fn pid(&self) -> Option<u32> {
        Some(self.pid)
    }

    fn send(&mut self, line: &str) -> std::io::Result<()> {
        let h = self.stdin.as_ref().ok_or(ErrorKind::BrokenPipe)?.0;
        let buf = [line.as_bytes(), b"\n"].concat();
        match unsafe { wait_io(h, self.written.0, WRITE_TIMEOUT_MS, |ov| WriteFile(h, Some(&buf), None, Some(ov))) } {
            Ok(n) if n as usize == buf.len() => Ok(()),
            Ok(_) => Err(ErrorKind::WriteZero.into()),
            Err(e) if e.code() == WIN32_ERROR(WAIT_TIMEOUT.0).to_hresult() => Err(ErrorKind::TimedOut.into()),
            Err(e) => Err(e.into()),
        }
    }

    fn close_stdin(&mut self) {
        self.stdin = None;
    }

    fn kill(&mut self, wait_ms: u32) -> Option<i64> {
        self.stdin = None;
        unsafe {
            if WaitForSingleObject(self.process.0, wait_ms) == WAIT_OBJECT_0 {
                let mut code = 0u32;
                return GetExitCodeProcess(self.process.0, &mut code).ok().map(|_| i64::from(code));
            }
            // Asynchronous: the tree dies on its own, and closing the Job handle (KILL_ON_JOB_CLOSE)
            // would finish it anyway. Nothing to wait for on the UI thread.
            let _ = TerminateJobObject(self.job.handle(), 1);
        }
        None
    }
}

impl Drop for WinChild {
    fn drop(&mut self) {
        unsafe {
            if !self.exit_wait.is_invalid() {
                // INVALID_HANDLE_VALUE: return only once no callback runs, so the context can go.
                let _ = UnregisterWaitEx(self.exit_wait, Some(INVALID_HANDLE_VALUE));
            }
            if !self.exit_ctx.is_null() {
                drop(Box::from_raw(self.exit_ctx));
            }
        }
    }
}
