//! Zero-GPU, click-through app-opening choreographies.
//!
//! Renders strictly via software Direct2D (`D2D1_RENDER_TARGET_TYPE_SOFTWARE`) into
//! a transient 32bpp DIB pushed with `UpdateLayeredWindow`. Uses ZERO GPU 3D, ZERO
//! VRAM, 0 KB DIB RAM when idle, and ZERO timers/CPU ticks when no window is opening.

use crate::strings::to_wide;
use litewall_core::settings::is_valid_app_open_style;
use std::ffi::c_void;
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_LINE_JOIN_ROUND, D2D1_STROKE_STYLE_PROPERTIES,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetMonitorInfoW,
    MonitorFromPoint, MonitorFromWindow, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetAncestor, GetClassNameW,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, RegisterClassExW, SetWindowPos, ShowWindow, UpdateLayeredWindow, GA_ROOT,
    GWL_EXSTYLE, HWND_TOPMOST, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, ULW_ALPHA,
    WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows_numerics::Vector2;

const FRAME_INTERVAL_MS: u64 = 16;
const MIN_WIN_W: i32 = 280;
const MIN_WIN_H: i32 = 180;
const SEEN_CAP: usize = 256;

#[derive(Clone, Copy, Debug)]
struct EntrancePalette {
    dark: u32,
    rim: u32,
    accent: u32,
}

fn resolve_entrance_palette(wallpaper_rgb: u32, accent_override: u32, _is_light: bool) -> EntrancePalette {
    let tint_src = if (accent_override & 0x00FF_FFFF) != 0 {
        accent_override & 0x00FF_FFFF
    } else {
        wallpaper_rgb & 0x00FF_FFFF
    };
    let (_top, bot, rim) = crate::widget_render::adaptive_dark_glass_colors(tint_src);
    let accent = if (accent_override & 0x00FF_FFFF) != 0 {
        crate::radial::clamp_readable_accent(accent_override)
    } else if (wallpaper_rgb & 0x00FF_FFFF) != 0 {
        crate::widget_render::adaptive_accent(wallpaper_rgb)
    } else {
        0xE6C37A
    };
    EntrancePalette { dark: bot, rim, accent }
}

fn style_duration_ms(style: &str) -> u64 {
    match style {
        "venetian_louvers" | "chrono_sweep" | "monolith_curtain" => 520,
        "diagonal_katana" | "telemetry_scan" => 500,
        _ => 480,
    }
}

struct TransientDib {
    dc: HDC,
    bitmap: HBITMAP,
    old_obj: HGDIOBJ,
    #[cfg_attr(not(test), allow(dead_code))]
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl TransientDib {
    fn new(width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let dc = unsafe { CreateCompatibleDC(None) };
        if dc.0.is_null() {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(bitmap) = (unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) })
        else {
            unsafe {
                let _ = DeleteDC(dc);
            }
            return None;
        };
        if bits.is_null() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                let _ = DeleteDC(dc);
            }
            return None;
        }
        let old_obj = unsafe { SelectObject(dc, HGDIOBJ(bitmap.0)) };
        Some(Self {
            dc,
            bitmap,
            old_obj,
            bits: bits as *mut u8,
            width,
            height,
        })
    }

    fn bounds_rect(&self) -> RECT {
        RECT {
            left: 0,
            top: 0,
            right: self.width,
            bottom: self.height,
        }
    }

    #[cfg(test)]
    fn copy_bgra(&self) -> Vec<u8> {
        let len = (self.width as usize) * (self.height as usize) * 4;
        unsafe { std::slice::from_raw_parts(self.bits, len) }.to_vec()
    }
}

impl Drop for TransientDib {
    fn drop(&mut self) {
        unsafe {
            if !self.dc.0.is_null() {
                if !self.old_obj.0.is_null() {
                    let _ = SelectObject(self.dc, self.old_obj);
                }
                if !self.bitmap.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
                }
                let _ = DeleteDC(self.dc);
            }
        }
    }
}

fn reverse_frame_params(t: f32) -> (f32, u8) {
    let t = t.clamp(0.0, 1.0);
    if t < 0.65 {
        let frame_t = (1.0 - (t / 0.65) * 0.85).clamp(0.15, 0.99);
        (frame_t, 255)
    } else {
        let fade = (1.0 - (t - 0.65) / 0.35).clamp(0.0, 1.0);
        (0.15, (fade * 255.0).round() as u8)
    }
}

struct ActiveEntrance {
    rect: RECT,
    style: String,
    started_at: Instant,
    last_draw: Instant,
    duration_ms: u64,
    reverse: bool,
}

