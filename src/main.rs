//! VoiceCapture for Windows: hold-to-talk dictation with a local ASR server.
#![windows_subsystem = "windows"]

mod app;
mod audio;
mod autostart;
mod gdiplus;
mod history;
mod hotkey;
mod icon;
mod overlay;
mod server;
mod settings;
mod settings_ui;
mod stt;
mod tray;
mod util;
mod win;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, LoadCursorW,
    PostQuitMessage, RegisterClassW, SetTimer, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
    CW_USEDEFAULT, IDC_ARROW, MSG, SW_SHOW, WM_CLOSE, WM_CONTEXTMENU,
    WM_DESTROY, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};

use app::App;
use settings::Settings;
use stt::{Engine, model_files_for};

static APP: OnceLock<Arc<App>> = OnceLock::new();
const TIMER_EVENTS: usize = 1;

fn main() {
    util::init_logging();
    let args: Vec<String> = std::env::args().collect();
    if let Some(index) = args.iter().position(|a| a == "--transcribe") {
        cli_transcribe(&args, index);
        return;
    }
    if let Some(index) = args.iter().position(|a| a == "--serve") {
        headless_server(&args, index);
        return;
    }
    if args.iter().any(|a| a == "--version") {
        println!("voice-capture-win {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if args.iter().any(|a| a == "--download-model") {
        download_model_cli();
        return;
    }
    run_gui(args.iter().any(|a| a == "--settings"));
}

/// Reads a WAV of any common encoding into 16 kHz mono f32.
pub fn read_wav_16k(path: &Path) -> Result<Vec<f32>, String> {
    let mut reader = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    let channels = spec.channels.max(1) as usize;
    let mut interleaved: Vec<f32> = Vec::new();
    match spec.sample_format {
        hound::SampleFormat::Float => {
            for sample in reader.samples::<f32>() {
                interleaved.push(sample.map_err(|e| e.to_string())?);
            }
        }
        hound::SampleFormat::Int => {
            let max = match spec.bits_per_sample {
                8 => 128.0,
                16 => 32_768.0,
                24 => 8_388_608.0,
                32 => 2_147_483_648.0,
                _ => 32_768.0,
            };
            for sample in reader.samples::<i32>() {
                interleaved.push(sample.map_err(|e| e.to_string())? as f32 / max);
            }
        }
    }
    let mut mono = Vec::with_capacity(interleaved.len() / channels);
    for frame in interleaved.chunks(channels) {
        mono.push(frame.iter().sum::<f32>() / channels as f32);
    }
    let mut out = audio::resample_linear(&mono, spec.sample_rate, stt::SAMPLE_RATE);
    audio::normalise(&mut out);
    Ok(out)
}

fn cli_transcribe(args: &[String], index: usize) {
    let wav = match args.get(index + 1) {
        Some(path) => PathBuf::from(path),
        None => {
            eprintln!("usage: voice-capture-win --transcribe <file.wav> [model_dir]");
            std::process::exit(2);
        }
    };
    let model_dir = args
        .get(index + 2)
        .map(PathBuf::from)
        .unwrap_or_else(|| util::models_root().join(stt::V4_ID));
    let files = model_files_for(&model_dir);
    let engine = Engine::new();
    engine.set_files(Some(files));
    let samples = match read_wav_16k(&wav) {
        Ok(samples) => samples,
        Err(err) => {
            eprintln!("cannot read {}: {err}", wav.display());
            std::process::exit(1);
        }
    };
    let started = Instant::now();
    let text = match engine.transcribe(&samples, 4) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("transcription failed: {err}");
            std::process::exit(1);
        }
    };
    println!(
        "{}",
        serde_json::json!({
            "text": text,
            "seconds": samples.len() as f64 / stt::SAMPLE_RATE as f64,
            "elapsed_ms": started.elapsed().as_millis() as u64,
        })
    );
}

