//! Settings window: a custom-drawn, Windows 11 style dialog.
//!
//! Stock Win32 controls look like Windows 95 no matter which theme is selected, so this
//! window paints itself: rounded cards, pill switches, flat buttons and its own rounded
//! drop-down. Only the frame is left to the system — DWM rounds it and paints a dark
//! title bar when the user runs a dark theme.

#![allow(unsafe_op_in_unsafe_fn)]

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BACKGROUND_MODE, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreateSolidBrush, DRAW_TEXT_FORMAT, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_VCENTER,
    ClientToScreen, DeleteDC, DeleteObject, EndPaint, BeginPaint, GetTextExtentPoint32W, HDC,
    HFONT, HGDIOBJ, InvalidateRect, PAINTSTRUCT, SRCCOPY, ScreenToClient, SelectObject, SetBkMode,
    SetTextColor,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, CW_USEDEFAULT, DefWindowProcW,
    DestroyWindow, GWLP_USERDATA, GetClientRect, GetCursorPos, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowRect, IDC_ARROW, IDC_HAND, LoadCursorW, MA_NOACTIVATE, RegisterClassW,
    SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOW, SW_SHOWNOACTIVATE,
    SetCursor, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP,
    SetTimer, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WM_SETTINGCHANGE,
    WM_TIMER, WNDCLASSW, KillTimer,
    WS_CAPTION, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_OVERLAPPED, WS_POPUP,
    WS_SYSMENU,
};

use crate::app::App;
use crate::hotkey;
use crate::settings::Hotkey;

// Hit targets. The drop-down list is a separate window and never appears here.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hit {
    Edit,
    Auto,
    Mic,
    Model,
    Server,
    Autostart,
    Save,
    Cancel,
}

struct Fonts {
    body: HFONT,
    body_semi: HFONT,
    small: HFONT,
    small_semi: HFONT,
}

struct Ui {
    app: Arc<App>,
    hotkey: Hotkey,
    capturing: bool,
    devices: Vec<String>,
    mic_index: usize,
    model_index: usize,
    auto_paste: bool,
    server: bool,
    autostart: bool,
    status: String,
    status_hint: bool,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    popup: HWND,
    dark: bool,
    scale: f32,
    fonts: Fonts,
}

static SETTINGS_HWND: AtomicIsize = AtomicIsize::new(0);

// ---------------------------------------------------------------- design units

const DESIGN_W: i32 = 520;
const DESIGN_H: i32 = 686;
const PAD: i32 = 24;
const CARD_PAD: i32 = 18;
const ROW_H: i32 = 36;
const ROW_GAP: i32 = 8;
const CARD_RADIUS: i32 = 12;
const STATUS_TIMER: usize = 1;
const FIELD_RADIUS: i32 = 8;

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | ((g as u32) << 8) | ((b as u32) << 16))
}

const WHITE: COLORREF = COLORREF(0x00ff_ffff);

struct Palette {
    bg: COLORREF,
    card: COLORREF,
    border: COLORREF,
    text: COLORREF,
    muted: COLORREF,
    field: COLORREF,
    field_border: COLORREF,
    accent: COLORREF,
    on_accent: COLORREF,
    hover: COLORREF,
    tint: COLORREF,
    switch_off: COLORREF,
}

fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            bg: rgb(0x20, 0x20, 0x20),
            card: rgb(0x2b, 0x2b, 0x2b),
            border: rgb(0x3a, 0x3a, 0x3a),
            text: rgb(0xf2, 0xf2, 0xf2),
            muted: rgb(0x9c, 0x9c, 0x9c),
            field: rgb(0x32, 0x32, 0x32),
            field_border: rgb(0x4a, 0x4a, 0x4a),
            accent: rgb(0x5e, 0xe0, 0xc0),
            on_accent: rgb(0x08, 0x1c, 0x17),
            hover: rgb(0x35, 0x35, 0x35),
            tint: rgb(0x1f, 0x3d, 0x36),
            switch_off: rgb(0x5a, 0x5a, 0x5a),
        }
    } else {
        Palette {
            bg: rgb(0xf3, 0xf3, 0xf3),
            card: rgb(0xff, 0xff, 0xff),
            border: rgb(0xe4, 0xe4, 0xe4),
            text: rgb(0x1a, 0x1a, 0x1a),
            muted: rgb(0x6a, 0x6a, 0x6a),
            field: rgb(0xfb, 0xfb, 0xfb),
            field_border: rgb(0xd6, 0xd6, 0xd6),
            accent: rgb(0x10, 0x83, 0x6d),
            on_accent: WHITE,
            hover: rgb(0xf0, 0xf0, 0xf0),
            tint: rgb(0xe7, 0xf4, 0xf0),
            switch_off: rgb(0xae, 0xae, 0xae),
        }
    }
}

