//! Floating status overlay: layered, topmost, never activates, click-through.

use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateRoundRectRgn, EndPaint, GetDC, GetTextExtentPoint32W,
    IntersectClipRect, ReleaseDC, RestoreDC, SaveDC, SetWindowRgn, HDC, HGDIOBJ, InvalidateRect,
    PAINTSTRUCT, SelectObject, SetBkMode, SetTextColor, TextOutW, FW_NORMAL, FW_SEMIBOLD,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetSystemMetrics,
    IsWindowVisible, LoadCursorW, PostMessageW, RegisterClassW, SetLayeredWindowAttributes,
    SetTimer, ShowWindow, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, IDC_ARROW, LWA_ALPHA,
    SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOWNOACTIVATE, WM_APP, WM_ERASEBKGND, WM_PAINT,
    WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};

use crate::win::to_wide;

pub const WM_OVERLAY_REFRESH: u32 = WM_APP + 20;
const TIMER_BLINK: usize = 3;
const WIDTH: i32 = 600;
/// Compact card: header, two lines of text and the level meter.
const BASE_HEIGHT: i32 = 112;
/// While dictating, the card grows with the live preview up to this height.
const MAX_HEIGHT: i32 = 344;

// Design units at 96 DPI; every offset is multiplied by the window scale.
const PAD: i32 = 22;
const RADIUS: i32 = 16;
const BODY_TOP: i32 = 44;
const LINE_H: i32 = 23;
/// Space kept under the last line for the level meter.
const BOTTOM_PAD: i32 = 22;
/// Lines shown when the card is compact (processing, done, error).
const COMPACT_LINES: usize = 2;

const CARD: COLORREF = COLORREF(0x001F1816); // #16181F
const BORDER: COLORREF = COLORREF(0x00332A26); // #262A33
const TEXT: COLORREF = COLORREF(0x00F2EEED); // #EDEEF2
const MUTED: COLORREF = COLORREF(0x00AAA09A); // #9AA0AA
const ACCENT_RED: COLORREF = COLORREF(0x007676FF); // #FF7676
const ACCENT_TEAL: COLORREF = COLORREF(0x00C0E05E); // #5EE0C0
const TRACK: COLORREF = COLORREF(0x00322F2B); // #2B2F32

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Hidden,
    Recording,
    Processing,
    Done,
    Error,
    Download { percent: u8 },
}

#[derive(Clone, Debug)]
pub struct Model {
    pub phase: Phase,
    pub text: String,
    /// 0.0..=1.0 microphone level, painted as a small meter.
    pub level: f32,
    pub elapsed: f32,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            phase: Phase::Hidden,
            text: String::new(),
            level: 0.0,
            elapsed: 0.0,
        }
    }
}

struct Fonts {
    status: HGDIOBJ,
    body: HGDIOBJ,
    small: HGDIOBJ,
}

static MODEL: OnceLock<Mutex<Model>> = OnceLock::new();
static BLINK: OnceLock<Mutex<bool>> = OnceLock::new();
static FONTS: OnceLock<Mutex<Option<Fonts>>> = OnceLock::new();

unsafe impl Send for Fonts {}

fn model() -> &'static Mutex<Model> {
    MODEL.get_or_init(|| Mutex::new(Model::default()))
}

fn blink() -> &'static Mutex<bool> {
    BLINK.get_or_init(|| Mutex::new(false))
}

fn fonts() -> &'static Mutex<Option<Fonts>> {
    FONTS.get_or_init(|| Mutex::new(None))
}

fn ensure_fonts(hwnd: HWND) -> Fonts {
    let mut guard = fonts().lock().unwrap();
    if guard.is_none() {
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let scale = |px: i32| -(px * dpi as i32 / 96);
        let make = |height: i32, weight: i32| unsafe {
            CreateFontW(
                height,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1, // DEFAULT_CHARSET
                0, // OUT_DEFAULT_PRECIS
                0, // CLIP_DEFAULT_PRECIS
                5, // CLEARTYPE_QUALITY
                0, // FF_DONTCARE
                windows::core::w!("Segoe UI"),
            )
        };
        *guard = Some(Fonts {
            status: make(scale(12), FW_SEMIBOLD.0 as i32).into(),
            body: make(scale(15), FW_NORMAL.0 as i32).into(),
            small: make(scale(11), FW_NORMAL.0 as i32).into(),
        });
    }
    guard.as_ref().map(|f| Fonts {
        status: f.status,
        body: f.body,
        small: f.small,
    })
    .expect("fonts")
}

