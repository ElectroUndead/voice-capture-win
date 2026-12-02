//! Floating status overlay: layered, topmost, never activates, click-through.

use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, CreatePen, DeleteObject, EndPaint, FillRect,
    GetTextExtentPoint32W, HDC, HGDIOBJ, InvalidateRect, PAINTSTRUCT, PS_SOLID, SelectObject,
    SetBkMode, SetTextColor, TextOutW, FW_SEMIBOLD, TRANSPARENT,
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
const WIDTH: i32 = 620;
const HEIGHT: i32 = 116;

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
            status: make(scale(13), FW_SEMIBOLD.0 as i32).into(),
            body: make(scale(16), 400).into(),
            small: make(scale(11), 400).into(),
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
        Phase::Hidden => (String::new(), COLORREF(0x00E0E0E0)),
        Phase::Recording => (
            format!("СЛУШАЮ  ·  {:.1} с", model.elapsed),
            COLORREF(0x00605AFF), // accent red (BGR)
        ),
        Phase::Processing => ("РАСПОЗНАЮ…".to_string(), COLORREF(0x0000C8FF)),
        Phase::Done => ("ГОТОВО".to_string(), COLORREF(0x0078D75A)),
        Phase::Error => ("ОШИБКА".to_string(), COLORREF(0x00576BFF)),
        Phase::Download { percent } => (
            format!("СКАЧИВАЮ МОДЕЛЬ  ·  {percent}%"),
            COLORREF(0x0000C8FF),
        ),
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

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc: HDC = unsafe { BeginPaint(hwnd, &mut ps) };
    let model_snapshot = match model().lock() {
        Ok(m) => m.clone(),
        Err(_) => Model::default(),
    };
    let fonts = ensure_fonts(hwnd);

    let mut rect = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut rect) };

    // Background card.
    let bg = unsafe { CreateSolidBrush(COLORREF(0x001A1B1E)) };
    unsafe {
        FillRect(hdc, &rect, bg);
        let _ = DeleteObject(bg);
    }

    let (label, accent) = status_label(&model_snapshot);
    let blink_on = *blink().lock().unwrap();

    if !label.is_empty() {
        // Status dot.
        let dot = if model_snapshot.phase == Phase::Recording && !blink_on {
            COLORREF(0x00404040)
        } else {
            accent
        };
        let dot_brush = unsafe { CreateSolidBrush(dot) };
        let dot_pen = unsafe { CreatePen(PS_SOLID, 1, dot) };
        let old_brush = unsafe { SelectObject(hdc, dot_brush) };
        let old_pen = unsafe { SelectObject(hdc, dot_pen) };
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::Ellipse(hdc, 22, 24, 34, 36);
            let _ = SelectObject(hdc, old_brush);
            let _ = SelectObject(hdc, old_pen);
            let _ = DeleteObject(dot_brush);
            let _ = DeleteObject(dot_pen);
        }

        unsafe {
            let _ = SelectObject(hdc, fonts.status);
            let _ = SetBkMode(hdc, TRANSPARENT);
            let _ = SetTextColor(hdc, accent);
        }
        let wide = to_wide(&label);
        unsafe {
            let _ = TextOutW(hdc, 44, 22, &wide[..wide.len() - 1]);
        }
    }

    // Body text, clamped to two lines so the card never resizes.
    let body = body_text(&model_snapshot);
    if !body.is_empty() {
        unsafe {
            let _ = SelectObject(hdc, fonts.body);
            let _ = SetBkMode(hdc, TRANSPARENT);
            let _ = SetTextColor(
                hdc,
                match model_snapshot.phase {
                    Phase::Error => COLORREF(0x00576BFF),
                    _ => COLORREF(0x00F2F2F2),
                },
            );
        }
        let max_width = WIDTH - 44 * 2;
        let mut line = String::new();
        let mut lines: Vec<String> = Vec::new();
        for word in body.split_whitespace() {
            let candidate = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            let wide = to_wide(&candidate);
            let mut size = windows::Win32::Foundation::SIZE::default();
            let fits = unsafe {
                GetTextExtentPoint32W(hdc, &wide[..wide.len() - 1], &mut size).as_bool()
                    && size.cx <= max_width
            };
            if fits {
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
        let mut y = 44;
        for (index, text) in lines.iter().enumerate() {
            let mut display = text.clone();
            if index == 1 {
                let wide = to_wide(&display);
                let mut size = windows::Win32::Foundation::SIZE::default();
                unsafe {
                    let _ = GetTextExtentPoint32W(hdc, &wide[..wide.len() - 1], &mut size);
                }
                if size.cx > max_width && body.split_whitespace().count() > 6 {
                    display.push('…');
                }
            }
            let wide = to_wide(&display);
            unsafe {
                let _ = TextOutW(hdc, 24, y, &wide[..wide.len() - 1]);
            }
            y += 26;
        }
    }

    // Level meter while recording.
    if model_snapshot.phase == Phase::Recording {
        let width = (WIDTH - 48) as f32;
        let filled = (width * model_snapshot.level.clamp(0.0, 1.0)) as i32;
        let bar_bg = unsafe { CreateSolidBrush(COLORREF(0x00303034)) };
        let mut track = RECT {
            left: 24,
            top: HEIGHT - 18,
            right: WIDTH - 24,
            bottom: HEIGHT - 12,
        };
        unsafe {
            FillRect(hdc, &track, bar_bg);
            let _ = DeleteObject(bar_bg);
        }
        if filled > 0 {
            let bar = unsafe { CreateSolidBrush(COLORREF(0x00605AFF)) };
            track.right = 24 + filled;
            unsafe {
                FillRect(hdc, &track, bar);
                let _ = DeleteObject(bar);
            }
        }
    }

    let _ = rect;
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
    let (screen_w, screen_h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let x = (screen_w - WIDTH) / 2;
    let y = screen_h - HEIGHT - 96;
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST,
            x,
            y,
            WIDTH,
            HEIGHT,
            windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
        );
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

        let _ = SetLayeredWindowAttributes(created, COLORREF(0), 245, LWA_ALPHA);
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
