//! Stand-in backend off Windows: plain `std::process` children with piped stdio and no Job
//! limits, so the host's protocol and supervision logic run against real processes in tests.
//! stdin is non-blocking with a bounded wait, like the Windows backend's overlapped pipe.

use super::log::SharedLog;
use super::{Backend, Child, Key, Sink, SpawnSpec, WRITE_TIMEOUT_MS, spawn_readers};
use std::io::{ErrorKind, Write};
use std::os::fd::AsRawFd;
use std::process::{ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

/// `delay` stands in for an antivirus holding a new exe inside the spawn (tests).
#[derive(Default)]
pub struct StdBackend {
    pub delay: Duration,
}

pub struct StdChild {
    child: std::process::Child,
    stdin: Option<ChildStdin>,
}

impl Backend for StdBackend {
    type Child = StdChild;

    fn spawn(&self, key: Key, spec: &SpawnSpec, sink: &Sink, log: &SharedLog) -> std::io::Result<StdChild> {
        std::thread::sleep(self.delay);
        let mut child = Command::new(spec.program).args(spec.args).current_dir(spec.dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let (out, err, stdin) = (child.stdout.take(), child.stderr.take(), child.stdin.take());
        let mut c = StdChild { child, stdin: None };
        match (out, err, stdin) {
            (Some(out), Some(err), Some(w)) => {
                set_nonblocking(&w)?;
                c.stdin = Some(w);
                spawn_readers(key, out, err, spec.budget, sink, log)?
            }
            _ => {
                c.kill(0);
                return Err(std::io::Error::other("stdio not piped"));
            }
        }
        Ok(c)
    }
}

fn set_nonblocking(w: &ChildStdin) -> std::io::Result<()> {
    // SAFETY: plain fcntl flag calls on a descriptor this process owns.
    let ok = unsafe {
        let flags = libc::fcntl(w.as_raw_fd(), libc::F_GETFL);
        flags >= 0 && libc::fcntl(w.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) >= 0
    };
    if ok { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

impl Child for StdChild {
    fn pid(&self) -> Option<u32> {
        Some(self.child.id())
    }

    fn send(&mut self, line: &str) -> std::io::Result<()> {
        let w = self.stdin.as_mut().ok_or(ErrorKind::BrokenPipe)?;
        let buf = [line.as_bytes(), b"\n"].concat();
        let deadline = Instant::now() + Duration::from_millis(WRITE_TIMEOUT_MS.into());
        let mut rest = &buf[..];
        while !rest.is_empty() {
            match w.write(rest) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(n) => rest = &rest[n..],
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(ErrorKind::TimedOut.into());
                    }
                    let mut fd = libc::pollfd { fd: w.as_raw_fd(), events: libc::POLLOUT, revents: 0 };
                    // SAFETY: one valid pollfd; a failed or interrupted poll only loops again.
                    unsafe { libc::poll(&mut fd, 1, left.as_millis().max(1) as i32) };
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn close_stdin(&mut self) {
        self.stdin = None;
    }

    fn kill(&mut self, wait_ms: u32) -> Option<i64> {
        self.stdin = None;
        let deadline = Instant::now() + Duration::from_millis(wait_ms.into());
        loop {
            if let Ok(Some(s)) = self.child.try_wait() {
                return s.code().map(i64::from);
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = self.child.kill();
        // SIGKILL ends it at once: reaping here doesn't block, and leaves no zombie.
        let _ = self.child.wait();
        None
    }
}

impl Drop for StdChild {
    fn drop(&mut self) {
        self.kill(0);
    }
}
