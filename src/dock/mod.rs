//! A dock like the one of macOS, a glass base with icons that grow under the pointer.
//!
//! It takes three windows:
//! - `panel`, the base. A normal window with the blur of DWM and round corners,
//!   which moves and stretches as the icons grow.
//! - `layer`, on top of it, transparent pixel by pixel (a layered window). The
//!   icons are drawn there, and as they grow they stick out of the base. Where
//!   there is nothing (alpha 0), clicks go through to the windows below.
//! - `trigger`, an invisible line of 1 px at the bottom edge of the screen. With
//!   the dock hidden, it comes up when the pointer gets there.
//!
//! It is drawn with software Direct2D in a bitmap in memory, which is then handed
//! to Windows with `UpdateLayeredWindow`, once per refresh of the monitor at most
//! (see `frame.rs`).

pub mod apps;
mod frame;
mod icons;
mod picker;

use std::collections::{HashMap, HashSet};
use std::f32::consts::PI;
use std::ffi::c_void;
use std::time::Instant;

use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1Bitmap, ID2D1DCRenderTarget,
    ID2D1DeviceContext, ID2D1Factory, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_METRICS,
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLACK_BRUSH, BLENDFUNCTION,
    BeginPaint, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    EndPaint, FillRect, GetStockObject, HBITMAP, HBRUSH, HDC, HGDIOBJ, PAINTSTRUCT, SelectObject,
};
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE,
};
use windows::Win32::UI::Shell::{ABN_FULLSCREENAPP, ABN_POSCHANGED};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow,
    EVENT_OBJECT_CLOAKED, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_NAMECHANGE,
    EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED, GA_ROOT, GetAncestor, GetCursorPos,
    GWL_EXSTYLE, GetForegroundWindow, GetWindowLongW, HWND_TOPMOST, IDC_ARROW, KillTimer, LWA_ALPHA,
    LoadCursorW, MA_NOACTIVATE, RegisterClassW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SetLayeredWindowAttributes, SetTimer, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WM_ACTIVATE,
    WA_INACTIVE, WM_APP, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{Interface, Result, w};
use windows_numerics::Vector2;

use crate::foreground::NameCache;
use crate::style::Style;
use crate::{appbar, backdrop};

// Sizes in DIPs.
const ICON: f32 = 48.0;
const MAX_ICON: f32 = 76.0;
const GAP: f32 = 6.0;
const PAD: f32 = 8.0;
const PANEL_H: f32 = ICON + 2.0 * PAD;
const MARGIN_BOTTOM: f32 = 6.0;
const MARGIN_TOP: f32 = 4.0;
/// Strip reserved at the bottom if the dock does not hide by itself.
const RESERVED: f32 = PANEL_H + MARGIN_BOTTOM + MARGIN_TOP;
/// Room above for the icons to grow and bounce, and for the name.
const HEADROOM: f32 = (MAX_ICON - ICON) + 44.0;
const LAYER_H: f32 = RESERVED + HEADROOM;
/// Room at each side of the dock inside the layer, for the magnifier and the names.
const SIDE_ROOM: f32 = 260.0;
const SEPARATOR_W: f32 = 13.0;
/// How far the magnifier reaches at each side of the pointer, in icons.
const REACH: f32 = 3.0;
/// Radius of the corners that Windows 11 draws (DWMWCP_ROUND), in px.
const PANEL_RADIUS_PX: f32 = 8.0;

/// How long the magnifier takes to arrive (time constant, s).
const MAGNIFY_TAU: f32 = 0.06;
/// How long the dock takes to go up or down (s).
const REVEAL_SECS: f32 = 0.2;
/// How long the pointer has to rest on the edge for it to come up (ms).
const REVEAL_DWELL_MS: u32 = 90;
/// How often to check whether the pointer has left the dock, to hide it (ms).
const HIDE_POLL_MS: u32 = 150;
const BOUNCE_HEIGHT: f32 = 20.0;
const BOUNCE_PERIOD: f32 = 0.55;
const BOUNCE_MAX_SECS: f32 = 3.3;
const DRAG_THRESHOLD: f32 = 5.0;

pub const WM_DOCK_APPBAR: u32 = WM_APP + 10;
const WM_DOCK_FRAME: u32 = WM_APP + 11;
const TIMER_REFRESH: usize = 11;
const TIMER_REVEAL: usize = 12;
const TIMER_HIDE_POLL: usize = 13;
const TIMER_FRAME_RETRY: usize = 14;
/// When to try again a message that came while the app was busy (ms).
const RETRY_MS: u32 = 15;
const MENU_NEW: i32 = 10;
const MENU_PIN: i32 = 11;
const MENU_CLOSE: i32 = 12;
const MENU_WINDOW_BASE: i32 = 1000;

#[derive(Clone, Copy, PartialEq, Debug)]
enum SlotKind {
    App(usize),
    Separator,
    /// Slot where the icon that is being dragged will land.
    Placeholder,
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    kind: SlotKind,
    x: f32,
    w: f32,
}

/// How much magnifier goes to an icon that is `d` icons away from the pointer, as a
/// bell that fades out at `REACH` icons.
///
/// Added over all the icons of an endless row it always gives `REACH`, wherever the
/// pointer is. That is why the dock measures the same while the pointer goes from
/// one icon to the next, and the base has no reason to move.
fn bell(d: f32) -> f32 {
    if d.abs() < REACH { (1.0 + (PI * d / REACH).cos()) / 2.0 } else { 0.0 }
}

/// Position and size of each slot with the magnifier applied.
///
/// `amount` (0-1) is how much magnifier there is (animated as the pointer comes and
/// goes).
///
/// The magnifier is measured in icons, not in pixels. The pointer is "at icon 2.3"
/// and each icon grows depending on how far that is. What grows is shared between
/// both sides as if the row had no end, so only what is less than `REACH` icons away
/// from the pointer moves. The rest of the dock and the edges of the base stay put, so
/// going from one icon to the next, or over the separator, moves nothing that is not
/// under the magnifier.
fn layout(kinds: &[SlotKind], width: f32, mouse_x: f32, amount: f32) -> Vec<Slot> {
    let base_w = |k: &SlotKind| match k {
        SlotKind::Separator => SEPARATOR_W,
        _ => ICON,
    };
    let n = kinds.len();
    if n == 0 {
        return Vec::new();
    }
    let gaps = GAP * (n - 1) as f32;
    let total_base: f32 = kinds.iter().map(base_w).sum::<f32>() + gaps;
    let start = ((width - total_base) / 2.0).round();

    // Where the pointer is, counted in icons. 0 is the centre of the first one, 1 of
    // the second… The separator does not count. While the pointer crosses it, it stays
    // on the border between its two neighbours.
    let pitch = ICON + GAP;
    let mut apps = 0.0;
    let mut pointer = None;
    let mut x = start;
    for k in kinds {
        let w = base_w(k);
        let inside = pointer.is_none() && mouse_x < x + w + GAP / 2.0;
        if *k == SlotKind::Separator {
            if inside {
                pointer = Some(apps - 0.5);
            }
        } else {
            if inside {
                pointer = Some(apps - 0.5 + (mouse_x - (x - GAP / 2.0)) / pitch);
            }
            apps += 1.0;
        }
        x += w + GAP;
    }
    let last = apps - 0.5;
    let t = pointer.unwrap_or(last + (mouse_x - (x - GAP / 2.0)) / pitch);
    // In the padding of both ends the pointer is still over the dock, and it counts as if
    // it were on the edge of the first or the last icon.
    let slack = (PAD - GAP / 2.0) / pitch;
    let t = if t < -0.5 {
        (t + slack).min(-0.5)
    } else if t > last {
        (t - slack).max(last)
    } else {
        t
    };

    let grow = (MAX_ICON - ICON) * amount;
    let mut index = 0.0;
    let widths: Vec<f32> = kinds
        .iter()
        .map(|k| match k {
            SlotKind::Separator => SEPARATOR_W,
            _ => {
                let w = ICON + grow * bell(index - t);
                index += 1.0;
                w
            }
        })
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + gaps;
    let extra = total - total_base;

    // How much the dock sticks out on the left. In the middle of the dock it is always
    // half of what grows. Near the start, minus what the icons that do not exist to the
    // left of the first one would have grown.
    let left = if t < -0.5 {
        0.0
    } else if t > last {
        extra
    } else {
        let missing: f32 = (1..=REACH as i32).map(|k| bell(-(k as f32) - t)).sum();
        (grow * (REACH / 2.0 - missing)).clamp(0.0, extra)
    };
    let new_start = (start - left).clamp(PAD + 4.0, (width - total - PAD - 4.0).max(PAD + 4.0));

    let mut x = new_start;
    kinds
        .iter()
        .zip(widths)
        .map(|(k, w)| {
            let slot = Slot { kind: *k, x, w };
            x += w + GAP;
            slot
        })
        .collect()
}

