//! Pure-Rust Liquid-Glass Radial App & Shortcut Wheel + optional Floating Trigger.
//! Renders via software Direct2D (`D2D1_RENDER_TARGET_TYPE_SOFTWARE`) with
//! premultiplied alpha + `D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE` into a 32bpp DIB pushed
//! with `UpdateLayeredWindow`. Uses ZERO GPU 3D engine, ZERO VRAM, 0 KB DIB when hidden,
//! and ZERO timers/CPU ticks when hidden or settled.

use crate::imaging::{save_png_from_bgra, Still};
use crate::session::power_snapshot;
use crate::shell_icons::{launch_radial_item, IconCache, RadialLaunchOutcome};
use crate::strings::to_wide;
use litewall_core::radial::{
    hit_test_wheel, node_angle_rad, normalize_angle_rad, spring_params, step_angle,
    RadialSettings, Spring, MAX_RADIAL_ITEMS,
};
use litewall_core::{Error, Json, Result};
use std::collections::{HashMap, VecDeque};
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::ffi::c_void;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_END_CLOSED, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
    D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC,
    GetDeviceCaps, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ, HMONITOR, LOGPIXELSX, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT,
    VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowExW, GetClassNameW, GetCursorPos,
    GetForegroundWindow, GetLayeredWindowAttributes, GetTopWindow, GetWindow, GetWindowLongPtrW,
    GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed, LoadCursorW,
    RegisterClassExW, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, UpdateLayeredWindow,
    CS_DBLCLKS, GWLP_USERDATA, GWL_EXSTYLE, GW_HWNDNEXT, IDC_ARROW, LAYERED_WINDOW_ATTRIBUTES_FLAGS,
    LWA_ALPHA, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, ULW_ALPHA, WA_INACTIVE, WM_ACTIVATE,
    WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY,
    WM_RBUTTONDOWN, WNDCLASSEXW, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const OPEN_GRACE_MS: u64 = 160;
const HOVER_LEAVE_DISMISS_MS: u64 = 220;
const HOVER_LEAVE_POLL_MS: u64 = 100;
const CLOSE_MAX_MS: u64 = 350;
const INNER_DEAD_DIP: f32 = 42.0;
#[cfg(test)]
const HUB_TILE_DIP: f32 = 44.0;
#[cfg(test)]
const HUB_GAP_DIP: f32 = 12.0;
const HUB_PAD_DIP: f32 = 14.0;
#[cfg(test)]
const HUB_STRIDE_DIP: f32 = HUB_TILE_DIP + HUB_GAP_DIP;

#[derive(Clone, Debug, Default)]
struct HoverLeaveTracker {
    outside_since: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HoverLeaveAction {
    StayOpen,
    DismissNow,
}

fn cursor_in_wheel_or_trigger(
    cursor: POINT,
    wheel_rect: RECT,
    trigger_rect: Option<RECT>,
    scale: f32,
) -> bool {
    let s = scale.max(0.5);
    let wheel_pad = (8.0 * s).round() as i32;
    let trig_pad = (14.0 * s).round() as i32;
    let in_rect = |r: RECT, pad: i32| {
        r.right > r.left
            && r.bottom > r.top
            && cursor.x >= r.left - pad
            && cursor.x <= r.right + pad
            && cursor.y >= r.top - pad
            && cursor.y <= r.bottom + pad
    };
    in_rect(wheel_rect, wheel_pad)
        || trigger_rect.is_some_and(|tr| in_rect(tr, trig_pad))
}

impl HoverLeaveTracker {
    fn reset(&mut self) {
        self.outside_since = None;
    }

    fn poll_at(
        &mut self,
        now: Instant,
        cursor: POINT,
        wheel_rect: RECT,
        trigger_rect: Option<RECT>,
        scale: f32,
    ) -> HoverLeaveAction {
        if cursor_in_wheel_or_trigger(cursor, wheel_rect, trigger_rect, scale) {
            self.outside_since = None;
            HoverLeaveAction::StayOpen
        } else {
            let since = *self.outside_since.get_or_insert(now);
            if now.saturating_duration_since(since)
                >= Duration::from_millis(HOVER_LEAVE_DISMISS_MS)
            {
                self.outside_since = None;
                HoverLeaveAction::DismissNow
            } else {
                HoverLeaveAction::StayOpen
            }
        }
    }
}

#[derive(Clone, Debug)]
enum WheelInput {
    MouseMove { x_px: f32, y_px: f32 },
    LeftDown { x_px: f32, y_px: f32 },
    RightDown,
    KeyDown(u32),
    FocusLost,
}

#[derive(Clone, Debug)]
enum TriggerInput {
    HoverMove { monitor: isize, x_px: i32, y_px: i32 },
    HoverLeave { monitor: isize },
    Click { monitor: isize, x_px: i32, y_px: i32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TriggerSlot {
    x_dip: f32,
    y_dip: f32,
    w_dip: f32,
    h_dip: f32,
}

impl TriggerSlot {
    fn contains(&self, x_dip: f32, y_dip: f32) -> bool {
        x_dip >= self.x_dip
            && x_dip <= self.x_dip + self.w_dip
            && y_dip >= self.y_dip
            && y_dip <= self.y_dip + self.h_dip
    }
    fn cx(&self) -> f32 {
        self.x_dip + self.w_dip * 0.5
    }
    fn cy(&self) -> f32 {
        self.y_dip + self.h_dip * 0.5
    }
}

#[derive(Clone, Debug)]
struct TriggerLayout {
    rect: RECT,
    width_dip: f32,
    height_dip: f32,
    slots: Vec<TriggerSlot>,
}

impl TriggerLayout {
    fn hit_test_px(&self, x_px: i32, y_px: i32, scale: f32) -> Option<usize> {
        let s = scale.max(0.5);
        let xd = x_px as f32 / s;
        let yd = y_px as f32 / s;
        self.slots.iter().position(|slot| slot.contains(xd, yd))
    }
}

struct TriggerInstance {
    monitor: isize,
    hwnd: HWND,
    layout: TriggerLayout,
    scale: f32,
    dib: Option<LayeredDib>,
    hovered_hub: Option<usize>,
    suppressed: bool,
    suppressed_fullscreen: bool,
    suppressed_overlap: bool,
}

type TriggerUserData = (isize, Arc<Mutex<VecDeque<TriggerInput>>>);

struct LayeredDib {
    dc: HDC,
    bitmap: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl LayeredDib {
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

    fn copy_bgra(&self) -> Vec<u8> {
        let len = (self.width as usize) * (self.height as usize) * 4;
        unsafe { std::slice::from_raw_parts(self.bits, len) }.to_vec()
    }
}

impl Drop for LayeredDib {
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

struct PremulCanvas {
    factory: Option<ID2D1Factory>,
    dwrite: Option<IDWriteFactory>,
    target: Option<ID2D1DCRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    round_stroke: Option<ID2D1StrokeStyle>,
    fonts: HashMap<(i32, bool, bool), IDWriteTextFormat>,
    icons: HashMap<u64, ID2D1Bitmap>,
    hub_bitmaps: [Option<ID2D1Bitmap>; 6],
    target_gen: u64,
}

const HUB_ICON_BYTES: [&[u8]; 6] = [
    include_bytes!("../assets/hub/gaming.png"),
    include_bytes!("../assets/hub/ai-hub.png"),
    include_bytes!("../assets/hub/web.png"),
    include_bytes!("../assets/hub/files.png"),
    include_bytes!("../assets/hub/apps.png"),
    include_bytes!("../assets/hub/vespera-mark.png"),
];

fn hub_icon_slot(icon: &str) -> Option<usize> {
    match icon {
        "gamepad" => Some(0),
        "spark" => Some(1),
        "globe" => Some(2),
        "folder" => Some(3),
        "grid" => Some(4),
        "vespera" => Some(5),
        _ => None,
    }
}

fn decode_hub_png(bytes: &[u8]) -> Option<Still> {
    if let Ok(still) = crate::imaging::read_still_from_bytes(bytes, 128, 128) {
        return Some(still);
    }
    let hr = unsafe {
        windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        )
    };
    let res = crate::imaging::read_still_from_bytes(bytes, 128, 128).ok();
    if hr.is_ok() {
        unsafe { windows::Win32::System::Com::CoUninitialize() };
    }
    res
}

/// Decodes each embedded 128x128 emblem independently on first use so unused
/// emblems occupy 0 bytes of RAM.
fn decoded_hub_still(slot: usize) -> Option<&'static Still> {
    static S0: std::sync::OnceLock<Option<Still>> = std::sync::OnceLock::new();
    static S1: std::sync::OnceLock<Option<Still>> = std::sync::OnceLock::new();
    static S2: std::sync::OnceLock<Option<Still>> = std::sync::OnceLock::new();
    static S3: std::sync::OnceLock<Option<Still>> = std::sync::OnceLock::new();
    static S4: std::sync::OnceLock<Option<Still>> = std::sync::OnceLock::new();
    static S5: std::sync::OnceLock<Option<Still>> = std::sync::OnceLock::new();
    let cell = match slot {
        0 => &S0,
        1 => &S1,
        2 => &S2,
        3 => &S3,
        4 => &S4,
        5 => &S5,
        _ => return None,
    };
    cell.get_or_init(|| decode_hub_png(HUB_ICON_BYTES[slot]))
        .as_ref()
}

impl PremulCanvas {
    fn new() -> Self {
        Self {
            factory: None,
            dwrite: None,
            target: None,
            brush: None,
            round_stroke: None,
            fonts: HashMap::new(),
            icons: HashMap::new(),
            hub_bitmaps: Default::default(),
            target_gen: 0,
        }
    }

    fn release_surface_caches(&mut self) {
        self.icons.clear();
        self.hub_bitmaps = Default::default();
        self.brush = None;
        self.target = None;
        self.round_stroke = None;
        self.target_gen = 0;
    }

    fn ensure_resources(&mut self) -> bool {
        let Some((factory, dwrite, target, brush, gen)) = crate::d2d_shared::acquire() else {
            return false;
        };
        if self.target_gen != gen {
            self.icons.clear();
            self.hub_bitmaps = Default::default();
            self.round_stroke = None;
            self.target_gen = gen;
        }
        self.factory = Some(factory);
        self.dwrite = Some(dwrite);
        if self.round_stroke.is_none() {
            if let Some(f) = &self.factory {
                let props = D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    ..Default::default()
                };
                self.round_stroke = unsafe { f.CreateStrokeStyle(&props, None) }.ok();
            }
        }
        self.target = Some(target);
        self.brush = Some(brush);
        true
    }

    fn begin(&mut self, dib: &LayeredDib, scale: f32) -> bool {
        if !self.ensure_resources() {
            return false;
        }
        let Some(t) = &self.target else {
            return false;
        };
        let bounds = dib.bounds_rect();
        if !crate::d2d_shared::prepare_dc_target(t, dib.dc, &bounds, scale) {
            self.release_surface_caches();
            return false;
        }
        unsafe {
            t.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            t.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            t.BeginDraw();
            t.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }
        true
    }

    fn end(&mut self) {
        if let Some(t) = &self.target {
            if unsafe { t.EndDraw(None, None) }.is_err() {
                self.release_surface_caches();
                crate::d2d_shared::invalidate_target();
            }
        }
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
    fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, rgb: u32, alpha: f32, width: f32) {
        let (Some(t), Some(b)) = (&self.target, &self.brush) else {
            return;
        };
        unsafe {
            b.SetColor(&Self::rgba(rgb, alpha));
            t.DrawLine(
                windows_numerics::Vector2 { X: x1, Y: y1 },
                windows_numerics::Vector2 { X: x2, Y: y2 },
                b,
                width,
                self.round_stroke.as_ref(),
            );
        }
    }

    fn fill_circle(&self, cx: f32, cy: f32, r: f32, rgb: u32, alpha: f32) {
        let (Some(t), Some(b)) = (&self.target, &self.brush) else {
            return;
        };
        unsafe {
            b.SetColor(&Self::rgba(rgb, alpha));
            t.FillEllipse(
                &D2D1_ELLIPSE {
                    point: windows_numerics::Vector2 { X: cx, Y: cy },
                    radiusX: r,
                    radiusY: r,
                },
                b,
            );
        }
    }

    fn stroke_circle(&self, cx: f32, cy: f32, r: f32, rgb: u32, alpha: f32, stroke_w: f32) {
        self.stroke_ellipse(cx, cy, r, r, rgb, alpha, stroke_w);
    }

    #[allow(clippy::too_many_arguments)]
    fn stroke_ellipse(
        &self,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        rgb: u32,
        alpha: f32,
        stroke_w: f32,
    ) {
        let (Some(t), Some(b)) = (&self.target, &self.brush) else {
            return;
        };
        unsafe {
            b.SetColor(&Self::rgba(rgb, alpha));
            t.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: windows_numerics::Vector2 { X: cx, Y: cy },
                    radiusX: rx,
                    radiusY: ry,
                },
                b,
                stroke_w,
                self.round_stroke.as_ref(),
            );
        }
    }

