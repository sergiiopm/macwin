//! Glass context menu, to go with the bar and the dock (the native one of Windows
//! comes out light and opaque).
//!
//! It works like `TrackPopupMenu`. `show` opens the menu, handles messages until
//! something is chosen or it closes, and returns the chosen id (0 if it was
//! cancelled). It closes with Esc, with a click outside or when another window
//! becomes active.
//!
//! `Popup` is the same step by step, for a menu that does not close when something
//! is chosen. `run` returns the choice (and whether it was the right button) and the
//! menu stays in sight, `submenu` opens the options of an item over it, and
//! `set_entries` changes its content. Then another `run` goes on with it.
//!
//! With an `Entry::Field` at the top it is a menu to search in. `run` also returns when
//! something is typed, and when what was looked for in another thread is ready (`Waker`).

use std::cell::RefCell;
use std::ffi::c_void;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget,
    ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWriteCreateFactory, IDWriteFactory,
    IDWriteTextFormat,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmExtendFrameIntoClientArea,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, PAINTSTRUCT, ScreenToClient,
};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SPACE, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetWindowRect, HWND_TOPMOST, IDC_ARROW, LoadCursorW, MSG,
    PostMessageW, PostQuitMessage, RegisterClassW, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow,
    SetWindowPos, ShowWindow, TranslateMessage, WA_INACTIVE, WM_ACTIVATE,
    WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::core::{Result, w};
use windows_numerics::Vector2;

use crate::backdrop;

/// An item of the menu.
pub enum Entry {
    Item {
        id: i32,
        label: String,
        /// Text on the right, a keyboard shortcut for instance.
        hint: Option<String>,
        checked: bool,
        enabled: bool,
        /// Glyph of Segoe Fluent Icons in the column of the check mark.
        icon: Option<char>,
    },
    Separator,
    /// Section title (it cannot be chosen).
    Header(String),
    /// Field to type in, always the first one, with what it says while it is empty.
    Field(&'static str),
}

impl Entry {
    pub fn item(id: i32, label: impl Into<String>) -> Self {
        Entry::Item { id, label: label.into(), hint: None, checked: false, enabled: true, icon: None }
    }

    pub fn checked(mut self, on: bool) -> Self {
        if let Entry::Item { checked, .. } = &mut self {
            *checked = on;
        }
        self
    }

    pub fn enabled(mut self, on: bool) -> Self {
        if let Entry::Item { enabled, .. } = &mut self {
            *enabled = on;
        }
        self
    }

    pub fn hint(mut self, text: impl Into<String>) -> Self {
        if let Entry::Item { hint, .. } = &mut self {
            *hint = Some(text.into());
        }
        self
    }

    pub fn icon(mut self, glyph: Option<char>) -> Self {
        if let Entry::Item { icon, .. } = &mut self {
            *icon = glyph;
        }
        self
    }

