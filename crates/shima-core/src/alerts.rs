//! Live alert queue of the host: dedupe by key, severity rules, ttl/sticky, cooldown after a
//! dismiss, per-key mutes, global quiet hours and the order of the single banner.
//!
//! `now_ms` is Unix ms (wall clock): plugin `since`, mutes and quiet hours are wall time. When the
//! clock steps back, the queue's own timers (banner ttl, cooldowns, order) move back with it, so a
//! jump never holds a banner or a cooldown for its size.

use crate::rate::{TokenBucket, alert_bucket};
use crate::time::parse_iso;
use crate::view::{AlertSpec, Severity};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const MAX_LIVE_PER_PLUGIN: usize = 20;
pub const MAX_LIVE: usize = 50;
/// Minimum time a non-sticky alert stays on the banner.
pub const MIN_BANNER_MS: i64 = 6_000;

/// Global quiet hours, local minutes since midnight; may wrap past midnight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuietHours {
    pub start_min: u16,
    pub end_min: u16,
}

impl QuietHours {
    pub fn contains(&self, local_min: u16) -> bool {
        if self.start_min <= self.end_min { (self.start_min..self.end_min).contains(&local_min) } else { local_min >= self.start_min || local_min < self.end_min }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueConfig {
    pub quiet: Option<QuietHours>,
    pub crit_bypasses_quiet: bool,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self { quiet: None, crit_bypasses_quiet: true }
    }
}

/// Windows' notification state (`SHQueryUserNotificationState`), reduced to what matters here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    Free,
    /// Focus / quiet time: only critical alerts may pop.
    QuietTime,
    /// Presentation, full-screen D3D app or busy: nothing pops, only the counter grows.
    Busy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuteFor {
    OneHour,
    EightHours,
    Forever,
}

/// Entry of the `muted` list kept in each plugin's settings: exact key or `prefix*`, until a Unix
/// ms instant or (`null`) for ever.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MuteRule {
    pub pattern: String,
    #[serde(rename = "until")]
    pub until_ms: Option<i64>,
}

impl MuteRule {
    pub fn new(pattern: &str, for_: MuteFor, now_ms: i64) -> Self {
        let until_ms = match for_ {
            MuteFor::OneHour => Some(now_ms + 3_600_000),
            MuteFor::EightHours => Some(now_ms + 8 * 3_600_000),
            MuteFor::Forever => None,
        };
        Self { pattern: pattern.to_owned(), until_ms }
    }

