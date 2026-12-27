//! Settings kept in HKCU\Software\macwin (DWORD numbers and texts).

use std::ffi::c_void;

use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegDeleteKeyValueW,
    RegGetValueW, RegSetKeyValueW,
};
use windows::core::{HSTRING, w};

pub fn get(name: &str) -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\macwin"),
            &HSTRING::from(name),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    status.is_ok().then_some(value)
}

pub fn set(name: &str, value: u32) {
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            w!("Software\\macwin"),
            &HSTRING::from(name),
            REG_DWORD.0,
            Some(&value as *const u32 as *const c_void),
            size_of::<u32>() as u32,
        );
    }
}

pub fn get_bool(name: &str, default: bool) -> bool {
    get(name).map_or(default, |v| v != 0)
}

pub fn set_bool(name: &str, value: bool) {
    set(name, value as u32);
}

/// `None` if it is not there, or if it is empty or longer than 255 characters.
pub fn get_text(name: &str) -> Option<String> {
    let mut buf = [0u16; 256];
    let mut size = size_of_val(&buf) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\macwin"),
            &HSTRING::from(name),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut size),
        )
    };
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    (status.is_ok() && len > 0).then(|| String::from_utf16_lossy(&buf[..len]))
}

pub fn set_text(name: &str, value: &str) {
    let wide: Vec<u16> = value.encode_utf16().chain([0]).collect();
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            w!("Software\\macwin"),
            &HSTRING::from(name),
            REG_SZ.0,
            Some(wide.as_ptr() as *const c_void),
            size_of_val(wide.as_slice()) as u32,
        );
    }
}

pub fn remove(name: &str) {
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, w!("Software\\macwin"), &HSTRING::from(name));
    }
}
