//! Phone operations over adb.

use crate::config::Config;
use crate::procs::{self, run};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn s(v: &str) -> String {
    v.to_string()
}

fn adb(args: &[&str]) -> String {
    let args: Vec<String> = args.iter().map(|a| s(a)).collect();
    run(&procs::adb_exe(), &args).map(|o| o.text).unwrap_or_default()
}

fn adb_s(serial: &str, args: &[&str]) -> String {
    let mut all = vec!["-s", serial];
    all.extend_from_slice(args);
    adb(&all)
}

pub fn parse_devices(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            match (parts.next(), parts.next()) {
                (Some(serial), Some("device")) => Some(serial.to_string()),
                _ => None,
            }
        })
        .collect()
}

fn pick_device(devices: &[String], preferred: &str) -> Option<String> {
    if !preferred.is_empty() {
        if let Some(d) = devices.iter().find(|d| d.contains(preferred)) {
            return Some(d.clone());
        }
    }
    devices.first().cloned()
}

#[derive(Debug, PartialEq)]
enum Transport {
    /// USB, or wireless debugging (TLS)
    Secure,
    /// Legacy "adb tcpip": not encrypted, not supported
    Unencrypted,
    /// Connected by ip:port: encrypted only if it is the wireless debugging port
    CheckPort(u16),
}

fn classify_serial(serial: &str) -> Transport {
    if serial.contains("._adb-tls-connect._tcp") {
        return Transport::Secure;
    }
    if serial.contains("._adb._tcp") {
        return Transport::Unencrypted;
    }
    if let Some((_, port)) = serial.rsplit_once(':') {
        if let Ok(port) = port.parse() {
            return Transport::CheckPort(port);
        }
    }
    Transport::Secure
}

/// Only encrypted connections are used (the phone PIN may be sent over it)
fn is_secure(serial: &str) -> bool {
    match classify_serial(serial) {
        Transport::Secure => true,
        Transport::Unencrypted => false,
        Transport::CheckPort(port) => {
            adb_s(serial, &["shell", "getprop", "service.adb.tls.port"])
                .trim()
                .parse::<u16>()
                == Ok(port)
        }
    }
}

/// Returns the phone to use, and whether unencrypted connections were ignored
fn find_device(config: &Config) -> (Option<String>, bool) {
    let devices = parse_devices(&adb(&["devices"]));
    let secure: Vec<String> = devices.iter().filter(|d| is_secure(d)).cloned().collect();
    let ignored = secure.len() < devices.len();
    (pick_device(&secure, &config.device_id), ignored)
}

const UNENCRYPTED: &str = "The phone is only connected through unencrypted adb (adb tcpip), which is not supported. \
                           Use Wireless debugging (paired) or USB.";

/// Find the phone. If none is found, restart the adb server so that it
/// rediscovers paired phones (wireless debugging) on the network.
pub fn connect(config: &Config) -> Result<String, String> {
    if let (Some(d), _) = find_device(config) {
        return Ok(d);
    }
    reconnect(config)
}

/// Restart the adb server (even if a stale connection is listed) and wait for
/// the phone to be rediscovered
pub fn reconnect(config: &Config) -> Result<String, String> {
    adb(&["kill-server"]);
    adb(&["start-server"]);
    let mut ignored = false;
    for _ in 0..30 {
        let (device, unencrypted) = find_device(config);
        if let Some(d) = device {
            return Ok(d);
        }
        ignored |= unencrypted;
        std::thread::sleep(Duration::from_millis(500));
    }
    if ignored {
        return Err(s(UNENCRYPTED));
    }
    Err(s(
        "Phone not found. Check that Wireless debugging is on (or that the phone is \
           plugged in) and that it is paired with this computer.",
    ))
}

pub struct DeviceInfo {
    pub model: String,
    pub serial_no: String,
}

pub fn device_info(serial: &str) -> DeviceInfo {
    DeviceInfo {
        model: adb_s(serial, &["shell", "getprop", "ro.product.model"])
            .trim()
            .to_string(),
        serial_no: adb_s(serial, &["shell", "getprop", "ro.serialno"]).trim().to_string(),
    }
}

