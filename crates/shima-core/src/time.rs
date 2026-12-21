//! Host-advanced time: formats `time` nodes for "now" and says when the text next changes, so
//! the island arms one one-shot timer instead of redrawing on a tick (idle = 0 frames). The
//! wall-clock formats (`clock`, `date`) follow the user's OS settings through [`LocalFormat`].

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

/// The system clock as Unix ms (0 if it reads before 1970).
pub fn wall_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// A monotonic clock in ms from an arbitrary origin, for deadlines a wall-clock step must not move.
pub fn mono_ms() -> i64 {
    // Process-wide and set once: an origin, not state.
    static ORIGIN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    ORIGIN.get_or_init(std::time::Instant::now).elapsed().as_millis() as i64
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

/// A local calendar date-time (what Windows calls a SYSTEMTIME); `weekday` 0 = Sunday.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: u8,
    pub day: u8,
    pub weekday: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub ms: u16,
}

/// The calendar fields of `local_ms` (Unix ms already shifted by the zone).
pub fn civil(local_ms: i64) -> Civil {
    let days = local_ms.div_euclid(DAY);
    let rest = local_ms.rem_euclid(DAY);
    // Inverse of days_from_civil (same public-domain algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let year = yoe + era * 400 + i64::from(month <= 2);
    Civil {
        year,
        month,
        day,
        weekday: (days + 4).rem_euclid(7) as u8,
        hour: (rest / HOUR) as u8,
        minute: (rest % HOUR / MIN) as u8,
        second: (rest % MIN / SEC) as u8,
        ms: (rest % SEC) as u16,
    }
}

/// How wall-clock text reads: the island asks Windows (the user's short time without seconds and
/// long date, which change with Settings > Time & language), tests and other OSes a fixed form.
pub trait LocalFormat {
    fn short_time(&self, t: Civil) -> String;
    fn long_date(&self, t: Civil) -> String;
}

/// `14:39` and `2026-12-17`: the stand-in off Windows and in tests.
pub struct Plain;

impl LocalFormat for Plain {
    fn short_time(&self, t: Civil) -> String {
        format!("{:02}:{:02}", t.hour, t.minute)
    }

    fn long_date(&self, t: Civil) -> String {
        format!("{:04}-{:02}-{:02}", t.year, t.month, t.day)
    }
}

/// When the minute of `ms` next changes (every zone is a whole number of minutes off UTC).
pub fn next_minute(ms: i64) -> i64 {
    next_boundary(0, ms, MIN)
}

/// A piece of a Windows time picture (`GetTimeFormatEx`'s `lpFormat`): a run of one field letter,
/// or literal text (quoted or not in the picture).
#[derive(Debug, PartialEq)]
enum Piece {
    Field(char, usize),
    Text(String),
}

fn pieces(picture: &str) -> Vec<Piece> {
    fn text(out: &mut Vec<Piece>, s: &str) {
        match out.last_mut() {
            Some(Piece::Text(t)) => t.push_str(s),
            _ => out.push(Piece::Text(s.to_owned())),
        }
    }
    let mut out = Vec::new();
    let mut chars = picture.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            'h' | 'H' | 'm' | 's' | 't' => {
                let mut n = 1;
                while chars.next_if_eq(&c).is_some() {
                    n += 1;
                }
                out.push(Piece::Field(c, n));
            }
            '\'' => {
                let mut lit = String::new();
                loop {
                    match chars.next() {
                        Some('\'') if chars.next_if_eq(&'\'').is_some() => lit.push('\''),
                        Some('\'') | None => break,
                        Some(c) => lit.push(c),
                    }
                }
                text(&mut out, &lit);
            }
            c => text(&mut out, c.encode_utf8(&mut [0; 4])),
        }
    }
    out
}

