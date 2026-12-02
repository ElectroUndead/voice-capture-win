//! Microphone capture with cpal, resampled to 16 kHz mono f32.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::stt::SAMPLE_RATE;

#[derive(Clone, Debug)]
pub struct InputDevice {
    pub name: String,
}

pub fn list_inputs() -> Vec<InputDevice> {
    let host = cpal::default_host();
    let mut out = Vec::new();
    if let Ok(devices) = host.input_devices() {
        for device in devices {
            if let Ok(name) = device.name() {
                out.push(InputDevice {
                    name,
                });
            }
        }
    }
    out
}

pub fn resample_linear(samples: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || samples.is_empty() {
        return samples.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let out_len = ((samples.len() as f64) / ratio).ceil() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let a = samples.get(idx).copied().unwrap_or(0.0);
        let b = samples.get(idx + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * frac);
    }
    out
}

/// Peak-normalises quiet recordings before running the recogniser (GigaAM
/// expects roughly full-scale speech input).
pub fn normalise(samples: &mut [f32]) {
    let peak = samples.iter().fold(0.0f32, |acc, s| acc.max(s.abs()));
    if peak > 0.02 && peak < 0.9 {
        let gain = 0.9 / peak;
        for sample in samples.iter_mut() {
            *sample = (*sample * gain).clamp(-1.0, 1.0);
        }
    }
}

/// Live microphone capture. The buffer is mono at the device rate; callers get
/// 16 kHz through `snapshot`.
pub struct Recorder {
    stop: Arc<AtomicBool>,
    mono: Arc<Mutex<Vec<f32>>>,
    rate: u32,
    thread: Option<JoinHandle<()>>,
    pub device_name: String,
}

