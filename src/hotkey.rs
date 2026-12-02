//! Low-level keyboard hook: hold-to-talk hotkey, `Esc` cancel, hotkey capture.

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Sender, channel};

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_ESCAPE, VK_LMENU, VK_LWIN, VK_MENU,
    VK_RCONTROL, VK_RMENU, VK_RWIN, VK_RSHIFT, VK_SHIFT, VK_CONTROL, VK_LCONTROL, VK_LSHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, KBDLLHOOKSTRUCT_FLAGS,
    LLKHF_INJECTED, MSG,
    PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::settings::Hotkey;

#[derive(Clone, Debug)]
pub enum HookEvent {
    Pressed,
    Released,
    Cancelled,
    /// Escape pressed outside a recording: hide the card if one is showing.
    Dismiss,
    /// Hotkey capture finished (settings dialog).
    Captured(Hotkey),
    /// Modifier set changed while capturing, so the dialog can show progress.
    CaptureModifiers(bool, bool, bool, bool),
}

struct HookState {
    tx: Sender<HookEvent>,
    hotkey: Mutex<Hotkey>,
    trigger_down: AtomicBool,
    capturing: AtomicBool,
    recording: AtomicBool,
    ctrl: AtomicBool,
    alt: AtomicBool,
    shift: AtomicBool,
    win: AtomicBool,
    thread_id: AtomicU32,
}

static STATE: OnceLock<HookState> = OnceLock::new();

fn allow_injected() -> bool {
    static ALLOW: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ALLOW.get_or_init(|| {
        std::env::var("VC_ALLOW_INJECTED")
            .map(|v| v == "1")
            .unwrap_or(false)
    })
}

fn state() -> &'static HookState {
    STATE.get().expect("hook not initialised")
}

fn reset_modifiers(state: &HookState) {
    for flag in [
        &state.ctrl,
        &state.alt,
        &state.shift,
        &state.win,
    ] {
        flag.store(false, Ordering::SeqCst);
    }
}

fn apply_modifier(state: &HookState, vk: u32, down: bool) {
    let flag = match vk {
        v if v == VK_CONTROL.0 as u32 || v == VK_LCONTROL.0 as u32 || v == VK_RCONTROL.0 as u32 => {
            &state.ctrl
        }
        v if v == VK_SHIFT.0 as u32 || v == VK_LSHIFT.0 as u32 || v == VK_RSHIFT.0 as u32 => {
            &state.shift
        }
        v if v == VK_MENU.0 as u32 || v == VK_LMENU.0 as u32 || v == VK_RMENU.0 as u32 => {
            &state.alt
        }
        v if v == VK_LWIN.0 as u32 || v == VK_RWIN.0 as u32 => &state.win,
        _ => return,
    };
    flag.store(down, Ordering::SeqCst);
}

