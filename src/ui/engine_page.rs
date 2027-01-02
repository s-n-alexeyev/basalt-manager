//! «Движок» page (user request 28.12.2026): replaces the old Monitoring page
//! and replicates the basalt-desktop Basalt Engine screen. Tabs: Hardware,
//! Versions, Config, Log (Overview and Requests stay on their own pages).
//! Styling follows every other page (user request 29.12.2026): a toolbar on
//! top carries the status, the version link and the control cells (power /
//! models menu / checks), and the tabs use the shared [`widgets::tab_pane`]
//! card like Overview/Models. From 01.01.2027 only the tab strip sits on the
//! window backdrop ([`widgets::tab_bar_on_backdrop`], revert «вернуть
//! полосу тулбара» keeps the toolbar band as the global frame); the chips
//! and the pane card keep their tones.

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::{Align, Color32, CornerRadius, FontId, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};

use crate::engine::{self, is_loaded_server_state, normalize_server_state};
use crate::engine_dashboard::EngineDashboard;
use crate::engine_diag::PreflightReport;
use crate::i18n;
use crate::ui::engine_config::EngineConfigApp;
use crate::ui::engine_version::EngineVersionApp;
use crate::ui::logs::LogsApp;
use crate::ui::main_window::{EngineAction, EngineProbe, ResourceProbe, run_engine_action};
use crate::ui::prompt::{PromptCheckLine, PromptCheckState};
use crate::ui::vector_icons::VectorIcon;
use crate::ui::{Shared, widgets};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum EngineTab {
    Hardware,
    Versions,
    Config,
    Log,
}

impl EngineTab {
    pub const ALL: [EngineTab; 4] = [Self::Hardware, Self::Versions, Self::Config, Self::Log];

