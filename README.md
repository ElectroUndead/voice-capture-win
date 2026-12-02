# VoiceCapture (Windows)

Hold-to-talk dictation for Windows, written in Rust. A native port of
[voice-capture-mac](https://github.com/ElectroUndead/voice-capture-mac): press the
hotkey, speak, release — the recognised text lands in the clipboard and is pasted into
the focused window. Recognition runs locally on
[GigaAM v4](https://huggingface.co/Dmitriy-yiu/sherpa-onnx-nemo-transducer-punct-giga-am-v4-ru-en-2026-11-28)
through sherpa-onnx; no audio leaves the machine unless you configure the optional cloud
fallback.

The same binary also serves an OpenAI-compatible speech-to-text endpoint on
`http://127.0.0.1:8791/v1`, sharing the already loaded model with dictation.

## Features

- **Global hotkey** (default `Ctrl+Alt+Space`), configurable in settings. The trigger key
  and its modifiers are swallowed by a low-level keyboard hook, so nothing leaks into the
  target application.
- **Stuck-modifier protection**: before pasting, the app waits until the physical
  modifiers you were holding are actually released, then sends `Ctrl+V`.
- **Overlay** that never takes focus (`WS_EX_NOACTIVATE` + click-through): status dot,
  live text preview while you speak, level meter, and the final text after recognition.
  The card grows with the preview up to 344 logical px and then keeps the newest lines
  with a leading `…`; after recognition it shrinks back to the compact two-line card.
  `Esc` cancels a recording.
- **Silence gate**: recordings shorter than 1600 samples (100 ms), quieter than
  RMS 0.0002 / peak 0.0015, or shorter than 250 ms are rejected instead of sending junk
  into your document.
- **Tray menu**: current state and hotkey, microphone picker, recognition history
  (insert/copy the last or any of the last five), local server toggle, model download with
  progress, models folder, log, settings, restart, quit.
- **History** of the last 200 recognitions in `%APPDATA%\VoiceCapture\history.jsonl`.
- **Long dictation**: audio is split at the quietest point near the 18 s mark and the
  pieces are transcribed in sequence.

## Icons and design

One icon set is generated from the artwork of the macOS app (`Resources/AppIcon.svg`) by
`scripts/make_icons.py` (Pillow):

| File | Used for |
| --- | --- |
| `assets/icon.ico` | the exe itself (embedded by `winresource` in `build.rs`), taskbar, Alt+Tab, window title bars |
| `assets/tray-idle.ico` | tray icon when idle |
| `assets/tray-recording.ico` | tray icon while recording |
| `assets/icon-256.png` | preview |

Regenerate with `python scripts/make_icons.py`; the build embeds `assets/icon.ico`
automatically, so the file manager, taskbar, Alt+Tab and every dialog show the same badge.
The dark tile is kept at every size — a bare white microphone vanishes on a light taskbar —
so the 16 px title bar and tray icons read on both light and dark shells.

The executable also embeds an application manifest (`build.rs`): Common Controls v6, so any
stock control or message box is themed instead of looking like Windows 95, plus per-monitor
v2 DPI awareness and Win10/11 OS identity.

The settings window is painted by the app itself rather than built from stock controls:
`src/settings_ui.rs` draws rounded cards, pill switches, flat buttons, its own rounded
drop-down and a live status line, and picks a light or dark palette from
`AppsUseLightTheme`, following theme changes while open. DWM rounds the frame and paints a
dark title bar in dark mode. The overlay is a 600 px card in the same visual language: it
starts at 112 px with a status dot, a level meter and two lines of live text, grows line by
line while you dictate up to 344 px, and shows the tail of longer text behind a leading `…`
so the words you are saying now stay visible. Once recognition starts it returns to the
compact size.

Every curved shape — cards, fields, buttons, pill switches and their knobs, the status dot,
the level meter and the drop-down palette — is drawn through GDI+ with
`smoothing mode AntiAlias` and `pixel offset HighQuality` (`src/gdiplus.rs`), because plain
GDI `RoundRect`/`Ellipse` leaves a 1-bit staircase on the edges. Text stays on GDI so
ClearType keeps working.

## Requirements

- Windows 10/11 x64.
- Rust 1.85+ with the MSVC toolchain (`rustup default stable-msvc`) and Visual Studio
  Build Tools with the C++ workload (the sherpa-onnx C shim is compiled by `cc`).
- No LLVM/libclang, no Python, no CMake — sherpa-onnx ships prebuilt and is vendored as
  a DLL plus headers.

## Build

```powershell
.\scripts\fetch-sherpa.ps1       # once: downloads sherpa-onnx v2.0.3 into .\vendor
cargo build --release
.\target\release\voice-capture-win.exe
```

`build.rs` compiles `native/sherpa_shim.c` and copies `sherpa-onnx-c-api.dll`,
`onnxruntime.dll` and `onnxruntime_providers_shared.dll` next to the executable. If the
DLLs are missing the app exits with `0xC0000135` (STATUS_DLL_NOT_FOUND).

On first run, open the tray menu → **Скачать модель** (about 260 MB) or run
`voice-capture-win.exe --download-model`. Weights are stored in
`%LOCALAPPDATA%\VoiceCapture\Models\` and are never part of this repository.

## Command line

```
voice-capture-win.exe                     # tray app
voice-capture-win.exe --settings          # tray app with the settings window open
voice-capture-win.exe --serve [port] [model_dir]
voice-capture-win.exe --transcribe <file.wav> [model_dir]
voice-capture-win.exe --download-model
voice-capture-win.exe --version
```

`--serve` runs only the HTTP server (useful for scripts and tests),
`--transcribe` prints `{"text":…,"seconds":…,"elapsed_ms":…}` for a WAV file.

## Settings

`%APPDATA%\VoiceCapture\settings.json`:

| field | meaning |
| --- | --- |
| `hotkey` | `{ctrl, alt, shift, win, vk}` — virtual-key code plus modifiers |
| `microphone` | input device name, `null` = system default |
| `server_enabled`, `server_port` | local OpenAI-compatible server |
| `model` | `"v4"` (default) or `"v3"` |
| `language` | hint passed to the server (`auto` by default) |
| `auto_paste`, `copy_to_clipboard` | what to do with the result |
| `threads` | inference threads, 1–4 |
| `cloud` | optional `{provider, api_key, model}` fallback (Groq/OpenAI) |

Log: `%LOCALAPPDATA%\VoiceCapture\voicecapture.log` (rotated to `.log.1`).

## Local ASR server

Bound strictly to IPv4 loopback; requests with a foreign `Host`/`Origin` header get 403.
The single loaded recogniser is shared with dictation, and a dictation in progress blocks
server work for up to three minutes before answering `503 server_busy`.

```bash
curl http://127.0.0.1:8791/health
curl http://127.0.0.1:8791/v1/models

curl -F file=@speech.wav -F model=gigaam-v4 -F response_format=json \
     http://127.0.0.1:8791/v1/audio/transcriptions
```

`response_format` accepts `json`, `text` and `verbose_json`. Uploads can be WAV (PCM
8/16/24/32-bit or float, any channel count and sample rate — it is downmixed and resampled
to 16 kHz) or raw 16 kHz `s16le` PCM (`file` part without filename). Bodies over 200 MB are
rejected with 413, more than 8 concurrent requests with 503.

## Models

| id | source | notes |
| --- | --- | --- |
| `sherpa-onnx-nemo-transducer-punct-giga-am-v4-ru-en-2026-11-28` | `Dmitriy-yiu/…` rev `c31066d…` | default, Russian + English, punctuation |
| `sherpa-onnx-nemo-transducer-punct-giga-am-v3-russian-2025-12-16` | `csukuangfj/…` rev `a6039be7…` | optional, Russian only |

Downloads are pinned to a revision and verified by exact size (v4) or `Content-Length`
(v3), so a truncated file is retried instead of being loaded. Both use
`encoder.int8.onnx`, `decoder.onnx`, `joiner.onnx`, `tokens.txt` with
`model_type = "nemo_transducer"` and greedy search.

## Test hooks

Both are environment variables, off by default:

- `VC_FAKE_MIC=<path to wav>` — replaces the microphone with a WAV file played back at
  real-time speed, so end-to-end dictation runs deterministically on a machine without a
  mic.
- `VC_ALLOW_INJECTED=1` — lets the keyboard hook accept injected events (otherwise
  synthetic `Ctrl+V`/hotkey presses are ignored, which is what keeps the app from
  triggering itself). Needed together with `VC_FAKE_MIC` for automated tests.

## Layout

```
native/sherpa_shim.c    thin C wrapper over the sherpa-onnx C API (no bindgen)
scripts/fetch-sherpa.ps1 prebuilt sherpa-onnx downloader
src/main.rs             entry point, CLI, Win32 message loop
src/app.rs              state machine: dictation, menu, model/server lifecycle
src/audio.rs            cpal capture, resampling, normalisation
src/hotkey.rs           WH_KEYBOARD_LL hook, hotkey state machine, Escape
src/overlay.rs          layered no-activate overlay window
src/tray.rs             tray icon and notifications
src/server.rs           OpenAI-compatible HTTP server
src/settings.rs         persisted settings
src/settings_ui.rs      settings window
src/stt.rs              sherpa-onnx recogniser, silence gate, text cleanup, downloads
src/win.rs              clipboard, SendInput, modifier release
src/util.rs             paths and logging
```

## Licence

MIT — see `LICENSE`.
