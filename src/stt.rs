//! Speech recognition core: sherpa-onnx recognizer + text normalisation.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::util::log_info;

#[link(name = "vc_sherpa_shim", kind = "static")]
unsafe extern "C" {
    fn vc_recognizer_create(
        encoder: *const c_char,
        decoder: *const c_char,
        joiner: *const c_char,
        tokens: *const c_char,
        num_threads: c_int,
        debug: c_int,
    ) -> *mut c_void;
    fn vc_recognizer_destroy(handle: *mut c_void);
    fn vc_transcribe(handle: *mut c_void, samples: *const f32, count: c_int) -> *mut c_char;
    fn vc_text_free(text: *mut c_char);
}

pub const SAMPLE_RATE: u32 = 16_000;

/// One installed model on disk.
#[derive(Clone, Debug)]
pub struct ModelFiles {
    pub dir: PathBuf,
    pub encoder: PathBuf,
    pub decoder: PathBuf,
    pub joiner: PathBuf,
    pub tokens: PathBuf,
}

impl ModelFiles {
    pub fn is_complete(&self) -> bool {
        [&self.encoder, &self.decoder, &self.joiner, &self.tokens]
            .iter()
            .all(|p| p.is_file() && std::fs::metadata(p).map(|m| m.len() > 0).unwrap_or(false))
    }

    pub fn describe(&self) -> String {
        self.dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| self.dir.display().to_string())
    }
}

pub struct Recognizer {
    handle: *mut c_void,
}

// The handle is only ever touched behind a mutex (`SharedRecognizer`).
unsafe impl Send for Recognizer {}

impl Drop for Recognizer {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { vc_recognizer_destroy(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

impl Recognizer {
    pub fn load(files: &ModelFiles, threads: usize) -> Result<Self, String> {
        let enc = cstring(&files.encoder)?;
        let dec = cstring(&files.decoder)?;
        let join = cstring(&files.joiner)?;
        let tok = cstring(&files.tokens)?;
        let started = Instant::now();
        let handle = unsafe {
            vc_recognizer_create(
                enc.as_ptr(),
                dec.as_ptr(),
                join.as_ptr(),
                tok.as_ptr(),
                threads.max(1) as c_int,
                0,
            )
        };
        if handle.is_null() {
            return Err(format!(
                "sherpa-onnx could not load the model from {}",
                files.dir.display()
            ));
        }
        log_info(&format!(
            "recognizer loaded in {} ms ({})",
            started.elapsed().as_millis(),
            files.describe()
        ));
        Ok(Self { handle })
    }

    /// Transcribes 16 kHz mono f32 samples. Blocking; callers hold the engine lock.
    pub fn transcribe_raw(&self, samples: &[f32]) -> Result<String, String> {
        if samples.is_empty() {
            return Ok(String::new());
        }
        let text = unsafe {
            vc_transcribe(self.handle, samples.as_ptr(), samples.len() as c_int)
        };
        if text.is_null() {
            return Err("sherpa-onnx returned no result".to_string());
        }
        let out = unsafe { CStr::from_ptr(text) }.to_string_lossy().to_string();
        unsafe { vc_text_free(text) };
        Ok(out)
    }

    /// Full pipeline used by dictation and the local server.
    pub fn transcribe(&self, samples: &[f32]) -> Result<String, String> {
        let raw = self.transcribe_raw(samples)?;
        Ok(clean_speech_text(&raw))
    }
}

fn cstring(path: &Path) -> Result<CString, String> {
    CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| format!("path contains a NUL byte: {}", path.display()))
}

/// Recognizer shared by dictation and the local server, so only one copy of the
/// 240 MB model ever lives in RAM.
pub struct Engine {
    recognizer: Mutex<Option<Recognizer>>,
    files: Mutex<Option<ModelFiles>>,
    loading: Mutex<()>,
    pub dictation_busy: std::sync::atomic::AtomicBool,
}

impl Engine {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            recognizer: Mutex::new(None),
            files: Mutex::new(None),
            loading: Mutex::new(()),
            dictation_busy: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub fn dictation_busy(&self) -> bool {
        self.dictation_busy.load(std::sync::atomic::Ordering::SeqCst)
    }
    pub fn is_ready(&self) -> bool {
        self.recognizer.lock().map(|r| r.is_some()).unwrap_or(false)
    }