fn dpi_scale(window: HWND) -> f32 {
    (unsafe { GetDpiForWindow(window) }.max(96) as f32) / 96.0
}

fn system_dark() -> bool {
    let mut value: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            windows::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            windows::core::w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    status.0 == 0 && value == 0
}

// ---------------------------------------------------------------- geometry

struct Layout {
    head1: RECT,
    card1: RECT,
    chip: RECT,
    edit: RECT,
    auto_row: RECT,
    auto_toggle: RECT,
    head2: RECT,
    card2: RECT,
    mic_row: RECT,
    mic_field: RECT,
    model_row: RECT,
    model_field: RECT,
    head3: RECT,
    card3: RECT,
    server_row: RECT,
    server_toggle: RECT,
    server_hint: RECT,
    head4: RECT,
    card4: RECT,
    autostart_row: RECT,
    autostart_toggle: RECT,
    status: RECT,
    save: RECT,
    cancel: RECT,
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

fn layout(window: &Ui) -> Layout {
    let s = window.scale;
    let u = |v: i32| (v as f32 * s).round() as i32;
    let pad = u(PAD);
    let card_w = u(DESIGN_W - PAD * 2);
    let row_h = u(ROW_H);
    let card_h = u(CARD_PAD * 2) + row_h * 2 + u(ROW_GAP);
    let mut y = u(20);

    let head1 = rect(pad, y, card_w, u(16));
    y += u(24);
    let card1 = rect(pad, y, card_w, card_h);
    let r1 = y + u(CARD_PAD) + (row_h - u(32)) / 2;
    let chip = rect(pad + card_w - u(CARD_PAD) - u(160), r1, u(160), u(32));
    let edit = rect(chip.left - u(10) - u(104), r1, u(104), u(32));
    let r2 = y + u(CARD_PAD) + row_h + u(ROW_GAP);
    let auto_row = rect(pad, r2, card_w, row_h);
    let auto_toggle =
        rect(pad + card_w - u(CARD_PAD) - u(46), r2 + (row_h - u(26)) / 2, u(46), u(26));
    y = card1.bottom + u(22);

    let head2 = rect(pad, y, card_w, u(16));
    y += u(24);
    let card2 = rect(pad, y, card_w, card_h);
    let m1 = y + u(CARD_PAD);
    let mic_row = rect(pad, m1, card_w, row_h);
    let mic_field = rect(pad + card_w - u(CARD_PAD) - u(250), m1 + (row_h - u(32)) / 2, u(250), u(32));
    let m2 = m1 + row_h + u(ROW_GAP);
    let model_row = rect(pad, m2, card_w, row_h);
    let model_field =
        rect(pad + card_w - u(CARD_PAD) - u(250), m2 + (row_h - u(32)) / 2, u(250), u(32));
    y = card2.bottom + u(22);

    let head3 = rect(pad, y, card_w, u(16));
    y += u(24);
    let card3 = rect(pad, y, card_w, u(CARD_PAD * 2) + row_h + u(20));
    let s1 = y + u(CARD_PAD);
    let server_row = rect(pad, s1, card_w, row_h);
    let server_toggle =
        rect(pad + card_w - u(CARD_PAD) - u(46), s1 + (row_h - u(26)) / 2, u(46), u(26));
    let server_hint = rect(pad + u(CARD_PAD), s1 + row_h, card_w - u(CARD_PAD * 2), u(18));
    y = card3.bottom + u(22);

    let head4 = rect(pad, y, card_w, u(16));
    y += u(24);
    let card4 = rect(pad, y, card_w, u(CARD_PAD * 2) + row_h);
    let a1 = y + u(CARD_PAD);
    let autostart_row = rect(pad, a1, card_w, row_h);
    let autostart_toggle =
        rect(pad + card_w - u(CARD_PAD) - u(46), a1 + (row_h - u(26)) / 2, u(46), u(26));
    y = card4.bottom + u(20);

    // The status gets its own full-width row: "модель загружена · сервер включён" does not
    // fit beside the buttons at any DPI.
    let status = rect(pad, y, card_w, u(18));
    y += u(18) + u(14);
    let save = rect(pad + card_w - u(128), y, u(128), u(36));
    let cancel = rect(save.left - u(10) - u(104), y, u(104), u(36));

    Layout {
        head1,
        card1,
        chip,
        edit,
        auto_row,
        auto_toggle,
        head2,
        card2,
        mic_row,
        mic_field,
        model_row,
        model_field,
        head3,
        card3,
        server_row,
        server_toggle,
        server_hint,
        head4,
        card4,
        autostart_row,
        autostart_toggle,
        status,
        save,
        cancel,
    }
}

fn inside(r: &RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

// ---------------------------------------------------------------- drawing kit

fn make_font(scale: f32, px: i32, weight: i32) -> HFONT {
    unsafe {
        CreateFontW(
            -(px as f32 * scale).round() as i32,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            windows::core::w!("Segoe UI Variable Text"),
        )
    }
}

fn fonts(scale: f32) -> Fonts {
    Fonts {
        body: make_font(scale, 14, 400),
        body_semi: make_font(scale, 14, 600),
        small: make_font(scale, 12, 400),
        small_semi: make_font(scale, 11, 600),
    }
}

impl Fonts {
    fn drop_all(&self) {
        unsafe {
            for face in [self.body, self.body_semi, self.small, self.small_semi] {
                let _ = DeleteObject(face);
            }
        }
    }
}

struct Canvas {
    hdc: HDC,
}

fn text_flags(left: bool) -> DRAW_TEXT_FORMAT {
    // DT_NOPREFIX (0x2000) keeps ampersands literal; DT_CENTER is 0x0001.
    let align = if left { DT_LEFT } else { DRAW_TEXT_FORMAT(0x0001) };
    align | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DRAW_TEXT_FORMAT(0x2000)
}

#[allow(unsafe_op_in_unsafe_fn)]
impl Canvas {
    unsafe fn fill(&self, r: RECT, color: COLORREF) {
        crate::gdiplus::fill_rect(self.hdc, r, color);
    }

    unsafe fn round(&self, r: RECT, radius: i32, fill: COLORREF, border: Option<COLORREF>) {
        crate::gdiplus::fill_round(self.hdc, r, radius, fill, border);
    }

    unsafe fn circle(&self, cx: i32, cy: i32, radius: i32, color: COLORREF) {
        crate::gdiplus::fill_circle(self.hdc, cx, cy, radius, color);
    }

    unsafe fn line(&self, from: POINT, to: POINT, color: COLORREF, width: i32) {
        crate::gdiplus::draw_line(self.hdc, from, to, color, width);
    }

    unsafe fn text(
        &self,
        content: &str,
        area: RECT,
        face: HFONT,
        color: COLORREF,
        left: bool,
    ) {
        let mut wide: Vec<u16> = content.encode_utf16().collect();
        let old = SelectObject(self.hdc, HGDIOBJ(face.0));
        SetBkMode(self.hdc, BACKGROUND_MODE(1)); // TRANSPARENT
        SetTextColor(self.hdc, color);
        let mut target = area;
        let _ = windows::Win32::Graphics::Gdi::DrawTextW(
            self.hdc,
            &mut wide,
            &mut target,
            text_flags(left),
        );
        SelectObject(self.hdc, old);
    }

    #[allow(dead_code)]
    unsafe fn text_width(&self, content: &str, face: HFONT) -> i32 {
        let wide: Vec<u16> = content.encode_utf16().collect();
        let old = SelectObject(self.hdc, HGDIOBJ(face.0));
        let mut size = windows::Win32::Foundation::SIZE::default();
        let _ = GetTextExtentPoint32W(self.hdc, &wide, &mut size);
        SelectObject(self.hdc, old);
        size.cx
    }
}

fn toggle(canvas: &Canvas, r: RECT, on: bool, colors: &Palette) {
    unsafe {
        let height = r.bottom - r.top;
        let radius = height / 2;
        canvas.round(r, radius, if on { colors.accent } else { colors.switch_off }, None);
        let knob = radius - 3;
        let cy = (r.top + r.bottom) / 2;
        let cx = if on { r.right - radius } else { r.left + radius };
        canvas.circle(cx, cy, knob, WHITE);
    }
}

fn chevron(canvas: &Canvas, r: RECT, color: COLORREF) {
    unsafe {
        let x = r.right - 16;
        let y = (r.top + r.bottom) / 2;
        canvas.line(POINT { x: x - 5, y: y - 2 }, POINT { x, y: y + 3 }, color, 2);
        canvas.line(POINT { x, y: y + 3 }, POINT { x: x + 5, y: y - 2 }, color, 2);
    }
}

fn check_mark(canvas: &Canvas, r: RECT, color: COLORREF) {
    unsafe {
        let cx = r.left + 18;
        let cy = (r.top + r.bottom) / 2;
        canvas.line(POINT { x: cx - 5, y: cy }, POINT { x: cx - 1, y: cy + 4 }, color, 2);
        canvas.line(POINT { x: cx - 1, y: cy + 4 }, POINT { x: cx + 5, y: cy - 4 }, color, 2);
    }
}

// ---------------------------------------------------------------- painting

fn paint(window: HWND) {
    let Some(state) = ui(window) else { return };
    let colors = palette(state.dark);
    let l = layout(state);
    let faces = &state.fonts;
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(window, &mut ps);
        if hdc.is_invalid() {
            return;
        }
        let mut client = RECT::default();
        let _ = GetClientRect(window, &mut client);

        // Everything is painted off-screen and blitted once, so nothing flickers.
        let mem = CreateCompatibleDC(hdc);
        let bitmap = CreateCompatibleBitmap(hdc, client.right, client.bottom);
        let old = SelectObject(mem, HGDIOBJ(bitmap.0));
        let canvas = Canvas { hdc: mem };

        canvas.fill(client, colors.bg);
        for (heading, area) in [
            ("ДИКТОВКА", l.head1),
            ("РАСПОЗНАВАНИЕ", l.head2),
            ("ЛОКАЛЬНЫЙ СЕРВЕР", l.head3),
            ("СИСТЕМА", l.head4),
        ] {
            canvas.text(heading, area, faces.small_semi, colors.muted, true);
        }
        for card in [l.card1, l.card2, l.card3, l.card4] {
            canvas.round(card, CARD_RADIUS, colors.card, Some(colors.border));
        }

        // Hotkey row: label, value chip, "Изменить".
        let hotkey_label = RECT {
            left: l.card1.left + CARD_PAD,
            right: l.chip.left - 12,
            ..l.edit
        };
        canvas.text("Клавиша записи", hotkey_label, faces.body, colors.text, true);

        let capturing = state.capturing;
        canvas.round(
            l.chip,
            FIELD_RADIUS,
            if capturing { colors.tint } else { colors.field },
            Some(if capturing { colors.accent } else { colors.field_border }),
        );
        let chip_text = if capturing {
            "Нажмите…".to_string()
        } else {
            state.hotkey.describe()
        };
        canvas.text(
            &chip_text,
            l.chip,
            faces.body_semi,
            if capturing { colors.accent } else { colors.text },
            false,
        );
        canvas.round(
            l.edit,
            FIELD_RADIUS,
            if state.hover == Some(Hit::Edit) { colors.hover } else { colors.card },
            Some(colors.field_border),
        );
        canvas.text("Изменить", l.edit, faces.body, colors.text, false);

        // Auto-paste row.
        if state.hover == Some(Hit::Auto) {
            canvas.round(
                RECT { right: l.auto_toggle.right + 12, ..l.auto_row },
                FIELD_RADIUS,
                colors.hover,
                None,
            );
        }
        let auto_label = RECT { left: l.card1.left + CARD_PAD, right: l.auto_toggle.left - 12, ..l.auto_row };
        canvas.text(
            "Вставлять текст автоматически в активное окно",
            auto_label,
            faces.body,
            colors.text,
            true,
        );
        toggle(&canvas, l.auto_toggle, state.auto_paste, &colors);

        // Microphone and model.
        let mic_label = RECT { left: l.card2.left + CARD_PAD, right: l.mic_field.left - 12, ..l.mic_row };
        canvas.text("Микрофон", mic_label, faces.body, colors.text, true);
        let mic_value = state
            .devices
            .get(state.mic_index.wrapping_sub(1))
            .map(String::as_str)
            .unwrap_or("По умолчанию (системный)");
        field(&canvas, l.mic_field, mic_value, state.hover == Some(Hit::Mic), &colors, faces);

        let model_label =
            RECT { left: l.card2.left + CARD_PAD, right: l.model_field.left - 12, ..l.model_row };
        canvas.text("Модель распознавания", model_label, faces.body, colors.text, true);
        let model_value = if state.model_index == 1 {
            "GigaAM v3 (русский)"
        } else {
            "GigaAM v4 (рекомендуется)"
        };
        field(&canvas, l.model_field, model_value, state.hover == Some(Hit::Model), &colors, faces);

        // Local server row.
        if state.hover == Some(Hit::Server) {
            canvas.round(
                RECT { right: l.server_toggle.right + 12, ..l.server_row },
                FIELD_RADIUS,
                colors.hover,
                None,
            );
        }
        let server_label =
            RECT { left: l.card3.left + CARD_PAD, right: l.server_toggle.left - 12, ..l.server_row };
        canvas.text("Локальный сервер 127.0.0.1:8791", server_label, faces.body, colors.text, true);
        toggle(&canvas, l.server_toggle, state.server, &colors);
        canvas.text(
            "OpenAI-совместимый /v1/audio/transcriptions для других приложений",
            l.server_hint,
            faces.small,
            colors.muted,
            true,
        );

        // System / autostart row.
        if state.hover == Some(Hit::Autostart) {
            canvas.round(
                RECT { right: l.autostart_toggle.right + 12, ..l.autostart_row },
                FIELD_RADIUS,
                colors.hover,
                None,
            );
        }
        let autostart_label = RECT {
            left: l.card4.left + CARD_PAD,
            right: l.autostart_toggle.left - 12,
            ..l.autostart_row
        };
        canvas.text(
            "Запускать при входе в Windows",
            autostart_label,
            faces.body,
            colors.text,
            true,
        );
        toggle(&canvas, l.autostart_toggle, state.autostart, &colors);

        // Footer.
        canvas.text(&state.status, l.status, faces.small, colors.muted, true);
        canvas.round(l.save, FIELD_RADIUS, colors.accent, None);
        canvas.text("Сохранить", l.save, faces.body_semi, colors.on_accent, false);
        canvas.round(
            l.cancel,
            FIELD_RADIUS,
            if state.hover == Some(Hit::Cancel) { colors.hover } else { colors.card },
            Some(colors.field_border),
        );
        canvas.text("Отмена", l.cancel, faces.body, colors.text, false);

        let _ = BitBlt(hdc, 0, 0, client.right, client.bottom, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(bitmap);
        let _ = DeleteDC(mem);
        let _ = EndPaint(window, &ps);
    }
}

fn field(
    canvas: &Canvas,
    area: RECT,
    value: &str,
    hot: bool,
    colors: &Palette,
    faces: &Fonts,
) {
    unsafe {
        canvas.round(
            area,
            FIELD_RADIUS,
            if hot { colors.hover } else { colors.field },
            Some(colors.field_border),
        );
        let text_area = RECT { right: area.right - 30, left: area.left + 12, ..area };
        canvas.text(value, text_area, faces.body, colors.text, true);
        chevron(canvas, area, colors.muted);
    }
}

// ---------------------------------------------------------------- hit testing

fn hit_test(window: &Ui, p: POINT) -> Option<Hit> {
    let l = layout(window);
    if inside(&l.chip, p) || inside(&l.edit, p) {
        Some(Hit::Edit)
    } else if inside(&l.auto_row, p) {
        Some(Hit::Auto)
    } else if inside(&l.mic_field, p) {
        Some(Hit::Mic)
    } else if inside(&l.model_field, p) {
        Some(Hit::Model)
    } else if inside(&l.server_row, p) {
        Some(Hit::Server)
    } else if inside(&l.autostart_row, p) {
        Some(Hit::Autostart)
    } else if inside(&l.save, p) {
        Some(Hit::Save)
    } else if inside(&l.cancel, p) {
        Some(Hit::Cancel)
    } else {
        None
    }
}

fn refresh_status(window: &mut Ui) {
    let model = if window.app.engine.is_ready() {
        "Модель загружена"
    } else {
        "Модель не загружена"
    };
    let server = if window.server { "сервер включён" } else { "сервер выключен" };
    window.status = format!("{model} · {server}");
    window.status_hint = false;
}

fn local_point(lparam: LPARAM) -> POINT {
    POINT {
        x: (lparam.0 & 0xFFFF) as i16 as i32,
        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    }
}

// ---------------------------------------------------------------- drop-down list

const POPUP_CLASS: windows::core::PCWSTR = windows::core::w!("VCSettingsPopup");

struct Popup {
    parent: HWND,
    which: u8,
    items: Vec<String>,
    selected: usize,
    hover: Option<usize>,
    row_h: i32,
    pad: i32,
    tracked: bool,
}

fn popup(hwnd: HWND) -> Option<&'static mut Popup> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Popup;
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { &mut *ptr })
    }
}

