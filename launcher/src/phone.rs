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
    crate::adb_server::track(|| run(&procs::adb_exe(), &args).map(|o| o.text).unwrap_or_default())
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

/// Only encrypted connections are used (USB, wireless debugging)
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
/// The phone if it is connected, without starting the adb server
pub fn find_phone(config: &Config) -> Option<String> {
    if !crate::adb_server::is_running() {
        return None;
    }
    find_device(config).0
}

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
    /// App displays can be created on a virtual device (see `set_up_app_displays`)
    pub app_display_setup: bool,
}

pub fn device_info(serial: &str) -> DeviceInfo {
    DeviceInfo {
        model: adb_s(serial, &["shell", "getprop", "ro.product.model"])
            .trim()
            .to_string(),
        serial_no: adb_s(serial, &["shell", "getprop", "ro.serialno"]).trim().to_string(),
        app_display_setup: has_app_display_setup(serial),
    }
}

#[derive(Debug, PartialEq)]
pub struct Battery {
    pub level: i32,
    pub charging: bool,
}

pub fn battery(serial: &str) -> Option<Battery> {
    parse_battery(&adb_s(serial, &["shell", "dumpsys", "battery"]))
}

/// From `dumpsys battery`: "level: 82", "status: 2" (2 charging, 5 full)
pub fn parse_battery(out: &str) -> Option<Battery> {
    let field = |name: &str| {
        out.lines()
            .filter_map(|l| l.trim().strip_prefix(name)?.strip_prefix(':'))
            .find_map(|v| v.trim().parse::<i32>().ok())
    };
    let level = field("level")?;
    let scale = field("scale").filter(|s| *s > 0).unwrap_or(100);
    Some(Battery {
        level: level * 100 / scale,
        charging: field("status") == Some(2),
    })
}

/// Stop an app on the phone (its window then shows an empty display)
pub fn force_stop(serial: &str, package: &str) -> Result<(), String> {
    let out = adb_s(serial, &["shell", "am", "force-stop", package]);
    if out.trim().is_empty() {
        Ok(())
    } else {
        Err(format!("Could not stop the app: {}", out.trim()))
    }
}

/// How the app display was made usable (scrcpy --virtual-device), from the
/// scrcpy output, as a timing step
pub fn parse_wake_result(log: &str) -> Option<String> {
    log.lines().find_map(|l| {
        if l.contains("has its own power state (virtual device)") {
            Some("app display (virtual device)".to_string())
        } else if l.contains("Virtual device display") && l.contains("is not on") {
            Some("app display (virtual device, NOT ON)".to_string())
        } else if let Some(rest) = l.split("Woke display ").nth(1) {
            // Fallback: regular display woken with hover moves
            Some(match rest.split("(attempt ").nth(1).and_then(|a| a.strip_suffix(')')) {
                Some("1") | None => "wake app display (hover)".to_string(),
                Some(n) => format!("wake app display (hover, attempt {n})"),
            })
        } else if l.contains("Could not keep display") {
            Some("wake app display (hover, FAILED)".to_string())
        } else if l.contains("needs no waking") {
            Some("app display (regular, phone awake)".to_string())
        } else {
            None
        }
    })
}

/// Label of the companion device association that lets scrcpy create app
/// displays on a virtual device (`--virtual-device`)
const ASSOCIATION_MAC: &str = "02:63:72:63:70:79";

/// Whether the output of `cmd companiondevice list 0` has our association
pub fn parse_has_association(list: &str) -> bool {
    list.lines().any(|l| l.to_lowercase().contains(ASSOCIATION_MAC))
}

/// Whether app displays can be created on a virtual device (with their own
/// power state)
pub fn has_app_display_setup(serial: &str) -> bool {
    parse_has_association(&adb_s(serial, &["shell", "cmd", "companiondevice", "list", "0"]))
}

/// Create the companion device association for the shell (once), so that
/// scrcpy can create app displays on a virtual device
pub fn set_up_app_displays(serial: &str) -> Result<(), String> {
    if has_app_display_setup(serial) {
        return Ok(());
    }
    // USER_ID PACKAGE MAC_ADDRESS DEVICE_PROFILE (the help of some phones shows
    // --mac-address and --profile options, but the arguments are read in
    // this order)
    let output = adb_s(
        serial,
        &[
            "shell",
            "cmd",
            "companiondevice",
            "associate",
            "0",
            "com.android.shell",
            ASSOCIATION_MAC,
            "android.app.role.COMPANION_DEVICE_APP_STREAMING",
        ],
    );
    if has_app_display_setup(serial) {
        Ok(())
    } else {
        Err(format!("The phone refused the setup: {}", output.trim()))
    }
}

