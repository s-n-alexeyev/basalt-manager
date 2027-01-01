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

use egui::text::{LayoutJob, TextFormat};
use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Ui, pos2};
use serde_json::{Map, Value};

use crate::config_translate::{
    ValueFacts, config_value_facts, config_value_help, editor_entry_model, editor_hover_token,
    fetch_engine_translation, pack_value_facts,
};
use crate::gguf::Hardware;
use crate::i18n;
use crate::ui::Shared;
use crate::ui::vector_icons::VectorIcon;

fn json_token_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r#""(?:\\.|[^"\\])*"|[^\s{}\[\],:]+|[{}\[\],:]"#).unwrap())
}

fn json_number_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r#"^-?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?$"#).unwrap())
}

fn json_palette(t: &crate::theme::ThemeTokens) -> [Color32; 5] {
    [
        t.json_key.into(),         // key
        t.json_string.into(),      // string
        t.json_number.into(),      // number
        t.json_literal.into(),     // literal
        t.json_punctuation.into(), // punctuation
    ]
}

/// Original `_JsonHighlighter`: token regex per line, strings followed by `:`
/// are keys, numbers/literals/punctuation use the VS Code dark/light palette.
/// Returns `(text, color)` spans covering the whole input (newlines default).
fn json_highlight_spans(text: &str, t: &crate::theme::ThemeTokens) -> Vec<(String, Color32)> {
    let default = t.json_text.into();
    let pal = json_palette(t);
    let mut spans: Vec<(String, Color32)> = Vec::new();
    let lines: Vec<&str> = text.split('\n').collect();
    for (li, line) in lines.iter().enumerate() {
        let mut cursor = 0usize;
        for m in json_token_regex().find_iter(line) {
            if m.start() > cursor {
                spans.push((line[cursor..m.start()].to_string(), default));
            }
            let tok = m.as_str();
            let color = if tok.starts_with('"') {
                let tail = &line[m.end()..];
                let lead = tail.len() - tail.trim_start().len();
                if tail[lead..].starts_with(':') {
                    Some(pal[0])
                } else {
                    Some(pal[1])
                }
            } else if matches!(tok, "true" | "false" | "null") {
                Some(pal[3])
            } else if json_number_regex().is_match(tok) {
                Some(pal[2])
            } else if tok.len() == 1 && "{}[],:".contains(tok) {
                Some(pal[4])
            } else {
                None
            };
            match color {
                Some(c) => spans.push((tok.to_string(), c)),
                None => spans.push((tok.to_string(), default)),
            }
            cursor = m.end();
        }
        if cursor < line.len() {
            spans.push((line[cursor..].to_string(), default));
        }
        if li + 1 < lines.len() {
            spans.push(("\n".to_string(), default));
        }
    }
    spans
}

/// Layouter for the JsonCodeEditor: monospace, no wrapping (original
/// QPlainTextEdit default NoWrap), and `_JsonHighlighter` token colors.
fn build_json_layout_job(
    text: &str,
    font_id: FontId,
    line_height: f32,
    t: &crate::theme::ThemeTokens,
    fallback_color: Color32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    job.keep_trailing_whitespace = true;
    job.halign = egui::Align::LEFT;
    for (span, color) in json_highlight_spans(text, t) {
        // Invalid/unclassified tokens use the editor's normal text color, not
        // the highlighter's default literal.
        let c = if color == t.json_text.into() {
            fallback_color
        } else {
            color
        };
        job.append(
            &span,
            0.0,
            TextFormat {
                font_id: font_id.clone(),
                color: c,
                line_height: Some(line_height),
                ..Default::default()
            },
        );
    }
    job
}

#[derive(Debug, Clone)]
struct EditorHover {
    key: String,
    value: String,
    model_path: String,
    anchor: Pos2,
    since: Instant,
    timer_done: bool,
    /// Unique identity of this hover target (Python's `_tr_hov` tuple object).
    identity: u64,
}

#[derive(Debug, Clone)]
struct KeyPending {
    key: String,
    desc: String,
    anchor: Pos2,
    item_top: f32,
    since: Instant,
}

#[derive(Debug, Clone)]
struct KeyTarget {
    key: String,
    anchor: Pos2,
    item_top: f32,
    identity: u64,
}

/// Placement data of the translation/help bubble.
#[derive(Debug, Clone)]
struct BubbleAnchor {
    x: f32,
    /// Normally the bubble is placed at this y (below the editor anchor or
    /// below the key item).
    y_down: f32,
    /// For editor hover this is the editor anchor y; for key items this is the
    /// item top (original `mapTo(0, -bh - 4)` flip position).
    up_origin: f32,
    /// Whether the flip position uses the key-item rule (`item_top - bh - 4`).
    key_item_up: bool,
}

#[derive(Debug, Clone)]
struct BubbleState {
    text: String,
    anchor: BubbleAnchor,
}

#[derive(Debug, Clone)]
struct EditorDetect {
    key: String,
    value: String,
    model_path: String,
    anchor: Pos2,
}

#[derive(Debug, Clone)]
struct KeyDetect {
    key: String,
    desc: String,
    anchor: Pos2,
    item_top: f32,
}

#[derive(Debug, Clone)]
struct TrMsg {
    text: String,
    lang: String,
    source: String,
    translated: Option<String>,
    epoch: u64,
    target_id: Option<u64>,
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
    ApplyModels {
        missing: Vec<PathBuf>,
        stale: Vec<Value>,
    },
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
    /// «Translate» toolbar popup (service list) open state.
    tr_menu_open: bool,
    loaded_models: Vec<String>,
    loaded_rx: Option<Receiver<Vec<String>>>,
    monitor_url: String,
    api_key: String,
    tr_tx: mpsc::Sender<TrMsg>,
    tr_rx: Receiver<TrMsg>,
    /// In-flight `(text, lang, source)` triples (original `_tr_inflight`).
    tr_inflight: HashSet<(String, String, String)>,
    /// Incremented whenever the translation source changes.
    source_epoch: u64,
    /// Next unique target identity.
    next_target_id: u64,
    /// Editor hover target (`_tr_hov`): key/value under the cursor.
    editor_hover: Option<EditorHover>,
    /// Last right-click on the editor: the selection snapshot is restored
    /// while this window is hot (egui collapses the selection around the
    /// click); expires so later user selections are never reverted.
    right_click_at: Option<std::time::Instant>,
    /// Editor widget rect from the last frame: tells whether a right press
    /// landed on the editor before `show` runs (the press must start the
    /// restore window; waiting for the release loses the hold frames).
    editor_rect: Option<egui::Rect>,
    /// Editor scroll VIEWPORT rect from the last frame (the frameless
    /// editor's visible area; tests assert it stays viewport-sized and fills
    /// the pane to the bottom).
    editor_viewport: Option<egui::Rect>,
    /// Editor context menu state at the end of the last frame.
    ctx_menu_open: bool,
    /// Rect of the editor context menu shown last frame
    /// (see `widgets::context_menu_close_away`).
    menu_rect: Option<egui::Rect>,
    /// Editor selection snapshot from the last button-free frame: egui
    /// collapses the selection on ANY button press (its text-cursor
    /// interaction reacts to `any_pressed`), so the right-click that opens
    /// the context menu restores this snapshot right after `TextEdit::show`.
    sel_snapshot: Option<egui::text::CCursorRange>,
    /// Key-description hover currently under the pointer (for Enter/Leave).
    key_pointer_source: Option<(String, String)>,
    /// Key description timer (1000 ms in `_CliKeyItem`).
    key_pending: Option<KeyPending>,
    /// Key target after the timer fires (`_tr_item`).
    key_target: Option<KeyTarget>,
    /// 300 ms hide timer (`_tr_hide_timer`).
    hide_at: Option<Instant>,
    /// Last shown base text (`_tr_base_text`).
    tr_base_text: String,
    bubble: Option<BubbleState>,
    bubble_rect: Option<Rect>,
    bubble_pointer_inside: bool,
    keys_scroll_prev: egui::Vec2,
    fact_cache: HashMap<String, Option<ValueFacts>>,
    /// Modal message/question (QMessageBox analog; rendered as an overlay).
    /// Prompt-dialog continuations (proper dialog windows, reference
    /// standard): worker threads ask and report the answers back, drained in
    /// `render`.
    modal_rx: Option<Receiver<bool>>,
    pending_modal: Option<(ModalAction, bool)>,
    /// Worker channel for the engine's own preflight diagnostics
    /// (`config check`, `doctor`, `--gpu-plan`); the report opens as a modal
    /// once its turn comes (after any pending confirm dialog).
    diag_rx: Option<Receiver<crate::engine_diag::PreflightReport>>,
    pending_diag: Option<crate::engine_diag::PreflightReport>,
    models_dir: Option<PathBuf>,
    auto_checked: bool,
    /// Rendered as a sidebar page of the main window (user request
    /// 26.12.2026): Esc does not close, the toolbar drops the Close button.
    pub page_mode: bool,
    /// Set by the Close button; the host closes the viewport.
    pub should_close: bool,
}

fn onnx_tr_cache() -> &'static Mutex<HashMap<(String, String, String), String>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, String, String), String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Cap for the hover-translation cache (user request 22.12.2026: memory):
/// the static map used to grow for the whole session; reset when full.
const TR_CACHE_MAX: usize = 512;

fn cache_translation(text: &str, lang: &str, source: &str, translated: &str) {
    if let Ok(mut c) = onnx_tr_cache().lock() {
        if c.len() >= TR_CACHE_MAX {
            c.clear();
        }
        c.insert(
            (text.to_string(), lang.to_string(), source.to_string()),
            translated.to_string(),
        );
    }
}

fn cached_translation(text: &str, lang: &str, source: &str) -> Option<String> {
    onnx_tr_cache().lock().ok().and_then(|c| {
        c.get(&(text.to_string(), lang.to_string(), source.to_string()))
            .cloned()
    })
}

fn is_json_path(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().eq_ignore_ascii_case("json"))
        .unwrap_or(false)
}

fn saved_translate_source(cfg: &crate::config::Config) -> String {
    // Python `str(cfg.get("key_translate_source") or "google")` +
    // `findData(saved_source)`; an unknown value falls back to Google,
    // and values are compared exactly (no trimming).
    let raw = cfg
        .extra
        .get("key_translate_source")
        .and_then(|v| v.as_str())
        .unwrap_or("google");
    match raw {
        "mymemory" | "model" | "none" => raw.to_string(),
        _ => "google".to_string(),
    }
}