fn row_of(state: &Popup, index: usize, width: i32) -> RECT {
    rect(state.pad, state.pad + index as i32 * state.row_h, width, state.row_h)
}

fn popup_row_at(state: &Popup, p: POINT, width: i32) -> Option<usize> {
    (0..state.items.len()).find(|index| inside(&row_of(state, *index, width), p))
}

fn popup_width(state: &Popup) -> i32 {
    let parent = ui(state.parent).expect("settings window");
    layout(parent).mic_field.right - layout(parent).mic_field.left
}

fn popup_paint(hwnd: HWND) {
    let Some(state) = popup(hwnd) else { return };
    let Some(parent) = ui(state.parent) else { return };
    let colors = palette(parent.dark);
    let faces = &parent.fonts;

    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let mem = CreateCompatibleDC(hdc);
        let bitmap = CreateCompatibleBitmap(hdc, client.right, client.bottom);
        let old = SelectObject(mem, HGDIOBJ(bitmap.0));
        let canvas = Canvas { hdc: mem };

        canvas.fill(client, colors.bg);
        canvas.round(client, CARD_RADIUS, colors.card, Some(colors.border));
        for index in 0..state.items.len() {
            let row = row_of(state, index, client.right - state.pad * 2);
            if state.hover == Some(index) {
                canvas.round(row, FIELD_RADIUS, colors.hover, None);
            }
            let text_area = RECT { left: row.left + 32, ..row };
            canvas.text(&state.items[index], text_area, faces.body, colors.text, true);
            if index == state.selected {
                check_mark(&canvas, row, colors.accent);
            }
        }

        let _ = BitBlt(hdc, 0, 0, client.right, client.bottom, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(bitmap);
        let _ = DeleteDC(mem);
        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn popup_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            popup_paint(hwnd);
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            let point = local_point(lparam);
            if let Some(state) = popup(hwnd) {
                let width = state.items_width();
                let hover = popup_row_at(state, point, width);
                let changed = state.hover != hover;
                state.hover = hover;
                if !state.tracked {
                    state.tracked = true;
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut track);
                }
                if changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let point = local_point(lparam);
            let mut chosen = None;
            let mut parent = HWND(std::ptr::null_mut());
            if let Some(state) = popup(hwnd) {
                parent = state.parent;
                chosen = popup_row_at(state, point, state.items_width());
            }
            if let Some(index) = chosen {
                if let (Some(list), Some(settings)) = (popup(hwnd), ui(parent)) {
                    if list.which == 0 {
                        settings.mic_index = index;
                    } else {
                        settings.model_index = index;
                    }
                }
            }
            let _ = DestroyWindow(hwnd);
            if let Some(settings) = ui(parent) {
                settings.popup = HWND(std::ptr::null_mut());
                let _ = InvalidateRect(parent, None, false);
            }
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Popup;
            if !ptr.is_null() {
                unsafe {
                    let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let state = Box::from_raw(ptr);
                    if let Some(settings) = ui(state.parent) {
                        if settings.popup == hwnd {
                            settings.popup = HWND(std::ptr::null_mut());
                        }
                    }
                    drop(state);
                }
            }
            let _ = ReleaseCapture();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

impl Popup {
    fn items_width(&self) -> i32 {
        popup_width(self) - self.pad * 2
    }
}

fn open_popup(window: HWND, which: u8) {
    let Some(state) = ui(window) else { return };
    if !state.popup.0.is_null() {
        unsafe {
            let _ = DestroyWindow(state.popup);
        }
        state.popup = HWND(std::ptr::null_mut());
    }

    let items = if which == 0 {
        let mut list = vec!["По умолчанию (системный)".to_string()];
        list.extend(state.devices.iter().cloned());
        list
    } else {
        vec!["GigaAM v4 (рекомендуется)".to_string(), "GigaAM v3 (русский)".to_string()]
    };
    let scale = state.scale;
    let l = layout(state);
    let anchor = if which == 0 { l.mic_field } else { l.model_field };
    let selected = if which == 0 { state.mic_index } else { state.model_index };
    let row_h = ((ROW_H as f32) * scale).round() as i32;
    let pad = (10.0f32 * scale).round() as i32;
    let width = anchor.right - anchor.left;
    let height = pad * 2 + row_h * items.len() as i32;
    if items.is_empty() {
        return;
    }

    unsafe {
        let instance = GetModuleHandleW(None).expect("module");
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(popup_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: POPUP_CLASS,
            ..Default::default()
        });

        let mut origin = POINT { x: 0, y: 0 };
        let _ = ClientToScreen(window, &mut origin);
        let created = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            POPUP_CLASS,
            windows::core::w!(""),
            WS_POPUP,
            origin.x + anchor.left,
            origin.y + anchor.bottom + (6.0 * scale).round() as i32,
            width,
            height,
            window,
            None,
            windows::Win32::Foundation::HINSTANCE(instance.0),
            None,
        );
        let Ok(list) = created else {
            crate::util::log_error("cannot create the settings drop-down");
            return;
        };
        let boxed = Box::new(Popup {
            parent: window,
            which,
            items,
            selected,
            hover: None,
            row_h,
            pad,
            tracked: false,
        });
        let raw = Box::into_raw(boxed);
        SetWindowLongPtrW(list, GWLP_USERDATA, raw as isize);
        state.popup = list;
        // DWM rounds the popup with a smooth, antialiased edge; a window region
        // would clip the card with a visible 1-bit staircase.
        apply_frame(list, system_dark());
        let _ = ShowWindow(list, SW_SHOWNOACTIVATE);
        SetCapture(list);
        let _ = InvalidateRect(list, None, false);
    }
}

