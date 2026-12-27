//! Window picker, with live thumbnails of all the windows of an app, over the dock, to
//! choose one with a click.
//!
//! Windows itself (DWM) paints the thumbnails inside our window, like the previews of
//! the taskbar. They are live and cost nothing to macwin. We only draw the titles and
//! the highlight.

use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
    DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DWMWA_BORDER_COLOR,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmExtendFrameIntoClientArea,
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmSetWindowAttribute,
    DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowPlacement, HWND_TOPMOST, IsIconic, SW_HIDE, SWP_SHOWWINDOW, SetForegroundWindow,
    SetWindowPos, ShowWindow, WINDOWPLACEMENT,
};
use windows::core::{BOOL, Result};
use windows_numerics::Vector2;

use crate::backdrop;

/// Sizes in DIPs.
const THUMB_W: f32 = 240.0;
const THUMB_H: f32 = 150.0;
const GAP: f32 = 12.0;
const PAD: f32 = 14.0;
const TITLE_H: f32 = 30.0;
/// Dark acrylic (0xAABBGGRR), so that the thumbnails stand out and the text can be read.
const ACCENT_ACRYLIC: u32 = 4;
const TINT: u32 = 0x99_1A_1A_1A;
const TINT_LIGHT: u32 = 0x99_F3_F3_F3;

struct Item {
    target: HWND,
    title: String,
    thumb: isize,
    /// Cell of the thumbnail, in px of the window.
    cell: RECT,
}

struct Target {
    rt: ID2D1HwndRenderTarget,
    text: ID2D1SolidColorBrush,
    hover: ID2D1SolidColorBrush,
}

pub struct Picker {
    pub hwnd: HWND,
    factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    format: Option<IDWriteTextFormat>,
    target: Option<Target>,
    items: Vec<Item>,
    hover: Option<usize>,
    size: (i32, i32),
    scale: f32,
    light: bool,
}

fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

/// Real size of the window (if it is minimized, the one that it would have restored).
fn source_size(target: HWND, thumb: isize) -> (f32, f32) {
    unsafe {
        if IsIconic(target).as_bool() {
            let mut placement = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if GetWindowPlacement(target, &mut placement).is_ok() {
                let r = placement.rcNormalPosition;
                return ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
            }
        }
        match DwmQueryThumbnailSourceSize(thumb) {
            Ok(s) => (s.cx.max(1) as f32, s.cy.max(1) as f32),
            Err(_) => (16.0, 10.0),
        }
    }
}