    fn fill_polygon(&self, pts: &[windows_numerics::Vector2], rgb: u32, alpha: f32) {
        let (Some(f), Some(t), Some(b)) = (&self.factory, &self.target, &self.brush) else {
            return;
        };
        if pts.len() < 3 {
            return;
        }
        let Ok(geo) = (unsafe { f.CreatePathGeometry() }) else {
            return;
        };
        let Ok(sink) = (unsafe { geo.Open() }) else {
            return;
        };
        unsafe {
            sink.BeginFigure(pts[0], D2D1_FIGURE_BEGIN_FILLED);
            for p in &pts[1..] {
                sink.AddLine(*p);
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_ok() {
                b.SetColor(&Self::rgba(rgb, alpha));
                t.FillGeometry(&geo, b, None);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_rounded_rect(&self, x: f32, y: f32, w: f32, h: f32, rad: f32, rgb: u32, alpha: f32) {
        let (Some(t), Some(b)) = (&self.target, &self.brush) else {
            return;
        };
        unsafe {
            b.SetColor(&Self::rgba(rgb, alpha));
            t.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: x,
                        top: y,
                        right: x + w,
                        bottom: y + h,
                    },
                    radiusX: rad,
                    radiusY: rad,
                },
                b,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stroke_rounded_rect(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rad: f32,
        rgb: u32,
        alpha: f32,
        stroke_w: f32,
    ) {
        let (Some(t), Some(b)) = (&self.target, &self.brush) else {
            return;
        };
        unsafe {
            b.SetColor(&Self::rgba(rgb, alpha));
            t.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: x,
                        top: y,
                        right: x + w,
                        bottom: y + h,
                    },
                    radiusX: rad,
                    radiusY: rad,
                },
                b,
                stroke_w,
                None::<&ID2D1StrokeStyle>,
            );
        }
    }

    fn stroke_polygon(&self, pts: &[windows_numerics::Vector2], rgb: u32, alpha: f32, width: f32) {
        if pts.len() < 2 {
            return;
        }
        for i in 0..pts.len() {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            self.line(a.X, a.Y, b.X, b.Y, rgb, alpha, width);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text_aligned(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        size: f32,
        rgb: u32,
        alpha: f32,
        bold: bool,
        left_align: bool,
    ) {
        if text.is_empty() {
            return;
        }
        let key = ((size * 10.0).round() as i32, bold, left_align);
        if !self.fonts.contains_key(&key) {
            if let Some(dw) = &self.dwrite {
                let family = to_wide("Segoe UI Variable Text");
                let locale = to_wide("en-US");
                if let Ok(fmt) = unsafe {
                    dw.CreateTextFormat(
                        PCWSTR(family.as_ptr()),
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
                    unsafe {
                        let _ = fmt.SetTextAlignment(if left_align {
                            DWRITE_TEXT_ALIGNMENT_LEADING
                        } else {
                            DWRITE_TEXT_ALIGNMENT_CENTER
                        });
                        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                        let trimming = DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            delimiter: 0,
                            delimiterCount: 0,
                        };
                        let _ = fmt.SetTrimming(&trimming, None);
                    }
                    self.fonts.insert(key, fmt);
                }
            }
        }
        let (Some(t), Some(b), Some(fmt)) = (&self.target, &self.brush, self.fonts.get(&key)) else {
            return;
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            b.SetColor(&Self::rgba(rgb, alpha));
            t.DrawText(
                &wide,
                fmt,
                &D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                },
                b,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn label(&mut self, text: &str, x: f32, y: f32, w: f32, h: f32, size: f32, rgb: u32, alpha: f32, bold: bool) {
        self.draw_text_aligned(text, x, y, w, h, size, rgb, alpha, bold, false);
    }

    #[allow(clippy::too_many_arguments)]
    fn label_left(&mut self, text: &str, x: f32, y: f32, w: f32, h: f32, size: f32, rgb: u32, alpha: f32, bold: bool) {
        self.draw_text_aligned(text, x, y, w, h, size, rgb, alpha, bold, true);
    }

    fn draw_still(&mut self, still: &Still, x: f32, y: f32, w: f32, h: f32, opacity: f32) {
        let Some(t) = &self.target else {
            return;
        };
        if !self.icons.contains_key(&still.id) {
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            if let Ok(bmp) = unsafe {
                t.CreateBitmap(
                    D2D_SIZE_U {
                        width: still.width,
                        height: still.height,
                    },
                    Some(still.pixels.as_ptr().cast()),
                    still.width * 4,
                    &props,
                )
            } {
                if self.icons.len() >= MAX_RADIAL_ITEMS {
                    self.icons.clear();
                }
                self.icons.insert(still.id, bmp);
            }
        }
        if let Some(bmp) = self.icons.get(&still.id) {
            unsafe {
                t.DrawBitmap(
                    bmp,
                    Some(&D2D_RECT_F {
                        left: x,
                        top: y,
                        right: x + w,
                        bottom: y + h,
                    }),
                    opacity.clamp(0.0, 1.0),
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
        }
    }

    fn draw_hub_bitmap(
        &mut self,
        slot: usize,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        opacity: f32,
    ) -> bool {
        if slot >= 6 {
            return false;
        }
        let Some(t) = &self.target else {
            return false;
        };
        if self.hub_bitmaps[slot].is_none() {
            let Some(still) = decoded_hub_still(slot) else {
                return false;
            };
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let Ok(bmp) = (unsafe {
                t.CreateBitmap(
                    D2D_SIZE_U {
                        width: still.width,
                        height: still.height,
                    },
                    Some(still.pixels.as_ptr().cast()),
                    still.width * 4,
                    &props,
                )
            }) else {
                return false;
            };
            self.hub_bitmaps[slot] = Some(bmp);
        }
        if let Some(bmp) = &self.hub_bitmaps[slot] {
            unsafe {
                t.DrawBitmap(
                    bmp,
                    Some(&D2D_RECT_F {
                        left: x,
                        top: y,
                        right: x + w,
                        bottom: y + h,
                    }),
                    opacity.clamp(0.0, 1.0),
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
            true
        } else {
            false
        }
    }

    fn draw_hub_icon_at(&mut self, icon: &str, cx: f32, cy: f32, size: f32, alpha: f32) {
        let drawn = hub_icon_slot(icon)
            .is_some_and(|slot| self.draw_hub_bitmap(slot, cx - size * 0.5, cy - size * 0.5, size, size, alpha));
        if !drawn {
            draw_hub_glyph_at(self, icon, cx, cy, alpha);
        }
    }
}

fn dpi_for_point(pt: POINT) -> u32 {
    static GET_DPI_MON: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    let addr = *GET_DPI_MON.get_or_init(|| unsafe {
        let shcore =
            windows::Win32::System::LibraryLoader::LoadLibraryW(windows::core::w!("shcore.dll"))
                .ok()?;
        let proc = GetProcAddress(
            shcore,
            windows::core::PCSTR(c"GetDpiForMonitor".as_ptr().cast()),
        )?;
        Some(proc as usize)
    });
    if let Some(p) = addr {
        type GetDpiForMonitorFn = unsafe extern "system" fn(
            windows::Win32::Graphics::Gdi::HMONITOR,
            i32,
            *mut u32,
            *mut u32,
        ) -> windows::core::HRESULT;
        let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        let mut dx = 0u32;
        let mut dy = 0u32;
        let f: GetDpiForMonitorFn = unsafe { std::mem::transmute(p) };
        if unsafe { f(mon, 0, &mut dx, &mut dy) }.is_ok() && dx >= 96 {
            return dx;
        }
    }
    unsafe {
        let dc = GetDC(None);
        if !dc.0.is_null() {
            let dpi = GetDeviceCaps(Some(dc), LOGPIXELSX);
            let _ = ReleaseDC(None, dc);
            if dpi >= 96 {
                return dpi as u32;
            }
        }
    }
    96
}

fn work_area_at_point(pt: POINT) -> RECT {
    let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool() {
        mi.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    }
}

fn adaptive_frame_interval(settings: &RadialSettings) -> Duration {
    if settings.anim_speed == "instant" {
        return Duration::from_millis(16);
    }
    let (saver, ac_dc) = power_snapshot();
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    if saver || ac_dc == 1 || cores <= 4 {
        Duration::from_micros(16_666) // 60 Hz power/legacy balanced
    } else {
        Duration::from_micros(8_333) // 120 Hz on AC high-core desktop
    }
}

#[derive(Clone, Copy, Debug)]
struct ItemRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl ItemRect {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
}

fn style_is_radial(style: &str) -> bool {
    matches!(style, "iris_shutter" | "orbital_halo")
}

fn launcher_size_dip(settings: &RadialSettings) -> (f32, f32) {
    let count = settings.items.len().clamp(1, MAX_RADIAL_ITEMS) as f32;
    match settings.hub_style.as_str() {
        "iris_shutter" | "orbital_halo" => {
            let sz = f32::from(settings.radius_dip) * 2.0 + 144.0;
            (sz, sz)
        }
        "liquid_crest" => {
            let rows = count.div_euclid(2.0) + if count % 2.0 > 0.0 { 1.0 } else { 0.0 };
            (340.0, 58.0 + rows * 44.0)
        }
        "axis_crossbar" => (252.0, 44.0 + count * 42.0),
        "origami_fan" => (276.0, 56.0 + count * 38.0),
        _ => (268.0, 56.0 + count * 38.0),
    }
}

fn compute_panel_item_rects(
    style: &str,
    width_dip: f32,
    _height_dip: f32,
    count: usize,
    out: &mut Vec<ItemRect>,
) {
    out.clear();
    let n = count.min(MAX_RADIAL_ITEMS);
    if n == 0 {
        return;
    }
    match style {
        "liquid_crest" => {
            let pad = 14.0;
            let gap = 8.0;
            let col_w = (width_dip - pad * 2.0 - gap) * 0.5;
            for i in 0..n {
                let col = (i % 2) as f32;
                let row = (i / 2) as f32;
                out.push(ItemRect {
                    x: pad + col * (col_w + gap),
                    y: 48.0 + row * 44.0,
                    w: col_w,
                    h: 36.0,
                });
            }
        }
        "axis_crossbar" => {
            for i in 0..n {
                out.push(ItemRect {
                    x: 12.0,
                    y: 34.0 + i as f32 * 42.0,
                    w: width_dip - 24.0,
                    h: 36.0,
                });
            }
        }
        "ribbon_fader" => {
            for i in 0..n {
                out.push(ItemRect {
                    x: 34.0,
                    y: 46.0 + i as f32 * 38.0,
                    w: width_dip - 48.0,
                    h: 32.0,
                });
            }
        }
        _ => {
            for i in 0..n {
                out.push(ItemRect {
                    x: 14.0,
                    y: 46.0 + i as f32 * 38.0,
                    w: width_dip - 28.0,
                    h: 32.0,
                });
            }
        }
    }
}

struct WheelSim {
    open_x: i32,
    open_y: i32,
    width_px: i32,
    height_px: i32,
    width_dip: f32,
    height_dip: f32,
    scale: f32,
    opened_at: Instant,
    last_tick: Instant,
    last_draw: Instant,
    bloom: Spring,
    opacity: Spring,
    spot_angle: f32,
    spot_vel: f32,
    spot_alpha: Spring,
    item_scales: Vec<Spring>,
    item_rects: Vec<ItemRect>,
    hovered: Option<usize>,
    dwell_started: Option<Instant>,
    ripple: Option<(usize, f32)>,
    closing: bool,
    close_started: Option<Instant>,
    settled: bool,
}

impl WheelSim {
    #[allow(clippy::too_many_arguments)]
    fn new(
        origin_x: i32,
        origin_y: i32,
        width_px: i32,
        height_px: i32,
        width_dip: f32,
        height_dip: f32,
        scale: f32,
        count: usize,
        instant_motion: bool,
    ) -> Self {
        let now = Instant::now();
        let initial = if instant_motion { 1.0 } else { 0.56 };
        let initial_alpha = if instant_motion { 1.0 } else { 0.0 };
        Self {
            open_x: origin_x,
            open_y: origin_y,
            width_px,
            height_px,
            width_dip,
            height_dip,
            scale,
            opened_at: now,
            last_tick: now,
            last_draw: now - Duration::from_millis(20),
            bloom: Spring::new(initial),
            opacity: Spring::new(initial_alpha),
            spot_angle: -FRAC_PI_2,
            spot_vel: 0.0,
            spot_alpha: Spring::new(0.0),
            item_scales: (0..count)
                .map(|_| Spring::new(if instant_motion { 1.0 } else { 0.2 }))
                .collect(),
            item_rects: Vec::with_capacity(count.min(MAX_RADIAL_ITEMS)),
            hovered: None,
            dwell_started: None,
            ripple: None,
            closing: false,
            close_started: None,
            settled: instant_motion,
        }
    }
}

fn chamfer_rect_pts(x: f32, y: f32, w: f32, h: f32, cut: f32) -> [windows_numerics::Vector2; 6] {
    let c = cut.min(w * 0.3).min(h * 0.3);
    [
        windows_numerics::Vector2 { X: x + c, Y: y },
        windows_numerics::Vector2 { X: x + w, Y: y },
        windows_numerics::Vector2 { X: x + w, Y: y + h - c },
        windows_numerics::Vector2 { X: x + w - c, Y: y + h },
        windows_numerics::Vector2 { X: x, Y: y + h },
        windows_numerics::Vector2 { X: x, Y: y + c },
    ]
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct HubPalette {
    pub surface_top: u32,
    pub surface_bot: u32,
    pub rim: u32,
    pub accent: u32,
    pub scrim_alpha: f32,
    pub border_alpha: f32,
    pub is_light: bool,
}

/// Ensures any manual taskbar/accent color stays crisp and luminous on dark obsidian glass.
pub(crate) fn clamp_readable_accent(rgb: u32) -> u32 {
    let base = rgb & 0x00FF_FFFF;
    let r = ((base >> 16) & 0xFF) as f32 / 255.0;
    let g = ((base >> 8) & 0xFF) as f32 / 255.0;
    let b = (base & 0xFF) as f32 / 255.0;
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let d = max_c - min_c;
    if d < 0.04 {
        return if max_c < 0.72 { 0xE6C37A } else { base };
    }
    if max_c >= 0.72 {
        return base;
    }
    let h = if max_c == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max_c == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    let s = (d / max_c.max(0.01)).clamp(0.35, 0.72);
    let v = 0.92f32;
    let c = v * s;
    let x = c * (1.0 - ((h % 2.0) - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let p = |n: f32| (((n + m) * 255.0).round() as u32).min(0xFF);
    (p(r1) << 16) | (p(g1) << 8) | p(b1)
}

pub(crate) fn resolve_hub_palette(
    wallpaper_rgb: u32,
    accent_override: u32,
    is_light: bool,
) -> HubPalette {
    let tint_src = if (accent_override & 0x00FF_FFFF) != 0 {
        accent_override & 0x00FF_FFFF
    } else {
        wallpaper_rgb & 0x00FF_FFFF
    };
    let wr = ((tint_src >> 16) & 0xFF) as f32;
    let wg = ((tint_src >> 8) & 0xFF) as f32;
    let wb = (tint_src & 0xFF) as f32;
    let max_c = wr.max(wg).max(wb);
    let min_c = wr.min(wg).min(wb);
    let chroma = max_c - min_c;
    let avg = (wr + wg + wb) / 3.0;
    let sat = (chroma / max_c.max(24.0)).clamp(0.0, 1.0);
    let hr = (avg + (wr - avg) * 2.4).clamp(0.0, 255.0);
    let hg = (avg + (wg - avg) * 2.4).clamp(0.0, 255.0);
    let hb = (avg + (wb - avg) * 2.4).clamp(0.0, 255.0);
    let hmax = hr.max(hg).max(hb).max(1.0);
    let nr = (hr / hmax) * 255.0;
    let ng = (hg / hmax) * 255.0;
    let nb = (hb / hmax) * 255.0;
    let tint_w = (sat * 1.65).clamp(0.0, 1.0);
    let neutral = (1.0 - tint_w) * (avg / 255.0);
    let pack = |r: f32, g: f32, b: f32| -> u32 {
        (((r.round() as u32).min(0xFF)) << 16)
            | (((g.round() as u32).min(0xFF)) << 8)
            | (b.round() as u32).min(0xFF)
    };
    let surface_top = pack(
        (14.0 + 14.0 * neutral + nr * 0.30 * tint_w).min(0x5E as f32),
        (14.0 + 14.0 * neutral + ng * 0.30 * tint_w).min(0x5E as f32),
        (16.0 + 14.0 * neutral + nb * 0.30 * tint_w).min(0x5E as f32),
    );
    let surface_bot = pack(
        (9.0 + 9.0 * neutral + nr * 0.22 * tint_w).min(0x42 as f32),
        (9.0 + 9.0 * neutral + ng * 0.22 * tint_w).min(0x42 as f32),
        (11.0 + 9.0 * neutral + nb * 0.22 * tint_w).min(0x42 as f32),
    );
    let rim = pack(
        (nr * tint_w + avg * (1.0 - tint_w)) * 0.62 + 255.0 * 0.38,
        (ng * tint_w + avg * (1.0 - tint_w)) * 0.62 + 255.0 * 0.38,
        (nb * tint_w + avg * (1.0 - tint_w)) * 0.62 + 255.0 * 0.38,
    );
    let accent = if (accent_override & 0x00FF_FFFF) != 0 {
        clamp_readable_accent(accent_override)
    } else if (wallpaper_rgb & 0x00FF_FFFF) != 0 {
        crate::widget_render::adaptive_accent(wallpaper_rgb)
    } else {
        0xE6C37A
    };
    HubPalette {
        surface_top,
        surface_bot,
        rim,
        accent,
        scrim_alpha: if is_light { 0.90 } else { 0.82 },
        border_alpha: if is_light { 0.72 } else { 0.56 },
        is_light,
    }
}

fn max_rgb_delta(a: u32, b: u32) -> u8 {
    let dr = (((a >> 16) & 0xFF) as i32 - ((b >> 16) & 0xFF) as i32).unsigned_abs() as u8;
    let dg = (((a >> 8) & 0xFF) as i32 - ((b >> 8) & 0xFF) as i32).unsigned_abs() as u8;
    let db = ((a & 0xFF) as i32 - (b & 0xFF) as i32).unsigned_abs() as u8;
    dr.max(dg).max(db)
}

#[allow(clippy::too_many_arguments)]
fn draw_panel_scene(
    canvas: &mut PremulCanvas,
    dib: &LayeredDib,
    settings: &RadialSettings,
    icons: &mut IconCache,
    sim: &mut WheelSim,
    dwell_progress: f32,
    active_hub_label: Option<&str>,
    pal: HubPalette,
) {
    let style = settings.hub_style.as_str();
    let count = settings.items.len().min(MAX_RADIAL_ITEMS);
    compute_panel_item_rects(style, sim.width_dip, sim.height_dip, count, &mut sim.item_rects);
    if !canvas.begin(dib, sim.scale) {
        return;
    }
    let w = sim.width_dip;
    let h = sim.height_dip;
    let global_a = sim.opacity.value.clamp(0.0, 1.0);
    let glass_a = (f32::from(settings.glass_opacity) / 100.0) * global_a;
    let title = active_hub_label.unwrap_or("Vespera Hub");
    let hov_idx = sim.hovered;
    let bg_a = pal.scrim_alpha.max(0.84) * glass_a;

    match style {
        "axis_crossbar" => {
            canvas.fill_rounded_rect(4.0, 2.0, w - 8.0, h - 4.0, 14.0, pal.surface_bot, pal.scrim_alpha * 0.85 * global_a);
            canvas.stroke_rounded_rect(4.0, 2.0, w - 8.0, h - 4.0, 14.0, pal.rim, pal.border_alpha * 0.7 * global_a, 1.0);
            canvas.line(24.0, 26.0, w - 24.0, 26.0, pal.rim, 0.30 * global_a, 1.0);
            canvas.label_left(title, 20.0, 4.0, w - 40.0, 20.0, 11.0, 0xFFFFFF, 0.94 * global_a, true);
        }
        "constellation" => {
            canvas.fill_rounded_rect(4.0, 2.0, w - 8.0, h - 4.0, 14.0, pal.surface_bot, pal.scrim_alpha * 0.80 * global_a);
            let anchor_x = w - 10.0;
            let anchor_y = h * 0.5;
            for r in &sim.item_rects {
                canvas.line(anchor_x, anchor_y, r.x + r.w - 4.0, r.y + r.h * 0.5, pal.rim, 0.24 * global_a, 0.8);
            }
            canvas.fill_circle(anchor_x, anchor_y, 2.5, pal.accent, 0.90 * global_a);
            canvas.label_left(title, 18.0, 12.0, w - 40.0, 22.0, 11.5, 0xFFFFFF, 0.96 * global_a, true);
        }
        "origami_fan" => {
            let outer = chamfer_rect_pts(2.0, 2.0, w - 4.0, h - 4.0, 14.0);
            canvas.fill_polygon(&outer, pal.surface_bot, bg_a);
            canvas.stroke_polygon(&outer, pal.rim, pal.border_alpha * global_a, 1.1);
            canvas.line(18.0, 38.0, w - 18.0, 38.0, pal.accent, 0.42 * global_a, 1.0);
            canvas.label_left(title, 18.0, 11.0, w - 76.0, 22.0, 12.0, 0xFFFFFF, 0.96 * global_a, true);
            canvas.label("FAN", w - 58.0, 11.0, 42.0, 22.0, 9.5, pal.accent, 0.92 * global_a, true);
        }
        "monolith_slab" => {
            let outer = chamfer_rect_pts(2.0, 2.0, w - 4.0, h - 4.0, 8.0);
            canvas.fill_polygon(&outer, pal.surface_bot, bg_a);
            canvas.stroke_polygon(&outer, pal.rim, pal.border_alpha * global_a, 1.0);
            canvas.label_left(title, 16.0, 10.0, w - 82.0, 24.0, 12.0, 0xFFFFFF, 0.96 * global_a, true);
            let idx_tag = format!("{:02} / {:02}", hov_idx.map_or(1, |i| i + 1), count.max(1));
            canvas.label(&idx_tag, w - 68.0, 10.0, 52.0, 24.0, 9.5, pal.accent, 0.92 * global_a, true);
        }
        "vernier_scale" => {
            canvas.fill_rounded_rect(2.0, 2.0, w - 4.0, h - 4.0, 12.0, pal.surface_bot, bg_a);
            canvas.stroke_rounded_rect(2.0, 2.0, w - 4.0, h - 4.0, 12.0, pal.rim, pal.border_alpha * global_a, 1.0);
            let mut ty = 46.0;
            let mut tick = 0u32;
            while ty < h - 12.0 {
                let len = if tick % 5 == 0 { 9.0 } else { 4.5 };
                canvas.line(w - 4.0 - len, ty, w - 4.0, ty, pal.accent, if tick % 5 == 0 { 0.62 } else { 0.24 } * global_a, 0.9);
                ty += 7.6;
                tick += 1;
            }
            canvas.label_left(title, 16.0, 10.0, w - 92.0, 24.0, 12.0, 0xFFFFFF, 0.96 * global_a, true);
            let mm = format!("{:.1} mm", hov_idx.map_or(0, |i| i + 1) as f32 * 12.5);
            canvas.label(&mm, w - 76.0, 10.0, 58.0, 24.0, 9.5, pal.accent, 0.92 * global_a, true);
        }
        "chrono_bezel" => {
            canvas.fill_rounded_rect(2.0, 2.0, w - 4.0, h - 4.0, 14.0, pal.surface_bot, bg_a);
            canvas.stroke_rounded_rect(2.0, 2.0, w - 4.0, h - 4.0, 14.0, pal.rim, pal.border_alpha * global_a, 1.0);
            canvas.line(14.0, 38.0, w - 14.0, 38.0, pal.rim, 0.20 * global_a, 1.0);
            for t in 0..8 {
                let ty = 48.0 + t as f32 * ((h - 62.0) / 7.0);
                canvas.line(w - 8.0, ty, w - 3.0, ty, pal.accent, 0.48 * global_a, 1.0);
            }
            let deg = format!("{:03}\u{00B0}", hov_idx.map_or(0, |i| i * 32));
            canvas.label_left(title, 16.0, 10.0, w - 76.0, 24.0, 12.0, 0xFFFFFF, 0.96 * global_a, true);
            canvas.label(&deg, w - 58.0, 10.0, 44.0, 24.0, 9.5, pal.accent, 0.94 * global_a, true);
        }
        "liquid_crest" => {
            canvas.fill_rounded_rect(2.0, 2.0, w - 4.0, h - 4.0, 18.0, pal.surface_bot, bg_a);
            canvas.line(22.0, 3.0, w - 22.0, 3.0, pal.accent, 0.45 * global_a, 1.0);
            canvas.stroke_rounded_rect(2.0, 2.0, w - 4.0, h - 4.0, 18.0, pal.rim, pal.border_alpha * global_a, 1.0);
            canvas.draw_hub_icon_at("vespera", 24.0, 24.0, 18.0, global_a);
            canvas.label_left(title, 40.0, 12.0, w - 110.0, 24.0, 12.0, 0xFFFFFF, 0.96 * global_a, true);
            let cnt = format!("{count} items");
            canvas.label(&cnt, w - 72.0, 12.0, 56.0, 24.0, 9.5, 0xE0E0E5, 0.82 * global_a, false);
        }
        "ribbon_fader" => {
            canvas.fill_rounded_rect(2.0, 2.0, w - 4.0, h - 4.0, 12.0, pal.surface_bot, bg_a);
            canvas.stroke_rounded_rect(2.0, 2.0, w - 4.0, h - 4.0, 12.0, pal.rim, pal.border_alpha * global_a, 1.0);
            canvas.line(18.0, 46.0, 18.0, h - 16.0, pal.rim, 0.20 * global_a, 2.0);
            if let Some(hi) = hov_idx.and_then(|i| sim.item_rects.get(i)) {
                canvas.line(18.0, 46.0, 18.0, hi.y + hi.h * 0.5, pal.accent, 0.88 * global_a, 2.0);
                canvas.fill_rounded_rect(12.0, hi.y + hi.h * 0.5 - 5.0, 12.0, 10.0, 3.0, pal.accent, 0.94 * global_a);
            }
            canvas.label_left(title, 34.0, 10.0, w - 92.0, 24.0, 12.0, 0xFFFFFF, 0.96 * global_a, true);
            let ch = format!("CH {:02}", hov_idx.map_or(1, |i| i + 1));
            canvas.label(&ch, w - 62.0, 10.0, 46.0, 24.0, 9.5, pal.accent, 0.92 * global_a, true);
        }
        _ => {
            canvas.fill_rounded_rect(2.0, 2.0, w - 4.0, h - 4.0, 14.0, pal.surface_bot, bg_a);
            canvas.stroke_rounded_rect(2.0, 2.0, w - 4.0, h - 4.0, 14.0, pal.rim, pal.border_alpha * global_a, 1.0);
            canvas.label_left(title, 16.0, 10.0, w - 32.0, 24.0, 12.0, 0xFFFFFF, 0.96 * global_a, true);
        }
    }

    for (i, item) in settings.items.iter().take(count).enumerate() {
        let Some(&r) = sim.item_rects.get(i) else {
            continue;
        };
        let is_hov = hov_idx == Some(i);
        match style {
            "monolith_slab" => {
                canvas.fill_rounded_rect(r.x, r.y, r.w, r.h, 5.0, if is_hov { pal.surface_top } else { pal.surface_bot }, if is_hov { 0.95 * global_a } else { 0.78 * global_a });
                canvas.line(r.x + 2.0, r.y + r.h * 0.5, r.x + r.w - 2.0, r.y + r.h * 0.5, 0x000000, 0.45 * global_a, 0.9);
                canvas.stroke_rounded_rect(r.x, r.y, r.w, r.h, 5.0, if is_hov { pal.accent } else { pal.rim }, if is_hov { 0.85 } else { 0.16 } * global_a, 1.0);
            }
            "constellation" => {
                canvas.fill_rounded_rect(r.x, r.y, r.w, r.h, r.h * 0.5, if is_hov { pal.surface_top } else { pal.surface_bot }, if is_hov { 0.94 } else { 0.82 } * global_a);
                canvas.stroke_rounded_rect(r.x, r.y, r.w, r.h, r.h * 0.5, if is_hov { pal.accent } else { pal.rim }, if is_hov { 0.88 } else { 0.24 } * global_a, 1.0);
            }
            "axis_crossbar" => {
                if is_hov {
                    canvas.fill_rounded_rect(r.x, r.y, r.w, r.h, 10.0, pal.surface_top, 0.90 * global_a);
                    canvas.stroke_rounded_rect(r.x, r.y, r.w, r.h, 10.0, pal.accent, 0.78 * global_a, 1.0);
                }
            }
            _ => {
                if is_hov {
                    canvas.fill_rounded_rect(r.x, r.y, r.w, r.h, 8.0, 0xFFFFFF, 0.13 * global_a);
                    canvas.stroke_rounded_rect(r.x, r.y, r.w, r.h, 8.0, pal.accent, 0.65 * global_a, 0.9);
                } else if style == "liquid_crest" {
                    canvas.fill_rounded_rect(r.x, r.y, r.w, r.h, 8.0, 0xFFFFFF, 0.05 * global_a);
                }
            }
        }

        let icon_sz = 18.0;
        let ix = r.x + 8.0;
        let iy = r.y + (r.h - icon_sz) * 0.5;
        let row_a = if style == "axis_crossbar" && !is_hov { 0.80 * global_a } else { global_a };
        if let Some(still) = icons.get_or_load(item) {
            canvas.draw_still(&still, ix, iy, icon_sz, icon_sz, row_a);
        } else {
            let short: String = item.label.chars().take(1).collect();
            canvas.label(&short.to_uppercase(), ix, iy, icon_sz, icon_sz, 10.0, pal.accent, row_a, true);
        }

        let label_w = (r.w - 42.0 - if style == "ribbon_fader" { 20.0 } else { 0.0 }).max(24.0);
        canvas.label_left(
            &item.label,
            r.x + 32.0,
            r.y,
            label_w,
            r.h,
            if style == "axis_crossbar" && is_hov { 12.0 } else { 11.0 },
            if is_hov { 0xFFFFFF } else { 0xEAEAEF },
            row_a,
            is_hov,
        );

        if style == "ribbon_fader" {
            for b in 0..3 {
                let bx = r.x + r.w - 22.0 + b as f32 * 5.0;
                let bh = 8.0 + if is_hov { b as f32 * 2.5 } else { 0.0 };
                canvas.fill_rounded_rect(bx, r.y + (r.h - bh) * 0.5, 3.0, bh, 1.0, if is_hov { pal.accent } else { pal.rim }, if is_hov { 0.94 } else { 0.28 } * global_a);
            }
        }

        if is_hov && dwell_progress > 0.02 {
            let bw = (r.w - 16.0).max(8.0);
            canvas.fill_rounded_rect(r.x + 8.0, r.y + r.h - 3.5, bw, 2.0, 1.0, 0xFFFFFF, 0.22 * global_a);
            canvas.fill_rounded_rect(r.x + 8.0, r.y + r.h - 3.5, (bw * dwell_progress.clamp(0.0, 1.0)).max(2.0), 2.0, 1.0, pal.accent, 0.96 * global_a);
        }
    }

    canvas.end();
}

#[allow(clippy::too_many_arguments)]
fn draw_wheel_scene(
    canvas: &mut PremulCanvas,
    dib: &LayeredDib,
    settings: &RadialSettings,
    icons: &mut IconCache,
    sim: &mut WheelSim,
    dwell_progress: f32,
    active_hub_label: Option<&str>,
    pal: HubPalette,
) {
    if !style_is_radial(&settings.hub_style) {
        draw_panel_scene(canvas, dib, settings, icons, sim, dwell_progress, active_hub_label, pal);
        return;
    }
    if !canvas.begin(dib, sim.scale) {
        return;
    }
    let cx = sim.width_dip * 0.5;
    let cy = sim.height_dip * 0.5;
    let base_r = f32::from(settings.radius_dip);
    let bloom = sim.bloom.value.clamp(0.35, 1.08);
    let ring_r = base_r * bloom;
    let global_a = sim.opacity.value.clamp(0.0, 1.0);
    let glass_a = (f32::from(settings.glass_opacity) / 100.0) * global_a;

    // Style-specific optical aperture / orbital telemetry chrome
    if settings.hub_style == "iris_shutter" {
        let ir = ring_r * 0.86;
        canvas.fill_circle(cx, cy, ir + 26.0, pal.surface_bot, pal.scrim_alpha * 0.72 * glass_a);
        canvas.stroke_circle(cx, cy, ir + 26.0, pal.accent, 0.34 * global_a, 1.0);
        canvas.stroke_circle(cx, cy, ir * 0.72, pal.rim, 0.22 * global_a, 0.9);
        for blade in 0..8 {
            let a0 = blade as f32 * (TAU / 8.0) + 0.18;
            let a1 = a0 + 0.78;
            canvas.line(
                cx + (ir * 0.72) * a0.cos(),
                cy + (ir * 0.72) * a0.sin(),
                cx + (ir + 22.0) * a1.cos(),
                cy + (ir + 22.0) * a1.sin(),
                0xFFFFFF,
                0.15 * global_a,
                0.9,
            );
        }
    } else if settings.hub_style == "orbital_halo" {
        canvas.stroke_circle(cx, cy, ring_r + 2.0, pal.accent, 0.38 * global_a, 1.0);
        canvas.stroke_circle(cx, cy, (ring_r * 0.56).max(46.0), pal.rim, 0.22 * global_a, 0.8);
        for tick in 0..24 {
            let a = tick as f32 * (TAU / 24.0);
            let r_in = ring_r - if tick % 3 == 0 { 8.0 } else { 4.0 };
            canvas.line(
                cx + r_in * a.cos(),
                cy + r_in * a.sin(),
                cx + (ring_r + 2.0) * a.cos(),
                cy + (ring_r + 2.0) * a.sin(),
                0xFFFFFF,
                if tick % 3 == 0 { 0.34 } else { 0.14 } * global_a,
                0.8,
            );
        }
    }

    // Frameless, zero-circle floating Liquid-Glass squircle tiles.
    let count = settings.items.len().min(MAX_RADIAL_ITEMS);
    if count > 0 {
        for (i, item) in settings.items.iter().take(count).enumerate() {
            let angle = node_angle_rad(i, count);
            let pop = sim
                .item_scales
                .get(i)
                .map(|s| s.value)
                .unwrap_or(1.0)
                .clamp(0.0, 1.32);
            let is_hov = sim.hovered == Some(i);
            let pull = if is_hov { 6.0 } else { 0.0 };
            let nx = cx + (ring_r + pull) * angle.cos();
            let ny = cy + (ring_r + pull) * angle.sin();
            let tile_sz = 48.0 * pop;
            let rad = 12.0 * pop;
            let x = nx - tile_sz * 0.5;
            let y = ny - tile_sz * 0.5;

            canvas.fill_rounded_rect(
                x - 3.0,
                y - 2.0,
                tile_sz + 6.0,
                tile_sz + 8.0,
                rad + 3.0,
                0x000000,
                if is_hov { 0.34 * global_a } else { 0.22 * global_a },
            );
            canvas.fill_rounded_rect(
                x,
                y,
                tile_sz,
                tile_sz,
                rad,
                if is_hov { pal.surface_top } else { pal.surface_bot },
                if is_hov { 0.95 * global_a } else { pal.scrim_alpha.max(0.82) * glass_a },
            );
            canvas.line(
                x + rad * 0.65,
                y + 1.0,
                x + tile_sz - rad * 0.65,
                y + 1.0,
                0xFFFFFF,
                if is_hov { 0.38 * global_a } else { 0.16 * global_a },
                1.0,
            );
            canvas.stroke_rounded_rect(
                x,
                y,
                tile_sz,
                tile_sz,
                rad,
                if is_hov { pal.accent } else { pal.rim },
                if is_hov { 0.90 * global_a } else { pal.border_alpha * global_a },
                if is_hov { 1.4 } else { 1.0 },
            );

            let icon_s = 25.0 * pop;
            let icon_y = ny - icon_s * 0.5 - if is_hov && dwell_progress > 0.02 { 1.5 } else { 0.0 };
            if let Some(still) = icons.get_or_load(item) {
                canvas.draw_still(&still, nx - icon_s * 0.5, icon_y, icon_s, icon_s, global_a);
            } else {
                let short: String = item.label.chars().take(2).collect();
                canvas.label(&short.to_uppercase(), x, y, tile_sz, tile_sz, 12.0 * pop, 0xF5F5F5, global_a, true);
            }

            if is_hov && dwell_progress > 0.02 {
                let bar_w = (tile_sz - 16.0).max(8.0);
                let bar_x = x + (tile_sz - bar_w) * 0.5;
                let bar_y = y + tile_sz - 5.5;
                canvas.fill_rounded_rect(bar_x, bar_y, bar_w, 2.4, 1.2, 0xFFFFFF, 0.20 * global_a);
                let fill_w = (bar_w * dwell_progress.clamp(0.0, 1.0)).max(2.4);
                canvas.fill_rounded_rect(bar_x, bar_y, fill_w, 2.4, 1.2, pal.accent, 0.94 * global_a);
            }

            if let Some((r_idx, prog)) = sim.ripple {
                if r_idx == i {
                    let grow = prog * 13.0;
                    canvas.stroke_rounded_rect(
                        x - grow,
                        y - grow,
                        tile_sz + grow * 2.0,
                        tile_sz + grow * 2.0,
                        rad + grow * 0.4,
                        0xFFFFFF,
                        (1.0 - prog) * 0.88,
                        1.8,
                    );
                }
            }

            if pop > 0.72 {
                let lbl_alpha = if is_hov { 0.98 * global_a } else { 0.82 * global_a };
                let lbl_y = y + tile_sz + 5.0;
                if lbl_y + 14.0 < sim.height_dip - 4.0 {
                    canvas.label(
                        &item.label,
                        nx - 48.0,
                        lbl_y,
                        96.0,
                        14.0,
                        9.5,
                        if is_hov { 0xFFFFFF } else { 0xD2D2D2 },
                        lbl_alpha,
                        is_hov,
                    );
                }
            }
        }
    }

    if let Some(item) = sim.hovered.and_then(|i| settings.items.get(i)) {
        let pill_w = 116.0;
        let pill_h = 28.0;
        let px = cx - pill_w * 0.5;
        let py = cy - pill_h * 0.5;
        canvas.fill_rounded_rect(px, py, pill_w, pill_h, 8.0, pal.surface_bot, 0.92 * global_a);
        canvas.stroke_rounded_rect(px, py, pill_w, pill_h, 8.0, pal.accent, 0.58 * global_a, 1.0);
        canvas.label(&item.label, px + 8.0, py, pill_w - 16.0, pill_h, 10.5, 0xFFFFFF, 0.98 * global_a, true);
    } else if let Some(name) = active_hub_label {
        let pill_w = 116.0;
        let pill_h = 28.0;
        let px = cx - pill_w * 0.5;
        let py = cy - pill_h * 0.5;
        canvas.fill_rounded_rect(px, py, pill_w, pill_h, 8.0, 0x0D0D0D, 0.84 * global_a);
        canvas.stroke_rounded_rect(px, py, pill_w, pill_h, 8.0, 0xFFFFFF, 0.24 * global_a, 1.0);
        canvas.label(name, px + 8.0, py, pill_w - 16.0, pill_h, 10.5, 0xFFFFFF, 0.88 * global_a, true);
    } else {
        canvas.fill_rounded_rect(cx - 3.5, cy - 3.5, 7.0, 7.0, 2.0, 0xFFFFFF, 0.30 * global_a);
    }

    canvas.end();
}

/// Renders an offscreen PNG snapshot of the open hub launcher for verification.
pub fn render_radial_preview_png(
    settings: &RadialSettings,
    hovered_index: Option<usize>,
    dwell_progress: f32,
    path: &Path,
) -> Result<()> {
    let (width_dip, height_dip) = launcher_size_dip(settings);
    let scale = 1.5f32;
    let width_px = (width_dip * scale).round() as i32;
    let height_px = (height_dip * scale).round() as i32;
    let dib = LayeredDib::new(width_px, height_px)
        .ok_or_else(|| Error::new("create radial preview DIB"))?;
    let mut canvas = PremulCanvas::new();
    let mut icons = IconCache::with_capacity(MAX_RADIAL_ITEMS);
    let mut sim = WheelSim::new(0, 0, width_px, height_px, width_dip, height_dip, scale, settings.items.len(), true);
    sim.hovered = hovered_index;
    if let Some(i) = hovered_index {
        sim.spot_angle = node_angle_rad(i, settings.items.len().max(1));
        sim.spot_alpha.snap(1.0);
        if let Some(s) = sim.item_scales.get_mut(i) {
            s.snap(1.22);
        }
    }
    draw_wheel_scene(
        &mut canvas,
        &dib,
        settings,
        &mut icons,
        &mut sim,
        dwell_progress,
        None,
        resolve_hub_palette(0, 0, false),
    );

    let mut out = dib.copy_bgra();
    for y in 0..height_px as usize {
        for x in 0..width_px as usize {
            let idx = (y * width_px as usize + x) * 4;
            let a = f32::from(out[idx + 3]) / 255.0;
            let inv = 1.0 - a;
            let gx = x as f32 / width_px as f32;
            let gy = y as f32 / height_px as f32;
            let bg_r = 16.0 + gx * 14.0;
            let bg_g = 20.0 + (1.0 - gy) * 16.0;
            let bg_b = 26.0 + gy * 18.0;
            out[idx] = (f32::from(out[idx]) + bg_b * inv).clamp(0.0, 255.0) as u8;
            out[idx + 1] = (f32::from(out[idx + 1]) + bg_g * inv).clamp(0.0, 255.0) as u8;
            out[idx + 2] = (f32::from(out[idx + 2]) + bg_r * inv).clamp(0.0, 255.0) as u8;
            out[idx + 3] = 255;
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Error::new(format!("radial PNG folder: {e}")))?;
    }
    save_png_from_bgra(
        &out,
        width_px as u32,
        height_px as u32,
        path,
        width_px as u32,
        height_px as u32,
    )
}

pub fn rects_overlap(a: RECT, b: RECT) -> bool {
    a.right > a.left
        && a.bottom > a.top
        && b.right > b.left
        && b.bottom > b.top
        && a.left < b.right
        && b.left < a.right
        && a.top < b.bottom
        && b.top < a.bottom
}

fn trigger_should_hide(
    hide_in_fullscreen: bool,
    hide_on_overlap: bool,
    fullscreen: bool,
    overlapped: bool,
) -> bool {
    (hide_in_fullscreen && fullscreen) || (hide_on_overlap && overlapped)
}

unsafe fn window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 64];
    let len = GetClassNameW(hwnd, &mut buf);
    if len <= 0 {
        return String::new();
    }
    crate::strings::to_utf8_lossy(&buf[..len as usize])
}

fn is_excluded_radial_visibility_class(class: &str) -> bool {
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
            | "Windows.UI.Input.InputSite.WindowClass"
            | "Windows.UI.Composition.DesktopWindowContentBridge"
            | "Shell_InputSwitchDismissOverlay"
            | "Shell_LightDismissOverlay"
            | "#32768"
            | "tooltips_class32"
    )
}

fn enumerate_monitor_work_areas() -> Vec<(HMONITOR, RECT, u32)> {
    unsafe extern "system" fn cb(
        hmon: HMONITOR,
        _dc: HDC,
        _rc: *mut RECT,
        lp: LPARAM,
    ) -> windows::core::BOOL {
        let out = &mut *(lp.0 as *mut Vec<(HMONITOR, RECT, u32)>);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let center = POINT {
                x: (mi.rcWork.left + mi.rcWork.right) / 2,
                y: (mi.rcWork.top + mi.rcWork.bottom) / 2,
            };
            out.push((hmon, mi.rcWork, dpi_for_point(center)));
        }
        true.into()
    }
    let mut list = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(cb),
            LPARAM(&mut list as *mut Vec<(HMONITOR, RECT, u32)> as isize),
        );
    }
    if list.is_empty() {
        let pt = POINT { x: 200, y: 200 };
        let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        list.push((mon, work_area_at_point(pt), dpi_for_point(pt)));
    }
    list
}

#[cfg(test)]
fn compute_trigger_rect_for_hubs(work: RECT, edge: &str, scale: f32, hub_count: usize) -> RECT {
    let s = scale.max(0.5);
    let count = hub_count.max(1) as f32;
    let dip_h = count * HUB_TILE_DIP + (count - 1.0).max(0.0) * HUB_GAP_DIP;
    let px_w = (HUB_TILE_DIP * s).round() as i32;
    let px_h = (dip_h * s).round() as i32;
    let pad = (HUB_PAD_DIP * s).round() as i32;
    let mid_y = work.top + (work.bottom - work.top - px_h) / 2;
    let (x, y) = match edge {
        "left" => (work.left + pad, mid_y),
        "bottom-right" => (work.right - px_w - pad, work.bottom - px_h - pad),
        "top-right" => (work.right - px_w - pad, work.top + pad),
        _ => (work.right - px_w - pad, mid_y),
    };
    RECT {
        left: x,
        top: y,
        right: x + px_w,
        bottom: y + px_h,
    }
}

fn compute_trigger_layout(
    work: RECT,
    edge: &str,
    style: &str,
    scale: f32,
    hub_count: usize,
) -> TriggerLayout {
    let s = scale.max(0.5);
    let n = hub_count.max(1);
    let nf = n as f32;
    let is_left = edge == "left";
    let pad_dip = HUB_PAD_DIP;

    let (width_dip, height_dip, x_px, y_px, slots) = match style {
        "liquid_crest" => {
            let w = nf * 54.0 + 82.0;
            let h = 56.0;
            let pw = (w * s).round() as i32;
            let x = work.left + (work.right - work.left - pw) / 2;
            let y = work.top + (8.0 * s).round() as i32;
            let slots = (0..n)
                .map(|i| TriggerSlot {
                    x_dip: 60.0 + i as f32 * 54.0,
                    y_dip: 5.0,
                    w_dip: 46.0,
                    h_dip: 46.0,
                })
                .collect();
            (w, h, x, y, slots)
        }
        "axis_crossbar" => {
            let w = nf * 62.0 + 30.0;
            let h = 62.0;
            let pw = (w * s).round() as i32;
            let x = work.left + (work.right - work.left - pw) / 2;
            let y = work.top + (14.0 * s).round() as i32;
            let slots = (0..n)
                .map(|i| TriggerSlot {
                    x_dip: 15.0 + i as f32 * 62.0,
                    y_dip: 5.0,
                    w_dip: 52.0,
                    h_dip: 52.0,
                })
                .collect();
            (w, h, x, y, slots)
        }
        "origami_fan" => {
            let w = (nf * 54.0 + 30.0).max(300.0);
            let h = 106.0;
            let pw = (w * s).round() as i32;
            let ph = (h * s).round() as i32;
            let pad = (pad_dip * s).round() as i32;
            let x = if is_left {
                work.left + pad
            } else {
                work.right - pw - pad
            };
            let y = work.bottom - ph - pad;
            let span = (w - 30.0) / nf;
            let slots = (0..n)
                .map(|i| {
                    let frac = if n > 1 {
                        i as f32 / (n - 1) as f32
                    } else {
                        0.5
                    };
                    let arc_lift = (frac * PI).sin() * 14.0;
                    TriggerSlot {
                        x_dip: 15.0 + i as f32 * span,
                        y_dip: 42.0 - arc_lift,
                        w_dip: span.min(52.0) - 2.0,
                        h_dip: 52.0,
                    }
                })
                .collect();
            (w, h, x, y, slots)
        }
        "orbital_halo" => {
            let w = 98.0;
            let h = nf * 66.0 + 24.0;
            let pw = (w * s).round() as i32;
            let ph = (h * s).round() as i32;
            let pad = (10.0 * s).round() as i32;
            let x = if is_left {
                work.left + pad
            } else {
                work.right - pw - pad
            };
            let y = work.top + (work.bottom - work.top - ph) / 2;
            let slots = (0..n)
                .map(|i| {
                    let frac = if n > 1 {
                        i as f32 / (n - 1) as f32
                    } else {
                        0.5
                    };
                    let bulge = (frac * PI).sin() * 24.0;
                    let sx = if is_left {
                        8.0 + bulge
                    } else {
                        w - 58.0 - bulge
                    };
                    TriggerSlot {
                        x_dip: sx,
                        y_dip: 12.0 + i as f32 * 66.0 + 8.0,
                        w_dip: 50.0,
                        h_dip: 50.0,
                    }
                })
                .collect();
            (w, h, x, y, slots)
        }
        "constellation" => {
            let w = 82.0;
            let h = nf * 66.0 + 20.0;
            let pw = (w * s).round() as i32;
            let ph = (h * s).round() as i32;
            let pad = (12.0 * s).round() as i32;
            let x = if is_left {
                work.left + pad
            } else {
                work.right - pw - pad
            };
            let y = work.top + (work.bottom - work.top - ph) / 2;
            let slots = (0..n)
                .map(|i| {
                    let jitter = if i % 2 == 0 { 20.0 } else { 8.0 };
                    let sx = if is_left { jitter } else { w - 50.0 - jitter };
                    TriggerSlot {
                        x_dip: sx,
                        y_dip: 10.0 + i as f32 * 66.0 + 8.0,
                        w_dip: 50.0,
                        h_dip: 50.0,
                    }
                })
                .collect();
            (w, h, x, y, slots)
        }
        "iris_shutter" => {
            let w = 70.0;
            let h = nf * 64.0 + 16.0;
            let pw = (w * s).round() as i32;
            let ph = (h * s).round() as i32;
            let pad = (pad_dip * s).round() as i32;
            let x = if is_left {
                work.left + pad
            } else {
                work.right - pw - pad
            };
            let y = work.top + (work.bottom - work.top - ph) / 2;
            let slots = (0..n)
                .map(|i| TriggerSlot {
                    x_dip: 9.0,
                    y_dip: 8.0 + i as f32 * 64.0 + 6.0,
                    w_dip: 52.0,
                    h_dip: 52.0,
                })
                .collect();
            (w, h, x, y, slots)
        }
        "monolith_slab" => {
            let w = 84.0;
            let h = nf * 64.0 + 18.0;
            let pw = (w * s).round() as i32;
            let ph = (h * s).round() as i32;
            let pad = (12.0 * s).round() as i32;
            let x = if is_left {
                work.left + pad
            } else {
                work.right - pw - pad
            };
            let y = work.top + (work.bottom - work.top - ph) / 2;
            let slots = (0..n)
                .map(|i| TriggerSlot {
                    x_dip: 10.0,
                    y_dip: 9.0 + i as f32 * 64.0 + 6.0,
                    w_dip: 64.0,
                    h_dip: 52.0,
                })
                .collect();
            (w, h, x, y, slots)
        }
        "vernier_scale" => {
            let w = 88.0;
            let h = nf * 64.0 + 26.0;
            let pw = (w * s).round() as i32;
            let ph = (h * s).round() as i32;
            let pad = (12.0 * s).round() as i32;
            let x = if is_left {
                work.left + pad
            } else {
                work.right - pw - pad
            };
            let y = work.top + (work.bottom - work.top - ph) / 2;
            let slots = (0..n)
                .map(|i| TriggerSlot {
                    x_dip: if is_left { 8.0 } else { 26.0 },
                    y_dip: 13.0 + i as f32 * 64.0 + 6.0,
                    w_dip: 54.0,
                    h_dip: 52.0,
                })
                .collect();
            (w, h, x, y, slots)
        }
        "ribbon_fader" => {
            let w = 86.0;
            let h = nf * 64.0 + 26.0;
            let pw = (w * s).round() as i32;
            let ph = (h * s).round() as i32;
            let pad = (12.0 * s).round() as i32;
            let x = if is_left {
                work.left + pad
            } else {
                work.right - pw - pad
            };
            let y = work.top + (work.bottom - work.top - ph) / 2;
            let slots = (0..n)
                .map(|i| TriggerSlot {
                    x_dip: 15.0,
                    y_dip: 13.0 + i as f32 * 64.0 + 6.0,
                    w_dip: 56.0,
                    h_dip: 52.0,
                })
                .collect();
            (w, h, x, y, slots)
        }
        _ => {
            // "chrono_bezel" (default) - generous arc clearance so enlarged emblems sit comfortably inside
            let w = 88.0;
            let h = nf * 64.0 + 34.0;
            let pw = (w * s).round() as i32;
            let ph = (h * s).round() as i32;
            let pad = (8.0 * s).round() as i32;
            let x = if is_left {
                work.left + pad
            } else {
                work.right - pw - pad
            };
            let y = work.top + (work.bottom - work.top - ph) / 2;
            let slots = (0..n)
                .map(|i| {
                    let frac = if n > 1 {
                        i as f32 / (n - 1) as f32
                    } else {
                        0.5
                    };
                    let arc = (frac * PI).sin() * 10.0;
                    TriggerSlot {
                        x_dip: if is_left { 8.0 + arc } else { 26.0 - arc },
                        y_dip: 17.0 + i as f32 * 64.0 + 6.0,
                        w_dip: 54.0,
                        h_dip: 52.0,
                    }
                })
                .collect();
            (w, h, x, y, slots)
        }
    };

    let pw = (width_dip * s).round() as i32;
    let ph = (height_dip * s).round() as i32;
    let x_px = x_px.clamp(work.left, (work.right - pw).max(work.left));
    let y_px = y_px.clamp(work.top, (work.bottom - ph).max(work.top));
    TriggerLayout {
        rect: RECT {
            left: x_px,
            top: y_px,
            right: x_px + pw,
            bottom: y_px + ph,
        },
        width_dip,
        height_dip,
        slots,
    }
}

#[cfg(test)]
fn hub_index_for_y_count(cy: i32, scale: f32, hub_count: usize) -> Option<usize> {
    if cy < 0 || hub_count == 0 {
        return None;
    }
    let stride = HUB_STRIDE_DIP * scale;
    if stride <= 0.0 {
        return None;
    }
    let idx = (cy as f32 / stride).floor() as usize;
    if idx >= hub_count {
        return None;
    }
    let y_in_slot = cy as f32 - idx as f32 * stride;
    if y_in_slot <= HUB_TILE_DIP * scale {
        Some(idx)
    } else {
        None
    }
}

#[cfg(test)]
fn compute_trigger_rect(work: RECT, edge: &str, scale: f32) -> RECT {
    compute_trigger_rect_for_hubs(work, edge, scale, 1)
}

pub struct RadialOverlay {
    owner_hwnd: HWND,
    wheel_hwnd: HWND,
    triggers: Vec<TriggerInstance>,
    wheel_queue: Arc<Mutex<VecDeque<WheelInput>>>,
    trigger_queue: Arc<Mutex<VecDeque<TriggerInput>>>,
    active_hub: usize,
    active_trigger_rect: RECT,
    hover_cooldown_until: Option<Instant>,
    hover_leave: HoverLeaveTracker,
    trigger_suppressed: bool,
    trigger_suppressed_fullscreen: bool,
    trigger_suppressed_overlap: bool,
    wheel_dib: Option<LayeredDib>,
    canvas: PremulCanvas,
    icons: IconCache,
    settings: RadialSettings,
    sim: Option<WheelSim>,
    last_launch_label: String,
    launches: u64,
    wallpaper_tint_rgb: u32,
    wallpaper_is_light: bool,
    accent_override_rgb: u32,
    last_rendered_tint_rgb: u32,
}

impl Default for RadialOverlay {
    fn default() -> Self {
        Self::new()
    }
}

impl RadialOverlay {
    pub fn new() -> Self {
        Self {
            owner_hwnd: HWND::default(),
            wheel_hwnd: HWND::default(),
            triggers: Vec::new(),
            wheel_queue: Arc::new(Mutex::new(VecDeque::with_capacity(64))),
            trigger_queue: Arc::new(Mutex::new(VecDeque::with_capacity(16))),
            active_hub: 0,
            active_trigger_rect: RECT::default(),
            hover_cooldown_until: None,
            hover_leave: HoverLeaveTracker::default(),
            trigger_suppressed: false,
            trigger_suppressed_fullscreen: false,
            trigger_suppressed_overlap: false,
            wheel_dib: None,
            canvas: PremulCanvas::new(),
            icons: IconCache::with_capacity(MAX_RADIAL_ITEMS),
            settings: RadialSettings::default(),
            sim: None,
            last_launch_label: String::new(),
            launches: 0,
            wallpaper_tint_rgb: 0,
            wallpaper_is_light: false,
            accent_override_rgb: 0,
            last_rendered_tint_rgb: 0,
        }
    }

    fn current_palette(&self) -> HubPalette {
        resolve_hub_palette(
            self.wallpaper_tint_rgb,
            self.accent_override_rgb,
            self.wallpaper_is_light,
        )
    }

    pub fn set_adaptive_tint(&mut self, rgb: u32, is_light: bool) {
        let rgb = rgb & 0x00FF_FFFF;
        let light_changed = self.wallpaper_is_light != is_light;
        self.wallpaper_tint_rgb = rgb;
        self.wallpaper_is_light = is_light;
        if !self.settings.enabled {
            return;
        }
        if !light_changed && max_rgb_delta(rgb, self.last_rendered_tint_rgb) <= 5 {
            return;
        }
        self.last_rendered_tint_rgb = rgb;
        if self.settings.floating_button {
            for i in 0..self.triggers.len() {
                if !self.triggers[i].suppressed && !self.triggers[i].hwnd.0.is_null() {
                    self.render_trigger_at(i);
                }
            }
        }
        if self.is_open() {
            self.render_wheel_frame(0.0);
        }
    }

    pub fn set_accent_override(&mut self, rgb: u32) {
        let rgb = rgb & 0x00FF_FFFF;
        if self.accent_override_rgb == rgb {
            return;
        }
        self.accent_override_rgb = rgb;
        if !self.settings.enabled {
            return;
        }
        if self.settings.floating_button {
            for i in 0..self.triggers.len() {
                if !self.triggers[i].suppressed && !self.triggers[i].hwnd.0.is_null() {
                    self.render_trigger_at(i);
                }
            }
        }
        if self.is_open() {
            self.render_wheel_frame(0.0);
        }
    }

    pub fn init(&mut self, owner_hwnd: HWND, settings: &RadialSettings) -> Result<()> {
        self.owner_hwnd = owner_hwnd;
        self.apply_settings(settings);
        Ok(())
    }

    fn hub_count(&self) -> usize {
        self.settings.hubs.len().max(1)
    }

    fn select_hub(&mut self, idx: usize) {
        if self.settings.hubs.is_empty() || idx >= self.settings.hubs.len() {
            return;
        }
        if self.active_hub != idx || self.settings.items != self.settings.hubs[idx].items {
            self.active_hub = idx;
            self.settings.items = self.settings.hubs[idx].items.clone();
            self.icons.clear();
            self.canvas.release_surface_caches();
        }
    }

    fn open_hub_wheel(&mut self, tr_rect: RECT, tr_scale: f32, idx: usize) {
        self.hover_leave.reset();
        self.active_trigger_rect = tr_rect;
        self.select_hub(idx);
        let dpi_scale = dpi_for_point(POINT {
            x: (tr_rect.left + tr_rect.right) / 2,
            y: (tr_rect.top + tr_rect.bottom) / 2,
        }) as f32
            / 96.0;
        let (width_dip, height_dip) = launcher_size_dip(&self.settings);
        let width_px = (width_dip * dpi_scale).round() as i32;
        let height_px = (height_dip * dpi_scale).round() as i32;
        let gap_px = (12.0 * dpi_scale).round() as i32;
        let (center_x, center_y) = match self.settings.hub_style.as_str() {
            "liquid_crest" | "axis_crossbar" => (
                (tr_rect.left + tr_rect.right) / 2,
                tr_rect.bottom + gap_px + height_px / 2,
            ),
            "origami_fan" => (
                tr_rect.right - width_px / 2,
                tr_rect.top - gap_px - height_px / 2,
            ),
            _ => {
                let slot_cy = self
                    .triggers
                    .iter()
                    .find(|t| t.layout.rect == tr_rect)
                    .and_then(|t| t.layout.slots.get(idx))
                    .map(|sl| tr_rect.top + (sl.cy() * tr_scale).round() as i32)
                    .unwrap_or((tr_rect.top + tr_rect.bottom) / 2);
                let cx = if self.settings.floating_edge == "left" {
                    tr_rect.right + gap_px + width_px / 2
                } else {
                    tr_rect.left - gap_px - width_px / 2
                };
                (cx, slot_cy)
            }
        };
        self.open_at(center_x, center_y);
        for i in 0..self.triggers.len() {
            if !self.triggers[i].suppressed && !self.triggers[i].hwnd.0.is_null() {
                self.render_trigger_at(i);
            }
        }
    }

    pub fn apply_settings(&mut self, settings: &RadialSettings) {
        let hubs_changed = self.settings.hubs != settings.hubs;
        let items_changed = self.settings.items != settings.items;
        let style_changed = self.settings.hub_style != settings.hub_style;
        let size_changed = self.settings.hub_size_pct != settings.hub_size_pct;
        let edge_changed = self.settings.floating_edge != settings.floating_edge
            || self.settings.floating_button != settings.floating_button
            || self.settings.enabled != settings.enabled
            || style_changed
            || size_changed;
        self.settings = settings.clone();
        if !self.settings.hubs.is_empty() {
            if self.active_hub >= self.settings.hubs.len() {
                self.active_hub = 0;
            }
            self.settings.items = self.settings.hubs[self.active_hub].items.clone();
        } else {
            self.active_hub = 0;
        }
        if self.settings.launch_mode == "click" {
            if let Some(sim) = &mut self.sim {
                sim.dwell_started = None;
            }
        }
        if items_changed || hubs_changed || style_changed {
            if self.is_open() {
                self.hide_wheel();
            }
            self.icons.clear();
            self.canvas.release_surface_caches();
        }
        if !settings.enabled {
            self.trigger_suppressed = false;
            self.trigger_suppressed_fullscreen = false;
            self.trigger_suppressed_overlap = false;
            for tr in &mut self.triggers {
                tr.hovered_hub = None;
            }
            self.hide_wheel();
            self.hide_trigger();
            return;
        }
        if settings.floating_button {
            if edge_changed || hubs_changed || self.triggers.is_empty() {
                self.show_or_update_triggers();
            }
        } else {
            self.trigger_suppressed = false;
            self.trigger_suppressed_overlap = false;
            for tr in &mut self.triggers {
                tr.hovered_hub = None;
            }
            self.hide_trigger();
        }
    }

    pub fn is_suppressed_by_fullscreen(&self) -> bool {
        self.trigger_suppressed_fullscreen
    }

    pub fn refresh_trigger_geometry(&mut self) {
        if self.settings.enabled && self.settings.floating_button {
            self.show_or_update_triggers();
        }
    }

    pub fn is_open(&self) -> bool {
        self.sim.is_some()
    }

    pub fn toggle_at_cursor(&mut self) {
        if self.is_open() {
            self.begin_close();
        } else {
            self.open_at_cursor();
        }
    }

    pub fn toggle_at_cursor_checked(&mut self, own_pid: u32, exclusive_fs: bool) {
        if self.is_open() {
            self.begin_close();
            return;
        }
        if self.settings.hide_in_fullscreen {
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&mut pt) }.is_err() {
                pt = POINT { x: 200, y: 200 };
            }
            let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
            let (is_fs, _) =
                self.inspect_window_obstruction(mon, RECT::default(), own_pid, exclusive_fs, true, false);
            if is_fs {
                return;
            }
        }
        self.open_at_cursor();
    }

    pub fn sync_visibility(&mut self, own_pid: u32, exclusive_fs: bool) {
        if !self.settings.enabled {
            return;
        }
        if self.settings.floating_button {
            let live_mons = enumerate_monitor_work_areas();
            let same_mons = live_mons.len() == self.triggers.len()
                && live_mons
                    .iter()
                    .all(|m| self.triggers.iter().any(|t| t.monitor == m.0.0 as isize));
            if !same_mons {
                self.show_or_update_triggers();
            }
        }
        let need_fs = self.settings.hide_in_fullscreen;
        let mut any_fs = false;
        let mut any_overlap = false;
        let mut all_suppressed = !self.triggers.is_empty();
        let mut dirty_indices = Vec::new();

        for i in 0..self.triggers.len() {
            let tr_rect = self.triggers[i].layout.rect;
            let tr_mon = HMONITOR(self.triggers[i].monitor as *mut c_void);
            let need_overlap = self.settings.hide_on_overlap
                && self.settings.floating_button
                && tr_rect.right > tr_rect.left
                && tr_rect.bottom > tr_rect.top;
            let (is_fs, overlapped) = self.inspect_window_obstruction(
                tr_mon,
                tr_rect,
                own_pid,
                exclusive_fs,
                need_fs,
                need_overlap,
            );
            let tr_fs = self.settings.hide_in_fullscreen && is_fs;
            let tr_ov = self.settings.hide_on_overlap && overlapped;
            let should_hide = trigger_should_hide(
                self.settings.hide_in_fullscreen,
                self.settings.hide_on_overlap,
                is_fs,
                overlapped,
            );
            any_fs |= tr_fs;
            any_overlap |= tr_ov;
            all_suppressed &= should_hide;

            let tr = &mut self.triggers[i];
            tr.suppressed_fullscreen = tr_fs;
            tr.suppressed_overlap = tr_ov;
            let visible =
                !tr.hwnd.0.is_null() && unsafe { IsWindowVisible(tr.hwnd) }.as_bool();
            if should_hide {
                if !tr.suppressed || visible {
                    tr.suppressed = true;
                    tr.hovered_hub = None;
                    if !tr.hwnd.0.is_null() {
                        unsafe {
                            let _ = ShowWindow(tr.hwnd, SW_HIDE);
                        }
                    }
                    tr.dib = None;
                }
            } else if tr.suppressed || !visible {
                tr.suppressed = false;
                dirty_indices.push(i);
            }
        }

        if self.triggers.is_empty() && need_fs {
            let pt = POINT { x: 200, y: 200 };
            let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
            any_fs = self
                .inspect_window_obstruction(mon, RECT::default(), own_pid, exclusive_fs, true, false)
                .0;
        }

        let wheel_fs = if need_fs {
            if let Some(sim) = &self.sim {
                let wheel_pt = POINT {
                    x: sim.open_x + sim.width_px / 2,
                    y: sim.open_y + sim.height_px / 2,
                };
                let wheel_mon = unsafe { MonitorFromPoint(wheel_pt, MONITOR_DEFAULTTONEAREST) };
                if let Some(tr) = self.triggers.iter().find(|t| t.monitor == wheel_mon.0 as isize) {
                    tr.suppressed_fullscreen
                } else {
                    self.inspect_window_obstruction(
                        wheel_mon,
                        RECT::default(),
                        own_pid,
                        exclusive_fs,
                        true,
                        false,
                    )
                    .0
                }
            } else {
                false
            }
        } else {
            false
        };

        self.trigger_suppressed_fullscreen = any_fs;
        self.trigger_suppressed_overlap = any_overlap;
        self.trigger_suppressed = self.settings.floating_button && all_suppressed;

        if wheel_fs && self.is_open() {
            self.hide_wheel();
        }
        if !self.settings.floating_button {
            return;
        }
        for i in dirty_indices {
            self.render_trigger_at(i);
            unsafe {
                let _ = ShowWindow(self.triggers[i].hwnd, SW_SHOWNOACTIVATE);
            }
        }
    }

    fn inspect_window_obstruction(
        &self,
        target_mon: HMONITOR,
        overlap_rect: RECT,
        own_pid: u32,
        exclusive_fs: bool,
        need_fs: bool,
        need_overlap: bool,
    ) -> (bool, bool) {
        if !need_fs && !need_overlap {
            return (false, false);
        }
        let mut is_fs = false;
        let mut overlapped = false;
        unsafe {
            if need_fs {
                let fg = GetForegroundWindow();
                if exclusive_fs
                    && (fg.0.is_null()
                        || MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) == target_mon)
                {
                    is_fs = true;
                }
            }
            if (!need_fs || is_fs) && !need_overlap {
                return (is_fs, false);
            }
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let have_mi = GetMonitorInfoW(target_mon, &mut mi).as_bool();
            let work_differs = have_mi
                && (mi.rcWork.left != mi.rcMonitor.left
                    || mi.rcWork.top != mi.rcMonitor.top
                    || mi.rcWork.right != mi.rcMonitor.right
                    || mi.rcWork.bottom != mi.rcMonitor.bottom);

            let mut cur = GetTopWindow(None).ok();
            for _ in 0..256 {
                let Some(hwnd) = cur.filter(|h| !h.0.is_null()) else {
                    break;
                };
                cur = GetWindow(hwnd, GW_HWNDNEXT).ok();
                if hwnd == self.wheel_hwnd
                    || self.triggers.iter().any(|t| t.hwnd == hwnd)
                    || !IsWindowVisible(hwnd).as_bool()
                    || IsIconic(hwnd).as_bool()
                {
                    continue;
                }
                let class = window_class_name(hwnd);
                if class == "Progman"
                    || (class == "WorkerW"
                        && FindWindowExW(
                            Some(hwnd),
                            None,
                            windows::core::w!("SHELLDLL_DefView"),
                            None,
                        )
                        .is_ok())
                {
                    break;
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid == 0
                    || pid == own_pid
                    || crate::desktop::is_desktop_shell_overlay(hwnd)
                    || is_excluded_radial_visibility_class(&class)
                {
                    continue;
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
                    continue;
                }
                let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                if (ex & WS_EX_TRANSPARENT.0) != 0
                    || (ex & WS_EX_NOACTIVATE.0) != 0
                    || ((ex & WS_EX_TOOLWINDOW.0) != 0 && (ex & WS_EX_APPWINDOW.0) == 0)
                {
                    continue;
                }
                if (ex & WS_EX_LAYERED.0) != 0 {
                    let mut alpha = 255u8;
                    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
                    if GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags))
                        .is_ok()
                        && (flags.0 & LWA_ALPHA.0) != 0
                        && alpha == 0
                    {
                        continue;
                    }
                }
                let mut rect = RECT::default();
                let frame_ok = DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_EXTENDED_FRAME_BOUNDS,
                    &mut rect as *mut RECT as *mut c_void,
                    std::mem::size_of::<RECT>() as u32,
                )
                .is_ok()
                    && rect.right > rect.left
                    && rect.bottom > rect.top;
                if !frame_ok
                    && (GetWindowRect(hwnd, &mut rect).is_err()
                        || rect.right <= rect.left
                        || rect.bottom <= rect.top)
                {
                    continue;
                }
                if need_fs && !is_fs && have_mi && MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) == target_mon {
                    let covers_monitor = rect.left <= mi.rcMonitor.left + 2
                        && rect.top <= mi.rcMonitor.top + 2
                        && rect.right >= mi.rcMonitor.right - 2
                        && rect.bottom >= mi.rcMonitor.bottom - 2;
                    if covers_monitor && (work_differs || !IsZoomed(hwnd).as_bool()) {
                        is_fs = true;
                    }
                }
                if need_overlap && !overlapped && rects_overlap(rect, overlap_rect) {
                    overlapped = true;
                }
                if (!need_fs || is_fs) && (!need_overlap || overlapped) {
                    break;
                }
            }
        }
        (is_fs, overlapped)
    }