pub struct AppEntranceOverlay {
    hwnd: HWND,
    style: String,
    wallpaper_tint_rgb: u32,
    wallpaper_is_light: bool,
    accent_override_rgb: u32,
    tracked: std::collections::HashMap<isize, RECT>,
    active: Option<ActiveEntrance>,
    dib: Option<TransientDib>,
    factory: Option<ID2D1Factory>,
    dwrite: Option<IDWriteFactory>,
    target: Option<ID2D1DCRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    stroke: Option<ID2D1StrokeStyle>,
    mono_font: Option<IDWriteTextFormat>,
    target_gen: u64,
}

impl Default for AppEntranceOverlay {
    fn default() -> Self {
        Self::new("camera_shutter")
    }
}

impl AppEntranceOverlay {
    pub fn new(style: &str) -> Self {
        let normalized = if is_valid_app_open_style(style) {
            style.to_string()
        } else {
            "camera_shutter".into()
        };
        Self {
            hwnd: HWND::default(),
            style: normalized,
            wallpaper_tint_rgb: 0,
            wallpaper_is_light: false,
            accent_override_rgb: 0,
            tracked: std::collections::HashMap::with_capacity(64),
            active: None,
            dib: None,
            factory: None,
            dwrite: None,
            target: None,
            brush: None,
            stroke: None,
            mono_font: None,
            target_gen: 0,
        }
    }

    pub fn style(&self) -> &str {
        &self.style
    }

    pub fn set_style(&mut self, style: &str) {
        if is_valid_app_open_style(style) {
            self.style = style.to_string();
            if self.style == "off" {
                self.finish_active();
            }
        }
    }

    pub fn set_adaptive_tint(&mut self, rgb: u32, is_light: bool) {
        self.wallpaper_tint_rgb = rgb & 0x00FF_FFFF;
        self.wallpaper_is_light = is_light;
    }

    pub fn set_accent_override(&mut self, rgb: u32) {
        self.accent_override_rgb = rgb & 0x00FF_FFFF;
    }

    pub fn is_animating(&self) -> bool {
        self.active.is_some()
    }

    pub fn next_frame_deadline(&self) -> Option<Instant> {
        let act = self.active.as_ref()?;
        Some(act.last_draw + Duration::from_millis(FRAME_INTERVAL_MS))
    }

    pub fn on_window_closed_or_hidden(&mut self, hwnd: HWND, exclusive_fs: bool) {
        if hwnd.0.is_null() {
            return;
        }
        let key = hwnd.0 as isize;
        let Some(rect) = self.tracked.remove(&key) else {
            return;
        };
        if self.style != "off" && !exclusive_fs {
            self.start_on_rect(rect, true);
        }
    }

    pub fn on_window_moved(&mut self, hwnd: HWND, own_pid: u32) {
        if hwnd.0.is_null() {
            return;
        }
        let key = hwnd.0 as isize;
        if let std::collections::hash_map::Entry::Occupied(mut slot) = self.tracked.entry(key) {
            if let Some(rect) = validate_app_window_rect(hwnd, own_pid) {
                slot.insert(rect);
            }
        }
    }