impl Picker {
    pub fn new(hwnd: HWND, factory: ID2D1Factory, dwrite: IDWriteFactory) -> Self {
        unsafe {
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const _ as *const c_void,
                size_of_val(&corner) as u32,
            );
            let border = 0xFFFF_FFFEu32; // DWMWA_COLOR_NONE
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &border as *const _ as *const c_void,
                size_of_val(&border) as u32,
            );
            let margins = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        }
        backdrop::apply_accent(hwnd, ACCENT_ACRYLIC, TINT);
        Self {
            hwnd,
            factory,
            dwrite,
            format: None,
            target: None,
            items: Vec::new(),
            hover: None,
            size: (1, 1),
            scale: 1.0,
            light: false,
        }
    }

    /// Windows in light mode, light glass and dark text.
    pub fn set_light(&mut self, light: bool) {
        let tint = if light { TINT_LIGHT } else { TINT };
        backdrop::apply_accent(self.hwnd, ACCENT_ACRYLIC, tint);
        if light != self.light {
            self.light = light;
            self.target = None;
        }
    }

    pub fn is_open(&self) -> bool {
        !self.items.is_empty()
    }

    /// Opens the picker centred on `anchor_x` and with its bottom edge at `bottom`
    /// (screen px), inside `monitor`.
    pub fn open(&mut self, windows: &[(HWND, String)], anchor_x: i32, bottom: i32, monitor: RECT, dpi: u32) {
        self.close();
        let s = dpi as f32 / 96.0;
        self.scale = s;

        for (target, title) in windows {
            if let Ok(thumb) = unsafe { DwmRegisterThumbnail(self.hwnd, *target) } {
                self.items.push(Item { target: *target, title: title.clone(), thumb, cell: RECT::default() });
            }
        }
        if self.items.is_empty() {
            return;
        }

        // If they do not fit, all of them shrink the same.
        let n = self.items.len() as f32;
        let available = (monitor.right - monitor.left) as f32 - 40.0 * s;
        let natural = n * THUMB_W * s + (n - 1.0) * GAP * s + 2.0 * PAD * s;
        let shrink = (available / natural).min(1.0);
        let (cell_w, cell_h) = (THUMB_W * s * shrink, THUMB_H * s * shrink);
        let (gap, pad, title_h) = (GAP * s, PAD * s, TITLE_H * s);

        let width = (n * cell_w + (n - 1.0) * gap + 2.0 * pad).round() as i32;
        let height = (pad + cell_h + title_h).round() as i32;
        let x = (anchor_x - width / 2).clamp(monitor.left + 8, (monitor.right - width - 8).max(monitor.left));
        let y = bottom - height;

        for (i, item) in self.items.iter_mut().enumerate() {
            let left = pad + i as f32 * (cell_w + gap);
            item.cell = RECT {
                left: left.round() as i32,
                top: pad.round() as i32,
                right: (left + cell_w).round() as i32,
                bottom: (pad + cell_h).round() as i32,
            };
            // The thumbnail, fitted into the cell without stretching it.
            let (sw, sh) = source_size(item.target, item.thumb);
            let k = (cell_w / sw).min(cell_h / sh).min(1.0);
            let (tw, th) = (sw * k, sh * k);
            let cx = (item.cell.left + item.cell.right) as f32 / 2.0;
            let cy = (item.cell.top + item.cell.bottom) as f32 / 2.0;
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: RECT {
                    left: (cx - tw / 2.0).round() as i32,
                    top: (cy - th / 2.0).round() as i32,
                    right: (cx + tw / 2.0).round() as i32,
                    bottom: (cy + th / 2.0).round() as i32,
                },
                opacity: 255,
                fVisible: BOOL(1),
                fSourceClientAreaOnly: BOOL(0),
                ..Default::default()
            };
            unsafe {
                let _ = DwmUpdateThumbnailProperties(item.thumb, &props);
            }
        }

        self.format = self.make_format(12.0 * s).ok();
        self.size = (width, height);
        if let Some(t) = &self.target {
            unsafe {
                let _ = t.rt.Resize(&D2D_SIZE_U { width: width as u32, height: height as u32 });
            }
        }
        self.hover = None;
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, width, height, SWP_SHOWWINDOW);
            // It needs the focus to close with Esc or with a click outside.
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    pub fn close(&mut self) {
        for item in self.items.drain(..) {
            unsafe {
                let _ = DwmUnregisterThumbnail(item.thumb);
            }
        }
        self.hover = None;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn make_format(&self, size: f32) -> Result<IDWriteTextFormat> {
        let family = if crate::render::font_exists(&self.dwrite, "Segoe UI Variable Text") {
            "Segoe UI Variable Text"
        } else {
            "Segoe UI"
        };
        let format = crate::render::text_format(&self.dwrite, family, DWRITE_FONT_WEIGHT_NORMAL, size)?;
        unsafe {
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let sign = self.dwrite.CreateEllipsisTrimmingSign(&format)?;
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            format.SetTrimming(&trimming, &sign)?;
        }
        Ok(format)
    }

    /// Window under the point (px of the window).
    fn item_at(&self, x: i32, y: i32) -> Option<usize> {
        let half_gap = (GAP * self.scale / 2.0) as i32;
        self.items.iter().position(|it| {
            x >= it.cell.left - half_gap
                && x <= it.cell.right + half_gap
                && y >= 0
                && y <= self.size.1
        })
    }

    /// Says whether it has to be painted again.
    pub fn on_mouse_move(&mut self, x: i32, y: i32) -> bool {
        let hover = self.item_at(x, y);
        let changed = hover != self.hover;
        self.hover = hover;
        changed
    }

    pub fn target_at(&self, x: i32, y: i32) -> Option<HWND> {
        self.item_at(x, y).map(|i| self.items[i].target)
    }

    pub fn paint(&mut self) {
        if self.target.is_none() {
            self.target = self.create_target().ok();
        }
        let Some(t) = &self.target else {
            return;
        };
        let s = self.scale;
        let result = unsafe {
            t.rt.BeginDraw();
            t.rt.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
            for (i, item) in self.items.iter().enumerate() {
                let c = &item.cell;
                if self.hover == Some(i) {
                    let m = 6.0 * s;
                    t.rt.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: c.left as f32 - m,
                                top: c.top as f32 - m,
                                right: c.right as f32 + m,
                                bottom: c.bottom as f32 + TITLE_H * s - 4.0 * s,
                            },
                            radiusX: 8.0 * s,
                            radiusY: 8.0 * s,
                        },
                        &t.hover,
                    );
                }
                if let Some(format) = &self.format {
                    let text: Vec<u16> = item.title.encode_utf16().collect();
                    let w = (c.right - c.left) as f32;
                    if let Ok(layout) = self.dwrite.CreateTextLayout(&text, format, w, TITLE_H * s) {
                        t.rt.DrawTextLayout(
                            Vector2 { X: c.left as f32, Y: c.bottom as f32 },
                            &layout,
                            &t.text,
                            D2D1_DRAW_TEXT_OPTIONS_NONE,
                        );
                    }
                }
            }
            t.rt.EndDraw(None, None)
        };
        if result.is_err() {
            self.target = None;
        }
    }

    fn create_target(&self) -> Result<Target> {
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                // In px, because everything here is already multiplied by the scale.
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: self.hwnd,
                pixelSize: D2D_SIZE_U { width: self.size.0 as u32, height: self.size.1 as u32 },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let rt = self.factory.CreateHwndRenderTarget(&props, &hwnd_props)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let fg = if self.light { 0.0 } else { 1.0 };
            Ok(Target {
                text: rt.CreateSolidColorBrush(&rgba(fg, fg, fg, 0.92), None)?,
                hover: rt.CreateSolidColorBrush(&rgba(fg, fg, fg, if self.light { 0.10 } else { 0.14 }), None)?,
                rt,
            })
        }
    }
}
