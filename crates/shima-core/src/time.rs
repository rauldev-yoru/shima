//! Host-advanced time: formats `time` nodes for "now" and says when the text next changes, so
//! the island arms one one-shot timer instead of redrawing on a tick (idle = 0 frames).

use crate::view::{Time, TimeFormat};

const SEC: i64 = 1_000;
const MIN: i64 = 60 * SEC;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;

/// Wall clock handed to layout: Unix ms + the local UTC offset (minutes) of `now_ms`. A `clock`
/// node with an explicit instant is formatted with this same offset, so an instant on the other
/// side of a DST change shows an hour off; the target zone (Lima) has no DST.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    pub now_ms: i64,
    pub utc_offset_min: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Es,
    En,
}

impl Lang {
    pub fn from_locale(locale: Option<&str>) -> Self {
        match locale {
            Some(l) if l.to_ascii_lowercase().starts_with("en") => Lang::En,
            _ => Lang::Es,
        }
    }
}

/// RFC 3339 / ISO-8601 date-time with offset (`2026-12-17T14:39:51-05:00`, `...Z`) → Unix ms.
pub fn parse_iso(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let t = s.get(r)?;
        t.bytes().all(|c| c.is_ascii_digit()).then(|| t.parse().ok())?
    };
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (y, mo, d, h, mi, sec) = (num(0..4)?, num(5..7)?, num(8..10)?, num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let mut i = 19;
    let mut ms = 0;
    if b.get(i) == Some(&b'.') {
        let start = i + 1;
        i = start;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        let frac = s.get(start..i.min(start + 3))?;
        ms = format!("{frac:0<3}").parse().ok()?;
    }
    let offset_min = match s.get(i..)? {
        "Z" | "z" => 0,
        tz if tz.len() == 6 && tz.as_bytes()[3] == b':' => {
            let sign = match tz.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            sign * (num(i + 1..i + 3)? * 60 + num(i + 4..i + 6)?)
        }
        _ => return None,
    };
    Some(civil_ms(y, mo, d, h, mi, sec, ms) - offset_min * MIN)
}

/// Unix ms of a calendar date-time read as UTC. The island passes local wall time here so the
/// clock helpers below need no zone offset.
pub fn civil_ms(y: i64, mo: i64, d: i64, h: i64, mi: i64, sec: i64, ms: i64) -> i64 {
    ((days_from_civil(y, mo, d) * 24 + h) * 60 + mi) * MIN + sec * SEC + ms
}

