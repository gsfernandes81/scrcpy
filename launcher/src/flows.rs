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

fn not_on_lock_screen(focus: &str) -> String {
    let what = if focus.contains("camera") {
        "The camera".to_string()
    } else if focus.is_empty() {
        "Something".to_string()
    } else {
        format!("Something ({focus})")
    };
    format!(
        "{what} is open over the phone lock screen, so the PIN was not typed. \
         Close it on the phone and try again."
    )
}

/// Unlock the (locked) phone with the saved PIN (after Windows Hello if
/// enabled) or a PIN typed in the launcher
fn unlock(
    serial: &str,
    config: &Config,
    unlocker: &Unlocker,
    progress: &dyn Fn(&str),
    cancel: &AtomicBool,
    timing: &mut Timing,
) -> Result<(), String> {
    // Wake the phone and bring up the PIN entry while Windows Hello or the
    // PIN prompt is shown
    {
        let serial = serial.to_string();
        std::thread::spawn(move || phone::show_unlock_prompt(&serial));
    }

    let mut error = None;
    let mut attempts = 0;
    let saved = secret::load_pin(&config.device_id);
    let mut saved_rejected = false;

    if let Some(pin) = &saved {
        let allowed = if config.hello_for_saved_pin {
            progress("Confirm with Windows Hello...");
            let message = format!("Unlock {} with its saved PIN", config.phone_name);
            let result = secret::verify_user(unlocker.hwnd, &message);
            timing.step("windows hello");
            match result {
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
            let result = phone::enter_pin(serial, pin);
            timing.step("phone unlock");
            match result {
                phone::PinResult::Unlocked => return Ok(()),
                phone::PinResult::NotOnLockScreen(focus) => return Err(not_on_lock_screen(&focus)),
                phone::PinResult::Rejected => {
                    // Not tried again automatically (each try counts as a
                    // failed attempt on the phone), but kept: it may have
                    // failed for another reason
                    attempts += 1;
                    saved_rejected = true;
                    error =
                        Some("The saved PIN did not unlock the phone. If it was changed, enter the new one.".into());
                }
            }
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
        let answer = (unlocker.ask_pin)(error.take());
        timing.step("pin typed");
        let Some(answer) = answer else {
            return Err(CANCELLED.into());
        };
        if answer.pin.is_empty() {
            error = Some("Enter the PIN or password".into());
            continue;
        }
        progress("Unlocking the phone...");
        let result = phone::enter_pin(serial, &answer.pin);
        timing.step("phone unlock");
        match result {
            phone::PinResult::Unlocked => {
                if answer.remember {
                    if let Err(e) = secret::save_pin(&config.device_id, &answer.pin) {
                        progress(&e);
                    }
                } else if saved_rejected && saved.as_deref() != Some(answer.pin.as_str()) {
                    // Another PIN works: the saved one is out of date
                    secret::forget_pin(&config.device_id);
                }
                return Ok(());
            }
            phone::PinResult::NotOnLockScreen(focus) => return Err(not_on_lock_screen(&focus)),
            phone::PinResult::Rejected => {
                attempts += 1;
                error = Some(format!(
                    "That did not unlock the phone (attempt {attempts} of {MAX_ATTEMPTS})."
                ));
            }
        }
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
    // One launch at a time: they would unlock and lock the phone under each
    // other's feet
    let (_turn, waited) = LaunchTurn::wait(progress, cancel)?;
    if waited {
        timing.step("wait for other launch");
    }
    // A previous launch left the relock to this one
    let relock_owed = take_relock_pending();
    progress("Connecting to the phone...");
    let serial = match phone::connect(config) {
        Ok(serial) => serial,
        Err(e) => {
            if relock_owed {
                mark_relock_pending();
            }
            return Err(e);
        }
    };
    timing.step("connect");

    let mut unlocked_here = false;
    let result = launch_connected(
        config,
        target,
        geometry,
        &serial,
        unlocker,
        on_window,
        progress,
        cancel,
        &mut timing,
        &mut unlocked_here,
    );

    let log_name = target.log_name();
    match &result {
        Ok(()) => timing.write(&log_name),
        Err(e) if !e.is_empty() => timing.write(&format!("{log_name} (failed)")),
        Err(_) => {}
    }

    // Lock the phone again (apps keep working on their virtual display)
    if config.relock_after_unlock && matches!(target, Target::App { .. }) && (unlocked_here || relock_owed) {
        if others_waiting() {
            mark_relock_pending();
        } else {
            if result.is_ok() {
                // Let the app start while the phone is unlocked
                std::thread::sleep(Duration::from_millis(1500));
            }
            if others_waiting() {
                mark_relock_pending();
            } else {
                phone::lock(&serial);
            }
        }
    }
    // Leave scrcpy running on its own
    result
}

#[allow(clippy::too_many_arguments)]
fn launch_connected(
    config: &Config,
    target: &Target,
    geometry: Geometry,
    serial: &str,
    unlocker: &Unlocker,
    on_window: &dyn Fn(u32),
    progress: &dyn Fn(&str),
    cancel: &AtomicBool,
    timing: &mut Timing,
    unlocked_here: &mut bool,
) -> Result<(), String> {
    let locked = phone::is_locked(serial);
    timing.step("lock check");
    // Apps can be opened without unlocking the phone: only their display is
    // woken up once opened
    let open_locked = locked && config.open_locked_without_unlocking && matches!(target, Target::App { .. });
    if open_locked {
        if config.hello_for_locked_apps {
            progress("Confirm with Windows Hello...");
            let name = match target {
                Target::App { name, .. } => name.as_str(),
                Target::PhoneScreen => "the phone screen",
            };
            let message = format!("Open {name} from {}", config.phone_name);
            let result = secret::verify_user(unlocker.hwnd, &message);
            timing.step("windows hello");
            match result {
                Ok(true) => {}
                Ok(false) => return Err("Windows Hello did not confirm.".into()),
                Err(e) => {
                    return Err(format!(
                        "{e}. To open apps without it, turn off \"Ask for Windows Hello before opening an app \
                         while the phone is locked\" in Settings."
                    ))
                }
            }
        }
    } else if locked {
        unlock(serial, config, unlocker, progress, cancel, timing)?;
        *unlocked_here = true;
    }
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
            if open_locked {
                // Keep the app display awake (it has its own screen timeout)
                args.push("--keep-active".into());
            }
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

    let mut scrcpy = Scrcpy::spawn(&target.log_name(), &args).map_err(|e| format!("Cannot start scrcpy: {e}"))?;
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

    if open_locked {
        // The display was created while the phone was asleep: it does not get
        // input until it is woken up
        let deadline = Instant::now() + Duration::from_secs(2);
        let id = loop {
            let log = std::fs::read_to_string(&scrcpy.log).unwrap_or_default();
            match phone::parse_new_display_id(&log) {
                Some(id) => break Some(id),
                None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                None => break None,
            }
        };
        if let Some(id) = id {
            let step = match phone::wake_display_only(serial, id) {
                Some(1) => "wake app display".to_string(),
                Some(n) => format!("wake app display (attempt {n})"),
                None => "wake app display (FAILED)".to_string(),
            };
            timing.step(&step);
        } else {
            timing.step("app display id not found");
        }
    }
    Ok(())
}

/// Held while a launch is in progress (a file lock, so across processes:
/// each app is opened by its own launcher process)
struct LaunchTurn {
    _file: std::fs::File,
}

fn queue_dir() -> std::path::PathBuf {
    crate::config::data_dir().join("launch-queue")
}

fn relock_pending_path() -> std::path::PathBuf {
    crate::config::data_dir().join("relock-pending")
}

/// Whether a file was modified recently (older ones are left over by killed
/// processes)
fn is_recent(path: &std::path::Path) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|age| age < Duration::from_secs(120))
        .unwrap_or(false)
}

impl LaunchTurn {
    /// Wait for the other launches to finish. Returns whether it waited.
    fn wait(progress: &dyn Fn(&str), cancel: &AtomicBool) -> Result<(Self, bool), String> {
        let dir = crate::config::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("launch.lock"))
            .map_err(|e| format!("Cannot create the launch lock: {e}"))?;
        let busy = |r: Result<(), std::fs::TryLockError>| match r {
            Ok(()) => Ok(false),
            Err(std::fs::TryLockError::WouldBlock) => Ok(true),
            Err(std::fs::TryLockError::Error(e)) => Err(format!("Cannot lock the launch lock: {e}")),
        };
        if !busy(file.try_lock())? {
            return Ok((Self { _file: file }, false));
        }

        progress("Waiting for the other app to open...");
        let _ = std::fs::create_dir_all(queue_dir());
        let marker = queue_dir().join(std::process::id().to_string());
        let _ = std::fs::write(&marker, b"");
        let result = loop {
            if cancel.load(Ordering::Relaxed) {
                break Err(CANCELLED.to_string());
            }
            match busy(file.try_lock()) {
                Ok(true) => std::thread::sleep(Duration::from_millis(100)),
                Ok(false) => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        let _ = std::fs::remove_file(&marker);
        result.map(|()| (Self { _file: file }, true))
    }
}

/// Whether other launches are waiting for their turn
fn others_waiting() -> bool {
    std::fs::read_dir(queue_dir())
        .map(|entries| entries.flatten().any(|e| is_recent(&e.path())))
        .unwrap_or(false)
}

/// Leave the relock to the next launch (so that the phone is not locked and
/// unlocked again between apps opened together)
fn mark_relock_pending() {
    let _ = std::fs::write(relock_pending_path(), b"");
}

fn take_relock_pending() -> bool {
    let path = relock_pending_path();
    let pending = is_recent(&path);
    let _ = std::fs::remove_file(&path);
    pending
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
