//! Persisted user settings (`%APPDATA%\VoiceCapture\settings.json`).

use serde::{Deserialize, Serialize};

use crate::util::{log_warn, settings_path};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub hotkey: Hotkey,
    /// Stable device id (name) of the preferred input; `None` = system default.
    #[serde(default)]
    pub microphone: Option<String>,
    /// Run the local OpenAI-compatible ASR server.
    #[serde(default = "default_true")]
    pub server_enabled: bool,
    #[serde(default = "default_port")]
    pub server_port: u16,
    /// "v4" or "v3".
    #[serde(default = "default_model")]
    pub model: String,
    /// Optional language hint for the HTTP API (dictation always auto-detects).
    #[serde(default = "default_language")]
    pub language: String,
    /// Paste the transcript into the focused window after recording.
    #[serde(default = "default_true")]
    pub auto_paste: bool,
    /// Keep the transcript in the clipboard (always true; reserved for a "paste only" mode).
    #[serde(default = "default_true")]
    pub copy_to_clipboard: bool,
    /// Launch automatically when signing in to Windows.
    #[serde(default = "default_true")]
    pub autostart: bool,
    /// Recognition threads handed to sherpa-onnx.
    #[serde(default = "default_threads")]
    pub threads: usize,
    #[serde(default)]
    pub cloud: CloudSettings,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// Windows virtual-key code of the trigger key.
    pub vk: u32,
}

impl Default for Hotkey {
    fn default() -> Self {
        Self {
            ctrl: true,
            alt: true,
            shift: false,
            win: false,
            vk: 0x20, // Space
        }
    }
}

impl Hotkey {
    pub fn describe(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.win {
            parts.push("Win");
        }
        let key = key_name(self.vk);
        if parts.is_empty() {
            key
        } else {
            format!("{}+{}", parts.join("+"), key)
        }
    }

}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CloudSettings {
    /// "groq" | "openai" | "" (disabled).
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
}

fn default_true() -> bool {
    true
}

fn default_port() -> u16 {
    8791
}

fn default_model() -> String {
    "v4".to_string()
}

fn default_language() -> String {
    "auto".to_string()
}

fn default_threads() -> usize {
    2
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkey: Hotkey::default(),
            microphone: None,
            server_enabled: true,
            server_port: default_port(),
            model: default_model(),
            language: default_language(),
            auto_paste: true,
            copy_to_clipboard: true,
            autostart: true,
            threads: default_threads(),
            cloud: CloudSettings::default(),
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        let path = settings_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Settings>(&text) {
                Ok(settings) => settings,
                Err(err) => {
                    log_warn(&format!("settings.json is malformed ({err}); using defaults"));
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let path = settings_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match serde_json::to_string_pretty(self) {
            Ok(text) => {
                if let Err(err) = std::fs::write(&path, text) {
                    log_warn(&format!("cannot write settings: {err}"));
                }
            }
            Err(err) => log_warn(&format!("cannot serialise settings: {err}")),
        }
    }

}

/// Human readable name for a virtual-key code (labels only; not exhaustive).
pub fn key_name(vk: u32) -> String {
    let name = match vk {
        0x08 => "Backspace".to_string(),
        0x09 => "Tab".to_string(),
        0x0D => "Enter".to_string(),
        0x13 => "Pause".to_string(),
        0x14 => "CapsLock".to_string(),
        0x1B => "Esc".to_string(),
        0x20 => "Space".to_string(),
        0x21 => "PageUp".to_string(),
        0x22 => "PageDown".to_string(),
        0x23 => "End".to_string(),
        0x24 => "Home".to_string(),
        0x25 => "Left".to_string(),
        0x26 => "Up".to_string(),
        0x27 => "Right".to_string(),
        0x28 => "Down".to_string(),
        0x2C => "PrintScreen".to_string(),
        0x2D => "Insert".to_string(),
        0x2E => "Delete".to_string(),
        0x5B => "LWin".to_string(),
        0x5C => "RWin".to_string(),
        0x60..=0x69 => format!("Num{}", vk - 0x60),
        0x6A => "Num*".to_string(),
        0x6B => "Num+".to_string(),
        0x6D => "Num-".to_string(),
        0x6E => "Num.".to_string(),
        0x6F => "Num/".to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x90 => "NumLock".to_string(),
        0x91 => "ScrollLock".to_string(),
        0xA0 => "LShift".to_string(),
        0xA1 => "RShift".to_string(),
        0xA2 => "LCtrl".to_string(),
        0xA3 => "RCtrl".to_string(),
        0xA4 => "LAlt".to_string(),
        0xA5 => "RAlt".to_string(),
        0xBA => ";".to_string(),
        0xBB => "=".to_string(),
        0xBC => ",".to_string(),
        0xBD => "-".to_string(),
        0xBE => ".".to_string(),
        0xBF => "/".to_string(),
        0xC0 => "`".to_string(),
        0xDB => "[".to_string(),
        0xDC => "\\".to_string(),
        0xDD => "]".to_string(),
        0xDE => "'".to_string(),
        _ => {
            let ch = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::MapVirtualKeyW(vk, windows::Win32::UI::Input::KeyboardAndMouse::MAPVK_VSC_TO_VK_EX) };
            if (0x20..0x7F).contains(&ch) {
                char::from_u32(ch).unwrap_or('?').to_uppercase().to_string()
            } else {
                format!("0x{vk:02X}")
            }
        }
    };
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_enables_autostart() {
        assert!(Settings::default().autostart);
    }

    #[test]
    fn missing_autostart_field_defaults_to_true() {
        let parsed: Settings = serde_json::from_str(r#"{"server_port": 8791}"#).unwrap();
        assert!(parsed.autostart);
    }

    #[test]
    fn autostart_round_trips_through_json() {
        let mut settings = Settings::default();
        settings.autostart = false;
        let json = serde_json::to_string(&settings).unwrap();
        let decoded: Settings = serde_json::from_str(&json).unwrap();
        assert!(!decoded.autostart);
    }
}
