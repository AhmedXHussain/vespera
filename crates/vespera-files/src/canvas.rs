//! Direct2D + DirectWrite hardware-accelerated canvas for Vespera Files.

use crate::state::{PreviewBitmap, VOID};
use smooth_core::{rect, Rect};
use std::collections::HashMap;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
    D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1DCRenderTarget, ID2D1Factory, ID2D1HwndRenderTarget,
    ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::HDC;
use windows_numerics::{Matrix3x2, Vector2};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveKind {
    None,
    Hwnd,
    Dc,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

pub struct Canvas {
    factory: Option<ID2D1Factory>,
    text: Option<IDWriteFactory>,
    hwnd_target: Option<ID2D1HwndRenderTarget>,
    hwnd_size: (u32, u32),
    dc_target: Option<ID2D1DCRenderTarget>,
    active_rt: Option<ID2D1RenderTarget>,
    active_kind: ActiveKind,
    brush: Option<ID2D1SolidColorBrush>,
    formats: HashMap<(i32, bool, bool), IDWriteTextFormat>,
    images: HashMap<u64, ID2D1Bitmap>,
    scale: f32,
}

impl Default for Canvas {
    fn default() -> Self {
        Self::new()
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn rgba(rgb: u32, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 0xFF) as f32 / 255.0,
        g: ((rgb >> 8) & 0xFF) as f32 / 255.0,
        b: (rgb & 0xFF) as f32 / 255.0,
        a: alpha.clamp(0.0, 1.0),
    }
}

impl Canvas {
    pub fn new() -> Self {
        Self {
            factory: None,
            text: None,
            hwnd_target: None,
            hwnd_size: (0, 0),
            dc_target: None,
            active_rt: None,
            active_kind: ActiveKind::None,
            brush: None,
            formats: HashMap::new(),
            images: HashMap::new(),
            scale: 1.0,
        }
    }

    fn ensure_factories(&mut self) -> bool {
        if self.factory.is_none() {
            match unsafe {
                D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
            } {
                Ok(factory) => self.factory = Some(factory),
                Err(_) => return false,
            }
        }
        if self.text.is_none() {
            match unsafe { DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) } {
                Ok(factory) => self.text = Some(factory),
                Err(_) => return false,
            }
        }
        true
    }

    fn clear_device_caches(&mut self) {
        self.images.clear();
        self.brush = None;
    }

    fn ensure_brush(&mut self) -> bool {
        if self.brush.is_some() {
            return true;
        }
        let Some(rt) = &self.active_rt else {
            return false;
        };
        match unsafe {
            rt.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 1.0,
                },
                None,
            )
        } {
            Ok(brush) => {
                self.brush = Some(brush);
                true
            }
            Err(_) => false,
        }
    }

    pub fn begin_window(&mut self, hwnd: HWND, bounds: RECT, dpi: u32) -> bool {
        if hwnd.0.is_null() || bounds.right <= bounds.left || bounds.bottom <= bounds.top {
            return false;
        }
        if !self.ensure_factories() {
            return false;
        }
        let w = (bounds.right - bounds.left) as u32;
        let h = (bounds.bottom - bounds.top) as u32;
        if self.active_kind != ActiveKind::Hwnd {
            self.clear_device_caches();
            self.active_rt = None;
            self.active_kind = ActiveKind::None;
        }
        if self.hwnd_target.is_none() {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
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
                    width: w,
                    height: h,
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let Some(factory) = &self.factory else {
                return false;
            };
            match unsafe { factory.CreateHwndRenderTarget(&props, &hwnd_props) } {
                Ok(rt) => {
                    unsafe {
                        rt.SetDpi(96.0, 96.0);
                    }
                    self.clear_device_caches();
                    self.hwnd_size = (w, h);
                    self.active_rt = rt.cast::<ID2D1RenderTarget>().ok();
                    self.hwnd_target = Some(rt);
                    self.active_kind = ActiveKind::Hwnd;
                }
                Err(_) => return false,
            }
        } else {
            if self.hwnd_size != (w, h) {
                if let Some(rt) = &self.hwnd_target {
                    let size = D2D_SIZE_U {
                        width: w,
                        height: h,
                    };
                    if unsafe { rt.Resize(&size) }.is_err() {
                        self.clear_device_caches();
                        self.hwnd_target = None;
                        self.active_rt = None;
                        self.active_kind = ActiveKind::None;
                        return false;
                    }
                    self.hwnd_size = (w, h);
                }
            }
            if self.active_rt.is_none() {
                self.active_rt = self
                    .hwnd_target
                    .as_ref()
                    .and_then(|rt| rt.cast::<ID2D1RenderTarget>().ok());
            }
            self.active_kind = ActiveKind::Hwnd;
        }
        if !self.ensure_brush() {
            self.clear_device_caches();
            self.hwnd_target = None;
            self.active_rt = None;
            self.active_kind = ActiveKind::None;
            return false;
        }
        let Some(target) = &self.active_rt else {
            return false;
        };
        self.scale = dpi.max(96) as f32 / 96.0;
        let transform = Matrix3x2 {
            M11: self.scale,
            M22: self.scale,
            ..Default::default()
        };
        unsafe {
            target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            target.SetTransform(&transform);
            target.BeginDraw();
            target.Clear(Some(&rgba(VOID, 1.0)));
        }
        true
    }

    pub fn begin(&mut self, dc: HDC, bounds: RECT, dpi: u32) -> bool {
        if dc.0.is_null() || bounds.right <= bounds.left || bounds.bottom <= bounds.top {
            return false;
        }
        if !self.ensure_factories() {
            return false;
        }
        if self.active_kind != ActiveKind::Dc {
            self.clear_device_caches();
            self.active_rt = None;
            self.active_kind = ActiveKind::None;
        }
        if self.dc_target.is_none() {
            let properties = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let Some(factory) = &self.factory else {
                return false;
            };
            match unsafe { factory.CreateDCRenderTarget(&properties) } {
                Ok(target) => {
                    self.clear_device_caches();
                    self.active_rt = target.cast::<ID2D1RenderTarget>().ok();
                    self.dc_target = Some(target);
                    self.active_kind = ActiveKind::Dc;
                }
                Err(_) => return false,
            }
        } else if self.active_rt.is_none() {
            self.active_rt = self
                .dc_target
                .as_ref()
                .and_then(|rt| rt.cast::<ID2D1RenderTarget>().ok());
            self.active_kind = ActiveKind::Dc;
        }
        let Some(dc_rt) = &self.dc_target else {
            return false;
        };
        if unsafe { dc_rt.BindDC(dc, &bounds) }.is_err() {
            return false;
        }
        if !self.ensure_brush() {
            self.clear_device_caches();
            self.dc_target = None;
            self.active_rt = None;
            self.active_kind = ActiveKind::None;
            return false;
        }
        let Some(target) = &self.active_rt else {
            return false;
        };
        self.scale = dpi.max(96) as f32 / 96.0;
        let transform = Matrix3x2 {
            M11: self.scale,
            M22: self.scale,
            ..Default::default()
        };
        unsafe {
            target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            target.SetTransform(&transform);
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
            target.BeginDraw();
            target.Clear(Some(&rgba(VOID, 1.0)));
        }
        true
    }

    pub fn end(&mut self) -> bool {
        let Some(target) = &self.active_rt else {
            return true;
        };
        if unsafe { target.EndDraw(None, None) }.is_err() {
            self.clear_device_caches();
            self.hwnd_target = None;
            self.dc_target = None;
            self.active_rt = None;
            self.active_kind = ActiveKind::None;
            return false;
        }
        true
    }

    fn set_rgba(&self, rgb: u32, alpha: f32) {
        if let Some(brush) = &self.brush {
            unsafe { brush.SetColor(&rgba(rgb, alpha)) };
        }
    }

    pub fn fill(&mut self, rect: Rect, rgb: u32, radius: f32) {
        self.fill_rgba(rect, rgb, 1.0, radius);
    }

    pub fn fill_rgba(&mut self, rect: Rect, rgb: u32, alpha: f32, radius: f32) {
        if alpha <= 0.001 || rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let Some(target) = &self.active_rt else {
            return;
        };
        let Some(brush) = &self.brush else {
            return;
        };
        self.set_rgba(rgb, alpha);
        let rounded = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rect.x,
                top: rect.y,
                right: rect.right(),
                bottom: rect.bottom(),
            },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            target.FillRoundedRectangle(&rounded, brush);
        }
    }

    pub fn border(&mut self, rect: Rect, rgb: u32, width: f32, radius: f32) {
        self.border_rgba(rect, rgb, 1.0, width, radius);
    }

    pub fn border_rgba(&mut self, rect: Rect, rgb: u32, alpha: f32, width: f32, radius: f32) {
        if alpha <= 0.001 || rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let Some(target) = &self.active_rt else {
            return;
        };
        let Some(brush) = &self.brush else {
            return;
        };
        self.set_rgba(rgb, alpha);
        let rounded = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rect.x + 0.5,
                top: rect.y + 0.5,
                right: rect.right() - 0.5,
                bottom: rect.bottom() - 0.5,
            },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            target.DrawRoundedRectangle(
                &rounded,
                brush,
                width,
                None::<&windows::Win32::Graphics::Direct2D::ID2D1StrokeStyle>,
            );
        }
    }

    pub fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, rgb: u32, width: f32) {
        self.line_rgba(x1, y1, x2, y2, rgb, 1.0, width);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn line_rgba(
        &mut self,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        rgb: u32,
        alpha: f32,
        width: f32,
    ) {
        if alpha <= 0.001 {
            return;
        }
        let Some(target) = &self.active_rt else {
            return;
        };
        let Some(brush) = &self.brush else {
            return;
        };
        self.set_rgba(rgb, alpha);
        unsafe {
            target.DrawLine(
                Vector2 { X: x1, Y: y1 },
                Vector2 { X: x2, Y: y2 },
                brush,
                width,
                None::<&windows::Win32::Graphics::Direct2D::ID2D1StrokeStyle>,
            );
        }
    }

    pub fn dot(&mut self, x: f32, y: f32, radius: f32, rgb: u32) {
        if radius <= 0.0 {
            return;
        }
        let Some(target) = &self.active_rt else {
            return;
        };
        let Some(brush) = &self.brush else {
            return;
        };
        self.set_rgba(rgb, 1.0);
        let ellipse = D2D1_ELLIPSE {
            point: Vector2 { X: x, Y: y },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { target.FillEllipse(&ellipse, brush) };
    }

    fn ensure_format(&mut self, size: f32, bold: bool, single_line: bool) -> Option<IDWriteTextFormat> {
        let key = ((size * 10.0) as i32, bold, single_line);
        if let Some(fmt) = self.formats.get(&key) {
            return Some(fmt.clone());
        }
        let text = self.text.as_ref()?;
        let mut created: Option<IDWriteTextFormat> = None;
        for family in [
            if size >= 19.0 {
                "Segoe UI Variable Display"
            } else {
                "Segoe UI Variable Text"
            },
            "Segoe UI",
        ] {
            let wide = to_wide(family);
            let locale = to_wide("en-us");
            if let Ok(fmt) = unsafe {
                text.CreateTextFormat(
                    PCWSTR(wide.as_ptr()),
                    None,
                    if bold {
                        DWRITE_FONT_WEIGHT_SEMI_BOLD
                    } else {
                        DWRITE_FONT_WEIGHT_NORMAL
                    },
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    PCWSTR(locale.as_ptr()),
                )
            } {
                created = Some(fmt);
                break;
            }
        }
        let fmt = created?;
        unsafe {
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = fmt.SetWordWrapping(if single_line {
                DWRITE_WORD_WRAPPING_NO_WRAP
            } else {
                DWRITE_WORD_WRAPPING_WRAP
            });
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            if let Ok(sign) = text.CreateEllipsisTrimmingSign(&fmt) {
                let _ = fmt.SetTrimming(&trimming, &sign);
            }
        }
        self.formats.insert(key, fmt.clone());
        Some(fmt)
    }

    pub fn measure_text(&mut self, value: &str, size: f32, bold: bool) -> f32 {
        if value.is_empty() || !self.ensure_factories() {
            return 0.0;
        }
        let Some(fmt) = self.ensure_format(size, bold, true) else {
            return value.chars().count() as f32 * size * 0.55;
        };
        let Some(text) = &self.text else {
            return 0.0;
        };
        let wide: Vec<u16> = value.encode_utf16().collect();
        let Ok(layout) = (unsafe { text.CreateTextLayout(&wide, &fmt, 1e5, 1e5) }) else {
            return value.chars().count() as f32 * size * 0.55;
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        if unsafe { layout.GetMetrics(&mut metrics) }.is_ok() {
            metrics.widthIncludingTrailingWhitespace
        } else {
            value.chars().count() as f32 * size * 0.55
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text_aligned(
        &mut self,
        value: &str,
        rect: Rect,
        size: f32,
        rgb: u32,
        alpha: f32,
        bold: bool,
        align: TextAlign,
    ) {
        if value.is_empty() || alpha <= 0.001 || rect.w <= 1.0 || rect.h <= 1.0 {
            return;
        }
        let single_line = rect.h < size * 1.85 && !value.contains('\n') && !value.contains('\r');
        let Some(format) = self.ensure_format(size, bold, single_line) else {
            return;
        };
        let Some(target) = &self.active_rt else {
            return;
        };
        unsafe {
            let _ = format.SetTextAlignment(match align {
                TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                TextAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
        }
        self.set_rgba(rgb, alpha);
        let Some(brush) = &self.brush else {
            return;
        };
        let wide: Vec<u16> = value.encode_utf16().collect();
        let layout = D2D_RECT_F {
            left: rect.x,
            top: rect.y,
            right: rect.right(),
            bottom: rect.bottom(),
        };
        unsafe {
            target.DrawText(
                &wide,
                &format,
                &layout,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    pub fn label(&mut self, value: &str, rect: Rect, size: f32, rgb: u32, bold: bool, center: bool) {
        self.text_aligned(
            value,
            rect,
            size,
            rgb,
            1.0,
            bold,
            if center {
                TextAlign::Center
            } else {
                TextAlign::Left
            },
        );
    }

    pub fn label_right(&mut self, value: &str, rect: Rect, size: f32, rgb: u32, bold: bool) {
        self.text_aligned(value, rect, size, rgb, 1.0, bold, TextAlign::Right);
    }

    pub fn clip(&mut self, rect: Rect) {
        let Some(target) = &self.active_rt else {
            return;
        };
        let clip = D2D_RECT_F {
            left: rect.x,
            top: rect.y,
            right: rect.right(),
            bottom: rect.bottom(),
        };
        unsafe {
            target.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
    }

    pub fn unclip(&mut self) {
        if let Some(target) = &self.active_rt {
            unsafe {
                target.PopAxisAlignedClip();
            }
        }
    }

    pub fn bitmap(&mut self, still: &PreviewBitmap, destination: Rect) {
        self.bitmap_alpha(still, destination, 1.0);
    }

    pub fn bitmap_alpha(&mut self, still: &PreviewBitmap, destination: Rect, alpha: f32) {
        if still.width == 0 || still.height == 0 || destination.w <= 1.0 || destination.h <= 1.0 || alpha <= 0.001 {
            return;
        }
        let Some(target) = self.active_rt.clone() else {
            return;
        };
        if let std::collections::hash_map::Entry::Vacant(e) = self.images.entry(still.id) {
            let properties = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: if still.premultiplied {
                        D2D1_ALPHA_MODE_PREMULTIPLIED
                    } else {
                        D2D1_ALPHA_MODE_IGNORE
                    },
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let size = D2D_SIZE_U {
                width: still.width,
                height: still.height,
            };
            match unsafe {
                target.CreateBitmap(
                    size,
                    Some(still.pixels.as_ptr() as *const core::ffi::c_void),
                    still.width * 4,
                    &properties,
                )
            } {
                Ok(bmp) => {
                    e.insert(bmp);
                }
                Err(_) => return,
            }
        }
        if self.images.len() > 512 {
            let cur_id = still.id;
            self.images.retain(|&id, _| id == cur_id);
        }
        let Some(bitmap) = self.images.get(&still.id).cloned() else {
            return;
        };
        let sw = still.width as f32;
        let sh = still.height as f32;
        let ratio = (destination.w / sw).min(destination.h / sh);
        let dw = sw * ratio;
        let dh = sh * ratio;
        let draw = rect(
            destination.x + (destination.w - dw) * 0.5,
            destination.y + (destination.h - dh) * 0.5,
            dw,
            dh,
        );
        let dest_rect = D2D_RECT_F {
            left: draw.x,
            top: draw.y,
            right: draw.right(),
            bottom: draw.bottom(),
        };
        let src_rect = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: sw,
            bottom: sh,
        };
        self.clip(destination);
        unsafe {
            target.DrawBitmap(
                &bitmap,
                Some(&dest_rect),
                alpha.clamp(0.0, 1.0),
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                Some(&src_rect),
            );
        }
        self.unclip();
    }

    pub fn release_render_target(&mut self) {
        self.clear_device_caches();
        self.hwnd_target = None;
        self.dc_target = None;
        self.active_rt = None;
        self.active_kind = ActiveKind::None;
        self.hwnd_size = (0, 0);
    }

    pub fn release_all(&mut self) {
        self.release_render_target();
        self.formats.clear();
        self.text = None;
        self.factory = None;
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        self.release_all();
    }
}