// ---------------------------------------------------------------- window

fn ui(hwnd: HWND) -> Option<&'static mut Ui> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Ui;
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { &mut *ptr })
    }
}

fn apply_frame(window: HWND, dark: bool) {
    unsafe {
        let corner: u32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            window,
            DWMWINDOWATTRIBUTE(33),
            &corner as *const u32 as *const c_void,
            4,
        );
        let mode: u32 = if dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            window,
            DWMWINDOWATTRIBUTE(20), // DWMWA_USE_IMMERSIVE_DARK_MODE
            &mode as *const u32 as *const c_void,
            4,
        );
    }
}

fn save(window: HWND) {
    let Some(state) = ui(window) else { return };
    let mic = if state.mic_index == 0 {
        None
    } else {
        state.devices.get(state.mic_index - 1).cloned()
    };
    let model = if state.model_index == 1 { "v3" } else { "v4" };
    let auto_paste = state.auto_paste;
    let server = state.server;
    let autostart = state.autostart;
    let hotkey = state.hotkey.clone();
    let app = state.app.clone();

    let (model_changed, server_changed, autostart_changed) = {
        let Ok(mut settings) = app.settings.lock() else { return };
        let model_changed = settings.model != model;
        let server_changed = settings.server_enabled != server;
        let autostart_changed = settings.autostart != autostart;
        settings.microphone = mic;
        settings.model = model.to_string();
        settings.auto_paste = auto_paste;
        settings.server_enabled = server;
        settings.autostart = autostart;
        settings.hotkey = hotkey.clone();
        settings.save();
        (model_changed, server_changed, autostart_changed)
    };
    hotkey::update_hotkey(hotkey);
    if model_changed {
        app.apply_model();
    }
    if server_changed {
        app.apply_server();
    }
    if autostart_changed {
        if let Err(err) = crate::autostart::set_enabled(autostart) {
            crate::util::log_warn(&format!("cannot update autostart: {err}"));
        }
    }
    app.update_tip();
    unsafe {
        let _ = DestroyWindow(window);
    }
}

