// No console window on Windows
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod flows;
mod phone;
mod procs;
mod secret;
mod shortcuts;

use config::Config;
use flows::CallSession;
use phone::{App, Mic};
use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel, Weak};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

slint::include_modules!();

enum Mode {
    Main { start_call: bool },
    Launch(flows::Target),
}

fn parse_args() -> Mode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    if let Some(package) = value("--open-app") {
        let name = value("--name").unwrap_or_else(|| package.clone());
        return Mode::Launch(flows::Target::App { package, name });
    }
    if args.iter().any(|a| a == "--phone-screen") {
        return Mode::Launch(flows::Target::PhoneScreen);
    }
    Mode::Main {
        start_call: args.iter().any(|a| a == "--call-audio"),
    }
}

fn main() -> Result<(), slint::PlatformError> {
    match parse_args() {
        Mode::Launch(target) => run_splash(target),
        Mode::Main { start_call } => run_main(start_call),
    }
}

/// Native handle of a shown window (to attach the Windows Hello prompt)
fn hwnd_of(window: &slint::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = window.window_handle();
    let raw = handle.window_handle().ok()?.as_raw();
    match raw {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

thread_local! {
    /// Where to send the PIN typed in the splash window
    static PIN_TX: RefCell<Option<Sender<Option<flows::PinAnswer>>>> = const { RefCell::new(None) };
}

fn send_pin(answer: Option<flows::PinAnswer>) {
    if let Some(tx) = PIN_TX.with(|cell| cell.borrow_mut().take()) {
        let _ = tx.send(answer);
    }
}

/// Splash/scrcpy window position and size (client area, physical pixels):
/// where it was last closed, or centered on the screen
fn initial_geometry(target: &flows::Target) -> flows::Geometry {
    if let Some(g) = flows::saved_geometry(target) {
        return g;
    }
    let (ax, ay, aw, ah) = procs::work_area();
    let (max_w, max_h) = (aw as f64 * 0.85, ah as f64 * 0.85);
    let (w, h) = match target {
        // Landscape 16:10, at most 2000x1250
        flows::Target::App { .. } => {
            let scale = (max_w / 2000.0).min(max_h / 1250.0).min(1.0);
            (2000.0 * scale, 1250.0 * scale)
        }
        // Portrait phone screen
        flows::Target::PhoneScreen => (max_h * 0.47, max_h),
    };
    let (w, h) = (w.max(320.0) as i32, h.max(320.0) as i32);
    flows::Geometry {
        x: ax + (aw - w) / 2,
        y: ay + (ah - h) / 2,
        width: w as u32,
        height: h as u32,
    }
}

struct Splash {
    window: SplashWindow,
    config: Config,
    target: flows::Target,
    geometry: flows::Geometry,
    cancel: Arc<AtomicBool>,
    worker: RefCell<Option<std::thread::JoinHandle<()>>>,
}

/// Do the work in the background: connect, unlock (PIN asked in the splash),
/// start scrcpy, then hand over to the scrcpy window
fn start_splash_worker(splash: &Rc<Splash>) {
    let window = &splash.window;
    window.set_state("progress".into());
    window.set_message("Connecting...".into());
    let weak = window.as_weak();
    let hwnd = hwnd_of(window.window());
    let geometry = splash.geometry;
    let config = splash.config.clone();
    let target = match &splash.target {
        flows::Target::App { package, name } => flows::Target::App {
            package: package.clone(),
            name: name.clone(),
        },
        flows::Target::PhoneScreen => flows::Target::PhoneScreen,
    };
    let cancel = splash.cancel.clone();
    let handle = std::thread::spawn(move || {
        let progress = {
            let weak = weak.clone();
            move |msg: &str| {
                let msg = SharedString::from(msg);
                let _ = weak.upgrade_in_event_loop(move |w| {
                    if w.get_state() == "progress" {
                        w.set_message(msg);
                    }
                });
            }
        };
        let ask = {
            let weak = weak.clone();
            move |error: Option<String>| {
                let (tx, rx) = std::sync::mpsc::channel();
                weak.upgrade_in_event_loop(move |w| {
                    PIN_TX.with(|cell| *cell.borrow_mut() = Some(tx));
                    w.set_pin_error(error.unwrap_or_default().into());
                    w.set_state("pin".into());
                    w.invoke_focus_pin();
                })
                .ok()?;
                rx.recv().ok().flatten()
            }
        };
        let on_window = {
            let weak = weak.clone();
            move |pid: u32| {
                // scrcpy opened exactly where the splash is: hide the splash,
                // it looks like it turned into the app
                procs::bring_to_front(pid);
                let _ = weak.upgrade_in_event_loop(|w| {
                    let _ = w.hide();
                });
            }
        };
        let unlocker = flows::Unlocker { ask_pin: &ask, hwnd };
        let result = flows::launch(&config, &target, geometry, &unlocker, &on_window, &progress, &cancel);
        let _ = weak.upgrade_in_event_loop(move |w| match result {
            Err(e) if !e.is_empty() => {
                w.set_state("error".into());
                w.set_message(e.into());
                let _ = w.show();
            }
            Err(_) => {
                let _ = slint::quit_event_loop();
            }
            Ok(()) => {}
        });
    });
    *splash.worker.borrow_mut() = Some(handle);
}

/// Make sure the splash client area is exactly where scrcpy will open (if the
/// window frame size was not predicted exactly)
fn align_splash(splash: &Splash) {
    let window = splash.window.window();
    let Some((cx, cy)) = hwnd_of(window).and_then(procs::client_origin) else {
        return;
    };
    let (dx, dy) = (splash.geometry.x - cx, splash.geometry.y - cy);
    if dx != 0 || dy != 0 {
        let pos = window.position();
        window.set_position(slint::PhysicalPosition::new(pos.x + dx, pos.y + dy));
    }
}

/// Open an app (Start menu shortcut, or the main window) or the phone screen:
/// a splash window appears immediately where the scrcpy window will be
fn run_splash(target: flows::Target) -> Result<(), slint::PlatformError> {
    let config = Config::load();
    let window = SplashWindow::new()?;
    window.set_phone_name(config.phone_name.clone().into());
    match &target {
        flows::Target::App { package, name } => {
            window.set_app_name(name.clone().into());
            window.set_initial(
                name.chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_default()
                    .into(),
            );
            let icon = phone::cached_apps()
                .into_iter()
                .find(|a| &a.package == package)
                .and_then(|a| load_icon(&a));
            if let Some(icon) = icon {
                window.set_app_icon(icon);
                window.set_has_icon(true);
            }
        }
        flows::Target::PhoneScreen => {
            window.set_app_name(config.phone_name.clone().into());
            if let Ok(icon) = Image::load_from_path(&procs::app_dir().join("icon.png")) {
                window.set_app_icon(icon);
                window.set_has_icon(true);
            } else {
                window.set_initial(config.phone_name.chars().next().unwrap_or('P').to_string().into());
            }
        }
    }
    let g = initial_geometry(&target);
    window.window().set_size(slint::PhysicalSize::new(g.width, g.height));
    let (x, y) = procs::outer_position_for_client(g.x, g.y);
    window.window().set_position(slint::PhysicalPosition::new(x, y));

    let splash = Rc::new(Splash {
        window,
        config,
        target,
        geometry: g,
        cancel: Arc::new(AtomicBool::new(false)),
        worker: RefCell::new(None),
    });

    let cancel_all = {
        let cancel = splash.cancel.clone();
        move || {
            cancel.store(true, Ordering::Relaxed);
            send_pin(None);
            let _ = slint::quit_event_loop();
        }
    };
    splash.window.on_cancel({
        let cancel_all = cancel_all.clone();
        move || cancel_all()
    });
    splash.window.window().on_close_requested({
        let cancel_all = cancel_all.clone();
        move || {
            cancel_all();
            slint::CloseRequestResponse::HideWindow
        }
    });
    splash.window.on_submit_pin({
        let weak = splash.window.as_weak();
        move || {
            let w = weak.unwrap();
            let pin = w.get_pin().to_string();
            if pin.is_empty() {
                return;
            }
            w.set_pin("".into());
            w.set_state("progress".into());
            w.set_message("Unlocking...".into());
            send_pin(Some(flows::PinAnswer {
                pin,
                remember: w.get_remember(),
            }));
        }
    });
    splash.window.on_retry({
        let splash = Rc::downgrade(&splash);
        move || {
            if let Some(splash) = splash.upgrade() {
                let finished = splash.worker.borrow().as_ref().map(|h| h.is_finished()).unwrap_or(true);
                if finished {
                    start_splash_worker(&splash);
                }
            }
        }
    });

    splash.window.show()?;
    // Start once the window is shown (its handle and position are needed)
    slint::Timer::single_shot(Duration::from_millis(30), {
        let splash = Rc::downgrade(&splash);
        move || {
            if let Some(splash) = splash.upgrade() {
                align_splash(&splash);
                start_splash_worker(&splash);
            }
        }
    });
    slint::run_event_loop()?;

    // The splash is hidden once scrcpy shows its window: let the worker finish
    // (it may lock the phone again or wake up the app display, which can take
    // several seconds), but do not wait forever
    if let Some(handle) = splash.worker.borrow_mut().take() {
        for _ in 0..1200 {
            if handle.is_finished() {
                let _ = handle.join();
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(())
}

/// Run the launcher itself again (app windows are opened by separate
/// processes, like from the Start menu)
fn spawn_self(args: &[&str]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    std::process::Command::new(exe)
        .args(args)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

struct State {
    config: Config,
    apps: Vec<App>,
    icons: HashMap<String, Image>,
    mics: Vec<Mic>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(s.borrow_mut().as_mut().expect("state initialized")))
}

fn config() -> Config {
    with_state(|s| s.config.clone())
}

fn set_message(ui: &MainWindow, msg: &str, error: bool) {
    ui.set_message(msg.into());
    ui.set_message_is_error(error);
}

/// Run a job in a background thread with the busy indicator, then `done` in
/// the UI thread. Errors are shown in the status bar.
fn run_job<T: Send + 'static>(
    ui: &MainWindow,
    job: impl FnOnce(&dyn Fn(&str)) -> Result<T, String> + Send + 'static,
    done: impl FnOnce(&MainWindow, T) + Send + 'static,
) {
    ui.set_busy(true);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let progress = {
            let weak = weak.clone();
            move |msg: &str| {
                let msg = msg.to_string();
                let _ = weak.upgrade_in_event_loop(move |ui| set_message(&ui, &msg, false));
            }
        };
        let result = job(&progress);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_busy(false);
            match result {
                Ok(value) => {
                    set_message(&ui, "", false);
                    done(&ui, value);
                }
                Err(e) if e.is_empty() => set_message(&ui, "", false),
                Err(e) => set_message(&ui, &e.replace('\n', "  "), true),
            }
        });
    });
}

