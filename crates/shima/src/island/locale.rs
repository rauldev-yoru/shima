//! Wall-clock text the way Windows shows it: the user's short time (Settings > Time & language,
//! 12 or 24 h) without seconds, and the long date, read on every layout so a change in Settings
//! shows at the next one (the island lays out again on WM_SETTINGCHANGE). Fixed locales without
//! the user's overrides are for the selftest's 12 h / 24 h fixtures.

use super::render::{pcwstr, wide};
use serde_json::json;
use shima_core::time::{Civil, LocalFormat, Plain, civil, minutes_picture};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Globalization::{
    DATE_LONGDATE, ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx, GetLocaleInfoEx, GetTimeFormatEx, LOCALE_NOUSEROVERRIDE, LOCALE_S1159, LOCALE_S2359, LOCALE_SSHORTTIME,
    TIME_FORMAT_FLAGS, TIME_NOSECONDS,
};
use windows::core::PCWSTR;

pub struct WinFormat {
    /// `None` = the user's locale and settings.
    locale: Option<Vec<u16>>,
}

/// The two-call pattern of the NLS formatters: the size (with the NUL) first, then exactly that
/// buffer, so a long user picture (quoted text, era names) never falls back for lack of room.
fn read(call: impl Fn(Option<&mut [u16]>) -> i32) -> Option<String> {
    let n = call(None);
    let mut buf = vec![0u16; usize::try_from(n).ok().filter(|&n| n > 1)?];
    let m = call(Some(&mut buf));
    (m > 1).then(|| String::from_utf16_lossy(&buf[..m as usize - 1]))
}

/// A formatter failed and the clock shows the plain form: logged once per run (it is called on
/// every layout).
fn fell_back(what: &str) {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if !LOGGED.swap(true, Ordering::AcqRel) {
        super::log(&format!("clock: {what} failed ({}), showing HH:MM / YYYY-MM-DD", windows::core::Error::from_thread()));
    }
}

impl WinFormat {
    pub fn user() -> Self {
        WinFormat { locale: None }
    }

    /// A locale's own formats, without the user's overrides (selftest fixtures).
    pub fn fixed(name: &str) -> Self {
        WinFormat { locale: Some(wide(name)) }
    }

    fn name(&self) -> PCWSTR {
        self.locale.as_deref().map_or(PCWSTR::null(), pcwstr)
    }

    fn overrides(&self) -> u32 {
        if self.locale.is_some() { LOCALE_NOUSEROVERRIDE } else { 0 }
    }

    fn locale_info(&self, what: u32) -> Option<String> {
        read(|buf| unsafe { GetLocaleInfoEx(self.name(), what | self.overrides(), buf) })
    }

    /// The short time picture (e.g. `h:mm tt`, `HH:mm`).
    pub fn short_time_picture(&self) -> Option<String> {
        self.locale_info(LOCALE_SSHORTTIME)
    }

    /// `t` in this picture, without seconds. `GetTimeFormatEx` refuses `LOCALE_NOUSEROVERRIDE`
    /// (ERROR_INVALID_FLAGS, measured), so a fixed locale's AM/PM goes into the picture as text
    /// instead of coming from the (overridable) locale data.
    pub fn time_in(&self, picture: &str, t: Civil) -> Option<String> {
        let marker = match self.locale {
            Some(_) => Some(self.locale_info(if t.hour < 12 { LOCALE_S1159 } else { LOCALE_S2359 })?),
            None => None,
        };
        let picture = wide(&minutes_picture(picture, marker.as_deref()));
        let st = system_time(t);
        read(|buf| unsafe { GetTimeFormatEx(self.name(), TIME_FORMAT_FLAGS(0), Some(&st), pcwstr(&picture), buf) })
    }
}

fn system_time(t: Civil) -> SYSTEMTIME {
    SYSTEMTIME {
        wYear: t.year as u16,
        wMonth: t.month.into(),
        wDayOfWeek: t.weekday.into(),
        wDay: t.day.into(),
        wHour: t.hour.into(),
        wMinute: t.minute.into(),
        wSecond: t.second.into(),
        wMilliseconds: t.ms,
    }
}

impl LocalFormat for WinFormat {
    fn short_time(&self, t: Civil) -> String {
        let text = match self.short_time_picture() {
            Some(picture) => self.time_in(&picture, t),
            // No picture: the locale's long time, which TIME_NOSECONDS shortens.
            None => {
                let st = system_time(t);
                read(|buf| unsafe { GetTimeFormatEx(self.name(), TIME_FORMAT_FLAGS(TIME_NOSECONDS.0), Some(&st), PCWSTR::null(), buf) })
            }
        };
        text.unwrap_or_else(|| {
            fell_back("GetTimeFormatEx");
            Plain.short_time(t)
        })
    }

    fn long_date(&self, t: Civil) -> String {
        let st = system_time(t);
        let flags = ENUM_DATE_FORMATS_FLAGS(DATE_LONGDATE.0 | self.overrides());
        read(|buf| unsafe { GetDateFormatEx(self.name(), flags, Some(&st), PCWSTR::null(), buf, PCWSTR::null()) }).unwrap_or_else(|| {
            fell_back("GetDateFormatEx");
            Plain.long_date(t)
        })
    }
}

/// `shima.exe --clock-check`: what the island's clock shows now, in the user's formats (one JSON
/// line), for a PC test to compare with what Windows' own culture data says. Changes nothing.
pub fn check() -> i32 {
    let now = super::local_ms();
    let f = WinFormat::user();
    let t = civil(now);
    println!("{}", json!({"short_time": f.short_time(t), "long_date": f.long_date(t), "short_time_picture": f.short_time_picture(), "minute": t.minute}));
    0
}
