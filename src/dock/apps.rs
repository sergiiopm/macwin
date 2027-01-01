//! Which apps are in the dock. The pinned ones (listed in %APPDATA%\macwin\dock.txt)
//! and those that have open windows, grouped as in the taskbar, by the "app identity"
//! (AppUserModelID) that each window sets. That way each profile of Chrome, for
//! instance, is a separate icon, with its picture.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{HWND, LPARAM, PROPERTYKEY, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Storage::EnhancedStorage::{
    PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand,
    PKEY_AppUserModel_RelaunchDisplayNameResource, PKEY_AppUserModel_RelaunchIconResource,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile, STGM_READ,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{
    IShellItem, IShellLinkW, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY, ShellExecuteW,
    ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetForegroundWindow, GetWindow, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW,
    SC_RESTORE, SMTO_ABORTIFHUNG, SW_MINIMIZE, SW_RESTORE, SW_SHOWNORMAL, SendMessageTimeoutW,
    SetForegroundWindow, ShowWindow, ShowWindowAsync, SwitchToThisWindow, WM_CLOSE,
    WM_SYSCOMMAND, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, w};

use crate::foreground::{NameCache, class_name, process_path, window_title};

/// Prefix in dock.txt of an app pinned with an identity and a command of its own (a
/// profile of Chrome, for instance), as `app:<id>\t<command>\t<name>\t<icon>`.
const APP_PREFIX: &str = "app:";

/// What to run to open the app.
#[derive(Clone, Debug, PartialEq)]
pub struct Launch {
    pub file: String,
    pub params: Option<String>,
}

impl Launch {
    fn file(file: &str) -> Self {
        Self { file: file.to_string(), params: None }
    }

    /// Splits a command line into program and arguments.
    fn parse(command: &str) -> Self {
        let command = command.trim();
        let params = |p: &str| Some(p.trim().to_string()).filter(|p| !p.is_empty());
        if let Some(rest) = command.strip_prefix('"') {
            if let Some(end) = rest.find('"') {
                return Self { file: rest[..end].to_string(), params: params(&rest[end + 1..]) };
            }
        }
        match command.split_once(' ') {
            Some((file, rest)) => Self { file: file.to_string(), params: params(rest) },
            None => Self::file(command),
        }
    }
}

/// One of the windows that would be in the taskbar.
#[derive(Clone)]
pub struct TaskWindow {
    pub hwnd: HWND,
    pub title: String,
    aumid: Option<String>,
    exe: Option<String>,
    /// What the app itself says to be "opened again" from the taskbar. Chrome fills it
    /// in for each profile, with the command of the profile, its name ("Ana - Chrome") and an icon
    /// with the picture of the profile.
    relaunch_command: Option<String>,
    relaunch_name: Option<String>,
    relaunch_icon: Option<String>,
}

/// An app pinned to the dock.
#[derive(Clone)]
pub struct Pinned {
    /// The line as it is in dock.txt.
    pub path: String,
    pub name: String,
    aumid: Option<String>,
    exe: Option<String>,
    icon: Option<String>,
    launch: Launch,
}

/// An icon of the dock.
pub struct AppEntry {
    pub name: String,
    pub pinned: Option<String>,
    pub windows: Vec<TaskWindow>,
    /// Where to take the icon from, in order of preference.
    pub icon_sources: Vec<String>,
    /// What to run to open a new window.
    pub launch: Option<Launch>,
    aumid: Option<String>,
    exe: Option<String>,
    relaunch_command: Option<String>,
}

fn same(a: &Option<String>, b: &Option<String>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    }
}

impl AppEntry {
    pub fn icon_key(&self) -> String {
        self.icon_sources.join("|")
    }

    /// Path that would be saved if this app were pinned.
    pub fn pin_path(&self) -> Option<String> {
        if let Some(path) = &self.pinned {
            return Some(path.clone());
        }
        let store_app = self.exe.as_deref().is_some_and(|e| e.ends_with("applicationframehost.exe"));
        match (&self.aumid, &self.relaunch_command, &self.exe) {
            // Store apps live in a container process, so they are pinned by their id.
            (Some(aumid), _, _) if store_app => Some(format!("shell:AppsFolder\\{aumid}")),
            // Apps that say how to open them again (profiles of Chrome…).
            (Some(aumid), Some(command), _) => Some(format!(
                "{APP_PREFIX}{aumid}\t{command}\t{}\t{}",
                self.name,
                self.icon_sources.first().cloned().unwrap_or_default()
            )),
            (_, _, Some(exe)) => Some(exe.clone()),
            (Some(aumid), None, None) => Some(format!("shell:AppsFolder\\{aumid}")),
            _ => None,
        }
    }
}