    pub fn on_window_opened(&mut self, hwnd: HWND, own_pid: u32, exclusive_fs: bool) {
        if self.style == "off" || exclusive_fs || hwnd.0.is_null() {
            return;
        }
        self.tracked
            .retain(|&h, _| unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() });
        let Some(rect) = validate_app_window_rect(hwnd, own_pid) else {
            return;
        };
        let key = hwnd.0 as isize;
        if let std::collections::hash_map::Entry::Occupied(mut slot) = self.tracked.entry(key) {
            slot.insert(rect);
            return;
        }
        if self.tracked.len() >= SEEN_CAP {
            if let Some(&victim) = self.tracked.keys().next() {
                self.tracked.remove(&victim);
            }
        }
        self.tracked.insert(key, rect);
        self.start_on_rect(rect, false);
    }

    pub fn preview_on_rect(&mut self, rect: RECT) {
        if self.style == "off" {
            return;
        }
        if rect.right - rect.left >= 120 && rect.bottom - rect.top >= 80 {
            self.start_on_rect(rect, false);
        }
    }

    fn start_on_rect(&mut self, rect: RECT, reverse: bool) {
        if self.ensure_window().is_err() {
            return;
        }
        let w = (rect.right - rect.left).clamp(120, 3840);
        let h = (rect.bottom - rect.top).clamp(80, 2160);
        let clamped = RECT {
            left: rect.left,
            top: rect.top,
            right: rect.left + w,
            bottom: rect.top + h,
        };
        let recreate = self.dib.as_ref().is_none_or(|d| d.width != w || d.height != h);
        if recreate {
            self.dib = TransientDib::new(w, h);
        }
        let now = Instant::now();
        let duration_ms = if reverse {
            360
        } else {
            style_duration_ms(&self.style)
        };
        self.active = Some(ActiveEntrance {
            rect: clamped,
            style: self.style.clone(),
            started_at: now,
            last_draw: now - Duration::from_millis(FRAME_INTERVAL_MS),
            duration_ms,
            reverse,
        });
        self.render_current(0.02);
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                clamped.left,
                clamped.top,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    pub fn service(&mut self) {
        let Some(act) = self.active.as_ref() else {
            return;
        };
        let now = Instant::now();
        if now.saturating_duration_since(act.last_draw) < Duration::from_millis(FRAME_INTERVAL_MS) {
            return;
        }
        let elapsed_ms = now.saturating_duration_since(act.started_at).as_secs_f32() * 1000.0;
        let t = (elapsed_ms / act.duration_ms.max(1) as f32).clamp(0.0, 1.0);
        if t >= 1.0 {
            self.finish_active();
            return;
        }
        if let Some(a) = self.active.as_mut() {
            a.last_draw = now;
        }
        self.render_current(t);
    }

    fn finish_active(&mut self) {
        self.active = None;
        self.dib = None;
        self.release_surface_caches();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    pub fn release_surface_caches(&mut self) {
        self.mono_font = None;
        self.stroke = None;
        self.brush = None;
        self.target = None;
        self.target_gen = 0;
    }

    fn ensure_resources(&mut self) -> bool {
        let Some((factory, dwrite, target, brush, generation)) = crate::d2d_shared::acquire() else {
            return false;
        };
        if self.target_gen != generation {
            self.stroke = None;
            self.mono_font = None;
            self.target_gen = generation;
        }
        self.factory = Some(factory);
        self.dwrite = Some(dwrite);
        if self.stroke.is_none() {
            if let Some(f) = &self.factory {
                let props = D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    ..Default::default()
                };
                self.stroke = unsafe { f.CreateStrokeStyle(&props, None) }.ok();
            }
        }
        if self.mono_font.is_none() {
            if let Some(dw) = &self.dwrite {
                let family = to_wide("Consolas");
                let locale = to_wide("en-US");
                if let Ok(fmt) = unsafe {
                    dw.CreateTextFormat(
                        PCWSTR(family.as_ptr()),
                        None,
                        DWRITE_FONT_WEIGHT_SEMI_BOLD,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        11.5,
                        PCWSTR(locale.as_ptr()),
                    )
                } {
                    unsafe {
                        let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                    }
                    self.mono_font = Some(fmt);
                }
            }
        }
        self.target = Some(target);
        self.brush = Some(brush);
        true
    }

    fn render_current(&mut self, t: f32) {
        let Some((rect, style, reverse)) =
            self.active.as_ref().map(|a| (a.rect, a.style.clone(), a.reverse))
        else {
            return;
        };
        let (frame_t, const_alpha) = if reverse {
            reverse_frame_params(t)
        } else {
            (t.clamp(0.0, 1.0), 255u8)
        };
        if self.dib.is_none() {
            return;
        }
        let pal = resolve_entrance_palette(
            self.wallpaper_tint_rgb,
            self.accent_override_rgb,
            self.wallpaper_is_light,
        );
        if !self.ensure_resources() {
            return;
        }
        let (Some(dib), Some(target), Some(brush)) = (&self.dib, &self.target, &self.brush) else {
            return;
        };
        let bounds = dib.bounds_rect();
        if !crate::d2d_shared::prepare_dc_target(target, dib.dc, &bounds, 1.0) {
            self.release_surface_caches();
            return;
        }
        unsafe {
            target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            target.BeginDraw();
            target.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }
        draw_entrance_frame(
            target,
            brush,
            self.factory.as_ref(),
            self.stroke.as_ref(),
            self.mono_font.as_ref(),
            &style,
            dib.width as f32,
            dib.height as f32,
            frame_t,
            pal,
        );
        if unsafe { target.EndDraw(None, None) }.is_err() {
            self.release_surface_caches();
            crate::d2d_shared::invalidate_target();
            return;
        }
        let dst = POINT {
            x: rect.left,
            y: rect.top,
        };
        let sz = SIZE {
            cx: dib.width,
            cy: dib.height,
        };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: const_alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&dst),
                Some(&sz),
                Some(dib.dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    fn ensure_window(&mut self) -> Result<(), ()> {
        if !self.hwnd.0.is_null() {
            return Ok(());
        }
        let cls = to_wide("VesperaAppEntrance");
        let module = unsafe { GetModuleHandleW(None) }.map_err(|_| ())?;
        let wc = windows::Win32::UI::WindowsAndMessaging::WNDCLASSEXW {
            cbSize: std::mem::size_of::<windows::Win32::UI::WindowsAndMessaging::WNDCLASSEXW>()
                as u32,
            lpfnWndProc: Some(entrance_proc),
            hInstance: HINSTANCE(module.0),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 && crate::error::last_error() != 1410 {
            return Err(());
        }
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                PCWSTR(cls.as_ptr()),
                PCWSTR(to_wide("Vespera Entrance").as_ptr()),
                WS_POPUP,
                0,
                0,
                100,
                100,
                None,
                None,
                Some(HINSTANCE(module.0)),
                None,
            )
        }
        .map_err(|_| ())?;
        if hwnd.0.is_null() {
            return Err(());
        }
        self.hwnd = hwnd;
        Ok(())
    }

    pub fn destroy(&mut self) {
        self.finish_active();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND::default();
        }
    }
}

