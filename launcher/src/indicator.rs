//! The phone shows its own screen sharing indicator while app windows are
//! open (always on, so that the phone always knows it is being shown here).
//!
//! A helper on the phone (this fork's scrcpy-server, projection_indicator
//! option) holds a screen capture session without capturing anything, so
//! Android shows its usual indicator. Stopping the sharing from the phone
//! closes the app windows. The helper exits when its adb connection closes.

use crate::config::Config;
use crate::{phone, procs};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

enum Event {
    /// A state printed by the helper: "started", "stopped", "paused (...)"
    State(String),
    /// The helper ended without being stopped from here (the reason, if it
    /// was not stopped from the phone)
    Ended(Option<String>),
}

fn log_path() -> PathBuf {
    procs::log_dir().join("phone-indicator.log")
}

fn log_tail() -> String {
    let text = std::fs::read_to_string(log_path()).unwrap_or_default();
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && phone::parse_indicator_line(l).is_none())
        .collect();
    lines[lines.len().saturating_sub(4)..].join("\n")
}

struct Helper {
    child: Arc<Mutex<Option<Child>>>,
    cancelled: Arc<AtomicBool>,
    events: Receiver<Event>,
}

impl Helper {
    fn start(config: Config) -> Self {
        let child = Arc::new(Mutex::new(None));
        let cancelled = Arc::new(AtomicBool::new(false));
        let (tx, events) = channel();
        let slot = child.clone();
        let cancel = cancelled.clone();
        std::thread::spawn(move || {
            let mut stopped_on_phone = false;
            let result = (|| -> Result<(), String> {
                let serial = phone::connect(&config)?;
                let _ = std::fs::create_dir_all(procs::log_dir());
                let _ = std::fs::write(log_path(), "");
                let mut process = phone::start_indicator(&serial, &log_path())?;
                let stdout = process.stdout.take().ok_or("No helper output")?;
                {
                    let mut slot = slot.lock().unwrap();
                    if cancel.load(Ordering::SeqCst) {
                        let _ = process.kill();
                        return Ok(());
                    }
                    // Keeps its stdin open (the helper runs until it closes)
                    *slot = Some(process);
                }
                let mut log = std::fs::OpenOptions::new().append(true).open(log_path()).ok();
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if let Some(log) = &mut log {
                        let _ = writeln!(log, "{line}");
                    }
                    if let Some(state) = phone::parse_indicator_line(&line) {
                        stopped_on_phone |= state == "stopped";
                        let _ = tx.send(Event::State(state.to_string()));
                    }
                }
                Ok(())
            })();
            if let Some(mut process) = slot.lock().unwrap().take() {
                let _ = process.wait();
            }
            if cancel.load(Ordering::SeqCst) {
                return;
            }
            let reason = match result {
                Err(e) => Some(e),
                Ok(()) if stopped_on_phone => None,
                Ok(()) => Some(match log_tail() {
                    tail if tail.is_empty() => "The helper stopped on the phone".to_string(),
                    tail => tail,
                }),
            };
            let _ = tx.send(Event::Ended(reason));
        });
        Self {
            child,
            cancelled,
            events,
        }
    }

    /// Closes the helper's stdin (it stops the capture session and exits),
    /// killing adb if it does not exit within `timeout`
    fn stop(self, timeout: Duration) {
        self.cancelled.store(true, Ordering::SeqCst);
        let Some(mut process) = self.child.lock().unwrap().take() else { return };
        drop(process.stdin.take());
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if !matches!(process.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = process.kill();
        let _ = process.wait();
    }
}

#[derive(Default)]
pub struct Indicator {
    helper: Option<Helper>,
    /// Not started again until all app windows are closed (after a stop from
    /// the phone)
    held: bool,
    /// After an error: started again at this time if app windows are open
    retry_at: Option<Instant>,
    status: String,
}

const RETRY_DELAY: Duration = Duration::from_secs(15);
const IDLE: &str = "Shown on the phone while app windows are open";

impl Indicator {
    /// Called every second. Returns the status to show in Settings.
    pub fn tick(&mut self, config: &Config) -> String {
        if let Some(helper) = &self.helper {
            let mut ended = false;
            while let Ok(event) = helper.events.try_recv() {
                match event {
                    Event::State(state) => self.status = describe(&state),
                    Event::Ended(reason) => {
                        ended = true;
                        match reason {
                            None => {
                                self.held = true;
                                // Stopped from the phone: close the app windows
                                for pid in procs::scrcpy_windows() {
                                    procs::close_windows(pid);
                                }
                                self.status = "Stopped on the phone: app windows closed".into();
                            }
                            Some(reason) => {
                                self.retry_at = Some(Instant::now() + RETRY_DELAY);
                                self.status = format!("Could not show it on the phone (trying again shortly): {reason}");
                            }
                        }
                    }
                }
            }
            if ended {
                self.helper = None;
            }
        }

        let windows = !procs::scrcpy_windows().is_empty();
        if !windows {
            if self.helper.is_some() {
                self.stop_helper();
                self.status.clear();
            }
            self.held = false;
            self.retry_at = None;
        } else if self.helper.is_none() && !self.held && self.retry_at.is_none_or(|t| Instant::now() >= t) {
            self.retry_at = None;
            self.status = "Starting on the phone...".into();
            self.helper = Some(Helper::start(config.clone()));
        }
        if self.status.is_empty() {
            IDLE.into()
        } else {
            self.status.clone()
        }
    }

    /// In the background: closing the session can take a moment
    fn stop_helper(&mut self) {
        if let Some(helper) = self.helper.take() {
            std::thread::spawn(move || helper.stop(Duration::from_secs(3)));
        }
    }

    /// When Glassway exits
    pub fn stop(&mut self) {
        if let Some(helper) = self.helper.take() {
            helper.stop(Duration::from_secs(1));
        }
    }
}

fn describe(state: &str) -> String {
    match state {
        "started" => "Shown on the phone".into(),
        "stopped" => "Stopped on the phone".into(),
        "paused (phone locked)" => "Paused while the phone is locked".into(),
        "paused (another capture)" => "Paused while another app shares the screen".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_output() {
        let line = "[server] INFO: projection_indicator: paused (phone locked)\r";
        assert_eq!(phone::parse_indicator_line(line), Some("paused (phone locked)"));
        assert_eq!(phone::parse_indicator_line("[server] INFO: Device: [x] y z (Android 16)"), None);
        assert_eq!(describe("started"), "Shown on the phone");
    }
}