    pub fn open_at_cursor(&mut self) {
        if !self.settings.enabled || self.settings.items.is_empty() {
            return;
        }
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err() {
            pt = POINT { x: 960, y: 540 };
        }
        self.active_trigger_rect = RECT::default();
        self.open_at(pt.x, pt.y);
    }

    pub fn open_at(&mut self, screen_x: i32, screen_y: i32) {
        if !self.settings.enabled || self.settings.items.is_empty() {
            return;
        }
        if self.ensure_wheel_window().is_err() {
            return;
        }
        self.hover_leave.reset();
        let pt = POINT {
            x: screen_x,
            y: screen_y,
        };
        let dpi = dpi_for_point(pt);
        let scale = dpi as f32 / 96.0;
        let (width_dip, height_dip) = launcher_size_dip(&self.settings);
        let width_px = (width_dip * scale).round() as i32;
        let height_px = (height_dip * scale).round() as i32;
        let work = work_area_at_point(pt);
        let work_w = (work.right - work.left).max(width_px);
        let work_h = (work.bottom - work.top).max(height_px);
        let clamped_x = (screen_x - width_px / 2)
            .clamp(work.left, work.left + work_w - width_px);
        let clamped_y = (screen_y - height_px / 2)
            .clamp(work.top, work.top + work_h - height_px);

        let recreate_dib = self
            .wheel_dib
            .as_ref()
            .is_none_or(|d| d.width != width_px || d.height != height_px);
        if recreate_dib {
            self.wheel_dib = LayeredDib::new(width_px, height_px);
        }
        if let Ok(mut q) = self.wheel_queue.lock() {
            q.clear();
        }
        let instant = self.settings.anim_speed == "instant";
        let sim = WheelSim::new(
            clamped_x,
            clamped_y,
            width_px,
            height_px,
            width_dip,
            height_dip,
            scale,
            self.settings.items.len(),
            instant,
        );
        self.sim = Some(sim);
        self.render_wheel_frame(0.0);
        unsafe {
            let _ = ShowWindow(self.wheel_hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.wheel_hwnd);
        }
    }