/// Days since 1970-01-01 (Howard Hinnant's public-domain algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// "HH:MM" of `ms` in local time.
pub fn clock_text(ms: i64, utc_offset_min: i32) -> String {
    let local = ms + utc_offset_min as i64 * MIN;
    let m = local.div_euclid(MIN).rem_euclid(24 * 60);
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// When "HH:MM" next changes.
pub fn next_minute(ms: i64) -> i64 {
    next_boundary(0, ms, MIN)
}

fn next_boundary(origin: i64, now: i64, unit: i64) -> i64 {
    origin + ((now - origin).div_euclid(unit) + 1) * unit
}

fn hm(ms: i64) -> (i64, i64) {
    (ms / HOUR, (ms % HOUR) / MIN)
}

/// Text of a `time` node at `clock`, plus the instant it next changes (`None` = never).
pub fn format(t: &Time, clock: Clock, lang: Lang) -> (String, Option<i64>) {
    let now = clock.now_ms;
    let instant = t.since.as_deref().or(t.until.as_deref()).and_then(parse_iso);
    let es = lang == Lang::Es;
    match (t.format, instant) {
        (TimeFormat::Clock, Some(at)) => (clock_text(at, clock.utc_offset_min), None),
        (TimeFormat::Clock, None) => (clock_text(now, clock.utc_offset_min), Some(next_minute(now))),
        (_, None) => ("—".into(), None),
        (TimeFormat::Elapsed, Some(at)) => {
            let d = (now - at).max(0);
            let (h, m) = hm(d);
            let text = if h == 0 { format!("{m} min") } else { format!("{h} h {m:02} min") };
            (text, Some(next_boundary(at, now.max(at), MIN)))
        }
        (TimeFormat::Countdown, Some(at)) => countdown(at - now, at),
        (TimeFormat::Relative, Some(at)) if at > now => {
            let (text, next) = countdown(at - now, at);
            (if es { format!("en {text}") } else { format!("in {text}") }, next)
        }
        (TimeFormat::Relative, Some(at)) => {
            let d = now - at;
            let (unit, n, suffix) = match d {
                d if d < MIN => return (if es { "ahora" } else { "now" }.into(), Some(at + MIN)),
                d if d < HOUR => (MIN, d / MIN, "min"),
                d if d < DAY => (HOUR, d / HOUR, "h"),
                d => (DAY, d / DAY, "d"),
            };
            let text = if es { format!("hace {n} {suffix}") } else { format!("{n} {suffix} ago") };
            (text, Some(next_boundary(at, now, unit)))
        }
    }
}

/// Remaining time rounded up: minutes above one minute, seconds in the last minute.
fn countdown(left: i64, until: i64) -> (String, Option<i64>) {
    if left <= 0 {
        return ("0 s".into(), None);
    }
    let unit = if left > MIN { MIN } else { SEC };
    let n = (left + unit - 1) / unit;
    let text = match unit {
        SEC => format!("{n} s"),
        _ if n < 60 => format!("{n} min"),
        _ => format!("{} h {:02} min", n / 60, n % 60),
    };
    (text, Some(until - (n - 1) * unit))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: &str = "2026-12-17T14:39:51-05:00";

    fn t(fmt: TimeFormat, since: Option<&str>, until: Option<&str>) -> Time {
        let s = |v: Option<&str>| v.map(str::to_owned);
        Time { since: s(since), until: s(until), format: fmt, tone: Default::default(), style: Default::default() }
    }

    fn clock(ms: i64) -> Clock {
        Clock { now_ms: ms, utc_offset_min: -300 }
    }

    #[test]
    fn parses_offsets_and_fractions() {
        let at = parse_iso(AT).unwrap();
        assert_eq!(parse_iso("2026-12-17T19:39:51Z"), Some(at));
        assert_eq!(parse_iso("2026-12-17T19:39:51.250Z"), Some(at + 250));
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso("2026-13-01T00:00:00Z"), None);
        assert_eq!(parse_iso("yesterday"), None);
    }

    #[test]
    fn relative_and_elapsed_change_on_minute_boundaries() {
        let at = parse_iso(AT).unwrap();
        let rel = t(TimeFormat::Relative, Some(AT), None);
        assert_eq!(format(&rel, clock(at + 30 * SEC), Lang::Es), ("ahora".into(), Some(at + MIN)));
        assert_eq!(format(&rel, clock(at + 3 * MIN + 5 * SEC), Lang::Es), ("hace 3 min".into(), Some(at + 4 * MIN)));
        assert_eq!(format(&rel, clock(at + 2 * HOUR), Lang::En).0, "2 h ago");
        let el = t(TimeFormat::Elapsed, Some(AT), None);
        assert_eq!(format(&el, clock(at + 75 * MIN), Lang::Es), ("1 h 15 min".into(), Some(at + 76 * MIN)));
    }

    #[test]
    fn countdown_ticks_seconds_only_in_the_last_minute() {
        let at = parse_iso(AT).unwrap();
        let cd = t(TimeFormat::Countdown, None, Some(AT));
        assert_eq!(format(&cd, clock(at - 4 * MIN - 30 * SEC), Lang::Es), ("5 min".into(), Some(at - 4 * MIN)));
        assert_eq!(format(&cd, clock(at - 45 * SEC), Lang::Es), ("45 s".into(), Some(at - 44 * SEC)));
        assert_eq!(format(&cd, clock(at + SEC), Lang::Es), ("0 s".into(), None));
    }

    #[test]
    fn clock_format_uses_local_offset() {
        let at = parse_iso(AT).unwrap();
        assert_eq!(format(&t(TimeFormat::Clock, Some(AT), None), clock(0), Lang::Es), ("14:39".into(), None));
        let (now_text, next) = format(&t(TimeFormat::Clock, None, None), clock(at), Lang::Es);
        assert_eq!(now_text, "14:39");
        assert_eq!(next, Some(at + 9 * SEC)); // :51 -> next minute
    }
}