/// Selection snapshot transition for the editor context menu. egui's TextEdit
/// collapses the selection twice per right click: on the press (cursor
/// interaction reacts to `any_pressed`) AND on the release (the click
/// completes there and places the cursor). So the pre-press snapshot is
/// restored on both frames (`secondary_active` = press or release); frames
/// without buttons refresh the snapshot instead. Returns `None` when there is
/// nothing to restore.
pub(crate) fn ctx_menu_selection_transition(
    snapshot: &mut Option<egui::text::CCursorRange>,
    current: Option<egui::text::CCursorRange>,
    secondary_active: bool,
    force_window: bool,
    no_buttons_down: bool,
    menu_click: bool,
) -> Option<egui::text::CCursorRange> {
    // While the right button is down (`secondary_active`), and on button-free
    // frames of the restore window, the snapshot is authoritative.
    //
    // CRITICAL: `no_buttons_down` must mean "no button is currently HELD"
    // (`pointer.any_down()`), not "no press event this frame"
    // (`any_pressed()`): while the user keeps the right button pressed,
    // `any_pressed()` is already false, so the frames of the hold looked
    // button-free and refreshed the snapshot from the collapsed cursor egui
    // draws on the press frame — destroying the real selection before the
    // release restored it. That was the persistent selection loss.
    //
    // `menu_click`: a primary press while the context menu is open (clicking
    // a menu item, or clicking away to close it). egui collapses the
    // selection on ANY primary press (`pointer_interaction` reacts to
    // `any_pressed`), and on such a frame `no_buttons_down` is false (the
    // button is held), so the two conditions above never fire — without this
    // third one the selection died on the menu click (user hit
    // 26.12.2026: «почему после выбора контестного пункта меню в редакторе
    // или логе, выделение слетает»). Restoring here keeps the highlight and
    // makes «Copy» copy the real selection, like a native editor.
    if secondary_active || (force_window && no_buttons_down) || menu_click {
        return snapshot.clone();
    }
    if no_buttons_down {
        *snapshot = current;
    }
    None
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

        // Resolve the engine binary (for `--help` launch keys and the
        // preflight diagnostics): command mode uses the launch command's
        // argv[0], daemon mode the service target.
        let (engine_bin, _work_dir) = crate::engine_diag::resolve_engine_binary(&cfg, &shared.sudo);

        let (keys_rx, keys_state) = if let Some(bin) = engine_bin.clone() {
            // Spawn the help worker once (original loads on panel open; eager
            // loading keeps the first open instant).
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let out = crate::platform::hidden_command(&bin)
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
                let mut first_poll = true;
                loop {
                    let mut loaded: Vec<String> = Vec::new();
                    let client = reqwest::Client::builder()
                        .timeout(Duration::from_millis(2500))
                        .build()
                        .ok();
                    if let Some(client) = client {
                        let mut req =
                            client.get(format!("{}/v1/models", url.trim_end_matches('/')));
                        if !key.is_empty() {
                            req = req.header("Authorization", format!("Bearer {key}"));
                        }
                        if let Ok(resp) = req.send().await {
                            if resp.status() == reqwest::StatusCode::OK {
                                if let Ok(payload) = resp.json::<Value>().await {
                                    let states = crate::engine::parse_server_model_states(&payload);
                                    for (id, value) in states {
                                        if crate::engine::is_loaded_server_state(&value) {
                                            loaded.push(id);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // Always send the first poll (even empty) so the dialog can
                    // refresh the model-translation option; then only changes.
                    if loaded != prev || first_poll {
                        first_poll = false;
                        prev = loaded.clone();
                        if loaded_tx.send(loaded).is_err() {
                            break;
                        }
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            });
        }

        let (tr_tx, tr_rx) = mpsc::channel();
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
            tr_menu_open: false,
            loaded_models: Vec::new(),
            loaded_rx: Some(loaded_rx),
            monitor_url,
            api_key,
            tr_tx,
            tr_rx,
            tr_inflight: HashSet::new(),
            source_epoch: 0,
            next_target_id: 1,
            editor_hover: None,
            right_click_at: None,
            editor_rect: None,
            editor_viewport: None,
            ctx_menu_open: false,
            menu_rect: None,
            sel_snapshot: None,
            key_pointer_source: None,
            key_pending: None,
            key_target: None,
            hide_at: None,
            tr_base_text: String::new(),
            bubble: None,
            bubble_rect: None,
            bubble_pointer_inside: false,
            keys_scroll_prev: egui::Vec2::ZERO,
            fact_cache: HashMap::new(),
            modal_rx: None,
            pending_modal: None,
            diag_rx: None,
            pending_diag: None,
            models_dir,
            auto_checked: false,
            page_mode: false,
            should_close: false,
        };
        let _ = &mut app.keys_rx;
        app.load();
        // Original __init__ calls _refresh_translate_combo() unconditionally:
        // a persisted `model` source with no loaded ids resets to Google with
        // signals blocked (not persisted).
        app.refresh_translate_combo();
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

    fn fresh_target_id(&mut self) -> u64 {
        let id = self.next_target_id;
        self.next_target_id += 1;
        id
    }

    /// Current translation target identity (`_tr_anchor_target`): key item
    /// preferred, then editor hover tuple; `None` when neither exists.
    fn current_target_identity(&self) -> Option<u64> {
        if let Some(t) = &self.key_target {
            Some(t.identity)
        } else {
            self.editor_hover.as_ref().map(|h| h.identity)
        }
    }

    /// Key used in the model-translation prompt (`_tr_hover_key`).
    fn hover_key(&self) -> String {
        if let Some(t) = &self.key_target {
            return t.key.clone();
        }
        self.editor_hover
            .as_ref()
            .map(|h| h.key.clone())
            .unwrap_or_default()
    }

    /// `_refresh_translate_combo`: disable Model translation when no model is
    /// loaded; if it was selected, reset to Google WITHOUT persisting config
    /// (Qt signals are blocked during this reset).
    fn refresh_translate_combo(&mut self) {
        if self.translate_source == "model" && self.loaded_models.is_empty() {
            self.translate_source = "google".to_string();
        }
    }

    fn change_translate_source(&mut self, src: String) {
        if src == self.translate_source {
            return;
        }
        self.translate_source = src.clone();
        // `_on_translate_source_changed`: epoch guard + immediate hide (does
        // not cancel in-flight fetches; stale completions are discarded and
        // still cached), then persist the selected source.
        self.source_epoch += 1;
        self.hide_tr_now();
        self.persist_translate_source(&src);
    }

    /// `_tr_hide_now`: cancel the 300 ms timer, clear the key item target and
    /// hide the bubble. The editor hover tuple is deliberately kept, exactly
    /// like the original.
    fn hide_tr_now(&mut self) {
        self.hide_at = None;
        self.key_target = None;
        self.bubble = None;
        self.bubble_rect = None;
        self.bubble_pointer_inside = false;
    }

    /// `_tr_schedule_hide`: without a visible bubble just clear the key item;
    /// otherwise arm the 300 ms hide timer.
    fn schedule_hide(&mut self, now: Instant) {
        if self.bubble.is_none() {
            self.key_target = None;
            return;
        }
        self.hide_at = Some(now + Duration::from_millis(300));
    }

    /// `_tr_hov_leave`: source left the editor (or became an invalid token).
    fn editor_hov_leave(&mut self, now: Instant) {
        self.editor_hover = None;
        self.key_target = None;
        self.schedule_hide(now);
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

    /// `_render_tr_bubble`: base text plus the hovered VALUE's explanation
    /// and the model facts (when an editor hover target is active), anchored
    /// below the editor anchor or key item. The value line and the facts are
    /// locale-catalog text (deterministic translation); the base text is the
    /// machine-translated key description.
    fn render_tr_bubble(&mut self) {
        let mut text = self.tr_base_text.clone();
        if let Some(h) = self.editor_hover.clone() {
            let mut extras: Vec<String> = Vec::new();
            if let Some(vh) = config_value_help(&h.key, &h.value) {
                extras.push(vh);
            }
            if let Some(f) = self.facts_for_path(&h.model_path) {
                extras.extend(config_value_facts(&h.key, &h.value, Some(&f)));
            }
            if !extras.is_empty() {
                text = if text.is_empty() {
                    extras.join("\n")
                } else {
                    format!("{text}\n{}", extras.join("\n"))
                };
            }
        }
        if text.is_empty() {
            return;
        }
        let anchor = if let Some(t) = &self.key_target {
            BubbleAnchor {
                x: t.anchor.x,
                y_down: t.anchor.y,
                up_origin: t.item_top,
                key_item_up: true,
            }
        } else if let Some(h) = &self.editor_hover {
            BubbleAnchor {
                x: h.anchor.x,
                y_down: h.anchor.y,
                up_origin: h.anchor.y,
                key_item_up: false,
            }
        } else {
            return;
        };
        self.bubble = Some(BubbleState { text, anchor });
    }

    /// `_show_tr_bubble`.
    fn show_tr_bubble(&mut self, translated: String) {
        tr_debug("show_tr_bubble");
        self.tr_base_text = translated;
        self.render_tr_bubble();
    }

    /// Draw the open editor context menu; a click outside closes it.

    /// Context menu actions on the editor TextEdit state (Qt parity: copy the
    /// selection or the whole buffer, paste at the selection/cursor, select
    /// all). The persisted `TextEditState` carries selection + cursor.
    fn apply_ctx_action(&mut self, ctx: &egui::Context, action: &'static str, id: egui::Id) {
        use egui::text::{CCursor, CCursorRange};
        use egui::widgets::text_edit::TextEditState;

        let state_range = TextEditState::load(ctx, id)
            .and_then(|s| s.cursor.char_range())
            .filter(|r| !r.is_empty());
        match action {
            "copy" => {
                // Copy the SELECTION (user hit 29.12.2026: «копирование
                // выделенного текста не работает»): the restore in the menu
                // block has already written the preserved range back, and
                // the snapshot is the last-resort source. NO selection →
                // copy nothing: the old whole-buffer fallback silently
                // masked the selection loss.
                let range = state_range.or_else(|| self.sel_snapshot.filter(|r| !r.is_empty()));
                if let Some(r) = range {
                    let text = r.slice_str(&self.text).to_string();
                    if !text.is_empty() {
                        ctx.copy_text(text);
                    }
                }
            }
            "paste" => {
                let clip = arboard::Clipboard::new()
                    .and_then(|mut c| c.get_text())
                    .ok();
                let Some(clip) = clip else { return };
                let (start, end) = match state_range {
                    Some(r) => {
                        let sorted = r.as_sorted_char_range();
                        (sorted.start.0, sorted.end.0)
                    }
                    None => {
                        let n = self.text.chars().count();
                        (n, n)
                    }
                };
                let byte_start = char_index_to_byte(&self.text, start);
                let byte_end = char_index_to_byte(&self.text, end);
                self.text.replace_range(byte_start..byte_end, &clip);
                if let Some(mut state) = TextEditState::load(ctx, id) {
                    let new_pos = start + clip.chars().count();
                    state
                        .cursor
                        .set_char_range(Some(CCursorRange::one(CCursor::new(new_pos))));
                    state.store(ctx, id);
                }
            }
            "select_all" => {
                let n = self.text.chars().count();
                if let Some(mut state) = TextEditState::load(ctx, id) {
                    state
                        .cursor
                        .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(n))));
                    state.store(ctx, id);
                }
            }
            _ => {}
        }
        // The popup click may have cleared focus; egui collapses the
        // selection at the START of `show` without focus, so re-focus the
        // editor right after writing the new range/selection.
        ctx.memory_mut(|mem| mem.request_focus(id));
    }

    /// `_start_tr_for`.
    fn start_tr_for(&mut self, text: &str, lang: &str) {
        let raw_source = self.translate_source.clone();
        if raw_source == "none" {
            if self.key_target.is_some() {
                // Key descriptions: "Don't translate" hides the bubble.
                self.hide_tr_now();
            } else {
                // Editor help: show the source text (help + facts) immediately.
                self.show_tr_bubble(text.to_string());
            }
            return;
        }
        let source = if raw_source == "model"
            && (self.loaded_models.is_empty() || self.monitor_url.is_empty())
        {
            "google".to_string()
        } else {
            raw_source
        };
        if let Some(cached) = cached_translation(text, lang, &source) {
            tr_debug(&format!("start_tr_for: cache hit source={source}"));
            self.show_tr_bubble(cached);
            return;
        }
        tr_debug(&format!(
            "start_tr_for: fetch source={source} lang={lang} text={:?}",
            &text.chars().take(40).collect::<String>()
        ));
        self.start_tr_fetch(text, lang, &source);
    }

    /// `_start_tr_fetch`: deduplicated by `(text, lang, source)` in-flight set;
    /// captures target identity and source epoch; always computes the model
    /// fallback to Google when the model fetch fails and the target+epoch are
    /// still current.
    fn start_tr_fetch(&mut self, text: &str, lang: &str, source: &str) {
        let triple = (text.to_string(), lang.to_string(), source.to_string());
        if self.tr_inflight.contains(&triple) {
            tr_debug("start_tr_fetch: already inflight, skip");
            return;
        }
        tr_debug("start_tr_fetch: spawn");
        self.tr_inflight.insert(triple.clone());
        let target_id = self.current_target_identity();
        let epoch = self.source_epoch;
        let rt = self.shared.rt.clone();
        let monitor = self.monitor_url.clone();
        let api_key = self.api_key.clone();
        let model_id = self.loaded_models.first().cloned().unwrap_or_default();
        let key_for_prompt = self.hover_key();
        let tx = self.tr_tx.clone();
        let text_s = text.to_string();
        let lang_s = lang.to_string();
        let source_s = source.to_string();
        rt.spawn(async move {
            // Google rate-limits/blocks some clients (429) while MyMemory
            // stays up (and vice versa); the shared fallback keeps the hover
            // bubble alive across a single provider outage (user report: the
            // Google-translation bubble never showed).
            let translated = match source_s.as_str() {
                "google" | "mymemory" => {
                    crate::config_translate::fetch_translation_with_fallback(
                        &text_s, &lang_s, &source_s,
                    )
                    .await
                }
                "model" => {
                    // `_start_tr_for` already falls back to Google when no
                    // model is loaded or monitor_url is empty.
                    if model_id.is_empty() || monitor.is_empty() {
                        None
                    } else {
                        fetch_engine_translation(
                            &monitor,
                            &api_key,
                            &model_id,
                            &text_s,
                            &lang_s,
                            &key_for_prompt,
                        )
                        .await
                    }
                }
                _ => None,
            };
            let _ = tx.send(TrMsg {
                text: text_s,
                lang: lang_s,
                source: source_s,
                translated,
                epoch,
                target_id,
            });
        });
    }

    /// `_start_tr_fetch` completion callback.
    fn on_tr_complete(&mut self, msg: TrMsg) {
        let triple = (msg.text.clone(), msg.lang.clone(), msg.source.clone());
        self.tr_inflight.remove(&triple);
        let translated = msg.translated.unwrap_or_default();
        tr_debug(&format!(
            "on_tr_complete: source={} translated={} epoch_ok={} target_ok={} lang_ok={}",
            msg.source,
            !translated.is_empty(),
            msg.epoch == self.source_epoch,
            msg.target_id == self.current_target_identity(),
            i18n::current_lang() == msg.lang
        ));
        if translated.is_empty() {
            // Model provider failed: retry Google only while the source epoch
            // and the target identity are unchanged.
            if msg.source == "model"
                && msg.epoch == self.source_epoch
                && msg.target_id == self.current_target_identity()
            {
                self.start_tr_fetch(&msg.text, &msg.lang, "google");
            }
            return;
        }
        // Cache regardless of visibility, language, epoch or target changes.
        cache_translation(&msg.text, &msg.lang, &msg.source, &translated);
        if i18n::current_lang() != msg.lang
            || msg.epoch != self.source_epoch
            || msg.target_id != self.current_target_identity()
        {
            return;
        }
        self.show_tr_bubble(translated);
    }

    /// Description for an editor-hover key: the curated table first (richer,
    /// model-aware text), then the parsed `basalt --help` description so EVERY
    /// key gets a tooltip — not just the hardcoded 17 (user complaint
    /// 29.12.2026: «тултип появляется не для всех значений… нет ple-io»).
    fn hover_help_desc(&self, key: &str) -> Option<String> {
        crate::config_translate::hover_help_desc(&self.keys, key)
    }

    /// Whether an editor token gets a hover target: the key has a description
    /// (curated table OR the parsed `basalt --help`), the hovered value has a
    /// documented meaning, or the help is still loading (the async `keys_rx`
    /// result is re-checked by `editor_hover_show` once it arrives).
    fn token_hoverable(&self, key: &str, value: &str) -> bool {
        self.hover_help_desc(key).is_some()
            || config_value_help(key, value).is_some()
            || self.keys_state == KeysState::Loading
    }

    /// `_editor_hover_show` (1000 ms editor timer).
    fn editor_hover_show(&mut self, now: Instant) {
        let Some(h) = self.editor_hover.as_ref() else {
            return;
        };
        if h.timer_done {
            return;
        }
        if now.duration_since(h.since) < Duration::from_millis(1000)
            || !self.editor_hover.as_ref().is_some_and(|h| !h.timer_done)
        {
            return;
        }
        let (key, value) = {
            let h = self.editor_hover.as_ref().unwrap();
            (h.key.clone(), h.value.clone())
        };
        // The bubble needs at least one of: the key description (curated
        // table or parsed `basalt --help`), the value explanation. When
        // neither is available yet the help may still be loading (async
        // `keys_rx`): leave `timer_done` false so the next frames re-check.
        let help = self.hover_help_desc(&key);
        let has_value_help = config_value_help(&key, &value).is_some();
        if help.is_none() && !has_value_help {
            return;
        }
        let Some(h) = self.editor_hover.as_mut() else {
            return;
        };
        h.timer_done = true;
        let lang = i18n::current_lang();
        if lang == "en" {
            self.hide_tr_now();
            return;
        }
        // Stop the 300 ms hide timer, then fetch/show the help text.
        self.hide_at = None;
        match help {
            Some(help) => self.start_tr_for(&help, &lang),
            // No description (key absent from --help and the curated table)
            // but the value has a documented meaning: show the locale value
            // line (+ model facts appended by `render_tr_bubble`) directly.
            None => self.show_tr_bubble(String::new()),
        }
    }

    /// `_on_key_hover` (fires after the 1000 ms key-description timer).
    fn fire_key_hover(&mut self) {
        if !self
            .key_pending
            .as_ref()
            .is_some_and(|p| p.since.elapsed() >= Duration::from_millis(1000))
        {
            return;
        }
        let Some(p) = self.key_pending.take() else {
            return;
        };
        if p.desc.is_empty() {
            return;
        }
        let lang = i18n::current_lang();
        if lang == "en" {
            tr_debug("fire_key_hover: lang=en, no bubble");
            return;
        }
        tr_debug("fire_key_hover: 1000 ms elapsed, starting translation");
        // Stop hide timer, clear editor target, install the key item target.
        // The widget object identity is stable per key item (even after a
        // leave/re-enter), unlike editor hover tuple objects.
        self.hide_at = None;
        self.editor_hover = None;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(&p.key, &mut hasher);
        std::hash::Hash::hash(&p.desc, &mut hasher);
        let identity = std::hash::Hasher::finish(&hasher) | (1u64 << 63);
        let desc = p.desc.clone();
        self.key_target = Some(KeyTarget {
            key: p.key,
            anchor: p.anchor,
            item_top: p.item_top,
            identity,
        });
        self.start_tr_for(&desc, &lang);
    }

    fn check_models(&mut self, interactive: bool) {
        let Some(dir) = self.models_dir.clone() else {
            return;
        };
        if !dir.is_dir() {
            return;
        }
        let info = match parse_config_model_info(&self.text) {
            Some(i) => i,
            None => {
                if interactive {
                    self.request_modal(
                        i18n::tr("Error"),
                        i18n::tr("Invalid JSON in the editor — fix it first."),
                        ModalKind::Error,
                        ModalAction::Dismiss,
                    );
                }
                return;
            }
        };
        let missing = missing_model_files(&dir, &info.names);
        let stale = stale_config_entries_from(&self.text);
        if missing.is_empty() && stale.is_empty() {
            if interactive {
                // Models match: run the engine's own diagnostics (config
                // check, doctor --json, first model's --gpu-plan) and show
                // the combined preflight result.
                self.start_preflight();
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
        self.request_modal(
            i18n::tr("Check Models"),
            body,
            ModalKind::Confirm,
            ModalAction::ApplyModels { missing, stale },
        );
    }

    /// Start the engine's own preflight (config check + doctor + gpu-plan)
    /// for the current editor text. Without an engine binary fall back to the
    /// old "config matches" info box.
    fn start_preflight(&mut self) {
        if self.diag_rx.is_some() {
            return;
        }
        let Some(bin) = self.engine_bin.clone() else {
            self.request_modal(
                i18n::tr("Check Models"),
                i18n::tr("The config already matches the models directory."),
                ModalKind::Info,
                ModalAction::Dismiss,
            );
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.diag_rx = Some(rx);
        let text = self.text.clone();
        let models_dir = self.models_dir.clone();
        let shared = self.shared.clone();
        let (_exe, work_dir) =
            crate::engine_diag::resolve_engine_binary(&shared.config(), &shared.sudo);
        shared.rt.spawn(async move {
            let report = crate::engine_diag::run_preflight(
                Some(bin.as_path()),
                work_dir.as_deref(),
                &text,
                models_dir.as_deref(),
            )
            .await;
            let _ = tx.send(report);
        });
    }

    /// Drain the preflight worker report and show it as the next modal.
    fn drain_diag(&mut self) {
        if let Some(rx) = &self.diag_rx {
            let mut latest = None;
            let mut disconnected = false;
            loop {
                match rx.try_recv() {
                    Ok(r) => latest = Some(r),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if latest.is_some() || disconnected {
                self.diag_rx = None;
            }
            if let Some(r) = latest {
                self.pending_diag = Some(r);
            }
        }
        if self.modal_rx.is_none() {
            if let Some(report) = self.pending_diag.take() {
                let mut body = i18n::tr("The config already matches the models directory.");
                body.push('\n');
                body.push_str(&report.summary_lines().join("\n"));
                self.request_modal(
                    i18n::tr("Preflight check"),
                    body,
                    ModalKind::Info,
                    ModalAction::Dismiss,
                );
            }
        }
    }

    /// Open a confirm/info/error dialog through the prompt mechanism (proper
    /// dialog windows, reference standard): a worker thread asks and reports
    /// the answer back over a channel drained in `render`.
    fn request_modal(&mut self, title: String, body: String, kind: ModalKind, action: ModalAction) {
        let sh = self.shared.clone();
        let (tx, rx) = mpsc::channel();
        self.modal_rx = Some(rx);
        self.pending_modal = Some((action, kind == ModalKind::Confirm));
        match kind {
            ModalKind::Confirm => {
                std::thread::spawn(move || {
                    let yes = super::install::ask_question(&sh, &title, &body, false);
                    let _ = tx.send(yes);
                });
            }
            other => {
                std::thread::spawn(move || {
                    let level = if other == ModalKind::Error {
                        super::MessageLevel::Critical
                    } else {
                        super::MessageLevel::Info
                    };
                    super::install::message_box(&sh, level, &title, &body);
                    let _ = tx.send(false);
                });
            }
        };
    }

    /// Drain prompt-dialog answers reported by the worker threads.
    fn drain_modal_rx(&mut self) {
        if let Some(rx) = &self.modal_rx {
            let mut yes = None;
            while let Ok(v) = rx.try_recv() {
                yes = Some(v);
            }
            if let Some(yes) = yes {
                self.modal_rx = None;
                if yes {
                    if let Some((action, true)) = self.pending_modal.take() {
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
        self.request_modal(
            i18n::tr("Check Models"),
            i18n::tr_f(
                "Added {added} and removed {removed} entries. Review the text and save the file.",
                &[
                    ("added", &added.to_string()),
                    ("removed", &removed.to_string()),
                ],
            ),
            ModalKind::Info,
            ModalAction::Dismiss,
        );
    }

    fn save(&mut self) {
        let Some(path) = self.cfg_path.clone() else {
            self.request_modal(
                i18n::tr("Error"),
                i18n::tr("Engine config file was not found."),
                ModalKind::Error,
                ModalAction::Dismiss,
            );
            return;
        };
        if self.text == self.orig_text {
            self.should_close = true;
            return;
        }
        if is_json_path(&path) {
            if let Err(e) = serde_json::from_str::<Value>(&self.text) {
                let err = e.to_string();
                self.request_modal(
                    i18n::tr("Error"),
                    i18n::tr_f(
                        "The text is not valid JSON:\n{err}\n\nSave anyway?",
                        &[("err", &err)],
                    ),
                    ModalKind::Confirm,
                    ModalAction::SaveAnyway,
                );
                return;
            }
        }
        self.write_save();
    }

    fn write_save(&mut self) {
        let Some(path) = self.cfg_path.clone() else {
            return;
        };
        let mut text = self.text.trim_end_matches('\n').to_string();
        text.push('\n');
        let err = self.shared.sudo.write_text_file_if_changed(&path, &text);
        if err.is_empty() {
            self.should_close = true;
        } else {
            self.request_modal(
                i18n::tr("Error"),
                i18n::tr_f(
                    "Cannot save {path}: {err}",
                    &[("path", &path.to_string_lossy()), ("err", &err)],
                ),
                ModalKind::Error,
                ModalAction::Dismiss,
            );
        }
    }

    /// Render the dialog into `ui` (host viewport or legacy window): the
    /// dialog owns its toolbar band.
    pub fn render(&mut self, ui: &mut Ui) {
        self.render_with_toolbar(ui, true);
    }

    /// Engine page composition: everything except the toolbar band. The page
    /// renders [`Self::render_bar`] cells inside the unified main-window menu,
    /// so this body must not open another panel.
    pub(crate) fn render_page_body(&mut self, ui: &mut Ui) {
        self.render_with_toolbar(ui, false);
    }

    fn render_with_toolbar(&mut self, ui: &mut Ui, draw_toolbar: bool) {
        // Prompt-dialog continuations first (proper dialog windows).
        self.drain_modal_rx();
        self.drain_diag();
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
                // `apply_loaded_models`: early return when the list is unchanged.
                if v != self.loaded_models {
                    self.loaded_models = v;
                    // Refresh the combo's Model option; resets a selected
                    // model source to Google without persisting config.
                    self.refresh_translate_combo();
                }
            }
        }
        let mut incoming_tr: Vec<TrMsg> = Vec::new();
        loop {
            match self.tr_rx.try_recv() {
                Ok(m) => incoming_tr.push(m),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }

        // Constructor parity: auto-check the editor against the models folder.
        if !self.auto_checked {
            self.auto_checked = true;
            self.check_models(false);
        }

        // Escape closes the dialog (Qt QDialog reject); prompt dialogs are
        // separate windows and close themselves. As a sidebar page Esc is
        // inert (user request 26.12.2026: the config is a page now).
        if !self.page_mode && super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }
        if ui.input(|i| i.key_pressed(egui::Key::S) && i.modifiers.ctrl) && self.modal_rx.is_none()
        {
            self.save();
        }

        // JSON validation status (`_validate_json`).
        self.json_err = if self
            .cfg_path
            .as_ref()
            .map(|p| is_json_path(p))
            .unwrap_or(false)
        {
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

        // Unified top toolbar (user request 26.12.2026). The Engine page
        // renders the same cells in its single menu (`draw_toolbar == false`),
        // so the body does not open a second band here.
        if draw_toolbar {
            egui::Panel::top("engine_config_toolbar")
                .show_separator_line(false)
                .frame(crate::ui::widgets::toolbar_frame(ui))
                .show(ui, |ui| self.draw_bar_cells(ui));
        }

        let mut copied_key: Option<String> = None;
        let mut key_detected: Option<KeyDetect> = None;
        let mut keys_scroll_offset: Option<egui::Vec2> = None;

        if self.keys_visible {
            egui::Panel::right("config_keys")
                .resizable(false)
                .show_separator_line(false)
                .default_size(320.0)
                .min_size(220.0)
                // Bordered panel like the sidebar (user request 26.12.2026:
                // «само окно тоже сделай с рамкой»). The X close button is
                // gone — the toolbar arrow toggle closes the panel now.
                // The outer left margin keeps the uniform 8 px gap to the
                // content area (user hit 26.12.2026: «зачем прилипил 2 окна
                // вместе, я же говорил про промежутки») — same mechanism as
                // the toolbar band's outer bottom gap.
                .frame({
                    // Borderless panel (user decision 27.12.2026): fill only.
                    let fill = crate::ui::widgets::pane_fill(ui);
                    egui::Frame::new()
                        .fill(fill)
                        .corner_radius(egui::CornerRadius::same(crate::ui::widgets::CORNER_R as u8))
                        .inner_margin(egui::Margin::symmetric(8, 6))
                        .outer_margin(egui::Margin {
                            left: crate::ui::widgets::TOOLBAR_GAP as i8,
                            right: 0,
                            top: 0,
                            bottom: 0,
                        })
                })
                .show(ui, |ui| {
                    super::widgets::control_row(ui, |ui| {
                        let title = match &self.copy_feedback {
                            Some((k, _)) => i18n::tr_f("Copied: {key}", &[("key", k)]),
                            None => i18n::tr("Launch keys"),
                        };
                        ui.label(RichText::new(title).strong());
                    });
                    let keys_resp = ui.add(
                        super::widgets::text_field(&mut self.keys_filter)
                            .hint_text(i18n::tr("Filter keys…")),
                    );
                    if super::widgets::field_clear_button(
                        ui,
                        keys_resp.rect,
                        !self.keys_filter.trim().is_empty(),
                        &i18n::tr("Clear filter"),
                    ) {
                        self.keys_filter.clear();
                    }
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
                            let scroll_out = egui::ScrollArea::vertical()
                                .id_salt("config_keys_scroll")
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
                                            let mut desc_rect = None;
                                            if !desc.is_empty() {
                                                let resp = ui.add(
                                                    egui::Label::new(
                                                        RichText::new(desc.clone()).small().weak(),
                                                    )
                                                    .selectable(false)
                                                    .wrap(),
                                                );
                                                desc_rect = Some(resp.rect);
                                            }
                                            (kresp, desc_rect)
                                        });
                                        let item_rect = item_ir.response.rect;
                                        let (_kresp, desc_rect) = item_ir.inner;
                                        let click_resp = ui.interact(
                                            item_rect,
                                            ui.scope_id().with(("key_item", idx, key)),
                                            egui::Sense::click(),
                                        );
                                        if click_resp.clicked() {
                                            copied_key = Some(key.clone());
                                        }
                                        // The click overlay above spans the whole
                                        // item and steals `hovered()` from the
                                        // description label, so detect hover from the
                                        // stored label rect (respecting the scroll
                                        // viewport clip). Original `_CliKeyItem`:
                                        // only the description label starts the
                                        // 1000 ms timer; the bubble anchor is the
                                        // full item bottom-left + 4 px.
                                        if desc_hover_under_pointer(ui, desc_rect) {
                                            key_detected = Some(KeyDetect {
                                                key: key.clone(),
                                                desc: desc.clone(),
                                                anchor: pos2(
                                                    item_rect.left(),
                                                    item_rect.bottom() + 4.0,
                                                ),
                                                item_top: item_rect.top(),
                                            });
                                        }
                                    }
                                });
                            keys_scroll_offset = Some(scroll_out.state.clamped_offset());
                        }
                    }
                });
        }

        if let Some(key) = copied_key {
            // `_copy_key`: hide the bubble immediately, copy, show feedback.
            self.hide_tr_now();
            ui.ctx().copy_text(key.clone());
            self.copy_feedback = Some((key, Instant::now()));
        }
        if let Some(offset) = keys_scroll_offset {
            if offset != self.keys_scroll_prev {
                self.keys_scroll_prev = offset;
                // Both keys scroll bars call `_tr_hide_now` on valueChanged.
                self.hide_tr_now();
            }
        }

        let mut editor_detected: Option<EditorDetect> = None;
        // Central editor pane: editor fills the pane, JSON status sits below.
        egui::CentralPanel::no_frame().show(ui, |ui| {
            if !self.load_error.is_empty() {
                ui.colored_label(crate::ui::theme::current(ui).tokens.error, &self.load_error);
            }
            if let Some(p) = &self.cfg_path {
                let _ = p;
            }
            let avail_h = ui.available_height();
            // Reserve room for the JSON status line only when there is an
            // error; otherwise the editor fills the pane so its frame bottom
            // aligns with the content/sidebar bottom (identical margins, user
            // request 26.12.2026: «зачем снизу такой отступ??»).
            let editor_max_h = if self.json_err.is_some() {
                (avail_h - 24.0).max(60.0)
            } else {
                avail_h.max(60.0)
            };
            // Rounded input field like the engine Log tab (user request
            // 30.12.2026: «сделай скругленное поле ввдода, как в журнале»):
            // the editor surface is the same text-edit-tone rounded card with
            // an 8 px inner margin; the TextEdit itself stays borderless.
            let editor_field = egui::Frame::new()
                .fill(ui.visuals().text_edit_bg_color())
                .corner_radius(egui::CornerRadius::same(crate::ui::widgets::CORNER_R as u8))
                .inner_margin(egui::Margin::same(8));
            // Ctrl+wheel over the editor scales the same global table zoom as
            // every other table/window. The rect is captured before the field
            // allocation so hover hit-testing covers the whole editor surface.
            let editor_zoom_rect = ui.available_rect_before_wrap();
            crate::ui::widgets::wheel_zoom(ui, editor_zoom_rect);
            let editor_scroll_out = editor_field
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("engine_config_editor")
                        .max_height((editor_max_h - 16.0).max(24.0))
                        .show(ui, |ui| {
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                let style = ui.style().clone();
                                let mono_font = crate::ui::widgets::scale_font(
                                    &egui::TextStyle::Monospace.resolve(&style),
                                );
                                let text_color = ui.visuals().text_color();
                                let row_h = ui.fonts_mut(|f| f.row_height(&mono_font));
                                let line_h = row_h + ui.spacing().extra_text_line_spacing;
                                let line_count = self.text.split('\n').count().max(1);
                                let digits = line_count.to_string().len().max(1);
                                let sample = ui.fonts_mut(|f| {
                                    f.layout_no_wrap(
                                        "9".to_owned(),
                                        mono_font.clone(),
                                        Color32::WHITE,
                                    )
                                });
                                let gutter_w = 14.0 + 4.0 + sample.size().x * digits as f32;
                                let content_h = line_h * line_count as f32;
                                let (gutter_rect, _) = ui.allocate_exact_size(
                                    egui::vec2(gutter_w, content_h),
                                    egui::Sense::hover(),
                                );
                                let mut editor_snapshot: Option<(
                                    std::sync::Arc<egui::Galley>,
                                    Pos2,
                                    Option<egui::text::CCursorRange>,
                                )> = None;
                                let mut cfg_menu_action: Option<&'static str> = None;
                                let mut ed_id_out: Option<egui::Id> = None;
                                egui::ScrollArea::horizontal()
                                    .id_salt("engine_config_editor_h")
                                    .show(ui, |ui| {
                                        let mut layouter =
                                    |ui: &Ui, buf: &dyn egui::TextBuffer, _wrap_width: f32| {
                                        let style = ui.style();
                                        let font_id = crate::ui::widgets::scale_font(
                                            &egui::TextStyle::Monospace.resolve(style),
                                        );
                                        let row_h = ui.fonts_mut(|f| f.row_height(&font_id));
                                        let line_h = row_h + ui.spacing().extra_text_line_spacing;
                                        let theme = crate::ui::theme::current(ui);
                                        let body_color = theme.tokens.text.into();
                                        let job = build_json_layout_job(
                                            buf.as_str(),
                                            font_id,
                                            line_h,
                                            &theme.tokens,
                                            body_color,
                                        );
                                        ui.fonts_mut(|f| f.layout_job(job))
                                    };
                                        // Stable widget id: the pre-show and post-show
                                        // restores must address the exact same state
                                        // slot regardless of egui's auto-id sequence.
                                        let editor_id =
                                            egui::Id::unique("engine_config_editor_text");
                                        // A right PRESS over the editor starts the
                                        // restore window immediately (not on release):
                                        // egui collapses the selection on the press
                                        // frame and the user holds the button while
                                        // the menu opens. The rect is from the previous
                                        // frame (the widget is not shown yet).
                                        let press_origin = ui.ctx().input(|i| {
                                            if i.pointer.secondary_pressed() {
                                                i.pointer
                                                    .press_origin()
                                                    .or_else(|| i.pointer.interact_pos())
                                            } else {
                                                None
                                            }
                                        });
                                        if let (Some(p), Some(r)) = (press_origin, self.editor_rect)
                                        {
                                            if r.contains(p) {
                                                self.right_click_at =
                                                    Some(std::time::Instant::now());
                                            }
                                        }
                                        let protect_before = self
                                            .right_click_at
                                            .map(|t| {
                                                t.elapsed() < std::time::Duration::from_millis(600)
                                                    || self.ctx_menu_open
                                            })
                                            .unwrap_or(false);
                                        if protect_before {
                                            // Restore BEFORE `show` so the frame is
                                            // painted with the selection from the
                                            // start (a post-show restore only affects
                                            // the next frame), and keep focus so the
                                            // start-of-show no-focus collapse cannot
                                            // eat it.
                                            if let Some(mut state) =
                                                egui::widgets::text_edit::TextEditState::load(
                                                    ui.ctx(),
                                                    editor_id,
                                                )
                                            {
                                                if let Some(range) = self.sel_snapshot {
                                                    state.cursor.set_char_range(Some(range));
                                                    state.store(ui.ctx(), editor_id);
                                                }
                                            }
                                            ui.ctx().memory_mut(|mem| mem.request_focus(editor_id));
                                        }
                                        // Frameless editor (user request 28.12.2026:
                                        // «убери рамку в редакторе»): egui's TextEdit
                                        // style frame outlines the field with
                                        // `selection.stroke` while focused and the
                                        // widget `bg_stroke` otherwise — the border
                                        // seen around the editor. Passing an explicit
                                        // frame with the text-edit fill and NO stroke
                                        // removes it in every focus/hover state without
                                        // touching `selection.stroke` (that is the
                                        // selected-TEXT colour, not a border). Padding
                                        // mirrors the style frame so the layout stays
                                        // identical.
                                        let edit_frame = egui::Frame::new()
                                            .fill(Color32::TRANSPARENT)
                                            .inner_margin(egui::Margin::from(
                                                ui.spacing().button_padding,
                                            ));
                                        let output = egui::TextEdit::multiline(&mut self.text)
                                            .id(editor_id)
                                            .font(egui::TextStyle::Monospace)
                                            .desired_width(f32::INFINITY)
                                            .frame(edit_frame)
                                            .layouter(&mut layouter)
                                            .show(ui);
                                        // Right-click opens the editing context menu
                                        // (Copy / Paste / Select all), like the Qt
                                        // editor's native menu. egui's TextEdit
                                        // collapses the selection on ANY button press
                                        // (`pointer_interaction` reacts to
                                        // `any_pressed`), so the pre-press selection
                                        // is restored from the snapshot.
                                        let ed_id = output.response.response.id;
                                        let secondary =
                                            output.response.response.secondary_clicked();
                                        let secondary_pressed =
                                            ui.ctx().input(|i| i.pointer.secondary_pressed());
                                        let secondary_down =
                                            ui.ctx().input(|i| i.pointer.secondary_down());
                                        let primary_down =
                                            ui.ctx().input(|i| i.pointer.primary_down());
                                        // A primary press INSIDE the open menu (a menu
                                        // item click) must NOT end the restore window:
                                        // the item's click fires on the RELEASE frame,
                                        // where no press event exists anymore — ending
                                        // the window on the press frame lost the
                                        // selection exactly when Copy read it (user hit
                                        // 29.12.2026: «копирование выделенного текста не
                                        // работает, после нажатия пункта меню выделение
                                        // сбрасывается»).
                                        let primary_press_pos = ui.ctx().input(|i| {
                                            i.pointer
                                                .press_origin()
                                                .or_else(|| i.pointer.interact_pos())
                                        });
                                        let press_on_menu = primary_down
                                            && self.ctx_menu_open
                                            && primary_press_pos
                                                .map(|p| {
                                                    self.menu_rect
                                                        .map(|r| r.contains(p))
                                                        .unwrap_or(false)
                                                })
                                                .unwrap_or(false);
                                        if primary_down && !press_on_menu {
                                            // New primary interaction (new caret/
                                            // selection, drag, click away from the
                                            // menu): never fight it with the old
                                            // snapshot.
                                            self.right_click_at = None;
                                        }
                                        // Keyboard input (Esc closing the menu, typing)
                                        // means the user moved on: stop forcing the old
                                        // snapshot so it cannot override new edits.
                                        let keyboard_input = ui.ctx().input(|i| {
                                            i.events.iter().any(|e| {
                                                matches!(
                                                    e,
                                                    egui::Event::Key { pressed: true, .. }
                                                        | egui::Event::Text(_)
                                                        | egui::Event::Paste(_)
                                                )
                                            })
                                        });
                                        if keyboard_input {
                                            self.right_click_at = None;
                                        }
                                        if secondary
                                            || (secondary_pressed
                                                && press_origin
                                                    .map(|p| {
                                                        output.response.response.rect.contains(p)
                                                    })
                                                    .unwrap_or(false))
                                        {
                                            self.right_click_at = Some(std::time::Instant::now());
                                        }
                                        // Same context-menu mechanism and chrome as
                                        // the models table menu: egui context_menu
                                        // with flat items (user: "меню сделай такое
                                        // же, как в выборе модели, не делай разнобой").
                                        // A primary press outside the menu (starting
                                        // a drag selection or clicking elsewhere)
                                        // closes it at once, like a native editor menu.
                                        // Drawn BEFORE the selection restore: an item
                                        // click sets `cfg_menu_action` on the very
                                        // frame the restore decision is made (the
                                        // release frame of a slow click carries no
                                        // press event, so the action flag is the only
                                        // signal left that a menu item was clicked).
                                        super::widgets::context_menu_close_away(
                                            &output.response.response,
                                            &mut self.menu_rect,
                                            |ui| {
                                                if super::widgets::menu_item_icon(
                                                    ui,
                                                    &i18n::tr("Copy"),
                                                    true,
                                                    Some(VectorIcon::Copy),
                                                ) {
                                                    cfg_menu_action = Some("copy");
                                                    ui.close();
                                                }
                                                if super::widgets::menu_item_icon(
                                                    ui,
                                                    &i18n::tr("Paste"),
                                                    true,
                                                    Some(VectorIcon::Paste),
                                                ) {
                                                    cfg_menu_action = Some("paste");
                                                    ui.close();
                                                }
                                                if super::widgets::menu_item_icon(
                                                    ui,
                                                    &i18n::tr("Select all"),
                                                    true,
                                                    Some(VectorIcon::Check),
                                                ) {
                                                    cfg_menu_action = Some("select_all");
                                                    ui.close();
                                                }
                                            },
                                        );
                                        // egui collapses the selection on the press AND
                                        // on the release frame of a right click; restore
                                        // the snapshot on both, and on every frame the
                                        // right button stays held.
                                        let secondary_active =
                                            secondary || secondary_pressed || secondary_down;
                                        let force_window = self
                                            .right_click_at
                                            .map(|t| {
                                                t.elapsed() < std::time::Duration::from_millis(600)
                                                    || self.ctx_menu_open
                                            })
                                            .unwrap_or(false);
                                        let cur_range =
                                            egui::widgets::text_edit::TextEditState::load(
                                                ui.ctx(),
                                                ed_id,
                                            )
                                            .and_then(|s| s.cursor.char_range());
                                        // A primary press while the menu is open = a
                                        // click on a menu item (or away to close it):
                                        // keep the selection through the collapse.
                                        // A fast click delivers press and release in
                                        // ONE frame, so `primary_down` is already
                                        // false by the end of it — the press EVENT
                                        // must drive the restore too. A SLOW click
                                        // fires the item on the release frame, where
                                        // neither flag exists — there the action the
                                        // menu just recorded is the signal.
                                        let primary_press = ui.ctx().input(|i| {
                                            i.events.iter().any(|e| {
                                                matches!(
                                                    e,
                                                    egui::Event::PointerButton {
                                                        button: egui::PointerButton::Primary,
                                                        pressed: true,
                                                        ..
                                                    }
                                                )
                                            })
                                        });
                                        let menu_click = ((primary_down || primary_press)
                                            && self.ctx_menu_open)
                                            || cfg_menu_action.is_some();
                                        let restore = ctx_menu_selection_transition(
                                            &mut self.sel_snapshot,
                                            cur_range,
                                            secondary_active,
                                            force_window,
                                            ui.ctx().input(|i| !i.pointer.any_down()),
                                            menu_click,
                                        );
                                        // egui ALSO collapses the selection at the START
                                        // of `show` when the widget lacks focus
                                        // (`owns_ime_events == has_focus`), which ate the
                                        // selection on right click (and killed select-all).
                                        // Keep the focus on the editor through the right
                                        // click and the whole restore window.
                                        if secondary_active || force_window {
                                            ui.memory_mut(|mem| mem.request_focus(ed_id));
                                        }
                                        if let Some(range) = restore {
                                            if let Some(mut state) =
                                                egui::widgets::text_edit::TextEditState::load(
                                                    ui.ctx(),
                                                    ed_id,
                                                )
                                            {
                                                state.cursor.set_char_range(Some(range));
                                                state.store(ui.ctx(), ed_id);
                                                // The restore happens after this
                                                // frame's paint; request the next frame
                                                // so the selection is drawn even while
                                                // the button is held still.
                                                ui.ctx().request_repaint();
                                            }
                                        }
                                        ed_id_out = Some(ed_id);
                                        self.ctx_menu_open =
                                            output.response.response.context_menu_opened();
                                        self.editor_rect = Some(output.response.response.rect);
                                        if !self.ctx_menu_open
                                            && !secondary_down
                                            && !secondary_active
                                        {
                                            // Menu closed (Esc / click) or never opened:
                                            // the selection is restored and the editor
                                            // keeps focus; stop forcing the snapshot.
                                            self.right_click_at = None;
                                        }
                                        let pointer = ui.ctx().input(|i| i.pointer.hover_pos());
                                        if let Some(p) = pointer {
                                            if output.response.response.rect.contains(p) {
                                                let ccursor = output
                                                    .galley
                                                    .cursor_from_pos(p - output.galley_pos);
                                                let idx = ccursor.index.0;
                                                let (line_no, col_byte) =
                                                    cursor_line_col(&self.text, idx);
                                                let lines: Vec<String> = self
                                                    .text
                                                    .split('\n')
                                                    .map(|s| s.to_string())
                                                    .collect();
                                                if let Some(line) = lines.get(line_no) {
                                                    if let Some((key, value)) =
                                                        editor_hover_token(line, col_byte)
                                                    {
                                                        // Hoverable when the key has a
                                                        // description (curated table OR
                                                        // the parsed `basalt --help` —
                                                        // user request 29.12.2026:
                                                        // «"ple-io": "ram" не
                                                        // переводится»), the value has
                                                        // a documented meaning, or the
                                                        // help is still loading (the
                                                        // async `keys_rx` result is
                                                        // re-checked by
                                                        // `editor_hover_show` once it
                                                        // arrives).
                                                        if self.token_hoverable(&key, &value) {
                                                            let model_path =
                                                                editor_entry_model(&lines, line_no);
                                                            editor_detected = Some(EditorDetect {
                                                                key,
                                                                value,
                                                                model_path,
                                                                anchor: pos2(
                                                                    p.x,
                                                                    p.y + row_h + 6.0,
                                                                ),
                                                            });
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        editor_snapshot = Some((
                                            output.galley.clone(),
                                            output.galley_pos,
                                            output.cursor_range,
                                        ));
                                    });
                                if let Some(a) = cfg_menu_action.take() {
                                    if let Some(id) = ed_id_out {
                                        self.apply_ctx_action(ui.ctx(), a, id);
                                    }
                                }
                                if let Some((galley, galley_pos, cursor_range)) = editor_snapshot {
                                    let active_line = cursor_range
                                        .map(|r| cursor_line_col(&self.text, r.primary.index.0).0)
                                        .unwrap_or(0);
                                    let muted = text_color.gamma_multiply(140.0 / 255.0);
                                    let painter = ui.painter().with_clip_rect(gutter_rect);
                                    for (i, row) in galley.rows.iter().enumerate() {
                                        let y = galley_pos.y + row.rect().center().y;
                                        let color =
                                            if i == active_line { text_color } else { muted };
                                        painter.text(
                                            pos2(gutter_rect.right() - 8.0, y),
                                            Align2::RIGHT_CENTER,
                                            (i + 1).to_string(),
                                            mono_font.clone(),
                                            color,
                                        );
                                    }
                                }
                            });
                        })
                })
                .inner;
            // No frame around the editor (user request 27.12.2026: «тут тоже
            // надо убрать рамки»): the TextEdit's own frame stays suppressed,
            // and no static viewport border is drawn. The viewport rect is
            // still remembered for the geometry tests.
            self.editor_viewport = Some(editor_scroll_out.inner_rect);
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
                        .color(crate::ui::theme::current(ui).tokens.danger_hover),
                    )
                    .wrap(),
                );
            }
        });

        // ---- Translation hover state machine (exact Python timers) --------
        // 1000 ms editor timer, 1000 ms key-description timer, 300 ms hide
        // timer, in-flight dedupe by (text,lang,source), source epoch guard,
        // target identity guard and busy cursor while fetches are running.
        let now = Instant::now();
        let pointer = ui.ctx().input(|i| i.pointer.hover_pos());
        let over_bubble_prev = if self.bubble.is_some() {
            pointer
                .zip(self.bubble_rect)
                .map(|(p, r)| r.contains(p))
                .unwrap_or(false)
        } else {
            false
        };

        // Key description Enter/Leave (Qt `_CliKeyItem.eventFilter`).
        let key_now = if over_bubble_prev {
            None
        } else {
            key_detected.clone()
        };
        let key_sig = key_now.as_ref().map(|k| (k.key.clone(), k.desc.clone()));
        if self.key_pointer_source != key_sig {
            if self.key_pointer_source.is_some() {
                // Event Leave: stop the 1000 ms timer, emit hover_left.
                self.key_pending = None;
                self.schedule_hide(now);
            }
            if let Some(k) = &key_now {
                // Event Enter: starts the 1000 ms timer only (does not stop
                // an existing hide timer).
                self.key_pending = Some(KeyPending {
                    key: k.key.clone(),
                    desc: k.desc.clone(),
                    anchor: k.anchor,
                    item_top: k.item_top,
                    since: now,
                });
            }
            self.key_pointer_source = key_sig;
        } else if let (Some(p), Some(k)) = (self.key_pending.as_mut(), key_now.as_ref()) {
            p.anchor = k.anchor;
            p.item_top = k.item_top;
        }

        // Editor hover (`_editor_hover_at` / `_hov_leave`).
        let ed_now = if over_bubble_prev {
            None
        } else {
            editor_detected.clone()
        };
        match ed_now {
            Some(det) => {
                let same = self
                    .editor_hover
                    .as_ref()
                    .is_some_and(|h| h.key == det.key && h.value == det.value);
                if !same {
                    // New token: stop timer, hide bubble now, install new tuple.
                    // Same token returns early and keeps the original anchor.
                    self.hide_tr_now();
                    let identity = self.fresh_target_id();
                    self.editor_hover = Some(EditorHover {
                        key: det.key,
                        value: det.value,
                        model_path: det.model_path,
                        anchor: det.anchor,
                        since: now,
                        timer_done: false,
                        identity,
                    });
                }
            }
            None => {
                if self.editor_hover.is_some() {
                    self.editor_hov_leave(now);
                }
            }
        }

        // Timers fire.
        self.editor_hover_show(now);
        self.fire_key_hover();

        // Bubble enter/leave (`_TrBubble.enter_hold` / `left`).
        let over_now = if self.bubble.is_some() {
            pointer
                .zip(self.bubble_rect)
                .map(|(p, r)| r.contains(p))
                .unwrap_or(false)
        } else {
            false
        };
        if over_now {
            // Enter stops the 300 ms hide timer.
            self.hide_at = None;
        } else if self.bubble_pointer_inside {
            // Left schedules a fresh 300 ms hide.
            self.schedule_hide(now);
        }
        self.bubble_pointer_inside = over_now;

        // 300 ms hide timer expiry.
        if let Some(deadline) = self.hide_at {
            if now >= deadline {
                self.hide_tr_now();
            }
        }

        // Network completions: cache always; show only when visible
        // (dialog rendering), language/epoch/target all still match.
        for msg in incoming_tr {
            self.on_tr_complete(msg);
        }

        if self.modal_rx.is_none() {
            if let Some(bubble) = self.bubble.clone() {
                let rect = draw_tr_bubble(ui, &bubble.anchor, &bubble.text);
                self.bubble_rect = Some(rect);
            } else {
                self.bubble_rect = None;
            }
        } else {
            self.bubble_rect = None;
        }

        // Editor context menu (Copy / Paste / Select all) above everything.

        // Application-level busy cursor while any translation is in flight.
        if !self.tr_inflight.is_empty() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Progress);
        }

        // Hover timers, the in-flight fetch drain and the bubble draw all
        // need frames; the idle heartbeat is 1 Hz, so keep a fast tick while
        // any of them is live (otherwise the bubble lags seconds behind the
        // hover and can read as "never appears").
        if self.key_pending.is_some()
            || self.bubble.is_some()
            || self.editor_hover.is_some()
            || !self.tr_inflight.is_empty()
        {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }
    }
}

