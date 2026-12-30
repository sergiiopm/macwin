#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! macwin puts a top bar and a dock like those of macOS on Windows.
//! Win+Shift+B turns it on and off, and a right click on the bar opens its menu.
//!
//! There is one bar for each monitor. What they share (clock, CPU, active app…)
//! lives in `App`, and each `Bar` only has its window, its drawing and its
//! highlight. An invisible window (`main`) keeps the timers, the shortcut and the
//! messages from Windows, so that nothing depends on a particular bar (they are
//! created and destroyed as monitors come and go).

mod appbar;
mod audio;
mod backdrop;
mod city;
mod clock;
mod devenv;
mod dock;
mod foreground;
mod glassmenu;
mod i18n;
mod launcher;
mod log;
mod network;
mod render;
mod settings;
mod startup;
mod style;
mod switches;
mod sysinfo;
mod taskbar;
mod theme;
mod weather;

use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, TRUE,
    WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, MonitorFromRect, PAINTSTRUCT,
};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationInvokePattern, UIA_InvokePatternId,
};
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN, RegisterHotKey, SendInput, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
    UnregisterHotKey, VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_SHIFT,
};
use windows::Win32::UI::Shell::{ABN_FULLSCREENAPP, ABN_POSCHANGED};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE,
    EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND,
    EnumWindows, FindWindowW, GWL_EXSTYLE, GetCursorPos, GetForegroundWindow, GetMessageW,
    GetWindowDisplayAffinity, GetWindowLongPtrW, GetWindowRect, IDC_ARROW, IsIconic,
    IsWindowVisible, SWP_NOZORDER, KillTimer, LoadCursorW, MA_NOACTIVATE,
    MONITORINFOF_PRIMARY, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SetTimer, SetWindowPos, ShowWindow, TranslateMessage, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
    WM_ACTIVATE, WM_APP, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ERASEBKGND,
    WM_HOTKEY, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    PBT_APMRESUMEAUTOMATIC, WM_ENDSESSION, WM_POWERBROADCAST, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMECHANGE, WM_TIMER,
    WM_WINDOWPOSCHANGED, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, Result, w};

use i18n::t;
use render::Item;
use style::Style;

const HOTKEY_TOGGLE: i32 = 1;
const TIMER_CLOCK: usize = 1;
const TIMER_STATS: usize = 2;
const TIMER_TRAY: usize = 3;
const TIMER_TRAY_RESTORE: usize = 4;
/// Looks at the environments again shortly after closing one.
const TIMER_DEV_REFRESH: usize = 5;
/// While an environment started from the bar gets ready, every second, to open
/// the browser as soon as it answers.
const TIMER_DEV_LAUNCH: usize = 6;
/// Next download of the weather.
const TIMER_WEATHER: usize = 7;
/// While an environment that is being restarted finishes closing.
const TIMER_DEV_RESTART: usize = 8;
const DEV_RESTART_EVERY_MS: u32 = 100;
/// If it has not closed by then, it is not started again.
const DEV_RESTART_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// How often the weather is updated, and when to try again if it fails.
const WEATHER_EVERY_MS: u32 = 15 * 60 * 1000;
const WEATHER_RETRY_MS: u32 = 2 * 60 * 1000;
/// Without an update for this long, it is not shown any more.
const WEATHER_STALE: std::time::Duration = std::time::Duration::from_secs(2 * 3600);
/// How long to wait for an environment that has just been started to answer.
const LAUNCH_TIMEOUT_SECS: u64 = 120;
const STATS_INTERVAL_MS: u32 = 2_000;
/// The network is looked at every 3 turns of the stats timer (6 s).
const NETWORK_EVERY: u32 = 3;
/// And the development environments every 2 turns (4 s).
const DEV_EVERY: u32 = 2;
const WM_APPBAR: u32 = WM_APP + 1;
const MENU_TOGGLE: i32 = 100;
const MENU_EXIT: i32 = 101;
const MENU_DOCK_AUTOHIDE: i32 = 102;
const MENU_HIDE_TASKBAR: i32 = 103;
const MENU_CITY: i32 = 104;
const MENU_LANGUAGE: i32 = 105;
const MENU_STARTUP: i32 = 106;
const MENU_STYLE_BASE: i32 = 200;
// Menu of environments, 300 + 10·environment + action (0 close, 1 folder, 2-5
// ports, 6 saved address, 7 restart).
const MENU_DEV_ALL: i32 = 298;
const MENU_DEV_WSL: i32 = 299;
const MENU_DEV_BASE: i32 = 300;
const MENU_DEV_PORTS: usize = 4;
const MENU_DEV_URL: i32 = 6;
const MENU_DEV_RESTART: i32 = 7;
// Environments that can be started, 1000 + position in the list.
const MENU_LAUNCH_OTHER: i32 = 999;
const MENU_LAUNCH_BASE: i32 = 1000;
// Switches of your own, 2000 + position in the list.
const MENU_SWITCH_BASE: i32 = 2000;
// Options of a project (right click).
const MENU_PROJECT_START: i32 = 1;
const MENU_PROJECT_PIN: i32 = 2;
const MENU_PROJECT_FOLDER: i32 = 3;
const MENU_PROJECT_EDIT: i32 = 4;
const MENU_PROJECT_REMOVE: i32 = 5;
const MENU_PROJECT_CLOSE: i32 = 6;
const MENU_PROJECT_RESTART: i32 = 7;
/// The pin of Segoe Fluent Icons, for a pinned environment.
const GLYPH_PIN: char = '\u{E718}';

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static DOCK_HWND: AtomicIsize = AtomicIsize::new(0);
/// The bars that are alive, to give their strip back if the program dies.
static BAR_HWNDS: Mutex<Vec<isize>> = Mutex::new(Vec::new());

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

// ---------- Monitors ----------

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Monitor {
    pub rect: RECT,
    pub dpi: u32,
    pub primary: bool,
}

fn monitor_info(monitor: HMONITOR) -> Monitor {
    unsafe {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        Monitor { rect: info.rcMonitor, dpi: dpi_x, primary: info.dwFlags & MONITORINFOF_PRIMARY != 0 }
    }
}

unsafe extern "system" fn collect_monitor(monitor: HMONITOR, _dc: HDC, _rect: *mut RECT, list: LPARAM) -> BOOL {
    let list = unsafe { &mut *(list.0 as *mut Vec<Monitor>) };
    list.push(monitor_info(monitor));
    TRUE
}

/// All the monitors, the primary one first.
pub fn monitors() -> Vec<Monitor> {
    let mut list: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(collect_monitor), LPARAM(&mut list as *mut _ as isize));
    }
    list.sort_by_key(|m| !m.primary);
    list
}

pub fn primary_monitor() -> (RECT, u32) {
    let m = monitor_info(unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) });
    (m.rect, m.dpi)
}

pub fn monitor_of_rect(rect: &RECT) -> Monitor {
    monitor_info(unsafe { MonitorFromRect(rect, MONITOR_DEFAULTTONEAREST) })
}

