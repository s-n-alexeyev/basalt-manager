//! Entry point: single-instance lock, config + i18n load, then the tray event
//! loop. The tray runs on the main thread; dialogs open on their own threads.
//!
//! Built as a GUI-subsystem process on Windows (`windows_subsystem`): a tray
//! app must not pop a console window when launched from Explorer, and the
//! hidden UAC install worker must not flash one. Consequently diagnostics go
//! through [`warn`], which tolerates the missing stderr handle.

#![windows_subsystem = "windows"]

use std::sync::mpsc::{Receiver, channel};

use tray_icon::menu::{Menu, MenuEvent, MenuItemBuilder, MenuId, PredefinedMenuItem};
use tray_icon::{Icon, TrayIconBuilder, TrayIconEvent};

use basalt_manager::{config, i18n, icon, lock, paths, service, sudo, ui, util};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // UAC elevation worker (Windows-only): performs a privileged install step
    // (launched hidden via `ShellExecuteW runas`) and exits. Must run before
    // the single-instance lock so an already-running manager does not block it.
    #[cfg(windows)]
    if let Some(pos) = args.iter().position(|a| a == "--uac-install-worker") {
        match args.get(pos + 1) {
            Some(manifest) => {
                std::process::exit(basalt_manager::engine_update::uac_install_worker(manifest));
            }
            None => {
                util::warn("--uac-install-worker requires a manifest path");
                std::process::exit(2);
            }
        }
    }
    #[cfg(not(windows))]
    if args.iter().any(|a| a == "--uac-install-worker") {
        util::warn("--uac-install-worker is Windows-only (UAC elevation helper)");
        std::process::exit(2);
    }
    if args.iter().any(|a| a == "--self-test") {
        self_test();
        return;
    }
    if args.iter().any(|a| a == "--test-window") {
        test_window();
        return;
    }
    if args.iter().any(|a| a == "--diagnose-engine") {
        diagnose_engine();
        return;
    }
    if args.iter().any(|a| a == "--geo-selftest") {
        geo_selftest();
        return;
    }

    // `--no-lock` skips the single-instance lock (testing only).
    let no_lock = args.iter().any(|a| a == "--no-lock")
        || std::env::var("BASALT_MANAGER_NO_LOCK").is_ok();

    let _lock = if no_lock {
        None
    } else {
        match lock::acquire() {
            Some(l) => Some(l),
            None => {
                if let Some(other) = lock::running_instance_script() {
                    util::warn(&format!("{}: already running from: {other}", paths::APP_NAME));
                }
                std::process::exit(0);
            }
        }
    };

    let cfg = config::Config::load();
    i18n::load_languages(Some(&cfg));
    i18n::set_language(&cfg.lang, Some(&cfg));

    // Reset faillock for this user (best effort), like the original. Unix-only
    // (PAM); skipped on Windows.
    #[cfg(unix)]
    {
        if let Ok(user) = std::env::var("USER") {
            let _ = std::process::Command::new("faillock")
                .args(["--user", &user, "--reset"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }

    // Warm the hardware cache in the background (nvidia-smi + meminfo) so the
    // Models Manager has GPU/RAM info ready for per-model advice.
    std::thread::spawn(|| {
        basalt_manager::gguf::warm_hardware();
    });

    // argv[1] may carry the sudo password (mirrors the original's convention,
    // e.g. `basalt-manager <password>`); flags start with '-' and are skipped.
    let argv_password = args
        .get(1)
        .map(|s| s.as_str())
        .filter(|s| !s.starts_with('-'))
        .unwrap_or("")
        .to_string();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let handle = rt.handle().clone();
    let sudoer = sudo::Sudo::new(&argv_password);
    let shared = ui::new_context(cfg, sudoer, handle);

    // Autostart: if configured and the engine is not already active, start it.
    let no_autostart = args.iter().any(|a| a == "--no-autostart")
        || std::env::var("BASALT_MANAGER_NO_AUTOSTART").is_ok();
    if !no_autostart {
        autostart_engine(&shared);
    }

    // Resume seeders that were active when the app last exited (registry
    // `seeding: true`), reusing their saved .torrent. `--no-resume` skips it.
    let no_resume = args.iter().any(|a| a == "--no-resume")
        || std::env::var("BASALT_MANAGER_NO_RESUME").is_ok();
    if !no_resume {
        ui::resume_seeders(shared.clone());
    }

    // First-run setup wizard: open automatically when the engine is not set up
    // yet (mirrors the original's `_setup_needed` auto-open). `--wizard` forces
    // it open for testing; `--no-wizard` suppresses the auto-open.
    let force_wizard = args.iter().any(|a| a == "--wizard");
    let no_wizard = args.iter().any(|a| a == "--no-wizard")
        || std::env::var("BASALT_MANAGER_NO_WIZARD").is_ok();
    if force_wizard {
        ui::open_setup_wizard(shared.clone());
    } else if !no_wizard {
        let cfg = shared.config();
        if ui::setup_wizard::setup_needed(&cfg, &shared.sudo) {
            ui::open_setup_wizard(shared.clone());
        }
    }

    // Password-prompt plumbing (for sudo-requiring actions).
    let mut pending: Option<PendingAction> = None;
    let mut pwd_rx: Option<Receiver<bool>> = None;

    // Graceful fallback: if no system-tray host is available (or `--window` is
    // passed), run a control window instead of the tray so the app stays usable
    // on any DE / WM.
    let force_window = args.iter().any(|a| a == "--window")
        || std::env::var("BASALT_MANAGER_WINDOW").is_ok();
    if !force_window {
        let active = is_active(&shared);
        match build_tray_fallible(active) {
            Ok(tray) => {
                run_tray(shared, tray, &mut pending, &mut pwd_rx);
                return;
            }
            Err(e) => util::warn(&format!("system tray unavailable ({e}); opening control window")),
        }
    }
    run_control_window(shared);
}

/// Start the engine on launch if `autostart_on_launch` is set and it is not
/// already active. Daemon mode needs a cached/argv sudo password (skipped
/// otherwise); command mode starts without sudo. When the engine is started
/// this way, the configured startup model is loaded once it is ready (mirrors
/// the original's `_autostart_model_load` flow).
fn autostart_engine(shared: &ui::Shared) {
    let autostart = shared.with_config(|c| c.autostart_on_launch);
    if !autostart || is_active(shared) {
        return;
    }
    // Don't start an engine that has no models configured.
    if basalt_manager::engine::engine_config_has_models(&shared.config(), &shared.sudo) == Some(false) {
        return;
    }
    let cfg = shared.config();
    let mut started = false;
    if cfg.launch_mode_is_daemon() {
        // Daemon mode on Unix requires a sudo password (skip silently if none
        // is set); on Windows SCM control needs no password.
        let need_pw = service::daemon_requires_password();
        if !need_pw || !shared.sudo.password().is_empty() {
            let _ = service::start_daemon(&shared.sudo, &cfg.service);
            started = true;
        }
    } else if let Ok(proc) = service::start_command(&cfg) {
        *shared.cmd_group.lock().unwrap() = Some(proc.group_id());
        started = true;
    }
    if started {
        spawn_autostart_model_load(shared);
    }
}

/// Load the configured startup model after an autostart: wait for the engine
/// monitor to answer, then POST `/v1/load`. `autostart_model == "none"` (or no
/// models configured) loads nothing. Mirrors `_autostart_load_model`.
fn spawn_autostart_model_load(shared: &ui::Shared) {
    let cfg = shared.config();
    let want = cfg.autostart_model.trim().to_string();
    if want == "none" {
        return;
    }
    let aliases = basalt_manager::engine::basalt_config_model_aliases(&cfg, &shared.sudo);
    let model_id = basalt_manager::engine::pick_autostart_model_id(&want, &aliases);
    if model_id.is_empty() {
        return;
    }
    let monitor_url = basalt_manager::engine::resolve_monitor_url(&cfg, &shared.sudo);
    let api_key = basalt_manager::engine::resolve_api_key(&cfg, &shared.sudo);
    let rt = shared.rt.clone();
    rt.spawn(async move {
        load_model_at_startup(&monitor_url, &api_key, &model_id).await;
    });
}

async fn load_model_at_startup(monitor_url: &str, api_key: &str, model_id: &str) {
    let base = monitor_url.trim_end_matches('/');
    let client = reqwest::Client::new();
    // Wait for the engine to be ready (its model list answers), up to ~90s.
    let models_url = format!("{base}/v1/models");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    let mut ready = false;
    while std::time::Instant::now() < deadline {
        let mut req = client.get(&models_url);
        if !api_key.is_empty() {
            req = req.bearer_auth(api_key);
        }
        if let Ok(r) = req.timeout(std::time::Duration::from_secs(3)).send().await {
            if r.status().is_success() {
                ready = true;
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    if !ready {
        return;
    }
    // Load the model.
    let load_url = format!("{base}/v1/load");
    let mut req = client.post(&load_url).json(&serde_json::json!({ "model": model_id }));
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }
    let _ = req.timeout(std::time::Duration::from_secs(30)).send().await;
}

enum PendingAction {
    Start,
    Stop,
}

fn run_tray(
    shared: ui::Shared,
    mut tray: tray_icon::TrayIcon,
    pending: &mut Option<PendingAction>,
    pwd_rx: &mut Option<Receiver<bool>>,
) {
    let mut last_poll = std::time::Instant::now()
        - std::time::Duration::from_secs(10);

    let mut last_active = Some(is_active(&shared));
    // Icon animation state (busy indicator while transfers/installs run).
    let mut spin_step: u32 = 0;
    let mut last_anim = std::time::Instant::now();
    let mut animating = false;

    loop {
        // --- menu events ---
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            let id = ev.id().0.clone();
            match id.as_str() {
                "quit" => std::process::exit(0),
                "monitor" => open_monitor(&shared),
                "log" => ui::open_logs(shared.clone()),
                "models" => ui::open_models_manager(shared.clone()),
                "share" => ui::open_torrent_share(shared.clone()),
                "torrent_search" => ui::open_torrent_search(shared.clone(), None),
                "update" => ui::open_engine_version(shared.clone()),
                "settings" => ui::open_settings(shared.clone()),
                "about" => ui::open_about(shared.clone()),
                "toggle" => handle_toggle(&shared, pending, pwd_rx),
                _ => {}
            }
        }
        // --- tray icon events (clicks) ---
        while let Ok(_ev) = TrayIconEvent::receiver().try_recv() {
            // Left/middle click actions could be wired here; the menu covers v1.
        }
        // --- sudo password result ---
        if let Some(rx) = pwd_rx.as_ref() {
            if let Ok(ok) = rx.try_recv() {
                *pwd_rx = None;
                if ok {
                    if let Some(action) = pending.take() {
                        execute(action, &shared);
                        refresh_tray(&shared, &mut tray, &mut last_active);
                    }
                } else {
                    *pending = None;
                }
            }
        }
        // --- status polling ---
        let poll_ms = shared.with_config(|c| c.poll_ms).max(500);
        if last_poll.elapsed() >= std::time::Duration::from_millis(poll_ms) {
            last_poll = std::time::Instant::now();
            refresh_tray(&shared, &mut tray, &mut last_active);
        }
        // --- icon animation while background work is in flight ---
        let busy = shared.activity.load(std::sync::atomic::Ordering::Relaxed) > 0;
        let anim_enabled = shared.with_config(|c| c.icon_animation);
        if busy && anim_enabled {
            if last_anim.elapsed() >= std::time::Duration::from_millis(150) {
                last_anim = std::time::Instant::now();
                spin_step = spin_step.wrapping_add(1);
                // Use the cached active state (refreshed by polling) to avoid
                // hammering systemctl on every animation tick.
                let active = last_active.unwrap_or(false);
                let rgba = icon::make_logo_icon_busy(64, active, spin_step);
                if let Ok(new_icon) = Icon::from_rgba(rgba, 64, 64) {
                    let _ = tray.set_icon(Some(new_icon));
                }
            }
            animating = true;
        } else if animating {
            // Work finished → restore the static icon.
            let rgba = icon::make_logo_icon(64, last_active.unwrap_or(false));
            if let Ok(new_icon) = Icon::from_rgba(rgba, 64, 64) {
                let _ = tray.set_icon(Some(new_icon));
            }
            animating = false;
        }

        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn build_tray_fallible(active: bool) -> Result<tray_icon::TrayIcon, String> {
    let rgba = icon::make_logo_icon(64, active);
    let tray_icon = Icon::from_rgba(rgba, 64, 64).map_err(|e| format!("icon: {e}"))?;
    let menu = build_menu(active);
    let tooltip = if active {
        i18n::tr("Status: running")
    } else {
        i18n::tr("Status: stopped")
    };
    TrayIconBuilder::new()
        .with_icon(tray_icon)
        .with_menu(Box::new(menu))
        .with_tooltip(tooltip)
        .with_title(paths::APP_NAME)
        .build()
        .map_err(|e| format!("tray: {e}"))
}

fn build_menu(active: bool) -> Menu {
    let menu = Menu::new();
    let status = MenuItemBuilder::new()
        .id(MenuId::new("status"))
        .text(if active {
            i18n::tr("Status: running")
        } else {
            i18n::tr("Status: stopped")
        })
        .enabled(false)
        .build();
    let _ = menu.append(&status);
    let sep1 = PredefinedMenuItem::separator();
    let _ = menu.append(&sep1);

    let toggle = MenuItemBuilder::new()
        .id(MenuId::new("toggle"))
        .text(if active {
            i18n::tr("Stop engine")
        } else {
            i18n::tr("Start engine")
        })
        .build();
    let _ = menu.append(&toggle);

    let log = MenuItemBuilder::new().id(MenuId::new("log")).text(i18n::tr("View Logs")).build();
    let _ = menu.append(&log);
    let monitor = MenuItemBuilder::new().id(MenuId::new("monitor")).text(i18n::tr("Monitoring")).build();
    let _ = menu.append(&monitor);
    let models = MenuItemBuilder::new().id(MenuId::new("models")).text(i18n::tr("Models Manager")).build();
    let _ = menu.append(&models);
    let share = MenuItemBuilder::new().id(MenuId::new("share")).text(i18n::tr("Torrent distribution…")).build();
    let _ = menu.append(&share);
    let tsearch = MenuItemBuilder::new().id(MenuId::new("torrent_search")).text(i18n::tr("Torrent Search")).build();
    let _ = menu.append(&tsearch);
    let update = MenuItemBuilder::new().id(MenuId::new("update")).text(i18n::tr("Engine Version")).build();
    let _ = menu.append(&update);
    let settings = MenuItemBuilder::new().id(MenuId::new("settings")).text(i18n::tr("Settings")).build();
    let _ = menu.append(&settings);
    let about = MenuItemBuilder::new().id(MenuId::new("about")).text(i18n::tr("About")).build();
    let _ = menu.append(&about);

    let sep2 = PredefinedMenuItem::separator();
    let _ = menu.append(&sep2);
    let quit = MenuItemBuilder::new().id(MenuId::new("quit")).text(i18n::tr("Quit")).build();
    let _ = menu.append(&quit);

    menu
}

fn refresh_tray(shared: &ui::Shared, tray: &mut tray_icon::TrayIcon, last_active: &mut Option<bool>) {
    let active = is_active(shared);
    if Some(active) == *last_active {
        return;
    }
    *last_active = Some(active);
    // Rebuild icon + menu to reflect the new state.
    let rgba = icon::make_logo_icon(64, active);
    if let Ok(new_icon) = Icon::from_rgba(rgba, 64, 64) {
        let _ = tray.set_icon(Some(new_icon));
    }
    tray.set_menu(Some(Box::new(build_menu(active))));
    let tooltip = if active {
        i18n::tr("Status: running")
    } else {
        i18n::tr("Status: stopped")
    };
    let _ = tray.set_tooltip(Some(tooltip));
}

fn is_active(shared: &ui::Shared) -> bool {
    let cfg = shared.config();
    if !cfg.launch_mode_is_daemon() {
        let gid = *shared.cmd_group.lock().unwrap();
        return match gid {
            Some(g) => service::pid_alive(g),
            None => false,
        };
    }
    service::service_is_active(&shared.sudo, &cfg.service)
}

fn handle_toggle(
    shared: &ui::Shared,
    pending: &mut Option<PendingAction>,
    pwd_rx: &mut Option<Receiver<bool>>,
) {
    let cfg = shared.config();
    let active = is_active(shared);
    let action = if active { PendingAction::Stop } else { PendingAction::Start };

    // Daemon mode needs sudo (Unix); prompt if no password is cached. On
    // Windows SCM control needs no password.
    if cfg.launch_mode_is_daemon()
        && service::daemon_requires_password()
        && shared.sudo.password().is_empty()
    {
        *pending = Some(action);
        let (tx, rx) = channel::<bool>();
        *pwd_rx = Some(rx);
        ui::open_password_prompt(shared.clone(), tx);
        return;
    }
    execute(action, shared);
}

fn execute(action: PendingAction, shared: &ui::Shared) {
    let cfg = shared.config();
    match action {
        PendingAction::Start => {
            if cfg.launch_mode_is_daemon() {
                let _ = service::start_daemon(&shared.sudo, &cfg.service);
            } else {
                match service::start_command(&cfg) {
                    Ok(proc) => {
                        *shared.cmd_group.lock().unwrap() = Some(proc.group_id());
                    }
                    Err(e) => util::warn(&format!("start failed: {e}")),
                }
            }
        }
        PendingAction::Stop => {
            if cfg.launch_mode_is_daemon() {
                let _ = service::stop_daemon(&shared.sudo, &cfg.service);
            } else {
                let gid = *shared.cmd_group.lock().unwrap();
                if let Some(gid) = gid {
                    let _ = service::stop_command_group(gid);
                    *shared.cmd_group.lock().unwrap() = None;
                }
            }
        }
    }
}

fn open_monitor(shared: &ui::Shared) {
    let cfg = shared.config();
    let url = basalt_manager::engine::resolve_monitor_url(&cfg, &shared.sudo);
    let _ = open::that(&url);
}

/// Fallback control window: used when no system-tray host is available (or
/// `--window` is passed) so the app stays usable on any DE/WM. Mirrors the tray
/// menu as a small egui window.
fn run_control_window(shared: ui::Shared) {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([420.0, 540.0]),
        ..Default::default()
    };
    let _ = eframe::run_native(
        "basalt-manager",
        options,
        Box::new(move |_cc| Ok(Box::new(ControlApp::new(shared)))),
    );
}

struct ControlApp {
    shared: ui::Shared,
    pending: Option<PendingAction>,
    pwd_rx: Option<Receiver<bool>>,
    last_active: Option<bool>,
    last_poll: std::time::Instant,
}

impl ControlApp {
    fn new(shared: ui::Shared) -> Self {
        Self {
            shared,
            pending: None,
            pwd_rx: None,
            last_active: None,
            last_poll: std::time::Instant::now() - std::time::Duration::from_secs(10),
        }
    }
}

impl eframe::App for ControlApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Sudo password result → run the pending action.
        if let Some(rx) = &self.pwd_rx {
            if let Ok(ok) = rx.try_recv() {
                self.pwd_rx = None;
                if ok {
                    if let Some(a) = self.pending.take() {
                        execute(a, &self.shared);
                    }
                } else {
                    self.pending = None;
                }
            }
        }
        // Throttled status poll.
        let poll_ms = self.shared.with_config(|c| c.poll_ms).max(500);
        if self.last_poll.elapsed() >= std::time::Duration::from_millis(poll_ms) {
            self.last_poll = std::time::Instant::now();
            self.last_active = Some(is_active(&self.shared));
        }
        let active = self.last_active.unwrap_or(false);

        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading(paths::APP_NAME);
            ui.add_space(4.0);
            let (label, color) = if active {
                (i18n::tr("Status: running"), egui::Color32::GREEN)
            } else {
                (i18n::tr("Status: stopped"), egui::Color32::GRAY)
            };
            ui.colored_label(color, label);
            ui.add_space(8.0);
            if ui
                .button(if active {
                    i18n::tr("Stop engine")
                } else {
                    i18n::tr("Start engine")
                })
                .clicked()
            {
                let cfg = self.shared.config();
                let act = if active {
                    PendingAction::Stop
                } else {
                    PendingAction::Start
                };
                if cfg.launch_mode_is_daemon()
                    && service::daemon_requires_password()
                    && self.shared.sudo.password().is_empty()
                {
                    self.pending = Some(act);
                    let (tx, rx) = channel::<bool>();
                    self.pwd_rx = Some(rx);
                    ui::open_password_prompt(self.shared.clone(), tx);
                } else {
                    execute(act, &self.shared);
                }
            }
            ui.add_space(6.0);
            let buttons: Vec<(String, u8)> = vec![
                (i18n::tr("Models Manager"), 0),
                (i18n::tr("Settings"), 1),
                (i18n::tr("View Logs"), 2),
                (i18n::tr("Monitoring"), 3),
                (i18n::tr("Torrent distribution…"), 4),
                (i18n::tr("Torrent Search"), 5),
                (i18n::tr("Engine Version"), 6),
                (i18n::tr("About"), 7),
            ];
            for (text, action) in buttons {
                if ui.button(text.as_str()).clicked() {
                    match action {
                        0 => ui::open_models_manager(self.shared.clone()),
                        1 => ui::open_settings(self.shared.clone()),
                        2 => ui::open_logs(self.shared.clone()),
                        3 => open_monitor(&self.shared),
                        4 => ui::open_torrent_share(self.shared.clone()),
                        5 => ui::open_torrent_search(self.shared.clone(), None),
                        6 => ui::open_engine_version(self.shared.clone()),
                        _ => ui::open_about(self.shared.clone()),
                    }
                }
            }
            ui.add_space(8.0);
            if ui.button(i18n::tr("Quit")).clicked() {
                std::process::exit(0);
            }
        });
        ui.ctx().request_repaint();
    }
}

