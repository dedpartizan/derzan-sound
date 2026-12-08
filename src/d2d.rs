#![allow(dead_code)]

use std::cell::RefCell;

use windows::{
    core::{w, Interface},
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::{
            Direct2D::{
                Common::{
                    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
                    D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED,
                    D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D_POINT_2F,
                    D2D_RECT_F, D2D_SIZE_U,
                },
                D2D1CreateFactory, ID2D1Bitmap, ID2D1BitmapBrush, ID2D1DCRenderTarget, ID2D1Factory,
                ID2D1HwndRenderTarget, ID2D1LinearGradientBrush, ID2D1RadialGradientBrush,
                ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_SOLID,
                D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
                D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_GAMMA_2_2,
                D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
                D2D1_LINE_JOIN_ROUND, D2D1_PRESENT_OPTIONS_NONE,
                D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
                D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
                D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE,
            },
            DirectWrite::{
                DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
                DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_REGULAR,
                DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING,
                DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
            },
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        },
    },
};

#[derive(Clone, Copy, Debug, Default)]
pub struct RectF {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl RectF {
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(&self) -> f32 {
        (self.right - self.left).max(0.0)
    }

    pub fn height(&self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    pub fn to_d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.left,
            top: self.top,
            right: self.right,
            bottom: self.bottom,
        }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }

    pub fn intersect(&self, other: RectF) -> Option<RectF> {
        let l = self.left.max(other.left);
        let t = self.top.max(other.top);
        let r = self.right.min(other.right);
        let b = self.bottom.min(other.bottom);
        if r > l && b > t {
            Some(RectF::new(l, t, r, b))
        } else {
            None
        }
    }
}

pub const fn rgb(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

pub const fn with_alpha_helper(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    let clamped = if a > 0.0 {
        if a > 1.0 { 1.0 } else { a }
    } else {
        0.0
    };
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: clamped,
    }
}

pub const fn mul_alpha(c: D2D1_COLOR_F, factor: f32) -> D2D1_COLOR_F {
    with_alpha_helper(c, c.a * factor)
}