unsafe extern "system" fn wnd_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(window);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let point = local_point(lparam);
            if let Some(state) = ui(window) {
                let hover = hit_test(state, point);
                if state.hover != hover {
                    state.hover = hover;
                    let _ = InvalidateRect(window, None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let point = local_point(lparam);
            if let Some(state) = ui(window) {
                if !state.popup.0.is_null() {
                    let _ = DestroyWindow(state.popup);
                }
                let target = hit_test(state, point);
                state.pressed = target;
                if target == Some(Hit::Edit) && !state.capturing {
                    state.capturing = true;
                    hotkey::set_capturing(true);
                    state.status = "Нажмите сочетание клавиш".to_string();
                    state.status_hint = true;
                }
                let _ = InvalidateRect(window, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let point = local_point(lparam);
            let action = ui(window).and_then(|state| {
                let target = hit_test(state, point);
                let pressed = state.pressed.take();
                if pressed.is_some() && pressed == target { target } else { None }
            });
            match action {
                Some(Hit::Auto) => {
                    if let Some(state) = ui(window) {
                        state.auto_paste = !state.auto_paste;
                        let _ = InvalidateRect(window, None, false);
                    }
                }
                Some(Hit::Server) => {
                    if let Some(state) = ui(window) {
                        state.server = !state.server;
                        refresh_status(state);
                        let _ = InvalidateRect(window, None, false);
                    }
                }
                Some(Hit::Autostart) => {
                    if let Some(state) = ui(window) {
                        state.autostart = !state.autostart;
                        let _ = InvalidateRect(window, None, false);
                    }
                }
                Some(Hit::Mic) => open_popup(window, 0),
                Some(Hit::Model) => open_popup(window, 1),
                Some(Hit::Save) => save(window),
                Some(Hit::Cancel) => {
                    let _ = DestroyWindow(window);
                }
                Some(Hit::Edit) | None => {}
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let mut origin = POINT::default();
            let _ = ScreenToClient(window, &mut origin);
            let local = POINT { x: cursor.x - origin.x, y: cursor.y - origin.y };
            if ui(window).map(|state| hit_test(state, local).is_some()).unwrap_or(false) {
                SetCursor(LoadCursorW(None, IDC_HAND).unwrap_or_default());
                return LRESULT(1);
            }
            unsafe { DefWindowProcW(window, msg, wparam, lparam) }
        }
        WM_KEYDOWN => {
            let key = wparam.0 as u32;
            if key == 0x1B {
                if let Some(state) = ui(window) {
                    if !state.popup.0.is_null() {
                        let _ = DestroyWindow(state.popup);
                        return LRESULT(0);
                    }
                    if state.capturing {
                        state.capturing = false;
                        hotkey::set_capturing(false);
                        refresh_status(state);
                        let _ = InvalidateRect(window, None, false);
                        return LRESULT(0);
                    }
                }
                let _ = DestroyWindow(window);
                return LRESULT(0);
            }
            if key == 0x0D && ui(window).map(|state| !state.capturing).unwrap_or(false) {
                save(window);
                return LRESULT(0);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            // Model loading finishes a second or two after the window opens, so the
            // status has to follow it instead of freezing at creation time.
            if let Some(state) = ui(window) {
                if !state.status_hint {
                    let before = state.status.clone();
                    refresh_status(state);
                    if state.status != before {
                        let _ = InvalidateRect(window, None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_SETTINGCHANGE => {
            if let Some(state) = ui(window) {
                let dark = system_dark();
                if state.dark != dark {
                    state.dark = dark;
                    apply_frame(window, dark);
                    let _ = InvalidateRect(window, None, false);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(window);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(window, STATUS_TIMER);
            hotkey::set_capturing(false);
            let ptr = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *mut Ui;
            if !ptr.is_null() {
                unsafe {
                    let _ = SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                    let state = Box::from_raw(ptr);
                    if !state.popup.0.is_null() {
                        let _ = DestroyWindow(state.popup);
                    }
                    state.fonts.drop_all();
                }
            }
            SETTINGS_HWND.store(0, Ordering::SeqCst);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(window, msg, wparam, lparam) },
    }
}

/// Opens (or focuses) the settings window.
pub fn open(app: Arc<App>) {
    let existing = SETTINGS_HWND.load(Ordering::SeqCst);
    if existing != 0 {
        let hwnd = HWND(existing as *mut c_void);
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
        return;
    }
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
        let instance = GetModuleHandleW(None).expect("module");
        let class_name = windows::core::w!("VCSettingsWindow");
        let dark = system_dark();
        let _ = RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            hbrBackground: CreateSolidBrush(palette(dark).bg),
            ..Default::default()
        });
        let window = match CreateWindowExW(
            WS_EX_APPWINDOW,
            class_name,
            windows::core::w!("VoiceCapture — настройки"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            DESIGN_W + 16,
            DESIGN_H + 40,
            None,
            None,
            windows::Win32::Foundation::HINSTANCE(instance.0),
            None,
        ) {
            Ok(window) => window,
            Err(err) => {
                crate::util::log_error(&format!("cannot create settings window: {err}"));
                return;
            }
        };

        let scale = dpi_scale(window);
        let (hotkey, devices) = {
            let settings = app.settings.lock().expect("settings");
            (settings.hotkey.clone(), crate::audio::list_inputs())
        };
        let names: Vec<String> = devices.iter().map(|d| d.name.clone()).collect();
        let (mic_index, model_index, auto_paste, server, autostart) = {
            let settings = app.settings.lock().expect("settings");
            let mic_index = settings
                .microphone
                .as_ref()
                .and_then(|name| names.iter().position(|d| d == name))
                .map(|index| index + 1)
                .unwrap_or(0);
            (
                mic_index,
                if settings.model == "v3" { 1 } else { 0 },
                settings.auto_paste,
                settings.server_enabled,
                settings.autostart,
            )
        };
        let mut state = Box::new(Ui {
            app,
            hotkey,
            capturing: false,
            devices: names,
            mic_index,
            model_index,
            auto_paste,
            server,
            autostart,
            status: String::new(),
            status_hint: false,
            hover: None,
            pressed: None,
            popup: HWND(std::ptr::null_mut()),
            dark,
            scale,
            fonts: fonts(scale),
        });
        refresh_status(&mut state);
        let raw = Box::into_raw(state);
        SetWindowLongPtrW(window, GWLP_USERDATA, raw as isize);

        // The client area is the design size times DPI; the frame adds an unknown amount.
        let mut outer = RECT::default();
        let mut client = RECT::default();
        let _ = GetWindowRect(window, &mut outer);
        let _ = GetClientRect(window, &mut client);
        let frame_w = (outer.right - outer.left) - (client.right - client.left);
        let frame_h = (outer.bottom - outer.top) - (client.bottom - client.top);
        let width = (DESIGN_W as f32 * scale).round() as i32 + frame_w;
        let height = (DESIGN_H as f32 * scale).round() as i32 + frame_h;
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let _ = SetWindowPos(
            window,
            None,
            (screen_w - width) / 2,
            (screen_h - height) / 2,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );

        crate::icon::apply_window_icon(window);
        apply_frame(window, dark);
        SETTINGS_HWND.store(window.0 as isize, Ordering::SeqCst);
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetForegroundWindow(window);
        let _ = SetTimer(window, STATUS_TIMER, 800, None);
        let _ = InvalidateRect(window, None, true);
    }
}

pub fn on_captured(_app: &Arc<App>, captured: Hotkey) {
    let raw = SETTINGS_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let window = HWND(raw as *mut c_void);
    if let Some(state) = ui(window) {
        if !state.capturing {
            return;
        }
        state.capturing = false;
        state.hotkey = captured;
        hotkey::set_capturing(false);
        refresh_status(state);
        unsafe {
            let _ = InvalidateRect(window, None, false);
        }
    }
}

pub fn on_modifiers(ctrl: bool, alt: bool, shift: bool, win: bool) {
    let raw = SETTINGS_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let window = HWND(raw as *mut c_void);
    if !ui(window).map(|state| state.capturing).unwrap_or(false) {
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
    if let Some(state) = ui(window) {
        state.status = format!("{}+…", parts.join("+"));
        state.status_hint = true;
        unsafe {
            let _ = InvalidateRect(window, None, false);
        }
    }
}