    fn selectable(&self) -> bool {
        matches!(self, Entry::Item { enabled: true, .. })
    }
}

// Sizes in DIPs.
const PAD: f32 = 5.0;
const ITEM_H: f32 = 26.0;
const HEADER_H: f32 = 24.0;
const SEPARATOR_H: f32 = 9.0;
const FIELD_H: f32 = 28.0;
/// A menu to search in has always the same width, so that it does not dance as you type.
const FIELD_W: f32 = 320.0;
const CHECK_W: f32 = 24.0;
const SIDE: f32 = 12.0;
const HINT_GAP: f32 = 28.0;
const MIN_W: f32 = 170.0;
const FONT: f32 = 13.0;
const RADIUS_PX: f32 = 8.0;
const MAX_TYPED: usize = 40;
const GLYPH_SEARCH: &str = "\u{E721}";
/// What was looked for in another thread is ready (`Waker`).
const WM_MENU_WAKE: u32 = WM_APP + 1;

struct Brushes {
    veil: ID2D1SolidColorBrush,
    border: ID2D1SolidColorBrush,
    text: ID2D1SolidColorBrush,
    dim: ID2D1SolidColorBrush,
    highlight: ID2D1SolidColorBrush,
    on_highlight: ID2D1SolidColorBrush,
    separator: ID2D1SolidColorBrush,
}

struct Menu {
    hwnd: HWND,
    entries: Vec<Entry>,
    /// Vertical position of each item (DIPs, from the top).
    rows: Vec<(f32, f32)>,
    width: f32,
    scale: f32,
    light: bool,
    selected: Option<usize>,
    result: i32,
    /// Chosen with the right button.
    right: bool,
    done: bool,
    /// Closed with a click outside.
    outside: bool,
    /// What has been typed in the field.
    typed_text: String,
    /// It has just changed.
    typed: bool,
    woken: bool,
    /// Last position of the pointer. Windows also says that it moves when it is the menu
    /// that changes below it, and that must not take the selection away.
    pointer: Option<(i32, i32)>,
    /// It has already been handled once (`Popup::run`).
    shown: bool,
    /// The click that closed the submenu landed here. Its button is still to be
    /// released, and it must not choose anything.
    ignore_up: bool,
    /// Where it was asked for, to place it again if its size changes.
    at: POINT,
    above: bool,
    work: RECT,
    dwrite: IDWriteFactory,
    factory: ID2D1Factory,
    text: IDWriteTextFormat,
    small: IDWriteTextFormat,
    icons: IDWriteTextFormat,
    target: Option<(ID2D1HwndRenderTarget, Brushes)>,
    size_px: (u32, u32),
}

thread_local! {
    /// The menus that are open (one, or a menu and its submenu over it).
    static MENUS: RefCell<Vec<Menu>> = const { RefCell::new(Vec::new()) };
    static REGISTERED: RefCell<bool> = const { RefCell::new(false) };
}

fn with_menu<R>(hwnd: HWND, f: impl FnOnce(&mut Menu) -> R) -> Option<R> {
    MENUS.with(|cell| cell.try_borrow_mut().ok()?.iter_mut().find(|m| m.hwnd == hwnd).map(f))
}

fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F { left, top, right, bottom }
}