// ---------- List of pinned apps ----------

fn config_path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    Path::new(&base).join("macwin").join("dock.txt")
}

/// The first time, Explorer and whatever is pinned to the taskbar.
fn seed() -> Vec<String> {
    let mut paths = vec![r"C:\Windows\explorer.exe".to_string()];
    let appdata = std::env::var("APPDATA").unwrap_or_default();
    let pins = Path::new(&appdata)
        .join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar");
    if let Ok(dir) = std::fs::read_dir(pins) {
        let mut links: Vec<_> = dir
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
            .map(|e| {
                let created = e.metadata().and_then(|m| m.created()).ok();
                (created, e.path().to_string_lossy().into_owned())
            })
            .collect();
        links.sort();
        paths.extend(links.into_iter().map(|(_, p)| p));
    }
    paths
}

pub fn load_pinned_paths() -> Vec<String> {
    match std::fs::read_to_string(config_path()) {
        Ok(text) => text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(String::from)
            .collect(),
        Err(_) => {
            let paths = seed();
            save_pinned_paths(&paths);
            paths
        }
    }
}

pub fn save_pinned_paths(paths: &[String]) {
    let path = config_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut text = String::from(
        "# Apps kept in the dock of macwin, one per line and in order.\n\
         # An .exe, a .lnk shortcut or shell:AppsFolder\\<app id>.\n",
    );
    for p in paths {
        text.push_str(p);
        text.push('\n');
    }
    let _ = std::fs::write(path, text);
}

fn pwstr_to_string(p: windows::core::PWSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let s = unsafe { p.to_string().ok() };
    unsafe { CoTaskMemFree(Some(p.0 as *const c_void)) };
    s.filter(|s| !s.is_empty())
}

fn store_string(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<String> {
    unsafe {
        let mut value = store.GetValue(key).ok()?;
        let text = PropVariantToStringAlloc(&value).ok().and_then(pwstr_to_string);
        let _ = PropVariantClear(&mut value);
        text
    }
}

fn shell_display_name(path: &str) -> Option<String> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        pwstr_to_string(item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?)
    }
}

fn stem(path: &str) -> String {
    Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// "C:\...\Google Profile.ico,0" → "C:\...\Google Profile.ico".
fn icon_path(resource: &str) -> String {
    match resource.rsplit_once(',') {
        Some((path, index)) if index.trim().parse::<i32>().is_ok() => path.to_string(),
        _ => resource.to_string(),
    }
    .trim_start_matches('@')
    .to_string()
}

pub fn resolve_pinned(path: &str, names: &mut NameCache) -> Pinned {
    if let Some(rest) = path.strip_prefix(APP_PREFIX) {
        let mut parts = rest.split('\t');
        let aumid = parts.next().unwrap_or_default().to_string();
        let launch = Launch::parse(parts.next().unwrap_or_default());
        let name = parts.next().filter(|n| !n.is_empty()).map(String::from);
        let icon = parts.next().filter(|i| !i.is_empty()).map(String::from);
        return Pinned {
            path: path.into(),
            name: name.unwrap_or_else(|| stem(&launch.file)),
            exe: Some(launch.file.to_lowercase()),
            aumid: Some(aumid),
            icon,
            launch,
        };
    }
    let lower = path.to_lowercase();
    if lower.ends_with(".lnk") {
        let (exe, aumid) = unsafe {
            (|| -> Option<(Option<String>, Option<String>)> {
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
                link.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(path), STGM_READ).ok()?;
                let mut buf = [0u16; 1024];
                let exe = link
                    .GetPath(&mut buf, std::ptr::null_mut(), 0)
                    .ok()
                    .map(|_| {
                        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                        String::from_utf16_lossy(&buf[..end]).to_lowercase()
                    })
                    .filter(|s| !s.is_empty());
                let aumid = link
                    .cast::<IPropertyStore>()
                    .ok()
                    .and_then(|s| store_string(&s, &PKEY_AppUserModel_ID));
                Some((exe, aumid))
            })()
            .unwrap_or((None, None))
        };
        return Pinned { path: path.into(), name: stem(path), aumid, exe, icon: None, launch: Launch::file(path) };
    }
    if let Some(id) = path.strip_prefix("shell:AppsFolder\\") {
        let name = shell_display_name(path).unwrap_or_else(|| id.to_string());
        return Pinned {
            path: path.into(),
            name,
            aumid: Some(id.to_string()),
            exe: None,
            icon: None,
            launch: Launch::file(path),
        };
    }
    Pinned {
        path: path.into(),
        name: names.name_for_exe(path),
        aumid: None,
        exe: Some(lower),
        icon: None,
        launch: Launch::file(path),
    }
}