fn load_icon(app: &App) -> Option<Image> {
    app.icon.as_ref().and_then(|p| Image::load_from_path(p).ok())
}

fn refresh_app_list(ui: &MainWindow) {
    let search = ui.get_search().to_lowercase();
    let show_system = ui.get_show_system();
    let rows: Vec<AppRow> = with_state(|s| {
        let config = s.config.clone();
        let State { apps, icons, .. } = s;
        apps.iter()
            .filter(|a| show_system || !a.system)
            .filter(|a| search.is_empty() || a.name.to_lowercase().contains(&search) || a.package.contains(&search))
            .map(|a| {
                let icon = icons
                    .entry(a.package.clone())
                    .or_insert_with(|| load_icon(a).unwrap_or_default())
                    .clone();
                AppRow {
                    name: a.name.clone().into(),
                    package: a.package.clone().into(),
                    has_icon: icon.size().width > 0,
                    initial: a
                        .name
                        .chars()
                        .next()
                        .map(|c| c.to_uppercase().to_string())
                        .unwrap_or_default()
                        .into(),
                    icon,
                    in_start: shortcuts::app_shortcut_path(&config, &a.name).exists(),
                }
            })
            .collect()
    });
    ui.set_app_total(with_state(|s| s.apps.len()) as i32);
    ui.set_apps(ModelRc::new(VecModel::from(rows)));
}

