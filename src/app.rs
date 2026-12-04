//! Application state machine: hotkey -> capture -> recognise -> paste, plus
//! tray menu actions and background model/server management.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, PostMessageW, SetForegroundWindow, TrackPopupMenu,
    MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WM_NULL,
};

use crate::audio::{self, Recorder};
use crate::history::{self, Entry};
use crate::hotkey::{self, HookEvent};
use crate::overlay::{self, Phase};
use crate::server::ServerHandle;
use crate::settings::{Hotkey, Settings};
use crate::stt::{self, Engine};
use crate::tray;
use crate::util::{self, log_error, log_info, log_warn};
use crate::win;

const STATE_IDLE: u8 = 0;
const STATE_RECORDING: u8 = 1;
const STATE_PROCESSING: u8 = 2;

pub const CMD_MIC_DEFAULT: usize = 10;
pub const CMD_MIC_BASE: usize = 11;
pub const CMD_HISTORY_INSERT: usize = 40;
pub const CMD_HISTORY_COPY: usize = 41;
pub const CMD_HISTORY_BASE: usize = 50;
pub const CMD_SERVER_TOGGLE: usize = 70;
pub const CMD_MODEL_DOWNLOAD: usize = 71;
pub const CMD_MODELS_FOLDER: usize = 72;
pub const CMD_OPEN_LOG: usize = 73;
pub const CMD_AUTOSTART_TOGGLE: usize = 74;
pub const CMD_SETTINGS: usize = 80;
pub const CMD_RESTART: usize = 81;
pub const CMD_QUIT: usize = 82;

pub struct App {
    pub engine: Arc<Engine>,
    pub settings: Arc<Mutex<Settings>>,
    pub history: Mutex<Vec<Entry>>,
    pub recorder: Mutex<Option<Recorder>>,
    pub state: AtomicU8,
    pub hwnd: AtomicIsize,
    pub generation: AtomicU64,
    pub preview: Mutex<String>,
    pub downloading: AtomicBool,
    pub server: Mutex<Option<ServerHandle>>,
    pub hook_rx: Mutex<Option<Receiver<HookEvent>>>,
    pub quitting: AtomicBool,
}

impl App {
    pub fn new(engine: Arc<Engine>, settings: Settings) -> Arc<Self> {
        Arc::new(Self {
            engine,
            settings: Arc::new(Mutex::new(settings)),
            history: Mutex::new(history::load()),
            recorder: Mutex::new(None),
            state: AtomicU8::new(STATE_IDLE),
            hwnd: AtomicIsize::new(0),
            generation: AtomicU64::new(0),
            preview: Mutex::new(String::new()),
            downloading: AtomicBool::new(false),
            server: Mutex::new(None),
            hook_rx: Mutex::new(None),
            quitting: AtomicBool::new(false),
        })
    }

    pub fn hwnd(&self) -> HWND {
        HWND(self.hwnd.load(Ordering::SeqCst) as *mut std::ffi::c_void)
    }

    pub fn state(&self) -> u8 {
        self.state.load(Ordering::SeqCst)
    }