// ---------- Open windows ----------

fn is_task_window(hwnd: HWND, own_pid: u32) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || GetWindowTextLengthW(hwnd) == 0 {
            return false;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let app_window = ex & WS_EX_APPWINDOW.0 != 0;
        let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid());
        if !app_window && (owned || ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0) {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == own_pid {
            return false;
        }
        // Windows "hidden" by Windows (other desktops, suspended apps).
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return false;
        }
        !matches!(
            class_name(hwnd).as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        )
    }
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let list = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    list.push(hwnd);
    BOOL(1)
}

/// Name that the window asks to be opened again with (what an app sets with
/// `setAppDetails`), if it is a text and not a reference to a resource (`@…`).
pub(crate) fn relaunch_name(hwnd: HWND) -> Option<String> {
    let store = unsafe { SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd) }.ok()?;
    store_string(&store, &PKEY_AppUserModel_RelaunchDisplayNameResource).filter(|n| !n.starts_with('@'))
}

/// Name of a web page opened as an app (`chrome --app=…`, or installed from the browser), which
/// has a window of its own. It is the one it asks to be opened again with or, otherwise, its
/// title. `None` for the ordinary windows of the browser.
pub(crate) fn web_app_name(hwnd: HWND) -> Option<String> {
    let store = unsafe { SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd) }.ok()?;
    if !is_web_app(&store_string(&store, &PKEY_AppUserModel_ID)?) {
        return None;
    }
    relaunch_name(hwnd).or_else(|| Some(window_title(hwnd)).filter(|t| !t.trim().is_empty()))
}

/// Chromium builds the identity of an app with its address ("Chrome.localhost_/.chrome.Default")
/// or its id ("Chrome._crx_abc"), always with a low line. The one of a profile only has letters,
/// numbers and dots ("Chrome.UserData.Profile1").
fn is_web_app(aumid: &str) -> bool {
    aumid.contains('_')
}

/// Windows of apps, from the most recent (the topmost) to the oldest.
pub fn task_windows() -> Vec<TaskWindow> {
    let mut all: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize));
    }
    let own_pid = unsafe { GetCurrentProcessId() };
    all.into_iter()
        .filter(|&h| is_task_window(h, own_pid))
        .map(|hwnd| {
            let store = unsafe { SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd) }.ok();
            let prop = |key| store.as_ref().and_then(|s| store_string(s, key));
            TaskWindow {
                hwnd,
                title: window_title(hwnd),
                aumid: prop(&PKEY_AppUserModel_ID),
                exe: process_path(hwnd).map(|p| p.to_lowercase()),
                relaunch_command: prop(&PKEY_AppUserModel_RelaunchCommand),
                relaunch_name: prop(&PKEY_AppUserModel_RelaunchDisplayNameResource),
                relaunch_icon: prop(&PKEY_AppUserModel_RelaunchIconResource),
            }
        })
        .collect()
}

/// `macwin --list-windows` says what the dock sees of each window (to debug).
pub fn dump_windows() {
    for w in task_windows() {
        println!("{:?} \"{}\"", w.hwnd.0, w.title);
        println!("    exe:     {:?}", w.exe);
        println!("    aumid:   {:?}", w.aumid);
        println!("    command: {:?}", w.relaunch_command);
        println!("    name:    {:?}", w.relaunch_name);
        println!("    icon:    {:?}", w.relaunch_icon);
    }
}

