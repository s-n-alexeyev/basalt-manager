//! Engine config editor: JSON code editor, JSON validation, privileged save
//! (backup + sudo), bidirectional "Check Models" reconciliation against the
//! models directory, the "Launch keys" panel (`basalt --help`, click-to-copy),
//! and the on-hover help bubble with translation providers. Mirrors the Python
//! `EngineConfigDialog`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use egui::{pos2, Align2, Color32, Pos2, Rect, RichText, Ui};
use serde_json::{Map, Value};

use crate::config_translate::{
    config_key_help, config_value_facts, editor_entry_model, editor_hover_token, fetch_engine_translation,
    fetch_google_translation, fetch_mymemory_translation, pack_value_facts, ValueFacts,
};
use crate::gguf::Hardware;
use crate::i18n;
use crate::ui::Shared;

#[derive(Debug, Clone, PartialEq, Eq)]
enum HoverId {
    Editor {
        key: String,
        value: String,
        model_path: String,
    },
    Key {
        key: String,
        desc: String,
    },
}

#[derive(Debug, Clone)]
struct HoverNow {
    id: HoverId,
    anchor: Pos2,
}

#[derive(Debug, Clone)]
struct BubbleState {
    text: String,
    anchor: Pos2,
}

#[derive(Debug, Clone)]
struct TrMsg {
    seq: u64,
    lang: String,
    text: String,
    source: String,
    translated: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeysState {
    Loading,
    Ok,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModalKind {
    Info,
    Confirm,
    Error,
}

#[derive(Debug, Clone)]
enum ModalAction {
    Dismiss,
    SaveAnyway,
    ApplyModels { missing: Vec<PathBuf>, stale: Vec<Value> },
}

#[derive(Debug, Clone)]
struct ModalState {
    title: String,
    body: String,
    kind: ModalKind,
    action: ModalAction,
}

pub struct EngineConfigApp {
    shared: Shared,
    cfg_path: Option<PathBuf>,
    orig_text: String,
    text: String,
    load_error: String,
    /// "Launch keys" side panel (original's `_build_keys_panel`).
    keys_visible: bool,
    keys_filter: String,
    keys: Vec<(String, String)>,
    keys_rx: Option<mpsc::Receiver<Vec<(String, String)>>>,
    keys_state: KeysState,
    engine_bin: Option<PathBuf>,
    copy_feedback: Option<(String, Instant)>,
    /// JSON validation status (original's `_validate_json`).
    json_err: Option<(u64, u64, String)>,
    /// Translation method persisted in config `key_translate_source`.
    translate_source: String,
    loaded_models: Vec<String>,
    loaded_rx: Option<Receiver<Vec<String>>>,
    monitor_url: String,
    api_key: String,
    tr_rx: Option<Receiver<TrMsg>>,
    tr_seq: u64,
    hover: Option<HoverNow>,
    hover_since: Option<Instant>,
    hide_at: Option<Instant>,
    bubble: Option<BubbleState>,
    bubble_rect: Option<Rect>,
    tr_requested_for: Option<HoverId>,
    fact_cache: HashMap<String, Option<ValueFacts>>,
    /// Modal message/question (QMessageBox analog; rendered as an overlay).
    modal: Option<ModalState>,
    models_dir: Option<PathBuf>,
    auto_checked: bool,
    /// Set by the Close button; the host closes the viewport.
    pub should_close: bool,
}

fn onnx_tr_cache() -> &'static Mutex<HashMap<(String, String, String), String>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, String, String), String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_translation(text: &str, lang: &str, source: &str, translated: &str) {
    if let Ok(mut c) = onnx_tr_cache().lock() {
        c.insert((text.to_string(), lang.to_string(), source.to_string()), translated.to_string());
    }
}

fn cached_translation(text: &str, lang: &str, source: &str) -> Option<String> {
    onnx_tr_cache()
        .lock()
        .ok()
        .and_then(|c| c.get(&(text.to_string(), lang.to_string(), source.to_string())).cloned())
}

fn is_json_path(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().eq_ignore_ascii_case("json"))
        .unwrap_or(false)
}

fn saved_translate_source(cfg: &crate::config::Config) -> String {
    let raw = cfg
        .extra
        .get("key_translate_source")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    match raw {
        "mymemory" | "model" | "none" => raw.to_string(),
        _ => "google".to_string(),
    }
}

