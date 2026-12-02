//! Settings window: hotkey capture, microphone, model, toggles.

use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetStockObject, DEFAULT_GUI_FONT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetDlgItem, GetWindowLongPtrW,
    LoadCursorW, RegisterClassW, SendMessageW, SetWindowLongPtrW, SetWindowTextW, ShowWindow,
    WINDOW_STYLE,
    BM_GETCHECK, BM_SETCHECK, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, CBS_DROPDOWNLIST,
    CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, GetClientRect, GetWindowRect, GWLP_USERDATA,
    IDC_ARROW, SW_SHOW, SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
    WM_CLOSE, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_SETFONT, WNDCLASSW, WS_BORDER, WS_CAPTION,
    WS_CHILD, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

use crate::app::App;
use crate::hotkey;
use crate::settings::Hotkey;
use crate::win::to_wide;

const ID_HOTKEY_LABEL: i32 = 1;
const ID_HOTKEY_BUTTON: i32 = 2;
const ID_MIC_COMBO: i32 = 4;
const ID_MODEL_COMBO: i32 = 6;
const ID_AUTOPASTE: i32 = 7;
const ID_SERVER: i32 = 8;
const ID_SAVE: i32 = 9;
const ID_CANCEL: i32 = 10;
const ID_STATUS: i32 = 11;

const CLIENT_WIDTH: i32 = 480;
const CLIENT_HEIGHT: i32 = 384;

/// One font for the whole window, created in `build` and applied to every control.
static UI_FONT: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

fn dpi_scale(window: HWND) -> f32 {
    (unsafe { GetDpiForWindow(window) }.max(96) as f32) / 96.0
}

static SETTINGS_HWND: AtomicIsize = AtomicIsize::new(0);

struct Ui {
    app: Arc<App>,
    hotkey: Hotkey,
    capturing: bool,
    devices: Vec<String>,
}

fn ui(hwnd: HWND) -> Option<&'static mut Ui> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Ui;
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { &mut *ptr })
    }
}

fn child(
    parent: HWND,
    class: windows::core::PCWSTR,
    text: &str,
    style: windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
) -> HWND {
    let text = to_wide(text);
    unsafe {
        let hwnd = CreateWindowExW(
            Default::default(),
            class,
            windows::core::PCWSTR(text.as_ptr()),
            WS_CHILD | WS_VISIBLE | style,
            x,
            y,
            w,
            h,
            parent,
            windows::Win32::UI::WindowsAndMessaging::HMENU(id as *mut std::ffi::c_void),
            GetModuleHandleW(None).unwrap_or_default(),
            None,
        )
        .unwrap_or_default();
        let own = UI_FONT.load(std::sync::atomic::Ordering::SeqCst);
        let font = if own != 0 {
            windows::Win32::Graphics::Gdi::HFONT(own as *mut std::ffi::c_void)
        } else {
            windows::Win32::Graphics::Gdi::HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
        };
        let _ = SendMessageW(
            hwnd,
            WM_SETFONT,
            WPARAM(font.0 as usize),
            LPARAM(1),
        );
        hwnd
    }
}

fn set_text(hwnd: HWND, id: i32, text: &str) {
    if let Ok(control) = unsafe { GetDlgItem(hwnd, id) } {
        let wide = to_wide(text);
        unsafe {
            let _ = SetWindowTextW(control, windows::core::PCWSTR(wide.as_ptr()));
        }
    }
}

fn combo_select(hwnd: HWND, id: i32, index: i32) {
    if let Ok(control) = unsafe { GetDlgItem(hwnd, id) } {
        unsafe {
            SendMessageW(
                control,
                CB_SETCURSEL,
                WPARAM(index.max(0) as usize),
                LPARAM(0),
            );
        }
    }
}

fn combo_add(hwnd: HWND, id: i32, text: &str) {
    if let Ok(control) = unsafe { GetDlgItem(hwnd, id) } {
        let wide = to_wide(text);
        unsafe {
            SendMessageW(
                control,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(wide.as_ptr() as isize),
            );
        }
    }
}