/// Which icon of the dock takes this window.
///
/// 1. The one with its same app identity (that is how the profiles of Chrome are
///    told apart, as each one has its own).
/// 2. Otherwise, one of the same program without an identity of its own (Explorer
///    pinned as explorer.exe, for instance), or any of the same program if the
///    window does not have one either.
fn owner_of(entries: &[AppEntry], w: &TaskWindow) -> Option<usize> {
    if w.aumid.is_some() {
        if let Some(i) = entries.iter().position(|e| same(&e.aumid, &w.aumid)) {
            return Some(i);
        }
    }
    entries
        .iter()
        .position(|e| same(&e.exe, &w.exe) && (e.aumid.is_none() || w.aumid.is_none()))
}

/// "Ana (Work) - Chrome" → "Chrome · Work" and "Ana - Chrome" → "Chrome · Ana".
/// Other names, as they are.
fn profile_name(name: &str) -> String {
    let Some((who, app)) = name.rsplit_once(" - ") else {
        return name.to_string();
    };
    let profile = match (who.find('('), who.rfind(')')) {
        (Some(open), Some(close)) if open < close => &who[open + 1..close],
        _ => who,
    };
    format!("{app} · {profile}")
}

fn entry_for_window(w: TaskWindow, names: &mut NameCache) -> AppEntry {
    let is_store_app = w.exe.as_deref().is_some_and(|e| e.ends_with("applicationframehost.exe"));
    // The name is the one that the app gives to the profile ("Ana (Work) - Chrome") or,
    // otherwise, the one of the program.
    let name = w
        .relaunch_name
        .as_deref()
        .filter(|n| !n.starts_with('@'))
        .map(profile_name)
        .or_else(|| names.name_for(w.hwnd))
        .unwrap_or_else(|| w.title.clone());

    let mut icon_sources = Vec::new();
    icon_sources.extend(w.relaunch_icon.as_deref().map(icon_path));
    match (&w.aumid, &w.exe) {
        (Some(aumid), _) if is_store_app => icon_sources.push(format!("shell:AppsFolder\\{aumid}")),
        (_, Some(exe)) if !is_store_app => icon_sources.push(exe.clone()),
        _ => {}
    }

    let launch = match (&w.relaunch_command, &w.aumid, &w.exe) {
        (Some(command), _, _) => Some(Launch::parse(command)),
        (None, Some(aumid), _) if is_store_app => Some(Launch::file(&format!("shell:AppsFolder\\{aumid}"))),
        (None, _, Some(exe)) if !is_store_app => Some(Launch::file(exe)),
        _ => None,
    };

    AppEntry {
        name,
        pinned: None,
        icon_sources,
        launch,
        aumid: w.aumid.clone(),
        exe: w.exe.clone(),
        relaunch_command: w.relaunch_command.clone(),
        windows: vec![w],
    }
}

/// Joins pinned apps and windows. First the pinned ones in their order, and then the
/// open ones that are not, in order of appearance.
pub fn build(pinned: &[Pinned], windows: Vec<TaskWindow>, names: &mut NameCache) -> Vec<AppEntry> {
    let mut entries: Vec<AppEntry> = pinned
        .iter()
        .map(|p| {
            let mut icon_sources: Vec<String> = p.icon.iter().cloned().collect();
            if !p.path.starts_with(APP_PREFIX) {
                icon_sources.push(p.path.clone());
            }
            icon_sources.extend(p.exe.clone());
            AppEntry {
                name: p.name.clone(),
                pinned: Some(p.path.clone()),
                windows: Vec::new(),
                icon_sources,
                launch: Some(p.launch.clone()),
                aumid: p.aumid.clone(),
                exe: p.exe.clone(),
                relaunch_command: None,
            }
        })
        .collect();

    // Open apps that are not pinned are added in the order in which they were opened
    // (the oldest first), so that they do not dance when the window changes.
    for w in windows.into_iter().rev() {
        match owner_of(&entries, &w) {
            Some(i) => entries[i].windows.insert(0, w),
            None => entries.push(entry_for_window(w, names)),
        }
    }
    entries
}

// ---------- Actions ----------

pub fn launch(launch: &Launch) {
    let params = launch.params.as_deref().map(HSTRING::from);
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(launch.file.as_str()),
            params.as_ref().map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
            None,
            SW_SHOWNORMAL,
        );
    }
}