    pub fn set_files(&self, files: Option<ModelFiles>) {
        if let Ok(mut slot) = self.files.lock() {
            *slot = files;
        }
    }

    pub fn files(&self) -> Option<ModelFiles> {
        self.files.lock().ok().and_then(|f| f.clone())
    }

    /// Loads the model if needed. Serialised: concurrent callers wait once.
    pub fn ensure_loaded(&self, threads: usize) -> Result<(), String> {
        if self.is_ready() {
            return Ok(());
        }
        let _guard = self
            .loading
            .lock()
            .map_err(|_| "model loader lock poisoned".to_string())?;
        if self.is_ready() {
            return Ok(());
        }
        let files = self.files().ok_or_else(|| {
            "модель не установлена — скачайте GigaAM v4 из меню в трее".to_string()
        })?;
        if !files.is_complete() {
            return Err(format!("модель неполная: {}", files.dir.display()));
        }
        let recognizer = Recognizer::load(&files, threads)?;
        *self.recognizer.lock().unwrap() = Some(recognizer);
        Ok(())
    }

    pub fn transcribe(&self, samples: &[f32], threads: usize) -> Result<String, String> {
        self.ensure_loaded(threads)?;
        let guard = self.recognizer.lock().unwrap();
        let recognizer = guard.as_ref().ok_or("recognizer is not loaded")?;
        recognizer.transcribe(samples)
    }