fn combo_index(hwnd: HWND, id: i32) -> i32 {
    if let Ok(control) = unsafe { GetDlgItem(hwnd, id) } {
        let result = unsafe { SendMessageW(control, CB_GETCURSEL, WPARAM(0), LPARAM(0)) };
        return result.0 as i32;
    }
    -1
}

fn check(hwnd: HWND, id: i32) -> bool {
    if let Ok(control) = unsafe { GetDlgItem(hwnd, id) } {
        let result = unsafe { SendMessageW(control, BM_GETCHECK, WPARAM(0), LPARAM(0)) };
        return result.0 != 0;
    }
    false
}

fn set_check(hwnd: HWND, id: i32, on: bool) {
    if let Ok(control) = unsafe { GetDlgItem(hwnd, id) } {
        unsafe {
            SendMessageW(
                control,
                BM_SETCHECK,
                WPARAM(if on { 1 } else { 0 }),
                LPARAM(0),
            );
        }
    }
}

fn build(window: HWND, app: &Arc<App>, hotkey: Hotkey, devices: Vec<String>) {
    let static_class = windows::core::w!("STATIC");
    let button_class = windows::core::w!("BUTTON");
    let combo_class = windows::core::w!("COMBOBOX");

    let scale = dpi_scale(window);
    let u = |value: i32| (value as f32 * scale).round() as i32;
    let pad = u(24);
    let field_h = u(32);
    let label_h = u(17);
    let row_gap = u(52);
    let field_w = u(432);
    let half_w = u(206);

    // Segoe UI at 10 pt, scaled for the monitor the window opened on.
    let font = unsafe {
        windows::Win32::Graphics::Gdi::CreateFontW(
            -u(14),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            windows::core::w!("Segoe UI"),
        )
    };
    UI_FONT.store(font.0 as isize, std::sync::atomic::Ordering::SeqCst);

    let mut y = pad;
    child(window, static_class, "Клавиша записи (удерживать)", Default::default(), pad, y, field_w, label_h, 0);
    y += u(21);
    child(
        window,
        static_class,
        &hotkey.describe(),
        WS_BORDER | WINDOW_STYLE(0x0200), // SS_CENTERIMAGE: text vertically centred
        pad,
        y,
        half_w,
        field_h,
        ID_HOTKEY_LABEL,
    );
    child(
        window,
        button_class,
        "Изменить…",
        WS_TABSTOP,
        pad + half_w + u(12),
        y,
        field_w - half_w - u(12),
        field_h,
        ID_HOTKEY_BUTTON,
    );
    y += row_gap;

    child(window, static_class, "Микрофон", Default::default(), pad, y, field_w, label_h, 0);
    y += u(21);
    child(
        window,
        combo_class,
        "",
        WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_TABSTOP,
        pad,
        y,
        field_w,
        u(260),
        ID_MIC_COMBO,
    );
    y += row_gap;

    child(window, static_class, "Модель распознавания", Default::default(), pad, y, field_w, label_h, 0);
    y += u(21);
    child(
        window,
        combo_class,
        "",
        WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_TABSTOP,
        pad,
        y,
        field_w,
        u(160),
        ID_MODEL_COMBO,
    );
    y += row_gap + u(4);

    child(
        window,
        button_class,
        "Вставлять текст автоматически (Ctrl+V)",
        WS_TABSTOP | WINDOW_STYLE(3),
        pad,
        y,
        field_w,
        u(24),
        ID_AUTOPASTE,
    );
    y += u(30);
    child(
        window,
        button_class,
        "Локальный сервер 127.0.0.1:8791",
        WS_TABSTOP | WINDOW_STYLE(3),
        pad,
        y,
        field_w,
        u(24),
        ID_SERVER,
    );

    // Footer: status on the left, buttons on the right.
    let button_y = u(CLIENT_HEIGHT) - pad - u(32);
    child(
        window,
        static_class,
        "",
        Default::default(),
        pad,
        button_y - u(26),
        field_w,
        u(18),
        ID_STATUS,
    );
    child(
        window,
        button_class,
        "Отмена",
        WS_TABSTOP,
        u(CLIENT_WIDTH) - pad - u(110),
        button_y,
        u(110),
        u(32),
        ID_CANCEL,
    );
    child(
        window,
        button_class,
        "Сохранить",
        WS_TABSTOP | WINDOW_STYLE(1), // BS_DEFPUSHBUTTON
        u(CLIENT_WIDTH) - pad - u(110) - u(12) - u(120),
        button_y,
        u(120),
        u(32),
        ID_SAVE,
    );

    // Populate combos.
    combo_add(window, ID_MIC_COMBO, "По умолчанию (системный)");
    for device in &devices {
        combo_add(window, ID_MIC_COMBO, device);
    }
    combo_add(window, ID_MODEL_COMBO, "GigaAM v4 (рекомендуется)");
    combo_add(window, ID_MODEL_COMBO, "GigaAM v3 (русский)");

    let (mic_index, model_index, auto_paste, server) = {
        let settings = app.settings.lock().expect("settings");
        let mic_index = settings
            .microphone
            .as_ref()
            .and_then(|name| devices.iter().position(|d| d == name))
            .map(|index| index as i32 + 1)
            .unwrap_or(0);
        let model_index = if settings.model == "v3" { 1 } else { 0 };
        (mic_index, model_index, settings.auto_paste, settings.server_enabled)
    };
    combo_select(window, ID_MIC_COMBO, mic_index);
    combo_select(window, ID_MODEL_COMBO, model_index);
    set_check(window, ID_AUTOPASTE, auto_paste);
    set_check(window, ID_SERVER, server);
    let ready = if app.engine.is_ready() { "модель загружена" } else { "модель не загружена" };
    let server_state = if server { "сервер включён" } else { "сервер выключен" };
    set_text(window, ID_STATUS, &format!("{ready} · {server_state}"));
}

