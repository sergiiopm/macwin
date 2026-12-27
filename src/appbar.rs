//! Registers the bar as an AppBar of Windows, which reserves its strip of the screen, so
//! that maximized windows do not cover it, like the taskbar.

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_TOP, ABM_ACTIVATE, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABM_WINDOWPOSCHANGED,
    APPBARDATA, SHAppBarMessage,
};

fn data(hwnd: HWND) -> APPBARDATA {
    APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        lParam: LPARAM(0),
        ..Default::default()
    }
}

pub fn register(hwnd: HWND, callback_msg: u32) -> bool {
    let mut abd = data(hwnd);
    abd.uCallbackMessage = callback_msg;
    unsafe { SHAppBarMessage(ABM_NEW, &mut abd) != 0 }
}

pub fn remove(hwnd: HWND) {
    let mut abd = data(hwnd);
    unsafe { SHAppBarMessage(ABM_REMOVE, &mut abd) };
}

/// Asks for the top strip of the monitor and returns the rectangle that was granted.
pub fn set_pos(hwnd: HWND, monitor: RECT, height: i32) -> RECT {
    set_pos_edge(hwnd, monitor, height, false)
}

/// The same, but at the bottom edge (the dock).
pub fn set_pos_bottom(hwnd: HWND, monitor: RECT, height: i32) -> RECT {
    set_pos_edge(hwnd, monitor, height, true)
}

fn set_pos_edge(hwnd: HWND, monitor: RECT, height: i32, bottom: bool) -> RECT {
    let mut abd = data(hwnd);
    abd.uEdge = if bottom { ABE_BOTTOM } else { ABE_TOP };
    abd.rc = if bottom {
        RECT { left: monitor.left, top: monitor.bottom - height, right: monitor.right, bottom: monitor.bottom }
    } else {
        RECT { left: monitor.left, top: monitor.top, right: monitor.right, bottom: monitor.top + height }
    };
    unsafe {
        // Windows adjusts the rectangle so that it does not step on other bars (the taskbar).
        SHAppBarMessage(ABM_QUERYPOS, &mut abd);
        if bottom {
            abd.rc.top = abd.rc.bottom - height;
        } else {
            abd.rc.bottom = abd.rc.top + height;
        }
        SHAppBarMessage(ABM_SETPOS, &mut abd);
    }
    abd.rc
}

pub fn activated(hwnd: HWND) {
    let mut abd = data(hwnd);
    unsafe { SHAppBarMessage(ABM_ACTIVATE, &mut abd) };
}

pub fn window_pos_changed(hwnd: HWND) {
    let mut abd = data(hwnd);
    unsafe { SHAppBarMessage(ABM_WINDOWPOSCHANGED, &mut abd) };
}
