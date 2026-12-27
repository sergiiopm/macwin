//! Starting with Windows, from the menu of the bar. It is the same place where `install.ps1`
//! writes it, the `Run` key of the user.

use std::ffi::c_void;

use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};
use windows::core::{HSTRING, PCWSTR, w};

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
/// Where the Task Manager writes down what it has turned off.
const APPROVED: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
const NAME: PCWSTR = w!("macwin");

/// Whether this copy of macwin will start with the next session.
pub fn enabled() -> bool {
    let Some(command) = command() else {
        return false;
    };
    registered().is_some_and(|r| r.eq_ignore_ascii_case(&command)) && !turned_off()
}

pub fn set(on: bool) {
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED, NAME);
        if !on {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME);
        } else if let Some(command) = command() {
            let wide: Vec<u16> = command.encode_utf16().chain([0]).collect();
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                NAME,
                REG_SZ.0,
                Some(wide.as_ptr() as *const c_void),
                size_of_val(wide.as_slice()) as u32,
            );
        }
    }
}

/// The path of this program, between quotes.
fn command() -> Option<String> {
    Some(format!("\"{}\"", std::env::current_exe().ok()?.display()))
}

/// What Windows has to start, if there is anything.
fn registered() -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut size = size_of_val(buf.as_slice()) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            NAME,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut size),
        )
    };
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    status.is_ok().then(|| HSTRING::from_wide(&buf[..len]).to_string_lossy())
}

/// The first byte is odd when it is turned off in the Task Manager.
fn turned_off() -> bool {
    let mut state = [0u8; 12];
    let mut size = state.len() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            APPROVED,
            NAME,
            RRF_RT_REG_BINARY,
            None,
            Some(state.as_mut_ptr() as *mut c_void),
            Some(&mut size),
        )
    };
    status.is_ok() && state[0] & 1 == 1
}
