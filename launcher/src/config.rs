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
    /// Computer microphone injected into the phone during calls
    pub mic_source: String,
    /// Extra scrcpy arguments for call audio
    pub call_args: String,
    /// Turn the phone Bluetooth off during calls (so that the call is not
    /// routed to a headset connected to the phone), restored afterwards
    pub bluetooth_off_during_calls: bool,
    /// Version of the Start menu shortcuts (recreated when it changes)
    pub shortcuts_version: u32,
    /// Apps shown first in the list (packages)
    pub favourites: Vec<String>,
    /// Apps left out of the list unless "Hidden apps" is shown (packages)
    pub hidden: Vec<String>,
    /// App list order: "name" or "recent"
    pub sort: String,
    pub show_system: bool,
    pub show_hidden: bool,
    /// Stop the adb server when Glassway exits (if it started it)
    pub stop_adb_on_close: bool,
    /// Start in the tray when signing in to Windows
    pub start_with_windows: bool,
    /// Experimental: the phone shows its screen sharing indicator while app
    /// windows are open
    pub phone_indicator: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            phone_name: "Phone".into(),
            device_id: String::new(),
            dpi: default_dpi(),
            app_args: String::new(),
            mic_source: String::new(),
            call_args: "--no-video --audio-source=playback".into(),
            bluetooth_off_during_calls: true,
            shortcuts_version: 0,
            favourites: Vec::new(),
            hidden: Vec::new(),
            sort: "name".into(),
            show_system: false,
            show_hidden: false,
            stop_adb_on_close: true,
            start_with_windows: true,
            phone_indicator: false,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let mut config: Self = std::fs::read_to_string(config_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        config.app_args = strip_removed_options(&config.app_args);
        config
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = config_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self).unwrap())
    }
}

/// scrcpy options of earlier builds that no longer exist (scrcpy refuses to
/// start with them)
const REMOVED_OPTIONS: &[&str] = &["--wake-display-only"];

fn strip_removed_options(args: &str) -> String {
    let removed = |arg: &&str| {
        REMOVED_OPTIONS
            .iter()
            .any(|o| *arg == *o || arg.starts_with(&format!("{o}=")))
    };
    if !args.split_whitespace().any(|a| removed(&a)) {
        return args.to_string();
    }
    args.split_whitespace()
        .filter(|a| !removed(a))
        .collect::<Vec<_>>()
        .join(" ")
}

fn env_dir(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| ".".into());
        home.join(fallback)
    })
}

pub const APP_NAME: &str = "Glassway";

/// Settings (roaming)
pub fn config_path() -> PathBuf {
    env_dir("APPDATA", ".config").join(APP_NAME).join("config.json")
}

/// When each app was last opened from this computer (package: Unix time),
/// written by the launcher processes that open app windows
fn recent_path() -> PathBuf {
    data_dir().join("recent.json")
}

pub fn load_recent() -> std::collections::HashMap<String, u64> {
    std::fs::read_to_string(recent_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn record_opened(package: &str) {
    let mut recent = load_recent();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    recent.insert(package.to_string(), now);
    let _ = std::fs::create_dir_all(data_dir());
    let _ = std::fs::write(recent_path(), serde_json::to_string(&recent).unwrap_or_default());
}

/// Cache (app list and icons) and logs
pub fn data_dir() -> PathBuf {
    env_dir("LOCALAPPDATA", ".local/share").join(APP_NAME)
}

/// Where "Install to this PC" copies the scrcpy folder
pub fn install_dir() -> PathBuf {
    env_dir("LOCALAPPDATA", ".local/share").join("Programs").join(APP_NAME)
}

/// Before the launcher was named Glassway, its folders were named
/// scrcpy-launcher (settings and data) and scrcpy-tapline (installed copy).
/// Move the settings and data to the new folders, and delete the old
/// installed copy once Glassway is installed and the old copy isn't running.
pub fn migrate_old_folders() {
    let move_dir = |old: PathBuf, new: PathBuf| {
        if !new.exists() && old.is_dir() {
            if let Some(parent) = new.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::rename(&old, &new).is_err() {
                // In use (an old version running): copy what can be copied
                copy_dir_lossy(&old, &new);
            }
        }
    };
    move_dir(env_dir("APPDATA", ".config").join("scrcpy-launcher"), config_path().parent().unwrap().to_path_buf());
    move_dir(env_dir("LOCALAPPDATA", ".local/share").join("scrcpy-launcher"), data_dir());

    let old_install = env_dir("LOCALAPPDATA", ".local/share").join("Programs").join("scrcpy-tapline");
    if old_install.is_dir() && install_dir().is_dir() {
        // A folder can only be renamed when none of its programs is running
        let removing = old_install.with_file_name("scrcpy-tapline.removing");
        if std::fs::rename(&old_install, &removing).is_ok() {
            let _ = std::fs::remove_dir_all(&removing);
        }
    }
}

fn copy_dir_lossy(src: &std::path::Path, dst: &std::path::Path) {
    let _ = std::fs::create_dir_all(dst);
    let Ok(entries) = std::fs::read_dir(src) else { return };
    for entry in entries.flatten() {
        let to = dst.join(entry.file_name());
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            copy_dir_lossy(&entry.path(), &to);
        } else {
            let _ = std::fs::copy(entry.path(), to);
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removed_options() {
        assert_eq!(strip_removed_options("--no-audio"), "--no-audio");
        assert_eq!(strip_removed_options("--no-audio --wake-display-only=device"), "--no-audio");
        assert_eq!(strip_removed_options("--wake-display-only --max-fps=60"), "--max-fps=60");
        assert_eq!(strip_removed_options("--wake-display-onlyx"), "--wake-display-onlyx");
    }
}
