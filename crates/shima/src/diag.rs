//! Process-wide diagnostic counters for the control pipe's `state`: a soak sample that burns CPU
//! without drawing can then be traced to what moved (SMTC events, session churn, thumbnail reads,
//! view republishes, the surface timer) without a profiler on the user's PC. Monotonic except the
//! gauges (smtc_sessions_live, music_sessions, music_shown_app), never read back to decide
//! anything, and nothing private: counts and an app class, no titles.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// SMTC events received, per kind (handlers run on system threads).
pub static SMTC_EVENTS_MEDIA: AtomicU64 = AtomicU64::new(0);
pub static SMTC_EVENTS_PLAYBACK: AtomicU64 = AtomicU64::new(0);
pub static SMTC_EVENTS_TIMELINE: AtomicU64 = AtomicU64::new(0);
pub static SMTC_EVENTS_SESSIONS: AtomicU64 = AtomicU64::new(0);
/// Times the SMTC thread woke up, re-read the session list, and handed a new reading over.
pub static SMTC_WAKES: AtomicU64 = AtomicU64::new(0);
pub static SMTC_SYNCS: AtomicU64 = AtomicU64::new(0);
pub static SMTC_READINGS: AtomicU64 = AtomicU64::new(0);
/// Sessions the SMTC thread started tracking (each gets handlers and a whole read) / tracks now.
pub static SMTC_SESSIONS_CREATED: AtomicU64 = AtomicU64::new(0);
pub static SMTC_SESSIONS_LIVE: AtomicU64 = AtomicU64::new(0);
/// Thumbnail reads attempted (sessions without art and timeouts included), bytes read, and pictures
/// decoded (art cache misses).
pub static ART_READS: AtomicU64 = AtomicU64::new(0);
pub static ART_BYTES: AtomicU64 = AtomicU64::new(0);
pub static ART_DECODES: AtomicU64 = AtomicU64::new(0);
/// The music built-in's publish calls (the SDK merges those closer than its update interval), and
/// times it switched the session it shows.
pub static MUSIC_VIEWS: AtomicU64 = AtomicU64::new(0);
pub static MUSIC_EPOCHS: AtomicU64 = AtomicU64::new(0);
/// Sessions in the music built-in's last reading.
pub static MUSIC_SESSIONS: AtomicU64 = AtomicU64::new(0);
/// `ui/update`s the host applied (every plugin) and the ones its rate limit replaced unseen.
pub static HOST_VIEWS_APPLIED: AtomicU64 = AtomicU64::new(0);
pub static HOST_VIEWS_COALESCED: AtomicU64 = AtomicU64::new(0);
/// Every surface timer that fired (drawn or not; `timer_frames` counts only those that drew) and
/// every layout of the island.
pub static SURFACE_TIMER_FIRES: AtomicU64 = AtomicU64::new(0);
pub static COMPOSES: AtomicU64 = AtomicU64::new(0);

/// The app class ([`crate::builtin::music::model::app_class`]) of the session the music view shows.
static MUSIC_SHOWN_APP: Mutex<&'static str> = Mutex::new("");

const N: usize = 19;
static COUNTERS: [(&str, &AtomicU64); N] = [
    ("smtc_events_media", &SMTC_EVENTS_MEDIA),
    ("smtc_events_playback", &SMTC_EVENTS_PLAYBACK),
    ("smtc_events_timeline", &SMTC_EVENTS_TIMELINE),
    ("smtc_events_sessions", &SMTC_EVENTS_SESSIONS),
    ("smtc_wakes", &SMTC_WAKES),
    ("smtc_syncs", &SMTC_SYNCS),
    ("smtc_readings", &SMTC_READINGS),
    ("smtc_sessions_created", &SMTC_SESSIONS_CREATED),
    ("smtc_sessions_live", &SMTC_SESSIONS_LIVE),
    ("art_reads", &ART_READS),
    ("art_bytes", &ART_BYTES),
    ("art_decodes", &ART_DECODES),
    ("music_views", &MUSIC_VIEWS),
    ("music_epochs", &MUSIC_EPOCHS),
    ("music_sessions", &MUSIC_SESSIONS),
    ("host_views_applied", &HOST_VIEWS_APPLIED),
    ("host_views_coalesced", &HOST_VIEWS_COALESCED),
    ("surface_timer_fires", &SURFACE_TIMER_FIRES),
    ("composes", &COMPOSES),
];

pub fn bump(c: &AtomicU64) {
    c.fetch_add(1, Relaxed);
}

pub fn add(c: &AtomicU64, n: u64) {
    c.fetch_add(n, Relaxed);
}

pub fn set(c: &AtomicU64, n: u64) {
    c.store(n, Relaxed);
}

pub fn set_music_shown_app(class: &'static str) {
    *MUSIC_SHOWN_APP.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = class;
}

/// The counters as `state` reports them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Diag {
    pub counts: [(&'static str, u64); N],
    /// `None` while no session is shown.
    pub music_shown_app: Option<&'static str>,
}

impl Default for Diag {
    fn default() -> Diag {
        Diag { counts: COUNTERS.map(|(n, _)| (n, 0)), music_shown_app: None }
    }
}

pub fn read() -> Diag {
    let app = *MUSIC_SHOWN_APP.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    Diag { counts: COUNTERS.map(|(n, c)| (n, c.load(Relaxed))), music_shown_app: Some(app).filter(|a| !a.is_empty()) }
}