fn is_modifier(vk: u32) -> bool {
    matches!(
        vk,
        v if v == VK_CONTROL.0 as u32
            || v == VK_LCONTROL.0 as u32
            || v == VK_RCONTROL.0 as u32
            || v == VK_SHIFT.0 as u32
            || v == VK_LSHIFT.0 as u32
            || v == VK_RSHIFT.0 as u32
            || v == VK_MENU.0 as u32
            || v == VK_LMENU.0 as u32
            || v == VK_RMENU.0 as u32
            || v == VK_LWIN.0 as u32
            || v == VK_RWIN.0 as u32
    )
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code != HC_ACTION as i32 {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }
    let state = state();
    let data = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
    let flags = KBDLLHOOKSTRUCT_FLAGS(data.flags.0);
    // Injected events are ignored so our own Ctrl+V never re-triggers the
    // hotkey. `VC_ALLOW_INJECTED=1` disables that guard for automated tests.
    if flags.contains(LLKHF_INJECTED) && !allow_injected() {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let msg = wparam.0 as u32;
    let vk = data.vkCode;
    let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
    let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
    if !down && !up {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }
    if allow_injected() {
        crate::util::log_info(&format!(
            "hook: vk={vk} down={down} injected={}",
            flags.contains(LLKHF_INJECTED)
        ));
    }

    apply_modifier(state, vk, down);

    // Hotkey capture mode for the settings dialog.
    if state.capturing.load(Ordering::SeqCst) {
        if is_modifier(vk) {
            if down {
                let _ = state.tx.send(HookEvent::CaptureModifiers(
                    state.ctrl.load(Ordering::SeqCst),
                    state.alt.load(Ordering::SeqCst),
                    state.shift.load(Ordering::SeqCst),
                    state.win.load(Ordering::SeqCst),
                ));
            }
            return unsafe { CallNextHookEx(None, code, wparam, lparam) };
        }
        if down {
            let hotkey = Hotkey {
                ctrl: state.ctrl.load(Ordering::SeqCst),
                alt: state.alt.load(Ordering::SeqCst),
                shift: state.shift.load(Ordering::SeqCst),
                win: state.win.load(Ordering::SeqCst),
                vk,
            };
            state.capturing.store(false, Ordering::SeqCst);
            let _ = state.tx.send(HookEvent::Captured(hotkey));
            return LRESULT(1);
        }
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    // Escape aborts an in-flight recording.
    if vk == VK_ESCAPE.0 as u32 && state.recording.load(Ordering::SeqCst) {
        if down {
            let _ = state.tx.send(HookEvent::Cancelled);
        }
        return LRESULT(1);
    }

    // A finished or failed card can be dismissed with Escape too; with no card
    // on screen the key passes through untouched, so Escape keeps closing
    // dialogs in other applications.
    if vk == VK_ESCAPE.0 as u32 && down && crate::overlay::is_card_visible() {
        let _ = state.tx.send(HookEvent::Dismiss);
        return LRESULT(1);
    }

    let hotkey = state.hotkey.lock().expect("hotkey poison").clone();
    if vk == hotkey.vk {
        if down {
            if state.trigger_down.load(Ordering::SeqCst) {
                return LRESULT(1);
            }
            let ctrl = state.ctrl.load(Ordering::SeqCst);
            let alt = state.alt.load(Ordering::SeqCst);
            let shift = state.shift.load(Ordering::SeqCst);
            let win = state.win.load(Ordering::SeqCst);
            if ctrl == hotkey.ctrl && alt == hotkey.alt && shift == hotkey.shift && win == hotkey.win
            {
                state.trigger_down.store(true, Ordering::SeqCst);
                let _ = state.tx.send(HookEvent::Pressed);
                return LRESULT(1);
            }
        } else if up && state.trigger_down.load(Ordering::SeqCst) {
            state.trigger_down.store(false, Ordering::SeqCst);
            let _ = state.tx.send(HookEvent::Released);
            return LRESULT(1);
        }
    }

    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Starts the hook thread and returns the event receiver.
pub fn spawn(initial: Hotkey) -> Result<std::sync::mpsc::Receiver<HookEvent>, String> {
    let (tx, rx) = channel();
    STATE
        .set(HookState {
            tx,
            hotkey: Mutex::new(initial),
            trigger_down: AtomicBool::new(false),
            capturing: AtomicBool::new(false),
            recording: AtomicBool::new(false),
            ctrl: AtomicBool::new(false),
            alt: AtomicBool::new(false),
            shift: AtomicBool::new(false),
            win: AtomicBool::new(false),
            thread_id: AtomicU32::new(0),
        })
        .ok()
        .ok_or_else(|| "hook already running".to_string())?;
    crate::util::log_info(&format!(
        "keyboard hook ready, injected events accepted: {}",
        allow_injected()
    ));

    let (ready_tx, ready_rx) = channel::<Result<(), String>>();
    std::thread::Builder::new()
        .name("keyboard-hook".into())
        .spawn(move || unsafe {
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), None, 0);
            match hook {
                Ok(hook) => {
                    state().thread_id.store(
                        windows::Win32::System::Threading::GetCurrentThreadId(),
                        Ordering::SeqCst,
                    );
                    let _ = ready_tx.send(Ok(()));
                    let mut msg = MSG::default();
                    loop {
                        let ret = GetMessageW(&mut msg, None, 0, 0);
                        if ret.0 <= 0 {
                            break;
                        }
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    let _ = UnhookWindowsHookEx(hook);
                }
                Err(err) => {
                    let _ = ready_tx.send(Err(format!("cannot install keyboard hook: {err}")));
                }
            }
        })
        .map_err(|e| format!("cannot spawn hook thread: {e}"))?;

    match ready_rx.recv() {
        Ok(Ok(())) => Ok(rx),
        Ok(Err(err)) => Err(err),
        Err(_) => Err("hook thread died".to_string()),
    }
}

pub fn update_hotkey(hotkey: Hotkey) {
    let state = state();
    *state.hotkey.lock().expect("hotkey poison") = hotkey;
    state.trigger_down.store(false, Ordering::SeqCst);
}
pub fn set_capturing(on: bool) {
    if let Some(state) = STATE.get() {
        state.capturing.store(on, Ordering::SeqCst);
    }
}

pub fn set_recording(on: bool) {
    if let Some(state) = STATE.get() {
        state.recording.store(on, Ordering::SeqCst);
    }
}

/// Re-syncs modifier state after the hook was busy (e.g. after a paste).
pub fn refresh_modifiers() {
    if let Some(state) = STATE.get() {
        reset_modifiers(state);
        unsafe {
            state
                .ctrl
                .store(GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000 != 0, Ordering::SeqCst);
            state
                .alt
                .store(GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000 != 0, Ordering::SeqCst);
            state
                .shift
                .store(GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000 != 0, Ordering::SeqCst);
            state
                .win
                .store(
                    GetAsyncKeyState(VK_LWIN.0 as i32) as u16 & 0x8000 != 0
                        || GetAsyncKeyState(VK_RWIN.0 as i32) as u16 & 0x8000 != 0,
                    Ordering::SeqCst,
                );
        }
    }
}

pub fn quit() {
    if let Some(state) = STATE.get() {
        let id = state.thread_id.load(Ordering::SeqCst);
        if id != 0 {
            unsafe {
                let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