impl EngineConfigApp {
    pub(crate) fn new(shared: Shared) -> Self {
        let cfg = shared.config();
        let cfg_path = crate::engine::resolve_basalt_config_path(&cfg, &shared.sudo);
        let translate_source = saved_translate_source(&cfg);
        let models_dir = {
            let raw = cfg.models_dir.trim();
            let p = if raw.is_empty() {
                crate::paths::default_models_dir()
            } else {
                crate::util::expanduser(raw)
            };
            Some(p)
        };
        let monitor_url = crate::engine::resolve_monitor_url(&cfg, &shared.sudo);
        let api_key = crate::engine::resolve_api_key(&cfg, &shared.sudo);

        // Resolve the engine binary (for `--help` launch keys).
        let (exec_path, work_dir) = crate::service::resolve_engine_target(&cfg.service, &shared.sudo);
        let engine_bin = exec_path.or_else(|| work_dir.map(|wd| wd.join("basalt")));

        let (keys_rx, keys_state) = if let Some(bin) = engine_bin.clone() {
            // Spawn the help worker once (original loads on panel open; eager
            // loading keeps the first open instant).
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let out = std::process::Command::new(&bin)
                    .arg("--help")
                    .output()
                    .ok()
                    .filter(|o| o.status.success())
                    .map(|o| {
                        let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
                        if text.trim().is_empty() {
                            text = String::from_utf8_lossy(&o.stderr).into_owned();
                        }
                        text
                    })
                    .unwrap_or_default();
                let _ = tx.send(parse_cli_help(&out));
            });
            (Some(rx), KeysState::Loading)
        } else {
            (None, KeysState::Error)
        };

        // Poll loaded models from the running engine (`/v1/models`), for the
        // `Model translation` option (original controller poll).
        let (loaded_tx, loaded_rx) = mpsc::channel();
        if !monitor_url.trim().is_empty() {
            let rt = shared.rt.clone();
            let url = monitor_url.clone();
            let key = api_key.clone();
            rt.spawn(async move {
                let mut prev: Vec<String> = Vec::new();
                loop {
                    let mut loaded: Vec<String> = Vec::new();
                    let client = reqwest::Client::builder()
                        .timeout(Duration::from_millis(2500))
                        .build()
                        .ok();
                    if let Some(client) = client {
                        let mut req = client.get(format!(
                            "{}/v1/models",
                            url.trim_end_matches('/')
                        ));
                        if !key.is_empty() {
                            req = req.header("Authorization", format!("Bearer {key}"));
                        }
                        if let Ok(resp) = req.send().await {
                            if resp.status() == reqwest::StatusCode::OK {
                                if let Ok(payload) = resp.json::<Value>().await {
                                    let rows = payload
                                        .get("data")
                                        .and_then(|v| v.as_array())
                                        .or_else(|| payload.get("models").and_then(|v| v.as_array()));
                                    for row in rows.into_iter().flatten() {
                                        let Some(obj) = row.as_object() else { continue };
                                        let id = obj.get("id").and_then(|v| v.as_str()).unwrap_or("");
                                        if id.is_empty() {
                                            continue;
                                        }
                                        let state = obj.get("status");
                                        let value = match state {
                                            Some(Value::Object(o)) => {
                                                o.get("value").and_then(|v| v.as_str()).unwrap_or("")
                                            }
                                            Some(Value::String(s)) => s.as_str(),
                                            _ => "",
                                        };
                                        let norm = value.trim().to_lowercase().replace('-', "_");
                                        if matches!(norm.as_str(), "loaded" | "ready" | "running") {
                                            loaded.push(id.to_string());
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if loaded != prev {
                        prev = loaded.clone();
                        if loaded_tx.send(loaded).is_err() {
                            break;
                        }
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            });
        }

        let mut app = Self {
            shared,
            cfg_path,
            orig_text: String::new(),
            text: String::new(),
            load_error: String::new(),
            keys_visible: false,
            keys_filter: String::new(),
            keys: Vec::new(),
            keys_rx,
            keys_state,
            engine_bin,
            copy_feedback: None,
            json_err: None,
            translate_source,
            loaded_models: Vec::new(),
            loaded_rx: Some(loaded_rx),
            monitor_url,
            api_key,
            tr_rx: None,
            tr_seq: 0,
            hover: None,
            hover_since: None,
            hide_at: None,
            bubble: None,
            bubble_rect: None,
            tr_requested_for: None,
            fact_cache: HashMap::new(),
            modal: None,
            models_dir,
            auto_checked: false,
            should_close: false,
        };
        let _ = &mut app.keys_rx;
        app.load();
        app
    }

    fn load(&mut self) {
        self.load_error.clear();
        let Some(path) = self.cfg_path.clone() else {
            self.load_error = i18n::tr("Engine config file was not found.");
            return;
        };
        let (raw, err) = self.shared.sudo.read_text_file(&path);
        if !err.is_empty() && raw.trim().is_empty() {
            self.load_error = err;
            return;
        }
        self.text = raw.clone();
        self.orig_text = raw;
        self.auto_checked = false;
    }

    fn persist_translate_source(&self, src: &str) {
        {
            let mut cfg = self.shared.cfg.lock().unwrap();
            cfg.extra.insert(
                "key_translate_source".to_string(),
                Value::String(src.to_string()),
            );
        }
        self.shared.save_config();
    }

    fn change_translate_source(&mut self, src: String) {
        if src == self.translate_source {
            return;
        }
        self.translate_source = src.clone();
        self.persist_translate_source(&src);
        self.clear_hover_state();
        self.tr_seq += 1;
        self.tr_rx = None;
    }

    fn clear_hover_state(&mut self) {
        self.hover = None;
        self.hover_since = None;
        self.hide_at = None;
        self.bubble = None;
        self.bubble_rect = None;
        self.tr_requested_for = None;
        self.tr_rx = None;
        self.tr_seq += 1;
    }

    fn facts_for_path(&mut self, path: &str) -> Option<ValueFacts> {
        if path.is_empty() {
            return None;
        }
        if let Some(v) = self.fact_cache.get(path) {
            return v.clone();
        }
        let v = pack_value_facts(Path::new(path));
        self.fact_cache.insert(path.to_string(), v.clone());
        v
    }

    fn bubble_text_with_facts(&mut self, id: &HoverId, base: String) -> String {
        if let HoverId::Editor { key, model_path, .. } = id {
            let facts = self.facts_for_path(model_path);
            if let Some(f) = facts {
                let fs = config_value_facts(key, Some(&f));
                if !fs.is_empty() {
                    return format!("{base}\n{}", fs.join("\n"));
                }
            }
        }
        base
    }

    fn set_bubble(&mut self, hover: &HoverNow, text: String) {
        self.bubble = Some(BubbleState {
            text,
            anchor: hover.anchor,
        });
    }

    fn request_translation(&mut self, hover: &HoverNow, text: &str, lang: &str) {
        self.tr_requested_for = Some(hover.id.clone());
        let raw_source = self.translate_source.clone();
        let source = if raw_source == "model"
            && (self.loaded_models.is_empty() || self.monitor_url.trim().is_empty())
        {
            "google".to_string()
        } else {
            raw_source
        };
        if let Some(cached) = cached_translation(text, lang, &source) {
            let full = self.bubble_text_with_facts(&hover.id, cached);
            self.set_bubble(hover, full);
            return;
        }
        self.tr_seq += 1;
        let seq = self.tr_seq;
        let (tx, rx) = mpsc::channel();
        self.tr_rx = Some(rx);
        let rt = self.shared.rt.clone();
        let monitor = self.monitor_url.clone();
        let api_key = self.api_key.clone();
        let model_id = self.loaded_models.first().cloned().unwrap_or_default();
        let key_for_prompt = match &hover.id {
            HoverId::Editor { key, .. } => key.clone(),
            HoverId::Key { key, .. } => key.clone(),
        };
        let text_s = text.to_string();
        let lang_s = lang.to_string();
        let source_s = source.clone();
        rt.spawn(async move {
            let mut used = source_s.clone();
            let translated = match source_s.as_str() {
                "google" => fetch_google_translation(&text_s, &lang_s).await,
                "mymemory" => fetch_mymemory_translation(&text_s, &lang_s).await,
                "model" => {
                    let mut res = None;
                    if !model_id.is_empty() && !monitor.trim().is_empty() {
                        res = fetch_engine_translation(
                            &monitor,
                            &api_key,
                            &model_id,
                            &text_s,
                            &lang_s,
                            &key_for_prompt,
                        )
                        .await;
                    }
                    if res.is_none() {
                        if let Some(g) = fetch_google_translation(&text_s, &lang_s).await {
                            used = "google".to_string();
                            res = Some(g);
                        }
                    }
                    res
                }
                _ => None,
            };
            let _ = tx.send(TrMsg {
                seq,
                lang: lang_s,
                text: text_s,
                source: used,
                translated,
            });
        });
    }

    fn maybe_start_hover(&mut self) {
        let Some(hover) = self.hover.clone() else { return };
        if self.tr_requested_for.as_ref() == Some(&hover.id) {
            return;
        }
        let elapsed = self
            .hover_since
            .map(|t| t.elapsed() >= Duration::from_millis(1000))
            .unwrap_or(false);
        if !elapsed {
            return;
        }
        let lang = i18n::current_lang();
        if lang == "en" {
            self.tr_requested_for = Some(hover.id.clone());
            self.bubble = None;
            return;
        }
        match hover.id.clone() {
            HoverId::Key { key, desc } => {
                if self.translate_source == "none" {
                    self.tr_requested_for = Some(hover.id.clone());
                    self.bubble = None;
                    return;
                }
                let _ = key;
                self.request_translation(&hover, &desc, &lang);
            }
            HoverId::Editor { key, .. } => {
                let Some(help) = config_key_help(&key) else { return };
                if self.translate_source == "none" {
                    self.tr_requested_for = Some(hover.id.clone());
                    let full = self.bubble_text_with_facts(&hover.id, help.to_string());
                    self.set_bubble(&hover, full);
                } else {
                    self.request_translation(&hover, help, &lang);
                }
            }
        }
    }

    fn check_models(&mut self, interactive: bool) {
        let Some(dir) = self.models_dir.clone() else { return };
        if !dir.is_dir() {
            return;
        }
        let info = match parse_config_model_info(&self.text) {
            Some(i) => i,
            None => {
                if interactive {
                    self.modal = Some(ModalState {
                        title: i18n::tr("Error"),
                        body: i18n::tr("Invalid JSON in the editor — fix it first."),
                        kind: ModalKind::Error,
                        action: ModalAction::Dismiss,
                    });
                }
                return;
            }
        };
        let missing = missing_model_files(&dir, &info.names);
        let stale = stale_config_entries_from(&self.text);
        if missing.is_empty() && stale.is_empty() {
            if interactive {
                self.modal = Some(ModalState {
                    title: i18n::tr("Check Models"),
                    body: i18n::tr("The config already matches the models directory."),
                    kind: ModalKind::Info,
                    action: ModalAction::Dismiss,
                });
            }
            return;
        }
        let body = i18n::tr_f(
            "Found {missing} model file(s) not in the config and {stale} config entries whose files no longer exist. Apply the changes in the editor?",
            &[
                ("missing", &missing.len().to_string()),
                ("stale", &stale.len().to_string()),
            ],
        );
        self.modal = Some(ModalState {
            title: i18n::tr("Check Models"),
            body,
            kind: ModalKind::Confirm,
            action: ModalAction::ApplyModels { missing, stale },
        });
    }

    fn apply_models_check_action(&mut self, missing: Vec<PathBuf>, stale: Vec<Value>) {
        let Ok(mut data) = serde_json::from_str::<Value>(&self.text) else {
            return;
        };
        if !data.is_object() {
            return;
        }
        let hw = crate::gguf::ensure_hardware();
        let hw_ref = if hw.gpus.is_empty() { None } else { Some(&hw) };
        let (added, removed) = apply_models_check(&mut data, &missing, &stale, hw_ref);
        if let Ok(pretty) = serde_json::to_string_pretty(&data) {
            self.text = format!("{pretty}\n");
        }
        self.modal = Some(ModalState {
            title: i18n::tr("Check Models"),
            body: i18n::tr_f(
                "Added {added} and removed {removed} entries. Review the text and save the file.",
                &[("added", &added.to_string()), ("removed", &removed.to_string())],
            ),
            kind: ModalKind::Info,
            action: ModalAction::Dismiss,
        });
    }

    fn save(&mut self) {
        let Some(path) = self.cfg_path.clone() else {
            self.modal = Some(ModalState {
                title: i18n::tr("Error"),
                body: i18n::tr("Engine config file was not found."),
                kind: ModalKind::Error,
                action: ModalAction::Dismiss,
            });
            return;
        };
        if self.text == self.orig_text {
            self.should_close = true;
            return;
        }
        if is_json_path(&path) {
            if let Err(e) = serde_json::from_str::<Value>(&self.text) {
                let err = e.to_string();
                self.modal = Some(ModalState {
                    title: i18n::tr("Error"),
                    body: i18n::tr_f(
                        "The text is not valid JSON:\n{err}\n\nSave anyway?",
                        &[("err", &err)],
                    ),
                    kind: ModalKind::Confirm,
                    action: ModalAction::SaveAnyway,
                });
                return;
            }
        }
        self.write_save();
    }

    fn write_save(&mut self) {
        let Some(path) = self.cfg_path.clone() else { return };
        let mut text = self.text.trim_end_matches('\n').to_string();
        text.push('\n');
        let err = self.shared.sudo.write_text_file(&path, &text);
        if err.is_empty() {
            self.should_close = true;
        } else {
            self.modal = Some(ModalState {
                title: i18n::tr("Error"),
                body: i18n::tr_f(
                    "Cannot save {path}: {err}",
                    &[("path", &path.to_string_lossy()), ("err", &err)],
                ),
                kind: ModalKind::Error,
                action: ModalAction::Dismiss,
            });
        }
    }

    /// Render the dialog into `ui` (host viewport or legacy window).
    pub fn render(&mut self, ui: &mut Ui) {
        // Drain worker channels first.
        if let Some(rx) = &self.keys_rx {
            match rx.try_recv() {
                Ok(keys) => {
                    self.keys_rx = None;
                    if keys.is_empty() {
                        self.keys_state = KeysState::Error;
                    } else {
                        self.keys = keys;
                        self.keys_state = KeysState::Ok;
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.keys_rx = None;
                    self.keys_state = KeysState::Error;
                }
            }
        }
        {
            let mut new_loaded = None;
            let mut drop_rx = false;
            if let Some(rx) = &self.loaded_rx {
                match rx.try_recv() {
                    Ok(v) => new_loaded = Some(v),
                    Err(TryRecvError::Empty) => {}
                    Err(TryRecvError::Disconnected) => drop_rx = true,
                }
            }
            if drop_rx {
                self.loaded_rx = None;
            }
            if let Some(v) = new_loaded {
                self.loaded_models = v;
                if self.translate_source == "model" && self.loaded_models.is_empty() {
                    self.translate_source = "google".to_string();
                    self.clear_hover_state();
                }
            }
        }
        let mut incoming_tr: Option<TrMsg> = None;
        if let Some(rx) = &self.tr_rx {
            match rx.try_recv() {
                Ok(m) => {
                    incoming_tr = Some(m);
                    self.tr_rx = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.tr_rx = None,
            }
        }

        // Constructor parity: auto-check the editor against the models folder.
        if !self.auto_checked {
            self.auto_checked = true;
            self.check_models(false);
        }

        let esc = super::esc_pressed(ui);
        if esc {
            if self.modal.is_some() {
                self.modal = None;
            } else {
                self.should_close = true;
                return;
            }
        }
        if ui.input(|i| i.key_pressed(egui::Key::S) && i.modifiers.ctrl) && self.modal.is_none() {
            self.save();
        }

        // JSON validation status (`_validate_json`).
        self.json_err = if self.cfg_path.as_ref().map(|p| is_json_path(p)).unwrap_or(false) {
            match serde_json::from_str::<Value>(&self.text) {
                Ok(_) => None,
                Err(e) => Some((e.line() as u64, e.column() as u64, json_error_reason(&e))),
            }
        } else {
            None
        };

        // Expire copy feedback after 1.5 s.
        if let Some((_, t)) = &self.copy_feedback {
            if t.elapsed() >= Duration::from_millis(1500) {
                self.copy_feedback = None;
            }
        }

        let shared = self.shared.clone();
        let models_enabled = self.models_dir.as_ref().map(|p| p.is_dir()).unwrap_or(false);
        let has_model = !self.loaded_models.is_empty();
        let keys_enabled = self.engine_bin.is_some();
        let keys_button_active = self.keys_visible;

        let mut close_clicked = false;
        let mut save_clicked = false;
        let mut check_clicked = false;
        let mut keys_toggle_clicked = false;
        let mut source_choice: Option<String> = None;

        // Bottom bar: Check Models, Launch keys, translation combo, stretch,
        // Save, Close (original button row). Panels must be declared bottom-
        // first so CentralPanel keeps only the remaining space.
        egui::Panel::bottom("engine_config_bar").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if models_enabled {
                    if super::glyph_button(&shared, ui, "search", i18n::tr("Check Models"), true)
                        .clicked()
                    {
                        check_clicked = true;
                    }
                }
                let keys_resp = ui
                    .add_enabled(
                        keys_enabled,
                        egui::Button::new(i18n::tr("Launch keys")).selected(keys_button_active),
                    )
                    .on_hover_text(i18n::wrap_tip(
                        &i18n::tr("Engine help is not available"),
                        50,
                    ));
                if keys_resp.clicked() {
                    keys_toggle_clicked = true;
                }
                let tr_label = match self.translate_source.as_str() {
                    "mymemory" => i18n::tr("MyMemory"),
                    "model" => i18n::tr("Model translation"),
                    "none" => i18n::tr("Don't translate"),
                    _ => i18n::tr("Google Translate"),
                };
                let combo_resp = egui::ComboBox::from_id_salt("engine_tr_source")
                    .selected_text(tr_label)
                    .width(190.0)
                    .show_ui(ui, |ui| {
                        let options = [
                            ("google", i18n::tr("Google Translate")),
                            ("mymemory", i18n::tr("MyMemory")),
                            ("model", i18n::tr("Model translation")),
                            ("none", i18n::tr("Don't translate")),
                        ];
                        for (val, label) in options {
                            if val == "model" && !has_model {
                                ui.add_enabled_ui(false, |ui| {
                                    let _ = ui.selectable_label(
                                        self.translate_source == val,
                                        label,
                                    );
                                });
                            } else if ui
                                .selectable_label(self.translate_source == val, label)
                                .clicked()
                            {
                                source_choice = Some(val.to_string());
                            }
                        }
                    });
                combo_resp.response.on_hover_text(i18n::wrap_tip(
                    &i18n::tr(
                        "Translation method for key descriptions on hover; the model option needs a model loaded in the engine",
                    ),
                    50,
                ));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if super::glyph_button(&shared, ui, "cancel", i18n::tr("Close"), true)
                        .clicked()
                    {
                        close_clicked = true;
                    }
                    if super::glyph_button(&shared, ui, "save", i18n::tr("Save"), true)
                        .clicked()
                    {
                        save_clicked = true;
                    }
                });
            });
            ui.add_space(2.0);
        });

        if keys_toggle_clicked {
            self.keys_visible = !self.keys_visible;
        }
        if let Some(src) = source_choice {
            self.change_translate_source(src);
        }
        if check_clicked {
            self.check_models(true);
        }
        if save_clicked && self.modal.is_none() {
            self.save();
        }
        if close_clicked {
            self.should_close = true;
        }

        let mut hover_probe: Option<HoverNow> = None;
        let mut hide_keys = false;
        let mut copied_key: Option<String> = None;
        let mut key_clear_hover = false;

        if self.keys_visible {
            egui::Panel::right("config_keys")
                .default_size(320.0)
                .min_size(220.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let title = match &self.copy_feedback {
                            Some((k, _)) => i18n::tr_f("Copied: {key}", &[("key", k)]),
                            None => i18n::tr("Launch keys"),
                        };
                        ui.label(RichText::new(title).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let resp = super::glyph_button(&shared, ui, "cancel", "", true);
                            if resp
                                .on_hover_text(i18n::wrap_tip(&i18n::tr("Hide keys"), 50))
                                .clicked()
                            {
                                hide_keys = true;
                            }
                        });
                    });
                    ui.add(
                        egui::TextEdit::singleline(&mut self.keys_filter)
                            .hint_text(i18n::tr("Filter keys…")),
                    );
                    ui.add_space(2.0);
                    match self.keys_state {
                        KeysState::Loading => {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(i18n::tr("Loading engine help…")).small(),
                                )
                                .wrap(),
                            );
                        }
                        KeysState::Error => {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(i18n::tr("Engine help is not available")).small(),
                                )
                                .wrap(),
                            );
                        }
                        KeysState::Ok => {
                            let query = self.keys_filter.trim().to_lowercase();
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    for (idx, (key, desc)) in self.keys.iter().enumerate() {
                                        if !query.is_empty()
                                            && !key.to_lowercase().contains(&query)
                                            && !desc.to_lowercase().contains(&query)
                                        {
                                            continue;
                                        }
                                        ui.add_space(2.0);
                                        let item_ir = ui.scope(|ui| {
                                            let kresp = ui.add(
                                                egui::Label::new(
                                                    RichText::new(key).monospace().strong(),
                                                )
                                                .selectable(false),
                                            );
                                            let mut desc_resp = None;
                                            if !desc.is_empty() {
                                                desc_resp = Some(ui.add(
                                                    egui::Label::new(
                                                        RichText::new(desc.clone())
                                                            .small()
                                                            .weak(),
                                                    )
                                                    .selectable(false)
                                                    .wrap(),
                                                ));
                                            }
                                            (kresp, desc_resp)
                                        });
                                        let item_rect = item_ir.response.rect;
                                        let (_kresp, desc_resp) = item_ir.inner;
                                        let click_resp = ui.interact(
                                            item_rect,
                                            ui.scope_id().with(("key_item", idx, key)),
                                            egui::Sense::click(),
                                        );
                                        if click_resp.clicked() {
                                            copied_key = Some(key.clone());
                                            key_clear_hover = true;
                                        }
                                        if let Some(dr) = desc_resp {
                                            if dr.hovered() {
                                                hover_probe = Some(HoverNow {
                                                    id: HoverId::Key {
                                                        key: key.clone(),
                                                        desc: desc.clone(),
                                                    },
                                                    anchor: pos2(dr.rect.left(), dr.rect.bottom() + 4.0),
                                                });
                                            }
                                        }
                                    }
                                });
                        }
                    }
                });
        }

        if hide_keys {
            self.keys_visible = false;
        }
        if let Some(key) = copied_key {
            ui.ctx().copy_text(key.clone());
            self.copy_feedback = Some((key, Instant::now()));
        }
        if key_clear_hover {
            self.clear_hover_state();
        }

        // Central editor pane: editor fills the pane, JSON status sits below.
        egui::CentralPanel::default().show(ui, |ui| {
            if !self.load_error.is_empty() {
                ui.colored_label(Color32::RED, &self.load_error);
            }
            if let Some(p) = &self.cfg_path {
                let _ = p;
            }
            let avail_h = ui.available_height();
            let editor_max_h = (avail_h - 24.0).max(60.0);
            egui::ScrollArea::vertical()
                .id_salt("engine_config_editor")
                .max_height(editor_max_h)
                .show(ui, |ui| {
                    let output = egui::TextEdit::multiline(&mut self.text)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(f32::INFINITY)
                        .show(ui);
                    let pointer = ui.ctx().input(|i| i.pointer.hover_pos());
                    if let Some(p) = pointer {
                        if output.response.response.rect.contains(p) {
                            let ccursor = output.galley.cursor_from_pos(p - output.galley_pos);
                            let idx = ccursor.index.0;
                            let (line_no, col_byte) = cursor_line_col(&self.text, idx);
                            let lines: Vec<String> =
                                self.text.split('\n').map(|s| s.to_string()).collect();
                            if let Some(line) = lines.get(line_no) {
                                if let Some((key, value)) = editor_hover_token(line, col_byte) {
                                    if config_key_help(&key).is_some() {
                                        let model_path = editor_entry_model(&lines, line_no);
                                        hover_probe = Some(HoverNow {
                                            id: HoverId::Editor {
                                                key,
                                                value,
                                                model_path,
                                            },
                                            anchor: pos2(p.x, p.y + 20.0),
                                        });
                                    }
                                }
                            }
                        }
                    }
                });
            if let Some((line, col, reason)) = &self.json_err {
                ui.add(
                    egui::Label::new(
                        RichText::new(i18n::tr_f(
                            "Invalid JSON at line {line}, column {col}: {reason}",
                            &[
                                ("line", &line.to_string()),
                                ("col", &col.to_string()),
                                ("reason", reason),
                            ],
                        ))
                        .color(Color32::from_rgb(242, 139, 130)),
                    )
                    .wrap(),
                );
            }
        });

        // Hover state machine (1000 ms delay, 300 ms hide timer, editable/
        // list targets like the original timers).
        let now = Instant::now();
        match hover_probe {
            Some(h) => {
                let changed = self
                    .hover
                    .as_ref()
                    .map(|old| old.id != h.id)
                    .unwrap_or(true);
                if changed {
                    self.hover = Some(h.clone());
                    self.hover_since = Some(now);
                    self.hide_at = None;
                    self.bubble = None;
                    self.bubble_rect = None;
                    self.tr_rx = None;
                    self.tr_seq += 1;
                    self.tr_requested_for = None;
                } else if let Some(old) = self.hover.as_mut() {
                    old.anchor = h.anchor;
                    // Re-entering the source target cancels a pending hide.
                    self.hide_at = None;
                }
            }
            None => {
                if self.hover.is_some() {
                    if self.bubble.is_some() {
                        let pointer = ui.ctx().input(|i| i.pointer.hover_pos());
                        let over_bubble = pointer
                            .map(|p| self.bubble_rect.map(|r| r.contains(p)).unwrap_or(false))
                            .unwrap_or(false);
                        if over_bubble {
                            self.hide_at = None;
                        } else if self.hide_at.is_none() {
                            self.hide_at = Some(now + Duration::from_millis(300));
                        }
                        if let Some(deadline) = self.hide_at {
                            if now >= deadline {
                                self.clear_hover_state();
                            }
                        }
                    } else {
                        // Nothing visible yet: dropping the target immediately
                        // makes an in-flight answer ignored (original too).
                        self.clear_hover_state();
                    }
                }
            }
        }

        if let Some(msg) = incoming_tr {
            if msg.seq == self.tr_seq {
                if let Some(t) = msg.translated {
                    if i18n::current_lang() == msg.lang {
                        cache_translation(&msg.text, &msg.lang, &msg.source, &t);
                        if let Some(h) = self.hover.clone() {
                            if self.tr_requested_for.as_ref() == Some(&h.id) && self.hide_at.is_none() {
                                let full = self.bubble_text_with_facts(&h.id, t);
                                self.set_bubble(&h, full);
                            }
                        }
                    }
                }
            }
        }
        self.maybe_start_hover();

        if self.bubble.is_some() && self.modal.is_none() {
            let bubble = self.bubble.clone().unwrap();
            let rect = draw_tr_bubble(ui, bubble.anchor, &bubble.text);
            self.bubble_rect = Some(rect);
        } else {
            self.bubble_rect = None;
        }

        // Modal message/question overlay (last, above everything else).
        let mut modal_choice: Option<bool> = None; // Some(true)=Yes/OK, Some(false)=No, None=no click
        let mut modal_closed_by_esc = false;
        if let Some(m) = self.modal.clone() {
            let mut clicked_yes = false;
            let mut clicked_no = false;
            egui::Window::new("engine_config_modal")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .order(egui::Order::Foreground)
                .show(ui.ctx(), |ui| {
                    ui.set_max_width(420.0);
                    ui.label(RichText::new(&m.title).strong());
                    ui.add_space(4.0);
                    ui.add(egui::Label::new(&m.body).wrap());
                    ui.add_space(8.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        match m.kind {
                            ModalKind::Confirm => {
                                if ui.button(i18n::tr("Yes")).clicked() {
                                    clicked_yes = true;
                                }
                                if ui.button(i18n::tr("No")).clicked() {
                                    clicked_no = true;
                                }
                            }
                            _ => {
                                if ui.button(i18n::tr("OK")).clicked() {
                                    clicked_yes = true;
                                }
                            }
                        }
                    });
                });
            if super::esc_pressed(ui) {
                modal_closed_by_esc = true;
            }
            if clicked_yes {
                modal_choice = Some(true);
            } else if clicked_no {
                modal_choice = Some(false);
            }
            if modal_closed_by_esc {
                self.modal = None;
            } else if let Some(yes) = modal_choice {
                let action = m.action.clone();
                self.modal = None;
                if yes {
                    match action {
                        ModalAction::Dismiss => {}
                        ModalAction::SaveAnyway => self.write_save(),
                        ModalAction::ApplyModels { missing, stale } => {
                            self.apply_models_check_action(missing, stale);
                        }
                    }
                }
            }
        }
    }
}