    pub fn status_text(&self) -> &'static str {
        match self.state() {
            STATE_RECORDING => "Слушаю…",
            STATE_PROCESSING => "Распознаю…",
            _ => "Готов",
        }
    }

    fn threads(&self) -> usize {
        self.settings
            .lock()
            .map(|s| s.threads.clamp(1, 4))
            .unwrap_or(2)
    }

    fn hotkey_text(&self) -> String {
        self.settings
            .lock()
            .map(|s| s.hotkey.describe())
            .unwrap_or_else(|_| "?".to_string())
    }

    pub fn update_tip(&self) {
        tray::update_tip(&format!(
            "VoiceCapture — {}\nГорячая клавиша: {}",
            self.status_text(),
            self.hotkey_text()
        ));
    }

    /// Loads the model and starts the HTTP server if enabled.
    pub fn bootstrap(self: &Arc<Self>) {
        let app = Arc::clone(self);
        std::thread::Builder::new()
            .name("bootstrap".into())
            .spawn(move || {
                let (model, threads) = {
                    let guard = app.settings.lock().expect("settings");
                    (guard.model.clone(), guard.threads.clamp(1, 4))
                };
                let root = util::models_root();
                if let Some(files) = stt::detect_model_for(&root, &model) {
                    log_info(&format!("model found at {}", files.dir.display()));
                    app.engine.set_files(Some(files));
                    if let Err(err) = app.engine.ensure_loaded(threads) {
                        log_error(&format!("model load failed: {err}"));
                        app.update_tip();
                    }
                } else {
                    log_warn("no model installed yet; dictation disabled until download");
                    app.update_tip();
                }
                app.apply_server();
            })
            .ok();
    }

    pub fn start_dictation(self: &Arc<Self>) {
        if self
            .state
            .compare_exchange(STATE_IDLE, STATE_RECORDING, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        self.preview.lock().map(|mut p| p.clear()).ok();
        let mic = self.settings.lock().ok().and_then(|s| s.microphone.clone());
        match Recorder::start(mic.as_deref()) {
            Ok(recorder) => {
                log_info(&format!("recording from {}", recorder.device_name));
                *self.recorder.lock().expect("recorder") = Some(recorder);
                self.engine.dictation_busy.store(true, Ordering::SeqCst);
                hotkey::set_recording(true);
                tray::set_active(true);
                let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
                overlay::show(Phase::Recording, "", 0.0, 0.0);
                self.update_tip();
                self.spawn_preview(generation);
            }
            Err(err) => {
                log_error(&format!("cannot start recording: {err}"));
                self.state.store(STATE_IDLE, Ordering::SeqCst);
                self.engine.dictation_busy.store(false, Ordering::SeqCst);
                overlay::show(Phase::Error, &err, 0.0, 0.0);
                self.hide_later(2500);
            }
        }
    }

    fn spawn_preview(self: &Arc<Self>, generation: u64) {
        let app = Arc::clone(self);
        std::thread::Builder::new()
            .name("live-preview".into())
            .spawn(move || {
                let threads = app.threads();
                let started = Instant::now();
                while app.generation.load(Ordering::SeqCst) == generation
                    && app.state() == STATE_RECORDING
                {
                    std::thread::sleep(Duration::from_millis(650));
                    if app.generation.load(Ordering::SeqCst) != generation
                        || app.state() != STATE_RECORDING
                    {
                        break;
                    }
                    let samples = match app.recorder.lock() {
                        Ok(guard) => match guard.as_ref() {
                            Some(recorder) => recorder.snapshot(),
                            None => break,
                        },
                        Err(_) => break,
                    };
                    let elapsed = samples.len() as f32 / stt::SAMPLE_RATE as f32;
                    let level = level_of(&samples);
                    if samples.len() < 12_000 {
                        overlay::update("", level, elapsed);
                        continue;
                    }
                    match app.engine.transcribe(&samples, threads) {
                        Ok(raw) => {
                            let text = stt::clean_speech_text(&raw);
                            if let Ok(mut preview) = app.preview.lock() {
                                *preview = text.clone();
                            }
                            if app.state() == STATE_RECORDING {
                                overlay::update(&text, level, elapsed);
                            }
                        }
                        Err(_) => {
                            if app.state() == STATE_RECORDING {
                                overlay::update("", level, elapsed);
                            }
                        }
                    }
                    let _ = started;
                }
            })
            .ok();
    }

    pub fn stop_dictation(self: &Arc<Self>) {
        if self
            .state
            .compare_exchange(
                STATE_RECORDING,
                STATE_PROCESSING,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_err()
        {
            return;
        }
        self.generation.fetch_add(1, Ordering::SeqCst);
        hotkey::set_recording(false);
        tray::set_active(false);
        let samples = self
            .recorder
            .lock()
            .ok()
            .and_then(|mut guard| guard.take())
            .map(|recorder| recorder.stop())
            .unwrap_or_default();
        let preview = self.preview.lock().map(|p| p.clone()).unwrap_or_default();
        overlay::show(Phase::Processing, &preview, 0.0, 0.0);
        self.update_tip();

        let app = Arc::clone(self);
        std::thread::Builder::new()
            .name("dictation-finish".into())
            .spawn(move || app.finish_dictation(samples))
            .ok();
    }

    fn finish_dictation(self: Arc<Self>, mut samples: Vec<f32>) {
        let started = Instant::now();
        let seconds = samples.len() as f32 / stt::SAMPLE_RATE as f32;
        audio::normalise(&mut samples);
        if samples.len() < stt::silence::MIN_SAMPLES || seconds < 0.25 {
            self.fail("Слишком короткая запись");
            return;
        }
        if stt::silence::is_silent(&samples) {
            self.fail("Не слышно речи");
            return;
        }
        let threads = self.threads();
        let raw = match stt::transcribe_long(&self.engine, &samples, threads, stt::SAMPLE_RATE as usize * 18) {
            Ok(text) => text,
            Err(err) => {
                log_error(&format!("transcription failed: {err}"));
                self.fail(&format!("Ошибка распознавания: {err}"));
                return;
            }
        };
        let text = stt::clean_speech_text(&raw);
        if text.trim().is_empty() {
            self.fail("Не удалось распознать речь");
            return;
        }
        log_info(&format!(
            "dictation done in {} ms ({:.1} s audio): {} chars",
            started.elapsed().as_millis(),
            seconds,
            text.chars().count()
        ));

        let (copy, paste) = self
            .settings
            .lock()
            .map(|s| (s.copy_to_clipboard, s.auto_paste))
            .unwrap_or((true, true));
        if copy || paste {
            win::set_clipboard_text(&text);
        }

        overlay::show(Phase::Done, &text, 0.0, 0.0);
        {
            let entry = Entry {
                ts: win::now_secs(),
                text: text.clone(),
                seconds,
                source: "dictation".to_string(),
            };
            if let Ok(mut entries) = self.history.lock() {
                entries.push(entry.clone());
                history::trim(&entries);
            }
            history::append(&entry);
        }

        if paste {
            std::thread::sleep(Duration::from_millis(120));
            win::send_ctrl_v();
            hotkey::refresh_modifiers();
        }

        self.engine.dictation_busy.store(false, Ordering::SeqCst);
        self.state.store(STATE_IDLE, Ordering::SeqCst);
        self.update_tip();
        std::thread::sleep(Duration::from_millis(1400));
        if self.state() == STATE_IDLE {
            overlay::hide();
        }
    }

    fn fail(self: &Arc<Self>, message: &str) {
        log_warn(&format!("dictation aborted: {message}"));
        overlay::show(Phase::Error, message, 0.0, 0.0);
        self.engine.dictation_busy.store(false, Ordering::SeqCst);
        hotkey::set_recording(false);
        tray::set_active(false);
        self.state.store(STATE_IDLE, Ordering::SeqCst);
        self.update_tip();
        self.hide_later(2200);
    }

    fn hide_later(self: &Arc<Self>, millis: u64) {
        let app = Arc::clone(self);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(millis));
            if app.state() == STATE_IDLE {
                overlay::hide();
            }
        });
    }

    pub fn cancel_dictation(self: &Arc<Self>) {
        let state = self.state();
        if state != STATE_RECORDING {
            return;
        }
        log_info("dictation cancelled");
        self.generation.fetch_add(1, Ordering::SeqCst);
        hotkey::set_recording(false);
        tray::set_active(false);
        if let Ok(mut guard) = self.recorder.lock() {
            if let Some(recorder) = guard.take() {
                recorder.stop();
            }
        }
        self.engine.dictation_busy.store(false, Ordering::SeqCst);
        self.state.store(STATE_IDLE, Ordering::SeqCst);
        overlay::hide();
        self.update_tip();
    }

    /// Hides a finished card on Escape without touching the tray or history.
    pub fn dismiss_overlay(&self) {
        if self.state() != STATE_IDLE {
            return;
        }
        if let Ok(mut guard) = self.preview.lock() {
            guard.clear();
        }
        overlay::hide();
        log_info("overlay dismissed with Escape");
    }

    /// Applies the model choice from settings to the engine.
    pub fn apply_model(self: &Arc<Self>) {
        let (model, threads) = {
            let guard = self.settings.lock().expect("settings");
            (guard.model.clone(), guard.threads.clamp(1, 4))
        };
        let root = util::models_root();
        match stt::detect_model_for(&root, &model) {
            Some(files) => {
                self.engine.set_files(Some(files));
                let app = Arc::clone(self);
                std::thread::spawn(move || {
                    if let Err(err) = app.engine.ensure_loaded(threads) {
                        log_error(&format!("model load failed: {err}"));
                    }
                });
            }
            None => log_warn(&format!("model {model} is not downloaded")),
        }
    }

    pub fn apply_server(self: &Arc<Self>) {
        let (enabled, port) = match self.settings.lock() {
            Ok(guard) => (guard.server_enabled, guard.server_port),
            Err(_) => return,
        };
        let mut guard = self.server.lock().expect("server");
        if enabled {
            let needs_restart = guard
                .as_ref()
                .map(|handle| handle.port != port)
                .unwrap_or(false);
            if needs_restart {
                if let Some(handle) = guard.take() {
                    handle.stop();
                }
            }
            if guard.is_none() {
                match crate::server::start(
                    Arc::clone(&self.engine),
                    Arc::clone(&self.settings),
                    port,
                ) {
                    Ok(handle) => {
                        log_info(&format!("ASR server started on port {port}"));
                        *guard = Some(handle);
                    }
                    Err(err) => log_error(&format!("cannot start ASR server: {err}")),
                }
            }
        } else if let Some(handle) = guard.take() {
            handle.stop();
            log_info("ASR server disabled");
        }
    }

    pub fn download_model(self: &Arc<Self>) {
        if self.downloading.swap(true, Ordering::SeqCst) {
            return;
        }
        let app = Arc::clone(self);
        std::thread::Builder::new()
            .name("model-download".into())
            .spawn(move || {
                let root = util::models_root();
                let model = app.settings.lock().unwrap().model.clone();
                let label = if model == "v3" { "v3" } else { "v4" };
                overlay::show(
                    Phase::Download { percent: 0 },
                    &format!("GigaAM {label} — идёт загрузка"),
                    0.0,
                    0.0,
                );
                let result = stt::download_model_for(&root, &model, |done, total| {
                    let percent = if total > 0 {
                        (done.saturating_mul(100) / total) as u8
                    } else {
                        0
                    };
                    overlay::show(Phase::Download { percent }, "", 0.0, 0.0);
                });
                app.downloading.store(false, Ordering::SeqCst);
                match result {
                    Ok(files) => {
                        log_info(&format!("model ready at {}", files.dir.display()));
                        app.engine.set_files(Some(files));
                        overlay::show(Phase::Done, "Модель загружена", 0.0, 0.0);
                        app.apply_model();
                    }
                    Err(err) => {
                        log_error(&format!("model download failed: {err}"));
                        overlay::show(Phase::Error, &err, 0.0, 0.0);
                    }
                }
                std::thread::sleep(Duration::from_millis(2200));
                overlay::hide();
            })
            .ok();
    }

    pub fn open_models_folder(&self) {
        let path = util::models_root();
        let _ = std::fs::create_dir_all(&path);
        open_path(&path.to_string_lossy());
    }

    pub fn open_log(&self) {
        open_path(&util::log_path().to_string_lossy());
    }

    pub fn restart(self: &Arc<Self>) {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).spawn();
        }
        self.quit();
    }

    pub fn quit(self: &Arc<Self>) {
        if self.quitting.swap(true, Ordering::SeqCst) {
            return;
        }
        log_info("quitting");
        overlay::hide();
        tray::remove();
        hotkey::quit();
        if let Ok(mut guard) = self.server.lock() {
            if let Some(handle) = guard.take() {
                handle.stop();
            }
        }
        let hwnd = self.hwnd();
        if !hwnd.is_invalid() {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    pub fn handle_hook_events(self: &Arc<Self>) {
        loop {
            let event = match self.hook_rx.lock() {
                Ok(guard) => match guard.as_ref() {
                    Some(rx) => match rx.try_recv() {
                        Ok(event) => Some(event),
                        Err(std::sync::mpsc::TryRecvError::Empty) => None,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
                    },
                    None => None,
                },
                Err(_) => None,
            };
            match event {
                Some(HookEvent::Pressed) => self.start_dictation(),
                Some(HookEvent::Released) => self.stop_dictation(),
                Some(HookEvent::Cancelled) => self.cancel_dictation(),
                Some(HookEvent::Dismiss) => self.dismiss_overlay(),
                Some(HookEvent::Captured(hotkey)) => {
                    crate::settings_ui::on_captured(self, hotkey)
                }
                Some(HookEvent::CaptureModifiers(ctrl, alt, shift, win)) => {
                    crate::settings_ui::on_modifiers(ctrl, alt, shift, win)
                }
                None => break,
            }
        }
    }

    pub fn show_menu(self: &Arc<Self>) {
        let hwnd = self.hwnd();
        if hwnd.is_invalid() {
            return;
        }
        let settings = match self.settings.lock() {
            Ok(guard) => guard.clone(),
            Err(_) => return,
        };
        unsafe {
            let menu = match CreatePopupMenu() {
                Ok(menu) => menu,
                Err(_) => return,
            };
            append(menu, 0, MF_STRING | MF_GRAYED, &format!("VoiceCapture — {}", self.status_text()));
            append(
                menu,
                0,
                MF_STRING | MF_GRAYED,
                &format!("Клавиша: {}", settings.hotkey.describe()),
            );
            append(menu, 0, MF_SEPARATOR, "");
            append(menu, CMD_MIC_DEFAULT, mic_flags(settings.microphone.is_none()), "Микрофон по умолчанию");
            let devices = audio::list_inputs();
            for (index, device) in devices.iter().enumerate() {
                let selected = settings
                    .microphone
                    .as_deref()
                    .map(|name| name == device.name)
                    .unwrap_or(false);
                append(
                    menu,
                    CMD_MIC_BASE + index,
                    mic_flags(selected),
                    &device.name,
                );
            }
            append(menu, 0, MF_SEPARATOR, "");

            let history_snapshot = self
                .history
                .lock()
                .map(|entries| entries.clone())
                .unwrap_or_default();
            let has_history = !history_snapshot.is_empty();
            append(
                menu,
                CMD_HISTORY_INSERT,
                menu_flags(has_history, false),
                "Вставить последний текст",
            );
            append(
                menu,
                CMD_HISTORY_COPY,
                menu_flags(has_history, false),
                "Скопировать последний текст",
            );
            let recent: Vec<&Entry> = history_snapshot.iter().rev().take(5).collect();
            for (index, entry) in recent.iter().enumerate() {
                let preview: String = entry
                    .text
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(48)
                    .collect();
                append(menu, CMD_HISTORY_BASE + index, MF_STRING, &format!("· {preview}"));
            }
            append(menu, 0, MF_SEPARATOR, "");
            append(
                menu,
                CMD_SERVER_TOGGLE,
                menu_flags(true, settings.server_enabled),
                &format!("Сервер 127.0.0.1:{} ", settings.server_port),
            );
            append(
                menu,
                CMD_AUTOSTART_TOGGLE,
                menu_flags(true, settings.autostart),
                "Запускать с Windows",
            );
            if stt::detect_model_for(&util::models_root(), &settings.model).is_none() {
                append(menu, CMD_MODEL_DOWNLOAD, MF_STRING, "Скачать модель GigaAM…");
            }
            append(menu, CMD_MODELS_FOLDER, MF_STRING, "Папка моделей");
            append(menu, CMD_OPEN_LOG, MF_STRING, "Открыть журнал");
            append(menu, 0, MF_SEPARATOR, "");
            append(menu, CMD_SETTINGS, MF_STRING, "Настройки…");
            append(menu, CMD_RESTART, MF_STRING, "Перезапустить");
            append(menu, CMD_QUIT, MF_STRING, "Выход");

            let _ = SetForegroundWindow(hwnd);
            let (x, y) = tray::popup_point();
            let result = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
                x,
                y,
                0,
                hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let command = result.0 as usize;
            if command != 0 {
                self.on_command(command);
            }
        }
    }

    fn on_command(self: &Arc<Self>, command: usize) {
        if command >= CMD_MIC_BASE {
            if command < CMD_HISTORY_INSERT {
                let devices = audio::list_inputs();
                if let Some(device) = devices.get(command - CMD_MIC_BASE) {
                    let name = device.name.clone();
                    if let Ok(mut settings) = self.settings.lock() {
                        settings.microphone = Some(name);
                        settings.save();
                    }
                    self.update_tip();
                    return;
                }
            }
        }
        match command {
            CMD_MIC_DEFAULT => {
                if let Ok(mut settings) = self.settings.lock() {
                    settings.microphone = None;
                    settings.save();
                }
                self.update_tip();
            }
            CMD_HISTORY_INSERT => {
                if let Some(text) = self.last_text() {
                    std::thread::spawn(move || {
                        win::set_clipboard_text(&text);
                        std::thread::sleep(Duration::from_millis(80));
                        win::send_ctrl_v();
                        hotkey::refresh_modifiers();
                    });
                }
            }
            CMD_HISTORY_COPY => {
                if let Some(text) = self.last_text() {
                    win::set_clipboard_text(&text);
                }
            }
            CMD_SERVER_TOGGLE => {
                let enabled = {
                    let mut settings = self.settings.lock().expect("settings");
                    settings.server_enabled = !settings.server_enabled;
                    settings.save();
                    settings.server_enabled
                };
                self.apply_server();
                log_info(&format!("ASR server enabled = {enabled}"));
            }
            CMD_AUTOSTART_TOGGLE => {
                let enabled = {
                    let mut settings = self.settings.lock().expect("settings");
                    settings.autostart = !settings.autostart;
                    settings.save();
                    settings.autostart
                };
                if let Err(err) = crate::autostart::set_enabled(enabled) {
                    log_warn(&format!("cannot update autostart: {err}"));
                }
            }
            CMD_MODEL_DOWNLOAD => self.download_model(),
            CMD_MODELS_FOLDER => self.open_models_folder(),
            CMD_OPEN_LOG => self.open_log(),
            CMD_SETTINGS => crate::settings_ui::open(Arc::clone(self)),
            CMD_RESTART => self.restart(),
            CMD_QUIT => self.quit(),
            _ => {
                if (CMD_HISTORY_BASE..CMD_HISTORY_BASE + 5).contains(&command) {
                    let index = command - CMD_HISTORY_BASE;
                    let text = self
                        .history
                        .lock()
                        .ok()
                        .and_then(|entries| entries.iter().rev().nth(index).cloned())
                        .map(|entry| entry.text);
                    if let Some(text) = text {
                        win::set_clipboard_text(&text);
                    }
                }
            }
        }
    }

    fn last_text(&self) -> Option<String> {
        self.history
            .lock()
            .ok()
            .and_then(|entries| entries.last().map(|entry| entry.text.clone()))
    }
}

fn menu_flags(enabled: bool, checked: bool) -> windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS
{
    let mut flags = MF_STRING;
    if !enabled {
        flags |= MF_GRAYED;
    }
    if checked {
        flags |= MF_CHECKED;
    }
    flags
}

fn mic_flags(checked: bool) -> windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS {
    menu_flags(true, checked)
}

fn append(
    menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    id: usize,
    flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS,
    text: &str,
) {
    let wide = win::to_wide(text);
    unsafe {
        let _ = AppendMenuW(menu, flags, id, windows::core::PCWSTR(wide.as_ptr()));
    }
}

fn level_of(samples: &[f32]) -> f32 {
    let tail = if samples.len() > 1600 {
        &samples[samples.len() - 1600..]
    } else {
        samples
    };
    let rms = stt::silence::rms(tail);
    (rms * 6.0).sqrt().clamp(0.0, 1.0)
}

fn open_path(path: &str) {
    let wide = win::to_wide(path);
    unsafe {
        let _ = windows::Win32::UI::Shell::ShellExecuteW(
            None,
            windows::core::w!("open"),
            windows::core::PCWSTR(wide.as_ptr()),
            None,
            None,
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        );
    }
}

pub fn setup_hotkey(app: &Arc<App>, hotkey: Hotkey) {
    match hotkey::spawn(hotkey) {
        Ok(rx) => {
            *app.hook_rx.lock().expect("hook rx") = Some(rx);
        }
        Err(err) => {
            log_error(&format!("keyboard hook failed: {err}"));
            overlay::show(Phase::Error, &err, 0.0, 0.0);
        }
    }
}
