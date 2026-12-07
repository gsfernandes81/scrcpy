//! Stopping the adb server when the launcher closes, if the launcher started
//! it (an adb server started otherwise, e.g. by Android Studio, is left
//! alone).
//!
//! App windows and the phone screen are opened by other launcher processes,
//! and their scrcpy windows keep using the server after those processes exit:
//! so the server is only stopped when no scrcpy window and no other launcher
//! is running.

use crate::procs;
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

/// Exists while the adb server running was started by the launcher
fn marker() -> PathBuf {
    crate::config::data_dir().join("adb-server-started-by-launcher")
}

fn port() -> u16 {
    std::env::var("ANDROID_ADB_SERVER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(5037)
}

pub fn is_running() -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port()));
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

/// Run an adb command, remembering whether it started the adb server
pub fn track<T>(adb_command: impl FnOnce() -> T) -> T {
    let was_running = is_running();
    let result = adb_command();
    if !was_running && is_running() {
        let _ = std::fs::create_dir_all(crate::config::data_dir());
        let _ = std::fs::write(marker(), "");
    }
    result
}

/// At startup: an adb server that is not running anymore was not left by us
pub fn forget_if_stopped() {
    if !is_running() {
        let _ = std::fs::remove_file(marker());
    }
}

/// Process names (lower case) of the running processes, None if unknown
fn running_processes() -> Option<Vec<String>> {
    #[cfg(windows)]
    let out = procs::run(
        std::path::Path::new("tasklist"),
        &["/FO".into(), "CSV".into(), "/NH".into()],
    )
    .ok()?;
    #[cfg(not(windows))]
    let out = procs::run(std::path::Path::new("ps"), &["-A".into(), "-o".into(), "comm=".into()]).ok()?;
    let names = parse_process_names(&out.text);
    (!names.is_empty()).then_some(names)
}

/// Process names from `tasklist /FO CSV /NH` (first column) or `ps -o comm=`
fn parse_process_names(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let name = match line.strip_prefix('"') {
                Some(rest) => rest.split('"').next()?,
                None => line,
            };
            let name = name.to_lowercase();
            (!name.is_empty()).then(|| name.strip_suffix(".exe").map(str::to_string).unwrap_or(name))
        })
        .collect()
}

/// Whether nothing but this process uses the adb server
fn unused(processes: &[String]) -> bool {
    let count = |name: &str| processes.iter().filter(|p| *p == name).count();
    count("scrcpy") == 0 && count("scrcpy-launcher") <= 1
}

/// Stop the adb server now (Settings: Kill server)
pub fn kill() {
    let _ = procs::run(&procs::adb_exe(), &["kill-server".into()]);
    let _ = std::fs::remove_file(marker());
}

/// When the launcher closes: stop the adb server if the launcher started it
/// and nothing else of the launcher uses it
pub fn stop_if_ours() {
    if !marker().exists() || !is_running() {
        let _ = std::fs::remove_file(marker());
        return;
    }
    // No app is being opened (and none starts while the server stops)
    let Some(_launch) = crate::flows::try_launch_turn() else { return };
    let Some(processes) = running_processes() else { return };
    if !unused(&processes) {
        return;
    }
    let _ = procs::run(&procs::adb_exe(), &["kill-server".into()]);
    let _ = std::fs::remove_file(marker());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_names() {
        let tasklist = "\"System Idle Process\",\"0\",\"Services\",\"0\",\"8 K\"\r\n\
                        \"scrcpy-launcher.exe\",\"4242\",\"Console\",\"1\",\"20,000 K\"\r\n\
                        \"adb.exe\",\"77\",\"Console\",\"1\",\"9,000 K\"\r\n";
        let names = parse_process_names(tasklist);
        assert_eq!(names, vec!["system idle process", "scrcpy-launcher", "adb"]);
        assert!(unused(&names));
        assert!(!unused(&parse_process_names("init\nscrcpy\nscrcpy-launcher\n")));
        assert!(!unused(&parse_process_names("SCRCPY-LAUNCHER.EXE\nscrcpy-launcher.exe\n")));
    }
}
