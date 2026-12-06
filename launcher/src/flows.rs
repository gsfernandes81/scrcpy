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

/// Open a phone app in its own window (a virtual display), unlocking first if
/// needed. The phone is locked again afterwards: apps on the virtual display
/// keep working while the phone itself still asks for the PIN.
pub fn open_app(
    config: &Config,
    package: &str,
    name: &str,
    unlocker: &Unlocker,
    progress: &dyn Fn(&str),
    cancel: &AtomicBool,
) -> Result<(), String> {
    progress("Connecting to the phone...");
    let serial = phone::connect(config)?;
    let unlocked_here = unlock_if_needed(&serial, config, unlocker, progress, cancel)?;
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

/// Mirror the phone screen itself (unlocking it first: the lock screen cannot
/// be captured)
pub fn mirror_phone(config: &Config, unlocker: &Unlocker, progress: &dyn Fn(&str)) -> Result<(), String> {
    progress("Connecting to the phone...");
    let serial = phone::connect(config)?;
    unlock_if_needed(&serial, config, unlocker, progress, &AtomicBool::new(false))?;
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
