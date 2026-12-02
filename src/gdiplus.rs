//! Minimal GDI+ flat-API bindings, used only to draw antialiased shapes.
//!
//! Plain GDI (`RoundRect`, `Ellipse`) gives hard 1-bit edges, which read as a
//! staircase on pills, knobs, cards and drop-downs. GDI+ with smoothing mode
//! `AntiAlias8x8` and pixel offset `HighQuality` gives clean edges at any DPI.
//! Text stays on GDI so ClearType keeps working.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Foundation::{COLORREF, POINT, RECT};
use windows::Win32::Graphics::Gdi::HDC;

#[link(name = "gdiplus")]
unsafe extern "system" {
    fn GdiplusStartup(token: *mut usize, input: *const StartupInput, output: *mut c_void) -> i32;
    fn GdipCreateFromHDC(hdc: HDC, graphics: *mut *mut c_void) -> i32;
    fn GdipDeleteGraphics(graphics: *mut c_void) -> i32;
    fn GdipSetSmoothingMode(graphics: *mut c_void, mode: i32) -> i32;
    fn GdipSetPixelOffsetMode(graphics: *mut c_void, mode: i32) -> i32;
    fn GdipSetCompositingQuality(graphics: *mut c_void, quality: i32) -> i32;
    fn GdipCreateSolidFill(argb: u32, brush: *mut *mut c_void) -> i32;
    fn GdipDeleteBrush(brush: *mut c_void) -> i32;
    fn GdipFillRectangleI(
        graphics: *mut c_void,
        brush: *mut c_void,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> i32;
    fn GdipFillEllipseI(
        graphics: *mut c_void,
        brush: *mut c_void,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> i32;
    fn GdipCreatePath(fill_mode: i32, path: *mut *mut c_void) -> i32;
    fn GdipDeletePath(path: *mut c_void) -> i32;
    fn GdipAddPathArc(
        path: *mut c_void,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        start: f32,
        sweep: f32,
    ) -> i32;
    fn GdipClosePathFigure(path: *mut c_void) -> i32;
    fn GdipFillPath(graphics: *mut c_void, brush: *mut c_void, path: *mut c_void) -> i32;
    fn GdipCreatePen1(argb: u32, width: f32, unit: i32, pen: *mut *mut c_void) -> i32;
    fn GdipDeletePen(pen: *mut c_void) -> i32;
    fn GdipDrawLineI(
        graphics: *mut c_void,
        pen: *mut c_void,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
    ) -> i32;
}

#[repr(C)]
struct StartupInput {
    version: u32,
    debug_callback: *mut c_void,
    suppress_background: i32,
    suppress_external_codecs: i32,
}

// This gdiplus build rejects AntiAlias8x8 (6), so use plain AntiAlias (4).
const SMOOTHING_ANTIALIAS: i32 = 4;
const PIXEL_OFFSET_HIGH_QUALITY: i32 = 2;
const COMPOSITING_QUALITY_HIGH: i32 = 2;
const UNIT_PIXEL: i32 = 2;

static TOKEN: OnceLock<usize> = OnceLock::new();

fn ensure_started() -> bool {
    if TOKEN.get().is_some() {
        return true;
    }
    let input = StartupInput {
        version: 1,
        debug_callback: std::ptr::null_mut(),
        suppress_background: 0,
        suppress_external_codecs: 0,
    };
    let mut token: usize = 0;
    let status = unsafe { GdiplusStartup(&mut token, &input, std::ptr::null_mut()) };
    if status != 0 {
        return false;
    }
    TOKEN.set(token).is_ok()
}

fn argb(color: COLORREF) -> u32 {
    let c = color.0;
    let r = c & 0xff;
    let g = (c >> 8) & 0xff;
    let b = (c >> 16) & 0xff;
    0xff00_0000 | (r << 16) | (g << 8) | b
}

struct Surface {
    graphics: *mut c_void,
}

impl Surface {
    unsafe fn new(hdc: HDC) -> Option<Self> {
        if !ensure_started() {
            return None;
        }
        let mut graphics: *mut c_void = std::ptr::null_mut();
        let created = unsafe { GdipCreateFromHDC(hdc, &mut graphics) };
        if created != 0 || graphics.is_null() {
            return None;
        }
        unsafe {
            GdipSetSmoothingMode(graphics, SMOOTHING_ANTIALIAS);
            GdipSetPixelOffsetMode(graphics, PIXEL_OFFSET_HIGH_QUALITY);
            GdipSetCompositingQuality(graphics, COMPOSITING_QUALITY_HIGH);
        }
        Some(Self { graphics })
    }

    unsafe fn brush(&self, color: COLORREF) -> Option<*mut c_void> {
        let mut brush: *mut c_void = std::ptr::null_mut();
        if unsafe { GdipCreateSolidFill(argb(color), &mut brush) } != 0 {
            return None;
        }
        Some(brush)
    }

    unsafe fn fill(&self, rect: RECT, color: COLORREF) {
        if let Some(brush) = unsafe { self.brush(color) } {
            unsafe {
                GdipFillRectangleI(
                    self.graphics,
                    brush,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                );
                GdipDeleteBrush(brush);
            }
        }
    }

    unsafe fn ellipse(&self, rect: RECT, color: COLORREF) {
        if let Some(brush) = unsafe { self.brush(color) } {
            unsafe {
                GdipFillEllipseI(
                    self.graphics,
                    brush,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                );
                GdipDeleteBrush(brush);
            }
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            GdipDeleteGraphics(self.graphics);
        }
    }
}

/// Builds a closed rounded-rectangle path. `radius` is the corner radius in pixels.
unsafe fn rounded_path(rect: RECT, radius: i32) -> *mut c_void {
    let mut path: *mut c_void = std::ptr::null_mut();
    if unsafe { GdipCreatePath(0, &mut path) } != 0 || path.is_null() {
        return std::ptr::null_mut();
    }
    let d = (radius.max(0) * 2) as f32;
    let l = rect.left as f32;
    let t = rect.top as f32;
    let r = rect.right as f32;
    let b = rect.bottom as f32;
    unsafe {
        GdipAddPathArc(path, l, t, d, d, 180.0, 90.0);
        GdipAddPathArc(path, r - d, t, d, d, 270.0, 90.0);
        GdipAddPathArc(path, r - d, b - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, l, b - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
    }
    path
}

unsafe fn fill_path(graphics: *mut c_void, path: *mut c_void, color: COLORREF) {
    let mut brush: *mut c_void = std::ptr::null_mut();
    if unsafe { GdipCreateSolidFill(argb(color), &mut brush) } == 0 {
        unsafe {
            GdipFillPath(graphics, brush, path);
            GdipDeleteBrush(brush);
        }
    }
}

/// Antialiased filled rectangle.
pub unsafe fn fill_rect(hdc: HDC, rect: RECT, color: COLORREF) {
    if let Some(s) = unsafe { Surface::new(hdc) } {
        unsafe { s.fill(rect, color) };
    }
}

/// Antialiased rounded rectangle, optionally with a 1 px border.
pub unsafe fn fill_round(hdc: HDC, rect: RECT, radius: i32, fill: COLORREF, border: Option<COLORREF>) {
    let Some(s) = (unsafe { Surface::new(hdc) }) else {
        return;
    };
    let path = unsafe { rounded_path(rect, radius) };
    if path.is_null() {
        return;
    }
    unsafe {
        match border {
            Some(color) if color != fill => {
                fill_path(s.graphics, path, color);
                let inner = RECT {
                    left: rect.left + 1,
                    top: rect.top + 1,
                    right: rect.right - 1,
                    bottom: rect.bottom - 1,
                };
                let inner_path = rounded_path(inner, (radius - 1).max(0));
                if !inner_path.is_null() {
                    fill_path(s.graphics, inner_path, fill);
                    GdipDeletePath(inner_path);
                }
            }
            _ => fill_path(s.graphics, path, fill),
        }
        GdipDeletePath(path);
    }
}

/// Antialiased filled circle described by its bounding box.
pub unsafe fn fill_circle(hdc: HDC, cx: i32, cy: i32, radius: i32, color: COLORREF) {
    if let Some(s) = unsafe { Surface::new(hdc) } {
        let r = radius.max(0);
        let rect = RECT {
            left: cx - r,
            top: cy - r,
            right: cx + r,
            bottom: cy + r,
        };
        unsafe { s.ellipse(rect, color) };
    }
}

/// Antialiased line with a round-free but smoothed edge.
pub unsafe fn draw_line(hdc: HDC, from: POINT, to: POINT, color: COLORREF, width: i32) {
    let Some(s) = (unsafe { Surface::new(hdc) }) else {
        return;
    };
    let mut pen: *mut c_void = std::ptr::null_mut();
    if unsafe { GdipCreatePen1(argb(color), width.max(1) as f32, UNIT_PIXEL, &mut pen) } == 0 {
        unsafe {
            GdipDrawLineI(s.graphics, pen, from.x, from.y, to.x, to.y);
            GdipDeletePen(pen);
        }
    }
}
