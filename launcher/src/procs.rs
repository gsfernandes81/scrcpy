//! Running scrcpy and adb without console windows.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The folder containing scrcpy.exe, adb.exe and scrcpy-server (this exe is
/// shipped in the same folder)
pub fn app_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SCRCPY_LAUNCHER_APP_DIR") {
        return dir.into();
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| ".".into())
}

fn exe(name: &str) -> PathBuf {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let path = app_dir().join(&file);
    if path.exists() {
        path
    } else {
        // Fall back to PATH (development)
        PathBuf::from(file)
    }
}

pub fn scrcpy_exe() -> PathBuf {
    exe("scrcpy")
}

pub fn adb_exe() -> PathBuf {
    exe("adb")
}

pub fn server_path() -> PathBuf {
    app_dir().join("scrcpy-server")
}

pub fn log_dir() -> PathBuf {
    crate::config::data_dir().join("logs")
}

fn command(program: &Path, args: &[String]) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(app_dir());
    // Make scrcpy use the bundled adb (two adb versions kill each other's server)
    cmd.env("ADB", adb_exe());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub struct Output {
    pub text: String,
}

/// Run a program to completion, capturing stdout and stderr
pub fn run(program: &Path, args: &[String]) -> io::Result<Output> {
    let out = command(program, args).stdin(Stdio::null()).output()?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok(Output { text })
}

/// A scrcpy process running in the background, its output written to a log
pub struct Scrcpy {
    pub child: Child,
    pub log: PathBuf,
}

impl Scrcpy {
    pub fn spawn(log_name: &str, args: &[String]) -> io::Result<Self> {
        std::fs::create_dir_all(log_dir())?;
        let log = log_dir().join(format!("{log_name}.log"));
        let file = std::fs::File::create(&log)?;
        let child = command(&scrcpy_exe(), args)
            .stdin(Stdio::null())
            .stdout(file.try_clone()?)
            .stderr(file)
            .spawn()?;
        Ok(Self { child, log })
    }

    pub fn has_exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    /// Wait until the scrcpy window is shown. Returns false if scrcpy exited.
    pub fn wait_window(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.has_exited() {
                return false;
            }
            if has_visible_window(self.child.id()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        !self.has_exited()
    }

    /// Close the window (so that scrcpy exits cleanly), kill it otherwise
    pub fn stop(&mut self) {
        if self.has_exited() {
            return;
        }
        close_windows(self.child.id());
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if self.has_exited() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    pub fn log_tail(&self, lines: usize) -> String {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        all[all.len().saturating_sub(lines)..].join("\n")
    }
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
    };

    struct Search {
        pid: u32,
        found: Vec<HWND>,
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> i32 {
        let search = &mut *(lparam as *mut Search);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == search.pid && IsWindowVisible(hwnd) != 0 {
            search.found.push(hwnd);
        }
        1
    }

    pub fn visible_windows(pid: u32) -> Vec<HWND> {
        let mut search = Search { pid, found: Vec::new() };
        unsafe {
            EnumWindows(Some(callback), &mut search as *mut Search as LPARAM);
        }
        search.found
    }

    pub fn close(pid: u32) {
        for hwnd in visible_windows(pid) {
            unsafe {
                PostMessageW(hwnd, WM_CLOSE, 0 as WPARAM, 0 as LPARAM);
            }
        }
    }
}

#[cfg(windows)]
fn has_visible_window(pid: u32) -> bool {
    !win::visible_windows(pid).is_empty()
}

#[cfg(windows)]
fn close_windows(pid: u32) {
    win::close(pid);
}

#[cfg(not(windows))]
fn has_visible_window(_pid: u32) -> bool {
    // Unknown: wait_window() waits for the timeout (development only)
    false
}

#[cfg(not(windows))]
fn close_windows(pid: u32) {
    let _ = Command::new("kill").arg(pid.to_string()).status();
}