/// Presses a key combination (all down, and then up in reverse).
fn send_keys(keys: &[VIRTUAL_KEY]) {
    let input = |vk, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() } },
    };
    let mut inputs: Vec<INPUT> = keys.iter().map(|&k| input(k, KEYBD_EVENT_FLAGS(0))).collect();
    inputs.extend(keys.iter().rev().map(|&k| input(k, KEYEVENTF_KEYUP)));
    unsafe {
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

fn key(c: char) -> VIRTUAL_KEY {
    VIRTUAL_KEY(c as u16)
}

/// Is this window a real app (a game, a video, a presentation) and not a layer
/// of some tool?
///
/// Windows also says "full screen" for transparent layers that cover the screen,
/// like those of the Snipping Tool when choosing an area or recording. If we
/// listened to it, the bar and the dock would disappear from the recording.
fn is_real_app_window(hwnd: HWND) -> bool {
    let exe = foreground::process_path(hwnd).unwrap_or_default().to_lowercase();
    let stem = std::path::Path::new(&exe)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    const CAPTURE_TOOLS: [&str; 6] =
        ["snippingtool", "screenclippinghost", "screensketch", "sharex", "screentogif", "lightshot"];
    if CAPTURE_TOOLS.contains(&stem.as_str()) || stem == "macwin" {
        return false;
    }
    if matches!(foreground::class_name(hwnd).as_str(), "Progman" | "WorkerW") {
        return false;
    }
    let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    let overlay = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_NOREDIRECTIONBITMAP.0;
    if ex & WS_EX_TOPMOST.0 != 0 && ex & overlay != 0 {
        return false;
    }
    // Windows that hide from captures always belong to tools.
    let mut affinity = 0u32;
    if unsafe { GetWindowDisplayAffinity(hwnd, &mut affinity) }.is_ok() && affinity != 0 {
        return false;
    }
    true
}

unsafe extern "system" fn collect_window(hwnd: HWND, list: LPARAM) -> BOOL {
    let list = unsafe { &mut *(list.0 as *mut Vec<HWND>) };
    list.push(hwnd);
    TRUE
}

/// The app that really fills the whole monitor, if there is one (the topmost).
///
/// Looking at the active window is not enough, because when the message comes, another
/// one may be active (whatever was in front when the recording started).
fn fullscreen_window_on(monitor: &RECT) -> Option<HWND> {
    let mut windows: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect_window), LPARAM(&mut windows as *mut _ as isize));
    }
    windows.into_iter().find(|&hwnd| unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        // "Visible" but hidden by Windows (like TextInputHost, the one of the touch
        // keyboard, which always fills the screen).
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut std::ffi::c_void,
            size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        let covers = r.left <= monitor.left
            && r.top <= monitor.top
            && r.right >= monitor.right
            && r.bottom >= monitor.bottom;
        covers && is_real_app_window(hwnd)
    })
}

// ---------- A bar (one for each monitor) ----------

struct Bar {
    hwnd: HWND,
    monitor: Monitor,
    registered: bool,
    renderer: render::Renderer,
    hover: Option<Item>,
    tracking: bool,
    /// There is a full screen app on its monitor, so it steps aside.
    fullscreen: bool,
}

impl Bar {
    fn create(instance: HINSTANCE, monitor: Monitor, style: Style, light: bool) -> Result<Self> {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                w!("MacwinBar"),
                w!("macwin"),
                WS_POPUP,
                monitor.rect.left,
                monitor.rect.top,
                10,
                10,
                None,
                None,
                Some(instance),
                None,
            )?;
            backdrop::init(hwnd);
            backdrop::apply(hwnd, style, light);
            BAR_HWNDS.lock().unwrap().push(hwnd.0 as isize);
            Ok(Self {
                hwnd,
                monitor,
                registered: false,
                renderer: render::Renderer::new()?,
                hover: None,
                tracking: false,
                fullscreen: false,
            })
        }
    }

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn place(&mut self) {
        // The DPI may have changed (a new scale in Settings).
        self.monitor = monitor_of_rect(&self.monitor.rect);
        let dpi = self.monitor.dpi;
        let height = (render::BAR_HEIGHT * dpi as f32 / 96.0).round() as i32;
        if !self.registered {
            self.registered = appbar::register(self.hwnd, WM_APPBAR);
        }
        let rc = appbar::set_pos(self.hwnd, self.monitor.rect, height);
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        unsafe {
            // It is "always on top" since it was created. Here it only moves, without
            // going over other windows like it (the selector of the Snipping Tool, for
            // instance, has to stay above).
            let _ = SetWindowPos(self.hwnd, None, rc.left, rc.top, w, h, SWP_NOACTIVATE | SWP_NOZORDER);
        }
        self.renderer.resize(w as u32, h as u32, dpi);
        self.invalidate();
    }

    fn show(&mut self) {
        self.place();
        if !self.fullscreen {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        }
    }

    fn hide(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        if self.registered {
            appbar::remove(self.hwnd);
            self.registered = false;
        }
    }

    fn destroy(&mut self) {
        self.hide();
        BAR_HWNDS.lock().unwrap().retain(|&h| h != self.hwnd.0 as isize);
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

// ---------- The app ----------

struct App {
    /// Invisible window for the timers, the shortcut and the messages from Windows.
    main: HWND,
    instance: HINSTANCE,
    /// The user has it turned on (Win+Shift+B).
    enabled: bool,
    bars: Vec<Bar>,
    taskbar_created_msg: u32,
    stats_tick: u32,
    state: render::BarState,
    names: foreground::NameCache,
    cpu: sysinfo::CpuMeter,
    network: network::NetworkMonitor,
    audio: Option<audio::AudioMonitor>,
    dock: Option<dock::Dock>,
    /// Hide the Windows taskbar while macwin is on.
    hide_taskbar: bool,
    /// Accessibility interface, to press the arrow of the tray.
    uia: Option<IUIAutomation>,
    tray_polls: u32,
    /// Window that was active before opening the tray panel.
    tray_return_to: Option<HWND>,
    /// The window that the bar has for the one in front.
    front: HWND,
    dev_scanner: devenv::Scanner,
    dev: devenv::Snapshot,
    /// Environments that it knows how to start.
    launcher: launcher::Catalog,
    /// Started from the bar and not answering yet.
    launches: Vec<PendingLaunch>,
    /// Environments that are closing to start again.
    restarts: Vec<PendingRestart>,
    /// Started from the bar a moment ago. They count from the start (otherwise,
    /// once nobody waits for them, they would leave the bar until they reach the
    /// minimum age of `devenv`).
    launched: Vec<(std::path::PathBuf, std::time::Instant)>,
    /// When the weather that is shown arrived.
    weather_at: Option<std::time::Instant>,
}

/// An environment that is being restarted.
struct PendingRestart {
    project: launcher::Project,
    /// What was closed. Its ports are free when all of it is gone.
    closing: Vec<devenv::ProcId>,
    deadline: std::time::Instant,
}

/// An environment that has just been started. It opens in the browser when it answers.
struct PendingLaunch {
    dir: std::path::PathBuf,
    url: String,
    deadline: std::time::Instant,
}

/// Access to the state. `None` if it is already borrowed (a message sent
/// synchronously while we were handling another one).
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| {
        let mut guard = cell.try_borrow_mut().ok()?;
        guard.as_mut().map(f)
    })
}

impl App {
    fn invalidate_all(&self) {
        self.bars.iter().for_each(Bar::invalidate);
    }

    fn bar_index(&self, hwnd: HWND) -> Option<usize> {
        self.bars.iter().position(|b| b.hwnd == hwnd)
    }

    /// One bar for each monitor (at the start and when the monitors change).
    fn rebuild_bars(&mut self) {
        for bar in &mut self.bars {
            bar.destroy();
        }
        self.bars.clear();
        for monitor in monitors() {
            match Bar::create(self.instance, monitor, self.state.style, self.state.light) {
                Ok(mut bar) => {
                    if self.enabled {
                        bar.show();
                    }
                    self.bars.push(bar);
                }
                Err(e) => log::log(&format!("bar: {e}")),
            }
        }
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if enabled {
            self.bars.iter_mut().for_each(Bar::show);
            self.update_clock();
            self.stats_tick = 0;
            self.update_stats();
            self.update_volume();
            weather::fetch_async(self.main);
            self.on_foreground(unsafe { GetForegroundWindow() });
            unsafe {
                SetTimer(Some(self.main), TIMER_STATS, STATS_INTERVAL_MS, None);
            }
            if self.hide_taskbar {
                taskbar::hide();
            }
            if let Some(dock) = &mut self.dock {
                dock.show();
            }
        } else {
            taskbar::restore();
            // When it is off it costs nothing, not even timers.
            unsafe {
                let _ = KillTimer(Some(self.main), TIMER_STATS);
                let _ = KillTimer(Some(self.main), TIMER_CLOCK);
                let _ = KillTimer(Some(self.main), TIMER_WEATHER);
            }
            self.bars.iter_mut().for_each(Bar::hide);
            if let Some(dock) = &mut self.dock {
                dock.hide();
            }
        }
    }