fn refresh_shortcut_flags(ui: &MainWindow) {
    let config = config();
    ui.set_call_shortcut_exists(shortcuts::call_shortcut_path(&config).exists());
    ui.set_launcher_shortcut_exists(shortcuts::launcher_shortcut_path(&config).exists());
    ui.set_installed(shortcuts::is_installed());
    ui.set_install_location(config::install_dir().display().to_string().into());
}

fn load_settings_into_ui(ui: &MainWindow) {
    let c = config();
    ui.set_phone_name(c.phone_name.clone().into());
    ui.set_set_phone_name(c.phone_name.clone().into());
    ui.set_set_dpi(c.dpi as i32);
    ui.set_set_app_args(c.app_args.clone().into());
    ui.set_set_call_args(c.call_args.clone().into());
    ui.set_set_relock(c.relock_after_unlock);
    ui.set_set_open_locked(c.open_locked_without_unlocking);
    ui.set_set_hello_locked(c.hello_for_locked_apps);
    ui.set_bt_off(c.bluetooth_off_during_calls);
    ui.set_hello_for_pin(c.hello_for_saved_pin);
    ui.set_pin_saved(secret::has_pin(&c.device_id));
}

fn update_mics(ui: &MainWindow, mut mics: Vec<Mic>) {
    let current = config().mic_source;
    if !current.is_empty() && !mics.iter().any(|m| m.source == current) {
        mics.insert(
            0,
            Mic {
                label: current.trim_start_matches("audio=").to_string(),
                source: current.clone(),
            },
        );
    }
    let index = mics
        .iter()
        .position(|m| m.source == current)
        .map(|i| i as i32)
        .unwrap_or(-1);
    let labels: Vec<SharedString> = mics.iter().map(|m| m.label.clone().into()).collect();
    ui.set_mics(ModelRc::new(VecModel::from(labels)));
    ui.set_mic_index(index);
    with_state(|s| s.mics = mics);
}

