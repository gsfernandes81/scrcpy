//! Running scrcpy and adb without console windows.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The folder containing scrcpy.exe, adb.exe and scrcpy-server (this exe is
/// shipped in the same folder)
pub fn app_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("GLASSWAY_APP_DIR") {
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

/// Start a program with its stdin and stdout piped, stderr written to `log`
pub fn spawn_piped(program: &Path, args: &[String], log: &Path) -> io::Result<Child> {
    let file = std::fs::OpenOptions::new().create(true).append(true).open(log)?;
    command(program, args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(file)
        .spawn()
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

    /// Wait (at most `timeout`) until the scrcpy window is shown. Returns
    /// true if it is.
    pub fn wait_window(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.has_exited() {
                return false;
            }
            if has_visible_window(self.child.id()) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn log_tail(&self, lines: usize) -> String {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        all[all.len().saturating_sub(lines)..].join("\n")
    }
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        ClientToScreen, MonitorFromPoint, MonitorFromRect, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL,
    };
    use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow,
        SystemParametersInfoW, SPI_GETWORKAREA, SW_RESTORE, WS_OVERLAPPEDWINDOW,
    };

    pub fn activate(hwnd: isize) {
        let hwnd = hwnd as HWND;
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            SetForegroundWindow(hwnd);
        }
    }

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

    pub fn bring_to_front(pid: u32) {
        if let Some(&hwnd) = visible_windows(pid).first() {
            unsafe { SetForegroundWindow(hwnd) };
        }
    }

    pub fn close_windows(pid: u32) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
        for hwnd in visible_windows(pid) {
            unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
        }
    }

    /// (pid, parent pid) of the running processes named `exe_name`
    pub fn processes(exe_name: &str) -> Vec<(u32, u32)> {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
        };
        let mut found = Vec::new();
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return found;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = Process32FirstW(snapshot, &mut entry) != 0;
            while ok {
                let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if name.eq_ignore_ascii_case(exe_name) {
                    found.push((entry.th32ProcessID, entry.th32ParentProcessID));
                }
                ok = Process32NextW(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
        }
        found
    }

    pub fn outer_position_for_client(x: i32, y: i32) -> (i32, i32) {
        let mut r = RECT {
            left: x,
            top: y,
            right: x + 100,
            bottom: y + 100,
        };
        unsafe {
            let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
            AdjustWindowRectExForDpi(&mut r, WS_OVERLAPPEDWINDOW, 0, 0, dpi_x);
        }
        (r.left, r.top)
    }

    pub fn is_on_screen(x: i32, y: i32, width: i32, height: i32) -> bool {
        let r = RECT {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        };
        !unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONULL) }.is_null()
    }

    pub fn client_origin(hwnd: isize) -> Option<(i32, i32)> {
        let mut p = POINT { x: 0, y: 0 };
        (unsafe { ClientToScreen(hwnd as HWND, &mut p) } != 0).then_some((p.x, p.y))
    }

    pub fn work_area() -> (i32, i32, i32, i32) {
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        unsafe {
            SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut RECT as *mut _, 0);
        }
        (r.left, r.top, r.right - r.left, r.bottom - r.top)
    }
}

/// Bring the window of process `pid` to the front
#[cfg(windows)]
pub fn bring_to_front(pid: u32) {
    win::bring_to_front(pid);
}

#[cfg(not(windows))]
pub fn bring_to_front(_pid: u32) {}

/// Restore a window if minimized and bring it to the front
#[cfg(windows)]
pub fn activate(hwnd: isize) {
    win::activate(hwnd);
}

#[cfg(not(windows))]
pub fn activate(_hwnd: isize) {}

/// Position to give a (standard, decorated) window so that its client area
/// starts at (x, y), in physical pixels
#[cfg(windows)]
pub fn outer_position_for_client(x: i32, y: i32) -> (i32, i32) {
    win::outer_position_for_client(x, y)
}

#[cfg(not(windows))]
pub fn outer_position_for_client(x: i32, y: i32) -> (i32, i32) {
    (x, y)
}

/// Whether a rectangle (physical pixels) is at least partly on a screen
#[cfg(windows)]
pub fn is_on_screen(x: i32, y: i32, width: i32, height: i32) -> bool {
    win::is_on_screen(x, y, width, height)
}

#[cfg(not(windows))]
pub fn is_on_screen(_x: i32, _y: i32, _width: i32, _height: i32) -> bool {
    true
}

/// Work area of the primary screen (without the taskbar), in physical pixels:
/// (x, y, width, height)
#[cfg(windows)]
pub fn work_area() -> (i32, i32, i32, i32) {
    win::work_area()
}

#[cfg(not(windows))]
pub fn work_area() -> (i32, i32, i32, i32) {
    (0, 0, 1920, 1080)
}

/// Screen position of the top-left corner of a window's client area, in
/// physical pixels
#[cfg(windows)]
pub fn client_origin(hwnd: isize) -> Option<(i32, i32)> {
    win::client_origin(hwnd)
}

#[cfg(not(windows))]
pub fn client_origin(_hwnd: isize) -> Option<(i32, i32)> {
    None
}

/// scrcpy processes showing a window (app windows and the phone screen),
/// leaving out the ones started by this process (call audio)
#[cfg(windows)]
pub fn scrcpy_windows() -> Vec<u32> {
    let own = std::process::id();
    win::processes("scrcpy.exe")
        .into_iter()
        .filter(|&(pid, parent)| parent != own && has_visible_window(pid))
        .map(|(pid, _)| pid)
        .collect()
}

#[cfg(not(windows))]
pub fn scrcpy_windows() -> Vec<u32> {
    Vec::new()
}

/// Ask the windows of process `pid` to close
#[cfg(windows)]
pub fn close_windows(pid: u32) {
    win::close_windows(pid);
}

#[cfg(not(windows))]
pub fn close_windows(_pid: u32) {}

#[cfg(windows)]
fn has_visible_window(pid: u32) -> bool {
    !win::visible_windows(pid).is_empty()
}

#[cfg(not(windows))]
fn has_visible_window(_pid: u32) -> bool {
    // Unknown (development only): wait_window() waits for the timeout, unless
    // testing with a fake scrcpy
    std::env::var_os("GLASSWAY_FAKE_WINDOW").is_some()
}
