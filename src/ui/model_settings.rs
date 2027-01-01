//! Models «Model settings» tab (user request 28.12.2026: the tab belongs to
//! the Models section, not Overview): a port of basalt-desktop's model
//! settings editor — context + quick chips, KV cache, Vision, Preallocate,
//! N-gram table, cards/mode on multi-GPU, and the live engine plan preview
//! (`basalt --gpu-plan`) with memory bars, Save (restarts the engine when
//! running).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Margin, Rect, RichText, Sense, Stroke, Ui, pos2,
    vec2,
};
use serde_json::{Map, Value};

use crate::i18n;
use crate::model_plan::{ModelPlan, PlanDevice};
use crate::ui::{Shared, widgets};

/// The plan preview's debounce: every changed field waits this long before
/// the engine is asked again, so typing a context does not spawn a process
/// per keystroke.
const PREVIEW_DEBOUNCE_MS: u64 = 220;
const FORM_MIN_W: f32 = 300.0;
const FORM_MAX_W: f32 = 400.0;
const FIELD_H: f32 = 30.0;

#[derive(Debug, Clone)]
pub(crate) struct SelectItem {
    value: String,
    label: String,
    hint: String,
    enabled: bool,
}

impl SelectItem {
    fn new(value: &str, label: impl Into<String>, hint: impl Into<String>, enabled: bool) -> Self {
        Self {
            value: value.to_string(),
            label: label.into(),
            hint: hint.into(),
            enabled,
        }
    }
}

/// `128K` / `256K` / `1M` — the engine/desktop `context(n)` format: at least
/// a mebibyte shows in mebibytes (with one decimal for fractional millions),
/// below it in kilobytes with no decimals.
pub fn format_context(n: u64) -> String {
    if n >= 1_048_576 {
        let m = (n as f64 / 1_048_576.0 * 10.0).round() / 10.0;
        if (m - m.round()).abs() < 1e-9 {
            format!("{:.0}M", m)
        } else {
            format!("{:.1}M", m)
        }
    } else {
        format!("{:.0}K", n as f64 / 1024.0)
    }
}

/// Memory sizes in GiB, with one decimal below 10 (desktop `memory_size`).
pub fn format_mem(bytes: f64) -> String {
    let gib = (bytes.max(0.0)) / (1024.0 * 1024.0 * 1024.0);
    let unit = i18n::tr("GiB");
    if gib < 10.0 {
        format!("{gib:.1} {unit}")
    } else {
        format!("{gib:.0} {unit}")
    }
}

/// Validate the context text against the model's context limit. `Ok(None)`
/// for empty (engine default, the key is removed on save), `Ok(Some(n))`.
pub fn validate_context_text(
    text: &str,
    max_context: u64,
    model_name: &str,
) -> Result<Option<u64>, String> {
    let raw = text.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let n = raw
        .parse::<u64>()
        .ok()
        .filter(|n| *n >= 1024)
        .ok_or_else(|| {
            i18n::tr("The context length is a whole number of at least 1,024 tokens.")
        })?;
    if max_context > 0 && n > max_context {
        let max_s = format_context(max_context);
        return Err(i18n::tr_f(
            "{name} reads at most {max} tokens.",
            &[("name", model_name), ("max", max_s.as_str())],
        ));
    }
    Ok(Some(n))
}

/// KV-cache choices for the combo: `Default` (engine default), every KV
/// format the plan names, plus the current value when the plan doesn't name
/// it (an older config may hold a format the engine dropped) and hint text
/// matching basalt-desktop's `kv_hint`.
pub(crate) fn kv_items(plan: Option<&ModelPlan>, current: &str) -> Vec<SelectItem> {
    let mut items = Vec::new();
    let default_hint = plan
        .map(|p| {
            if p.kv.default_kv.is_empty() {
                i18n::tr("Engine default")
            } else {
                p.kv.default_kv.clone()
            }
        })
        .unwrap_or_else(|| i18n::tr("Engine default"));
    items.push(SelectItem::new("", i18n::tr("Default"), default_hint, true));
    let mut names: Vec<String> = plan.map(|p| p.kv.supported.clone()).unwrap_or_default();
    if !current.is_empty() && !names.iter().any(|n| n == current) {
        names.push(current.to_string());
    }
    for name in names {
        let hint = if plan.is_some_and(|p| p.kv.experimental.iter().any(|x| x == &name)) {
            i18n::tr("Experimental")
        } else {
            kv_hint(&name)
        };
        items.push(SelectItem::new(&name, name.clone(), hint, true));
    }
    items
}

fn kv_hint(name: &str) -> String {
    match name {
        "fp16" => i18n::tr("Full precision"),
        "int8" => i18n::tr("Near-lossless"),
        "nvfp4" => i18n::tr("Smallest"),
        "k8v4" | "fp8" => i18n::tr("Compact"),
        "k8v5" => i18n::tr("Balanced"),
        "f32" => i18n::tr("Largest"),
        _ => String::new(),
    }
}

/// N-gram table choices (only shown when the plan names PLE at all).
pub(crate) fn ple_items() -> Vec<SelectItem> {
    vec![
        SelectItem::new("", i18n::tr("From the SSD"), i18n::tr("Default"), true),
        SelectItem::new("ram", i18n::tr("In RAM"), i18n::tr("Faster reads"), true),
    ]
}

/// Card-mode choices for a multi-GPU setup, with the desktop's hints and the
/// peer-card cap (peer runs on at most 2 cards; more cards must use split).
pub(crate) fn mode_items(plan: Option<&ModelPlan>, picked: usize) -> Vec<SelectItem> {
    let peer_hint = match plan {
        Some(p) if p.experts_total == 0 => i18n::tr("Prompt help"),
        Some(_) => i18n::tr("Expert overflow"),
        None => String::new(),
    };
    let peer_ok = picked <= 2;
    vec![
        SelectItem::new("", i18n::tr("Default"), "", true),
        SelectItem::new("peer", i18n::tr("Peer"), peer_hint, peer_ok),
        SelectItem::new("split", i18n::tr("Split"), i18n::tr("Layers divided"), true),
    ]
}

fn fmt_ctx_arg(n: u64) -> String {
    format_context(n)
}

/// Locate the engine-config model entry edited by this tab. Exact alias
/// first; fallback to the unique entry whose model file stem contains the
/// SSE model name, then to a unique alias starting with the SSE name (older
/// snapshots reported the short model family).
pub fn find_model_entry_index(cfg: &Map<String, Value>, model_name: &str) -> Option<usize> {
    let models = cfg.get("models")?.as_array()?;
    let want = model_name.trim();
    if want.is_empty() {
        return None;
    }
    let exact = models.iter().position(|v| {
        v.get("alias")
            .and_then(|x| x.as_str())
            .map(|s| s.eq_ignore_ascii_case(want))
            .unwrap_or(false)
    });
    if exact.is_some() {
        return exact;
    }
    // Models page passes the row's file name (part 1 for packs): match the
    // entry whose `model` path names that file (stem or full name).
    let by_file: Vec<usize> = models
        .iter()
        .enumerate()
        .filter(|(_, v)| {
            let Some(p) = v.get("model").and_then(|x| x.as_str()) else {
                return false;
            };
            let path = PathBuf::from(p);
            let fname = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let w = want.trim().to_lowercase();
            !w.is_empty() && (fname.to_lowercase() == w || stem.to_lowercase() == w)
        })
        .map(|(i, _)| i)
        .collect();
    if by_file.len() == 1 {
        return Some(by_file[0]);
    }
    let starts: Vec<usize> = models
        .iter()
        .enumerate()
        .filter(|(_, v)| {
            v.get("alias")
                .and_then(|x| x.as_str())
                .map(|s| s.to_lowercase().starts_with(&want.to_lowercase()))
                .unwrap_or(false)
        })
        .map(|(i, _)| i)
        .collect();
    if starts.len() == 1 {
        return Some(starts[0]);
    }
    let by_stem: Vec<usize> = models
        .iter()
        .enumerate()
        .filter(|(_, v)| {
            v.get("model")
                .and_then(|x| x.as_str())
                .and_then(|p| {
                    PathBuf::from(p)
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                })
                .map(|stem| stem.to_lowercase().starts_with(&want.to_lowercase()))
                .unwrap_or(false)
        })
        .map(|(i, _)| i)
        .collect();
    if by_stem.len() == 1 {
        Some(by_stem[0])
    } else {
        None
    }
}

fn entry_context_text(entry: &Map<String, Value>) -> String {
    match entry.get("max-context") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn draft_str<'a>(draft: &'a Map<String, Value>, key: &str) -> &'a str {
    draft.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

fn fmt_f64_number(v: f64) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{:.0}", v)
    } else {
        format!("{:.1}", v)
    }
}

/// One segment of a memory bar.
#[derive(Debug, Clone)]
struct BarPart {
    label: String,
    bytes: f32,
    color: Color32,
}

struct BoardColors {
    text: Color32,
    weak: Color32,
    strong: Color32,
    accent: Color32,
    warn: Color32,
    green: Color32,
    red: Color32,
    muted: Color32,
    other: Color32,
    kv: Color32,
}

fn colors(ui: &Ui) -> BoardColors {
    let v = ui.visuals();
    let accent = v.selection.bg_fill;
    let warn =
        crate::ui::models::theme_row_color(ui, "update_available").unwrap_or(v.warn_fg_color);
    let green = crate::ui::models::theme_row_color(ui, "loaded").unwrap_or(v.text_color());
    let red = crate::ui::models::theme_row_color(ui, "dup_hash").unwrap_or(v.error_fg_color);
    BoardColors {
        text: v.strong_text_color(),
        weak: v.weak_text_color(),
        strong: v.strong_text_color(),
        accent,
        warn,
        green,
        red,
        muted: widgets::pane_border_color(ui),
        other: widgets::mix_color(v.weak_text_color(), widgets::page_fill(ui), 0.55),
        kv: accent,
    }
}

