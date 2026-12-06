//! What the buttons and Start menu shortcuts do.

use crate::config::Config;
use crate::phone::{self, split_args};
use crate::procs::Scrcpy;
use crate::secret;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Error returned when the user cancelled (no message to show)
pub const CANCELLED: &str = "";

/// Maximum number of PIN attempts in one go (Android adds delays after a few
/// wrong attempts, and some phones can be set to wipe after too many)
const MAX_ATTEMPTS: u32 = 3;

pub struct PinAnswer {
    pub pin: String,
    pub remember: bool,
}

/// Ask the user for the phone PIN (an error from the previous attempt may be
/// shown). None if cancelled.
pub type AskPin<'a> = &'a (dyn Fn(Option<String>) -> Option<PinAnswer> + Sync);

/// How to unlock the phone if it is locked
pub struct Unlocker<'a> {
    pub ask_pin: AskPin<'a>,
    /// Window to attach the Windows Hello prompt to
    pub hwnd: Option<isize>,
}

/// If the phone is locked, unlock it with the saved PIN (after Windows Hello
/// if enabled) or a PIN typed in the launcher. Returns true if the phone was
/// unlocked here.
pub fn unlock_if_needed(
    serial: &str,
    config: &Config,
    unlocker: &Unlocker,
    progress: &dyn Fn(&str),
    cancel: &AtomicBool,
) -> Result<bool, String> {
    if !phone::is_locked(serial) {
        return Ok(false);
    }
    let mut error = None;
    let mut attempts = 0;

    if let Some(pin) = secret::load_pin(&config.device_id) {
        let allowed = if config.hello_for_saved_pin {
            progress("Confirm with Windows Hello...");
            let message = format!("Unlock {} with its saved PIN", config.phone_name);
            match secret::verify_user(unlocker.hwnd, &message) {
                Ok(true) => true,
                Ok(false) => {
                    error = Some("Windows Hello did not confirm. Enter the phone PIN instead.".to_string());
                    false
                }
                Err(e) => {
                    error = Some(format!("{e}. Enter the phone PIN instead."));
                    false
                }
            }
        } else {
            true
        };
        if allowed {
            progress("Unlocking the phone...");
            attempts += 1;
            if phone::enter_pin(serial, &pin) {
                return Ok(true);
            }
            // Never try a wrong saved PIN again (each try counts as a failed
            // attempt on the phone)
            secret::forget_pin(&config.device_id);
            error = Some("The saved PIN did not unlock the phone (was it changed?), it was forgotten.".to_string());
        }
    }

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        if attempts >= MAX_ATTEMPTS {
            return Err(format!(
                "Stopped after {attempts} unsuccessful attempts, so that the phone does not lock you out. \
                 Unlock it on the phone itself."
            ));
        }
        progress("Waiting for the phone PIN...");
        let Some(answer) = (unlocker.ask_pin)(error.take()) else {
            return Err(CANCELLED.into());
        };
        if answer.pin.is_empty() {
            error = Some("Enter the PIN or password".into());
            continue;
        }
        progress("Unlocking the phone...");
        attempts += 1;
        if phone::enter_pin(serial, &answer.pin) {
            if answer.remember {
                if let Err(e) = secret::save_pin(&config.device_id, &answer.pin) {
                    progress(&e);
                }
            }
            return Ok(true);
        }
        error = Some(format!(
            "That did not unlock the phone (attempt {attempts} of {MAX_ATTEMPTS})."
        ));
    }
}

/// What to show in a scrcpy window
pub enum Target {
    /// A phone app, in its own virtual display
    App { package: String, name: String },
    /// The phone screen itself
    PhoneScreen,
}

/// Client area of the window to open, in physical pixels
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Geometry {
    /// Parse "x y width height" (as written by scrcpy --save-window-geometry)
    pub fn parse(text: &str) -> Option<Self> {
        let mut it = text.split_whitespace();
        let g = Geometry {
            x: it.next()?.parse().ok()?,
            y: it.next()?.parse().ok()?,
            width: it.next()?.parse().ok()?,
            height: it.next()?.parse().ok()?,
        };
        (it.next().is_none() && g.width >= 200 && g.height >= 200 && g.width <= 0xFFFF && g.height <= 0xFFFF)
            .then_some(g)
    }
}

