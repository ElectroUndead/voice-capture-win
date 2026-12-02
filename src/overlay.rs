//! Floating status overlay: layered, topmost, never activates, click-through.

use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateRoundRectRgn, CreateSolidBrush, CreatePen, DeleteObject,
    Ellipse, EndPaint, GetTextExtentPoint32W, RoundRect, SetWindowRgn, HDC, HGDIOBJ,
    InvalidateRect, PAINTSTRUCT, PS_SOLID, SelectObject, SetBkMode, SetTextColor, TextOutW,
    FW_NORMAL, FW_SEMIBOLD, TRANSPARENT,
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
const HEIGHT: i32 = 112;

// Design units at 96 DPI; every offset is multiplied by the window scale.
const PAD: i32 = 22;
const RADIUS: i32 = 16;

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

/// Size of the card in physical pixels for the window's DPI.
fn card_size(hwnd: HWND) -> (i32, i32) {
    let s = dpi_scale(hwnd);
    (
        (WIDTH as f32 * s).round() as i32,
        (HEIGHT as f32 * s).round() as i32,
    )
}

/// Fills a rounded rectangle, pen and brush in the same colour so the edge stays clean.
unsafe fn rounded(hdc: HDC, rect: RECT, radius: i32, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        let pen = CreatePen(PS_SOLID, 1, color);
        let old_brush = SelectObject(hdc, brush);
        let old_pen = SelectObject(hdc, pen);
        let _ = RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, radius, radius);
        let _ = SelectObject(hdc, old_brush);
        let _ = SelectObject(hdc, old_pen);
        let _ = DeleteObject(brush);
        let _ = DeleteObject(pen);
    }
}

unsafe fn dot(hdc: HDC, x: i32, y: i32, size: i32, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        let pen = CreatePen(PS_SOLID, 1, color);
        let old_brush = SelectObject(hdc, brush);
        let old_pen = SelectObject(hdc, pen);
        let _ = Ellipse(hdc, x, y, x + size, y + size);
        let _ = SelectObject(hdc, old_brush);
        let _ = SelectObject(hdc, old_pen);
        let _ = DeleteObject(brush);
        let _ = DeleteObject(pen);
    }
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

    // Body text, wrapped to two lines so the card never resizes.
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
        let max_width = rect.right - pad * 2;
        let mut line = String::new();
        let mut lines: Vec<String> = Vec::new();
        for word in body.split_whitespace() {
            let candidate = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            if unsafe { text_width(hdc, &candidate) } <= max_width {
                line = candidate;
            } else if line.is_empty() {
                line = word.to_string();
            } else {
                lines.push(std::mem::take(&mut line));
                line = word.to_string();
                if lines.len() == 2 {
                    break;
                }
            }
        }
        if lines.len() < 2 && !line.is_empty() {
            lines.push(line);
        }
        let truncated = body.split_whitespace().count() > 6 && lines.len() == 2;
        let mut y = px(44);
        for (index, text) in lines.iter().enumerate() {
            let mut display = text.clone();
            if index == 1 && truncated && unsafe { text_width(hdc, &display) } > max_width {
                display.push('…');
            }
            let wide = to_wide(&display);
            unsafe {
                let _ = TextOutW(hdc, pad, y, &wide[..wide.len() - 1]);
            }
            y += px(23);
        }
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
            HEIGHT,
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
        unsafe {
            let _ = PostMessageW(hwnd, WM_OVERLAY_REFRESH, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn hide() {
    model().lock().unwrap().phase = Phase::Hidden;
    if let Some(hwnd) = hwnd() {
        unsafe {
            if IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}
