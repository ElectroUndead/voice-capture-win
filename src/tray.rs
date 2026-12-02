//! Tray icon and its notifications.
//!
//! The glyph itself comes from `assets/tray-*.ico` through [`crate::icon`], which
//! builds it at the size the current DPI asks for; the tray only carries the state.

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, HICON, WM_APP};

pub const WM_TRAY: u32 = WM_APP + 1;

static TRAY_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static TRAY_TIP: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static TRAY_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const TRAY_ID: u32 = 1;

fn current_icon() -> Option<HICON> {
    crate::icon::tray_icon(TRAY_ACTIVE.load(std::sync::atomic::Ordering::SeqCst))
}

fn data(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
    let mut notify = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon,
        ..Default::default()
    };
    if let Ok(guard) = TRAY_TIP.lock() {
        if let Some(tip) = guard.as_ref() {
            let units: Vec<u16> = tip.encode_utf16().take(127).collect();
            notify.szTip[..units.len()].copy_from_slice(&units);
        }
    }
    notify
}

/// Adds the tray icon (UI thread).
pub fn install(hwnd: HWND, tip: &str) {
    if let Ok(mut guard) = TRAY_TIP.lock() {
        *guard = Some(tip.to_string());
    }
    TRAY_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::SeqCst);
    let icon = current_icon().unwrap_or_default();
    let notify = data(hwnd, icon);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &notify);
        // Explorer may start late; a second call also refreshes the icon.
        let _ = Shell_NotifyIconW(NIM_MODIFY, &notify);
    }
}

fn modify() {
    let raw = TRAY_HWND.load(std::sync::atomic::Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut std::ffi::c_void);
    let icon = current_icon().unwrap_or_default();
    let notify = data(hwnd, icon);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &notify);
    }
}

pub fn update_tip(tip: &str) {
    if let Ok(mut guard) = TRAY_TIP.lock() {
        let same = guard.as_deref() == Some(tip);
        if same {
            return;
        }
        *guard = Some(tip.to_string());
    }
    modify();
}

/// Switches the tray glyph between idle and recording.
pub fn set_active(active: bool) {
    if TRAY_ACTIVE.swap(active, std::sync::atomic::Ordering::SeqCst) == active {
        return;
    }
    crate::util::log_info(&format!(
        "tray glyph: {}",
        if active { "recording" } else { "idle" }
    ));
    modify();
}

pub fn remove() {
    let raw = TRAY_HWND.load(std::sync::atomic::Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut std::ffi::c_void);
    let notify = data(hwnd, current_icon().unwrap_or_default());
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &notify);
    }
    TRAY_HWND.store(0, std::sync::atomic::Ordering::SeqCst);
}

pub fn popup_point() -> (i32, i32) {
    let mut point = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut point);
    }
    (point.x, point.y)
}