/// Remove the association created by `set_up_app_displays`
pub fn remove_app_display_setup(serial: &str) -> Result<(), String> {
    let base = [
        "shell",
        "cmd",
        "companiondevice",
        "disassociate",
        "0",
        "com.android.shell",
    ];
    let mut output = adb_s(serial, &[&base[..], &[ASSOCIATION_MAC]].concat());
    if has_app_display_setup(serial) {
        output = adb_s(serial, &[&base[..], &["--mac-address", ASSOCIATION_MAC]].concat());
    }
    if has_app_display_setup(serial) {
        Err(format!("The phone did not remove the setup: {}", output.trim()))
    } else {
        Ok(())
    }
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

/// The version of the bundled scrcpy (scrcpy-server refuses another one)
fn scrcpy_version() -> Result<String, String> {
    let output = run(&procs::scrcpy_exe(), &[s("--version")]).map_err(|e| format!("Cannot run scrcpy: {e}"))?;
    parse_scrcpy_version(&output.text).ok_or_else(|| "Cannot get the scrcpy version".into())
}

fn push_server(serial: &str, remote: &str) -> Result<(), String> {
    let server = procs::server_path();
    let push = adb_s(serial, &["push", &server.to_string_lossy(), remote]);
    if !push.contains("pushed") {
        return Err(format!("Cannot push scrcpy-server: {}", push.trim()));
    }
    Ok(())
}

/// Export the list of launchable apps with their icons, using scrcpy-server
/// (export_app_icons option of this fork)
pub fn export_apps(serial: &str) -> Result<Vec<App>, String> {
    const REMOTE_JAR: &str = "/data/local/tmp/glassway.jar";
    const REMOTE_DIR: &str = "/data/local/tmp/glassway-apps";

    let version = scrcpy_version()?;
    push_server(serial, REMOTE_JAR)?;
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

    let pulled = local_parent.join("glassway-apps");
    if !pulled.join("apps.tsv").exists() {
        return Err(format!("Could not list the phone apps:\n{}", output.trim()));
    }
    let cache = apps_cache_dir();
    let _ = std::fs::remove_dir_all(&cache);
    std::fs::rename(&pulled, &cache).map_err(|e| e.to_string())?;
    Ok(cached_apps())
}

/// Start the phone indicator helper (projection_indicator option of this
/// fork's scrcpy-server), which holds a screen capture session on the phone
/// until its stdin closes. It prints "[server] INFO: projection_indicator:
/// started" (then "stopped", "paused (...)"), errors go to `log`.
pub fn start_indicator(serial: &str, log: &Path) -> Result<std::process::Child, String> {
    const REMOTE_JAR: &str = "/data/local/tmp/glassway-indicator.jar";
    let version = scrcpy_version()?;
    push_server(serial, REMOTE_JAR)?;
    let command =
        format!("CLASSPATH={REMOTE_JAR} app_process / com.genymobile.scrcpy.Server {version} projection_indicator=true");
    let args = [s("-s"), s(serial), s("shell"), command];
    procs::spawn_piped(&procs::adb_exe(), &args, log).map_err(|e| format!("Cannot run adb: {e}"))
}

/// The state in an output line of the phone indicator helper
pub fn parse_indicator_line(line: &str) -> Option<&str> {
    line.split_once("projection_indicator: ").map(|(_, state)| state.trim())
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
    fn battery() {
        let out = "Current Battery Service state:\n  AC powered: false\n  USB powered: true\n  status: 2\n  health: 2\n  present: true\n  level: 82\n  scale: 100\n";
        assert_eq!(parse_battery(out), Some(Battery { level: 82, charging: true }));
        assert_eq!(parse_battery("  status: 3\n  level: 7\n").unwrap(), Battery { level: 7, charging: false });
        assert_eq!(parse_battery("error: closed"), None);
    }

    #[test]
    fn wake_result() {
        let log = "[server] INFO: New display: 2000x1250/240 (id=61)\n\
                   [server] INFO: Display 61 has its own power state (virtual device)\n";
        assert_eq!(parse_wake_result(log).as_deref(), Some("app display (virtual device)"));
        let log = "[server] WARN: Virtual device display 61 is not on (group 3, DOZE)\n";
        assert_eq!(
            parse_wake_result(log).as_deref(),
            Some("app display (virtual device, NOT ON)")
        );
        let log = "[server] INFO: Woke display 61 only (attempt 1)\n";
        assert_eq!(parse_wake_result(log).as_deref(), Some("wake app display (hover)"));
        let log = "[server] INFO: Woke display 61 only (attempt 3)\n";
        assert_eq!(
            parse_wake_result(log).as_deref(),
            Some("wake app display (hover, attempt 3)")
        );
        let log = "[server] WARN: Could not keep display 61 awake on its own\n";
        assert_eq!(
            parse_wake_result(log).as_deref(),
            Some("wake app display (hover, FAILED)")
        );
        assert_eq!(parse_wake_result("INFO: Renderer: direct3d"), None);
    }

    #[test]
    fn association() {
        let list = "Max ID: 23\nAssociation{mId=17, mPackageName='com.example', mDeviceMacAddress=null}\n\
                    Association{mId=23, mUserId=0, mPackageName='com.android.shell', mDeviceMacAddress=02:63:72:63:70:79}\n";
        assert!(parse_has_association(list));
        assert!(!parse_has_association(
            "Max ID: 17\nAssociation{mId=17, mDeviceMacAddress=null}\n"
        ));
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