/// Runs only the HTTP API (no tray, no hotkey) — handy for CI and debugging.
fn headless_server(args: &[String], index: usize) {
    let settings = Settings::load();
    let port = args
        .get(index + 1)
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(settings.server_port);
    let engine = Engine::new();
    let root = util::models_root();
    let files = stt::detect_model_for(&root, &settings.model)
        .or_else(|| args.get(index + 2).map(|dir| model_files_for(Path::new(dir))))
        .unwrap_or_else(|| model_files_for(&root.join(stt::V4_ID)));
    if !files.is_complete() {
        eprintln!("model files missing in {}", files.dir.display());
        std::process::exit(1);
    }
    engine.set_files(Some(files));
    if let Err(err) = engine.ensure_loaded(settings.threads.clamp(1, 4)) {
        eprintln!("cannot load model: {err}");
        std::process::exit(1);
    }
    let shared = Arc::new(std::sync::Mutex::new(settings));
    match server::start(Arc::clone(&engine), shared, port) {
        Ok(handle) => {
            println!("serving on http://127.0.0.1:{port}/v1");
            std::mem::forget(handle);
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
        Err(err) => {
            eprintln!("cannot start server: {err}");
            std::process::exit(1);
        }
    }
}

fn download_model_cli() {
    let root = util::models_root();
    println!("models: {}", root.display());
    let started = Instant::now();
    let last_report = std::cell::Cell::new(0u64);
    match stt::download_model(&root, |done, total| {
        let percent = (done * 100 / total.max(1)) as u64;
        if percent >= last_report.get() + 5 || done == total {
            last_report.set(percent);
            println!("{percent}% ({done} / {total} bytes)");
        }
    }) {
        Ok(files) => {
            println!(
                "downloaded {} in {:.1}s",
                files.describe(),
                started.elapsed().as_secs_f32()
            );
        }
        Err(err) => {
            eprintln!("download failed: {err}");
            std::process::exit(1);
        }
    }
}

/// Makes the process DPI aware so Windows does not bitmap-scale the whole UI.
fn enable_dpi_awareness() {
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

fn run_gui(open_settings: bool) {
    enable_dpi_awareness();
    let settings = Settings::load();
    if std::env::var_os("VC_OVERLAY_DEMO").is_none() {
        autostart::sync(settings.autostart);
    }
    let engine = Engine::new();
    let app = App::new(engine, settings.clone());

    if let Err(err) = overlay::create() {
        util::log_error(&format!("overlay: {err}"));
    }
    // Visual QA hook: `VC_OVERLAY_DEMO=recording|processing|done|error|download`
    // paints one overlay phase and leaves it up, so the card can be inspected
    // without dictating into the machine.
    if let Ok(phase) = std::env::var("VC_OVERLAY_DEMO") {
        let sample = std::env::var("VC_OVERLAY_DEMO_TEXT").unwrap_or_else(|_| {
            "Привет, это проверка скруглений и статуса в оверлее.".to_string()
        });
        match phase.as_str() {
            "processing" => overlay::show(overlay::Phase::Processing, "", 0.0, 0.0),
            "done" => overlay::show(overlay::Phase::Done, &sample, 0.0, 0.0),
            "error" => overlay::show(
                overlay::Phase::Error,
                "Не слышно речи. Попробуйте ближе к микрофону.",
                0.0,
                0.0,
            ),
            "download" => overlay::show(overlay::Phase::Download { percent: 47 }, "", 0.0, 0.0),
            _ => overlay::show(overlay::Phase::Recording, &sample, 0.62, 2.4),
        }
    }
    app::setup_hotkey(&app, settings.hotkey.clone());
    let _ = APP.set(Arc::clone(&app));

    unsafe {
        let instance = GetModuleHandleW(None).expect("module handle");
        let class_name = windows::core::w!("VoiceCaptureMainWindow");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let window = match CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name,
            windows::core::w!("VoiceCapture"),
            WS_OVERLAPPED,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            None,
            None,
            windows::Win32::Foundation::HINSTANCE(instance.0),
            None,
        ) {
            Ok(window) => window,
            Err(err) => {
                util::log_error(&format!("cannot create main window: {err}"));
                return;
            }
        };
        app.hwnd.store(window.0 as isize, std::sync::atomic::Ordering::SeqCst);
        icon::apply_window_icon(window);
        tray::install(
            window,
            &format!(
                "VoiceCapture — Готов\nГорячая клавиша: {}",
                settings.hotkey.describe()
            ),
        );
        let _ = SetTimer(
            window,
            TIMER_EVENTS,
            25,
            None,
        );
        app.bootstrap();

        let mut msg = MSG::default();
        if open_settings {
            let app = APP.get().cloned();
            if let Some(app) = app {
                settings_ui::open(Arc::clone(&app));
            }
        }
        loop {
            let result = GetMessageW(&mut msg, None, 0, 0);
            if result.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        tray::remove();
        overlay::destroy();
        if let Ok(mut guard) = app.server.lock() {
            if let Some(handle) = guard.take() {
                handle.stop();
            }
        }
        hotkey::quit();
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let app = APP.get();
    match msg {
        WM_TIMER => {
            if wparam.0 == TIMER_EVENTS {
                if let Some(app) = app {
                    app.handle_hook_events();
                    app.update_tip();
                }
            }
            LRESULT(0)
        }
        tray::WM_TRAY => {
            let event = lparam.0 as u32;
            if (event == WM_LBUTTONUP || event == WM_RBUTTONUP || event == WM_CONTEXTMENU)
                && let Some(app) = app
            {
                app.show_menu();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[allow(dead_code)]
fn show_marker() -> i32 {
    SW_SHOW.0
}