impl Menu {
    fn text_width(&self, text: &str, format: &IDWriteTextFormat) -> f32 {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.dwrite.CreateTextLayout(&wide, format, 4096.0, 100.0) else {
                return 0.0;
            };
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = layout.GetMetrics(&mut m);
            m.widthIncludingTrailingWhitespace
        }
    }

    fn layout(&mut self) {
        let mut y = PAD;
        let mut width: f32 = MIN_W;
        self.rows.clear();
        for e in &self.entries {
            let h = match e {
                Entry::Item { label, hint, .. } => {
                    let hint_w = hint.as_deref().map_or(0.0, |h| HINT_GAP + self.text_width(h, &self.small));
                    width = width.max(CHECK_W + self.text_width(label, &self.text) + hint_w + SIDE * 2.0);
                    ITEM_H
                }
                Entry::Header(label) => {
                    width = width.max(CHECK_W + self.text_width(label, &self.small) + SIDE * 2.0);
                    HEADER_H
                }
                Entry::Separator => SEPARATOR_H,
                Entry::Field(_) => {
                    width = width.max(FIELD_W);
                    FIELD_H
                }
            };
            self.rows.push((y, h));
            y += h;
        }
        self.width = width.ceil() + 2.0 * PAD;
        self.size_px = (
            (self.width * self.scale).ceil() as u32,
            ((y + PAD) * self.scale).ceil() as u32,
        );
    }

    /// Rectangle of the window (screen px), inside the screen and, from the dock,
    /// upwards.
    fn frame(&self) -> (i32, i32, i32, i32) {
        let (w, h) = (self.size_px.0 as i32, self.size_px.1 as i32);
        let work = self.work;
        let x = self.at.x.clamp(work.left + 4, (work.right - w - 4).max(work.left + 4));
        let y = if self.above { self.at.y - h } else { self.at.y };
        let y = y.clamp(work.top + 4, (work.bottom - h - 4).max(work.top + 4));
        (x, y, w, h)
    }

    fn has_field(&self) -> bool {
        matches!(self.entries.first(), Some(Entry::Field(_)))
    }

    /// What is selected after a change of content. What is under the pointer or, in a
    /// search, the first thing found, which is what Enter chooses. While the answer comes,
    /// nothing, because what is in sight belongs to the previous one.
    fn reselect(&mut self) {
        if !self.has_field() {
            self.select_under_cursor();
        } else if self.typed || self.typed_text.trim().is_empty() {
            self.selected = None;
        } else {
            self.selected = self.entries.iter().position(Entry::selectable);
        }
    }

    fn type_char(&mut self, code: u32) {
        if !self.has_field() {
            return;
        }
        match char::from_u32(code) {
            Some('\u{8}') => {
                self.typed_text.pop();
            }
            // Ctrl+Backspace.
            Some('\u{7F}') => self.typed_text.clear(),
            Some(c) if !c.is_control() && self.typed_text.chars().count() < MAX_TYPED => self.typed_text.push(c),
            _ => return,
        }
        self.typed = true;
        self.done = true;
    }

    /// Selects what is under the pointer.
    fn select_under_cursor(&mut self) {
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
            let _ = ScreenToClient(self.hwnd, &mut pt);
        }
        self.selected = self.row_at(pt.x, pt.y).filter(|&i| self.entries[i].selectable());
    }

    fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        let (x, y) = (x as f32 / self.scale, y as f32 / self.scale);
        if x < 0.0 || x > self.width {
            return None;
        }
        self.rows.iter().position(|&(top, h)| y >= top && y < top + h)
    }

    fn create_target(&self) -> Result<(ID2D1HwndRenderTarget, Brushes)> {
        unsafe {
            let dpi = 96.0 * self.scale;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: self.hwnd,
                pixelSize: D2D_SIZE_U { width: self.size_px.0, height: self.size_px.1 },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let rt = self.factory.CreateHwndRenderTarget(&props, &hwnd_props)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = |c| rt.CreateSolidColorBrush(&c, None);
            let (fg, veil) = if self.light {
                (0.0, rgba(0.97, 0.97, 0.97, 0.80))
            } else {
                (1.0, rgba(0.11, 0.11, 0.12, 0.62))
            };
            let brushes = Brushes {
                veil: brush(veil)?,
                border: brush(rgba(fg, fg, fg, 0.14))?,
                text: brush(rgba(fg, fg, fg, 0.92))?,
                dim: brush(rgba(fg, fg, fg, 0.45))?,
                // Selection blue, like the menus of macOS.
                highlight: brush(rgba(0.04, 0.42, 0.88, 0.92))?,
                on_highlight: brush(rgba(1.0, 1.0, 1.0, 1.0))?,
                separator: brush(rgba(fg, fg, fg, 0.14))?,
            };
            Ok((rt, brushes))
        }
    }

    fn paint(&mut self) {
        if self.target.is_none() {
            self.target = self.create_target().ok();
        }
        let Some((rt, b)) = &self.target else {
            return;
        };
        let draw = |text: &str, format: &IDWriteTextFormat, x: f32, top: f32, w: f32, h: f32, brush: &ID2D1SolidColorBrush| unsafe {
            let wide: Vec<u16> = text.encode_utf16().collect();
            if let Ok(layout) = self.dwrite.CreateTextLayout(&wide, format, w.max(1.0), h) {
                rt.DrawTextLayout(Vector2 { X: x, Y: top }, &layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
        };
        let width = self.width;
        let height = self.size_px.1 as f32 / self.scale;
        let radius = RADIUS_PX / self.scale;
        let result = unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
            let outline = D2D1_ROUNDED_RECT { rect: rect(0.0, 0.0, width, height), radiusX: radius, radiusY: radius };
            rt.FillRoundedRectangle(&outline, &b.veil);
            rt.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: rect(0.5, 0.5, width - 0.5, height - 0.5), radiusX: radius, radiusY: radius },
                &b.border,
                1.0,
                None,
            );
            for (i, entry) in self.entries.iter().enumerate() {
                let (top, h) = self.rows[i];
                match entry {
                    Entry::Separator => {
                        let y = (top + h / 2.0).round() + 0.5;
                        rt.FillRectangle(&rect(PAD + SIDE / 2.0, y - 0.5, width - PAD - SIDE / 2.0, y + 0.5), &b.separator);
                    }
                    Entry::Header(label) => {
                        draw(label, &self.small, PAD + CHECK_W, top, width, h, &b.dim);
                    }
                    Entry::Field(empty) => {
                        let left = PAD + CHECK_W;
                        draw(GLYPH_SEARCH, &self.icons, PAD + 6.0, top, CHECK_W, h, &b.dim);
                        if self.typed_text.is_empty() {
                            draw(empty, &self.text, left + 3.0, top, width, h, &b.dim);
                        } else {
                            draw(&self.typed_text, &self.text, left, top, width, h, &b.text);
                        }
                        let caret = (left + self.text_width(&self.typed_text, &self.text)).round() + 0.5;
                        rt.FillRectangle(&rect(caret, top + 6.0, caret + 1.0, top + h - 6.0), &b.text);
                    }
                    Entry::Item { label, hint, checked, enabled, icon, .. } => {
                        let selected = self.selected == Some(i) && *enabled;
                        if selected {
                            rt.FillRoundedRectangle(
                                &D2D1_ROUNDED_RECT {
                                    rect: rect(PAD, top, width - PAD, top + h),
                                    radiusX: 5.0,
                                    radiusY: 5.0,
                                },
                                &b.highlight,
                            );
                        }
                        let brush = if selected {
                            &b.on_highlight
                        } else if *enabled {
                            &b.text
                        } else {
                            &b.dim
                        };
                        if *checked {
                            draw("\u{E73E}", &self.icons, PAD + 7.0, top, CHECK_W, h, brush);
                        } else if let Some(glyph) = icon {
                            let tint = if selected { brush } else { &b.dim };
                            draw(&glyph.to_string(), &self.icons, PAD + 7.0, top, CHECK_W, h, tint);
                        }
                        draw(label, &self.text, PAD + CHECK_W, top, width, h, brush);
                        if let Some(hint) = hint {
                            let hint_brush = if selected { &b.on_highlight } else { &b.dim };
                            let w = width - PAD - SIDE;
                            let wide: Vec<u16> = hint.encode_utf16().collect();
                            if let Ok(layout) = self.dwrite.CreateTextLayout(&wide, &self.small, w, h) {
                                let _ = layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
                                rt.DrawTextLayout(Vector2 { X: 0.0, Y: top }, &layout, hint_brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                            }
                        }
                    }
                }
            }
            rt.EndDraw(None, None)
        };
        if result.is_err() {
            self.target = None;
        }
    }

    fn select(&mut self, index: Option<usize>) {
        if self.selected != index {
            self.selected = index;
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Moves the selection with the keyboard, skipping separators and titles.
    fn step(&mut self, down: bool) {
        let n = self.entries.len();
        let mut i = self.selected.unwrap_or(if down { n - 1 } else { 0 });
        for _ in 0..n {
            i = if down { (i + 1) % n } else { (i + n - 1) % n };
            if self.entries[i].selectable() {
                self.select(Some(i));
                return;
            }
        }
    }

    fn choose(&mut self, index: Option<usize>, right: bool) {
        if let Some(Entry::Item { id, enabled: true, .. }) = index.and_then(|i| self.entries.get(i)) {
            self.result = *id;
            self.right = right;
        }
        self.done = true;
    }
}

unsafe extern "system" fn menu_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let xy = |l: LPARAM| ((l.0 & 0xFFFF) as i16 as i32, ((l.0 >> 16) & 0xFFFF) as i16 as i32);
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(hwnd, &mut ps);
                with_menu(hwnd, |m| m.paint());
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_MOUSEMOVE => {
                let (x, y) = xy(lparam);
                with_menu(hwnd, |m| {
                    let still = m.pointer.replace((x, y)).is_none_or(|before| before == (x, y));
                    if still && m.has_field() {
                        return;
                    }
                    let row = m.row_at(x, y).filter(|&i| m.entries[i].selectable());
                    m.select(row);
                });
                LRESULT(0)
            }
            // With the mouse captured, a click outside the menu closes it.
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                let (x, y) = xy(lparam);
                with_menu(hwnd, |m| {
                    m.ignore_up = false;
                    let inside = x >= 0 && y >= 0 && (x as u32) < m.size_px.0 && (y as u32) < m.size_px.1;
                    if !inside {
                        m.done = true;
                        m.outside = true;
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                let (x, y) = xy(lparam);
                with_menu(hwnd, |m| {
                    if std::mem::take(&mut m.ignore_up) {
                        return;
                    }
                    if let Some(row) = m.row_at(x, y) {
                        if m.entries[row].selectable() {
                            m.choose(Some(row), msg == WM_RBUTTONUP);
                        }
                    }
                });
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let key = wparam.0 as u16;
                with_menu(hwnd, |m| match key {
                    k if k == VK_ESCAPE.0 => m.done = true,
                    k if k == VK_DOWN.0 => m.step(true),
                    k if k == VK_UP.0 => m.step(false),
                    // In a search, a space is one more letter, and Enter waits for the answer.
                    _ if m.has_field() && (key == VK_SPACE.0 || m.selected.is_none()) => {}
                    k if k == VK_RETURN.0 || k == VK_SPACE.0 => m.choose(m.selected, false),
                    _ => {}
                });
                LRESULT(0)
            }
            WM_CHAR => {
                with_menu(hwnd, |m| m.type_char(wparam.0 as u32));
                LRESULT(0)
            }
            WM_MENU_WAKE => {
                with_menu(hwnd, |m| {
                    m.woken = true;
                    m.done = true;
                });
                LRESULT(0)
            }
            WM_ACTIVATE if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE => {
                with_menu(hwnd, |m| m.done = true);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CAPTURECHANGED => {
                with_menu(hwnd, |m| m.done = true);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

fn monitor_at(pt: POINT) -> (RECT, f32) {
    unsafe {
        let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (info.rcWork, dx as f32 / 96.0)
    }
}

/// Shows the menu at `at` (screen px), downwards, or upwards if `above` (from the
/// dock, for instance). Returns the chosen id, or 0.
pub fn show(entries: Vec<Entry>, at: POINT, above: bool, light: bool) -> i32 {
    Popup::open(entries, at, above, light).map_or(0, |mut popup| popup.run().id)
}

/// What was chosen in the menu.
#[derive(Clone, Copy, Default)]
pub struct Choice {
    /// The chosen id (0 if it was cancelled).
    pub id: i32,
    /// Chosen with the right button.
    pub right: bool,
    /// Cancelled with a click outside the menu (in a submenu, also outside the menu
    /// that it comes from).
    pub outside: bool,
    /// Nothing was chosen, but what is in the field has changed (see `Popup::text`).
    pub typed: bool,
    /// Nothing was chosen, but another thread has something (see `Popup::waker`).
    pub woken: bool,
}

/// Lets another thread say that it has something for the menu.
pub struct Waker(isize);

impl Waker {
    pub fn wake(&self) {
        unsafe {
            let _ = PostMessageW(Some(HWND(self.0 as *mut _)), WM_MENU_WAKE, WPARAM(0), LPARAM(0));
        }
    }
}

/// An open menu. It stays in sight until it is dropped.
pub struct Popup {
    hwnd: HWND,
}

impl Popup {
    pub fn open(entries: Vec<Entry>, at: POINT, above: bool, light: bool) -> Option<Popup> {
        Self::create(entries, at, above, light, None)
    }

    fn create(entries: Vec<Entry>, at: POINT, above: bool, light: bool, owner: Option<HWND>) -> Option<Popup> {
        let instance: HINSTANCE = unsafe { GetModuleHandleW(None) }.ok()?.into();
        match create_window(instance, entries, at, above, light, owner) {
            Ok(hwnd) => Some(Popup { hwnd }),
            Err(e) => {
                crate::log::log(&format!("menu: {e}"));
                None
            }
        }
    }

    /// What has been typed in the field.
    pub fn text(&self) -> String {
        with_menu(self.hwnd, |m| m.typed_text.clone()).unwrap_or_default()
    }

    pub fn waker(&self) -> Waker {
        Waker(self.hwnd.0 as isize)
    }

    /// Handles the menu until something is chosen or it closes (like
    /// `TrackPopupMenu`). The menu is still in sight when it returns.
    pub fn run(&mut self) -> Choice {
        let hwnd = self.hwnd;
        unsafe {
            let again = with_menu(hwnd, |m| {
                m.done = false;
                m.result = 0;
                m.right = false;
                m.outside = false;
                m.typed = false;
                m.woken = false;
                std::mem::replace(&mut m.shown, true)
            })
            .unwrap_or(false);
            let _ = SetForegroundWindow(hwnd);
            if again {
                // If the focus went to another window while the submenu was open, it is not
                // taken from it, and the menu closes.
                if GetForegroundWindow() != hwnd {
                    return Choice::default();
                }
                with_menu(hwnd, |m| {
                    if !m.has_field() {
                        m.select_under_cursor();
                    }
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            SetCapture(hwnd);

            let mut msg = MSG::default();
            let mut quit = false;
            while !with_menu(hwnd, |m| m.done).unwrap_or(true) {
                if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    quit = true;
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let choice = with_menu(hwnd, |m| Choice {
                id: m.result,
                right: m.right,
                outside: m.outside,
                typed: m.typed,
                woken: m.woken,
            })
            .unwrap_or_default();
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
            if quit {
                // The program is closing. Let the main loop see it too.
                PostQuitMessage(0);
                return Choice::default();
            }
            choice
        }
    }

    /// Opens another menu over it (the options of an item) and handles it. This one
    /// stays in sight below, with the item marked.
    pub fn submenu(&mut self, entries: Vec<Entry>, at: POINT) -> Choice {
        let light = with_menu(self.hwnd, |m| m.light).unwrap_or(false);
        let Some(mut child) = Popup::create(entries, at, false, light, Some(self.hwnd)) else {
            return Choice::default();
        };
        let mut choice = child.run();
        drop(child);
        if choice.outside && self.contains_cursor() {
            // The click landed on this menu, and it only closes the submenu.
            choice.outside = false;
            with_menu(self.hwnd, |m| m.ignore_up = true);
        }
        choice
    }

    /// Changes the content without closing the menu (after removing an item, or with what
    /// was found).
    pub fn set_entries(&mut self, entries: Vec<Entry>) {
        let frame = with_menu(self.hwnd, |m| {
            m.entries = entries;
            m.layout();
            // Another size, another canvas.
            m.target = None;
            m.frame()
        });
        let Some((x, y, w, h)) = frame else {
            return;
        };
        unsafe {
            let _ = SetWindowPos(self.hwnd, None, x, y, w, h, SWP_NOACTIVATE | SWP_NOZORDER);
            with_menu(self.hwnd, |m| m.reselect());
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn contains_cursor(&self) -> bool {
        let (mut pt, mut rect) = (POINT::default(), RECT::default());
        unsafe {
            let _ = GetCursorPos(&mut pt);
            let _ = GetWindowRect(self.hwnd, &mut rect);
        }
        pt.x >= rect.left && pt.x < rect.right && pt.y >= rect.top && pt.y < rect.bottom
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        // Off the list (and its canvas released) before destroying the window, so that its last
        // messages do not find a menu any more.
        let menu = MENUS.with(|cell| {
            let mut menus = cell.borrow_mut();
            menus.iter().position(|m| m.hwnd == self.hwnd).map(|i| menus.remove(i))
        });
        drop(menu);
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Makes the window of the menu, already placed and in sight, and adds it to
/// `MENUS`. With an `owner` (a submenu) it always stays on top of it and gives the
/// focus back to it when it closes.
fn create_window(
    instance: HINSTANCE,
    entries: Vec<Entry>,
    at: POINT,
    above: bool,
    light: bool,
    owner: Option<HWND>,
) -> Result<HWND> {
    unsafe {
        if !REGISTERED.with(|r| *r.borrow()) {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(menu_wndproc),
                hInstance: instance,
                lpszClassName: w!("MacwinGlassMenu"),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            });
            REGISTERED.with(|r| *r.borrow_mut() = true);
        }
        let (work, scale) = monitor_at(at);
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let family = if crate::render::font_exists(&dwrite, "Segoe UI Variable Text") {
            "Segoe UI Variable Text"
        } else {
            "Segoe UI"
        };
        let icon_family = if crate::render::font_exists(&dwrite, "Segoe Fluent Icons") {
            "Segoe Fluent Icons"
        } else {
            "Segoe MDL2 Assets"
        };
        let text = crate::render::text_format(&dwrite, family, DWRITE_FONT_WEIGHT_NORMAL, FONT)?;
        let small = crate::render::text_format(&dwrite, family, DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.5)?;
        let icons = crate::render::text_format(&dwrite, icon_family, DWRITE_FONT_WEIGHT_NORMAL, 12.0)?;
        let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            w!("MacwinGlassMenu"),
            w!("macwin menu"),
            WS_POPUP,
            at.x,
            at.y,
            10,
            10,
            owner,
            None,
            Some(instance),
            None,
        )?;
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as *const c_void, 4);
        let border = 0xFFFF_FFFEu32; // without the border of DWM, which we draw
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &border as *const _ as *const c_void, 4);
        let margins = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        backdrop::apply_accent(hwnd, 3, 0); // blur

        let mut menu = Menu {
            hwnd,
            entries,
            rows: Vec::new(),
            width: MIN_W,
            scale,
            light,
            selected: None,
            result: 0,
            right: false,
            done: false,
            outside: false,
            typed_text: String::new(),
            typed: false,
            woken: false,
            pointer: None,
            shown: false,
            ignore_up: false,
            at,
            above,
            work,
            dwrite,
            factory,
            text,
            small,
            icons,
            target: None,
            size_px: (1, 1),
        };
        menu.layout();
        let (x, y, w, h) = menu.frame();
        MENUS.with(|cell| cell.borrow_mut().push(menu));

        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
        let _ = ShowWindow(hwnd, SW_SHOW);
        Ok(hwnd)
    }
}