fn status_label(model: &Model) -> (String, COLORREF) {
    match model.phase {
        Phase::Hidden => (String::new(), MUTED),
        Phase::Recording => (format!("Слушаю · {:.1} с", model.elapsed), ACCENT_RED),
        Phase::Processing => ("Распознаю…".to_string(), ACCENT_TEAL),
        Phase::Done => ("Готово".to_string(), ACCENT_TEAL),
        Phase::Error => ("Ошибка".to_string(), ACCENT_RED),
        Phase::Download { percent } => (format!("Скачиваю модель · {percent}%"), ACCENT_TEAL),
    }
}

fn body_text(model: &Model) -> String {
    match model.phase {
        Phase::Hidden => String::new(),
        Phase::Recording => {
            if model.text.trim().is_empty() {
                "Говорите… отпустите клавишу, чтобы вставить текст".to_string()
            } else {
                model.text.clone()
            }
        }
        Phase::Processing => {
            if model.text.trim().is_empty() {
                "Обрабатываю запись".to_string()
            } else {
                model.text.clone()
            }
        }
        Phase::Done => model.text.clone(),
        Phase::Error => model.text.clone(),
        Phase::Download { .. } => model.text.clone(),
    }
}

fn dpi_scale(hwnd: HWND) -> f32 {
    (unsafe { GetDpiForWindow(hwnd) }.max(96) as f32) / 96.0
}

fn scaled(hwnd: HWND, value: i32) -> i32 {
    (value as f32 * dpi_scale(hwnd)).round() as i32
}