fn refresh_phone(ui: &MainWindow, force_restart: bool) {
    ui.set_connected(false);
    ui.set_phone_status(
        if force_restart {
            "Restarting adb..."
        } else {
            "Connecting..."
        }
        .into(),
    );
    let config = config();
    run_job(
        ui,
        move |_| {
            let serial = if force_restart {
                phone::reconnect(&config)?
            } else {
                phone::connect(&config)?
            };
            Ok(phone::device_info(&serial))
        },
        |ui, info| {
            ui.set_connected(true);
            ui.set_phone_status("Connected".into());
            let changed = with_state(|s| {
                let mut changed = false;
                if s.config.device_id.is_empty() && !info.serial_no.is_empty() {
                    s.config.device_id = info.serial_no.clone();
                    changed = true;
                }
                if s.config.phone_name == Config::default().phone_name && !info.model.is_empty() {
                    s.config.phone_name = info.model.clone();
                    changed = true;
                }
                if changed {
                    let _ = s.config.save();
                }
                changed
            });
            if changed {
                load_settings_into_ui(ui);
            }
            if with_state(|s| s.apps.is_empty()) {
                load_apps(ui);
            }
        },
    );
}

fn load_apps(ui: &MainWindow) {
    let config = config();
    run_job(
        ui,
        move |progress| {
            progress("Loading the phone apps (this can take a moment)...");
            let serial = phone::connect(&config)?;
            phone::export_apps(&serial)
        },
        |ui, apps| {
            with_state(|s| {
                s.apps = apps;
                s.icons.clear();
            });
            refresh_app_list(ui);
        },
    );
}

fn find_app(package: &str) -> Option<App> {
    with_state(|s| s.apps.iter().find(|a| a.package == package).cloned())
}