/// The short time picture without seconds, for `GetTimeFormatEx` with no flags. Windows'
/// `TIME_NOSECONDS` mangles quoted text after the seconds (measured: `HH.mm.ss 'Uhr'` gives
/// `14.05 2r`, `HH 'h' mm 'min' ss 's'` gives `14 h 05min`), so the seconds go here instead: with
/// the separator before them (`h:mm:ss tt` -> `h:mm tt`), or, when the minutes carry a unit,
/// with the seconds' own unit (`HH'h'mm'm'ss's'` -> `HH'h'mm'm'`). `marker`: the AM/PM text to
/// write in place of `t`/`tt` (a fixed locale's own, since `GetTimeFormatEx` refuses
/// `LOCALE_NOUSEROVERRIDE`); `None` leaves them to Windows.
pub fn minutes_picture(picture: &str, marker: Option<&str>) -> String {
    let mut p = pieces(picture);
    if let Some(i) = p.iter().position(|x| matches!(x, Piece::Field('s', _))) {
        let text_at = |j: usize| matches!(p.get(j), Some(Piece::Text(_)));
        let before = i.checked_sub(1).filter(|&b| text_at(b));
        let after = Some(i + 1).filter(|&a| text_at(a));
        let last = after == Some(p.len() - 1);
        let unit = before.is_some_and(|b| matches!(&p[b], Piece::Text(t) if t.chars().any(char::is_alphabetic)));
        if unit {
            if let Some(Piece::Text(t)) = before.map(|b| &mut p[b]) {
                t.truncate(t.trim_end().len());
            }
            if let Some(Piece::Text(t)) = after.map(|a| &mut p[a]) {
                let rest = t.trim_start().trim_start_matches(|c: char| !c.is_whitespace());
                *t = if last { String::new() } else { rest.to_owned() };
            }
            p.remove(i);
        } else {
            p.remove(i);
            if let Some(b) = before {
                p.remove(b);
            }
        }
    }
    // Texts that end up side by side are merged: `'a''b'` would read as `a'b`.
    let mut merged: Vec<Piece> = Vec::new();
    for piece in p {
        let piece = match (piece, marker) {
            (Piece::Field('t', n), Some(m)) => Piece::Text(if n == 1 { m.chars().take(1).collect() } else { m.to_owned() }),
            (piece, _) => piece,
        };
        match (merged.last_mut(), piece) {
            (Some(Piece::Text(t)), Piece::Text(next)) => t.push_str(&next),
            (_, piece) => merged.push(piece),
        }
    }
    let mut out = String::new();
    for piece in merged {
        match piece {
            Piece::Field(c, n) => out.extend(std::iter::repeat_n(c, n)),
            Piece::Text(t) if t.is_empty() => {}
            Piece::Text(t) => out.push_str(&format!("'{}'", t.replace('\'', "''"))),
        }
    }
    out
}

/// When the local day of `ms` next changes.
fn next_midnight(ms: i64, utc_offset_min: i32) -> i64 {
    let off = i64::from(utc_offset_min) * MIN;
    next_boundary(0, ms + off, DAY) - off
}

fn next_boundary(origin: i64, now: i64, unit: i64) -> i64 {
    origin + ((now - origin).div_euclid(unit) + 1) * unit
}

fn hm(ms: i64) -> (i64, i64) {
    (ms / HOUR, (ms % HOUR) / MIN)
}

