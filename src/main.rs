//! Entry point: single-instance lock, config + i18n load, then the tray event
//! loop. The tray runs on the main thread; dialogs open on their own threads.
//!
//! Built as a GUI-subsystem process on Windows (`windows_subsystem`): a tray
//! app must not pop a console window when launched from Explorer, and the
//! hidden UAC install worker must not flash one. Consequently diagnostics go
//! through [`warn`], which tolerates the missing stderr handle.

#![windows_subsystem = "windows"]

use basalt_manager::{config, i18n, lock, paths, sudo, ui, util};

/// Force winit's Wayland backend on Linux (the application does not use X11).
/// `with_wayland` sets the forced backend; `None` would otherwise fall back to
/// X11 whenever `WAYLAND_DISPLAY` is absent.
fn force_wayland(options: &mut eframe::NativeOptions) {
    #[cfg(target_os = "linux")]
    {
        options.event_loop_builder = Some(Box::new(|builder| {
            use winit::platform::wayland::EventLoopBuilderExtWayland as _;
            builder.with_wayland();
        }));
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = options;
    }
}

fn main() {
    // Install the SIGUSR1 focus handler first (before any spawn race; the
    // parent sets SIGUSR1 ignored pre-exec so early signals cannot terminate).
    basalt_manager::platform::process::install_focus_signal_handler();
    let args: Vec<String> = std::env::args().collect();
    // Standalone monitor window (parity with the original's QWebEngineView
    // dialog): runs as its own process with its own event loop; the parent
    // spawns it and falls back to the browser when it dies immediately.
    if let Some(pos) = args.iter().position(|a| a == "--monitor-window") {
        let url = args.get(pos + 1).cloned().unwrap_or_default();
        #[cfg(unix)]
        run_monitor_window(&url);
        #[cfg(not(unix))]
        {
            let _ = open::that(&url);
        }
    }
    // Shared model-download worker: hidden background process spawned lazily
    // on demand by the Models window; exits by itself when all transfers are
    // finished. Must run before the single-instance lock (the manager holds
    // it).
    if args.iter().any(|a| a == "--transfer-worker") {
        basalt_manager::transfer_worker::run_worker();
    }
    // Unified main-window child process (tray-daemon mode, v2.0): the eframe
    // root window IS the main window, so the tray-daemon process maps no
    // toplevel; closing it returns to the tray. Runs before the lock (the
    // daemon holds it).
    if let Some(pos) = args.iter().position(|a| a == "--main-window") {
        let target = args
            .get(pos + 1)
            .and_then(|a| ui::main_window::decode_target(a))
            .unwrap_or_default();
        run_main_window_child(target);
    }
    // Dialog child process (tray-daemon mode): the eframe root window IS the
    // dialog. Runs before the single-instance lock (the daemon holds it).
    if let Some(pos) = args.iter().position(|a| a == "--dialog") {
        match args.get(pos + 1).and_then(|a| ui::decode_dialog_kind(a)) {
            Some(kind) => run_dialog_child(kind.to_dialog_kind()),
            None => {
                util::warn("--dialog: bad or missing kind");
                std::process::exit(2);
            }
        }
    }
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
    // Windows service runner (the service's own binPath): enters the SCM
    // dispatcher and starts the engine as a job child. Must run before the
    // GUI, single-instance lock and tray initialization.
    #[cfg(windows)]
    if let Some(pos) = args.iter().position(|a| a == "--service-runner") {
        std::process::exit(basalt_manager::win_service_runner::run_service_runner(
            &args[pos + 1..],
        ));
    }
    #[cfg(not(windows))]
    if args.iter().any(|a| a == "--service-runner") {
        util::warn("--service-runner is Windows-only (Windows service wrapper)");
        std::process::exit(2);
    }
    // Elevated service registration/control helper (Windows-only UAC worker).
    #[cfg(windows)]
    if let Some(pos) = args.iter().position(|a| a == "--uac-service-worker") {
        match args.get(pos + 1) {
            Some(manifest) => {
                std::process::exit(basalt_manager::win_services::uac_service_worker(manifest));
            }
            None => {
                util::warn("--uac-service-worker requires a manifest path");
                std::process::exit(2);
            }
        }
    }
    #[cfg(not(windows))]
    if args.iter().any(|a| a == "--uac-service-worker") {
        util::warn("--uac-service-worker is Windows-only (UAC elevation helper)");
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

    // `--no-lock` skips the single-instance lock (testing only).
    let no_lock =
        args.iter().any(|a| a == "--no-lock") || std::env::var("BASALT_MANAGER_NO_LOCK").is_ok();

    let _lock = if no_lock {
        None
    } else {
        match lock::acquire() {
            Some(l) => Some(l),
            None => {
                if let Some(other) = lock::running_instance_script() {
                    util::warn(&format!(
                        "{}: already running from: {other}",
                        paths::APP_NAME
                    ));
                }
                std::process::exit(0);
            }
        }
    };

    let cfg = config::Config::load();
    // First launch / pre-existing config without `icon_theme`: persist the
    // system light/dark value detected by `Config::load` so the chosen icon
    // style does not depend on a later save (user request 31.12.2026).
    if config::icon_theme_unspecified() {
        let _ = cfg.save();
    }
    i18n::load_languages(Some(&cfg));
    i18n::set_language(&cfg.lang, Some(&cfg));

    // Reset faillock for this user (best effort), like the original. Unix-only
    // (PAM); skipped on Windows.
    #[cfg(unix)]
    {
        if let Ok(user) = std::env::var("USER") {
            let _ = basalt_manager::platform::hidden_command("faillock")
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

    // One canonical application icon source for every window: KWin matches
    // the toplevel `app_id = basalt-manager` against this hidden entry, so
    // taskbar icons are identical across all windows (modal dialogs hide the
    // title-bar glyph with a transparent custom icon).
    #[cfg(unix)]
    let _ = basalt_manager::icon::ensure_app_icon_entry(&cfg.icon_theme);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let handle = rt.handle().clone();
    // Start with the argv password, else the encrypted config entry, else
    // empty (the password prompt then asks once and stores it encrypted).
    let initial_password = sudo::initial_sudo_password(&cfg, &argv_password);
    let sudoer = sudo::Sudo::new(&initial_password);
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

    // First-run setup wizard: open automatically when the engine is not set
    // up yet (mirrors the original's `_setup_needed` auto-open). `--wizard`
    // forces it open for testing; `--no-wizard` suppresses the auto-open. The
    // decision is handed to the host, which opens the wizard viewport on its
    // first tick.
    let force_wizard = args.iter().any(|a| a == "--wizard");
    let no_wizard = args.iter().any(|a| a == "--no-wizard")
        || std::env::var("BASALT_MANAGER_NO_WIZARD").is_ok();
    let mut wizard_needed = force_wizard;
    if !wizard_needed && !no_wizard {
        let cfg = shared.config();
        wizard_needed = ui::setup_wizard::setup_needed(&cfg, &shared.sudo);
    }

    // Single-event-loop host: tray (when a tray host is available) + every
    // dialog as an egui viewport. winit allows only ONE event loop per
    // process, so dialogs live in this single loop instead of per-dialog
    // threads. Graceful fallback: no tray host (or `--window`) → the visible
    // control window (root window) replaces the tray menu.
    let force_window =
        args.iter().any(|a| a == "--window") || std::env::var("BASALT_MANAGER_WINDOW").is_ok();
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut tray = if force_window {
        None
    } else {
        let (show_icons, theme) = shared.with_config(|c| (c.show_menu_icons, c.icon_theme.clone()));
        match ui::host::build_tray(&shared, ui::engine_is_active(&shared), show_icons, &theme) {
            Ok(t) => Some(t),
            Err(e) => {
                util::warn(&format!(
                    "system tray unavailable ({e}); opening control window"
                ));
                None
            }
        }
    };
    // Tray daemon (Unix): NO eframe window at all — a mapped toplevel always
    // gets a taskbar entry on Wayland, and the client cannot unmap it, so the
    // tray mode maps nothing and every dialog runs as a child process. No
    // icon while no dialog is open.
    #[cfg(unix)]
    if tray.is_some() {
        let t = tray.take().expect("checked above");
        ui::host::run_tray_daemon(shared.clone(), t, wizard_needed);
        // run_tray_daemon never returns.
    }
    // Windows: the tray icon is an ADD-ON to the visible unified main
    // window (user request: «окно при старте, закрытие в трей») — the
    // hidden 1-px root Tray mode stays Unix-only (Wayland cannot unmap a
    // mapped toplevel client-side, Windows has no such constraint).
    let mode = if tray.is_some() && !cfg!(windows) {
        ui::host::HostMode::Tray
    } else {
        ui::host::HostMode::Window
    };
    // Linux tray mode runs `run_tray_daemon` (no mapped toplevel at all) and
    // never reaches this code. If a tray root window is still needed (Windows
    // single-process host), render it as a hidden 1-px undecorated window —
    // Wayland cannot hide a mapped toplevel client-side.
    let root_theme = shared.with_config(|c| c.icon_theme.clone());
    let root_icon = ui::window_icon_logo(&root_theme);
    let mut root_builder = egui::ViewportBuilder::default()
        .with_title(paths::APP_NAME)
        .with_icon(root_icon)
        .with_clamp_size_to_monitor_size(false)
        .with_visible(mode == ui::host::HostMode::Window);
    if mode == ui::host::HostMode::Tray {
        root_builder = root_builder
            .with_inner_size([1.0, 1.0])
            .with_decorations(false);
    } else if mode == ui::host::HostMode::Window {
        // Self-drawn chrome (user request 25.12.2026): no system title bar —
        // the app paints its own top strip with the window buttons. On
        // Wayland the transparent viewport lets the rounded CSD corners stay
        // transparent outside the window shape.
        root_builder = root_builder
            .with_title(i18n::tr("Basalt Manager"))
            .with_inner_size(ui::main_window::initial_main_size(&shared))
            .with_min_inner_size(ui::main_window::MAIN_MIN_SIZE)
            .with_resizable(true)
            .with_decorations(false)
            .with_transparent(cfg!(target_os = "linux"));
    }
    let mut options = eframe::NativeOptions {
        viewport: root_builder,
        ..Default::default()
    };
    force_wayland(&mut options);
    let app = ui::host::HostApp::new(shared.clone(), tray, mode, wizard_needed);
    let geo_slot = app.geo_slot();
    let shared_persist = shared.clone();
    let _ = eframe::run_native(
        paths::APP_NAME,
        options,
        Box::new(move |_| Ok(Box::new(app))),
    );
    // Window mode: remember the unified window size (main geometry key).
    if mode == ui::host::HostMode::Window {
        if let Ok(g) = geo_slot.lock() {
            if g.len() >= 2 && g[0] >= ui::MIN_GEO_W && g[1] >= ui::MIN_GEO_H {
                let mut cfg = shared_persist.cfg.lock().unwrap();
                cfg.window_sizes
                    .insert(ui::main_window::MAIN_GEO_KEY.to_string(), vec![g[0], g[1]]);
                drop(cfg);
                shared_persist.save_config();
            }
        }
    }
    // Window mode: closing the app must not orphan a running benchmark.
    let _ =
        basalt_manager::ui::bench::cancel_active_bench_and_wait(std::time::Duration::from_secs(5));
    // Window mode: closing the app stops the shared download worker.
    basalt_manager::transfer_worker::stop_worker();
}

/// Run the unified main window as a child process of the tray daemon
/// (v2.0): the root window IS the main window; closing it returns to the
/// tray (the daemon keeps the engine/seeders/downloads alive).
fn run_main_window_child(target: ui::main_window::MainTarget) -> ! {
    let cfg = config::Config::load();
    i18n::load_languages(Some(&cfg));
    i18n::set_language(&cfg.lang, Some(&cfg));

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");
    let handle = rt.handle().clone();
    let sudoer = sudo::Sudo::new("");
    let shared = ui::new_context(cfg, sudoer, handle);

    // Silent password fetch from the daemon (protected-path operations).
    #[cfg(unix)]
    {
        let pw = basalt_manager::ipc::request_sudo_password();
        if !pw.is_empty() {
            shared.sudo.set_password(&pw);
        }
    }

    let size = ui::main_window::initial_main_size(&shared);
    let icon_theme = shared.with_config(|c| c.icon_theme.clone());
    let _ = basalt_manager::icon::ensure_app_icon_entry(&icon_theme);
    let icon = ui::window_icon_logo(&icon_theme);
    let viewport = egui::ViewportBuilder::default()
        .with_title(i18n::tr("Basalt Manager"))
        .with_icon(icon)
        .with_resizable(true)
        // Same Wayland fractional-scaling clamp caveat as other windows.
        .with_clamp_size_to_monitor_size(false)
        .with_inner_size(size)
        .with_min_inner_size(ui::main_window::MAIN_MIN_SIZE)
        // Self-drawn chrome: the main window paints its own top strip.
        .with_decorations(false)
        // Wayland: transparent viewport for the rounded CSD corner shape.
        .with_transparent(cfg!(target_os = "linux"));
    let mut options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    force_wayland(&mut options);

    let ctx_slot = std::sync::Arc::new(std::sync::Mutex::new(None));
    let cmd_rx = ui::main_window::bind_main_command_socket(ctx_slot.clone());
    let app = ui::host::HostApp::new_main_child(shared.clone(), target, cmd_rx, Some(ctx_slot));
    let geo_slot = app.geo_slot();
    let shared_persist = shared.clone();
    if let Err(e) = eframe::run_native(
        paths::APP_NAME,
        options,
        Box::new(move |_| Ok(Box::new(app))),
    ) {
        util::warn(&format!("main window run_native failed: {e}"));
    }
    // Closing the window mid-benchmark must not orphan the benchmark process.
    let _ =
        basalt_manager::ui::bench::cancel_active_bench_and_wait(std::time::Duration::from_secs(5));
    // Remember the unified main-window size (daemon-spawned children only; a
    // manual `--main-window` test launch must not overwrite the user's config).
    if std::env::var_os("BASALT_MANAGER_CHILD").is_some() {
        if let Ok(g) = geo_slot.lock() {
            if g.len() >= 2 && g[0] >= ui::MIN_GEO_W && g[1] >= ui::MIN_GEO_H {
                let mut cfg = shared_persist.cfg.lock().unwrap();
                cfg.window_sizes
                    .insert(ui::main_window::MAIN_GEO_KEY.to_string(), vec![g[0], g[1]]);
                drop(cfg);
                shared_persist.save_config();
            }
        }
    }
    std::process::exit(0);
}

/// Run a dialog as a child process (tray-daemon mode): the eframe root window
/// IS the dialog, so no invisible toplevel is ever mapped (no taskbar entry
/// while no dialog is open). The window is created at the computed content
/// size (Wayland cannot resize a mapped toplevel afterwards).
fn run_dialog_child(kind: ui::DialogKind) -> ! {
    let cfg = config::Config::load();
    i18n::load_languages(Some(&cfg));
    i18n::set_language(&cfg.lang, Some(&cfg));

    // Dialog children only make a handful of network calls (HF card, server
    // state, settings); the default CPU-count worker pool meant ~17 idle
    // threads per window (user request 22.12.2026: memory). Two suffice.
    // Light dialogs (About, the unified prompt family incl. the sudo
    // password) make no network calls at all: one worker saves a thread
    // stack and scheduler overhead per window.
    let light_dialog = matches!(kind, ui::DialogKind::About | ui::DialogKind::Prompt { .. });
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(if light_dialog { 1 } else { 2 })
        .enable_all()
        .build()
        .expect("tokio runtime");
    let handle = rt.handle().clone();
    let sudoer = sudo::Sudo::new("");
    let shared = ui::new_context(cfg, sudoer, handle);

    // Silent password fetch from the daemon (parity: protected-path operations
    // need the real password; the config stores only a one-way hash). Empty
    // when the daemon has none cached. Unix-only (Windows keeps the
    // single-process host, no IPC).
    #[cfg(unix)]
    {
        let pw = basalt_manager::ipc::request_sudo_password();
        if !pw.is_empty() {
            shared.sudo.set_password(&pw);
        }
    }

    let size = ui::host::dialog_root_size(&shared, &kind);
    let title = kind.title(&shared.config());
    let resizable = kind.resizable();
    let icon_theme = shared.with_config(|c| c.icon_theme.clone());
    let _ = basalt_manager::icon::ensure_app_icon_entry(&icon_theme);
    // Static app logo for every window (no engine-status recolouring in
    // title bars/taskbar). Modal dialogs attach a transparent custom icon in
    // `HostApp::attach_root_icon` so their title bar shows no glyph; their
    // panel icon comes from the desktop entry above.
    let icon = ui::window_icon_logo(&icon_theme);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(title.clone())
        .with_icon(icon)
        .with_resizable(resizable)
        // eframe clamps initial sizes to `largest_monitor_point_size`, which
        // uses winit's integer-rounded monitor scale factor on Wayland
        // fractional scaling (1440 px / 2 = 720 pt for a 1152-pt monitor):
        // a taller content-fit Settings window would silently lose its
        // bottom rows. The requested size already fits the real monitor.
        .with_clamp_size_to_monitor_size(false)
        .with_inner_size(size);
    if let Some(min) = kind.min_size() {
        viewport = viewport.with_min_inner_size(min);
    }
    // Modal dialogs: min=max hints hold the content-fit size against
    // compositor restores (winit Wayland maps them to xdg_toplevel
    // set_min/max_size) and drop the maximize decoration button.
    if let Some(fixed) = kind.fixed_inner_size() {
        viewport = viewport
            .with_min_inner_size(fixed)
            .with_max_inner_size(fixed);
    }
    // Wayland cannot restore toplevel positions (and does not report them), so
    // remembered geometry is size-only. Legacy PyQt [w, h, x, y] entries are
    // ignored beyond their first two elements.
    let mut options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    force_wayland(&mut options);
    ui::prompt::reset_prompt_answered();
    let app = ui::host::HostApp::new_dialog(shared.clone(), kind.clone());
    let geo_slot = app.geo_slot();
    let shared_persist = shared.clone();
    if let Err(e) = eframe::run_native(
        paths::APP_NAME,
        options,
        Box::new(move |_| Ok(Box::new(app))),
    ) {
        // Surface window-creation failures instead of exiting silently.
        util::warn(&format!("dialog child run_native failed: {e}"));
    }
    // Window X close on a prompt child (not a button answer): report
    // Cancel over IPC/reply file so a waiting controller thread never
    // hangs. The unified modal family covers the sudo password prompt
    // (`PromptSpec::Password`), whose cancel answer is `Bool(false)`.
    #[cfg(unix)]
    if !ui::prompt::prompt_was_answered() {
        if let ui::DialogKind::Prompt {
            id, spec, reply, ..
        } = &kind
        {
            let cancel = spec.cancel_answer();
            match reply {
                Some(path) => {
                    let _ = ui::prompt::write_reply_file(path, &cancel);
                }
                None => {
                    basalt_manager::ipc::send(&basalt_manager::ipc::Msg::PromptAnswer {
                        id: *id,
                        answer: cancel,
                    });
                }
            }
        }
    }
    // Remember the window geometry (a manual resize must survive restarts).
    // Only for daemon-spawned children (BASALT_MANAGER_CHILD): manual
    // `--dialog` test launches must never overwrite the saved geometry of
    // the user's config (user report: settings reset after my builds).
    if resizable && std::env::var_os("BASALT_MANAGER_CHILD").is_some() {
        if let Ok(g) = geo_slot.lock() {
            if g.len() >= 2 && g[0] >= ui::MIN_GEO_W && g[1] >= ui::MIN_GEO_H {
                let mut cfg = shared_persist.cfg.lock().unwrap();
                // Wayland-only persistence: size only, never X11 position.
                if kind.persists_geometry() {
                    cfg.window_sizes
                        .insert(kind.geo_key().to_string(), vec![g[0], g[1]]);
                }
                drop(cfg);
                shared_persist.save_config();
            }
        }
    }
    std::process::exit(0);
}

/// Start the engine on launch if `autostart_on_launch` is set and it is not
/// already active. Daemon mode needs a cached/argv sudo password (skipped
/// otherwise); command mode starts without sudo. When the engine is started
/// this way, the configured startup model is loaded once it is ready (mirrors
/// the original's `_autostart_model_load` flow).
fn autostart_engine(shared: &ui::Shared) {
    let autostart = shared.with_config(|c| c.autostart_on_launch);
    if !autostart || ui::engine_is_active(shared) {
        return;
    }
    let cfg = shared.config();
    let service = cfg.service.clone();
    // The original only autostarts a command mode with a non-empty command
    // (silent skip, no noise).
    if cfg.launch_mode == basalt_manager::config::LAUNCH_MODE_COMMAND
        && cfg.launch_command.trim().is_empty()
    {
        return;
    }
    // Don't start an engine that has no models configured (the original
    // notifies about it).
    if basalt_manager::engine::engine_config_has_models(&cfg, &shared.sudo) == Some(false) {
        basalt_manager::notify::notify(
            &service,
            &i18n::tr("The engine was not started: add a model in the models manager first."),
        );
        return;
    }
    // Pre-start readiness (user request 02.01.2027): autostart shows no
    // dialog, but a start that cannot work (engine not installed / uv
    // missing) is skipped with a notification instead of a doomed spawn.
    {
        let uv_ok = basalt_manager::engine_deps::uv_status().is_some();
        let engine_ok =
            basalt_manager::engine_diag::resolve_engine_binary(&cfg, &shared.sudo).0.is_some();
        if !uv_ok || !engine_ok {
            basalt_manager::util::warn("[autostart] engine not started: missing components");
            basalt_manager::notify::notify(
                &service,
                &i18n::tr("The engine was not started: required components are missing."),
            );
            return;
        }
    }
    // start_backend handles the mode dispatch (daemon: service start, unix
    // needs a cached sudo password — skipped otherwise; command:
    // spawn + track the process group).
    match ui::start_backend(shared) {
        Ok(()) => {
            basalt_manager::notify::notify(
                &service,
                &i18n::tr_f(
                    "Service {service} was inactive and started on launch",
                    &[("service", &service)],
                ),
            );
            spawn_autostart_model_load(shared);
        }
        Err(e) => {
            basalt_manager::notify::notify(
                &service,
                &i18n::tr_f(
                    "Failed to start {service}: {err}",
                    &[("service", &service), ("err", &e)],
                ),
            );
        }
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
    let title = cfg.service.clone();
    rt.spawn(async move {
        load_model_at_startup(&title, &monitor_url, &api_key, &model_id).await;
    });
}

async fn load_model_at_startup(title: &str, monitor_url: &str, api_key: &str, model_id: &str) {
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
    let mut req = client
        .post(&load_url)
        .json(&serde_json::json!({ "model": model_id }));
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }
    // The original notifies when the automatic load fails.
    let resp = req.timeout(std::time::Duration::from_secs(30)).send().await;
    let ok = match &resp {
        Ok(r) => r.status().is_success(),
        Err(_) => false,
    };
    if !ok {
        let err = match &resp {
            Ok(_) => "HTTP error".to_string(),
            Err(e) => e.to_string(),
        };
        basalt_manager::notify::notify(
            &title,
            &i18n::tr_f(
                "The engine is running, but the model could not be loaded automatically: {err}",
                &[("err", &err)],
            ),
        );
    }
}

/// Standalone monitor window (Linux): a GTK window with a WebKitWebView —
/// the port's stand-in for the original's `QWebEngineView` dialog. Own event
/// loop, own process; exits 0 when the window closes, 2 when the environment
/// cannot run it (the parent then falls back to the browser).
#[cfg(unix)]
fn run_monitor_window(url: &str) -> ! {
    use gtk::prelude::*;
    use webkit2gtk::WebViewExt as _;
    // Linux/Wayland only: never let GTK fall back to X11/XWayland.
    #[cfg(target_os = "linux")]
    unsafe {
        std::env::set_var("GDK_BACKEND", "wayland");
    }
    let cfg = config::Config::load();
    // KWin icon source for this window (hidden desktop entry + logo PNG);
    // GTK3 Wayland cannot set the surface icon itself.
    let _icon_entry = basalt_manager::icon::ensure_app_icon_entry(&cfg.icon_theme);
    let service = if cfg.service.trim().is_empty() {
        paths::DEFAULT_SERVICE
    } else {
        cfg.service.trim()
    };
    // Localhost auth proxy (Go `webui_proxy.go` parity): injects the API key
    // into the page and adds Bearer, strips CSP/X-Frame so the WebKit view can
    // embed the engine page, flushes SSE live. Falls back to the raw URL when
    // the proxy cannot bind.
    let initial_pw = sudo::initial_sudo_password(&cfg, "");
    let sudoer = sudo::Sudo::new(&initial_pw);
    let api_key = basalt_manager::engine::resolve_api_key(&cfg, &sudoer);
    let proxy = basalt_manager::webui_proxy::start_proxy(url, &api_key);
    let load_url = proxy
        .as_ref()
        .map(|p| p.url())
        .unwrap_or_else(|| url.to_string());
    let _proxy = proxy;
    let saved = cfg
        .window_sizes
        .get("monitor")
        .and_then(|g| g.first().zip(g.get(1)));
    // A degenerate saved size (e.g. written from a destroyed window) must not
    // produce an invisible window.
    let (w, h) = match saved {
        Some((w, h)) if *w >= 200 && *h >= 150 => (*w as i32, *h as i32),
        _ => (980, 640),
    };
    if gtk::init().is_err() {
        util::warn("monitor window: gtk init failed");
        std::process::exit(2);
    }
    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title(&format!("{service} Monitoring"));
    window.set_default_size(w, h);
    // App logo as the Wayland surface icon: a bare gtk::Window carries no
    // icon, so KWin falls back to a generic mark in the title bar and the
    // panel (user report 23.12.2026). GTK maps `set_icon` onto
    // xdg_toplevel.icon on Wayland, like the manager's egui windows do via
    // xdg-toplevel-icon; GTK3 may only apply it at/after map, so it is set
    // both before showing and again after `present()`.
    let set_window_icon = |window: &gtk::Window, theme: &str| {
        let rgba = basalt_manager::icon::make_logo_icon(64, false, theme);
        let bytes = gtk::glib::Bytes::from_owned(rgba);
        let pixbuf = gtk::gdk_pixbuf::Pixbuf::from_bytes(
            &bytes,
            gtk::gdk_pixbuf::Colorspace::Rgb,
            true,
            8,
            64,
            64,
            64 * 4,
        );
        window.set_icon(Some(&pixbuf));
    };
    set_window_icon(&window, &cfg.icon_theme);
    let webview = webkit2gtk::WebView::new();
    window.add(&webview);
    window.show_all();
    window.present();
    set_window_icon(&window, &cfg.icon_theme);
    webview.load_uri(&load_url);
    // Single-instance reuse: the parent sends SIGUSR1 when Monitoring is
    // invoked again; present/raise the existing window (Wayland-native GTK).
    let focus_window = window.clone();
    let _ = gtk::glib::timeout_add_local(std::time::Duration::from_millis(200), move || {
        if basalt_manager::platform::process::take_focus_request() {
            focus_window.set_urgency_hint(true);
            focus_window.present();
        }
        gtk::glib::ControlFlow::Continue
    });
    // Capture the size while the window is still alive (after destroy the
    // widget reports a degenerate size).
    let size_cell = std::rc::Rc::new(std::cell::RefCell::new((w, h)));
    {
        let cell = size_cell.clone();
        window.connect_configure_event(move |win, _| {
            *cell.borrow_mut() = win.size();
            false
        });
        let cell2 = size_cell.clone();
        window.connect_destroy(move |_| {
            let _ = cell2;
            gtk::main_quit();
        });
    }
    gtk::main();
    let (nw, nh) = *size_cell.borrow();
    let mut cfg = config::Config::load();
    cfg.window_sizes
        .insert("monitor".to_string(), vec![nw as u32, nh as u32]);
    let _ = cfg.save();
    std::process::exit(0);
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
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    match rt.block_on(basalt_manager::engine_update::fetch_all_engine_releases(
        paths::ENGINE_REPO_URL,
    )) {
        Ok(rels) => {
            println!("releases={}", rels.len());
            for r in rels.iter().take(5) {
                println!(
                    "  {} {} url={}",
                    r.tag,
                    r.date,
                    if r.url.is_empty() { "<none>" } else { "ok" }
                );
            }
        }
        Err(e) => println!("releases error: {e}"),
    }
    match rt.block_on(basalt_manager::engine_update::fetch_remote_engine_info(
        paths::ENGINE_REPO_URL,
    )) {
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
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_clamp_size_to_monitor_size(false)
            .with_inner_size([400.0, 300.0]),
        ..Default::default()
    };
    force_wayland(&mut options);
    let _ = eframe::run_native(
        "basalt-manager test window",
        options,
        Box::new(|_cc| Ok(Box::new(TestApp))),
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

fn self_test() {
    println!("app={}/{}", paths::APP_NAME, paths::APP_VERSION);
    println!(
        "build={}/{}",
        basalt_manager::buildinfo::BUILD_COMMIT,
        basalt_manager::buildinfo::BUILD_DATE
    );
    println!("program={}", lock::own_program_path());
    println!("config={}", paths::config_path().display());
    println!(
        "partial_registry={}",
        paths::partial_sources_path().display()
    );
    println!("lock={}", paths::app_lock_path().display());

    let cfg = config::Config::load();
    i18n::load_languages(Some(&cfg));
    let code = i18n::set_language(&cfg.lang, Some(&cfg));
    let codes: Vec<String> = i18n::available_languages()
        .into_iter()
        .map(|(c, _)| c)
        .collect();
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
    let enc = sudo::encrypt_sudo_password("pw").unwrap();
    assert_eq!(sudo::decrypt_sudo_password(&enc).as_deref(), Some("pw"));
    println!("self-test OK");
}
