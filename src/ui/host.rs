//! Single-event-loop UI host.
//!
//! winit allows only ONE event loop per process (`EventLoopBuilder::build`
//! sets a global `EVENT_LOOP_CREATED` flag; later builds fail with
//! `RecreationAttempt`). The old design — one thread + own `eframe::run_native`
//! per dialog — therefore only ever opened the FIRST dialog; every later one
//! failed silently. This host runs a single event loop (one `eframe::run_native`
//! on the main thread) and renders every dialog as an **egui viewport** (a
//! native window of the same loop), mirroring the original PyQt app's single
//! Qt event loop with many QDialog windows.
//!
//! The host also owns the tray tick (menu events, status poll, icon
//! animation) that used to be the `run_tray` loop, and — in window mode (no
//! tray host or `--window`) — the visible control window that replaces the
//! old `ControlApp`.
//!
//! Viewport lifecycle (verified by `examples/viewport_spike.rs`):
//!  - `Context::show_viewport_deferred` must be re-registered EVERY pass while
//!    a dialog should exist (egui drops child viewports unused in a pass);
//!  - the root window is created hidden in tray mode (`with_visible(false)`) —
//!    hidden windows still run `logic()` (ticks) but not `ui()`;
//!  - closing: the dialog sets `should_close` (buttons) or the user hits the
//!    window X (`ViewportInfo::close_requested`) — the host drops the entry,
//!    stops registering it (the window goes away) and persists the geometry.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Ui, ViewportBuilder, ViewportId};
use tray_icon::menu::{Icon as MenuIcon, IconMenuItemBuilder, Menu, MenuEvent, MenuId, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::icon;
use crate::i18n;
use crate::paths;
use crate::service;
use super::{
    DialogKind, MIN_GEO_H, MIN_GEO_W, Shared, engine_is_active, start_backend, stop_backend,
    about, bench, engine_config, engine_version, file_picker, logs, model_params, models, password,
    settings, setup_wizard, torrent_search, torrent_share,
};

/// How the host was launched: tray icon + hidden root window, or a visible
/// control window (no tray host available, or `--window`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostMode {
    Tray,
    Window,
    /// A dialog child process (tray daemon mode): the root window IS the
    /// dialog; nested dialogs (file picker, …) open as viewports of it.
    Dialog,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingAction {
    Start,
    Stop,
}

/// Type-erased open dialog.
enum DialogState {
    About(about::AboutApp),
    Settings(settings::SettingsApp),
    Logs(logs::LogsApp),
    Models(models::ModelsApp),
    EngineVersion(engine_version::EngineVersionApp),
    EngineConfig(engine_config::EngineConfigApp),
    TorrentSearch(torrent_search::TorrentSearchApp),
    TorrentShare(torrent_share::TorrentShareApp),
    Bench(bench::BenchApp),
    ModelParams(model_params::ModelParamsApp),
    Password(password::PasswordApp),
    FilePicker(file_picker::FilePickerApp),
    SetupWizard(setup_wizard::SetupWizardApp),
}

impl DialogState {
    fn render(&mut self, ui: &mut Ui) {
        match self {
            DialogState::About(a) => a.render(ui),
            DialogState::Settings(a) => a.render(ui),
            DialogState::Logs(a) => a.render(ui),
            DialogState::Models(a) => a.render(ui),
            DialogState::EngineVersion(a) => a.render(ui),
            DialogState::EngineConfig(a) => a.render(ui),
            DialogState::TorrentSearch(a) => a.render(ui),
            DialogState::TorrentShare(a) => a.render(ui),
            DialogState::Bench(a) => a.render(ui),
            DialogState::ModelParams(a) => a.render(ui),
            DialogState::Password(a) => a.render(ui),
            DialogState::FilePicker(a) => a.render(ui),
            DialogState::SetupWizard(a) => a.render(ui),
        }
    }
    /// Content-fit initial size for dialogs with a headless measurement
    /// (Settings / wizard); other dialogs keep their default (scrollable).
    fn auto_size(&self) -> Option<[f32; 2]> {
        match self {
            DialogState::Settings(a) => Some(a.auto_size()),
            DialogState::SetupWizard(a) => Some(a.auto_size()),
            _ => None,
        }
    }
    fn should_close(&self) -> bool {
        match self {
            DialogState::About(a) => a.should_close,
            DialogState::Settings(a) => a.should_close,
            DialogState::Logs(a) => a.should_close,
            DialogState::Models(a) => a.should_close,
            DialogState::EngineVersion(a) => a.should_close,
            DialogState::EngineConfig(a) => a.should_close,
            DialogState::TorrentSearch(a) => a.should_close,
            DialogState::TorrentShare(a) => a.should_close,
            DialogState::Bench(a) => a.should_close,
            DialogState::ModelParams(a) => a.should_close,
            DialogState::Password(a) => a.should_close,
            DialogState::FilePicker(a) => a.should_close,
            DialogState::SetupWizard(a) => a.should_close,
        }
    }
}

/// One open dialog: viewport id + geometry tracking + state.
struct DialogEntry {
    id: ViewportId,
    /// The kind that opened it (window title with parity to the original).
    kind: DialogKind,
    /// Initial viewport size (content-fit for non-resizable dialogs).
    initial_size: [f32; 2],
    /// `window_sizes` config key (also the viewport title).
    geo_key: String,
    /// Last tracked geometry ([w, h] or [w, h, x, y]); persisted on close.
    current_geo: Arc<Mutex<Vec<u32>>>,
    state: Arc<Mutex<DialogState>>,
    /// Set from the viewport's own ui pass when its window was closed via the
    /// window X: eframe pushes `ViewportEvent::Close` into the child's event
    /// list, but the child's pass clears it right after — and the root tick
    /// may read it only afterwards (race). Latching it here (while the event
    /// is still visible in this pass's input) makes the X close deterministic.
    force_close: Arc<AtomicBool>,
    /// The initial size was applied to the viewport (first pass only — later
    /// passes must NOT re-send it, or a manual user resize would be reverted).
    size_applied: Arc<AtomicBool>,
}

/// Create the dialog state and push a registry entry (no-op if the viewport
/// id is already open). Shared by the host opener and the host itself.
fn open_dialog(shared: Shared, registry: Arc<Mutex<Vec<DialogEntry>>>, kind: DialogKind) {
    let id = kind.viewport_id();
    {
        let reg = registry.lock().unwrap();
        if reg.iter().any(|e| e.id == id) {
            return; // already open
        }
    }
    let geo_key = kind.geo_key().to_string();
    let default_size = kind.default_size();
    let kind_for_entry = kind.clone();
    // Fixed-size dialogs ignore saved geometry (their size is content-driven).
    let saved = if kind.resizable() {
        shared.with_config(|c| c.window_sizes.get(&geo_key).cloned())
    } else {
        None
    };
    let current_geo = Arc::new(Mutex::new(saved.unwrap_or_default()));
    let state = build_state(shared.clone(), kind.clone());
    let initial_size = state.auto_size().unwrap_or(default_size);
    registry.lock().unwrap().push(DialogEntry {
        id,
        kind: kind_for_entry,
        geo_key,
        initial_size,
        current_geo,
        state: Arc::new(Mutex::new(state)),
        force_close: Arc::new(AtomicBool::new(false)),
        size_applied: Arc::new(AtomicBool::new(false)),
    });
}

/// Create the dialog state for `kind` (no registry bookkeeping).
fn build_state(shared: Shared, kind: DialogKind) -> DialogState {
    match kind {
        DialogKind::About => DialogState::About(about::AboutApp::new(shared.clone())),
        DialogKind::Settings => DialogState::Settings(settings::SettingsApp::new(shared.clone())),
        DialogKind::Logs => DialogState::Logs(logs::LogsApp::new(shared.clone())),
        DialogKind::Models => DialogState::Models(models::ModelsApp::new(shared.clone())),
        DialogKind::EngineVersion => {
            DialogState::EngineVersion(engine_version::EngineVersionApp::new(shared.clone()))
        }
        DialogKind::EngineConfig => {
            DialogState::EngineConfig(engine_config::EngineConfigApp::new(shared.clone()))
        }
        DialogKind::TorrentSearch(prefill) => {
            DialogState::TorrentSearch(torrent_search::TorrentSearchApp::new(shared.clone(), prefill))
        }
        DialogKind::TorrentShare => {
            DialogState::TorrentShare(torrent_share::TorrentShareApp::new(shared.clone()))
        }
        DialogKind::Bench(name, path) => {
            DialogState::Bench(bench::BenchApp::new(shared.clone(), name, path))
        }
        DialogKind::ModelParams(path) => {
            DialogState::ModelParams(model_params::ModelParamsApp::new(shared.clone(), path))
        }
        DialogKind::Password(tx) => {
            DialogState::Password(password::PasswordApp::new(shared.clone(), Some(tx)))
        }
        DialogKind::FilePicker {
            dir,
            title,
            initial,
            tx,
        } => DialogState::FilePicker(file_picker::FilePickerApp::new(
            shared.clone(),
            dir,
            title,
            initial,
            tx,
        )),
        DialogKind::SetupWizard => {
            DialogState::SetupWizard(setup_wizard::SetupWizardApp::new(shared.clone()))
        }
    }
}

/// Root-window size for a dialog child process: content-fit measurement for
/// dialogs that have one (Settings / wizard), default size otherwise. Called
/// before the window is created (Wayland cannot resize a mapped toplevel).
pub fn dialog_root_size(shared: &Shared, kind: &DialogKind) -> [f32; 2] {
    // Resizable dialogs remember the user's manual resize; non-resizable ones
    // are content-computed (headless measurement).
    if kind.resizable() {
        let key = kind.geo_key();
        if let Some(g) = shared.with_config(|c| c.window_sizes.get(key).cloned()) {
            if g.len() >= 2 && g[0] >= MIN_GEO_W && g[1] >= MIN_GEO_H {
                return [g[0] as f32, g[1] as f32];
            }
        }
    }
    let state = build_state(shared.clone(), kind.clone());
    state.auto_size().unwrap_or_else(|| kind.default_size())
}

/// The tray menu (same items/ids as the old `run_tray` menu), with the
/// original's monochrome item glyphs when `show_icons` is set.
fn build_menu(active: bool, show_icons: bool, theme: &str) -> Menu {
    let dark_bg = theme == "dark";
    let menu = Menu::new();
    let mk = |id: &str, text: String, enabled: bool, glyph: Option<&str>| {
        let ic = glyph.and_then(|k| {
            if show_icons {
                MenuIcon::from_rgba(icon::make_mono_menu_icon(k, 20, dark_bg), 20, 20).ok()
            } else {
                None
            }
        });
        IconMenuItemBuilder::new()
            .id(MenuId::new(id))
            .text(text)
            .enabled(enabled)
            .icon(ic)
            .build()
    };

    let status_ic = MenuIcon::from_rgba(
        icon::make_hex_icon(24, if active { "#22C55E" } else { "#71717A" }),
        24,
        24,
    )
    .ok();
    let status = IconMenuItemBuilder::new()
        .id(MenuId::new("status"))
        .text(if active {
            i18n::tr("Status: running")
        } else {
            i18n::tr("Status: stopped")
        })
        .enabled(false)
        .icon(status_ic)
        .build();
    let _ = menu.append(&status);
    let sep1 = PredefinedMenuItem::separator();
    let _ = menu.append(&sep1);

    let toggle = mk(
        "toggle",
        if active {
            i18n::tr("Stop engine")
        } else {
            i18n::tr("Start engine")
        },
        true,
        Some(if active { "stop" } else { "start" }),
    );
    let _ = menu.append(&toggle);

    let log = mk("log", i18n::tr("View Logs"), true, Some("logs"));
    let _ = menu.append(&log);
    let monitor = mk("monitor", i18n::tr("Monitoring"), true, Some("monitor"));
    let _ = menu.append(&monitor);
    let models = mk("models", i18n::tr("Models Manager"), true, Some("models"));
    let _ = menu.append(&models);
    let share = mk("share", i18n::tr("Torrent distribution…"), true, Some("torrent"));
    let _ = menu.append(&share);
    let tsearch = mk("torrent_search", i18n::tr("Torrent Search"), true, None);
    let _ = menu.append(&tsearch);
    let update = mk("update", i18n::tr("Engine Version"), true, Some("engine"));
    let _ = menu.append(&update);
    let settings = mk("settings", i18n::tr("Settings"), true, Some("settings"));
    let _ = menu.append(&settings);
    let about = mk("about", i18n::tr("About"), true, Some("about"));
    let _ = menu.append(&about);

    let sep2 = PredefinedMenuItem::separator();
    let _ = menu.append(&sep2);
    let quit = mk("quit", i18n::tr("Quit"), true, Some("quit"));
    let _ = menu.append(&quit);

    menu
}

/// Open the engine monitoring window (parity with the original's embedded
/// QWebEngineView dialog): the standalone window process when the environment
/// can run it, the browser otherwise.
pub fn open_monitor(shared: &Shared) {
    let cfg = shared.config();
    let url = crate::engine::resolve_monitor_url(&cfg, &shared.sudo);
    // Prefer the standalone monitor window (the original's embedded
    // QWebEngineView dialog); fall back to the browser when the window
    // cannot run (missing GTK/WebKit, spawn failure, immediate crash).
    #[cfg(unix)]
    {
        if let Ok(exe) = std::env::current_exe() {
            let mut cmd = std::process::Command::new(exe);
            cmd.arg("--monitor-window").arg(&url);
            if let Ok(mut child) = cmd.spawn() {
                let url_fb = url.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(800));
                    if let Ok(Some(status)) = child.try_wait() {
                        if !status.success() {
                            let _ = open::that(&url_fb);
                        }
                    }
                });
                return;
            }
        }
    }
    let _ = open::that(&url);
}