    fn set_hide_taskbar(&mut self, hide: bool) {
        self.hide_taskbar = hide;
        settings::set_bool("hide_taskbar", hide);
        if !self.enabled {
            return;
        }
        if hide {
            taskbar::hide();
        } else {
            taskbar::restore();
        }
    }

    fn set_dock_autohide(&mut self, autohide: bool) {
        settings::set_bool("dock_autohide", autohide);
        if let Some(dock) = &mut self.dock {
            dock.set_autohide(autohide);
        }
    }

    fn menu_state(&self) -> MenuState {
        MenuState {
            style: self.state.style,
            dock_autohide: self.dock.as_ref().is_some_and(|d| d.autohide()),
            hide_taskbar: self.hide_taskbar,
            startup: startup::enabled(),
            city: city::City::saved().map(|c| c.name),
            light: self.state.light,
        }
    }

    fn apply_look(&mut self) {
        for bar in &self.bars {
            backdrop::apply(bar.hwnd, self.state.style, self.state.light);
        }
        if let Some(dock) = &mut self.dock {
            dock.set_look(self.state.style, self.state.light);
        }
        self.invalidate_all();
    }

    fn set_style(&mut self, style: Style) {
        self.state.style = style;
        style.save();
        self.apply_look();
    }

    /// Windows has switched between light and dark mode.
    fn on_theme_changed(&mut self) {
        let light = theme::is_light();
        if light != self.state.light {
            self.state.light = light;
            self.apply_look();
        }
    }

    fn update_clock(&mut self) {
        let text = clock::now_text();
        if text != self.state.clock {
            self.state.clock = text;
            self.invalidate_all();
        }
        unsafe {
            SetTimer(Some(self.main), TIMER_CLOCK, clock::ms_to_next_minute(), None);
        }
    }

    fn update_stats(&mut self) {
        let cpu = self.cpu.sample().or(self.state.cpu);
        let ram = sysinfo::memory_load();
        let mut changed = cpu != self.state.cpu || ram != self.state.ram;
        self.state.cpu = cpu;
        self.state.ram = ram;
        if self.stats_tick % NETWORK_EVERY == 0 {
            let net = self.network.status();
            changed |= net != self.state.net;
            self.state.net = net;
        }
        if self.stats_tick % DEV_EVERY == 0 {
            self.refresh_dev();
        }
        self.stats_tick = self.stats_tick.wrapping_add(1);
        if changed {
            self.invalidate_all();
        }
    }

    fn refresh_dev(&mut self) {
        self.launched.retain(|(_, at)| at.elapsed() < std::time::Duration::from_secs(30));
        self.dev_scanner.eager = self.launched.iter().map(|(dir, _)| dir.clone()).collect();
        self.dev = self.dev_scanner.scan();
        self.launcher.learn(&self.dev.envs);
        self.check_launches();
        let count = self.dev.count();
        if count != self.state.dev {
            self.state.dev = count;
            self.invalidate_all();
        }
    }

    /// What it takes to open the menu of environments under its icon in bar `i`.
    fn dev_menu_request(&mut self, i: usize) -> Option<DevMenu> {
        self.refresh_dev();
        let bar = &self.bars[i];
        let r = bar.renderer.item_rect(Item::Dev)?;
        let mut window = RECT::default();
        unsafe { GetWindowRect(bar.hwnd, &mut window).ok()? };
        let scale = bar.monitor.dpi as f32 / 96.0;
        let at = POINT {
            x: window.left + (r.left * scale).round() as i32,
            y: window.top + (render::BAR_HEIGHT * scale).round() as i32 + 2,
        };
        self.launcher.refresh();
        let known: Vec<_> = self.dev.envs.iter().map(|e| self.launcher.get(&e.dir).cloned()).collect();
        let again = self.dev.envs.iter().zip(&known).map(|(e, p)| launcher::again(e, p.as_ref())).collect();
        let idle = self.launcher.idle(&self.dev.envs);
        let switches = switches::load();
        Some(DevMenu { snapshot: self.dev.clone(), known, again, idle, switches, at, light: self.state.light })
    }

    fn dev_action(&mut self, action: DevAction, snapshot: &devenv::Snapshot) {
        match action {
            DevAction::CloseAll => {
                for env in &snapshot.envs {
                    devenv::kill(env);
                }
            }
            DevAction::Close(index) => {
                if let Some(env) = snapshot.envs.get(index) {
                    devenv::kill(env);
                }
            }
            DevAction::Restart(index, project) => {
                if let Some(env) = snapshot.envs.get(index) {
                    self.restart_project(env, project);
                }
            }
            DevAction::Wsl => devenv::shutdown_wsl(),
            DevAction::Open(target) => {
                shell_open(&target);
                return;
            }
            DevAction::Start(project) => self.start_project(&project, true),
            DevAction::StartFolder(folder) => {
                let project = self.launcher.add(&folder);
                if project.command.is_empty() {
                    // Nobody knows how to start it, so the command is written by hand.
                    log::log(&format!("no command for {}, projects.txt opens to write it", folder.display()));
                    shell_open(&launcher::Catalog::path().to_string_lossy());
                } else if !snapshot.envs.iter().any(|e| e.dir == project.dir) {
                    self.start_project(&project, true);
                }
            }
            DevAction::Pin(dir, on) => self.launcher.set_pinned(&dir, on),
            DevAction::Remove(dir) => self.launcher.remove(&dir),
            DevAction::Edit => {
                shell_open(&launcher::Catalog::path().to_string_lossy());
                return;
            }
        }
        // What has been closed takes a moment to leave the list.
        self.refresh_dev();
        unsafe {
            SetTimer(Some(self.main), TIMER_DEV_REFRESH, 1_500, None);
        }
    }

    /// Closes an environment and, once it is gone, starts it again.
    fn restart_project(&mut self, env: &devenv::Env, project: launcher::Project) {
        self.restarts.retain(|r| r.project.dir != project.dir);
        self.restarts.push(PendingRestart {
            project,
            closing: devenv::kill(env),
            deadline: std::time::Instant::now() + DEV_RESTART_TIMEOUT,
        });
        unsafe {
            SetTimer(Some(self.main), TIMER_DEV_RESTART, DEV_RESTART_EVERY_MS, None);
        }
    }

    /// Starts what was closed to be restarted and is already gone. Before that its ports
    /// are still taken, and many servers would move to the next one.
    fn check_restarts(&mut self) {
        for r in std::mem::take(&mut self.restarts) {
            if !devenv::any_alive(&r.closing) {
                // Its page is already open in the browser.
                self.start_project(&r.project, false);
            } else if std::time::Instant::now() < r.deadline {
                self.restarts.push(r);
            } else {
                log::log(&format!("not restarted, it did not close: {}", r.project.dir.display()));
            }
        }
        if self.restarts.is_empty() {
            unsafe {
                let _ = KillTimer(Some(self.main), TIMER_DEV_RESTART);
            }
        }
    }

    /// With `browse`, its address opens in the browser when it answers.
    fn start_project(&mut self, project: &launcher::Project, browse: bool) {
        if let Err(e) = launcher::start(project) {
            log::log(&format!("{} could not be started: {e}", project.cwd.display()));
            return;
        }
        self.launched.retain(|(dir, _)| *dir != project.dir);
        self.launched.push((project.dir.clone(), std::time::Instant::now()));
        self.launches.retain(|l| l.dir != project.dir);
        if !browse {
            return;
        }
        self.launches.push(PendingLaunch {
            dir: project.dir.clone(),
            url: project.url.clone(),
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(LAUNCH_TIMEOUT_SECS),
        });
        unsafe {
            SetTimer(Some(self.main), TIMER_DEV_LAUNCH, 1_000, None);
        }
    }

