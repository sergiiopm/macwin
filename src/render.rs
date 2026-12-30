//! Drawing of the bar with Direct2D and DirectWrite.
//!
//! It uses the software rasterizer of Direct2D. For a strip of 30 px it is
//! instant, and it avoids loading the driver of the graphics card, which took
//! about 35 MB of memory by itself.
//!
//! Everything is measured in DIPs (1 DIP = 1 px at a scale of 100 %).

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
    D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_SOLID, D2D1_LINE_JOIN_ROUND,
    D2D1_STROKE_STYLE_PROPERTIES, ID2D1StrokeStyle, D2D1_COMBINE_MODE, D2D1_COMBINE_MODE_EXCLUDE,
    D2D1_COMBINE_MODE_UNION, D2D1_ELLIPSE, ID2D1Geometry,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_METRICS, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_LINE_METRICS,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_METRICS, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory,
    IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::core::{BOOL, HSTRING, Interface, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::audio::VolumeStatus;
use crate::network::NetStatus;
use crate::style::Style;
use crate::weather::{Sky, Weather};

pub const BAR_HEIGHT: f32 = 30.0;
const PAD_X: f32 = 8.0;
const FONT_SIZE: f32 = 13.0;
const ICON_SIZE: f32 = 15.0;
/// Padding of the highlight around each item.
const ITEM_PAD: f32 = 7.0;
/// Gap between highlights.
const ITEM_GAP: f32 = 4.0;
const HL_TOP: f32 = 3.0;
const HL_BOTTOM: f32 = BAR_HEIGHT - 3.0;
const LOGO_SIZE: f32 = 13.0;

/// Items of the bar that can be clicked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item {
    Logo,
    /// Arrow of the hidden icons of the tray.
    Tray,
    /// Development environments, those that are running and those that can be
    /// started. Always there (it is where they are started from).
    Dev,
    Stats,
    Network,
    Volume,
    /// The weather, to the left of the date.
    Weather,
    Clock,
}

#[derive(Default)]
pub struct BarState {
    /// Name of the app in front, with its notice if it has one.
    pub app_name: String,
    pub clock: String,
    pub cpu: Option<u32>,
    pub ram: Option<u32>,
    pub net: NetStatus,
    pub volume: Option<VolumeStatus>,
    /// How many development environments are running (with 0, the icon without a number).
    pub dev: usize,
    /// The weather (without data, it is not shown).
    pub weather: Option<Weather>,
    pub style: Style,
    /// Windows in light mode, dark text on light glass.
    pub light: bool,
}

struct Target {
    rt: ID2D1HwndRenderTarget,
    text: ID2D1SolidColorBrush,
    shadow: ID2D1SolidColorBrush,
    hover: ID2D1SolidColorBrush,
    edge: ID2D1SolidColorBrush,
    /// Light veil over the blur in light mode (the tint of DWM does not apply to
    /// windows that paint their own content with transparency).
    veil: Option<ID2D1SolidColorBrush>,
}

struct Formats {
    regular: IDWriteTextFormat,
    bold: IDWriteTextFormat,
    icon: IDWriteTextFormat,
    small_icon: IDWriteTextFormat,
}

pub struct Renderer {
    factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    formats: Formats,
    target: Option<Target>,
    size_px: (u32, u32),
    dpi: f32,
    /// Areas of the last painting that can be clicked, to know what is under the pointer.
    hits: Vec<(Item, D2D_RECT_F)>,
    /// Theme that the brushes were made for (if it changes, they are made again).
    light: bool,
    /// Height of the capitals (and the figures) relative to the font size.
    cap_height: f32,
    /// Stroke with round ends, for the icons drawn by hand.
    round_stroke: ID2D1StrokeStyle,
}

fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F { left, top, right, bottom }
}

pub fn font_exists(dwrite: &IDWriteFactory, family: &str) -> bool {
    unsafe {
        let mut collection: Option<IDWriteFontCollection> = None;
        if dwrite.GetSystemFontCollection(&mut collection, false).is_err() {
            return false;
        }
        let Some(collection) = collection else {
            return false;
        };
        let (mut index, mut exists) = (0u32, BOOL(0));
        collection
            .FindFamilyName(&HSTRING::from(family), &mut index, &mut exists)
            .is_ok()
            && exists.as_bool()
    }
}