    pub fn title(self) -> String {
        match self {
            Self::Hardware => i18n::tr("Hardware"),
            Self::Versions => i18n::tr("Versions"),
            Self::Config => i18n::tr("Engine config"),
            Self::Log => i18n::tr("Log"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CheckDialogAction {
    OpenLog,
    CheckAgain,
    InstallMissing,
}

pub struct EnginePage {
    shared: Shared,
    pub tab: EngineTab,
    resources: ResourceProbe,
    engine_probe: EngineProbe,
    cfg_gen: u64,
    base: String,
    service: String,
    /// Header model count menu state.
    model_menu_open: bool,
    /// `/v1/models` snapshot (model id → raw status string).
    model_states: std::collections::HashMap<String, String>,
    /// Full `/v1/models` rows (facts: context, GPU count, modality), shared
    /// with the Overview model popup.
    server_models: Vec<crate::engine::ServerModelRow>,
    models_rx: Option<
        Receiver<(
            bool,
            std::collections::HashMap<String, String>,
            Vec<crate::engine::ServerModelRow>,
        )>,
    >,
    last_models_poll: Instant,
    /// Engine power action in flight.
    action: Option<EngineAction>,
    action_rx: Option<Receiver<Result<(), String>>>,
    /// Doctor report + background computation.
    checks: Option<PreflightReport>,
    checks_rx: Option<Receiver<PreflightReport>>,
    /// When the report arrives, open the checks dialog (refresh click).
    open_checks_dialog: bool,
    /// Checks dialog awaiting the user's choice.
    checks_dialog_rx: Option<Receiver<Option<CheckDialogAction>>>,
    checks_dialog_busy: bool,
    /// Dependency-repair worker result channel (user request 31.12.2026).
    /// The live progress lines live in `Shared::dep_repair` so the main
    /// window can draw the same overlay wherever the repair was started
    /// (user request 02.01.2027: uv installs in the same window as
    /// cuBLAS/FFmpeg).
    dep_repair_rx: Option<Receiver<crate::engine_deps::DepEvent>>,
    /// Tab contents (lazily created; Config/Log reset on leave so they load
    /// the latest config / kill old log followers).
    versions: Option<EngineVersionApp>,
    config: Option<EngineConfigApp>,
    logs: Option<LogsApp>,
    // Engine → Log tab desktop controls.
    log_search: String,
    /// 0 All, 1 Manager, 2 Engine, 3 Warnings, 4 Errors.
    log_filter: usize,
    log_filter_menu_open: bool,
    log_paused: bool,
    log_paused_text: Option<String>,
    log_copied: Option<Instant>,
}

impl EnginePage {
    pub fn new(shared: Shared, tab: EngineTab) -> Self {
        let cfg = shared.config();
        let service = {
            let s = cfg.service.trim().to_string();
            if s.is_empty() {
                crate::paths::DEFAULT_SERVICE.to_string()
            } else {
                s
            }
        };
        let mut page = Self {
            shared,
            tab,
            resources: ResourceProbe::default(),
            engine_probe: EngineProbe::default(),
            cfg_gen: u64::MAX,
            base: String::new(),
            service,
            model_menu_open: false,
            model_states: std::collections::HashMap::new(),
            server_models: Vec::new(),
            models_rx: None,
            last_models_poll: Instant::now() - Duration::from_secs(2),
            action: None,
            action_rx: None,
            checks: None,
            checks_rx: None,
            open_checks_dialog: false,
            checks_dialog_rx: None,
            checks_dialog_busy: false,
            dep_repair_rx: None,
            versions: None,
            config: None,
            logs: None,
            log_search: String::new(),
            log_filter: 0,
            log_filter_menu_open: false,
            log_paused: false,
            log_paused_text: None,
            log_copied: None,
        };
        page.refresh_config();
        page.start_checks();
        page
    }

    pub fn tab(&self) -> EngineTab {
        self.tab
    }

    pub fn set_tab(&mut self, tab: EngineTab) {
        if self.tab == tab {
            return;
        }
        // Leaving Config/Log frees their state: Config reloads the file from
        // disk next time; Log kills its tail/journal follower.
        if self.tab == EngineTab::Config {
            self.config = None;
        }
        if self.tab == EngineTab::Log {
            self.logs = None;
        }
        self.tab = tab;
        self.ensure_tab_state();
    }

    /// Called when leaving the Engine page: free tab-local state (Config
    /// reloads the file next time; Log kills its follower).
    pub(crate) fn leave(&mut self) {
        self.config = None;
        self.logs = None;
        self.log_paused = false;
        self.log_paused_text = None;
    }

    fn ensure_tab_state(&mut self) {
        match self.tab {
            EngineTab::Versions => {
                if self.versions.is_none() {
                    // The refresh control lives in the page top bar now;
                    // `render_versions_tab_in_page` keeps the body from
                    // repeating it.
                    self.versions = Some(EngineVersionApp::new(self.shared.clone()));
                }
            }
            EngineTab::Config => {
                if self.config.is_none() {
                    let mut app = EngineConfigApp::new(self.shared.clone());
                    app.page_mode = true;
                    self.config = Some(app);
                }
            }
            EngineTab::Log => {
                if self.logs.is_none() {
                    let mut app = LogsApp::new(self.shared.clone());
                    app.page_mode = true;
                    self.logs = Some(app);
                }
            }
            EngineTab::Hardware => {}
        }
    }

    fn refresh_config(&mut self) {
        let cfg_gen = self
            .shared
            .cfg_generation
            .load(std::sync::atomic::Ordering::SeqCst);
        if self.cfg_gen == cfg_gen && !self.base.is_empty() {
            return;
        }
        self.cfg_gen = cfg_gen;
        let cfg = self.shared.config();
        self.base = engine::resolve_monitor_url(&cfg, &self.shared.sudo);
        let s = cfg.service.trim().to_string();
        self.service = if s.is_empty() {
            crate::paths::DEFAULT_SERVICE.to_string()
        } else {
            s
        };
    }

    fn start_checks(&mut self) {
        if self.checks_rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        self.checks_rx = Some(rx);
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let report = compute_checks(&shared);
            let _ = tx.send(report);
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        self.resources.poll(ctx, &self.shared);
        self.engine_probe.poll(ctx, &self.shared);
        self.refresh_config();

        // Drain checks computation.
        if let Some(rx) = &self.checks_rx {
            match rx.try_recv() {
                Ok(report) => {
                    self.checks_rx = None;
                    self.checks = Some(report);
                    if self.open_checks_dialog {
                        self.open_checks_dialog = false;
                        self.spawn_checks_dialog();
                    }
                    ctx.request_repaint();
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(120)),
                Err(TryRecvError::Disconnected) => self.checks_rx = None,
            }
        }
        // Checks dialog result (user picked Open log / Check again).
        if let Some(rx) = &self.checks_dialog_rx {
            match rx.try_recv() {
                Ok(action) => {
                    self.checks_dialog_rx = None;
                    self.checks_dialog_busy = false;
                    match action {
                        Some(CheckDialogAction::OpenLog) => self.set_tab(EngineTab::Log),
                        Some(CheckDialogAction::CheckAgain) => {
                            self.start_checks();
                            self.open_checks_dialog = true;
                        }
                        Some(CheckDialogAction::InstallMissing) => self.spawn_dep_repair(),
                        None => {}
                    }
                    ctx.request_repaint();
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.checks_dialog_rx = None;
                    self.checks_dialog_busy = false;
                }
            }
        }
        // Dependency-repair worker finished: re-run the checks and show the
        // fresh result dialog. The progress lines were streamed straight
        // into `Shared::dep_repair` by the worker (the main window draws
        // the overlay from there).
        if let Some(rx) = &self.dep_repair_rx {
            let mut done = false;
            while let Ok(ev) = rx.try_recv() {
                if matches!(ev, crate::engine_deps::DepEvent::Done(_)) {
                    done = true;
                }
            }
            if done {
                self.dep_repair_rx = None;
                self.shared.dep_repair_end();
                // The fresh checks dialog shows the result.
                self.start_checks();
                self.open_checks_dialog = true;
            }
        }
        // Power action completion.
        if let Some(rx) = &self.action_rx {
            match rx.try_recv() {
                Ok(res) => {
                    self.action = None;
                    self.action_rx = None;
                    if let Err(e) = res {
                        if !e.trim().is_empty() {
                            crate::notify::notify(&self.service, &e);
                        }
                    }
                    self.last_models_poll = Instant::now() - Duration::from_secs(2);
                    ctx.request_repaint();
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.action = None;
                    self.action_rx = None;
                }
            }
        }
        // `/v1/models` poll (header count + menu + loaded state).
        if let Some(rx) = &self.models_rx {
            match rx.try_recv() {
                Ok((active, states, rows)) => {
                    self.models_rx = None;
                    if active {
                        self.model_states = states;
                        self.server_models = rows;
                        super::apply_server_model_states(&self.shared, &self.model_states);
                    } else {
                        self.model_states.clear();
                        self.server_models.clear();
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.models_rx = None,
            }
        }
        let active = self.engine_probe.active
            || self
                .shared
                .engine_dashboard
                .lock()
                .ok()
                .map(|v| v.is_some())
                .unwrap_or(false);
        if active
            && self.models_rx.is_none()
            && self.last_models_poll.elapsed() >= Duration::from_millis(1000)
        {
            self.last_models_poll = Instant::now();
            let (tx, rx) = channel();
            self.models_rx = Some(rx);
            let shared = self.shared.clone();
            let rt = shared.rt.clone();
            let cfg = shared.config();
            let url = format!(
                "{}/v1/models",
                engine::resolve_monitor_url(&cfg, &shared.sudo).trim_end_matches('/')
            );
            let key = engine::resolve_api_key(&cfg, &shared.sudo);
            rt.spawn(async move {
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_millis(1500))
                    .build()
                    .ok();
                let mut states = std::collections::HashMap::new();
                let mut rows = Vec::new();
                if let Some(client) = client {
                    let mut req = client.get(&url);
                    if !key.is_empty() {
                        req = req.bearer_auth(key);
                    }
                    if let Ok(resp) = req.send().await {
                        if let Ok(payload) = resp.json::<serde_json::Value>().await {
                            states = engine::parse_server_model_states(&payload);
                            rows = engine::parse_server_models(&payload);
                        }
                    }
                }
                let _ = tx.send((true, states, rows));
            });
        }
        if active {
            ctx.request_repaint_after(Duration::from_millis(900));
        }
        if self.action.is_some()
            || self.checks_rx.is_some()
            || self.checks_dialog_rx.is_some()
            || self
                .shared
                .dep_repair
                .lock()
                .map(|s| s.busy)
                .unwrap_or(false)
        {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        self.ensure_tab_state();
    }

    /// Download + install the missing engine dependencies the checks found
    /// (user request 31.12.2026): progress goes to the shared dep-repair
    /// overlay (drawn by the main window) and the stderr log; the fresh
    /// checks dialog reopens when the worker is done. A missing ENGINE is a
    /// separate dialog-driven install flow (user request 02.01.2027).
    fn spawn_dep_repair(&mut self) {
        let busy = self
            .shared
            .dep_repair
            .lock()
            .map(|s| s.busy)
            .unwrap_or(false);
        if busy {
            return;
        }
        let Some(report) = self.checks.clone() else {
            return;
        };
        let issues = crate::engine_deps::issues_from_report(&report);
        if issues.is_empty() {
            return;
        }
        if issues.contains(&crate::engine_deps::DepIssue::Engine) {
            crate::ui::install::message_box(
                &self.shared,
                crate::ui::MessageLevel::Info,
                &i18n::tr("Engine checks"),
                &i18n::tr(
                    "The engine is not installed. Install it on the Versions tab first.",
                ),
            );
            self.set_tab(EngineTab::Versions);
            return;
        }
        self.shared.dep_repair_begin();
        let (tx, rx) = channel();
        self.dep_repair_rx = Some(rx);
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let engine_dir =
                crate::engine_deps::resolve_engine_dir(&shared.with_config(|c| c.engine_dir.clone()));
            let res = crate::engine_deps::install_missing(
                &issues,
                &shared.sudo,
                &engine_dir,
                &|msg| {
                    crate::util::warn(&format!("[deps] {msg}"));
                    shared.dep_repair_line(msg);
                },
            );
            if let Err(err) = &res {
                crate::util::warn(&format!("[deps] {err}"));
            }
            let _ = tx.send(crate::engine_deps::DepEvent::Done(res));
        });
    }

    fn spawn_checks_dialog(&mut self) {
        if self.checks_dialog_rx.is_some() {
            return;
        }
        let Some(report) = self.checks.clone() else {
            return;
        };
        let (tx, rx) = channel();
        self.checks_dialog_rx = Some(rx);
        self.checks_dialog_busy = true;
        let shared = self.shared.clone();
        let lines = check_items(&report);
        // The repair action appears whenever the checks actually found a
        // problem; every platform can repair now (user request 02.01.2027:
        // Linux installs uv/venv/cuBLAS/FFmpeg too).
        let issues = crate::engine_deps::issues_from_report(&report);
        let tertiary = if !issues.is_empty() {
            Some(i18n::tr("Install missing"))
        } else {
            None
        };
        std::thread::spawn(move || {
            let ans = crate::ui::install::ask_checks(
                &shared,
                &i18n::tr("Engine checks"),
                lines,
                &i18n::tr("Open log"),
                &i18n::tr("Check again"),
                tertiary.as_deref(),
            );
            let action = match ans {
                Some(0) => Some(CheckDialogAction::OpenLog),
                Some(1) => Some(CheckDialogAction::CheckAgain),
                Some(2) => Some(CheckDialogAction::InstallMissing),
                _ => None,
            };
            let _ = tx.send(action);
        });
    }

    fn click_check_link(&mut self) {
        if self.checks_dialog_rx.is_some() || self.checks_rx.is_some() {
            return;
        }
        // Recompute then open the dialog (desktop check-link behavior).
        self.open_checks_dialog = true;
        self.start_checks();
    }

    fn request_action(&mut self, action: EngineAction) {
        if self.action.is_some() {
            return;
        }
        let target = self.reload_target();
        let (tx, rx) = channel();
        self.action = Some(action);
        self.action_rx = Some(rx);
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let res = match action {
                EngineAction::Start => {
                    let mut out = run_engine_action(&shared, EngineAction::Start);
                    let _ = &mut out.action;
                    out.result
                }
                EngineAction::Stop => {
                    let title = i18n::tr("Stop engine");
                    let body = i18n::tr("Stopping the engine interrupts active requests.");
                    if !crate::ui::install::ask_question(&shared, &title, &body, true) {
                        Ok(())
                    } else {
                        run_engine_action(&shared, EngineAction::Stop).result
                    }
                }
                EngineAction::Restart => {
                    let title = i18n::tr("Restart engine");
                    let body = i18n::tr("Restart the engine to apply the configuration changes?");
                    if !crate::ui::install::ask_question(&shared, &title, &body, true) {
                        Ok(())
                    } else {
                        crate::ui::main_window::restart_engine(&shared, &target)
                    }
                }
            };
            let _ = tx.send(res);
        });
    }

    fn reload_target(&self) -> String {
        let loaded = self
            .shared
            .loaded_models
            .lock()
            .map(|v| v.clone())
            .unwrap_or_default();
        if let Some(first) = loaded.iter().find(|s| !s.trim().is_empty()) {
            return first.trim().to_string();
        }
        if let Some((id, _)) = self
            .model_states
            .iter()
            .find(|(_, v)| is_loaded_server_state(&normalize_server_state(v)))
        {
            return id.clone();
        }
        self.current_engine_model()
    }

    fn current_engine_model(&self) -> String {
        self.shared
            .engine_dashboard
            .lock()
            .ok()
            .and_then(|v| v.as_ref().map(|d| d.engine.model.trim().to_string()))
            .unwrap_or_default()
    }

    fn active(&self) -> bool {
        self.engine_probe.active
            || self
                .shared
                .engine_dashboard
                .lock()
                .ok()
                .is_some_and(|v| v.is_some())
    }

    // ---------------------------------------------------------------------
    // Render
    // ---------------------------------------------------------------------

    pub fn render(&mut self, ui: &mut Ui) {
        self.page_prepare(ui.ctx());
        // The standalone/dialog composition keeps the page's own toolbar
        // panel. The unified main window renders the same cells inside its
        // single page menu instead (see `MainWindowApp::render_page`).
        let bar = egui::Panel::top("engine_toolbar")
            .show_separator_line(false)
            // The toolbar plate keeps the global frame: user request
            // 01.01.2027 revert («вернуть полосу тулбара») — only the tab
            // strip sits on the window backdrop, the band under the controls
            // stays as every other page.
            .frame(widgets::toolbar_frame(ui));
        bar.show(ui, |ui| self.page_toolbar(ui));
        self.page_body(ui);
        self.page_finish(ui);
    }

    /// Phase 1 of the unified page contract: refresh state BEFORE the menu is
    /// painted, so the toolbar always shows the current engine status.
    pub(crate) fn page_prepare(&mut self, ctx: &egui::Context) -> bool {
        self.poll(ctx);
        false
    }

    /// Phase 2: the menu CONTENT only. The caller owns the toolbar panel and
    /// its frame (the unified shell has one menu for every page).
    pub(crate) fn page_toolbar(&mut self, ui: &mut Ui) {
        self.render_toolbar(ui);
    }

    /// Phase 3: tabs and the active tab's body.
    pub(crate) fn page_body(&mut self, ui: &mut Ui) {
        // Tabs + content pane identical to Overview/Models/Settings
        // («вкладки тоже должны быть как и у остальных»).
        let tabs: Vec<widgets::TabSpec> = EngineTab::ALL
            .iter()
            .map(|t| widgets::TabSpec::new(t.title()))
            .collect();
        let selected = EngineTab::ALL
            .iter()
            .position(|t| *t == self.tab)
            .unwrap_or(0);
        let out = widgets::tab_bar_on_backdrop(ui, "engine_tabs", &tabs, selected);
        if let Some(i) = out.clicked {
            if let Some(t) = EngineTab::ALL.get(i) {
                self.set_tab(*t);
            }
        }
        widgets::tab_pane(ui, &out, |ui| self.render_tab_body(ui));
    }

    /// Phase 4: page-local repaint cadence after the body.
    pub(crate) fn page_finish(&mut self, ui: &Ui) {
        // Repaint while something is animating/loading.
        if self.action.is_some() || self.engine_probe.active {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Top bar: ONLY the control cells of the active tab (user request
    /// 29.12.2026: the menu is replaced by the menu that corresponds to the
    /// tab). Hardware → power / models / monitoring / checks; Versions →
    /// refresh; Config → save / check / translate / keys; Log → search /
    /// filter / pause / copy. The embedded apps expose their cells through
    /// `render_bar` / `render_*_in_page`, so the page has ONE menu and the
    /// body never repeats the controls. Each tab lays its own cells out; the
    /// embedded apps wrap their own row, so captions are never clipped by a
    /// nested wrap (the previous single outer `horizontal_wrapped` cut the
    /// config/versions captions — user: «ты ломаешь сам тулбар»).
    fn render_toolbar(&mut self, ui: &mut Ui) {
        let active = self.active();
        let action_label = self.action.map(|a| a.label());
        let mut power_action: Option<EngineAction> = None;
        let mut menu_open = self.model_menu_open;
        let mut model_pick: Option<(String, &'static str)> = None;
        // Pre-copy the full model rows so the shared popup closure does not
        // borrow self; facts and the power button come from the same data as
        // the Overview selector.
        let mut model_rows: Vec<crate::engine::ServerModelRow> = self.server_models.clone();
        model_rows.sort_by(|a, b| a.id.cmp(&b.id));

        match self.tab {
            EngineTab::Hardware => {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let power_enabled = self.action.is_none();
                    let power_label = action_label.clone().unwrap_or_else(|| {
                        if active {
                            i18n::tr("Stop engine")
                        } else {
                            i18n::tr("Start engine")
                        }
                    });
                    if widgets::tool_button(ui, VectorIcon::Power, &power_label, power_enabled)
                        .clicked()
                    {
                        power_action = Some(if active {
                            EngineAction::Stop
                        } else {
                            EngineAction::Start
                        });
                    }
                    let models_resp = widgets::tool_button(
                        ui,
                        VectorIcon::Models,
                        &i18n::tr("Models"),
                        active && self.action.is_none(),
                    );
                    if models_resp.clicked() {
                        menu_open = !menu_open;
                    }
                    egui::Popup::from_response(&models_resp)
                        .open_bool(&mut menu_open)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .layout(egui::Layout::top_down_justified(Align::Min))
                        .width(320.0)
                        .show(|ui| {
                            crate::ui::main_window::model_menu_rows(
                                ui,
                                &model_rows,
                                &mut model_pick,
                                active && self.action.is_none(),
                            );
                        });
                    self.render_hardware_bar(ui);
                    self.render_checks_link(ui);
                });
            }
            EngineTab::Versions => {
                ui.horizontal(|ui| {
                    if self.versions.is_none() {
                        self.versions = Some(EngineVersionApp::new(self.shared.clone()));
                    }
                    if let Some(v) = self.versions.as_mut() {
                        v.render_bar(ui);
                    }
                });
            }
            EngineTab::Config => {
                if self.config.is_none() {
                    let mut app = EngineConfigApp::new(self.shared.clone());
                    app.page_mode = true;
                    self.config = Some(app);
                }
                if let Some(c) = self.config.as_mut() {
                    c.render_bar(ui);
                }
            }
            EngineTab::Log => {
                self.render_log_bar(ui);
            }
        }

        self.model_menu_open = menu_open;
        if let Some(a) = power_action {
            self.request_action(a);
        }
        if let Some((id, verb)) = model_pick {
            self.post_model_action(&id, verb);
            self.model_menu_open = false;
        }
    }

    /// Preflight-checks control in the Hardware toolbar. It uses the same
    /// standard tool-button family as every other page; the caption carries
    /// the check result and the glyph changes between success and failure.
    fn render_checks_link(&mut self, ui: &mut Ui) {
        let (title, icon) = self.checks_button_state();
        if widgets::tool_button(ui, icon, &title, true).clicked() {
            self.click_check_link();
        }
    }

    /// Hardware-tab top-bar controls (web monitoring / browser), moved out of
    /// the pane so the page keeps ONE menu per tab.
    fn render_hardware_bar(&mut self, ui: &mut Ui) {
        if widgets::tool_button(
            ui,
            VectorIcon::Monitoring,
            &i18n::tr("Open web monitoring"),
            true,
        )
        .clicked()
        {
            crate::ui::host::open_monitor(&self.shared);
        }
        if widgets::tool_button(ui, VectorIcon::Globe, &i18n::tr("Open in browser"), true).clicked()
        {
            let _ = open::that(self.base.clone());
        }
    }

    /// Log-tab top-bar controls (search / filter / pause / copy), moved out of
    /// the pane so the page keeps ONE menu per tab.
    fn render_log_bar(&mut self, ui: &mut Ui) {
        let Some(logs) = self.logs.as_mut() else {
            return;
        };
        logs.poll_only(ui.ctx());
        if self.log_paused && self.log_paused_text.is_none() {
            self.log_paused_text = Some(logs.raw_text().to_string());
        }
        let raw = if self.log_paused {
            self.log_paused_text.as_deref().unwrap_or("")
        } else {
            logs.raw_text()
        };
        let view = filter_log_lines(raw, &self.log_search, self.log_filter);
        let cur_filter = self.log_filter;
        let filter_labels = [
            i18n::tr("All"),
            i18n::tr("Manager"),
            i18n::tr("Engine"),
            i18n::tr("Warnings"),
            i18n::tr("Errors"),
        ];
        let cur_label = filter_labels
            .get(cur_filter.min(4))
            .cloned()
            .unwrap_or_default();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            // Standard stacked search cell (magnifier above a narrow field),
            // same as the Models toolbar — the log search used to be a wide
            // lone input (user 29.12.2026: «поиск тоже оформлен нетипично»).
            // The icon is decorative: log filtering is live on keystrokes.
            let _field = widgets::tool_field(
                ui,
                VectorIcon::Search,
                &mut self.log_search,
                &i18n::tr("Search"),
                widgets::FIELD_W,
                false,
            );
            let fb = widgets::tool_button_sub(
                ui,
                VectorIcon::Filter,
                &i18n::tr("Filter"),
                &cur_label,
                true,
            );
            if fb.clicked() {
                self.log_filter_menu_open = !self.log_filter_menu_open;
            }
            let mut open = self.log_filter_menu_open;
            let mut picked: Option<usize> = None;
            egui::Popup::from_response(&fb)
                .open_bool(&mut open)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .layout(egui::Layout::top_down_justified(Align::Min))
                .show(|ui| {
                    for (idx, label) in filter_labels.iter().enumerate() {
                        let mark = if idx == cur_filter { "✓ " } else { "" };
                        if widgets::menu_item(ui, &format!("{mark}{label}"), true) {
                            picked = Some(idx);
                        }
                    }
                });
            self.log_filter_menu_open = open;
            if let Some(idx) = picked {
                self.log_filter = idx;
                self.log_filter_menu_open = false;
            }
            if self.log_paused {
                if widgets::tool_button(ui, VectorIcon::Play, &i18n::tr("Resume"), true).clicked() {
                    self.log_paused = false;
                    self.log_paused_text = None;
                }
            } else if widgets::tool_button(ui, VectorIcon::Stop, &i18n::tr("Pause"), true).clicked()
            {
                self.log_paused = true;
                self.log_paused_text = Some(logs.raw_text().to_string());
            }
            if widgets::tool_button(ui, VectorIcon::Copy, &i18n::tr("Copy"), true).clicked() {
                if !view.is_empty() {
                    ui.ctx().copy_text(view.clone());
                    self.log_copied = Some(Instant::now());
                }
            }
            if let Some(t) = self.log_copied {
                if t.elapsed() >= Duration::from_millis(1500) {
                    self.log_copied = None;
                } else {
                    ui.label(RichText::new(i18n::tr("Copied")).size(12.0).weak());
                }
            }
        });
    }

    fn post_model_action(&mut self, model: &str, verb: &str) {
        super::post_model_action(&self.shared, model, verb);
        self.last_models_poll = Instant::now() - Duration::from_secs(2);
    }

    fn checks_button_state(&self) -> (String, VectorIcon) {
        if self.checks_rx.is_some() {
            return (i18n::tr("Checks"), VectorIcon::Refresh);
        }
        let Some(rep) = &self.checks else {
            return (i18n::tr("Checks"), VectorIcon::Check);
        };
        if let Some(doc) = &rep.doctor {
            let bad = doc
                .checks
                .iter()
                .any(|c| !c.status.eq_ignore_ascii_case("ok"));
            if bad || rep.has_problems() {
                return (i18n::tr("Check failed"), VectorIcon::Warning);
            }
        }
        if rep.available {
            (i18n::tr("All checks passed"), VectorIcon::Check)
        } else {
            (i18n::tr("Checks"), VectorIcon::Check)
        }
    }

    /// Live modal over the engine page while the dependency worker runs
    /// (user request 31.12.2026: «открой модальное окно в котором будут
    /// видны действия и прогресс»): dimmed backdrop plus a centred card with
    /// the action lines streaming in.
    fn render_tab_body(&mut self, ui: &mut Ui) {
        let avail = ui.available_rect_before_wrap();
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(avail)
                .layout(egui::Layout::top_down(Align::Min)),
        );
        match self.tab {
            EngineTab::Hardware => self.render_hardware_tab(&mut child),
            EngineTab::Versions => self.render_versions_tab(&mut child),
            EngineTab::Config => {
                if let Some(app) = self.config.as_mut() {
                    app.render_page_body(&mut child);
                }
            }
            EngineTab::Log => self.render_log_tab(&mut child),
        }
    }

    fn render_hardware_tab(&mut self, ui: &mut Ui) {
        ui.add_space(14.0);
        let dash = self
            .shared
            .engine_dashboard
            .lock()
            .ok()
            .and_then(|v| v.clone());
        let res_val = self.resources.value().clone();

        egui::ScrollArea::vertical()
            .id_salt("engine_hardware_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Graphics cards.
                let gpus: Vec<DashGpuView> = build_gpu_views(dash.as_ref(), &res_val);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(i18n::tr("Graphics cards"))
                            .size(15.0)
                            .strong(),
                    );
                    if !gpus.is_empty() {
                        let in_use = gpus.iter().filter(|g| g.engine_mib > 0.0).count();
                        let active_txt = in_use.to_string();
                        let total_txt = gpus.len().to_string();
                        // Grouped next to the section title (a right-aligned
                        // summary at the far page corner scattered the
                        // Hardware data across opposite corners, user report
                        // 30.12.2026).
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(i18n::tr_f(
                                "{active} of {total} in use",
                                &[
                                    ("active", active_txt.as_str()),
                                    ("total", total_txt.as_str()),
                                ],
                            ))
                            .size(12.0)
                            .weak(),
                        );
                    }
                });
                ui.add_space(10.0);
                if gpus.is_empty() {
                    // While the dashboard probe has not returned yet the
                    // section shows a synchronous placeholder instead of a
                    // blank area (user report 29.12.2026: toolbar first,
                    // content fills later).
                    let text = if dash.is_none() {
                        i18n::tr("Loading data…")
                    } else {
                        i18n::tr("No graphics cards reported.")
                    };
                    ui.label(RichText::new(text).weak().size(13.0));
                } else {
                    // Compact cards again (user request 31.12.2026: «не надо
                    // растягивать на всю карточку, сделай размер аккуратный и
                    // размести по центру по горизонтали»). One GPU keeps the
                    // previous neat 560 px card, centred in the content width;
                    // several GPUs use the same cap and form a centred grid of
                    // at most two columns.
                    let avail = ui.available_width().max(260.0);
                    let two_cols = avail >= GPU_CARD_MAX_W * 2.0 + 20.0;
                    let card_w = if two_cols {
                        ((avail - 20.0) * 0.5).max(260.0).min(GPU_CARD_MAX_W)
                    } else {
                        avail.min(GPU_CARD_MAX_W)
                    };
                    for row in gpus.chunks(if two_cols { 2 } else { 1 }) {
                        let row_w = row.len() as f32 * card_w + (row.len() - 1) as f32 * 20.0;
                        let offset = ((avail - row_w) * 0.5).max(0.0);
                        ui.horizontal(|ui| {
                            ui.add_space(offset);
                            ui.spacing_mut().item_spacing = vec2(20.0, 0.0);
                            for g in row {
                                ui.allocate_ui_with_layout(
                                    vec2(card_w, 0.0),
                                    egui::Layout::top_down(Align::Min),
                                    |ui| {
                                        ui.set_width(card_w);
                                        render_gpu_card(ui, g);
                                    },
                                );
                            }
                        });
                        // Rows are laid out vertically; a small gap keeps two
                        // GPU rows apart when there are three or more cards.
                        if row.len() == (if two_cols { 2 } else { 1 }) && gpus.len() > 2 {
                            ui.add_space(16.0);
                        }
                    }
                }
                ui.add_space(22.0);
                // System section: keep it directly below the centred GPU card
                // in the same 560 px column (user request 31.12.2026: «надписи
                // перенеси под саму плашку, зачем раскидал данные?!?!»). The
                // label/value pair spans this column, never the whole page.
                let sys_avail = ui.available_width().max(1.0);
                let sys_w = sys_avail.min(GPU_CARD_MAX_W);
                let sys_offset = ((sys_avail - sys_w) * 0.5).max(0.0);
                let sys_h = 160.0;
                ui.horizontal(|ui| {
                    ui.add_space(sys_offset);
                    ui.allocate_ui_with_layout(
                        vec2(sys_w, sys_h),
                        egui::Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(sys_w);
                            ui.label(RichText::new(i18n::tr("System")).size(15.0).strong());
                            ui.add_space(8.0);
                            let cpu_usage = dash.as_ref().and_then(|d| d.hardware.cpu);
                            let cores = dash.as_ref().map(|d| d.hardware_static.cores).unwrap_or(0);
                            if let Some(d) = &dash {
                                let cuda = if d.hardware_static.cuda.trim().is_empty() {
                                    i18n::tr("unavailable")
                                } else {
                                    d.hardware_static.cuda.clone()
                                };
                                let driver = if d.hardware_static.driver.trim().is_empty() {
                                    "—".to_string()
                                } else {
                                    d.hardware_static.driver.clone()
                                };
                                system_line(
                                    ui,
                                    &i18n::tr("Graphics driver"),
                                    &format!("CUDA {} · {}", cuda, driver),
                                    sys_w,
                                );
                                let cpu = if d.hardware_static.cpu_name.trim().is_empty() {
                                    i18n::tr("CPU")
                                } else {
                                    d.hardware_static.cpu_name.clone()
                                };
                                let cpu_val = match cpu_usage {
                                    Some(v) => {
                                        format!("{:.0}% · {} {}", v, cores, i18n::tr("cores"))
                                    }
                                    None => format!("{} {}", cores, i18n::tr("cores")),
                                };
                                system_line(ui, &cpu, &cpu_val, sys_w);
                            } else {
                                system_line(ui, &i18n::tr("Graphics driver"), "—", sys_w);
                            }
                            let (ram_used, ram_total) = match (&dash, &res_val) {
                                (Some(d), _) if d.hardware.ram_total.unwrap_or(0.0) > 0.0 => (
                                    d.hardware.ram_used.unwrap_or(0.0) / 1024.0 / 1024.0 / 1024.0,
                                    d.hardware.ram_total.unwrap_or(0.0) / 1024.0 / 1024.0 / 1024.0,
                                ),
                                (_, r) if r.ram_total_bytes > 0 => (
                                    r.ram_used_bytes as f64 / 1024.0 / 1024.0 / 1024.0,
                                    r.ram_total_bytes as f64 / 1024.0 / 1024.0 / 1024.0,
                                ),
                                _ => (0.0, 0.0),
                            };
                            let ram_txt = if ram_total > 0.0 {
                                format!("{:.1} / {:.0} GB", ram_used, ram_total)
                            } else {
                                "—".to_string()
                            };
                            system_line(ui, &i18n::tr("System memory"), &ram_txt, sys_w);
                            system_line(ui, &i18n::tr("Uptime"), &system_uptime(), sys_w);
                            system_line(
                                ui,
                                &i18n::tr("Engine endpoint"),
                                &self.base.trim_end_matches('/').to_string(),
                                sys_w,
                            );
                        },
                    );
                });
            });
        ui.ctx().request_repaint_after(Duration::from_millis(900));
    }

    fn render_versions_tab(&mut self, ui: &mut Ui) {
        if self.versions.is_none() {
            self.versions = Some(EngineVersionApp::new(self.shared.clone()));
        }
        if let Some(app) = self.versions.as_mut() {
            app.render_versions_tab_in_page(ui);
        }
    }

    fn render_log_tab(&mut self, ui: &mut Ui) {
        if self.logs.is_none() {
            let mut app = LogsApp::new(self.shared.clone());
            app.page_mode = true;
            self.logs = Some(app);
        }
        let Some(logs) = self.logs.as_mut() else {
            return;
        };
        logs.poll_only(ui.ctx());
        // Snapshot captured on Pause (desktop freezes the view; the tail keeps
        // running in the background).
        if self.log_paused && self.log_paused_text.is_none() {
            self.log_paused_text = Some(logs.raw_text().to_string());
        }
        let raw = if self.log_paused {
            self.log_paused_text.as_deref().unwrap_or("")
        } else {
            logs.raw_text()
        };
        let view = filter_log_lines(raw, &self.log_search, self.log_filter);
        let weak = ui.visuals().weak_text_color();
        let strong = ui.visuals().strong_text_color();
        let err = ui.visuals().error_fg_color;

        // Log card (same text-edit tone as the standalone Logs page).
        let frame = egui::Frame::new()
            .fill(ui.visuals().text_edit_bg_color())
            .corner_radius(egui::CornerRadius::same(widgets::CORNER_R as u8))
            .inner_margin(egui::Margin::same(8));
        frame.show(ui, |ui| {
            egui::ScrollArea::both()
                .id_salt("engine_log_scroll")
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if view.is_empty() {
                        ui.label(
                            RichText::new(i18n::tr("No log output yet."))
                                .monospace()
                                .weak(),
                        );
                    } else {
                        // Colour error/warning lines like desktop; one layout job
                        // over the (already capped) filtered lines.
                        let mut job = egui::text::LayoutJob::default();
                        for line in view.lines() {
                            let low = line.to_lowercase();
                            let col = if ["error", "failed", "traceback"]
                                .iter()
                                .any(|k| low.contains(k))
                            {
                                err
                            } else if low.contains("warn") {
                                ui.visuals().selection.bg_fill
                            } else {
                                strong
                            };
                            job.append(
                                line,
                                0.0,
                                egui::TextFormat {
                                    font_id: egui::TextStyle::Monospace.resolve(ui.style()),
                                    color: col,
                                    ..Default::default()
                                },
                            );
                            job.append(
                                "
",
                                0.0,
                                egui::TextFormat {
                                    font_id: egui::TextStyle::Monospace.resolve(ui.style()),
                                    color: weak,
                                    ..Default::default()
                                },
                            );
                        }
                        let _ = weak;
                        ui.add(egui::Label::new(job).selectable(false));
                    }
                });
        });
        ui.ctx().request_repaint_after(Duration::from_millis(150));
    }
}