/// Curve of going up and down. It starts fast and slows down at the end.
fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Height of the bounce when an app opens, in parabolic jumps, like a ball.
fn bounce_offset(secs: f32) -> f32 {
    let phase = (secs / BOUNCE_PERIOD).fract();
    BOUNCE_HEIGHT * 4.0 * phase * (1.0 - phase)
}

fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F { left, top, right, bottom }
}

struct Target {
    rt: ID2D1DCRenderTarget,
    /// The same surface with the modern interface, which can scale the icons with a high
    /// quality cubic filter (sharper under the magnifier).
    ctx: Option<ID2D1DeviceContext>,
    hit: ID2D1SolidColorBrush,
    edge: ID2D1SolidColorBrush,
    dot: ID2D1SolidColorBrush,
    separator: ID2D1SolidColorBrush,
    tip_bg: ID2D1SolidColorBrush,
    tip_text: ID2D1SolidColorBrush,
    placeholder: ID2D1SolidColorBrush,
    /// Light veil over the base in light mode (see `render.rs`).
    veil: Option<ID2D1SolidColorBrush>,
    bitmaps: HashMap<String, ID2D1Bitmap>,
}

impl Target {
    fn draw_icon(&self, bitmap: &ID2D1Bitmap, r: &D2D_RECT_F, opacity: f32) {
        unsafe {
            match &self.ctx {
                Some(ctx) => ctx.DrawBitmap(
                    bitmap,
                    Some(r),
                    opacity,
                    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                    None,
                    None,
                ),
                None => self.rt.DrawBitmap(
                    bitmap,
                    Some(r),
                    opacity,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                ),
            }
        }
    }
}

/// What it takes to draw, Direct2D and the bitmap in memory.
struct Gfx {
    factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    label: IDWriteTextFormat,
    target: Option<Target>,
    dc: HDC,
    dib: Option<(HBITMAP, HGDIOBJ)>,
    dib_size: (i32, i32),
    /// Colours for Windows in light mode (if it changes, the brushes are made again).
    light: bool,
}

impl Gfx {
    fn new() -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let family = if crate::render::font_exists(&dwrite, "Segoe UI Variable Text") {
                "Segoe UI Variable Text"
            } else {
                "Segoe UI"
            };
            let label = crate::render::text_format(&dwrite, family, DWRITE_FONT_WEIGHT_NORMAL, 12.0)?;
            Ok(Self {
                factory,
                dwrite,
                label,
                target: None,
                dc: CreateCompatibleDC(None),
                dib: None,
                dib_size: (0, 0),
                light: false,
            })
        }
    }

    fn ensure(&mut self, width: i32, height: i32, dpi: f32) -> Result<()> {
        unsafe {
            if self.dib_size != (width, height) || self.dib.is_none() {
                if let Some((dib, old)) = self.dib.take() {
                    SelectObject(self.dc, old);
                    let _ = DeleteObject(dib.into());
                }
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: width,
                        biHeight: -height, // top to bottom
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits: *mut c_void = std::ptr::null_mut();
                let dib = CreateDIBSection(Some(self.dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
                let old = SelectObject(self.dc, dib.into());
                self.dib = Some((dib, old));
                self.dib_size = (width, height);
            }
            if self.target.is_none() {
                let props = D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    usage: D2D1_RENDER_TARGET_USAGE_NONE,
                    minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
                };
                let rt = self.factory.CreateDCRenderTarget(&props)?;
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                let brush = |c| rt.CreateSolidColorBrush(&c, None);
                // In light mode, what was white becomes black and the other way round.
                let (fg, bg) = if self.light { (0.0, 1.0) } else { (1.0, 0.0) };
                let tip = if self.light { 0.96 } else { 0.12 };
                self.target = Some(Target {
                    ctx: rt.cast().ok(),
                    // Almost invisible, but it makes the area of the dock receive the pointer.
                    hit: brush(rgba(bg, bg, bg, 2.0 / 255.0))?,
                    edge: brush(rgba(fg, fg, fg, if self.light { 0.12 } else { 0.18 }))?,
                    dot: brush(rgba(fg, fg, fg, if self.light { 0.7 } else { 0.85 }))?,
                    separator: brush(rgba(fg, fg, fg, 0.28))?,
                    tip_bg: brush(rgba(tip, tip, tip, 0.88))?,
                    tip_text: brush(rgba(fg, fg, fg, 0.92))?,
                    placeholder: brush(rgba(fg, fg, fg, 0.25))?,
                    veil: if self.light { Some(brush(rgba(0.97, 0.97, 0.97, 0.72))?) } else { None },
                    bitmaps: HashMap::new(),
                    rt,
                });
            }
            let t = self.target.as_ref().unwrap();
            t.rt.BindDC(self.dc, &RECT { left: 0, top: 0, right: width, bottom: height })?;
            t.rt.SetDpi(dpi, dpi);
            Ok(())
        }
    }
}

impl Drop for Gfx {
    fn drop(&mut self) {
        unsafe {
            if let Some((dib, old)) = self.dib.take() {
                SelectObject(self.dc, old);
                let _ = DeleteObject(dib.into());
            }
            let _ = DeleteDC(self.dc);
        }
    }
}

/// What it takes to build the context menu of an icon.
pub struct MenuSpec {
    index: usize,
    titles: Vec<String>,
    pinned: bool,
    can_pin: bool,
    can_launch: bool,
    light: bool,
}

#[derive(Clone, Copy)]
struct Press {
    index: usize,
    x: f32,
    /// Distance from the pointer to the centre of the icon when it was pressed.
    offset: f32,
}

#[derive(Clone, Copy)]
struct Drag {
    index: usize,
    offset: f32,
    /// Where it would land among the pinned ones, or `None` if it is dropped outside.
    target: Option<usize>,
}

pub struct Dock {
    instance: HINSTANCE,
    panel: HWND,
    layer: HWND,
    /// An invisible line at the bottom edge of each monitor, with the monitor that it
    /// belongs to. The dock comes up where you take the pointer.
    triggers: Vec<(HWND, RECT)>,
    /// Monitor whose edge has been touched, where the dock will go.
    pending_monitor: Option<RECT>,
    style: Style,
    light: bool,
    registered: bool,
    /// Turned on by the user (Win+Shift+B).
    shown: bool,
    fullscreen: bool,
    autohide: bool,
    dpi: u32,
    monitor: RECT,
    /// Layer with the dock fully out, as x, y, width and height in px.
    layer_px: RECT,
    panel_px: RECT,
    /// Area that counts as "the pointer is on the dock", in screen px.
    hit_px: RECT,
    pinned: Vec<apps::Pinned>,
    entries: Vec<apps::AppEntry>,
    known: HashSet<isize>,
    names: NameCache,
    icons: icons::IconLoader,
    gfx: Gfx,
    clock: frame::FrameClock,
    last_frame: Instant,
    dirty: bool,
    mouse_x: f32,
    hovering: bool,
    tracking: bool,
    amount: f32,
    /// Linear progress of coming up (0 = hidden, 1 = out).
    reveal: f32,
    reveal_target: f32,
    windows_visible: bool,
    reveal_armed: bool,
    outside_polls: u32,
    menu_open: bool,
    hover: Option<usize>,
    slots: Vec<Slot>,
    press: Option<Press>,
    drag: Option<Drag>,
    bounces: HashMap<String, Instant>,
    /// Thumbnails of the windows of an app (click on an icon that has several).
    picker: picker::Picker,
    /// Icon whose picker is open (to close it when it is pressed again).
    picker_for: Option<usize>,
}

