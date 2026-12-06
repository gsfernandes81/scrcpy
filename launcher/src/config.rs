use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Name used for the Start menu folder and the window titles
    pub phone_name: String,
    /// Part of the adb serial of the preferred phone (if several are connected)
    pub device_id: String,
    /// Density of the virtual display (160 = 100% Windows scaling)
    pub dpi: u32,
    /// Extra scrcpy arguments for app windows
    pub app_args: String,
    /// Lock the phone again after it was unlocked to open an app
    pub relock_after_unlock: bool,
    /// Open apps without unlocking a locked phone (only their window is woken
    /// up, the phone stays locked)
    pub open_locked_without_unlocking: bool,
    /// Require Windows Hello to open an app while the phone is locked
    pub hello_for_locked_apps: bool,
    /// Computer microphone injected into the phone during calls
    pub mic_source: String,
    /// Extra scrcpy arguments for call audio
    pub call_args: String,
    /// Turn the phone Bluetooth off during calls (so that the call is not
    /// routed to a headset connected to the phone), restored afterwards
    pub bluetooth_off_during_calls: bool,
    /// Require Windows Hello before using the saved phone PIN
    pub hello_for_saved_pin: bool,
    /// Version of the Start menu shortcuts (recreated when it changes)
    pub shortcuts_version: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            phone_name: "Phone".into(),
            device_id: String::new(),
            dpi: default_dpi(),
            app_args: "--no-audio".into(),
            relock_after_unlock: true,
            open_locked_without_unlocking: true,
            hello_for_locked_apps: true,
            mic_source: String::new(),
            call_args: "--no-video --audio-source=playback".into(),
            bluetooth_off_during_calls: true,
            hello_for_saved_pin: true,
            shortcuts_version: 0,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        std::fs::read_to_string(config_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = config_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self).unwrap())
    }
}

fn env_dir(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| ".".into());
        home.join(fallback)
    })
}

/// Settings (roaming)
pub fn config_path() -> PathBuf {
    env_dir("APPDATA", ".config")
        .join("scrcpy-launcher")
        .join("config.json")
}

/// Cache (app list and icons) and logs
pub fn data_dir() -> PathBuf {
    env_dir("LOCALAPPDATA", ".local/share").join("scrcpy-launcher")
}

/// Where "Install to this PC" copies the scrcpy folder
pub fn install_dir() -> PathBuf {
    env_dir("LOCALAPPDATA", ".local/share")
        .join("Programs")
        .join("scrcpy-tapline")
}

/// Android draws 1 dp = 1 px at 160 dpi: scale it like Windows scales the UI
pub fn default_dpi() -> u32 {
    160 * windows_scale_percent() / 100
}

#[cfg(windows)]
fn windows_scale_percent() -> u32 {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let key: Vec<u16> = "Control Panel\\Desktop\\WindowMetrics\0".encode_utf16().collect();
    let value: Vec<u16> = "AppliedDPI\0".encode_utf16().collect();
    let mut dpi: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let ret = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut dpi as *mut u32 as *mut _,
            &mut size,
        )
    };
    if ret == 0 && dpi >= 96 {
        dpi * 100 / 96
    } else {
        100
    }
}

#[cfg(not(windows))]
fn windows_scale_percent() -> u32 {
    100
}