/// Breaks the preview into lines that fit the card, one paragraph at a time.
unsafe fn wrap(hdc: HDC, text: &str, max_width: i32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            if line.is_empty() {
                line = word.to_string();
                continue;
            }
            let candidate = format!("{line} {word}");
            if unsafe { text_width(hdc, &candidate) } <= max_width {
                line = candidate;
            } else {
                lines.push(std::mem::take(&mut line));
                line = word.to_string();
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines
}

/// Visible lines and card height for the current phase and text.
///
/// While dictating the card grows to fit the text up to `MAX_HEIGHT`; when the
/// text is longer, only the tail is shown — the words being said right now are
/// the ones that matter. Other phases stay compact.
unsafe fn fit(hwnd: HWND, hdc: HDC, text: &str, phase: &Phase) -> (Vec<String>, i32) {
    let max_width = scaled(hwnd, WIDTH) - scaled(hwnd, PAD) * 2;
    let all = unsafe { wrap(hdc, text, max_width) };
    let cap = if matches!(phase, Phase::Recording) {
        let room = scaled(hwnd, MAX_HEIGHT) - scaled(hwnd, BODY_TOP) - scaled(hwnd, BOTTOM_PAD);
        (room / scaled(hwnd, LINE_H)).max(1) as usize
    } else {
        COMPACT_LINES
    };
    let shown = all.len().min(cap);
    let mut tail: Vec<String>;
    if all.len() > shown {
        if matches!(phase, Phase::Recording) {
            // Live preview: keep the words being said right now.
            tail = all[all.len() - shown..].to_vec();
            if let Some(first) = tail.first_mut() {
                *first = format!("… {first}");
            }
        } else {
            // A finished result reads from its start.
            tail = all[..shown].to_vec();
            if let Some(last) = tail.last_mut() {
                *last = format!("{last} …");
            }
        }
    } else {
        tail = all;
    }
    let height = (scaled(hwnd, BODY_TOP) + shown as i32 * scaled(hwnd, LINE_H)
        + scaled(hwnd, BOTTOM_PAD))
    .max(scaled(hwnd, BASE_HEIGHT));
    (tail, height)
}

/// Size of the card in physical pixels for the window's DPI.
fn card_size(hwnd: HWND) -> (i32, i32) {
    let width = scaled(hwnd, WIDTH);
    let snapshot = match model().lock() {
        Ok(m) => m.clone(),
        Err(_) => Model::default(),
    };
    let body = body_text(&snapshot);
    if body.trim().is_empty() {
        return (width, scaled(hwnd, BASE_HEIGHT));
    }
    let fonts = ensure_fonts(hwnd);
    let hdc = unsafe { GetDC(hwnd) };
    let height = unsafe {
        let previous = SelectObject(hdc, fonts.body);
        let (_, height) = fit(hwnd, hdc, &body, &snapshot.phase);
        SelectObject(hdc, previous);
        ReleaseDC(hwnd, hdc);
        height
    };
    (width, height)
}

/// Fills a rounded rectangle with a smooth, antialiased edge.
unsafe fn rounded(hdc: HDC, rect: RECT, radius: i32, color: COLORREF) {
    unsafe { crate::gdiplus::fill_round(hdc, rect, radius, color, None) };
}

unsafe fn dot(hdc: HDC, x: i32, y: i32, size: i32, color: COLORREF) {
    unsafe { crate::gdiplus::fill_circle(hdc, x + size / 2, y + size / 2, size / 2, color) };
}

unsafe fn text_width(hdc: HDC, text: &str) -> i32 {
    let wide = to_wide(text);
    let mut size = windows::Win32::Foundation::SIZE::default();
    unsafe {
        let _ = GetTextExtentPoint32W(hdc, &wide[..wide.len() - 1], &mut size);
    }
    size.cx
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc: HDC = unsafe { BeginPaint(hwnd, &mut ps) };
    let model_snapshot = match model().lock() {
        Ok(m) => m.clone(),
        Err(_) => Model::default(),
    };
    let fonts = ensure_fonts(hwnd);
    let s = dpi_scale(hwnd);
    let px = |value: i32| (value as f32 * s).round() as i32;

    let mut rect = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut rect) };

    // Card: a one-pixel border drawn as a slightly larger rounded rectangle.
    unsafe {
        rounded(hdc, rect, px(RADIUS), BORDER);
        rounded(
            hdc,
            RECT {
                left: rect.left + 1,
                top: rect.top + 1,
                right: rect.right - 1,
                bottom: rect.bottom - 1,
            },
            px(RADIUS - 1),
            CARD,
        );
    }

    let (label, accent) = status_label(&model_snapshot);
    let pad = px(PAD);
    let header_y = px(17);
    let blink_on = *blink().lock().unwrap();

    if !label.is_empty() {
        let dot_size = px(8);
        let dim = model_snapshot.phase == Phase::Recording && !blink_on;
        unsafe {
            dot(
                hdc,
                pad,
                header_y + px(5),
                dot_size,
                if dim { TRACK } else { accent },
            );
            let _ = SelectObject(hdc, fonts.status);
            let _ = SetBkMode(hdc, TRANSPARENT);
            let _ = SetTextColor(hdc, accent);
        }
        let wide = to_wide(&label);
        unsafe {
            let _ = TextOutW(hdc, pad + dot_size + px(10), header_y, &wide[..wide.len() - 1]);
        }

        // Right-aligned hint that only means something while recording.
        if model_snapshot.phase == Phase::Recording {
            let hint = "Esc — отмена";
            unsafe {
                let _ = SelectObject(hdc, fonts.small);
                let _ = SetTextColor(hdc, MUTED);
            }
            let width = unsafe { text_width(hdc, hint) };
            let wide = to_wide(hint);
            unsafe {
                let _ = TextOutW(
                    hdc,
                    rect.right - pad - width,
                    header_y + px(2),
                    &wide[..wide.len() - 1],
                );
            }
        }
    }

    // Body text: the card has already been sized for these very lines.
    let body = body_text(&model_snapshot);
    if !body.is_empty() {
        unsafe {
            let _ = SelectObject(hdc, fonts.body);
            let _ = SetBkMode(hdc, TRANSPARENT);
            let _ = SetTextColor(
                hdc,
                if model_snapshot.phase == Phase::Error {
                    ACCENT_RED
                } else {
                    TEXT
                },
            );
        }
        let (lines, _) = unsafe { fit(hwnd, hdc, &body, &model_snapshot.phase) };
        let mut y = px(BODY_TOP);
        // Hard clipping at the card padding: a stray wide glyph can never paint
        // outside the rounded card, whatever the measurement said.
        let saved = unsafe { SaveDC(hdc) };
        let _ = unsafe {
            IntersectClipRect(hdc, pad, px(BODY_TOP) - px(2), rect.right - pad, rect.bottom)
        };
        for text in &lines {
            let wide = to_wide(text);
            unsafe {
                let _ = TextOutW(hdc, pad, y, &wide[..wide.len() - 1]);
            }
            y += px(LINE_H);
        }
        let _ = unsafe { RestoreDC(hdc, saved) };
    }

    // Level meter while recording: a thin rounded line at the bottom edge.
    if model_snapshot.phase == Phase::Recording {
        let track = RECT {
            left: pad,
            top: rect.bottom - px(15),
            right: rect.right - pad,
            bottom: rect.bottom - px(11),
        };
        unsafe { rounded(hdc, track, px(2), TRACK) };
        let filled = (track.right - track.left) as f32 * model_snapshot.level.clamp(0.0, 1.0);
        if filled > 1.0 {
            let bar = RECT {
                right: track.left + filled as i32,
                ..track
            };
            unsafe { rounded(hdc, bar, px(2), ACCENT_RED) };
        }
    }

    let _ = unsafe { EndPaint(hwnd, &ps) };
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            unsafe { paint(hwnd) };
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_OVERLAY_REFRESH => {
            let _ = unsafe { InvalidateRect(hwnd, None, true) };
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_BLINK {
                let mut guard = blink().lock().unwrap();
                *guard = !*guard;
                drop(guard);
                if matches!(model().lock().unwrap().phase, Phase::Recording) {
                    let _ = unsafe { InvalidateRect(hwnd, None, false) };
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

static OVERLAY_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

fn hwnd() -> Option<HWND> {
    let raw = OVERLAY_HWND.load(std::sync::atomic::Ordering::SeqCst);
    if raw == 0 {
        None
    } else {
        Some(HWND(raw as *mut std::ffi::c_void))
    }
}

fn place(hwnd: HWND) {
    let (width, height) = card_size(hwnd);
    let (screen_w, screen_h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let x = (screen_w - width) / 2;
    let y = screen_h - height - 96;
    let mut current = RECT::default();
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut current) };
    if current.left == x
        && current.top == y
        && current.right - current.left == width
        && current.bottom - current.top == height
    {
        return;
    }
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST,
            x,
            y,
            width,
            height,
            windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
        );
        // Clip the window itself so the layered card has real rounded corners.
        let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, 34, 34);
        let _ = SetWindowRgn(hwnd, region, true);
    }
}