    pub fn begin_close(&mut self) {
        if self.settings.anim_speed == "instant" {
            self.hide_wheel();
            return;
        }
        if let Some(sim) = &mut self.sim {
            sim.closing = true;
            sim.close_started.get_or_insert_with(Instant::now);
            sim.settled = false;
            sim.dwell_started = None;
        }
    }

    pub fn release_surface_caches(&mut self) {
        self.canvas.release_surface_caches();
    }

    pub fn hide_wheel(&mut self) {
        self.sim = None;
        self.active_trigger_rect = RECT::default();
        self.hover_leave.reset();
        for tr in &mut self.triggers {
            tr.hovered_hub = None;
        }
        if !self.wheel_hwnd.0.is_null() {
            unsafe {
                let _ = ShowWindow(self.wheel_hwnd, SW_HIDE);
            }
        }
        // Free backing DIB & D2D bitmaps immediately when hidden (~0 KB surface RAM).
        self.wheel_dib = None;
        self.canvas.release_surface_caches();
        for i in 0..self.triggers.len() {
            if !self.triggers[i].suppressed && !self.triggers[i].hwnd.0.is_null() {
                self.render_trigger_at(i);
            }
        }
    }

    pub fn next_frame_deadline(&self) -> Option<Instant> {
        let sim = self.sim.as_ref()?;
        if !sim.settled || sim.closing || sim.ripple.is_some() {
            return Some(sim.last_draw + adaptive_frame_interval(&self.settings));
        }
        if let Some(dwell_start) = sim.dwell_started {
            if matches!(
                self.settings.launch_mode.as_str(),
                "hover-instant" | "hover-dwell"
            ) {
                let _ = dwell_start;
                return Some(sim.last_draw + adaptive_frame_interval(&self.settings));
            }
        }
        // Always keep a 100ms hover-leave cursor poll armed while the wheel is open
        // (whether opened via hub hover, click, or hotkey) until hide_wheel() completes.
        Some(Instant::now() + Duration::from_millis(HOVER_LEAVE_POLL_MS))
    }