fn contrast_on(ui: &egui::Ui, bg: Color32) -> Color32 {
    let lum = |c: Color32| -> f32 {
        let f = |v: u8| -> f32 {
            let x = v as f32 / 255.0;
            if x <= 0.03928 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    };
    let t = &crate::ui::theme::current(ui).tokens;
    if lum(bg) > 0.42 {
        t.text.into()
    } else {
        t.on_accent.into()
    }
}

// ---------------------------------------------------------------------------
// Tab state
// ---------------------------------------------------------------------------

pub struct ModelSettingsTab {
    /// SSE `engine.model` this editor belongs to (reopen on model change).
    model_key: String,
    config_path: PathBuf,
    config_file_name: String,
    model_title: String,
    model_path: PathBuf,
    original: Map<String, Value>,
    draft: Map<String, Value>,
    context_text: String,
    preview: Option<ModelPlan>,
    preview_error: Option<String>,
    preview_rx: Option<Receiver<(u64, Result<ModelPlan, String>)>>,
    serial: u64,
    preview_due_at: Option<Instant>,
    validation_error: String,
    save_error: String,
    status: Option<(String, Instant)>,
    saving: bool,
    running: bool,
    available: bool,
    load_error: String,
    vision_supported: bool,
    /// Model limit from the engine's official registry (`maxContext`); the
    /// plan's root `max_context` is the effective draft value, not the model's
    /// ceiling, so validation and the quick chips must use this instead.
    model_max_context: u64,
    /// Registry says the model is dense (card-mode default `split`).
    catalog_dense: bool,
    engine_bin: Option<PathBuf>,
    engine_work_dir: Option<PathBuf>,
    menus: HashMap<String, bool>,
    /// Save asks the Models page to restart the engine (and reload the model);
    /// the footer toggle «Reload» controls it when the engine is running.
    reload_after_save: bool,
    restart_requested: bool,
    /// True while the Models page's restart/reload worker is in flight.
    restart_busy: bool,
}

impl ModelSettingsTab {
    /// Open the editor for the model loaded in the engine (SSE model name).
    /// Reads the engine config once; failures leave `available = false` with
    /// the error shown in place of the form.
    pub fn open(shared: &Shared, model_name: &str) -> Self {
        let cfg = shared.config();
        let config_path = crate::engine::resolve_basalt_config_path(&cfg, &shared.sudo)
            .unwrap_or_else(|| PathBuf::from("basalt_config.json"));
        let config_file_name = config_path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "basalt_config.json".to_string());
        let mut tab = Self {
            model_key: model_name.trim().to_string(),
            config_path: config_path.clone(),
            config_file_name,
            model_title: model_name.trim().to_string(),
            model_path: PathBuf::new(),
            original: Map::new(),
            draft: Map::new(),
            context_text: String::new(),
            preview: None,
            preview_error: None,
            preview_rx: None,
            serial: 0,
            preview_due_at: None,
            validation_error: String::new(),
            save_error: String::new(),
            status: None,
            saving: false,
            running: true,
            available: false,
            load_error: String::new(),
            vision_supported: false,
            model_max_context: 0,
            catalog_dense: false,
            engine_bin: None,
            engine_work_dir: None,
            menus: HashMap::new(),
            reload_after_save: true,
            restart_requested: false,
            restart_busy: false,
        };
        let (raw, err) = shared.sudo.read_text_file(&config_path);
        if !err.is_empty() && raw.trim().is_empty() {
            tab.load_error = err;
            return tab;
        }
        let parsed: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                let err_s = e.to_string();
                tab.load_error = i18n::tr_f(
                    "The config could not be read: {error}",
                    &[("error", err_s.as_str())],
                );
                return tab;
            }
        };
        let map = parsed.as_object().cloned().unwrap_or_default();
        let Some(idx) = find_model_entry_index(&map, model_name) else {
            tab.load_error = i18n::tr("Model settings unavailable");
            return tab;
        };
        let Some(entry) = map
            .get("models")
            .and_then(|v| v.as_array())
            .and_then(|a| a.get(idx))
            .and_then(|v| v.as_object())
            .cloned()
        else {
            tab.load_error = i18n::tr("Model settings unavailable");
            return tab;
        };
        let model_path = entry
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if model_path.is_empty() {
            tab.load_error = i18n::tr("Model settings unavailable");
            return tab;
        }
        tab.model_path = PathBuf::from(&model_path);
        tab.model_title = entry
            .get("alias")
            .and_then(|v| v.as_str())
            .unwrap_or(model_name)
            .to_string();
        tab.context_text = entry_context_text(&entry);
        tab.original = entry.clone();
        tab.draft = entry.clone();
        tab.vision_supported = entry
            .get("vision")
            .map(|v| !v.is_null() && v.as_str().map(|s| !s.is_empty()).unwrap_or(true))
            .unwrap_or(false);
        let (exe, wd) = crate::engine_diag::resolve_engine_binary(&cfg, &shared.sudo);
        tab.engine_bin = exe;
        tab.engine_work_dir = wd;
        // Official engine model registry: model ceiling, vision inputs, type.
        let registry = crate::gguf::load_engine_model_registry(&cfg.service, &shared.sudo);
        let stem = PathBuf::from(&model_path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let reg_entry = crate::gguf::engine_registry_entry(&registry, "", &tab.model_title, &stem);
        tab.model_max_context = reg_entry
            .get("maxContext")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        tab.catalog_dense = reg_entry.get("type").and_then(|v| v.as_str()) == Some("dense");
        let registry_vision = reg_entry
            .get("input")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .any(|x| matches!(x.as_str(), Some("image") | Some("video")))
            })
            .unwrap_or(false);
        tab.vision_supported |= registry_vision;
        tab.available = true;
        tab.preview_due_at = Some(Instant::now() + Duration::from_millis(40));
        tab
    }

    pub fn model_key(&self) -> &str {
        &self.model_key
    }

    pub fn take_restart_request(&mut self) -> bool {
        std::mem::take(&mut self.restart_requested)
    }

    /// Model alias of the edited entry (fallback reload target).
    pub fn model_title(&self) -> &str {
        &self.model_title
    }

    /// Disables Save/labels while the Models page restarts the engine.
    pub fn set_restart_busy(&mut self, busy: bool) {
        self.restart_busy = busy;
    }

    /// Test/branch helper: whether Save triggers the restart+reload.
    pub fn will_restart_on_save(&self) -> bool {
        self.running && self.reload_after_save
    }

    /// Test helper: flip the «Reload» switch like the footer toggle.
    pub fn set_reload_after_save(&mut self, on: bool) {
        self.reload_after_save = on;
    }

    /// Refresh the confirmation once the restart+reload worker succeeded.
    pub fn note_restart_finished(&mut self) {
        self.status = Some((i18n::tr("Saved model settings."), Instant::now()));
    }

    /// The engine behind the dashboard is running (the tab is only shown
    /// with a live dashboard); Save then offers a restart.
    pub fn set_running(&mut self, running: bool) {
        self.running = running;
    }

    /// Pending preview (due or running): animates the loading state.
    pub fn pending_preview(&self) -> bool {
        self.preview_rx.is_some() || self.preview_due_at.is_some()
    }

    /// The model's context ceiling: the official registry limit when known,
    /// otherwise the plan's own maximum (fallback for test/unregistered
    /// models).
    fn context_limit(&self) -> u64 {
        if self.model_max_context > 0 {
            self.model_max_context
        } else {
            self.preview.as_ref().map(|p| p.max_context).unwrap_or(0)
        }
    }

    fn validate_context(&mut self) {
        self.validation_error.clear();
        let max = self.context_limit();
        match validate_context_text(&self.context_text, max, &self.model_title) {
            Ok(Some(n)) => {
                self.draft.insert("max-context".into(), Value::from(n));
            }
            Ok(None) => {
                self.draft.insert("max-context".into(), Value::Null);
            }
            Err(e) => {
                self.validation_error = e;
            }
        }
    }

    fn schedule_preview(&mut self, ui: &Ui) {
        self.serial += 1;
        self.preview_due_at = Some(Instant::now() + Duration::from_millis(PREVIEW_DEBOUNCE_MS));
        ui.ctx().request_repaint_after(Duration::from_millis(60));
    }

    fn after_change(&mut self, ui: &Ui) {
        self.validate_context();
        if self.validation_error.is_empty() {
            self.schedule_preview(ui);
        } else {
            self.preview_due_at = None;
        }
    }

    /// Drain preview results and start the debounced next preview.
    pub fn poll(&mut self, ctx: &egui::Context, shared: &Shared) {
        if let Some((_, at)) = &self.status {
            if at.elapsed() >= Duration::from_secs(4) {
                self.status = None;
            }
        }
        if let Some(rx) = &self.preview_rx {
            match rx.try_recv() {
                Ok((serial, res)) => {
                    self.preview_rx = None;
                    if serial == self.serial {
                        match res {
                            Ok(plan) => self.apply_preview(plan),
                            Err(e) => {
                                self.preview_error = Some(if e.is_empty() {
                                    i18n::tr("No fit preview")
                                } else {
                                    e
                                });
                            }
                        }
                    }
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(250)),
                Err(TryRecvError::Disconnected) => {
                    self.preview_rx = None;
                }
            }
        }
        if self.available && !self.saving && self.preview_rx.is_none() {
            if let Some(due) = self.preview_due_at {
                let now = Instant::now();
                if now >= due {
                    self.preview_due_at = None;
                    self.start_preview(shared);
                } else {
                    ctx.request_repaint_after(due.saturating_duration_since(now));
                }
            }
        }
        if self.pending_preview() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
    }

    fn apply_preview(&mut self, plan: ModelPlan) {
        if !plan.arch.is_empty() {
            self.vision_supported |= crate::gguf::arch_vision_supported(&plan.arch);
        }
        self.preview_error = None;
        self.preview = Some(plan);
        self.validate_context();
    }

    fn start_preview(&mut self, shared: &Shared) {
        let Some(exe) = self.engine_bin.clone() else {
            self.preview_error = Some("engine binary not found".to_string());
            return;
        };
        let wd = self.engine_work_dir.clone();
        let model_path = self.model_path.to_string_lossy().into_owned();
        let entry = self.draft.clone();
        let serial = self.serial;
        let cfg = shared.config();
        let bin = self.engine_bin.clone();
        let rt = shared.rt.clone();
        let (tx, rx) = channel();
        self.preview_rx = Some(rx);
        rt.spawn(async move {
            let reclaim = tokio::task::spawn_blocking(move || {
                let r = crate::model_plan::engine_reclaim_flag(&cfg, bin.as_deref(), true);
                r
            })
            .await
            .unwrap_or(None);
            let res = crate::model_plan::run_model_plan_with_bin(
                &exe,
                wd.as_deref(),
                &model_path,
                &entry,
                reclaim.as_deref(),
            )
            .await;
            let _ = tx.send((serial, res));
        });
    }

    fn save(&mut self, shared: &Shared) -> bool {
        self.save_error.clear();
        self.validate_context();
        if !self.validation_error.is_empty() {
            return false;
        }
        let (raw, err) = shared.sudo.read_text_file(&self.config_path);
        if !err.is_empty() && raw.trim().is_empty() {
            self.save_error = err;
            return false;
        }
        let updated = match crate::model_config::apply_model_entry_change(
            &raw,
            &self.original,
            &self.draft,
        ) {
            Ok(t) => t,
            Err(e) => {
                self.save_error = e;
                return false;
            }
        };
        let werr = shared
            .sudo
            .write_text_file_if_changed(&self.config_path, &updated);
        if !werr.is_empty() {
            self.save_error = werr;
            return false;
        }
        self.original = self.draft.clone();
        self.status = Some((i18n::tr("Saved model settings."), Instant::now()));
        if self.will_restart_on_save() {
            self.restart_requested = true;
        }
        true
    }

    // -----------------------------------------------------------------------
    // Rendering
    // -----------------------------------------------------------------------

    pub fn render(&mut self, ui: &mut Ui, shared: &Shared) {
        if !self.available {
            ui.add_space(8.0);
            ui.label(
                RichText::new(if self.load_error.is_empty() {
                    i18n::tr("Model settings unavailable")
                } else {
                    self.load_error.clone()
                })
                .color(ui.visuals().error_fg_color),
            );
            return;
        }
        let col = colors(ui);
        // Header: model name, config file, running state.
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(RichText::new(self.model_title.as_str()).size(17.0).strong());
                ui.label(
                    RichText::new(self.config_file_name.as_str())
                        .size(11.0)
                        .weak(),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(if self.running {
                        i18n::tr("Running")
                    } else {
                        i18n::tr("Stopped")
                    })
                    .size(11.5)
                    .weak(),
                );
                let (dot, _) = ui.allocate_exact_size(vec2(9.0, 9.0), Sense::hover());
                ui.painter().circle_filled(
                    dot.center(),
                    4.0,
                    if self.running { col.green } else { col.muted },
                );
            });
        });
        ui.add_space(8.0);
        let body_max = (ui.available_height() - 44.0).max(40.0);
        // Scroll ONLY when the content really exceeds the pane: default
        // `VisibleWhenNeeded` hides the bar when everything fits (user report
        // 28.12.2026: the always-visible bar appeared with no need to scroll),
        // and shrinking the height to the content removes the dead empty band
        // between the plan and the pinned footer.
        egui::ScrollArea::vertical()
            .id_salt("model_settings_body")
            .max_height(body_max)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                self.render_body(ui);
            });
        // Pin the footer to the bottom of the tab pane; the scroll area above
        // shrinks to the content when it is shorter.
        ui.with_layout(egui::Layout::bottom_up(Align::LEFT), |ui| {
            self.render_footer(ui, shared);
        });
    }

    fn render_body(&mut self, ui: &mut Ui) {
        let avail_w = ui.available_width();
        if avail_w >= 820.0 {
            let form_w = (avail_w * 0.38).clamp(FORM_MIN_W, FORM_MAX_W);
            let right_w = (avail_w - form_w - 22.0).max(180.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 22.0;
                ui.vertical(|ui| {
                    ui.set_width(form_w);
                    self.render_form(ui);
                });
                ui.vertical(|ui| {
                    ui.set_width(right_w);
                    self.render_plan(ui);
                });
            });
        } else {
            self.render_form(ui);
            ui.add_space(12.0);
            self.render_plan(ui);
        }
    }

    fn render_form(&mut self, ui: &mut Ui) {
        let col = colors(ui);
        ui.spacing_mut().item_spacing.y = 8.0;
        let max_ctx = self.context_limit();

        caption(ui, &i18n::tr("Context"), col.weak);
        let changed = context_field(ui, &mut self.context_text, max_ctx, &col);
        if changed {
            self.after_change(ui);
        }
        let current_ctx = self.context_text.trim().parse::<u64>().ok();
        let mut picked_ctx: Option<u64> = None;
        let chip_text = col.text;
        let chip_weak = col.weak;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            ui.spacing_mut().item_spacing.y = 4.0;
            for n in [131072u64, 262144, 524288, 1048576] {
                if max_ctx > 0 && n > max_ctx {
                    continue;
                }
                let label = format_context(n);
                if quick_chip(
                    ui,
                    &label,
                    current_ctx == Some(n),
                    col.accent,
                    chip_text,
                    chip_weak,
                ) {
                    picked_ctx = Some(n);
                }
            }
        });
        if let Some(n) = picked_ctx {
            self.context_text = n.to_string();
            self.after_change(ui);
        }
        ui.add_space(6.0);

        // KV cache
        caption(ui, &i18n::tr("KV cache"), col.weak);
        let cur_kv = draft_str(&self.draft, "kv").to_string();
        let items = kv_items(self.preview.as_ref(), &cur_kv);
        let open = self.menus.entry("kv".to_string()).or_insert(false);
        if let Some(v) = select_field(ui, &items, &cur_kv, open, &col) {
            if v.is_empty() {
                self.draft.insert("kv".into(), Value::Null);
            } else {
                self.draft.insert("kv".into(), Value::from(v));
            }
            self.after_change(ui);
        }
        ui.add_space(6.0);

        // Vision (only if the model supports it or the entry carries it)
        let has_vision_entry = self
            .draft
            .get("vision")
            .map(|v| !v.is_null())
            .unwrap_or(false);
        if self.vision_supported || has_vision_entry {
            let on = draft_str(&self.draft, "vision") != "off"
                && !draft_str(&self.draft, "vision").is_empty();
            let hint = if on { i18n::tr("On") } else { i18n::tr("Off") };
            if toggle_row(ui, &i18n::tr("Vision"), &hint, on, &col) {
                self.draft.insert(
                    "vision".into(),
                    Value::from(if on { "off" } else { "dynamic" }),
                );
                self.after_change(ui);
            }
            ui.add_space(4.0);
        }

        // Preallocate (KV pool switch)
        let pool_avail = self.preview.as_ref().map(|p| p.pool).unwrap_or(false)
            || draft_str(&self.draft, "kv-pool") == "full";
        if pool_avail {
            let on = draft_str(&self.draft, "kv-pool") == "full";
            let hint = if on {
                i18n::tr("Full context held")
            } else {
                i18n::tr("Grows as used")
            };
            if toggle_row(ui, &i18n::tr("Preallocate"), &hint, on, &col) {
                if on {
                    self.draft.insert("kv-pool".into(), Value::Null);
                } else {
                    self.draft.insert("kv-pool".into(), Value::from("full"));
                }
                self.after_change(ui);
            }
            ui.add_space(4.0);
        }

        // N-gram table (PLE)
        let ple_avail = self
            .preview
            .as_ref()
            .map(|p| !p.host.ple_mode.is_empty())
            .unwrap_or(false)
            || !draft_str(&self.draft, "ple-io").is_empty();
        if ple_avail {
            caption(ui, &i18n::tr("N-gram table"), col.weak);
            let cur_ple = draft_str(&self.draft, "ple-io").to_string();
            let items = ple_items();
            let open = self.menus.entry("ple".to_string()).or_insert(false);
            if let Some(v) = select_field(ui, &items, &cur_ple, open, &col) {
                if v.is_empty() {
                    self.draft.insert("ple-io".into(), Value::Null);
                } else {
                    self.draft.insert("ple-io".into(), Value::from(v));
                }
                self.after_change(ui);
            }
            ui.add_space(4.0);
        }

        // Multi-GPU cards + card mode (only when >1 visible card)
        let cards: Vec<(u32, String)> = self
            .preview
            .as_ref()
            .map(|p| {
                p.visible_cards
                    .iter()
                    .map(|c| (c.visible, c.name.clone()))
                    .collect()
            })
            .unwrap_or_default();
        if cards.len() > 1 {
            caption(ui, &i18n::tr("Cards"), col.weak);
            let current = draft_str(&self.draft, "gpu").to_string();
            let selected = selected_gpus(&current, &cards);
            let mut toggled: Option<u32> = None;
            for (idx, name) in &cards {
                let on = selected.contains(idx);
                let shown = name
                    .trim_start_matches("NVIDIA ")
                    .trim_start_matches("GeForce ");
                let label = format!("{idx} · {shown}");
                if toggle_row(ui, &label, "", on, &col) {
                    toggled = Some(*idx);
                }
            }
            if let Some(idx) = toggled {
                let ids: Vec<u32> = cards.iter().map(|(i, _)| *i).collect();
                let before = selected.len();
                let next = toggle_gpu_selection(&current, &ids, idx);
                let after = selected_gpus(&next, &cards).len();
                self.draft.insert("gpu".into(), Value::from(next));
                // Desktop parity: one card clears the card mode; picking a
                // second card seeds the default mode (split for dense models,
                // peer for MoE like the expert-overflow default).
                if after <= 1 {
                    self.draft.insert("gpu-mode".into(), Value::Null);
                } else if before <= 1 {
                    let dense = self.catalog_dense
                        || self
                            .preview
                            .as_ref()
                            .map(|p| p.experts_total == 0)
                            .unwrap_or(false);
                    self.draft.insert(
                        "gpu-mode".into(),
                        Value::from(if dense { "split" } else { "peer" }),
                    );
                }
                self.after_change(ui);
            }
            ui.add_space(4.0);
            // Card mode applies only when more than one card is selected (the
            // desktop hides it for a single card).
            let picked_n = {
                let cur = draft_str(&self.draft, "gpu");
                selected_gpus(cur, &cards).len().min(cards.len())
            };
            if picked_n > 1 {
                caption(ui, &i18n::tr("Card mode"), col.weak);
                let cur_mode = draft_str(&self.draft, "gpu-mode").to_string();
                let items = mode_items(self.preview.as_ref(), picked_n);
                let open = self.menus.entry("mode".to_string()).or_insert(false);
                if let Some(v) = select_field(ui, &items, &cur_mode, open, &col) {
                    if v.is_empty() {
                        self.draft.insert("gpu-mode".into(), Value::Null);
                    } else {
                        self.draft.insert("gpu-mode".into(), Value::from(v));
                    }
                    self.after_change(ui);
                }
            }
        }
    }

    fn render_plan(&self, ui: &mut Ui) {
        let bg = widgets::pane_fill(ui);
        egui::Frame::new()
            .fill(bg)
            .corner_radius(CornerRadius::same(widgets::CORNER_R as u8))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let col = colors(ui);
                let pending = self.pending_preview();
                let Some(plan) = self.preview.as_ref() else {
                    if let Some(err) = &self.preview_error {
                        plan_error(ui, err, &col);
                    } else if pending {
                        ui.label(
                            RichText::new(i18n::tr("Measuring on your hardware"))
                                .size(13.0)
                                .weak(),
                        );
                    }
                    return;
                };
                if !plan.memory_ok {
                    if !plan.error.is_empty() {
                        plan_error(ui, &plan.error, &col);
                    } else if !plan.why.is_empty() {
                        plan_error(ui, &plan.why, &col);
                    } else {
                        ui.label(RichText::new(i18n::tr("No fit preview")).size(13.0).weak());
                    }
                    return;
                }
                // Verdict head
                let verdict = plan_verdict(plan, &col);
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 4.5, verdict.color);
                    ui.label(RichText::new(verdict.title.as_str()).size(14.5).strong());
                    if pending {
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(i18n::tr("Measuring on your hardware"))
                                    .size(11.0)
                                    .weak(),
                            );
                        });
                    }
                });
                if !verdict.detail.is_empty() {
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.add_space(19.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(verdict.detail.as_str()).size(12.0).weak(),
                            )
                            .wrap(),
                        );
                    });
                }
                ui.add_space(10.0);
                // Per-card meters
                for c in &plan.cards {
                    let name = plan
                        .visible_cards
                        .iter()
                        .find(|v| v.visible == c.visible)
                        .map(|v| v.name.as_str())
                        .unwrap_or("");
                    let heading = if name.is_empty() {
                        format!("{} · {}", c.visible, c.role)
                    } else {
                        format!("{} · {}", c.visible, name)
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(heading).size(13.0));
                        let total_s = fmt_f64_number(c.total / (1024.0 * 1024.0 * 1024.0));
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} {} {}",
                                    fmt_f64_number(c.used / (1024.0 * 1024.0 * 1024.0)),
                                    i18n::tr("GiB"),
                                    i18n::tr_f("of {total} GiB", &[("total", total_s.as_str())])
                                ))
                                .size(11.5)
                                .weak(),
                            );
                        });
                    });
                    ui.add_space(3.0);
                    let parts = card_parts(c, &col);
                    memory_bar(ui, &parts, c.total as f32);
                    ui.add_space(4.0);
                    bar_legend(ui, &parts, &col);
                    ui.add_space(10.0);
                }
                // System RAM meter
                if plan.host.total > 0.0 || plan.host.expert_bytes > 0.0 || plan.host.experts > 0 {
                    let need = plan
                        .host
                        .total
                        .max(plan.host.expert_bytes + plan.host.pinned);
                    let need_s = format_mem(need);
                    let free_s = format_mem(plan.host.available);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(i18n::tr("System RAM")).size(13.0));
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(i18n::tr_f(
                                    "needs {need} · {free} free",
                                    &[("need", need_s.as_str()), ("free", free_s.as_str())],
                                ))
                                .size(11.5)
                                .weak(),
                            );
                        });
                    });
                    ui.add_space(3.0);
                    let mut parts = Vec::new();
                    let experts = plan.host.expert_bytes.max(0.0) as f32;
                    let ple = plan.host.ple.max(0.0) as f32;
                    let pinned = plan.host.pinned.max(0.0) as f32;
                    if experts > 0.0 {
                        parts.push(BarPart {
                            label: i18n::tr("Experts"),
                            bytes: experts,
                            color: col.warn,
                        });
                    }
                    if ple > 0.0 {
                        parts.push(BarPart {
                            label: i18n::tr("N-gram table"),
                            bytes: ple,
                            color: col.accent,
                        });
                    }
                    if pinned > 0.0 {
                        parts.push(BarPart {
                            label: i18n::tr("Buffers"),
                            bytes: pinned,
                            color: col.muted,
                        });
                    }
                    let sum: f32 = parts.iter().map(|p| p.bytes).sum();
                    memory_bar(ui, &parts, sum.max(1.0));
                    ui.add_space(4.0);
                    bar_legend(ui, &parts, &col);
                }
                // Max context note (only when the plan can start)
                if plan.verdict != "no" {
                    if let Some(lc) = plan.largest_context.get(&plan.kv_used) {
                        if lc.starts > 0 {
                            let ctx_s = fmt_ctx_arg(lc.starts);
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new(i18n::tr_f(
                                    "Max context {ctx}",
                                    &[("ctx", ctx_s.as_str())],
                                ))
                                .size(12.0)
                                .weak(),
                            );
                        }
                    }
                }
            });
    }

    fn render_footer(&mut self, ui: &mut Ui, shared: &Shared) {
        let col = colors(ui);
        let valid = self.validation_error.is_empty();
        // Always «Save»: the restart/reload choice is an explicit toggle left
        // of the button (user request 28.12.2026: «кнопка сохранить и
        // перегрузить должна называться сохранить, а рядом левее — опция с
        // чекбоксом в виде выключателя, перегрузить»; Cancel removed).
        let save_label = i18n::tr("Save");
        let save_w = 92.0;
        let reload_label = i18n::tr("Reload");
        let label_w = ui.ctx().fonts_mut(|f| {
            f.layout_no_wrap(reload_label.clone(), FontId::proportional(13.0), col.text)
                .size()
                .x
        });
        let sw_w = 36.0;
        let sw_h = 18.0;
        let sw_gap = 8.0;
        let toggle_w = label_w + sw_gap + sw_w + 6.0;
        let gap = 14.0;
        let msg: Option<(String, Color32)> = if !self.save_error.is_empty() {
            Some((self.save_error.clone(), col.red))
        } else if !self.validation_error.is_empty() {
            Some((self.validation_error.clone(), col.red))
        } else if self.restart_busy {
            Some((i18n::tr("Restarting…"), col.accent))
        } else if let Some((txt, _)) = &self.status {
            Some((txt.clone(), col.green))
        } else {
            None
        };
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
        let save_rect = Rect::from_min_size(
            pos2(row.right() - save_w, row.top()),
            vec2(save_w, row.height()),
        );
        let toggle_rect = Rect::from_min_size(
            pos2(save_rect.left() - gap - toggle_w, row.top()),
            vec2(toggle_w, row.height()),
        );
        let text_rect = Rect::from_min_max(
            row.left_top(),
            pos2(toggle_rect.left().max(row.left()), row.bottom()),
        );
        let mut text_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(text_rect)
                .layout(egui::Layout::left_to_right(Align::Center)),
        );
        if let Some((m, color)) = msg {
            text_ui.add(egui::Label::new(RichText::new(m).size(12.5).color(color)).wrap());
        }

        // «Reload» switch beside Save. Active only while the engine runs; on
        // when the user wants Save to restart the engine and reload the model.
        let toggle_enabled = self.running && !self.saving && !self.restart_busy;
        let toggle_on = self.running && self.reload_after_save;
        let toggle_resp = ui.interact(
            toggle_rect,
            ui.make_persistent_id("ms_reload_toggle"),
            Sense::click(),
        );
        if toggle_enabled && toggle_resp.hovered() {
            ui.painter().rect_filled(
                toggle_rect.shrink2(vec2(2.0, 4.0)),
                CornerRadius::same(4),
                ui.visuals().widgets.hovered.bg_fill,
            );
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let p = ui.painter().with_clip_rect(toggle_rect);
        let label_color = if toggle_enabled { col.text } else { col.weak };
        let tg = ui.ctx().fonts_mut(|f| {
            f.layout_no_wrap(
                reload_label.clone(),
                FontId::proportional(13.0),
                label_color,
            )
        });
        p.galley(
            pos2(
                toggle_rect.left() + 2.0,
                toggle_rect.center().y - tg.size().y * 0.5,
            ),
            tg.clone(),
            label_color,
        );
        let track_rect = Rect::from_min_size(
            pos2(
                toggle_rect.right() - sw_w,
                toggle_rect.center().y - sw_h * 0.5,
            ),
            vec2(sw_w, sw_h),
        );
        let track_color = if !toggle_enabled {
            col.muted
        } else if toggle_on {
            col.accent
        } else {
            ui.visuals().widgets.inactive.bg_fill
        };
        p.rect_filled(track_rect, CornerRadius::same(9), track_color);
        let kr = 7.0;
        let kx = if toggle_on {
            track_rect.right() - kr - 2.0
        } else {
            track_rect.left() + kr + 2.0
        };
        p.circle_filled(pos2(kx, track_rect.center().y), kr, col.strong);
        if toggle_enabled && toggle_resp.clicked() {
            self.reload_after_save = !self.reload_after_save;
            ui.ctx().request_repaint();
        }

        let mut save_clicked = false;
        let mut btn_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(save_rect)
                .layout(egui::Layout::left_to_right(Align::Center)),
        );
        if settings_button(
            &mut btn_ui,
            &save_label,
            true,
            valid && !self.saving && !self.restart_busy,
            save_w,
            &col,
        ) {
            save_clicked = true;
        }
        if save_clicked {
            let _ = self.save(shared);
            ui.ctx().request_repaint();
        }
    }
}

