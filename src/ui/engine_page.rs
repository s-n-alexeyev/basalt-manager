//! «Движок» page (user request 28.12.2026): replaces the old Monitoring page
//! and replicates the basalt-desktop Basalt Engine screen. Tabs: Hardware,
//! Versions, Config, Log (Overview and Requests stay on their own pages).
//! The header carries the engine status, active-version link, the animated
//! power hexagon + model count menu and the doctor checks link.

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::{Align, Align2, Color32, CornerRadius, FontId, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};

use crate::engine::{self, normalize_server_state, is_loaded_server_state};
use crate::engine_dashboard::EngineDashboard;
use crate::engine_diag::PreflightReport;
use crate::i18n;
use crate::ui::engine_config::EngineConfigApp;
use crate::ui::engine_version::EngineVersionApp;
use crate::ui::logs::LogsApp;
use crate::ui::main_window::{EngineAction, EngineProbe, ResourceProbe, run_engine_action};
use crate::ui::vector_icons::{self, VectorIcon};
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
    models_rx: Option<Receiver<(bool, std::collections::HashMap<String, String>)>>,
    last_models_poll: Instant,
    /// Copied model-name feedback `(name, at)`.
    copied_model: Option<(String, Instant)>,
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
            models_rx: None,
            last_models_poll: Instant::now() - Duration::from_secs(2),
            copied_model: None,
            action: None,
            action_rx: None,
            checks: None,
            checks_rx: None,
            open_checks_dialog: false,
            checks_dialog_rx: None,
            checks_dialog_busy: false,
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
        let cfg_gen = self.shared.cfg_generation.load(std::sync::atomic::Ordering::SeqCst);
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
                Ok((active, states)) => {
                    self.models_rx = None;
                    if active {
                        self.model_states = states;
                        super::apply_server_model_states(&self.shared, &self.model_states);
                    } else {
                        self.model_states.clear();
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
                if let Some(client) = client {
                    let mut req = client.get(&url);
                    if !key.is_empty() {
                        req = req.bearer_auth(key);
                    }
                    if let Ok(resp) = req.send().await {
                        if let Ok(payload) = resp.json::<serde_json::Value>().await {
                            states = engine::parse_server_model_states(&payload);
                        }
                    }
                }
                let _ = tx.send((true, states));
            });
        }
        if active {
            ctx.request_repaint_after(Duration::from_millis(900));
        }
        if self.action.is_some() || self.checks_rx.is_some() || self.checks_dialog_rx.is_some() {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        self.ensure_tab_state();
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
        let lines = checks_lines(&report);
        std::thread::spawn(move || {
            let options = vec![i18n::tr("Open log"), i18n::tr("Check again")];
            let ans = crate::ui::install::ask_choice(
                &shared,
                &i18n::tr("Engine checks"),
                &lines,
                options,
                Some(i18n::tr("Close")),
            );
            let action = match ans {
                Some(0) => Some(CheckDialogAction::OpenLog),
                Some(1) => Some(CheckDialogAction::CheckAgain),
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

    fn loading_model(&self) -> bool {
        self.model_states
            .values()
            .any(|v| matches!(normalize_server_state(v).as_str(), "loading" | "unloading"))
    }

    fn any_loaded(&self) -> bool {
        self.model_states
            .values()
            .any(|v| is_loaded_server_state(&normalize_server_state(v)))
            || self.shared.engine_dashboard.lock().ok().is_some_and(|v| {
                v.as_ref()
                    .is_some_and(|d| !d.engine.model.trim().is_empty())
            })
    }

    // ---------------------------------------------------------------------
    // Render
    // ---------------------------------------------------------------------

    pub fn render(&mut self, ui: &mut Ui) {
        self.poll(ui.ctx());
        let dark = ui.visuals().dark_mode;
        let page = ui.available_rect_before_wrap();
        let inner = page.shrink2(vec2(12.0, 10.0));
        let _ = dark;
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::top_down(Align::Min)),
            |ui| {
                self.render_header(ui);
                ui.add_space(6.0);
                self.render_tabs(ui);
                self.render_tab_body(ui);
            },
        );
        // Repaint while something is animating/loading.
        if self.action.is_some() || self.engine_probe.active {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }

    fn render_header(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let active = self.active();
        let action_label = self.action.map(|a| a.label());
        let loading = self.loading_model();
        let status_color = crate::ui::main_window::success_color(ui);
        let weak = ui.visuals().weak_text_color();
        let (status_text, status_col) = if let Some(lbl) = &action_label {
            (lbl.clone(), ui.visuals().selection.bg_fill)
        } else if active && loading {
            (i18n::tr("Loading"), ui.visuals().selection.bg_fill)
        } else if active && !self.any_loaded() {
            (i18n::tr("No model loaded"), weak)
        } else if active {
            (i18n::tr("Running"), status_color)
        } else {
            (i18n::tr("Stopped"), weak)
        };

        let row_w = ui.available_width();
        let (row, _) = ui.allocate_exact_size(vec2(row_w, 64.0), Sense::hover());
        // Left column: title + status meta.
        let mut title_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(row.left_top(), vec2(row.width() - 180.0, row.height())))
                .layout(egui::Layout::top_down(Align::Min)),
        );
        title_ui.spacing_mut().item_spacing.y = 2.0;
        title_ui.label(RichText::new("Basalt Engine").size(30.0).strong());
        let mut meta_actions: Vec<(&'static str, bool)> = Vec::new();
        let version_s = self.active_version();
        title_ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 4.0, status_col);
            ui.label(RichText::new(status_text.as_str()).size(13.0).color(status_col));
            if !version_s.is_empty() {
                let sep_rect = Rect::from_min_size(ui.cursor().min, vec2(1.0, 12.0));
                let (sep, _) = ui.allocate_exact_size(sep_rect.size(), Sense::hover());
                ui.painter().rect_filled(sep, 0.0, ui.visuals().widgets.noninteractive.bg_stroke.color);
                let label = format!("Basalt {}", version_s);
                let g = ui.ctx().fonts_mut(|f| {
                    f.layout_no_wrap(label.clone(), FontId::proportional(13.0), weak)
                });
                let w = g.size().x + 14.0;
                let (r, resp) = ui.allocate_exact_size(vec2(w, 20.0), Sense::click());
                if resp.hovered() {
                    ui.painter().rect_filled(r, CornerRadius::same(4), ui.visuals().widgets.hovered.bg_fill);
                }
                ui.painter().text(
                    pos2(r.left() + 4.0, r.center().y),
                    Align2::LEFT_CENTER,
                    label,
                    FontId::proportional(13.0),
                    ui.visuals().text_color(),
                );
                vector_icons::paint_icon(
                    ui,
                    Rect::from_center_size(pos2(r.right() - 10.0, r.center().y), vec2(12.0, 12.0)),
                    VectorIcon::TriangleRight,
                    weak,
                );
                if resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(i18n::tr("All versions"))
                    .clicked()
                {
                    meta_actions.push(("versions", true));
                }
            }
        });
        if meta_actions.iter().any(|(k, _)| *k == "versions") {
            self.set_tab(EngineTab::Versions);
            ctx.request_repaint();
        }

        // Right column: animated power hexagon + caption/menu.
        let tools_w = 180.0;
        let tools_rect = Rect::from_min_size(
            pos2(row.right() - tools_w, row.top()),
            vec2(tools_w, row.height()),
        );
        let core_rect = Rect::from_min_size(
            pos2(tools_rect.left(), tools_rect.center().y - 22.0),
            vec2(44.0, 44.0),
        );
        let core_resp = ui.interact(core_rect, ui.scope_id().with("engine_power_core"), Sense::click());
        let level = if self.action.is_some() {
            0.45
        } else if active {
            1.0
        } else {
            0.0
        };
        paint_engine_core(ui, core_rect, level);
        let core_tip = if self.action.is_some() {
            i18n::tr("Engine operation in progress")
        } else if active {
            i18n::tr("Stop engine")
        } else {
            i18n::tr("Start engine")
        };
        let core_resp = if self.action.is_none() {
            core_resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        } else {
            core_resp
        };
        let core_resp = core_resp.on_hover_text(core_tip);
        if core_resp.clicked() && self.action.is_none() {
            let action = if active {
                EngineAction::Stop
            } else {
                EngineAction::Start
            };
            self.request_action(action);
        }

        // Caption under the mark: when running -> "N models v" dropdown menu;
        // otherwise -> Start/Stopped caption.
        let cap_pos = pos2(core_rect.center().x, core_rect.bottom() + 8.0);
        if active && self.action.is_none() {
            let count = self.model_states.len();
            let count = if count == 0 && !self.current_engine_model().is_empty() {
                1
            } else {
                count
            };
            let word = models_caption(count as i64);
            let font = FontId::proportional(11.0);
            let g = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(word.clone(), font.clone(), weak)
            });
            let trigger_rect = Rect::from_center_size(
                pos2(cap_pos.x, cap_pos.y + 2.0),
                vec2((g.size().x + 16.0).max(72.0), 20.0),
            );
            let resp = ui.interact(
                trigger_rect,
                ui.scope_id().with("engine_models_trigger"),
                Sense::click(),
            );
            if resp.hovered() {
                ui.painter().rect_filled(
                    trigger_rect,
                    CornerRadius::same(4),
                    ui.visuals().widgets.hovered.bg_fill,
                );
            }
            ui.painter().galley(
                pos2(trigger_rect.left() + 6.0, trigger_rect.center().y - g.size().y * 0.5),
                g.clone(),
                weak,
            );
            vector_icons::paint_icon(
                ui,
                Rect::from_center_size(
                    pos2(trigger_rect.right() - 9.0, trigger_rect.center().y),
                    vec2(12.0, 12.0),
                ),
                VectorIcon::TriangleDown,
                weak,
            );
            if resp.clicked() {
                self.model_menu_open = !self.model_menu_open;
                ctx.request_repaint();
            }
            let mut menu_open = self.model_menu_open;
            let mut clicked_model: Option<(String, &'static str)> = None;
            let mut copied: Option<String> = None;
            egui::Popup::from_response(&resp)
                .open_bool(&mut menu_open)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .layout(egui::Layout::top_down_justified(Align::Min))
                .width(320.0)
                .show(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let mut ids: Vec<String> = self.model_states.keys().cloned().collect();
                    ids.sort();
                    if ids.is_empty() {
                        ui.label(RichText::new(i18n::tr("No model loaded")).weak());
                    }
                    for id in ids {
                        let raw = self.model_states.get(&id).map(String::as_str).unwrap_or("");
                        let state = normalize_server_state(raw);
                        let loaded = is_loaded_server_state(&state);
                        let (st_word, st_col) = if loaded {
                            (i18n::tr("Loaded"), status_color)
                        } else if matches!(state.as_str(), "loading" | "unloading") {
                            (i18n::tr("Loading"), ui.visuals().selection.bg_fill)
                        } else {
                            (i18n::tr("Unloaded"), weak)
                        };
                        let row_resp = ui.allocate_exact_size(
                            vec2(ui.available_width(), 28.0),
                            Sense::click(),
                        );
                        let r = row_resp.0;
                        if row_resp.1.hovered() {
                            ui.painter().rect_filled(
                                r,
                                CornerRadius::same(4),
                                ui.visuals().widgets.hovered.bg_fill,
                            );
                        }
                        let (hex, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                        ui.painter().circle_filled(hex.center(), 4.0, st_col);
                        ui.painter().text(
                            pos2(r.left() + 18.0, r.center().y),
                            Align2::LEFT_CENTER,
                            &id,
                            FontId::proportional(13.0),
                            ui.visuals().text_color(),
                        );
                        ui.painter().text(
                            pos2(r.right() - 8.0, r.center().y),
                            Align2::RIGHT_CENTER,
                            st_word,
                            FontId::proportional(11.0),
                            st_col,
                        );
                        if row_resp.1.clicked() {
                            copied = Some(id.clone());
                        }
                        if !loaded
                            && !matches!(state.as_str(), "loading" | "unloading")
                        {
                            let act = ui.allocate_exact_size(vec2(60.0, 22.0), Sense::click());
                            let ar = act.0;
                            if act.1.hovered() {
                                ui.painter().rect_filled(
                                    ar,
                                    CornerRadius::same(4),
                                    ui.visuals().widgets.hovered.bg_fill,
                                );
                            }
                            ui.painter().text(
                                ar.center(),
                                Align2::CENTER_CENTER,
                                i18n::tr("Load"),
                                FontId::proportional(11.0),
                                ui.visuals().text_color(),
                            );
                            if act.1.clicked() {
                                clicked_model = Some((id.clone(), "load"));
                            }
                        } else if loaded {
                            let act = ui.allocate_exact_size(vec2(60.0, 22.0), Sense::click());
                            let ar = act.0;
                            if act.1.hovered() {
                                ui.painter().rect_filled(
                                    ar,
                                    CornerRadius::same(4),
                                    ui.visuals().widgets.hovered.bg_fill,
                                );
                            }
                            ui.painter().text(
                                ar.center(),
                                Align2::CENTER_CENTER,
                                i18n::tr("Unload"),
                                FontId::proportional(11.0),
                                ui.visuals().text_color(),
                            );
                            if act.1.clicked() {
                                clicked_model = Some((id.clone(), "unload"));
                            }
                        }
                    }
                });
            self.model_menu_open = menu_open;
            if let Some(name) = copied {
                ui.ctx().copy_text(name.clone());
                self.copied_model = Some((name, Instant::now()));
            }
            if let Some((id, verb)) = clicked_model {
                self.post_model_action(&id, verb);
                self.model_menu_open = false;
            }
        } else {
            let cap = if self.action.is_some() {
                i18n::tr("Starting…")
            } else {
                i18n::tr("Start")
            };
            let g = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(cap.clone(), FontId::proportional(11.0), weak)
            });
            ui.painter().galley(
                pos2(cap_pos.x - g.size().x * 0.5, cap_pos.y),
                g,
                weak,
            );
        }
    }

    fn active_version(&self) -> String {
        let v = self
            .shared
            .engine_dashboard
            .lock()
            .ok()
            .and_then(|d| d.as_ref().map(|d| d.engine.version.clone()))
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.shared
                    .engine_version
                    .lock()
                    .ok()
                    .map(|v| v.clone())
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_default();
        let v = v.trim();
        if v.is_empty() {
            String::new()
        } else if v.starts_with('v') {
            v.to_string()
        } else {
            format!("v{v}")
        }
    }

    fn post_model_action(&mut self, model: &str, verb: &str) {
        let shared = self.shared.clone();
        let rt = shared.rt.clone();
        let cfg = shared.config();
        let base = engine::resolve_monitor_url(&cfg, &shared.sudo)
            .trim_end_matches('/')
            .to_string();
        let key = engine::resolve_api_key(&cfg, &shared.sudo);
        let model = model.to_string();
        let verb = verb.to_string();
        rt.spawn(async move {
            let client = reqwest::Client::new();
            let url = format!("{}/v1/{}", base, verb);
            let mut req = client
                .post(&url)
                .json(&serde_json::json!({ "model": model }))
                .timeout(Duration::from_secs(30));
            if !key.is_empty() {
                req = req.bearer_auth(key);
            }
            let ok = req.send().await.map(|r| r.status().is_success()).unwrap_or(false);
            if !ok {
                crate::notify::notify(
                    &shared.with_config(|c| c.service.clone()),
                    &i18n::tr_f("Model action failed: {err}", &[("err", verb.as_str())]),
                );
            }
        });
        self.last_models_poll = Instant::now() - Duration::from_secs(2);
    }

    fn render_tabs(&mut self, ui: &mut Ui) {
        let row_w = ui.available_width();
        let (row, _) = ui.allocate_exact_size(vec2(row_w, 40.0), Sense::hover());
        let accent = ui.visuals().selection.bg_fill;
        let weak = ui.visuals().weak_text_color();
        let strong = ui.visuals().strong_text_color();
        let border = widgets::pane_border_color(ui);
        ui.painter().line_segment(
            [pos2(row.left(), row.bottom() - 0.5), pos2(row.right(), row.bottom() - 0.5)],
            Stroke::new(1.0, border),
        );
        let mut x = row.left();
        let mut clicked: Option<EngineTab> = None;
        for tab in EngineTab::ALL {
            let label = tab.title();
            let font = FontId::proportional(14.0);
            let g = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(label.clone(), font.clone(), strong)
            });
            let w = g.size().x + 22.0;
            let tr = Rect::from_min_size(pos2(x, row.top()), vec2(w, row.height()));
            let resp = ui.interact(
                tr,
                ui.scope_id().with(("engine_tab", tab as u8)),
                Sense::click(),
            );
            let selected = self.tab == tab;
            let color = if selected { strong } else { weak };
            let galley = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(label, font, color)
            });
            ui.painter().galley(
                pos2(tr.center().x - galley.size().x * 0.5, tr.center().y - galley.size().y * 0.5),
                galley,
                color,
            );
            if selected {
                ui.painter().rect_filled(
                    Rect::from_min_max(
                        pos2(tr.left() + 2.0, tr.bottom() - 2.0),
                        pos2(tr.right() - 2.0, tr.bottom()),
                    ),
                    0.0,
                    accent,
                );
            } else if resp.hovered() {
                ui.painter().rect_filled(
                    Rect::from_min_max(pos2(tr.left(), tr.bottom() - 2.0), pos2(tr.right(), tr.bottom())),
                    0.0,
                    border,
                );
            }
            if resp
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                clicked = Some(tab);
            }
            x += w + 8.0;
        }
        // Checks link at the far right of the strip.
        let (title, color) = self.checks_link_state(ui);
        let font = FontId::proportional(13.0);
        let g = ui.ctx().fonts_mut(|f| {
            f.layout_no_wrap(title.clone(), font.clone(), color)
        });
        let link_w = g.size().x + 46.0;
        let link_rect = Rect::from_min_size(
            pos2(row.right() - link_w, row.top() + 8.0),
            vec2(link_w, 24.0),
        );
        let link_resp = ui.interact(
            link_rect,
            ui.scope_id().with("engine_checks_link"),
            Sense::click(),
        );
        if link_resp.hovered() {
            ui.painter().rect_filled(
                link_rect,
                CornerRadius::same(4),
                ui.visuals().widgets.hovered.bg_fill,
            );
        }
        let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
        let _ = dot;
        let dx = link_rect.left() + 8.0;
        paint_status_hex(ui.painter(), pos2(dx, link_rect.center().y), 4.5, color);
        ui.painter().text(
            pos2(dx + 12.0, link_rect.center().y),
            Align2::LEFT_CENTER,
            title,
            font,
            color,
        );
        vector_icons::paint_icon(
            ui,
            Rect::from_center_size(
                pos2(link_rect.right() - 16.0, link_rect.center().y),
                vec2(13.0, 13.0),
            ),
            VectorIcon::TriangleRight,
            weak,
        );
        if link_resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            self.click_check_link();
        }
        if let Some(tab) = clicked {
            self.set_tab(tab);
        }
    }

    fn checks_link_state(&self, ui: &Ui) -> (String, Color32) {
        let accent = ui.visuals().selection.bg_fill;
        let weak = ui.visuals().weak_text_color();
        let green = crate::ui::main_window::success_color(ui);
        if self.checks_rx.is_some() {
            return (i18n::tr("Checks"), weak);
        }
        let Some(rep) = &self.checks else {
            return (i18n::tr("Checks"), weak);
        };
        if let Some(doc) = &rep.doctor {
            let bad = doc.checks.iter().any(|c| !c.status.eq_ignore_ascii_case("ok"));
            if bad || rep.has_problems() {
                return (i18n::tr("Check engine"), accent);
            }
        }
        if rep.available {
            (i18n::tr("All checks passed"), green)
        } else {
            (i18n::tr("Checks"), weak)
        }
    }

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
                    app.render(&mut child);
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
                    ui.label(RichText::new(i18n::tr("Graphics cards")).size(15.0).strong());
                    if !gpus.is_empty() {
                        let in_use = gpus.iter().filter(|g| g.engine_mib > 0.0).count();
                        let active_txt = in_use.to_string();
                        let total_txt = gpus.len().to_string();
                        widgets::right_in_row(ui, |ui| {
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
                        });
                    }
                });
                ui.add_space(10.0);
                if gpus.is_empty() {
                    ui.label(
                        RichText::new(i18n::tr("No graphics cards reported."))
                            .weak()
                            .size(13.0),
                    );
                } else {
                    let card_w = if ui.available_width() >= 700.0 {
                        ((ui.available_width() - 20.0) * 0.5).max(260.0)
                    } else {
                        ui.available_width().max(260.0)
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(20.0, 16.0);
                        for g in &gpus {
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
                }
                ui.add_space(22.0);
                // System section.
                ui.label(RichText::new(i18n::tr("System")).size(15.0).strong());
                ui.add_space(8.0);
                let cpu_usage = dash.as_ref().and_then(|d| d.hardware.cpu);
                let cores = dash
                    .as_ref()
                    .map(|d| d.hardware_static.cores)
                    .unwrap_or(0);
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
                    system_line(ui, &i18n::tr("Graphics driver"), &format!("CUDA {} · {}", cuda, driver));
                    let cpu = if d.hardware_static.cpu_name.trim().is_empty() {
                        i18n::tr("CPU")
                    } else {
                        d.hardware_static.cpu_name.clone()
                    };
                    let cpu_val = match cpu_usage {
                        Some(v) => format!("{:.0}% · {} {}", v, cores, i18n::tr("cores")),
                        None => format!("{} {}", cores, i18n::tr("cores")),
                    };
                    system_line(ui, &cpu, &cpu_val);
                } else {
                    system_line(ui, &i18n::tr("Graphics driver"), "—");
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
                system_line(ui, &i18n::tr("System memory"), &ram_txt);
                system_line(ui, &i18n::tr("Uptime"), &system_uptime());
                system_line(
                    ui,
                    &i18n::tr("Engine endpoint"),
                    &self.base.trim_end_matches('/').to_string(),
                );
                ui.add_space(12.0);
                // Web monitoring shortcuts (former Monitoring page).
                ui.horizontal_wrapped(|ui| {
                    let copy_tip = i18n::tr("Copy");
                    if widgets::tool_button(ui, VectorIcon::Monitoring, &i18n::tr("Open web monitoring"), true)
                        .on_hover_text(copy_tip.clone())
                        .clicked()
                    {
                        crate::ui::host::open_monitor(&self.shared);
                    }
                    if widgets::tool_button(ui, VectorIcon::Copy, &i18n::tr("Open in browser"), true).clicked()
                    {
                        let _ = open::that(self.base.clone());
                    }
                });
                ui.add_space(10.0);
            });
        ui.ctx().request_repaint_after(Duration::from_millis(900));
    }

    fn render_versions_tab(&mut self, ui: &mut Ui) {
        if self.versions.is_none() {
            self.versions = Some(EngineVersionApp::new(self.shared.clone()));
        }
        if let Some(app) = self.versions.as_mut() {
            app.render_versions_tab(ui);
        }
    }

    fn render_log_tab(&mut self, ui: &mut Ui) {
        if self.logs.is_none() {
            let mut app = LogsApp::new(self.shared.clone());
            app.page_mode = true;
            self.logs = Some(app);
        }
        let Some(logs) = self.logs.as_mut() else { return };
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

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_sized(
                vec2((ui.available_width() * 0.40).clamp(160.0, 360.0), 28.0),
                widgets::text_field(&mut self.log_search).hint_text(i18n::tr("Search")),
            );
            let filter_labels = [
                i18n::tr("All"),
                i18n::tr("Manager"),
                i18n::tr("Engine"),
                i18n::tr("Warnings"),
                i18n::tr("Errors"),
            ];
            let cur_label = filter_labels
                .get(self.log_filter.min(4))
                .cloned()
                .unwrap_or_default();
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
                .layout(egui::Layout::top_down_justified(egui::Align::Min))
                .show(|ui| {
                    for (idx, label) in filter_labels.iter().enumerate() {
                        let mark = if idx == self.log_filter { "✓ " } else { "" };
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
                if widgets::tool_button(ui, VectorIcon::Play, &i18n::tr("Resume"), true).clicked()
                {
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
        ui.add_space(6.0);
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
                        ui.label(RichText::new(i18n::tr("No log output yet.")).monospace().weak());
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
        let is_error = ["error", "failed", "traceback"].iter().any(|k| low.contains(k));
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
            let engine_bytes =
                g.vram_experts.unwrap_or(0.0) + g.vram_kv.unwrap_or(0.0) + g.vram_other.unwrap_or(0.0);
            out.push(DashGpuView {
                index: g.index,
                name,
                util: g.util,
                mem_used: g.mem_used.map(|v| v / 1024.0 / 1024.0 / 1024.0),
                mem_total: g.mem_total.map(|v| v / 1024.0 / 1024.0 / 1024.0),
                temp: g.temp,
                power: g.power,
                engine_mib: engine_bytes / 1024.0 / 1024.0 / 1024.0,
                engine_unknown: g.vram_experts.is_none() && g.vram_kv.is_none() && g.vram_other.is_none(),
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

fn render_gpu_card(ui: &mut Ui, g: &DashGpuView) {
    let accent = ui.visuals().selection.bg_fill;
    let weak = ui.visuals().weak_text_color();
    let strong = ui.visuals().strong_text_color();
    let green = crate::ui::main_window::success_color(ui);
    let card = egui::Frame::new()
        .fill(widgets::pane_fill(ui))
        .corner_radius(CornerRadius::same(widgets::CORNER_R as u8))
        .inner_margin(egui::Margin::same(14));
    card.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let name = g.name.strip_prefix("NVIDIA ").unwrap_or(g.name.as_str());
            let name = name.strip_prefix("GeForce ").unwrap_or(name);
            ui.label(RichText::new(name).size(14.0).strong());
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                let in_use = g.engine_mib > 0.0;
                let color = if in_use { green } else { weak };
                let (hex, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                paint_status_hex(ui.painter(), hex.center(), 4.5, color);
                ui.add_space(2.0);
                ui.label(RichText::new(format!("GPU {}", g.index)).size(12.0).color(color));
            });
        });
        ui.add_space(8.0);
        let mem_txt = match (g.mem_used, g.mem_total) {
            (Some(u), Some(t)) if t > 0.0 => format!("{:.1} / {:.0} GB", u, t),
            (_, Some(t)) if t > 0.0 => format!("— / {:.0} GB", t),
            _ => "—".into(),
        };
        let frac = match (g.mem_used, g.mem_total) {
            (Some(u), Some(t)) if t > 0.0 => (u / t).clamp(0.0, 1.0) as f32,
            _ => 0.0,
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(i18n::tr("VRAM")).size(12.0).weak());
            widgets::right_in_row(ui, |ui| {
                ui.label(RichText::new(mem_txt).size(12.0).weak());
            });
        });
        let (rr, _) = ui.allocate_exact_size(vec2(ui.available_width().max(40.0), 6.0), Sense::hover());
        ui.painter().rect_filled(rr, CornerRadius::same(3), widgets::header_fill(ui));
        let fw = rr.width() * frac;
        if fw > 0.5 {
            ui.painter().rect_filled(
                Rect::from_min_size(rr.min, vec2(fw, rr.height())),
                CornerRadius::same(3),
                accent,
            );
        }
        ui.add_space(6.0);
        let (util, power, temp) = (
            g.util.map(|v| format!("{:.0}%", v)).unwrap_or_else(|| "—".into()),
            g.power.map(|v| format!("{:.0} W", v)).unwrap_or_else(|| "—".into()),
            g.temp.map(|v| format!("{:.0} °C", v)).unwrap_or_else(|| "—".into()),
        );
        ui.horizontal(|ui| {
            stat_col(ui, i18n::tr("GPU load").as_str(), &util, strong);
            stat_col(ui, i18n::tr("Power").as_str(), &power, strong);
            stat_col(ui, i18n::tr("Temperature").as_str(), &temp, strong);
        });
        ui.add_space(4.0);
        let held = if g.engine_mib > 0.0 {
            let gib_txt = format!("{:.1}", g.engine_mib);
            i18n::tr_f("{gib} GB held by the engine", &[("gib", gib_txt.as_str())])
        } else if g.engine_unknown {
            i18n::tr("Engine memory unknown")
        } else {
            i18n::tr("No engine memory allocated")
        };
        ui.label(RichText::new(held).size(12.0).weak());
    });
}