/// Draw the translated/help bubble as a foreground popup at `anchor`, clamped
/// into the viewport and flipped above when it would overflow the bottom.
fn draw_tr_bubble(ui: &Ui, anchor: Pos2, text: &str) -> Rect {
    let content = ui.ctx().content_rect();
    let max_w = (content.width() - 24.0).max(160.0).min(480.0);
    let wrap_w = (max_w - 16.0).max(40.0);
    let style = ui.style().clone();
    let font_id = egui::TextStyle::Body.resolve(&style);
    let text_color = ui.visuals().text_color();
    let galley = ui.ctx().fonts_mut(|f| {
        f.layout(text.to_owned(), font_id, text_color, wrap_w)
    });
    let bw = galley.size().x + 16.0;
    let bh = galley.size().y + 12.0;
    let max_x = (content.right() - bw - 8.0).max(content.left() + 8.0);
    let x = anchor.x.clamp(content.left() + 8.0, max_x);
    let mut y = anchor.y;
    if y + bh > content.bottom() - 8.0 {
        y = (anchor.y - bh - 4.0).max(content.top() + 8.0);
    }
    y = y.max(content.top() + 8.0);
    let resp = egui::Area::new(egui::Id::unique("engine_config_tr_bubble"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos2(x, y))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style())
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.set_max_width(wrap_w);
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(text).wrap());
                        });
                });
        });
    resp.response.rect
}