/// Diagnostic: exercise engine version detection + GitHub release resolution.
fn diagnose_engine() {
    let cfg = config::Config::load();
    let sudoer = sudo::Sudo::new("");
    let service = if cfg.service.trim().is_empty() {
        paths::DEFAULT_SERVICE
    } else {
        cfg.service.trim()
    };
    println!("service={service}");
    let local = basalt_manager::engine_update::detect_local_engine_version(service, &sudoer);
    println!("local_version={local:?}");
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    match rt.block_on(basalt_manager::engine_update::fetch_all_engine_releases(paths::ENGINE_REPO_URL)) {
        Ok(rels) => {
            println!("releases={}", rels.len());
            for r in rels.iter().take(5) {
                println!("  {} {} url={}", r.tag, r.date, if r.url.is_empty() { "<none>" } else { "ok" });
            }
        }
        Err(e) => println!("releases error: {e}"),
    }
    match rt.block_on(basalt_manager::engine_update::fetch_remote_engine_info(paths::ENGINE_REPO_URL)) {
        Ok((tag, url)) => println!(
            "latest={tag} url={:?}",
            url.map(|u| u.chars().take(70).collect::<String>())
        ),
        Err(e) => println!("latest error: {e}"),
    }
}

/// Diagnostic: open a minimal egui window to verify winit/wayland window
/// creation works in this environment.
fn test_window() {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([400.0, 300.0]),
        ..Default::default()
    };
    let _ = eframe::run_native(
        "basalt-manager test window",
        options,
        Box::new(|_cc| {
            Ok(Box::new(TestApp))
        }),
    );
}