    /// Processes queued mouse/keyboard/trigger inputs and advances animation when due.
    /// Returns `true` if a launch action requires opening the Dashboard UI window.
    pub fn service(&mut self) -> bool {
        let mut clicked_hub: Option<(RECT, f32, usize)> = None;
        let mut hover_open_hub: Option<(RECT, f32, usize)> = None;
        let mut hover_dirty_mons = Vec::new();
        let cooldown_active = self
            .hover_cooldown_until
            .is_some_and(|t| Instant::now() < t);
        let is_closing = self.sim.as_ref().is_some_and(|s| s.closing);
        let trig_events: Vec<TriggerInput> = self
            .trigger_queue
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        for ev in trig_events {
            match ev {
                TriggerInput::HoverMove { monitor, x_px, y_px } => {
                    if let Some(idx) = self.triggers.iter().position(|t| t.monitor == monitor) {
                        let scale = self.triggers[idx].scale;
                        let rect = self.triggers[idx].layout.rect;
                        let next = self.triggers[idx].layout.hit_test_px(x_px, y_px, scale);
                        if self.triggers[idx].hovered_hub != next {
                            self.triggers[idx].hovered_hub = next;
                            if !hover_dirty_mons.contains(&monitor) {
                                hover_dirty_mons.push(monitor);
                            }
                            if let Some(h) = next {
                                if !cooldown_active && !is_closing {
                                    let switch_open = self.is_open() && h != self.active_hub;
                                    let open_new = !self.is_open();
                                    if switch_open || open_new {
                                        hover_open_hub = Some((rect, scale, h));
                                    }
                                }
                            }
                        }
                    }
                }
                TriggerInput::HoverLeave { monitor } => {
                    if let Some(tr) = self.triggers.iter_mut().find(|t| t.monitor == monitor) {
                        if tr.hovered_hub.is_some() {
                            tr.hovered_hub = None;
                            if !hover_dirty_mons.contains(&monitor) {
                                hover_dirty_mons.push(monitor);
                            }
                        }
                    }
                }
                TriggerInput::Click { monitor, x_px, y_px } => {
                    if let Some(idx) = self.triggers.iter().position(|t| t.monitor == monitor) {
                        let scale = self.triggers[idx].scale;
                        let rect = self.triggers[idx].layout.rect;
                        if let Some(h) = self.triggers[idx].layout.hit_test_px(x_px, y_px, scale) {
                            clicked_hub = Some((rect, scale, h));
                        }
                    }
                }
            }
        }
        if let Some((rect, scale, idx)) = clicked_hub {
            if self.is_open() && idx == self.active_hub {
                self.hover_cooldown_until = Some(Instant::now() + Duration::from_millis(500));
                self.hide_wheel();
            } else {
                self.hover_cooldown_until = None;
                self.open_hub_wheel(rect, scale, idx);
            }
            hover_dirty_mons.clear();
        } else if let Some((rect, scale, idx)) = hover_open_hub {
            self.open_hub_wheel(rect, scale, idx);
            hover_dirty_mons.clear();
        }
        if self.settings.floating_button {
            for mon in hover_dirty_mons {
                if let Some(idx) = self
                    .triggers
                    .iter()
                    .position(|t| t.monitor == mon && !t.suppressed && !t.hwnd.0.is_null())
                {
                    self.render_trigger_at(idx);
                }
            }
        }

        if self.sim.is_none() {
            return false;
        }

        let events: Vec<WheelInput> = self
            .wheel_queue
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();

        let mut launch_idx: Option<usize> = None;
        let mut close_now = false;
        let mut mouse_moved = false;

        for ev in events {
            let Some(sim) = &mut self.sim else {
                break;
            };
            if sim.closing {
                continue;
            }
            match ev {
                WheelInput::FocusLost | WheelInput::RightDown => {
                    close_now = true;
                }
                WheelInput::KeyDown(vk) => {
                    let n = self.settings.items.len();
                    if vk == u32::from(VK_ESCAPE.0) {
                        close_now = true;
                    } else if vk == u32::from(VK_RETURN.0) {
                        launch_idx = sim.hovered;
                    } else if n > 0
                        && (vk == u32::from(VK_RIGHT.0)
                            || vk == u32::from(VK_DOWN.0)
                            || vk == u32::from(VK_LEFT.0)
                            || vk == u32::from(VK_UP.0))
                    {
                        let step = if vk == u32::from(VK_LEFT.0) || vk == u32::from(VK_UP.0) {
                            n - 1
                        } else {
                            1
                        };
                        let next = sim.hovered.map_or(0, |cur| (cur + step) % n);
                        sim.hovered = Some(next);
                        sim.dwell_started = None;
                        sim.settled = false;
                        mouse_moved = true;
                    }
                }
                WheelInput::LeftDown { x_px, y_px } => {
                    if style_is_radial(&self.settings.hub_style) {
                        let dx = x_px / sim.scale - sim.width_dip * 0.5;
                        let dy = y_px / sim.scale - sim.height_dip * 0.5;
                        let hit = hit_test_wheel(
                            dx,
                            dy,
                            self.settings.items.len(),
                            INNER_DEAD_DIP,
                            f32::from(self.settings.radius_dip) + 46.0,
                        );
                        if let Some(idx) = hit.index {
                            launch_idx = Some(idx);
                        } else if hit.distance > f32::from(self.settings.radius_dip) + 48.0
                            || hit.in_dead_zone
                        {
                            close_now = true;
                        }
                    } else {
                        let xd = x_px / sim.scale;
                        let yd = y_px / sim.scale;
                        if let Some(idx) = sim.item_rects.iter().position(|r| r.contains(xd, yd)) {
                            launch_idx = Some(idx);
                        } else {
                            close_now = true;
                        }
                    }
                }
                WheelInput::MouseMove { x_px, y_px } => {
                    mouse_moved = true;
                    if style_is_radial(&self.settings.hub_style) {
                        let dx = x_px / sim.scale - sim.width_dip * 0.5;
                        let dy = y_px / sim.scale - sim.height_dip * 0.5;
                        let outer_flick = f32::from(self.settings.radius_dip) + 42.0;
                        let hit = hit_test_wheel(
                            dx,
                            dy,
                            self.settings.items.len(),
                            INNER_DEAD_DIP,
                            outer_flick,
                        );
                        if sim.hovered != hit.index {
                            sim.hovered = hit.index;
                            sim.dwell_started = if matches!(
                                self.settings.launch_mode.as_str(),
                                "hover-instant" | "hover-dwell"
                            ) {
                                hit.index.map(|_| Instant::now())
                            } else {
                                None
                            };
                            sim.settled = false;
                        }
                        let grace_elapsed =
                            sim.opened_at.elapsed() >= Duration::from_millis(OPEN_GRACE_MS);
                        if grace_elapsed
                            && self.settings.outer_flick_launch
                            && hit.past_outer_flick
                            && self.settings.launch_mode != "click"
                        {
                            if let Some(idx) = hit.index {
                                launch_idx = Some(idx);
                            }
                        }
                    } else {
                        let xd = x_px / sim.scale;
                        let yd = y_px / sim.scale;
                        let next = sim.item_rects.iter().position(|r| r.contains(xd, yd));
                        if sim.hovered != next {
                            sim.hovered = next;
                            sim.dwell_started = if matches!(
                                self.settings.launch_mode.as_str(),
                                "hover-instant" | "hover-dwell"
                            ) {
                                next.map(|_| Instant::now())
                            } else {
                                None
                            };
                            sim.settled = false;
                        }
                    }
                }
            }
        }

        if close_now {
            self.hover_cooldown_until = Some(Instant::now() + Duration::from_millis(450));
            self.hide_wheel();
            return false;
        }

        if launch_idx.is_none() {
            let poll_action = if let Some(sim) = &self.sim {
                if !sim.closing && sim.ripple.is_none() {
                    let wheel_rect = RECT {
                        left: sim.open_x,
                        top: sim.open_y,
                        right: sim.open_x + sim.width_px,
                        bottom: sim.open_y + sim.height_px,
                    };
                    let trig_rect = (self.active_trigger_rect.right > self.active_trigger_rect.left
                        && self.active_trigger_rect.bottom > self.active_trigger_rect.top)
                        .then_some(self.active_trigger_rect);
                    let mut pt = POINT::default();
                    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
                        self.hover_leave.poll_at(
                            Instant::now(),
                            pt,
                            wheel_rect,
                            trig_rect,
                            sim.scale,
                        )
                    } else {
                        HoverLeaveAction::DismissNow
                    }
                } else {
                    HoverLeaveAction::StayOpen
                }
            } else {
                HoverLeaveAction::StayOpen
            };
            if poll_action == HoverLeaveAction::DismissNow {
                self.hover_cooldown_until = Some(Instant::now() + Duration::from_millis(450));
                self.hide_wheel();
                return false;
            }
        }

