// No console window on Windows
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adb_server;
mod config;
mod flows;
mod indicator;
mod instance;
mod phone;
mod procs;
mod shortcuts;
mod tray;

use config::Config;
use flows::CallSession;
use phone::{App, Mic};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel, Weak};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

slint::include_modules!();

enum Mode {
    Main { start_call: bool, in_tray: bool },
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
        in_tray: args.iter().any(|a| a == "--tray"),
    }
}

fn main() -> Result<(), slint::PlatformError> {
    config::migrate_old_folders();
    match parse_args() {
        Mode::Launch(target) => run_splash(target),
        Mode::Main { start_call, in_tray } => run_main(start_call, in_tray),
    }
}

/// Native handle of a shown window
fn hwnd_of(window: &slint::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = window.window_handle();
    let raw = handle.window_handle().ok()?.as_raw();
    match raw {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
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

/// Do the work in the background: connect, start scrcpy, then hand over to the scrcpy window
fn start_splash_worker(splash: &Rc<Splash>) {
    let window = &splash.window;
    window.set_state("progress".into());
    window.set_message("Connecting...".into());
    let weak = window.as_weak();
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
        let result = flows::launch(&config, &target, geometry, &on_window, &progress, &cancel);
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
            // For the "Recently used" order of the app list
            config::record_opened(package);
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
    /// Latest feedback per slot (so a timer only clears its own feedback)
    feedback_generation: HashMap<Slot, u64>,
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

/// Where the feedback about an action is shown: next to the control that
/// started it
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Slot {
    /// Not shown (the job reports its outcome itself)
    Quiet,
    Phone,
    PhoneScreen,
    Apps,
    Call,
    Mics,
    CallShortcut,
    Save,
    Setup,
    Install,
    Adb,
    /// The Open button of an app row (by package): also shows the outcome of
    /// the row's menu actions
    Open(String),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum FbState {
    None = 0,
    Busy = 1,
    Done = 2,
    Error = 3,
}

/// How long a confirmation ("Saved") stays
const DONE_FEEDBACK: Duration = Duration::from_secs(2);
/// How long "Opening..." stays: the app window is opened by another process,
/// which shows its own progress (splash window)
const OPENING_FEEDBACK: Duration = Duration::from_secs(3);

fn set_feedback(ui: &MainWindow, slot: &Slot, state: FbState, text: &str) {
    // Call audio started from the tray (or stopped by itself): show why
    if state == FbState::Error && matches!(slot, Slot::Call) && !ui.window().is_visible() {
        ui.set_page(1);
        show_window(ui);
    }
    with_state(|s| *s.feedback_generation.entry(slot.clone()).or_default() += 1);
    let fb = Fb {
        state: state as i32,
        text: text.replace('\n', "  ").into(),
    };
    match slot {
        Slot::Quiet => {}
        Slot::Phone => {
            if state == FbState::Error {
                ui.set_phone_status("Not connected".into());
            }
            ui.set_fb_phone(fb)
        }
        Slot::PhoneScreen => ui.set_fb_phone_screen(fb),
        Slot::Apps => ui.set_fb_apps(fb),
        Slot::Call => ui.set_fb_call(fb),
        Slot::Mics => ui.set_fb_mics(fb),
        Slot::CallShortcut => ui.set_fb_call_shortcut(fb),
        Slot::Save => ui.set_fb_save(fb),
        Slot::Setup => ui.set_fb_setup(fb),
        Slot::Install => ui.set_fb_install(fb),
        Slot::Adb => ui.set_fb_adb(fb),
        Slot::Open(package) => {
            update_app_row(ui, package, |row| {
                row.open_state = if state == FbState::Error { 0 } else { state as i32 };
                // Button label while busy or done ("Opening..." / "Opened" if empty)
                match state {
                    FbState::Busy => row.busy_text = fb.text.clone(),
                    FbState::Done => row.done_text = fb.text.clone(),
                    _ => {}
                }
                // A new action on the row replaces its previous error
                row.error = if state == FbState::Error { fb.text.clone() } else { SharedString::new() };
            });
        }
    }
}

/// Show feedback for a while, then clear it (unless newer feedback replaced
/// it meanwhile)
fn flash_feedback(ui: &MainWindow, slot: Slot, state: FbState, text: &str, duration: Duration) {
    set_feedback(ui, &slot, state, text);
    let generation = with_state(|s| s.feedback_generation[&slot]);
    let weak = ui.as_weak();
    slint::Timer::single_shot(duration, move || {
        let Some(ui) = weak.upgrade() else { return };
        if with_state(|s| s.feedback_generation.get(&slot) == Some(&generation)) {
            set_feedback(&ui, &slot, FbState::None, "");
        }
    });
}

fn update_app_row(ui: &MainWindow, package: &str, f: impl FnOnce(&mut AppRow)) {
    let model = ui.get_apps();
    for i in 0..model.row_count() {
        if let Some(mut row) = model.row_data(i) {
            if row.package == package {
                f(&mut row);
                model.set_row_data(i, row);
                return;
            }
        }
    }
}

/// Run a job in a background thread, then `done` in the UI thread. Its
/// progress and errors are shown at `slot`.
fn run_job<T: Send + 'static>(
    ui: &MainWindow,
    slot: Slot,
    job: impl FnOnce(&dyn Fn(&str)) -> Result<T, String> + Send + 'static,
    done: impl FnOnce(&MainWindow, T) + Send + 'static,
) {
    ui.set_busy(true);
    set_feedback(ui, &slot, FbState::Busy, "");
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let progress = {
            let weak = weak.clone();
            let slot = slot.clone();
            move |msg: &str| {
                let msg = msg.to_string();
                let slot = slot.clone();
                let _ = weak.upgrade_in_event_loop(move |ui| set_feedback(&ui, &slot, FbState::Busy, &msg));
            }
        };
        let result = job(&progress);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_busy(false);
            match result {
                Ok(value) => {
                    set_feedback(&ui, &slot, FbState::None, "");
                    done(&ui, value);
                }
                Err(e) if e.is_empty() => set_feedback(&ui, &slot, FbState::None, ""),
                Err(e) => set_feedback(&ui, &slot, FbState::Error, &e),
            }
        });
    });
}

