//! The language of the menus. Spanish if Windows is in Spanish, and English otherwise.

use std::sync::OnceLock;

use windows::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};

/// The two letters of the language ("en", "es", "fr"…). It is the one of Windows, unless
/// `MACWIN_LANG` says another one, to see the menus in it without changing Windows.
pub fn code() -> &'static str {
    static CODE: OnceLock<String> = OnceLock::new();
    CODE.get_or_init(|| {
        let name = std::env::var("MACWIN_LANG").unwrap_or_else(|_| {
            let mut name = [0u16; 85];
            let len = unsafe { LCIDToLocaleName(GetUserDefaultUILanguage() as u32, Some(&mut name), 0) };
            String::from_utf16_lossy(&name[..(len.max(1) - 1) as usize])
        });
        let code = name.split('-').next().unwrap_or_default().to_lowercase();
        if code.is_empty() { "en".into() } else { code }
    })
}

pub fn spanish() -> bool {
    code() == "es"
}

/// The text in the language of the menus.
pub fn t(en: &'static str, es: &'static str) -> &'static str {
    if spanish() { es } else { en }
}
