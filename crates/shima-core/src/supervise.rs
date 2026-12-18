//! Restart policy of a plugin process: exponential backoff 1 s -> 60 s that grows with every
//! crash until a run lasts 10 min, and Failed after 5 crashes within 180 s (the VS Code rule the
//! LSP spec cites).

use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub backoff_min_ms: i64,
    pub backoff_max_ms: i64,
    pub max_crashes: usize,
    pub window_ms: i64,
    pub stable_ms: i64,
}

impl Default for Policy {
    fn default() -> Self {
        Self { backoff_min_ms: 1_000, backoff_max_ms: 60_000, max_crashes: 5, window_ms: 180_000, stable_ms: 600_000 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    RestartAt(i64),
    Failed,
}

#[derive(Clone, Debug, Default)]
pub struct Supervisor {
    pub policy: Policy,
    crashes: VecDeque<i64>,
    /// Crashes since the last stable run; drives the backoff.
    consecutive: u32,
    started_ms: i64,
    /// Restarts since the plugin was loaded (for the control pipe).
    pub restarts: u32,
    pub last_backoff_ms: i64,
}

impl Supervisor {
    pub fn new(policy: Policy) -> Self {
        Self { policy, ..Default::default() }
    }

    pub fn started(&mut self, now: i64) {
        self.started_ms = now;
    }

    /// The process died, hung or failed its handshake.
    pub fn crashed(&mut self, now: i64) -> Next {
        if now - self.started_ms >= self.policy.stable_ms {
            self.consecutive = 0;
        }
        self.crashes.push_back(now);
        while self.crashes.front().is_some_and(|&t| now - t >= self.policy.window_ms) {
            self.crashes.pop_front();
        }
        if self.crashes.len() >= self.policy.max_crashes {
            return Next::Failed;
        }
        self.last_backoff_ms = (self.policy.backoff_min_ms << self.consecutive.min(16)).min(self.policy.backoff_max_ms);
        self.consecutive += 1;
        self.restarts += 1;
        Next::RestartAt(now + self.last_backoff_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each run lasts `run_ms`, then crashes.
    fn crash_loop(s: &mut Supervisor, mut now: i64, n: usize, run_ms: i64) -> (Vec<i64>, Next) {
        let mut waits = Vec::new();
        for _ in 0..n {
            s.started(now);
            match s.crashed(now + run_ms) {
                Next::RestartAt(t) => {
                    waits.push(t - now - run_ms);
                    now = t;
                }
                f => return (waits, f),
            }
        }
        (waits, Next::RestartAt(now))
    }

    #[test]
    fn backoff_doubles_then_five_crashes_in_the_window_fail() {
        let mut s = Supervisor::new(Policy::default());
        assert_eq!(crash_loop(&mut s, 0, 5, 100), (vec![1_000, 2_000, 4_000, 8_000], Next::Failed));
        assert_eq!(s.restarts, 4);
    }

    #[test]
    fn spread_out_crashes_keep_growing_the_backoff_until_a_stable_run() {
        let mut s = Supervisor::new(Policy::default());
        let (waits, next) = crash_loop(&mut s, 0, 8, 200_000);
        assert_eq!(waits[..3], [1_000, 2_000, 4_000]);
        assert_eq!(waits.last(), Some(&60_000));
        let Next::RestartAt(t) = next else { panic!("never Failed: one crash per window") };
        s.started(t);
        assert_eq!(s.crashed(t + 600_000), Next::RestartAt(t + 601_000));
    }
}