/// Height of the capitals of a font, as a fraction of the font size.
fn cap_height(dwrite: &IDWriteFactory, family: &str) -> Option<f32> {
    unsafe {
        let mut collection: Option<IDWriteFontCollection> = None;
        dwrite.GetSystemFontCollection(&mut collection, false).ok()?;
        let collection = collection?;
        let (mut index, mut exists) = (0u32, BOOL(0));
        collection.FindFamilyName(&HSTRING::from(family), &mut index, &mut exists).ok()?;
        if !exists.as_bool() {
            return None;
        }
        let font = collection
            .GetFontFamily(index)
            .ok()?
            .GetFirstMatchingFont(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL)
            .ok()?;
        let mut metrics = DWRITE_FONT_METRICS::default();
        font.GetMetrics(&mut metrics);
        (metrics.designUnitsPerEm > 0).then(|| metrics.capHeight as f32 / metrics.designUnitsPerEm as f32)
    }
}

pub fn text_format(
    dwrite: &IDWriteFactory,
    family: &str,
    weight: DWRITE_FONT_WEIGHT,
    size: f32,
) -> Result<IDWriteTextFormat> {
    unsafe {
        let format = dwrite.CreateTextFormat(
            &HSTRING::from(family),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("es-es"),
        )?;
        format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        Ok(format)
    }
}

/// From now on, a text of this format that does not fit in its width is cut with "…".
pub fn cut_with_ellipsis(dwrite: &IDWriteFactory, format: &IDWriteTextFormat) -> Result<()> {
    unsafe {
        let sign = dwrite.CreateEllipsisTrimmingSign(format)?;
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        };
        format.SetTrimming(&trimming, &sign)
    }
}

/// Icons of the symbol font of Windows (Segoe Fluent Icons in Windows 11, Segoe
/// MDL2 Assets in Windows 10).
fn volume_glyph(v: VolumeStatus) -> &'static str {
    if v.muted || v.level <= 0.001 {
        "\u{E74F}"
    } else if v.level < 0.34 {
        "\u{E993}"
    } else if v.level < 0.67 {
        "\u{E994}"
    } else {
        "\u{E995}"
    }
}

fn network_glyph(n: NetStatus) -> Option<&'static str> {
    match n {
        NetStatus::Unknown => None,
        NetStatus::Offline => Some("\u{F384}"),
        NetStatus::Ethernet => Some("\u{E839}"),
        NetStatus::Wifi(s) if s < 25 => Some("\u{E872}"),
        NetStatus::Wifi(s) if s < 50 => Some("\u{E873}"),
        NetStatus::Wifi(s) if s < 75 => Some("\u{E874}"),
        NetStatus::Wifi(_) => Some("\u{E701}"),
    }
}

