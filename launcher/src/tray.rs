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
        Ok(Tray {
            icon,
            status,
            call,
            shown: RefCell::new((String::new(), false)),
        })
    }

    impl Tray {
        /// `status`: "Pixel 9 · 82% · Connected"
        pub fn update(&self, status: &str, call_running: bool) {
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