fn load_icon(app: &App) -> Option<Image> {
    app.icon.as_ref().and_then(|p| Image::load_from_path(p).ok())
}

fn refresh_app_list(ui: &MainWindow) {
    let search = ui.get_search().to_lowercase();
    let recent = config::load_recent();
    let rows: Vec<AppRow> = with_state(|s| {
        let config = s.config.clone();
        let State { apps, icons, .. } = s;
        let mut shown: Vec<&App> = apps
            .iter()
            .filter(|a| config.show_system || !a.system)
            .filter(|a| config.show_hidden || !config.hidden.contains(&a.package))
            .filter(|a| search.is_empty() || a.name.to_lowercase().contains(&search) || a.package.contains(&search))
            .collect();
        shown.sort_by_cached_key(|a| a.name.to_lowercase());
        if config.sort == "recent" {
            // Stable: apps never opened stay in name order, after the others
            shown.sort_by_key(|a| std::cmp::Reverse(recent.get(&a.package).copied().unwrap_or(0)));
        }
        let (favourites, others): (Vec<&App>, Vec<&App>) =
            shown.into_iter().partition(|a| config.favourites.contains(&a.package));
        let mut row = |a: &App| {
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
                favourite: config.favourites.contains(&a.package),
                hidden: config.hidden.contains(&a.package),
                ..Default::default()
            }
        };
        let header = |text: &str| AppRow {
            header: text.into(),
            ..Default::default()
        };
        let mut rows = Vec::new();
        if !favourites.is_empty() {
            rows.push(header("Favourites"));
            rows.extend(favourites.into_iter().map(&mut row));
            if !others.is_empty() {
                rows.push(header("All apps"));
            }
        }
        rows.extend(others.into_iter().map(&mut row));
        rows
    });
    ui.set_app_total(with_state(|s| s.apps.len()) as i32);
    ui.set_apps(ModelRc::new(VecModel::from(rows)));
}

/// Add or remove a package from a list of the settings (favourites, hidden)
fn toggle_in(list: &mut Vec<String>, package: &str) {
    if let Some(i) = list.iter().position(|p| p == package) {
        list.remove(i);
    } else {
        list.push(package.to_string());
    }
}