impl Renderer {
    pub fn new() -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let text = if font_exists(&dwrite, "Segoe UI Variable Text") {
                "Segoe UI Variable Text"
            } else {
                "Segoe UI"
            };
            let icons = if font_exists(&dwrite, "Segoe Fluent Icons") {
                "Segoe Fluent Icons"
            } else {
                "Segoe MDL2 Assets"
            };
            let formats = Formats {
                regular: text_format(&dwrite, text, DWRITE_FONT_WEIGHT_NORMAL, FONT_SIZE)?,
                bold: text_format(&dwrite, text, DWRITE_FONT_WEIGHT_BOLD, FONT_SIZE)?,
                icon: text_format(&dwrite, icons, DWRITE_FONT_WEIGHT_NORMAL, ICON_SIZE)?,
                small_icon: text_format(&dwrite, icons, DWRITE_FONT_WEIGHT_NORMAL, 11.0)?,
            };
            cut_with_ellipsis(&dwrite, &formats.bold)?;
            let round_stroke = factory.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 1.0,
                    dashStyle: D2D1_DASH_STYLE_SOLID,
                    dashOffset: 0.0,
                },
                None,
            )?;
            Ok(Self {
                cap_height: cap_height(&dwrite, text).unwrap_or(0.7),
                factory,
                dwrite,
                formats,
                target: None,
                size_px: (1, 1),
                dpi: 96.0,
                hits: Vec::new(),
                light: false,
                round_stroke,
            })
        }
    }

    pub fn resize(&mut self, width: u32, height: u32, dpi: u32) {
        self.size_px = (width.max(1), height.max(1));
        self.dpi = dpi as f32;
        if let Some(t) = &self.target {
            unsafe {
                let size = D2D_SIZE_U { width: self.size_px.0, height: self.size_px.1 };
                if t.rt.Resize(&size).is_err() {
                    self.target = None;
                    return;
                }
                t.rt.SetDpi(self.dpi, self.dpi);
            }
        }
    }

    /// Which item is at that point (in DIPs).
    pub fn hit_test(&self, x: f32, y: f32) -> Option<Item> {
        self.hits
            .iter()
            .find(|(_, r)| x >= r.left && x <= r.right && y >= 0.0 && y <= BAR_HEIGHT)
            .map(|(item, _)| *item)
    }

    /// Where an item was painted (in DIPs), to open its menu below.
    pub fn item_rect(&self, item: Item) -> Option<D2D_RECT_F> {
        self.hits.iter().find(|(i, _)| *i == item).map(|(_, r)| *r)
    }

    fn create_target(&self, hwnd: HWND) -> Result<Target> {
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: self.dpi,
                dpiY: self.dpi,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U { width: self.size_px.0, height: self.size_px.1 },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let rt = self.factory.CreateHwndRenderTarget(&props, &hwnd_props)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = |c| rt.CreateSolidColorBrush(&c, None);
            let target = if self.light {
                Target {
                    text: brush(rgba(0.0, 0.0, 0.0, 0.88))?,
                    shadow: brush(rgba(1.0, 1.0, 1.0, 0.40))?,
                    hover: brush(rgba(0.0, 0.0, 0.0, 0.10))?,
                    edge: brush(rgba(0.0, 0.0, 0.0, 0.08))?,
                    veil: Some(brush(rgba(0.97, 0.97, 0.97, 0.72))?),
                    rt,
                }
            } else {
                Target {
                    text: brush(rgba(1.0, 1.0, 1.0, 0.95))?,
                    shadow: brush(rgba(0.0, 0.0, 0.0, 0.35))?,
                    hover: brush(rgba(1.0, 1.0, 1.0, 0.16))?,
                    edge: brush(rgba(1.0, 1.0, 1.0, 0.10))?,
                    veil: None,
                    rt,
                }
            };
            Ok(target)
        }
    }

    fn layout(&self, text: &str, format: &IDWriteTextFormat) -> Result<(IDWriteTextLayout, f32)> {
        unsafe {
            let wide: Vec<u16> = text.encode_utf16().collect();
            let layout = self.dwrite.CreateTextLayout(&wide, format, 4096.0, BAR_HEIGHT)?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            Ok((layout, metrics.widthIncludingTrailingWhitespace))
        }
    }

    /// The name of the app in front, cut if it does not fit in `room`.
    fn name_layout(&self, name: &str, room: f32) -> Result<IDWriteTextLayout> {
        let (layout, _) = self.layout(name, &self.formats.bold)?;
        unsafe { layout.SetMaxWidth(room.max(0.0))? };
        Ok(layout)
    }

    /// `hover` is the item that has the pointer on it in this bar (each monitor has its
    /// own).
    pub fn render(&mut self, hwnd: HWND, state: &BarState, hover: Option<Item>) -> Result<()> {
        if self.light != state.light {
            self.light = state.light;
            self.target = None;
        }
        if self.target.is_none() {
            self.target = Some(self.create_target(hwnd)?);
        }
        let result = self.draw(state, hover);
        if result.is_err() {
            // Device lost. It is made again in the next painting.
            self.target = None;
        }
        result
    }

    fn draw(&mut self, state: &BarState, hover: Option<Item>) -> Result<()> {
        let t = self.target.as_ref().unwrap();
        let width = self.size_px.0 as f32 * 96.0 / self.dpi;
        let mut hits = Vec::new();
        // In clear mode the text goes straight on the wallpaper, so it needs the shadow to
        // be read over light areas.
        let shadow = state.style != Style::Dark;
        let text = |layout: &IDWriteTextLayout, x: f32, brush: &ID2D1SolidColorBrush| unsafe {
            if shadow {
                t.rt.DrawTextLayout(
                    Vector2 { X: x, Y: 1.0 },
                    layout,
                    &t.shadow,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
            t.rt.DrawTextLayout(Vector2 { X: x, Y: 0.0 }, layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        };
        let highlight = |item: Item, r: D2D_RECT_F| unsafe {
            if hover == Some(item) {
                t.rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: r, radiusX: 5.0, radiusY: 5.0 },
                    &t.hover,
                );
            }
        };

        unsafe {
            t.rt.BeginDraw();
            t.rt.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
            if let (Some(veil), true) = (&t.veil, state.style != Style::Clear) {
                t.rt.FillRectangle(&rect(0.0, 0.0, width, BAR_HEIGHT), veil);
            }
            if state.style == Style::Glass {
                // Thin edge of light at the bottom, like the edge of a piece of glass.
                t.rt.FillRectangle(&rect(0.0, BAR_HEIGHT - 1.0, width, BAR_HEIGHT), &t.edge);
            }
        }

        // --- Left, Windows logo ---
        let logo_box = rect(PAD_X, HL_TOP, PAD_X + LOGO_SIZE + 2.0 * (ITEM_PAD + 3.0), HL_BOTTOM);
        highlight(Item::Logo, logo_box);
        hits.push((Item::Logo, logo_box));
        unsafe {
            let gap = 1.5;
            let pane = (LOGO_SIZE - gap) / 2.0;
            let x0 = ((logo_box.left + logo_box.right - LOGO_SIZE) / 2.0).round();
            let y0 = ((BAR_HEIGHT - LOGO_SIZE) / 2.0).round();
            for (dx, dy) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
                let left = x0 + dx * (pane + gap);
                let top = y0 + dy * (pane + gap);
                let r = rect(left, top, left + pane, top + pane);
                if shadow {
                    t.rt.FillRectangle(&rect(r.left, r.top + 1.0, r.right, r.bottom + 1.0), &t.shadow);
                }
                t.rt.FillRectangle(&r, &t.text);
            }
        }

        // --- Right, from right to left ---
        let mut right = width - PAD_X;
        let mut slot = |item: Item, content_width: f32| {
            let r = rect(right - content_width - 2.0 * ITEM_PAD, HL_TOP, right, HL_BOTTOM);
            right = r.left - ITEM_GAP;
            highlight(item, r);
            hits.push((item, r));
            r.left + ITEM_PAD
        };

        let (clock, w) = self.layout(&state.clock, &self.formats.regular)?;
        let x = slot(Item::Clock, w);
        text(&clock, x, &t.text);

        if let Some(weather) = state.weather {
            // Icon drawn by hand (the symbol font does not have the whole set) with the same
            // stroke as the one of the environments, and "17°".
            let (degrees, w) = self.layout(&format!("{}°", weather.temp), &self.formats.regular)?;
            let gap = 5.0;
            let x = slot(Item::Weather, WEATHER_ICON + gap + w);
            let top = ((BAR_HEIGHT - WEATHER_ICON) / 2.0).round();
            let shapes = weather_shapes(&self.factory, weather)?;
            let mut passes = vec![(&t.text, 0.0)];
            if shadow {
                passes.insert(0, (&t.shadow, 1.0));
            }
            for (brush, dy) in passes {
                unsafe {
                    t.rt.SetTransform(&Matrix3x2::translation(x, top + dy));
                    for shape in &shapes {
                        match shape {
                            Shape::Outline(g) => {
                                t.rt.DrawGeometry(g, brush, WEATHER_STROKE, &self.round_stroke)
                            }
                            Shape::Line(a, b) => {
                                t.rt.DrawLine(*a, *b, brush, WEATHER_STROKE, &self.round_stroke)
                            }
                            Shape::Dot(c, r) => t.rt.FillEllipse(
                                &D2D1_ELLIPSE { point: *c, radiusX: *r, radiusY: *r },
                                brush,
                            ),
                        }
                    }
                    t.rt.SetTransform(&Matrix3x2::identity());
                }
            }
            text(&degrees, x + WEATHER_ICON + gap, &t.text);
        }

        if let Some(volume) = state.volume {
            let (icon, w) = self.layout(volume_glyph(volume), &self.formats.icon)?;
            let x = slot(Item::Volume, w);
            text(&icon, x, &t.text);
        }

        if let Some(glyph) = network_glyph(state.net) {
            let (icon, w) = self.layout(glyph, &self.formats.icon)?;
            let x = slot(Item::Network, w);
            text(&icon, x, &t.text);
        }

        if state.cpu.is_some() || state.ram.is_some() {
            // "CPU 12%   RAM 43%", label and number in the same text (same font and baseline).
            // Each part takes at least the width of "CPU 88%", so that the bar does not dance
            // when the number changes.
            let mut parts = Vec::new();
            for (label, value) in [("CPU", state.cpu), ("RAM", state.ram)] {
                if let Some(value) = value {
                    let min = self.layout(&format!("{label} 88%"), &self.formats.regular)?.1;
                    let (layout, w) = self.layout(&format!("{label} {value}%"), &self.formats.regular)?;
                    parts.push((layout, w.max(min)));
                }
            }
            let part_gap = 10.0;
            let total: f32 = parts.iter().map(|p| p.1).sum::<f32>()
                + part_gap * (parts.len().saturating_sub(1)) as f32;
            let mut x = slot(Item::Stats, total);
            for (layout, w) in &parts {
                text(layout, x, &t.text);
                x += w + part_gap;
            }
        }

        {
            // "</> 2", the code symbol, drawn by hand so that it measures exactly the same as
            // the figures (from the baseline to the height of the capitals), and how many
            // environments are running. Without any, just the symbol (the figure is measured
            // all the same, to get the baseline, but it is not painted).
            let (count, count_w) = self.layout(&state.dev.max(1).to_string(), &self.formats.regular)?;
            let count_w = if state.dev > 0 { count_w } else { 0.0 };
            let baseline = unsafe {
                let mut metrics = DWRITE_TEXT_METRICS::default();
                count.GetMetrics(&mut metrics)?;
                let mut line = [DWRITE_LINE_METRICS::default()];
                let mut lines = 0;
                count.GetLineMetrics(Some(&mut line), &mut lines)?;
                metrics.top + line[0].baseline
            };
            let height = FONT_SIZE * self.cap_height;
            let icon_w = (height * 1.5).round();
            let gap = if state.dev > 0 { 5.0 } else { 0.0 };
            let x = slot(Item::Dev, icon_w + gap + count_w);
            let stroke = 1.4;
            let (top, bottom) = (baseline - height + stroke / 2.0, baseline - stroke / 2.0);
            let mid = (top + bottom) / 2.0;
            let arm = icon_w * 0.3;
            let segments = [
                // <
                ((x + arm, top), (x + stroke / 2.0, mid)),
                ((x + stroke / 2.0, mid), (x + arm, bottom)),
                // /
                ((x + icon_w * 0.58, top), (x + icon_w * 0.42, bottom)),
                // >
                ((x + icon_w - arm, top), (x + icon_w - stroke / 2.0, mid)),
                ((x + icon_w - stroke / 2.0, mid), (x + icon_w - arm, bottom)),
            ];
            let mut passes = vec![(&t.text, 0.0)];
            if shadow {
                passes.insert(0, (&t.shadow, 1.0));
            }
            for (brush, dy) in passes {
                for ((x0, y0), (x1, y1)) in segments {
                    unsafe {
                        t.rt.DrawLine(
                            Vector2 { X: x0, Y: y0 + dy },
                            Vector2 { X: x1, Y: y1 + dy },
                            brush,
                            stroke,
                            &self.round_stroke,
                        );
                    }
                }
            }
            if state.dev > 0 {
                text(&count, x + icon_w + gap, &t.text);
            }
        }

        let (chevron, w) = self.layout("\u{E70D}", &self.formats.small_icon)?;
        let x = slot(Item::Tray, w);
        text(&chevron, x, &t.text);

        // --- The app in front, in the room that is left between both sides ---
        let x = logo_box.right + 6.0;
        text(&self.name_layout(&state.app_name, right - x)?, x, &t.text);

        let result = unsafe { t.rt.EndDraw(None, None) };
        self.hits = hits;
        result
    }
}