pub fn lerp_color(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    let t = t.clamp(0.0, 1.0);
    D2D1_COLOR_F {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

// Единая палитра Obsidian Mono / Zinc Noir (как AGY Switch, CoArena Pulse, TG Native, Derzan AI)
pub const COLOR_BG: D2D1_COLOR_F = rgb(9, 9, 11);
pub const COLOR_BG_HEADER: D2D1_COLOR_F = rgba(14, 14, 17, 0.96);
pub const COLOR_CARD_TOP: D2D1_COLOR_F = rgb(22, 22, 26);
pub const COLOR_CARD_BOT: D2D1_COLOR_F = rgb(15, 15, 18);
pub const COLOR_CARD_HOVER_TOP: D2D1_COLOR_F = rgb(30, 30, 36);
pub const COLOR_CARD_HOVER_BOT: D2D1_COLOR_F = rgb(21, 21, 25);
pub const COLOR_CARD_ACTIVE_TOP: D2D1_COLOR_F = rgb(34, 34, 41);
pub const COLOR_CARD_ACTIVE_BOT: D2D1_COLOR_F = rgb(22, 22, 27);
pub const COLOR_BORDER: D2D1_COLOR_F = rgba(56, 56, 64, 0.72);
pub const COLOR_BORDER_LIGHT: D2D1_COLOR_F = rgba(135, 135, 150, 0.85);
pub const COLOR_HIGHLIGHT: D2D1_COLOR_F = rgba(255, 255, 255, 0.08);
pub const COLOR_HIGHLIGHT_HOVER: D2D1_COLOR_F = rgba(255, 255, 255, 0.16);
pub const COLOR_TEXT: D2D1_COLOR_F = rgb(250, 250, 250);
pub const COLOR_SECONDARY: D2D1_COLOR_F = rgb(212, 212, 218);
pub const COLOR_MUTED: D2D1_COLOR_F = rgb(152, 152, 162);
pub const COLOR_FAINT: D2D1_COLOR_F = rgb(92, 92, 102);

#[derive(Clone, Copy)]
pub enum FontKind {
    Regular,
    SemiBold,
    Bold,
    Title,
    Heading,
    Mono,
    Small,
    Badge,
    LyricActive,
    LyricDim,
    SmallWrap,
    PillLyric,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    Default,
    Accent,
    SoftActive,
}

pub struct D2DContext {
    pub factory: ID2D1Factory,
    pub dwrite: IDWriteFactory,
    pub hwnd_target: Option<ID2D1HwndRenderTarget>,
    pub dc_target: Option<ID2D1DCRenderTarget>,
    pub target: Option<ID2D1RenderTarget>,
    pub solid_brush: Option<ID2D1SolidColorBrush>,
    round_stroke: Option<ID2D1StrokeStyle>,
    linear_cache: RefCell<Vec<((u32, u32, bool), ID2D1LinearGradientBrush)>>,
    radial_cache: RefCell<Vec<(u32, ID2D1RadialGradientBrush)>>,
    bitmap_brush_cache: RefCell<Vec<(usize, ID2D1BitmapBrush)>>,
    dyn_tf_cache: RefCell<Vec<(u16, bool, bool, u8, IDWriteTextFormat)>>,
    fitted_cache: RefCell<Vec<(u64, u16, u16, u16, u16, bool, f32, bool)>>,
    utf16_buf: RefCell<Vec<u16>>,

    pub tf_regular: IDWriteTextFormat,
    pub tf_semibold: IDWriteTextFormat,
    pub tf_bold: IDWriteTextFormat,
    pub tf_title: IDWriteTextFormat,
    pub tf_heading: IDWriteTextFormat,
    pub tf_mono: IDWriteTextFormat,
    pub tf_small: IDWriteTextFormat,
    pub tf_badge: IDWriteTextFormat,

    pub tf_regular_center: IDWriteTextFormat,
    pub tf_semibold_center: IDWriteTextFormat,
    pub tf_bold_center: IDWriteTextFormat,
    pub tf_title_center: IDWriteTextFormat,
    pub tf_heading_center: IDWriteTextFormat,
    pub tf_badge_center: IDWriteTextFormat,
    pub tf_mono_center: IDWriteTextFormat,
    pub tf_small_center: IDWriteTextFormat,
    pub tf_mono_right: IDWriteTextFormat,
    pub tf_small_right: IDWriteTextFormat,
    pub tf_regular_right: IDWriteTextFormat,
    pub tf_semibold_right: IDWriteTextFormat,
    pub tf_bold_right: IDWriteTextFormat,
    pub tf_badge_right: IDWriteTextFormat,
    pub tf_lyric_active: IDWriteTextFormat,
    pub tf_lyric_dim: IDWriteTextFormat,
    pub tf_small_wrap: IDWriteTextFormat,
    pub tf_small_wrap_center: IDWriteTextFormat,
    pub tf_pill_lyric: IDWriteTextFormat,
}

fn color_key(c: D2D1_COLOR_F) -> u32 {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = (c.a.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 24) | (g << 16) | (b << 8) | a
}

unsafe fn make_format(
    dwrite: &IDWriteFactory,
    font: windows::core::PCWSTR,
    locale: windows::core::PCWSTR,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    size: f32,
    halign: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
) -> windows::core::Result<IDWriteTextFormat> {
    make_format_opts(dwrite, font, locale, weight, size, halign, false)
}

unsafe fn make_format_opts(
    dwrite: &IDWriteFactory,
    font: windows::core::PCWSTR,
    locale: windows::core::PCWSTR,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    size: f32,
    halign: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
    wrap: bool,
) -> windows::core::Result<IDWriteTextFormat> {
    let tf = dwrite.CreateTextFormat(
        font,
        None,
        weight,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        size,
        locale,
    )?;
    let _ = tf.SetTextAlignment(halign);
    let _ = tf.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
    if wrap {
        let _ = tf.SetWordWrapping(windows::Win32::Graphics::DirectWrite::DWRITE_WORD_WRAPPING_WRAP);
    } else {
        let _ = tf.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        let trim = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        };
        if let Ok(ellipsis) = dwrite.CreateEllipsisTrimmingSign(&tf) {
            let _ = tf.SetTrimming(&trim, &ellipsis);
        }
    }
    Ok(tf)
}

impl D2DContext {
    pub fn new() -> windows::core::Result<Self> {
        unsafe {
            let factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                dashStyle: D2D1_DASH_STYLE_SOLID,
                dashOffset: 0.0,
            };
            let round_stroke = factory.CreateStrokeStyle(&stroke_props, None).ok();

            let sans = w!("Segoe UI");
            let mono = w!("Cascadia Mono");
            let loc = w!("ru-RU");

            Ok(Self {
                tf_regular: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_REGULAR, 13.0, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                tf_semibold: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.5, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                tf_bold: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_BOLD, 14.0, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                tf_title: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_BOLD, 17.5, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                tf_heading: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_BOLD, 15.0, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                tf_mono: make_format(&dwrite, mono, loc, DWRITE_FONT_WEIGHT_REGULAR, 11.5, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                tf_small: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_REGULAR, 11.5, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                tf_badge: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_SEMI_BOLD, 10.5, DWRITE_TEXT_ALIGNMENT_LEADING)?,

                tf_regular_center: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_REGULAR, 13.0, DWRITE_TEXT_ALIGNMENT_CENTER)?,
                tf_semibold_center: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.0, DWRITE_TEXT_ALIGNMENT_CENTER)?,
                tf_bold_center: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_BOLD, 14.0, DWRITE_TEXT_ALIGNMENT_CENTER)?,
                tf_title_center: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_BOLD, 17.5, DWRITE_TEXT_ALIGNMENT_CENTER)?,
                tf_heading_center: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_BOLD, 15.0, DWRITE_TEXT_ALIGNMENT_CENTER)?,
                tf_badge_center: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_SEMI_BOLD, 10.5, DWRITE_TEXT_ALIGNMENT_CENTER)?,
                tf_mono_center: make_format(&dwrite, mono, loc, DWRITE_FONT_WEIGHT_REGULAR, 11.5, DWRITE_TEXT_ALIGNMENT_CENTER)?,
                tf_small_center: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_REGULAR, 11.5, DWRITE_TEXT_ALIGNMENT_CENTER)?,
                tf_mono_right: make_format(&dwrite, mono, loc, DWRITE_FONT_WEIGHT_REGULAR, 11.5, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
                tf_small_right: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_REGULAR, 11.5, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
                tf_regular_right: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_REGULAR, 13.0, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
                tf_semibold_right: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.5, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
                tf_bold_right: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_BOLD, 14.0, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
                tf_badge_right: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_SEMI_BOLD, 10.5, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
                tf_lyric_active: make_format_opts(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_BOLD, 19.5, DWRITE_TEXT_ALIGNMENT_CENTER, true)?,
                tf_lyric_dim: make_format_opts(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_SEMI_BOLD, 14.5, DWRITE_TEXT_ALIGNMENT_CENTER, true)?,
                tf_small_wrap: make_format_opts(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.5, DWRITE_TEXT_ALIGNMENT_LEADING, true)?,
                tf_small_wrap_center: make_format_opts(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.5, DWRITE_TEXT_ALIGNMENT_CENTER, true)?,
                tf_pill_lyric: make_format(&dwrite, sans, loc, DWRITE_FONT_WEIGHT_SEMI_BOLD, 15.5, DWRITE_TEXT_ALIGNMENT_LEADING)?,

                factory,
                dwrite,
                hwnd_target: None,
                dc_target: None,
                target: None,
                solid_brush: None,
                round_stroke,
                linear_cache: RefCell::new(Vec::new()),
                radial_cache: RefCell::new(Vec::new()),
                bitmap_brush_cache: RefCell::new(Vec::new()),
                dyn_tf_cache: RefCell::new(Vec::new()),
                fitted_cache: RefCell::new(Vec::new()),
                utf16_buf: RefCell::new(Vec::with_capacity(256)),
            })
        }
    }

    pub fn ensure_target(&mut self, hwnd: HWND, width: u32, height: u32) -> windows::core::Result<()> {
        if self.hwnd_target.is_some() {
            return Ok(());
        }
        unsafe {
            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U {
                    width: width.max(1),
                    height: height.max(1),
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let hwnd_rt = self.factory.CreateHwndRenderTarget(&rt_props, &hwnd_props)?;
            let rt: ID2D1RenderTarget = hwnd_rt.cast()?;
            rt.SetDpi(96.0, 96.0);
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
            let brush = rt.CreateSolidColorBrush(&COLOR_TEXT, None)?;
            self.hwnd_target = Some(hwnd_rt);
            self.target = Some(rt);
            self.solid_brush = Some(brush);
            self.linear_cache.borrow_mut().clear();
            self.radial_cache.borrow_mut().clear();
            self.bitmap_brush_cache.borrow_mut().clear();
            Ok(())
        }
    }

    pub fn ensure_dc_target(&mut self) -> windows::core::Result<()> {
        if self.dc_target.is_some() {
            return Ok(());
        }
        unsafe {
            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let dc_rt = self.factory.CreateDCRenderTarget(&rt_props)?;
            let rt: ID2D1RenderTarget = dc_rt.cast()?;
            rt.SetDpi(96.0, 96.0);
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
            let brush = rt.CreateSolidColorBrush(&COLOR_TEXT, None)?;
            self.dc_target = Some(dc_rt);
            self.target = Some(rt);
            self.solid_brush = Some(brush);
            self.linear_cache.borrow_mut().clear();
            self.radial_cache.borrow_mut().clear();
            self.bitmap_brush_cache.borrow_mut().clear();
            Ok(())
        }
    }

    pub fn bind_dc(&self, hdc: windows::Win32::Graphics::Gdi::HDC, w: i32, h: i32) -> windows::core::Result<()> {
        let Some(dc_rt) = &self.dc_target else {
            return Err(windows::core::Error::from_win32());
        };
        unsafe {
            dc_rt.BindDC(
                hdc,
                &RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                },
            )
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) -> bool {
        if let Some(rt) = &self.hwnd_target {
            unsafe {
                if rt
                    .Resize(&D2D_SIZE_U {
                        width: width.max(1),
                        height: height.max(1),
                    })
                    .is_err()
                {
                    self.drop_target();
                    return false;
                }
            }
        }
        true
    }

    pub fn clear_bitmap_brush_cache(&self) {
        self.bitmap_brush_cache.borrow_mut().clear();
    }

    pub fn drop_target(&mut self) {
        self.solid_brush = None;
        self.target = None;
        self.hwnd_target = None;
        self.dc_target = None;
        self.linear_cache.borrow_mut().clear();
        self.radial_cache.borrow_mut().clear();
        self.bitmap_brush_cache.borrow_mut().clear();
    }

    pub fn create_bitmap_bgra(&self, w: u32, h: u32, data: &[u8]) -> Option<ID2D1Bitmap> {
        if w == 0 || h == 0 {
            return None;
        }
        let pitch = w.checked_mul(4)?;
        let needed = (pitch as usize).checked_mul(h as usize)?;
        if data.len() < needed {
            return None;
        }
        let rt = self.target.as_ref()?;
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            rt.CreateBitmap(
                D2D_SIZE_U { width: w, height: h },
                Some(data.as_ptr() as *const _),
                pitch,
                &props,
            )
            .ok()
        }
    }

    pub fn begin_draw(&self) {
        self.begin_draw_color(COLOR_BG);
    }

    pub fn begin_draw_color(&self, color: D2D1_COLOR_F) {
        if let Some(rt) = &self.target {
            unsafe {
                rt.BeginDraw();
                rt.Clear(Some(&color));
            }
        }
    }

    pub fn begin_draw_transparent(&self) {
        if let Some(rt) = &self.target {
            unsafe {
                rt.BeginDraw();
                rt.Clear(Some(&rgba(0, 0, 0, 0.0)));
            }
        }
    }

    pub fn end_draw(&mut self) -> bool {
        if let Some(rt) = &self.target {
            unsafe {
                if rt.EndDraw(None, None).is_err() {
                    self.drop_target();
                    return false;
                }
            }
        }
        true
    }

    pub fn push_clip(&self, rect: RectF) {
        if let Some(rt) = &self.target {
            unsafe {
                rt.PushAxisAlignedClip(&rect.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            }
        }
    }

    pub fn pop_clip(&self) {
        if let Some(rt) = &self.target {
            unsafe {
                rt.PopAxisAlignedClip();
            }
        }
    }

    fn brush(&self, color: D2D1_COLOR_F) -> Option<&ID2D1SolidColorBrush> {
        let b = self.solid_brush.as_ref()?;
        unsafe { b.SetColor(&color); }
        Some(b)
    }

    fn linear_gradient(
        &self,
        c0: D2D1_COLOR_F,
        c1: D2D1_COLOR_F,
        rect: RectF,
        horiz: bool,
    ) -> Option<ID2D1LinearGradientBrush> {
        let rt = self.target.as_ref()?;
        let key = (color_key(c0), color_key(c1), horiz);
        let p0 = D2D_POINT_2F { x: rect.left, y: rect.top };
        let p1 = if horiz {
            D2D_POINT_2F { x: rect.right, y: rect.top }
        } else {
            D2D_POINT_2F { x: rect.left, y: rect.bottom }
        };
        let mut cache = self.linear_cache.borrow_mut();
        if let Some((_, existing)) = cache.iter().find(|(k, _)| *k == key) {
            unsafe {
                existing.SetStartPoint(p0);
                existing.SetEndPoint(p1);
            }
            return Some(existing.clone());
        }
        unsafe {
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: c0 },
                D2D1_GRADIENT_STOP { position: 1.0, color: c1 },
            ];
            let coll = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP).ok()?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: p0,
                endPoint: p1,
            };
            let brush = rt.CreateLinearGradientBrush(&props, None, &coll).ok()?;
            if cache.len() >= 64 {
                cache.remove(0);
            }
            cache.push((key, brush.clone()));
            Some(brush)
        }
    }

    fn vertical_gradient(&self, top: D2D1_COLOR_F, bot: D2D1_COLOR_F, rect: RectF) -> Option<ID2D1LinearGradientBrush> {
        self.linear_gradient(top, bot, rect, false)
    }

    pub fn fill_round_grad_horiz(&self, rect: RectF, r: f32, left_col: D2D1_COLOR_F, right_col: D2D1_COLOR_F) {
        if let (Some(rt), Some(gb)) = (&self.target, self.linear_gradient(left_col, right_col, rect, true)) {
            unsafe {
                let rr = D2D1_ROUNDED_RECT { rect: rect.to_d2d(), radiusX: r, radiusY: r };
                rt.FillRoundedRectangle(&rr, &gb);
            }
        }
    }

    pub fn fill_rect(&self, rect: RectF, color: D2D1_COLOR_F) {
        if let (Some(rt), Some(b)) = (&self.target, self.brush(color)) {
            unsafe { rt.FillRectangle(&rect.to_d2d(), b); }
        }
    }

    pub fn fill_round_rect(&self, rect: RectF, r: f32, color: D2D1_COLOR_F) {
        if let (Some(rt), Some(b)) = (&self.target, self.brush(color)) {
            unsafe {
                let rr = D2D1_ROUNDED_RECT { rect: rect.to_d2d(), radiusX: r, radiusY: r };
                rt.FillRoundedRectangle(&rr, b);
            }
        }
    }

    pub fn draw_round_rect(&self, rect: RectF, r: f32, color: D2D1_COLOR_F, width: f32) {
        if let (Some(rt), Some(b)) = (&self.target, self.brush(color)) {
            unsafe {
                let rr = D2D1_ROUNDED_RECT { rect: rect.to_d2d(), radiusX: r, radiusY: r };
                rt.DrawRoundedRectangle(&rr, b, width, None);
            }
        }
    }

    pub fn fill_round_grad(&self, rect: RectF, r: f32, top: D2D1_COLOR_F, bot: D2D1_COLOR_F) {
        if let (Some(rt), Some(gb)) = (&self.target, self.vertical_gradient(top, bot, rect)) {
            unsafe {
                let rr = D2D1_ROUNDED_RECT { rect: rect.to_d2d(), radiusX: r, radiusY: r };
                rt.FillRoundedRectangle(&rr, &gb);
            }
        }
    }

    pub fn draw_line(&self, p0: (f32, f32), p1: (f32, f32), color: D2D1_COLOR_F, width: f32) {
        if let (Some(rt), Some(b)) = (&self.target, self.brush(color)) {
            unsafe {
                rt.DrawLine(
                    D2D_POINT_2F { x: p0.0, y: p0.1 },
                    D2D_POINT_2F { x: p1.0, y: p1.1 },
                    b,
                    width,
                    self.round_stroke.as_ref(),
                );
            }
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        if let (Some(rt), Some(b)) = (&self.target, self.brush(color)) {
            unsafe {
                rt.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: r, radiusY: r }, b);
            }
        }
    }

    pub fn fill_radial_glow(&self, cx: f32, cy: f32, rx: f32, ry: f32, center_col: D2D1_COLOR_F) {
        if center_col.a <= 0.002 || rx <= 1.0 || ry <= 1.0 {
            return;
        }
        let Some(rt) = &self.target else { return };
        let key = color_key(center_col);
        let center_pt = D2D_POINT_2F { x: cx, y: cy };
        let brush_opt = {
            let mut cache = self.radial_cache.borrow_mut();
            if let Some((_, existing)) = cache.iter().find(|(k, _)| *k == key) {
                unsafe {
                    existing.SetCenter(center_pt);
                    existing.SetRadiusX(rx);
                    existing.SetRadiusY(ry);
                }
                Some(existing.clone())
            } else {
                unsafe {
                    let c1 = D2D1_COLOR_F { a: center_col.a * 0.46, ..center_col };
                    let c2 = D2D1_COLOR_F { a: center_col.a * 0.12, ..center_col };
                    let c3 = D2D1_COLOR_F { a: 0.0, ..center_col };
                    let stops = [
                        D2D1_GRADIENT_STOP { position: 0.00, color: center_col },
                        D2D1_GRADIENT_STOP { position: 0.35, color: c1 },
                        D2D1_GRADIENT_STOP { position: 0.70, color: c2 },
                        D2D1_GRADIENT_STOP { position: 1.00, color: c3 },
                    ];
                    if let Ok(coll) = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) {
                        let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                            center: center_pt,
                            gradientOriginOffset: D2D_POINT_2F { x: 0.0, y: 0.0 },
                            radiusX: rx,
                            radiusY: ry,
                        };
                        if let Ok(rb) = rt.CreateRadialGradientBrush(&props, None, &coll) {
                            if cache.len() >= 64 {
                                cache.remove(0);
                            }
                            cache.push((key, rb.clone()));
                            Some(rb)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
            }
        };
        if let Some(rb) = brush_opt {
            unsafe {
                rt.FillEllipse(&D2D1_ELLIPSE { point: center_pt, radiusX: rx, radiusY: ry }, &rb);
            }
        }
    }

    pub fn draw_circle(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F, width: f32) {
        if let (Some(rt), Some(b)) = (&self.target, self.brush(color)) {
            unsafe {
                rt.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: r, radiusY: r }, b, width, None);
            }
        }
    }

    pub fn draw_card(&self, rect: RectF, r: f32, top: D2D1_COLOR_F, bot: D2D1_COLOR_F, border: D2D1_COLOR_F, highlight: D2D1_COLOR_F) {
        self.fill_round_grad(rect, r, top, bot);
        if border.a > 0.003 {
            self.draw_round_rect(rect, r, border, 1.0);
        }
        let eff_r = r.min(rect.width().min(rect.height()) * 0.5);
        if highlight.a > 0.005 && rect.width() > eff_r * 2.0 + 4.0 {
            self.draw_line((rect.left + eff_r, rect.top + 1.0), (rect.right - eff_r, rect.top + 1.0), highlight, 1.0);
        }
    }

    pub fn draw_card_solid(&self, rect: RectF, r: f32, fill: D2D1_COLOR_F, border: D2D1_COLOR_F, highlight: D2D1_COLOR_F) {
        self.fill_round_rect(rect, r, fill);
        if border.a > 0.003 {
            self.draw_round_rect(rect, r, border, 1.0);
        }
        let eff_r = r.min(rect.width().min(rect.height()) * 0.5);
        if highlight.a > 0.005 && rect.width() > eff_r * 2.0 + 4.0 {
            self.draw_line((rect.left + eff_r, rect.top + 1.0), (rect.right - eff_r, rect.top + 1.0), highlight, 1.0);
        }
    }

    pub fn draw_button(&self, rect: RectF, r: f32, hover: f32, style: ButtonStyle, text: &str, font: FontKind) {
        self.draw_button_alpha(rect, r, hover, style, text, font, 1.0);
    }

    pub fn draw_button_alpha(
        &self,
        rect: RectF,
        r: f32,
        hover: f32,
        style: ButtonStyle,
        text: &str,
        font: FontKind,
        alpha: f32,
    ) {
        let alpha = alpha.clamp(0.0, 1.0);
        if alpha <= 0.01 {
            return;
        }
        let (mut top, mut bot, mut border, mut fg, mut gloss) = match style {
            ButtonStyle::Default => (
                lerp_color(rgb(30, 31, 38), rgb(46, 48, 58), hover),
                lerp_color(rgb(18, 19, 24), rgb(28, 30, 37), hover),
                lerp_color(rgba(255, 255, 255, 0.13), rgba(255, 255, 255, 0.28), hover),
                lerp_color(rgb(236, 236, 244), rgb(255, 255, 255), hover),
                rgba(255, 255, 255, 0.07 + 0.08 * hover),
            ),
            ButtonStyle::Accent => (
                lerp_color(rgb(252, 252, 255), rgb(238, 240, 246), hover),
                lerp_color(rgb(224, 226, 234), rgb(212, 214, 224), hover),
                rgba(255, 255, 255, 0.92),
                rgb(9, 9, 12),
                rgba(255, 255, 255, 0.45),
            ),
            ButtonStyle::SoftActive => (
                lerp_color(rgba(255, 255, 255, 0.16), rgba(255, 255, 255, 0.25), hover),
                lerp_color(rgba(255, 255, 255, 0.09), rgba(255, 255, 255, 0.16), hover),
                lerp_color(rgba(255, 255, 255, 0.30), rgba(255, 255, 255, 0.48), hover),
                COLOR_TEXT,
                rgba(255, 255, 255, 0.18 + 0.10 * hover),
            ),
        };
        top.a *= alpha;
        bot.a *= alpha;
        border.a *= alpha;
        fg.a *= alpha;
        gloss.a *= alpha;

        if alpha >= 0.995 {
            self.fill_round_grad(rect, r, top, bot);
        } else {
            self.fill_round_rect(rect, r, top);
        }
        let max_r = (rect.width().min(rect.height()) * 0.5).max(0.0);
        let eff_r = r.min(max_r);
        if rect.width() > eff_r * 2.0 + 4.0 && style != ButtonStyle::Accent {
            self.draw_line(
                (rect.left + eff_r.max(4.0), rect.top + 1.0),
                (rect.right - eff_r.max(4.0), rect.top + 1.0),
                gloss,
                1.0,
            );
        }
        self.draw_round_rect(rect, eff_r, border, 1.0);
        if !text.is_empty() {
            self.draw_text(text, rect, font, fg, HAlign::Center);
        }
    }

    pub fn measure_text_width(&self, text: &str, font: FontKind) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let tf = match font {
            FontKind::Regular => &self.tf_regular,
            FontKind::SemiBold => &self.tf_semibold,
            FontKind::Bold => &self.tf_bold,
            FontKind::Title => &self.tf_title,
            FontKind::Heading => &self.tf_heading,
            FontKind::Mono => &self.tf_mono,
            FontKind::Small => &self.tf_small,
            FontKind::Badge => &self.tf_badge,
            FontKind::LyricActive => &self.tf_lyric_active,
            FontKind::LyricDim => &self.tf_lyric_dim,
            FontKind::SmallWrap => &self.tf_small_wrap,
            FontKind::PillLyric => &self.tf_pill_lyric,
        };
        let mut buf = self.utf16_buf.borrow_mut();
        buf.clear();
        buf.extend(text.encode_utf16());
        unsafe {
            if let Ok(layout) = self.dwrite.CreateTextLayout(&buf, tf, 10000.0, 200.0) {
                let mut m = std::mem::zeroed();
                if layout.GetMetrics(&mut m).is_ok() {
                    return m.widthIncludingTrailingWhitespace.max(0.0);
                }
            }
        }
        0.0
    }

    pub fn draw_icon_play(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        let ox = r * 0.14;
        self.draw_polygon_filled(
            &[
                (cx - r * 0.48 + ox, cy - r * 0.68),
                (cx - r * 0.48 + ox, cy + r * 0.68),
                (cx + r * 0.68 + ox, cy),
            ],
            color,
        );
    }

    pub fn draw_icon_pause(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        let bw = (r * 0.34).max(2.0);
        let bh = r * 1.24;
        let gap = (r * 0.24).max(1.5);
        self.fill_round_rect(
            RectF::new(cx - gap * 0.5 - bw, cy - bh * 0.5, cx - gap * 0.5, cy + bh * 0.5),
            1.0,
            color,
        );
        self.fill_round_rect(
            RectF::new(cx + gap * 0.5, cy - bh * 0.5, cx + gap * 0.5 + bw, cy + bh * 0.5),
            1.0,
            color,
        );
    }

    pub fn draw_icon_prev(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        let bar_w = (r * 0.22).max(1.8);
        self.fill_round_rect(
            RectF::new(cx - r * 0.68, cy - r * 0.56, cx - r * 0.68 + bar_w, cy + r * 0.56),
            1.0,
            color,
        );
        self.draw_polygon_filled(
            &[
                (cx + r * 0.62, cy - r * 0.56),
                (cx + r * 0.62, cy + r * 0.56),
                (cx - r * 0.36, cy),
            ],
            color,
        );
    }

    pub fn draw_icon_next(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        let bar_w = (r * 0.22).max(1.8);
        self.fill_round_rect(
            RectF::new(cx + r * 0.68 - bar_w, cy - r * 0.56, cx + r * 0.68, cy + r * 0.56),
            1.0,
            color,
        );
        self.draw_polygon_filled(
            &[
                (cx - r * 0.62, cy - r * 0.56),
                (cx - r * 0.62, cy + r * 0.56),
                (cx + r * 0.36, cy),
            ],
            color,
        );
    }

    pub fn draw_icon_volume(&self, cx: f32, cy: f32, r: f32, vol: f32, color: D2D1_COLOR_F) {
        self.draw_polygon_filled(
            &[
                (cx - r * 0.68, cy - r * 0.26),
                (cx - r * 0.32, cy - r * 0.26),
                (cx + r * 0.08, cy - r * 0.58),
                (cx + r * 0.08, cy + r * 0.58),
                (cx - r * 0.32, cy + r * 0.26),
                (cx - r * 0.68, cy + r * 0.26),
            ],
            color,
        );
        let sw = (r * 0.18).max(1.25);
        if vol <= 0.01 {
            self.draw_line((cx + r * 0.26, cy - r * 0.26), (cx + r * 0.72, cy + r * 0.26), color, sw);
            self.draw_line((cx + r * 0.72, cy - r * 0.26), (cx + r * 0.26, cy + r * 0.26), color, sw);
        } else {
            self.draw_polyline(
                &[
                    (cx + r * 0.28, cy - r * 0.28),
                    (cx + r * 0.42, cy),
                    (cx + r * 0.28, cy + r * 0.28),
                ],
                color,
                sw,
            );
            if vol >= 0.45 {
                self.draw_polyline(
                    &[
                        (cx + r * 0.50, cy - r * 0.48),
                        (cx + r * 0.70, cy),
                        (cx + r * 0.50, cy + r * 0.48),
                    ],
                    color,
                    sw,
                );
            }
        }
    }

    pub fn draw_icon_close(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        let d = r * 0.56;
        let sw = (r * 0.22).max(1.3);
        self.draw_line((cx - d, cy - d), (cx + d, cy + d), color, sw);
        self.draw_line((cx + d, cy - d), (cx - d, cy + d), color, sw);
    }

    pub fn draw_icon_refresh(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        let sw = (r * 0.20).max(1.3);
        let mut pts = Vec::with_capacity(14);
        for i in 0..=12 {
            let a = -0.35 + (i as f32 / 12.0) * std::f32::consts::PI * 1.55;
            pts.push((cx + r * 0.62 * a.cos(), cy + r * 0.62 * a.sin()));
        }
        self.draw_polyline(&pts, color, sw);
        let tip = (cx + r * 0.62 * (-0.35f32).cos(), cy + r * 0.62 * (-0.35f32).sin());
        self.draw_polygon_filled(
            &[
                (tip.0 + r * 0.16, tip.1 + r * 0.10),
                (tip.0 - r * 0.34, tip.1 + r * 0.10),
                (tip.0 + r * 0.08, tip.1 - r * 0.32),
            ],
            color,
        );
    }

    pub fn draw_icon_rotate(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        let sw = (r * 0.18).max(1.25);
        self.draw_round_rect(
            RectF::new(cx - r * 0.64, cy - r * 0.42, cx + r * 0.64, cy + r * 0.42),
            r * 0.22,
            color,
            sw,
        );
        self.draw_polyline(
            &[
                (cx - r * 0.22, cy),
                (cx + r * 0.22, cy),
            ],
            color,
            sw,
        );
    }

    pub fn draw_icon_external(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        let sw = (r * 0.20).max(1.3);
        self.draw_polyline(
            &[
                (cx - r * 0.08, cy - r * 0.56),
                (cx - r * 0.58, cy - r * 0.56),
                (cx - r * 0.58, cy + r * 0.58),
                (cx + r * 0.56, cy + r * 0.58),
                (cx + r * 0.56, cy + r * 0.08),
            ],
            color,
            sw,
        );
        self.draw_line((cx - r * 0.10, cy + r * 0.10), (cx + r * 0.58, cy - r * 0.58), color, sw);
        self.draw_polyline(
            &[
                (cx + r * 0.14, cy - r * 0.58),
                (cx + r * 0.58, cy - r * 0.58),
                (cx + r * 0.58, cy - r * 0.14),
            ],
            color,
            sw,
        );
    }

    pub fn draw_icon_shuffle(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        let sw = (r * 0.18).max(1.25);
        self.draw_polyline(
            &[
                (cx - r * 0.66, cy - r * 0.38),
                (cx - r * 0.18, cy - r * 0.38),
                (cx + r * 0.22, cy + r * 0.38),
                (cx + r * 0.66, cy + r * 0.38),
            ],
            color,
            sw,
        );
        self.draw_polyline(
            &[
                (cx - r * 0.66, cy + r * 0.38),
                (cx - r * 0.18, cy + r * 0.38),
                (cx + r * 0.22, cy - r * 0.38),
                (cx + r * 0.66, cy - r * 0.38),
            ],
            color,
            sw,
        );
        self.draw_polygon_filled(
            &[
                (cx + r * 0.44, cy - r * 0.60),
                (cx + r * 0.44, cy - r * 0.16),
                (cx + r * 0.74, cy - r * 0.38),
            ],
            color,
        );
        self.draw_polygon_filled(
            &[
                (cx + r * 0.44, cy + r * 0.16),
                (cx + r * 0.44, cy + r * 0.60),
                (cx + r * 0.74, cy + r * 0.38),
            ],
            color,
        );
    }

    pub fn draw_icon_repeat(&self, cx: f32, cy: f32, r: f32, one: bool, color: D2D1_COLOR_F) {
        let sw = (r * 0.18).max(1.25);
        self.draw_polyline(
            &[
                (cx - r * 0.64, cy + r * 0.04),
                (cx - r * 0.64, cy - r * 0.36),
                (cx + r * 0.54, cy - r * 0.36),
            ],
            color,
            sw,
        );
        self.draw_polygon_filled(
            &[
                (cx + r * 0.36, cy - r * 0.58),
                (cx + r * 0.36, cy - r * 0.14),
                (cx + r * 0.68, cy - r * 0.36),
            ],
            color,
        );
        self.draw_polyline(
            &[
                (cx + r * 0.64, cy - r * 0.04),
                (cx + r * 0.64, cy + r * 0.36),
                (cx - r * 0.54, cy + r * 0.36),
            ],
            color,
            sw,
        );
        self.draw_polygon_filled(
            &[
                (cx - r * 0.36, cy + r * 0.14),
                (cx - r * 0.36, cy + r * 0.58),
                (cx - r * 0.68, cy + r * 0.36),
            ],
            color,
        );
        if one {
            self.fill_circle(cx, cy, r * 0.18, color);
        }
    }

    pub fn draw_icon_download(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        let sw = (r * 0.20).max(1.3);
        self.draw_line((cx, cy - r * 0.62), (cx, cy + r * 0.22), color, sw);
        self.draw_polyline(
            &[
                (cx - r * 0.38, cy - r * 0.08),
                (cx, cy + r * 0.30),
                (cx + r * 0.38, cy - r * 0.08),
            ],
            color,
            sw,
        );
        self.draw_line((cx - r * 0.56, cy + r * 0.56), (cx + r * 0.56, cy + r * 0.56), color, sw);
    }

    pub fn draw_bitmap_fast(&self, bmp: &ID2D1Bitmap, rect: RectF, opacity: f32) {
        let Some(rt) = &self.target else { return };
        let op = opacity.clamp(0.0, 1.0);
        if op <= 0.005 {
            return;
        }
        unsafe {
            rt.DrawBitmap(
                bmp,
                Some(&rect.to_d2d()),
                op,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }

    pub fn draw_bitmap_cover(&self, bmp: &ID2D1Bitmap, dest: RectF, opacity: f32) {
        let Some(rt) = &self.target else { return };
        let op = opacity.clamp(0.0, 1.0);
        if op <= 0.005 || dest.width() <= 1.0 || dest.height() <= 1.0 {
            return;
        }
        unsafe {
            let sz = bmp.GetSize();
            let sw = sz.width.max(1.0);
            let sh = sz.height.max(1.0);
            let dst_aspect = dest.width() / dest.height();
            let src_aspect = sw / sh;
            let src_rect = if src_aspect > dst_aspect {
                let crop_w = sh * dst_aspect;
                let left = (sw - crop_w) * 0.5;
                D2D_RECT_F {
                    left,
                    top: 0.0,
                    right: left + crop_w,
                    bottom: sh,
                }
            } else {
                let crop_h = sw / dst_aspect;
                let top = (sh - crop_h) * 0.5;
                D2D_RECT_F {
                    left: 0.0,
                    top,
                    right: sw,
                    bottom: top + crop_h,
                }
            };
            rt.DrawBitmap(
                bmp,
                Some(&dest.to_d2d()),
                op,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                Some(&src_rect),
            );
        }
    }

    pub fn draw_bitmap_rounded(&self, bmp: &ID2D1Bitmap, rect: RectF, r: f32, opacity: f32) {
        if !self.draw_bitmap_clipped_round(bmp, rect, rect, r, opacity) {
            let Some(rt) = &self.target else { return };
            let op = opacity.clamp(0.0, 1.0);
            if op <= 0.005 {
                return;
            }
            unsafe {
                rt.DrawBitmap(
                    bmp,
                    Some(&rect.to_d2d()),
                    op,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
        }
    }

    pub fn draw_bitmap_cover_round(&self, bmp: &ID2D1Bitmap, clip_rect: RectF, r: f32, opacity: f32) {
        let cw = clip_rect.width();
        let ch = clip_rect.height();
        if cw <= 1.0 || ch <= 1.0 {
            return;
        }
        let sz = unsafe { bmp.GetSize() };
        let sw = sz.width.max(1.0);
        let sh = sz.height.max(1.0);
        let scale = (cw / sw).max(ch / sh);
        let dw = sw * scale;
        let dh = sh * scale;
        let cx = (clip_rect.left + clip_rect.right) * 0.5;
        let cy = (clip_rect.top + clip_rect.bottom) * 0.5;
        let img_rect = RectF::new(cx - dw * 0.5, cy - dh * 0.5, cx + dw * 0.5, cy + dh * 0.5);
        let _ = self.draw_bitmap_clipped_round(bmp, img_rect, clip_rect, r, opacity);
    }

    pub fn draw_bitmap_clipped_round(
        &self,
        bmp: &ID2D1Bitmap,
        img_rect: RectF,
        clip_rect: RectF,
        r: f32,
        opacity: f32,
    ) -> bool {
        let Some(rt) = &self.target else { return false };
        let op = opacity.clamp(0.0, 1.0);
        if op <= 0.005 {
            return true;
        }
        unsafe {
            let sz = bmp.GetSize();
            let transform = windows::Foundation::Numerics::Matrix3x2 {
                M11: img_rect.width() / sz.width.max(1.0),
                M12: 0.0,
                M21: 0.0,
                M22: img_rect.height() / sz.height.max(1.0),
                M31: img_rect.left,
                M32: img_rect.top,
            };
            let key = bmp.as_raw() as usize;
            let bb = {
                let mut cache = self.bitmap_brush_cache.borrow_mut();
                if let Some((_, existing)) = cache.iter().find(|(k, _)| *k == key) {
                    existing.SetOpacity(op);
                    existing.SetTransform(&transform);
                    Some(existing.clone())
                } else {
                    let props = windows::Win32::Graphics::Direct2D::D2D1_BITMAP_BRUSH_PROPERTIES {
                        extendModeX: D2D1_EXTEND_MODE_CLAMP,
                        extendModeY: D2D1_EXTEND_MODE_CLAMP,
                        interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    };
                    let brush_props = windows::Win32::Graphics::Direct2D::D2D1_BRUSH_PROPERTIES {
                        opacity: op,
                        transform,
                    };
                    if let Ok(created) = rt.CreateBitmapBrush(bmp, Some(&props), Some(&brush_props)) {
                        if cache.len() >= 24 {
                            cache.remove(0);
                        }
                        cache.push((key, created.clone()));
                        Some(created)
                    } else {
                        None
                    }
                }
            };
            if let Some(bb) = bb {
                let rr = D2D1_ROUNDED_RECT {
                    rect: clip_rect.to_d2d(),
                    radiusX: r,
                    radiusY: r,
                };
                rt.FillRoundedRectangle(&rr, &bb);
                return true;
            }
            false
        }
    }

    pub fn draw_polygon_filled(&self, pts: &[(f32, f32)], color: D2D1_COLOR_F) {
        if pts.len() < 3 {
            return;
        }
        let (Some(rt), Some(b)) = (&self.target, self.brush(color)) else {
            return;
        };
        unsafe {
            let Ok(geom) = self.factory.CreatePathGeometry() else { return };
            let Ok(sink) = geom.Open() else { return };
            sink.BeginFigure(D2D_POINT_2F { x: pts[0].0, y: pts[0].1 }, D2D1_FIGURE_BEGIN_FILLED);
            for p in &pts[1..] {
                sink.AddLine(D2D_POINT_2F { x: p.0, y: p.1 });
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            rt.FillGeometry(&geom, b, None);
        }
    }

    pub fn draw_polyline(&self, pts: &[(f32, f32)], color: D2D1_COLOR_F, width: f32) {
        if pts.len() < 2 {
            return;
        }
        let (Some(rt), Some(b)) = (&self.target, self.brush(color)) else {
            return;
        };
        unsafe {
            let Ok(geom) = self.factory.CreatePathGeometry() else { return };
            let Ok(sink) = geom.Open() else { return };
            sink.BeginFigure(D2D_POINT_2F { x: pts[0].0, y: pts[0].1 }, D2D1_FIGURE_BEGIN_HOLLOW);
            for p in &pts[1..] {
                sink.AddLine(D2D_POINT_2F { x: p.0, y: p.1 });
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            rt.DrawGeometry(&geom, b, width, self.round_stroke.as_ref());
        }
    }

    pub fn draw_text(&self, text: &str, rect: RectF, font: FontKind, color: D2D1_COLOR_F, align: HAlign) {
        let (Some(rt), Some(b)) = (&self.target, self.brush(color)) else {
            return;
        };
        let tf = match (font, align) {
            (FontKind::Regular, HAlign::Left) => &self.tf_regular,
            (FontKind::Regular, HAlign::Center) => &self.tf_regular_center,
            (FontKind::Regular, HAlign::Right) => &self.tf_regular_right,
            (FontKind::SemiBold, HAlign::Center) => &self.tf_semibold_center,
            (FontKind::SemiBold, HAlign::Right) => &self.tf_semibold_right,
            (FontKind::SemiBold, _) => &self.tf_semibold,
            (FontKind::Bold, HAlign::Center) => &self.tf_bold_center,
            (FontKind::Bold, HAlign::Right) => &self.tf_bold_right,
            (FontKind::Bold, _) => &self.tf_bold,
            (FontKind::Title, HAlign::Center) => &self.tf_title_center,
            (FontKind::Title, _) => &self.tf_title,
            (FontKind::Heading, HAlign::Center) => &self.tf_heading_center,
            (FontKind::Heading, _) => &self.tf_heading,
            (FontKind::Mono, HAlign::Left) => &self.tf_mono,
            (FontKind::Mono, HAlign::Center) => &self.tf_mono_center,
            (FontKind::Mono, HAlign::Right) => &self.tf_mono_right,
            (FontKind::Small, HAlign::Left) => &self.tf_small,
            (FontKind::Small, HAlign::Center) => &self.tf_small_center,
            (FontKind::Small, HAlign::Right) => &self.tf_small_right,
            (FontKind::Badge, HAlign::Center) => &self.tf_badge_center,
            (FontKind::Badge, HAlign::Right) => &self.tf_badge_right,
            (FontKind::Badge, _) => &self.tf_badge,
            (FontKind::LyricActive, _) => &self.tf_lyric_active,
            (FontKind::LyricDim, _) => &self.tf_lyric_dim,
            (FontKind::SmallWrap, HAlign::Center) => &self.tf_small_wrap_center,
            (FontKind::SmallWrap, _) => &self.tf_small_wrap,
            (FontKind::PillLyric, _) => &self.tf_pill_lyric,
        };
        let mut buf = self.utf16_buf.borrow_mut();
        buf.clear();
        buf.extend(text.encode_utf16());
        unsafe {
            rt.DrawText(
                &buf,
                tf,
                &rect.to_d2d(),
                b,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    fn dyn_text_format(&self, size: f32, bold: bool, wrap: bool, align: HAlign) -> Option<IDWriteTextFormat> {
        let half_pt = (size.clamp(9.0, 60.0) * 2.0).round() as u16;
        let al_code: u8 = match align {
            HAlign::Left => 0,
            HAlign::Center => 1,
            HAlign::Right => 2,
        };
        let mut cache = self.dyn_tf_cache.borrow_mut();
        if let Some((_, _, _, _, fmt)) = cache
            .iter()
            .find(|(hp, b, w, a, _)| *hp == half_pt && *b == bold && *w == wrap && *a == al_code)
        {
            return Some(fmt.clone());
        }
        let weight = if bold {
            DWRITE_FONT_WEIGHT_BOLD
        } else {
            DWRITE_FONT_WEIGHT_REGULAR
        };
        let halign = match align {
            HAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            HAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            HAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        };
        let fmt = unsafe {
            make_format_opts(
                &self.dwrite,
                w!("Segoe UI"),
                w!("ru-RU"),
                weight,
                half_pt as f32 * 0.5,
                halign,
                wrap,
            )
            .ok()?
        };
        if cache.len() >= 32 {
            cache.remove(0);
        }
        cache.push((half_pt, bold, wrap, al_code, fmt.clone()));
        Some(fmt)
    }

    pub fn draw_text_fitted(
        &self,
        text: &str,
        rect: RectF,
        min_size: f32,
        max_size: f32,
        bold: bool,
        color: D2D1_COLOR_F,
        align: HAlign,
    ) {
        if text.is_empty() || rect.width() < 12.0 || rect.height() < 10.0 {
            return;
        }
        let (Some(rt), Some(b)) = (&self.target, self.brush(color)) else {
            return;
        };
        let min_sz = if min_size.is_finite() { min_size.clamp(6.0, 60.0) } else { 10.0 };
        let max_sz = if max_size.is_finite() { max_size.max(min_sz).min(60.0) } else { min_sz };
        let box_w = rect.width().max(16.0);
        let box_h = rect.height().max(12.0);
        let mut h_val: u64 = 0xcbf2_9ce4_8422_2325;
        for &b_u8 in text.as_bytes() {
            h_val ^= b_u8 as u64;
            h_val = h_val.wrapping_mul(0x0100_0000_01b3);
        }
        let cache_key = (
            h_val,
            box_w.round() as u16,
            box_h.round() as u16,
            (min_sz * 2.0).round() as u16,
            (max_sz * 2.0).round() as u16,
            bold,
        );
        let cached = self
            .fitted_cache
            .borrow()
            .iter()
            .find(|e| (e.0, e.1, e.2, e.3, e.4, e.5) == cache_key)
            .map(|e| (e.6, e.7));

        let mut buf = self.utf16_buf.borrow_mut();
        buf.clear();
        buf.extend(text.encode_utf16());

        let (sz, use_wrap) = if let Some(hit) = cached {
            hit
        } else {
            let mut sz = (rect.height() * 0.42).clamp(min_sz, max_sz);
            let mut use_wrap = false;
            if let Some(tf_probe) = self.dyn_text_format(sz, bold, false, align) {
                unsafe {
                    if let Ok(layout) = self.dwrite.CreateTextLayout(&buf, &tf_probe, 10000.0, box_h) {
                        let mut m = std::mem::zeroed();
                        if layout.GetMetrics(&mut m).is_ok() && m.width > box_w && m.width > 1.0 {
                            let scaled = sz * (box_w / m.width) * 0.96;
                            if scaled < (min_sz + 1.5) && box_h >= 34.0 && text.contains(' ') {
                                use_wrap = true;
                                let wrap_hi = (max_sz * 0.78).max(min_sz);
                                let mut wrap_sz = (box_h * 0.34).clamp(min_sz, wrap_hi);
                                if let Some(tf_w) = self.dyn_text_format(wrap_sz, bold, true, align) {
                                    if let Ok(wl) = self.dwrite.CreateTextLayout(&buf, &tf_w, box_w, box_h * 2.0) {
                                        let mut wm = std::mem::zeroed();
                                        if wl.GetMetrics(&mut wm).is_ok() && wm.height > box_h && wm.height > 1.0 {
                                            let w_lo = (min_sz * 0.85).min(wrap_sz);
                                            wrap_sz = (wrap_sz * (box_h / wm.height) * 0.94).clamp(w_lo, wrap_sz);
                                        }
                                    }
                                }
                                sz = wrap_sz;
                            } else {
                                sz = scaled.clamp(min_sz, sz.max(min_sz));
                            }
                        }
                    }
                }
            }
            let mut cache = self.fitted_cache.borrow_mut();
            if cache.len() >= 32 {
                cache.remove(0);
            }
            cache.push((cache_key.0, cache_key.1, cache_key.2, cache_key.3, cache_key.4, cache_key.5, sz, use_wrap));
            (sz, use_wrap)
        };

        if let Some(tf) = self.dyn_text_format(sz, bold, use_wrap, align) {
            unsafe {
                rt.DrawText(
                    &buf,
                    &tf,
                    &rect.to_d2d(),
                    b,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }
    }

    pub fn draw_text_sized(
        &self,
        text: &str,
        rect: RectF,
        size: f32,
        bold: bool,
        wrap: bool,
        color: D2D1_COLOR_F,
        align: HAlign,
    ) {
        if text.is_empty() || rect.width() < 8.0 || rect.height() < 8.0 {
            return;
        }
        let (Some(rt), Some(b)) = (&self.target, self.brush(color)) else {
            return;
        };
        let Some(tf) = self.dyn_text_format(size, bold, wrap, align) else {
            return;
        };
        let mut buf = self.utf16_buf.borrow_mut();
        buf.clear();
        buf.extend(text.encode_utf16());
        unsafe {
            rt.DrawText(
                &buf,
                &tf,
                &rect.to_d2d(),
                b,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}