impl Recorder {
    pub fn start(preferred: Option<&str>) -> Result<Self, String> {
        // Test hook: `VC_FAKE_MIC=<wav>` replaces the microphone with a file
        // played back in real time, so the whole dictation pipeline can be
        // exercised end to end without speaking.
        if let Ok(path) = std::env::var("VC_FAKE_MIC") {
            if !path.trim().is_empty() {
                return Self::start_file(Path::new(path.trim()));
            }
        }
        let host = cpal::default_host();
        let device = match preferred {
            Some(name) if !name.is_empty() => host
                .input_devices()
                .map_err(|e| format!("cannot enumerate microphones: {e}"))?
                .find(|d| d.name().map(|n| n == name).unwrap_or(false))
                .or_else(|| host.default_input_device()),
            _ => host.default_input_device(),
        }
        .ok_or_else(|| "нет доступного микрофона".to_string())?;

        let device_name = device.name().unwrap_or_else(|_| "Микрофон".to_string());
        let config = device
            .default_input_config()
            .map_err(|e| format!("микрофон недоступен: {e}"))?;
        let rate = config.sample_rate().0;
        let channels = config.channels() as usize;
        let sample_format = config.sample_format();
        let stream_config: cpal::StreamConfig = config.into();

        let stop = Arc::new(AtomicBool::new(false));
        let mono: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::with_capacity(rate as usize * 30)));
        let stop_thread = Arc::clone(&stop);
        let mono_thread = Arc::clone(&mono);

        let thread = std::thread::Builder::new()
            .name("audio-capture".into())
            .spawn(move || {
                // Interleaved frames in, mono out, averaged over the channels.
                let push = {
                    let mono = Arc::clone(&mono_thread);
                    move |frame: &[f32]| {
                        if let Ok(mut buffer) = mono.lock() {
                            if channels <= 1 {
                                buffer.extend_from_slice(frame);
                            } else {
                                buffer.extend(
                                    frame
                                        .chunks(channels)
                                        .map(|chunk| chunk.iter().sum::<f32>() / channels as f32),
                                );
                            }
                        }
                    }
                };
                let err_fn = |err| crate::util::log_warn(&format!("audio stream error: {err}"));
                let stream = match sample_format {
                    cpal::SampleFormat::F32 => {
                        let push = push.clone();
                        device.build_input_stream(
                            &stream_config,
                            move |data: &[f32], _| push(data),
                            err_fn,
                            None,
                        )
                    }
                    cpal::SampleFormat::I16 => {
                        let push = push.clone();
                        device.build_input_stream(
                            &stream_config,
                            move |data: &[i16], _| {
                                let frame: Vec<f32> =
                                    data.iter().map(|s| *s as f32 / 32768.0).collect();
                                push(&frame);
                            },
                            err_fn,
                            None,
                        )
                    }
                    cpal::SampleFormat::U16 => {
                        let push = push.clone();
                        device.build_input_stream(
                            &stream_config,
                            move |data: &[u16], _| {
                                let frame: Vec<f32> = data
                                    .iter()
                                    .map(|s| (*s as f32 - 32768.0) / 32768.0)
                                    .collect();
                                push(&frame);
                            },
                            err_fn,
                            None,
                        )
                    }
                    other => {
                        crate::util::log_error(&format!("unsupported sample format {other:?}"));
                        return;
                    }
                };
                let stream = match stream {
                    Ok(s) => s,
                    Err(err) => {
                        crate::util::log_error(&format!("cannot open microphone: {err}"));
                        return;
                    }
                };
                if let Err(err) = stream.play() {
                    crate::util::log_error(&format!("cannot start microphone: {err}"));
                    return;
                }
                while !stop_thread.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                drop(stream);
            })
            .map_err(|e| format!("cannot spawn audio thread: {e}"))?;

        Ok(Self {
            stop,
            mono,
            rate,
            thread: Some(thread),
            device_name,
        })
    }

    fn start_file(path: &Path) -> Result<Self, String> {
        let mut reader = hound::WavReader::open(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let spec = reader.spec();
        let channels = spec.channels.max(1) as usize;
        let raw: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Float => reader
                .samples::<f32>()
                .filter_map(|s| s.ok())
                .collect(),
            hound::SampleFormat::Int => {
                let scale = match spec.bits_per_sample {
                    8 => 1.0 / 128.0,
                    16 => 1.0 / 32768.0,
                    24 => 1.0 / 8_388_608.0,
                    _ => 1.0 / 2_147_483_648.0,
                };
                reader
                    .samples::<i32>()
                    .filter_map(|s| s.ok())
                    .map(|s| s as f32 * scale)
                    .collect()
            }
        };
        let mono: Vec<f32> = if channels <= 1 {
            raw
        } else {
            raw.chunks(channels)
                .map(|chunk| chunk.iter().sum::<f32>() / channels as f32)
                .collect()
        };
        let samples = resample_linear(&mono, spec.sample_rate, SAMPLE_RATE);
        let stop = Arc::new(AtomicBool::new(false));
        let mono: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::with_capacity(samples.len())));
        let stop_thread = Arc::clone(&stop);
        let mono_thread = Arc::clone(&mono);
        let thread = std::thread::Builder::new()
            .name("audio-file".into())
            .spawn(move || {
                let step = (SAMPLE_RATE as usize / 50).max(1);
                for chunk in samples.chunks(step) {
                    if stop_thread.load(Ordering::SeqCst) {
                        return;
                    }
                    if let Ok(mut buffer) = mono_thread.lock() {
                        buffer.extend_from_slice(chunk);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                // Keep the "microphone" open after the file ends so the caller
                // sees a natural pause instead of an error.
                while !stop_thread.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(20));
                }
            })
            .map_err(|e| format!("cannot spawn audio thread: {e}"))?;
        Ok(Self {
            stop,
            mono,
            rate: SAMPLE_RATE,
            thread: Some(thread),
            device_name: "Test file".to_string(),
        })
    }

    /// Captured audio resampled to 16 kHz mono.
    pub fn snapshot(&self) -> Vec<f32> {
        let mono = match self.mono.lock() {
            Ok(buffer) => buffer.clone(),
            Err(_) => return Vec::new(),
        };
        resample_linear(&mono, self.rate, SAMPLE_RATE)
    }

    pub fn stop(mut self) -> Vec<f32> {
        let samples = self.snapshot();
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        samples
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}
