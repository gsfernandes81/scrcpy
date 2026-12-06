//! What the buttons and Start menu shortcuts do.

use crate::config::Config;
use crate::phone::{self, split_args};
use crate::procs::Scrcpy;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Error returned when the user cancelled (no message to show)
pub const CANCELLED: &str = "";

/// If the phone is locked, mirror its lock screen in a window so that the PIN
/// can be typed from the computer. The PIN is typed into Android's own lock
/// screen, this program never sees it. Returns true if the phone was unlocked.
pub fn unlock_if_needed(
    serial: &str,
    config: &Config,
    progress: &dyn Fn(&str),
    cancel: &AtomicBool,
) -> Result<bool, String> {
    if !phone::is_locked(serial) {
        return Ok(false);
    }
    progress("Unlock your phone in the window that just opened");
    phone::show_unlock_prompt(serial);
    let mut mirror = Scrcpy::spawn(
        "unlock",
        &[
            format!("--serial={serial}"),
            "--no-audio".into(),
            "--max-size=1000".into(),
            "--always-on-top".into(),
            format!("--window-title=Unlock {}", config.phone_name),
        ],
    )
    .map_err(|e| format!("Cannot start scrcpy: {e}"))?;

    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        std::thread::sleep(Duration::from_millis(700));
        if cancel.load(Ordering::Relaxed) {
            mirror.stop();
            return Err(CANCELLED.into());
        }
        if !phone::is_locked(serial) {
            mirror.stop();
            return Ok(true);
        }
        if mirror.has_exited() {
            let tail = mirror.log_tail(10);
            if tail.contains("ERROR") {
                return Err(format!("Could not show the lock screen:\n{tail}"));
            }
            return Err(CANCELLED.into());
        }
        if Instant::now() > deadline {
            mirror.stop();
            return Err("The phone was not unlocked in time".into());
        }
    }
}

/// Open a phone app in its own window (a virtual display), unlocking first if
/// needed. The phone is locked again afterwards: apps on the virtual display
/// keep working while the phone itself still asks for the PIN.
pub fn open_app(
    config: &Config,
    package: &str,
    name: &str,
    progress: &dyn Fn(&str),
    cancel: &AtomicBool,
) -> Result<(), String> {
    progress("Connecting to the phone...");
    let serial = phone::connect(config)?;
    let unlocked_here = unlock_if_needed(&serial, config, progress, cancel)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }

    progress(&format!("Opening {name}..."));
    let mut args = vec![
        format!("--serial={serial}"),
        format!("--window-title={name} ({})", config.phone_name),
        format!("--new-display={}/{}", config.display_size.trim(), config.dpi),
        "--flex-display".into(),
        "--no-vd-system-decorations".into(),
        format!("--start-app={package}"),
    ];
    args.extend(split_args(&config.app_args));
    let mut scrcpy =
        Scrcpy::spawn(&format!("app-{package}"), &args).map_err(|e| format!("Cannot start scrcpy: {e}"))?;
    if !scrcpy.wait_window(Duration::from_secs(20)) {
        return Err(format!("scrcpy stopped:\n{}", scrcpy.log_tail(12)));
    }

    if unlocked_here && config.relock_after_unlock {
        std::thread::sleep(Duration::from_millis(1500));
        phone::lock(&serial);
    }
    // Leave scrcpy running on its own
    Ok(())
}

/// Mirror the phone screen itself
pub fn mirror_phone(config: &Config, progress: &dyn Fn(&str)) -> Result<(), String> {
    progress("Connecting to the phone...");
    let serial = phone::connect(config)?;
    let mut args = vec![
        format!("--serial={serial}"),
        format!("--window-title={}", config.phone_name),
    ];
    args.extend(split_args(&config.app_args));
    let mut scrcpy = Scrcpy::spawn("phone", &args).map_err(|e| format!("Cannot start scrcpy: {e}"))?;
    if !scrcpy.wait_window(Duration::from_secs(20)) {
        return Err(format!("scrcpy stopped:\n{}", scrcpy.log_tail(12)));
    }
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