impl Target {
    /// Windows AppUserModelID of the window (and of its Start menu shortcut),
    /// so that each app gets its own taskbar button with its icon
    pub fn app_user_model_id(&self) -> String {
        match self {
            Target::App { package, .. } => format!("ScrcpyLauncher.App.{package}"),
            Target::PhoneScreen => "ScrcpyLauncher.PhoneScreen".into(),
        }
    }

    fn log_name(&self) -> String {
        match self {
            Target::App { package, .. } => format!("app-{package}"),
            Target::PhoneScreen => "phone".into(),
        }
    }
}

/// Where scrcpy saves the window position and size when it is closed, to
/// reopen it at the same place
pub fn geometry_file(target: &Target) -> std::path::PathBuf {
    crate::config::data_dir()
        .join("windows")
        .join(format!("{}.txt", target.log_name()))
}

/// The window position and size when it was last closed, if still on a screen
pub fn saved_geometry(target: &Target) -> Option<Geometry> {
    let g = Geometry::parse(&std::fs::read_to_string(geometry_file(target)).ok()?)?;
    crate::procs::is_on_screen(g.x, g.y, g.width as i32, g.height as i32).then_some(g)
}

/// Records how long each step takes (logs/timing.log), to know what to
/// optimize
struct Timing {
    start: Instant,
    last: Instant,
    steps: Vec<String>,
}

impl Timing {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            start: now,
            last: now,
            steps: Vec::new(),
        }
    }

    fn step(&mut self, name: &str) {
        let now = Instant::now();
        self.steps.push(format!("{name} {} ms", (now - self.last).as_millis()));
        self.last = now;
    }

    fn write(&self, what: &str) {
        use std::io::Write;
        let line = format!(
            "{what}: {} (total {} ms)\n",
            self.steps.join(", "),
            (Instant::now() - self.start).as_millis()
        );
        let _ = std::fs::create_dir_all(crate::procs::log_dir());
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(crate::procs::log_dir().join("timing.log"))
        {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

/// Open a scrcpy window for a phone app (in its own virtual display) or for
/// the phone screen, unlocking the phone first if needed.
///
/// The window is opened at `geometry`, and its position and size are saved
/// when it is closed. `on_window` is called with the scrcpy process id as soon
/// as its window is visible (to hand over from the splash window).
///
/// For apps, the phone is locked again afterwards: apps on a virtual display
/// keep working while the phone itself still asks for the PIN.
pub fn launch(
    config: &Config,
    target: &Target,
    geometry: Geometry,
    unlocker: &Unlocker,
    on_window: &dyn Fn(u32),
    progress: &dyn Fn(&str),
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut timing = Timing::new();
    progress("Connecting to the phone...");
    let serial = phone::connect(config)?;
    timing.step("connect");
    let unlocked_here = unlock_if_needed(&serial, config, unlocker, progress, cancel)?;
    timing.step(if unlocked_here { "unlock" } else { "lock check" });
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }

    let g = geometry;
    let mut args = vec![format!("--serial={serial}")];
    match target {
        Target::App { package, name } => {
            progress(&format!("Starting {name}..."));
            args.extend([
                format!("--window-title={name} ({})", config.phone_name),
                // With --flex-display, the window size is the display size
                // (--window-width/height are refused)
                format!("--new-display={}x{}/{}", g.width, g.height, config.dpi),
                "--flex-display".into(),
                "--no-vd-system-decorations".into(),
                format!("--start-app={package}"),
            ]);
        }
        Target::PhoneScreen => {
            progress("Starting...");
            args.extend([
                format!("--window-title={}", config.phone_name),
                format!("--window-width={}", g.width),
                format!("--window-height={}", g.height),
            ]);
        }
    }
    args.push(format!("--window-x={}", g.x));
    args.push(format!("--window-y={}", g.y));
    let geometry_file = geometry_file(target);
    if let Some(dir) = geometry_file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    args.push(format!("--save-window-geometry={}", geometry_file.display()));
    args.push(format!("--window-app-id={}", target.app_user_model_id()));
    if let Target::App { package, .. } = target {
        let icon = phone::apps_cache_dir().join(format!("{package}.png"));
        if icon.exists() {
            args.push(format!("--window-icon={}", icon.display()));
        }
    }
    args.extend(split_args(&config.app_args));

    let log_name = target.log_name();
    let mut scrcpy = Scrcpy::spawn(&log_name, &args).map_err(|e| format!("Cannot start scrcpy: {e}"))?;
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = scrcpy.child.kill();
            return Err(CANCELLED.into());
        }
        if scrcpy.wait_window(Duration::from_millis(500)) {
            break;
        }
        if scrcpy.has_exited() {
            return Err(format!("scrcpy stopped:\n{}", scrcpy.log_tail(12)));
        }
        if Instant::now() - timing.last > Duration::from_secs(30) {
            return Err(format!("scrcpy did not open its window:\n{}", scrcpy.log_tail(12)));
        }
    }
    timing.step("scrcpy window");
    on_window(scrcpy.child.id());

    if unlocked_here && config.relock_after_unlock && matches!(target, Target::App { .. }) {
        std::thread::sleep(Duration::from_millis(1500));
        phone::lock(&serial);
    }
    timing.write(&log_name);
    // Leave scrcpy running on its own
    Ok(())
}