/// Side of the weather icon, in DIPs. The shapes are described on a grid of 16×16.
const WEATHER_ICON: f32 = 16.0;
const WEATHER_STROKE: f32 = 1.4;

enum Shape {
    /// Outline (cloud, sun, moon).
    Outline(ID2D1Geometry),
    Line(Vector2, Vector2),
    /// Filled dot (snowflakes).
    Dot(Vector2, f32),
}

fn v(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

fn circle(factory: &ID2D1Factory, x: f32, y: f32, r: f32) -> Result<ID2D1Geometry> {
    unsafe {
        factory
            .CreateEllipseGeometry(&D2D1_ELLIPSE { point: v(x, y), radiusX: r, radiusY: r })?
            .cast()
    }
}

/// Joins (or subtracts) two shapes into one, to stroke only the outer outline.
fn combine(
    factory: &ID2D1Factory,
    a: &ID2D1Geometry,
    b: &ID2D1Geometry,
    mode: D2D1_COMBINE_MODE,
) -> Result<ID2D1Geometry> {
    unsafe {
        let path = factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        a.CombineWithGeometry(b, mode, None, 0.05, &sink)?;
        sink.Close()?;
        path.cast()
    }
}

/// Cloud of 13×10 (x from 1.5 to 14.5, y from 3 to 13), moved and scaled.
fn cloud(factory: &ID2D1Factory, dx: f32, dy: f32, scale: f32) -> Result<ID2D1Geometry> {
    let p = |x: f32, y: f32| (dx + x * scale, dy + y * scale);
    let bump = |x: f32, y: f32, r: f32| {
        let (x, y) = p(x, y);
        circle(factory, x, y, r * scale)
    };
    let mut shape = bump(4.2, 10.3, 2.7)?;
    for part in [bump(7.9, 7.6, 4.4)?, bump(12.0, 10.5, 2.5)?] {
        shape = combine(factory, &shape, &part, D2D1_COMBINE_MODE_UNION)?;
    }
    let (left, top) = p(4.2, 9.0);
    let (right, bottom) = p(12.0, 13.0);
    let base: ID2D1Geometry =
        unsafe { factory.CreateRectangleGeometry(&rect(left, top, right, bottom))?.cast()? };
    combine(factory, &shape, &base, D2D1_COMBINE_MODE_UNION)
}

/// Crescent moon, a circle with another one, shifted, taken away.
fn moon(factory: &ID2D1Factory, cx: f32, cy: f32, r: f32) -> Result<ID2D1Geometry> {
    let full = circle(factory, cx, cy, r)?;
    let bite = circle(factory, cx + r * 0.6, cy - r * 0.55, r * 0.82)?;
    combine(factory, &full, &bite, D2D1_COMBINE_MODE_EXCLUDE)
}

/// Sun, a circle with rays at the given angles (degrees, 0 = right, 90 = down).
fn sun(
    factory: &ID2D1Factory,
    shapes: &mut Vec<Shape>,
    (cx, cy): (f32, f32),
    r: f32,
    rays: (f32, f32),
    angles: &[f32],
) -> Result<()> {
    shapes.push(Shape::Outline(circle(factory, cx, cy, r)?));
    for a in angles {
        let (s, c) = a.to_radians().sin_cos();
        shapes.push(Shape::Line(
            v(cx + c * rays.0, cy + s * rays.0),
            v(cx + c * rays.1, cy + s * rays.1),
        ));
    }
    Ok(())
}

fn weather_shapes(factory: &ID2D1Factory, weather: Weather) -> Result<Vec<Shape>> {
    let mut shapes = Vec::new();
    // Cloud moved up, to leave room below for the rain, the snow…
    let high_cloud = || cloud(factory, 0.8, -2.4, 0.9);
    match weather.sky {
        Sky::Clear if weather.day => {
            let all: Vec<f32> = (0..8).map(|i| i as f32 * 45.0).collect();
            sun(factory, &mut shapes, (8.0, 8.0), 3.2, (5.4, 7.2), &all)?;
        }
        Sky::Clear => shapes.push(Shape::Outline(moon(factory, 7.5, 8.5, 6.0)?)),
        Sky::PartlyCloudy => {
            let front = cloud(factory, -0.5, 2.5, 0.85)?;
            if weather.day {
                let mut behind = Vec::new();
                sun(
                    factory,
                    &mut behind,
                    (10.5, 5.5),
                    2.6,
                    (4.2, 5.6),
                    &[-135.0, -90.0, -45.0, 0.0, 45.0, 180.0],
                )?;
                for shape in behind {
                    // What is behind the cloud is not seen.
                    shapes.push(match shape {
                        Shape::Outline(g) => {
                            Shape::Outline(combine(factory, &g, &front, D2D1_COMBINE_MODE_EXCLUDE)?)
                        }
                        other => other,
                    });
                }
            } else {
                let m = moon(factory, 11.0, 5.0, 3.6)?;
                shapes.push(Shape::Outline(combine(factory, &m, &front, D2D1_COMBINE_MODE_EXCLUDE)?));
            }
            shapes.push(Shape::Outline(front));
        }
        Sky::Cloudy => shapes.push(Shape::Outline(cloud(factory, 0.0, -0.1, 1.0)?)),
        Sky::Fog => {
            shapes.push(Shape::Outline(high_cloud()?));
            shapes.push(Shape::Line(v(2.5, 12.2), v(12.5, 12.2)));
            shapes.push(Shape::Line(v(4.5, 15.0), v(14.0, 15.0)));
        }
        Sky::Rain => {
            shapes.push(Shape::Outline(high_cloud()?));
            for x in [5.5, 8.5, 11.5] {
                shapes.push(Shape::Line(v(x, 11.8), v(x - 1.0, 15.0)));
            }
        }
        Sky::Snow => {
            shapes.push(Shape::Outline(high_cloud()?));
            for (x, y) in [(5.0, 12.2), (8.5, 12.2), (12.0, 12.2), (6.75, 15.0), (10.25, 15.0)] {
                shapes.push(Shape::Dot(v(x, y), 1.0));
            }
        }
        Sky::Storm => {
            shapes.push(Shape::Outline(high_cloud()?));
            let bolt = [v(9.5, 10.6), v(7.3, 13.3), v(9.8, 13.3), v(7.8, 16.0)];
            for pair in bolt.windows(2) {
                shapes.push(Shape::Line(pair[0], pair[1]));
            }
        }
    }
    Ok(shapes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_does_not_fit_is_cut() {
        let renderer = Renderer::new().unwrap();
        let width = |name: &str, room: f32| unsafe {
            let mut metrics = DWRITE_TEXT_METRICS::default();
            renderer.name_layout(name, room).unwrap().GetMetrics(&mut metrics).unwrap();
            metrics.width
        };
        let long = format!("Mail ({})", "3 unread and more ".repeat(5));
        let whole = width(&long, 4096.0);
        assert!(whole > 300.0);
        for room in [300.0, 120.0, 40.0] {
            assert!(width(&long, room) <= room, "it does not fit in {room}");
        }
        // One that fits stays as it is.
        assert_eq!(width("Mail (3)", 300.0), width("Mail (3)", 4096.0));
        // On a monitor so narrow that there is no room, it does not fail.
        assert!(renderer.name_layout(&long, -20.0).is_ok());
    }
}