    /// Opens in the browser the environments that were just started and already
    /// answer. It takes their saved address as soon as its port listens or, without one,
    /// the first port that they open.
    fn check_launches(&mut self) {
        if self.launches.is_empty() {
            return;
        }
        let listening: Vec<u16> = if self.launches.iter().any(|l| !l.url.is_empty()) {
            devenv::listening_ports().into_iter().map(|(_, port)| port).collect()
        } else {
            Vec::new()
        };
        let now = std::time::Instant::now();
        let envs = &self.dev.envs;
        self.launches.retain(|l| {
            let running = envs.iter().find(|e| e.dir == l.dir);
            let ready = if l.url.is_empty() {
                running.and_then(|e| e.ports.first()).map(|p| format!("http://localhost:{p}"))
            } else {
                launcher::url_port(&l.url)
                    .filter(|p| running.is_some() && listening.contains(p))
                    .map(|_| l.url.clone())
            };
            if let Some(url) = ready {
                log::log(&format!("environment ready: {} → {url}", l.dir.display()));
                shell_open(&url);
                return false;
            }
            if now >= l.deadline {
                log::log(&format!("the environment did not answer in time: {}", l.dir.display()));
                return false;
            }
            true
        });
        if self.launches.is_empty() {
            unsafe {
                let _ = KillTimer(Some(self.main), TIMER_DEV_LAUNCH);
            }
        }
    }

    /// Another city, or none.
    fn on_city_changed(&mut self) {
        self.weather_at = None;
        if self.state.weather.take().is_some() {
            self.invalidate_all();
        }
        if self.enabled {
            unsafe {
                let _ = KillTimer(Some(self.main), TIMER_WEATHER);
            }
            weather::fetch_async(self.main);
        }
    }

    /// The menus are written each time they open. What is already on the screen is not.
    fn on_language_changed(&mut self) {
        self.names = foreground::NameCache::default();
        if let Some(dock) = &mut self.dock {
            dock.rename();
        }
        self.update_clock();
        self.front = HWND::default();
        self.recheck_foreground();
    }

    /// A download of the weather has ended (well or badly).
    fn on_weather(&mut self) {
        let fresh = weather::take();
        let next = match fresh {
            Some(w) => {
                self.weather_at = Some(std::time::Instant::now());
                if self.state.weather != Some(w) {
                    self.state.weather = Some(w);
                    self.invalidate_all();
                }
                WEATHER_EVERY_MS
            }
            None => {
                let stale = self.weather_at.is_none_or(|at| at.elapsed() > WEATHER_STALE);
                if stale && self.state.weather.take().is_some() {
                    self.invalidate_all();
                }
                WEATHER_RETRY_MS
            }
        };
        if self.enabled {
            unsafe {
                SetTimer(Some(self.main), TIMER_WEATHER, next, None);
            }
        }
    }

    fn update_volume(&mut self) {
        let volume = self.audio.as_ref().and_then(|a| a.status());
        if volume != self.state.volume {
            self.state.volume = volume;
            self.invalidate_all();
        }
    }

    /// Windows does not always say that full screen is over (some games never do),
    /// and the bar and the dock stayed hidden. So every time that the active window
    /// changes, we check whether something still fills the monitor.
    fn recheck_fullscreen(&mut self) {
        for i in 0..self.bars.len() {
            let monitor = self.bars[i].monitor.rect;
            let hidden = self.bars[i].fullscreen || self.dock_fullscreen_on(&monitor);
            if hidden && fullscreen_window_on(&monitor).is_none() {
                self.on_fullscreen(i, false);
            }
        }
    }

    fn dock_fullscreen_on(&self, monitor: &RECT) -> bool {
        self.dock.as_ref().is_some_and(|d| d.monitor() == *monitor && d.is_fullscreen())
    }

    /// An app that comes to the front for an instant and closes does not always say that it
    /// has given the front back, and its name would stay in the bar. This is for asking now
    /// and then, also for its title, whose changes can get lost too. Our own menus do not
    /// count.
    fn recheck_foreground(&mut self) {
        let front = unsafe { GetForegroundWindow() };
        if foreground::is_ours(front) {
            return;
        }
        if front != self.front {
            self.on_foreground(front);
        } else {
            self.update_name();
        }
    }

    fn on_foreground(&mut self, hwnd: HWND) {
        self.front = hwnd;
        self.recheck_fullscreen();
        if hwnd.is_invalid() || self.bar_index(hwnd).is_some() {
            return;
        }
        if let Some(dock) = &self.dock {
            dock.on_foreground(hwnd);
        }
        self.update_name();
    }

    /// Puts in the bar the name of the app in front, with its notice if it has one.
    fn update_name(&mut self) {
        if let Some(name) = self.names.label_for(self.front) {
            if name != self.state.app_name {
                self.state.app_name = name;
                self.invalidate_all();
            }
        }
    }

    fn on_mouse_move(&mut self, i: usize, lparam: LPARAM) {
        let bar = &mut self.bars[i];
        let scale = 96.0 / bar.monitor.dpi as f32;
        let x = (lparam.0 & 0xFFFF) as i16 as f32 * scale;
        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 * scale;
        let hover = bar.renderer.hit_test(x, y);
        if hover != bar.hover {
            bar.hover = hover;
            bar.invalidate();
        }
        if !bar.tracking {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: bar.hwnd,
                dwHoverTime: 0,
            };
            bar.tracking = unsafe { TrackMouseEvent(&mut tme).is_ok() };
        }
    }

    fn on_click(&mut self, i: usize) {
        match self.bars[i].hover {
            Some(Item::Logo) => send_keys(&[VK_LWIN]),
            // Quick settings of Windows (network, volume…).
            Some(Item::Network | Item::Volume) => send_keys(&[VK_LWIN, key('A')]),
            // Notification centre, with the calendar.
            Some(Item::Clock) => send_keys(&[VK_LWIN, key('N')]),
            Some(Item::Weather) => shell_open("msnweather://forecast"),
            Some(Item::Stats) => send_keys(&[VK_CONTROL, VK_SHIFT, VK_ESCAPE]),
            Some(Item::Tray) => self.toggle_tray(),
            // Opens a menu. `bar_message` handles it, outside of `with_app`.
            Some(Item::Dev) | None => {}
        }
    }

    /// The arrow of the hidden icons opens (or closes) the panel of Windows.
    ///
    /// Win+B moves the focus to the "Show Hidden Icons" button of the taskbar. Once
    /// it is there, it is pressed through the accessibility interface (see
    /// `poll_tray`). Enter is never sent blindly, because if the focus did not get there,
    /// the app in front of you would receive it.
    fn toggle_tray(&mut self) {
        // With the panel open, the active window is its own (from Explorer), and a click
        // on the arrow closes it.
        let fg = unsafe { GetForegroundWindow() };
        let fg_exe = foreground::process_path(fg).unwrap_or_default().to_lowercase();
        let fg_class = foreground::class_name(fg);
        let shell_popup = fg_exe.ends_with("\\explorer.exe")
            && !matches!(fg_class.as_str(), "CabinetWClass" | "Progman" | "WorkerW" | "Shell_TrayWnd");
        if shell_popup {
            send_keys(&[VK_ESCAPE]);
            // The focus would stay in the taskbar (hidden), so it goes back to the window
            // that you had active as soon as the panel closes.
            unsafe {
                SetTimer(Some(self.main), TIMER_TRAY_RESTORE, 80, None);
            }
            return;
        }
        self.tray_return_to =
            Some(fg).filter(|h| !h.is_invalid() && !taskbar::is_tray(*h) && fg_class != "Progman");
        send_keys(&[VK_LWIN, key('B')]);
        self.tray_polls = 0;
        unsafe {
            SetTimer(Some(self.main), TIMER_TRAY, 30, None);
        }
    }

    fn poll_tray(&mut self) {
        self.tray_polls += 1;
        let done = self.invoke_tray_button() || self.tray_polls >= 17;
        if done {
            unsafe {
                let _ = KillTimer(Some(self.main), TIMER_TRAY);
            }
            if self.tray_polls >= 17 {
                log::log("the arrow of the tray did not get the focus, so the panel does not open");
            }
        }
    }

    /// If the focus is on "Show Hidden Icons", presses it. Says whether it did.
    fn invoke_tray_button(&mut self) -> bool {
        unsafe {
            if self.uia.is_none() {
                self.uia = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
            }
            let Some(uia) = &self.uia else {
                return false;
            };
            let Ok(focused) = uia.GetFocusedElement() else {
                return false;
            };
            if !focused.CurrentAutomationId().is_ok_and(|id| id == "SystemTrayIcon") {
                return false;
            }
            match focused.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                Ok(button) => button.Invoke().is_ok(),
                Err(_) => false,
            }
        }
    }

    fn on_wheel(&mut self, i: usize, wparam: WPARAM) {
        if self.bars[i].hover != Some(Item::Volume) {
            return;
        }
        let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
        if let Some(audio) = &self.audio {
            audio.step(delta * 0.02);
        }
    }

    /// Full screen message received by bar `i`. Windows tells all the bars, and each
    /// one checks whether a real app fills its monitor.
    fn on_fullscreen(&mut self, i: usize, fullscreen: bool) {
        let monitor = self.bars[i].monitor.rect;
        let culprit = if fullscreen { fullscreen_window_on(&monitor) } else { None };
        let describe = |h: HWND| format!("{} {:?}", foreground::class_name(h), foreground::process_path(h));
        let fullscreen = match (fullscreen, culprit) {
            (true, Some(hwnd)) => {
                log::log(&format!("full screen on {monitor:?}: {}", describe(hwnd)));
                true
            }
            (true, None) => {
                let fg = unsafe { GetForegroundWindow() };
                log::log(&format!("full screen ignored on {monitor:?} (active: {})", describe(fg)));
                return;
            }
            (false, _) => {
                if self.bars[i].fullscreen || self.dock_fullscreen_on(&monitor) {
                    log::log(&format!("full screen is over on {monitor:?}"));
                }
                false
            }
        };
        let bar = &mut self.bars[i];
        if bar.fullscreen != fullscreen {
            bar.fullscreen = fullscreen;
            if self.enabled {
                if fullscreen {
                    unsafe {
                        let _ = ShowWindow(bar.hwnd, SW_HIDE);
                    }
                } else {
                    bar.show();
                }
            }
        }
        // The dock gets its own messages and may go its own way.
        if let Some(dock) = &mut self.dock {
            if dock.monitor() == monitor {
                dock.set_fullscreen(fullscreen);
            }
        }
    }
}

