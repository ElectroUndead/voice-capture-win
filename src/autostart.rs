//! Windows Run-key autostart helper (`HKCU\...\Run\VoiceCapture`).

use std::ffi::c_void;
use std::path::Path;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::core::PCWSTR;

use crate::util::{log_info, log_warn};
use crate::win::to_wide;

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const VALUE_NAME: &str = "VoiceCapture";

struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

/// Formats the executable path as a quoted command string for the Windows Run key.
pub fn format_command(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

/// Returns `true` when `existing` already matches the quoted command for `exe`.
pub fn is_same_command(existing: &str, exe: &Path) -> bool {
    existing.trim().eq_ignore_ascii_case(&format_command(exe))
}

/// Returns whether the `VoiceCapture` Run-key entry currently exists and is non-empty.
#[allow(dead_code)]
pub fn is_enabled() -> bool {
    matches!(read_value(RUN_KEY, VALUE_NAME), Ok(Some(value)) if !value.trim().is_empty())
}

/// Enables or disables Windows autostart for the current executable.
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let exe = if enabled {
        Some(std::env::current_exe().map_err(|e| format!("cannot locate current exe: {e}"))?)
    } else {
        None
    };
    set_enabled_at(RUN_KEY, VALUE_NAME, exe.as_deref())
}

/// Ensures the registry Run-key state matches `enabled` on startup.
pub fn sync(enabled: bool) {
    let exe = if enabled {
        match std::env::current_exe() {
            Ok(exe) => Some(exe),
            Err(err) => {
                log_warn(&format!("cannot locate current exe for autostart sync: {err}"));
                return;
            }
        }
    } else {
        None
    };
    if let Err(err) = sync_at(RUN_KEY, VALUE_NAME, enabled, exe.as_deref()) {
        log_warn(&format!("autostart sync failed: {err}"));
    }
}

fn set_enabled_at(subkey: &str, name: &str, exe: Option<&Path>) -> Result<(), String> {
    match exe {
        Some(path) => {
            let cmd = format_command(path);
            write_value(subkey, name, &cmd)?;
            log_info(&format!("autostart enabled: {cmd}"));
        }
        None => {
            delete_value(subkey, name)?;
            log_info("autostart disabled");
        }
    }
    Ok(())
}

fn sync_at(subkey: &str, name: &str, enabled: bool, exe: Option<&Path>) -> Result<(), String> {
    let existing = read_value(subkey, name)?;
    if enabled {
        let Some(path) = exe else {
            return Err("missing executable path".to_string());
        };
        if let Some(current) = existing.as_deref() {
            if is_same_command(current, path) {
                return Ok(());
            }
        }
        set_enabled_at(subkey, name, Some(path))
    } else if existing.is_some() {
        set_enabled_at(subkey, name, None)
    } else {
        Ok(())
    }
}

fn read_value(subkey: &str, name: &str) -> Result<Option<String>, String> {
    let subkey_w = to_wide(subkey);
    let name_w = to_wide(name);
    let mut bytes: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            PCWSTR(name_w.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut bytes),
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        return Err(format!("RegGetValueW size query failed: {}", status.0));
    }

    let mut buf = vec![0u16; (bytes as usize / 2).max(1)];
    let mut actual_bytes = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            PCWSTR(name_w.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut actual_bytes),
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        return Err(format!("RegGetValueW read failed: {}", status.0));
    }

    let len = (actual_bytes as usize / 2).min(buf.len());
    let end = buf[..len].iter().position(|&c| c == 0).unwrap_or(len);
    Ok(Some(String::from_utf16_lossy(&buf[..end])))
}

fn write_value(subkey: &str, name: &str, value: &str) -> Result<(), String> {
    let subkey_w = to_wide(subkey);
    let name_w = to_wide(name);
    let mut raw_key = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut raw_key,
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(format!("RegCreateKeyExW failed: {}", status.0));
    }
    let key = RegKey(raw_key);

    let wide = to_wide(value);
    let bytes = unsafe {
        std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * std::mem::size_of::<u16>())
    };
    let status = unsafe { RegSetValueExW(key.0, PCWSTR(name_w.as_ptr()), 0, REG_SZ, Some(bytes)) };
    if status != ERROR_SUCCESS {
        return Err(format!("RegSetValueExW failed: {}", status.0));
    }
    Ok(())
}