/// Filter the tail-400 desktop log view by search text and source/severity
/// mode (0 All, 1 Manager, 2 Engine, 3 Warnings, 4 Errors).
fn filter_log_lines(raw: &str, query: &str, filter: usize) -> String {
    let q = query.trim().to_lowercase();
    let lines: Vec<&str> = raw.lines().collect();
    let start = lines.len().saturating_sub(400);
    let mut out: Vec<&str> = Vec::new();
    for line in &lines[start..] {
        let low = line.to_lowercase();
        let is_error = ["error", "failed", "traceback"]
            .iter()
            .any(|k| low.contains(k));
        let is_warn = low.contains("warn");
        let keep = match filter {
            1 => line.to_lowercase().contains("manager"),
            2 => !line.to_lowercase().contains("manager"),
            3 => is_warn || is_error,
            4 => is_error,
            _ => true,
        };
        if keep && (q.is_empty() || low.contains(&q)) {
            out.push(line);
        }
    }
    out.join("\n")
}

// ---------------------------------------------------------------------------
// Hardware helpers
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct DashGpuView {
    index: i64,
    name: String,
    util: Option<f64>,
    mem_used: Option<f64>,
    mem_total: Option<f64>,
    temp: Option<f64>,
    power: Option<f64>,
    engine_mib: f64,
    engine_unknown: bool,
}

