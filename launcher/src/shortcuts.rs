//! Start menu shortcuts and "install to this PC".

use crate::config::{self, Config};
use crate::phone::App;
use std::path::{Path, PathBuf};

const EXE_NAME: &str = "scrcpy-launcher.exe";

pub fn safe_file_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '%') && !c.is_control())
        .collect();
    let clean = clean.trim().trim_end_matches('.').trim().to_string();
    if clean.is_empty() {
        "app".into()
    } else {
        clean
    }
}

pub fn start_menu_dir(config: &Config) -> PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| ".".into());
    appdata
        .join("Microsoft\\Windows\\Start Menu\\Programs")
        .join(safe_file_name(&config.phone_name))
}

pub fn app_shortcut_path(config: &Config, app_name: &str) -> PathBuf {
    start_menu_dir(config).join(format!(
        "{} ({}).lnk",
        safe_file_name(app_name),
        safe_file_name(&config.phone_name)
    ))
}

pub fn call_shortcut_path(config: &Config) -> PathBuf {
    start_menu_dir(config).join(format!("Call audio ({}).lnk", safe_file_name(&config.phone_name)))
}

pub fn launcher_shortcut_path(config: &Config) -> PathBuf {
    start_menu_dir(config).join(format!("{}.lnk", safe_file_name(&config.phone_name)))
}

/// The launcher to target: the installed copy if there is one
pub fn launcher_exe() -> PathBuf {
    let installed = config::install_dir().join(EXE_NAME);
    if installed.exists() {
        installed
    } else {
        std::env::current_exe().unwrap_or_else(|_| EXE_NAME.into())
    }
}

pub fn is_installed() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .map(|dir| same_path(&dir, &config::install_dir()))
        .unwrap_or(false)
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Wrap a PNG into a .ico (PNG-compressed icons are supported since Vista)
pub fn png_to_ico(png: &[u8]) -> Vec<u8> {
    let mut ico = Vec::with_capacity(png.len() + 22);
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    ico.extend_from_slice(&1u16.to_le_bytes()); // number of images
    ico.extend_from_slice(&[0, 0, 0, 0]); // 256x256, no palette, reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // color planes
    ico.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes()); // offset
    ico.extend_from_slice(png);
    ico
}

fn icon_for(app: &App) -> Option<PathBuf> {
    let png = std::fs::read(app.icon.as_ref()?).ok()?;
    let dir = config::data_dir().join("icons");
    std::fs::create_dir_all(&dir).ok()?;
    let ico = dir.join(format!("{}.ico", app.package));
    std::fs::write(&ico, png_to_ico(&png)).ok()?;
    Some(ico)
}

/// Quote an argument for a Windows command line
pub fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

#[cfg(windows)]
fn create_shortcut(path: &Path, args: &str, icon: Option<&Path>, description: &str) -> Result<(), String> {
    let target = launcher_exe();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut lnk = mslnk::ShellLink::new(&target).map_err(|e| format!("{e:?}"))?;
    lnk.set_arguments(Some(args.to_string()));
    lnk.set_name(Some(description.to_string()));
    if let Some(dir) = target.parent() {
        lnk.set_working_dir(Some(dir.to_string_lossy().into_owned()));
    }
    let icon = icon.map(Path::to_path_buf).unwrap_or(target);
    lnk.set_icon_location(Some(icon.to_string_lossy().into_owned()));
    lnk.create_lnk(path).map_err(|e| format!("{e:?}"))
}

#[cfg(not(windows))]
fn create_shortcut(path: &Path, args: &str, _icon: Option<&Path>, _description: &str) -> Result<(), String> {
    // Development only: write what the shortcut would run
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, format!("{} {args}\n", launcher_exe().display())).map_err(|e| e.to_string())
}

pub fn add_app(config: &Config, app: &App) -> Result<(), String> {
    let args = format!("--open-app {} --name {}", quote_arg(&app.package), quote_arg(&app.name));
    let description = format!("Open {} from {}", app.name, config.phone_name);
    create_shortcut(
        &app_shortcut_path(config, &app.name),
        &args,
        icon_for(app).as_deref(),
        &description,
    )
}

pub fn add_call_audio(config: &Config) -> Result<(), String> {
    let description = format!(
        "Use the computer speakers and microphone for calls on {}",
        config.phone_name
    );
    create_shortcut(&call_shortcut_path(config), "--call-audio", None, &description)
}

pub fn add_launcher(config: &Config) -> Result<(), String> {
    create_shortcut(
        &launcher_shortcut_path(config),
        "",
        None,
        &format!("Open apps from {}", config.phone_name),
    )
}

pub fn remove(path: &Path) -> Result<(), String> {
    std::fs::remove_file(path).map_err(|e| e.to_string())?;
    // Remove the folder if it is now empty
    if let Some(dir) = path.parent() {
        let _ = std::fs::remove_dir(dir);
    }
    Ok(())
}

/// Copy the scrcpy folder (scrcpy, adb, this launcher) to a fixed location,
/// so that the Start menu shortcuts keep working whatever happens to the
/// downloaded folder. Returns the installed launcher.
pub fn install() -> Result<PathBuf, String> {
    let src = crate::procs::app_dir();
    let dst = config::install_dir();
    if same_path(&src, &dst) {
        return Ok(dst.join(EXE_NAME));
    }
    copy_dir(&src, &dst).map_err(|e| {
        format!(
            "Could not copy to {}: {e}\n\nClose any scrcpy window started from there and try again.",
            dst.display()
        )
    })?;
    Ok(dst.join(EXE_NAME))
}

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(quote_arg("com.whatsapp"), "com.whatsapp");
        assert_eq!(quote_arg("Google Maps"), "\"Google Maps\"");
        assert_eq!(quote_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote_arg("dir\\ x\\"), "\"dir\\ x\\\\\"");
        assert_eq!(quote_arg(""), "\"\"");
    }

    #[test]
    fn file_names() {
        assert_eq!(safe_file_name("Photos & Videos"), "Photos & Videos");
        assert_eq!(safe_file_name("a/b:c*?.  "), "abc");
        assert_eq!(safe_file_name("..."), "app");
    }

    #[test]
    fn ico_header() {
        let ico = png_to_ico(&[1, 2, 3]);
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(u32::from_le_bytes(ico[14..18].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(ico[18..22].try_into().unwrap()), 22);
        assert_eq!(&ico[22..], &[1, 2, 3]);
    }
}