struct PlanVerdict {
    title: String,
    detail: String,
    color: Color32,
}

fn plan_verdict(plan: &ModelPlan, col: &BoardColors) -> PlanVerdict {
    match plan.verdict.as_str() {
        "no" => {
            let short = plan
                .cards
                .iter()
                .map(|c| c.used + c.reserve - c.free)
                .fold(0.0_f64, f64::max);
            let shortage = if short > 0.0 {
                short
            } else {
                (plan.host.total - plan.host.available).max(0.0)
            };
            PlanVerdict {
                title: i18n::tr("Doesn't fit"),
                detail: if shortage > 0.0 {
                    let size_s = format_mem(shortage);
                    i18n::tr_f("Short {size}", &[("size", size_s.as_str())])
                } else {
                    String::new()
                },
                color: col.red,
            }
        }
        "ram" => PlanVerdict {
            title: i18n::tr("Experts in RAM"),
            detail: experts_in_vram_detail(plan),
            color: col.warn,
        },
        "fits" => PlanVerdict {
            title: i18n::tr("Fits on the cards"),
            detail: i18n::tr("All VRAM"),
            color: col.green,
        },
        _ => PlanVerdict {
            title: i18n::tr("No fit preview"),
            detail: plan.why.clone(),
            color: col.weak,
        },
    }
}