/// Parse `dumpsys trust`: is the current user's device locked?
pub fn parse_trust_locked(output: &str) -> Option<bool> {
    for line in output.lines() {
        if line.contains("(current)") {
            if let Some(pos) = line.find("deviceLocked=") {
                let value: String = line[pos + 13..].chars().take_while(|c| c.is_alphanumeric()).collect();
                return Some(value == "1" || value == "true");
            }
        }
    }
    None
}

/// True if using the phone requires its PIN/password/pattern
pub fn is_locked(serial: &str) -> bool {
    if let Some(locked) = parse_trust_locked(&adb_s(serial, &["shell", "dumpsys", "trust"])) {
        return locked;
    }
    let window = adb_s(serial, &["shell", "dumpsys", "window"]);
    [
        "mDreamingLockscreen=true",
        "mShowingLockscreen=true",
        "isKeyguardShowing=true",
        "mKeyguardShowing=true",
    ]
    .iter()
    .any(|p| window.contains(p))
}

/// Turn the screen on and bring up the PIN/password entry
pub fn show_unlock_prompt(serial: &str) {
    adb_s(serial, &["shell", "input", "keyevent", "KEYCODE_WAKEUP"]);
    adb_s(serial, &["shell", "wm", "dismiss-keyguard"]);
}

/// Quote for the device shell
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn window_name(line: &str) -> Option<String> {
    let inner = line.split_once("Window{")?.1;
    let inner = inner.split('}').next()?;
    // "<hash> u0 <name>"
    let name = inner.split_whitespace().skip(2).collect::<Vec<_>>().join(" ");
    (!name.is_empty()).then_some(name)
}

/// Name of the window that has the focus on the main display (from
/// `dumpsys window displays`, which has one section per display: app windows
/// on scrcpy virtual displays have their own focus), e.g. "NotificationShade"
/// for the lock screen
pub fn parse_focused_window(output: &str) -> Option<String> {
    let mut display: Option<u32> = None;
    let mut first = None;
    for line in output.lines() {
        if let Some(pos) = line.find("mDisplayId=") {
            display = line[pos + 11..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .ok();
        } else if line.trim_start().starts_with("mCurrentFocus=") {
            let name = window_name(line);
            if display == Some(0) {
                return name;
            }
            if first.is_none() {
                first = Some(name);
            }
        }
    }
    first.flatten()
}

/// Whether a focused window is the lock screen (keyguard/bouncer)
pub fn is_lock_screen_window(name: &str) -> bool {
    ["NotificationShade", "Keyguard", "Bouncer", "StatusBar"]
        .iter()
        .any(|w| name.contains(w))
}

fn focused_window(serial: &str) -> Option<String> {
    parse_focused_window(&adb_s(
        serial,
        &[
            "shell",
            "dumpsys window displays | grep -E 'mDisplayId=|mCurrentFocus='",
        ],
    ))
}

/// Wait (at most `timeout`) until the lock screen has the focus
fn wait_lock_screen(serial: &str, timeout: Duration) -> Result<(), String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let focus = focused_window(serial).unwrap_or_default();
        if is_lock_screen_window(&focus) {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(focus);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub enum PinResult {
    Unlocked,
    /// The PIN was typed but the phone is still locked
    Rejected,
    /// Something else than the lock screen is in front (the camera for
    /// example): the PIN was not typed
    NotOnLockScreen(String),
}

/// Type the PIN/password into the lock screen. The connection is encrypted
/// (see is_secure()).
///
/// The PIN is only typed if the lock screen has the focus, so that it never
/// ends up in another app.
pub fn enter_pin(serial: &str, pin: &str) -> PinResult {
    show_unlock_prompt(serial);
    if wait_lock_screen(serial, Duration::from_secs(2)).is_err() {
        // Something over the lock screen (like the camera opened from the lock
        // screen): Home goes back to the lock screen
        adb_s(serial, &["shell", "input", "keyevent", "KEYCODE_HOME"]);
        show_unlock_prompt(serial);
        if let Err(focus) = wait_lock_screen(serial, Duration::from_millis(1500)) {
            return PinResult::NotOnLockScreen(focus);
        }
    }
    if !is_locked(serial) {
        return PinResult::Unlocked;
    }
    // Let the PIN/password entry appear
    std::thread::sleep(Duration::from_millis(300));
    // "input text" types "%s" as a space
    let command = format!("input text {}", shell_quote(&pin.replace(' ', "%s")));
    adb_s(serial, &["shell", &command]);
    std::thread::sleep(Duration::from_millis(250));
    if !is_locked(serial) {
        return PinResult::Unlocked;
    }
    // PIN entries without auto-confirm need OK
    adb_s(serial, &["shell", "input", "keyevent", "KEYCODE_ENTER"]);
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(150));
        if !is_locked(serial) {
            return PinResult::Unlocked;
        }
    }
    PinResult::Rejected
}