struct MenuState {
    style: Style,
    dock_autohide: bool,
    hide_taskbar: bool,
    /// It starts with Windows.
    startup: bool,
    /// The city of the weather, if there is one.
    city: Option<String>,
    light: bool,
}

struct DevMenu {
    snapshot: devenv::Snapshot,
    /// What is saved about each running environment (same order as `snapshot.envs`).
    known: Vec<Option<launcher::Project>>,
    /// How to start each of them again, if it is known (same order).
    again: Vec<Option<launcher::Project>>,
    /// What can be started.
    idle: Vec<launcher::Project>,
    switches: Vec<switches::Switch>,
    at: POINT,
    light: bool,
}

/// What has been asked for in the menu of environments.
enum DevAction {
    Close(usize),
    /// Close it and start it again.
    Restart(usize, launcher::Project),
    CloseAll,
    Wsl,
    /// A folder or an address.
    Open(String),
    Start(launcher::Project),
    /// Start a folder chosen by hand (and write it down, pinned).
    StartFolder(std::path::PathBuf),
    Pin(std::path::PathBuf, bool),
    Remove(std::path::PathBuf),
    /// Open projects.txt to change commands and addresses.
    Edit,
}

/// "localhost:8000" out of "http://localhost:8000/".
fn short_url(url: &str) -> &str {
    let url = url.split_once("://").map_or(url, |(_, rest)| rest);
    url.trim_end_matches('/')
}

/// Cuts a long text with "…".
fn ellipsize(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        format!("{}…", text.chars().take(max - 1).collect::<String>())
    }
}

/// Menu of development environments. At the top, each running project with its
/// address, its ports, its folder and a way to close it. Below, those that can
/// be started (the pinned ones and then the recent ones), and WSL apart. A right
/// click on a project shows its options.
fn dev_entries(menu: &DevMenu) -> Vec<glassmenu::Entry> {
    use glassmenu::Entry;
    let snap = &menu.snapshot;
    let open = t("Open", "Abrir");
    let mut entries = Vec::new();
    for (i, env) in snap.envs.iter().enumerate() {
        let base = MENU_DEV_BASE + 10 * i as i32;
        let title = match env.roots.len() {
            1 => env.name.clone(),
            n => format!("{} · {n} {}", env.name, t("instances", "instancias")),
        };
        entries.push(Entry::Header(title));
        let url = menu.known.get(i).and_then(Option::as_ref).map(|p| p.url.as_str()).filter(|u| !u.is_empty());
        let url_port = url.and_then(launcher::url_port);
        if let Some(url) = url {
            entries.push(Entry::item(base + MENU_DEV_URL, format!("{open} {}", short_url(url))));
        }
        for (k, port) in env.ports.iter().take(MENU_DEV_PORTS).enumerate() {
            if Some(*port) != url_port {
                entries.push(Entry::item(base + 2 + k as i32, format!("{open} localhost:{port}")));
            }
        }
        entries.push(Entry::item(base + 1, t("Open folder", "Abrir carpeta")));
        if menu.again.get(i).is_some_and(Option::is_some) {
            entries.push(Entry::item(base + MENU_DEV_RESTART, t("Restart", "Reiniciar")));
        }
        let processes = if env.processes == 1 { t("process", "proceso") } else { t("processes", "procesos") };
        entries.push(
            Entry::item(base, t("Close", "Cerrar"))
                .hint(format!("{} · {} {processes}", devenv::format_bytes(env.bytes), env.processes)),
        );
        entries.push(Entry::Separator);
    }
    if snap.envs.len() > 1 {
        let total: u64 = snap.envs.iter().map(|e| e.bytes).sum();
        let label = t("Close all projects", "Cerrar todos los entornos");
        entries.push(Entry::item(MENU_DEV_ALL, label).hint(devenv::format_bytes(total)));
        entries.push(Entry::Separator);
    }
    entries.push(Entry::Header(t("Start", "Arrancar").into()));
    for (k, project) in menu.idle.iter().enumerate() {
        let command = if project.command.is_empty() { t("no command", "sin orden") } else { &project.command };
        entries.push(
            Entry::item(MENU_LAUNCH_BASE + k as i32, project.name.clone())
                .icon(project.pinned.then_some(GLYPH_PIN))
                .hint(ellipsize(command, 26)),
        );
    }
    entries.push(Entry::item(MENU_LAUNCH_OTHER, t("Start another folder…", "Arrancar otra carpeta…")));
    if let Some(bytes) = snap.wsl {
        entries.push(Entry::Separator);
        entries.push(Entry::Header("WSL / Docker".into()));
        let label = if snap.docker {
            t("Shut down WSL and Docker", "Apagar WSL y Docker")
        } else {
            t("Shut down WSL", "Apagar WSL")
        };
        entries.push(Entry::item(MENU_DEV_WSL, label).hint(devenv::format_bytes(bytes)));
    }
    let mut section = None;
    for (k, switch) in menu.switches.iter().enumerate() {
        if section != Some(&switch.section) {
            section = Some(&switch.section);
            entries.push(Entry::Separator);
            entries.push(Entry::Header(switch.section.clone()));
        }
        entries.push(Entry::item(MENU_SWITCH_BASE + k as i32, switch.name.clone()).checked(switch.is_on()));
    }
    entries
}

/// Options of a project (right click). They come up under the pointer, over the
/// menu of environments, which stays open. With `running` it offers to restart it
/// (if `can_start`) and to close it, instead of starting it.
fn show_project_menu(
    popup: &mut glassmenu::Popup,
    project: Option<&launcher::Project>,
    running: bool,
    can_start: bool,
) -> glassmenu::Choice {
    use glassmenu::Entry;
    let mut entries = Vec::new();
    if running {
        entries.push(Entry::item(MENU_PROJECT_RESTART, t("Restart", "Reiniciar")).enabled(can_start));
        entries.push(Entry::item(MENU_PROJECT_CLOSE, t("Close", "Cerrar")));
    } else {
        entries.push(Entry::item(MENU_PROJECT_START, t("Start", "Arrancar")).enabled(can_start));
    }
    entries.push(Entry::item(MENU_PROJECT_FOLDER, t("Open folder", "Abrir carpeta")));
    if let Some(p) = project {
        entries.push(Entry::Separator);
        entries.push(Entry::item(MENU_PROJECT_PIN, t("Keep in the list", "Fijar en la lista")).checked(p.pinned));
        let edit = t("Change command or address…", "Cambiar orden o dirección…");
        entries.push(Entry::item(MENU_PROJECT_EDIT, edit));
        entries.push(Entry::item(MENU_PROJECT_REMOVE, t("Remove from the list", "Quitar de la lista")));
    }
    let mut at = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut at);
    }
    popup.submenu(entries, at)
}

