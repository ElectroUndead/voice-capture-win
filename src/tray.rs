//! Tray icon (mic glyph drawn at runtime) and its notifications.

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HBITMAP};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, GetCursorPos, HICON, ICONINFO, WM_APP,
};

pub const WM_TRAY: u32 = WM_APP + 1;

static TRAY_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static TRAY_ICON: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
const TRAY_ID: u32 = 1;

const SIZE: i32 = 32;

/// Mic glyph: capsule, arc, stem and base, white on transparent.
fn draw_icon() -> Option<HICON> {
    let mut pixels = vec![0u8; (SIZE * SIZE * 4) as usize];
    // Bitmaps for icons are bottom-up, so the y axis is flipped per row.
    let mut plot = |x: i32, y: i32, alpha: u8| {
        if x < 0 || y < 0 || x >= SIZE || y >= SIZE {
            return;
        }
        let row = SIZE - 1 - y;
        let index = ((row * SIZE + x) * 4) as usize;
        pixels[index] = 255;
        pixels[index + 1] = 255;
        pixels[index + 2] = 255;
        pixels[index + 3] = alpha;
    };
    let inside = |x: f32, y: f32, cx: f32, cy: f32, r: f32| {
        let dx = x - cx;
        let dy = y - cy;
        dx * dx + dy * dy <= r * r
    };
    for y in 0..SIZE {
        for x in 0..SIZE {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let mut alpha = 0u8;
            // Capsule body.
            if (12..20).contains(&x) && (8..18).contains(&y) {
                alpha = 255;
            }
            if inside(fx, fy, 15.5, 8.0, 4.0) || inside(fx, fy, 15.5, 18.0, 4.0) {
                alpha = 255;
            }
            // Cradle arc.
            let dist = ((fx - 15.5).powi(2) + (fy - 15.5).powi(2)).sqrt();
            if fy >= 15.5 && (11.0..13.0).contains(&dist) {
                alpha = 255;
            }
            // Stem and base.
            if (15..17).contains(&x) && (26..29).contains(&y) {
                alpha = 255;
            }
            if (10..21).contains(&x) && (29..31).contains(&y) {
                alpha = 255;
            }
            if alpha > 0 {
                plot(x, y, alpha);
            }
        }
    }
    unsafe {
        let color: HBITMAP = CreateBitmap(SIZE, SIZE, 1, 32, Some(pixels.as_ptr() as *const _));
        if color.is_invalid() {
            return None;
        }
        let mask: HBITMAP = CreateBitmap(SIZE, SIZE, 1, 1, None);
        let info = ICONINFO {
            fIcon: windows::Win32::Foundation::BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(color);
        let _ = DeleteObject(mask);
        icon
    }
}

fn data(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon,
        ..Default::default()
    }
}

/// Adds the tray icon (UI thread).
pub fn install(hwnd: HWND, tip: &str) {
    let icon = draw_icon().unwrap_or_default();
    TRAY_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::SeqCst);
    TRAY_ICON.store(icon.0 as isize, std::sync::atomic::Ordering::SeqCst);
    let mut notify = data(hwnd, icon);
    let units: Vec<u16> = tip.encode_utf16().take(127).collect();
    notify.szTip[..units.len()].copy_from_slice(&units);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &notify);
        // Explorer may start late; a second call also refreshes the icon.
        let _ = Shell_NotifyIconW(NIM_MODIFY, &notify);
    }
}

pub fn update_tip(tip: &str) {
    let raw = TRAY_HWND.load(std::sync::atomic::Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut std::ffi::c_void);
    let icon = HICON(TRAY_ICON.load(std::sync::atomic::Ordering::SeqCst) as *mut std::ffi::c_void);
    let mut notify = data(hwnd, icon);
    let units: Vec<u16> = tip.encode_utf16().take(127).collect();
    notify.szTip[..units.len()].copy_from_slice(&units);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &notify);
    }
}

pub fn remove() {
    let raw = TRAY_HWND.load(std::sync::atomic::Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut std::ffi::c_void);
    let icon = HICON(TRAY_ICON.load(std::sync::atomic::Ordering::SeqCst) as *mut std::ffi::c_void);
    let notify = data(hwnd, icon);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &notify);
        if !icon.is_invalid() {
            let _ = DestroyIcon(icon);
        }
    }
    TRAY_HWND.store(0, std::sync::atomic::Ordering::SeqCst);
    TRAY_ICON.store(0, std::sync::atomic::Ordering::SeqCst);
}

pub fn popup_point() -> (i32, i32) {
    let mut point = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut point);
    }
    (point.x, point.y)
}
