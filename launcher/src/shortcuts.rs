//! Start menu shortcuts and "install to this PC".

use crate::config::{self, Config};
use crate::phone::App;
use std::path::{Path, PathBuf};

const EXE_NAME: &str = "glassway.exe";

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
    start_menu_dir(config).join(format!(
        "{} ({}).lnk",
        config::APP_NAME,
        safe_file_name(&config.phone_name)
    ))
}

/// The launcher's shortcut before it was named Glassway: "<phone name>.lnk"
pub fn old_launcher_shortcut_path(config: &Config) -> PathBuf {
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
fn create_shortcut(
    path: &Path,
    args: &str,
    icon: Option<&Path>,
    description: &str,
    app_id: Option<&str>,
) -> Result<(), String> {
    use windows::core::{Interface, HSTRING};
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::Variant::VT_LPWSTR;
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{IShellLinkW, SHStrDupW, ShellLink};

    let target = launcher_exe();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let err = |e: windows::core::Error| format!("Could not create the shortcut: {}", e.message());
    unsafe {
        // Already initialized on the UI thread (harmless then)
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(err)?;
        link.SetPath(&HSTRING::from(target.as_os_str())).map_err(err)?;
        link.SetArguments(&HSTRING::from(args)).map_err(err)?;
        link.SetDescription(&HSTRING::from(description)).map_err(err)?;
        if let Some(dir) = target.parent() {
            link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str())).map_err(err)?;
        }
        let icon = icon.map(Path::to_path_buf).unwrap_or_else(|| target.clone());
        link.SetIconLocation(&HSTRING::from(icon.as_os_str()), 0).map_err(err)?;
        if let Some(id) = app_id {
            // Windows groups the window having the same AppUserModelID with
            // this shortcut (taskbar icon, name, pinning)
            let store: IPropertyStore = link.cast().map_err(err)?;
            let mut value = PROPVARIANT::default();
            let raw = &mut *value.Anonymous.Anonymous;
            raw.vt = VT_LPWSTR;
            raw.Anonymous.pwszVal = SHStrDupW(&HSTRING::from(id)).map_err(err)?;
            store.SetValue(&PKEY_AppUserModel_ID, &value).map_err(err)?;
            store.Commit().map_err(err)?;
        }
        let file: IPersistFile = link.cast().map_err(err)?;
        file.Save(&HSTRING::from(path.as_os_str()), true).map_err(err)?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn create_shortcut(
    path: &Path,
    args: &str,
    _icon: Option<&Path>,
    _description: &str,
    _app_id: Option<&str>,
) -> Result<(), String> {
    // Development only: write what the shortcut would run
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, format!("{} {args}\n", launcher_exe().display())).map_err(|e| e.to_string())
}

pub fn add_app(config: &Config, app: &App) -> Result<(), String> {
    let args = format!("--open-app {} --name {}", quote_arg(&app.package), quote_arg(&app.name));
    let description = format!("Open {} from {}", app.name, config.phone_name);
    let app_id = crate::flows::Target::App {
        package: app.package.clone(),
        name: app.name.clone(),
    }
    .app_user_model_id();
    create_shortcut(
        &app_shortcut_path(config, &app.name),
        &args,
        icon_for(app).as_deref(),
        &description,
        Some(&app_id),
    )
}

pub fn add_call_audio(config: &Config) -> Result<(), String> {
    let description = format!(
        "Use the computer speakers and microphone for calls on {}",
        config.phone_name
    );
    create_shortcut(&call_shortcut_path(config), "--call-audio", None, &description, None)
}

pub fn add_launcher(config: &Config) -> Result<(), String> {
    create_shortcut(
        &launcher_shortcut_path(config),
        "",
        None,
        &format!("Open apps from {} in their own windows", config.phone_name),
        None,
    )
}