/// `_validate_json` reason: strip serde_json's trailing " at line … column …"
/// so the rendered message matches Python's JSONDecodeError `.msg`.
fn json_error_reason(e: &serde_json::Error) -> String {
    let s = e.to_string();
    if let Some(idx) = s.find(" at line ") {
        s[..idx].trim().to_string()
    } else {
        s.trim().to_string()
    }
}

/// Convert a character index into `(logical line index, byte column)`.
fn cursor_line_col(text: &str, char_index: usize) -> (usize, usize) {
    let mut line = 0usize;
    let mut col = 0usize;
    for (i, ch) in text.chars().enumerate() {
        if i >= char_index {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 0;
        } else {
            col += ch.len_utf8();
        }
    }
    (line, col)
}

struct ConfigModelInfo {
    names: HashSet<String>,
}

fn real_path(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn basename_of(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `_config_model_info`: paths/names already added and aliases from the JSON
/// editor text; None when the JSON cannot be read.
fn parse_config_model_info(text: &str) -> Option<ConfigModelInfo> {
    let data: Value = serde_json::from_str(text).ok()?;
    let models_list = if data.is_object() {
        data.get("models").and_then(|v| v.as_array())
    } else {
        None
    };
    let mut names = HashSet::new();
    if let Some(list) = models_list {
        for item in list {
            let value = match item {
                Value::Object(o) => o
                    .get("model")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                Value::String(s) => s.trim().to_string(),
                _ => String::new(),
            };
            if !value.is_empty() {
                let p = PathBuf::from(&value);
                names.insert(real_path(&p).to_string_lossy().into_owned());
                names.insert(basename_of(&p));
            }
        }
    }
    Some(ConfigModelInfo { names })
}

/// `_missing_model_files`: models-directory `.basalt` part-1 files not listed.
fn missing_model_files(models_dir: &Path, listed: &HashSet<String>) -> Vec<PathBuf> {
    if !models_dir.is_dir() {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(models_dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .map(|e| e.to_string_lossy().eq_ignore_ascii_case("basalt"))
                .unwrap_or(false)
        })
        .collect();
    files.sort();
    files
        .into_iter()
        .filter(|f| {
            let name = basename_of(f);
            if crate::model_config::model_pack_part_num(&name) > 1 {
                return false;
            }
            let rp = real_path(f).to_string_lossy().into_owned();
            !listed.contains(&rp) && !listed.contains(&name)
        })
        .collect()
}

/// `_stale_config_entries`: absolute-path model entries whose files no longer
/// exist (relative paths are left alone — they resolve against the engine CWD).
fn stale_config_entries_from(text: &str) -> Vec<Value> {
    let Ok(data) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let Some(models) = data.get("models").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut stale = Vec::new();
    for item in models {
        let value = match item {
            Value::Object(o) => o.get("model").and_then(|v| v.as_str()).unwrap_or("").trim(),
            Value::String(s) => s.trim(),
            _ => "",
        };
        if value.is_empty() {
            continue;
        }
        let cand = crate::util::expanduser(value);
        if cand.is_absolute() && !cand.is_file() {
            stale.push(item.clone());
        }
    }
    stale
}

/// `_pack_total_size`: size of the whole multi-part pack on disk.
fn pack_total_size(path: &Path) -> i64 {
    let name = basename_of(path);
    if crate::model_config::model_pack_part_num(&name) == 0 {
        return std::fs::metadata(path).map(|m| m.len() as i64).unwrap_or(0);
    }
    let base = match name.rfind('-') {
        Some(idx) if name[idx..].ends_with(".basalt") => &name[..idx],
        _ => return 0,
    };
    let mut total = 0i64;
    for num in 1..=99 {
        let cand = path.with_file_name(format!("{base}-{num:02}.basalt"));
        if !cand.is_file() {
            break;
        }
        match std::fs::metadata(&cand) {
            Ok(m) => total += m.len() as i64,
            Err(_) => break,
        }
    }
    total
}

/// `_apply_models_check`: remove stale entries, add missing files with
/// hardware/architecture-tuned defaults (or copied from a similar entry when
/// hardware is unavailable). Returns `(added, removed)`.
fn apply_models_check(
    data: &mut Value,
    missing: &[PathBuf],
    stale: &[Value],
    hw: Option<&Hardware>,
) -> (usize, usize) {
    let mut removed = 0usize;
    if let Some(list) = data.get_mut("models").and_then(|v| v.as_array_mut()) {
        let before = list.len();
        list.retain(|item| !stale.iter().any(|s| s == item));
        removed = before - list.len();
    } else if data.is_object() {
        data.as_object_mut()
            .unwrap()
            .insert("models".to_string(), Value::Array(Vec::new()));
    }

    let mut entries: Vec<Map<String, Value>> = Vec::new();
    let mut aliases: Vec<String> = Vec::new();
    if let Some(list) = data.get("models").and_then(|v| v.as_array()) {
        for item in list {
            if let Some(o) = item.as_object() {
                entries.push(o.clone());
                aliases.push(
                    o.get("alias")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                );
            }
        }
    }

    let mut added = 0usize;
    let mut new_items: Vec<Value> = Vec::new();
    for f in missing {
        let alias = crate::model_config::suggest_model_alias(f, &aliases);
        let mut entry = Map::new();
        entry.insert("alias".to_string(), Value::String(alias.clone()));
        entry.insert(
            "model".to_string(),
            Value::String(f.to_string_lossy().into_owned()),
        );
        let defaults = match hw {
            Some(hw) if !hw.gpus.is_empty() => {
                let meta = crate::gguf::read_basalt_pack_meta(f);
                let summary = crate::gguf::gguf_summary(&meta);
                let arch = summary.arch.clone();
                let size = pack_total_size(f);
                crate::gguf::suggest_model_entry(&arch, &summary, hw, size)
            }
            _ => crate::model_config::model_entry_defaults(&entries, &alias),
        };
        for (k, v) in defaults {
            entry.insert(k, v);
        }
        new_items.push(Value::Object(entry.clone()));
        entries.push(entry);
        aliases.push(alias);
        added += 1;
    }
    if let Some(list) = data.get_mut("models").and_then(|v| v.as_array_mut()) {
        list.extend(new_items);
    }
    (added, removed)
}

// ---------------------------------------------------------------------------
// Launch keys parser (`parse_engine_cli_help`).
// ---------------------------------------------------------------------------

/// CLI flag token test (original `_cli_token_is_flag`).
fn cli_token_is_flag(tok: &str) -> bool {
    tok.starts_with("--")
        && tok.len() > 2
        && tok[2..]
            .chars()
            .next()
            .map(|c| c.is_alphanumeric())
            .unwrap_or(false)
        && tok[2..]
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-')
}

/// Placeholder token test (original `_cli_token_is_placeholder`).
fn cli_token_is_placeholder(tok: &str) -> bool {
    const WORDS: [&str; 13] = [
        "FILE", "PATH", "LIST", "NAME", "MODE", "DIR", "ID", "SECONDS", "MS", "MIN", "CHUNK",
        "VALUE", "LAMBDA",
    ];
    if WORDS.contains(&tok) {
        return true;
    }
    if tok.chars().count() == 1
        && tok
            .chars()
            .next()
            .map(|c| c.is_alphabetic() && c.is_uppercase())
            .unwrap_or(false)
    {
        return true;
    }
    tok.contains(['|', '=', '[', ','])
}

/// Parse `basalt --help` output into (key, description) pairs (original
/// `parse_engine_cli_help`): flags are lines indented by 2 spaces; description
/// continuations are more-indented lines; several flags on one line share the
/// block description; repeated keys join with a newline.
pub fn parse_cli_help(text: &str) -> Vec<(String, String)> {
    let mut entries: Vec<(String, Vec<String>)> = Vec::new();
    let mut cur_ids: Vec<usize> = Vec::new();
    let mut in_flags = false;
    for raw in text.lines() {
        if raw.starts_with("  --") && raw.len() > 3 && raw.as_bytes()[3] != b' ' {
            in_flags = true;
            let mut toks: Vec<(String, usize, usize)> = Vec::new();
            let mut start: Option<usize> = None;
            for (idx, ch) in raw.char_indices() {
                if ch.is_whitespace() {
                    if let Some(st) = start.take() {
                        toks.push((raw[st..idx].to_string(), st, idx));
                    }
                } else if start.is_none() {
                    start = Some(idx);
                }
            }
            if let Some(st) = start {
                toks.push((raw[st..].to_string(), st, raw.len()));
            }
            if toks.is_empty() || !cli_token_is_flag(&toks[0].0) {
                cur_ids.clear();
                continue;
            }
            entries.push((toks[0].0[2..].to_string(), Vec::new()));
            cur_ids = vec![entries.len() - 1];
            let mut desc_started = false;
            let mut prev_end: Option<usize> = None;
            for (tok, tok_start, tok_end) in toks.iter().skip(1) {
                let gap_ok = prev_end.map(|pe| tok_start - pe <= 2).unwrap_or(false);
                prev_end = Some(*tok_end);
                if !desc_started && cli_token_is_placeholder(tok) {
                    continue;
                }
                if !desc_started && gap_ok && cli_token_is_flag(tok) {
                    entries.push((tok[2..].to_string(), Vec::new()));
                    cur_ids.push(entries.len() - 1);
                    continue;
                }
                for ei in cur_ids.clone() {
                    entries[ei].1.push(tok.clone());
                }
                desc_started = true;
            }
            continue;
        }
        if raw.trim().is_empty() {
            in_flags = false;
            cur_ids.clear();
            continue;
        }
        if in_flags && !cur_ids.is_empty() && raw.starts_with("  ") {
            let frag = raw.trim().to_string();
            for ei in cur_ids.clone() {
                entries[ei].1.push(frag.clone());
            }
            continue;
        }
        if !raw.starts_with(' ') {
            in_flags = false;
            cur_ids.clear();
        }
    }
    let mut result: Vec<(String, String)> = Vec::new();
    let mut pos: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (key, parts) in entries {
        let desc = parts.join(" ").trim().to_string();
        match pos.get(&key) {
            Some(&i) => {
                if !desc.is_empty() {
                    result[i].1 = format!("{}\n{}", result[i].1, desc);
                }
            }
            None => {
                pos.insert(key.clone(), result.len());
                result.push((key, desc));
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cli_help_extracts_keys_and_descriptions() {
        let text = "usage: basalt serve [-- OPTS]\n\noptions:\n  --model FILE\n    the model to serve\n  --kv MODE, --gpu ID\n    kv format and gpu\n\n  --lazy\n    defer loading\nmore text\n";
        let keys = parse_cli_help(text);
        let get = |k: &str| keys.iter().find(|(n, _)| n == k).map(|(_, d)| d.clone());
        assert_eq!(get("model").as_deref(), Some("the model to serve"));
        assert_eq!(get("kv").as_deref(), Some("kv format and gpu"));
        assert_eq!(get("lazy").as_deref(), Some("defer loading"));
        assert!(keys.iter().any(|(n, _)| n == "gpu"));
    }

    #[test]
    fn models_check_reconciles_missing_and_stale() {
        let dir = std::env::temp_dir().join("bm_cfg_check_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("A.gguf.basalt");
        let b = dir.join("B-01.basalt");
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&b, b"x").unwrap();
        let listed = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect::<Vec<_>>();
        let info = parse_config_model_info(
            r#"{"models":[{"alias":"a","model":"/gone/old.basalt"}]}"#,
        )
        .unwrap();
        let missing = missing_model_files(&dir, &info.names);
        assert_eq!(missing.len(), 2);
        let mut data: Value = serde_json::from_str(
            r#"{"models":[{"alias":"a","model":"/gone/old.basalt"},{"alias":"rel","model":"rel.basalt"}]}"#,
        )
        .unwrap();
        let stale = stale_config_entries_from(
            r#"{"models":[{"alias":"a","model":"/gone/old.basalt"},{"alias":"rel","model":"rel.basalt"}]}"#,
        );
        assert_eq!(stale.len(), 1);
        let (added, removed) = apply_models_check(&mut data, &missing, &stale, None);
        assert_eq!((added, removed), (2, 1));
        let models = data["models"].as_array().unwrap();
        assert_eq!(models.len(), 3);
        assert!(models.iter().any(|m| m["model"] == "rel.basalt"));
        let _ = listed;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cursor_line_col_and_error_reason() {
        assert_eq!(cursor_line_col("ab\ncd", 4), (1, 1));
        let err = serde_json::from_str::<Value>("{bad").unwrap_err();
        assert!(!json_error_reason(&err).contains(" at line "));
    }
}