/// Debug trace for the translation-bubble pipeline (enable with
/// `BM_TR_DEBUG=1`); silent in normal runs.
fn tr_debug(msg: &str) {
    if std::env::var_os("BM_TR_DEBUG").is_some() {
        eprintln!("[tr] {msg}");
    }
}

/// Draw the translated/help bubble as a foreground popup with the original
/// width limit `min(480, max(160, dialog_width - 24))`, full natural text
/// height (no scrolling), horizontal clamping and flip-above when it would
/// overflow the bottom. Editor flip uses `max(8, y - bh - 4)`; a command key
/// item flips from its top edge (`item_top - bh - 4`).
fn draw_tr_bubble(ui: &Ui, anchor: &BubbleAnchor, text: &str) -> Rect {
    let content = ui.ctx().content_rect();
    let max_w = (content.width() - 24.0).max(160.0).min(480.0);
    let wrap_w = (max_w - 16.0).max(40.0);
    let style = ui.style().clone();
    let font_id = egui::TextStyle::Body.resolve(&style);
    let text_color = ui.visuals().text_color();
    let galley = ui
        .ctx()
        .fonts_mut(|f| f.layout(text.to_owned(), font_id, text_color, wrap_w));
    let bw = (galley.size().x + 16.0).min(max_w);
    let bh = galley.size().y + 16.0;
    let min_x = content.left() + 8.0;
    let max_x = (content.right() - bw - 8.0).max(min_x);
    let x = anchor.x.clamp(min_x, max_x);
    let mut y = anchor.y_down;
    if y + bh > content.bottom() - 8.0 {
        y = if anchor.key_item_up {
            anchor.up_origin - bh - 4.0
        } else {
            (anchor.up_origin - bh - 4.0).max(content.top() + 8.0)
        };
    }
    let resp = egui::Area::new(egui::Id::unique("engine_config_tr_bubble"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos2(x, y))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style())
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.set_max_width(wrap_w);
                    ui.add(egui::Label::new(text).wrap());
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
/// Byte offset of the `idx`-th char (clamped to the end); egui cursor
/// positions are char indexes while `String` edits are byte-based.
fn char_index_to_byte(text: &str, idx: usize) -> usize {
    if idx >= text.chars().count() {
        return text.len();
    }
    text.char_indices()
        .nth(idx)
        .map(|(b, _)| b)
        .unwrap_or(text.len())
}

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
        && tok[2..].chars().all(|c| c.is_alphanumeric() || c == '-')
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

/// Hover test for a key's description label. `Ui::rect_contains_pointer`
/// checks the pointer position, the current layer and the scroll viewport
/// clip, so the full-item click overlay on the same layer cannot mask it the
/// way `Label::hovered()` did.
fn desc_hover_under_pointer(ui: &Ui, desc_rect: Option<Rect>) -> bool {
    desc_rect.is_some_and(|rect| ui.rect_contains_pointer(rect))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctx_menu_selection_snapshot_survives_right_click() {
        let mk = |a: usize, b: usize| {
            egui::text::CCursorRange::two(egui::text::CCursor::new(a), egui::text::CCursor::new(b))
        };
        let ids = |o: &Option<egui::text::CCursorRange>| {
            o.map(|r| (r.primary.index.0, r.secondary.index.0))
        };
        let range = mk(3, 9);
        let expected = ids(&Some(range));
        let mut snap: Option<egui::text::CCursorRange> = None;
        // Button-free frame (menu closed): the snapshot picks up the live
        // selection.
        assert_eq!(
            ctx_menu_selection_transition(&mut snap, Some(range), false, false, true, false),
            None
        );
        assert_eq!(ids(&snap), expected);
        // Right-click press: egui already collapsed the selection — restore
        // the snapshot so Copy/Paste still see it.
        assert_eq!(
            ctx_menu_selection_transition(&mut snap, Some(mk(5, 5)), true, false, false, false),
            Some(range)
        );
        // HELD right button, next frame: no new press event, the cursor is
        // still collapsed in the live state, the button is still down — the
        // snapshot must be restored and MUST NOT be refreshed from the
        // collapsed state (this is what permanently destroyed the selection:
        // with `any_pressed()` the held frame looked button-free).
        assert_eq!(
            ctx_menu_selection_transition(&mut snap, Some(mk(5, 5)), true, true, false, false),
            Some(range)
        );
        assert_eq!(ids(&snap), expected);
        // Right-click RELEASE frame (egui collapses again here) — restore too.
        assert_eq!(
            ctx_menu_selection_transition(&mut snap, Some(mk(5, 5)), true, true, true, false),
            Some(range)
        );
        assert_eq!(ids(&snap), expected);
        // Button-free frame of the restore window (menu open).
        assert_eq!(
            ctx_menu_selection_transition(&mut snap, Some(mk(5, 5)), false, true, true, false),
            Some(range)
        );
        assert_eq!(ids(&snap), expected);
        // Force window with a button held (e.g. primary drag): no restore and
        // no snapshot refresh.
        assert_eq!(
            ctx_menu_selection_transition(&mut snap, Some(mk(5, 5)), false, true, false, false),
            None
        );
        assert_eq!(ids(&snap), expected);
        // Menu item click (primary press while the menu is open, button
        // held): egui collapses on the press frame and `no_buttons_down` is
        // false — the `menu_click` leg still restores the snapshot so the
        // highlight survives and Copy copies the real selection.
        assert_eq!(
            ctx_menu_selection_transition(&mut snap, Some(mk(5, 5)), false, true, false, true),
            Some(range)
        );
        assert_eq!(ids(&snap), expected);
        // A plain (non-secondary) button held: no restore, no refresh.
        assert_eq!(
            ctx_menu_selection_transition(&mut snap, None, false, false, false, false),
            None
        );
        assert_eq!(ids(&snap), expected);
        // Menu closed again: button-free frames refresh the snapshot with
        // the live (restored) selection.
        assert_eq!(
            ctx_menu_selection_transition(&mut snap, Some(range), false, false, true, false),
            None
        );
        assert_eq!(ids(&snap), expected);
        // Empty snapshot: nothing to restore.
        let mut empty: Option<egui::text::CCursorRange> = None;
        assert_eq!(
            ctx_menu_selection_transition(&mut empty, None, true, true, false, false),
            None
        );
    }

    #[test]
    fn translation_completion_shows_bubble_for_active_target() {
        // Locks the completion half of the hover-translation chain: with an
        // active key target (as fire_key_hover installs), a Google result
        // whose epoch/target/lang still match must raise the bubble.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = EngineConfigApp::new(shared);
        let identity = 7u64 | (1u64 << 63);
        app.key_target = Some(KeyTarget {
            key: "--kv".to_string(),
            anchor: egui::pos2(40.0, 120.0),
            item_top: 100.0,
            identity,
        });
        app.on_tr_complete(TrMsg {
            text: "KV cache format".to_string(),
            lang: i18n::current_lang(),
            source: "google".to_string(),
            translated: Some("Формат кэша KV".to_string()),
            epoch: app.source_epoch,
            target_id: Some(identity),
        });
        assert!(
            app.bubble.is_some(),
            "completion for the active target shows the bubble"
        );
    }

    #[test]
    fn google_rate_limit_falls_back_to_mymemory() {
        // Google 429s the reqwest client while MyMemory answers 200; the
        // shared fallback must still yield a translation (the hover bubble
        // used to stay empty whenever Google was blocked). No global i18n
        // mutation, so sibling tests are unaffected.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let got = rt.block_on(crate::config_translate::fetch_translation_with_fallback(
            "KV cache format and GPU",
            "ru",
            "google",
        ));
        assert!(
            got.is_some(),
            "google 429 must fall back to MyMemory so the bubble has text"
        );
    }

    /// The hover gate (user request 29.12.2026: «"ple-io": "ram" в редакторе
    /// не переводится»): a key outside the curated 17 must still become a
    /// hover target when the parsed `basalt --help` describes it, when the
    /// hovered value has a documented meaning, or while the help loads.
    #[test]
    fn editor_token_hoverable_gate() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = EngineConfigApp::new(shared);
        app.keys = vec![("ple-io".to_string(), "n-gram table reads.".to_string())];
        app.keys_state = KeysState::Ok;
        // ple-io: not curated, but the parsed --help description makes it
        // hoverable (the old gate only accepted the curated 17).
        assert!(app.token_hoverable("ple-io", "ram"));
        assert!(app.token_hoverable("ple-io", ""));
        // An unknown key with no description → no hover target.
        assert!(!app.token_hoverable("no-such-key", ""));
        assert!(!app.token_hoverable("no-such-key", "x"));
        // The value's documented meaning alone is enough (key absent from
        // --help and the curated table).
        assert!(app.token_hoverable("kv-pool", "full"));
        // While the help loads, every token is a candidate: the timer
        // re-checks once `keys_rx` delivers the descriptions.
        app.keys_state = KeysState::Loading;
        assert!(app.token_hoverable("anything", "x"));
    }

    /// Value-only hover: a key WITHOUT any description (absent from the
    /// curated table and from the parsed --help) but with a documented value
    /// meaning must still raise the bubble with the locale value line
    /// (user request 29.12.2026: «все переводились значения»).
    #[test]
    fn editor_hover_value_only_shows_bubble() {
        let _lang = crate::ui::lang_test_guard();
        let orig = i18n::current_lang();
        i18n::set_language("ru", None);
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = EngineConfigApp::new(shared);
        // `kv-pool` is outside the curated table; keep `keys` empty so no
        // description exists either — only the value meaning is left.
        app.keys.clear();
        app.keys_state = KeysState::Ok;
        app.editor_hover = Some(EditorHover {
            key: "kv-pool".to_string(),
            value: "full".to_string(),
            model_path: String::new(),
            anchor: egui::pos2(40.0, 120.0),
            since: Instant::now() - Duration::from_millis(1500),
            timer_done: false,
            identity: 3,
        });
        app.editor_hover_show(Instant::now());
        let text = app
            .bubble
            .as_ref()
            .expect("value-only hover must show the bubble")
            .text
            .clone();
        i18n::set_language(&orig, None);
        assert!(
            text.contains("KV"),
            "the ru value line must reach the bubble: {text:?}"
        );
    }

    /// Copy must copy the SELECTION, not the whole buffer (user hit
    /// 29.12.2026: «копирование выделенного текста не работает»): with a
    /// selection the command carries exactly the selected substring; with
    /// nothing selected NOTHING is copied (the old whole-buffer fallback is
    /// gone — it silently masked the selection loss).
    #[test]
    fn ctx_copy_copies_selection_not_whole_buffer() {
        let ctx = egui::Context::default();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = EngineConfigApp::new(shared);
        app.text = "alpha beta".to_string();
        let raw = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                pos2(0.0, 0.0),
                egui::vec2(600.0, 200.0),
            )),
            ..Default::default()
        };
        let copied_text = |out: egui::FullOutput| -> Option<String> {
            out.platform_output.commands.iter().find_map(|c| match c {
                egui::OutputCommand::CopyText(t) => Some(t.clone()),
                _ => None,
            })
        };
        // Selection over "beta" (chars 6..10).
        let ed_id = egui::Id::unique("ctx_copy_test_editor");
        let mut state = egui::widgets::text_edit::TextEditState::default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(6),
                egui::text::CCursor::new(10),
            )));
        state.store(&ctx, ed_id);
        let out = ctx.run_ui(raw(), |ui| {
            app.apply_ctx_action(ui.ctx(), "copy", ed_id);
        });
        let mut out = out;
        out.textures_delta.clear();
        assert_eq!(
            copied_text(out).as_deref(),
            Some("beta"),
            "Copy must carry exactly the selection"
        );
        // No selection and no snapshot → nothing copied.
        app.sel_snapshot = None;
        let ed_id2 = egui::Id::unique("ctx_copy_test_editor_empty");
        egui::widgets::text_edit::TextEditState::default().store(&ctx, ed_id2);
        let out2 = ctx.run_ui(raw(), |ui| {
            app.apply_ctx_action(ui.ctx(), "copy", ed_id2);
        });
        let mut out2 = out2;
        out2.textures_delta.clear();
        assert_eq!(
            copied_text(out2),
            None,
            "Copy without a selection must not copy the whole buffer"
        );
    }

    /// The frameless editor stays viewport-sized with long content: the
    /// visible scroll rect is far below the full text height, and no static
    /// pane-bordered frame is painted anywhere in the page (user request
    /// 27.12.2026: «тут тоже надо убрать рамки»).
    #[test]
    fn editor_has_no_frame_and_is_viewport_sized() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = EngineConfigApp::new(shared);
        app.text = (0..200)
            .map(|i| format!("  \"key_{i}\": {i},"))
            .collect::<Vec<_>>()
            .join("\n");
        let size = egui::vec2(900.0, 700.0);
        let ctx = egui::Context::default();
        let border = Color32::from_rgb(0x68, 0x6D, 0x77); // dark-theme pane border
        let raw = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw(), |ui| app.render(ui));
        out.textures_delta.clear();
        let viewport = app.editor_viewport.expect("editor viewport rect recorded");
        // Viewport-sized (well under the window height), NOT content-sized
        // (200 monospace lines would be several thousand px tall).
        assert!(
            viewport.height() < size.y,
            "editor viewport must be viewport-sized, got height {} for a {} px window",
            viewport.height(),
            size.y
        );
        // No pane-bordered frame anywhere in the page.
        let framed = out.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => {
                r.stroke.width > 0.0
                    && r.stroke.color == border
                    && r.corner_radius.nw == crate::ui::widgets::CORNER_R as u8
            }
            _ => false,
        });
        assert!(!framed, "the editor page must not paint a frame");
        // User report 30.12.2026: «сделай скругленное поле ввдода, как в
        // журнале» — the editor surface is a borderless rounded field in the
        // text-edit tone.
        let edit_fill = egui::Visuals::dark().text_edit_bg_color();
        let rounded_field = out.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => {
                r.fill == edit_fill
                    && r.stroke.width == 0.0
                    && r.corner_radius
                        == egui::CornerRadius::same(crate::ui::widgets::CORNER_R as u8)
                    && r.rect.width() > 300.0
                    && r.rect.height() > 200.0
            }
            _ => false,
        });
        assert!(
            rounded_field,
            "the config editor must sit in a rounded text-edit-tone field"
        );
        // Focused editor: egui's TextEdit style frame would outline itself
        // with `selection.stroke` while active (the visible border in the
        // user's screenshot, 28.12.2026). The explicit frameless frame keeps
        // it borderless in the active state too.
        ctx.memory_mut(|m| m.request_focus(egui::Id::unique("engine_config_editor_text")));
        let mut out_focus = ctx.run_ui(raw(), |ui| app.render(ui));
        out_focus.textures_delta.clear();
        let mut out_focus = ctx.run_ui(raw(), |ui| app.render(ui));
        out_focus.textures_delta.clear();
        let focused_border = out_focus.shapes.iter().any(|sh| match &sh.shape {
            egui::epaint::Shape::Rect(r) => {
                r.stroke.width > 0.0
                    && r.rect.contains(viewport.center())
                    && r.rect.width() > 100.0
                    && r.rect.height() > 60.0
            }
            _ => false,
        });
        assert!(
            !focused_border,
            "the focused editor must not paint a border around its content"
        );
        // Unused shapes kept for the border-color regression check above.
        let _ = out_focus;
    }

    #[test]
    fn editor_ctrl_wheel_uses_the_global_table_zoom() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = EngineConfigApp::new(shared);
        app.text = "{\n  \"key\": 1\n}".to_string();
        let size = egui::vec2(900.0, 700.0);
        let ctx = egui::Context::default();
        let old = crate::ui::widgets::table_zoom();
        crate::ui::widgets::set_table_zoom(1.0);
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(egui::pos2(
            size.x / 2.0,
            size.y / 2.0,
        )));
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 3.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::CTRL,
        });
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        out.textures_delta.clear();
        assert!(
            crate::ui::widgets::table_zoom() > 1.0,
            "Ctrl+wheel over the config editor must scale the global table zoom"
        );
        assert!(crate::ui::widgets::take_table_zoom().is_some());
        crate::ui::widgets::set_table_zoom(old);
    }

    /// With a valid (error-free) config the frameless editor fills the pane
    /// all the way to the bottom, so its viewport bottom aligns with the
    /// content/sidebar bottom (identical margins, user request 26.12.2026:
    /// «зачем снизу такой отступ??»). The 24 px for the JSON status line is
    /// reserved only when there is an error.
    #[test]
    fn editor_fills_to_bottom_when_json_valid() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = EngineConfigApp::new(shared);
        // Tall VALID json: no error line, content taller than the viewport.
        let mut lines = vec!["{".to_string()];
        for i in 0..198 {
            lines.push(format!("  \"key_{i}\": {i},"));
        }
        lines.push("  \"last\": 0".to_string());
        lines.push("}".to_string());
        app.text = lines.join("\n");
        let size = egui::vec2(900.0, 700.0);
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)),
                ..Default::default()
            },
            |ui| app.render(ui),
        );
        out.textures_delta.clear();
        assert!(app.json_err.is_none(), "test json must be valid");
        let viewport = app.editor_viewport.expect("editor viewport rect recorded");
        // The viewport bottom sits at the content bottom (size.y - 8), NOT
        // 24 px higher (the old unconditional reservation).
        assert!(
            viewport.bottom() > size.y - 20.0,
            "editor must fill to the bottom when json is valid, got bottom {} for a {} px window",
            viewport.bottom(),
            size.y
        );
    }

    #[test]
    fn key_description_hover_is_detected_under_click_overlay() {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(Rect::from_min_size(
            pos2(0.0, 0.0),
            egui::vec2(420.0, 240.0),
        ));
        let mut desc_rect: Option<Rect> = None;
        let mut item_rect: Option<Rect> = None;
        let mut detected = false;
        // First pass measures the layout; the second feeds a PointerMoved
        // event over the measured description rect while the click overlay
        // spans the whole key item (label + description) on the same layer.
        for pass in 0..2 {
            if pass == 1 {
                input.events.clear();
                let dr = desc_rect.expect("description rect measured on pass 0");
                input.events.push(egui::Event::PointerMoved(dr.center()));
            }
            let mut out = ctx.run_ui(input.clone(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let item_ir = ui.scope(|ui| {
                        let key = ui.add(
                            egui::Label::new(RichText::new("--kv").monospace().strong())
                                .selectable(false),
                        );
                        let desc = ui.add(
                            egui::Label::new(
                                RichText::new("KV cache format and GPU").small().weak(),
                            )
                            .selectable(false)
                            .wrap(),
                        );
                        (key, desc)
                    });
                    let ir = item_ir.response.rect;
                    let dr = item_ir.inner.1.rect;
                    let _click = ui.interact(
                        ir,
                        egui::Id::unique("cli_key_overlay"),
                        egui::Sense::click(),
                    );
                    if pass == 0 {
                        desc_rect = Some(dr);
                        item_rect = Some(ir);
                        assert!(!desc_hover_under_pointer(ui, None));
                    } else {
                        detected = desc_hover_under_pointer(ui, Some(dr));
                    }
                });
            });
            out.textures_delta.clear();
        }
        let dr = desc_rect.unwrap();
        let ir = item_rect.unwrap();
        assert!(
            ir.contains(dr.center()),
            "overlay spans the item including desc"
        );
        assert!(
            detected,
            "pointer over description must start the hover timer"
        );
    }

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
        let info =
            parse_config_model_info(r#"{"models":[{"alias":"a","model":"/gone/old.basalt"}]}"#)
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
    fn json_highlighter_follows_theme_palette() {
        let dark_tokens = crate::theme::ThemeTokens::basalt_dark(crate::theme::Rgb(139, 92, 246));
        let dark = json_highlight_spans(
            r#"{"key": "str", "n": -12.5e2, "b": true, "x": null}"#,
            &dark_tokens,
        );
        let by_text = |txt: &str| dark.iter().find(|(t, _)| t == txt).map(|(_, c)| *c);
        assert_eq!(by_text("\"key\""), Some(json_palette(&dark_tokens)[0]));
        assert_eq!(by_text("\"str\""), Some(json_palette(&dark_tokens)[1]));
        assert_eq!(by_text("-12.5e2"), Some(json_palette(&dark_tokens)[2]));
        assert_eq!(by_text("true"), Some(json_palette(&dark_tokens)[3]));
        assert_eq!(by_text("{"), Some(json_palette(&dark_tokens)[4]));
        let light_tokens = crate::theme::ThemeTokens::basalt_light(crate::theme::Rgb(109, 40, 217));
        let light = json_highlight_spans(r#"{"k": 1}"#, &light_tokens);
        assert!(
            light
                .iter()
                .any(|(t, c)| t == "\"k\"" && *c == json_palette(&light_tokens)[0])
        );
        assert!(
            light
                .iter()
                .any(|(t, c)| t == "1" && *c == json_palette(&light_tokens)[2])
        );
    }

    #[test]
    fn json_layout_job_preserves_full_text_without_wrap() {
        let input = "{\n  \"a\": [1, true, null]\n}\n";
        let tokens = crate::theme::ThemeTokens::basalt_dark(crate::theme::Rgb(139, 92, 246));
        let job = build_json_layout_job(
            input,
            FontId::monospace(13.0),
            17.0,
            &tokens,
            Color32::WHITE,
        );
        assert_eq!(job.text, input);
        assert_eq!(job.wrap.max_width, f32::INFINITY);
    }

    #[test]
    fn cursor_line_col_and_error_reason() {
        assert_eq!(cursor_line_col("ab\ncd", 4), (1, 1));
        let err = serde_json::from_str::<Value>("{bad").unwrap_err();
        assert!(!json_error_reason(&err).contains(" at line "));
    }

    /// Headless regression for the right-click selection loss: select text by
    /// dragging, press the right button and HOLD it across several frames,
    /// then release. The selection must survive the hold and the open context
    /// menu. The widget tree mirrors the dialog (vertical + horizontal
    /// ScrollArea, gutter, custom layouter); the restore logic mirrors the
    /// editor block. The old code refreshed the snapshot on the held frames
    /// (`any_pressed()` is already false there, `any_down()` is still true)
    /// and permanently lost the range.
    #[test]
    fn right_click_selection_survives_held_button_headless() {
        let ctx = egui::Context::default();
        let mut text = "alpha beta\ngamma delta\nepsilon zeta\nline four".to_string();
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(500.0, 300.0));
        let ed_id = egui::Id::unique("engine_config_editor_text_repro");
        let mut snapshot: Option<egui::text::CCursorRange> = None;
        let mut right_click_at: Option<std::time::Instant> = None;
        let mut editor_rect: Option<egui::Rect> = None;
        let ctx_menu_open = std::cell::Cell::new(false);
        let menu_rect = std::cell::RefCell::new(None::<egui::Rect>);
        let clicked_item = std::cell::Cell::new(None::<&'static str>);
        let map = |r: Option<egui::text::CCursorRange>| {
            r.map(|r| (r.primary.index.0, r.secondary.index.0))
        };
        type Painted = Option<(usize, usize)>;
        let mut frame = |events: Vec<egui::Event>| -> (Painted, Painted) {
            let press_origin = ctx.input(|i| {
                if i.pointer.secondary_pressed() {
                    i.pointer
                        .press_origin()
                        .or_else(|| i.pointer.interact_pos())
                } else {
                    None
                }
            });
            if let (Some(p), Some(r)) = (press_origin, editor_rect) {
                if r.contains(p) {
                    right_click_at = Some(std::time::Instant::now());
                }
            }
            let protect_before = right_click_at
                .map(|t| t.elapsed() < std::time::Duration::from_millis(600) || ctx_menu_open.get())
                .unwrap_or(false);
            if protect_before {
                if let Some(mut state) = egui::widgets::text_edit::TextEditState::load(&ctx, ed_id)
                {
                    if let Some(range) = snapshot {
                        state.cursor.set_char_range(Some(range));
                        state.store(&ctx, ed_id);
                    }
                }
                ctx.memory_mut(|mem| mem.request_focus(ed_id));
            }
            let mut painted = None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("engine_config_editor")
                            .max_height(250.0)
                            .show(ui, |ui| {
                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    let style = ui.style().clone();
                                    let mono_font = egui::TextStyle::Monospace.resolve(&style);
                                    let row_h = ui.fonts_mut(|f| f.row_height(&mono_font));
                                    let line_h = row_h + ui.spacing().extra_text_line_spacing;
                                    let line_count = text.split('\n').count().max(1);
                                    let digits = line_count.to_string().len().max(1);
                                    let sample = ui.fonts_mut(|f| {
                                        f.layout_no_wrap(
                                            "9".to_owned(),
                                            mono_font.clone(),
                                            Color32::WHITE,
                                        )
                                    });
                                    let gutter_w = 14.0 + 4.0 + sample.size().x * digits as f32;
                                    let content_h = line_h * line_count as f32;
                                    let _ = ui.allocate_exact_size(
                                        egui::vec2(gutter_w, content_h),
                                        egui::Sense::hover(),
                                    );
                                    egui::ScrollArea::horizontal()
                                        .id_salt("engine_config_editor_h")
                                        .show(ui, |ui| {
                                            let mut layouter =
                                                |ui: &Ui, buf: &dyn egui::TextBuffer, _w: f32| {
                                                    let style = ui.style();
                                                    let font_id =
                                                        egui::TextStyle::Monospace.resolve(style);
                                                    let row_h =
                                                        ui.fonts_mut(|f| f.row_height(&font_id));
                                                    let line_h = row_h
                                                        + ui.spacing().extra_text_line_spacing;
                                                    let theme = crate::ui::theme::current(ui);
                                                    let job = build_json_layout_job(
                                                        buf.as_str(),
                                                        font_id,
                                                        line_h,
                                                        &theme.tokens,
                                                        theme.tokens.text.into(),
                                                    );
                                                    ui.fonts_mut(|f| f.layout_job(job))
                                                };
                                            let output = egui::TextEdit::multiline(&mut text)
                                                .id(ed_id)
                                                .font(egui::TextStyle::Monospace)
                                                .desired_width(f32::INFINITY)
                                                .layouter(&mut layouter)
                                                .show(ui);
                                            painted = map(output.state.cursor.char_range());
                                            let secondary =
                                                output.response.response.secondary_clicked();
                                            let secondary_pressed =
                                                ui.ctx().input(|i| i.pointer.secondary_pressed());
                                            let secondary_down =
                                                ui.ctx().input(|i| i.pointer.secondary_down());
                                            let primary_down =
                                                ui.ctx().input(|i| i.pointer.primary_down());
                                            let primary_press_pos = ui.ctx().input(|i| {
                                                i.pointer
                                                    .press_origin()
                                                    .or_else(|| i.pointer.interact_pos())
                                            });
                                            let press_on_menu = primary_down
                                                && ctx_menu_open.get()
                                                && primary_press_pos
                                                    .map(|p| {
                                                        menu_rect
                                                            .borrow()
                                                            .map(|r| r.contains(p))
                                                            .unwrap_or(false)
                                                    })
                                                    .unwrap_or(false);
                                            if primary_down && !press_on_menu {
                                                right_click_at = None;
                                            }
                                            if secondary
                                                || (secondary_pressed
                                                    && press_origin
                                                        .map(|p| {
                                                            output
                                                                .response
                                                                .response
                                                                .rect
                                                                .contains(p)
                                                        })
                                                        .unwrap_or(false))
                                            {
                                                right_click_at = Some(std::time::Instant::now());
                                            }
                                            // Menu drawn BEFORE the restore
                                            // decision (mirrors the app): a
                                            // slow item click fires on the
                                            // release frame, where the only
                                            // signal left is `clicked_item`.
                                            super::super::widgets::context_menu_close_away(
                                                &output.response.response,
                                                &mut menu_rect.borrow_mut(),
                                                |ui| {
                                                    if super::super::widgets::menu_item(
                                                        ui, "Copy", true,
                                                    ) {
                                                        clicked_item.set(Some("copy"));
                                                        ui.close();
                                                    }
                                                    let _ = super::super::widgets::menu_item(
                                                        ui, "Paste", true,
                                                    );
                                                    let _ = super::super::widgets::menu_item(
                                                        ui,
                                                        "Select all",
                                                        true,
                                                    );
                                                },
                                            );
                                            let secondary_active =
                                                secondary || secondary_pressed || secondary_down;
                                            let force_window = right_click_at
                                                .map(|t| {
                                                    t.elapsed()
                                                        < std::time::Duration::from_millis(600)
                                                        || ctx_menu_open.get()
                                                })
                                                .unwrap_or(false);
                                            let cur_range =
                                                egui::widgets::text_edit::TextEditState::load(
                                                    ui.ctx(),
                                                    ed_id,
                                                )
                                                .and_then(|s| s.cursor.char_range());
                                            let primary_press = ui.ctx().input(|i| {
                                                i.events.iter().any(|e| {
                                                    matches!(
                                                        e,
                                                        egui::Event::PointerButton {
                                                            button: egui::PointerButton::Primary,
                                                            pressed: true,
                                                            ..
                                                        }
                                                    )
                                                })
                                            });
                                            let menu_click = ((primary_down || primary_press)
                                                && ctx_menu_open.get())
                                                || clicked_item.get().is_some();
                                            let restore = ctx_menu_selection_transition(
                                                &mut snapshot,
                                                cur_range,
                                                secondary_active,
                                                force_window,
                                                ui.ctx().input(|i| !i.pointer.any_down()),
                                                menu_click,
                                            );
                                            if secondary_active || force_window {
                                                ui.ctx().memory_mut(|mem| mem.request_focus(ed_id));
                                            }
                                            if let Some(range) = restore {
                                                if let Some(mut state) =
                                                    egui::widgets::text_edit::TextEditState::load(
                                                        ui.ctx(),
                                                        ed_id,
                                                    )
                                                {
                                                    state.cursor.set_char_range(Some(range));
                                                    state.store(ui.ctx(), ed_id);
                                                    ui.ctx().request_repaint();
                                                }
                                            }
                                            ctx_menu_open.set(
                                                output.response.response.context_menu_opened(),
                                            );
                                            editor_rect = Some(output.response.response.rect);
                                            if !ctx_menu_open.get()
                                                && !secondary_down
                                                && !secondary_active
                                            {
                                                right_click_at = None;
                                            }
                                        });
                                });
                            });
                    });
                },
            );
            out.textures_delta.clear();
            let end = map(egui::widgets::text_edit::TextEditState::load(&ctx, ed_id)
                .and_then(|s| s.cursor.char_range()));
            (painted, end)
        };
        let p1 = egui::pos2(100.0, 30.0);
        let p2 = egui::pos2(100.0, 60.0);
        let pb = |pos: egui::Pos2, button: egui::PointerButton, pressed: bool| {
            egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::default(),
            }
        };
        frame(Vec::new());
        frame(vec![egui::Event::PointerMoved(p1)]);
        frame(vec![pb(p1, egui::PointerButton::Primary, true)]);
        frame(vec![egui::Event::PointerMoved(p2)]);
        frame(vec![pb(p2, egui::PointerButton::Primary, false)]);
        let (selected_paint, _) = frame(Vec::new());
        let sel = selected_paint.expect("drag selection painted");
        assert!(sel.0 != sel.1, "drag selection expected: {sel:?}");
        // Right press, then KEEP the button held for two frames (no events).
        let _press = frame(vec![pb(p2, egui::PointerButton::Secondary, true)]);
        let (held1_paint, _) = frame(Vec::new());
        let (held2_paint, held2_state) = frame(Vec::new());
        let (rel_paint, _) = frame(vec![pb(p2, egui::PointerButton::Secondary, false)]);
        let (post1_paint, _) = frame(Vec::new());
        let (post2_paint, post2_state) = frame(Vec::new());
        let is_sel = |r: Painted| r == Some(sel);
        assert!(
            is_sel(held1_paint),
            "selection lost while the right button is held: {held1_paint:?} (selected {sel:?})"
        );
        assert!(is_sel(held2_paint), "held frame 2: {held2_paint:?}");
        assert!(
            is_sel(held2_state),
            "state after held frame 2: {held2_state:?}"
        );
        assert!(
            is_sel(rel_paint),
            "selection lost on release: {rel_paint:?}"
        );
        assert!(
            is_sel(post1_paint),
            "selection lost with the menu: {post1_paint:?}"
        );
        assert!(is_sel(post2_paint), "post frame 2: {post2_paint:?}");
        assert!(
            is_sel(post2_state),
            "state after menu open: {post2_state:?}"
        );
        assert!(ctx_menu_open.get(), "context menu expected after release");

        // Typical editor behavior: with the menu open, starting a new drag
        // selection (primary press outside the menu) closes it IMMEDIATELY
        // on the press frame (egui's stock context_menu stayed open because
        // a drag registers no click).
        let mrect = menu_rect.borrow().expect("menu rect saved while open");
        assert!(
            !mrect.contains(p1),
            "test expects p1 outside the menu: p1={p1:?} menu={mrect:?}"
        );
        let _ = frame(vec![pb(p1, egui::PointerButton::Primary, true)]);
        assert!(
            !ctx_menu_open.get(),
            "context menu must close on primary press outside the menu"
        );
        let _ = frame(vec![egui::Event::PointerMoved(p2)]);
        let (new_sel_paint, _) = frame(vec![pb(p2, egui::PointerButton::Primary, false)]);
        assert!(
            new_sel_paint.map(|(a, b)| a != b).unwrap_or(false),
            "drag selection after menu close expected: {new_sel_paint:?}"
        );
        assert!(
            !ctx_menu_open.get(),
            "menu must stay closed after selection"
        );

        // Right-click opens the menu again; a primary press on the first
        // item must NOT close the menu before the release, and the item's
        // click fires on release.
        frame(vec![pb(p2, egui::PointerButton::Secondary, true)]);
        frame(vec![pb(p2, egui::PointerButton::Secondary, false)]);
        // The popup's first frame is egui's invisible sizing pass (its rect is
        // still at the origin); one more pass settles it at the pointer.
        let _ = frame(Vec::new());
        assert!(ctx_menu_open.get(), "menu reopened on right click");
        let mrect = menu_rect.borrow().expect("menu rect saved");
        let item_pt = egui::pos2(mrect.center().x, mrect.top() + 12.0);
        frame(vec![pb(item_pt, egui::PointerButton::Primary, true)]);
        assert!(
            ctx_menu_open.get(),
            "press on a menu item must keep the menu open until release"
        );
        let (_, end_state) = frame(vec![pb(item_pt, egui::PointerButton::Primary, false)]);
        assert_eq!(
            clicked_item.get(),
            Some("copy"),
            "menu item click must fire"
        );
        assert!(!ctx_menu_open.get(), "menu closes after item click");
        // THE REGRESSION (user hit 29.12.2026: «копирование выделенного
        // текста не работает, после нажатия пункта меню выделение
        // сбрасывается»): on the RELEASE frame of a slow menu-item click no
        // press event exists and `primary_down` is already false, so the
        // old code refreshed the snapshot from the collapsed cursor — Copy
        // then read an empty range (and fell back to the whole buffer).
        // The restore window must survive the click: the state right after
        // the release frame (what Copy reads) is still the selection.
        assert_eq!(
            end_state,
            Some(sel),
            "selection must survive the menu-item release frame (Copy reads {end_state:?}, expected {sel:?})"
        );
    }
}