/// Power state of a display ("ON", "OFF", "DOZE_SUSPEND"...), from the
/// `mBaseDisplayInfo` lines of `dumpsys display`
pub fn parse_display_state(dump: &str, display_id: u32) -> Option<String> {
    let id = format!("displayId {display_id},");
    let line = dump
        .lines()
        .find(|l| l.contains("mBaseDisplayInfo=") && l.contains(&id))?;
    let rest = &line[line.find(", state ")? + 8..];
    let state: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    (!state.is_empty()).then_some(state)
}

fn display_state(serial: &str, display_id: u32) -> Option<String> {
    parse_display_state(
        &adb_s(serial, &["shell", "dumpsys display | grep mBaseDisplayInfo="]),
        display_id,
    )
}

fn wait_display_on(serial: &str, display_id: u32, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if display_state(serial, display_id).as_deref() == Some("ON") {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Wake up an app display created while the phone was asleep (it gets no
/// input until then), and put the main display back to sleep. Waking it up
/// wakes the main display too, and putting the main display back to sleep
/// puts the app display back to sleep as well, unless it got some pointer
/// input while awake (key presses do not count). So once it is on, send it a
/// pointer event that apps ignore, then put the main display to sleep, and
/// check that the app display stays on (retrying otherwise). Returns the
/// attempt that worked, if any.
pub fn wake_display_only(serial: &str, display_id: u32) -> Option<usize> {
    let d = display_id;
    // A scroll of zero, and a touch down cancelled right away (not a tap)
    let scroll = format!("input mouse -d {d} scroll 10 10");
    let touch =
        format!("input touchscreen -d {d} motionevent DOWN 10 10; input touchscreen -d {d} motionevent CANCEL 10 10");
    let attempts = [
        (300, scroll.clone(), 150),
        (300, touch.clone(), 150),
        (1000, format!("{scroll}; {touch}"), 1000),
    ];
    for (attempt, (before_ms, activity, after_ms)) in attempts.into_iter().enumerate() {
        let wake = format!("input -d {d} keyevent KEYCODE_WAKEUP");
        adb_s(serial, &["shell", &wake]);
        wait_display_on(serial, display_id, Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(before_ms));
        adb_s(serial, &["shell", &activity]);
        std::thread::sleep(Duration::from_millis(after_ms));
        adb_s(serial, &["shell", "input", "keyevent", "KEYCODE_SLEEP"]);
        std::thread::sleep(Duration::from_millis(800));
        if display_state(serial, display_id).as_deref() == Some("ON") {
            return Some(attempt + 1);
        }
    }
    None
}

/// Parse the virtual display id from the scrcpy output
/// ("New display: 2000x1250/240 (id=61)")
pub fn parse_new_display_id(log: &str) -> Option<u32> {
    let line = log.lines().find(|l| l.contains("New display:"))?;
    let rest = &line[line.find("(id=")? + 4..];
    rest.chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

/// Lock the phone. KEYCODE_SLEEP rather than KEYCODE_POWER: it does nothing
/// if the phone is already asleep, and two of them in a row are not a double
/// press of the power button (which opens the camera on many phones).
pub fn lock(serial: &str) {
    adb_s(serial, &["shell", "input", "keyevent", "KEYCODE_SLEEP"]);
}

pub fn bluetooth_enabled(serial: &str) -> Option<bool> {
    match adb_s(serial, &["shell", "settings", "get", "global", "bluetooth_on"]).trim() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

pub fn set_bluetooth(serial: &str, enabled: bool) -> Result<(), String> {
    let action = if enabled { "enable" } else { "disable" };
    adb_s(serial, &["shell", "cmd", "bluetooth_manager", action]);
    // The state changes asynchronously
    for _ in 0..20 {
        if bluetooth_enabled(serial) == Some(enabled) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    // Older devices
    adb_s(serial, &["shell", "svc", "bluetooth", action]);
    for _ in 0..12 {
        if bluetooth_enabled(serial) == Some(enabled) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(format!("Could not {action} the phone Bluetooth"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub package: String,
    pub name: String,
    pub system: bool,
    pub icon: Option<PathBuf>,
}

pub fn parse_apps_tsv(text: &str, icon_dir: &Path) -> Vec<App> {
    let mut apps: Vec<App> = text
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let package = fields.next()?.trim();
            let name = fields.next()?.trim();
            let system = fields.next().map(|f| f.trim() == "1").unwrap_or(false);
            if package.is_empty() {
                return None;
            }
            let icon = icon_dir.join(format!("{package}.png"));
            Some(App {
                package: package.to_string(),
                name: if name.is_empty() {
                    package.to_string()
                } else {
                    name.to_string()
                },
                system,
                icon: icon.exists().then_some(icon),
            })
        })
        .collect();
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

pub fn parse_scrcpy_version(output: &str) -> Option<String> {
    output
        .lines()
        .find_map(|l| {
            l.trim()
                .strip_prefix("scrcpy ")
                .map(|v| v.split_whitespace().next().unwrap_or("").to_string())
        })
        .filter(|v| !v.is_empty())
}

pub fn apps_cache_dir() -> PathBuf {
    crate::config::data_dir().join("apps")
}

/// Load the app list exported previously
pub fn cached_apps() -> Vec<App> {
    let dir = apps_cache_dir();
    std::fs::read_to_string(dir.join("apps.tsv"))
        .map(|t| parse_apps_tsv(&t, &dir))
        .unwrap_or_default()
}

/// Export the list of launchable apps with their icons, using scrcpy-server
/// (export_app_icons option of this fork)
pub fn export_apps(serial: &str) -> Result<Vec<App>, String> {
    const REMOTE_JAR: &str = "/data/local/tmp/scrcpy-launcher.jar";
    const REMOTE_DIR: &str = "/data/local/tmp/scrcpy-launcher-apps";

    let version_output = run(&procs::scrcpy_exe(), &[s("--version")]).map_err(|e| format!("Cannot run scrcpy: {e}"))?;
    let version = parse_scrcpy_version(&version_output.text).ok_or("Cannot get the scrcpy version")?;

    let server = procs::server_path();
    let push = adb_s(serial, &["push", &server.to_string_lossy(), REMOTE_JAR]);
    if !push.contains("pushed") {
        return Err(format!("Cannot push scrcpy-server: {}", push.trim()));
    }
    let command = format!(
        "rm -rf {REMOTE_DIR}; CLASSPATH={REMOTE_JAR} app_process / com.genymobile.scrcpy.Server {version} \
         export_app_icons={REMOTE_DIR}"
    );
    let output = adb_s(serial, &["shell", &command]);

    let local_parent = crate::config::data_dir().join("export");
    let _ = std::fs::remove_dir_all(&local_parent);
    std::fs::create_dir_all(&local_parent).map_err(|e| e.to_string())?;
    adb_s(serial, &["pull", REMOTE_DIR, &local_parent.to_string_lossy()]);
    adb_s(serial, &["shell", &format!("rm -rf {REMOTE_DIR} {REMOTE_JAR}")]);

    let pulled = local_parent.join("scrcpy-launcher-apps");
    if !pulled.join("apps.tsv").exists() {
        return Err(format!("Could not list the phone apps:\n{}", output.trim()));
    }
    let cache = apps_cache_dir();
    let _ = std::fs::remove_dir_all(&cache);
    std::fs::rename(&pulled, &cache).map_err(|e| e.to_string())?;
    Ok(cached_apps())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mic {
    pub label: String,
    pub source: String,
}

/// Parse the output of `scrcpy --list-client-audio-sources`
pub fn parse_mics(output: &str) -> Vec<Mic> {
    let mut mics = Vec::new();
    let mut in_list = false;
    for line in output.lines() {
        let content = line.trim_start_matches("INFO:").trim();
        if content.starts_with("Available audio sources") {
            in_list = true;
            continue;
        }
        if !in_list {
            continue;
        }
        if content.starts_with("How to use") {
            break;
        }
        if content.is_empty() || content.starts_with("No audio input") {
            continue;
        }
        let (name, desc) = match content.find(" (") {
            Some(pos) => (
                &content[..pos],
                content[pos + 2..].strip_suffix(')').unwrap_or(&content[pos + 2..]),
            ),
            None => (content, ""),
        };
        if name.starts_with("@device") {
            // DirectShow: use the friendly name, like ffmpeg does
            if !desc.is_empty() {
                mics.push(Mic {
                    label: desc.to_string(),
                    source: format!("audio={desc}"),
                });
            }
        } else {
            let label = if desc.is_empty() {
                name.to_string()
            } else {
                format!("{desc} ({name})")
            };
            mics.push(Mic {
                label,
                source: name.to_string(),
            });
        }
    }
    mics
}

pub fn list_mics() -> Vec<Mic> {
    run(&procs::scrcpy_exe(), &[s("--list-client-audio-sources")])
        .map(|o| parse_mics(&o.text))
        .unwrap_or_default()
}

/// Split extra arguments typed by the user ("--a --b='x y'")
pub fn split_args(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut has_token = false;
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                has_token = true;
            }
            None if c.is_whitespace() => {
                if has_token {
                    args.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            None => {
                current.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        args.push(current);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices() {
        let out = "List of devices attached\nadb-R5CW-izP._adb-tls-connect._tcp\tdevice\nR5CW\tunauthorized\n\n";
        assert_eq!(parse_devices(out), vec!["adb-R5CW-izP._adb-tls-connect._tcp"]);
        let devs = vec![s("emulator-5554"), s("adb-R5CW-x._adb-tls-connect._tcp")];
        assert_eq!(pick_device(&devs, "R5CW").unwrap(), "adb-R5CW-x._adb-tls-connect._tcp");
        assert_eq!(pick_device(&devs, "").unwrap(), "emulator-5554");
    }

    #[test]
    fn transports() {
        assert_eq!(classify_serial("adb-R5CW-izP._adb-tls-connect._tcp"), Transport::Secure);
        assert_eq!(classify_serial("adb-R5CW-izP._adb._tcp"), Transport::Unencrypted);
        assert_eq!(classify_serial("192.168.1.5:5555"), Transport::CheckPort(5555));
        assert_eq!(classify_serial("R5CWC1XMJYX"), Transport::Secure);
        assert_eq!(classify_serial("emulator-5554"), Transport::Secure);
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("1234"), "'1234'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn display_state() {
        let dump = "    mBaseDisplayInfo=DisplayInfo{\"Built-in Screen\", displayId 0, displayGroupId 0, rotation 0, state OFF, committedState OFF, type INTERNAL}\n\
                    \x20   mBaseDisplayInfo=DisplayInfo{\"scrcpy\", displayId 65, displayGroupId 0, FLAG_PRESENTATION, rotation 0, state DOZE_SUSPEND, committedState UNKNOWN, type VIRTUAL}\n";
        assert_eq!(parse_display_state(dump, 65).as_deref(), Some("DOZE_SUSPEND"));
        assert_eq!(parse_display_state(dump, 0).as_deref(), Some("OFF"));
        assert_eq!(parse_display_state(dump, 6), None);
    }

    #[test]
    fn new_display_id() {
        let log = "scrcpy 5.0.1\n[server] INFO: New display: 2000x1250/240 (id=61)\nINFO: Renderer: direct3d\n";
        assert_eq!(parse_new_display_id(log), Some(61));
        assert_eq!(parse_new_display_id("INFO: Renderer: direct3d"), None);
    }

    #[test]
    fn focus() {
        let out = "  mCurrentFocus=Window{4f2a1b3 u0 NotificationShade}\n";
        assert_eq!(parse_focused_window(out).as_deref(), Some("NotificationShade"));
        assert!(is_lock_screen_window("NotificationShade"));
        let out = "  mCurrentFocus=Window{9c1 u0 com.sec.android.app.camera/com.sec.android.app.camera.Camera}";
        let name = parse_focused_window(out).unwrap();
        assert_eq!(name, "com.sec.android.app.camera/com.sec.android.app.camera.Camera");
        assert!(!is_lock_screen_window(&name));
        assert_eq!(parse_focused_window("mCurrentFocus=null"), None);
        // Main display, whatever the order
        let out = "Display: mDisplayId=12 rootTasks=[]\n  mCurrentFocus=Window{1 u0 com.whatsapp/com.whatsapp.Main}\n\
                   Display: mDisplayId=0 rootTasks=[]\n  mCurrentFocus=Window{2 u0 NotificationShade}\n";
        assert_eq!(parse_focused_window(out).as_deref(), Some("NotificationShade"));
    }

    #[test]
    fn trust() {
        let out = "Trust manager state:\n User \"Owner\" (id=0, flags=0x813) (current): trusted=0, trustManaged=0, \
                   deviceLocked=1, isActiveUnlockRunning=0, strongAuthRequired=0x0\n User \"Secure Folder\" (id=150): deviceLocked=0\n";
        assert_eq!(parse_trust_locked(out), Some(true));
        assert_eq!(
            parse_trust_locked(&out.replace("deviceLocked=1", "deviceLocked=0")),
            Some(false)
        );
        assert_eq!(parse_trust_locked("nothing"), None);
    }

    #[test]
    fn apps() {
        let apps = parse_apps_tsv(
            "com.whatsapp\tWhatsApp\t0\ncom.android.settings\tSettings\t1\n\tbad\n",
            Path::new("/nonexistent"),
        );
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].name, "Settings");
        assert!(apps[0].system);
        assert_eq!(apps[1].package, "com.whatsapp");
        assert_eq!(apps[1].icon, None);
    }

    #[test]
    fn version() {
        assert_eq!(
            parse_scrcpy_version("scrcpy 5.0.1 <https://github.com/Genymobile/scrcpy>\n").as_deref(),
            Some("5.0.1")
        );
        assert_eq!(parse_scrcpy_version("garbage"), None);
    }

    #[test]
    fn mics() {
        let out = "INFO: Audio input format: dshow (DirectShow capture)\nINFO: Available audio sources:\n\
                   INFO:   @device_cm_{33D9A762-90C8-11D0-BD43-00A0C911CE86}\\wave_{1234} (Microphone Array (Realtek(R) Audio))\n\
                   INFO:   default (Default ALSA device)\nINFO: How to use:\nINFO:   x (y)\n";
        let mics = parse_mics(out);
        assert_eq!(mics.len(), 2);
        assert_eq!(mics[0].label, "Microphone Array (Realtek(R) Audio)");
        assert_eq!(mics[0].source, "audio=Microphone Array (Realtek(R) Audio)");
        assert_eq!(mics[1].source, "default");
    }

    #[test]
    fn args() {
        assert_eq!(
            split_args("  --no-audio  --title='a b' \"c\" "),
            vec!["--no-audio", "--title=a b", "c"]
        );
        assert_eq!(split_args(""), Vec::<String>::new());
        assert_eq!(split_args("''"), vec![""]);
    }
}