unsafe extern "system" fn wnd_proc(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as i32;
            match id {
                ID_HOTKEY_BUTTON => {
                    if let Some(state) = ui(window) {
                        state.capturing = true;
                        hotkey::set_capturing(true);
                        set_text(window, ID_HOTKEY_LABEL, "Нажмите сочетание…");
                        set_text(window, ID_STATUS, "Нажмите клавишу вместе с нужными модификаторами");
                    }
                }
                ID_SAVE => save(window),
                ID_CANCEL => {
                    let _ = unsafe { DestroyWindow(window) };
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CREATE => LRESULT(0),
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(window) };
            LRESULT(0)
        }
        WM_DESTROY => {
            hotkey::set_capturing(false);
            let ptr = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *mut Ui;
            if !ptr.is_null() {
                unsafe {
                    let _ = SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                }
            }
            SETTINGS_HWND.store(0, Ordering::SeqCst);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(window, msg, wparam, lparam) },
    }
}

fn save(window: HWND) {
    let state = match ui(window) {
        Some(state) => state,
        None => return,
    };
    let mic_index = combo_index(window, ID_MIC_COMBO);
    let model_index = combo_index(window, ID_MODEL_COMBO);
    let auto_paste = check(window, ID_AUTOPASTE);
    let server = check(window, ID_SERVER);
    let mic = if mic_index <= 0 {
        None
    } else {
        state.devices.get(mic_index as usize - 1).cloned()
    };
    let model = if model_index == 1 { "v3" } else { "v4" };
    let (model_changed, server_changed) = {
        let mut settings = match state.app.settings.lock() {
            Ok(settings) => settings,
            Err(_) => return,
        };
        let model_changed = settings.model != model;
        let server_changed = settings.server_enabled != server;
        settings.microphone = mic;
        settings.model = model.to_string();
        settings.auto_paste = auto_paste;
        settings.server_enabled = server;
        settings.hotkey = state.hotkey.clone();
        settings.save();
        (model_changed, server_changed)
    };
    hotkey::update_hotkey(state.hotkey.clone());
    if model_changed {
        state.app.apply_model();
    }
    if server_changed {
        state.app.apply_server();
    }
    state.app.update_tip();
    let _ = unsafe { DestroyWindow(window) };
}