fn run_main(start_call: bool) -> Result<(), slint::PlatformError> {
    let ui = MainWindow::new()?;
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            config: Config::load(),
            apps: phone::cached_apps(),
            icons: HashMap::new(),
            mics: Vec::new(),
        })
    });
    let call: Arc<Mutex<Option<CallSession>>> = Arc::new(Mutex::new(None));

    // Shortcuts created by older versions lack their AppUserModelID
    const SHORTCUTS_VERSION: u32 = 1;
    if config().shortcuts_version < SHORTCUTS_VERSION {
        recreate_shortcuts();
        with_state(|s| {
            s.config.shortcuts_version = SHORTCUTS_VERSION;
            let _ = s.config.save();
        });
    }

    load_settings_into_ui(&ui);
    refresh_shortcut_flags(&ui);
    refresh_app_list(&ui);
    update_mics(&ui, Vec::new());

    ui.on_refresh_phone({
        let weak = ui.as_weak();
        move || refresh_phone(&weak.unwrap(), true)
    });
    ui.on_load_apps({
        let weak = ui.as_weak();
        move || load_apps(&weak.unwrap())
    });
    ui.on_filter_changed({
        let weak = ui.as_weak();
        move || refresh_app_list(&weak.unwrap())
    });
    ui.on_open_app({
        let weak = ui.as_weak();
        move |package| {
            let ui = weak.unwrap();
            let Some(app) = find_app(&package) else { return };
            match spawn_self(&["--open-app", &app.package, "--name", &app.name]) {
                Ok(()) => set_message(&ui, &format!("Opening {}...", app.name), false),
                Err(e) => set_message(&ui, &e, true),
            }
        }
    });
    ui.on_toggle_app_shortcut({
        let weak = ui.as_weak();
        move |package| {
            let ui = weak.unwrap();
            let Some(app) = find_app(&package) else { return };
            let config = config();
            let path = shortcuts::app_shortcut_path(&config, &app.name);
            let result = if path.exists() {
                shortcuts::remove(&path).map(|_| format!("Removed {} from the Start menu", app.name))
            } else {
                shortcuts::add_app(&config, &app).map(|_| format!("Added {} to the Start menu", app.name))
            };
            match result {
                Ok(msg) => set_message(&ui, &msg, false),
                Err(e) => set_message(&ui, &format!("Could not update the shortcut: {e}"), true),
            }
            refresh_app_list(&ui);
        }
    });
    ui.on_mirror_phone({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            match spawn_self(&["--phone-screen"]) {
                Ok(()) => set_message(&ui, "Opening the phone screen...", false),
                Err(e) => set_message(&ui, &e, true),
            }
        }
    });

    // Call audio
    ui.on_refresh_mics({
        let weak = ui.as_weak();
        move || {
            run_job(
                &weak.unwrap(),
                |_| Ok(phone::list_mics()),
                |ui, mics| {
                    if mics.is_empty() {
                        set_message(ui, "No microphone found", true);
                    }
                    update_mics(ui, mics);
                },
            );
        }
    });
    ui.on_mic_changed({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            let index = ui.get_mic_index();
            with_state(|s| {
                if let Some(mic) = s.mics.get(index as usize) {
                    s.config.mic_source = mic.source.clone();
                    let _ = s.config.save();
                }
            });
        }
    });
    ui.on_bt_changed({
        let weak = ui.as_weak();
        move || {
            let value = weak.unwrap().get_bt_off();
            with_state(|s| {
                s.config.bluetooth_off_during_calls = value;
                let _ = s.config.save();
            });
        }
    });
    ui.on_toggle_call({
        let weak = ui.as_weak();
        let call = call.clone();
        move || toggle_call(&weak.unwrap(), &call)
    });
    ui.on_toggle_call_shortcut({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            let config = config();
            let path = shortcuts::call_shortcut_path(&config);
            let result = if path.exists() {
                shortcuts::remove(&path)
            } else {
                shortcuts::add_call_audio(&config)
            };
            if let Err(e) = result {
                set_message(&ui, &format!("Could not update the shortcut: {e}"), true);
            }
            refresh_shortcut_flags(&ui);
        }
    });

    // Settings
    ui.on_save_settings({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            let name = ui.get_set_phone_name().trim().to_string();
            with_state(|s| {
                if !name.is_empty() {
                    s.config.phone_name = name;
                }
                s.config.dpi = ui.get_set_dpi().max(80) as u32;
                s.config.app_args = ui.get_set_app_args().to_string();
                s.config.call_args = ui.get_set_call_args().to_string();
                s.config.relock_after_unlock = ui.get_set_relock();
                s.config.open_locked_without_unlocking = ui.get_set_open_locked();
                s.config.hello_for_locked_apps = ui.get_set_hello_locked();
            });
            match with_state(|s| s.config.save()) {
                Ok(()) => set_message(&ui, "Settings saved", false),
                Err(e) => set_message(&ui, &format!("Could not save the settings: {e}"), true),
            }
            load_settings_into_ui(&ui);
            refresh_shortcut_flags(&ui);
            refresh_app_list(&ui);
        }
    });
    ui.on_install({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            match shortcuts::install() {
                Ok(exe) => {
                    recreate_shortcuts();
                    let _ = std::process::Command::new(exe).spawn();
                    let _ = slint::quit_event_loop();
                }
                Err(e) => set_message(&ui, &e.replace('\n', "  "), true),
            }
        }
    });
    ui.on_toggle_launcher_shortcut({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            let config = config();
            let path = shortcuts::launcher_shortcut_path(&config);
            let result = if path.exists() {
                shortcuts::remove(&path)
            } else {
                shortcuts::add_launcher(&config)
            };
            if let Err(e) = result {
                set_message(&ui, &format!("Could not update the shortcut: {e}"), true);
            }
            refresh_shortcut_flags(&ui);
        }
    });

    // Phone PIN
    ui.on_save_pin({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            let pin = ui.get_set_pin().to_string();
            ui.set_set_pin("".into());
            if pin.is_empty() {
                return;
            }
            match secret::save_pin(&config().device_id, &pin) {
                Ok(()) => set_message(&ui, "PIN saved (it is checked the next time it is used)", false),
                Err(e) => set_message(&ui, &e, true),
            }
            load_settings_into_ui(&ui);
        }
    });
    ui.on_forget_pin({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            secret::forget_pin(&config().device_id);
            set_message(&ui, "Saved PIN removed", false);
            load_settings_into_ui(&ui);
        }
    });
    ui.on_hello_changed({
        let weak = ui.as_weak();
        move || {
            let value = weak.unwrap().get_hello_for_pin();
            with_state(|s| {
                s.config.hello_for_saved_pin = value;
                let _ = s.config.save();
            });
        }
    });

    // Detect when call audio stops by itself (phone disconnected, etc.)
    let monitor = slint::Timer::default();
    monitor.start(slint::TimerMode::Repeated, Duration::from_secs(1), {
        let weak = ui.as_weak();
        let call = call.clone();
        move || check_call(&weak, &call)
    });

    // Initial state
    refresh_phone(&ui, false);
    {
        let weak = ui.as_weak();
        run_job(
            &ui,
            |_| Ok(phone::list_mics()),
            move |ui, mics| {
                update_mics(ui, mics);
                if start_call {
                    ui.set_page(1);
                    if let Some(ui) = weak.upgrade() {
                        ui.invoke_toggle_call();
                    }
                }
            },
        );
    }
    if start_call {
        ui.set_page(1);
    }
    if let Some(page) = std::env::var("SCRCPY_LAUNCHER_PAGE").ok().and_then(|p| p.parse().ok()) {
        ui.set_page(page); // development: screenshots
    }

    ui.run()?;

    // Window closed: stop call audio (and turn the phone Bluetooth back on)
    if let Some(mut session) = call.lock().unwrap().take() {
        let _ = session.stop();
    }
    Ok(())
}