fn with_dock<R>(f: impl FnOnce(&mut Dock) -> R) -> Option<R> {
    crate::with_app(|app| app.dock.as_mut().map(f)).flatten()
}

fn point_in(r: &RECT, p: &POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

impl Dock {
    pub fn new(instance: HINSTANCE, style: Style, light: bool, autohide: bool) -> Result<Self> {
        unsafe {
            let cursor = LoadCursorW(None, IDC_ARROW)?;
            for class in [w!("MacwinDockPanel"), w!("MacwinDockLayer"), w!("MacwinDockTrigger")] {
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(dock_wndproc),
                    hInstance: instance,
                    lpszClassName: class,
                    hCursor: cursor,
                    ..Default::default()
                });
            }
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(picker_wndproc),
                hInstance: instance,
                lpszClassName: w!("MacwinPicker"),
                hCursor: cursor,
                ..Default::default()
            });
            let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
            let create = |ex, class, owner: Option<HWND>| {
                CreateWindowExW(ex, class, w!("macwin dock"), WS_POPUP, 0, 0, 10, 10, owner, None, Some(instance), None)
            };
            let panel = create(ex, w!("MacwinDockPanel"), None)?;
            // The layer of icons is "owned" by the base, so that Windows always keeps it
            // right on top of it.
            let layer = create(ex | WS_EX_LAYERED, w!("MacwinDockLayer"), Some(panel))?;
            // The picker does take the focus, so that it closes with Esc or a click outside.
            let picker_hwnd = create(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, w!("MacwinPicker"), None)?;

            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                panel,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const _ as *const c_void,
                size_of_val(&corner) as u32,
            );
            let border = 0xFFFF_FFFEu32; // DWMWA_COLOR_NONE
            let _ = DwmSetWindowAttribute(
                panel,
                DWMWA_BORDER_COLOR,
                &border as *const _ as *const c_void,
                size_of_val(&border) as u32,
            );
            let margins = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
            let _ = DwmExtendFrameIntoClientArea(panel, &margins);

            let mut names = NameCache::default();
            let pinned = apps::load_pinned_paths()
                .iter()
                .map(|p| apps::resolve_pinned(p, &mut names))
                .collect();

            let gfx = Gfx::new()?;
            let picker = picker::Picker::new(picker_hwnd, gfx.factory.clone(), gfx.dwrite.clone());
            let mut dock = Self {
                instance,
                panel,
                layer,
                triggers: Vec::new(),
                pending_monitor: None,
                style,
                light,
                registered: false,
                shown: false,
                fullscreen: false,
                autohide,
                dpi: 96,
                monitor: RECT::default(),
                layer_px: RECT::default(),
                panel_px: RECT::default(),
                hit_px: RECT::default(),
                pinned,
                entries: Vec::new(),
                known: HashSet::new(),
                names,
                icons: icons::IconLoader::new()?,
                gfx,
                clock: frame::FrameClock::new(layer, WM_DOCK_FRAME),
                last_frame: Instant::now(),
                dirty: false,
                mouse_x: 0.0,
                hovering: false,
                tracking: false,
                amount: 0.0,
                reveal: 1.0,
                reveal_target: 1.0,
                windows_visible: false,
                reveal_armed: false,
                outside_polls: 0,
                menu_open: false,
                hover: None,
                slots: Vec::new(),
                press: None,
                drag: None,
                bounces: HashMap::new(),
                picker,
                picker_for: None,
            };
            dock.set_look(style, light);
            Ok(dock)
        }
    }

    pub fn panel_hwnd(&self) -> HWND {
        self.panel
    }

    pub fn autohide(&self) -> bool {
        self.autohide
    }

    /// Monitor where the dock is.
    pub fn monitor(&self) -> RECT {
        self.monitor
    }

    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen
    }

    /// Style of the bar and theme of Windows (light or dark).
    pub fn set_look(&mut self, style: Style, light: bool) {
        self.style = style;
        let (accent, tint) = style.dock_accent(light);
        backdrop::apply_accent(self.panel, accent, tint);
        self.picker.set_light(light);
        if light != self.light || self.gfx.light != light {
            self.light = light;
            self.gfx.light = light;
            // Brushes and bitmaps belong to the target, so they are made again.
            self.gfx.target = None;
        }
        self.render();
    }

    pub fn set_autohide(&mut self, autohide: bool) {
        self.autohide = autohide;
        if !self.shown {
            return;
        }
        if autohide {
            self.reveal_target = 0.0;
        } else {
            self.reveal = 1.0;
            self.reveal_target = 1.0;
            self.show_windows();
        }
        self.place();
        self.request_frame();
    }

    /// Places everything. It reserves the strip at the bottom (or not) and works out the layer.
    pub fn place(&mut self) {
        let monitors = crate::monitors();
        self.sync_triggers(&monitors);
        // If it hides by itself, the dock stays on the monitor where it was last used (if
        // it is still connected). If it is fixed, always on the primary one.
        let current = monitors.iter().find(|m| m.rect == self.monitor).copied();
        let chosen = match current {
            Some(m) if self.autohide => m,
            _ => monitors.iter().find(|m| m.primary).or(monitors.first()).copied().unwrap_or(
                crate::Monitor { rect: crate::primary_monitor().0, dpi: 96, primary: true },
            ),
        };
        self.move_to(chosen);
    }

    /// Takes the dock to another monitor (or places it again on the same one).
    fn move_to(&mut self, monitor: crate::Monitor) {
        let monitor_changed = monitor.rect != self.monitor;
        self.monitor = monitor.rect;
        self.dpi = monitor.dpi;
        let monitor = monitor.rect;
        let s = self.dpi as f32 / 96.0;
        if monitor_changed && self.registered {
            appbar::remove(self.panel);
            self.registered = false;
        }

        let bottom = if self.autohide {
            if self.registered {
                appbar::remove(self.panel);
                self.registered = false;
            }
            monitor.bottom
        } else {
            if !self.registered {
                self.registered = appbar::register(self.panel, WM_DOCK_APPBAR);
            }
            appbar::set_pos_bottom(self.panel, monitor, (RESERVED * s).round() as i32).bottom
        };

        self.update_layer_rect(bottom);
        self.update_trigger();
        self.render();
    }

    /// A line of 1 px at the bottom edge of each monitor.
    fn sync_triggers(&mut self, monitors: &[crate::Monitor]) {
        let wanted: Vec<RECT> = monitors.iter().map(|m| m.rect).collect();
        if self.triggers.iter().map(|(_, r)| *r).eq(wanted.iter().copied()) {
            return;
        }
        for (hwnd, _) in self.triggers.drain(..) {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        for rect in wanted {
            let created = unsafe {
                CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                    w!("MacwinDockTrigger"),
                    w!("macwin dock"),
                    WS_POPUP,
                    rect.left,
                    rect.bottom - 1,
                    rect.right - rect.left,
                    1,
                    None,
                    None,
                    Some(self.instance),
                    None,
                )
            };
            if let Ok(hwnd) = created {
                unsafe {
                    // Practically invisible, but it receives the pointer.
                    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 1, LWA_ALPHA);
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        rect.left,
                        rect.bottom - 1,
                        rect.right - rect.left,
                        1,
                        SWP_NOACTIVATE,
                    );
                }
                self.triggers.push((hwnd, rect));
            }
        }
    }

    /// The layer is only as wide as the dock (plus room for the magnifier). The less
    /// there is to draw and copy in each frame, the smoother it goes.
    fn update_layer_rect(&mut self, bottom: i32) {
        let s = self.dpi as f32 / 96.0;
        let kinds = self.kinds();
        let base: f32 = kinds
            .iter()
            .map(|k| if *k == SlotKind::Separator { SEPARATOR_W } else { ICON })
            .sum::<f32>()
            + GAP * kinds.len().saturating_sub(1) as f32;
        let monitor_w = self.monitor.right - self.monitor.left;
        let width = (((base + 2.0 * (PAD + SIDE_ROOM)) * s).ceil() as i32).min(monitor_w);
        let height = (LAYER_H * s).round() as i32;
        let left = self.monitor.left + (monitor_w - width) / 2;
        self.layer_px = RECT { left, top: bottom - height, right: left + width, bottom };
    }

    fn update_trigger(&self) {
        let visible = self.shown && self.autohide && !self.fullscreen;
        for (hwnd, _) in &self.triggers {
            unsafe {
                let _ = ShowWindow(*hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
    }

    fn show_windows(&mut self) {
        if self.windows_visible || self.fullscreen {
            return;
        }
        self.windows_visible = true;
        self.renew_icons();
        self.render();
        unsafe {
            let _ = ShowWindow(self.panel, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(self.layer, SW_SHOWNOACTIVATE);
        }
        self.raise_windows();
    }

    /// Sometimes Windows leaves our "always on top" windows below the normal ones (they
    /// keep WS_EX_TOPMOST, but not their place). The dock then comes up behind and the
    /// trigger is covered by the maximized window.
    fn raise_windows(&self) {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        unsafe {
            // First the panel and then the layer, which goes on top.
            let _ = SetWindowPos(self.panel, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
            let _ = SetWindowPos(self.layer, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
        }
    }

    /// The active window has changed. Take back the place on top of everything. If the
    /// new one is "always on top" too (the overlay of the Snipping Tool…), it is not
    /// overtaken.
    pub fn on_foreground(&self, hwnd: HWND) {
        if !self.shown || self.fullscreen {
            return;
        }
        let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        if ex & WS_EX_TOPMOST.0 != 0 {
            return;
        }
        if self.autohide {
            for (trigger, _) in &self.triggers {
                unsafe {
                    let _ = SetWindowPos(*trigger, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
            }
        }
        if self.windows_visible {
            self.raise_windows();
        }
    }

    fn hide_windows(&mut self) {
        self.windows_visible = false;
        unsafe {
            let _ = ShowWindow(self.layer, SW_HIDE);
            let _ = ShowWindow(self.panel, SW_HIDE);
        }
    }

    pub fn show(&mut self) {
        self.shown = true;
        self.place();
        self.refresh();
        if self.autohide {
            self.reveal = 0.0;
            self.reveal_target = 0.0;
        } else {
            self.reveal = 1.0;
            self.reveal_target = 1.0;
            self.show_windows();
        }
    }

    pub fn hide(&mut self) {
        self.shown = false;
        self.clock.stop();
        self.hide_windows();
        self.update_trigger();
        if self.registered {
            appbar::remove(self.panel);
            self.registered = false;
        }
    }

    /// Explorer has restarted, and the space has to be reserved again.
    pub fn reregister(&mut self) {
        self.registered = false;
        if self.shown {
            self.place();
        }
    }

    pub fn destroy(&mut self) {
        self.clock.stop();
        self.picker.close();
        appbar::remove(self.panel);
        unsafe {
            let _ = DestroyWindow(self.picker.hwnd);
            for (hwnd, _) in self.triggers.drain(..) {
                let _ = DestroyWindow(hwnd);
            }
            let _ = DestroyWindow(self.layer);
            let _ = DestroyWindow(self.panel);
        }
    }

    pub fn set_fullscreen(&mut self, fullscreen: bool) {
        if self.fullscreen == fullscreen {
            return;
        }
        self.fullscreen = fullscreen;
        if !self.shown {
            return;
        }
        if fullscreen {
            self.hide_windows();
        } else if !self.autohide || self.reveal_target > 0.0 {
            self.show_windows();
        }
        self.update_trigger();
    }

    /// Looks again at which windows are open.
    pub fn refresh(&mut self) {
        // With an icon in hand nothing changes (it is tried again later).
        if self.drag.is_some() || self.press.is_some() {
            unsafe {
                SetTimer(Some(self.layer), TIMER_REFRESH, 300, None);
            }
            return;
        }
        let windows = apps::task_windows();
        self.known = windows.iter().map(|w| w.hwnd.0 as isize).collect();
        self.entries = apps::build(&self.pinned, windows, &mut self.names);
        // Already open, so it stops bouncing.
        let opened: HashSet<String> = self
            .entries
            .iter()
            .filter(|e| !e.windows.is_empty())
            .map(|e| e.icon_key())
            .collect();
        self.bounces.retain(|k, _| !opened.contains(k));
        if self.shown {
            let bottom = self.layer_px.bottom;
            self.update_layer_rect(bottom);
        }
        if self.windows_visible {
            self.renew_icons();
        }
        self.render();
    }

    /// An app that is updated may bring another icon. Its files are looked at when the dock
    /// comes up and, while it is in sight, when windows come and go. Never while drawing.
    fn renew_icons(&mut self) {
        let size = self.icon_px();
        for entry in &self.entries {
            let key = entry.icon_key();
            let renewed = self.icons.renew(&key, &entry.icon_sources, size);
            if let (true, Some(target)) = (renewed, &mut self.gfx.target) {
                target.bitmaps.remove(&key);
            }
        }
    }

    /// Side of the largest icon that is drawn, in px.
    fn icon_px(&self) -> i32 {
        (MAX_ICON * self.dpi as f32 / 96.0).ceil() as i32
    }

    fn reload_pinned(&mut self) {
        let paths = apps::load_pinned_paths();
        self.pinned = paths.iter().map(|p| apps::resolve_pinned(p, &mut self.names)).collect();
        self.refresh();
    }

    /// The language of the menus has changed, and some names go with it.
    pub fn rename(&mut self) {
        self.names = NameCache::default();
        self.reload_pinned();
    }

    /// Messages from Windows about windows. It only refreshes if they can affect the dock.
    pub fn on_window_event(&mut self, event: u32, hwnd: HWND) {
        let known = self.known.contains(&(hwnd.0 as isize));
        let relevant = match event {
            EVENT_OBJECT_DESTROY | EVENT_OBJECT_HIDE | EVENT_OBJECT_CLOAKED => known,
            EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED | EVENT_OBJECT_NAMECHANGE => {
                !known && unsafe { GetAncestor(hwnd, GA_ROOT) } == hwnd
            }
            _ => false,
        };
        if relevant {
            // Messages that come together are joined in a single refresh.
            unsafe {
                SetTimer(Some(self.layer), TIMER_REFRESH, 150, None);
            }
        }
    }

    fn kinds(&self) -> Vec<SlotKind> {
        let dragged = self.drag.map(|d| d.index);
        let pinned: Vec<usize> = (0..self.entries.len())
            .filter(|&i| self.entries[i].pinned.is_some() && Some(i) != dragged)
            .collect();
        let others: Vec<usize> = (0..self.entries.len())
            .filter(|&i| self.entries[i].pinned.is_none() && Some(i) != dragged)
            .collect();
        let target = self.drag.and_then(|d| d.target);

        let mut kinds = Vec::with_capacity(self.entries.len() + 2);
        for (k, &i) in pinned.iter().enumerate() {
            if target == Some(k) {
                kinds.push(SlotKind::Placeholder);
            }
            kinds.push(SlotKind::App(i));
        }
        if target.is_some_and(|t| t >= pinned.len()) {
            kinds.push(SlotKind::Placeholder);
        }
        if !others.is_empty() && !kinds.is_empty() {
            kinds.push(SlotKind::Separator);
        }
        kinds.extend(others.into_iter().map(SlotKind::App));
        kinds
    }

    fn request_frame(&mut self) {
        self.dirty = true;
        self.clock.start();
    }

    /// A frame. Moves the animations on by the real time that has gone by.
    fn on_frame(&mut self) {
        self.clock.handled();
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.05);
        self.last_frame = now;
        let mut busy = false;

        let target = if self.hovering || self.drag.is_some() { 1.0 } else { 0.0 };
        if self.amount != target {
            self.amount += (target - self.amount) * (1.0 - (-dt / MAGNIFY_TAU).exp());
            if (target - self.amount).abs() < 0.003 {
                self.amount = target;
            }
            busy = true;
        }

        if self.reveal != self.reveal_target {
            let step = dt / REVEAL_SECS;
            self.reveal = if self.reveal < self.reveal_target {
                (self.reveal + step).min(self.reveal_target)
            } else {
                (self.reveal - step).max(self.reveal_target)
            };
            busy = true;
        }

        self.bounces.retain(|_, start| start.elapsed().as_secs_f32() < BOUNCE_MAX_SECS);
        busy |= !self.bounces.is_empty();

        if busy || self.dirty {
            self.dirty = false;
            self.render();
        }
        if self.autohide && self.reveal == 0.0 && self.reveal_target == 0.0 && self.windows_visible {
            self.hide_windows();
        }
        if !busy {
            self.clock.stop();
        }
    }

    fn render(&mut self) {
        if !self.shown || !self.windows_visible {
            return;
        }
        let dpi = self.dpi as f32;
        let s = dpi / 96.0;
        let width = (self.layer_px.right - self.layer_px.left) as f32 / s;
        let slots = layout(&self.kinds(), width, self.mouse_x, self.amount);

        self.hover = if self.hovering && self.drag.is_none() {
            slots.iter().find_map(|slot| match slot.kind {
                SlotKind::App(i)
                    if self.mouse_x >= slot.x - GAP / 2.0
                        && self.mouse_x <= slot.x + slot.w + GAP / 2.0 =>
                {
                    Some(i)
                }
                _ => None,
            })
        } else {
            None
        };

        match self.draw(&slots, dpi) {
            Ok((panel, hit)) => self.present(panel, hit, s),
            Err(e) => {
                eprintln!("dock: {e}");
                self.gfx.target = None;
            }
        }
        self.slots = slots;
    }

    fn icon_rect(slot: &Slot, icon_bottom: f32, lift: f32) -> D2D_RECT_F {
        rect(slot.x, icon_bottom - slot.w - lift, slot.x + slot.w, icon_bottom - lift)
    }

    fn draw(&mut self, slots: &[Slot], dpi: f32) -> Result<(D2D_RECT_F, D2D_RECT_F)> {
        let w = self.layer_px.right - self.layer_px.left;
        let h = self.layer_px.bottom - self.layer_px.top;
        self.gfx.ensure(w, h, dpi)?;
        let icon_px = self.icon_px();

        // Icons that we do not have as a Direct2D bitmap yet.
        {
            let target = self.gfx.target.as_mut().unwrap();
            for entry in &self.entries {
                let key = entry.icon_key();
                if target.bitmaps.contains_key(&key) {
                    continue;
                }
                if let Some(wic) = self.icons.get(&key, &entry.icon_sources, icon_px) {
                    if let Ok(bmp) = unsafe { target.rt.CreateBitmapFromWicBitmap(&wic, None) } {
                        target.bitmaps.insert(key, bmp);
                    }
                }
            }
        }

        let t = self.gfx.target.as_ref().unwrap();
        // The base is a separate window and can only be at whole pixels. Its border and its
        // veil are drawn here, so they are fitted to the same pixels. Otherwise, half a
        // pixel dances between them while it grows.
        let s = dpi / 96.0;
        let snap = |v: f32| (v * s).round() / s;
        let bottom = snap(LAYER_H - MARGIN_BOTTOM);
        let (left, right) = match (slots.first(), slots.last()) {
            (Some(a), Some(b)) => (snap(a.x - PAD), snap(b.x + b.w + PAD)),
            _ => (0.0, 0.0),
        };
        let panel = rect(left, snap(bottom - PANEL_H), right, bottom);
        let icon_bottom = bottom - PAD;
        let tallest = slots.iter().map(|s| s.w).fold(ICON, f32::max);
        // With the dock that hides by itself, the gap down to the edge of the screen counts
        // as dock too (otherwise it would hide on the way down).
        let hit_bottom = if self.autohide { LAYER_H } else { panel.bottom };
        let hit = rect(panel.left, icon_bottom - tallest, panel.right, hit_bottom);

        unsafe {
            t.rt.BeginDraw();
            t.rt.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
            t.rt.FillRectangle(&hit, &t.hit);

            let radius = PANEL_RADIUS_PX * 96.0 / dpi;
            if let Some(veil) = &t.veil {
                t.rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: panel, radiusX: radius, radiusY: radius },
                    veil,
                );
            }
            t.rt.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: rect(panel.left + 0.5, panel.top + 0.5, panel.right - 0.5, panel.bottom - 0.5),
                    radiusX: radius,
                    radiusY: radius,
                },
                &t.edge,
                1.0,
                None,
            );

            for slot in slots {
                match slot.kind {
                    SlotKind::Separator => {
                        let cx = (slot.x + slot.w / 2.0).round();
                        t.rt.FillRectangle(
                            &rect(cx - 0.5, panel.top + 12.0, cx + 0.5, panel.bottom - 12.0),
                            &t.separator,
                        );
                    }
                    SlotKind::Placeholder => {}
                    SlotKind::App(i) => {
                        let entry = &self.entries[i];
                        let key = entry.icon_key();
                        let lift = self
                            .bounces
                            .get(&key)
                            .map_or(0.0, |start| bounce_offset(start.elapsed().as_secs_f32()));
                        let r = Self::icon_rect(slot, icon_bottom, lift);
                        match t.bitmaps.get(&key) {
                            Some(bmp) => t.draw_icon(bmp, &r, 1.0),
                            None => t.rt.FillRoundedRectangle(
                                &D2D1_ROUNDED_RECT { rect: r, radiusX: 10.0, radiusY: 10.0 },
                                &t.placeholder,
                            ),
                        }
                        if !entry.windows.is_empty() {
                            t.rt.FillEllipse(
                                &D2D1_ELLIPSE {
                                    point: Vector2 { X: slot.x + slot.w / 2.0, Y: panel.bottom - 3.5 },
                                    radiusX: 2.0,
                                    radiusY: 2.0,
                                },
                                &t.dot,
                            );
                        }
                    }
                }
            }

            // The icon that is being dragged goes with the pointer, on top of everything.
            if let Some(drag) = self.drag {
                let size = slots
                    .iter()
                    .find(|s| s.kind == SlotKind::Placeholder)
                    .map_or(ICON * (1.0 + (MAX_ICON / ICON - 1.0) * self.amount), |s| s.w);
                let x = self.mouse_x - drag.offset - size / 2.0;
                let r = rect(x, icon_bottom - size, x + size, icon_bottom);
                if let Some(bmp) = self.entries.get(drag.index).and_then(|e| t.bitmaps.get(&e.icon_key())) {
                    t.draw_icon(bmp, &r, 0.85);
                }
            }

            // Name of the app over the icon, as in macOS (not with the thumbnails open, as one
            // would be on top of the other).
            if let Some(i) = self.hover.filter(|_| !self.picker.is_open()) {
                let slot = slots.iter().find(|s| s.kind == SlotKind::App(i));
                if let (Some(slot), true) = (slot, self.amount > 0.5) {
                    let text: Vec<u16> = self.entries[i].name.encode_utf16().collect();
                    let tip_h = 24.0;
                    let layout = self.gfx.dwrite.CreateTextLayout(&text, &self.gfx.label, 600.0, tip_h)?;
                    let mut m = DWRITE_TEXT_METRICS::default();
                    layout.GetMetrics(&mut m)?;
                    let tip_w = m.widthIncludingTrailingWhitespace + 20.0;
                    let cx = slot.x + slot.w / 2.0;
                    let top = icon_bottom - slot.w - 10.0 - tip_h;
                    let left = (cx - tip_w / 2.0).round();
                    t.rt.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: rect(left, top, left + tip_w, top + tip_h),
                            radiusX: 6.0,
                            radiusY: 6.0,
                        },
                        &t.tip_bg,
                    );
                    t.rt.DrawTextLayout(
                        Vector2 { X: left + 10.0, Y: top },
                        &layout,
                        &t.tip_text,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    );
                }
            }

            t.rt.EndDraw(None, None)?;
        }
        Ok((panel, hit))
    }

    /// Hands the drawing to Windows and places the glass base below.
    fn present(&mut self, panel: D2D_RECT_F, hit: D2D_RECT_F, s: f32) {
        // While the dock hides, everything goes down below the edge.
        let slide = if self.autohide {
            ((1.0 - ease_out_cubic(self.reveal)) * (PANEL_H + MARGIN_BOTTOM + 2.0) * s).round() as i32
        } else {
            0
        };
        let origin = POINT { x: self.layer_px.left, y: self.layer_px.top + slide };
        let to_px = |r: &D2D_RECT_F| RECT {
            left: origin.x + (r.left * s).round() as i32,
            top: origin.y + (r.top * s).round() as i32,
            right: origin.x + (r.right * s).round() as i32,
            bottom: origin.y + (r.bottom * s).round() as i32,
        };
        self.hit_px = to_px(&hit);
        let px = to_px(&panel);
        unsafe {
            // First the base and then the icons. That way they are shown in the same frame, and
            // the base is not seen "chasing" the icons.
            if px != self.panel_px {
                self.panel_px = px;
                let _ = SetWindowPos(
                    self.panel,
                    None,
                    px.left,
                    px.top,
                    px.right - px.left,
                    px.bottom - px.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
            let size = SIZE {
                cx: self.layer_px.right - self.layer_px.left,
                cy: self.layer_px.bottom - self.layer_px.top,
            };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                self.layer,
                None,
                Some(&origin),
                Some(&size),
                Some(self.gfx.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    // ---------- Going up and down (dock that hides by itself) ----------

    fn on_trigger_touched(&mut self, trigger: HWND) {
        let Some(&(_, monitor)) = self.triggers.iter().find(|(h, _)| *h == trigger) else {
            return;
        };
        if self.autohide && self.shown && !self.fullscreen && self.reveal_target == 0.0 && !self.reveal_armed {
            self.reveal_armed = true;
            self.pending_monitor = Some(monitor);
            unsafe {
                SetTimer(Some(self.layer), TIMER_REVEAL, REVEAL_DWELL_MS, None);
            }
        }
    }

    /// The wait is over. If the pointer is still at the bottom, the dock comes up (on
    /// the monitor where the pointer is).
    fn on_reveal_timer(&mut self) {
        self.reveal_armed = false;
        let Some(m) = self.pending_monitor.take() else {
            return;
        };
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        if pt.y >= m.bottom - 2 && pt.x >= m.left && pt.x < m.right {
            if m != self.monitor {
                // It was hidden on another monitor, so it changes without an animation.
                self.hide_windows();
                self.reveal = 0.0;
                self.move_to(crate::monitor_of_rect(&m));
            }
            self.reveal_target = 1.0;
            self.outside_polls = 0;
            self.show_windows();
            unsafe {
                SetTimer(Some(self.layer), TIMER_HIDE_POLL, HIDE_POLL_MS, None);
            }
            self.request_frame();
        }
    }

    /// While it is out, we check every now and then whether the pointer has gone.
    fn on_hide_poll(&mut self) {
        if !self.autohide || self.reveal_target == 0.0 {
            unsafe {
                let _ = KillTimer(Some(self.layer), TIMER_HIDE_POLL);
            }
            return;
        }
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let at_edge = pt.y >= self.monitor.bottom - 2;
        let busy = self.menu_open || self.drag.is_some() || self.press.is_some() || self.picker.is_open();
        if busy || at_edge || point_in(&self.hit_px, &pt) {
            self.outside_polls = 0;
            return;
        }
        self.outside_polls += 1;
        if self.outside_polls >= 2 {
            self.reveal_target = 0.0;
            self.hovering = false;
            unsafe {
                let _ = KillTimer(Some(self.layer), TIMER_HIDE_POLL);
            }
            self.request_frame();
        }
    }

    // ---------- Pointer ----------

    fn track_leave(&mut self) {
        let mut tme = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: self.layer,
            dwHoverTime: 0,
        };
        self.tracking = unsafe { TrackMouseEvent(&mut tme).is_ok() };
    }

    fn on_mouse_move(&mut self, lparam: LPARAM) {
        self.set_mouse(lparam);
        self.hovering = true;
        if !self.tracking {
            self.track_leave();
        }
        if let Some(press) = self.press {
            if self.drag.is_none() && (self.mouse_x - press.x).abs() > DRAG_THRESHOLD {
                self.drag = Some(Drag { index: press.index, offset: press.offset, target: None });
            }
        }
        if self.drag.is_some() {
            self.update_drag_target();
        }
        // It only writes down where the pointer is. The drawing goes at the pace of the monitor.
        self.request_frame();
    }

    fn set_mouse(&mut self, lparam: LPARAM) {
        let s = self.dpi as f32 / 96.0;
        self.mouse_x = (lparam.0 & 0xFFFF) as i16 as f32 / s;
    }

    fn on_mouse_leave(&mut self) {
        self.tracking = false;
        if self.drag.is_some() || self.press.is_some() {
            return;
        }
        self.hovering = false;
        self.request_frame();
    }

    /// Which icon is under the pointer right now (without waiting for the next frame, as a
    /// click right after arriving has to hit).
    fn icon_under_mouse(&self) -> Option<(usize, f32)> {
        let s = self.dpi as f32 / 96.0;
        let width = (self.layer_px.right - self.layer_px.left) as f32 / s;
        layout(&self.kinds(), width, self.mouse_x, self.amount)
            .into_iter()
            .find_map(|slot| match slot.kind {
                SlotKind::App(i)
                    if self.mouse_x >= slot.x - GAP / 2.0
                        && self.mouse_x <= slot.x + slot.w + GAP / 2.0 =>
                {
                    Some((i, slot.x + slot.w / 2.0))
                }
                _ => None,
            })
    }

    fn on_button_down(&mut self) {
        let Some((index, center)) = self.icon_under_mouse() else {
            return;
        };
        self.press = Some(Press { index, x: self.mouse_x, offset: self.mouse_x - center });
        unsafe {
            SetCapture(self.layer);
        }
    }

    fn on_button_up(&mut self) {
        unsafe {
            let _ = ReleaseCapture();
        }
        let press = self.press.take();
        match (self.drag.take(), press) {
            (Some(drag), _) => self.drop_icon(drag),
            (None, Some(press)) => self.activate(press.index),
            _ => {}
        }
        // If the pointer is not on it any more, Windows will say so soon.
        self.track_leave();
        self.request_frame();
    }

    /// Where the dragged icon would land among the pinned apps.
    fn update_drag_target(&mut self) {
        let Some(mut drag) = self.drag else {
            return;
        };
        let dragged_pinned = self.entries.get(drag.index).is_some_and(|e| e.pinned.is_some());
        let separator = self.slots.iter().find(|s| s.kind == SlotKind::Separator);
        // An app that is not pinned only gets pinned if it is dropped before the separator.
        if !dragged_pinned && separator.is_some_and(|s| self.mouse_x > s.x + s.w / 2.0) {
            drag.target = None;
        } else {
            let before = self
                .slots
                .iter()
                .filter(|s| match s.kind {
                    SlotKind::App(i) => self.entries[i].pinned.is_some() && i != drag.index,
                    _ => false,
                })
                .filter(|s| s.x + s.w / 2.0 < self.mouse_x)
                .count();
            drag.target = Some(before);
        }
        self.drag = Some(drag);
    }

    fn drop_icon(&mut self, drag: Drag) {
        let Some(target) = drag.target else {
            return;
        };
        let Some(path) = self.entries.get(drag.index).and_then(|e| e.pin_path()) else {
            return;
        };
        let mut paths: Vec<String> = self
            .pinned
            .iter()
            .map(|p| p.path.clone())
            .filter(|p| !p.eq_ignore_ascii_case(&path))
            .collect();
        paths.insert(target.min(paths.len()), path);
        apps::save_pinned_paths(&paths);
        self.reload_pinned();
    }

    fn activate(&mut self, index: usize) {
        // A click with the thumbnails open closes them. If it was on another icon, it also
        // does its own thing.
        if self.picker.is_open() {
            self.picker.close();
            if self.picker_for.take() == Some(index) {
                return;
            }
        }
        let Some(entry) = self.entries.get(index) else {
            return;
        };
        let foreground = unsafe { GetForegroundWindow() };
        match entry.windows.len() {
            0 => {
                if let Some(launch) = &entry.launch {
                    apps::launch(launch);
                    self.bounces.insert(entry.icon_key(), Instant::now());
                    self.request_frame();
                }
            }
            1 => {
                let hwnd = entry.windows[0].hwnd;
                if hwnd == foreground {
                    apps::minimize(hwnd);
                } else {
                    apps::focus(hwnd);
                }
            }
            _ => self.open_picker(index),
        }
    }

    /// With several windows, thumbnails over the icon, to choose one.
    fn open_picker(&mut self, index: usize) {
        let Some(entry) = self.entries.get(index) else {
            return;
        };
        let s = self.dpi as f32 / 96.0;
        let center = self
            .slots
            .iter()
            .find(|slot| slot.kind == SlotKind::App(index))
            .map_or(self.mouse_x, |slot| slot.x + slot.w / 2.0);
        let anchor_x = self.layer_px.left + (center * s).round() as i32;
        // Above the point that the icons reach with the magnifier.
        let bottom = self.panel_px.bottom - ((PAD + MAX_ICON + 10.0) * s).round() as i32;
        let windows: Vec<(HWND, String)> =
            entry.windows.iter().map(|w| (w.hwnd, w.title.clone())).collect();
        self.picker.open(&windows, anchor_x, bottom, self.monitor, self.dpi);
        self.picker_for = Some(index);
        self.request_frame();
    }

    fn on_picker_mouse_move(&mut self, lparam: LPARAM) {
        let (x, y) = ((lparam.0 & 0xFFFF) as i16 as i32, ((lparam.0 >> 16) & 0xFFFF) as i16 as i32);
        if self.picker.on_mouse_move(x, y) {
            unsafe {
                let _ = InvalidateRect(Some(self.picker.hwnd), None, false);
            }
        }
    }

    fn on_picker_click(&mut self, lparam: LPARAM, close_window: bool) {
        let (x, y) = ((lparam.0 & 0xFFFF) as i16 as i32, ((lparam.0 >> 16) & 0xFFFF) as i16 as i32);
        let target = self.picker.target_at(x, y);
        self.close_picker();
        if let Some(hwnd) = target {
            if close_window {
                apps::close(hwnd);
            } else {
                apps::focus(hwnd);
            }
        }
    }

    fn close_picker(&mut self) {
        if self.picker.is_open() {
            self.picker.close();
        }
        self.picker_for = None;
        self.request_frame();
    }

    /// A click with the wheel opens another window of the app.
    fn on_middle_click(&mut self) {
        let index = self.icon_under_mouse().map(|(i, _)| i);
        if let Some(launch) = index.and_then(|i| self.entries.get(i)).and_then(|e| e.launch.clone()) {
            apps::launch(&launch);
        }
    }

    fn menu_spec(&mut self) -> Option<MenuSpec> {
        let (index, _) = self.icon_under_mouse()?;
        let entry = self.entries.get(index)?;
        let spec = MenuSpec {
            index,
            titles: entry.windows.iter().map(|w| w.title.clone()).collect(),
            pinned: entry.pinned.is_some(),
            can_pin: entry.pin_path().is_some(),
            can_launch: entry.launch.is_some(),
            light: self.light,
        };
        self.menu_open = true;
        Some(spec)
    }

    fn menu_command(&mut self, spec: &MenuSpec, cmd: i32) {
        let Some(entry) = self.entries.get(spec.index) else {
            return;
        };
        match cmd {
            MENU_NEW => {
                if let Some(launch) = &entry.launch {
                    apps::launch(launch);
                }
            }
            MENU_CLOSE => entry.windows.iter().for_each(|w| apps::close(w.hwnd)),
            MENU_PIN => {
                let Some(path) = entry.pin_path() else {
                    return;
                };
                let mut paths = apps::load_pinned_paths();
                if spec.pinned {
                    paths.retain(|p| !p.eq_ignore_ascii_case(&path));
                } else {
                    paths.push(path);
                }
                apps::save_pinned_paths(&paths);
                self.reload_pinned();
            }
            c if c >= MENU_WINDOW_BASE => {
                if let Some(w) = entry.windows.get((c - MENU_WINDOW_BASE) as usize) {
                    apps::focus(w.hwnd);
                }
            }
            _ => {}
        }
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max - 1).collect::<String>() + "…"
    }
}

/// Context menu of an icon (outside of `with_dock`, because it has its own loop).
fn show_menu(_hwnd: HWND, spec: &MenuSpec) -> i32 {
    use crate::glassmenu::Entry;
    use crate::i18n::t;
    let mut entries: Vec<Entry> = spec
        .titles
        .iter()
        .enumerate()
        .map(|(i, title)| Entry::item(MENU_WINDOW_BASE + i as i32, truncate(title, 60)))
        .collect();
    if !entries.is_empty() {
        entries.push(Entry::Separator);
    }
    entries.push(Entry::item(MENU_NEW, t("New Window", "Ventana nueva")).enabled(spec.can_launch));
    let pin_label = if spec.pinned {
        t("Remove from Dock", "Quitar del Dock")
    } else {
        t("Keep in Dock", "Mantener en el Dock")
    };
    entries.push(Entry::item(MENU_PIN, pin_label).enabled(spec.can_pin));
    if !spec.titles.is_empty() {
        let close_label = if spec.titles.len() == 1 {
            t("Close Window", "Cerrar ventana")
        } else {
            t("Close All Windows", "Cerrar todas las ventanas")
        };
        entries.push(Entry::Separator);
        entries.push(Entry::item(MENU_CLOSE, close_label));
    }
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    // From the dock, the menu opens upwards.
    crate::glassmenu::show(entries, POINT { x: pt.x, y: pt.y - 6 }, true, spec.light)
}

/// Messages of windows created, closed, shown… (`main` hands them out).
pub fn on_win_event(event: u32, hwnd: HWND) {
    with_dock(|d| d.on_window_event(event, hwnd));
}

/// Window of the thumbnail picker.
unsafe extern "system" fn picker_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(hwnd, &mut ps);
                with_dock(|d| d.picker.paint());
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_MOUSEMOVE => {
                with_dock(|d| d.on_picker_mouse_move(lparam));
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                with_dock(|d| d.on_picker_click(lparam, false));
                LRESULT(0)
            }
            // A click with the wheel on a thumbnail closes that window.
            WM_MBUTTONUP => {
                with_dock(|d| d.on_picker_click(lparam, true));
                LRESULT(0)
            }
            WM_KEYDOWN if wparam.0 as u16 == VK_ESCAPE.0 => {
                with_dock(|d| d.close_picker());
                LRESULT(0)
            }
            // With a click outside (another window becomes active), it closes.
            WM_ACTIVATE if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE => {
                with_dock(|d| d.close_picker());
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

unsafe extern "system" fn dock_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                // The base paints nothing. Black with DWM extended is glass.
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                FillRect(hdc, &ps.rcPaint, HBRUSH(GetStockObject(BLACK_BRUSH).0));
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            // If the message comes while the app is busy (a COM call to another process
            // dispatches messages inside), it cannot be thrown away. The clock does not send
            // another one until this one is handled, and the dock would freeze halfway. It is
            // tried again.
            WM_DOCK_FRAME => {
                if with_dock(|d| d.on_frame()).is_none() {
                    crate::log::log("dock: frame while the app was busy, it is tried again");
                    SetTimer(Some(hwnd), TIMER_FRAME_RETRY, RETRY_MS, None);
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                with_dock(|d| {
                    if d.triggers.iter().any(|(h, _)| *h == hwnd) {
                        d.on_trigger_touched(hwnd);
                    } else {
                        d.on_mouse_move(lparam);
                    }
                });
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                with_dock(|d| d.on_mouse_leave());
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                with_dock(|d| {
                    d.set_mouse(lparam);
                    d.on_button_down();
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                with_dock(|d| d.on_button_up());
                LRESULT(0)
            }
            WM_MBUTTONUP => {
                with_dock(|d| d.on_middle_click());
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                if let Some(spec) = with_dock(|d| d.menu_spec()).flatten() {
                    let cmd = show_menu(hwnd, &spec);
                    with_dock(|d| {
                        d.menu_open = false;
                        if cmd != 0 {
                            d.menu_command(&spec, cmd);
                        }
                    });
                }
                LRESULT(0)
            }
            WM_TIMER => {
                match wparam.0 {
                    // The same with the timers that fire once. If they are lost, the dock does not
                    // come up any more (`reveal_armed` stays set) or does not see the new windows.
                    TIMER_REFRESH => {
                        let _ = KillTimer(Some(hwnd), TIMER_REFRESH);
                        if with_dock(|d| d.refresh()).is_none() {
                            SetTimer(Some(hwnd), TIMER_REFRESH, RETRY_MS, None);
                        }
                    }
                    TIMER_REVEAL => {
                        let _ = KillTimer(Some(hwnd), TIMER_REVEAL);
                        if with_dock(|d| d.on_reveal_timer()).is_none() {
                            SetTimer(Some(hwnd), TIMER_REVEAL, RETRY_MS, None);
                        }
                    }
                    TIMER_FRAME_RETRY => {
                        if with_dock(|d| d.on_frame()).is_some() {
                            let _ = KillTimer(Some(hwnd), TIMER_FRAME_RETRY);
                        }
                    }
                    TIMER_HIDE_POLL => {
                        with_dock(|d| d.on_hide_poll());
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_DOCK_APPBAR => {
                match wparam.0 as u32 {
                    ABN_POSCHANGED => {
                        with_dock(|d| {
                            if d.shown {
                                d.place();
                            }
                        });
                    }
                    ABN_FULLSCREENAPP => {
                        with_dock(|d| d.set_fullscreen(lparam.0 != 0));
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_ACTIVATE => {
                appbar::activated(hwnd);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apps(n: usize) -> Vec<SlotKind> {
        (0..n).map(SlotKind::App).collect()
    }

    #[test]
    fn without_magnification_the_dock_is_centered() {
        let slots = layout(&apps(3), 1000.0, 0.0, 0.0);
        let total = 3.0 * ICON + 2.0 * GAP;
        assert_eq!(slots[0].x, ((1000.0 - total) / 2.0_f32).round());
        assert!(slots.iter().all(|s| s.w == ICON));
    }

    #[test]
    fn the_hovered_icon_grows_the_most_and_stays_under_the_mouse() {
        let kinds = apps(7);
        let base = layout(&kinds, 1000.0, 0.0, 0.0);
        let center = base[3].x + ICON / 2.0;
        let slots = layout(&kinds, 1000.0, center, 1.0);
        assert!((slots[3].w - MAX_ICON).abs() < 0.01);
        assert!(slots[2].w < slots[3].w && slots[4].w < slots[3].w);
        let new_center = slots[3].x + slots[3].w / 2.0;
        assert!((new_center - center).abs() < 0.5, "{new_center} vs {center}");
    }

    #[test]
    fn far_icons_do_not_grow() {
        let kinds = apps(15);
        let base = layout(&kinds, 2000.0, 0.0, 0.0);
        let slots = layout(&kinds, 2000.0, base[0].x + ICON / 2.0, 1.0);
        assert_eq!(slots[14].w, ICON);
    }

    #[test]
    fn small_mouse_moves_change_sizes_smoothly() {
        // No jumps. A pixel of the pointer cannot change any icon much.
        let kinds = apps(9);
        let base = layout(&kinds, 1200.0, 0.0, 0.0);
        let x0 = base[0].x;
        let x1 = base[8].x + ICON;
        let mut prev = layout(&kinds, 1200.0, x0, 1.0);
        let mut x = x0;
        while x < x1 {
            x += 1.0;
            let next = layout(&kinds, 1200.0, x, 1.0);
            for (a, b) in prev.iter().zip(&next) {
                assert!((a.w - b.w).abs() < 1.0, "the size jumps at x={x}");
                assert!((a.x - b.x).abs() < 3.0, "the position jumps at x={x}");
            }
            prev = next;
        }
    }

    /// How much something moves (px between its minimum and its maximum) while the pointer
    /// goes over `from..to` with the magnifier on.
    fn travel(kinds: &[SlotKind], from: f32, to: f32, pick: impl Fn(&[Slot]) -> f32) -> f32 {
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        let mut x = from;
        while x <= to {
            let v = pick(&layout(kinds, 2000.0, x, 1.0));
            lo = lo.min(v);
            hi = hi.max(v);
            x += 0.25;
        }
        hi - lo
    }

    #[test]
    fn the_base_holds_still_while_the_mouse_crosses_the_middle() {
        // Far from the ends, going from one icon to the next cannot move the base nor the
        // icons that are out of the magnifier.
        let kinds = apps(15);
        let base = layout(&kinds, 2000.0, 0.0, 0.0);
        let (from, to) = (base[3].x, base[11].x + ICON);
        let left = travel(&kinds, from, to, |s| s[0].x);
        let right = travel(&kinds, from, to, |s| s[14].x + s[14].w);
        assert!(left < 0.01, "the left edge moves {left}");
        assert!(right < 0.01, "the right edge moves {right}");
    }

    #[test]
    fn the_separator_does_not_shake_the_base() {
        let mut kinds = apps(15);
        kinds.insert(7, SlotKind::Separator);
        let base = layout(&kinds, 2000.0, 0.0, 0.0);
        let (from, to) = (base[3].x, base[12].x + ICON);
        let left = travel(&kinds, from, to, |s| s[0].x);
        let right = travel(&kinds, from, to, |s| s[15].x + s[15].w);
        assert!(left < 0.01, "the left edge moves {left}");
        assert!(right < 0.01, "the right edge moves {right}");
    }

    #[test]
    fn the_far_end_holds_still_while_the_mouse_is_at_the_other_end() {
        // With the pointer on the first three icons, the end of the dock does not notice.
        // Only the end that is near the pointer moves.
        let kinds = apps(15);
        let base = layout(&kinds, 2000.0, 0.0, 0.0);
        let right = travel(&kinds, base[0].x - PAD, base[4].x, |s| s[14].x + s[14].w);
        assert!(right < 0.01, "the right edge moves {right}");
        let left = travel(&kinds, base[10].x + ICON, base[14].x + ICON + PAD, |s| s[0].x);
        assert!(left < 0.01, "the left edge moves {left}");
    }

    #[test]
    fn the_icon_under_the_mouse_stays_under_it() {
        // The magnifier cannot take the icon that it points at from under the pointer.
        let mut kinds = apps(12);
        kinds.insert(5, SlotKind::Separator);
        let base = layout(&kinds, 2000.0, 0.0, 0.0);
        for (i, slot) in base.iter().enumerate() {
            if slot.kind == SlotKind::Separator {
                continue;
            }
            let mut x = slot.x + 1.0;
            while x < slot.x + ICON - 1.0 {
                let now = layout(&kinds, 2000.0, x, 1.0)[i];
                assert!(now.x <= x && x <= now.x + now.w, "icon {i} is away from the pointer at x={x}");
                x += 0.5;
            }
        }
    }

    #[test]
    fn the_slide_and_bounce_curves_stay_in_range() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        for i in 0..=100 {
            let b = bounce_offset(i as f32 * 0.037);
            assert!((0.0..=BOUNCE_HEIGHT).contains(&b));
        }
    }
}
