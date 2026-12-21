//! Built-in plugins' transport: each one runs on its own thread of the island and speaks the same
//! protocol through an in-process [`shima_plugin::Link`] instead of pipes. What it writes goes
//! through the same [`Gate`] (framing, line cap, input budget, flooding) as a process's stdout;
//! what the host writes is framed and capped like stdin, with the same write timeout. A panic is
//! caught on its thread and ends the "process" like a crash (EOF, exit code 101), so supervision,
//! backoff and Failed apply unchanged. No Job: a built-in shares the island's memory and CPU, and
//! a hung one can only be abandoned: its output is cut where it is written (it no longer wakes
//! the UI thread), its [`shima_plugin::Stop`] is set so its own threads end, and the host counts
//! its threads still running (see [`BuiltinChild::left_running`]).

use super::log::{self, SharedLog};
use super::{Child, Gate, Key, Sink, WRITE_TIMEOUT_MS};
use shima_core::protocol::{Incoming, LineBuf};
use shima_plugin::{Feed, Link};
use std::io::{self, ErrorKind, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A built-in plugin's body: serve the protocol over `link` until EOF (see `shima_plugin::serve`).
pub type Run = fn(Link) -> i32;

/// What a built-in panicking exits with (the code Rust uses for a panicking `main`).
const PANIC_EXIT: i32 = 101;

/// The built-in's output: frames its lines and passes them through the gate; EOF when dropped
/// (the plugin returned or unwound).
struct Out {
    gate: Gate,
    framing: LineBuf,
    open: bool,
    /// Set by [`BuiltinChild::kill`]: a thread that outlived it must not wake the UI thread with
    /// output that is dropped there anyway.
    abandoned: Arc<AtomicBool>,
}

impl Write for Out {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if !self.open || self.abandoned.load(Ordering::Acquire) {
            return Err(ErrorKind::BrokenPipe.into());
        }
        let mut frames = Vec::new();
        self.framing.push(b, &mut frames);
        for f in frames {
            // Over budget the gate sleeps here: the built-in blocks like a full stdout pipe.
            if !self.gate.pass(Incoming::Frame(f)) {
                self.open = false;
                return Err(ErrorKind::BrokenPipe.into());
            }
        }
        Ok(b.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Out {
    fn drop(&mut self) {
        if self.open && !self.abandoned.load(Ordering::Acquire) {
            self.gate.pass(Incoming::Eof);
        }
    }
}

pub struct BuiltinChild {
    feed: Feed,
    thread: Option<JoinHandle<i32>>,
    abandoned: Arc<AtomicBool>,
}

/// Start built-in `id` on its own thread.
pub fn spawn(key: Key, id: &str, run: Run, budget: super::Budget, sink: &Sink, log: &SharedLog) -> io::Result<BuiltinChild> {
    let abandoned = Arc::new(AtomicBool::new(false));
    let out = Out { gate: Gate::new(key, sink, budget), framing: LineBuf::default(), open: true, abandoned: abandoned.clone() };
    let (feed, link) = shima_plugin::link(Box::new(out));
    let log = log.clone();
    let thread = std::thread::Builder::new().name(format!("builtin-{id}")).spawn(move || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(link))).unwrap_or_else(|p| {
            let why = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
            log::write(&log, "host", &format!("panicked: {why}"));
            PANIC_EXIT
        })
    })?;
    Ok(BuiltinChild { feed, thread: Some(thread), abandoned })
}

impl BuiltinChild {
    /// The thread, after a [`Child::kill`] it outlived: still running, it can't be killed.
    pub fn left_running(&mut self) -> Option<JoinHandle<i32>> {
        self.thread.take_if(|t| !t.is_finished())
    }
}

impl Child for BuiltinChild {
    /// None: a built-in runs in the island's process, so nothing may act on a pid for it.
    fn pid(&self) -> Option<u32> {
        None
    }

    fn send(&mut self, line: &str) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_millis(WRITE_TIMEOUT_MS.into());
        loop {
            match self.feed.send(line.as_bytes()) {
                Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(1)),
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Err(ErrorKind::TimedOut.into()),
                r => return r,
            }
        }
    }

    fn close_stdin(&mut self) {
        self.feed.close();
    }

    /// Ends the run for good: its output is cut and its [`shima_plugin::Stop`] set at once (its
    /// own threads end even if its loop is stuck), then EOF; a thread still running after
    /// `wait_ms` is abandoned.
    fn kill(&mut self, wait_ms: u32) -> Option<i64> {
        self.abandoned.store(true, Ordering::Release);
        self.feed.stop();
        self.feed.close();
        let deadline = Instant::now() + Duration::from_millis(wait_ms.into());
        while self.thread.as_ref().is_some_and(|t| !t.is_finished()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        self.thread.take_if(|t| t.is_finished()).and_then(|t| t.join().ok()).map(i64::from)
    }
}

impl Drop for BuiltinChild {
    fn drop(&mut self) {
        self.feed.stop();
        self.feed.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shima_plugin::{Host, InitializeParams, Plugin};
    use std::sync::atomic::AtomicUsize;

    static RELEASE: AtomicBool = AtomicBool::new(false);
    static OWN_THREAD_ENDED: AtomicBool = AtomicBool::new(false);

    /// Hangs in `tick` writing log lines under the budget, with a thread of its own on the Stop.
    struct Chatty;
    impl Plugin for Chatty {
        fn start(&mut self, host: &mut Host, _: &InitializeParams) -> Option<Duration> {
            let stop = host.stop();
            std::thread::spawn(move || {
                while !stop.wait(Duration::from_millis(5)) {}
                OWN_THREAD_ENDED.store(true, Ordering::Release);
            });
            Some(Duration::ZERO)
        }
        fn tick(&mut self, host: &mut Host) -> Option<Duration> {
            while !RELEASE.load(Ordering::Acquire) {
                host.log("info", "still here");
                std::thread::sleep(Duration::from_millis(20));
            }
            None
        }
    }

    fn chatty(link: Link) -> i32 {
        shima_plugin::serve("chatty", "0.1.0", Chatty, link)
    }

    #[test]
    fn a_killed_built_in_left_running_wakes_nothing_and_its_own_threads_stop() {
        let events = Arc::new(AtomicUsize::new(0));
        let n = events.clone();
        let sink: Sink = Arc::new(move |_| {
            n.fetch_add(1, Ordering::AcqRel);
        });
        let log = log::RotatingLog::open(&std::env::temp_dir().join(format!("shima-inproc-{}", std::process::id())), "chatty");
        let mut c = spawn(Key { slot: 0, run: 1 }, "chatty", chatty, super::super::Budget::default(), &sink, &log).unwrap();
        c.send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"host":{"name":"t","version":"0"},"plugin":{"id":"chatty"},"capabilities":{},"locale":"es-PE","theme":"dark"}}"#).unwrap();
        c.send(r#"{"jsonrpc":"2.0","method":"initialized"}"#).unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while events.load(Ordering::Acquire) < 5 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(c.kill(20), None, "hung in tick: abandoned, not joined");
        assert!(c.left_running().is_some());
        std::thread::sleep(Duration::from_millis(50));
        let after_kill = events.load(Ordering::Acquire);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(events.load(Ordering::Acquire), after_kill, "its log lines no longer reach the UI thread");
        while !OWN_THREAD_ENDED.load(Ordering::Acquire) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(OWN_THREAD_ENDED.load(Ordering::Acquire), "the Stop reached the built-in's own thread");
        RELEASE.store(true, Ordering::Release);
    }
}
