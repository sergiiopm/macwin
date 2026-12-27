//! Hides the Windows taskbar and gives it back.
//!
//! So that windows can use the whole height, the taskbar is set to "hide
//! automatically" (which frees its space) and its window is hidden too. Before that,
//! its state is written down in the registry, to give it back exactly as it was even
//! if macwin dies suddenly. That is the job of the guard process (`--guard`), which
//! waits for macwin to end.

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Threading::{
    INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{ABM_GETSTATE, ABM_SETSTATE, APPBARDATA, SHAppBarMessage};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, IsWindowVisible, SW_HIDE, SW_SHOWNA, ShowWindow,
};
use windows::core::w;

use crate::settings;

const ABS_AUTOHIDE: u32 = 0x1;
/// We have hidden the taskbar, and it has to be given back.
const KEY_HIDDEN: &str = "taskbar_hidden";
/// Whether the user already had it set to hide automatically.
const KEY_ORIGINAL_AUTOHIDE: &str = "taskbar_autohide_original";

pub fn tray() -> Option<HWND> {
    unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.ok().filter(|h| !h.is_invalid())
}

fn appbar_data() -> APPBARDATA {
    APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: tray().unwrap_or_default(),
        ..Default::default()
    }
}

fn autohide() -> bool {
    let mut abd = appbar_data();
    (unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) } as u32) & ABS_AUTOHIDE != 0
}

fn set_autohide(on: bool) {
    let mut abd = appbar_data();
    abd.lParam = LPARAM(if on { ABS_AUTOHIDE as isize } else { 0 });
    unsafe { SHAppBarMessage(ABM_SETSTATE, &mut abd) };
}

pub fn hide() {
    // The original state is only written down the first time. If it stayed hidden from
    // another session, what there is now is already our doing.
    if !settings::get_bool(KEY_HIDDEN, false) {
        settings::set_bool(KEY_ORIGINAL_AUTOHIDE, autohide());
        settings::set_bool(KEY_HIDDEN, true);
    }
    set_autohide(true);
    hide_window();
}

/// All the taskbars, the main one and those of the other monitors.
fn all_trays() -> Vec<HWND> {
    let mut trays: Vec<HWND> = tray().into_iter().collect();
    let mut after: Option<HWND> = None;
    loop {
        let next = unsafe { FindWindowExW(None, after, w!("Shell_SecondaryTrayWnd"), None) };
        match next {
            Ok(h) if !h.is_invalid() => {
                trays.push(h);
                after = Some(h);
            }
            _ => break,
        }
    }
    trays
}

/// Hides the windows again (sometimes Windows brings them back, with Win+T for instance).
pub fn hide_window() {
    for tray in all_trays() {
        unsafe {
            let _ = ShowWindow(tray, SW_HIDE);
        }
    }
}

/// The same, but only if one of them is in sight. Asking costs next to nothing, so it can be
/// done every few seconds.
pub fn hide_again() {
    if all_trays().into_iter().any(|tray| unsafe { IsWindowVisible(tray) }.as_bool()) {
        hide_window();
    }
}

pub fn restore() {
    if !settings::get_bool(KEY_HIDDEN, false) {
        return;
    }
    for tray in all_trays() {
        unsafe {
            let _ = ShowWindow(tray, SW_SHOWNA);
        }
    }
    set_autohide(settings::get_bool(KEY_ORIGINAL_AUTOHIDE, false));
    settings::set_bool(KEY_HIDDEN, false);
}

pub fn is_tray(hwnd: HWND) -> bool {
    matches!(
        crate::foreground::class_name(hwnd).as_str(),
        "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

/// The guard process waits for macwin to end (in any way) and, if the taskbar is still
/// hidden, gives it back.
pub fn guard(pid: u32) {
    unsafe {
        if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(process, INFINITE);
        }
    }
    restore();
}