impl EngineConfigApp {
    /// Toolbar cells (Save / Check Models / Translate / Launch keys), WITHOUT
    /// a panel/frame: `render` wraps them in the dialog's toolbar band, while
    /// the Engine page renders them inside the unified main-window menu. The
    /// cells handle their own actions, so both hosts behave identically.
    fn draw_bar_cells(&mut self, ui: &mut Ui) {
        let models_enabled = self
            .models_dir
            .as_ref()
            .map(|p| p.is_dir())
            .unwrap_or(false);
        let has_model = !self.loaded_models.is_empty();
        let keys_enabled = self.engine_bin.is_some();

        let mut close_clicked = false;
        let mut save_clicked = false;
        let mut check_clicked = false;
        let mut keys_toggle_clicked = false;
        let mut source_choice: Option<String> = None;
        // Popup open state lives in a local copy so the menu closure can
        // mutate it without borrowing `self` mutably (the toolbar closure
        // only reads `self.translate_source` etc.); written back below.
        let mut tr_menu_open = self.tr_menu_open;

        // Unified top toolbar (user request 26.12.2026): Check Models,
        // Launch keys, translation combo, Save and Close in one row — the old
        // bottom row is gone. The panel/frame belongs to the caller, never to
        // these cells (the old nested panel doubled the band on the Engine
        // page and in the standalone dialog).
        ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    use crate::ui::vector_icons::VectorIcon;
                    // «Save» is always the leftmost cell (user request
                    // 26.12.2026: «сохранить всегда и везде крайняя левая
                    // кнопка»).
                    if crate::ui::widgets::tool_button(
                        ui,
                        VectorIcon::Save,
                        &i18n::tr("Save"),
                        true,
                    )
                    .clicked()
                    {
                        save_clicked = true;
                    }
                    if models_enabled {
                        if crate::ui::widgets::tool_button(
                            ui,
                            VectorIcon::Search,
                            &i18n::tr("Check Models"),
                            true,
                        )
                        .clicked()
                        {
                            check_clicked = true;
                        }
                    }
                    // The «Launch keys» toolbar button is gone (user request
                    // 26.12.2026): a right-aligned arrow toggle now controls
                    // the keys panel — see the end of the toolbar.
                    // «Translate» toolbar button (user request 26.12.2026:
                    // «сделай заголовок кнопки Перевод», not the selected
                    // service name «Перевод Google»): a compact ribbon cell
                    // whose popup lists the translation services. The Google
                    // entry is the plain brand «Google» (user: «оставь просто
                    // Google»). Standard Lucide «languages» glyph.
                    // Active service always visible on a second caption line
                    // (user request 26.12.2026: «чтобы было видно чем
                    // осуществляется перевод»): short name of the current
                    // source under the «Перевод» caption.
                    let tr_sub = match self.translate_source.as_str() {
                        "mymemory" => i18n::tr("MyMemory"),
                        // Same key as the menu item: the caption must read
                        // «Моделью», not the bare noun «Модель» (user hit
                        // 26.12.2026: «почему по русски перевод модель,
                        // должно быть перевод моделью»). The bare-noun key
                        // «Model» belongs to Bench/Models headers.
                        "model" => i18n::tr("Model translation"),
                        "none" => i18n::tr("Off"),
                        _ => i18n::tr("Google"),
                    };
                    let tr_btn = crate::ui::widgets::tool_button_sub(
                        ui,
                        VectorIcon::Translate,
                        &i18n::tr("Translate"),
                        &tr_sub,
                        true,
                    );
                    // `on_hover_text` consumes the Response; rebind so the
                    // same response still serves the click toggle and the
                    // popup anchor below.
                    let tr_btn = tr_btn.on_hover_text(i18n::wrap_tip(
                        &i18n::tr(
                            "Translation method for key descriptions on hover; the model option needs a model loaded in the engine",
                        ),
                        50,
                    ));
                    if tr_btn.clicked() {
                        tr_menu_open = !tr_menu_open;
                    }
                    let mut picked_source: Option<String> = None;
                    egui::Popup::from_response(&tr_btn)
                        .open_bool(&mut tr_menu_open)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .layout(egui::Layout::top_down_justified(egui::Align::Min))
                        .show(|ui| {
                            let options = [
                                ("google", i18n::tr("Google")),
                                ("mymemory", i18n::tr("MyMemory")),
                                ("model", i18n::tr("Model translation")),
                                ("none", i18n::tr("Don't translate")),
                            ];
                            for (val, label) in options {
                                // «Model translation» needs a model loaded in
                                // the engine (same guard as the old combo).
                                let enabled = val != "model" || has_model;
                                let mark =
                                    if self.translate_source == val { "✓ " } else { "" };
                                if crate::ui::widgets::menu_item(
                                    ui,
                                    &format!("{mark}{label}"),
                                    enabled,
                                ) {
                                    picked_source = Some(val.to_string());
                                }
                            }
                        });
                    if let Some(src) = picked_source {
                        source_choice = Some(src);
                        tr_menu_open = false;
                    }
                    // No group separator after the Translate cell (user
                    // request 26.12.2026: «зачем этот разделитель, я не
                    // просил его!») — in page mode nothing follows it on the
                    // left (Close is hidden), so the line dangles in emptiness.
                    // The Close button belongs to the dialog era; as a sidebar
                    // page there is nothing to close (user request 26.12.2026).
                    if !self.page_mode
                        && crate::ui::widgets::tool_button(
                            ui,
                            VectorIcon::Close,
                            &i18n::tr("Close"),
                            true,
                        )
                        .clicked()
                    {
                        close_clicked = true;
                    }
                    // Right-aligned arrow toggle for the launch-keys panel.
                    // The arrow points where the panel travels (user request
                    // 26.12.2026: «стрелки для действий поменяй местами»):
                    // hidden → ‹ (click opens, panel slides in from the
                    // right edge), shown → › (click collapses toward the
                    // edge). Caption «Launch keys» added per user request
                    // («сделай подпись, а не только стрелки»).
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let arrow_icon = if self.keys_visible {
                            VectorIcon::TriangleRight
                        } else {
                            VectorIcon::TriangleLeft
                        };
                        let tip = if !keys_enabled {
                            i18n::tr("Engine help is not available")
                        } else if self.keys_visible {
                            i18n::tr("Hide keys")
                        } else {
                            i18n::tr("Launch keys")
                        };
                        if crate::ui::widgets::tool_button(
                            ui,
                            arrow_icon,
                            &i18n::tr("Launch keys"),
                            keys_enabled,
                        )
                        .on_hover_text(i18n::wrap_tip(&tip, 50))
                        .clicked()
                        {
                            keys_toggle_clicked = true;
                        }
                    });
        });

        self.tr_menu_open = tr_menu_open;
        if keys_toggle_clicked {
            self.keys_visible = !self.keys_visible;
        }
        if let Some(src) = source_choice {
            self.change_translate_source(src);
        }
        if check_clicked {
            self.check_models(true);
        }
        if save_clicked && self.modal_rx.is_none() {
            self.save();
        }
        if close_clicked {
            self.should_close = true;
        }
    }

    /// Public entry for the Engine page top bar: draws the config toolbar
    /// cells (and handles their actions) into the given ui. The caller owns
    /// the surrounding toolbar panel.
    pub fn render_bar(&mut self, ui: &mut Ui) {
        self.draw_bar_cells(ui);
    }
}