fn app_action(ui: &MainWindow, package: &str, action: &str) {
    let Some(app) = find_app(package) else { return };
    let slot = Slot::Open(app.package.clone());
    match action {
        "favourite" | "hide" => {
            let saved = with_state(|s| {
                let list = if action == "favourite" { &mut s.config.favourites } else { &mut s.config.hidden };
                toggle_in(list, package);
                s.config.save()
            });
            refresh_app_list(ui);
            if let Err(e) = saved {
                set_feedback(ui, &slot, FbState::Error, &format!("Could not save the settings: {e}"));
            }
        }
        "start" => {
            let config = config();
            let path = shortcuts::app_shortcut_path(&config, &app.name);
            let result = if path.exists() {
                shortcuts::remove(&path)
            } else {
                shortcuts::add_app(&config, &app)
            };
            let in_start = path.exists();
            update_app_row(ui, package, |row| row.in_start = in_start);
            match result {
                Ok(_) => {
                    let done = if in_start { "Added to Start" } else { "Removed from Start" };
                    flash_feedback(ui, slot, FbState::Done, done, DONE_FEEDBACK);
                }
                Err(e) => set_feedback(ui, &slot, FbState::Error, &format!("Could not update the shortcut: {e}")),
            }
        }
        "force-stop" => {
            set_feedback(ui, &slot, FbState::Busy, "Stopping...");
            let config = config();
            let weak = ui.as_weak();
            let package = package.to_string();
            std::thread::spawn(move || {
                let result = phone::connect(&config).and_then(|serial| phone::force_stop(&serial, &package));
                let _ = weak.upgrade_in_event_loop(move |ui| match result {
                    Ok(()) => flash_feedback(&ui, slot, FbState::Done, "Stopped", DONE_FEEDBACK),
                    Err(e) => set_feedback(&ui, &slot, FbState::Error, &e),
                });
            });
        }
        _ => {}
    }
}

/// Show the phone battery (run in the background: adb can be slow)
fn update_battery(ui: &MainWindow) {
    let config = config();
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let battery = phone::find_phone(&config).and_then(|serial| phone::battery(&serial));
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_battery_level(battery.as_ref().map(|b| b.level).unwrap_or(-1));
            ui.set_battery_charging(battery.map(|b| b.charging).unwrap_or(false));
        });
    });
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
    ui.set_stop_adb_on_close(c.stop_adb_on_close);
    ui.set_start_with_windows(c.start_with_windows);
    ui.set_phone_indicator(c.phone_indicator);
    ui.set_show_system(c.show_system);
    ui.set_show_hidden(c.show_hidden);
    ui.set_sort(if c.sort == "recent" { 1 } else { 0 });
    ui.set_bt_off(c.bluetooth_off_during_calls);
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
        Slot::Phone,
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
            update_battery(ui);
            ui.set_app_display_setup(info.app_display_setup);
            let old = with_state(|s| s.config.clone());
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
                let _ = phone_renamed(&old);
                load_settings_into_ui(ui);
                refresh_shortcut_flags(ui);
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
        Slot::Apps,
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

/// Show the main window (from the tray) and bring it to the front
fn show_window(ui: &MainWindow) {
    let _ = ui.show();
    if let Some(hwnd) = hwnd_of(ui.window()) {
        procs::activate(hwnd);
    }
}

/// "Pixel 9 · 82% · Connected", for the tray
fn phone_summary(ui: &MainWindow) -> String {
    let name = ui.get_phone_name();
    if !ui.get_connected() {
        return format!("{name} · {}", ui.get_phone_status());
    }
    match ui.get_battery_level() {
        level if level >= 0 => format!("{name} · {level}% · Connected"),
        _ => format!("{name} · Connected"),
    }
}

fn tray_action(ui: &MainWindow, action: tray::Action) {
    match action {
        tray::Action::Show => show_window(ui),
        tray::Action::Reconnect => refresh_phone(ui, true),
        tray::Action::ToggleCall => {
            if !ui.get_busy() {
                ui.invoke_toggle_call();
            }
        }
        tray::Action::KillAdb => ui.invoke_kill_adb_server(),
        tray::Action::Exit => {
            let _ = slint::quit_event_loop();
        }
    }
}