/// Creates the overlay window (must run on the UI thread).
pub fn create() -> Result<(), String> {
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| format!("module handle: {e}"))?;
        let class_name = windows::core::w!("VCOverlayWindow");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let created = CreateWindowExW(
            WS_EX_LAYERED
                | WS_EX_NOACTIVATE
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_TRANSPARENT,
            class_name,
            windows::core::w!("VoiceCapture"),
            WS_POPUP | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            WIDTH,
            BASE_HEIGHT,
            None,
            None,
            windows::Win32::Foundation::HINSTANCE(instance.0),
            None,
        )
        .map_err(|e| format!("cannot create overlay window: {e}"))?;

        let _ = SetLayeredWindowAttributes(created, COLORREF(0), 252, LWA_ALPHA);
        let _ = ShowWindow(created, SW_HIDE);
        let _ = SetTimer(
            created,
            TIMER_BLINK,
            500,
            None,
        );
        OVERLAY_HWND.store(created.0 as isize, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

pub fn destroy() {
    if let Some(hwnd) = hwnd() {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        OVERLAY_HWND.store(0, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Shows the card with a fresh state. Safe to call from any thread.
pub fn show(phase: Phase, text: &str, level: f32, elapsed: f32) {
    {
        let mut guard = model().lock().unwrap();
        guard.phase = phase.clone();
        guard.text = text.to_string();
        guard.level = level;
        guard.elapsed = elapsed;
    }
    if let Some(hwnd) = hwnd() {
        if phase != Phase::Hidden {
            place(hwnd);
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let _ = PostMessageW(hwnd, WM_OVERLAY_REFRESH, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Live text/level update without changing the phase.
pub fn update(text: &str, level: f32, elapsed: f32) {
    {
        let mut guard = model().lock().unwrap();
        guard.text = text.to_string();
        guard.level = level;
        guard.elapsed = elapsed;
    }
    if let Some(hwnd) = hwnd() {
        place(hwnd);
        unsafe {
            let _ = PostMessageW(hwnd, WM_OVERLAY_REFRESH, WPARAM(0), LPARAM(0));
        }
    }
}

/// True while a card is on screen, whatever its phase.
pub fn is_card_visible() -> bool {
    !matches!(model().lock().unwrap().phase, Phase::Hidden)
}

pub fn hide() {
    {
        let mut guard = model().lock().unwrap();
        guard.phase = Phase::Hidden;
        // Drop the old text so a dismissed card can never come back on screen.
        guard.text.clear();
        guard.level = 0.0;
        guard.elapsed = 0.0;
    }
    if let Some(hwnd) = hwnd() {
        unsafe {
            if IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}