/// Asks for a folder with the dialog of Windows.
fn pick_folder() -> Option<std::path::PathBuf> {
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
    };
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        dialog.SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        let title = t("Folder of the project to start", "Carpeta del proyecto que quieres arrancar");
        let _ = dialog.SetTitle(&windows::core::HSTRING::from(title));
        let owner = HWND(MAIN_HWND.load(Ordering::Relaxed) as *mut _);
        dialog.Show(Some(owner)).ok()?;
        let item = dialog.GetResult().ok()?;
        let path = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = path.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(path.0 as *const _));
        text.map(std::path::PathBuf::from)
    }
}

/// What to do after choosing something in the menu of environments.
enum DevStep {
    /// Just close the menu.
    Close,
    /// Go on with the menu open (the options were cancelled).
    Stay,
    /// Go on with the menu open, brought up to date (a switch, for instance).
    Refresh,
    /// Close the menu and ask for the folder to start.
    PickFolder,
    Act(DevAction),
}

/// Translates what was chosen in the menu of environments. With a right click on
/// a project it first opens its options, over the menu.
fn dev_choice(choice: glassmenu::Choice, menu: &DevMenu, popup: &mut glassmenu::Popup) -> DevStep {
    use DevStep::{Act, Close, PickFolder, Stay};
    let snap = &menu.snapshot;
    // Options cancelled. A click outside of both menus closes everything. Esc, or a
    // click on the menu of environments, only the options.
    let cancelled = |sub: glassmenu::Choice| if sub.outside { Close } else { Stay };
    match choice.id {
        id if id >= MENU_SWITCH_BASE => {
            if let Some(switch) = menu.switches.get((id - MENU_SWITCH_BASE) as usize) {
                switch.set(!switch.is_on());
            }
            DevStep::Refresh
        }
        MENU_DEV_ALL => Act(DevAction::CloseAll),
        MENU_DEV_WSL => Act(DevAction::Wsl),
        MENU_LAUNCH_OTHER => PickFolder,
        id if id >= MENU_LAUNCH_BASE => {
            let Some(project) = menu.idle.get((id - MENU_LAUNCH_BASE) as usize) else {
                return Close;
            };
            if !choice.right {
                return Act(DevAction::Start(project.clone()));
            }
            let sub = show_project_menu(popup, Some(project), false, !project.command.is_empty());
            match sub.id {
                MENU_PROJECT_START => Act(DevAction::Start(project.clone())),
                MENU_PROJECT_FOLDER => Act(DevAction::Open(project.dir.to_string_lossy().into_owned())),
                MENU_PROJECT_PIN => Act(DevAction::Pin(project.dir.clone(), !project.pinned)),
                MENU_PROJECT_EDIT => Act(DevAction::Edit),
                MENU_PROJECT_REMOVE => Act(DevAction::Remove(project.dir.clone())),
                _ => cancelled(sub),
            }
        }
        id if id >= MENU_DEV_BASE => {
            let (index, action) = (((id - MENU_DEV_BASE) / 10) as usize, (id - MENU_DEV_BASE) % 10);
            let Some(env) = snap.envs.get(index) else {
                return Close;
            };
            let known = menu.known.get(index).and_then(Option::as_ref);
            let again = menu.again.get(index).and_then(Option::as_ref);
            let restart = || again.map_or(Close, |p| Act(DevAction::Restart(index, p.clone())));
            if choice.right {
                let sub = show_project_menu(popup, known, true, again.is_some());
                return match sub.id {
                    MENU_PROJECT_RESTART => restart(),
                    MENU_PROJECT_CLOSE => Act(DevAction::Close(index)),
                    MENU_PROJECT_FOLDER => Act(DevAction::Open(env.dir.to_string_lossy().into_owned())),
                    MENU_PROJECT_PIN => known.map_or(Stay, |p| Act(DevAction::Pin(p.dir.clone(), !p.pinned))),
                    MENU_PROJECT_EDIT => Act(DevAction::Edit),
                    MENU_PROJECT_REMOVE => Act(DevAction::Remove(env.dir.clone())),
                    _ => cancelled(sub),
                };
            }
            let open = match action {
                0 => return Act(DevAction::Close(index)),
                MENU_DEV_RESTART => return restart(),
                1 => Some(env.dir.to_string_lossy().into_owned()),
                MENU_DEV_URL => known.map(|p| p.url.clone()),
                n => env.ports.get(n as usize - 2).map(|port| format!("http://localhost:{port}")),
            };
            open.map_or(Close, |target| Act(DevAction::Open(target)))
        }
        _ => Close,
    }
}

/// Opens the menu of environments under its icon and handles it until it closes.
/// Pinning or removing a project leaves it open and up to date, and anything else
/// closes it first. Outside of `with_app`, because the menu has its own message loop.
fn run_dev_menu(bar: HWND, mut menu: DevMenu) {
    let Some(mut popup) = glassmenu::Popup::open(dev_entries(&menu), menu.at, false, menu.light) else {
        return;
    };
    loop {
        let choice = popup.run();
        let action = match dev_choice(choice, &menu, &mut popup) {
            DevStep::Stay => continue,
            DevStep::Refresh => {
                popup.set_entries(dev_entries(&menu));
                continue;
            }
            DevStep::Close => return,
            DevStep::PickFolder => {
                drop(popup);
                if let Some(folder) = pick_folder() {
                    with_app(|app| app.dev_action(DevAction::StartFolder(folder), &menu.snapshot));
                }
                return;
            }
            DevStep::Act(action) => action,
        };
        if !matches!(action, DevAction::Pin(..) | DevAction::Remove(..)) {
            drop(popup);
            with_app(|app| app.dev_action(action, &menu.snapshot));
            return;
        }
        let fresh = with_app(|app| {
            app.dev_action(action, &menu.snapshot);
            app.bar_index(bar).and_then(|i| app.dev_menu_request(i))
        })
        .flatten();
        let Some(fresh) = fresh else {
            return;
        };
        menu = fresh;
        popup.set_entries(dev_entries(&menu));
    }
}

/// Opens a folder or a URL with its default program.
fn shell_open(target: &str) {
    let target = windows::core::HSTRING::from(target);
    unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(
            None,
            w!("open"),
            &target,
            None,
            None,
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        );
    }
}

/// `macwin --list-dev` says which environments it finds (to diagnose).
fn print_dev() {
    let snap = devenv::Scanner::default().scan();
    for env in &snap.envs {
        println!(
            "{}  [{}]  instances {}, processes {}, {}, ports {:?}",
            env.name,
            env.dir.display(),
            env.roots.len(),
            env.processes,
            devenv::format_bytes(env.bytes),
            env.ports
        );
    }
    if let Some(bytes) = snap.wsl {
        println!("WSL  {}", devenv::format_bytes(bytes));
    }
    if snap.count() == 0 {
        println!("No environments are running.");
    }
}

