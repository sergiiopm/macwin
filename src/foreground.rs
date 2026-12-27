//! Readable name of the app in the foreground ("Google Chrome", "Spotify"…), taken
//! from the description of the executable itself.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;

use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetWindowTextW, GetWindowThreadProcessId,
};
use windows::core::{HSTRING, PWSTR, w};

use crate::i18n::t;

#[derive(Default)]
pub struct NameCache {
    by_exe: HashMap<String, String>,
}

impl NameCache {
    /// `None` means "do not change the name", for passing windows of the system (taskbar,
    /// Alt+Tab…) that should not be shown as the active app.
    pub fn name_for(&mut self, hwnd: HWND) -> Option<String> {
        let class = class_name(hwnd);
        match class.as_str() {
            "Progman" | "WorkerW" => return Some(t("Desktop", "Escritorio").into()),
            "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
            | "TopLevelWindowForOverflowXamlIsland"
            | "XamlExplorerHostIslandWindow"
            | "MultitaskingViewFrame"
            | "ForegroundStaging" => return None,
            _ => {}
        }

        let Some(exe) = process_path(hwnd) else {
            return non_empty(window_title(hwnd));
        };
        let stem = Path::new(&exe)
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();

        match stem.as_str() {
            "explorer" if class == "CabinetWClass" => {
                return Some(t("File Explorer", "Explorador de archivos").into());
            }
            "explorer" | "shellexperiencehost" | "shellhost" | "lockapp" => return None,
            "startmenuexperiencehost" => return Some(t("Start", "Inicio").into()),
            "searchhost" | "searchapp" => return Some(t("Search", "Búsqueda").into()),
            // In Store apps the process is a container, and the name is in the title.
            "applicationframehost" => return non_empty(window_title(hwnd)),
            // In generic runtimes (an Electron app that is not packaged), the description of the
            // exe would say "Electron" for all of them. The name that the window itself gives to
            // be opened again is good and, if it gives none, its title.
            "electron" => {
                return crate::dock::apps::relaunch_name(hwnd).or_else(|| non_empty(window_title(hwnd)));
            }
            _ => {}
        }

        Some(self.name_for_exe(&exe))
    }

    /// Readable name of an executable (its description or, otherwise, the file name).
    pub fn name_for_exe(&mut self, exe: &str) -> String {
        if let Some(name) = self.by_exe.get(exe) {
            return name.clone();
        }
        let stem = Path::new(exe)
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let name = match stem.as_str() {
            "explorer" => t("File Explorer", "Explorador de archivos").to_string(),
            "snippingtool" => t("Snipping Tool", "Recortes").to_string(),
            // Some apps put the file name as their description ("SnippingTool.exe"), better
            // without the extension.
            _ => file_description(exe)
                .map(|d| d.strip_suffix(".exe").map(String::from).unwrap_or(d))
                .unwrap_or_else(|| capitalize(&stem)),
        };
        self.by_exe.insert(exe.to_string(), name.clone());
        name
    }
}

fn non_empty(s: String) -> Option<String> {
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

pub fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..len.max(0) as usize])
}

/// Whether the window belongs to macwin itself.
pub fn is_ours(hwnd: HWND) -> bool {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid == GetCurrentProcessId()
    }
}

pub fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..len.max(0) as usize])
}

pub fn process_path(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// "FileDescription" of the executable (or "ProductName" if it does not have one).
fn file_description(path: &str) -> Option<String> {
    unsafe {
        let wpath = HSTRING::from(path);
        let size = GetFileVersionInfoSizeW(&wpath, None);
        if size == 0 {
            return None;
        }
        let mut block = vec![0u8; size as usize];
        GetFileVersionInfoW(&wpath, None, size, block.as_mut_ptr() as *mut c_void).ok()?;
        let block_ptr = block.as_ptr() as *const c_void;

        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let mut langs: Vec<(u16, u16)> = Vec::new();
        if VerQueryValueW(block_ptr, w!("\\VarFileInfo\\Translation"), &mut ptr, &mut len)
            .as_bool()
            && !ptr.is_null()
        {
            let pairs = std::slice::from_raw_parts(ptr as *const u16, (len / 2) as usize);
            langs.extend(pairs.chunks_exact(2).map(|p| (p[0], p[1])));
        }
        langs.extend([(0x0409, 0x04B0), (0x0409, 0x04E4), (0x0C0A, 0x04B0)]);

        for key in ["FileDescription", "ProductName"] {
            for (lang, codepage) in &langs {
                let query = HSTRING::from(format!(
                    "\\StringFileInfo\\{lang:04x}{codepage:04x}\\{key}"
                ));
                let mut ptr: *mut c_void = std::ptr::null_mut();
                let mut len = 0u32;
                if VerQueryValueW(block_ptr, &query, &mut ptr, &mut len).as_bool()
                    && !ptr.is_null()
                    && len > 1
                {
                    let text = std::slice::from_raw_parts(ptr as *const u16, len as usize);
                    let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
                    if let Some(name) = non_empty(String::from_utf16_lossy(&text[..end])) {
                        return Some(name);
                    }
                }
            }
        }
        None
    }
}
