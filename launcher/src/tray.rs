//! The notification area (tray) icon and its menu.

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Action {
    Show,
    Reconnect,
    ToggleCall,
    KillAdb,
    Exit,
}

#[cfg(windows)]
mod imp {
    use super::Action;
    use std::cell::RefCell;
    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    pub struct Tray {
        icon: TrayIcon,
        status: MenuItem,
        call: CheckMenuItem,
        shown: RefCell<(String, bool)>,
        light_theme: std::cell::Cell<Option<bool>>,
    }

    /// Dark context menus when Windows apps use the dark theme. Windows has
    /// no public API for this: these uxtheme functions (by ordinal, since
    /// Windows 10 1903) are what Explorer and other apps use.
    mod dark_menus {
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

        const REFRESH_IMMERSIVE_COLOR_POLICY_STATE: usize = 104;
        const ALLOW_DARK_MODE_FOR_WINDOW: usize = 133;
        const SET_PREFERRED_APP_MODE: usize = 135;
        const FLUSH_MENU_THEMES: usize = 136;
        /// PreferredAppMode::AllowDark: follow the Windows setting
        const ALLOW_DARK: i32 = 1;

        fn function(ordinal: usize) -> Option<unsafe extern "system" fn() -> isize> {
            let name: Vec<u16> = "uxtheme.dll\0".encode_utf16().collect();
            unsafe {
                let module = LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
                if module.is_null() {
                    return None;
                }
                GetProcAddress(module, ordinal as *const u8)
            }
        }

        /// Call once the tray icon (the menu's owner window) exists
        pub fn enable(owner: HWND) {
            unsafe {
                if let Some(f) = function(SET_PREFERRED_APP_MODE) {
                    let f: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
                    f(ALLOW_DARK);
                }
                if let Some(f) = function(ALLOW_DARK_MODE_FOR_WINDOW) {
                    let f: unsafe extern "system" fn(HWND, i32) -> i32 = std::mem::transmute(f);
                    f(owner, 1);
                }
            }
            refresh();
        }

        /// After the Windows theme changed
        pub fn refresh() {
            unsafe {
                for ordinal in [REFRESH_IMMERSIVE_COLOR_POLICY_STATE, FLUSH_MENU_THEMES] {
                    if let Some(f) = function(ordinal) {
                        f();
                    }
                }
            }
        }

        /// Whether apps use the light theme (Settings, Personalization, Colors)
        pub fn apps_use_light_theme() -> Option<bool> {
            use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
            let key: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
                .encode_utf16()
                .collect();
            let value: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
            let mut data: u32 = 1;
            let mut size = std::mem::size_of::<u32>() as u32;
            let ret = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    value.as_ptr(),
                    RRF_RT_REG_DWORD,
                    std::ptr::null_mut(),
                    &mut data as *mut u32 as *mut _,
                    &mut size,
                )
            };
            (ret == 0).then_some(data != 0)
        }
    }

    fn action_of(id: &str) -> Option<Action> {
        Some(match id {
            "show" => Action::Show,
            "reconnect" => Action::Reconnect,
            "call" => Action::ToggleCall,
            "kill-adb" => Action::KillAdb,
            "exit" => Action::Exit,
            _ => return None,
        })
    }

    /// `on_action` is called from the tray's window procedure: forward the
    /// action to the event loop
    pub fn create(on_action: impl Fn(Action) + Send + Sync + Clone + 'static) -> Result<Tray, String> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON};

        let status = MenuItem::with_id("status", "Not connected", false, None);
        let call = CheckMenuItem::with_id("call", "Call audio", true, false, None);
        let menu = Menu::new();
        menu.append_items(&[
            &status,
            &MenuItem::with_id("show", "Open Glassway", true, None),
            &MenuItem::with_id("reconnect", "Reconnect to phone", true, None),
            &PredefinedMenuItem::separator(),
            &call,
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id("kill-adb", "Kill adb server", true, None),
            &MenuItem::with_id("exit", "Exit", true, None),
        ])
        .map_err(|e| e.to_string())?;

        // The small icon of this exe, in the size the tray uses (DPI)
        let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16) as u32;
        let image = Icon::from_resource(1, Some((size, size))).map_err(|e| e.to_string())?;

        let handler = on_action.clone();
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
            if let Some(action) = action_of(event.id.as_ref()) {
                handler(action);
            }
        })));
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            let show = matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. }
            );
            if show {
                on_action(Action::Show);
            }
        }));

        let icon = TrayIconBuilder::new()
            .with_id("glassway")
            .with_icon(image)
            .with_tooltip("Glassway")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|e| e.to_string())?;
        dark_menus::enable(icon.window_handle() as _);
        Ok(Tray {
            icon,
            status,
            call,
            shown: RefCell::new((String::new(), false)),
            light_theme: std::cell::Cell::new(dark_menus::apps_use_light_theme()),
        })
    }

    impl Tray {
        /// `status`: "Pixel 9 · 82% · Connected"
        pub fn update(&self, status: &str, call_running: bool) {
            let light_theme = dark_menus::apps_use_light_theme();
            if light_theme != self.light_theme.get() {
                self.light_theme.set(light_theme);
                dark_menus::refresh();
            }
            let mut shown = self.shown.borrow_mut();
            if shown.0 != status {
                self.status.set_text(status);
                let _ = self.icon.set_tooltip(Some(format!("Glassway\n{status}")));
                shown.0 = status.to_string();
            }
            if shown.1 != call_running {
                self.call.set_checked(call_running);
                shown.1 = call_running;
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Action;

    pub struct Tray;

    pub fn create(_on_action: impl Fn(Action) + Send + Sync + Clone + 'static) -> Result<Tray, String> {
        Err("No tray icon on this platform".into())
    }

    impl Tray {
        pub fn update(&self, _status: &str, _call_running: bool) {}
    }
}

pub use imp::create;