        if launch_idx.is_none() {
            if let Some(sim) = &self.sim {
                if !sim.closing && sim.ripple.is_none() {
                    if let (Some(idx), Some(started)) = (sim.hovered, sim.dwell_started) {
                        let req_ms = match self.settings.launch_mode.as_str() {
                            "hover-instant" => u64::from(self.settings.dwell_ms),
                            "hover-dwell" => u64::from(self.settings.dwell_ms.max(240)),
                            _ => u64::MAX,
                        };
                        if req_ms != u64::MAX
                            && sim.opened_at.elapsed() >= Duration::from_millis(OPEN_GRACE_MS)
                            && started.elapsed() >= Duration::from_millis(req_ms)
                        {
                            launch_idx = Some(idx);
                        }
                    }
                }
            }
        }

        let mut open_ui_requested = false;
        if let Some(idx) = launch_idx {
            if let Some(item) = self.settings.items.get(idx).cloned() {
                if let Ok(outcome) = launch_radial_item(&item, self.owner_hwnd) {
                    self.last_launch_label = item.label.clone();
                    self.launches = self.launches.saturating_add(1);
                    if outcome == RadialLaunchOutcome::OpenUiRequested {
                        open_ui_requested = true;
                    }
                }
                if self.settings.anim_speed == "instant" {
                    self.hide_wheel();
                    return open_ui_requested;
                }
                if let Some(sim) = &mut self.sim {
                    sim.ripple = Some((idx, 0.0));
                    sim.closing = true;
                    sim.close_started = Some(Instant::now());
                    sim.settled = false;
                }
            }
        }

        let Some(sim) = &mut self.sim else {
            return open_ui_requested;
        };
        let now = Instant::now();
        let dt = now.duration_since(sim.last_tick).as_secs_f32().clamp(0.0, 0.05);
        sim.last_tick = now;

        let frame_due = mouse_moved || now.duration_since(sim.last_draw) >= adaptive_frame_interval(&self.settings);
        if sim.settled && sim.dwell_started.is_none() && !mouse_moved {
            return open_ui_requested;
        }
        if !frame_due {
            return open_ui_requested;
        }

        let (stiff, damp) = spring_params(&self.settings.anim_speed);
        let count = self.settings.items.len().min(MAX_RADIAL_ITEMS);
        let (target_bloom, target_opacity) = if sim.closing { (0.72, 0.0) } else { (1.0, 1.0) };
        sim.bloom.step(target_bloom, stiff, damp, dt);
        sim.opacity.step(target_opacity, stiff * 1.1, damp * 1.1, dt);

        if let Some(hov) = sim.hovered {
            let target_ang = node_angle_rad(hov, count.max(1));
            step_angle(&mut sim.spot_angle, &mut sim.spot_vel, target_ang, stiff * 1.3, damp * 1.05, dt);
            sim.spot_alpha.step(1.0, stiff, damp, dt);
        } else {
            sim.spot_alpha.step(0.0, stiff, damp, dt);
        }

        for (i, spring) in sim.item_scales.iter_mut().enumerate() {
            let target = if sim.closing {
                0.78
            } else if sim.hovered == Some(i) {
                1.22
            } else {
                let stagger = Duration::from_millis((i as u64) * 14);
                if self.settings.anim_speed == "instant" || sim.opened_at.elapsed() >= stagger {
                    1.0
                } else {
                    0.35
                }
            };
            spring.step(target, stiff, damp, dt);
        }

        if let Some((_, ref mut prog)) = sim.ripple {
            *prog = (*prog + dt * 6.5).min(1.0);
        }

        let dwell_progress = if sim.closing || sim.ripple.is_some() {
            0.0
        } else if let (Some(_), Some(started)) = (sim.hovered, sim.dwell_started) {
            match self.settings.launch_mode.as_str() {
                "hover-instant" => {
                    (started.elapsed().as_secs_f32() * 1000.0 / f32::from(self.settings.dwell_ms.max(80)))
                        .clamp(0.0, 1.0)
                }
                "hover-dwell" => {
                    (started.elapsed().as_secs_f32() * 1000.0
                        / f32::from(self.settings.dwell_ms.max(240)))
                    .clamp(0.0, 1.0)
                }
                _ => 0.0,
            }
        } else {
            0.0
        };

        if sim.closing
            && (sim.opacity.is_settled(0.0, 0.025)
                || sim
                    .close_started
                    .is_some_and(|t| t.elapsed() >= Duration::from_millis(CLOSE_MAX_MS)))
        {
            self.hide_wheel();
            return open_ui_requested;
        }

        let mut all_settled = sim.bloom.is_settled(target_bloom, 0.005)
            && sim.opacity.is_settled(target_opacity, 0.01)
            && sim.spot_alpha.is_settled(if sim.hovered.is_some() { 1.0 } else { 0.0 }, 0.01)
            && !sim.closing
            && sim.ripple.is_none();
        if all_settled {
            if let Some(hov) = sim.hovered {
                let target_ang = node_angle_rad(hov, count.max(1));
                if normalize_angle_rad(target_ang - sim.spot_angle).abs() > 0.015 {
                    all_settled = false;
                }
            }
            for (i, s) in sim.item_scales.iter().enumerate() {
                let t = if sim.hovered == Some(i) { 1.22 } else { 1.0 };
                if !s.is_settled(t, 0.008) {
                    all_settled = false;
                    break;
                }
            }
        }
        sim.settled = all_settled && sim.dwell_started.is_none();
        sim.last_draw = now;

