//! Translucent background behind the bar (blur, acrylic or clear).
//!
//! It uses `SetWindowCompositionAttribute`, which is not documented but is the one
//! that TranslucentTB and similar tools have used since Windows 10 1803. Unlike the
//! documented Mica and Acrylic backgrounds of DWM, it does not turn off when the
//! window is not active, and the bar never is.

use std::ffi::c_void;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Controls::MARGINS;
use windows::core::{BOOL, s, w};

use crate::style::Style;

#[repr(C)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct WinCompAttrData {
    attribute: u32,
    data: *mut c_void,
    size: usize,
}

const WCA_ACCENT_POLICY: u32 = 19;
const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;

type SetWindowCompositionAttribute =
    unsafe extern "system" fn(HWND, *mut WinCompAttrData) -> BOOL;

/// Settings of DWM that do not change with the style, with no borders nor round corners
/// (it is a strip from side to side), and our alpha channel respected.
pub fn init(hwnd: HWND) {
    unsafe {
        let corner = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const c_void,
            size_of_val(&corner) as u32,
        );
        let border = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const _ as *const c_void,
            size_of_val(&border) as u32,
        );
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
    }
}

pub fn apply(hwnd: HWND, style: Style, light: bool) {
    let (accent_state, tint) = style.accent(light);
    apply_accent(hwnd, accent_state, tint);
}

pub fn apply_accent(hwnd: HWND, accent_state: u32, tint: u32) {
    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else {
            return;
        };
        let Some(proc) = GetProcAddress(user32, s!("SetWindowCompositionAttribute")) else {
            return;
        };
        let set: SetWindowCompositionAttribute = std::mem::transmute(proc);

        let mut policy = AccentPolicy {
            accent_state,
            accent_flags: 0,
            gradient_color: tint,
            animation_id: 0,
        };
        let mut data = WinCompAttrData {
            attribute: WCA_ACCENT_POLICY,
            data: &mut policy as *mut _ as *mut c_void,
            size: size_of::<AccentPolicy>(),
        };
        let _ = set(hwnd, &mut data);
    }
}
