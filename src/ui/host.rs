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

#[cfg(target_os = "linux")]
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Ui, ViewportBuilder, ViewportId};
use tray_icon::menu::{
    Icon as MenuIcon, IconMenuItemBuilder, Menu, MenuEvent, MenuId, PredefinedMenuItem,
};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use super::main_window::{MainPage, MainTarget, MainWindowApp, Subpage};
use super::{
    DialogKind, MIN_GEO_H, MIN_GEO_W, Shared, about, bench, engine_config, engine_is_active,
    engine_version, file_picker, install, logs, main_window, model_params, models, prompt,
    settings, setup_wizard, start_backend, stop_backend, torrent_create, torrent_search,
    torrent_share, update_check,
};
use crate::config::Config;
use crate::i18n;
use crate::icon;
use crate::paths;
use crate::service;

/// Minimum interval between prompt keep-on-top raises (Wayland has no
/// modality protocol; the raise rides winit's xdg_activation path, which the
/// compositor already throttles — this only keeps our command queue quiet).
const PROMPT_RAISE_THROTTLE: Duration = Duration::from_millis(600);

#[cfg(unix)]
fn adjust_counter(counter: &std::sync::atomic::AtomicUsize, delta: i64) {
    if delta >= 0 {
        counter.fetch_add(delta as usize, Ordering::SeqCst);
    } else {
        for _ in 0..(-delta) {
            let cur = counter.load(Ordering::SeqCst);
            if cur == 0
                || counter
                    .compare_exchange(cur, cur - 1, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
            {
                break;
            }
        }
    }
}

/// How the host was launched: tray icon + hidden root window, or a visible
/// control window (no tray host available, or `--window`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostMode {
    Tray,
    Window,
    /// A dialog child process (tray daemon mode): the root window IS the
    /// dialog; nested dialogs (file picker, …) open as viewports of it.
    Dialog,
    /// The unified main window child process spawned by the tray daemon
    /// (v2.0): root window = MainWindowApp, tray lives in the daemon.
    MainChild,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingAction {
    Start,
    Stop,
}

/// Tray-click action identifiers, matching the original `TRAY_ACTIONS`.
pub const TRAY_ACTIONS: [&str; 6] = ["window", "monitor", "log", "toggle", "models", "settings"];

/// `_tray_click_action`: trimmed lowercase config value when it names a valid
/// action, otherwise the binding's default (`click_left` → `monitor`,
/// `click_middle` → `log`).
pub(crate) fn tray_click_action(raw: &str, default: &'static str) -> &'static str {
    let action = raw.trim().to_lowercase();
    match TRAY_ACTIONS.iter().find(|a| **a == action).copied() {
        Some(a) => a,
        None => default,
    }
}

/// Resolve a tray click event to the configured action. Only button-up Left
/// (`Trigger`) and Middle (`MiddleClick`) trigger actions; right-click and
/// double-click only refresh the status (original `on_tray_activated`).
pub(crate) fn tray_action_for_button(button: MouseButton, cfg: &Config) -> Option<&'static str> {
    match button {
        MouseButton::Left => Some(tray_click_action(&cfg.click_left, "window")),
        MouseButton::Middle => Some(tray_click_action(&cfg.click_middle, "log")),
        _ => None,
    }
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
    Prompt(prompt::PromptApp),
    FilePicker(file_picker::FilePickerApp),
    TorrentCreate(torrent_create::TorrentCreateApp),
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
            DialogState::Prompt(a) => a.render(ui),
            DialogState::FilePicker(a) => a.render(ui),
            DialogState::TorrentCreate(a) => a.render(ui),
            DialogState::SetupWizard(a) => a.render(ui),
        }
    }
    /// Content-fit initial size for dialogs with a headless measurement
    /// (Settings / wizard); other dialogs keep their default (scrollable).
    fn auto_size(&self) -> Option<[f32; 2]> {
        match self {
            DialogState::About(a) => Some(a.auto_size()),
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
            DialogState::Prompt(a) => a.should_close,
            DialogState::FilePicker(a) => a.should_close,
            DialogState::TorrentCreate(a) => a.should_close,
            DialogState::SetupWizard(a) => a.should_close,
        }
    }

    /// Window was closed by X: abort channel/waiter prompts so a controller
    /// thread never hangs waiting for an answer.
    fn abort(&mut self) {
        match self {
            DialogState::Prompt(a) => a.abort(),
            // X on the creation progress dialog cancels the worker.
            DialogState::TorrentCreate(a) => a.cancel_worker(),
            _ => {}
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
    /// Last tracked geometry ([w, h]); persisted on close (Wayland cannot read
    /// toplevel position, so sizes are the only persisted component).
    current_geo: Arc<Mutex<Vec<u32>>>,
    state: Arc<Mutex<DialogState>>,
    /// A duplicate invocation asked to focus/reuse this already-open dialog.
    focus_requested: Arc<AtomicBool>,
    /// Set from the viewport's own ui pass when its window was closed via the
    /// window X: eframe pushes `ViewportEvent::Close` into the child's event
    /// list, but the child's pass clears it right after — and the root tick
    /// may read it only afterwards (race). Latching it here (while the event
    /// is still visible in this pass's input) makes the X close deterministic.
    force_close: Arc<AtomicBool>,
    /// The initial size was applied to the viewport (first pass only — later
    /// passes must NOT re-send it, or a manual user resize would be reverted).
    size_applied: Arc<AtomicBool>,
    /// Last prompt keep-on-top raise (throttle): prompt dialogs re-request
    /// attention while unfocused (Wayland has no modality protocol; winit maps
    /// `RequestUserAttention` to xdg_activation, which raises + focuses the
    /// window on compositors that support it).
    prompt_raise_at: Arc<Mutex<Option<Instant>>>,
}

/// Create the dialog state and push a registry entry. If a singleton dialog
/// of the same kind is already open, its focus flag is raised instead (single
/// instance reuse: the existing window is focused/activated, never duplicated).
/// Shared by the host opener and the host itself.
fn open_dialog(shared: Shared, registry: Arc<Mutex<Vec<DialogEntry>>>, kind: DialogKind) {
    let id = kind.viewport_id();
    let key = kind.instance_key();
    {
        let reg = registry.lock().unwrap();
        if let Some(existing) = reg.iter().find(|e| e.kind.instance_key() == key) {
            existing.focus_requested.store(true, Ordering::SeqCst);
            return;
        }
    }
    let geo_key = kind.geo_key().to_string();
    let default_size = kind.default_size();
    let kind_for_entry = kind.clone();
    // Fixed-size dialogs ignore saved geometry (their size is content-driven).
    // Legacy PyQt configs may hold [w, h, x, y]; Wayland-only persistence keeps
    // just the size.
    let saved = if kind.resizable() {
        shared.with_config(|c| {
            c.window_sizes
                .get(&geo_key)
                .map(|g| g.iter().take(2).copied().collect::<Vec<u32>>())
        })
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
        focus_requested: Arc::new(AtomicBool::new(false)),
        size_applied: Arc::new(AtomicBool::new(false)),
        prompt_raise_at: Arc::new(Mutex::new(None)),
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
        DialogKind::TorrentSearch(prefill) => DialogState::TorrentSearch(
            torrent_search::TorrentSearchApp::new(shared.clone(), prefill),
        ),
        DialogKind::TorrentShare => {
            DialogState::TorrentShare(torrent_share::TorrentShareApp::new(shared.clone()))
        }
        DialogKind::Bench(name, path) => {
            DialogState::Bench(bench::BenchApp::new(shared.clone(), name, path))
        }
        DialogKind::ModelParams(path) => {
            DialogState::ModelParams(model_params::ModelParamsApp::new(shared.clone(), path))
        }
        DialogKind::Prompt {
            id,
            spec,
            tx,
            reply,
        } => DialogState::Prompt(prompt::PromptApp::new(
            shared.clone(),
            spec.clone(),
            Some(tx),
            Some(id),
            reply.clone(),
        )),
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
        DialogKind::TorrentCreate { queue, cancel } => DialogState::TorrentCreate(
            torrent_create::TorrentCreateApp::new(torrent_create::CreateHandle {
                queue: queue.clone(),
                cancel: cancel.clone(),
            }),
        ),
        DialogKind::SetupWizard => {
            DialogState::SetupWizard(setup_wizard::SetupWizardApp::new(shared.clone()))
        }
    }
}

/// Root-window size for a dialog child process: content-fit measurement for
/// dialogs that have one (Settings / wizard), default size otherwise. Called
/// before the window is created (Wayland cannot resize a mapped toplevel).
pub fn dialog_root_size(shared: &Shared, kind: &DialogKind) -> [f32; 2] {
    // Modal dialogs never participate in the `window_sizes` geometry memory
    // (user request 22.12.2026): always content-computed, never restored.
    if kind.is_modal_dialog() {
        return kind.default_size();
    }
    // Resizable dialogs in the original's persisted set remember the user's
    // manual resize; everything else is content-computed (headless measurement).
    if kind.resizable() && kind.persists_geometry() {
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
fn build_menu(
    shared: &Shared,
    active: bool,
    show_icons: bool,
    _theme: &str,
    wizard_open: bool,
    service: &str,
) -> Menu {
    // Original `_mono_menu_color`: glyph color follows the SYSTEM palette
    // lightness, not the icon_theme setting.
    let dark_bg = crate::config::detect_system_theme_cached() == "dark";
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

    // Status + launch in ONE row (user request 22.12.2026: the status must
    // not live separately from the launch): the toggle-switch icon (theme
    // track, accent knob) states the state — «{service} started» /
    // «{service} stopped» — and the click toggles the engine. This merges
    // the original's status QAction and the Start/Stop action; the row stays
    // enabled (bright) like the other items.
    // v2.0: top item opens/focuses the unified main window (disabled while
    // the setup wizard locks navigation).
    let open = mk("open", i18n::tr("Open Basalt Manager"), !wizard_open, None);
    let _ = menu.append(&open);
    let sep0 = PredefinedMenuItem::separator();
    let _ = menu.append(&sep0);

    let (track, knob) = super::status_toggle_colors_live(active);
    let toggle_ic = MenuIcon::from_rgba(
        icon::make_toggle_icon(
            24,
            active,
            (track[0], track[1], track[2]),
            (knob[0], knob[1], knob[2]),
        ),
        24,
        24,
    )
    .ok();
    let toggle = IconMenuItemBuilder::new()
        .id(MenuId::new("toggle"))
        .text(if active {
            i18n::tr_f("{service} started", &[("service", service)])
        } else {
            i18n::tr_f("{service} stopped", &[("service", service)])
        })
        .enabled(true)
        .icon(toggle_ic)
        .build();
    let _ = menu.append(&toggle);
    let sep1 = PredefinedMenuItem::separator();
    let _ = menu.append(&sep1);

    let log = mk("log", i18n::tr("View Logs"), !wizard_open, Some("logs"));
    let _ = menu.append(&log);
    let monitor = mk(
        "monitor",
        i18n::tr("Engine"),
        !wizard_open,
        // Engine identity is the gauge glyph everywhere (sidebar + tray);
        // the lightning bolt stays on the «Basalt update» item below.
        Some("gauge"),
    );
    let _ = menu.append(&monitor);
    let models = mk(
        "models",
        i18n::tr("Models Manager"),
        !wizard_open,
        Some("models"),
    );
    let _ = menu.append(&models);
    let share = mk(
        "share",
        i18n::tr("Torrent distribution…"),
        true,
        Some("torrent"),
    );
    let _ = menu.append(&share);
    let tsearch = mk("torrent_search", i18n::tr("Torrent Search"), true, None);
    let _ = menu.append(&tsearch);
    let update_enabled = !wizard_open && shared.installs.load(Ordering::SeqCst) == 0;
    let update = mk(
        "update",
        super::engine_menu_text(shared),
        update_enabled,
        // Original: ic_engine = make_mono_menu_icon("bolt", 20) — the
        // lightning glyph, not the console glyph.
        Some("bolt"),
    );
    let _ = menu.append(&update);
    let settings = mk(
        "settings",
        i18n::tr("Settings"),
        !wizard_open,
        Some("settings"),
    );
    let _ = menu.append(&settings);
    let about = mk("about", i18n::tr("About"), !wizard_open, Some("about"));
    let _ = menu.append(&about);

    let sep2 = PredefinedMenuItem::separator();
    let _ = menu.append(&sep2);
    let quit = mk("quit", i18n::tr("Quit"), true, Some("quit"));
    let _ = menu.append(&quit);

    menu
}

/// Last spawned monitor-window child (pid + generation). Generation changes
/// when the user toggles the window closed so the delayed browser fallback of
/// a deliberately closed window does not fire.
#[cfg(unix)]
fn monitor_slot() -> &'static Mutex<(Option<u32>, u64)> {
    static SLOT: std::sync::OnceLock<Mutex<(Option<u32>, u64)>> = std::sync::OnceLock::new();
    SLOT.get_or_init(|| Mutex::new((None, 0)))
}

#[cfg(unix)]
fn monitor_live_pid() -> Option<u32> {
    let mut slot = monitor_slot().lock().unwrap();
    match slot.0 {
        Some(pid) if crate::platform::process::alive(pid) => Some(pid),
        _ => {
            slot.0 = None;
            None
        }
    }
}

/// Open the engine monitoring window (parity with the original's embedded
/// QWebEngineView dialog): the standalone window process when the environment
/// can run it, the browser otherwise. An already-open monitor window is
/// focused in the original; since the child process is external we keep it
/// single-instance instead of spawning duplicates.
pub fn open_monitor(shared: &Shared) {
    let cfg = shared.config();
    let url = crate::engine::resolve_monitor_url(&cfg, &shared.sudo);
    #[cfg(unix)]
    {
        if let Some(pid) = monitor_live_pid() {
            // Single instance: request the existing monitoring window to
            // present/focus itself (Wayland activation via its SIGUSR1 handler).
            crate::platform::process::signal_focus(pid);
            return;
        }
        if let Ok(exe) = std::env::current_exe() {
            let mut cmd = std::process::Command::new(exe);
            cmd.arg("--monitor-window").arg(&url);
            if let Ok(mut child) = cmd.spawn() {
                let pid = child.id();
                let generation = {
                    let mut slot = monitor_slot().lock().unwrap();
                    slot.0 = Some(pid);
                    slot.1
                };
                let url_fb = url.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(800));
                    if let Ok(Some(status)) = child.try_wait() {
                        if !status.success() {
                            let still_current = {
                                let mut slot = monitor_slot().lock().unwrap();
                                if slot.0 == Some(pid) {
                                    slot.0 = None;
                                }
                                slot.1 == generation
                            };
                            if still_current {
                                let _ = open::that(&url_fb);
                            }
                        }
                    }
                });
                return;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = &cfg;
    }
    let _ = open::that(&url);
}

/// Tray-click "monitor" action (`toggle_monitor` in the original): close an
/// already-open standalone window, otherwise open it. Browser fallback has no
/// process handle, so repeated clicks simply re-open/focus the URL.
pub fn toggle_monitor(shared: &Shared) {
    // Close-then-open logic: check the tracked pid, clear the generation so
    // the fallback thread ignores the deliberate shutdown, then terminate.
    #[cfg(unix)]
    {
        let closed_pid = {
            let mut slot = monitor_slot().lock().unwrap();
            match slot.0 {
                Some(pid) if crate::platform::process::alive(pid) => {
                    slot.0 = None;
                    slot.1 = slot.1.wrapping_add(1);
                    Some(pid)
                }
                _ => None,
            }
        };
        if let Some(pid) = closed_pid {
            let _ = crate::platform::process::terminate(pid);
            return;
        }
    }
    open_monitor(shared);
}

/// Menu entries disabled while the setup wizard is open (`_set_wizard_menu_lock`).
fn menu_locked_by_wizard(id: &str) -> bool {
    matches!(
        id,
        "open" | "log" | "monitor" | "models" | "update" | "settings" | "about"
    )
}

/// Build the tray icon (icon + menu + tooltip). Err when no tray host is
/// available (the caller then falls back to the visible control window).
pub fn build_tray(
    shared: &Shared,
    active: bool,
    show_icons: bool,
    theme: &str,
) -> Result<TrayIcon, String> {
    let rgba = icon::make_logo_icon(64, active, theme);
    let tray_icon = Icon::from_rgba(rgba, 64, 64).map_err(|e| format!("icon: {e}"))?;
    let service = tray_service(shared);
    let menu = build_menu(shared, active, show_icons, theme, false, &service);
    let tooltip = super::tray_tooltip(shared, active);
    // The SNI Title doubles as the Plasma tooltip header; clearing it removed
    // the whole tooltip (user hit 25.12.2026), so keep the app name here.
    TrayIconBuilder::new()
        .with_icon(tray_icon)
        .with_menu(Box::new(menu))
        .with_tooltip(tooltip)
        .with_title(paths::APP_NAME)
        .build()
        .map_err(|e| format!("tray: {e}"))
}

fn tray_service(shared: &Shared) -> String {
    let svc = shared.with_config(|c| c.service.trim().to_string());
    if svc.is_empty() {
        crate::paths::DEFAULT_SERVICE.to_string()
    } else {
        svc
    }
}

/// Busy predicate for the tray animation: transfers, engine install, engine
/// starting and model loading/unloading all spin the icon (original
/// `_resync_spin`).
fn tray_busy(shared: &Shared) -> bool {
    shared.activity.load(Ordering::SeqCst) > 0
        || shared.transfers.load(Ordering::SeqCst) > 0
        || shared.engine_starting.load(Ordering::SeqCst)
        || shared
            .model_busy
            .lock()
            .map(|b| !b.is_empty())
            .unwrap_or(false)
}

/// Offer to switch the launch mode when the settings say `command` but the
/// service is really active (user request 22.12.2026). Non-blocking: the
/// question runs on a background thread; `busy` prevents a second prompt,
/// `offered` remembers the offered service so the offer is not repeated
/// while the mismatch persists (reset when the mode/service state changes).
fn maybe_offer_service_switch(
    shared: &Shared,
    busy: &Arc<AtomicBool>,
    offered: &mut Option<String>,
) {
    let Some(svc) = super::launch_mode_service_mismatch(shared) else {
        *offered = None;
        return;
    };
    if busy.load(Ordering::SeqCst) || offered.as_deref() == Some(svc.as_str()) {
        return;
    }
    *offered = Some(svc);
    busy.store(true, Ordering::SeqCst);
    let sh = shared.clone();
    let busy = busy.clone();
    std::thread::spawn(move || {
        let text = i18n::tr(
            "The engine is running as a service, but the settings use command-line launch. Switch to service launch mode?",
        );
        let yes = install::ask_question(&sh, &i18n::tr("Launch mode"), &text, true);
        if yes {
            super::apply_switch_to_service_mode(&sh);
        }
        busy.store(false, Ordering::SeqCst);
    });
}

/// Force-close an in-process Logs viewport for the toggle action.
#[cfg(any(test, not(unix)))]
#[allow(dead_code)]
fn force_close_logs_entry(registry: &Arc<Mutex<Vec<DialogEntry>>>) -> bool {
    let reg = registry.lock().unwrap();
    if let Some(entry) = reg.iter().find(|e| e.kind.instance_key() == "log") {
        entry.force_close.store(true, Ordering::SeqCst);
        return true;
    }
    false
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
    /// Last worker-snapshot poll for tray counters/tooltip.
    last_transfer_poll: Instant,
    last_anim: Instant,
    spin_step: u32,
    animating: bool,
    last_active: Option<bool>,
    pending: Option<PendingAction>,
    pwd_rx: Option<Receiver<prompt::PromptAnswer>>,
    /// Open the setup wizard on the first tick (first run / `--wizard`).
    wizard_requested: bool,
    /// Dialog-mode child process: the root window IS this dialog.
    dialog_main: Option<DialogState>,
    /// Dialog-mode root window title (KWin reports the same string): used
    /// by the Plasma window-management protocol to raise+focus the window
    /// when an already-open dialog is requested again.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    root_title: String,

    /// Last tracked geometry of the dialog-mode root window.
    root_geo: Arc<Mutex<Vec<u32>>>,
    /// Main-window size debounce (user request 26.12.2026): size waits this
    /// long after the last change before it is written to the config, so a
    /// drag-resize does not spam the file.
    geo_pending: Option<[u32; 2]>,
    geo_pending_at: Option<Instant>,
    /// Last size written to `window_sizes["main"]` (the debounce baseline).
    geo_saved: [u32; 2],
    /// Pointer position of a press that started a compositor interactive
    /// move/resize: the next frame's [`Self::raw_input_hook`] appends a
    /// synthetic release for it (see the hook for why).
    pending_pointer_release: Option<egui::Pos2>,
    /// Last tray-menu/icon config values we built with (rebuild on change).
    last_show_icons: bool,
    last_theme: String,
    /// Whether the setup wizard was open at the last menu rebuild.
    last_wizard_open: bool,
    /// Last applied system theme (window visuals follow the system).
    system_theme: String,
    /// Last applied system accent color (re-read with the theme check so an
    /// accent change in the system settings is picked up without a theme flip).
    system_accent: Option<[u8; 3]>,
    last_theme_check: std::time::Instant,
    /// Global `/v1/models` poller (loading/unloading model spin + tooltip).
    model_rx: Option<Receiver<(bool, std::collections::HashMap<String, String>)>>,
    /// Last tooltip set on the tray (avoid redundant SNI property updates).
    last_tooltip: String,
    /// Last dynamic engine menu text / update-item enabled state (rebuild
    /// menu when an install starts/progresses/finishes or the version is learned).
    last_menu_engine: String,
    last_menu_update_enabled: bool,
    /// When the current engine-start spin window began (60 s timeout).
    engine_spin_since: Option<Instant>,
    /// Native Wayland toplevel icon (xdg-toplevel-icon-v1) for this process's
    /// root window. winit ignores egui window icons on Wayland, so the app
    /// attaches the generated logo directly to the xdg_toplevel.
    #[cfg(target_os = "linux")]
    window_icon: Option<crate::wayland_icon::WindowIcon>,
    #[cfg(target_os = "linux")]
    icon_attach_attempted: bool,
    /// KWin keep-above for modal dialogs (`org_kde_plasma_window_management`);
    /// attached on the first tick with a window, no-op off KWin.
    #[cfg(target_os = "linux")]
    plasma_keep: Option<crate::plasma_keep_above::PlasmaKeepAbove>,
    /// Launch-mode mismatch offer (settings=command, service active): prompt
    /// in-flight guard and the last offered service (see `maybe_offer_service_switch`).
    mismatch_busy: Arc<AtomicBool>,
    mismatch_offered: Option<String>,
    /// Last keep-on-top raise for a prompt that IS the dialog child's root
    /// window (daemon-spawned confirmation); throttle like `PROMPT_RAISE_THROTTLE`.
    root_prompt_raise: Option<Instant>,
    /// Last `malloc_trim` tick (glibc heap return; user request 22.12.2026).
    last_trim: Instant,
    /// Unified v2.0 main window (Window / MainChild modes; None for legacy
    /// dialog children and the Windows tray compatibility host).
    main_window: Option<MainWindowApp>,
    /// Context slot filled on the first MainChild frame so the command socket
    /// listener thread can wake the event loop.
    main_cmd_ctx: Option<Arc<Mutex<Option<egui::Context>>>>,
    /// Windows tray host: the root window is currently hidden to the tray
    /// (closed by the user) — «окно при старте, закрытие в трей».
    root_hidden: bool,
    /// Pending «show + focus the root window» request (tray menu / icon
    /// click while hidden), consumed in `logic`.
    want_show_root: bool,
}

impl HostApp {
    pub fn new(
        shared: Shared,
        tray: Option<TrayIcon>,
        mode: HostMode,
        wizard_needed: bool,
    ) -> Self {
        let registry: Arc<Mutex<Vec<DialogEntry>>> = Arc::new(Mutex::new(Vec::new()));
        // Unified v2.0 window: in-process window mode renders it as the root
        // window and routes former top-level dialogs to pages/subpages.
        // Windows tray mode keeps the legacy dialog registry for now (API —
        // Windows single-process host); Unix tray mode runs the daemon and
        // never reaches this constructor.
        let use_main = mode == HostMode::Window || !cfg!(windows);
        let (open_tx, open_rx) = channel::<MainTarget>();
        let main_window = if use_main {
            Some(MainWindowApp::new(
                shared.clone(),
                MainTarget::Page(MainPage::Home),
                Some(open_rx),
                None,
            ))
        } else {
            None
        };
        // Install the opener so dialogs (and the menu layer) can open other
        // dialogs through `Shared::open_dialog`.
        let sh = shared.clone();
        let reg = registry.clone();
        let open_tx_main = open_tx;
        shared.install_dialog_opener(Arc::new(move |kind| {
            if kind.is_modal_dialog() {
                // Modals always open as separate root processes (blank
                // title-bar icon; see `spawn_modal_child`).
                let _ = super::spawn_modal_child(&sh, kind);
                return;
            }
            if use_main {
                if let Some(target) = main_window::target_from_dialog(&kind) {
                    let _ = open_tx_main.send(target);
                    return;
                }
            }
            open_dialog(sh.clone(), reg.clone(), kind);
        }));
        let last_active = Some(engine_is_active(&shared));
        let (last_show_icons, last_theme) =
            shared.with_config(|c| (c.show_menu_icons, c.icon_theme.clone()));
        let model_rx = Some(super::spawn_global_model_poll(shared.clone()));
        let geo_saved = main_window::saved_main_size(&shared);
        crate::engine_activity::spawn_activity_stream(shared.clone());
        // Startup update-check scheduler (first check 4000 ms after start,
        // warm local version 1200 ms; deferred while the setup wizard is open).
        update_check::init(&shared, wizard_needed);
        Self {
            shared,
            tray,
            mode,
            registry,
            last_poll: Instant::now() - Duration::from_secs(10),
            last_transfer_poll: Instant::now() - Duration::from_secs(10),
            last_anim: Instant::now(),
            spin_step: 0,
            animating: false,
            last_active,
            pending: None,
            pwd_rx: None,
            wizard_requested: wizard_needed,
            dialog_main: None,
            root_title: i18n::tr("Basalt Manager"),
            root_geo: Arc::new(Mutex::new(Vec::new())),
            geo_pending: None,
            geo_pending_at: None,
            geo_saved,
            pending_pointer_release: None,
            last_show_icons,
            last_theme,
            last_wizard_open: false,
            system_theme: String::new(),
            system_accent: None,
            // Apply the system theme on the very first tick.
            last_theme_check: std::time::Instant::now() - Duration::from_secs(31),
            model_rx,
            last_tooltip: String::new(),
            last_menu_engine: String::new(),
            last_menu_update_enabled: true,
            engine_spin_since: None,
            #[cfg(target_os = "linux")]
            window_icon: None,
            #[cfg(target_os = "linux")]
            icon_attach_attempted: false,
            #[cfg(target_os = "linux")]
            plasma_keep: None,
            mismatch_busy: Arc::new(AtomicBool::new(false)),
            mismatch_offered: None,
            root_prompt_raise: None,
            last_trim: Instant::now(),
            main_window,
            main_cmd_ctx: None,
            root_hidden: false,
            want_show_root: false,
        }
    }

    /// Dialog child process host: the root window is the dialog itself;
    /// nested dialogs (file picker, …) open as viewports of this process.
    pub fn new_dialog(shared: Shared, kind: DialogKind) -> Self {
        let registry: Arc<Mutex<Vec<DialogEntry>>> = Arc::new(Mutex::new(Vec::new()));
        let sh = shared.clone();
        let reg = registry.clone();
        shared.install_dialog_opener(Arc::new(move |k| {
            // Top-level dialogs requested by a dialog child go through the
            // tray daemon so its process registry enforces single-instance
            // (focus an already-open window, otherwise spawn one). Only
            // channel-backed local dialogs (file picker / password prompt /
            // prompt) are opened as nested viewports of this child process:
            // their answer travels through the opener's in-process channel,
            // which an IPC-routed daemon-spawned window could never fill
            // (the delete worker waited on a channel whose sender was
            // dropped here, so confirmations silently cancelled).
            if crate::ipc::is_child() && !k.is_channel_backed_dialog() {
                if let Some(spawn) = k.to_spawn_kind() {
                    crate::ipc::send(&crate::ipc::Msg::OpenDialog(spawn));
                    return;
                }
            }
            if k.is_modal_dialog() {
                // Modals always open as separate root processes so their
                // title bar has no icon (`IconKind::Blank`); nested viewports
                // cannot attach a Wayland toplevel icon and fell back to the
                // compositor's generic glyph.
                let _ = super::spawn_modal_child(&sh, k);
                return;
            }
            open_dialog(sh.clone(), reg.clone(), k);
        }));
        let (last_show_icons, last_theme) =
            shared.with_config(|c| (c.show_menu_icons, c.icon_theme.clone()));
        let root_title = kind.title(&shared.config());
        let geo_saved = main_window::saved_main_size(&shared);
        let state = match &kind {
            DialogKind::Prompt {
                id, spec, reply, ..
            } => DialogState::Prompt(prompt::PromptApp::new(
                shared.clone(),
                spec.clone(),
                None,
                Some(*id),
                reply.clone(),
            )),
            _ => build_state(shared.clone(), kind.clone()),
        };
        let last_active = Some(engine_is_active(&shared));
        Self {
            shared,
            tray: None,
            mode: HostMode::Dialog,
            registry,
            last_poll: Instant::now(),
            last_transfer_poll: Instant::now() - Duration::from_secs(10),
            last_anim: Instant::now(),
            spin_step: 0,
            animating: false,
            last_active,
            pending: None,
            pwd_rx: None,
            wizard_requested: false,
            dialog_main: Some(state),
            root_title,
            root_geo: Arc::new(Mutex::new(Vec::new())),
            geo_pending: None,
            geo_pending_at: None,
            geo_saved,
            pending_pointer_release: None,
            last_show_icons,
            last_theme,
            last_wizard_open: false,
            system_theme: String::new(),
            system_accent: None,
            last_theme_check: std::time::Instant::now() - Duration::from_secs(31),
            model_rx: None,
            last_tooltip: String::new(),
            last_menu_engine: String::new(),
            last_menu_update_enabled: true,
            engine_spin_since: None,
            #[cfg(target_os = "linux")]
            window_icon: None,
            #[cfg(target_os = "linux")]
            icon_attach_attempted: false,
            #[cfg(target_os = "linux")]
            plasma_keep: None,
            mismatch_busy: Arc::new(AtomicBool::new(false)),
            mismatch_offered: None,
            root_prompt_raise: None,
            last_trim: Instant::now(),
            main_window: None,
            main_cmd_ctx: None,
            root_hidden: false,
            want_show_root: false,
        }
    }

    /// Main window child process host (tray-daemon mode, v2.0): the root
    /// window IS the unified main window; nested FilePicker dialogs open as
    /// viewports of this process, while modal prompts/password spawn as
    /// separate processes with reply files. Non-modal dialog requests route
    /// in-window to pages/subpages.
    pub fn new_main_child(
        shared: Shared,
        initial: MainTarget,
        cmd_rx: Option<Receiver<MainTarget>>,
        cmd_ctx: Option<Arc<Mutex<Option<egui::Context>>>>,
    ) -> Self {
        let registry: Arc<Mutex<Vec<DialogEntry>>> = Arc::new(Mutex::new(Vec::new()));
        let (open_tx, open_rx) = channel::<MainTarget>();
        let sh = shared.clone();
        let reg = registry.clone();
        shared.install_dialog_opener(Arc::new(move |kind| {
            if kind.is_modal_dialog() {
                let _ = super::spawn_modal_child(&sh, kind);
                return;
            }
            // File picker (channel-backed) stays a nested viewport so its
            // answer channel works in this process.
            if matches!(kind, DialogKind::FilePicker { .. }) {
                open_dialog(sh.clone(), reg.clone(), kind);
                return;
            }
            if let Some(target) = main_window::target_from_dialog(&kind) {
                let _ = open_tx.send(target);
                return;
            }
            open_dialog(sh.clone(), reg.clone(), kind);
        }));
        // The main window shows live SSE activity (Overview/Monitoring) and
        // its engine card probes state; the daemon already has its own stream.
        crate::engine_activity::spawn_activity_stream(shared.clone());
        let (last_show_icons, last_theme) =
            shared.with_config(|c| (c.show_menu_icons, c.icon_theme.clone()));
        let root_title = i18n::tr("Basalt Manager");
        let geo_saved = main_window::saved_main_size(&shared);
        let last_active = Some(engine_is_active(&shared));
        let main_window = Some(MainWindowApp::new(
            shared.clone(),
            initial,
            Some(open_rx),
            cmd_rx,
        ));
        Self {
            shared,
            tray: None,
            mode: HostMode::MainChild,
            registry,
            last_poll: Instant::now(),
            last_transfer_poll: Instant::now() - Duration::from_secs(10),
            last_anim: Instant::now(),
            spin_step: 0,
            animating: false,
            last_active,
            pending: None,
            pwd_rx: None,
            wizard_requested: false,
            dialog_main: None,
            root_title,
            root_geo: Arc::new(Mutex::new(Vec::new())),
            geo_pending: None,
            geo_pending_at: None,
            geo_saved,
            pending_pointer_release: None,
            last_show_icons,
            last_theme,
            last_wizard_open: false,
            system_theme: String::new(),
            system_accent: None,
            last_theme_check: std::time::Instant::now() - Duration::from_secs(31),
            model_rx: None,
            last_tooltip: String::new(),
            last_menu_engine: String::new(),
            last_menu_update_enabled: true,
            engine_spin_since: None,
            #[cfg(target_os = "linux")]
            window_icon: None,
            #[cfg(target_os = "linux")]
            icon_attach_attempted: false,
            #[cfg(target_os = "linux")]
            plasma_keep: None,
            mismatch_busy: Arc::new(AtomicBool::new(false)),
            mismatch_offered: None,
            root_prompt_raise: None,
            last_trim: Instant::now(),
            main_window,
            main_cmd_ctx: cmd_ctx,
            root_hidden: false,
            want_show_root: false,
        }
    }

    /// Attach the native Wayland toplevel icon on the first frame (see
    /// `wayland_icon`). A missing compositor protocol simply leaves the window
    /// without a custom icon; we do not retry every frame.
    #[cfg(target_os = "linux")]
    fn attach_root_icon(&mut self, frame: &eframe::Frame) {
        if self.icon_attach_attempted {
            return;
        }
        self.icon_attach_attempted = true;
        // No title-bar icon anywhere (user request 25.12.2026): attach the
        // transparent buffer to every window so the decoration shows nothing
        // instead of the logo or its generic fallback glyph. The panel/taskbar
        // icon still comes from the desktop entry (`basalt-manager.desktop`)
        // for `app_id`; the tray icon and the sidebar logo stay as they are.
        self.window_icon =
            crate::wayland_icon::WindowIcon::attach(frame, &crate::wayland_icon::IconKind::Blank);
    }

    /// KWin keep-above for modal dialogs (user request 22.12.2026: modal
    /// windows must not be covered by other windows). Attaches the Plasma
    /// window management guest connection on the first tick with a window
    /// and drains its events every tick, holding `keep_above` on every open
    /// modal window (matched by title). Silent no-op off KWin.
    #[cfg(target_os = "linux")]
    fn plasma_keep_tick(&mut self, frame: &eframe::Frame) {
        if self.plasma_keep.is_none() {
            self.plasma_keep = crate::plasma_keep_above::PlasmaKeepAbove::attach(frame);
        }
        let titles = self.modal_titles();
        if let Some(keep) = self.plasma_keep.as_mut() {
            keep.tick(&titles);
        }
    }

    /// Titles of the currently open modal dialogs — the matching key for
    /// keep-above (KWin reports window titles through the protocol).
    #[cfg(target_os = "linux")]
    fn modal_titles(&self) -> HashSet<String> {
        let cfg = self.shared.config();
        let mut titles = HashSet::new();
        let reg = self.registry.lock().unwrap();
        for e in reg.iter() {
            if e.kind.is_modal_dialog() {
                titles.insert(e.kind.title(&cfg));
            }
        }
        drop(reg);
        if self.mode == HostMode::Dialog {
            match &self.dialog_main {
                Some(DialogState::Prompt(a)) => {
                    titles.insert(a.title().to_string());
                }
                Some(DialogState::TorrentCreate(_)) => {
                    titles.insert(i18n::tr("Create torrent…"));
                }
                _ => {}
            }
        }
        titles
    }

    /// Adaptive wakeup interval: 50 ms while anything is in flight (tray
    /// animation, engine start, transfers/installs/model loading — the
    /// `tray_busy` predicate plus the animation flag), a cheap 500 ms
    /// heartbeat while idle. A heavy dialog UI repainted at 20 full passes
    /// per second burned about half a core doing nothing (user report
    /// 22.12.2026: `top` showed 54% CPU on an idle Models dialog child);
    /// every idle-driven interval in the app is ≥ 500 ms, so the heartbeat
    /// costs nothing functionally.
    fn idle_tick_delay(&self) -> Duration {
        let hot = tray_busy(&self.shared)
            || self.shared.engine_starting.load(Ordering::SeqCst)
            || self.animating;
        if hot {
            Duration::from_millis(50)
        } else {
            Duration::from_millis(1000)
        }
    }

    /// Every ~5 s return freed heap pages to the OS (glibc): heavy UI passes
    /// (markdown layout, scans, HF cards) peak well above the steady state and
    /// glibc keeps the arenas, so RSS used to sit at the historical peak
    /// (user report: 524 MB after browsing). No-op off glibc Linux.
    fn maybe_release_heap(&mut self) {
        if self.last_trim.elapsed() >= Duration::from_secs(5) {
            crate::platform::release_heap_pages();
            self.last_trim = Instant::now();
        }
    }

    /// The dialog-mode root window geometry slot (the child process persists
    /// it after its event loop ends).
    pub fn geo_slot(&self) -> Arc<Mutex<Vec<u32>>> {
        self.root_geo.clone()
    }

    /// Apply the wizard menu lock immediately when the wizard opens/closes.
    fn rebuild_menu_for_wizard(&self, wizard_open: bool) {
        let Some(tray) = self.tray.as_ref() else {
            return;
        };
        let (show_icons, theme) = self
            .shared
            .with_config(|c| (c.show_menu_icons, c.icon_theme.clone()));
        let active = self.last_active.unwrap_or(false);
        tray.set_menu(Some(Box::new(build_menu(
            &self.shared,
            active,
            show_icons,
            &theme,
            wizard_open,
            &tray_service(&self.shared),
        ))));
    }

    /// True while a setup-wizard viewport or the in-window wizard page is open.
    fn wizard_open(&self) -> bool {
        if let Some(mw) = self.main_window.as_ref() {
            if mw.wizard_open() {
                return true;
            }
        }
        let reg = self.registry.lock().unwrap();
        reg.iter().any(|e| {
            matches!(e.kind, DialogKind::SetupWizard)
                && !e.state.lock().map(|s| s.should_close()).unwrap_or(true)
        })
    }

    /// Navigate the unified window when present, else fall back to the legacy
    /// dialog registry (Windows tray compatibility path).
    fn open_target_or_dialog(&mut self, target: MainTarget, fallback: DialogKind) {
        if let Some(mw) = self.main_window.as_mut() {
            mw.open_target(target);
        } else {
            self.shared.open_dialog(fallback);
        }
    }

    fn dispatch_menu(&mut self, id: &str) {
        if menu_locked_by_wizard(id) && self.wizard_open() {
            return;
        }
        match id {
            "quit" => std::process::exit(0),
            "open" | "window" => {
                if self.root_hidden {
                    // Hidden to the tray: `logic` consumes the request
                    // (show + focus + navigate), not the legacy fallback.
                    self.want_show_root = true;
                } else if let Some(mw) = self.main_window.as_mut() {
                    mw.open_target(MainTarget::Page(MainPage::Home));
                } else {
                    self.shared.open_dialog(DialogKind::Models);
                }
            }
            "monitor" | "engine" => {
                self.open_target_or_dialog(MainTarget::Page(MainPage::Engine), DialogKind::Logs)
            }
            "log" => self.open_target_or_dialog(MainTarget::Page(MainPage::Logs), DialogKind::Logs),
            "models" => {
                self.open_target_or_dialog(MainTarget::Page(MainPage::Models), DialogKind::Models)
            }
            "share" => self.open_target_or_dialog(
                MainTarget::Page(MainPage::Torrents),
                DialogKind::TorrentShare,
            ),
            "torrent_search" => self.open_target_or_dialog(
                MainTarget::TorrentsSearch(None),
                DialogKind::TorrentSearch(None),
            ),
            "update" => self.open_target_or_dialog(
                MainTarget::Engine(crate::ui::engine_page::EngineTab::Versions),
                DialogKind::EngineVersion,
            ),
            "settings" => self
                .open_target_or_dialog(MainTarget::Page(MainPage::Settings), DialogKind::Settings),
            "about" => {
                self.open_target_or_dialog(MainTarget::Subpage(Subpage::About), DialogKind::About)
            }
            "toggle" => self.handle_toggle(),
            _ => {}
        }
    }

    /// Tray click dispatch, shared by Left (`Trigger`) and Middle (`MiddleClick`
    /// in ksni) actions — original `_run_tray_action`.
    fn dispatch_tray_action(&mut self, action: &str) {
        match action {
            // v2.0: tray click opens/focuses the unified window page; the
            // in-process Window mode is always visible here (focus no-op).
            "window" => {
                if self.root_hidden {
                    self.want_show_root = true;
                } else if let Some(mw) = self.main_window.as_mut() {
                    mw.open_target(MainTarget::Page(MainPage::Home));
                }
            }
            "log" => self.open_target_or_dialog(MainTarget::Page(MainPage::Logs), DialogKind::Logs),
            "toggle" => self.handle_toggle(),
            "models" => {
                self.open_target_or_dialog(MainTarget::Page(MainPage::Models), DialogKind::Models)
            }
            "settings" => self
                .open_target_or_dialog(MainTarget::Page(MainPage::Settings), DialogKind::Settings),
            // "monitor" and unknown restored defaults open the Monitoring page.
            _ => {
                self.open_target_or_dialog(MainTarget::Page(MainPage::Engine), DialogKind::Logs)
            }
        }
    }

    fn handle_toggle(&mut self) {
        // A password prompt for a previous toggle is still open (modal in the
        // original): ignore further toggles.
        if self.pending.is_some() {
            return;
        }
        let cfg = self.shared.config();
        let active = engine_is_active(&self.shared);
        let action = if active {
            PendingAction::Stop
        } else {
            PendingAction::Start
        };

        // Daemon mode needs sudo (Unix); prompt if no password is cached. On
        // Windows SCM control needs no password.
        if cfg.launch_mode_is_daemon()
            && service::daemon_requires_password()
            && self.shared.sudo.password().is_empty()
        {
            self.pending = Some(action);
            // Unified modal family: the sudo password is a `Password` prompt
            // spec; the answer (Bool) arrives over the channel.
            let (tx, rx) = channel::<prompt::PromptAnswer>();
            self.pwd_rx = Some(rx);
            self.shared.open_dialog(DialogKind::Prompt {
                id: prompt::next_prompt_id(),
                spec: prompt::PromptSpec::Password {
                    title: i18n::tr("Authentication required"),
                },
                tx,
                reply: None,
            });
            return;
        }
        self.execute(action);
    }

    fn execute(&mut self, action: PendingAction) {
        match action {
            PendingAction::Start => {
                if let Err(e) = start_backend(&self.shared) {
                    super::start_remedy::report_start_error(self.shared.clone(), e);
                }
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
        let Some(tray) = self.tray.as_ref() else {
            return;
        };
        let (show_icons, theme) = self
            .shared
            .with_config(|c| (c.show_menu_icons, c.icon_theme.clone()));
        let rgba = if self.animating {
            icon::make_logo_icon_busy(64, active, self.spin_step, &theme)
        } else {
            icon::make_logo_icon(64, active, &theme)
        };
        if let Ok(new_icon) = Icon::from_rgba(rgba, 64, 64) {
            let _ = tray.set_icon(Some(new_icon));
        }
        let wiz = self.wizard_open();
        tray.set_menu(Some(Box::new(build_menu(
            &self.shared,
            active,
            show_icons,
            &theme,
            wiz,
            &tray_service(&self.shared),
        ))));
        self.last_menu_engine = super::engine_menu_text(&self.shared);
        self.last_menu_update_enabled = self.shared.installs.load(Ordering::SeqCst) == 0;
        let tooltip = super::tray_tooltip(&self.shared, active);
        self.last_tooltip = tooltip.clone();
        let _ = tray.set_tooltip(Some(tooltip));
    }

    /// Update only the tray tooltip when it changed (busy captions, install
    /// %, loading/unloading and loaded model lines).
    fn sync_tooltip(&mut self) {
        let Some(tray) = self.tray.as_ref() else {
            return;
        };
        let active = self.last_active.unwrap_or(false);
        let tip = super::tray_tooltip(&self.shared, active);
        if tip != self.last_tooltip {
            self.last_tooltip = tip.clone();
            let _ = tray.set_tooltip(Some(tip));
        }
    }

    /// Registry maintenance: drop closed dialogs (persisting geometry) and
    /// re-register every open dialog as a viewport (egui drops child
    /// viewports that are not re-registered in a pass).
    /// Keep prompt dialogs on top until they are answered (user request
    /// 22.12.2026: «модальным, чтобы не перекрывался другими окнами»).
    ///
    /// Wayland has no modality/transient protocol and winit's `focus_window`
    /// is a no-op there, but winit maps `RequestUserAttention` to
    /// xdg_activation (`get_activation_token` → `activate`), which raises +
    /// focuses the window on compositors that support it (KDE/KWin does).
    /// Runs from the root tick (`logic`), which keeps ticking even when the
    /// prompt viewport itself has no damage — a static child viewport would
    /// otherwise never re-check its focus. Unknown focus (first frames
    /// before the window maps) counts as "needs raising": that is the
    /// raise-on-open; the throttle bounds the retry rate while the user
    /// clicks other windows.
    fn raise_open_prompts(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let targets: Vec<(ViewportId, Arc<Mutex<Option<Instant>>>)> = {
            let reg = self.registry.lock().unwrap();
            reg.iter()
                .filter(|e| e.kind.is_modal_dialog())
                .map(|e| (e.id, e.prompt_raise_at.clone()))
                .collect()
        };
        for (vid, raise_slot) in targets {
            let focused = ctx.input(|i| i.raw.viewports.get(&vid).map(|vi| vi.focused));
            if focused == Some(Some(true)) {
                continue;
            }
            let due = raise_slot
                .lock()
                .ok()
                .and_then(|mut last| match *last {
                    Some(prev) if now.duration_since(prev) < PROMPT_RAISE_THROTTLE => None,
                    _ => {
                        *last = Some(now);
                        Some(())
                    }
                })
                .is_some();
            if due {
                ctx.send_viewport_cmd_to(
                    vid,
                    egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical),
                );
            }
        }
    }

    fn maintain_dialogs(&mut self, ctx: &egui::Context) {
        // 1. Close handling: internal `should_close` or the window X button.
        let mut to_remove: Vec<usize> = Vec::new();
        {
            let reg = self.registry.lock().unwrap();
            for (i, entry) in reg.iter().enumerate() {
                let x_closed = ctx.input(|i| {
                    i.raw
                        .viewports
                        .get(&entry.id)
                        .map(|vi| vi.close_requested())
                        .unwrap_or(false)
                });
                let should_close = entry.state.lock().unwrap().should_close();
                let doomed = should_close || entry.force_close.load(Ordering::Relaxed) || x_closed;
                if !should_close && doomed {
                    // Window X / forced close: release channel/waiter prompts
                    // with a cancel answer before the entry is dropped.
                    entry.state.lock().unwrap().abort();
                }
                if doomed {
                    to_remove.push(i);
                }
            }
        }
        if !to_remove.is_empty() {
            let mut reg = self.registry.lock().unwrap();
            for i in to_remove.into_iter().rev() {
                let entry = reg.remove(i);
                // Persist the last size (Wayland has no client-readable
                // position; legacy [w, h, x, y] entries are trimmed at open).
                let geo = entry.current_geo.lock().unwrap().clone();
                if entry.kind.persists_geometry()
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
            // Last in-process dialog closed: hand the heap back to the OS
            // immediately. Heavy UI passes (markdown, HF cards, scans) peak
            // well above the steady state and glibc keeps the arenas until
            // the next 5 s tick or process exit (user request 22.12.2026:
            // free memory when a window closes).
            if reg.is_empty() {
                crate::platform::release_heap_pages();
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
            Arc<AtomicBool>,
            Option<[f32; 2]>,
            Option<[f32; 2]>,
        )> = {
            let reg = self.registry.lock().unwrap();
            reg.iter()
                .map(|e| {
                    (
                        e.id,
                        e.kind.title(&cfg),
                        e.kind.resizable(),
                        e.initial_size,
                        e.state.clone(),
                        e.current_geo.clone(),
                        e.force_close.clone(),
                        e.focus_requested.clone(),
                        e.size_applied.clone(),
                        e.kind.min_size(),
                        e.kind.fixed_inner_size(),
                    )
                })
                .collect()
        };
        for (
            id,
            title,
            resizable,
            default_size,
            state,
            geo_slot,
            force_close_slot,
            focus_slot,
            size_applied,
            min_size,
            fixed,
        ) in snapshot
        {
            // Clone before the builder moves `title` into the viewport.
            // (Only read on Linux, where the Plasma focus path uses it.)
            #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
            let focus_title = title.clone();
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
            let icon_theme = self.shared.with_config(|c| c.icon_theme.clone());
            // All windows share the application id so KDE resolves one and
            // the same taskbar icon (hidden desktop entry) for every window;
            // the static logo here is for platforms implementing winit icons.
            let icon_data = super::window_icon_logo(&icon_theme);
            let mut builder = ViewportBuilder::default()
                .with_title(title)
                .with_app_id(crate::paths::APP_NAME)
                .with_resizable(resizable)
                .with_icon(icon_data)
                // Same fractional-scale clamp trap as `run_dialog_child`
                // (winit's rounded monitor scale would cap content-fit
                // windows at 720 pt on a 1152-pt monitor).
                .with_clamp_size_to_monitor_size(false);
            if let Some(min) = min_size {
                builder = builder.with_min_inner_size(min);
            }
            // Modal dialogs: min=max hints hold the content-fit size against
            // compositor restores (winit Wayland maps them to xdg_toplevel
            // set_min/max_size).
            if let Some(fixed) = fixed {
                builder = builder
                    .with_min_inner_size(fixed)
                    .with_max_inner_size(fixed);
            }
            // The initial size is sent ONCE (first pass): re-sending it every
            // pass would revert a manual user resize. Wayland cannot restore
            // toplevel positions (and does not report them), so only the size
            // is restored.
            let apply_size = !size_applied.load(Ordering::Relaxed);
            if apply_size {
                builder = builder.with_inner_size(initial);
            }
            let vid = id;
            // Single-instance reuse: a duplicate open raised this flag.
            // KWin: raise+focus the window for real via the Plasma window
            // management protocol (xdg_activation refuses inactive
            // surfaces); silent no-op off KWin, where the xdg path below
            // stays as best effort.
            let focus_now = focus_slot.swap(false, Ordering::SeqCst);
            if focus_now {
                #[cfg(target_os = "linux")]
                if let Some(keep) = self.plasma_keep.as_mut() {
                    keep.activate_title(&focus_title);
                }
            }
            ctx.show_viewport_deferred(id, builder, move |ui, _class| {
                // Focus the existing window and request activation (Wayland's
                // xdg_activation path via RequestUserAttention; winit Wayland
                // implements focus_window as a no-op).
                if focus_now {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                            egui::UserAttentionType::Critical,
                        ));
                }
                // Latch the window-X close while the event is still visible:
                // eframe pushes `ViewportEvent::Close` into the child's event
                // list on `CloseRequested`, but the child's own pass clears it
                // right after rendering — the root tick may read it only one
                // pass later (race). Checking it here (inside this viewport's
                // pass) makes the X close deterministic.
                let x_closed = ui.input(|i| {
                    i.raw
                        .viewports
                        .get(&vid)
                        .map(|vi| vi.close_requested())
                        .unwrap_or(false)
                });
                if x_closed {
                    let _ = force_close_slot.store(true, Ordering::Relaxed);
                }
                // Size tracking (Wayland exposes no toplevel position).
                let size = ui.max_rect().size();
                let w = size.x as u32;
                let h = size.y as u32;
                if w >= MIN_GEO_W && h >= MIN_GEO_H {
                    let next = vec![w, h];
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

/// Append a synthetic primary-button release to `raw_input`: the compositor
/// swallowed the real one during an interactive move/resize. The position
/// follows the newest `PointerMoved` in this batch, else `fallback` (the
/// press position). Skipped when the batch already carries a real release.
pub(crate) fn append_synthetic_pointer_release(
    raw_input: &mut egui::RawInput,
    fallback: egui::Pos2,
) {
    let already_released = raw_input.events.iter().any(|e| {
        matches!(
            e,
            egui::Event::PointerButton {
                pressed: false,
                button: egui::PointerButton::Primary,
                ..
            }
        )
    });
    if already_released {
        return;
    }
    let mut pos = fallback;
    for e in raw_input.events.iter().rev() {
        if let egui::Event::PointerMoved(p) = e {
            pos = *p;
            break;
        }
    }
    raw_input.events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    });
}

impl eframe::App for HostApp {
    /// Pointer fix for compositor-driven window move/resize (bug report
    /// 27.12.2026: «если щёлкнуть по заголовку, например перетащить окно, то
    /// указатель мыши перестаёт подсвечивать пункты вертикального меню»).
    /// `drag_window` / `drag_resize_window` start an xdg interactive
    /// move/resize with the press serial; KWin grabs the pointer and swallows
    /// the button release, so winit/egui never see it and `pointer.any_down()`
    /// stays true forever. egui's `get_response` clears HOVERED on every
    /// widget while `any_down() && !is_interacted_with`, so the whole sidebar
    /// freezes without a highlight. Tell egui the press is over on the frame
    /// after the move started — the compositor owns the pointer from then on,
    /// there is nothing egui could click anyway.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let Some(fallback) = self.pending_pointer_release.take() else {
            return;
        };
        append_synthetic_pointer_release(raw_input, fallback);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        #[cfg(target_os = "linux")]
        self.attach_root_icon(frame);
        #[cfg(target_os = "linux")]
        self.plasma_keep_tick(frame);
        #[cfg(not(target_os = "linux"))]
        let _ = frame;
        // Config file changed in another process (a dialog child or the
        // Python copy saved it): reload config + language and bump the
        // generation — windows with cached config-derived state refresh on
        // their next frame (user request 22.12.2026: saved settings take
        // effect immediately in ALL open windows).
        super::poll_config_change(&self.shared);
        // System theme follow-up FIRST: dialog children early-return below,
        // so the Breeze palette must be applied before that branch or every
        // tray dialog would keep egui's default (dim) visuals.
        // System theme follow-up (cached; gsettings/file reads are cheap but
        // not per-frame).
        if self.last_theme_check.elapsed() >= Duration::from_secs(30) {
            self.last_theme_check = std::time::Instant::now();
            let theme = crate::config::detect_system_theme();
            // Accent color is read from the system every check (original Qt
            // reads QPalette.Highlight live): a changed accent alone must
            // rebuild the visuals too, not only a light/dark flip.
            let accent = crate::config::detect_accent_color();
            if theme != self.system_theme || accent != self.system_accent {
                self.system_theme = theme.clone();
                self.system_accent = accent;
                let light = theme == "light";
                // The accent every element reads from the visuals: nudged
                // for readability on the dark/light page (user request
                // 25.12.2026), so a low-contrast system accent never melts
                // into the background anywhere in the window.
                let accent = super::adjusted_accent(super::resolve_accent(accent, light), light);
                ctx.set_visuals(super::themed_visuals_with_accent(light, accent));
            }
        }
        // Global table zoom (user request 26.12.2026): persist the Ctrl+wheel
        // changes (config.table_zoom, merged-safe) and follow config edits
        // made by other processes; Ctrl+0 resets to the default.
        if let Some(z) = super::widgets::take_table_zoom() {
            self.shared.cfg.lock().unwrap().table_zoom = z as f64;
            self.shared.save_config();
        }
        let cfg_zoom = self.shared.config().table_zoom as f32;
        if (cfg_zoom - super::widgets::table_zoom()).abs() > 0.001 {
            super::widgets::set_table_zoom(cfg_zoom);
        }
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Num0)) {
            super::widgets::reset_table_zoom();
        }
        // Persisted table column widths (user request 26.12.2026): drain the
        // dirty per-table widths into the config and follow config edits made
        // by other processes, same round-trip as the table zoom.
        if let Some(map) = super::widgets::take_column_width_changes() {
            {
                let mut cfg = self.shared.cfg.lock().unwrap();
                for (k, v) in map {
                    cfg.table_columns.insert(k, v);
                }
            }
            self.shared.save_config();
        }
        let cfg_cols = self.shared.config().table_columns.clone();
        if cfg_cols != super::widgets::saved_column_widths() {
            super::widgets::set_saved_column_widths(&cfg_cols);
        }
        // Main-window geometry: remember the size while the user resizes
        // (debounced), not only when the process exits — a killed or crashed
        // window must not lose the layout (user request 26.12.2026).
        if let (Some(pending), Some(at)) = (self.geo_pending, self.geo_pending_at) {
            if at.elapsed() >= Duration::from_millis(600) {
                self.geo_pending = None;
                self.geo_pending_at = None;
                if pending[0] >= crate::ui::MIN_GEO_W && pending[1] >= crate::ui::MIN_GEO_H {
                    {
                        let mut cfg = self.shared.cfg.lock().unwrap();
                        cfg.window_sizes.insert(
                            crate::ui::main_window::MAIN_GEO_KEY.to_string(),
                            vec![pending[0], pending[1]],
                        );
                    }
                    self.shared.save_config();
                    self.geo_saved = pending;
                }
            }
        }
        if let Some(slot) = &self.main_cmd_ctx {
            if let Ok(mut g) = slot.lock() {
                if g.is_none() {
                    *g = Some(ctx.clone());
                }
            }
        }
        // Dialog child process: the root window is the dialog; only nested
        // viewports (file picker, …) need maintenance — no tray, no polling.
        if self.mode == HostMode::Dialog {
            // Live window-icon sync with the tray (engine active/inactive):
            // Models, Logs, Monitor, About and the other dialogs follow the
            // current tray icon while open. Poll on the status tick cadence.
            if self.last_poll.elapsed() >= Duration::from_millis(1000) {
                self.last_poll = Instant::now();
                let active = engine_is_active(&self.shared);
                self.last_active = Some(active);
            }
            // Tray middle-click "log" action signalled SIGUSR2 to close this
            // live dialog (all other dialogs are focus-on-reuse only).
            if crate::platform::process::take_close_request() {
                ctx.send_viewport_cmd_to(ViewportId::ROOT, egui::ViewportCommand::Close);
            }
            // Single-instance reuse: the tray daemon signalled SIGUSR1 when a
            // duplicate invocation hit this already-open dialog. Focus/activate
            // the existing window (Wayland xdg_activation via attention request).
            if crate::platform::process::take_focus_request() {
                ctx.send_viewport_cmd_to(ViewportId::ROOT, egui::ViewportCommand::Focus);
                ctx.send_viewport_cmd_to(
                    ViewportId::ROOT,
                    egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical),
                );
                // KWin: raise+focus for real (xdg_activation refuses
                // inactive surfaces); silent no-op off KWin.
                #[cfg(target_os = "linux")]
                if let Some(keep) = self.plasma_keep.as_mut() {
                    keep.activate_title(&self.root_title);
                }
            }
            // A prompt that IS the root window (daemon-spawned confirmation
            // or password): keep it on top until answered — same
            // xdg_activation raise as the nested prompt viewports in
            // `raise_open_prompts`.
            if matches!(self.dialog_main, Some(DialogState::Prompt(_))) {
                let focused = ctx.input(|i| {
                    i.raw
                        .viewports
                        .get(&ViewportId::ROOT)
                        .and_then(|vi| vi.focused)
                        .unwrap_or(i.focused)
                });
                if !focused {
                    let now = Instant::now();
                    let due = self.root_prompt_raise.map_or(true, |prev| {
                        now.duration_since(prev) >= PROMPT_RAISE_THROTTLE
                    });
                    if due {
                        self.root_prompt_raise = Some(now);
                        ctx.send_viewport_cmd_to(
                            ViewportId::ROOT,
                            egui::ViewportCommand::RequestUserAttention(
                                egui::UserAttentionType::Critical,
                            ),
                        );
                    }
                }
            }
            self.maintain_dialogs(ctx);
            self.raise_open_prompts(ctx);
            self.maybe_release_heap();
            ctx.request_repaint_after(self.idle_tick_delay());
            return;
        }
        // Unified main-window child (v2.0 tray-daemon mode): the root window
        // IS the main window; daemon commands arrive over the command socket
        // and SIGUSR1 asks us to focus/activate it. Nested FilePicker viewports
        // are maintained like in the dialog host.
        if self.mode == HostMode::MainChild {
            if let Some(mw) = self.main_window.as_mut() {
                mw.logic(ctx);
            }
            // SIGUSR2 (legacy tray Logs toggle close request) is consumed
            // without closing the main window.
            let _ = crate::platform::process::take_close_request();
            if crate::platform::process::take_focus_request() {
                ctx.send_viewport_cmd_to(ViewportId::ROOT, egui::ViewportCommand::Focus);
                ctx.send_viewport_cmd_to(
                    ViewportId::ROOT,
                    egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical),
                );
                #[cfg(target_os = "linux")]
                if let Some(keep) = self.plasma_keep.as_mut() {
                    keep.activate_title(&self.root_title);
                }
            }
            self.maintain_dialogs(ctx);
            self.maybe_release_heap();
            ctx.request_repaint_after(self.idle_tick_delay());
            return;
        }
        // Shared download worker snapshot → tray counters/tooltip. Polled by
        // the long-lived host process, so it also runs while no Models window
        // is open (downloads survive closing the window).
        if self.last_transfer_poll.elapsed() >= Duration::from_millis(250) {
            self.last_transfer_poll = Instant::now();
            crate::transfer_worker::poll_host(&self.shared);
        }
        // 0a. Engine Version dialog accept (in-process): hand the request to
        //     the shared controller thread (prompts, password, progress, done).
        let pending_installs: Vec<_> = {
            let mut q = self.shared.install_requests.lock().unwrap();
            std::mem::take(&mut *q)
        };
        for req in pending_installs {
            install::request_engine_version_install(&self.shared, req);
        }
        // 0b. Setup wizard accepted choice (in-process): apply settings +
        //     fetch/install or skip flow in the shared controller.
        let pending_wizards: Vec<_> = {
            let mut q = self.shared.wizard_requests.lock().unwrap();
            std::mem::take(&mut *q)
        };
        for choice in pending_wizards {
            install::request_setup_choice(&self.shared, choice);
        }
        // 0. First-run wizard (the startup decision — force or auto-open when
        //    the engine is not set up — was made in main; open it here).
        if self.wizard_requested {
            self.wizard_requested = false;
            self.shared.open_dialog(DialogKind::SetupWizard);
            self.last_wizard_open = true;
            self.rebuild_menu_for_wizard(true);
        }
        // Drain navigation requested through the opener (wizard above, Models
        // after install, EngineConfig/Bench/… from pages) into the unified
        // main window as soon as it is queued.
        if let Some(mw) = self.main_window.as_mut() {
            mw.logic(ctx);
        }
        // Windows tray host: closing the root window (self-drawn X or
        // Alt+F4) hides it to the tray instead of exiting (user request:
        // «окно при старте, закрытие в трей»). egui exits the app after a
        // root close frame unless `CancelClose` is sent, so latch + cancel
        // here, then hide the root; the tray keeps the engine alive.
        if cfg!(windows) && self.tray.is_some() && !self.root_hidden {
            let close_req = ctx.input(|i| {
                i.raw
                    .viewports
                    .get(&ViewportId::ROOT)
                    .map(|vi| vi.close_requested())
                    .unwrap_or(false)
            });
            if close_req {
                ctx.send_viewport_cmd_to(
                    ViewportId::ROOT,
                    egui::ViewportCommand::CancelClose,
                );
                ctx.send_viewport_cmd_to(
                    ViewportId::ROOT,
                    egui::ViewportCommand::Visible(false),
                );
                self.root_hidden = true;
            }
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
        // 2. Tray icon events (ksni maps primary activation to Left+Up and
        //    secondary to Middle+Up; Windows emits Down+Up, so only Up acts).
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            match ev {
                TrayIconEvent::Click {
                    button,
                    button_state: MouseButtonState::Up,
                    ..
                } => {
                    let cfg = self.shared.config();
                    if let Some(action) = tray_action_for_button(button, &cfg) {
                        // Original `on_tray_activated`: Trigger and MiddleClick
                        // are ignored while the setup wizard is open.
                        if !self.wizard_open() {
                            // Original `refresh_status()` before running the action.
                            self.refresh_tray();
                            self.dispatch_tray_action(action);
                        }
                    }
                }
                TrayIconEvent::Click { .. }
                | TrayIconEvent::DoubleClick { .. }
                | TrayIconEvent::Enter { .. }
                | TrayIconEvent::Move { .. }
                | TrayIconEvent::Leave { .. } => {
                    // Context/right/double-click only refreshes status.
                    self.refresh_tray();
                }
                _ => {}
            }
        }
        // Windows tray host: a pending «show the root window» request (tray
        // menu / icon click while hidden) restores visibility + focus and
        // navigates the unified window to Home.
        if self.want_show_root {
            self.want_show_root = false;
            if self.root_hidden {
                self.root_hidden = false;
                ctx.send_viewport_cmd_to(
                    ViewportId::ROOT,
                    egui::ViewportCommand::Visible(true),
                );
            }
            ctx.send_viewport_cmd_to(ViewportId::ROOT, egui::ViewportCommand::Focus);
            if let Some(mw) = self.main_window.as_mut() {
                mw.open_target(MainTarget::Page(MainPage::Home));
            }
        }
        // 3. Sudo password result → run the pending action.
        if let Some(rx) = self.pwd_rx.as_ref() {
            if let Ok(ok) = rx.try_recv() {
                self.pwd_rx = None;
                if matches!(ok, prompt::PromptAnswer::Bool(true)) {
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
        // 3b. Global /v1/models snapshot → loading/unloading + loaded model.
        if let Some(rx) = self.model_rx.as_ref() {
            let mut latest = None;
            while let Ok(snap) = rx.try_recv() {
                latest = Some(snap);
            }
            if let Some((_active, states)) = latest {
                super::apply_server_model_states(&self.shared, &states);
            }
        }
        if self.last_poll.elapsed() >= Duration::from_millis(poll_ms) {
            self.last_poll = Instant::now();
            self.refresh_tray();
            // Launch-mode mismatch: settings=command but the service is
            // active → offer to switch to service launch (non-blocking).
            maybe_offer_service_switch(
                &self.shared,
                &self.mismatch_busy,
                &mut self.mismatch_offered,
            );
        }
        // Rebuild menu/icon when the tray-appearance config changed. Checked
        // EVERY frame (not only on the poll tick) so a settings change takes
        // effect immediately (user request 27.12.2026: icon style applies
        // live, without waiting for Save or the next poll).
        let (show_icons, theme) = self
            .shared
            .with_config(|c| (c.show_menu_icons, c.icon_theme.clone()));
        let wiz_open = self.wizard_open();
        if show_icons != self.last_show_icons
            || theme != self.last_theme
            || wiz_open != self.last_wizard_open
        {
            self.last_show_icons = show_icons;
            self.last_theme = theme.clone();
            self.last_wizard_open = wiz_open;
            if let Some(tray) = self.tray.as_ref() {
                let active = self.last_active.unwrap_or(false);
                tray.set_menu(Some(Box::new(build_menu(
                    &self.shared,
                    active,
                    show_icons,
                    &theme,
                    wiz_open,
                    &tray_service(&self.shared),
                ))));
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
        // Dynamic Engine menu item (original `_engine_menu_text` +
        // `_set_engine_install_progress`): react on every frame so the text
        // follows install percentage immediately, not only on the poll tick.
        let engine_text = super::engine_menu_text(&self.shared);
        let update_enabled = self.shared.installs.load(Ordering::SeqCst) == 0;
        if engine_text != self.last_menu_engine || update_enabled != self.last_menu_update_enabled {
            self.last_menu_engine = engine_text;
            self.last_menu_update_enabled = update_enabled;
            let (show_icons, theme) = self
                .shared
                .with_config(|c| (c.show_menu_icons, c.icon_theme.clone()));
            let wiz_open = self.wizard_open();
            if let Some(tray) = self.tray.as_ref() {
                let active = self.last_active.unwrap_or(false);
                tray.set_menu(Some(Box::new(build_menu(
                    &self.shared,
                    active,
                    show_icons,
                    &theme,
                    wiz_open,
                    &tray_service(&self.shared),
                ))));
            }
        }
        // 5. Icon animation while background work is in flight. Triggers:
        //    transfers/downloads, engine install, engine starting (60 s
        //    timeout or active), model loading/unloading. Original timer:
        //    120 ms ticks, `(spin_step + 1) % 6`.
        let active_now = engine_is_active(&self.shared);
        // Status change → rebuild tray icon/menu/tooltip (refresh_tray
        // compares against `last_active` and early-returns when unchanged;
        // assigning `last_active` here used to swallow the change before
        // the poll tick saw it — the menu stayed stale).
        self.refresh_tray();
        if self.shared.engine_starting.load(Ordering::SeqCst) {
            if active_now {
                self.shared.engine_starting.store(false, Ordering::SeqCst);
                self.engine_spin_since = None;
            } else if self.engine_spin_since.is_none() {
                self.engine_spin_since = Some(Instant::now());
            } else if self
                .engine_spin_since
                .map(|t| t.elapsed() >= Duration::from_secs(60))
                .unwrap_or(false)
            {
                self.shared.engine_starting.store(false, Ordering::SeqCst);
                self.engine_spin_since = None;
            }
        } else {
            self.engine_spin_since = None;
        }
        let busy = tray_busy(&self.shared);
        let anim_enabled = self.shared.with_config(|c| c.icon_animation);
        if busy && anim_enabled {
            if !self.animating {
                self.animating = true;
                self.last_anim = Instant::now();
                let theme = self.shared.with_config(|c| c.icon_theme.clone());
                let rgba = icon::make_logo_icon_busy(64, active_now, self.spin_step, &theme);
                if let (Some(tray), Ok(new_icon)) =
                    (self.tray.as_ref(), Icon::from_rgba(rgba, 64, 64))
                {
                    let _ = tray.set_icon(Some(new_icon));
                }
            } else if self.last_anim.elapsed() >= Duration::from_millis(120) {
                self.last_anim = Instant::now();
                self.spin_step = (self.spin_step + 1) % 6;
                let theme = self.shared.with_config(|c| c.icon_theme.clone());
                let rgba = icon::make_logo_icon_busy(64, active_now, self.spin_step, &theme);
                if let (Some(tray), Ok(new_icon)) =
                    (self.tray.as_ref(), Icon::from_rgba(rgba, 64, 64))
                {
                    let _ = tray.set_icon(Some(new_icon));
                }
            }
        } else if self.animating {
            self.animating = false;
            let theme = self.shared.with_config(|c| c.icon_theme.clone());
            let rgba = icon::make_logo_icon(64, active_now, &theme);
            if let (Some(tray), Ok(new_icon)) = (self.tray.as_ref(), Icon::from_rgba(rgba, 64, 64))
            {
                let _ = tray.set_icon(Some(new_icon));
            }
        }
        self.sync_tooltip();
        // 6. Dialog viewports.
        self.maintain_dialogs(ctx);
        self.raise_open_prompts(ctx);
        // Wizard closed via its window X or its Close button: drop the menu
        // lock immediately and apply the original wizard-close update hook.
        let wiz_open = self.wizard_open();
        if wiz_open != self.last_wizard_open {
            let closed = self.last_wizard_open && !wiz_open;
            self.last_wizard_open = wiz_open;
            self.rebuild_menu_for_wizard(wiz_open);
            if closed {
                update_check::on_wizard_closed(&self.shared);
            }
        }
        // Startup engine-update scheduler (4000 ms first check, warm version,
        // recurring timer, wizard/transfer deferral, dedup; settings timer).
        update_check::tick(
            &self.shared,
            wiz_open,
            self.shared.transfers.load(Ordering::SeqCst) > 0,
        );
        // Efficient wakeup: fast ticks only while something is in flight,
        // cheap heartbeat otherwise (see `idle_tick_delay`).
        self.maybe_release_heap();
        ctx.request_repaint_after(self.idle_tick_delay());
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        // eframe's default is a semi-transparent near-black; follow the
        // applied visuals instead (system theme). The unified main window
        // (Linux Wayland) paints its own rounded wallpapers/background: the
        // clear must be fully transparent so the four corner pixels outside
        // the rounded shape stay cut out. Maximized mode paints an opaque
        // full-window background itself, so alpha 0 never shows through.
        let c = visuals.panel_fill;
        let alpha = if cfg!(target_os = "linux") && self.main_window.is_some() {
            0
        } else {
            255
        };
        egui::Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha).to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let _ = &frame;
        // Dialog child process: the root window IS the dialog.
        if self.mode == HostMode::Dialog {
            if let Some(state) = self.dialog_main.as_mut() {
                let close = state.should_close();
                state.render(ui);
                if close {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            // Geometry tracking (persisted on exit; a manual resize must be
            // remembered — the next open restores it).
            let size = ui.max_rect().size();
            let w = size.x as u32;
            let h = size.y as u32;
            if w >= MIN_GEO_W && h >= MIN_GEO_H {
                if let Ok(mut g) = self.root_geo.lock() {
                    *g = vec![w, h];
                }
            }
            return;
        }
        // Root window content — only in window mode. In tray mode the root is
        // an invisible 1-px undecorated window (Wayland cannot hide a mapped
        // toplevel client-side): never render the control buttons.
        if self.mode == HostMode::Tray {
            return;
        }
        // Unified v2.0 main window (Window and MainChild modes). The old
        // control-button root UI was replaced by the sidebar/pages shell.
        // The window title follows the interface language live.
        let title = i18n::tr("Basalt Manager");
        if title != self.root_title {
            self.root_title = title.clone();
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
        let size = ui.max_rect().size();
        let w = size.x as u32;
        let h = size.y as u32;
        if w >= MIN_GEO_W && h >= MIN_GEO_H {
            if let Ok(mut g) = self.root_geo.lock() {
                *g = vec![w, h];
            }
            // Main-window resize debounce (user request 26.12.2026): the
            // size is remembered while the window lives, not only when the
            // process exits. Maximized states never overwrite the normal
            // layout size.
            if self.main_window.is_some() {
                #[cfg(target_os = "linux")]
                let maximized = frame
                    .winit_window()
                    .map(|w| w.is_maximized())
                    .unwrap_or(false);
                #[cfg(not(target_os = "linux"))]
                let maximized = false;
                if !maximized && [w, h] != self.geo_saved {
                    self.geo_pending = Some([w, h]);
                    self.geo_pending_at = Some(Instant::now());
                }
            }
        }
        if let Some(mw) = self.main_window.as_mut() {
            // The top bar drags the window via winit's interactive move; the
            // handle is only available on the frame.
            #[cfg(target_os = "linux")]
            mw.set_winit_window(frame.winit_window().cloned());
            mw.render(ui);
            // A press that started a compositor interactive move/resize lost
            // its release to the pointer grab: arm the synthetic release for
            // the next frame's raw input (`Self::raw_input_hook`).
            if let Some(pos) = mw.take_drag_release() {
                self.pending_pointer_release = Some(pos);
            }
        }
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

/// A dialog child process tracked by the tray daemon.
#[cfg(unix)]
struct DaemonChild {
    child: std::process::Child,
    /// Stable single-instance key (`DialogKind::instance_key`).
    key: String,
    /// Whether this child is the setup wizard (locks tray actions).
    wizard: bool,
}

/// Spawn a dialog child and track it (killed on quit). If a live child with
/// the same singleton key is already open, signal it to focus/present itself
/// instead of spawning a duplicate.
/// v2.0 unified main window child key.
#[cfg(unix)]
const MAIN_CHILD_KEY: &str = "main-window";

/// Ensure the unified main window exists and navigate it to `target`:
/// navigate an already-open window over its command socket + SIGUSR1,
/// otherwise spawn a fresh window at that target.
#[cfg(unix)]
fn daemon_spawn_main(children: &mut Vec<DaemonChild>, target: &MainTarget) -> bool {
    children.retain_mut(|c| matches!(c.child.try_wait(), Ok(None)));
    if let Some(pos) = children.iter().position(|c| c.key == MAIN_CHILD_KEY) {
        // The command socket binds in the first frames after map: retry
        // briefly if a click races startup, then focus at least.
        for _ in 0..10 {
            if crate::ui::main_window::send_main_command(target) {
                crate::platform::process::signal_focus(children[pos].child.id());
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
        if crate::platform::process::alive(children[pos].child.id()) {
            crate::platform::process::signal_focus(children[pos].child.id());
            return true;
        }
        let _ = children[pos].child.kill();
        let _ = children[pos].child.wait();
        children.remove(pos);
    }
    if let Some(c) = crate::ui::main_window::spawn_main_window(target) {
        children.push(DaemonChild {
            child: c,
            key: MAIN_CHILD_KEY.to_string(),
            wizard: false,
        });
        return true;
    }
    false
}

/// Focus the main window, or open it on the Overview page if closed.
#[cfg(unix)]
fn daemon_focus_or_spawn_main(children: &mut Vec<DaemonChild>) -> bool {
    children.retain_mut(|c| matches!(c.child.try_wait(), Ok(None)));
    if let Some(pos) = children.iter().position(|c| c.key == MAIN_CHILD_KEY) {
        if crate::platform::process::signal_focus(children[pos].child.id()) {
            return true;
        }
        let _ = children[pos].child.kill();
        let _ = children[pos].child.wait();
        children.remove(pos);
    }
    daemon_spawn_main(children, &MainTarget::Page(MainPage::Home))
}

/// Spawn a dialog child and track it (killed on quit). v2.0: former
/// top-level dialogs (Models, Logs, Settings, EngineVersion, …) navigate the
/// unified main window instead; only modal Prompt/TorrentCreate stay separate
/// processes. (Modal kinds return None from target_from_dialog.)
#[cfg(unix)]
fn daemon_spawn(children: &mut Vec<DaemonChild>, kind: DialogKind) {
    if let Some(target) = main_window::target_from_dialog(&kind) {
        daemon_spawn_main(children, &target);
        return;
    }
    children.retain_mut(|c| matches!(c.child.try_wait(), Ok(None)));
    let key = kind.instance_key().to_string();
    if let Some(pos) = children.iter().position(|c| c.key == key) {
        if crate::platform::process::signal_focus(children[pos].child.id()) {
            return;
        }
        let _ = children[pos].child.kill();
        let _ = children[pos].child.wait();
        children.remove(pos);
    }
    if let Some(c) = super::spawn_dialog(&kind) {
        children.push(DaemonChild {
            child: c,
            key,
            wizard: false,
        });
    }
}

#[cfg(unix)]
fn daemon_execute(shared: &Shared, action: PendingAction) {
    match action {
        PendingAction::Start => {
            if let Err(e) = start_backend(shared) {
                super::start_remedy::report_start_error(shared.clone(), e);
            }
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

    let mut children: Vec<DaemonChild> = Vec::new();
    let mut pending: Option<PendingAction> = None;
    let mut last_poll = Instant::now() - Duration::from_secs(10);
    let mut last_anim = Instant::now();
    let mut spin_step: u32 = 0;
    let mut animating = false;
    let mut last_active = Some(engine_is_active(&shared));
    let (mut last_show_icons, mut last_theme, mut last_lang) =
        shared.with_config(|c| (c.show_menu_icons, c.icon_theme.clone(), c.lang.clone()));
    let mut last_cfg_mtime = cfg_mtime();
    // Launch-mode mismatch offer state (settings=command, service active).
    let mismatch_busy = Arc::new(AtomicBool::new(false));
    let mut mismatch_offered: Option<String> = None;
    let mut wizard_in_window = false;
    // Force an immediate first poll.
    let mut force_poll = false;
    let model_rx = Some(super::spawn_global_model_poll(shared.clone()));
    crate::engine_activity::spawn_activity_stream(shared.clone());
    let mut engine_spin_since: Option<Instant> = None;
    let mut last_tooltip = String::new();
    let mut last_menu_engine = String::new();
    let mut last_menu_update_enabled = true;
    let mut last_transfer_poll = Instant::now() - Duration::from_secs(10);
    update_check::init(&shared, wizard_needed);

    // v2.0: open the unified main window immediately (Overview, or the Setup
    // Wizard page on first run). The daemon keeps running the tray in the
    // background; closing the window leaves the tray/engine/downloads alive.
    let initial_target = if wizard_needed {
        MainTarget::Subpage(Subpage::SetupWizard)
    } else {
        MainTarget::Page(MainPage::Home)
    };
    if daemon_spawn_main(&mut children, &initial_target) && wizard_needed {
        wizard_in_window = true;
    }
    let mut last_wizard_open = children.iter().any(|c| c.wizard) || wizard_in_window;

    loop {
        std::thread::sleep(Duration::from_millis(50));
        if last_transfer_poll.elapsed() >= Duration::from_millis(250) {
            last_transfer_poll = Instant::now();
            crate::transfer_worker::poll_host(&shared);
        }

        // 1. Menu events.
        loop {
            match MenuEvent::receiver().try_recv() {
                Ok(ev) => {
                    let id = ev.id().0.clone();
                    let wizard_now = children.iter().any(|c| c.wizard) || wizard_in_window;
                    if menu_locked_by_wizard(&id) && wizard_now {
                        continue;
                    }
                    match id.as_str() {
                        "quit" => {
                            crate::transfer_worker::stop_worker();
                            for c in children.iter_mut() {
                                let _ = c.child.kill();
                            }
                            std::process::exit(0);
                        }
                        "open" => {
                            daemon_focus_or_spawn_main(&mut children);
                        }
                        "monitor" | "engine" => {
                            daemon_spawn_main(
                                &mut children,
                                &MainTarget::Page(MainPage::Engine),
                            );
                        }
                        "log" => {
                            daemon_spawn_main(&mut children, &MainTarget::Page(MainPage::Logs));
                        }
                        "models" => {
                            daemon_spawn_main(&mut children, &MainTarget::Page(MainPage::Models));
                        }
                        "share" => {
                            daemon_spawn_main(&mut children, &MainTarget::Page(MainPage::Torrents));
                        }
                        "torrent_search" => {
                            daemon_spawn_main(&mut children, &MainTarget::TorrentsSearch(None));
                        }
                        "update" => {
                            daemon_spawn_main(
                                &mut children,
                                &MainTarget::Engine(crate::ui::engine_page::EngineTab::Versions),
                            );
                        }
                        "settings" => {
                            daemon_spawn_main(&mut children, &MainTarget::Page(MainPage::Settings));
                        }
                        "about" => {
                            daemon_spawn_main(&mut children, &MainTarget::Subpage(Subpage::About));
                        }
                        "toggle" => {
                            // A pending password prompt is already open.
                            if pending.is_some() {
                                continue;
                            }
                            let cfg = shared.config();
                            let active = engine_is_active(&shared);
                            let action = if active {
                                PendingAction::Stop
                            } else {
                                PendingAction::Start
                            };
                            // Daemon mode needs sudo (Unix); prompt via a
                            // password child when none is cached. Windows SCM
                            // control needs no password.
                            if cfg.launch_mode_is_daemon()
                                && service::daemon_requires_password()
                                && shared.sudo.password().is_empty()
                            {
                                pending = Some(action);
                                let (tx_pw, _rx_pw) = channel::<prompt::PromptAnswer>();
                                daemon_spawn(
                                    &mut children,
                                    DialogKind::Prompt {
                                        id: prompt::next_prompt_id(),
                                        spec: prompt::PromptSpec::Password {
                                            title: i18n::tr("Authentication required"),
                                        },
                                        tx: tx_pw,
                                        reply: None,
                                    },
                                );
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
        // 2. Tray icon events: configured click actions after refreshing
        //    status (only button-up Left/Middle trigger — see HostApp).
        //    Pending password prompts suppress toggle as in the original.
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            match ev {
                TrayIconEvent::Click {
                    button,
                    button_state: MouseButtonState::Up,
                    ..
                } => {
                    let cfg = shared.config();
                    if let Some(action) = tray_action_for_button(button, &cfg) {
                        // Original `on_tray_activated`: Trigger/MiddleClick are
                        // ignored while the setup wizard is open.
                        if children.iter().any(|c| c.wizard) || wizard_in_window {
                            continue;
                        }
                        force_poll = true;
                        match action {
                            // v2.0: tray click opens/focuses the unified window;
                            // named actions navigate it to their page.
                            "window" => {
                                daemon_focus_or_spawn_main(&mut children);
                            }
                            "log" => {
                                daemon_spawn_main(&mut children, &MainTarget::Page(MainPage::Logs));
                            }
                            "toggle" => {
                                if pending.is_none() {
                                    let active = engine_is_active(&shared);
                                    let wanted = if active {
                                        PendingAction::Stop
                                    } else {
                                        PendingAction::Start
                                    };
                                    if cfg.launch_mode_is_daemon()
                                        && service::daemon_requires_password()
                                        && shared.sudo.password().is_empty()
                                    {
                                        pending = Some(wanted);
                                        let (tx_pw, _rx_pw) = channel::<prompt::PromptAnswer>();
                                        daemon_spawn(
                                            &mut children,
                                            DialogKind::Prompt {
                                                id: prompt::next_prompt_id(),
                                                spec: prompt::PromptSpec::Password {
                                                    title: i18n::tr("Authentication required"),
                                                },
                                                tx: tx_pw,
                                                reply: None,
                                            },
                                        );
                                    } else {
                                        daemon_execute(&shared, wanted);
                                    }
                                }
                            }
                            "models" => {
                                daemon_spawn_main(
                                    &mut children,
                                    &MainTarget::Page(MainPage::Models),
                                );
                            }
                            "settings" => {
                                daemon_spawn_main(
                                    &mut children,
                                    &MainTarget::Page(MainPage::Settings),
                                );
                            }
                            _ => {
                                daemon_spawn_main(
                                    &mut children,
                                    &MainTarget::Page(MainPage::Engine),
                                );
                            }
                        }
                    }
                }
                TrayIconEvent::Click { .. }
                | TrayIconEvent::DoubleClick { .. }
                | TrayIconEvent::Enter { .. }
                | TrayIconEvent::Move { .. }
                | TrayIconEvent::Leave { .. } => {
                    force_poll = true;
                }
                _ => {}
            }
        }

        // 3. IPC messages from dialog children.
        while let Ok(msg) = rx.try_recv() {
            match msg {
                crate::ipc::Msg::SeedStart(spec) => {
                    let sh = shared.clone();
                    std::thread::spawn(move || super::start_seeding(sh, *spec));
                }
                crate::ipc::Msg::SeedStop(name) => super::stop_seeding(&shared, &name),
                crate::ipc::Msg::TorrentStart(source) => {
                    super::torrent_runtime::start_download(shared.clone(), source);
                }
                crate::ipc::Msg::TorrentStop(selector) => {
                    super::torrent_runtime::stop_torrent(&shared, &selector);
                }
                crate::ipc::Msg::TorrentResume(selector) => {
                    super::torrent_runtime::resume_torrent(shared.clone(), &selector);
                }
                crate::ipc::Msg::TorrentRemove {
                    selector,
                    info_hash,
                    delete_files,
                } => {
                    super::torrent_runtime::remove_torrent(
                        shared.clone(),
                        &selector,
                        &info_hash,
                        delete_files,
                    );
                }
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
                crate::ipc::Msg::TransferActivity(d) => {
                    adjust_counter(&shared.transfers, d);
                }
                crate::ipc::Msg::InstallActivity(d) => {
                    adjust_counter(&shared.installs, d);
                }
                crate::ipc::Msg::InstallPct(pct) => {
                    shared.install_pct.store(pct, Ordering::SeqCst);
                }
                crate::ipc::Msg::StopBusy => {
                    shared.engine_starting.store(false, Ordering::SeqCst);
                    if let Ok(mut b) = shared.model_busy.lock() {
                        b.clear();
                    }
                }
                crate::ipc::Msg::ModelState(busy, loaded) => {
                    if let Ok(mut b) = shared.model_busy.lock() {
                        *b = busy;
                    }
                    if let Ok(mut l) = shared.loaded_models.lock() {
                        *l = loaded;
                    }
                }
                crate::ipc::Msg::TransferDetails(jobs) => {
                    if let Ok(mut j) = shared.transfer_details.lock() {
                        *j = jobs;
                    }
                }
                crate::ipc::Msg::EngineActivity(act) => {
                    if let Ok(mut a) = shared.engine_activity.lock() {
                        *a = act;
                    }
                }
                crate::ipc::Msg::ConfigChanged => {
                    super::reload_config(&shared);
                    // Push menu/icon/tooltip refresh on the next loop pass
                    // instead of waiting for the poll tick (user hit: tray
                    // tooltip lingered in the previous language after a
                    // settings save, 26.12.2026).
                    force_poll = true;
                }
                crate::ipc::Msg::OpenDialog(spawn) => {
                    // The torrent search lives inside the main window's
                    // Torrents page now (user request 29.12.2026): a dialog
                    // child asking for it navigates the main window instead
                    // of spawning a separate window.
                    match spawn {
                        crate::ui::SpawnKind::TorrentSearch(p) => {
                            daemon_spawn_main(
                                &mut children,
                                &MainTarget::TorrentsSearch(p),
                            );
                        }
                        other => daemon_spawn(&mut children, other.to_dialog_kind()),
                    }
                }
                crate::ipc::Msg::OpenWizard => daemon_spawn(&mut children, DialogKind::SetupWizard),
                crate::ipc::Msg::EngineVersionInstall(req) => {
                    install::request_engine_version_install(&shared, req);
                }
                crate::ipc::Msg::WizardChoice(choice) => {
                    install::request_setup_choice(&shared, *choice);
                }
                crate::ipc::Msg::WizardOpen(open) => {
                    wizard_in_window = open;
                }
                crate::ipc::Msg::EngineVersionLocal(v) => {
                    if let Ok(mut cur) = shared.engine_version.lock() {
                        *cur = v;
                    }
                }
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
                | crate::ipc::Msg::StartEngineDone(_)
                | crate::ipc::Msg::PromptAnswer { .. }
                // Seeder status / torrent snapshot queries are answered inline
                // by the IPC listener thread (live data lives in the daemon).
                | crate::ipc::Msg::SeederQuery(_)
                | crate::ipc::Msg::SeederStats(_)
                | crate::ipc::Msg::TorrentSnapshotQuery
                | crate::ipc::Msg::TorrentSnapshot(_) => {}
            }
        }

        // 4. Reap finished dialog children.
        children.retain_mut(|c| matches!(c.child.try_wait(), Ok(None)));
        // If the main window child exited while the wizard page was open,
        // release the wizard lock so tray actions/update checks recover.
        if wizard_in_window && !children.iter().any(|c| c.key == MAIN_CHILD_KEY) {
            wizard_in_window = false;
        }
        // Password prompt child closed/cancelled without SudoSet: release the
        // pending toggle action so the tray menu is not stuck.
        if pending.is_some()
            && shared.sudo.password().is_empty()
            && !children.iter().any(|c| c.key == "Authentication")
        {
            pending = None;
        }

        // Wizard opened/closed -> enable/disable menu entries like the
        // original `_set_wizard_menu_lock`.
        let wizard_open = children.iter().any(|c| c.wizard) || wizard_in_window;
        if wizard_open != last_wizard_open {
            let closed = last_wizard_open && !wizard_open;
            last_wizard_open = wizard_open;
            let (si, th) = shared.with_config(|c| (c.show_menu_icons, c.icon_theme.clone()));
            let active = last_active.unwrap_or(false);
            tray.set_menu(Some(Box::new(build_menu(
                &shared,
                active,
                si,
                &th,
                wizard_open,
                &tray_service(&shared),
            ))));
            last_menu_engine = super::engine_menu_text(&shared);
            last_menu_update_enabled = shared.installs.load(Ordering::SeqCst) == 0;
            if closed {
                update_check::on_wizard_closed(&shared);
            }
        }
        // Update-check scheduler: startup first check / warm version /
        // recurring timer; deferred while the wizard is open or transfers run.
        let transfer_busy = shared.transfers.load(Ordering::SeqCst) > 0;
        update_check::tick(&shared, wizard_open, transfer_busy);

        // 5. Status polling.
        let poll_ms = shared.with_config(|c| c.poll_ms).max(500);
        if force_poll || last_poll.elapsed() >= Duration::from_millis(poll_ms) {
            force_poll = false;
            last_poll = Instant::now();
            // Launch-mode mismatch: settings=command but the service is
            // active → offer to switch to service launch (non-blocking).
            maybe_offer_service_switch(&shared, &mismatch_busy, &mut mismatch_offered);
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
                let rgba = if animating {
                    icon::make_logo_icon_busy(64, active, spin_step, &th)
                } else {
                    icon::make_logo_icon(64, active, &th)
                };
                if let Ok(new_icon) = Icon::from_rgba(rgba, 64, 64) {
                    let _ = tray.set_icon(Some(new_icon));
                }
                tray.set_menu(Some(Box::new(build_menu(
                    &shared,
                    active,
                    si,
                    &th,
                    last_wizard_open,
                    &tray_service(&shared),
                ))));
                last_menu_engine = super::engine_menu_text(&shared);
                last_menu_update_enabled = shared.installs.load(Ordering::SeqCst) == 0;
                let tooltip = super::tray_tooltip(&shared, active);
                last_tooltip = tooltip.clone();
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
                // Force the tooltip push below even if the string happens
                // to compare equal (language switch changed it anyway).
                last_tooltip = String::new();
                let active = last_active.unwrap_or(false);
                tray.set_menu(Some(Box::new(build_menu(
                    &shared,
                    active,
                    si,
                    &th,
                    last_wizard_open,
                    &tray_service(&shared),
                ))));
                last_menu_engine = super::engine_menu_text(&shared);
                last_menu_update_enabled = shared.installs.load(Ordering::SeqCst) == 0;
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

        // 5c. Dynamic Engine menu item (original `_engine_menu_text` +
        //     `_set_engine_install_progress`): text follows install progress /
        //     known version and is disabled while an install thread is active.
        let engine_text = super::engine_menu_text(&shared);
        let update_enabled = shared.installs.load(Ordering::SeqCst) == 0;
        if engine_text != last_menu_engine || update_enabled != last_menu_update_enabled {
            last_menu_engine = engine_text;
            last_menu_update_enabled = update_enabled;
            let (si, th) = shared.with_config(|c| (c.show_menu_icons, c.icon_theme.clone()));
            let active = last_active.unwrap_or(false);
            tray.set_menu(Some(Box::new(build_menu(
                &shared,
                active,
                si,
                &th,
                last_wizard_open,
                &tray_service(&shared),
            ))));
        }

        // 5b. Global /v1/models snapshot → model loading/unloading animation
        //     and tooltip (the original polls every 2 s while active).
        if let Some(rx) = model_rx.as_ref() {
            let mut latest = None;
            while let Ok(snap) = rx.try_recv() {
                latest = Some(snap);
            }
            if let Some((_active, states)) = latest {
                super::apply_server_model_states(&shared, &states);
            }
        }

        // 6. Icon animation while background work is in flight. Triggers:
        //    transfers/downloads, engine install, engine starting (60 s
        //    timeout or active), model loading/unloading. Original timer:
        //    120 ms ticks, `(spin_step + 1) % 6`.
        let active_now = engine_is_active(&shared);
        // Status change → let the next poll tick rebuild icon/menu/tooltip.
        // (Assigning `last_active` here used to swallow the change before
        // the poll block compared it: the menu stayed stale — observed
        // live as "Статус сервиса: неактивен" while the engine was active.)
        if Some(active_now) != last_active {
            force_poll = true;
        }
        if shared.engine_starting.load(Ordering::SeqCst) {
            if active_now {
                shared.engine_starting.store(false, Ordering::SeqCst);
                engine_spin_since = None;
            } else if engine_spin_since.is_none() {
                engine_spin_since = Some(Instant::now());
            } else if engine_spin_since
                .map(|t| t.elapsed() >= Duration::from_secs(60))
                .unwrap_or(false)
            {
                shared.engine_starting.store(false, Ordering::SeqCst);
                engine_spin_since = None;
            }
        } else {
            engine_spin_since = None;
        }
        let busy = tray_busy(&shared);
        let anim_enabled = shared.with_config(|c| c.icon_animation);
        if busy && anim_enabled {
            if !animating {
                animating = true;
                last_anim = Instant::now();
                let theme = shared.with_config(|c| c.icon_theme.clone());
                let rgba = icon::make_logo_icon_busy(64, active_now, spin_step, &theme);
                if let Ok(new_icon) = Icon::from_rgba(rgba, 64, 64) {
                    let _ = tray.set_icon(Some(new_icon));
                }
            } else if last_anim.elapsed() >= Duration::from_millis(120) {
                last_anim = Instant::now();
                spin_step = (spin_step + 1) % 6;
                let theme = shared.with_config(|c| c.icon_theme.clone());
                let rgba = icon::make_logo_icon_busy(64, active_now, spin_step, &theme);
                if let Ok(new_icon) = Icon::from_rgba(rgba, 64, 64) {
                    let _ = tray.set_icon(Some(new_icon));
                }
            }
        } else if animating {
            animating = false;
            let theme = shared.with_config(|c| c.icon_theme.clone());
            let rgba = icon::make_logo_icon(64, active_now, &theme);
            if let Ok(new_icon) = Icon::from_rgba(rgba, 64, 64) {
                let _ = tray.set_icon(Some(new_icon));
            }
        }
        let tip = super::tray_tooltip(&shared, active_now);
        if tip != last_tooltip {
            last_tooltip = tip.clone();
            let _ = tray.set_tooltip(Some(tip));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::sudo::Sudo;
    use std::sync::atomic::Ordering;

    fn test_shared() -> (tokio::runtime::Runtime, Shared) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared =
            super::super::new_context(Config::default(), Sudo::new(""), rt.handle().clone());
        (rt, shared)
    }

    #[test]
    fn open_dialog_reuses_open_singleton_and_raises_focus() {
        let (_rt, shared) = test_shared();
        let registry = Arc::new(Mutex::new(Vec::new()));
        open_dialog(shared.clone(), registry.clone(), DialogKind::About);
        {
            let reg = registry.lock().unwrap();
            assert_eq!(reg.len(), 1);
            assert!(!reg[0].focus_requested.load(Ordering::SeqCst));
        }
        let first_id = registry.lock().unwrap()[0].id;
        // Invoking the same dialog again must not create a second window; it
        // raises the existing window's focus flag instead.
        open_dialog(shared, registry.clone(), DialogKind::About);
        let reg = registry.lock().unwrap();
        assert_eq!(reg.len(), 1);
        assert_eq!(reg[0].id, first_id);
        assert!(reg[0].focus_requested.load(Ordering::SeqCst));
        assert!(!reg[0].force_close.load(Ordering::SeqCst));
    }

    #[test]
    fn channel_backed_dialogs_cover_prompt_and_picker() {
        // These kinds carry their answer through the opener's in-process
        // channel, so a dialog child must open them as nested viewports: an
        // IPC route to the daemon would drop the sender and the waiting
        // controller thread would never see the answer (the delete worker's
        // confirmation silently cancelled). The unified modal family covers
        // the sudo password prompt too (a `Password` spec inside `Prompt`).
        let (ptx, _prx) = std::sync::mpsc::channel::<prompt::PromptAnswer>();
        let (ftx, _frx) = std::sync::mpsc::channel::<String>();
        let prompt = DialogKind::Prompt {
            id: 1,
            spec: prompt::PromptSpec::Question {
                title: "T".into(),
                text: "Q?".into(),
                default_yes: false,
            },
            tx: ptx,
            reply: None,
        };
        assert!(prompt.is_channel_backed_dialog());
        let pwd = DialogKind::Prompt {
            id: 2,
            spec: prompt::PromptSpec::Password {
                title: "Authentication required".into(),
            },
            tx: std::sync::mpsc::channel().0,
            reply: None,
        };
        assert!(pwd.is_channel_backed_dialog());
        assert!(
            DialogKind::FilePicker {
                dir: false,
                title: String::new(),
                initial: String::new(),
                tx: ftx,
            }
            .is_channel_backed_dialog()
        );
        // Plain dialogs go through the normal routes.
        assert!(!DialogKind::Models.is_channel_backed_dialog());
        assert!(!DialogKind::Settings.is_channel_backed_dialog());
        assert!(!DialogKind::About.is_channel_backed_dialog());
    }

    #[test]
    fn modal_kinds_never_touch_geometry_memory() {
        // User request 22.12.2026: modal dialogs stay out of the
        // `window_sizes` memory — never restored, never persisted, fixed
        // content-fit size (min=max hints), app logo in the title bar.
        let (_rt, shared) = test_shared();
        {
            let mut cfg = shared.cfg.lock().unwrap();
            cfg.window_sizes.insert("Prompt".into(), vec![333, 77]);
            cfg.window_sizes
                .insert("Authentication".into(), vec![111, 55]);
        }
        let prompt = DialogKind::Prompt {
            id: 3,
            spec: prompt::PromptSpec::Question {
                title: "T".into(),
                text: "Q?".into(),
                default_yes: false,
            },
            tx: std::sync::mpsc::channel().0,
            reply: None,
        };
        let pwd = DialogKind::Prompt {
            id: 4,
            spec: prompt::PromptSpec::Password {
                title: "Authentication required".into(),
            },
            tx: std::sync::mpsc::channel().0,
            reply: None,
        };
        for kind in [&prompt, &pwd] {
            assert!(kind.is_modal_dialog());
            assert!(!kind.persists_geometry());
            assert!(!kind.resizable());
            assert_eq!(kind.fixed_inner_size(), Some(kind.default_size()));
            // A stale saved entry must be ignored: root size = content-fit.
            assert_eq!(dialog_root_size(&shared, kind), kind.default_size());
        }
    }

    #[test]
    fn engine_version_stays_out_of_geometry_memory() {
        // User request 22.12.2026: the engine version dialog never
        // participates in `window_sizes` — a stale saved size once opened it
        // squashed instead of at its designed size.
        let (_rt, shared) = test_shared();
        {
            let mut cfg = shared.cfg.lock().unwrap();
            cfg.window_sizes
                .insert("engine_version".into(), vec![248, 458]);
        }
        assert!(!DialogKind::EngineVersion.persists_geometry());
        assert_eq!(
            dialog_root_size(&shared, &DialogKind::EngineVersion),
            DialogKind::EngineVersion.default_size()
        );
    }

    #[test]
    fn open_dialog_keeps_prompt_answer_channel_reachable() {
        // The registry state must hold the prompt's sender: an abort (window
        // X) delivers the cancel answer through it instead of orphaning it.
        let (_rt, shared) = test_shared();
        let registry = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = std::sync::mpsc::channel::<prompt::PromptAnswer>();
        open_dialog(
            shared,
            registry.clone(),
            DialogKind::Prompt {
                id: 7,
                spec: prompt::PromptSpec::Question {
                    title: "T".into(),
                    text: "Q?".into(),
                    default_yes: false,
                },
                tx,
                reply: None,
            },
        );
        registry.lock().unwrap()[0].state.lock().unwrap().abort();
        assert!(matches!(rx.recv(), Ok(prompt::PromptAnswer::Bool(false))));
    }
}