pub fn focus(hwnd: HWND) {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            restore(hwnd);
        }
        // This is usually enough, because the click on the dock gives us permission to
        // change the foreground. If Windows refuses, plan B.
        if !SetForegroundWindow(hwnd).as_bool() {
            SwitchToThisWindow(hwnd, true);
        }
        if GetForegroundWindow() != hwnd {
            crate::log::log(&format!(
                "the dock could not bring to the front {} \"{}\" of {:?} (minimized: {})",
                class_name(hwnd),
                window_title(hwnd),
                process_path(hwnd),
                IsIconic(hwnd).as_bool(),
            ));
        }
    }
}

/// Restores like the Windows taskbar, with `SC_RESTORE`. With `ShowWindow`, a
/// permission prompt that was waiting (consent.exe, the one that blinks in the
/// taskbar) did not open from the dock, and it did from the taskbar. Besides, with a
/// time limit, an app that hangs does not block the dock, which `ShowWindow` does.
unsafe fn restore(hwnd: HWND) {
    let sent = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_SYSCOMMAND,
            WPARAM(SC_RESTORE as usize),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            200,
            None,
        )
    };
    if sent.0 == 0 {
        let _ = unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
    }
}

pub fn minimize(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_MINIMIZE);
    }
}

pub fn close(hwnd: HWND) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_CLOSE, Default::default(), Default::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_relaunch_commands() {
        let l = Launch::parse(r#""C:\Program Files\Google\Chrome\Application\chrome.exe" --profile-directory="Profile 1""#);
        assert_eq!(l.file, r"C:\Program Files\Google\Chrome\Application\chrome.exe");
        assert_eq!(l.params.as_deref(), Some(r#"--profile-directory="Profile 1""#));
        assert_eq!(Launch::parse("notepad.exe"), Launch::file("notepad.exe"));
    }

    #[test]
    fn shortens_chrome_profile_names() {
        assert_eq!(profile_name("Ana (Work) - Chrome"), "Chrome · Work");
        assert_eq!(profile_name("Ana - Chrome"), "Chrome · Ana");
        assert_eq!(profile_name("Spotify"), "Spotify");
    }

    #[test]
    fn tells_web_apps_from_browser_profiles() {
        for app in ["Chrome.localhost_/.chrome.Default", "Chrome._crx_abcdef", "MSEdge.example.com_/.Default"] {
            assert!(is_web_app(app), "{app}");
        }
        for profile in ["Chrome", "Chrome.UserData.Profile1", "Brave.UserData.Profile1"] {
            assert!(!is_web_app(profile), "{profile}");
        }
    }

    #[test]
    fn strips_the_icon_index() {
        assert_eq!(icon_path(r"C:\x\Google Profile.ico,0"), r"C:\x\Google Profile.ico");
        assert_eq!(icon_path(r"C:\x\app.exe"), r"C:\x\app.exe");
    }

    fn window(aumid: Option<&str>, exe: &str) -> TaskWindow {
        TaskWindow {
            hwnd: HWND::default(),
            title: String::new(),
            aumid: aumid.map(String::from),
            exe: Some(exe.into()),
            relaunch_command: None,
            relaunch_name: None,
            relaunch_icon: None,
        }
    }

    fn entry(aumid: Option<&str>, exe: &str) -> AppEntry {
        AppEntry {
            name: String::new(),
            pinned: None,
            windows: Vec::new(),
            icon_sources: Vec::new(),
            launch: None,
            aumid: aumid.map(String::from),
            exe: Some(exe.into()),
            relaunch_command: None,
        }
    }

    #[test]
    fn chrome_profiles_get_their_own_icon() {
        let entries = vec![entry(Some("Chrome"), "chrome.exe"), entry(None, "explorer.exe")];
        assert_eq!(owner_of(&entries, &window(Some("Chrome"), "chrome.exe")), Some(0));
        assert_eq!(owner_of(&entries, &window(Some("Chrome.UserData.Profile1"), "chrome.exe")), None);
        // A pinned program without an identity of its own keeps its windows.
        assert_eq!(owner_of(&entries, &window(Some("Microsoft.Windows.Explorer"), "explorer.exe")), Some(1));
    }
}