/// Build the tray icon (icon + menu + tooltip). Err when no tray host is
/// available (the caller then falls back to the visible control window).
pub fn build_tray(active: bool, show_icons: bool, theme: &str) -> Result<TrayIcon, String> {
    let rgba = icon::make_logo_icon(64, active, theme);
    let tray_icon = Icon::from_rgba(rgba, 64, 64).map_err(|e| format!("icon: {e}"))?;
    let menu = build_menu(active, show_icons, theme);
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

/// The single-event-loop host app: tray tick + dialog viewports + (window
/// mode) the control UI in the root window.
pub struct HostApp {
    shared: Shared,
    tray: Option<TrayIcon>,
    #[allow(dead_code)]
    mode: HostMode,
    registry: Arc<Mutex<Vec<DialogEntry>>>,
    // --- tick state (old `run_tray`) ---
    last_poll: Instant,
    last_anim: Instant,
    spin_step: u32,
    animating: bool,
    last_active: Option<bool>,
    pending: Option<PendingAction>,
    pwd_rx: Option<Receiver<bool>>,
    /// Open the setup wizard on the first tick (first run / `--wizard`).
    wizard_requested: bool,
    /// Dialog-mode child process: the root window IS this dialog.
    dialog_main: Option<DialogState>,
    /// Last tracked geometry of the dialog-mode root window.
    root_geo: Arc<Mutex<Vec<u32>>>,
    /// Last tray-menu/icon config values we built with (rebuild on change).
    last_show_icons: bool,
    last_theme: String,
    /// Last applied system theme (window visuals follow the system).
    system_theme: String,
    last_theme_check: std::time::Instant,
}

impl HostApp {
    pub fn new(shared: Shared, tray: Option<TrayIcon>, mode: HostMode, wizard_needed: bool) -> Self {
        let registry: Arc<Mutex<Vec<DialogEntry>>> = Arc::new(Mutex::new(Vec::new()));
        // Install the opener so dialogs (and the menu layer) can open other
        // dialogs through `Shared::open_dialog`.
        let sh = shared.clone();
        let reg = registry.clone();
        shared.install_dialog_opener(Arc::new(move |kind| {
            open_dialog(sh.clone(), reg.clone(), kind);
        }));
        let last_active = Some(engine_is_active(&shared));
        let (last_show_icons, last_theme) =
            shared.with_config(|c| (c.show_menu_icons, c.icon_theme.clone()));
        Self {
            shared,
            tray,
            mode,
            registry,
            last_poll: Instant::now() - Duration::from_secs(10),
            last_anim: Instant::now(),
            spin_step: 0,
            animating: false,
            last_active,
            pending: None,
            pwd_rx: None,
            wizard_requested: wizard_needed,
            dialog_main: None,
            root_geo: Arc::new(Mutex::new(Vec::new())),
            last_show_icons,
            last_theme,
            system_theme: String::new(),
            // Apply the system theme on the very first tick.
            last_theme_check: std::time::Instant::now() - Duration::from_secs(31),
        }
    }

    /// Dialog child process host: the root window is the dialog itself;
    /// nested dialogs (file picker, …) open as viewports of this process.
    pub fn new_dialog(shared: Shared, kind: DialogKind) -> Self {
        let registry: Arc<Mutex<Vec<DialogEntry>>> = Arc::new(Mutex::new(Vec::new()));
        let sh = shared.clone();
        let reg = registry.clone();
        shared.install_dialog_opener(Arc::new(move |k| {
            open_dialog(sh.clone(), reg.clone(), k);
        }));
        let (last_show_icons, last_theme) =
            shared.with_config(|c| (c.show_menu_icons, c.icon_theme.clone()));
        // The password prompt in a dialog child has no in-process channel:
        // the success path reports via IPC (Msg::SudoSet) instead.
        let state = if matches!(kind, DialogKind::Password(_)) {
            DialogState::Password(password::PasswordApp::new(shared.clone(), None))
        } else {
            build_state(shared.clone(), kind.clone())
        };
        let last_active = Some(engine_is_active(&shared));
        Self {
            shared,
            tray: None,
            mode: HostMode::Dialog,
            registry,
            last_poll: Instant::now(),
            last_anim: Instant::now(),
            spin_step: 0,
            animating: false,
            last_active,
            pending: None,
            pwd_rx: None,
            wizard_requested: false,
            dialog_main: Some(state),
            root_geo: Arc::new(Mutex::new(Vec::new())),
            last_show_icons,
            last_theme,
            system_theme: String::new(),
            last_theme_check: std::time::Instant::now(),
        }
    }

    fn open_monitor(&self) {
        open_monitor(&self.shared);
    }

    /// The dialog-mode root window geometry slot (the child process persists
    /// it after its event loop ends).
    pub fn geo_slot(&self) -> Arc<Mutex<Vec<u32>>> {
        self.root_geo.clone()
    }

    fn dispatch_menu(&mut self, id: &str) {
        match id {
            "quit" => std::process::exit(0),
            "monitor" => self.open_monitor(),
            "log" => self.shared.open_dialog(DialogKind::Logs),
            "models" => self.shared.open_dialog(DialogKind::Models),
            "share" => self.shared.open_dialog(DialogKind::TorrentShare),
            "torrent_search" => self.shared.open_dialog(DialogKind::TorrentSearch(None)),
            "update" => self.shared.open_dialog(DialogKind::EngineVersion),
            "settings" => self.shared.open_dialog(DialogKind::Settings),
            "about" => self.shared.open_dialog(DialogKind::About),
            "toggle" => self.handle_toggle(),
            _ => {}
        }
    }

    fn handle_toggle(&mut self) {
        let cfg = self.shared.config();
        let active = engine_is_active(&self.shared);
        let action = if active { PendingAction::Stop } else { PendingAction::Start };

        // Daemon mode needs sudo (Unix); prompt if no password is cached. On
        // Windows SCM control needs no password.
        if cfg.launch_mode_is_daemon()
            && service::daemon_requires_password()
            && self.shared.sudo.password().is_empty()
        {
            self.pending = Some(action);
            let (tx, rx) = channel::<bool>();
            self.pwd_rx = Some(rx);
            self.shared.open_dialog(DialogKind::Password(tx));
            return;
        }
        self.execute(action);
    }

    fn execute(&mut self, action: PendingAction) {
        match action {
            PendingAction::Start => {
                let _ = start_backend(&self.shared);
            }
            PendingAction::Stop => {
                stop_backend(&self.shared);
            }
        }
    }

    /// Rebuild tray icon/menu/tooltip when the engine state changed.
    fn refresh_tray(&mut self) {
        let active = engine_is_active(&self.shared);
        if Some(active) == self.last_active {
            return;
        }
        self.last_active = Some(active);
        let Some(tray) = self.tray.as_ref() else { return };
        let (show_icons, theme) =
            self.shared.with_config(|c| (c.show_menu_icons, c.icon_theme.clone()));
        let rgba = icon::make_logo_icon(64, active, &theme);
        if let Ok(new_icon) = Icon::from_rgba(rgba, 64, 64) {
            let _ = tray.set_icon(Some(new_icon));
        }
        tray.set_menu(Some(Box::new(build_menu(active, show_icons, &theme))));
        let tooltip = if active {
            i18n::tr("Status: running")
        } else {
            i18n::tr("Status: stopped")
        };
        let _ = tray.set_tooltip(Some(tooltip));
    }

    /// Registry maintenance: drop closed dialogs (persisting geometry) and
    /// re-register every open dialog as a viewport (egui drops child
    /// viewports that are not re-registered in a pass).
    fn maintain_dialogs(&mut self, ctx: &egui::Context) {
        // 1. Close handling: internal `should_close` or the window X button.
        let mut to_remove: Vec<usize> = Vec::new();
        {
            let reg = self.registry.lock().unwrap();
            for (i, entry) in reg.iter().enumerate() {
                let x_closed = ctx
                    .input(|i| {
                        i.raw
                            .viewports
                            .get(&entry.id)
                            .map(|vi| vi.close_requested())
                            .unwrap_or(false)
                    });
                if entry.state.lock().unwrap().should_close()
                    || entry.force_close.load(Ordering::Relaxed)
                    || x_closed
                {
                    to_remove.push(i);
                }
            }
        }
        if !to_remove.is_empty() {
            let mut reg = self.registry.lock().unwrap();
            for i in to_remove.into_iter().rev() {
                let entry = reg.remove(i);
                // Persist the last geometry (size always; position where the
                // platform reports it — X11).
                let geo = entry.current_geo.lock().unwrap().clone();
                if entry.kind.resizable()
                    && geo.len() >= 2
                    && geo[0] >= MIN_GEO_W
                    && geo[1] >= MIN_GEO_H
                {
                    {
                        let mut cfg = self.shared.cfg.lock().unwrap();
                        cfg.window_sizes.insert(entry.geo_key.clone(), geo);
                    }
                    self.shared.save_config();
                }
            }
        }
        // 2. Re-register every open dialog (EVERY pass — see module docs).
        let cfg = self.shared.config();
        let snapshot: Vec<(
            ViewportId,
            String,
            bool,
            [f32; 2],
            Arc<Mutex<DialogState>>,
            Arc<Mutex<Vec<u32>>>,
            Arc<AtomicBool>,
            Arc<AtomicBool>,
            Option<[f32; 2]>,
        )> = {
            let reg = self.registry.lock().unwrap();
            reg.iter()
                .map(|e| (
                    e.id,
                    e.kind.title(&cfg),
                    e.kind.resizable(),
                    e.initial_size,
                    e.state.clone(),
                    e.current_geo.clone(),
                    e.force_close.clone(),
                    e.size_applied.clone(),
                    e.kind.min_size(),
                ))
                .collect()
        };
        for (id, title, resizable, default_size, state, geo_slot, force_close_slot, size_applied, min_size) in snapshot {
            // Resizable dialogs restore the user's last manual geometry (the
            // tracked slot was initialised from `window_sizes` at open);
            // non-resizable ones keep their content-computed size.
            let saved = if resizable {
                geo_slot
                    .lock()
                    .ok()
                    .and_then(|g| (g.len() >= 2).then(|| g.clone()))
            } else {
                None
            };
            let mut initial = default_size;
            if let Some(g) = saved.as_ref() {
                if g.len() >= 2 && g[0] >= MIN_GEO_W && g[1] >= MIN_GEO_H {
                    initial = [g[0] as f32, g[1] as f32];
                }
            }
            let mut builder = ViewportBuilder::default()
                .with_title(title)
                .with_resizable(resizable);
            if let Some(min) = min_size {
                builder = builder.with_min_inner_size(min);
            }
            // The initial size is sent ONCE (first pass): re-sending it every
            // pass would revert a manual user resize.
            let apply_size = !size_applied.load(Ordering::Relaxed);
            if apply_size {
                builder = builder.with_inner_size(initial);
            }
            if let Some(g) = saved.as_ref() {
                if g.len() >= 4 {
                    builder = builder.with_position([g[2] as f32, g[3] as f32]);
                }
            }
            let vid = id;
            ctx.show_viewport_deferred(id, builder, move |ui, _class| {
                // Latch the window-X close while the event is still visible:
                // eframe pushes `ViewportEvent::Close` into the child's event
                // list on `CloseRequested`, but the child's own pass clears it
                // right after rendering — the root tick may read it only one
                // pass later (race). Checking it here (inside this viewport's
                // pass) makes the X close deterministic.
                let x_closed = ui
                    .input(|i| {
                        i.raw
                            .viewports
                            .get(&vid)
                            .map(|vi| vi.close_requested())
                            .unwrap_or(false)
                    });
                if x_closed {
                    let _ = force_close_slot.store(true, Ordering::Relaxed);
                }
                // Geometry tracking (mirrors the old GeoApp).
                let size = ui.max_rect().size();
                let w = size.x as u32;
                let h = size.y as u32;
                if w >= MIN_GEO_W && h >= MIN_GEO_H {
                    let pos = ui
                        .ctx()
                        .input(|i| i.raw.viewports.get(&vid).and_then(|vi| vi.inner_rect))
                        .map(|r| (r.min.x, r.min.y));
                    let next = match pos {
                        Some((x, y)) => vec![w, h, x as u32, y as u32],
                        None => vec![w, h],
                    };
                    if let Ok(mut geo) = geo_slot.lock() {
                        if *geo != next {
                            *geo = next;
                        }
                    }
                }
                // Render the dialog.
                let mut s = state.lock().unwrap();
                s.render(ui);
            });
            if apply_size {
                size_applied.store(true, Ordering::Relaxed);
            }
        }
    }
}

impl eframe::App for HostApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Dialog child process: the root window is the dialog; only nested
        // viewports (file picker, …) need maintenance — no tray, no polling.
        if self.mode == HostMode::Dialog {
            self.maintain_dialogs(ctx);
            ctx.request_repaint_after(Duration::from_millis(50));
            return;
        }
        // 0. First-run wizard (the startup decision — force or auto-open when
        //    the engine is not set up — was made in main; open it here).
        if self.wizard_requested {
            self.wizard_requested = false;
            self.shared.open_dialog(DialogKind::SetupWizard);
        }
        // 1. Menu events.
        loop {
            match MenuEvent::receiver().try_recv() {
                Ok(ev) => {
                    let id = ev.id().0.clone();
                    self.dispatch_menu(&id);
                }
                Err(_) => break, // Empty: normal
            }
        }
        // 2. Tray icon events (clicks): the menu covers v1 (as before).
        while let Ok(_ev) = TrayIconEvent::receiver().try_recv() {}
        // 3. Sudo password result → run the pending action.
        if let Some(rx) = self.pwd_rx.as_ref() {
            if let Ok(ok) = rx.try_recv() {
                self.pwd_rx = None;
                if ok {
                    if let Some(action) = self.pending.take() {
                        self.execute(action);
                        self.refresh_tray();
                    }
                } else {
                    self.pending = None;
                }
            }
        }
        // 4. Status polling.
        let poll_ms = self.shared.with_config(|c| c.poll_ms).max(500);
        // System theme follow-up (cached; gsettings/file reads are cheap but
        // not per-frame).
        if self.last_theme_check.elapsed() >= Duration::from_secs(30) {
            self.last_theme_check = std::time::Instant::now();
            let theme = crate::config::detect_system_theme();
            if theme != self.system_theme {
                self.system_theme = theme.clone();
                ctx.set_visuals(if theme == "light" {
                    egui::Visuals::light()
                } else {
                    egui::Visuals::dark()
                });
            }
        }
        if self.last_poll.elapsed() >= Duration::from_millis(poll_ms) {
            self.last_poll = Instant::now();
            self.refresh_tray();
            // Rebuild menu/icon when the tray-appearance config changed.
            let (show_icons, theme) =
                self.shared.with_config(|c| (c.show_menu_icons, c.icon_theme.clone()));
            if show_icons != self.last_show_icons || theme != self.last_theme {
                self.last_show_icons = show_icons;
                self.last_theme = theme.clone();
                if let Some(tray) = self.tray.as_ref() {
                    let active = self.last_active.unwrap_or(false);
                    tray.set_menu(Some(Box::new(build_menu(active, show_icons, &theme))));
                    let rgba = if self.animating {
                        icon::make_logo_icon_busy(64, active, self.spin_step, &theme)
                    } else {
                        icon::make_logo_icon(64, active, &theme)
                    };
                    if let Ok(new_icon) = Icon::from_rgba(rgba, 64, 64) {
                        let _ = tray.set_icon(Some(new_icon));
                    }
                }
            }
        }
        // 5. Icon animation while background work is in flight.
        let busy = self.shared.activity.load(Ordering::Relaxed) > 0;
        let anim_enabled = self.shared.with_config(|c| c.icon_animation);
        if busy && anim_enabled {
            if self.last_anim.elapsed() >= Duration::from_millis(150) {
                self.last_anim = Instant::now();
                self.spin_step = self.spin_step.wrapping_add(1);
                let active = self.last_active.unwrap_or(false);
                let theme = self.shared.with_config(|c| c.icon_theme.clone());
                let rgba = icon::make_logo_icon_busy(64, active, self.spin_step, &theme);
                if let (Some(tray), Ok(new_icon)) = (self.tray.as_ref(), Icon::from_rgba(rgba, 64, 64)) {
                    let _ = tray.set_icon(Some(new_icon));
                }
            }
            self.animating = true;
        } else if self.animating {
            // Work finished → restore the static icon.
            self.animating = false;
            let theme = self.shared.with_config(|c| c.icon_theme.clone());
            let rgba = icon::make_logo_icon(64, self.last_active.unwrap_or(false), &theme);
            if let (Some(tray), Ok(new_icon)) = (self.tray.as_ref(), Icon::from_rgba(rgba, 64, 64)) {
                let _ = tray.set_icon(Some(new_icon));
            }
        }
        // 6. Dialog viewports.
        self.maintain_dialogs(ctx);
        // Efficient wakeup: ~20 ticks/s while idle.
        ctx.request_repaint_after(Duration::from_millis(50));
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        // eframe's default is a semi-transparent near-black; follow the
        // applied visuals instead (system theme).
        let c = visuals.panel_fill;
        egui::Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 255)
            .to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        // Dialog child process: the root window IS the dialog.
        if self.mode == HostMode::Dialog {
            if let Some(state) = self.dialog_main.as_mut() {
                let close = state.should_close();
                state.render(ui);
                if close {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            // Geometry tracking (persisted on exit; a manual resize must be
            // remembered — the next open restores it).
            let size = ui.max_rect().size();
            let w = size.x as u32;
            let h = size.y as u32;
            if w >= MIN_GEO_W && h >= MIN_GEO_H {
                let pos = ui
                    .ctx()
                    .input(|i| {
                        i.raw
                            .viewports
                            .get(&ViewportId::ROOT)
                            .and_then(|vi| vi.inner_rect)
                    })
                    .map(|r| (r.min.x, r.min.y));
                if let Ok(mut g) = self.root_geo.lock() {
                    *g = match pos {
                        Some((x, y)) => vec![w, h, x as u32, y as u32],
                        None => vec![w, h],
                    };
                }
            }
            return;
        }
        // Root window content — only in window mode. In tray mode the root is
        // hidden (X11) or an invisible 1-px window (Wayland, where the client
        // cannot hide a mapped toplevel): never render the control buttons.
        if self.mode == HostMode::Tray {
            return;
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
                self.handle_toggle();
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
                        0 => self.shared.open_dialog(DialogKind::Models),
                        1 => self.shared.open_dialog(DialogKind::Settings),
                        2 => self.shared.open_dialog(DialogKind::Logs),
                        3 => self.open_monitor(),
                        4 => self.shared.open_dialog(DialogKind::TorrentShare),
                        5 => self.shared.open_dialog(DialogKind::TorrentSearch(None)),
                        6 => self.shared.open_dialog(DialogKind::EngineVersion),
                        _ => self.shared.open_dialog(DialogKind::About),
                    }
                }
            }
            ui.add_space(8.0);
            if ui.button(i18n::tr("Quit")).clicked() {
                std::process::exit(0);
            }
        });
    }
}
// ---------------------------------------------------------------------------
// Tray daemon (Unix only): tray icon + menu + status poll + IPC from dialog
// child processes — WITHOUT any eframe window. On Wayland a mapped toplevel
// always gets a taskbar entry, so the tray daemon maps nothing: every dialog
// runs as a child process (its window is a real, visible one; the entry
// disappears when the dialog closes). The daemon owns what the children ask
// it for: the seeder map, the engine process group, the sudo password cache
// and config reloads.
// ---------------------------------------------------------------------------

