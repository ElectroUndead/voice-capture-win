//! Thin Win32 helpers shared by the UI and the dictation pipeline.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    VK_V,
};

pub fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Puts text on the Windows clipboard as `CF_UNICODETEXT`.
pub fn set_clipboard_text(text: &str) -> bool {
    unsafe {
        if OpenClipboard(HWND(std::ptr::null_mut())).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        // UTF-16LE, NUL terminated.
        let mut units: Vec<u16> = text.encode_utf16().collect();
        units.push(0);
        let bytes = units.len() * std::mem::size_of::<u16>();
        let handle = match GlobalAlloc(GMEM_MOVEABLE, bytes) {
            Ok(h) => h,
            Err(_) => {
                let _ = CloseClipboard();
                return false;
            }
        };
        let ptr = GlobalLock(handle) as *mut u16;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
        let _ = GlobalUnlock(handle);
        // The clipboard owns the block now; do not free it.
        if SetClipboardData(CF_UNICODETEXT.0 as u32, HANDLE(handle.0)).is_err() {
            let _ = CloseClipboard();
            return false;
        }
        let _ = CloseClipboard();
        true
    }
}

fn modifier_pairs() -> [(VIRTUAL_KEY, VIRTUAL_KEY); 5] {
    [
        (
            VK_CONTROL,
            windows::Win32::UI::Input::KeyboardAndMouse::VK_LCONTROL,
        ),
        (VK_SHIFT, windows::Win32::UI::Input::KeyboardAndMouse::VK_LSHIFT),
        (VK_MENU, windows::Win32::UI::Input::KeyboardAndMouse::VK_LMENU),
        (VK_LWIN, VK_LWIN),
        (VK_RWIN, VK_RWIN),
    ]
}

fn is_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000 != 0 }
}

/// Modifier keys the user is physically holding right now.
pub fn held_modifiers() -> Vec<VIRTUAL_KEY> {
    let mut held = Vec::new();
    for (generic, left) in modifier_pairs() {
        if is_down(generic) || is_down(left) {
            held.push(generic);
        }
    }
    held
}

fn send(flags: &[(VIRTUAL_KEY, bool)]) -> u32 {
    let inputs: Vec<INPUT> = flags
        .iter()
        .map(|(vk, up)| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: *vk,
                    wScan: 0,
                    dwFlags: if *up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        })
        .collect();
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        crate::util::log_warn(&format!(
            "SendInput delivered {sent} of {} events: {}",
            inputs.len(),
            std::io::Error::last_os_error()
        ));
    }
    sent
}

/// Waits until the user lets go of every modifier key, then force-releases the
/// leftovers so a synthetic `Ctrl+V` cannot turn into `Ctrl+Alt+V` or worse.
pub fn release_modifiers(timeout_ms: u64) {
    let start = Instant::now();
    loop {
        let held = held_modifiers();
        if held.is_empty() {
            return;
        }
        if start.elapsed() >= Duration::from_millis(timeout_ms) {
            let releases: Vec<(VIRTUAL_KEY, bool)> = held.iter().map(|vk| (*vk, true)).collect();
            send(&releases);
            std::thread::sleep(Duration::from_millis(30));
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn foreground_title() -> String {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW};
    let hwnd = unsafe { GetForegroundWindow() };
    let mut buffer = [0u16; 256];
    let len = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..len.max(0) as usize])
}

/// Sends `Ctrl+V`. Modifiers are released first (see `release_modifiers`).
pub fn send_ctrl_v() {
    let held = held_modifiers();
    release_modifiers(1500);
    crate::util::log_info(&format!(
        "pasting Ctrl+V (modifiers before: {held:?}, foreground: {:?})",
        foreground_title()
    ));
    send(&[(VK_CONTROL, false), (VK_V, false)]);
    std::thread::sleep(Duration::from_millis(15));
    send(&[(VK_V, true), (VK_CONTROL, true)]);
}

