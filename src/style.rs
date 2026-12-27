//! Background styles of the bar and the dock.

use crate::i18n::t;
use crate::settings;

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Style {
    /// Blur of the wallpaper with a very soft tint.
    #[default]
    Glass,
    /// Without a background, just the text on the wallpaper, as in macOS 26.
    Clear,
    /// Dark acrylic, more opaque.
    Dark,
}

/// Without an effect. With the frame of DWM extended, only what we paint is left (a
/// background with alpha 0), which is transparent.
const ACCENT_DISABLED: u32 = 0;
const ACCENT_ENABLE_BLURBEHIND: u32 = 3;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;

impl Style {
    pub const ALL: [Style; 3] = [Style::Glass, Style::Clear, Style::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Style::Glass => "Glass",
            Style::Clear => t("Clear", "Transparente"),
            Style::Dark => t("Dark", "Oscuro"),
        }
    }

    /// Accent state of DWM and tint (0xAABBGGRR) of the bar. With Windows in light mode,
    /// the glass is light.
    pub fn accent(self, light: bool) -> (u32, u32) {
        match (self, light) {
            (Style::Glass, false) => (ACCENT_ENABLE_BLURBEHIND, 0x20_10_10_10),
            // Light mode needs much more tint. On a dark wallpaper, an almost transparent glass
            // would leave black text on black.
            (Style::Glass, true) => (ACCENT_ENABLE_BLURBEHIND, 0xB8_F2_F2_F2),
            (Style::Clear, _) => (ACCENT_DISABLED, 0),
            (Style::Dark, false) => (ACCENT_ENABLE_ACRYLICBLURBEHIND, 0x66_14_14_14),
            (Style::Dark, true) => (ACCENT_ENABLE_ACRYLICBLURBEHIND, 0xCC_F3_F3_F3),
        }
    }

    /// The dock always has glass (without a background it would get lost among the
    /// windows). Only the dark style changes it to acrylic.
    pub fn dock_accent(self, light: bool) -> (u32, u32) {
        match (self, light) {
            (Style::Dark, false) => (ACCENT_ENABLE_ACRYLICBLURBEHIND, 0x66_14_14_14),
            (Style::Dark, true) => (ACCENT_ENABLE_ACRYLICBLURBEHIND, 0xCC_F3_F3_F3),
            (_, false) => (ACCENT_ENABLE_BLURBEHIND, 0x30_10_10_10),
            (_, true) => (ACCENT_ENABLE_BLURBEHIND, 0xB8_F5_F5_F5),
        }
    }

    pub fn load() -> Style {
        settings::get("style")
            .and_then(|v| Style::ALL.get(v as usize).copied())
            .unwrap_or_default()
    }

    pub fn save(self) {
        let value = Style::ALL.iter().position(|s| *s == self).unwrap_or(0) as u32;
        settings::set("style", value);
    }
}