impl Drop for AppEntranceOverlay {
    fn drop(&mut self) {
        self.destroy();
    }
}

unsafe extern "system" fn entrance_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, w, l)
}

fn rgba(rgb: u32, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 0xFF) as f32 / 255.0,
        g: ((rgb >> 8) & 0xFF) as f32 / 255.0,
        b: (rgb & 0xFF) as f32 / 255.0,
        a: alpha.clamp(0.0, 1.0),
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rect(t: &ID2D1DCRenderTarget, b: &ID2D1SolidColorBrush, x: f32, y: f32, w: f32, h: f32, rgb: u32, a: f32) {
    if w <= 0.0 || h <= 0.0 || a <= 0.001 {
        return;
    }
    unsafe {
        b.SetColor(&rgba(rgb, a));
        t.FillRectangle(
            &D2D_RECT_F {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            },
            b,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_line(
    t: &ID2D1DCRenderTarget,
    b: &ID2D1SolidColorBrush,
    s: Option<&ID2D1StrokeStyle>,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    rgb: u32,
    a: f32,
    w: f32,
) {
    if a <= 0.001 {
        return;
    }
    unsafe {
        b.SetColor(&rgba(rgb, a));
        t.DrawLine(Vector2 { X: x1, Y: y1 }, Vector2 { X: x2, Y: y2 }, b, w, s);
    }
}

fn fill_poly(
    f: Option<&ID2D1Factory>,
    t: &ID2D1DCRenderTarget,
    b: &ID2D1SolidColorBrush,
    pts: &[Vector2],
    rgb: u32,
    a: f32,
) {
    let Some(factory) = f else { return };
    if pts.len() < 3 || a <= 0.001 {
        return;
    }
    let Ok(geo) = (unsafe { factory.CreatePathGeometry() }) else { return };
    let Ok(sink) = (unsafe { geo.Open() }) else { return };
    unsafe {
        sink.BeginFigure(pts[0], D2D1_FIGURE_BEGIN_FILLED);
        for p in &pts[1..] {
            sink.AddLine(*p);
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        if sink.Close().is_ok() {
            b.SetColor(&rgba(rgb, a));
            t.FillGeometry(&geo, b, None);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_entrance_frame(
    t: &ID2D1DCRenderTarget,
    b: &ID2D1SolidColorBrush,
    factory: Option<&ID2D1Factory>,
    stroke: Option<&ID2D1StrokeStyle>,
    mono: Option<&IDWriteTextFormat>,
    style: &str,
    w: f32,
    h: f32,
    raw_t: f32,
    pal: EntrancePalette,
) {
    if raw_t >= 1.0 || w <= 1.0 || h <= 1.0 {
        return;
    }
    let ease = raw_t * raw_t * (3.0 - 2.0 * raw_t);
    let fade = (1.0 - raw_t).clamp(0.0, 1.0);
    let cx = w * 0.5;
    let cy = h * 0.5;
    let max_r = (cx * cx + cy * cy).sqrt() * 1.04;

    match style {
        "silk_shoji" => {
            let half = w * 0.5 * (1.0 - ease);
            fill_rect(t, b, 0.0, 0.0, half, h, pal.dark, 0.94 * (1.0 - raw_t * 0.25));
            fill_rect(t, b, w - half, 0.0, half, h, pal.dark, 0.94 * (1.0 - raw_t * 0.25));
            let mut y = 40.0;
            while y < h {
                draw_line(t, b, stroke, 0.0, y, half, y, pal.rim, 0.18 * fade, 1.0);
                draw_line(t, b, stroke, w - half, y, w, y, pal.rim, 0.18 * fade, 1.0);
                y += 46.0;
            }
            draw_line(t, b, stroke, half, 0.0, half, h, pal.accent, fade, 2.0);
            draw_line(t, b, stroke, w - half, 0.0, w - half, h, pal.accent, fade, 2.0);
        }
        "drafting_blueprint" => {
            fill_rect(t, b, 0.0, 0.0, w, h, pal.dark, 0.36 * fade);
            let p = (ease * 1.15).min(1.0);
            draw_line(t, b, stroke, 2.0, 2.0, 2.0 + (w - 4.0) * p, 2.0, pal.accent, fade, 1.8);
            draw_line(t, b, stroke, w - 2.0, 2.0, w - 2.0, 2.0 + (h - 4.0) * p, pal.accent, fade, 1.8);
            draw_line(t, b, stroke, w - 2.0, h - 2.0, w - 2.0 - (w - 4.0) * p, h - 2.0, pal.accent, fade, 1.8);
            draw_line(t, b, stroke, 2.0, h - 2.0, 2.0, h - 2.0 - (h - 4.0) * p, pal.accent, fade, 1.8);
            for (x, y) in [(18.0, 18.0), (w - 18.0, 18.0), (w - 18.0, h - 18.0), (18.0, h - 18.0)] {
                draw_line(t, b, stroke, x - 9.0, y, x + 9.0, y, pal.rim, 0.65 * fade, 1.0);
                draw_line(t, b, stroke, x, y - 9.0, x, y + 9.0, pal.rim, 0.65 * fade, 1.0);
            }
            let mut x = 32.0;
            while x < w - 32.0 {
                let len = if ((x as i32) % 96) == 0 { 11.0 } else { 5.5 };
                draw_line(t, b, stroke, x, 2.0, x, 2.0 + len, pal.rim, 0.45 * fade, 1.0);
                x += 24.0;
            }
        }
        "horizon_slit" => {
            let band = h * 0.5 * (1.0 - ease);
            fill_rect(t, b, 0.0, 0.0, w, band, pal.dark, 0.96);
            fill_rect(t, b, 0.0, h - band, w, band, pal.dark, 0.96);
            fill_rect(t, b, 0.0, band - 1.0, w, 2.2, pal.accent, fade);
            fill_rect(t, b, 0.0, h - band - 1.0, w, 2.2, pal.accent, fade);
        }
        "venetian_louvers" => {
            let n = 7;
            let sh = h / n as f32;
            for i in 0..n {
                let lt = ((raw_t - i as f32 * 0.055) / 0.62).clamp(0.0, 1.0);
                let l_ease = lt * lt * (3.0 - 2.0 * lt);
                let slat_h = sh * (1.0 - l_ease);
                if slat_h <= 0.5 {
                    continue;
                }
                let y0 = i as f32 * sh;
                fill_rect(t, b, 0.0, y0, w, slat_h, pal.dark, 0.94);
                fill_rect(t, b, 0.0, y0 + slat_h - 1.6, w, 1.6, pal.accent, 0.72 * (1.0 - lt));
            }
        }
        "diagonal_katana" => {
            let off = ease * max_r * 1.15;
            let top_tri = [
                Vector2 { X: -off, Y: -off * 0.5 },
                Vector2 { X: w - off, Y: -off * 0.5 },
                Vector2 { X: -off, Y: h - off * 0.5 },
            ];
            let bot_tri = [
                Vector2 { X: w + off, Y: h + off * 0.5 },
                Vector2 { X: off, Y: h + off * 0.5 },
                Vector2 { X: w + off, Y: off * 0.5 },
            ];
            fill_poly(factory, t, b, &top_tri, pal.dark, 0.95);
            fill_poly(factory, t, b, &bot_tri, pal.dark, 0.95);
            let slash = (raw_t / 0.30).min(1.0);
            draw_line(
                t,
                b,
                stroke,
                0.0,
                h,
                w * slash,
                h - h * slash,
                pal.accent,
                fade,
                (3.0 * (1.0 - raw_t * 0.7)).max(1.0),
            );
        }
        "chrono_sweep" => {
            let sweep_a = -FRAC_PI_2 + ease * TAU;
            let segs = 28usize;
            let remain = (1.0 - ease) * TAU;
            if remain > 0.05 {
                let mut pts = Vec::with_capacity(segs + 2);
                pts.push(Vector2 { X: cx, Y: cy });
                for i in 0..=segs {
                    let a = sweep_a + (i as f32 / segs as f32) * remain;
                    pts.push(Vector2 {
                        X: cx + max_r * a.cos(),
                        Y: cy + max_r * a.sin(),
                    });
                }
                fill_poly(factory, t, b, &pts, pal.dark, 0.90 * (1.0 - raw_t * 0.45));
            }
            draw_line(
                t,
                b,
                stroke,
                cx,
                cy,
                cx + max_r * sweep_a.cos(),
                cy + max_r * sweep_a.sin(),
                pal.accent,
                fade,
                2.2,
            );
            let r_in = w.min(h) * 0.40;
            let r_out = w.min(h) * 0.45;
            for i in 0..36 {
                let a = i as f32 * (TAU / 36.0);
                let maj = i % 3 == 0;
                draw_line(
                    t,
                    b,
                    stroke,
                    cx + r_in * a.cos(),
                    cy + r_in * a.sin(),
                    cx + r_out * a.cos(),
                    cy + r_out * a.sin(),
                    if maj { pal.accent } else { pal.rim },
                    (if maj { 0.78 } else { 0.30 }) * fade,
                    if maj { 1.6 } else { 1.0 },
                );
            }
        }
        "prism_origami" => {
            let dx = ease * w * 0.50;
            let dy = ease * h * 0.50;
            let quads = [
                ([Vector2 { X: 0.0, Y: 0.0 }, Vector2 { X: cx, Y: 0.0 }, Vector2 { X: cx, Y: cy }, Vector2 { X: 0.0, Y: cy }], -dx, -dy),
                ([Vector2 { X: w, Y: 0.0 }, Vector2 { X: cx, Y: 0.0 }, Vector2 { X: cx, Y: cy }, Vector2 { X: w, Y: cy }], dx, -dy),
                ([Vector2 { X: w, Y: h }, Vector2 { X: cx, Y: h }, Vector2 { X: cx, Y: cy }, Vector2 { X: w, Y: cy }], dx, dy),
                ([Vector2 { X: 0.0, Y: h }, Vector2 { X: cx, Y: h }, Vector2 { X: cx, Y: cy }, Vector2 { X: 0.0, Y: cy }], -dx, dy),
            ];
            for (raw, tx, ty) in quads {
                let pts = [
                    Vector2 { X: raw[0].X + tx, Y: raw[0].Y + ty },
                    Vector2 { X: raw[1].X + tx, Y: raw[1].Y + ty },
                    Vector2 { X: raw[2].X + tx, Y: raw[2].Y + ty },
                    Vector2 { X: raw[3].X + tx, Y: raw[3].Y + ty },
                ];
                fill_poly(factory, t, b, &pts, pal.dark, 0.94);
                for k in 0..4 {
                    let a = pts[k];
                    let c = pts[(k + 1) % 4];
                    draw_line(t, b, stroke, a.X, a.Y, c.X, c.Y, pal.accent, fade * 0.85, 1.3);
                }
            }
        }
        "telemetry_scan" => {
            let sy = ease * h;
            fill_rect(t, b, 0.0, sy, w, h - sy, pal.dark, 0.86);
            fill_rect(t, b, 0.0, (sy - 26.0).max(0.0), w, sy.min(26.0), pal.accent, 0.16 * fade);
            fill_rect(t, b, 0.0, sy - 1.5, w, 3.0, pal.accent, fade);
            if let Some(fmt) = mono {
                let text = format!("{} x {}  SCAN {}%", w.round() as i32, h.round() as i32, (ease * 100.0).round() as i32);
                let wide: Vec<u16> = text.encode_utf16().collect();
                unsafe {
                    b.SetColor(&rgba(pal.accent, fade));
                    t.DrawText(
                        &wide,
                        fmt,
                        &D2D_RECT_F {
                            left: 16.0,
                            top: (sy - 24.0).max(4.0),
                            right: w - 16.0,
                            bottom: (sy - 4.0).max(22.0),
                        },
                        b,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                }
            }
        }
        "monolith_curtain" => {
            let n = 6;
            let sh = h / n as f32;
            for i in 0..n {
                let lt = ((raw_t - i as f32 * 0.06) / 0.58).clamp(0.0, 1.0);
                let ch = sh * (1.0 - lt);
                if ch <= 0.5 {
                    continue;
                }
                let y0 = i as f32 * sh + (sh - ch) * 0.5;
                fill_rect(t, b, 0.0, y0, w, ch, pal.dark, 0.95);
                draw_line(t, b, stroke, 0.0, y0 + ch * 0.5, w, y0 + ch * 0.5, pal.rim, 0.25 * (1.0 - lt), 1.0);
                fill_rect(t, b, 0.0, y0, w, 1.5, pal.accent, 0.88 * (1.0 - lt));
            }
        }
        _ => {
            // "camera_shutter" (Iris Aperture - default)
            let ap_r = (ease * max_r).max(4.0);
            let outer_r = max_r * 1.08;
            for i in 0..8 {
                let a0 = i as f32 * (PI / 4.0) + ease * 0.90;
                let a1 = a0 + (PI / 4.0) + 0.14;
                let pts = [
                    Vector2 { X: cx + ap_r * a0.cos(), Y: cy + ap_r * a0.sin() },
                    Vector2 { X: cx + outer_r * a0.cos(), Y: cy + outer_r * a0.sin() },
                    Vector2 { X: cx + outer_r * a1.cos(), Y: cy + outer_r * a1.sin() },
                    Vector2 { X: cx + ap_r * a1.cos(), Y: cy + ap_r * a1.sin() },
                ];
                fill_poly(factory, t, b, &pts, pal.dark, 0.94 * (1.0 - raw_t * 0.62));
                draw_line(
                    t,
                    b,
                    stroke,
                    pts[0].X,
                    pts[0].Y,
                    pts[1].X,
                    pts[1].Y,
                    if i % 2 == 0 { pal.accent } else { pal.rim },
                    (if i % 2 == 0 { 0.90 } else { 0.30 }) * fade,
                    if i % 2 == 0 { 1.4 } else { 1.0 },
                );
            }
            unsafe {
                b.SetColor(&rgba(pal.accent, fade));
                t.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: Vector2 { X: cx, Y: cy },
                        radiusX: ap_r,
                        radiusY: ap_r,
                    },
                    b,
                    2.0,
                    stroke,
                );
            }
        }
    }
}

fn is_excluded_entrance_class(class: &str) -> bool {
    matches!(
        class,
        "Progman"
            | "WorkerW"
            | "SHELLDLL_DefView"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
            | "XamlExplorerHostIslandWindow"
            | "ForegroundStaging"
            | "ApplicationManager_DesktopShellWindow"
            | "MultitaskingViewFrame"
            | "Shell_InputSwitchTopLevelWindow"
            | "ImmersiveLauncher"
            | "EdgeUiInputTopWndClass"
            | "DummyDWMListenerWindow"
            | "#32768"
            | "tooltips_class32"
            | "VesperaAppEntrance"
            | "VesperaRadialWheel"
            | "VesperaRadialTrigger"
            | "VesperaShell"
            | "VesperaShellHost"
    )
}

fn centered_rect_in_work(work: RECT) -> RECT {
    let work_w = (work.right - work.left).max(320);
    let work_h = (work.bottom - work.top).max(240);
    let pw = ((work_w as f32 * 0.64).round().clamp(480.0, 1240.0) as i32).min(work_w);
    let ph = ((work_h as f32 * 0.64).round().clamp(340.0, 760.0) as i32).min(work_h);
    let left = work.left + (work_w - pw) / 2;
    let top = work.top + (work_h - ph) / 2;
    RECT {
        left,
        top,
        right: left + pw,
        bottom: top + ph,
    }
}

pub fn centered_preview_rect() -> RECT {
    unsafe {
        let fg = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
        let mon = if !fg.0.is_null() {
            MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTONEAREST)
        };
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            return centered_rect_in_work(mi.rcWork);
        }
    }
    centered_rect_in_work(RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    })
}

pub fn foreground_app_rect_or_default(own_pid: u32) -> RECT {
    unsafe {
        let fg = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
        if !fg.0.is_null() {
            if let Some(rect) = validate_app_window_rect(fg, own_pid) {
                return rect;
            }
            // When Preview is clicked inside Vespera Settings itself, frame the choreography
            // directly over the foreground Vespera window if it is normal-sized.
            let mut fg_rect = RECT::default();
            let got_dwm = DwmGetWindowAttribute(
                fg,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut fg_rect as *mut RECT as *mut c_void,
                std::mem::size_of::<RECT>() as u32,
            )
            .is_ok()
                && fg_rect.right > fg_rect.left
                && fg_rect.bottom > fg_rect.top;
            if (got_dwm || GetWindowRect(fg, &mut fg_rect).is_ok())
                && IsWindowVisible(fg).as_bool()
                && !IsIconic(fg).as_bool()
                && (fg_rect.right - fg_rect.left) >= 320
                && (fg_rect.bottom - fg_rect.top) >= 240
            {
                return fg_rect;
            }
            let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut mi).as_bool() {
                let work = mi.rcWork;
                let ww = (work.right - work.left).max(320);
                let wh = (work.bottom - work.top).max(240);
                let pw = 900.min((ww * 3) / 4).max(320);
                let ph = 620.min((wh * 3) / 4).max(240);
                let left = work.left + (ww - pw) / 2;
                let top = work.top + (wh - ph) / 2;
                return RECT {
                    left,
                    top,
                    right: left + pw,
                    bottom: top + ph,
                };
            }
        }
    }
    RECT {
        left: 510,
        top: 230,
        right: 1410,
        bottom: 850,
    }
}

fn validate_app_window_rect(hwnd: HWND, own_pid: u32) -> Option<RECT> {
    unsafe {
        if GetAncestor(hwnd, GA_ROOT) != hwnd {
            return None;
        }
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == own_pid {
            return None;
        }
        let mut buf = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut buf);
        if len <= 0 {
            return None;
        }
        let class = crate::strings::to_utf8_lossy(&buf[..len as usize]);
        if is_excluded_entrance_class(&class) || crate::desktop::is_desktop_shell_overlay(hwnd) {
            return None;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return None;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_NOACTIVATE.0) != 0
            || (ex & WS_EX_TRANSPARENT.0) != 0
            || ((ex & WS_EX_TOOLWINDOW.0) != 0 && (ex & WS_EX_APPWINDOW.0) == 0)
        {
            return None;
        }
        let mut rect = RECT::default();
        let ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok()
            && rect.right > rect.left
            && rect.bottom > rect.top;
        if !ok && GetWindowRect(hwnd, &mut rect).is_err() {
            return None;
        }
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            rect.left = rect.left.max(mi.rcMonitor.left);
            rect.top = rect.top.max(mi.rcMonitor.top);
            rect.right = rect.right.min(mi.rcMonitor.right);
            rect.bottom = rect.bottom.min(mi.rcMonitor.bottom);
        }
        if rect.right - rect.left < MIN_WIN_W || rect.bottom - rect.top < MIN_WIN_H {
            return None;
        }
        Some(rect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_ten_app_open_styles_render_non_empty_mid_frames_and_clear_at_end() {
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        let (factory, dwrite, target, brush, _) =
            crate::d2d_shared::acquire().expect("d2d shared");
        let props = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            dashCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            ..Default::default()
        };
        let stroke = unsafe { factory.CreateStrokeStyle(&props, None) }.ok();
        let family = to_wide("Consolas");
        let locale = to_wide("en-US");
        let mono = unsafe {
            dwrite.CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                11.5,
                PCWSTR(locale.as_ptr()),
            )
        }
        .ok();
        let pal = resolve_entrance_palette(0x2D6A4F, 0, false);
        let dib = TransientDib::new(640, 420).expect("dib");

        for &(style_key, _) in litewall_core::settings::APP_OPEN_STYLES {
            if style_key == "off" {
                continue;
            }
            for &t in &[0.25f32, 0.55f32, 0.85f32, 1.0f32] {
                assert!(crate::d2d_shared::prepare_dc_target(&target, dib.dc, &dib.bounds_rect(), 1.0));
                unsafe {
                    target.BeginDraw();
                    target.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
                }
                draw_entrance_frame(
                    &target,
                    &brush,
                    Some(&factory),
                    stroke.as_ref(),
                    mono.as_ref(),
                    style_key,
                    640.0,
                    420.0,
                    t,
                    pal,
                );
                unsafe { target.EndDraw(None, None) }.expect("end draw");
                let visible = dib
                    .copy_bgra()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|px| px[3] > 20)
                    .count();
                if t < 1.0 {
                    assert!(visible > 200, "{style_key} at t={t} drew empty ({visible})");
                } else {
                    assert_eq!(visible, 0, "{style_key} at t=1.0 did not clear");
                }
            }
        }
    }

    #[test]
    fn reverse_close_frame_mapping_sweeps_shut_then_fades_to_zero() {
        let (f0, a0) = reverse_frame_params(0.0);
        assert!(f0 > 0.95 && a0 == 255);
        let (f32, a32) = reverse_frame_params(0.32);
        assert!(f32 > 0.45 && f32 < 0.70 && a32 == 255);
        let (f65, a65) = reverse_frame_params(0.65);
        assert!((f65 - 0.15).abs() < 0.01 && a65 == 255);
        let (f85, a85) = reverse_frame_params(0.85);
        assert!((f85 - 0.15).abs() < 0.01 && a85 > 80 && a85 < 140);
        let (f1, a1) = reverse_frame_params(1.0);
        assert!((f1 - 0.15).abs() < 0.01 && a1 == 0);
    }

    #[test]
    fn centered_preview_rect_is_symmetric_on_work_area() {
        for (w, h) in [(1920, 1040), (2560, 1400), (1366, 728)] {
            let work = RECT { left: 0, top: 0, right: w, bottom: h };
            let r = centered_rect_in_work(work);
            assert!(((r.left - work.left) - (work.right - r.right)).abs() <= 1, "x asymmetry for {w}x{h}: {r:?}");
            assert!(((r.top - work.top) - (work.bottom - r.bottom)).abs() <= 1, "y asymmetry for {w}x{h}: {r:?}");
            assert!(r.right - r.left >= 480 && r.bottom - r.top >= 340);
        }
    }
}