/// The phone was renamed: move its Start menu shortcuts to the folder of the
/// new name, renaming those that end with " (<old name>).lnk". Run
/// `recreate_shortcuts` afterwards to update their descriptions.
pub fn rename_phone(old: &Config, new: &Config) -> Result<(), String> {
    let old_name = safe_file_name(&old.phone_name);
    let new_name = safe_file_name(&new.phone_name);
    let old_dir = start_menu_dir(old);
    let new_dir = start_menu_dir(new);
    if old_name == new_name || !old_dir.is_dir() {
        return Ok(());
    }
    let err = |e: std::io::Error| format!("Could not move the Start menu shortcuts: {e}");
    // Only the letter case changed: the folder is the same one on Windows
    let src_dir = if old_name.to_lowercase() == new_name.to_lowercase() {
        let tmp = old_dir.with_file_name(format!("{old_name}.renaming"));
        std::fs::rename(&old_dir, &tmp).map_err(err)?;
        tmp
    } else {
        old_dir
    };
    std::fs::create_dir_all(&new_dir).map_err(err)?;
    for entry in std::fs::read_dir(&src_dir).map_err(err)?.flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        let target = new_dir.join(renamed_shortcut(&file, &old_name, &new_name));
        std::fs::rename(entry.path(), target).map_err(err)?;
    }
    let _ = std::fs::remove_dir(&src_dir);
    Ok(())
}

/// The file name of a shortcut after renaming the phone
pub fn renamed_shortcut(file: &str, old_name: &str, new_name: &str) -> String {
    match file.strip_suffix(&format!(" ({old_name}).lnk")) {
        Some(base) => format!("{base} ({new_name}).lnk"),
        None => file.to_string(),
    }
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

/// Start Glassway in the tray when signing in to Windows (or not)
#[cfg(windows)]
pub fn set_start_with_windows(enabled: bool) -> Result<(), String> {
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let key = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let name = wide(config::APP_NAME);
    let ret = unsafe {
        if enabled {
            let exe = launcher_exe().to_string_lossy().into_owned();
            let data = wide(&format!("\"{exe}\" --tray"));
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        } else {
            match RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) {
                ERROR_FILE_NOT_FOUND => 0,
                ret => ret,
            }
        }
    };
    if ret == 0 {
        Ok(())
    } else {
        Err(format!("Could not change the Windows startup setting (error {ret})"))
    }
}

#[cfg(not(windows))]
pub fn set_start_with_windows(_enabled: bool) -> Result<(), String> {
    Ok(())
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
    fn renamed_shortcuts() {
        assert_eq!(renamed_shortcut("WhatsApp (Phone).lnk", "Phone", "Pixel 9"), "WhatsApp (Pixel 9).lnk");
        assert_eq!(renamed_shortcut("Call audio (Phone).lnk", "Phone", "Pixel 9"), "Call audio (Pixel 9).lnk");
        assert_eq!(renamed_shortcut("Glassway (Phone).lnk", "Phone", "Pixel 9"), "Glassway (Pixel 9).lnk");
        assert_eq!(renamed_shortcut("desktop.ini", "Phone", "Pixel 9"), "desktop.ini");
    }

    #[test]
    fn rename_phone_moves_shortcuts() {
        let root = std::env::temp_dir().join(format!("launcher-rename-{}", std::process::id()));
        std::env::set_var("APPDATA", &root);
        let config = |name: &str| Config { phone_name: name.into(), ..Config::default() };
        let (old, new, case) = (config("Phone"), config("Pixel 9"), config("pixel 9"));
        std::fs::create_dir_all(start_menu_dir(&old)).unwrap();
        for file in ["WhatsApp (Phone).lnk", "Call audio (Phone).lnk", "Glassway (Phone).lnk"] {
            std::fs::write(start_menu_dir(&old).join(file), "").unwrap();
        }
        rename_phone(&old, &new).unwrap();
        assert!(!start_menu_dir(&old).exists());
        assert!(app_shortcut_path(&new, "WhatsApp").exists());
        assert!(call_shortcut_path(&new).exists());
        assert!(launcher_shortcut_path(&new).exists());
        rename_phone(&new, &case).unwrap();
        assert!(app_shortcut_path(&case, "WhatsApp").exists());
        assert!(launcher_shortcut_path(&case).exists());
        let _ = std::fs::remove_dir_all(&root);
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