fn build_gpu_views(
    dash: Option<&EngineDashboard>,
    res: &crate::ui::main_window::LiveResources,
) -> Vec<DashGpuView> {
    let mut out = Vec::new();
    if let Some(d) = dash {
        for g in &d.hardware.gpus {
            let name = d
                .hardware_static
                .gpus
                .iter()
                .find(|n| n.index == g.index)
                .map(|n| n.name.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("GPU {}", g.index));
            let engine_bytes = g.vram_experts.unwrap_or(0.0)
                + g.vram_kv.unwrap_or(0.0)
                + g.vram_other.unwrap_or(0.0);
            out.push(DashGpuView {
                index: g.index,
                name,
                util: g.util,
                mem_used: g.mem_used.map(|v| v / 1024.0 / 1024.0 / 1024.0),
                mem_total: g.mem_total.map(|v| v / 1024.0 / 1024.0 / 1024.0),
                temp: g.temp,
                power: g.power,
                engine_mib: engine_bytes / 1024.0 / 1024.0 / 1024.0,
                engine_unknown: g.vram_experts.is_none()
                    && g.vram_kv.is_none()
                    && g.vram_other.is_none(),
            });
        }
    }
    if out.is_empty() && (!res.gpu_name.trim().is_empty() || res.vram_total_mib.is_some()) {
        out.push(DashGpuView {
            index: 0,
            name: if res.gpu_name.trim().is_empty() {
                "GPU 0".into()
            } else {
                res.gpu_name.clone()
            },
            util: res.gpu_load,
            mem_used: res.vram_used_mib.map(|v| v / 1024.0),
            mem_total: res.vram_total_mib.map(|v| v / 1024.0),
            temp: res.gpu_temp,
            power: res.gpu_power,
            engine_mib: 0.0,
            engine_unknown: false,
        });
    }
    out
}