        self.render_wheel_frame(dwell_progress);
        open_ui_requested
    }

    fn render_wheel_frame(&mut self, dwell_progress: f32) {
        let pal = self.current_palette();
        let (Some(dib), Some(sim)) = (&self.wheel_dib, self.sim.as_mut()) else {
            return;
        };
        let active_label = self.settings.hubs.get(self.active_hub).map(|h| h.label.as_str());
        draw_wheel_scene(
            &mut self.canvas,
            dib,
            &self.settings,
            &mut self.icons,
            sim,
            dwell_progress,
            active_label,
            pal,
        );
        let dst = POINT {
            x: sim.open_x,
            y: sim.open_y,
        };
        let sz = SIZE {
            cx: sim.width_px,
            cy: sim.height_px,
        };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let _ = UpdateLayeredWindow(
                self.wheel_hwnd,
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

    fn ensure_wheel_window(&mut self) -> Result<()> {
        if !self.wheel_hwnd.0.is_null() {
            return Ok(());
        }
        let cls = to_wide("VesperaRadialWheel");
        let module = unsafe { GetModuleHandleW(None) }.map_err(|_| Error::new("radial module"))?;
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wheel_proc),
            hInstance: HINSTANCE(module.0),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 && crate::error::last_error() != 1410 {
            return Err(crate::error::win32_error(
                "register radial wheel",
                crate::error::last_error(),
            ));
        }
        let ptr = Arc::into_raw(Arc::clone(&self.wheel_queue));
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                PCWSTR(cls.as_ptr()),
                PCWSTR(to_wide("Vespera Radial Wheel").as_ptr()),
                WS_POPUP,
                0,
                0,
                100,
                100,
                None,
                None,
                Some(HINSTANCE(module.0)),
                Some(ptr.cast()),
            )
        };
        match hwnd {
            Ok(h) if !h.0.is_null() => {
                self.wheel_hwnd = h;
                Ok(())
            }
            _ => {
                unsafe {
                    drop(Arc::from_raw(ptr));
                }
                Err(Error::new("create radial wheel window"))
            }
        }
    }

    fn create_trigger_window(&self, monitor: isize) -> Option<HWND> {
        let cls = to_wide("VesperaRadialTrigger");
        let module = unsafe { GetModuleHandleW(None) }.ok()?;
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(trigger_proc),
            hInstance: HINSTANCE(module.0),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 && crate::error::last_error() != 1410 {
            return None;
        }
        let payload: Arc<TriggerUserData> = Arc::new((monitor, Arc::clone(&self.trigger_queue)));
        let ptr = Arc::into_raw(payload);
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                PCWSTR(cls.as_ptr()),
                PCWSTR(to_wide("Vespera Radial Hub").as_ptr()),
                WS_POPUP,
                0,
                0,
                40,
                40,
                None,
                None,
                Some(HINSTANCE(module.0)),
                Some(ptr.cast()),
            )
        };
        match hwnd {
            Ok(h) if !h.0.is_null() => Some(h),
            _ => {
                unsafe {
                    drop(Arc::from_raw(ptr));
                }
                None
            }
        }
    }

    fn show_or_update_triggers(&mut self) {
        let monitors = enumerate_monitor_work_areas();
        let live_keys: Vec<isize> = monitors.iter().map(|&(m, _, _)| m.0 as isize).collect();

        // Remove triggers belonging to disconnected monitors.
        let mut i = 0;
        while i < self.triggers.len() {
            if !live_keys.contains(&self.triggers[i].monitor) {
                let mut dead = self.triggers.remove(i);
                dead.dib = None;
                if !dead.hwnd.0.is_null() {
                    unsafe {
                        let _ = DestroyWindow(dead.hwnd);
                    }
                }
            } else {
                i += 1;
            }
        }

        // Create/update one floating trigger dock on every active monitor (issue #75).
        let hub_count = self.hub_count();
        let hub_factor = f32::from(self.settings.hub_size_pct).clamp(
            f32::from(litewall_core::radial::HUB_SIZE_MIN_PCT),
            f32::from(litewall_core::radial::HUB_SIZE_MAX_PCT),
        ) / 100.0;
        for (hmon, work, dpi) in monitors {
            let key = hmon.0 as isize;
            let dpi_scale = dpi as f32 / 96.0;
            let scale = (dpi_scale * hub_factor).max(0.5);
            let layout = compute_trigger_layout(
                work,
                &self.settings.floating_edge,
                &self.settings.hub_style,
                scale,
                hub_count,
            );
            let existing_idx = self.triggers.iter().position(|t| t.monitor == key);
            let idx = if let Some(idx) = existing_idx {
                let tr = &mut self.triggers[idx];
                tr.scale = scale;
                tr.layout = layout;
                tr.dib = None;
                idx
            } else {
                let Some(hwnd) = self.create_trigger_window(key) else {
                    continue;
                };
                self.triggers.push(TriggerInstance {
                    monitor: key,
                    hwnd,
                    layout,
                    scale,
                    dib: None,
                    hovered_hub: None,
                    suppressed: false,
                    suppressed_fullscreen: false,
                    suppressed_overlap: false,
                });
                self.triggers.len() - 1
            };
            if !self.triggers[idx].suppressed {
                self.render_trigger_at(idx);
            }
            unsafe {
                let _ = ShowWindow(
                    self.triggers[idx].hwnd,
                    if self.triggers[idx].suppressed {
                        SW_HIDE
                    } else {
                        SW_SHOWNOACTIVATE
                    },
                );
            }
        }
    }

    fn render_trigger_at(&mut self, idx: usize) {
        let wheel_open = self.is_open();
        let active_hub = self.active_hub;
        let edge_left = self.settings.floating_edge == "left";
        let Some((px_w, px_h, keep_dib)) = self.triggers.get(idx).and_then(|tr| {
            if tr.hwnd.0.is_null() {
                return None;
            }
            Some((
                (tr.layout.rect.right - tr.layout.rect.left).max(1),
                (tr.layout.rect.bottom - tr.layout.rect.top).max(1),
                tr.hovered_hub.is_some() || wheel_open,
            ))
        }) else {
            return;
        };

        // 0 KB resting surface RAM: when idle, paint into a stack-scoped DIB,
        // push synchronously via UpdateLayeredWindow (DWM copies pixels), and drop.
        let temp_dib: Option<LayeredDib> = if keep_dib {
            let tr_mut = &mut self.triggers[idx];
            if tr_mut
                .dib
                .as_ref()
                .is_none_or(|d| d.width != px_w || d.height != px_h)
            {
                tr_mut.dib = LayeredDib::new(px_w, px_h);
            }
            None
        } else {
            self.triggers[idx].dib = None;
            LayeredDib::new(px_w, px_h)
        };

        let pal = self.current_palette();
        let tr = &self.triggers[idx];
        let Some(dib_ref) = (if keep_dib {
            tr.dib.as_ref()
        } else {
            temp_dib.as_ref()
        }) else {
            return;
        };
        draw_trigger_scene(
            &mut self.canvas,
            dib_ref,
            &self.settings,
            &tr.layout,
            tr.scale,
            tr.hovered_hub,
            wheel_open,
            active_hub,
            edge_left,
            pal,
        );

        let dst = POINT {
            x: tr.layout.rect.left,
            y: tr.layout.rect.top,
        };
        let s = SIZE {
            cx: dib_ref.width,
            cy: dib_ref.height,
        };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let _ = UpdateLayeredWindow(
                tr.hwnd,
                None,
                Some(&dst),
                Some(&s),
                Some(dib_ref.dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
        drop(temp_dib);
        if !keep_dib {
            self.canvas.release_surface_caches();
        }
    }

    fn hide_trigger(&mut self) {
        for tr in &mut self.triggers {
            if !tr.hwnd.0.is_null() {
                unsafe {
                    let _ = ShowWindow(tr.hwnd, SW_HIDE);
                }
            }
            tr.dib = None;
        }
    }

    pub fn destroy(&mut self) {
        self.hide_wheel();
        for mut tr in self.triggers.drain(..) {
            tr.dib = None;
            if !tr.hwnd.0.is_null() {
                unsafe {
                    let _ = DestroyWindow(tr.hwnd);
                }
            }
        }
        if !self.wheel_hwnd.0.is_null() {
            unsafe {
                let _ = DestroyWindow(self.wheel_hwnd);
            }
            self.wheel_hwnd = HWND::default();
        }
    }

    pub fn status_json(&self) -> Json {
        let mut obj = Json::object();
        obj.set("enabled", self.settings.enabled)
            .set("open", self.is_open())
            .set("floating_button", self.settings.floating_button)
            .set("hide_on_overlap", self.settings.hide_on_overlap)
            .set("hide_in_fullscreen", self.settings.hide_in_fullscreen)
            .set("trigger_hidden", self.trigger_suppressed)
            .set("hidden_fullscreen", self.trigger_suppressed_fullscreen)
            .set("hidden_overlap", self.trigger_suppressed_overlap)
            .set("item_count", f64::from(self.settings.items.len() as u32))
            .set("launches", f64::from(self.launches as u32))
            .set("last_launched", self.last_launch_label.clone())
            .set("hotkey", self.settings.hotkey.clone())
            .set("hub_style", self.settings.hub_style.clone())
            .set("hub_size_pct", f64::from(self.settings.hub_size_pct))
            .set("launch_mode", self.settings.launch_mode.clone())
            .set("floating_edge", self.settings.floating_edge.clone());
        obj
    }
}

impl Drop for RadialOverlay {
    fn drop(&mut self) {
        self.destroy();
    }
}

unsafe extern "system" fn wheel_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(l.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return LRESULT(1);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Mutex<VecDeque<WheelInput>>;
    if msg == WM_NCDESTROY {
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if !ptr.is_null() {
            drop(Arc::from_raw(ptr));
        }
        return LRESULT(0);
    }
    if !ptr.is_null() {
        let q = &*ptr;
        let x_px = ((l.0 as u32 & 0xFFFF) as i16) as f32;
        let y_px = (((l.0 as u32 >> 16) & 0xFFFF) as i16) as f32;
        let input = match msg {
            WM_MOUSEMOVE => Some(WheelInput::MouseMove { x_px, y_px }),
            WM_LBUTTONDOWN => Some(WheelInput::LeftDown { x_px, y_px }),
            WM_RBUTTONDOWN => Some(WheelInput::RightDown),
            WM_KEYDOWN => Some(WheelInput::KeyDown(w.0 as u32)),
            WM_ACTIVATE if (w.0 as u32 & 0xFFFF) == WA_INACTIVE => Some(WheelInput::FocusLost),
            WM_KILLFOCUS => Some(WheelInput::FocusLost),
            _ => None,
        };
        if let Some(ev) = input {
            if let Ok(mut guard) = q.lock() {
                if guard.len() < 128 {
                    guard.push_back(ev);
                }
            }
            return LRESULT(0);
        }
    }
    DefWindowProcW(hwnd, msg, w, l)
}

#[allow(clippy::too_many_arguments)]
fn draw_trigger_scene(
    canvas: &mut PremulCanvas,
    dib: &LayeredDib,
    settings: &RadialSettings,
    layout: &TriggerLayout,
    scale: f32,
    hovered_hub: Option<usize>,
    wheel_open: bool,
    active_hub: usize,
    edge_left: bool,
    pal: HubPalette,
) {
    if !canvas.begin(dib, scale) {
        return;
    }
    let w = layout.width_dip;
    let h = layout.height_dip;
    let style = settings.hub_style.as_str();
    let active_slot = hovered_hub.or(if wheel_open { Some(active_hub) } else { None });
    let shell_a = pal.scrim_alpha.max(0.84);

    match style {
        "liquid_crest" => {
            canvas.fill_rounded_rect(2.0, 2.0, w - 4.0, h - 4.0, (h - 4.0) * 0.5, pal.surface_bot, shell_a);
            canvas.stroke_rounded_rect(2.0, 2.0, w - 4.0, h - 4.0, (h - 4.0) * 0.5, pal.accent, 0.56, 1.15);
            canvas.draw_hub_icon_at("vespera", 28.0, h * 0.5, 28.0, 0.98);
            canvas.line(52.0, 12.0, 52.0, h - 12.0, pal.accent, 0.34, 1.0);
        }
        "axis_crossbar" => {
            canvas.fill_rounded_rect(2.0, 4.0, w - 4.0, h - 8.0, (h - 8.0) * 0.5, pal.surface_bot, shell_a * 0.92);
            canvas.stroke_rounded_rect(2.0, 4.0, w - 4.0, h - 8.0, (h - 8.0) * 0.5, pal.accent, 0.50, 1.1);
            canvas.line(8.0, h * 0.5, w - 8.0, h * 0.5, pal.accent, 0.30, 1.0);
        }
        "origami_fan" => {
            let pts = chamfer_rect_pts(4.0, 66.0, w - 8.0, 34.0, 10.0);
            canvas.fill_polygon(&pts, pal.surface_bot, shell_a * 0.92);
            canvas.stroke_polygon(&pts, pal.accent, 0.50, 1.1);
            if layout.slots.len() >= 2 {
                let cx = w * 0.5;
                let cy = h - 6.0;
                for sl in &layout.slots {
                    canvas.line(cx, cy, sl.cx(), sl.cy(), pal.accent, 0.28, 0.9);
                }
            }
        }
        "constellation" => {
            for pair in layout.slots.windows(2) {
                canvas.line(pair[0].cx(), pair[0].cy(), pair[1].cx(), pair[1].cy(), pal.accent, if pal.is_light { 0.68 } else { 0.48 }, 1.1);
            }
        }
        "vernier_scale" => {
            canvas.fill_rounded_rect(2.0, 2.0, w - 4.0, h - 4.0, 12.0, pal.surface_bot, shell_a);
            canvas.stroke_rounded_rect(2.0, 2.0, w - 4.0, h - 4.0, 12.0, pal.accent, 0.52, 1.1);
            let rx = if edge_left { w - 4.0 } else { 4.0 };
            let dir = if edge_left { -1.0 } else { 1.0 };
            let mut y = 14.0;
            let mut t = 0u32;
            while y < h - 12.0 {
                let len = if t % 5 == 0 { 11.0 } else { 5.5 };
                canvas.line(rx, y, rx + dir * len, y, if t % 5 == 0 { pal.accent } else { pal.rim }, if t % 5 == 0 { 0.85 } else { 0.34 }, 0.95);
                y += 7.0;
                t += 1;
            }
            if let Some(ai) = active_slot.and_then(|i| layout.slots.get(i)) {
                canvas.fill_rounded_rect(5.0, ai.y_dip - 2.0, w - 10.0, ai.h_dip + 4.0, 7.0, pal.accent, 0.20);
                canvas.stroke_rounded_rect(5.0, ai.y_dip - 2.0, w - 10.0, ai.h_dip + 4.0, 7.0, pal.accent, 0.92, 1.2);
            }
        }
        "orbital_halo" => {
            let cx = if edge_left { -64.0 } else { w + 64.0 };
            let cy = h * 0.5;
            let r = (h * 0.5).max(110.0);
            canvas.stroke_circle(cx, cy, r, pal.accent, 0.52, 1.2);
            canvas.stroke_circle(cx, cy, r + 14.0, pal.rim, 0.30, 0.9);
        }
        "ribbon_fader" => {
            canvas.fill_rounded_rect(6.0, 2.0, w - 12.0, h - 4.0, 12.0, pal.surface_bot, shell_a);
            canvas.stroke_rounded_rect(6.0, 2.0, w - 12.0, h - 4.0, 12.0, pal.accent, 0.52, 1.1);
            let mx = w * 0.5;
            canvas.line(mx, 18.0, mx, h - 18.0, pal.rim, 0.28, 2.0);
            if let Some(ai) = active_slot.and_then(|i| layout.slots.get(i)) {
                canvas.line(mx, 18.0, mx, ai.cy(), pal.accent, 0.94, 2.0);
                canvas.fill_rounded_rect(10.0, ai.y_dip - 2.0, w - 20.0, ai.h_dip + 4.0, 8.0, pal.surface_top, 0.96);
                canvas.stroke_rounded_rect(10.0, ai.y_dip - 2.0, w - 20.0, ai.h_dip + 4.0, 8.0, pal.accent, 0.95, 1.2);
            }
        }
        "chrono_bezel" => {
            let cx = if edge_left { -200.0 } else { w + 200.0 };
            let cy = h * 0.5;
            let r = 264.0;
            canvas.fill_circle(cx, cy, r, pal.surface_bot, pal.scrim_alpha.max(0.84));
            canvas.stroke_circle(cx, cy, r, pal.accent, 0.50, 1.2);
            canvas.stroke_circle(cx, cy, r - 12.0, pal.rim, 0.22, 0.9);
            for i in 0..24 {
                let ang = if edge_left {
                    -0.60 + i as f32 * (1.20 / 23.0)
                } else {
                    PI - 0.60 + i as f32 * (1.20 / 23.0)
                };
                let r_in = r - if i % 4 == 0 { 11.0 } else { 5.5 };
                canvas.line(
                    cx + r_in * ang.cos(),
                    cy + r_in * ang.sin(),
                    cx + (r - 1.0) * ang.cos(),
                    cy + (r - 1.0) * ang.sin(),
                    if i % 4 == 0 { pal.accent } else { pal.rim },
                    if i % 4 == 0 { 0.88 } else { 0.40 },
                    1.0,
                );
            }
        }
        _ => {}
    }

    for (hub_idx, sl) in layout.slots.iter().enumerate() {
        let hov = active_slot == Some(hub_idx);
        let cx = sl.cx();
        let cy = sl.cy();
        let icon_name = settings
            .hubs
            .get(hub_idx)
            .map(|hub| hub.icon.as_str())
            .unwrap_or("grid");
        let alpha = if hov { 1.0 } else { 0.94 };

        match style {
            "iris_shutter" => {
                let r = sl.w_dip.min(sl.h_dip) * 0.5 - 1.0;
                canvas.fill_circle(cx, cy, r, if hov { pal.surface_top } else { pal.surface_bot }, if hov { 0.96 } else { shell_a });
                canvas.stroke_circle(cx, cy, r, pal.accent, if hov { 0.98 } else { 0.55 }, if hov { 1.6 } else { 1.15 });
                canvas.stroke_circle(cx, cy, r - 4.0, pal.rim, if hov { 0.34 } else { 0.22 }, 0.75);
            }
            "orbital_halo" => {
                let r = sl.w_dip.min(sl.h_dip) * 0.5 - 1.0;
                canvas.fill_circle(cx, cy, r, if hov { pal.surface_top } else { pal.surface_bot }, if hov { 0.96 } else { shell_a });
                canvas.stroke_circle(cx, cy, r, pal.accent, if hov { 0.98 } else { 0.55 }, if hov { 1.5 } else { 1.15 });
            }
            "monolith_slab" => {
                let pts = chamfer_rect_pts(sl.x_dip, sl.y_dip, sl.w_dip, sl.h_dip, 6.0);
                canvas.fill_polygon(&pts, if hov { pal.surface_top } else { pal.surface_bot }, if hov { 0.96 } else { shell_a });
                canvas.stroke_polygon(&pts, pal.accent, if hov { 0.98 } else { 0.54 }, if hov { 1.4 } else { 1.1 });
                canvas.line(sl.x_dip + 7.0, sl.y_dip + 1.0, sl.x_dip + sl.w_dip - 4.0, sl.y_dip + 1.0, pal.accent, if hov { 0.95 } else { 0.52 }, 1.2);
            }
            "origami_fan" => {
                let pts = chamfer_rect_pts(sl.x_dip, sl.y_dip, sl.w_dip, sl.h_dip, 6.0);
                canvas.fill_polygon(&pts, if hov { pal.surface_top } else { pal.surface_bot }, if hov { 0.96 } else { shell_a });
                canvas.stroke_polygon(&pts, pal.accent, if hov { 0.98 } else { 0.54 }, if hov { 1.4 } else { 1.1 });
            }
            "axis_crossbar" if hov => {
                canvas.fill_circle(cx, cy, 25.0, pal.surface_top, 0.92);
                canvas.stroke_circle(cx, cy, 25.0, pal.accent, 0.96, 1.4);
            }
            "constellation" => {
                canvas.fill_circle(cx, cy, 24.0, if hov { pal.surface_top } else { pal.surface_bot }, if pal.is_light || hov { 0.92 } else { 0.78 });
                canvas.stroke_circle(cx, cy, 24.0, pal.accent, if hov { 0.98 } else { 0.48 }, if hov { 1.5 } else { 1.1 });
            }
            "liquid_crest" if hov => {
                canvas.fill_circle(cx, cy, 21.0, pal.accent, 0.22);
                canvas.stroke_circle(cx, cy, 21.0, pal.accent, 0.95, 1.3);
            }
            "chrono_bezel" => {
                canvas.fill_circle(cx, cy, if hov { 25.0 } else { 23.0 }, if hov { pal.surface_top } else { pal.surface_bot }, if hov { 0.96 } else { 0.86 });
                canvas.stroke_circle(cx, cy, if hov { 25.0 } else { 23.0 }, pal.accent, if hov { 0.96 } else { 0.44 }, if hov { 1.5 } else { 1.1 });
            }
            _ => {}
        }

        let icon_sz = if hov { 33.0 } else { 29.0 };
        canvas.draw_hub_icon_at(icon_name, cx, cy, icon_sz, alpha);
    }

    canvas.end();
}

fn draw_hub_glyph_at(canvas: &PremulCanvas, icon: &str, cx: f32, cy: f32, alpha: f32) {
    match icon {
        "gamepad" => {
            // Architectural duotone controller: translucent capsule, hairline bumper ticks, D-pad, 4-dot diamond cluster
            canvas.fill_rounded_rect(cx - 10.0, cy - 5.8, 20.0, 11.6, 4.2, 0xFFFFFF, alpha * 0.14);
            canvas.line(cx - 7.0, cy - 7.5, cx - 3.6, cy - 7.5, 0xFFFFFF, alpha * 0.65, 1.3);
            canvas.line(cx + 3.6, cy - 7.5, cx + 7.0, cy - 7.5, 0xFFFFFF, alpha * 0.65, 1.3);
            canvas.stroke_rounded_rect(cx - 10.0, cy - 5.8, 20.0, 11.6, 4.2, 0xFFFFFF, alpha, 1.5);
            canvas.line(cx - 7.4, cy, cx - 3.0, cy, 0xFFFFFF, alpha, 1.45);
            canvas.line(cx - 5.2, cy - 2.2, cx - 5.2, cy + 2.2, 0xFFFFFF, alpha, 1.45);
            canvas.fill_circle(cx + 5.2, cy - 2.1, 1.05, 0xFFFFFF, alpha);
            canvas.fill_circle(cx + 5.2, cy + 2.1, 1.05, 0xFFFFFF, alpha);
            canvas.fill_circle(cx + 3.1, cy, 1.05, 0xFFFFFF, alpha);
            canvas.fill_circle(cx + 7.3, cy, 1.05, 0xFFFFFF, alpha);
        }
        "spark" => {
            // Bespoke architectural neural diamond: translucent facet, hairline edges, core node + 4 vertex nodes
            let r = 8.0f32;
            let pts = [
                windows_numerics::Vector2 { X: cx, Y: cy - r },
                windows_numerics::Vector2 { X: cx + r, Y: cy },
                windows_numerics::Vector2 { X: cx, Y: cy + r },
                windows_numerics::Vector2 { X: cx - r, Y: cy },
            ];
            canvas.fill_polygon(&pts, 0xFFFFFF, alpha * 0.14);
            canvas.line(cx, cy - r, cx + r, cy, 0xFFFFFF, alpha * 0.92, 1.45);
            canvas.line(cx + r, cy, cx, cy + r, 0xFFFFFF, alpha * 0.92, 1.45);
            canvas.line(cx, cy + r, cx - r, cy, 0xFFFFFF, alpha * 0.92, 1.45);
            canvas.line(cx - r, cy, cx, cy - r, 0xFFFFFF, alpha * 0.92, 1.45);
            canvas.fill_circle(cx, cy, 2.1, 0xFFFFFF, alpha);
            canvas.fill_circle(cx, cy - r, 1.25, 0xFFFFFF, alpha * 0.95);
            canvas.fill_circle(cx + r, cy, 1.25, 0xFFFFFF, alpha * 0.95);
            canvas.fill_circle(cx, cy + r, 1.25, 0xFFFFFF, alpha * 0.95);
            canvas.fill_circle(cx - r, cy, 1.25, 0xFFFFFF, alpha * 0.95);
        }
        "globe" => {
            // Architectural sphere: translucent core, outer ring, meridian ellipse, equator, subtle orbital arc + node
            let r = 8.4f32;
            canvas.fill_circle(cx, cy, r, 0xFFFFFF, alpha * 0.12);
            canvas.stroke_circle(cx, cy, r, 0xFFFFFF, alpha, 1.45);
            canvas.stroke_ellipse(cx, cy, 3.6, r, 0xFFFFFF, alpha * 0.85, 1.2);
            canvas.line(cx - r, cy, cx + r, cy, 0xFFFFFF, alpha * 0.85, 1.2);
            canvas.line(cx - 6.8, cy + 5.2, cx + 6.0, cy - 5.8, 0xFFFFFF, alpha * 0.42, 1.1);
            canvas.fill_circle(cx + 6.0, cy - 5.8, 1.5, 0xFFFFFF, alpha);
        }
        "folder" => {
            // Architectural split-tab Vespera folder: translucent body, solid tab, hairline divider, drawer handle tick
            canvas.fill_rounded_rect(cx - 9.2, cy - 4.8, 18.4, 12.0, 2.2, 0xFFFFFF, alpha * 0.14);
            canvas.fill_rounded_rect(cx - 9.2, cy - 7.3, 7.6, 3.2, 1.2, 0xFFFFFF, alpha);
            canvas.stroke_rounded_rect(cx - 9.2, cy - 4.8, 18.4, 12.0, 2.2, 0xFFFFFF, alpha, 1.5);
            canvas.line(cx - 7.0, cy - 1.2, cx + 7.0, cy - 1.2, 0xFFFFFF, alpha * 0.48, 1.0);
            canvas.line(cx - 2.2, cy + 2.2, cx + 2.2, cy + 2.2, 0xFFFFFF, alpha * 0.88, 1.4);
        }
        "wrench" => {
            // 3-band precision sliders centered at (22, 22)
            for (i, tx) in [cx - 4.8, cx + 4.4, cx - 2.2].into_iter().enumerate() {
                let y = cy + (i as f32 - 1.0) * 5.6;
                canvas.line(cx - 8.6, y, cx + 8.6, y, 0xFFFFFF, alpha * 0.68, 1.35);
                canvas.fill_circle(tx, y, 2.15, 0xFFFFFF, alpha);
            }
        }
        _ => {
            // Asymmetric 2x2 architectural bento launcher: 3 outlined translucent tiles + 1 solid top-right tile
            let cell = 6.4f32;
            let gap = 2.8f32;
            let total = cell * 2.0 + gap;
            let x0 = cx - total * 0.5;
            let y0 = cy - total * 0.5;
            for row in 0..2 {
                for col in 0..2 {
                    let bx = x0 + col as f32 * (cell + gap);
                    let by = y0 + row as f32 * (cell + gap);
                    if row == 0 && col == 1 {
                        canvas.fill_rounded_rect(bx, by, cell, cell, 1.8, 0xFFFFFF, alpha * 0.96);
                    } else {
                        canvas.fill_rounded_rect(bx, by, cell, cell, 1.8, 0xFFFFFF, alpha * 0.14);
                        canvas.stroke_rounded_rect(bx, by, cell, cell, 1.8, 0xFFFFFF, alpha * 0.92, 1.45);
                    }
                }
            }
        }
    }
}

unsafe extern "system" fn trigger_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(l.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return LRESULT(1);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TriggerUserData;
    if msg == WM_NCDESTROY {
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if !ptr.is_null() {
            drop(Arc::from_raw(ptr));
        }
        return LRESULT(0);
    }
    if !ptr.is_null() {
        let (monitor, ref q) = *ptr;
        match msg {
            WM_MOUSEMOVE => {
                let x_px = (l.0 as u32 & 0xFFFF) as i16 as i32;
                let y_px = ((l.0 as u32 >> 16) & 0xFFFF) as i16 as i32;
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                if let Ok(mut guard) = q.lock() {
                    if guard.len() < 64 {
                        guard.push_back(TriggerInput::HoverMove { monitor, x_px, y_px });
                    }
                }
                return LRESULT(0);
            }
            WM_MOUSELEAVE => {
                if let Ok(mut guard) = q.lock() {
                    if guard.len() < 64 {
                        guard.push_back(TriggerInput::HoverLeave { monitor });
                    }
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let x_px = (l.0 as u32 & 0xFFFF) as i16 as i32;
                let y_px = ((l.0 as u32 >> 16) & 0xFFFF) as i16 as i32;
                if let Ok(mut guard) = q.lock() {
                    if guard.len() < 64 {
                        guard.push_back(TriggerInput::Click { monitor, x_px, y_px });
                    }
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, w, l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_radial_preview_png_cleanly() {
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        };
        let mut s = RadialSettings::default();
        s.anim_speed = "snappy".into();
        let out = std::env::temp_dir().join("vespera-radial-unit-test.png");
        let _ = std::fs::remove_file(&out);
        render_radial_preview_png(&s, Some(1), 0.72, &out).unwrap();
        let meta = std::fs::metadata(&out).unwrap();
        assert!(meta.len() > 2048);
        let _ = std::fs::remove_file(&out);
        if let Some(dir) = std::env::var_os("VESPERA_RADIAL_PREVIEW_DIR")
            .or_else(|| std::env::var_os("LITEWALL_RADIAL_PREVIEW_DIR"))
        {
            let dir = std::path::PathBuf::from(dir);
            let _ = std::fs::create_dir_all(&dir);
            render_radial_preview_png(&s, None, 0.0, &dir.join("radial-neutral.png")).unwrap();
            render_radial_preview_png(&s, Some(1), 0.72, &dir.join("radial-hovered.png")).unwrap();
        }
    }

    #[test]
    fn hub_png_assets_decode_128x128_premultiplied_and_draw_without_clipping() {
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        for slot in 0..6 {
            let still = decoded_hub_still(slot)
                .unwrap_or_else(|| panic!("hub png slot {slot} failed WIC decode"));
            assert_eq!(still.width, 128);
            assert_eq!(still.height, 128);
            assert!(still.premultiplied);
            assert_eq!(still.pixels.len(), 128 * 128 * 4);
            // Outer corner pixel must be transparent (alpha-keyed emblems)
            assert_eq!(still.pixels[3], 0, "slot {slot} top-left corner not transparent");
            let opaque = still
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[3] >= 200)
                .count();
            assert!(
                opaque >= 1000,
                "slot {slot} has too few opaque pixels ({opaque})"
            );
        }
        assert_eq!(hub_icon_slot("gamepad"), Some(0));
        assert_eq!(hub_icon_slot("spark"), Some(1));
        assert_eq!(hub_icon_slot("globe"), Some(2));
        assert_eq!(hub_icon_slot("folder"), Some(3));
        assert_eq!(hub_icon_slot("grid"), Some(4));
        assert_eq!(hub_icon_slot("vespera"), Some(5));

        let px_w = 44;
        let px_h: i32 = 6 * 44 + 5 * 12;
        let dib = LayeredDib::new(px_w, px_h).expect("trigger dib");
        let mut canvas = PremulCanvas::new();
        assert!(canvas.begin(&dib, 1.0));
        for slot in 0..6 {
            let oy = slot as f32 * HUB_STRIDE_DIP;
            assert!(canvas.draw_hub_bitmap(slot, 2.0, oy + 2.0, 40.0, 40.0, 0.94));
        }
        canvas.end();
        let bgra = dib.copy_bgra();
        for slot in 0..6 {
            let y0 = (slot * 56) as usize;
            let mut tile_opaque = 0usize;
            for y in y0..(y0 + 44) {
                for x in 0..px_w as usize {
                    if bgra[(y * px_w as usize + x) * 4 + 3] >= 160 {
                        tile_opaque += 1;
                    }
                }
            }
            assert!(
                tile_opaque >= 100,
                "slot {slot} tile drew too few opaque pixels ({tile_opaque})"
            );
        }
    }

    #[test]
    fn all_ten_hub_styles_compute_valid_trigger_layouts_and_render_previews() {
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        for &(style_key, _) in litewall_core::radial::RADIAL_HUB_STYLES {
            let layout = compute_trigger_layout(work, "right", style_key, 1.0, 5);
            assert!(layout.rect.right > layout.rect.left, "{style_key} width");
            assert!(layout.rect.bottom > layout.rect.top, "{style_key} height");
            assert!(layout.rect.left >= work.left && layout.rect.right <= work.right, "{style_key} x bounds");
            assert!(layout.rect.top >= work.top && layout.rect.bottom <= work.bottom, "{style_key} y bounds");
            assert_eq!(layout.slots.len(), 5, "{style_key} slot count");
            for (idx, sl) in layout.slots.iter().enumerate() {
                let hit = layout.hit_test_px(sl.cx().round() as i32, sl.cy().round() as i32, 1.0);
                assert_eq!(hit, Some(idx), "{style_key} slot {idx} hit-test");
            }

            let mut s = RadialSettings::default();
            s.hub_style = style_key.into();
            s.anim_speed = "instant".into();
            let pw = (layout.rect.right - layout.rect.left).max(1);
            let ph = (layout.rect.bottom - layout.rect.top).max(1);
            let dib = LayeredDib::new(pw, ph).expect("style trigger dib");
            let mut canvas = PremulCanvas::new();
            let pal = resolve_hub_palette(0x2D6A4F, 0, false);
            draw_trigger_scene(&mut canvas, &dib, &s, &layout, 1.0, Some(1), false, 0, false, pal);
            let alpha_px = dib
                .copy_bgra()
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[3] > 20)
                .count();
            assert!(alpha_px > 200, "{style_key} trigger rendered empty ({alpha_px})");

            let (lwd, lhd) = launcher_size_dip(&s);
            let ldib = LayeredDib::new(lwd.round() as i32, lhd.round() as i32).expect("launcher dib");
            let mut icons = IconCache::with_capacity(MAX_RADIAL_ITEMS);
            let mut sim = WheelSim::new(0, 0, lwd.round() as i32, lhd.round() as i32, lwd, lhd, 1.0, s.items.len(), true);
            sim.hovered = Some(0);
            draw_wheel_scene(&mut canvas, &ldib, &s, &mut icons, &mut sim, 0.5, Some("AI & Dev"), pal);
            if !style_is_radial(style_key) {
                assert_eq!(sim.item_rects.len(), s.items.len(), "{style_key} item rects");
            }
            let l_alpha = ldib
                .copy_bgra()
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[3] > 20)
                .count();
            assert!(l_alpha > 500, "{style_key} launcher rendered empty ({l_alpha})");
        }
    }

    #[test]
    fn rects_overlap_handles_intersection_touching_and_empty() {
        let trigger = RECT {
            left: 1870,
            top: 500,
            right: 1906,
            bottom: 536,
        };
        let overlapping = RECT {
            left: 100,
            top: 100,
            right: 1920,
            bottom: 1040,
        };
        let adjacent = RECT {
            left: 0,
            top: 0,
            right: 1870,
            bottom: 1040,
        };
        let empty = RECT {
            left: 1880,
            top: 510,
            right: 1880,
            bottom: 520,
        };
        assert!(rects_overlap(trigger, overlapping));
        assert!(!rects_overlap(trigger, adjacent));
        assert!(!rects_overlap(trigger, empty));
    }

    #[test]
    fn trigger_visibility_policy_respects_fullscreen_and_overlap_toggles() {
        assert!(!trigger_should_hide(true, true, false, false));
        assert!(trigger_should_hide(true, false, true, false));
        assert!(!trigger_should_hide(false, true, true, false));
        assert!(trigger_should_hide(false, true, false, true));
        assert!(!trigger_should_hide(true, false, false, true));
    }

    #[test]
    fn adaptive_hub_palette_stays_high_contrast_on_white_black_and_saturated_wallpapers() {
        let white = resolve_hub_palette(0xFFFFFF, 0, true);
        assert!(white.is_light);
        assert!(white.scrim_alpha >= 0.78);
        assert!(white.border_alpha >= 0.40);
        assert!((white.surface_bot & 0xFF) <= 0x28);

        let green = resolve_hub_palette(0x00FF00, 0, false);
        assert!(((green.accent >> 8) & 0xFF) > (green.accent & 0xFF));
        assert!(((green.accent >> 8) & 0xFF) >= 0xB0);

        let dark_override = resolve_hub_palette(0x0B1528, 0x112244, false);
        let max_ch = ((dark_override.accent >> 16) & 0xFF)
            .max((dark_override.accent >> 8) & 0xFF)
            .max(dark_override.accent & 0xFF);
        assert!(max_ch >= 0xB0, "dark manual accent was not lifted: {:#08X}", dark_override.accent);

        let green_override = resolve_hub_palette(0x111111, 0x4ADE80, false);
        let top_r = (green_override.surface_top >> 16) & 0xFF;
        let top_g = (green_override.surface_top >> 8) & 0xFF;
        let top_b = green_override.surface_top & 0xFF;
        assert!(top_g > top_r && top_g > top_b, "green accent did not tint surface_top: {:#08X}", green_override.surface_top);
        let bot_r = (green_override.surface_bot >> 16) & 0xFF;
        let bot_g = (green_override.surface_bot >> 8) & 0xFF;
        let bot_b = green_override.surface_bot & 0xFF;
        assert!(bot_g > bot_r && bot_g > bot_b, "green accent did not tint surface_bot: {:#08X}", green_override.surface_bot);
    }

    #[test]
    fn compute_trigger_rect_handles_multi_monitor_negative_coords_and_dpi() {
        let left_mon = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1032,
        };
        let r_right = compute_trigger_rect(left_mon, "right", 1.5);
        assert_eq!(r_right.right - r_right.left, 66);
        assert_eq!(r_right.bottom - r_right.top, 66);
        assert_eq!(r_right.right, -21);
        assert!(r_right.top > 0 && r_right.bottom < 1032);

        let r_left = compute_trigger_rect(left_mon, "left", 1.0);
        assert_eq!(r_left.left, -1906);
        assert_eq!(r_left.right - r_left.left, 44);

        let r_br = compute_trigger_rect(
            RECT {
                left: 1920,
                top: 0,
                right: 4480,
                bottom: 1392,
            },
            "bottom-right",
            1.25,
        );
        assert_eq!(r_br.right, 4480 - 18);
        assert_eq!(r_br.bottom, 1392 - 18);
    }

    #[test]
    fn compute_trigger_rect_for_five_hubs_centers_vertically_on_1920x1080() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let r = compute_trigger_rect_for_hubs(work, "right", 1.0, 5);
        let expected_h = 5 * 44 + 4 * 12;
        assert_eq!(r.right - r.left, 44);
        assert_eq!(r.bottom - r.top, expected_h);
        assert_eq!(r.right, 1920 - 14);
        assert_eq!(r.top, work.top + (work.bottom - work.top - expected_h) / 2);

        let r15 = compute_trigger_rect_for_hubs(work, "right", 1.5, 5);
        let expected_h15 = (expected_h as f32 * 1.5).round() as i32;
        assert_eq!(r15.right - r15.left, 66);
        assert_eq!(r15.bottom - r15.top, expected_h15);
        assert_eq!(r15.right, 1920 - 21);
        assert_eq!(
            r15.top,
            work.top + (work.bottom - work.top - expected_h15) / 2
        );
    }

    #[test]
    fn hub_index_for_y_matches_44_dip_tiles_and_12_dip_gaps() {
        assert_eq!(hub_index_for_y_count(-1, 1.0, 5), None);
        assert_eq!(hub_index_for_y_count(0, 1.0, 5), Some(0));
        assert_eq!(hub_index_for_y_count(22, 1.0, 5), Some(0));
        assert_eq!(hub_index_for_y_count(44, 1.0, 5), Some(0));
        assert_eq!(hub_index_for_y_count(45, 1.0, 5), None);
        assert_eq!(hub_index_for_y_count(55, 1.0, 5), None);
        assert_eq!(hub_index_for_y_count(56, 1.0, 5), Some(1));
        assert_eq!(hub_index_for_y_count(224, 1.0, 5), Some(4));
        assert_eq!(hub_index_for_y_count(268, 1.0, 5), Some(4));
        assert_eq!(hub_index_for_y_count(269, 1.0, 5), None);
        assert_eq!(hub_index_for_y_count(280, 1.0, 5), None);

        assert_eq!(hub_index_for_y_count(66, 1.5, 5), Some(0));
        assert_eq!(hub_index_for_y_count(72, 1.5, 5), None);
        assert_eq!(hub_index_for_y_count(84, 1.5, 5), Some(1));
    }

    #[test]
    fn hover_leave_tracker_dismisses_after_220ms_outside_and_resets_inside() {
        let wheel_rect = RECT {
            left: 1400,
            top: 200,
            right: 1844,
            bottom: 644,
        };
        let trigger_rect = RECT {
            left: 1862,
            top: 386,
            right: 1906,
            bottom: 654,
        };
        let mut tracker = HoverLeaveTracker::default();
        let t0 = Instant::now();

        // Cursor inside wheel stays open
        assert_eq!(
            tracker.poll_at(
                t0,
                POINT { x: 1600, y: 400 },
                wheel_rect,
                Some(trigger_rect),
                1.0
            ),
            HoverLeaveAction::StayOpen
        );
        // Cursor inside trigger dock stays open
        assert_eq!(
            tracker.poll_at(
                t0 + Duration::from_millis(50),
                POINT { x: 1880, y: 410 },
                wheel_rect,
                Some(trigger_rect),
                1.0
            ),
            HoverLeaveAction::StayOpen
        );
        // Cursor crossing the 12 DIP gap between trigger and wheel stays open
        assert_eq!(
            tracker.poll_at(
                t0 + Duration::from_millis(80),
                POINT { x: 1852, y: 410 },
                wheel_rect,
                Some(trigger_rect),
                1.0
            ),
            HoverLeaveAction::StayOpen
        );

        // Cursor moves outside both for 150ms -> still open, starts timer
        let t_out = t0 + Duration::from_millis(100);
        assert_eq!(
            tracker.poll_at(
                t_out,
                POINT { x: 500, y: 500 },
                wheel_rect,
                Some(trigger_rect),
                1.0
            ),
            HoverLeaveAction::StayOpen
        );
        assert_eq!(
            tracker.poll_at(
                t_out + Duration::from_millis(150),
                POINT { x: 500, y: 500 },
                wheel_rect,
                Some(trigger_rect),
                1.0
            ),
            HoverLeaveAction::StayOpen
        );

        // Cursor re-enters wheel -> resets timer
        assert_eq!(
            tracker.poll_at(
                t_out + Duration::from_millis(180),
                POINT { x: 1600, y: 400 },
                wheel_rect,
                Some(trigger_rect),
                1.0
            ),
            HoverLeaveAction::StayOpen
        );
        assert!(tracker.outside_since.is_none());

        // Cursor leaves again: 100ms is not enough (proving timer was reset)
        let t_out2 = t_out + Duration::from_millis(200);
        assert_eq!(
            tracker.poll_at(
                t_out2,
                POINT { x: 500, y: 500 },
                wheel_rect,
                Some(trigger_rect),
                1.0
            ),
            HoverLeaveAction::StayOpen
        );
        assert_eq!(
            tracker.poll_at(
                t_out2 + Duration::from_millis(100),
                POINT { x: 500, y: 500 },
                wheel_rect,
                Some(trigger_rect),
                1.0
            ),
            HoverLeaveAction::StayOpen
        );

        // >= 220ms outside triggers immediate dismiss
        assert_eq!(
            tracker.poll_at(
                t_out2 + Duration::from_millis(220),
                POINT { x: 500, y: 500 },
                wheel_rect,
                Some(trigger_rect),
                1.0
            ),
            HoverLeaveAction::DismissNow
        );
    }

    #[test]
    fn hub_size_scaling_stays_within_work_area_for_all_ten_styles() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        for &(style_key, _) in litewall_core::radial::RADIAL_HUB_STYLES {
            let small = compute_trigger_layout(work, "right", style_key, 0.65, 5);
            let normal = compute_trigger_layout(work, "right", style_key, 1.0, 5);
            let large = compute_trigger_layout(work, "right", style_key, 1.50, 5);
            for (tag, l) in [("small", &small), ("normal", &normal), ("large", &large)] {
                assert!(l.rect.left >= work.left && l.rect.right <= work.right, "{style_key} {tag} x");
                assert!(l.rect.top >= work.top && l.rect.bottom <= work.bottom, "{style_key} {tag} y");
            }
            let sw = small.rect.right - small.rect.left;
            let nw = normal.rect.right - normal.rect.left;
            let lw = large.rect.right - large.rect.left;
            assert!(sw < nw && nw < lw, "{style_key} widths should grow: {sw} < {nw} < {lw}");
            let sh = small.rect.bottom - small.rect.top;
            let nh = normal.rect.bottom - normal.rect.top;
            let lh = large.rect.bottom - large.rect.top;
            assert!(sh < nh && nh < lh, "{style_key} heights should grow: {sh} < {nh} < {lh}");
        }
    }
}