/// Context menu. It is shown outside of `with_app` because it runs its own message
/// loop, and meanwhile the bar has to be able to repaint.
fn show_context_menu(at: POINT, state: &MenuState) -> i32 {
    use glassmenu::Entry;
    let mut entries = vec![Entry::Header(t("Style", "Estilo").into())];
    for (i, style) in Style::ALL.iter().enumerate() {
        entries.push(Entry::item(MENU_STYLE_BASE + i as i32, style.label()).checked(*style == state.style));
    }
    entries.extend([
        Entry::Separator,
        Entry::item(MENU_DOCK_AUTOHIDE, t("Hide the Dock automatically", "Ocultar el Dock automáticamente"))
            .checked(state.dock_autohide),
        Entry::item(MENU_HIDE_TASKBAR, t("Hide the Windows taskbar", "Ocultar la barra de tareas de Windows"))
            .checked(state.hide_taskbar),
        Entry::item(MENU_STARTUP, t("Start with Windows", "Iniciar con Windows")).checked(state.startup),
        Entry::item(MENU_CITY, t("Weather city…", "Ciudad del tiempo…"))
            .hint(ellipsize(state.city.as_deref().unwrap_or_default(), 20)),
        // It is written in the other language, for whoever does not understand this one.
        Entry::item(MENU_LANGUAGE, t("Menús en español", "Menus in English")),
        Entry::Separator,
        Entry::item(MENU_TOGGLE, t("Turn off macwin", "Desactivar macwin")).hint("Win+Shift+B"),
        Entry::item(MENU_EXIT, t("Quit macwin", "Salir de macwin")),
    ]);
    glassmenu::show(entries, at, false, state.light)
}

/// Messages of the main, invisible window.
fn main_message(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    unsafe {
        match msg {
            WM_TIMER => {
                match wparam.0 {
                    TIMER_CLOCK => {
                        with_app(|app| app.update_clock());
                    }
                    TIMER_STATS => {
                        with_app(|app| {
                            app.update_stats();
                            app.recheck_foreground();
                            // The notice that the taskbar is back gets lost if it arrives
                            // while macwin is busy, and it would stay over the dock.
                            if app.enabled && app.hide_taskbar {
                                taskbar::hide_again();
                            }
                        });
                    }
                    TIMER_TRAY => {
                        if with_app(|app| app.poll_tray()).is_none() {
                            let _ = KillTimer(Some(hwnd), TIMER_TRAY);
                        }
                    }
                    TIMER_DEV_REFRESH => {
                        let _ = KillTimer(Some(hwnd), TIMER_DEV_REFRESH);
                        with_app(|app| app.refresh_dev());
                    }
                    TIMER_WEATHER => {
                        let _ = KillTimer(Some(hwnd), TIMER_WEATHER);
                        weather::fetch_async(hwnd);
                    }
                    TIMER_DEV_RESTART => {
                        with_app(App::check_restarts);
                    }
                    TIMER_DEV_LAUNCH => {
                        with_app(|app| app.refresh_dev());
                    }
                    TIMER_TRAY_RESTORE => {
                        let _ = KillTimer(Some(hwnd), TIMER_TRAY_RESTORE);
                        if let Some(Some(prev)) = with_app(|app| app.tray_return_to.take()) {
                            dock::apps::focus(prev);
                        }
                    }
                    _ => {}
                }
                Some(LRESULT(0))
            }
            WM_TIMECHANGE | WM_POWERBROADCAST => {
                with_app(|app| {
                    if app.enabled {
                        app.update_clock();
                        // Back from sleep, the weather may be hours old.
                        if msg == WM_POWERBROADCAST && wparam.0 == PBT_APMRESUMEAUTOMATIC as usize {
                            weather::fetch_async(hwnd);
                        }
                    }
                });
                None
            }
            weather::WM_WEATHER => {
                with_app(|app| app.on_weather());
                Some(LRESULT(0))
            }
            audio::WM_AUDIO_CHANGED => {
                with_app(|app| app.update_volume());
                Some(LRESULT(0))
            }
            audio::WM_AUDIO_DEVICE => {
                with_app(|app| {
                    if let Some(audio) = &mut app.audio {
                        audio.refresh_device();
                    }
                    app.update_volume();
                });
                Some(LRESULT(0))
            }
            WM_HOTKEY if wparam.0 as i32 == HOTKEY_TOGGLE => {
                with_app(|app| app.set_enabled(!app.enabled));
                Some(LRESULT(0))
            }
            // Monitors connected, disconnected or rearranged.
            WM_DISPLAYCHANGE => {
                with_app(|app| {
                    app.rebuild_bars();
                    if let Some(dock) = &mut app.dock {
                        if app.enabled {
                            dock.place();
                        }
                    }
                });
                Some(LRESULT(0))
            }
            WM_SETTINGCHANGE => {
                let what = PCWSTR(lparam.0 as *const u16);
                if !what.is_null() && what.to_string().is_ok_and(|s| s == "ImmersiveColorSet") {
                    with_app(|app| app.on_theme_changed());
                }
                None
            }
            WM_ENDSESSION => {
                // The guard ends with the session too. If macwin is not coming back in the
                // next one, this is the moment to leave the taskbar as it was.
                if wparam.0 != 0 && !startup::enabled() && with_app(|app| app.set_enabled(false)).is_none() {
                    release_reserved_space();
                }
                None
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                Some(LRESULT(0))
            }
            WM_DESTROY => {
                with_app(|app| {
                    for bar in &mut app.bars {
                        bar.destroy();
                    }
                    app.bars.clear();
                    if let Some(dock) = &mut app.dock {
                        dock.destroy();
                    }
                });
                taskbar::restore();
                let _ = KillTimer(Some(hwnd), TIMER_CLOCK);
                let _ = KillTimer(Some(hwnd), TIMER_STATS);
                let _ = KillTimer(Some(hwnd), TIMER_WEATHER);
                let _ = UnregisterHotKey(Some(hwnd), HOTKEY_TOGGLE);
                PostQuitMessage(0);
                Some(LRESULT(0))
            }
            _ => {
                // Explorer restarted, and the AppBars have to be registered again.
                let restarted = with_app(|app| {
                    if msg == 0 || msg != app.taskbar_created_msg {
                        return false;
                    }
                    for bar in &mut app.bars {
                        bar.registered = false;
                        if app.enabled {
                            bar.place();
                        }
                    }
                    if let Some(dock) = &mut app.dock {
                        dock.reregister();
                    }
                    if app.enabled && app.hide_taskbar {
                        taskbar::hide();
                    }
                    true
                });
                (restarted == Some(true)).then_some(LRESULT(0))
            }
        }
    }
}

/// Messages of a bar.
fn bar_message(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(hwnd, &mut ps);
                with_app(|app| {
                    if let Some(i) = app.bar_index(hwnd) {
                        let bar = &mut app.bars[i];
                        if let Err(e) = bar.renderer.render(hwnd, &app.state, bar.hover) {
                            log::log(&format!("render: {e}"));
                            bar.invalidate();
                        }
                    }
                });
                let _ = EndPaint(hwnd, &ps);
                Some(LRESULT(0))
            }
            WM_ERASEBKGND => Some(LRESULT(1)),
            WM_MOUSEACTIVATE => Some(LRESULT(MA_NOACTIVATE as isize)),
            WM_MOUSEMOVE => {
                with_app(|app| app.bar_index(hwnd).map(|i| app.on_mouse_move(i, lparam)));
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                with_app(|app| {
                    if let Some(i) = app.bar_index(hwnd) {
                        let bar = &mut app.bars[i];
                        bar.tracking = false;
                        if bar.hover.take().is_some() {
                            bar.invalidate();
                        }
                    }
                });
                Some(LRESULT(0))
            }
            WM_MOUSEWHEEL => {
                with_app(|app| app.bar_index(hwnd).map(|i| app.on_wheel(i, wparam)));
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                let dev_menu = with_app(|app| {
                    let i = app.bar_index(hwnd)?;
                    if app.bars[i].hover == Some(Item::Dev) {
                        app.dev_menu_request(i)
                    } else {
                        app.on_click(i);
                        None
                    }
                })
                .flatten();
                if let Some(menu) = dev_menu {
                    run_dev_menu(hwnd, menu);
                }
                Some(LRESULT(0))
            }
            WM_RBUTTONUP => {
                let Some(state) = with_app(|app| app.menu_state()) else {
                    return Some(LRESULT(0));
                };
                let mut at = POINT::default();
                let _ = GetCursorPos(&mut at);
                match show_context_menu(at, &state) {
                    MENU_TOGGLE => {
                        with_app(|app| app.set_enabled(false));
                    }
                    MENU_DOCK_AUTOHIDE => {
                        with_app(|app| app.set_dock_autohide(!state.dock_autohide));
                    }
                    MENU_HIDE_TASKBAR => {
                        with_app(|app| app.set_hide_taskbar(!state.hide_taskbar));
                    }
                    MENU_CITY => {
                        if city::pick(at, state.light) {
                            with_app(|app| app.on_city_changed());
                        }
                    }
                    MENU_STARTUP => startup::set(!state.startup),
                    MENU_LANGUAGE => {
                        i18n::switch();
                        with_app(|app| app.on_language_changed());
                    }
                    MENU_EXIT => {
                        let _ = PostMessageW(Some(main_hwnd()), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                    cmd if cmd >= MENU_STYLE_BASE => {
                        if let Some(style) = Style::ALL.get((cmd - MENU_STYLE_BASE) as usize) {
                            with_app(|app| app.set_style(*style));
                        }
                    }
                    _ => {}
                }
                Some(LRESULT(0))
            }
            WM_APPBAR => {
                match wparam.0 as u32 {
                    ABN_POSCHANGED => {
                        with_app(|app| {
                            if let Some(i) = app.bar_index(hwnd) {
                                let bar = &mut app.bars[i];
                                if app.enabled && !bar.fullscreen {
                                    bar.place();
                                }
                            }
                        });
                    }
                    ABN_FULLSCREENAPP => {
                        let fullscreen = lparam.0 != 0;
                        with_app(|app| app.bar_index(hwnd).map(|i| app.on_fullscreen(i, fullscreen)));
                    }
                    _ => {}
                }
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                with_app(|app| {
                    if let Some(i) = app.bar_index(hwnd) {
                        if app.enabled {
                            app.bars[i].place();
                        }
                    }
                });
                Some(LRESULT(0))
            }
            WM_ACTIVATE => {
                appbar::activated(hwnd);
                None
            }
            WM_WINDOWPOSCHANGED => {
                appbar::window_pos_changed(hwnd);
                None
            }
            _ => None,
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let handled = if hwnd == main_hwnd() {
        main_message(hwnd, msg, wparam, lparam)
    } else {
        bar_message(hwnd, msg, wparam, lparam)
    };
    handled.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) })
}

