//! The language of the menus. Spanish if Windows is in Spanish, and English otherwise, unless
//! the other one is chosen in the menu of the bar.

use std::sync::RwLock;

use windows::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};

use crate::settings;

/// The one in use. Empty until somebody asks for it.
static CODE: RwLock<String> = RwLock::new(String::new());

/// The two letters of the language ("en", "es", "fr"…). `MACWIN_LANG` goes first, to see
/// the menus in another one for a while, then the one chosen in the menu, and then the one
/// of Windows.
pub fn code() -> String {
    let known = CODE.read().unwrap().clone();
    if !known.is_empty() {
        return known;
    }
    let name = std::env::var("MACWIN_LANG").ok().or_else(|| settings::get_text("language")).unwrap_or_else(|| {
        let mut name = [0u16; 85];
        let len = unsafe { LCIDToLocaleName(GetUserDefaultUILanguage() as u32, Some(&mut name), 0) };
        String::from_utf16_lossy(&name[..(len.max(1) - 1) as usize])
    });
    let mut code = name.split('-').next().unwrap_or_default().to_lowercase();
    if code.is_empty() {
        code = "en".into();
    }
    *CODE.write().unwrap() = code.clone();
    code
}

pub fn spanish() -> bool {
    code() == "es"
}

/// Changes to the other language, and keeps it.
pub fn switch() {
    let code = if spanish() { "en" } else { "es" };
    settings::set_text("language", code);
    *CODE.write().unwrap() = code.into();
}

/// The text in the language of the menus.
pub fn t(en: &'static str, es: &'static str) -> &'static str {
    if spanish() { es } else { en }
}