fn stat_col(ui: &mut Ui, label: &str, value: &str, color: Color32) {
    ui.vertical(|ui| {
        ui.label(RichText::new(label).size(11.0).weak());
        ui.label(RichText::new(value).size(17.0).color(color).strong());
    });
    ui.add_space(22.0);
}

fn system_line(ui: &mut Ui, label: &str, value: &str) {
    let weak = ui.visuals().weak_text_color();
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(13.0).color(weak));
        widgets::right_in_row(ui, |ui| {
            ui.label(RichText::new(value).size(13.0).weak());
        });
    });
    ui.add_space(4.0);
}

fn models_caption(count: i64) -> String {
    i18n::tr_n("{count} models", count, &[]).to_uppercase()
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

fn compute_checks(shared: &Shared) -> PreflightReport {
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
    rt.block_on(crate::engine_diag::run_preflight(
        exe.as_deref(),
        wd.as_deref(),
        &text,
        models_dir.as_deref(),
    ))
}

fn checks_lines(rep: &PreflightReport) -> String {
    let mut lines: Vec<String> = Vec::new();
    if let Some(doc) = &rep.doctor {
        for c in &doc.checks {
            let ok = c.status.eq_ignore_ascii_case("ok");
            let mark = if ok { "✓" } else if c.status.eq_ignore_ascii_case("warn") { "!" } else { "✗" };
            let msg = if c.message.trim().is_empty() {
                c.id.clone()
            } else {
                c.message.clone()
            };
            lines.push(format!("{mark} {msg}"));
        }
    }
    if let Some(cc) = &rep.config {
        if !cc.ok || !cc.errors.is_empty() {
            for e in &cc.errors {
                lines.push(format!("✗ {}", e.message));
            }
        }
    }
    if lines.is_empty() {
        lines.extend(rep.summary_lines());
    }
    if lines.is_empty() {
        lines.push(i18n::tr("No check results yet"));
    }
    lines.join("\n")
}

/// Seven-hexagon engine core mark: cells light up with the power level.
fn paint_engine_core(ui: &Ui, rect: Rect, level: f32) {
    let accent = ui.visuals().selection.bg_fill;
    let muted = widgets::pane_border_color(ui);
    let scale = rect.width() / 68.0;
    let center = rect.center();
    let unit = |i: f32| -> egui::Vec2 {
        let a = i * std::f32::consts::FRAC_PI_3;
        vec2(a.cos() * scale, a.sin() * scale)
    };
    let light = |index: usize| -> f32 {
        let t = ((level * 782.0 - index as f32 * 92.0) / 230.0).clamp(0.0, 1.0);
        1.0 - (1.0 - t).powi(2)
    };
    for index in 0..7usize {
        let mut c = center;
        if index > 0 {
            c += unit(index as f32 - 0.5) * 22.0 * scale;
        }
        let mut pts = Vec::with_capacity(6);
        for i in 0..6 {
            let a = i as f32 * std::f32::consts::FRAC_PI_3 - std::f32::consts::FRAC_PI_2;
            let r = 11.14 * scale;
            pts.push(pos2(c.x + a.cos() * r, c.y + a.sin() * r));
        }
        let t = light(index).clamp(0.0, 1.0);
        let col = widgets::mix_color(muted, accent, t);
        ui.painter().add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
    }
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
        assert!((g.mem_used.unwrap() - 14.88).abs() < 0.05, "{:?}", g.mem_used);
        assert!((g.mem_total.unwrap() - 15.92).abs() < 0.05, "{:?}", g.mem_total);
        assert!((g.engine_mib - 6.24).abs() < 0.05, "engine GiB {:?}", g.engine_mib);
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

    #[test]
    fn checks_lines_fall_back_when_empty() {
        let rep = PreflightReport::default();
        let lines = checks_lines(&rep);
        assert!(lines.contains("Config check") || !lines.is_empty());
        let doc = PreflightReport {
            doctor: Some(crate::engine_diag::DoctorReport {
                schema: 1,
                ok: false,
                checks: vec![crate::engine_diag::DoctorCheck {
                    id: "gpu".into(),
                    status: "fail".into(),
                    message: "No GPU".into(),
                }],
            }),
            ..Default::default()
        };
        assert_eq!(checks_lines(&doc), "✗ No GPU");
    }

    #[test]
    fn models_caption_is_plural_and_uppercase() {
        let s8 = models_caption(8);
        assert!(s8.contains('8'));
        assert_eq!(s8, s8.to_uppercase());
        let s1 = models_caption(1);
        assert!(s1.contains('1'));
    }

    /// Headless Hardware tab renders desktop cards with correct GiB units,
    /// GPU metrics and translated system rows.
    #[test]
    fn hardware_tab_renders_gpu_card_and_system_rows() {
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
        let mut out = ctx.run_ui(input, |ui| page.render(ui));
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
        assert!(texts.iter().any(|t| t == "Basalt Engine"), "{joined}");
        assert!(texts.contains(&i18n::tr("Running")), "header status: {joined}");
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
        drop(page);
        drop(shared);
        drop(rt);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