fn fit_gpu_name(ui: &Ui, text: &str, max_w: f32) -> String {
    let font = FontId::proportional(14.0);
    let width = |t: &str| -> f32 {
        ui.ctx().fonts_mut(|f| {
            f.layout_no_wrap(t.to_string(), font.clone(), Color32::WHITE)
                .size()
                .x
        })
    };
    if width(text) <= max_w {
        return text.to_string();
    }
    let ell_w = width("…");
    let mut out = String::new();
    for ch in text.chars() {
        if width(&format!("{out}{ch}")) + ell_w > max_w {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

/// Neat maximum width of a GPU card. The card is centred horizontally in
/// the available content area (user request 31.12.2026).
const GPU_CARD_MAX_W: f32 = 560.0;

fn render_gpu_card(ui: &mut Ui, g: &DashGpuView) {
    let accent = ui.visuals().selection.bg_fill;
    let weak = ui.visuals().weak_text_color();
    let strong = ui.visuals().strong_text_color();
    let green = crate::ui::main_window::success_color(ui);
    let card = egui::Frame::new()
        .fill(widgets::pane_fill(ui))
        .corner_radius(CornerRadius::same(widgets::CORNER_R as u8))
        .inner_margin(egui::Margin::same(12));
    card.show(ui, |ui| {
        // The compact card sets its own vertical gaps; egui's default
        // item_spacing.y would add 8 px between every row.
        ui.spacing_mut().item_spacing.y = 0.0;
        let width = ui.available_width().max(60.0);
        ui.set_width(width);
        // Header: GPU name left, status dot + GPU index right (reference
        // full-width card layout).
        let (hrect, _) = ui.allocate_exact_size(vec2(width, 20.0), Sense::hover());
        let badge = format!("GPU {}", g.index);
        let bg = ui
            .ctx()
            .fonts_mut(|f| f.layout_no_wrap(badge, FontId::proportional(12.0), Color32::WHITE));
        let in_use = g.engine_mib > 0.0;
        let badge_color = if in_use { green } else { weak };
        let badge_left = hrect.right() - bg.size().x;
        paint_status_hex(
            ui.painter(),
            pos2(badge_left - 11.0, hrect.center().y),
            4.5,
            badge_color,
        );
        ui.painter().galley(
            pos2(badge_left, hrect.center().y - bg.size().y * 0.5),
            bg.clone(),
            badge_color,
        );
        let name = g.name.strip_prefix("NVIDIA ").unwrap_or(g.name.as_str());
        let name = name.strip_prefix("GeForce ").unwrap_or(name);
        let max_name_w = (hrect.width() - bg.size().x - 11.0 - 10.0).max(20.0);
        let name_txt = fit_gpu_name(ui, name, max_name_w);
        let ng = ui
            .ctx()
            .fonts_mut(|f| f.layout_no_wrap(name_txt, FontId::proportional(14.0), Color32::WHITE));
        ui.painter().galley(
            pos2(hrect.left(), hrect.center().y - ng.size().y * 0.5),
            ng,
            strong,
        );
        ui.add_space(8.0);

        // VRAM row: label left, usage right, thin meter underneath.
        let mem_txt = match (g.mem_used, g.mem_total) {
            (Some(u), Some(t)) if t > 0.0 => format!("{:.1} / {:.0} GB", u, t),
            (_, Some(t)) if t > 0.0 => format!("— / {:.0} GB", t),
            _ => "—".into(),
        };
        let frac = match (g.mem_used, g.mem_total) {
            (Some(u), Some(t)) if t > 0.0 => (u / t).clamp(0.0, 1.0) as f32,
            _ => 0.0,
        };
        let (vrect, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
        let vlabel = i18n::tr("VRAM");
        let vg = ui
            .ctx()
            .fonts_mut(|f| f.layout_no_wrap(vlabel, FontId::proportional(11.0), Color32::WHITE));
        ui.painter().galley(
            pos2(vrect.left(), vrect.center().y - vg.size().y * 0.5),
            vg,
            weak,
        );
        let mv = ui
            .ctx()
            .fonts_mut(|f| f.layout_no_wrap(mem_txt, FontId::monospace(12.0), Color32::WHITE));
        ui.painter().galley(
            pos2(
                vrect.right() - mv.size().x,
                vrect.center().y - mv.size().y * 0.5,
            ),
            mv,
            weak,
        );
        ui.add_space(5.0);
        let (rr, _) = ui.allocate_exact_size(vec2(width, 4.0), Sense::hover());
        ui.painter()
            .rect_filled(rr, CornerRadius::same(2), widgets::header_fill(ui));
        let fw = rr.width() * frac;
        if fw > 0.5 {
            ui.painter().rect_filled(
                Rect::from_min_size(rr.min, vec2(fw, rr.height())),
                CornerRadius::same(2),
                accent,
            );
        }
        ui.add_space(8.0);

        // Metrics: three equal columns, small label over the large value.
        let util = g
            .util
            .map(|v| format!("{:.0}%", v))
            .unwrap_or_else(|| "—".into());
        let power = g
            .power
            .map(|v| format!("{:.0} W", v))
            .unwrap_or_else(|| "—".into());
        let temp = g
            .temp
            .map(|v| format!("{:.0} °C", v))
            .unwrap_or_else(|| "—".into());
        let gap = 12.0_f32;
        let total_w = ui.available_width().max(90.0);
        let cell_w = ((total_w - gap * 2.0) / 3.0).max(40.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            stat_col(ui, cell_w, i18n::tr("GPU load").as_str(), &util, strong);
            stat_col(ui, cell_w, i18n::tr("Power").as_str(), &power, strong);
            stat_col(ui, cell_w, i18n::tr("Temperature").as_str(), &temp, strong);
        });
        ui.add_space(6.0);
        let held = if g.engine_mib > 0.0 {
            let gib_txt = format!("{:.1}", g.engine_mib);
            i18n::tr_f("{gib} GB held by the engine", &[("gib", gib_txt.as_str())])
        } else if g.engine_unknown {
            i18n::tr("Engine memory unknown")
        } else {
            i18n::tr("No engine memory allocated")
        };
        ui.label(RichText::new(held).size(11.0).weak());
    });
}

fn stat_col(ui: &mut Ui, width: f32, label: &str, value: &str, color: Color32) {
    // Explicit height: desired_size.y = 0 made the top-down child claim the
    // remaining scroll height and bloated the card to ~260 px.
    ui.allocate_ui_with_layout(
        vec2(width, 38.0),
        egui::Layout::top_down(Align::Min),
        |ui| {
            ui.set_width(width);
            ui.label(RichText::new(label).size(11.0).weak());
            ui.add_space(1.0);
            ui.label(RichText::new(value).size(17.0).color(color).strong());
        },
    );
}

fn system_line(ui: &mut Ui, label: &str, value: &str, width: f32) {
    let weak = ui.visuals().weak_text_color();
    let font = FontId::proportional(13.0);
    let left_g = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE));
    let right_g = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(value.to_string(), font, Color32::WHITE));
    let row_h = left_g.size().y.max(right_g.size().y);
    let (rect, _) = ui.allocate_exact_size(vec2(width, row_h), Sense::hover());
    ui.painter().galley(
        pos2(rect.left(), rect.center().y - left_g.size().y * 0.5),
        left_g,
        weak,
    );
    ui.painter().galley(
        pos2(
            rect.right() - right_g.size().x,
            rect.center().y - right_g.size().y * 0.5,
        ),
        right_g,
        weak,
    );
    ui.add_space(4.0);
}