/// «21% in VRAM» / «12% in VRAM · 4% when the context is full» (desktop's
/// `experts_in_vram`), measured over the model's experts held by the cards.
fn experts_in_vram_detail(plan: &ModelPlan) -> String {
    let total = plan.experts_total.max(1) as f64;
    let share = |key: fn(&crate::model_plan::PlanDevice) -> u64| -> u64 {
        let held: f64 = plan.cards.iter().map(|c| key(c) as f64).sum();
        ((100.0 * held / total).min(100.0)).round() as u64
    };
    let now = share(|c| c.experts_count);
    let full = share(|c| c.experts_full);
    if full < now {
        let now_s = now.to_string();
        let full_s = full.to_string();
        i18n::tr_f(
            "{now}% in VRAM · {full}% when the context is full",
            &[("now", now_s.as_str()), ("full", full_s.as_str())],
        )
    } else {
        let pct_s = now.to_string();
        i18n::tr_f("{pct}% in VRAM", &[("pct", pct_s.as_str())])
    }
}

fn plan_error(ui: &mut Ui, text: &str, col: &BoardColors) {
    ui.label(
        RichText::new(i18n::tr("Can't start like this"))
            .size(14.0)
            .color(col.red)
            .strong(),
    );
    ui.add_space(2.0);
    ui.add(egui::Label::new(RichText::new(text).size(12.0).weak()).wrap());
}

fn card_parts(c: &PlanDevice, col: &BoardColors) -> Vec<BarPart> {
    let b = |v: f64| v.max(0.0) as f32;
    let mut parts = Vec::new();
    let model = b(c.weights);
    let kv = b(c.kv_bytes);
    let work = b(c.workspace + c.runtime + c.vision);
    let experts = b(c.experts_bytes);
    let kept = b(c.reserve);
    let sum = model + kv + work + experts + kept;
    let total = c.total.max(sum as f64);
    // Memory the plan doesn't account for: other apps and the unreclaimed
    // part of the card (the free remainder stays dark in the track).
    let other = (total - c.free.max(0.0) - sum as f64).max(0.0) as f32;
    if other > 0.0 {
        parts.push(BarPart {
            label: i18n::tr("Other apps"),
            bytes: other,
            color: col.other,
        });
    }
    if model > 0.0 {
        parts.push(BarPart {
            label: i18n::tr("Model"),
            bytes: model,
            color: col.strong,
        });
    }
    if kv > 0.0 {
        parts.push(BarPart {
            label: i18n::tr("KV"),
            bytes: kv,
            color: col.kv,
        });
    }
    if work > 0.0 {
        parts.push(BarPart {
            label: i18n::tr("Workspace"),
            bytes: work,
            color: col.muted,
        });
    }
    if experts > 0.0 {
        parts.push(BarPart {
            label: i18n::tr("Experts"),
            bytes: experts,
            color: col.warn,
        });
    }
    if kept > 0.0 {
        parts.push(BarPart {
            label: i18n::tr("Kept free"),
            bytes: kept,
            color: col.weak,
        });
    }
    parts
}

fn memory_bar(ui: &mut Ui, parts: &[BarPart], total: f32) {
    let h = 8.0;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let bg = widgets::header_fill(ui);
    ui.painter().rect_filled(rect, CornerRadius::same(4), bg);
    if parts.is_empty() {
        return;
    }
    let total = total.max(
        parts
            .iter()
            .map(|p| p.bytes)
            .fold(0.0_f32, f32::max)
            .max(1.0),
    );
    let mut x = rect.left();
    let clip = ui.painter().with_clip_rect(rect);
    for p in parts {
        let w = (p.bytes / total * rect.width()).clamp(0.0, rect.width());
        if w <= 0.0 {
            continue;
        }
        let seg = Rect::from_min_size(pos2(x, rect.top()), vec2(w, rect.height()));
        clip.rect_filled(seg, 0, p.color);
        x += w;
        if x >= rect.right() {
            break;
        }
    }
}