struct TestApp;
impl eframe::App for TestApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("basalt-manager test window");
            if ui.button("Close").clicked() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
    }
}

/// A window that closes itself after the first frame (for `--geo-selftest`).
struct SelfCloseApp {
    closed: bool,
}
impl eframe::App for SelfCloseApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.label("geometry self-test window");
        });
        if !self.closed {
            self.closed = true;
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

/// Diagnostic: exercise the window-geometry persistence path end to end —
/// open a self-closing window through the real `spawn_window` (GeoApp tracks
/// the geometry, persists it on close), then verify the config entry. Needs a
/// display; run with a temp `HOME` so the real config is untouched:
///   HOME=/tmp/bm_geo_test ./target/debug/basalt-manager --geo-selftest
fn geo_selftest() {
    let cfg = config::Config::load();
    i18n::load_languages(Some(&cfg));
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let sudoer = sudo::Sudo::new("");
    let shared = ui::new_context(cfg, sudoer, rt.handle().clone());
    let name = "GeoSelfTest";
    // Start from a clean slate for this key.
    shared.cfg.lock().unwrap().window_sizes.remove(name);
    shared.save_config();

    let join = ui::spawn_window(name, [400.0, 300.0], shared.clone(), |_s| {
        Box::new(SelfCloseApp { closed: false })
    });
    let _ = join.join(); // wait for the window to close + geometry to persist

    let reloaded = config::Config::load();
    let ok = matches!(reloaded.window_sizes.get(name), Some(g) if g.len() >= 2 && g[0] >= 200 && g[1] >= 150);
    match reloaded.window_sizes.get(name) {
        Some(g) => println!("geo-selftest {}: window_sizes[{name}] = {g:?}", if ok { "OK" } else { "FAIL" }),
        None => println!("geo-selftest FAIL: window_sizes[{name}] not saved"),
    }
    // Clean up the test entry.
    shared.cfg.lock().unwrap().window_sizes.remove(name);
    shared.save_config();
    if !ok {
        std::process::exit(1);
    }
}

fn self_test() {
    println!("app={}/{}", paths::APP_NAME, paths::APP_VERSION);
    println!("program={}", lock::own_program_path());
    println!("config={}", paths::config_path().display());
    println!("partial_registry={}", paths::partial_sources_path().display());
    println!("lock={}", paths::app_lock_path().display());

    let cfg = config::Config::load();
    i18n::load_languages(Some(&cfg));
    let code = i18n::set_language(&cfg.lang, Some(&cfg));
    let codes: Vec<String> = i18n::available_languages().into_iter().map(|(c, _)| c).collect();
    println!(
        "locales: langs={} ({}) dir={}",
        codes.len(),
        codes.join(","),
        cfg.locales_dir
    );
    println!("active_lang={code}");
    if codes.len() < 2 {
        eprintln!("translation catalog is empty — only 'en' was found");
        std::process::exit(1);
    }
    let salt = sudo::make_sudo_password_salt();
    assert_eq!(salt.len(), 32);
    let h = sudo::sudo_password_hash("pw", &salt);
    assert_eq!(h.len(), 64);
    println!("self-test OK");
}