fn system_uptime() -> String {
    let Ok(text) = std::fs::read_to_string("/proc/uptime") else {
        return "—".to_string();
    };
    let secs = text
        .split_whitespace()
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(-1.0);
    if secs < 0.0 {
        return "—".to_string();
    }
    let h = (secs / 3600.0).floor() as u64;
    format!("{}h {}m", h, ((secs as u64) % 3600) / 60)
}

// ---------------------------------------------------------------------------
// Checks / power drawing
// ---------------------------------------------------------------------------

/// Full preflight: the engine's own `config check`/`doctor`/`--gpu-plan`
/// plus the manager-side readiness checks (uv, engine installed — user
/// request 02.01.2027). Used by the checks dialog and the pre-start gate.
pub(crate) fn compute_checks(shared: &Shared) -> PreflightReport {
    let cfg = shared.config();
    let path = crate::engine::resolve_basalt_config_path(&cfg, &shared.sudo);
    let text = match &path {
        Some(p) => {
            let (raw, err) = shared.sudo.read_text_file(p);
            if !err.is_empty() && raw.trim().is_empty() {
                String::new()
            } else {
                raw
            }
        }
        None => String::new(),
    };
    let (exe, wd) = crate::engine_diag::resolve_engine_binary(&cfg, &shared.sudo);
    let models_dir = {
        let d = cfg.models_dir.trim();
        let p = if d.is_empty() {
            crate::paths::default_models_dir()
        } else {
            crate::util::expanduser(d)
        };
        p.is_dir().then_some(p)
    };
    let rt = shared.rt.clone();
    // `run_preflight` fills the manager-side readiness (uv, engine
    // installed) itself (user request 02.01.2027).
    rt.block_on(crate::engine_diag::run_preflight(
        exe.as_deref(),
        wd.as_deref(),
        &text,
        models_dir.as_deref(),
    ))
}

pub(crate) fn check_items(rep: &PreflightReport) -> Vec<PromptCheckLine> {
    let mut lines: Vec<PromptCheckLine> = Vec::new();
    // Manager-side readiness rows first (user request 02.01.2027: the start
    // checks cover uv and the engine itself).
    match &rep.manager.uv {
        Some((path, version)) => lines.push(PromptCheckLine {
            state: PromptCheckState::Ok,
            text: format!("{version} ({})", path.display()),
        }),
        None => lines.push(PromptCheckLine {
            state: PromptCheckState::Fail,
            text: i18n::tr("uv not found"),
        }),
    }
    if !rep.manager.engine_installed {
        lines.push(PromptCheckLine {
            state: PromptCheckState::Fail,
            text: i18n::tr("Engine is not installed"),
        });
    }
    if let Some(doc) = &rep.doctor {
        for c in &doc.checks {
            let state = if c.status.eq_ignore_ascii_case("ok") {
                PromptCheckState::Ok
            } else if c.status.eq_ignore_ascii_case("warn") {
                PromptCheckState::Warn
            } else {
                PromptCheckState::Fail
            };
            let msg = if c.message.trim().is_empty() {
                c.id.clone()
            } else {
                c.message.clone()
            };
            lines.push(PromptCheckLine { state, text: msg });
        }
    }
    if let Some(cc) = &rep.config {
        if !cc.ok || !cc.errors.is_empty() {
            for e in &cc.errors {
                lines.push(PromptCheckLine {
                    state: PromptCheckState::Fail,
                    text: e.message.clone(),
                });
            }
        }
    }
    if lines.is_empty() {
        for line in rep.summary_lines() {
            let state = if line.starts_with('✓') {
                PromptCheckState::Ok
            } else if line.starts_with('✗') {
                PromptCheckState::Fail
            } else {
                PromptCheckState::Warn
            };
            lines.push(PromptCheckLine {
                state,
                text: line.trim_start_matches(|c| "✓✗· ".contains(c)).to_string(),
            });
        }
    }
    if lines.is_empty() {
        lines.push(PromptCheckLine {
            state: PromptCheckState::Warn,
            text: i18n::tr("No check results yet"),
        });
    }
    lines
}

/// The dependency-repair modal overlay (user request 31.12.2026: dimmed
/// backdrop plus a centred card with the action lines streaming in; user
/// request 02.01.2027: the main window draws it from `Shared::dep_repair`,
/// so the uv install shows in the same window as cuBLAS/FFmpeg wherever the
/// repair was started from).
pub(crate) fn dep_repair_overlay(ui: &mut Ui, busy: bool, lines: &[String]) {
    let area = ui.max_rect();
    ui.painter()
        .rect_filled(area, 0, Color32::from_black_alpha(140));
    let w = (area.width() * 0.62).clamp(380.0, 640.0);
    let h = (area.height() * 0.55).clamp(220.0, 420.0);
    let rect = Rect::from_center_size(area.center(), vec2(w, h));
    ui.painter().rect(
        rect,
        CornerRadius::same(widgets::CORNER_R as u8),
        widgets::tab_pane_fill(ui),
        Stroke::NONE,
        egui::epaint::StrokeKind::Inside,
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink(12.0))
            .layout(egui::Layout::top_down(Align::Min)),
    );
    child.heading(RichText::new(i18n::tr("Engine dependencies")).strong());
    child.horizontal(|ui| {
        if busy {
            ui.spinner();
        }
        ui.label(RichText::new(i18n::tr("Installing missing engine dependencies…")).weak());
    });
    egui::ScrollArea::vertical()
        .id_salt("dep_repair_log")
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            for line in lines {
                ui.label(RichText::new(line).monospace().weak());
            }
        });
}