/// Spawn a dialog child and track it (killed on quit).
#[cfg(unix)]
fn daemon_spawn(children: &mut Vec<std::process::Child>, kind: DialogKind) {
    if let Some(c) = super::spawn_dialog(&kind) {
        children.push(c);
    }
}

#[cfg(unix)]
fn daemon_execute(shared: &Shared, action: PendingAction) {
    match action {
        PendingAction::Start => {
            let _ = start_backend(shared);
        }
        PendingAction::Stop => {
            stop_backend(shared);
        }
    }
}

#[cfg(unix)]
fn cfg_mtime() -> Option<std::time::SystemTime> {
    std::fs::metadata(paths::config_path())
        .and_then(|m| m.modified())
        .ok()
}

/// Run the tray daemon loop (never returns).
#[cfg(unix)]
pub fn run_tray_daemon(shared: Shared, tray: TrayIcon, wizard_needed: bool) -> ! {
    use std::sync::mpsc;

    // IPC: listener thread → daemon loop.
    let (tx, rx) = mpsc::channel::<crate::ipc::Msg>();
    let shared_listener = shared.clone();
    std::thread::spawn(move || crate::ipc::listen_loop(tx, shared_listener));
    // Sudo password slot (inline NeedSudo answers for dialog children).
    let sudo_slot = Arc::new(Mutex::new(shared.sudo.password()));
    crate::ipc::set_sudo_slot(sudo_slot.clone());

    let mut children: Vec<std::process::Child> = Vec::new();
    let mut pending: Option<PendingAction> = None;
    let mut wizard_requested = wizard_needed;
    let mut last_poll = Instant::now() - Duration::from_secs(10);
    let mut last_anim = Instant::now();
    let mut spin_step: u32 = 0;
    let mut animating = false;
    let mut last_active = Some(engine_is_active(&shared));
    let (mut last_show_icons, mut last_theme, mut last_lang) =
        shared.with_config(|c| (c.show_menu_icons, c.icon_theme.clone(), c.lang.clone()));
    let mut last_cfg_mtime = cfg_mtime();
    // Force an immediate first poll.
    let mut force_poll = false;

    loop {
        std::thread::sleep(Duration::from_millis(50));

        // 0. First-run wizard (decision made in main; open the child here).
        if wizard_requested {
            wizard_requested = false;
            daemon_spawn(&mut children, DialogKind::SetupWizard);
        }

        // 1. Menu events.
        loop {
            match MenuEvent::receiver().try_recv() {
                Ok(ev) => {
                    let id = ev.id().0.clone();
                    match id.as_str() {
                        "quit" => {
                            for c in children.iter_mut() {
                                let _ = c.kill();
                            }
                            std::process::exit(0);
                        }
                        "monitor" => open_monitor(&shared),
                        "log" => daemon_spawn(&mut children, DialogKind::Logs),
                        "models" => daemon_spawn(&mut children, DialogKind::Models),
                        "share" => daemon_spawn(&mut children, DialogKind::TorrentShare),
                        "torrent_search" => {
                            daemon_spawn(&mut children, DialogKind::TorrentSearch(None))
                        }
                        "update" => daemon_spawn(&mut children, DialogKind::EngineVersion),
                        "settings" => daemon_spawn(&mut children, DialogKind::Settings),
                        "about" => daemon_spawn(&mut children, DialogKind::About),
                        "toggle" => {
                            // A pending password prompt is already open.
                            if pending.is_some() {
                                continue;
                            }
                            let cfg = shared.config();
                            let active = engine_is_active(&shared);
                            let action =
                                if active { PendingAction::Stop } else { PendingAction::Start };
                            // Daemon mode needs sudo (Unix); prompt via a
                            // password child when none is cached. Windows SCM
                            // control needs no password.
                            if cfg.launch_mode_is_daemon()
                                && service::daemon_requires_password()
                                && shared.sudo.password().is_empty()
                            {
                                pending = Some(action);
                                let (tx_pw, _rx_pw) = channel::<bool>();
                                daemon_spawn(&mut children, DialogKind::Password(tx_pw));
                            } else {
                                daemon_execute(&shared, action);
                                force_poll = true;
                            }
                        }
                        _ => {}
                    }
                }
                Err(_) => break, // Empty: normal
            }
        }
        // 2. Tray icon events (the menu covers v1).
        while let Ok(_ev) = TrayIconEvent::receiver().try_recv() {}

        // 3. IPC messages from dialog children.
        while let Ok(msg) = rx.try_recv() {
            match msg {
                crate::ipc::Msg::SeedStart(spec) => {
                    let sh = shared.clone();
                    std::thread::spawn(move || super::start_seeding(sh, *spec));
                }
                crate::ipc::Msg::SeedStop(name) => super::stop_seeding(&shared, &name),
                crate::ipc::Msg::Activity(d) => {
                    if d >= 0 {
                        for _ in 0..d {
                            shared.activity.fetch_add(1, Ordering::SeqCst);
                        }
                    } else {
                        for _ in 0..(-d) {
                            if shared.activity.load(Ordering::SeqCst) > 0 {
                                shared.activity.fetch_sub(1, Ordering::SeqCst);
                            }
                        }
                    }
                }
                crate::ipc::Msg::EngineGroup(gid) => {
                    *shared.engine_group.lock().unwrap() = Some(gid);
                }
                crate::ipc::Msg::ConfigChanged => super::reload_config(&shared),
                crate::ipc::Msg::SudoSet(pw) => {
                    shared.sudo.set_password(&pw);
                    if let Ok(mut slot) = sudo_slot.lock() {
                        *slot = pw;
                    }
                    super::reload_config(&shared);
                    if let Some(action) = pending.take() {
                        daemon_execute(&shared, action);
                        force_poll = true;
                    }
                }
                crate::ipc::Msg::NeedSudo
                | crate::ipc::Msg::SudoGot(_)
                | crate::ipc::Msg::EngineActiveQuery
                | crate::ipc::Msg::EngineActive(_)
                | crate::ipc::Msg::StopEngineRequest
                | crate::ipc::Msg::StopEngineDone(_)
                | crate::ipc::Msg::StartEngineRequest
                | crate::ipc::Msg::StartEngineDone(_) => {}
            }
        }

        // 4. Reap finished dialog children.
        children.retain_mut(|c| matches!(c.try_wait(), Ok(None)));

        // 5. Status polling.
        let poll_ms = shared.with_config(|c| c.poll_ms).max(500);
        if force_poll || last_poll.elapsed() >= Duration::from_millis(poll_ms) {
            force_poll = false;
            last_poll = Instant::now();
            // Config file changed on disk (a child saved it; also covers a
            // child that died before sending ConfigChanged).
            if let Some(m) = cfg_mtime() {
                if Some(m) != last_cfg_mtime {
                    last_cfg_mtime = Some(m);
                    super::reload_config(&shared);
                }
            }
            // Tray icon/tooltip on engine-state change.
            let active = engine_is_active(&shared);
            if Some(active) != last_active {
                last_active = Some(active);
                let (si, th) = shared.with_config(|c| (c.show_menu_icons, c.icon_theme.clone()));
                let rgba = icon::make_logo_icon(64, active, &th);
                if let Ok(new_icon) = Icon::from_rgba(rgba, 64, 64) {
                    let _ = tray.set_icon(Some(new_icon));
                }
                tray.set_menu(Some(Box::new(build_menu(active, si, &th))));
                let tooltip = if active {
                    i18n::tr("Status: running")
                } else {
                    i18n::tr("Status: stopped")
                };
                let _ = tray.set_tooltip(Some(tooltip));
                last_show_icons = si;
                last_theme = th;
            }
            // Rebuild menu/icon when the tray-appearance or language config
            // changed (a dialog child saved it; the reload above picked it up).
            let (si, th, lg) =
                shared.with_config(|c| (c.show_menu_icons, c.icon_theme.clone(), c.lang.clone()));
            if si != last_show_icons || th != last_theme || lg != last_lang {
                last_lang = lg;
                last_show_icons = si;
                last_theme = th.clone();
                let active = last_active.unwrap_or(false);
                tray.set_menu(Some(Box::new(build_menu(active, si, &th))));
                let rgba = if animating {
                    icon::make_logo_icon_busy(64, active, spin_step, &th)
                } else {
                    icon::make_logo_icon(64, active, &th)
                };
                if let Ok(new_icon) = Icon::from_rgba(rgba, 64, 64) {
                    let _ = tray.set_icon(Some(new_icon));
                }
            }
        }

        // 6. Icon animation while background work is in flight.
        let busy = shared.activity.load(Ordering::Relaxed) > 0;
        let anim_enabled = shared.with_config(|c| c.icon_animation);
        if busy && anim_enabled {
            if last_anim.elapsed() >= Duration::from_millis(150) {
                last_anim = Instant::now();
                spin_step = spin_step.wrapping_add(1);
                let active = last_active.unwrap_or(false);
                let theme = shared.with_config(|c| c.icon_theme.clone());
                let rgba = icon::make_logo_icon_busy(64, active, spin_step, &theme);
                if let Ok(new_icon) = Icon::from_rgba(rgba, 64, 64) {
                    let _ = tray.set_icon(Some(new_icon));
                }
            }
            animating = true;
        } else if animating {
            // Work finished → restore the static icon.
            animating = false;
            let theme = shared.with_config(|c| c.icon_theme.clone());
            let rgba = icon::make_logo_icon(64, last_active.unwrap_or(false), &theme);
            if let Ok(new_icon) = Icon::from_rgba(rgba, 64, 64) {
                let _ = tray.set_icon(Some(new_icon));
            }
        }
    }
}