unsafe extern "system" fn on_win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    // Only the windows themselves matter, not the controls inside them.
    if id_object != 0 || id_child != 0 {
        return;
    }
    if event == EVENT_SYSTEM_FOREGROUND {
        with_app(|app| app.on_foreground(hwnd));
        return;
    }
    // Now and then Windows brings the taskbar back. Out with it.
    if event == EVENT_OBJECT_SHOW && taskbar::is_tray(hwnd) {
        if with_app(|app| app.enabled && app.hide_taskbar) == Some(true) {
            taskbar::hide_window();
        }
        return;
    }
    // The app in front keeps its notice in the title.
    if event == EVENT_OBJECT_NAMECHANGE {
        with_app(|app| {
            if hwnd == app.front {
                app.update_name();
            }
        });
    }
    dock::on_win_event(event, hwnd);
}

fn main_hwnd() -> HWND {
    HWND(MAIN_HWND.load(Ordering::SeqCst) as *mut _)
}

fn dock_hwnd() -> HWND {
    HWND(DOCK_HWND.load(Ordering::SeqCst) as *mut _)
}

/// Gives back the reserved strips (bars and dock) and the taskbar if the program
/// dies suddenly.
fn release_reserved_space() {
    let bars: Vec<isize> = BAR_HWNDS.lock().map(|b| b.clone()).unwrap_or_default();
    for hwnd in bars.into_iter().map(|h| HWND(h as *mut _)).chain([dock_hwnd()]) {
        if !hwnd.is_invalid() {
            appbar::remove(hwnd);
        }
    }
    taskbar::restore();
}

/// Ctrl+C or closing the console (in debug) lets everything go before dying.
unsafe extern "system" fn on_console_ctrl(_ctrl_type: u32) -> BOOL {
    release_reserved_space();
    let hwnd = main_hwnd();
    if !hwnd.is_invalid() {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    TRUE
}

/// Starts the guard process, which gives the taskbar back if macwin dies without
/// being able to do it (when it is ended from the Task Manager, for instance).
fn spawn_guard() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .args(["--guard", &std::process::id().to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

/// `macwin --quit` closes the running instance cleanly.
fn quit_running_instance() {
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("MacwinMain"), None) {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--guard") => {
            if let Some(pid) = args.get(2).and_then(|p| p.parse().ok()) {
                taskbar::guard(pid);
            }
            return Ok(());
        }
        Some("--quit") => {
            quit_running_instance();
            return Ok(());
        }
        Some("--list-windows") => {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
            dock::apps::dump_windows();
            return Ok(());
        }
        Some("--list-dev") => {
            print_dev();
            return Ok(());
        }
        _ => {}
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let _instance_lock = CreateMutexW(None, false, w!("Local\\macwin-single-instance"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            eprintln!("macwin is already running");
            return Ok(());
        }
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        spawn_guard();

        // If something blows up, nothing stays stuck.
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            release_reserved_space();
            default_hook(info);
        }));

        let module = GetModuleHandleW(None)?;
        let instance: HINSTANCE = module.into();
        let cursor = LoadCursorW(None, IDC_ARROW)?;
        for class in [w!("MacwinMain"), w!("MacwinBar")] {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                lpszClassName: class,
                hCursor: cursor,
                ..Default::default()
            });
        }
        // Main window, invisible but top level, to get the messages that Windows sends
        // to all of them (monitors, theme, Explorer…).
        let main = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("MacwinMain"),
            w!("macwin"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )?;
        MAIN_HWND.store(main.0 as isize, Ordering::SeqCst);
        let _ = SetConsoleCtrlHandler(Some(on_console_ctrl), true);

        let style = Style::load();
        let light = theme::is_light();
        let dock = match dock::Dock::new(instance, style, light, settings::get_bool("dock_autohide", true)) {
            Ok(dock) => {
                DOCK_HWND.store(dock.panel_hwnd().0 as isize, Ordering::SeqCst);
                Some(dock)
            }
            Err(e) => {
                log::log(&format!("dock: {e}"));
                None
            }
        };
        let audio = match audio::AudioMonitor::new(main) {
            Ok(audio) => Some(audio),
            Err(e) => {
                log::log(&format!("audio: {e}"));
                None
            }
        };
        let mut app = App {
            main,
            instance,
            enabled: false,
            bars: Vec::new(),
            taskbar_created_msg: RegisterWindowMessageW(w!("TaskbarCreated")),
            stats_tick: 0,
            state: render::BarState { style, light, ..Default::default() },
            names: foreground::NameCache::default(),
            cpu: sysinfo::CpuMeter::default(),
            network: network::NetworkMonitor::new(),
            audio,
            dock,
            hide_taskbar: settings::get_bool("hide_taskbar", true),
            uia: None,
            tray_polls: 0,
            tray_return_to: None,
            front: HWND::default(),
            dev_scanner: devenv::Scanner::default(),
            dev: devenv::Snapshot::default(),
            launcher: launcher::Catalog::load(),
            launches: Vec::new(),
            restarts: Vec::new(),
            launched: Vec::new(),
            weather_at: None,
        };
        app.rebuild_bars();
        APP.with(|cell| *cell.borrow_mut() = Some(app));

        if RegisterHotKey(Some(main), HOTKEY_TOGGLE, MOD_WIN | MOD_SHIFT | MOD_NOREPEAT, 'B' as u32).is_err() {
            log::log("Win+Shift+B could not be registered (does another app use it?)");
        }
        // Active app (bar) and windows that appear or disappear (dock).
        let hooks: Vec<HWINEVENTHOOK> = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ]
        .into_iter()
        .map(|(min, max)| {
            SetWinEventHook(min, max, None, Some(on_win_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
        })
        .collect();

        with_app(|app| app.set_enabled(true));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        for hook in hooks {
            let _ = UnhookWinEvent(hook);
        }
        MAIN_HWND.store(0, Ordering::SeqCst);
        DOCK_HWND.store(0, Ordering::SeqCst);
        // Let the COM objects go before closing COM.
        APP.with(|cell| cell.borrow_mut().take());
        Ok(())
    }
}