fn delete_value(subkey: &str, name: &str) -> Result<(), String> {
    let subkey_w = to_wide(subkey);
    let name_w = to_wide(name);
    let mut raw_key = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut raw_key,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if status != ERROR_SUCCESS {
        return Err(format!("RegOpenKeyExW failed: {}", status.0));
    }
    let key = RegKey(raw_key);

    let status = unsafe { RegDeleteValueW(key.0, PCWSTR(name_w.as_ptr())) };
    if status == ERROR_FILE_NOT_FOUND || status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("RegDeleteValueW failed: {}", status.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use windows::Win32::System::Registry::RegDeleteKeyW;

    struct TestSubkey(String);

    impl TestSubkey {
        fn new(label: &str) -> Self {
            Self(format!(
                r"Software\VoiceCaptureTest\{}_{}_{}",
                label,
                std::process::id(),
                crate::win::now_secs()
            ))
        }
    }

    impl Drop for TestSubkey {
        fn drop(&mut self) {
            let subkey_w = to_wide(&self.0);
            unsafe {
                let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(subkey_w.as_ptr()));
            }
            let parent_w = to_wide(r"Software\VoiceCaptureTest");
            unsafe {
                let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(parent_w.as_ptr()));
            }
        }
    }

    #[test]
    fn format_command_quotes_path_with_spaces() {
        let exe = PathBuf::from(r"C:\Program Files\VoiceCapture\voice-capture-win.exe");
        assert_eq!(
            format_command(&exe),
            r#""C:\Program Files\VoiceCapture\voice-capture-win.exe""#
        );
    }

    #[test]
    fn is_same_command_compares_case_insensitively_and_requires_quotes() {
        let exe = PathBuf::from(r"C:\Tools\VoiceCapture.exe");
        assert!(is_same_command(r#""c:\tools\voicecapture.exe""#, &exe));
        assert!(is_same_command(r#"  "C:\Tools\VoiceCapture.exe"  "#, &exe));
        assert!(!is_same_command(r"C:\Tools\VoiceCapture.exe", &exe));
        assert!(!is_same_command(r#""C:\Other\VoiceCapture.exe""#, &exe));
    }

    #[test]
    fn registry_enable_disable_and_sync_round_trip() {
        let key = TestSubkey::new("roundtrip");
        let exe1 = PathBuf::from(r"C:\Apps\VoiceCapture\voice-capture-win.exe");
        let exe2 = PathBuf::from(r"D:\Portable\voice-capture-win.exe");

        assert_eq!(read_value(&key.0, VALUE_NAME).unwrap(), None);
        // Disabling when absent is a clean no-op.
        set_enabled_at(&key.0, VALUE_NAME, None).unwrap();
        sync_at(&key.0, VALUE_NAME, false, None).unwrap();

        // Enable writes quoted exe path.
        set_enabled_at(&key.0, VALUE_NAME, Some(&exe1)).unwrap();
        assert_eq!(
            read_value(&key.0, VALUE_NAME).unwrap().as_deref(),
            Some(r#""C:\Apps\VoiceCapture\voice-capture-win.exe""#)
        );

        // Sync with matching exe preserves it; sync with relocated exe updates it.
        sync_at(&key.0, VALUE_NAME, true, Some(&exe1)).unwrap();
        assert_eq!(
            read_value(&key.0, VALUE_NAME).unwrap().as_deref(),
            Some(r#""C:\Apps\VoiceCapture\voice-capture-win.exe""#)
        );
        sync_at(&key.0, VALUE_NAME, true, Some(&exe2)).unwrap();
        assert_eq!(
            read_value(&key.0, VALUE_NAME).unwrap().as_deref(),
            Some(r#""D:\Portable\voice-capture-win.exe""#)
        );

        // Sync with enabled=false removes the value.
        sync_at(&key.0, VALUE_NAME, false, None).unwrap();
        assert_eq!(read_value(&key.0, VALUE_NAME).unwrap(), None);

        // Sync with enabled=true when absent re-creates it.
        sync_at(&key.0, VALUE_NAME, true, Some(&exe1)).unwrap();
        assert_eq!(
            read_value(&key.0, VALUE_NAME).unwrap().as_deref(),
            Some(r#""C:\Apps\VoiceCapture\voice-capture-win.exe""#)
        );

        // Explicit disable removes it cleanly.
        set_enabled_at(&key.0, VALUE_NAME, None).unwrap();
        assert_eq!(read_value(&key.0, VALUE_NAME).unwrap(), None);
    }
}
