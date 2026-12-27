//! Date and time in the style of the macOS bar, "Mon Nov 16   8:46 PM".

use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Globalization::{
    ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx, GetLocaleInfoEx, GetTimeFormatEx, LOCALE_SMONTHDAY,
    TIME_NOSECONDS,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::core::{HSTRING, PCWSTR};

use crate::i18n;

// The short names of Windows in Spanish come with a dot ("dom. 27 dic.").
const DAYS: [&str; 7] = ["dom", "lun", "mar", "mié", "jue", "vie", "sáb"];
const MONTHS: [&str; 12] = [
    "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sept", "oct", "nov", "dic",
];

pub fn now_text() -> String {
    let t = unsafe { GetLocalTime() };
    if i18n::spanish() { spanish(&t) } else { regional(&t) }
}

/// "lun 16 nov   20:46".
fn spanish(t: &SYSTEMTIME) -> String {
    format!(
        "{} {} {}   {:02}:{:02}",
        DAYS[t.wDayOfWeek as usize % 7],
        t.wDay,
        MONTHS[(t.wMonth as usize).saturating_sub(1) % 12],
        t.wHour,
        t.wMinute
    )
}

/// In the order and with the hours of the region set in Windows ("Mon Nov 16   8:46 PM",
/// "Mon 16 Nov   20:46").
fn regional(t: &SYSTEMTIME) -> String {
    let user = PCWSTR::null();
    let text = |buf: &[u16], len: i32| String::from_utf16_lossy(&buf[..(len.max(1) - 1) as usize]);
    let mut buf = [0u16; 80];
    unsafe {
        let len = GetLocaleInfoEx(user, LOCALE_SMONTHDAY, Some(&mut buf));
        let day = text(&buf, len).replace("MMMM", "MMM");
        let pattern = HSTRING::from(format!("ddd {}", if day.is_empty() { "MMM d" } else { &day }));
        let len = GetDateFormatEx(user, ENUM_DATE_FORMATS_FLAGS(0), Some(t), &pattern, Some(&mut buf), PCWSTR::null());
        let date = text(&buf, len);
        let len = GetTimeFormatEx(user, TIME_NOSECONDS, Some(t), PCWSTR::null(), Some(&mut buf));
        format!("{date}   {}", text(&buf, len))
    }
}

/// Milliseconds until the minute changes, with a small margin.
pub fn ms_to_next_minute() -> u32 {
    let t = unsafe { GetLocalTime() };
    let elapsed = t.wSecond as u32 * 1000 + t.wMilliseconds as u32;
    60_000u32.saturating_sub(elapsed) + 30
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ways_say_the_day_and_the_minute() {
        let t = SYSTEMTIME { wYear: 2026, wMonth: 11, wDayOfWeek: 1, wDay: 16, wHour: 20, wMinute: 46, ..Default::default() };
        assert_eq!(spanish(&t), "lun 16 nov   20:46");
        let text = regional(&t);
        assert!(text.contains("16") && text.contains("46"), "{text}");
    }
}