fn bar_legend(ui: &mut Ui, parts: &[BarPart], col: &BoardColors) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        ui.spacing_mut().item_spacing.y = 2.0;
        for p in parts {
            if p.label.is_empty() {
                continue;
            }
            let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(2), p.color);
            let text = format!("{} {}", p.label, format_mem(p.bytes as f64));
            ui.label(RichText::new(text).size(11.0).weak().color(col.weak));
        }
    });
}

// ---------------------------------------------------------------------------
// Small controls
// ---------------------------------------------------------------------------

fn caption(ui: &mut Ui, text: &str, color: Color32) {
    ui.label(RichText::new(text).size(11.0).color(color).weak());
}

/// Context field: one composite boxed line with the numeric input on the
/// left and the model's maximum on the right (like basalt-desktop's
/// `ms-context` field). No inner frame around the input (user report
/// 28.12.2026: «зачем в рамке??? и равнение из-за этого кривое»): egui's
/// default TextEdit frame drew a rounded border around only the left half,
/// and its 8 px padding indented the value relative to every other field.
/// The frameless zero-margin edit starts 10 px in like the select labels;
/// the max caption's right edge sits 26 px from the field's right edge so it
/// lines up with the select hints before their chevrons.
fn context_field(ui: &mut Ui, text: &mut String, max_ctx: u64, col: &BoardColors) -> bool {
    let (rect, hover_resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), FIELD_H + 4.0), Sense::hover());
    let fill = ui.visuals().extreme_bg_color;
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let max_txt = if max_ctx > 0 {
        format!("{} {}", i18n::tr("Max"), fmt_ctx_arg(max_ctx))
    } else {
        String::new()
    };
    let max_w = if max_txt.is_empty() {
        0.0
    } else {
        ui.ctx().fonts_mut(|f| {
            f.layout_no_wrap(max_txt.clone(), FontId::proportional(11.0), col.weak)
                .size()
                .x
        })
    };
    let right_pad = if max_txt.is_empty() { 10.0 } else { 26.0 };
    let gap = if max_txt.is_empty() { 0.0 } else { 12.0 };
    let field_w = (rect.width() - 10.0 - right_pad - max_w - gap).max(60.0);
    let inner_rect = Rect::from_min_size(
        pos2(rect.left() + 10.0, rect.top() + 2.0),
        vec2(
            (rect.width() - 10.0 - right_pad).max(40.0),
            rect.height() - 4.0,
        ),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner_rect)
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    let frameless = egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .inner_margin(Margin::ZERO);
    let resp = child.add_sized(
        vec2(field_w, FIELD_H - 4.0),
        widgets::text_field(text).frame(frameless),
    );
    // Accent hover/focus belongs to the WHOLE composite field, not only to
    // the frameless inner edit (user request 31.12.2026).
    let active = resp.has_focus() || hover_resp.is_pointer_button_down_on();
    let outer_hovered = hover_resp.hovered() || ui.rect_contains_pointer(rect);
    if outer_hovered || active {
        ui.painter().rect(
            rect,
            CornerRadius::same(6),
            Color32::TRANSPARENT,
            Stroke::new(if active { 1.5 } else { 1.0 }, col.accent),
            egui::StrokeKind::Inside,
        );
    }
    if !max_txt.is_empty() {
        // Same right inset (26 px) as the select fields' hints, so the
        // right column lines up across Context / KV / N-gram / Card mode.
        ui.painter().text(
            pos2(rect.right() - 26.0, rect.center().y),
            Align2::RIGHT_CENTER,
            max_txt,
            FontId::proportional(11.0),
            col.weak,
        );
    }
    resp.changed()
}

fn quick_chip(
    ui: &mut Ui,
    label: &str,
    selected: bool,
    accent: Color32,
    text: Color32,
    weak: Color32,
) -> bool {
    let font = FontId::proportional(12.0);
    let color = if selected { text } else { weak };
    let galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(label.to_string(), font.clone(), color));
    let w = 12.0 + galley.size().x + 2.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 20.0), Sense::click());
    let cx = rect.left() + 6.0;
    let cy = rect.center().y;
    let hex_r = 4.5;
    let mut pts = Vec::new();
    for k in 0..6 {
        let a = std::f32::consts::PI / 3.0 * k as f32 - std::f32::consts::PI / 2.0;
        pts.push(pos2(cx + hex_r * a.cos(), cy + hex_r * a.sin()));
    }
    if selected {
        ui.painter().add(egui::Shape::convex_polygon(
            pts.clone(),
            accent,
            Stroke::NONE,
        ));
    } else {
        let hover = resp.hovered();
        ui.painter().add(egui::Shape::closed_line(
            pts,
            Stroke::new(1.0, if hover { accent } else { weak }),
        ));
    }
    ui.painter().galley(
        pos2(rect.left() + 12.0, cy - galley.size().y * 0.5),
        galley,
        color,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.clicked()
}