/// Opens (or focuses) the settings window.
pub fn open(app: Arc<App>) {
    let existing = SETTINGS_HWND.load(Ordering::SeqCst);
    if existing != 0 {
        let hwnd = HWND(existing as *mut std::ffi::c_void);
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
        }
        return;
    }
    unsafe {
        let instance = GetModuleHandleW(None).expect("module");
        let class_name = windows::core::w!("VCSettingsWindow");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            // White background so the static labels blend with the window instead of
            // showing the default dialog-grey band behind their text.
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH((15 + 1) as *mut std::ffi::c_void),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let window = match CreateWindowExW(
            Default::default(),
            class_name,
            windows::core::w!("VoiceCapture — настройки"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            460,
            336,
            None,
            None,
            windows::Win32::Foundation::HINSTANCE(instance.0),
            None,
        ) {
            Ok(window) => {
                // The frame eats a different amount of pixels at every DPI, so size the window
                // from the client area the controls actually need.
                let mut outer = RECT::default();
                let mut client = RECT::default();
                let _ = GetWindowRect(window, &mut outer);
                let _ = GetClientRect(window, &mut client);
                let frame_w = (outer.right - outer.left) - (client.right - client.left);
                let frame_h = (outer.bottom - outer.top) - (client.bottom - client.top);
                let _ = SetWindowPos(
                    window,
                    None,
                    0,
                    0,
                    (CLIENT_WIDTH as f32 * dpi_scale(window)).round() as i32 + frame_w,
                    (CLIENT_HEIGHT as f32 * dpi_scale(window)).round() as i32 + frame_h,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                window
            }
            Err(err) => {
                crate::util::log_error(&format!("cannot create settings window: {err}"));
                return;
            }
        };
        let (hotkey, devices) = {
            let settings = app.settings.lock().expect("settings");
            (settings.hotkey.clone(), crate::audio::list_inputs())
        };
        let names: Vec<String> = devices.iter().map(|d| d.name.clone()).collect();
        let state = Box::new(Ui {
            app,
            hotkey,
            capturing: false,
            devices: names,
        });
        let raw = Box::into_raw(state);
        SetWindowLongPtrW(window, GWLP_USERDATA, raw as isize);
        let state = &*raw;
        build(window, &state.app, state.hotkey.clone(), state.devices.clone());
        SETTINGS_HWND.store(window.0 as isize, Ordering::SeqCst);
        let _ = ShowWindow(window, SW_SHOW);
        let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(window);
    }
}

pub fn on_captured(_app: &Arc<App>, captured: Hotkey) {
    let raw = SETTINGS_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let window = HWND(raw as *mut std::ffi::c_void);
    if let Some(state) = ui(window) {
        if !state.capturing {
            return;
        }
        state.capturing = false;
        state.hotkey = captured;
        hotkey::set_capturing(false);
    }
    if let Some(state) = ui(window) {
        let text = state.hotkey.describe();
        set_text(window, ID_HOTKEY_LABEL, &text);
        set_text(window, ID_STATUS, "Нажмите «Сохранить», чтобы применить");
    }
}

pub fn on_modifiers(ctrl: bool, alt: bool, shift: bool, win: bool) {
    let raw = SETTINGS_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let window = HWND(raw as *mut std::ffi::c_void);
    let captured = match ui(window) {
        Some(state) if state.capturing => state.capturing,
        _ => false,
    };
    if !captured {
        return;
    }
    let mut parts = Vec::new();
    if ctrl {
        parts.push("Ctrl");
    }
    if alt {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    if win {
        parts.push("Win");
    }
    if parts.is_empty() {
        return;
    }
    set_text(window, ID_HOTKEY_LABEL, &format!("{}+…", parts.join("+")));
}
