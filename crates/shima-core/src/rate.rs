//! Per-plugin rate limits: `ui/update` 4/s with a burst of 8 (excess coalesced, last wins),
//! `alert/raise` 10 per minute and `secrets/set` 10 per minute.
//!
//! Feed [`UpdateLimiter`] a monotonic clock (GetTickCount64 / `Instant`). The buckets still rebase
//! when the clock steps back (the alert queue feeds them Unix ms), instead of freezing until the
//! clock catches up again.

/// Token bucket on a millisecond clock.
#[derive(Clone, Debug, PartialEq)]
pub struct TokenBucket {
    cap: f64,
    per_ms: f64,
    tokens: f64,
    last_ms: i64,
}

impl TokenBucket {
    pub fn new(per_second: f64, burst: u32, now_ms: i64) -> Self {
        Self { cap: burst as f64, per_ms: per_second / 1000.0, tokens: burst as f64, last_ms: now_ms }
    }

    fn refill(&mut self, now_ms: i64) {
        if now_ms >= self.last_ms {
            self.tokens = (self.tokens + (now_ms - self.last_ms) as f64 * self.per_ms).min(self.cap);
        }
        self.last_ms = now_ms;
    }

    pub fn try_take(&mut self, now_ms: i64) -> bool {
        self.refill(now_ms);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// When the next token is available.
    pub fn next_token_at(&mut self, now_ms: i64) -> i64 {
        self.refill(now_ms);
        if self.tokens >= 1.0 { now_ms } else { now_ms + ((1.0 - self.tokens) / self.per_ms).ceil() as i64 }
    }
}

pub const UPDATES_PER_SECOND: f64 = 4.0;
pub const UPDATE_BURST: u32 = 8;
pub const ALERTS_PER_MINUTE: u32 = 10;
/// Each `secrets/set` costs a DPAPI call, a file write and a rename on the island's UI thread.
pub const SECRET_WRITES_PER_MINUTE: u32 = 10;

pub fn alert_bucket(now_ms: i64) -> TokenBucket {
    TokenBucket::new(ALERTS_PER_MINUTE as f64 / 60.0, ALERTS_PER_MINUTE, now_ms)
}

pub fn secret_write_bucket(now_ms: i64) -> TokenBucket {
    TokenBucket::new(SECRET_WRITES_PER_MINUTE as f64 / 60.0, SECRET_WRITES_PER_MINUTE, now_ms)
}

/// Coalescing limiter for snapshots: over the limit only the newest one waits.
#[derive(Clone, Debug)]
pub struct UpdateLimiter<T> {
    bucket: TokenBucket,
    pending: Option<T>,
    pub coalesced: u64,
}

impl<T> UpdateLimiter<T> {
    pub fn new(now_ms: i64) -> Self {
        Self { bucket: TokenBucket::new(UPDATES_PER_SECOND, UPDATE_BURST, now_ms), pending: None, coalesced: 0 }
    }

    /// `Some(item)` = apply now; `None` = held (replacing any older held item).
    pub fn offer(&mut self, item: T, now_ms: i64) -> Option<T> {
        if self.pending.is_none() && self.bucket.try_take(now_ms) {
            return Some(item);
        }
        if self.pending.replace(item).is_some() {
            self.coalesced += 1;
        }
        None
    }

    /// The held item once a token is available (call when [`Self::due_at`] passes).
    pub fn take_due(&mut self, now_ms: i64) -> Option<T> {
        if self.pending.is_some() && self.bucket.try_take(now_ms) { self.pending.take() } else { None }
    }

    /// When to call [`Self::take_due`] (one-shot timer), if something is held.
    pub fn due_at(&mut self, now_ms: i64) -> Option<i64> {
        self.pending.is_some().then(|| self.bucket.next_token_at(now_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burst_then_four_per_second_last_wins() {
        let mut l = UpdateLimiter::new(0);
        for i in 0..UPDATE_BURST {
            assert_eq!(l.offer(i, 0), Some(i));
        }
        assert_eq!(l.offer(100, 0), None);
        assert_eq!(l.offer(101, 10), None);
        assert_eq!(l.coalesced, 1);
        assert!(l.due_at(10).is_some_and(|t| (250..=251).contains(&t)));
        assert_eq!(l.take_due(100), None);
        assert_eq!(l.take_due(260), Some(101));
        assert_eq!(l.due_at(260), None);
    }

    #[test]
    fn alerts_are_capped_per_minute() {
        let mut b = alert_bucket(0);
        assert_eq!((0..20).filter(|_| b.try_take(0)).count(), ALERTS_PER_MINUTE as usize);
        assert!(!b.try_take(5_000));
        assert!(b.try_take(6_100));
    }

    #[test]
    fn a_clock_step_back_rebases_instead_of_freezing() {
        const T: i64 = 10 * 3_600_000;
        let mut l = UpdateLimiter::new(T);
        for i in 0..=UPDATE_BURST {
            l.offer(i, T);
        }
        let back = T - 3_600_000;
        assert!(l.due_at(back).is_some_and(|t| (back + 250..=back + 251).contains(&t)));
        assert_eq!(l.take_due(back + 260), Some(UPDATE_BURST));
    }
}