/// Text of a `time` node at `clock`, plus the instant it next changes (`None` = never).
pub fn format(t: &Time, clock: Clock, lang: Lang, local: &dyn LocalFormat) -> (String, Option<i64>) {
    let now = clock.now_ms;
    let instant = t.since.as_deref().or(t.until.as_deref()).and_then(parse_iso);
    let es = lang == Lang::Es;
    let at_local = |ms: i64| civil(ms + i64::from(clock.utc_offset_min) * MIN);
    match (t.format, instant) {
        (TimeFormat::Clock, Some(at)) => (local.short_time(at_local(at)), None),
        (TimeFormat::Clock, None) => (local.short_time(at_local(now)), Some(next_minute(now))),
        (TimeFormat::Date, Some(at)) => (local.long_date(at_local(at)), None),
        (TimeFormat::Date, None) => (local.long_date(at_local(now)), Some(next_midnight(now, clock.utc_offset_min))),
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
        assert_eq!(format(&rel, clock(at + 30 * SEC), Lang::Es, &Plain), ("ahora".into(), Some(at + MIN)));
        assert_eq!(format(&rel, clock(at + 3 * MIN + 5 * SEC), Lang::Es, &Plain), ("hace 3 min".into(), Some(at + 4 * MIN)));
        assert_eq!(format(&rel, clock(at + 2 * HOUR), Lang::En, &Plain).0, "2 h ago");
        let el = t(TimeFormat::Elapsed, Some(AT), None);
        assert_eq!(format(&el, clock(at + 75 * MIN), Lang::Es, &Plain), ("1 h 15 min".into(), Some(at + 76 * MIN)));
    }

    #[test]
    fn countdown_ticks_seconds_only_in_the_last_minute() {
        let at = parse_iso(AT).unwrap();
        let cd = t(TimeFormat::Countdown, None, Some(AT));
        assert_eq!(format(&cd, clock(at - 4 * MIN - 30 * SEC), Lang::Es, &Plain), ("5 min".into(), Some(at - 4 * MIN)));
        assert_eq!(format(&cd, clock(at - 45 * SEC), Lang::Es, &Plain), ("45 s".into(), Some(at - 44 * SEC)));
        assert_eq!(format(&cd, clock(at + SEC), Lang::Es, &Plain), ("0 s".into(), None));
    }

    #[test]
    fn clock_and_date_use_the_local_offset_and_change_on_the_minute_and_at_midnight() {
        let at = parse_iso(AT).unwrap();
        assert_eq!(format(&t(TimeFormat::Clock, Some(AT), None), clock(0), Lang::Es, &Plain), ("14:39".into(), None));
        let (now_text, next) = format(&t(TimeFormat::Clock, None, None), clock(at), Lang::Es, &Plain);
        assert_eq!(now_text, "14:39");
        assert_eq!(next, Some(at + 9 * SEC)); // :51 -> next minute
        let midnight = parse_iso("2026-12-18T00:00:00-05:00").unwrap();
        assert_eq!(format(&t(TimeFormat::Date, None, None), clock(at), Lang::Es, &Plain), ("2026-12-17".into(), Some(midnight)));
        let c = civil(civil_ms(2028, 2, 29, 23, 59, 58, 7));
        assert_eq!((c.year, c.month, c.day, c.weekday, c.hour, c.minute, c.second, c.ms), (2028, 2, 29, 2, 23, 59, 58, 7));
    }

    #[test]
    fn the_short_time_picture_drops_the_seconds_with_their_separator_or_their_unit() {
        for (picture, want) in [
            ("h:mm:ss tt", "h':'mm' 'tt"),
            ("HH.mm.ss 'Uhr'", "HH'.'mm' Uhr'"),
            ("HH'h'mm'm'ss's'", "HH'h'mm'm'"),
            ("HH 'h' mm 'min' ss 's'", "HH' h 'mm' min'"),
            ("h'h'mm'm'ss's' tt", "h'h'mm'm 'tt"),
            ("tt h:mm:ss", "tt' 'h':'mm"),
            ("HH:mm", "HH':'mm"),
            ("H 'o''clock' mm", "H' o''clock 'mm"),
        ] {
            assert_eq!(minutes_picture(picture, None), want, "{picture}");
        }
        assert_eq!(minutes_picture("h:mm:ss tt", Some("PM")), "h':'mm' PM'", "a fixed locale's own marker");
        assert_eq!(minutes_picture("h:mm t", Some("PM")), "h':'mm' P'");
    }
}