    pub fn matches(&self, key: &str, now_ms: i64) -> bool {
        if self.until_ms.is_some_and(|u| now_ms >= u) {
            return false;
        }
        match self.pattern.strip_suffix('*') {
            Some(prefix) => key.starts_with(prefix),
            None => key == self.pattern,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Waiting for the banner.
    Pending,
    Showing {
        until: Option<i64>,
    },
    /// Live but off the banner (info, ttl elapsed, or raised during its cooldown).
    Listed,
    /// The user put it off: back in line for the banner at `until`.
    Snoozed {
        until: i64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Live {
    pub plugin: String,
    pub spec: AlertSpec,
    /// Plugin order from settings (lower = more important).
    pub rank: u32,
    pub since_ms: i64,
    seq: u64,
    state: State,
}

impl Live {
    fn sort_key(&self) -> (std::cmp::Reverse<Severity>, u32, i64, u64) {
        (std::cmp::Reverse(self.spec.severity), self.rank, self.since_ms, self.seq)
    }

    fn sticky(&self) -> bool {
        self.spec.sticky.unwrap_or(self.spec.severity == Severity::Crit)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Raise {
    Queued,
    /// Same key updated in place (banner state kept).
    Updated,
    /// Same key with a higher severity: pops the banner again.
    Repopped,
    /// Raised while the key cools down after a dismiss: listed, no banner.
    Cooling,
    Muted,
    RateLimited,
}

#[derive(Debug, Default)]
pub struct AlertQueue {
    pub config: QueueConfig,
    live: Vec<Live>,
    /// full key -> (cooldown end, severity that was dismissed).
    cooldowns: HashMap<String, (i64, Severity)>,
    limits: HashMap<String, TokenBucket>,
    seq: u64,
    last_now: i64,
}

/// Plugin ids and alert keys never contain '/' (validated), so this is unambiguous.
fn full_key(plugin: &str, key: &str) -> String {
    format!("{plugin}/{key}")
}

impl AlertQueue {
    pub fn new(config: QueueConfig) -> Self {
        Self { config, ..Default::default() }
    }

    /// Move the queue's timers back with a backwards clock step.
    fn observe(&mut self, now_ms: i64) {
        let d = now_ms - self.last_now;
        if d < 0 {
            for l in &mut self.live {
                l.since_ms += d;
                if let State::Showing { until: Some(u) } | State::Snoozed { until: u } = &mut l.state {
                    *u += d;
                }
            }
            self.cooldowns.values_mut().for_each(|(until, _)| *until += d);
        }
        self.last_now = now_ms;
    }

    pub fn raise(&mut self, plugin: &str, rank: u32, spec: AlertSpec, mutes: &[MuteRule], now_ms: i64) -> Raise {
        self.observe(now_ms);
        if mutes.iter().any(|m| m.matches(&spec.key, now_ms)) {
            return Raise::Muted;
        }
        let existing = self.live.iter().position(|l| l.plugin == plugin && l.spec.key == spec.key);
        // An escalation of a live key bypasses the rate bucket, as it bypasses the cooldown.
        let escalates = existing.is_some_and(|i| spec.severity > self.live[i].spec.severity);
        if !escalates && !self.limits.entry(plugin.to_owned()).or_insert_with(|| alert_bucket(now_ms)).try_take(now_ms) {
            return Raise::RateLimited;
        }
        if let Some(i) = existing {
            let l = &mut self.live[i];
            l.spec = spec;
            l.rank = rank;
            if escalates {
                l.state = State::Pending;
                return Raise::Repopped;
            }
            return Raise::Updated;
        }
        let key = full_key(plugin, &spec.key);
        let cooling = self.cooldowns.get(&key).is_some_and(|&(until, sev)| now_ms < until && spec.severity <= sev);
        self.cooldowns.retain(|_, (until, _)| now_ms < *until);
        let state = if cooling || spec.severity == Severity::Info { State::Listed } else { State::Pending };
        // A `since` in the future would sort first forever.
        let since_ms = spec.since.as_deref().and_then(parse_iso).map_or(now_ms, |t| t.min(now_ms));
        self.seq += 1;
        self.live.push(Live { plugin: plugin.to_owned(), spec, rank, since_ms, seq: self.seq, state });
        self.evict(plugin);
        if cooling { Raise::Cooling } else { Raise::Queued }
    }

    /// Over a cap, the least important (lowest severity, then first raised) alert goes first.
    fn evict(&mut self, plugin: &str) {
        let victim = |live: &[Live], only: Option<&str>| {
            live.iter().enumerate().filter(|(_, l)| only.is_none_or(|p| l.plugin == p)).min_by_key(|(_, l)| (l.spec.severity, l.seq)).map(|(i, _)| i)
        };
        while self.live.iter().filter(|l| l.plugin == plugin).count() > MAX_LIVE_PER_PLUGIN {
            let i = victim(&self.live, Some(plugin)).expect("plugin has alerts");
            self.live.remove(i);
        }
        while self.live.len() > MAX_LIVE {
            let i = victim(&self.live, None).expect("queue not empty");
            self.live.remove(i);
        }
    }

    /// The user reordered the plugins: every live alert takes its plugin's new rank.
    pub fn rerank(&mut self, rank: impl Fn(&str) -> u32) {
        for l in &mut self.live {
            l.rank = rank(&l.plugin);
        }
    }

    /// `alert/clear` from the plugin: gone, no cooldown.
    pub fn clear(&mut self, plugin: &str, key: &str) -> bool {
        let n = self.live.len();
        self.live.retain(|l| !(l.plugin == plugin && l.spec.key == key));
        n != self.live.len()
    }

    /// Every alert of `plugin` (it stopped: what it raised is stale).
    pub fn clear_plugin(&mut self, plugin: &str) -> bool {
        let n = self.live.len();
        self.live.retain(|l| l.plugin != plugin);
        n != self.live.len()
    }

    /// The user put the banner off: the alert leaves it and waits for it again at `until_ms`.
    pub fn snooze(&mut self, plugin: &str, key: &str, until_ms: i64) {
        if let Some(l) = self.live.iter_mut().find(|l| l.plugin == plugin && l.spec.key == key) {
            l.state = State::Snoozed { until: until_ms };
        }
    }

    /// The user dismissed it: gone, and the key stays quiet for `cooldown_s`.
    pub fn dismiss(&mut self, plugin: &str, key: &str, now_ms: i64) {
        self.observe(now_ms);
        if let Some(i) = self.live.iter().position(|l| l.plugin == plugin && l.spec.key == key) {
            let l = self.live.remove(i);
            if let Some(cd) = l.spec.cooldown_s.filter(|&c| c > 0) {
                self.cooldowns.insert(full_key(plugin, key), (now_ms + cd as i64 * 1000, l.spec.severity));
            }
        }
    }

    /// The user muted `rule` (e.g. from a banner): matching live alerts go now; the rule, kept in
    /// the plugin's settings, makes [`Self::raise`] drop new ones.
    pub fn mute(&mut self, plugin: &str, rule: &MuteRule, now_ms: i64) {
        self.live.retain(|l| !(l.plugin == plugin && rule.matches(&l.spec.key, now_ms)));
    }

    /// The pointer rests on the banner showing `plugin`/`key` (`on`) or left it: its time stops
    /// while the user reads or reaches for a control, and once released it stays at least half
    /// the minimum, so it never leaves under a pointer on its way to a button.
    pub fn hold(&mut self, plugin: &str, key: &str, on: bool, now_ms: i64) {
        if let Some(l) = self.live.iter_mut().find(|l| l.plugin == plugin && l.spec.key == key)
            && !l.sticky()
            && let State::Showing { until } = &mut l.state
        {
            *until = if on { None } else { Some(now_ms + MIN_BANNER_MS / 2) };
        }
    }

    /// With `crit_bypasses_quiet = false`, crit also waits out Windows' Focus / quiet time
    /// ([`Presence::QuietTime`]), not only the configured quiet hours: intentional.
    fn may_pop(&self, sev: Severity, local_min: u16, presence: Presence) -> bool {
        let quiet = presence == Presence::QuietTime || self.config.quiet.is_some_and(|q| q.contains(local_min));
        match presence {
            Presence::Busy => false,
            _ if quiet => sev == Severity::Crit && self.config.crit_bypasses_quiet,
            _ => true,
        }
    }

    fn eligible(&self, l: &Live, local_min: u16, presence: Presence) -> bool {
        matches!(l.state, State::Pending | State::Showing { .. }) && self.may_pop(l.spec.severity, local_min, presence)
    }

    /// Advance timers and pick the banner: the most important eligible alert, plus how many
    /// others wait for it (`+N`).
    pub fn banner(&mut self, now_ms: i64, local_min: u16, presence: Presence) -> Option<(&Live, usize)> {
        self.observe(now_ms);
        for l in &mut self.live {
            match l.state {
                State::Showing { until: Some(u) } if now_ms >= u => l.state = State::Listed,
                State::Snoozed { until } if now_ms >= until => l.state = State::Pending,
                _ => {}
            }
        }
        let mut order: Vec<usize> = (0..self.live.len()).filter(|&i| self.eligible(&self.live[i], local_min, presence)).collect();
        order.sort_by_key(|&i| self.live[i].sort_key());
        let &top = order.first()?;
        for &i in &order[1..] {
            if matches!(self.live[i].state, State::Showing { .. }) {
                self.live[i].state = State::Pending; // pre-empted: shown again later from the start
            }
        }
        let l = &mut self.live[top];
        if l.state == State::Pending {
            let ttl = (l.spec.ttl_s.unwrap_or(0) as i64 * 1000).max(MIN_BANNER_MS);
            l.state = State::Showing { until: if l.sticky() { None } else { Some(now_ms + ttl) } };
        }
        Some((&self.live[top], order.len() - 1))
    }

    /// Earliest instant the banner can change on its own (one-shot timer; `None` = never): the end
    /// of a non-sticky banner, or the end of quiet hours while an alert waits for it. Presence
    /// changes (Focus, full screen) arrive as Windows notifications, not as deadlines.
    pub fn next_deadline(&mut self, now_ms: i64, local_min: u16) -> Option<i64> {
        self.observe(now_ms);
        let showing = self
            .live
            .iter()
            .filter_map(|l| match l.state {
                State::Showing { until } => until,
                State::Snoozed { until } => Some(until),
                _ => None,
            })
            .min();
        let waiting = self.live.iter().any(|l| l.state == State::Pending);
        let quiet_end = self
            .config
            .quiet
            .filter(|q| waiting && q.contains(local_min))
            .map(|q| now_ms - now_ms.rem_euclid(60_000) + (q.end_min as i64 - local_min as i64).rem_euclid(24 * 60) * 60_000);
        showing.into_iter().chain(quiet_end).min()
    }

    /// Live alerts.
    pub fn live(&self) -> &[Live] {
        &self.live
    }

    /// Live alerts off the banner for good (info, or past their time on it): the pill's badge.
    pub fn listed(&self) -> usize {
        self.live.iter().filter(|l| l.state == State::Listed).count()
    }

    /// A critical alert waits for the banner (held back while the island hides over full screen):
    /// the tray icon marks it.
    pub fn waiting_crit(&self) -> bool {
        self.live.iter().any(|l| l.spec.severity == Severity::Crit && matches!(l.state, State::Pending | State::Showing { .. }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rate::ALERTS_PER_MINUTE;
    use serde_json::json;

    const NOON: u16 = 12 * 60;

    fn spec(key: &str, sev: &str) -> AlertSpec {
        serde_json::from_value(json!({"key": key, "severity": sev, "title": key, "cooldown_s": 600})).unwrap()
    }

    fn banner_key(q: &mut AlertQueue, now: i64, presence: Presence) -> Option<(String, usize)> {
        q.banner(now, NOON, presence).map(|(l, n)| (l.spec.key.clone(), n))
    }

    #[test]
    fn a_held_banner_waits_for_the_pointer_and_then_stays_half_the_minimum() {
        let mut q = AlertQueue::default();
        q.raise("p", 0, spec("w", "warn"), &[], 0);
        assert!(banner_key(&mut q, 0, Presence::Free).is_some());
        q.hold("p", "w", true, 1_000);
        assert_eq!(q.next_deadline(60_000, NOON), None);
        assert!(banner_key(&mut q, 60_000, Presence::Free).is_some(), "no time runs out while hovered");
        q.hold("p", "w", false, 60_000);
        assert_eq!(q.next_deadline(60_000, NOON), Some(60_000 + MIN_BANNER_MS / 2));
    }

    #[test]
    fn same_key_updates_in_place_and_repops_only_when_severity_rises() {
        let mut q = AlertQueue::default();
        assert_eq!(q.raise("p", 0, spec("disk", "warn"), &[], 0), Raise::Queued);
        assert_eq!(banner_key(&mut q, 0, Presence::Free), Some(("disk".into(), 0)));
        assert_eq!(banner_key(&mut q, 7_000, Presence::Free), None, "warn leaves the banner after its ttl");
        assert_eq!(q.raise("p", 0, spec("disk", "warn"), &[], 8_000), Raise::Updated);
        assert_eq!(banner_key(&mut q, 8_000, Presence::Free), None);
        assert_eq!(q.raise("p", 0, spec("disk", "crit"), &[], 9_000), Raise::Repopped);
        assert_eq!(banner_key(&mut q, 9_000, Presence::Free), Some(("disk".into(), 0)));
        assert_eq!(q.live().len(), 1);
    }

    #[test]
    fn info_never_pops_and_crit_is_sticky() {
        let mut q = AlertQueue::default();
        q.raise("p", 0, spec("note", "info"), &[], 0);
        assert_eq!(banner_key(&mut q, 0, Presence::Free), None);
        q.raise("p", 0, spec("oom", "crit"), &[], 0);
        assert_eq!(banner_key(&mut q, 3_600_000, Presence::Free), Some(("oom".into(), 0)));
        assert_eq!(q.next_deadline(3_600_000, NOON), None);
    }

    #[test]
    fn escalation_bypasses_the_rate_bucket() {
        let mut q = AlertQueue::default();
        for i in 0..ALERTS_PER_MINUTE {
            q.raise("p", 0, spec(&format!("k{i}"), "warn"), &[], 0);
        }
        assert_eq!(q.raise("p", 0, spec("new", "warn"), &[], 0), Raise::RateLimited);
        assert_eq!(q.raise("p", 0, spec("k0", "warn"), &[], 0), Raise::RateLimited);
        assert_eq!(q.raise("p", 0, spec("k0", "crit"), &[], 0), Raise::Repopped);
    }

    #[test]
    fn a_future_since_is_clamped_and_cannot_dodge_eviction() {
        let mut q = AlertQueue::default();
        let mut future = spec("future", "warn");
        future.since = Some("2099-01-01T00:00:00Z".into());
        q.raise("p", 0, future, &[], 0);
        assert_eq!(q.live()[0].since_ms, 0);
        for i in 0..MAX_LIVE_PER_PLUGIN as i64 {
            q.raise("p", 0, spec(&format!("k{i}"), "warn"), &[], (i + 1) * 60_000);
        }
        assert!(q.live().iter().all(|l| l.spec.key != "future"));
    }

    #[test]
    fn muting_removes_the_matching_live_alerts() {
        let mut q = AlertQueue::default();
        q.raise("p", 0, spec("oom:1", "crit"), &[], 0);
        q.raise("p", 0, spec("disk", "warn"), &[], 0);
        q.mute("p", &MuteRule::new("oom:*", MuteFor::OneHour, 0), 0);
        assert_eq!(q.live().iter().map(|l| l.spec.key.as_str()).collect::<Vec<_>>(), ["disk"]);
    }

    #[test]
    fn quiet_hours_end_is_a_deadline_while_an_alert_waits() {
        let night = QuietHours { start_min: 23 * 60, end_min: 7 * 60 };
        let mut q = AlertQueue::new(QueueConfig { quiet: Some(night), crit_bypasses_quiet: true });
        let two_am = 2 * 3_600_000;
        assert_eq!(q.next_deadline(two_am, 2 * 60), None);
        q.raise("p", 0, spec("w", "warn"), &[], two_am);
        assert!(q.banner(two_am, 2 * 60, Presence::Free).is_none());
        assert_eq!(q.next_deadline(two_am + 30_000, 2 * 60), Some(7 * 3_600_000));
    }

    #[test]
    fn a_clock_step_back_moves_the_banner_timer_with_it() {
        let t = 10 * 3_600_000;
        let mut q = AlertQueue::default();
        q.raise("p", 0, spec("w", "warn"), &[], t);
        assert!(banner_key(&mut q, t, Presence::Free).is_some());
        let back = t - 3_600_000;
        assert_eq!(q.next_deadline(back, NOON), Some(back + MIN_BANNER_MS));
        assert_eq!(banner_key(&mut q, back + MIN_BANNER_MS, Presence::Free), None);
    }

    #[test]
    fn order_is_severity_then_plugin_rank_then_oldest() {
        let now = parse_iso("2026-12-17T15:00:00Z").unwrap();
        let mut q = AlertQueue::default();
        let mut old = spec("old", "warn");
        old.since = Some("2026-12-17T14:00:00Z".into());
        q.raise("b", 1, spec("b-warn", "warn"), &[], now);
        q.raise("a", 0, spec("a-new", "warn"), &[], now);
        q.raise("a", 0, old, &[], now);
        assert_eq!(banner_key(&mut q, now, Presence::Free), Some(("old".into(), 2)));
        q.rerank(|p| u32::from(p == "a"));
        assert_eq!(banner_key(&mut q, now, Presence::Free), Some(("b-warn".into(), 2)), "moved up, b takes the banner");
        q.raise("b", 1, spec("b-crit", "crit"), &[], now);
        assert_eq!(banner_key(&mut q, now + 1, Presence::Free), Some(("b-crit".into(), 3)));
    }

    #[test]
    fn dismiss_starts_a_cooldown_for_the_same_severity() {
        let mut q = AlertQueue::default();
        q.raise("p", 0, spec("svc", "warn"), &[], 0);
        q.dismiss("p", "svc", 1_000);
        assert_eq!(q.raise("p", 0, spec("svc", "warn"), &[], 2_000), Raise::Cooling);
        assert_eq!(banner_key(&mut q, 2_000, Presence::Free), None);
        q.clear("p", "svc");
        assert_eq!(q.raise("p", 0, spec("svc", "warn"), &[], 601_000), Raise::Queued);
    }

    #[test]
    fn a_snoozed_alert_leaves_the_banner_until_its_time() {
        let mut q = AlertQueue::default();
        q.raise("p", 0, spec("oom", "crit"), &[], 0);
        assert!(banner_key(&mut q, 0, Presence::Free).is_some());
        q.snooze("p", "oom", 900_000);
        assert_eq!(banner_key(&mut q, 1_000, Presence::Free), None);
        assert_eq!(q.next_deadline(1_000, NOON), Some(900_000));
        assert_eq!(banner_key(&mut q, 900_000, Presence::Free), Some(("oom".into(), 0)));
    }

    #[test]
    fn mutes_match_exact_or_prefix_until_they_expire() {
        let mut q = AlertQueue::default();
        let mutes = [MuteRule::new("oom:*", MuteFor::OneHour, 0), MuteRule::new("disk", MuteFor::Forever, 0)];
        assert_eq!(q.raise("p", 0, spec("oom:user:1", "crit"), &mutes, 10), Raise::Muted);
        assert_eq!(q.raise("p", 0, spec("disk", "warn"), &mutes, 10), Raise::Muted);
        assert_eq!(q.raise("p", 0, spec("disk2", "warn"), &mutes, 10), Raise::Queued);
        assert_eq!(q.raise("p", 0, spec("oom:user:2", "crit"), &mutes, 3_600_000), Raise::Queued);
        assert!(MuteRule::new("x", MuteFor::EightHours, 0).matches("x", 8 * 3_600_000 - 1));
    }

    #[test]
    fn quiet_hours_let_only_crit_through_and_busy_blocks_everything() {
        let night = QuietHours { start_min: 23 * 60, end_min: 7 * 60 };
        assert!(night.contains(2 * 60) && !night.contains(NOON));
        let mut q = AlertQueue::new(QueueConfig { quiet: Some(night), crit_bypasses_quiet: true });
        q.raise("p", 0, spec("w", "warn"), &[], 0);
        assert_eq!(q.banner(0, 2 * 60, Presence::Free).map(|(l, _)| l.spec.key.clone()), None);
        q.raise("p", 0, spec("c", "crit"), &[], 0);
        assert_eq!(q.banner(0, 2 * 60, Presence::Free).map(|(l, n)| (l.spec.key.clone(), n)), Some(("c".into(), 0)));
        assert!(q.banner(0, NOON, Presence::Busy).is_none());
        assert!(q.waiting_crit(), "the crit Busy held back still waits");
        q.dismiss("p", "c", 0);
        assert!(!q.waiting_crit());
        q.config.crit_bypasses_quiet = false;
        assert!(q.banner(0, NOON, Presence::QuietTime).is_none());
    }

    #[test]
    fn live_alerts_are_capped_per_plugin() {
        // 25 keys over 25 minutes: the per-plugin cap keeps the newest 20.
        let mut q = AlertQueue::default();
        for i in 0..25 {
            q.raise("p", 0, spec(&format!("k{i}"), "warn"), &[], i * 60_000);
        }
        assert_eq!(q.live().len(), MAX_LIVE_PER_PLUGIN);
        assert!(q.live().iter().all(|l| l.spec.key != "k0"));
    }
}