fn toggle_call(ui: &MainWindow, call: &Arc<Mutex<Option<CallSession>>>) {
    let running = call.lock().unwrap().is_some();
    let call = call.clone();
    if running {
        run_job(
            ui,
            move |progress| {
                progress("Stopping call audio...");
                match call.lock().unwrap().take() {
                    Some(mut session) => session.stop(),
                    None => Ok(()),
                }
            },
            |ui, _| {
                ui.set_call_running(false);
                ui.set_call_status("Start it before or during a call".into());
            },
        );
    } else {
        let config = config();
        let mic = with_state(|s| {
            s.mics
                .iter()
                .find(|m| m.source == s.config.mic_source)
                .map(|m| m.label.clone())
        })
        .unwrap_or_else(|| config.mic_source.clone());
        run_job(
            ui,
            move |progress| {
                let session = CallSession::start(&config, progress)?;
                *call.lock().unwrap() = Some(session);
                Ok(config.bluetooth_off_during_calls)
            },
            move |ui, bt_off| {
                ui.set_call_running(true);
                let mut status = format!("Microphone: {mic}");
                if bt_off {
                    status.push_str(" · phone Bluetooth off");
                }
                ui.set_call_status(status.into());
            },
        );
    }
}

fn check_call(weak: &Weak<MainWindow>, call: &Arc<Mutex<Option<CallSession>>>) {
    let Some(ui) = weak.upgrade() else { return };
    if !ui.get_call_running() || ui.get_busy() {
        return;
    }
    let stopped = {
        let mut guard = call.lock().unwrap();
        let exited = guard.as_mut().map(|session| !session.is_running()).unwrap_or(false);
        if exited {
            guard.take()
        } else {
            None
        }
    };
    if let Some(mut session) = stopped {
        let tail = session.log_tail();
        ui.set_call_running(false);
        ui.set_call_status("Start it before or during a call".into());
        run_job(
            &ui,
            move |_| session.stop().map(|_| tail),
            |ui, tail| {
                set_message(ui, &format!("Call audio stopped: {}", tail.replace('\n', "  ")), true);
            },
        );
    }
}

/// After installing, point the existing shortcuts to the installed launcher
fn recreate_shortcuts() {
    let config = config();
    let apps = with_state(|s| s.apps.clone());
    for app in &apps {
        if shortcuts::app_shortcut_path(&config, &app.name).exists() {
            let _ = shortcuts::add_app(&config, app);
        }
    }
    if shortcuts::call_shortcut_path(&config).exists() {
        let _ = shortcuts::add_call_audio(&config);
    }
    if shortcuts::launcher_shortcut_path(&config).exists() {
        let _ = shortcuts::add_launcher(&config);
    }
}