    /// Waits while the user's own dictation is running (max 3 minutes).
    pub fn wait_for_dictation(&self) -> Result<(), String> {
        use std::sync::atomic::Ordering;
        let deadline = Instant::now() + Duration::from_secs(180);
        while self.dictation_busy.load(Ordering::SeqCst) {
            if Instant::now() > deadline {
                return Err("диктовка всё ещё идёт, попробуйте позже".to_string());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Silence gate and text cleanup
// ---------------------------------------------------------------------------

pub mod silence {
    pub const MIN_SAMPLES: usize = 1_600; // 100 ms
    pub const MIN_RMS: f32 = 0.0002;
    pub const MIN_PEAK: f32 = 0.0015;

    pub fn is_silent(samples: &[f32]) -> bool {
        if samples.len() <= MIN_SAMPLES {
            return true;
        }
        let mut peak = 0.0f32;
        let mut sum_sq = 0.0f64;
        for &s in samples {
            let a = s.abs();
            if a > peak {
                peak = a;
            }
            sum_sq += (s as f64) * (s as f64);
        }
        let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
        rms <= MIN_RMS || peak <= MIN_PEAK
    }

    pub fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum_sq: f64 = samples.iter().map(|s| (*s as f64) * (*s as f64)).sum();
        (sum_sq / samples.len() as f64).sqrt() as f32
    }
}

/// Removes filler sounds ("э-э", "эээ", "мм") that recognisers sometimes emit.
pub fn clean_speech_text(text: &str) -> String {
    let cleaned = strip_fillers(text);
    let mut out = cleaned;
    out = collapse(&out, ' ');
    out = remove_space_before_punct(&out);
    out = fix_punct_chains(&out);
    out = out.trim().trim_matches(|c: char| c.is_whitespace()).to_string();
    // Drop leading punctuation, keep "..." inside the sentence.
    out = out
        .trim_start_matches(|c: char| c.is_whitespace() || ",.;:!?".contains(c))
        .to_string();
    if !out.chars().any(|c| c.is_alphanumeric()) {
        return String::new();
    }
    out
}

fn is_hyphen(c: char) -> bool {
    matches!(c, '-' | '–' | '—')
}

fn strip_fillers(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i].to_lowercase().next().unwrap_or(chars[i]);
        let is_filler_letter = matches!(c, 'а' | 'э' | 'м' | 'a' | 'e' | 'm');
        if !is_filler_letter {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        // A filler is a run of the same letter (with optional hyphens), at least
        // two characters long, standing alone: "э-э", "эээ", "мм", "ah".
        let mut j = i + 1;
        let mut letters = 1;
        while j < chars.len() {
            let d = chars[j].to_lowercase().next().unwrap_or(chars[j]);
            if d == c {
                letters += 1;
                j += 1;
            } else if is_hyphen(chars[j]) && j + 1 < chars.len() {
                let e = chars[j + 1].to_lowercase().next().unwrap_or(chars[j + 1]);
                if e == c {
                    j += 1;
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        let before_ok = out
            .chars()
            .last()
            .map(|p| !p.is_alphanumeric() && !is_hyphen(p))
            .unwrap_or(true);
        let after_ok = chars
            .get(j)
            .map(|p| !p.is_alphanumeric() && !is_hyphen(*p))
            .unwrap_or(true);
        if letters >= 2 && before_ok && after_ok {
            // Skip the filler plus the punctuation/space that follows it.
            let mut k = j;
            while k < chars.len() && matches!(chars[k], ' ' | '\t' | ',' | ';' | ':') {
                k += 1;
            }
            i = k;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn collapse(text: &str, space: char) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = false;
    for c in text.chars() {
        if c == space || c == '\t' {
            if !prev_space {
                out.push(' ');
            }
            prev_space = true;
        } else {
            out.push(c);
            prev_space = false;
        }
    }
    out
}

fn remove_space_before_punct(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    for (i, &c) in chars.iter().enumerate() {
        if matches!(c, ',' | '.' | ';' | ':' | '!' | '?') {
            while out.ends_with(' ') {
                out.pop();
            }
        }
        out.push(c);
        let _ = i;
    }
    out
}

fn fix_punct_chains(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    for (i, &c) in chars.iter().enumerate() {
        if matches!(c, '.' | '!' | '?') {
            // ",;" right before a full stop is noise.
            while out.ends_with(',') || out.ends_with(';') || out.ends_with(':') {
                out.pop();
            }
        }
        if matches!(c, ',' | ';' | ':') {
            if let Some(prev) = out.chars().last() {
                if matches!(prev, '.' | '!' | '?' | ',' | ';' | ':') {
                    let _ = i;
                    continue;
                }
            }
        }
        out.push(c);
    }
    out
}

/// Chunking: long recordings are split on the quietest point near the limit so
/// each piece stays inside what the model was trained on.
pub fn chunk_ranges(samples: &[f32], max_len: usize) -> Vec<(usize, usize)> {
    if samples.len() <= max_len {
        return vec![(0, samples.len())];
    }
    let mut ranges = Vec::new();
    let mut start = 0;
    while start < samples.len() {
        let mut end = (start + max_len).min(samples.len());
        if end < samples.len() {
            let window = SAMPLE_RATE as usize; // up to 1 s of search back
            let search_from = end.saturating_sub(window).max(start + max_len / 2);
            if let Some(cut) = quietest_point(&samples[search_from..end]) {
                end = search_from + cut;
            }
        }
        ranges.push((start, end));
        start = end;
    }
    ranges
}

fn quietest_point(window: &[f32]) -> Option<usize> {
    if window.len() < 320 {
        return None;
    }
    let block = 160; // 10 ms
    let mut best = 0usize;
    let mut best_energy = f32::MAX;
    let mut i = 0;
    while i + block <= window.len() {
        let energy: f32 = window[i..i + block].iter().map(|s| s * s).sum();
        if energy < best_energy {
            best_energy = energy;
            best = i + block / 2;
        }
        i += block;
    }
    Some(best)
}

pub fn transcribe_long(
    engine: &Engine,
    samples: &[f32],
    threads: usize,
    max_len: usize,
) -> Result<String, String> {
    let mut parts = Vec::new();
    for (start, end) in chunk_ranges(samples, max_len) {
        let piece = engine.transcribe(&samples[start..end], threads)?;
        if !piece.is_empty() {
            parts.push(piece);
        }
    }
    let joined = parts.join(" ");
    Ok(joined.trim().to_string())
}

// ---------------------------------------------------------------------------
// Model discovery and download
// ---------------------------------------------------------------------------
pub const V4_ID: &str = "sherpa-onnx-nemo-transducer-punct-giga-am-v4-ru-en-2026-11-28";
pub const V4_BASE: &str = "https://huggingface.co/Dmitriy-yiu/sherpa-onnx-nemo-transducer-punct-giga-am-v4-ru-en-2026-11-28/resolve/c31066d47cb52bca492b1f770c087fe95cdbe913/";

pub const V3_ID: &str = "sherpa-onnx-nemo-transducer-punct-giga-am-v3-russian-2025-12-16";
pub const V3_BASE: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-transducer-punct-giga-am-v3-russian-2025-12-16/resolve/a6039be7cee829a9044a69ac0ebaf1c191217c97/";

/// One downloadable model: where it lives and the size of each file.
///
/// A `None` size means "unknown, trust Content-Length"; v4 sizes are pinned so
/// a truncated download is caught, v3 uses whatever Hugging Face reports.
pub struct ModelSource {
    pub id: &'static str,
    pub base: &'static str,
    pub sizes: &'static [(&'static str, Option<u64>)],
}

static V4_SIZES: [(&str, Option<u64>); 4] = [
    ("encoder.int8.onnx", Some(240_077_125)),
    ("decoder.onnx", Some(4_600_143)),
    ("joiner.onnx", Some(2_712_927)),
    ("tokens.txt", Some(9_982)),
];

static V3_SIZES: [(&str, Option<u64>); 4] = [
    ("encoder.int8.onnx", None),
    ("decoder.onnx", None),
    ("joiner.onnx", None),
    ("tokens.txt", None),
];

pub const V4_SOURCE: ModelSource = ModelSource {
    id: V4_ID,
    base: V4_BASE,
    sizes: &V4_SIZES,
};

pub const V3_SOURCE: ModelSource = ModelSource {
    id: V3_ID,
    base: V3_BASE,
    sizes: &V3_SIZES,
};

/// Maps a settings value ("v4" | "v3") to its download source.
pub fn source_for(model: &str) -> &'static ModelSource {
    if model == "v3" { &V3_SOURCE } else { &V4_SOURCE }
}

pub fn model_files_for(dir: &Path) -> ModelFiles {
    ModelFiles {
        dir: dir.to_path_buf(),
        encoder: dir.join("encoder.int8.onnx"),
        decoder: dir.join("decoder.onnx"),
        joiner: dir.join("joiner.onnx"),
        tokens: dir.join("tokens.txt"),
    }
}

/// Resolves the model directory for a settings value ("v4" or "v3").
pub fn detect_model_for(models_root: &Path, model: &str) -> Option<ModelFiles> {
    let files = model_files_for(&models_root.join(source_for(model).id));
    if files.is_complete() {
        Some(files)
    } else {
        None
    }
}

/// Downloads (or repairs) the model selected by `model`, reporting bytes.
pub fn download_model_for<F>(root: &Path, model: &str, progress: F) -> Result<ModelFiles, String>
where
    F: Fn(u64, u64),
{
    use std::io::{Read, Write};

    let source = source_for(model);
    let dir = root.join(source.id);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let known_total: u64 = source.sizes.iter().filter_map(|(_, size)| *size).sum();
    let mut total = known_total;
    let mut done = 0u64;
    let mut measured_total = known_total;

    for (name, expected) in source.sizes {
        let target = dir.join(name);
        let present = std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
        if let Some(size) = expected {
            if present == *size {
                done += size;
                progress(done, total.max(done));
                continue;
            }
        } else if present > 0 {
            done += present;
            measured_total += present;
            total = measured_total;
            progress(done, total.max(done));
            continue;
        }

        let url = format!("{}{name}", source.base);
        log_info(&format!("downloading {url}"));
        let response = ureq::get(&url)
            .timeout(Duration::from_secs(120))
            .call()
            .map_err(|e| format!("не удалось скачать {name}: {e}"))?;
        let announced: u64 = response
            .header("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if expected.is_none() && announced > 0 {
            measured_total += announced;
            total = measured_total;
        }
        let mut reader = response.into_reader();
        let tmp = dir.join(format!("{name}.part"));
        let mut file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            done += n as u64;
            progress(done, total.max(done));
        }
        drop(file);
        let size = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        let expected_size = expected.unwrap_or(announced);
        if expected_size > 0 && size != expected_size {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!(
                "{name}: скачано {size} байт вместо {expected_size} — попробуйте ещё раз"
            ));
        }
        if size == 0 {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("{name}: пустой файл, попробуйте ещё раз"));
        }
        std::fs::rename(&tmp, &target).map_err(|e| e.to_string())?;
    }

    let files = model_files_for(&dir);
    if !files.is_complete() {
        return Err("скачивание завершилось, но файлы модели неполные".to_string());
    }
    log_info(&format!("model ready: {}", dir.display()));
    Ok(files)
}

/// Downloads the default (v4) model; kept for the CLI entry point.
pub fn download_model<F>(root: &Path, progress: F) -> Result<ModelFiles, String>
where
    F: Fn(u64, u64),
{
    download_model_for(root, "v4", progress)
}
