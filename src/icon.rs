//! Application and tray icons, decoded from the `.ico` files embedded in the binary.
//!
//! The `.ico` payloads are the same `RT_ICON` images Windows uses for the exe icon,
//! so `CreateIconFromResourceEx` can build a crisp `HICON` at whatever size the
//! current DPI needs instead of letting the shell downscale a single bitmap.

use std::sync::Mutex;

use windows::Win32::Foundation::{BOOL, LPARAM, WPARAM};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, HICON, ICON_BIG, ICON_SMALL, IMAGE_FLAGS, LR_DEFAULTCOLOR,
    SendMessageW, WM_SETICON,
};

const APP_ICON: &[u8] = include_bytes!("../assets/icon.ico");
const TRAY_IDLE: &[u8] = include_bytes!("../assets/tray-idle.ico");
const TRAY_RECORDING: &[u8] = include_bytes!("../assets/tray-recording.ico");

/// One entry of an `.ico` file: the raw icon image plus its pixel size.
struct Entry {
    bytes: &'static [u8],
    width: u32,
}

fn entries(ico: &'static [u8]) -> Vec<Entry> {
    let mut out = Vec::new();
    if ico.len() < 6 {
        return out;
    }
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    for index in 0..count {
        let at = 6 + index * 16;
        if at + 16 > ico.len() {
            break;
        }
        let width = if ico[at] == 0 { 256u32 } else { ico[at] as u32 };
        let size = u32::from_le_bytes([ico[at + 8], ico[at + 9], ico[at + 10], ico[at + 11]]) as usize;
        let offset =
            u32::from_le_bytes([ico[at + 12], ico[at + 13], ico[at + 14], ico[at + 15]]) as usize;
        if offset + size <= ico.len() {
            out.push(Entry {
                bytes: &ico[offset..offset + size],
                width,
            });
        }
    }
    out.sort_by_key(|entry| entry.width);
    out
}

fn build(ico: &'static [u8], size: u32) -> Option<HICON> {
    let list = entries(ico);
    if list.is_empty() {
        return None;
    }
    let entry = list
        .iter()
        .find(|entry| entry.width >= size)
        .or_else(|| list.last())?;
    let icon = unsafe {
        CreateIconFromResourceEx(
            entry.bytes,
            BOOL(1),
            0x0003_0000,
            entry.width as i32,
            entry.width as i32,
            IMAGE_FLAGS(LR_DEFAULTCOLOR.0),
        )
    };
    icon.ok()
}

/// DPI-scaled pixel size the tray glyph should be drawn at.
pub fn tray_px() -> u32 {
    let dpi = unsafe { GetDpiForSystem() }.max(96);
    (16 * dpi / 96).clamp(16, 64)
}

// Raw handles are kept as `isize` so the cache can live in a `static`; the icons
// are created once per process and never destroyed before exit.
static TRAY_ICONS: Mutex<Option<(isize, isize)>> = Mutex::new(None);

/// Tray icon for the idle or the recording state, sized for the current DPI.
pub fn tray_icon(recording: bool) -> Option<HICON> {
    let size = tray_px();
    let mut guard = match TRAY_ICONS.lock() {
        Ok(guard) => guard,
        Err(_) => return None,
    };
    let icons = guard.get_or_insert_with(|| {
        let idle = build(TRAY_IDLE, size).map(|icon| icon.0 as isize).unwrap_or(0);
        let active = build(TRAY_RECORDING, size)
            .map(|icon| icon.0 as isize)
            .unwrap_or(idle);
        (idle, active)
    });
    let raw = if recording { icons.1 } else { icons.0 };
    if raw == 0 {
        None
    } else {
        Some(HICON(raw as *mut std::ffi::c_void))
    }
}

/// Sets both window icons so the taskbar, Alt+Tab and the title bar agree.
pub fn apply_window_icon(hwnd: windows::Win32::Foundation::HWND) {
    let dpi = unsafe { GetDpiForSystem() }.max(96) as u32;
    let big = build(APP_ICON, (32 * dpi / 96).clamp(32, 256));
    let small = build(APP_ICON, (16 * dpi / 96).clamp(16, 64));
    unsafe {
        if let Some(icon) = big {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_BIG as usize),
                LPARAM(icon.0 as isize),
            );
        }
        if let Some(icon) = small {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_SMALL as usize),
                LPARAM(icon.0 as isize),
            );
        }
    }
}