/// Custom select field matching the editor screenshot: caption above is
/// outside; the field itself shows `label` left, `hint` weak at the right,
/// and a chevron; clicking opens the flat menu (`menu_item`).
fn select_field(
    ui: &mut Ui,
    items: &[SelectItem],
    selected: &str,
    open: &mut bool,
    col: &BoardColors,
) -> Option<String> {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), FIELD_H), Sense::click());
    let fill = {
        let base = ui.visuals().extreme_bg_color;
        if resp.hovered() {
            widgets::mix_color(base, ui.visuals().widgets.hovered.bg_fill, 0.18)
        } else {
            base
        }
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(6), fill);
    if resp.hovered() || *open {
        painter.rect(
            rect,
            CornerRadius::same(6),
            Color32::TRANSPARENT,
            Stroke::new(if *open { 1.5 } else { 1.0 }, col.accent),
            egui::StrokeKind::Inside,
        );
    }
    let sel = items
        .iter()
        .find(|i| i.value == selected)
        .or_else(|| items.first());
    let label = sel.map(|i| i.label.as_str()).unwrap_or("");
    let hint = sel.map(|i| i.hint.as_str()).unwrap_or("");
    painter.text(
        pos2(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        col.text,
    );
    if !hint.is_empty() {
        painter.text(
            pos2(rect.right() - 26.0, rect.center().y),
            Align2::RIGHT_CENTER,
            hint,
            FontId::proportional(11.0),
            col.weak,
        );
    }
    // chevron down at the right edge
    let ax = rect.right() - 15.0;
    let ay = rect.center().y - 2.0;
    painter.add(egui::Shape::line(
        vec![pos2(ax - 3.0, ay), pos2(ax, ay + 3.0), pos2(ax + 3.0, ay)],
        Stroke::new(1.3, col.weak),
    ));
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked() {
        *open = !*open;
    }
    let mut picked: Option<String> = None;
    egui::Popup::from_response(&resp)
        .open_bool(open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .layout(egui::Layout::top_down_justified(Align::Min))
        .show(|ui| {
            for item in items {
                let mark = if item.value == selected { "✓ " } else { "" };
                let label = format!("{mark}{}", item.label);
                if select_menu_item(ui, &label, &item.hint, item.enabled) {
                    picked = Some(item.value.clone());
                }
            }
        });
    if picked.is_some() {
        *open = false;
    }
    picked
}

/// One flat menu row of a select popup with the option's hint aligned to
/// the right, like the desktop editor's choice rows (user request 28.12.2026:
/// «по умолчанию должен виден быть параметр, какой выбирается по умолчанию»):
/// the Default row shows the KV format the engine picks by default (its
/// `hint`, e.g. `fp8`), and every format row shows its own hint.
fn select_menu_item(ui: &mut Ui, label: &str, hint: &str, enabled: bool) -> bool {
    let visuals = ui.visuals().clone();
    let body_font = egui::TextStyle::Body.resolve(ui.style());
    let hint_font = egui::FontId::proportional(11.0);
    let label_w = ui.ctx().fonts_mut(|f| {
        f.layout_no_wrap(label.to_string(), body_font.clone(), Color32::WHITE)
            .size()
            .x
    });
    let hint_w = if hint.is_empty() {
        0.0
    } else {
        ui.ctx().fonts_mut(|f| {
            f.layout_no_wrap(hint.to_string(), hint_font.clone(), Color32::WHITE)
                .size()
                .x
        })
    };
    let pad_x = 10.0;
    let gap = if hint_w > 0.0 { 16.0 } else { 0.0 };
    let w = label_w + hint_w + gap + 2.0 * pad_x;
    let (rect, resp) = ui.allocate_at_least(vec2(w, 24.0), Sense::click());
    if enabled && resp.hovered() {
        ui.painter()
            .rect_filled(rect, 2.0, visuals.widgets.hovered.bg_fill);
    }
    let color = if enabled {
        visuals.text_color()
    } else {
        visuals.weak_text_color()
    };
    ui.painter().text(
        pos2(rect.left() + pad_x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        body_font,
        color,
    );
    if !hint.is_empty() {
        ui.painter().text(
            pos2(rect.right() - pad_x, rect.center().y),
            Align2::RIGHT_CENTER,
            hint,
            hint_font,
            visuals.weak_text_color(),
        );
    }
    resp.clicked() && enabled
}

/// On/off switch row: bold title left, weak hint beside it, rounded switch on
/// the right; the whole row is clickable.
fn toggle_row(ui: &mut Ui, title: &str, hint: &str, on: bool, col: &BoardColors) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(6),
            Color32::from_white_alpha(if ui.visuals().dark_mode { 8 } else { 5 }),
        );
    }
    let tg = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(title.to_string(), FontId::proportional(14.0), col.text));
    ui.painter().galley(
        pos2(rect.left(), rect.center().y - tg.size().y * 0.5),
        tg.clone(),
        col.text,
    );
    let hx = rect.left() + tg.size().x + 10.0;
    if !hint.is_empty() {
        let hg = ui.ctx().fonts_mut(|f| {
            f.layout_no_wrap(hint.to_string(), FontId::proportional(11.0), col.weak)
        });
        ui.painter().galley(
            pos2(hx, rect.center().y - hg.size().y * 0.5),
            hg.clone(),
            col.weak,
        );
    }
    let sw_w = 36.0;
    let sw_h = 18.0;
    let tr = Rect::from_min_size(
        pos2(rect.right() - sw_w, rect.center().y - sw_h * 0.5),
        vec2(sw_w, sw_h),
    );
    let track = if on {
        col.accent
    } else {
        ui.visuals().widgets.inactive.bg_fill
    };
    ui.painter().rect_filled(tr, CornerRadius::same(9), track);
    let kr = 7.0;
    let kx = if on {
        tr.right() - kr - 2.0
    } else {
        tr.left() + kr + 2.0
    };
    ui.painter()
        .circle_filled(pos2(kx, tr.center().y), kr, col.strong);
    if resp.hovered() {
        ui.painter().rect(
            tr.expand(2.0),
            CornerRadius::same(11),
            Color32::TRANSPARENT,
            Stroke::new(1.0, col.accent),
            egui::StrokeKind::Inside,
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.clicked()
}

fn settings_button(
    ui: &mut Ui,
    label: &str,
    primary: bool,
    enabled: bool,
    width: f32,
    col: &BoardColors,
) -> bool {
    let fill = if primary && enabled {
        col.accent
    } else {
        ui.visuals().widgets.inactive.bg_fill
    };
    let text_color = if !enabled {
        col.weak
    } else if primary {
        contrast_on(ui, col.accent)
    } else {
        col.text
    };
    let btn = egui::Button::new(RichText::new(label).size(13.0).color(text_color).strong())
        .fill(fill)
        .stroke(Stroke::from((0.0, Color32::TRANSPARENT)))
        .corner_radius(CornerRadius::same(8))
        .min_size(vec2(width, 30.0));
    ui.add_enabled(enabled, btn).clicked()
}

fn selected_gpus(current: &str, cards: &[(u32, String)]) -> HashSet<u32> {
    let all: Vec<u32> = cards.iter().map(|(i, _)| *i).collect();
    let cur = current.trim();
    if cur == "all" || cur.is_empty() {
        if cur.is_empty() {
            // an unset gpu lets the engine pick the first card
            return all.iter().take(1).copied().collect();
        }
        return all.iter().copied().collect();
    }
    let mut out = HashSet::new();
    for part in cur.split(',') {
        if let Ok(n) = part.trim().parse::<u32>() {
            if all.contains(&n) {
                out.insert(n);
            }
        }
    }
    if out.is_empty() {
        out.extend(all.iter().take(1).copied());
    }
    out
}

fn toggle_gpu_selection(current: &str, ids: &[u32], click: u32) -> String {
    let cards: Vec<(u32, String)> = ids.iter().map(|i| (*i, String::new())).collect();
    let mut sel = selected_gpus(current, &cards);
    if sel.contains(&click) {
        if sel.len() > 1 {
            sel.remove(&click);
        }
    } else {
        sel.insert(click);
    }
    let mut ordered: Vec<u32> = ids.iter().copied().filter(|i| sel.contains(i)).collect();
    ordered.sort();
    if ordered.len() == ids.len() && ids.len() > 1 {
        "all".to_string()
    } else {
        ordered
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Pos2;

    #[test]
    fn format_context_matches_the_desktop_short_forms() {
        assert_eq!(format_context(131072), "128K");
        assert_eq!(format_context(262144), "256K");
        assert_eq!(format_context(1048576), "1M");
        assert_eq!(format_context(1572864), "1.5M");
        assert_eq!(format_context(4096), "4K");
    }

    #[test]
    fn context_validation_accepts_empty_and_rejects_short_or_too_long() {
        assert_eq!(validate_context_text("", 1048576, "M"), Ok(None));
        assert_eq!(
            validate_context_text(" 1048576 ", 1048576, "M"),
            Ok(Some(1048576))
        );
        assert!(validate_context_text("1023", 1048576, "M").is_err());
        assert!(validate_context_text("abc", 1048576, "M").is_err());
        let e = validate_context_text("2000000", 1048576, "Qwen4").unwrap_err();
        assert!(
            e.contains("Qwen4") && e.contains("1M"),
            "limit error must name model + max: {e}"
        );
        assert_eq!(validate_context_text("131072", 0, "M"), Ok(Some(131072)));
    }

    #[cfg(unix)]
    #[test]
    fn model_ceiling_comes_from_the_registry_not_the_plan_draft() {
        let dir = temp_dir("ceiling");
        let script = fake_engine(&dir, &sample_plan_value());
        let (_rt, shared, _cfg) = test_shared(&dir, &script, test_entry());
        let mut tab = ModelSettingsTab::open(&shared, "TestModel");
        wait_preview(&mut tab, &shared);
        tab.preview_due_at = None;
        tab.preview_rx = None;

        // `basalt --gpu-plan` reports the effective draft context in its root
        // `max_context` (here 524288), while the model ceiling from the engine
        // registry `maxContext` is 1048576. Validation, chips and the field
        // hint must follow the ceiling, not the draft value.
        tab.preview.as_mut().unwrap().max_context = 524288;
        tab.model_max_context = 1048576;
        assert_eq!(tab.context_limit(), 1048576);
        tab.context_text = "1048576".into();
        tab.validate_context();
        assert!(tab.validation_error.is_empty(), "{}", tab.validation_error);
        assert_eq!(tab.draft.get("max-context"), Some(&Value::from(1048576u64)));
        tab.context_text = "1048577".into();
        tab.validate_context();
        assert!(
            tab.validation_error.contains("1M") && tab.validation_error.contains("TestModel"),
            "{}",
            tab.validation_error
        );

        let ctx = egui::Context::default();
        tab.context_text = "1048576".into();
        tab.validate_context();
        let texts = rendered_texts(&ctx, &mut tab, &shared);
        assert!(
            texts.iter().any(|t| t == "1M"),
            "quick chips must offer 1M: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("Max 1M")),
            "context field hint must show the ceiling: {texts:?}"
        );

        // Unregistered model (registry miss): fall back to the plan maximum.
        tab.model_max_context = 0;
        assert_eq!(tab.context_limit(), 524288);
        tab.context_text = "1048576".into();
        tab.validate_context();
        assert!(
            tab.validation_error.contains("512K"),
            "{}",
            tab.validation_error
        );
    }

    #[test]
    fn kv_items_default_supported_current_and_hints() {
        let mut plan = ModelPlan::default();
        plan.kv.supported = vec!["fp16".into(), "int8".into(), "nvfp4".into(), "k8v5".into()];
        plan.kv.default_kv = "fp16".into();
        plan.kv.experimental = vec!["k8v5".into()];
        let items = kv_items(Some(&plan), "nvfp4");
        assert_eq!(items[0].value, "");
        assert_eq!(items[0].label, i18n::tr("Default"));
        assert_eq!(items[0].hint, "fp16");
        let hints: Vec<String> = items.iter().map(|i| i.hint.clone()).collect();
        assert!(hints.contains(&i18n::tr("Full precision")));
        assert!(hints.contains(&i18n::tr("Smallest")));
        assert!(hints.contains(&i18n::tr("Experimental")));
        // An old config format the plan does not name still appears (current).
        let old = kv_items(Some(&plan), "f32");
        assert!(old.iter().any(|i| i.value == "f32"));
        assert!(old.iter().any(|i| i.hint == i18n::tr("Largest")));
    }

    #[test]
    fn find_model_entry_indexed_by_alias_then_unique_prefix_or_stem() {
        let cfg: Map<String, Value> = serde_json::from_str::<Value>(
            r#"{"models":[
                {"alias":"Qwen4-35B-A3B","model":"/m/Qwen4-35B-A3B-NVFP4.basalt"},
                {"alias":"DeepSeek-V4.1-Flash-1214-iq1","model":"/m/DeepSeek-V4.1-Flash-1214-UD-IQ1_M.basalt"},
                {"alias":"DeepSeek-V4.1-Flash-1214","model":"/m/DeepSeek-V4.1-Flash-1214-01.basalt"}
            ]}"#,
        )
        .unwrap()
        .as_object()
        .unwrap()
        .clone();
        assert_eq!(
            find_model_entry_index(&cfg, "DeepSeek-V4.1-Flash-1214-iq1"),
            Some(1)
        );
        // Short SSE family name is ambiguous between two entries: better none
        // than editing the wrong alias.
        assert_eq!(find_model_entry_index(&cfg, "DeepSeek-V4.1-Flash"), None);
        assert_eq!(find_model_entry_index(&cfg, "Qwen4-35B-A3B"), Some(0));
        assert_eq!(find_model_entry_index(&cfg, "missing"), None);
        // Models page passes the row's file name (part 1 for packs): match by
        // the entry's `model` file name/stem.
        assert_eq!(
            find_model_entry_index(&cfg, "DeepSeek-V4.1-Flash-1214-UD-IQ1_M.basalt"),
            Some(1)
        );
        assert_eq!(
            find_model_entry_index(&cfg, "Qwen4-35B-A3B-NVFP4.basalt"),
            Some(0)
        );
        assert_eq!(
            find_model_entry_index(&cfg, "DeepSeek-V4.1-Flash-1214-UD-IQ1_M"),
            Some(1)
        );
    }

    #[test]
    fn select_popup_shows_each_choice_hint_including_the_default_kv() {
        // «По умолчанию» must reveal which KV format the engine picks by
        // default (user report 28.12.2026: the option row only read «Default»).
        let mut plan = ModelPlan::default();
        plan.kv.supported = vec!["fp8".into(), "fp16".into()];
        plan.kv.default_kv = "fp8".into();
        let items = kv_items(Some(&plan), "fp8");
        assert_eq!(items[0].label, i18n::tr("Default"));
        assert_eq!(items[0].hint, "fp8", "Default must name the concrete KV");
        assert_eq!(items[1].hint, i18n::tr("Compact"));

        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(420.0, 180.0)));
        let mut out = ctx.run_ui(input, |ui| {
            ui.vertical(|ui| {
                select_menu_item(ui, &i18n::tr("Default"), "fp8", true);
                select_menu_item(ui, "✓ fp8", &i18n::tr("Compact"), true);
            });
        });
        out.textures_delta.clear();
        let mut rows: Vec<(String, f32)> = Vec::new();
        fn gather(shape: &egui::Shape, out: &mut Vec<(String, f32)>) {
            match shape {
                egui::Shape::Text(t) => out.push((t.galley.text().to_string(), t.pos.x)),
                egui::Shape::Vec(v) => {
                    for s in v {
                        gather(s, out);
                    }
                }
                _ => {}
            }
        }
        for sh in &out.shapes {
            gather(&sh.shape, &mut rows);
        }
        let default_label = i18n::tr("Default");
        let label_x = rows
            .iter()
            .find(|r| r.0 == default_label)
            .unwrap_or_else(|| panic!("Default label missing: {rows:?}"))
            .1;
        let hint_x = rows
            .iter()
            .find(|r| r.0 == "fp8")
            .unwrap_or_else(|| panic!("Default KV hint missing from popup: {rows:?}"))
            .1;
        assert!(
            hint_x > label_x + 20.0,
            "the hint sits right-aligned behind the label: {label_x} vs {hint_x}"
        );
        assert!(
            rows.iter().any(|r| r.0 == i18n::tr("Compact")),
            "format hint missing: {rows:?}"
        );
    }

    #[test]
    fn gpu_selection_toggles_and_collapses_to_all() {
        let ids = [0u32, 1, 2];
        assert_eq!(toggle_gpu_selection("0", &ids, 1), "0,1");
        assert_eq!(toggle_gpu_selection("0,1", &ids, 2), "all");
        assert_eq!(toggle_gpu_selection("all", &ids, 1), "0,2");
        assert_eq!(toggle_gpu_selection("0,1", &ids, 0), "1");
        assert_eq!(
            toggle_gpu_selection("0", &ids, 0),
            "0",
            "at least one card stays"
        );
    }

    fn sample_plan_value() -> Value {
        serde_json::json!({
            "arch": "qwen4exp",
            "model": "TestModel",
            "max_context": 1048576,
            "kv": {"supported": ["fp16","int8","nvfp4","k8v5"], "default": "fp16", "experimental": ["k8v5"]},
            "cards": [{"visible": 0, "name": "RTX 5070 Ti"}],
            "memory": {
                "kv": "int8",
                "context": 262144,
                "verdict": "fits",
                "why": "",
                "experts": {"total": 10240, "bytes": 18119557120u64},
                "cards": [{
                    "device": 0, "visible": 0, "role": "main",
                    "free": 5_000_000_000u64, "total": 16_650_797_056u64,
                    "reclaimed": 0, "reserve": 570_425_344u64,
                    "weights": 2_732_589_056u64,
                    "kv": {"bytes": 1_600_000_000u64, "per_token": 160, "full": 2_400_000_000u64},
                    "workspace": 184_080_088u64, "runtime": 100_401_472u64, "vision": 0,
                    "experts": {"count": 10240, "full": 10240, "bytes": 11_519_557_120u64, "share": 1.0},
                    "used": 15_381_070_096u64
                }],
                "host": {
                    "experts": 10240, "expert_bytes": 18_119_557_120u64,
                    "ple_mode": "direct", "ple": 1_048_576u64, "pinned": 794_624_000u64,
                    "total": 19_008_000_000u64, "available": 39_360_872_448u64
                },
                "largest_context": {"int8": {"starts": 1048576, "fits": 1048576}}
            }
        })
    }

    fn two_card_plan_value() -> Value {
        let mut v = sample_plan_value();
        v["cards"].as_array_mut().unwrap().push(serde_json::json!({
            "visible": 1, "name": "NVIDIA GeForce RTX 5090"
        }));
        v["memory"]["cards"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "device": 1, "visible": 1, "role": "peer",
                "free": 9_000_000_000u64, "total": 31_000_000_000u64,
                "reclaimed": 0, "reserve": 800_000_000u64,
                "weights": 2_600_000_000u64,
                "kv": {"bytes": 1_600_000_000u64, "per_token": 160, "full": 2_400_000_000u64},
                "workspace": 100_000_000u64, "runtime": 50_000_000u64, "vision": 0,
                "experts": {"count": 5120, "full": 5120, "bytes": 5_700_000_000u64, "share": 0.5},
                "used": 10_000_000_000u64
            }));
        v["memory"]["cards"][0]["experts"]["count"] = serde_json::json!(5120);
        v["memory"]["cards"][0]["experts"]["full"] = serde_json::json!(5120);
        v["memory"]["cards"][0]["experts"]["bytes"] = serde_json::json!(5_819_557_120u64);
        v
    }

    #[cfg(unix)]
    fn temp_dir(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering as Ao};
        static N: AtomicU64 = AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "bm-ms-{}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ao::Relaxed),
            tag
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[cfg(unix)]
    fn fake_engine(dir: &PathBuf, plan: &Value) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(dir.join("plan.json"), plan.to_string()).unwrap();
        let script = dir.join("fake-basalt.sh");
        let body = format!(
            "#!/bin/sh\n: > \"{}/args.txt\"\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> \"{}/args.txt\"; done\ncat \"{}/plan.json\"\n",
            dir.display(),
            dir.display(),
            dir.display()
        );
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    #[cfg(unix)]
    fn test_shared(
        dir: &PathBuf,
        script: &PathBuf,
        entry: Value,
    ) -> (tokio::runtime::Runtime, Shared, PathBuf) {
        let config_path = dir.join("basalt_config.json");
        let cfg_json = serde_json::json!({
            "engine": {"prompt-cache": 5},
            "models": [
                entry,
                {"alias": "Other", "model": "/models/other.basalt", "kv": "fp16"}
            ]
        });
        std::fs::write(
            &config_path,
            serde_json::to_string_pretty(&cfg_json).unwrap(),
        )
        .unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.basalt_config = config_path.to_string_lossy().into_owned();
        cfg.launch_command = script.to_string_lossy().into_owned();
        cfg.engine_dir = dir.to_string_lossy().into_owned();
        cfg.service = "bm-no-such-service".into();
        cfg.launch_mode = crate::config::LAUNCH_MODE_COMMAND.to_string();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        (rt, shared, config_path)
    }

    #[cfg(unix)]
    fn test_entry() -> Value {
        serde_json::json!({
            "alias": "TestModel",
            "model": "/models/TestModel.basalt",
            "max-context": 131072,
            "kv": "nvfp4",
            "vision": "dynamic",
            "route-prior": true,
            "route-tail-skip": 2
        })
    }

    fn wait_preview(tab: &mut ModelSettingsTab, shared: &Shared) {
        let ctx = egui::Context::default();
        // Drive the debounced preview deterministically: skip the debounce.
        tab.preview_due_at = Some(Instant::now());
        for _ in 0..250 {
            tab.poll(&ctx, shared);
            if tab.preview.is_some() && tab.preview_rx.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(
            tab.preview.is_some(),
            "preview did not arrive; error={:?}",
            tab.preview_error
        );
        tab.preview_rx = None;
        tab.preview_due_at = None;
    }

    #[test]
    fn mode_items_have_desktop_hints_and_disable_peer_over_two_cards() {
        let mut moe = ModelPlan::default();
        moe.experts_total = 10240;
        let items = mode_items(Some(&moe), 2);
        assert_eq!(items[0].value, "");
        let peer = items.iter().find(|i| i.value == "peer").unwrap();
        assert!(peer.enabled);
        assert_eq!(peer.hint, i18n::tr("Expert overflow"));
        let split = items.iter().find(|i| i.value == "split").unwrap();
        assert_eq!(split.hint, i18n::tr("Layers divided"));
        let capped = mode_items(Some(&moe), 3);
        assert!(!capped.iter().find(|i| i.value == "peer").unwrap().enabled);
        let dense = ModelPlan::default();
        assert_eq!(
            mode_items(Some(&dense), 2)
                .iter()
                .find(|i| i.value == "peer")
                .unwrap()
                .hint,
            i18n::tr("Prompt help")
        );
    }

    #[test]
    fn experts_in_vram_detail_reports_now_and_full_context_shares() {
        let mut plan = ModelPlan::default();
        plan.experts_total = 10000;
        plan.cards = vec![PlanDevice {
            experts_count: 2100,
            experts_full: 400,
            ..Default::default()
        }];
        let d = experts_in_vram_detail(&plan);
        assert!(d.contains("21%") && d.contains("4%"), "{d}");
        assert!(d.contains(&i18n::tr("context is full")), "{d}");
        plan.cards[0].experts_full = 2100;
        let d = experts_in_vram_detail(&plan);
        assert!(d.contains("21%"), "{d}");
        assert!(!d.contains("when"), "no full-context tail when equal: {d}");
    }

    #[cfg(unix)]
    #[test]
    fn model_settings_open_previews_save_and_merges_config() {
        let dir = temp_dir("save");
        let script = fake_engine(&dir, &sample_plan_value());
        let (rt, shared, config_path) = test_shared(&dir, &script, test_entry());
        let mut tab = ModelSettingsTab::open(&shared, "TestModel");
        assert!(tab.available, "load error: {}", tab.load_error);
        assert_eq!(tab.context_text, "131072");
        assert_eq!(tab.model_title, "TestModel");
        assert_eq!(tab.config_file_name, "basalt_config.json");
        assert_eq!(tab.draft.get("route-prior"), Some(&Value::from(true)));

        // Edit context, KV and vision, then re-run the plan with the draft.
        tab.context_text = "262144".into();
        tab.validate_context();
        assert!(tab.validation_error.is_empty());
        tab.draft.insert("kv".into(), Value::from("int8"));
        tab.draft.insert("vision".into(), Value::from("off"));
        tab.serial += 1;
        wait_preview(&mut tab, &shared);
        let plan = tab.preview.as_ref().unwrap();
        assert_eq!(plan.max_context, 1048576);
        assert_eq!(plan.verdict, "fits");
        assert!(plan.pool, "kv full > bytes must offer Preallocate");
        assert_eq!(plan.arch, "qwen4exp");
        let args = std::fs::read_to_string(dir.join("args.txt")).unwrap();
        let lines: Vec<&str> = args.lines().collect();
        assert!(lines.contains(&"--max-context"));
        assert!(lines.contains(&"262144"));
        assert!(lines.contains(&"--kv"));
        assert!(lines.contains(&"int8"));
        assert!(!lines.contains(&"--vision"), "vision is not a plan flag");

        // Save while running: merge into the entry; the «Reload» toggle is on
        // by default so a restart+reload is requested.
        assert!(tab.will_restart_on_save());
        assert!(tab.save(&shared), "save error: {}", tab.save_error);
        assert!(tab.take_restart_request());
        assert!(!tab.take_restart_request());
        // Turning the «Reload» switch off saves without restarting.
        tab.set_reload_after_save(false);
        assert!(!tab.will_restart_on_save());
        assert!(tab.save(&shared), "save error: {}", tab.save_error);
        assert!(
            !tab.take_restart_request(),
            "Reload toggle off => plain save"
        );
        tab.set_reload_after_save(true);
        let after: Value =
            serde_json::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
        let a = after["models"][0].as_object().unwrap();
        assert_eq!(a.get("max-context"), Some(&Value::from(262144)));
        assert_eq!(a.get("kv"), Some(&Value::from("int8")));
        assert_eq!(a.get("vision"), Some(&Value::from("off")));
        assert_eq!(a.get("route-prior"), Some(&Value::from(true)));
        assert_eq!(a.get("route-tail-skip"), Some(&Value::from(2)));
        assert_eq!(a.get("alias"), Some(&Value::from("TestModel")));
        assert_eq!(
            a.get("model"),
            Some(&Value::from("/models/TestModel.basalt"))
        );
        assert_eq!(after["engine"]["prompt-cache"], 5);
        assert_eq!(after["models"][1]["alias"], "Other");

        // Stopped engine + empty context: the key is removed and no restart.
        tab.set_running(false);
        tab.context_text.clear();
        tab.validate_context();
        assert!(tab.save(&shared), "save error: {}", tab.save_error);
        assert!(!tab.take_restart_request());
        let after2: Value =
            serde_json::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
        assert!(
            after2["models"][0].get("max-context").is_none(),
            "empty context clears the key"
        );
        assert_eq!(after2["models"][0]["kv"], "int8");
        drop(tab);
        drop(shared);
        drop(rt);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn collects(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::Shape::Vec(v) => {
                for s in v {
                    collects(s, out);
                }
            }
            _ => {}
        }
    }

    #[cfg(unix)]
    fn headless_input() -> egui::RawInput {
        let size = vec2(1280.0, 840.0);
        let mut i = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            ..Default::default()
        };
        i.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        i
    }

    #[cfg(unix)]
    fn rendered_texts(
        ctx: &egui::Context,
        tab: &mut ModelSettingsTab,
        shared: &Shared,
    ) -> Vec<String> {
        let mut out = ctx.run_ui(headless_input(), |ui| tab.render(ui, shared));
        out.textures_delta.clear();
        let mut v = Vec::new();
        for sh in &out.shapes {
            collects(&sh.shape, &mut v);
        }
        v
    }

    /// The scroll bar appears only when the form really overflows (user
    /// report 28.12.2026: «зачем появляется скроллинг, если в нем нет
    /// нужды»): the old `AlwaysVisible` drew it — and reserved the full
    /// scroll-area height — even when everything fit.
    #[cfg(unix)]
    #[test]
    fn settings_scrollbar_only_appears_when_needed() {
        let dir = temp_dir("scrollbar");
        let script = fake_engine(&dir, &sample_plan_value());
        let (_rt, shared, _cfg) = test_shared(&dir, &script, test_entry());
        let mut tab = ModelSettingsTab::open(&shared, "TestModel");
        assert!(tab.available);
        wait_preview(&mut tab, &shared);
        tab.preview_due_at = None;
        tab.preview_rx = None;
        let ctx = egui::Context::default();
        fn input(size: egui::Vec2) -> egui::RawInput {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, size));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            i
        }
        // A vertical scrollbar slab: a tall narrow filled rect near the pane's
        // right edge (background/handle painted by egui's ScrollArea).
        fn count_slabs(shape: &egui::Shape, pane: Rect, count: &mut usize) {
            match shape {
                egui::epaint::Shape::Rect(r) => {
                    // egui's floating scrollbar paints a 0.5-1 px slab at the
                    // pane edge (transparent when dormant) plus a handle.
                    let near_right = (r.rect.right() - pane.right()).abs() <= 3.0
                        || (r.rect.left() - pane.right()).abs() <= 3.0;
                    if r.rect.width() <= 3.0 && r.rect.height() >= 20.0 && near_right {
                        *count += 1;
                    }
                }
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        count_slabs(s, pane, count);
                    }
                }
                _ => {}
            }
        }
        let scroll_slabs = |out: &egui::FullOutput, pane: Rect| -> usize {
            let mut count = 0;
            for sh in &out.shapes {
                count_slabs(&sh.shape, pane, &mut count);
            }
            count
        };
        // Tall pane: all content fits -> NO scrollbar.
        let tall = vec2(1280.0, 900.0);
        let mut out = ctx.run_ui(input(tall), |ui| tab.render(ui, &shared));
        out.textures_delta.clear();
        let mut out2 = ctx.run_ui(input(tall), |ui| tab.render(ui, &shared));
        out2.textures_delta.clear();
        let pane = Rect::from_min_size(Pos2::ZERO, tall);
        assert_eq!(
            scroll_slabs(&out2, pane),
            0,
            "no scroll bar may paint when the content fits"
        );
        let _ = out;
        // Short pane: content overflows -> the scroll bar shows itself.
        tab.preview_due_at = None;
        tab.preview_rx = None;
        let short = vec2(1280.0, 200.0);
        let mut out = ctx.run_ui(input(short), |ui| tab.render(ui, &shared));
        out.textures_delta.clear();
        let mut out2 = ctx.run_ui(input(short), |ui| tab.render(ui, &shared));
        out2.textures_delta.clear();
        let out = out2;
        let pane = Rect::from_min_size(Pos2::ZERO, short);
        assert!(
            scroll_slabs(&out, pane) >= 1,
            "overflowing content must show the scroll bar"
        );
        drop(tab);
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Context field is borderless inside and its value + max caption
    /// line up with the other fields (user report 28.12.2026: «зачем в
    /// рамке??? и равнение из-за этого кривое»). Previously the default
    /// TextEdit frame drew a rounded border around only the left input and
    /// its 8 px padding indented the value; the max caption also sat 16 px
    /// further right than select hints.
    #[cfg(unix)]
    #[test]
    fn context_field_is_borderless_and_aligned_with_select_fields() {
        let dir = temp_dir("ctxalign");
        let script = fake_engine(&dir, &sample_plan_value());
        let (_rt, shared, _cfg) = test_shared(&dir, &script, test_entry());
        let mut tab = ModelSettingsTab::open(&shared, "TestModel");
        assert!(tab.available);
        wait_preview(&mut tab, &shared);
        tab.preview_due_at = None;
        tab.preview_rx = None;
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(headless_input(), |ui| tab.render(ui, &shared));
        out.textures_delta.clear();

        fn gather(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
            match shape {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_string(),
                    Rect::from_min_size(t.pos, t.galley.size()),
                )),
                egui::Shape::Vec(v) => {
                    for s in v {
                        gather(s, out);
                    }
                }
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for sh in &out.shapes {
            gather(&sh.shape, &mut texts);
        }
        let find = |s: &str| -> Rect {
            texts
                .iter()
                .find(|(t, _)| t == s)
                .unwrap_or_else(|| panic!("text {s:?} missing: {texts:?}"))
                .1
        };
        let value = find("131072");
        let kv = find("nvfp4");
        assert!(
            (value.left() - kv.left()).abs() < 1.0,
            "context value must start at the select-label x: {} vs {}",
            value.left(),
            kv.left()
        );
        let max_label = format!("{} {}", i18n::tr("Max"), format_context(1048576));
        let max_rect = find(&max_label);
        let hint_rect = find(&i18n::tr("Smallest"));
        assert!(
            (max_rect.right() - hint_rect.right()).abs() < 1.0,
            "Max caption right edge must align with select hints: {} vs {}",
            max_rect.right(),
            hint_rect.right()
        );
        // No stroked rectangle may frame the value (inner TextEdit border).
        let framed = out.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => {
                r.stroke.width > 0.0
                    && r.rect.contains(pos2(value.left() + 4.0, value.center().y))
                    && r.rect.width() > 40.0
                    && r.rect.height() <= 40.0
            }
            _ => false,
        });
        assert!(!framed, "context input must not paint an inner frame");
        drop(tab);
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The custom Model-settings controls use the same accent hover as the
    /// standard egui fields (user request 31.12.2026).
    #[test]
    fn custom_settings_fields_use_accent_hover() {
        let ctx = egui::Context::default();
        let accent = ctx.global_style().visuals.selection.bg_fill;
        let size = egui::vec2(500.0, 100.0);
        let input = |x: f32, y: f32| {
            let mut i = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            i.events.push(egui::Event::PointerMoved(egui::pos2(x, y)));
            i
        };
        let accent_rect = |out: &egui::FullOutput| -> bool {
            out.shapes.iter().any(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => r.stroke.width > 0.0 && r.stroke.color == accent,
                _ => false,
            })
        };

        let mut text = "131072".to_string();
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = ctx.run_ui(input(220.0, 15.0), |ui| {
                let col = colors(ui);
                context_field(ui, &mut text, 1_048_576, &col);
            });
            out.textures_delta.clear();
            if accent_rect(&out) {
                break;
            }
        }
        assert!(accent_rect(&out), "context field must accent on hover");

        let items = vec![SelectItem::new("fp8", "fp8", "Compact", true)];
        let mut open = false;
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = ctx.run_ui(input(220.0, 15.0), |ui| {
                let col = colors(ui);
                let _ = select_field(ui, &items, "fp8", &mut open, &col);
            });
            out.textures_delta.clear();
            if accent_rect(&out) {
                break;
            }
        }
        assert!(accent_rect(&out), "select field must accent on hover");

        let mut out;
        let mut chip_hover = false;
        for _ in 0..2 {
            out = ctx.run_ui(input(10.0, 10.0), |ui| {
                let col = colors(ui);
                let _ = quick_chip(ui, "128K", false, col.accent, col.text, col.weak);
            });
            out.textures_delta.clear();
            chip_hover = out.shapes.iter().any(|sh| match &sh.shape {
                egui::epaint::Shape::Path(p) => matches!(
                    p.stroke.color,
                    egui::epaint::ColorMode::Solid(c) if c == accent
                ),
                _ => false,
            });
            if chip_hover {
                break;
            }
        }
        assert!(chip_hover, "unselected context chip must accent on hover");

        let mut toggled = false;
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = ctx.run_ui(input(220.0, 13.0), |ui| {
                let col = colors(ui);
                toggled |= toggle_row(ui, "Vision", "On", true, &col);
            });
            out.textures_delta.clear();
            if accent_rect(&out) {
                break;
            }
        }
        assert!(accent_rect(&out), "toggle row must accent on hover");
        let _ = toggled;
    }

    #[cfg(unix)]
    #[test]
    fn model_settings_renders_fields_plan_verdict_and_footer() {
        let dir = temp_dir("render");
        let script = fake_engine(&dir, &two_card_plan_value());
        let (rt, shared, _cfg) = test_shared(&dir, &script, test_entry());
        let mut tab = ModelSettingsTab::open(&shared, "TestModel");
        assert!(tab.available);
        wait_preview(&mut tab, &shared);
        // Keep the background preview quiet while inspecting frames.
        tab.preview_due_at = None;
        tab.preview_rx = None;
        let ctx = egui::Context::default();
        let texts = rendered_texts(&ctx, &mut tab, &shared);
        let joined = texts.join(" | ");
        for key in [
            "Context",
            "KV cache",
            "Vision",
            "Preallocate",
            "N-gram table",
            "Cards",
            "Fits on the cards",
            "All VRAM",
            "Save",
            "Reload",
        ] {
            let want = i18n::tr(key);
            assert!(
                texts.iter().any(|x| x == &want),
                "missing {key:?} ({want:?}) in {joined}"
            );
        }
        assert!(
            !texts.iter().any(|x| x == &i18n::tr("Cancel")),
            "Cancel button removed: {joined}"
        );
        assert!(
            !joined.contains(&i18n::tr("Save and restart")),
            "Save button is always just «Save»: {joined}"
        );
        assert!(joined.contains("TestModel"), "{joined}");
        assert!(joined.contains("basalt_config.json"), "{joined}");
        assert!(
            joined.contains(&i18n::tr("1 slot · busy")) || joined.contains("Max context"),
            "plan details: {joined}"
        );
        assert!(
            !joined.contains(&i18n::tr("Card mode")),
            "single selected card hides Card mode: {joined}"
        );
        assert!(
            texts
                .iter()
                .any(|x| x.starts_with(&i18n::tr("Max context"))),
            "max-context note must use the plan's largest context: {joined}"
        );

        // Selecting all cards shows Card mode and the mode menu seeded by
        // the desktop default (peer for a MoE plan).
        tab.draft.insert("gpu".into(), Value::from("all"));
        let texts2 = rendered_texts(&ctx, &mut tab, &shared);
        let joined2 = texts2.join(" | ");
        assert!(
            texts2.iter().any(|x| x == &i18n::tr("Card mode")),
            "multi-card shows Card mode: {joined2}"
        );
        assert!(
            texts2
                .iter()
                .any(|x| x == &"NVIDIA GeForce RTX 5090" || x.contains("RTX 5090")),
            "card toggle rows show both GPUs: {joined2}"
        );

        // Invalid context: the error is shown and validation disables Save.
        tab.context_text = "2000000".into();
        tab.validate_context();
        assert!(!tab.validation_error.is_empty());
        let texts3 = rendered_texts(&ctx, &mut tab, &shared);
        assert!(
            texts3
                .iter()
                .any(|x| x.contains("TestModel") && x.contains("1M")),
            "limit error names the model and max: {:?}",
            texts3
        );
        // Valid again, then simulate a refused plan and a RAM verdict.
        tab.context_text = "131072".into();
        tab.validate_context();
        assert!(tab.validation_error.is_empty());
        let saved_preview = tab.preview.clone();
        let plan = tab.preview.as_mut().unwrap();
        plan.verdict = "no".into();
        plan.memory_ok = true;
        let texts4 = rendered_texts(&ctx, &mut tab, &shared);
        assert!(
            texts4.iter().any(|x| x == &i18n::tr("Doesn't fit")),
            "no-fit verdict title: {:?}",
            texts4
        );
        assert!(
            texts4.iter().any(|x| x.starts_with(&i18n::tr("Short"))),
            "no-fit detail: {:?}",
            texts4
        );
        tab.preview = saved_preview;
        let plan = tab.preview.as_mut().unwrap();
        plan.verdict = "ram".into();
        plan.cards[0].experts_count = 2100;
        plan.cards[0].experts_full = 400;
        plan.cards[1].experts_count = 0;
        plan.cards[1].experts_full = 0;
        let texts5 = rendered_texts(&ctx, &mut tab, &shared);
        let joined5 = texts5.join(" | ");
        assert!(
            texts5.iter().any(|x| x == &i18n::tr("Experts in RAM")),
            "ram verdict title: {joined5}"
        );
        assert!(
            joined5.contains("21%") && joined5.contains("4%"),
            "ram verdict detail: {joined5}"
        );
        drop(tab);
        drop(shared);
        drop(rt);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
