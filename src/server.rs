//! Local OpenAI-compatible speech-to-text server on 127.0.0.1:8791.

use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

use crate::settings::Settings;
use crate::stt::{self, Engine, SAMPLE_RATE};
use crate::util::{log_error, log_info, log_warn};

const MAX_BODY: usize = 200 * 1024 * 1024;
const MAX_QUEUE: usize = 8;

pub struct ServerHandle {
    server: Arc<Server>,
    thread: Option<JoinHandle<()>>,
    running: Arc<AtomicBool>,
    pub port: u16,
}

impl ServerHandle {
    pub fn stop(mut self) {
        self.running.store(false, Ordering::SeqCst);
        self.server.unblock();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        log_info("ASR server stopped");
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        self.server.unblock();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn start(
    engine: Arc<Engine>,
    settings: Arc<Mutex<Settings>>,
    port: u16,
) -> Result<ServerHandle, String> {
    let address = format!("127.0.0.1:{port}");
    let server = Server::http(&address).map_err(|e| format!("cannot bind {address}: {e}"))?;
    let server = Arc::new(server);
    let running = Arc::new(AtomicBool::new(true));
    let in_flight = Arc::new(AtomicUsize::new(0));

    let thread_server = Arc::clone(&server);
    let thread_running = Arc::clone(&running);
    let thread = std::thread::Builder::new()
        .name("asr-server".into())
        .spawn(move || {
            log_info(&format!("ASR server listening on http://{address}/v1"));
            while thread_running.load(Ordering::SeqCst) {
                match thread_server.recv_timeout(Duration::from_millis(200)) {
                    Ok(Some(request)) => {
                        if in_flight.fetch_add(1, Ordering::SeqCst) >= MAX_QUEUE {
                            in_flight.fetch_sub(1, Ordering::SeqCst);
                            let _ = request.respond(json_response(
                                503,
                                serde_json::json!({"error": {"code": "server_busy", "message": "too many queued requests"}}),
                                None,
                            ));
                            continue;
                        }
                        let engine = Arc::clone(&engine);
                        let settings = Arc::clone(&settings);
                        let in_flight = Arc::clone(&in_flight);
                        std::thread::Builder::new()
                            .name("asr-request".into())
                            .spawn(move || {
                                let origin = header_value(&request, "Origin");
                                handle(request, engine, settings, port, origin);
                                in_flight.fetch_sub(1, Ordering::SeqCst);
                            })
                            .ok();
                    }
                    Ok(None) => {}
                    Err(err) => {
                        log_warn(&format!("ASR server receive error: {err}"));
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        })
        .map_err(|e| format!("cannot spawn ASR server thread: {e}"))?;

    Ok(ServerHandle {
        server,
        thread: Some(thread),
        running,
        port,
    })
}

fn header_value(request: &Request, name: &str) -> Option<String> {
    request
        .headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str().to_string())
}

/// Only loopback callers are allowed; Host and Origin are checked because a
/// browser can be steered at `127.0.0.1` from any page.
fn loopback_allowed(request: &Request, port: u16) -> bool {
    let allowed_hosts = [
        format!("127.0.0.1:{port}"),
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
    ];
    let host_ok = header_value(request, "Host")
        .map(|host| {
            let lower = host.to_ascii_lowercase();
            allowed_hosts.iter().any(|a| *a == lower)
                || lower == format!("127.0.0.1")
                || lower == "localhost"
        })
        .unwrap_or(true);
    if !host_ok {
        return false;
    }
    match header_value(request, "Origin") {
        None => true,
        Some(origin) => {
            let lower = origin.to_ascii_lowercase();
            lower == "null"
                || allowed_hosts
                    .iter()
                    .any(|a| lower == format!("http://{a}") || lower == format!("https://{a}"))
        }
    }
}

fn cors_headers(origin: Option<&str>) -> Vec<Header> {
    let mut headers = Vec::new();
    if let Some(origin) = origin {
        if let Ok(value) = Header::from_bytes("Access-Control-Allow-Origin", origin) {
            headers.push(value);
        }
        if let Ok(value) = Header::from_bytes(
            "Access-Control-Allow-Headers",
            "authorization, content-type",
        ) {
            headers.push(value);
        }
        if let Ok(value) = Header::from_bytes("Access-Control-Allow-Methods", "POST, GET, OPTIONS")
        {
            headers.push(value);
        }
    }
    headers
}

fn json_response(
    status: u16,
    body: serde_json::Value,
    origin: Option<&str>,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let mut headers = cors_headers(origin);
    if let Ok(value) = Header::from_bytes("Content-Type", "application/json; charset=utf-8") {
        headers.push(value);
    }
    if let Ok(value) = Header::from_bytes("Connection", "close") {
        headers.push(value);
    }
    let text = body.to_string();
    Response::from_data(text.into_bytes())
        .with_status_code(StatusCode(status))
        .with_header(
            Header::from_bytes("Content-Type", "application/json; charset=utf-8").unwrap(),
        )
        .with_header(Header::from_bytes("Connection", "close").unwrap())
}

fn handle(
    request: Request,
    engine: Arc<Engine>,
    settings: Arc<Mutex<Settings>>,
    port: u16,
    origin: Option<String>,
) {
    let origin_ref = origin.as_deref();
    if !loopback_allowed(&request, port) {
        log_warn("ASR request rejected: non-loopback Host/Origin");
        let _ = request.respond(json_response(
            403,
            serde_json::json!({"error": {"code": "forbidden", "message": "loopback only"}}),
            origin_ref,
        ));
        return;
    }

    let method = request.method().clone();
    let url = request.url().to_string();
    let path = url.split('?').next().unwrap_or("").to_string();

    if method == Method::Options {
        let mut response = Response::empty(StatusCode(204));
        for header in cors_headers(origin_ref) {
            response.add_header(header);
        }
        let _ = request.respond(response);
        return;
    }

    match (method, path.as_str()) {
        (Method::Get, "/health") => {
            let files = engine.files();
            let body = serde_json::json!({
                "status": "ok",
                "engine": "sherpa-onnx",
                "model": files.as_ref().map(|f| f.describe()).unwrap_or_else(|| "none".into()),
                "model_loaded": engine.is_ready(),
                "dictation_busy": engine.dictation_busy(),
            });
            let _ = request.respond(json_response(200, body, origin_ref));
        }
        (Method::Get, "/v1/models") => {
            let model_id = model_id(&settings);
            let body = serde_json::json!({
                "object": "list",
                "data": [{
                    "id": model_id,
                    "object": "model",
                    "created": 0,
                    "owned_by": "local",
                }]
            });
            let _ = request.respond(json_response(200, body, origin_ref));
        }
        (Method::Post, "/v1/audio/transcriptions") => {
            handle_transcription(request, engine, settings, origin_ref);
        }
        (Method::Get, "/v1/health") => {
            let _ = request.respond(json_response(
                200,
                serde_json::json!({"status": "ok"}),
                origin_ref,
            ));
        }
        _ => {
            let _ = request.respond(json_response(
                404,
                serde_json::json!({"error": {"code": "not_found", "message": format!("no route for {path}")}}),
                origin_ref,
            ));
        }
    }
}

fn model_id(settings: &Arc<Mutex<Settings>>) -> String {
    let model = settings
        .lock()
        .map(|s| s.model.clone())
        .unwrap_or_else(|_| "v4".to_string());
    if model == "v3" {
        stt::V3_ID.to_string()
    } else {
        stt::V4_ID.to_string()
    }
}

fn handle_transcription(
    mut request: Request,
    engine: Arc<Engine>,
    settings: Arc<Mutex<Settings>>,
    origin: Option<&str>,
) {
    if let Some(length) = header_value(&request, "Content-Length") {
        if length.parse::<usize>().map(|n| n > MAX_BODY).unwrap_or(false) {
            let _ = request.respond(json_response(
                413,
                serde_json::json!({"error": {"code": "payload_too_large", "message": "body exceeds 200 MB"}}),
                origin,
            ));
            return;
        }
    }

    let content_type = header_value(&request, "Content-Type").unwrap_or_default();
    let boundary = match multipart_boundary(&content_type) {
        Some(b) => b,
        None => {
            let _ = request.respond(json_response(
                400,
                serde_json::json!({"error": {"code": "bad_request", "message": "expected multipart/form-data"}}),
                origin,
            ));
            return;
        }
    };

    let mut body = Vec::new();
    if let Err(err) = request.as_reader().take(MAX_BODY as u64 + 1).read_to_end(&mut body) {
        log_warn(&format!("ASR body read failed: {err}"));
        let _ = request.respond(json_response(
            400,
            serde_json::json!({"error": {"code": "bad_request", "message": format!("cannot read body: {err}")}}),
            origin,
        ));
        return;
    }
    if body.len() > MAX_BODY {
        let _ = request.respond(json_response(
            413,
            serde_json::json!({"error": {"code": "payload_too_large", "message": "body exceeds 200 MB"}}),
            origin,
        ));
        return;
    }

    let parts = parse_multipart(&body, &boundary);
    let mut audio: Option<Vec<u8>> = None;
    let mut filename = String::new();
    let mut requested = String::new();
    let mut language = String::new();
    let mut response_format = "json".to_string();
    for part in parts {
        match part.name.as_str() {
            "file" => {
                audio = Some(part.data);
                filename = part.filename;
            }
            "model" => requested = String::from_utf8_lossy(&part.data).trim().to_string(),
            "language" => language = String::from_utf8_lossy(&part.data).trim().to_string(),
            "response_format" => {
                response_format = String::from_utf8_lossy(&part.data).trim().to_string()
            }
            _ => {}
        }
    }

    let audio = match audio {
        Some(audio) if !audio.is_empty() => audio,
        _ => {
            let _ = request.respond(json_response(
                400,
                serde_json::json!({"error": {"code": "bad_request", "message": "missing 'file' part"}}),
                origin,
            ));
            return;
        }
    };

    log_info(&format!(
        "ASR request: file={filename:?} bytes={} model={requested:?} format={response_format}",
        audio.len()
    ));

    let samples = match decode_audio(&audio, &filename) {
        Ok(samples) => samples,
        Err(err) => {
            let _ = request.respond(json_response(
                400,
                serde_json::json!({"error": {"code": "invalid_audio", "message": err}}),
                origin,
            ));
            return;
        }
    };
    let seconds = samples.len() as f32 / SAMPLE_RATE as f32;

    // User dictation always wins: wait for it (max 3 minutes), then take the
    // engine for this request only.
    if let Err(err) = engine.wait_for_dictation() {
        let _ = request.respond(json_response(
            503,
            serde_json::json!({"error": {"code": "server_busy", "message": err}}),
            origin,
        ));
        return;
    }

    let threads = settings
        .lock()
        .map(|s| s.threads.clamp(1, 4))
        .unwrap_or(2);

    if stt::silence::is_silent(&samples) {
        log_info("ASR request: silence, returning empty transcript");
        let _ = request.respond(transcription_response(
            &response_format,
            "",
            seconds,
            &language,
            origin,
        ));
        return;
    }

    let started = std::time::Instant::now();
    let text = match stt::transcribe_long(&engine, &samples, threads, stt::SAMPLE_RATE as usize * 18) {
        Ok(text) => text,
        Err(err) => {
            log_error(&format!("ASR transcription failed: {err}"));
            let _ = request.respond(json_response(
                500,
                serde_json::json!({"error": {"code": "engine_error", "message": err}}),
                origin,
            ));
            return;
        }
    };
    let elapsed = started.elapsed().as_millis();
    log_info(&format!(
        "ASR request done in {elapsed} ms: {} chars",
        text.chars().count()
    ));

    if !text.trim().is_empty() {
        crate::history::append(&crate::history::Entry {
            ts: crate::win::now_secs(),
            text: text.clone(),
            seconds,
            source: "http".to_string(),
        });
    }

    let _ = request.respond(transcription_response(
        &response_format,
        &text,
        seconds,
        &language,
        origin,
    ));
}

fn transcription_response(
    format: &str,
    text: &str,
    seconds: f32,
    language: &str,
    origin: Option<&str>,
) -> Response<std::io::Cursor<Vec<u8>>> {
    match format {
        "text" => {
            let mut response = Response::from_string(text.to_string());
            response.add_header(
                Header::from_bytes("Content-Type", "text/plain; charset=utf-8").unwrap(),
            );
            response.add_header(Header::from_bytes("Connection", "close").unwrap());
            for header in cors_headers(origin) {
                response.add_header(header);
            }
            response
        }
        "verbose_json" => json_response(
            200,
            serde_json::json!({
                "task": "transcribe",
                "language": if language.is_empty() { "ru" } else { language },
                "duration": seconds,
                "text": text,
                "segments": [{"id": 0, "start": 0.0, "end": seconds, "text": text}],
            }),
            origin,
        ),
        _ => json_response(200, serde_json::json!({"text": text}), origin),
    }
}

fn multipart_boundary(content_type: &str) -> Option<String> {
    if !content_type.to_ascii_lowercase().contains("multipart/form-data") {
        return None;
    }
    content_type
        .split(';')
        .find_map(|piece| {
            let piece = piece.trim();
            piece
                .strip_prefix("boundary=")
                .map(|b| b.trim_matches('"').to_string())
        })
        .filter(|b| !b.is_empty())
}

struct Part {
    name: String,
    filename: String,
    data: Vec<u8>,
}

fn parse_multipart(body: &[u8], boundary: &str) -> Vec<Part> {
    let delimiter = format!("--{boundary}");
    let mut parts = Vec::new();
    let mut cursor = 0usize;
    while let Some(start) = find(&body[cursor..], delimiter.as_bytes()) {
        let after = cursor + start + delimiter.len();
        if body.get(after..after + 2) == Some(b"--") {
            break;
        }
        // Skip CRLF after the boundary.
        let mut pos = after;
        if body.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        }
        let header_end = match find(&body[pos..], b"\r\n\r\n") {
            Some(offset) => pos + offset,
            None => break,
        };
        let headers = String::from_utf8_lossy(&body[pos..header_end]).to_string();
        let data_start = header_end + 4;
        let next = match find(&body[data_start..], delimiter.as_bytes()) {
            Some(offset) => data_start + offset,
            None => break,
        };
        let mut data_end = next;
        if data_end >= 2 && body.get(data_end - 2..data_end) == Some(b"\r\n") {
            data_end -= 2;
        }
        parts.push(Part {
            name: part_attr(&headers, "name").unwrap_or_default(),
            filename: part_attr(&headers, "filename").unwrap_or_default(),
            data: body[data_start..data_end].to_vec(),
        });
        cursor = next;
    }
    parts
}

fn part_attr(headers: &str, key: &str) -> Option<String> {
    let lower = headers.to_ascii_lowercase();
    let index = lower.find(&format!("{key}="))?;
    let rest = &headers[index + key.len() + 1..];
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn decode_audio(bytes: &[u8], filename: &str) -> Result<Vec<f32>, String> {
    let looks_wav = bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE";
    if !looks_wav {
        // Raw little-endian 16-bit PCM is accepted for simple integrations.
        if bytes.len() % 2 == 0 && (filename.is_empty() || filename.ends_with(".pcm")) {
            let mut samples = Vec::with_capacity(bytes.len() / 2);
            for chunk in bytes.chunks_exact(2) {
                samples.push(i16::from_le_bytes([chunk[0], chunk[1]]) as f32 / 32768.0);
            }
            let mut out = crate::audio::resample_linear(&samples, 16_000, SAMPLE_RATE);
            crate::audio::normalise(&mut out);
            return Ok(out);
        }
        return Err("поддерживается WAV или raw PCM 16 кГц".to_string());
    }

    let reader = hound::WavReader::new(std::io::Cursor::new(bytes))
        .map_err(|e| format!("cannot parse WAV: {e}"))?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
    let rate = spec.sample_rate;

    let mut mono: Vec<f32> = Vec::new();
    match spec.sample_format {
        hound::SampleFormat::Int if spec.bits_per_sample <= 16 => {
            for sample in reader.into_samples::<i16>() {
                mono.push(sample.map_err(|e| format!("WAV decode: {e}"))? as f32 / 32768.0);
            }
        }
        hound::SampleFormat::Int => {
            let divisor = (1i64 << (spec.bits_per_sample - 1)) as f32;
            for sample in reader.into_samples::<i32>() {
                mono.push(sample.map_err(|e| format!("WAV decode: {e}"))? as f32 / divisor);
            }
        }
        hound::SampleFormat::Float => {
            for sample in reader.into_samples::<f32>() {
                mono.push(sample.map_err(|e| format!("WAV decode: {e}"))?);
            }
        }
    }

    let mono: Vec<f32> = if channels > 1 {
        mono.chunks(channels)
            .map(|frame| frame.iter().sum::<f32>() / channels as f32)
            .collect()
    } else {
        mono
    };

    let mut out = crate::audio::resample_linear(&mono, rate, SAMPLE_RATE);
    crate::audio::normalise(&mut out);
    Ok(out)
}
