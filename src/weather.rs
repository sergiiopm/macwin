//! The weather of the chosen city, for the bar (from Open-Meteo, which needs no key).
//!
//! The download goes through WinHTTP in a separate thread, so that it does not block the
//! bar. When it ends, it leaves the result in `LAST` and tells the main window with
//! `WM_WEATHER`.

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Globalization::GetUserDefaultGeoName;
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use windows::core::{PCWSTR, w};

use crate::city::City;

pub const WM_WEATHER: u32 = WM_APP + 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sky {
    Clear,
    PartlyCloudy,
    Cloudy,
    Fog,
    Rain,
    Snow,
    Storm,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Weather {
    /// In the degrees of the country set in Windows, without decimals.
    pub temp: i32,
    pub sky: Sky,
    /// By day (sun) or by night (moon).
    pub day: bool,
}

/// WMO code of Open-Meteo → sky.
fn sky_from_wmo(code: u32) -> Sky {
    match code {
        0 => Sky::Clear,
        1 | 2 => Sky::PartlyCloudy,
        45 | 48 => Sky::Fog,
        51..=67 | 80..=82 => Sky::Rain,
        71..=77 | 85 | 86 => Sky::Snow,
        95..=99 => Sky::Storm,
        _ => Sky::Cloudy,
    }
}

static LAST: Mutex<Option<Weather>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);

/// Starts a download, unless there is one already or there is no city. When it ends, well
/// or badly, it sends `WM_WEATHER` to `hwnd`, and the result is taken with `take`.
pub fn fetch_async(hwnd: HWND) {
    if City::saved().is_none() || BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let hwnd = hwnd.0 as isize;
    std::thread::spawn(move || {
        let mut result = None;
        while let Some(city) = City::saved() {
            result = fetch(&city);
            // If the city changed in the meantime, this weather is not the one to show.
            if City::saved() == Some(city) {
                break;
            }
            result = None;
        }
        if result.is_none() {
            crate::log::log("the weather could not be downloaded");
        }
        *LAST.lock().unwrap() = result;
        BUSY.store(false, Ordering::SeqCst);
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_WEATHER, WPARAM(0), LPARAM(0));
        }
    });
}

/// The result of the last download (`None` if it failed).
pub fn take() -> Option<Weather> {
    LAST.lock().unwrap().take()
}

/// Closes the handle of WinHTTP when it goes out of scope.
struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn handle(h: *mut c_void) -> Option<Handle> {
    (!h.is_null()).then_some(Handle(h))
}

/// The degrees go by the country set in Windows. The format of dates and measures does not
/// tell, because it is the American one in many computers outside of the United States.
fn fahrenheit() -> bool {
    let mut country = [0u16; 16];
    let len = unsafe { GetUserDefaultGeoName(&mut country) };
    measures_in_fahrenheit(&String::from_utf16_lossy(&country[..(len.max(1) - 1) as usize]))
}

/// The United States and their territories, and the few others that use it.
fn measures_in_fahrenheit(country: &str) -> bool {
    matches!(
        country,
        "US" | "PR" | "GU" | "VI" | "AS" | "MP" | "LR" | "BS" | "BZ" | "KY" | "PW" | "FM" | "MH"
    )
}

fn fetch(city: &City) -> Option<Weather> {
    let path = format!(
        "/v1/forecast?latitude={}&longitude={}&current=temperature_2m,weather_code,is_day{}",
        city.latitude,
        city.longitude,
        if fahrenheit() { "&temperature_unit=fahrenheit" } else { "" }
    );
    let body = get("api.open-meteo.com", &path)?;
    parse(&body)
}

/// The text of an address, or `None` if there is no answer or it is not a good one.
pub fn get(host: &str, path: &str) -> Option<String> {
    let host = windows::core::HSTRING::from(host);
    let path = windows::core::HSTRING::from(path);
    unsafe {
        let session = handle(WinHttpOpen(
            w!("macwin"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 10_000, 10_000).ok()?;
        let connect = handle(WinHttpConnect(session.0, &host, 443, 0))?;
        let request = handle(WinHttpOpenRequest(
            connect.0,
            w!("GET"),
            &path,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_OPEN_REQUEST_FLAGS(WINHTTP_FLAG_SECURE.0),
        ))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).ok()?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).ok()?;
        let mut status = 0u32;
        let mut size = size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut size,
            std::ptr::null_mut(),
        )
        .ok()?;
        if status != 200 {
            return None;
        }
        let mut body = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let mut read = 0u32;
            WinHttpReadData(request.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut read)
                .ok()?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&buf[..read as usize]);
            if body.len() > 64 * 1024 {
                return None;
            }
        }
        String::from_utf8(body).ok()
    }
}

/// Takes what is needed from the `"current":{…}` block of the answer.
fn parse(body: &str) -> Option<Weather> {
    let current = &body[body.find("\"current\":{")?..];
    let current = &current[..current.find('}')?];
    let number = |key: &str| -> Option<f32> {
        let tag = format!("\"{key}\":");
        let rest = &current[current.find(&tag)? + tag.len()..];
        let end = rest.find([',', '}']).unwrap_or(rest.len());
        rest[..end].trim().parse().ok()
    };
    let temp = number("temperature_2m")?;
    let code = number("weather_code")? as u32;
    let day = number("is_day").is_none_or(|d| d != 0.0);
    Some(Weather {
        temp: temp.round() as i32,
        sky: sky_from_wmo(code),
        day,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_open_meteo() {
        let body = r#"{"latitude":48.86,"current_units":{"time":"iso8601","temperature_2m":"°C","weather_code":"wmo code","is_day":""},"current":{"time":"2026-11-26T15:30","interval":900,"temperature_2m":16.5,"weather_code":61,"is_day":0}}"#;
        assert_eq!(
            parse(body),
            Some(Weather { temp: 17, sky: Sky::Rain, day: false })
        );
    }

    #[test]
    fn degrees_of_each_country() {
        assert!(measures_in_fahrenheit("US"));
        assert!(!measures_in_fahrenheit("ES") && !measures_in_fahrenheit("GB") && !measures_in_fahrenheit(""));
    }

    #[test]
    fn negative_temperatures() {
        let body = r#"{"current":{"temperature_2m":-0.6,"weather_code":3,"is_day":1}}"#;
        assert_eq!(parse(body), Some(Weather { temp: -1, sky: Sky::Cloudy, day: true }));
    }
}