fn paint_status_hex(p: &egui::Painter, center: egui::Pos2, r: f32, color: Color32) {
    let mut pts = Vec::with_capacity(6);
    for i in 0..6 {
        let a = i as f32 * std::f32::consts::FRAC_PI_3 - std::f32::consts::FRAC_PI_2;
        pts.push(pos2(center.x + a.cos() * r, center.y + a.sin() * r));
    }
    p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_tabs_follow_the_desktop_order() {
        assert_eq!(EngineTab::ALL.len(), 4);
        assert_eq!(
            EngineTab::ALL,
            [
                EngineTab::Hardware,
                EngineTab::Versions,
                EngineTab::Config,
                EngineTab::Log
            ]
        );
    }

    #[test]
    fn uptime_formats_hours_and_minutes() {
        assert!(system_uptime() == "—" || system_uptime().contains('h'));
    }

    /// User request 01.01.2027 (revert «вернуть полосу тулбара» after
    /// «полосы тулбара/табов = фон окна»): on the «Движок» page the toolbar
    /// band keeps its global `pane_fill` plate, while the tab strip sits on
    /// the window backdrop (no `tab_strip_fill` rect); the pane card stays.
    #[test]
    fn toolbar_band_stays_and_tab_strip_sits_on_backdrop() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let ctx = egui::Context::default();
        let size = egui::vec2(1280.0, 800.0);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut colors = (
            Color32::TRANSPARENT,
            Color32::TRANSPARENT,
            Color32::TRANSPARENT,
        );
        let mut page = EnginePage::new(shared.clone(), EngineTab::Hardware);
        let mut out = ctx.run_ui(input.clone(), |ui| {
            colors = (
                widgets::pane_fill(ui),
                widgets::tab_strip_fill(ui),
                widgets::tab_pane_fill(ui),
            );
            page.render(ui);
        });
        out.textures_delta.clear();
        let (pane, strip, tab_pane) = colors;
        let rects: Vec<(Rect, Color32)> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => Some((r.rect, r.fill)),
                _ => None,
            })
            .collect();
        assert!(
            !rects.iter().any(|(_, f)| *f == strip),
            "tab strip band must sit on the window backdrop: {} rects",
            rects.iter().filter(|(_, f)| *f == strip).count()
        );
        assert!(
            rects.iter().any(|(r, f)| *f == pane
                && r.width() > 300.0
                && r.height() <= 70.0
                && r.top() < 80.0),
            "toolbar band must keep its plate: {:?}",
            rects
                .iter()
                .filter(|(r, f)| *f == pane && r.width() > 300.0 && r.height() <= 70.0)
                .map(|(r, _)| r)
                .collect::<Vec<_>>()
        );
        // Chips and pane card stay: the selected chip and the pane use the
        // tab-pane tone.
        assert!(
            rects
                .iter()
                .any(|(r, f)| *f == tab_pane && r.height() > 100.0),
            "tab pane card must stay"
        );
    }

    #[test]
    fn hardware_memory_uses_gib_from_bytes() {
        let dash = EngineDashboard {
            hardware: crate::engine_dashboard::DashHardware {
                gpus: vec![crate::engine_dashboard::DashGpu {
                    index: 0,
                    mem_used: Some(15_973_810_176.0),
                    mem_total: Some(17_094_934_528.0),
                    vram_experts: Some(5_488_246_784.0),
                    vram_kv: Some(184_549_376.0),
                    vram_other: Some(1_030_101_406.0),
                    ..Default::default()
                }],
                ..Default::default()
            },
            hardware_static: crate::engine_dashboard::DashHardwareStatic {
                gpus: vec![crate::engine_dashboard::DashNamedGpu {
                    index: 0,
                    name: "NVIDIA GeForce RTX 5070 Ti".into(),
                    bus: "0000:01:00.0".into(),
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let res = crate::ui::main_window::LiveResources::default();
        let views = build_gpu_views(Some(&dash), &res);
        assert_eq!(views.len(), 1);
        let g = &views[0];
        // Bytes → GiB (not MiB): ~14.9 / 15.9 GiB.
        assert!(
            (g.mem_used.unwrap() - 14.88).abs() < 0.05,
            "{:?}",
            g.mem_used
        );
        assert!(
            (g.mem_total.unwrap() - 15.92).abs() < 0.05,
            "{:?}",
            g.mem_total
        );
        assert!(
            (g.engine_mib - 6.24).abs() < 0.05,
            "engine GiB {:?}",
            g.engine_mib
        );
    }

    #[test]
    fn log_filter_cases_search_and_severity() {
        let raw = "ok one\nManager info\nwarn something\nerror broke\nplain engine log";
        assert_eq!(filter_log_lines(raw, "", 0).lines().count(), 5);
        assert_eq!(filter_log_lines(raw, "warn", 0), "warn something");
        assert!(!filter_log_lines(raw, "", 4).contains("ok one"));
        assert!(filter_log_lines(raw, "", 4).contains("error broke"));
        assert!(filter_log_lines(raw, "", 3).contains("warn something"));
        assert!(filter_log_lines(raw, "", 3).contains("error broke"));
        assert_eq!(filter_log_lines(raw, "", 1), "Manager info");
        assert!(!filter_log_lines(raw, "", 2).contains("Manager info"));
    }

    /// The dependency-repair modal shows the live action lines over a
    /// dimmed page while the worker runs (user request 31.12.2026); the
    /// overlay is drawn by the main window from `Shared::dep_repair`
    /// (user request 02.01.2027: the uv install shows in the same window).
    #[test]
    fn dep_repair_modal_shows_live_lines() {
        let _lang = crate::ui::lang_test_guard();
        let lines = vec!["cuBLAS: downloading libcublas".to_string()];
        let ctx = egui::Context::default();
        let size = egui::vec2(900.0, 600.0);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| dep_repair_overlay(ui, true, &lines));
        out.textures_delta.clear();
        let dim = Color32::from_black_alpha(140);
        assert!(
            out.shapes
                .iter()
                .any(|sh| matches!(&sh.shape, egui::epaint::Shape::Rect(r) if r.fill == dim)),
            "dimmed backdrop missing"
        );
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == &i18n::tr("Engine dependencies")),
            "modal title missing: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("cuBLAS: downloading")),
            "progress line missing: {texts:?}"
        );
    }

    #[test]
    fn check_items_use_one_structured_line_per_result() {
        // Without manager-side readiness the rows are the two fails
        // (uv not found, engine not installed) — user request 02.01.2027.
        let rep = PreflightReport::default();
        let lines = check_items(&rep);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].state, PromptCheckState::Fail);
        assert_eq!(lines[1].state, PromptCheckState::Fail);
        let green = crate::engine_diag::ManagerChecks {
            uv: Some((std::path::PathBuf::from("/usr/bin/uv"), "uv 0.14.0".into())),
            engine_installed: true,
        };
        let doc = PreflightReport {
            manager: green,
            doctor: Some(crate::engine_diag::DoctorReport {
                schema: 1,
                ok: false,
                checks: vec![
                    crate::engine_diag::DoctorCheck {
                        id: "gpu".into(),
                        status: "fail".into(),
                        message: "No GPU".into(),
                    },
                    crate::engine_diag::DoctorCheck {
                        id: "ram".into(),
                        status: "warn".into(),
                        message: "Low RAM".into(),
                    },
                ],
            }),
            ..Default::default()
        };
        let lines = check_items(&doc);
        // uv row first, then the doctor rows.
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].state, PromptCheckState::Ok);
        assert_eq!(lines[1].state, PromptCheckState::Fail);
        assert_eq!(lines[1].text, "No GPU");
        assert_eq!(lines[2].state, PromptCheckState::Warn);
        assert_eq!(lines[2].text, "Low RAM");
    }

    /// Headless Hardware tab renders desktop cards with correct GiB units,
    /// GPU metrics and translated system rows.
    #[test]
    fn hardware_tab_renders_gpu_card_and_system_rows() {
        // Asserts translated labels: serialized with the lang-mutating tests
        // (a parallel `set_language` otherwise leaks into this render).
        let _lang = crate::ui::lang_test_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("bm-engine-hw-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let mut cfg = crate::config::Config::default();
        cfg.basalt_config = dir.join("no.json").to_string_lossy().into_owned();
        cfg.launch_mode = crate::config::LAUNCH_MODE_COMMAND.to_string();
        cfg.launch_command = String::new();
        cfg.service = "bm-no-such-service".into();
        cfg.monitor_url = "http://127.0.0.1:9".into();
        cfg.models_dir = dir.to_string_lossy().into_owned();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        *shared.engine_dashboard.lock().unwrap() = Some(EngineDashboard {
            engine: crate::engine_dashboard::DashEngine {
                model: "M".into(),
                version: "0.11.0".into(),
                ..Default::default()
            },
            live: crate::engine_dashboard::DashLive {
                state: "ready".into(),
                ..Default::default()
            },
            hardware: crate::engine_dashboard::DashHardware {
                gpus: vec![crate::engine_dashboard::DashGpu {
                    index: 0,
                    util: Some(18.0),
                    mem_used: Some(15_973_810_176.0),
                    mem_total: Some(17_094_934_528.0),
                    temp: Some(54.0),
                    power: Some(53.0),
                    vram_experts: Some(5_488_246_784.0),
                    vram_kv: Some(184_549_376.0),
                    vram_other: Some(1_030_101_406.0),
                    ..Default::default()
                }],
                cpu: Some(9.0),
                ram_used: Some(21_463_552_000.0),
                ram_total: Some(66_751_840_256.0),
                ..Default::default()
            },
            hardware_static: crate::engine_dashboard::DashHardwareStatic {
                gpus: vec![crate::engine_dashboard::DashNamedGpu {
                    index: 0,
                    name: "NVIDIA GeForce RTX 5070 Ti".into(),
                    bus: "0000:01:00.0".into(),
                }],
                cpu_name: "AMD Ryzen 7 7700 8-Core Processor".into(),
                cores: 8,
                threads: 16,
                driver: "620.85.02".into(),
                cuda: "13.5".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut page = EnginePage::new(shared.clone(), EngineTab::Hardware);
        let ctx = egui::Context::default();
        let size = vec2(1280.0, 820.0);
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)),
            ..Default::default()
        };
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input.clone(), |ui| page.render(ui));
        out.textures_delta.clear();
        let mut texts: Vec<String> = Vec::new();
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        walk(s, out);
                    }
                }
                _ => {}
            }
        }
        for sh in &out.shapes {
            walk(&sh.shape, &mut texts);
        }
        let joined = texts.join(" | ");
        // The hero header AND the info row are gone; the bar carries only the
        // active tab's control cells (user 29.12.2026).
        assert!(
            !texts.contains(&i18n::tr("Running")),
            "info status row must be gone: {joined}"
        );
        assert!(texts.contains(&i18n::tr("Graphics cards")), "{joined}");
        assert!(texts.contains(&i18n::tr("Graphics driver")), "{joined}");
        assert!(texts.contains(&i18n::tr("System memory")), "{joined}");
        assert!(texts.contains(&i18n::tr("Engine endpoint")), "{joined}");
        assert!(joined.contains("RTX 5070 Ti"), "GPU name: {joined}");
        assert!(joined.contains("14.9 / 16 GB"), "VRAM GiB values: {joined}");
        assert!(joined.contains("GPU 0"), "GPU index: {joined}");
        assert!(joined.contains("18%"), "utilization: {joined}");
        assert!(joined.contains("53 W"), "power: {joined}");
        assert!(joined.contains("54 °C"), "temp: {joined}");
        assert!(joined.contains("CUDA 13.5"), "driver/CUDA: {joined}");
        assert!(joined.contains("AMD Ryzen 7 7700"), "{joined}");
        assert!(texts.contains(&i18n::tr("Versions")), "tabs: {joined}");
        assert!(texts.contains(&i18n::tr("Log")), "tabs: {joined}");
        assert!(
            texts.contains(&i18n::tr("Models")),
            "models toolbar cell uses the plain caption: {joined}"
        );

        // User request 31.12.2026: the GPU card is compact again (max 560 px)
        // and centred horizontally in the content area.
        fn collect_placed(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push((
                    t.galley.text().to_string(),
                    Rect::from_min_size(t.pos, t.galley.size()),
                )),
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        collect_placed(s, out);
                    }
                }
                _ => {}
            }
        }
        let mut placed: Vec<(String, Rect)> = Vec::new();
        for sh in &out.shapes {
            collect_placed(&sh.shape, &mut placed);
        }
        let find_rect = |needle: &str| -> Rect {
            placed
                .iter()
                .find(|(t, _)| t == needle)
                .map(|(_, r)| *r)
                .unwrap_or_else(|| panic!("text {needle:?} missing; placed: {placed:?}"))
        };
        let card_rects: Vec<Rect> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r)
                    if r.stroke.width == 0.0
                        && r.corner_radius == CornerRadius::same(widgets::CORNER_R as u8)
                        && r.rect.height() > 110.0
                        && r.rect.height() < 280.0
                        && r.rect.top() > 60.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect();
        let card = card_rects
            .iter()
            .copied()
            .max_by(|a, b| a.width().partial_cmp(&b.width()).unwrap())
            .expect("GPU card frame rendered");
        assert!(
            card.width() <= GPU_CARD_MAX_W + 0.5 && card.width() > 400.0,
            "single GPU card must stay compact (max {GPU_CARD_MAX_W} px): got {} wide: {card:?}",
            card.width()
        );
        assert!(
            (card.center().x - size.x * 0.5).abs() < 2.0,
            "single GPU card must be centred horizontally: card {card:?}, viewport width {}",
            size.x
        );
        assert!(
            card.height() < 190.0,
            "GPU card should stay low, got {}: {card:?}",
            card.height()
        );
        let heading_rect = find_rect(&i18n::tr("Graphics cards"));
        assert!(
            card.top() > heading_rect.bottom(),
            "GPU card must sit below its heading: card {card:?}, heading {heading_rect:?}"
        );
        let name_rect = find_rect("RTX 5070 Ti");
        let badge_rect = find_rect("GPU 0");
        assert!(
            (card.right() - 12.0 - badge_rect.right()).abs() < 3.0,
            "GPU badge must sit at the right edge of the card: card {card:?}, badge {badge_rect:?}"
        );
        assert!(
            badge_rect.left() > name_rect.right() + 8.0,
            "GPU name and badge must not overlap: name {name_rect:?}, badge {badge_rect:?}"
        );
        let vram_label = find_rect(&i18n::tr("VRAM"));
        let vram_value = find_rect("14.9 / 16 GB");
        assert!(
            (vram_label.left() - (card.left() + 12.0)).abs() < 3.0,
            "VRAM label must sit at the left edge: label {vram_label:?}, card {card:?}"
        );
        assert!(
            (card.right() - 12.0 - vram_value.right()).abs() < 3.0,
            "VRAM value must sit at the right edge: value {vram_value:?}, card {card:?}"
        );
        assert!(
            (badge_rect.right() - vram_value.right()).abs() < 0.6,
            "right info block and VRAM value must share the same right alignment: badge {badge_rect:?}, VRAM {vram_value:?}"
        );
        let util_rect = find_rect("18%");
        let power_rect = find_rect("53 W");
        let temp_rect = find_rect("54 °C");
        assert!(
            power_rect.left() - util_rect.left() > card.width() * 0.25
                && temp_rect.left() - power_rect.left() > card.width() * 0.25,
            "three metrics must spread in equal columns across the card: util {util_rect:?}, power {power_rect:?}, temp {temp_rect:?}, card {card:?}"
        );
        // The System block belongs under the centred card in the same 560 px
        // column; labels and values must not scatter across the page.
        let system_label = find_rect(&i18n::tr("System memory"));
        let driver_value = find_rect("CUDA 13.5 · 620.85.02");
        assert!(
            (system_label.left() - card.left()).abs() < 2.0,
            "System label must align with the GPU card: {system_label:?}, card {card:?}"
        );
        assert!(
            (driver_value.right() - card.right()).abs() < 2.0,
            "System values must stay inside the GPU card column: {driver_value:?}, card {card:?}"
        );

        // Two cards keep the same neat width and form one centred pair.
        {
            let mut two = shared.engine_dashboard.lock().unwrap().clone().unwrap();
            let mut gpu = two.hardware.gpus[0].clone();
            gpu.index = 1;
            gpu.mem_used = Some(8_589_934_592.0);
            two.hardware.gpus.push(gpu);
            let mut named = two.hardware_static.gpus[0].clone();
            named.index = 1;
            two.hardware_static.gpus.push(named);
            *shared.engine_dashboard.lock().unwrap() = Some(two);
            let mut two_page = EnginePage::new(shared.clone(), EngineTab::Hardware);
            let mut out = ctx.run_ui(input.clone(), |ui| two_page.render(ui));
            out.textures_delta.clear();
            let cards: Vec<Rect> = out
                .shapes
                .iter()
                .filter_map(|sh| match &sh.shape {
                    egui::epaint::Shape::Rect(r)
                        if r.stroke.width == 0.0
                            && r.corner_radius == CornerRadius::same(widgets::CORNER_R as u8)
                            && r.rect.height() > 110.0
                            && r.rect.height() < 280.0
                            && r.rect.top() > 60.0 =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(cards.len(), 2, "two GPU cards: {cards:?}");
            assert!(
                cards.iter().all(|c| c.width() <= GPU_CARD_MAX_W + 0.5),
                "both cards stay compact: {cards:?}"
            );
            let left = cards.iter().map(|c| c.left()).fold(f32::INFINITY, f32::min);
            let right = cards
                .iter()
                .map(|c| c.right())
                .fold(f32::NEG_INFINITY, f32::max);
            assert!(
                (left + right - size.x).abs() < 2.0,
                "the pair must be centred: left {left}, right {right}, width {}",
                size.x
            );
        }
        drop(page);
        drop(shared);
        drop(rt);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