/// Glassway was started again while running
fn instance_request(ui: &MainWindow, request: instance::Request) {
    show_window(ui);
    if let instance::Request::CallAudio = request {
        ui.set_page(1);
        if !ui.get_call_running() && !ui.get_busy() {
            ui.invoke_toggle_call();
        }
    }
}

thread_local! {
    /// Started after exiting (the installed copy, after installing)
    static RESTART: RefCell<Option<std::path::PathBuf>> = const { RefCell::new(None) };
}

fn run_main(start_call: bool, in_tray: bool) -> Result<(), slint::PlatformError> {
    let Some(mut instance) = instance::acquire() else {
        // Already running (in the tray): show it, unless starting with Windows
        if !in_tray {
            instance::send(if start_call {
                instance::Request::CallAudio
            } else {
                instance::Request::Show
            });
        }
        return Ok(());
    };
    let ui = MainWindow::new()?;
    adb_server::forget_if_stopped();
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            config: Config::load(),
            apps: phone::cached_apps(),
            icons: HashMap::new(),
            mics: Vec::new(),
            feedback_generation: HashMap::new(),
        })
    });
    let call: Arc<Mutex<Option<CallSession>>> = Arc::new(Mutex::new(None));

    // Version 1: AppUserModelIDs. Version 2: renamed to Glassway (the
    // launcher shortcut, the AppUserModelIDs and the installed copy)
    const SHORTCUTS_VERSION: u32 = 2;
    if config().shortcuts_version < SHORTCUTS_VERSION {
        recreate_shortcuts();
        with_state(|s| {
            s.config.shortcuts_version = SHORTCUTS_VERSION;
            let _ = s.config.save();
        });
    }

    let _ = shortcuts::set_start_with_windows(config().start_with_windows);

    load_settings_into_ui(&ui);
    refresh_shortcut_flags(&ui);
    refresh_app_list(&ui);
    update_mics(&ui, Vec::new());

    // Tray icon: closing the window keeps Glassway running there
    let tray = {
        let weak = ui.as_weak();
        tray::create(move |action| {
            let _ = weak.upgrade_in_event_loop(move |ui| tray_action(&ui, action));
        })
    }
    .ok()
    .map(Rc::new);
    if tray.is_none() {
        ui.window().on_close_requested(|| {
            let _ = slint::quit_event_loop();
            slint::CloseRequestResponse::HideWindow
        });
    }
    {
        let weak = ui.as_weak();
        instance.listen(move |request| {
            let _ = weak.upgrade_in_event_loop(move |ui| instance_request(&ui, request));
        });
    }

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
            let slot = Slot::Open(app.package.clone());
            match spawn_self(&["--open-app", &app.package, "--name", &app.name]) {
                Ok(()) => flash_feedback(&ui, slot, FbState::Busy, "", OPENING_FEEDBACK),
                Err(e) => set_feedback(&ui, &slot, FbState::Error, &format!("Could not open {}: {e}", app.name)),
            }
        }
    });
    ui.on_app_action({
        let weak = ui.as_weak();
        move |package, action| app_action(&weak.unwrap(), &package, &action)
    });
    ui.on_toggle_filter({
        let weak = ui.as_weak();
        move |which| {
            let ui = weak.unwrap();
            let _ = with_state(|s| {
                match which.as_str() {
                    "system" => s.config.show_system = !s.config.show_system,
                    _ => s.config.show_hidden = !s.config.show_hidden,
                }
                s.config.save()
            });
            load_settings_into_ui(&ui);
            refresh_app_list(&ui);
        }
    });
    ui.on_set_sort({
        let weak = ui.as_weak();
        move |sort| {
            let ui = weak.unwrap();
            let _ = with_state(|s| {
                s.config.sort = if sort == 1 { "recent" } else { "name" }.into();
                s.config.save()
            });
            load_settings_into_ui(&ui);
            refresh_app_list(&ui);
        }
    });
    ui.on_mirror_phone({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            match spawn_self(&["--phone-screen"]) {
                Ok(()) => flash_feedback(&ui, Slot::PhoneScreen, FbState::Busy, "", OPENING_FEEDBACK),
                Err(e) => set_feedback(&ui, &Slot::PhoneScreen, FbState::Error, &format!("Could not open the phone screen: {e}")),
            }
        }
    });

    // Call audio
    ui.on_refresh_mics({
        let weak = ui.as_weak();
        move || {
            run_job(
                &weak.unwrap(),
                Slot::Mics,
                |_| Ok(phone::list_mics()),
                |ui, mics| {
                    if mics.is_empty() {
                        set_feedback(ui, &Slot::Mics, FbState::Error, "No microphone found");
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
            refresh_shortcut_flags(&ui);
            match result {
                Ok(_) => flash_feedback(&ui, Slot::CallShortcut, FbState::Done, "", DONE_FEEDBACK),
                Err(e) => set_feedback(&ui, &Slot::CallShortcut, FbState::Error, &format!("Could not update the shortcut: {e}")),
            }
        }
    });

    // Settings
    ui.on_save_settings({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            let name = ui.get_set_phone_name().trim().to_string();
            let old = config();
            with_state(|s| {
                if !name.is_empty() {
                    s.config.phone_name = name;
                }
                s.config.dpi = ui.get_set_dpi().max(80) as u32;
                s.config.app_args = ui.get_set_app_args().to_string();
                s.config.call_args = ui.get_set_call_args().to_string();
            });
            let saved = with_state(|s| s.config.save()).map_err(|e| format!("Could not save the settings: {e}"));
            match saved.and_then(|()| phone_renamed(&old)) {
                Ok(()) => flash_feedback(&ui, Slot::Save, FbState::Done, "", DONE_FEEDBACK),
                Err(e) => set_feedback(&ui, &Slot::Save, FbState::Error, &e),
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
                    // Started once this instance has exited (one at a time)
                    RESTART.with(|r| *r.borrow_mut() = Some(exe));
                    let _ = slint::quit_event_loop();
                }
                Err(e) => set_feedback(&ui, &Slot::Install, FbState::Error, &e),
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
            refresh_shortcut_flags(&ui);
            match result {
                Ok(_) => flash_feedback(&ui, Slot::Install, FbState::Done, "", DONE_FEEDBACK),
                Err(e) => set_feedback(&ui, &Slot::Install, FbState::Error, &format!("Could not update the shortcut: {e}")),
            }
        }
    });

    // adb server
    ui.on_kill_adb_server({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            set_feedback(&ui, &Slot::Adb, FbState::Busy, "");
            let weak = ui.as_weak();
            std::thread::spawn(move || {
                adb_server::kill();
                let stopped = !adb_server::is_running();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    if stopped {
                        ui.set_connected(false);
                        ui.set_phone_status("adb server stopped".into());
                        ui.set_battery_level(-1);
                        flash_feedback(&ui, Slot::Adb, FbState::Done, "", DONE_FEEDBACK);
                    } else {
                        set_feedback(&ui, &Slot::Adb, FbState::Error, "The adb server is still running");
                    }
                });
            });
        }
    });
    ui.on_start_with_windows_changed({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            let value = ui.get_start_with_windows();
            with_state(|s| {
                s.config.start_with_windows = value;
                let _ = s.config.save();
            });
            if let Err(e) = shortcuts::set_start_with_windows(value) {
                set_feedback(&ui, &Slot::Install, FbState::Error, &e);
            }
        }
    });
    let indicator = Rc::new(RefCell::new(indicator::Indicator::default()));
    ui.on_phone_indicator_changed({
        let weak = ui.as_weak();
        let indicator = indicator.clone();
        move || {
            let ui = weak.unwrap();
            let value = ui.get_phone_indicator();
            with_state(|s| {
                s.config.phone_indicator = value;
                let _ = s.config.save();
            });
            let status = indicator.borrow_mut().tick(value, &config());
            ui.set_phone_indicator_status(status.into());
        }
    });
    ui.on_stop_adb_on_close_changed({
        let weak = ui.as_weak();
        move || {
            let value = weak.unwrap().get_stop_adb_on_close();
            with_state(|s| {
                s.config.stop_adb_on_close = value;
                let _ = s.config.save();
            });
        }
    });

    // App displays on a virtual device (with their own power state)
    ui.on_set_up_app_displays({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            let config = config();
            run_job(
                &ui,
                Slot::Setup,
                move |progress| {
                    progress("Setting up the phone...");
                    let serial = phone::connect(&config)?;
                    phone::set_up_app_displays(&serial)
                },
                |ui, ()| ui.set_app_display_setup(true),
            );
        }
    });
    ui.on_remove_app_display_setup({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            let config = config();
            run_job(
                &ui,
                Slot::Setup,
                move |progress| {
                    progress("Removing the setup from the phone...");
                    let serial = phone::connect(&config)?;
                    phone::remove_app_display_setup(&serial)
                },
                |ui, ()| ui.set_app_display_setup(false),
            );
        }
    });

    // Keep the battery level up to date
    let battery_timer = slint::Timer::default();
    battery_timer.start(slint::TimerMode::Repeated, Duration::from_secs(60), {
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_connected() {
                    update_battery(&ui);
                }
            }
        }
    });

    // Detect when call audio stops by itself (phone disconnected, etc.)
    let monitor = slint::Timer::default();
    monitor.start(slint::TimerMode::Repeated, Duration::from_secs(1), {
        let weak = ui.as_weak();
        let call = call.clone();
        let tray = tray.clone();
        let indicator = indicator.clone();
        move || {
            check_call(&weak, &call);
            if let (Some(tray), Some(ui)) = (&tray, weak.upgrade()) {
                tray.update(&phone_summary(&ui), ui.get_call_running());
            }
            let config = config();
            let status = indicator.borrow_mut().tick(config.phone_indicator, &config);
            if let Some(ui) = weak.upgrade() {
                ui.set_phone_indicator_status(status.into());
            }
        }
    });

    // Initial state
    refresh_phone(&ui, false);
    {
        let weak = ui.as_weak();
        run_job(
            &ui,
            Slot::Mics,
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
    if let Some(page) = std::env::var("GLASSWAY_PAGE").ok().and_then(|p| p.parse().ok()) {
        ui.set_page(page); // development: screenshots
    }

    // Starting with Windows: in the tray only (if there is one)
    if !in_tray || tray.is_none() {
        ui.show()?;
    }
    slint::run_event_loop_until_quit()?;

    // Exit: stop call audio (and turn the phone Bluetooth back on)
    let _ = ui.hide();
    drop(tray);
    indicator.borrow_mut().stop();
    if let Some(mut session) = call.lock().unwrap().take() {
        let _ = session.stop();
    }
    if config().stop_adb_on_close {
        adb_server::stop_if_ours();
    }
    drop(instance);
    if let Some(exe) = RESTART.with(|r| r.borrow_mut().take()) {
        let _ = std::process::Command::new(exe).spawn();
    }
    Ok(())
}

fn toggle_call(ui: &MainWindow, call: &Arc<Mutex<Option<CallSession>>>) {
    let running = call.lock().unwrap().is_some();
    let call = call.clone();
    if running {
        run_job(
            ui,
            Slot::Call,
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
            Slot::Call,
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
            Slot::Quiet,
            move |_| session.stop().map(|_| tail),
            |ui, tail| {
                set_feedback(ui, &Slot::Call, FbState::Error, &format!("Call audio stopped: {tail}"));
            },
        );
    }
}

/// Moves the Start menu shortcuts if the phone's name changed from `old`'s,
/// so that they keep ending with " (<phone name>)"
fn phone_renamed(old: &Config) -> Result<(), String> {
    let new = config();
    if old.phone_name == new.phone_name {
        return Ok(());
    }
    shortcuts::rename_phone(old, &new)?;
    recreate_shortcuts();
    Ok(())
}

/// After installing, point the existing shortcuts to the installed launcher
fn recreate_shortcuts() {
    let config = config();
    // Named after the phone alone before Glassway: "Glassway (<phone>)" now
    let old_launcher = shortcuts::old_launcher_shortcut_path(&config);
    if old_launcher.exists() && shortcuts::remove(&old_launcher).is_ok() {
        let _ = shortcuts::add_launcher(&config);
    }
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