/// Call audio: phone audio (including calls) played on the computer, and the
/// computer microphone injected into the phone microphone
pub struct CallSession {
    scrcpy: Scrcpy,
    serial: String,
    restore_bluetooth: bool,
}

impl CallSession {
    pub fn start(config: &Config, progress: &dyn Fn(&str)) -> Result<Self, String> {
        if config.mic_source.trim().is_empty() {
            return Err("Choose a microphone first".into());
        }
        progress("Connecting to the phone...");
        let serial = phone::connect(config)?;

        let mut restore_bluetooth = false;
        if config.bluetooth_off_during_calls && phone::bluetooth_enabled(&serial) == Some(true) {
            progress("Turning the phone Bluetooth off...");
            phone::set_bluetooth(&serial, false)?;
            restore_bluetooth = true;
        }

        progress("Starting call audio...");
        let mut args = vec![format!("--serial={serial}")];
        args.extend(split_args(&config.call_args));
        args.push(format!("--client-audio-source={}", config.mic_source.trim()));
        let mut session = match Scrcpy::spawn("call-audio", &args) {
            Ok(scrcpy) => Self {
                scrcpy,
                serial,
                restore_bluetooth,
            },
            Err(e) => {
                if restore_bluetooth {
                    let _ = phone::set_bluetooth(&serial, true);
                }
                return Err(format!("Cannot start scrcpy: {e}"));
            }
        };

        // Detect early failures (wrong microphone name, etc.)
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if !session.is_running() {
                let tail = session.scrcpy.log_tail(12);
                let _ = session.stop();
                return Err(format!("Call audio stopped:\n{tail}"));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(session)
    }

    pub fn is_running(&mut self) -> bool {
        !self.scrcpy.has_exited()
    }

    pub fn log_tail(&self) -> String {
        self.scrcpy.log_tail(12)
    }

    /// Stop call audio and turn the phone Bluetooth back on if it was on
    pub fn stop(&mut self) -> Result<(), String> {
        if !self.scrcpy.has_exited() {
            // No window: just terminate it
            let _ = self.scrcpy.child.kill();
            let _ = self.scrcpy.child.wait();
        }
        if std::mem::take(&mut self.restore_bluetooth) {
            phone::set_bluetooth(&self.serial, true)?;
        }
        Ok(())
    }
}

impl Drop for CallSession {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::Geometry;

    #[test]
    fn geometry() {
        assert_eq!(
            Geometry::parse("-8 31 1600 1000\n"),
            Some(Geometry {
                x: -8,
                y: 31,
                width: 1600,
                height: 1000
            })
        );
        assert_eq!(Geometry::parse("10 10 1600"), None);
        assert_eq!(Geometry::parse("10 10 1600 1000 5"), None);
        assert_eq!(Geometry::parse("10 10 50 1000"), None);
        assert_eq!(Geometry::parse("garbage"), None);
    }
}
