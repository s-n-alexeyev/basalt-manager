//! Models Manager dialog: local `.basalt` packs with update detection, the
//! official HF catalog, HF-wide search, and resumable downloads with live
//! progress. Mirrors the core of the Python `ModelsManagerDialog`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};

use egui::{RichText, Ui};
use regex::Regex;

use crate::i18n;
use crate::models::{self, LocalModel, RemoteModel, ScanResult};
use crate::transfer::{self, TransferPhase, TransferSpec, TransferState};
use crate::ui::Shared;

/// Horizontal splitter handle width and minimum pane width (the original
/// QSplitter never collapses its children: `setChildrenCollapsible(False)`).
const SPLIT_HANDLE_W: f32 = 6.0;
const SPLIT_MIN_SIDE: f32 = 220.0;
/// Default split sizes `[640, 400]` (original `splitter.setSizes([640, 400])`).
const SPLIT_DEFAULT: (f32, f32) = (640.0, 400.0);

pub struct ModelsApp {
    shared: Shared,
    models_dir: PathBuf,
    owner: String,

    scanning: bool,
    scan_rx: Option<mpsc::Receiver<ScanResult>>,
    local: Vec<LocalModel>,
    remote_only: Vec<RemoteModel>,
    hf_error: String,

    search_query: String,
    searching: bool,
    search_rx: Option<mpsc::Receiver<Vec<RemoteModel>>>,
    search_results: Vec<RemoteModel>,

    downloads: HashMap<String, Arc<Mutex<TransferState>>>,
    cancel_flags: HashMap<String, Arc<AtomicBool>>,
    download_order: Vec<String>,

    status: String,
    /// Selected row index in the current view list (original's table
    /// selection; drives the bottom buttons and the parameters pane).
    selected: Option<usize>,
    /// The table shows HF search results instead of local models once a
    /// search returned (the original's table doubles as the search view).
    view_search: bool,
    params_tab: PTab,
    /// Path the parameters cache was computed for.
    params_for: Option<PathBuf>,
    params_cache: Option<ParamsCache>,
    /// SHA-256 worker results: (model name, hex or error).
    sha_rx: Option<mpsc::Receiver<(String, Vec<(String, String)>)>>,
    sha_busy: bool,
    /// Engine-load worker results: (model name, ok).
    load_rx: Option<mpsc::Receiver<(String, bool)>>,
    /// HF repository info cache (original's `_HF_REPO_CACHE`).
    hf_cache: HashMap<String, HfRepoInfo>,
    /// Table sort (column + ascending).
    sort: Option<(SortCol, bool)>,
    /// Computed SHA-256 per part: (base, [(part name, hex)]).
    sha_done: Option<(String, Vec<(String, String)>)>,
    /// Metadata parameter filter.
    meta_filter: String,
    /// Sections tab sort: column + descending (original default: size desc).
    sections_sort: (usize, bool),
    /// Engine model registry (models.json), loaded lazily for the overview notes.
    engine_reg: Option<Vec<serde_json::Map<String, serde_json::Value>>>,
    hf_loading: Option<String>,
    hf_rx: Option<mpsc::Receiver<(String, HfRepoInfo)>>,
    /// Horizontal splitter ratio (left pane fraction) — original QSplitter
    /// with `setChildrenCollapsible(False)` and persisted
    /// `split_sizes["models_main"]`.
    split_frac: f32,
    /// Splitter was dragged since the last persisted config write.
    split_dirty: bool,
    /// Last rendered pane widths in px (persisted on drag release / close).
    last_split_px: [u32; 2],
    /// Set by the Close button; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
}

/// Parameters-pane tab (original's `params_tabs`).
#[derive(PartialEq, Clone, Copy)]
enum PTab {
    Overview,
    Sections,
    Meta,
    Hf,
}

/// GGUF-derived parameters for one pack (computed once per selection).
#[derive(Clone)]
struct ParamsCache {
    header: crate::gguf::BasaltHeader,
    meta: crate::gguf::PackMeta,
    summary: crate::gguf::GgufSummary,
}

/// HF repository info for the parameters pane (original's `_render_hf_payload`).
#[derive(Clone)]
struct HfRepoInfo {
    meta_ok: bool,
    meta_err: String,
    license: String,
    tags: Vec<String>,
    likes: Option<i64>,
    downloads: Option<i64>,
    last_modified: String,
    readme: String,
    readme_truncated: bool,
}

/// Original `_HF_README_MAX_CHARS`.
const HF_README_MAX_CHARS: usize = 262_144;

/// Python's `urllib.parse.quote(repo, safe="/")`: keep unreserved URL chars
/// and `/`, percent-encode everything else.
fn quote_repo(repo: &str) -> String {
    let mut out = String::new();
    for b in repo.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/')
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Truncate to `max` chars (original slices Python str, i.e. Unicode chars)
/// and tell whether anything was cut.
fn truncate_chars(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((idx, _)) => (text[..idx].to_string(), true),
        None => (text.to_string(), false),
    }
}

/// Assemble the HF model-card markdown exactly like `_render_hf_payload`:
/// repo link, License/Tags/Likes/Downloads/Updated, `---`, README (+ `…`
/// when truncated), or the unavailable marker when nothing came back.
fn hf_payload_markdown(repo: &str, info: &HfRepoInfo) -> String {
    let mut lines: Vec<String> = Vec::new();
    if !repo.is_empty() {
        lines.push(format!(
            "**[{}](https://huggingface.co/{})**",
            repo,
            quote_repo(repo)
        ));
    }
    if !info.license.is_empty() {
        lines.push(format!("**{}**: {}", i18n::tr("License"), info.license));
    }
    if !info.tags.is_empty() {
        lines.push(format!("**{}**: {}", i18n::tr("Tags"), info.tags.join(", ")));
    }
    if let Some(likes) = info.likes {
        lines.push(format!("**{}**: {}", i18n::tr("Likes"), likes));
    }
    if let Some(downloads) = info.downloads {
        lines.push(format!(
            "**{}**: {}",
            i18n::tr("Downloads"),
            fmt_num(downloads)
        ));
    }
    if !info.last_modified.is_empty() {
        lines.push(format!(
            "**{}**: {}",
            i18n::tr("Updated"),
            info.last_modified
        ));
    }
    if !info.readme.is_empty() {
        lines.push("---".to_string());
        let readme = if info.readme_truncated {
            format!("{}…", info.readme)
        } else {
            info.readme.clone()
        };
        lines.push(readme);
    } else if !info.meta_ok {
        let mut line = i18n::tr("Model card unavailable");
        if !info.meta_err.is_empty() {
            line.push_str(&format!(": {}", info.meta_err));
        }
        lines.push(line);
    }
    lines.join("\n\n")
}

/// One part file of a (possibly multi-part) pack.
#[derive(Clone)]
struct PartInfo {
    name: String,
    oid: String,
}

/// One row of the models table: a local pack (parts merged) or a catalog file
/// that is not installed yet (original: "He установлена" rows).
struct ViewRow {
    name: String,
    base: String,
    repo: String,
    local: bool,
    url: String,
    oid: String,
    parts: Vec<PartInfo>,
    local_size: Option<i64>,
    remote_size: Option<i64>,
    mtime: String,
    status: Option<String>,
    path: PathBuf,
    official: bool,
}

/// Table sort state (original: clickable column headers with an arrow).
#[derive(PartialEq, Clone, Copy)]
enum SortCol {
    Name,
    Size,
    Repo,
    Status,
}

impl ModelsApp {
    pub(crate) fn new(shared: Shared) -> Self {
        let cfg = shared.config();
        let models_dir = {
            let d = cfg.models_dir.trim();
            if d.is_empty() {
                crate::paths::default_models_dir()
            } else {
                crate::util::expanduser(d)
            }
        };
        let owner = if cfg.hf_owner.trim().is_empty() {
            crate::paths::DEFAULT_HF_OWNER.to_string()
        } else {
            cfg.hf_owner.trim().to_string()
        };
        // Restore the persisted QSplitter sizes (`split_sizes["models_main"]`);
        // fall back to the original default 640:400.
        let split_frac = {
            let saved = cfg.split_sizes.get("models_main").cloned().unwrap_or_default();
            if saved.len() >= 2 && saved[0] > 0 && saved[1] > 0 {
                saved[0] as f32 / (saved[0] as f32 + saved[1] as f32)
            } else {
                SPLIT_DEFAULT.0 / (SPLIT_DEFAULT.0 + SPLIT_DEFAULT.1)
            }
        };
        let mut app = Self {
            shared,
            models_dir,
            owner,
            scanning: false,
            scan_rx: None,
            local: Vec::new(),
            remote_only: Vec::new(),
            hf_error: String::new(),
            search_query: String::new(),
            searching: false,
            search_rx: None,
            search_results: Vec::new(),
            downloads: HashMap::new(),
            cancel_flags: HashMap::new(),
            download_order: Vec::new(),
            status: String::new(),
            selected: None,
            view_search: false,
            params_tab: PTab::Overview,
            params_for: None,
            params_cache: None,
            sha_rx: None,
            sha_busy: false,
            load_rx: None,
            hf_cache: HashMap::new(),
            sort: None,
            sha_done: None,
            meta_filter: String::new(),
            sections_sort: (1, true),
            engine_reg: None,
            hf_loading: None,
            hf_rx: None,
            split_frac,
            split_dirty: false,
            last_split_px: [0, 0],
            should_close: false,
        };
        app.refresh_scan();
        app
    }

    fn refresh_scan(&mut self) {
        // Local list appears immediately (synchronous scan); the HF check
        // (update detection + catalog remainder) runs in the background.
        self.local = models::scan_local(&self.models_dir);
        if self.scanning {
            return;
        }
        self.scanning = true;
        let (tx, rx) = mpsc::channel();
        self.scan_rx = Some(rx);
        let dir = self.models_dir.clone();
        let owner = self.owner.clone();
        let current = self.local.clone();
        let rt = self.shared.rt.clone();
        rt.spawn(async move {
            let result = models::scan_updates(&dir, &owner, &current).await;
            let _ = tx.send(result);
        });
    }

    fn start_search(&mut self) {
        if self.searching || self.search_query.trim().is_empty() {
            return;
        }
        self.searching = true;
        let (tx, rx) = mpsc::channel();
        self.search_rx = Some(rx);
        let q = self.search_query.clone();
        let rt = self.shared.rt.clone();
        rt.spawn(async move {
            let result = models::search(&q).await.unwrap_or_default();
            let _ = tx.send(result);
        });
    }

    fn start_download(&mut self, name: &str, url: &str, oid: &str, size: Option<i64>) {
        if self.downloads.contains_key(name) {
            return;
        }
        let dest = self.models_dir.join(name);
        let keep_prev = self.shared.with_config(|c| c.keep_prev_versions);
        let spec = TransferSpec {
            url: url.to_string(),
            dest,
            expected_oid: oid.to_string(),
            expected_size: size.unwrap_or(0),
            resume: true,
            keep_prev,
        };
        let state = Arc::new(Mutex::new(TransferState::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        self.downloads.insert(name.to_string(), state.clone());
        self.cancel_flags.insert(name.to_string(), cancel.clone());
        self.download_order.push(name.to_string());
        let st = state;
        let rt = self.shared.rt.clone();
        let activity = self.shared.activity.clone();
        rt.spawn(async move {
            // Keep the tray icon animated while this download is in flight.
            let _guard = crate::ui::ActivityGuard::new(activity);
            let _ = transfer::run_transfer(spec, st, cancel).await;
        });
    }

    fn delete_local(&mut self, name: &str) {
        let path = self.models_dir.join(name);
        if path.is_file() {
            let _ = std::fs::remove_file(&path);
            // Also remove the metadata sidecar.
            let meta = self
                .models_dir
                .join(".cache")
                .join("huggingface")
                .join("download")
                .join(format!("{name}.metadata"));
            let _ = std::fs::remove_file(meta);
            self.status = i18n::tr_f("Deleted {name}", &[("name", name)]);
        }
        self.refresh_scan();
    }

    fn poll_results(&mut self) {
        if let Some(rx) = &self.scan_rx {
            if let Ok(result) = rx.try_recv() {
                self.local = result.local;
                self.remote_only = result.remote_only;
                if !result.hf_error.is_empty() {
                    let title = self.shared.with_config(|c| c.service.clone());
                    crate::notify::notify(
                        &title,
                        &i18n::tr_f(
                            "Failed to check models: {err}",
                            &[("err", result.hf_error.as_str())],
                        ),
                    );
                }
                self.hf_error = result.hf_error;
                self.scanning = false;
                self.scan_rx = None;
            }
        }
        if let Some(rx) = &self.hf_rx {
            if let Ok((repo, info)) = rx.try_recv() {
                self.hf_cache.insert(repo.clone(), info);
                self.hf_loading = None;
                self.hf_rx = None;
            }
        }
        if let Some(rx) = &self.sha_rx {
            if let Ok(pair) = rx.try_recv() {
                self.sha_busy = false;
                self.sha_done = Some(pair);
                self.sha_rx = None;
            }
        }
        if let Some(rx) = &self.load_rx {
            if let Ok((name, ok)) = rx.try_recv() {
                self.load_rx = None;
                self.status = if ok {
                    i18n::tr_f("Loaded into engine: {name}", &[("name", &name)])
                } else {
                    i18n::tr_f("Failed to load into engine: {name}", &[("name", &name)])
                };
            }
        }
        if let Some(rx) = &self.search_rx {
            if let Ok(results) = rx.try_recv() {
                let title = self.shared.with_config(|c| c.service.clone());
                crate::notify::notify(
                    &title,
                    &i18n::tr_f(
                        "Hugging Face search: {count} file(s) found",
                        &[("count", &results.len().to_string())],
                    ),
                );
                self.view_search = !results.is_empty();
                self.search_results = results;
                self.searching = false;
                self.search_rx = None;
            }
        }
    }
}


impl ModelsApp {
    /// The table's row list: local packs (parts merged) plus catalog files
    /// that are not installed yet; HF search results replace it once a search
    /// returned (original: installed rows first, then "He установлена").
    fn view_rows(&self) -> Vec<ViewRow> {
        if self.view_search {
            let mut rows: Vec<ViewRow> = self
                .search_results
                .iter()
                .map(|m| ViewRow {
                    name: m.name.clone(),
                    base: base_pack_name(&m.name),
                    repo: m.repo.clone(),
                    local: false,
                    url: m.download_url.clone(),
                    oid: m.oid.clone(),
                    parts: vec![],
                    local_size: None,
                    remote_size: m.size,
                    mtime: String::new(),
                    status: None,
                    path: PathBuf::new(),
                    official: m.official,
                })
                .collect();
            self.sort_rows(&mut rows);
            return rows;
        }
        // Group local files by pack base (multi-part packs merge into one row).
        let mut groups: Vec<(String, Vec<&crate::models::LocalModel>)> = Vec::new();
        for m in &self.local {
            let base = base_pack_name(&m.name);
            match groups.iter_mut().find(|(b, _)| *b == base) {
                Some((_, v)) => v.push(m),
                None => groups.push((base, vec![m])),
            }
        }
        let mut rows: Vec<ViewRow> = Vec::new();
        for (base, mut parts) in groups {
            parts.sort_by(|a, b| a.name.cmp(&b.name));
            let n = parts.len();
            let name = if n > 1 {
                format!("{} ({})", base, i18n::tr_n("{count} parts", n as i64, &[]))
            } else {
                parts[0].name.clone()
            };
            let repo = parts.iter().map(|m| m.repo.clone()).find(|r| !r.is_empty()).unwrap_or_default();
            let local_size: i64 = parts.iter().map(|m| m.local_size).sum();
            let remote_size: Option<i64> = {
                let sizes: Vec<i64> = parts.iter().filter_map(|m| m.remote_size).collect();
                if sizes.len() == parts.len() && !sizes.is_empty() {
                    Some(sizes.iter().sum())
                } else {
                    None
                }
            };
            let has_update = parts.iter().any(|m| m.has_update);
            let not_on_hf = parts.iter().all(|m| m.status == "not_on_hf");
            let status = Some(if has_update {
                i18n::tr("Update available")
            } else if not_on_hf {
                i18n::tr("Not on HF")
            } else {
                i18n::tr("Up to date")
            });
            let pi: Vec<PartInfo> = parts
                .iter()
                .map(|m| PartInfo {
                    name: m.name.clone(),
                    oid: m.oid.clone(),
                })
                .collect();
            rows.push(ViewRow {
                name,
                base: base.clone(),
                repo: repo.clone(),
                local: true,
                url: parts.iter().map(|m| m.download_url.clone()).find(|u| !u.is_empty()).unwrap_or_default(),
                oid: pi.first().map(|p| p.oid.clone()).unwrap_or_default(),
                parts: pi,
                local_size: Some(local_size),
                remote_size,
                mtime: parts.iter().map(|m| m.mtime.clone()).filter(|t| !t.is_empty()).last().unwrap_or_default(),
                status,
                path: self.models_dir.join(parts.first().map(|m| m.name.clone()).unwrap_or_default()),
                official: repo.is_empty() || repo.starts_with(&format!("{}/", self.owner)),
            });
        }
        // Catalog files that are not installed yet.
        let mut remote: Vec<ViewRow> = self
            .remote_only
            .iter()
            .map(|m| ViewRow {
                name: m.name.clone(),
                base: base_pack_name(&m.name),
                repo: m.repo.clone(),
                local: false,
                url: m.download_url.clone(),
                oid: m.oid.clone(),
                parts: vec![],
                local_size: None,
                remote_size: m.size,
                mtime: String::new(),
                status: Some(i18n::tr("Not installed")),
                path: PathBuf::new(),
                official: m.official,
            })
            .collect();
        remote.sort_by(|a, b| a.name.cmp(&b.name));
        rows.append(&mut remote);
        self.sort_rows(&mut rows);
        rows
    }

    fn sort_rows(&self, rows: &mut Vec<ViewRow>) {
        let Some((col, asc)) = self.sort else { return };
        let key = |r: &ViewRow| -> String {
            match col {
                SortCol::Name => r.name.to_lowercase(),
                SortCol::Size => format!("{:020}", r.local_size.or(r.remote_size).unwrap_or(0)),
                SortCol::Repo => r.repo.to_lowercase(),
                SortCol::Status => r.status.clone().unwrap_or_default(),
            }
        };
        rows.sort_by(|a, b| {
            let (ka, kb) = (key(a), key(b));
            if asc {
                ka.cmp(&kb)
            } else {
                kb.cmp(&ka)
            }
        });
    }

    /// Render the dialog into `ui` (host viewport).
    pub fn render(&mut self, ui: &mut Ui) {
        // Escape closes the dialog (Qt QDialog reject parity).
        if super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }

        self.poll_results();
        // Repaint while any download is active.
        let mut any_active = false;
        for state in self.downloads.values() {
            if let Ok(s) = state.lock() {
                if matches!(s.phase, TransferPhase::Running | TransferPhase::Reconnecting | TransferPhase::Pending) {
                    any_active = true;
                }
            }
        }
        if any_active || self.searching || self.scanning || self.sha_busy || self.hf_loading.is_some() {
            ui.ctx().request_repaint();
        }

        let rows = self.view_rows();
        if let Some(i) = self.selected {
            if i >= rows.len() {
                self.selected = None;
            }
        }

        let sel = self.selected.and_then(|i| rows.get(i));

        // --- two-pane horizontal splitter (original QSplitter: stable pane
        // widths from `split_sizes["models_main"]` or the default 640:400;
        // children never collapse; content cannot resize the splitter) ---
        egui::CentralPanel::default().show(ui, |ui| {
            let avail = ui.available_rect_before_wrap();
            let usable = (avail.width() - SPLIT_HANDLE_W).max(1.0);
            let min_frac = (SPLIT_MIN_SIDE / usable).min(0.45);
            let mut frac = self.split_frac.clamp(min_frac, 1.0 - min_frac);
            self.split_frac = frac;
            let mut left_w = (usable * frac).round();
            let mut right_w = usable - left_w;
            self.last_split_px = [
                left_w.max(1.0).round() as u32,
                right_w.max(1.0).round() as u32,
            ];
            let mut sep_rect = egui::Rect::from_min_size(
                egui::pos2(avail.min.x + left_w, avail.min.y),
                egui::vec2(SPLIT_HANDLE_W, avail.height()),
            );
            let handle_id = ui.scope_id().with("models_split_handle");
            let sep_resp = ui.interact(sep_rect, handle_id, egui::Sense::click_and_drag());
            if sep_resp.dragged() {
                if let Some(px) = ui.input(|i| i.pointer.interact_pos().map(|p| p.x)) {
                    let wanted = px - avail.min.x - SPLIT_HANDLE_W / 2.0;
                    let lo = usable * min_frac;
                    let hi = usable * (1.0 - min_frac);
                    left_w = wanted.clamp(lo, hi).round();
                    right_w = usable - left_w;
                    frac = left_w / usable;
                    self.split_frac = frac;
                    self.last_split_px = [
                        left_w.max(1.0) as u32,
                        right_w.max(1.0) as u32,
                    ];
                    sep_rect = egui::Rect::from_min_size(
                        egui::pos2(avail.min.x + left_w, avail.min.y),
                        egui::vec2(SPLIT_HANDLE_W, avail.height()),
                    );
                    self.split_dirty = true;
                }
            }
            if sep_resp.drag_stopped() && self.split_dirty {
                self.persist_split();
            }
            let hovered = sep_resp.hovered() || sep_resp.dragged();
            if hovered {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }

            let left_rect = egui::Rect::from_min_size(
                avail.min,
                egui::vec2(left_w, avail.height()),
            );
            let right_rect = egui::Rect::from_min_size(
                egui::pos2(avail.min.x + left_w + SPLIT_HANDLE_W, avail.min.y),
                egui::vec2(right_w, avail.height()),
            );
            let pane_layout = egui::Layout::top_down(egui::Align::Min);

            ui.scope_builder(
                egui::UiBuilder::new().max_rect(left_rect).layout(pane_layout),
                |ui| {
                    ui.set_clip_rect(left_rect);
                    self.ui_left_pane(ui, &rows, sel);
                },
            );

            // Splitter handle: a thin vertical divider, highlighted on hover/drag.
            let stroke = if hovered {
                egui::Stroke::new(
                    2.0,
                    ui.visuals().widgets.hovered.fg_stroke.color,
                )
            } else {
                egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color)
            };
            ui.painter().vline(sep_rect.center().x, sep_rect.y_range(), stroke);

            ui.scope_builder(
                egui::UiBuilder::new().max_rect(right_rect).layout(pane_layout),
                |ui| {
                    ui.set_clip_rect(right_rect);
                    self.ui_right_pane(ui, sel);
                },
            );
        });
    }

    /// Persist the current splitter widths (`split_sizes["models_main"]`),
    /// mirroring the original `_save_split_sizes`.
    fn persist_split(&mut self) {
        if self.last_split_px[0] == 0 || self.last_split_px[1] == 0 {
            return;
        }
        {
            let mut cfg = self.shared.cfg.lock().unwrap();
            cfg.split_sizes
                .insert("models_main".to_string(), self.last_split_px.to_vec());
        }
        self.shared.save_config();
        self.split_dirty = false;
    }

    /// Left pane: directory group, models table (both scrollbars) with the
    /// original's Refresh/Update/Delete + HF search action row underneath,
    /// plus active download progress.
    fn ui_left_pane(&mut self, ui: &mut Ui, rows: &[ViewRow], sel: Option<&ViewRow>) {
        egui::Panel::bottom("models_left_bar").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if super::glyph_button(&self.shared, ui, "refresh", i18n::tr("Refresh / Check"), true)
                    .clicked()
                {
                    self.view_search = false;
                    self.refresh_scan();
                }
                let can_update = sel.is_some() && !self.downloads.contains_key(&sel.unwrap().name);
                if super::glyph_button(&self.shared, ui, "download", i18n::tr("Update Selected"), can_update)
                    .clicked()
                {
                    if let Some(r) = sel {
                        self.start_download(
                            &r.name,
                            &r.url,
                            &r.oid,
                            r.remote_size.or(r.local_size),
                        );
                    }
                }
                if super::glyph_button(
                    &self.shared,
                    ui,
                    "trash",
                    i18n::tr("Delete Selected"),
                    sel.map(|r| r.local).unwrap_or(false),
                )
                .clicked()
                {
                    if let Some(r) = sel {
                        self.delete_local(&r.name);
                    }
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.search_query)
                        .hint_text(i18n::tr_f(
                            "Search on HF ({filter})",
                            &[("filter", &self.owner)],
                        ))
                        .desired_width(160.0),
                );
                if super::glyph_button(&self.shared, ui, "search", "", true).clicked() {
                    self.start_search();
                }
                if self.scanning {
                    ui.spinner();
                }
            });
        });

        // Active downloads (transfer progress) sit above the action row.
        if !self.download_order.is_empty() {
            egui::Panel::bottom("models_downloads_bar").show(ui, |ui| {
                ui.group(|ui| {
                    ui.label(egui::RichText::new(i18n::tr("Downloads")).strong());
                    let mut finished: Vec<String> = Vec::new();
                    for name in &self.download_order {
                        let Some(state) = self.downloads.get(name) else { continue };
                        let Ok(s) = state.lock() else { continue };
                        ui.horizontal(|ui| {
                            ui.label(name.clone());
                            match s.phase {
                                TransferPhase::Done => {
                                    ui.colored_label(egui::Color32::GREEN, i18n::tr("done"));
                                }
                                TransferPhase::Failed => {
                                    ui.colored_label(egui::Color32::RED, &s.error_detail);
                                }
                                TransferPhase::Cancelled => {
                                    ui.label(i18n::tr("cancelled"));
                                }
                                _ => {
                                    ui.add(egui::ProgressBar::new((s.pct / 100.0) as f32).desired_width(160.0));
                                    ui.label(&s.status);
                                }
                            }
                        });
                        if matches!(s.phase, TransferPhase::Done | TransferPhase::Failed | TransferPhase::Cancelled) {
                            finished.push(name.clone());
                        }
                    }
                    for name in finished {
                        self.download_order.retain(|n| *n != name);
                        self.downloads.remove(&name);
                        self.cancel_flags.remove(&name);
                    }
                });
            });
        }

        egui::CentralPanel::default().show(ui, |ui| {
            // The old directory heading ("/run/media/...") is intentionally
            // omitted (user request: no window caption / path heading).
            if !self.hf_error.is_empty() {
                ui.colored_label(egui::Color32::YELLOW, format!("HF: {}", self.hf_error));
            }
            if rows.is_empty() {
                ui.label(i18n::tr(if self.view_search {
                    "No relevant matches for {query}."
                } else {
                    "No local models."
                }));
                return;
            }
            egui::ScrollArea::both()
                .id_salt("models_table_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Grid::new("models_table")
                        .num_columns(5)
                        .spacing([12.0, 4.0])
                        .striped(true)
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new("#").strong());
                            sort_header(ui, self, SortCol::Name, i18n::tr("Model"));
                            sort_header(ui, self, SortCol::Size, i18n::tr("Size"));
                            sort_header(ui, self, SortCol::Repo, i18n::tr("Repository"));
                            sort_header(ui, self, SortCol::Status, i18n::tr("Status"));
                            ui.end_row();
                            for (i, r) in rows.iter().enumerate() {
                                let selected = self.selected == Some(i);
                                ui.label(format!("{}", i + 1));
                                if ui
                                    .selectable_label(
                                        selected,
                                        egui::RichText::new(&r.name).monospace(),
                                    )
                                    .clicked()
                                {
                                    self.selected = Some(i);
                                    self.params_for = None;
                                }
                                ui.label(i18n::format_bytes(r.local_size.or(r.remote_size)));
                                ui.label(egui::RichText::new(&r.repo).weak());
                                match &r.status {
                                    Some(s) if s == i18n::tr("Up to date").as_str() => {
                                        ui.colored_label(egui::Color32::GREEN, s);
                                    }
                                    Some(s) if s == i18n::tr("Update available").as_str() => {
                                        ui.colored_label(egui::Color32::YELLOW, s);
                                    }
                                    Some(s) => {
                                        ui.label(egui::RichText::new(s).weak());
                                    }
                                    None => {}
                                }
                                ui.end_row();
                            }
                        });
                });
        });
    }

    /// Right pane: scrollable model parameters (Overview/Sections/Meta/HF) with
    /// the original's Load into Engine / Edit Config / SHA-256 / Benchmark /
    /// Find in torrents action row underneath.
    fn ui_right_pane(&mut self, ui: &mut Ui, sel: Option<&ViewRow>) {
        egui::Panel::bottom("models_right_bar").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let local_sel = sel.map(|r| r.local).unwrap_or(false);
                if super::glyph_button(&self.shared, ui, "start", i18n::tr("Load into Engine"), local_sel)
                    .clicked()
                {
                    if let Some(r) = sel {
                        self.load_into_engine(&r.name);
                    }
                }
                if super::glyph_button(&self.shared, ui, "pencil", i18n::tr("Edit Config"), true)
                    .clicked()
                {
                    self.shared.open_dialog(crate::ui::DialogKind::EngineConfig);
                }
                if super::glyph_button(
                    &self.shared,
                    ui,
                    "calculator",
                    i18n::tr("Compute SHA-256"),
                    self.sha_busy || local_sel,
                )
                .clicked()
                {
                    if let Some(r) = sel {
                        let names: Vec<String> = if r.parts.is_empty() {
                            vec![r.name.clone()]
                        } else {
                            r.parts.iter().map(|p| p.name.clone()).collect()
                        };
                        self.compute_sha(r.base.clone(), names);
                    }
                }
                if super::glyph_button(&self.shared, ui, "gauge", i18n::tr("Benchmark"), local_sel)
                    .clicked()
                {
                    if let Some(r) = sel {
                        let path = self.models_dir.join(&r.name);
                        self.shared
                            .open_dialog(crate::ui::DialogKind::Bench(r.name.clone(), path));
                    }
                }
                if super::glyph_button(&self.shared, ui, "torrent", i18n::tr("Find in torrents…"), local_sel)
                    .clicked()
                {
                    if let Some(r) = sel {
                        self.shared
                            .open_dialog(crate::ui::DialogKind::TorrentSearch(Some(r.name.clone())));
                    }
                }
            });
            if !self.status.is_empty() {
                ui.colored_label(egui::Color32::GREEN, &self.status);
            }
        });
        egui::CentralPanel::default().show(ui, |ui| {
            self.ui_params(ui, sel);
        });
    }

    /// Fetch HF repository meta + model card for the parameters pane.
    fn start_hf_info(&mut self, repo: &str) {
        if self.hf_cache.contains_key(repo) || self.hf_loading.is_some() {
            return;
        }
        self.hf_loading = Some(repo.to_string());
        let (tx, rx) = mpsc::channel();
        self.hf_rx = Some(rx);
        let repo = repo.to_string();
        let rt = self.shared.rt.clone();
        rt.spawn(async move {
            let client = reqwest::Client::new();
            let api = format!("https://huggingface.co/api/models/{repo}");
            let mut meta_err = String::new();
            let meta: serde_json::Value = match client.get(&api).send().await {
                Ok(resp) => match resp.error_for_status() {
                    Ok(r) => match r.json::<serde_json::Value>().await {
                        Ok(v) if v.is_object() => v,
                        Ok(_) => serde_json::Value::Null,
                        Err(e) => {
                            meta_err = format!("JSON decode error: {e}");
                            serde_json::Value::Null
                        }
                    },
                    Err(e) => {
                        meta_err = e.to_string();
                        serde_json::Value::Null
                    }
                },
                Err(e) => {
                    meta_err = e.to_string();
                    serde_json::Value::Null
                }
            };
            let meta_ok = meta.as_object().map(|o| !o.is_empty()).unwrap_or(false);
            let readme = match client
                .get(format!("https://huggingface.co/{repo}/raw/main/README.md"))
                .header("User-Agent", "basalt-manager")
                .timeout(std::time::Duration::from_secs(15))
                .send()
                .await
            {
                Ok(resp) => match resp.error_for_status() {
                    Ok(r) => r.text().await.unwrap_or_default(),
                    Err(_) => String::new(),
                },
                Err(_) => String::new(),
            };
            let (readme, readme_truncated) = truncate_chars(&readme, HF_README_MAX_CHARS);
            let card_data = meta.get("cardData").filter(|v| v.is_object());
            // Original: `str(card_data.get("license") or meta.get("license") or "")`
            // — empty values fall through to the top-level license.
            let license = card_data
                .and_then(|c| c.get("license"))
                .filter(|v| !v.is_null())
                .map(format_value)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    meta.get("license")
                        .filter(|v| !v.is_null())
                        .map(format_value)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_default();
            let tags = meta
                .get("tags")
                .and_then(|t| t.as_array())
                .map(|a| {
                    a.iter()
                        .take(16)
                        .map(format_value)
                        .collect()
                })
                .unwrap_or_default();
            let likes = meta
                .get("likes")
                .and_then(|v| v.as_f64())
                .map(|v| v as i64);
            let downloads = meta
                .get("downloads")
                .and_then(|v| v.as_f64())
                .map(|v| v as i64);
            let last_modified = meta
                .get("lastModified")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let _ = tx.send((
                repo,
                HfRepoInfo {
                    meta_ok,
                    meta_err,
                    license,
                    tags,
                    likes,
                    downloads,
                    last_modified,
                    readme,
                    readme_truncated,
                },
            ));
        });
    }

    /// SHA-256 worker for the selected pack (all its parts).
    fn compute_sha(&mut self, base: String, part_names: Vec<String>) {
        if self.sha_busy {
            return;
        }
        self.sha_busy = true;
        self.sha_done = None;
        let dir = self.models_dir.clone();
        let (tx, rx) = mpsc::channel();
        self.sha_rx = Some(rx);
        std::thread::spawn(move || {
            use sha2::{Digest, Sha256};
            let mut out: Vec<(String, String)> = Vec::new();
            for name in &part_names {
                let path = dir.join(name);
                let hex = match std::fs::File::open(&path) {
                    Ok(mut f) => {
                        let mut h = Sha256::new();
                        let mut buf = vec![0u8; 1 << 20];
                        let mut failed = false;
                        loop {
                            match std::io::Read::read(&mut f, &mut buf) {
                                Ok(0) => break,
                                Ok(n) => h.update(&buf[..n]),
                                Err(_) => {
                                    failed = true;
                                    break;
                                }
                            }
                        }
                        if failed {
                            format!("read failed: {}", path.display())
                        } else {
                            hex::encode(h.finalize())
                        }
                    }
                    Err(e) => format!("open failed: {e}"),
                };
                out.push((name.clone(), hex));
            }
            let _ = tx.send((base, out));
        });
    }

    /// Load the selected model into the running engine (POST /v1/load).
    fn load_into_engine(&mut self, name: &str) {
        let (tx, rx) = mpsc::channel();
        self.load_rx = Some(rx);
        let name = name.to_string();
        let cfg = self.shared.config();
        let monitor_url = crate::engine::resolve_monitor_url(&cfg, &self.shared.sudo);
        let api_key = crate::engine::resolve_api_key(&cfg, &self.shared.sudo);
        let rt = self.shared.rt.clone();
        rt.spawn(async move {
            let base = monitor_url.trim_end_matches('/');
            let client = reqwest::Client::new();
            let url = format!("{base}/v1/load");
            let mut req = client.post(&url).json(&serde_json::json!({ "model": name }));
            if !api_key.is_empty() {
                req = req.bearer_auth(api_key);
            }
            let ok = req
                .timeout(std::time::Duration::from_secs(30))
                .send()
                .await
                .map(|r| r.status().is_success())
                .unwrap_or(false);
            let _ = tx.send((name.to_string(), ok));
        });
    }

    /// The right pane: "Model Parameters" with the original's tabs.
    fn ui_params(&mut self, ui: &mut Ui, sel: Option<&ViewRow>) {
        let Some(row) = sel else {
            ui.add_space(8.0);
            ui.label(egui::RichText::new(i18n::tr("Select a model to see its parameters.")).weak());
            return;
        };
        // Pack metadata only exists for installed packs; catalog rows show
        // repository data instead (original parity).
        let cache: Option<ParamsCache> = if row.local {
            let path = row.path.clone();
            if self.params_for.as_ref() != Some(&path) {
                let meta = crate::gguf::read_basalt_pack_meta(&path);
                let summary = crate::gguf::gguf_summary(&meta);
                self.params_cache = Some(ParamsCache {
                    header: crate::gguf::inspect_basalt_header(&path),
                    meta,
                    summary,
                });
                self.params_for = Some(path);
            }
            self.params_cache.clone()
        } else {
            None
        };

        // Original tab visibility: Sections/Meta only for installed packs, HF
        // disabled without a repository; an unavailable active tab falls back
        // to Overview.
        let installed = row.local;
        let has_repo = !row.repo.is_empty();
        if matches!(self.params_tab, PTab::Sections | PTab::Meta) && !installed {
            self.params_tab = PTab::Overview;
        }
        if self.params_tab == PTab::Hf && !has_repo {
            self.params_tab = PTab::Overview;
        }

        // Fixed tab bar (QTabWidget documentMode look): stays at the top while
        // the content below scrolls.
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            if tab_widget(ui, &i18n::tr("Overview"), self.params_tab == PTab::Overview, true).clicked() {
                self.params_tab = PTab::Overview;
            }
            if installed && tab_widget(ui, &i18n::tr("Sections"), self.params_tab == PTab::Sections, true).clicked() {
                self.params_tab = PTab::Sections;
            }
            if installed && tab_widget(ui, &i18n::tr("Pack Metadata"), self.params_tab == PTab::Meta, true).clicked() {
                self.params_tab = PTab::Meta;
            }
            if tab_widget(ui, &i18n::tr("HF"), self.params_tab == PTab::Hf, has_repo).clicked() {
                self.params_tab = PTab::Hf;
            }
        });
        ui.add_space(2.0);
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("models_params_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| match self.params_tab {
                PTab::Overview => self.ui_params_overview(ui, row, cache.as_ref()),
                PTab::Sections => self.ui_params_sections(ui, row, cache.as_ref()),
                PTab::Meta => self.ui_params_meta(ui, cache.as_ref()),
                PTab::Hf => self.ui_params_hf(ui, row),
            });
    }

    fn ui_params_overview(&mut self, ui: &mut Ui, row: &ViewRow, cache: Option<&ParamsCache>) {
        // Engine docs/models/models.json entry (lazily loaded once): drives the
        // type badge, engine notes and the Overview facts (original parity).
        if row.local && self.engine_reg.is_none() {
            let service = {
                let svc = self.shared.config().service.trim().to_string();
                if svc.is_empty() {
                    crate::paths::DEFAULT_SERVICE.to_string()
                } else {
                    svc
                }
            };
            self.engine_reg = Some(crate::gguf::load_engine_model_registry(
                &service,
                &self.shared.sudo,
            ));
        }
        let pack_name = cache.map(|c| c.meta.pack_name.clone()).unwrap_or_default();
        let entry = if row.local {
            crate::gguf::engine_registry_entry(
                self.engine_reg.as_deref().unwrap_or(&[]),
                &row.repo,
                &row.base,
                &pack_name,
            )
        } else {
            serde_json::Map::new()
        };

        // Repository link (original `_params_repo_html`: "Repository : link" or "—").
        ui.horizontal_wrapped(|ui| {
            ui.label(i18n::tr("Repository"));
            ui.label(":");
            if !row.repo.is_empty() {
                ui.hyperlink_to(&row.repo, format!("https://huggingface.co/{}", row.repo));
            } else {
                let pack = entry.get("pack").and_then(|v| v.as_str()).unwrap_or("");
                if pack.starts_with("http") {
                    ui.hyperlink_to(pack.split("://").nth(1).unwrap_or("").trim_end_matches('/'), pack);
                } else {
                    ui.label("—");
                }
            }
        });

        let mut title = if !pack_name.is_empty() {
            pack_name.clone()
        } else {
            row.base.clone()
        };
        let mut badges: Vec<String> = Vec::new();
        let entry_type = entry.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let experts = cache.map(|c| c.summary.experts).unwrap_or(0);
        if entry_type == "moe" || experts > 0 {
            badges.push(i18n::tr("MoE"));
        } else if entry_type == "dense" {
            badges.push(i18n::tr("dense"));
        }
        if cache.map(|c| c.meta.has_vision).unwrap_or(false) {
            badges.push(i18n::tr("vision"));
        }
        if cache.map(|c| c.meta.has_mtp).unwrap_or(false) {
            badges.push(i18n::tr("MTP"));
        }
        if !row.official {
            badges.push(i18n::tr("Third-party"));
        }
        if !badges.is_empty() {
            title.push_str(&format!(" · {}", badges.join(" · ")));
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(title).strong().size(15.0));
        });

        if let Some(c) = cache {
            let s = &c.summary;
            let mut meta_segments: Vec<String> = Vec::new();
            if !s.arch.is_empty() {
                meta_segments.push(s.arch.clone());
            }
            if s.block_count > 0 {
                meta_segments.push(format!("{} {}", i18n::tr("layers"), s.block_count));
            }
            if s.embedding > 0 {
                meta_segments.push(format!("{} {}", i18n::tr("hidden"), s.embedding));
            }
            if s.n_head > 0 {
                meta_segments.push(format!(
                    "{} {}/{}",
                    i18n::tr("heads"),
                    s.n_head,
                    if s.n_kv > 0 { s.n_kv } else { s.n_head }
                ));
            }
            if s.experts > 0 {
                let mut bits = format!("{} {}", i18n::tr("experts"), s.experts);
                if s.expert_used > 0 {
                    bits.push_str(&format!(" ({} {})", i18n::tr("active"), s.expert_used));
                }
                meta_segments.push(bits);
            }
            if !meta_segments.is_empty() {
                ui.label(egui::RichText::new(meta_segments.join(" · ")).small().weak());
            }
            // Engine note from the model registry, otherwise the model context.
            let notes = crate::gguf::engine_entry_notes(&entry);
            if let Some(note) = notes.first() {
                ui.label(egui::RichText::new(note).small());
            } else if s.context > 0 {
                ui.label(
                    egui::RichText::new(i18n::tr_f(
                        "Model context: {ctx} tokens",
                        &[("ctx", &fmt_num(s.context as i64))],
                    ))
                    .small(),
                );
            }
        }
        ui.add_space(4.0);

        // Facts table (no borders — original `_facts_html` with cellspacing 0).
        let total_size = row.remote_size.unwrap_or(0);
        let mut done_bytes = 0i64;
        let mut any_dl = false;
        let part_names: Vec<&str> = if row.parts.is_empty() {
            vec![row.name.as_str()]
        } else {
            row.parts.iter().map(|p| p.name.as_str()).collect()
        };
        for name in &part_names {
            if let Some(st) = self.downloads.get(*name) {
                if let Ok(st) = st.lock() {
                    if st.downloaded > 0 {
                        done_bytes += st.downloaded;
                        any_dl = true;
                    } else if matches!(
                        st.phase,
                        TransferPhase::Running | TransferPhase::Reconnecting | TransferPhase::Pending
                    ) && st.total > 0
                    {
                        done_bytes += (st.total as f64 * (st.pct / 100.0)) as i64;
                        any_dl = true;
                    }
                }
            }
        }
        let dl_line = if any_dl && total_size > 0 {
            Some(format!(
                "{} / {} ({:.2}%)",
                i18n::format_bytes(Some(done_bytes)),
                i18n::format_bytes(Some(total_size)),
                done_bytes as f64 * 100.0 / total_size as f64
            ))
        } else {
            None
        };

        egui::Grid::new("model_facts")
            .num_columns(2)
            .spacing([8.0, 2.0])
            .show(ui, |ui| {
                fact(ui, i18n::tr("Status"), row.status.as_deref().unwrap_or("—"));
                if row.local {
                    fact(ui, i18n::tr("Disk size"), i18n::format_bytes(row.local_size));
                }
                fact(ui, i18n::tr("HF size"), i18n::format_bytes(row.remote_size));
                if let Some(line) = &dl_line {
                    fact(ui, i18n::tr("Downloaded"), line);
                }
                if row.local {
                    let mtime = if row.mtime.is_empty() { "—" } else { row.mtime.as_str() };
                    fact(ui, i18n::tr("Modified"), mtime);
                    ui.label(i18n::tr("Path"));
                    let path_str = row.path.to_string_lossy().to_string();
                    let folder = row.path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| row.path.clone());
                    ui.horizontal_wrapped(|ui| {
                        let link = egui::Label::new(
                            egui::RichText::new(path_str).underline(),
                        )
                        .sense(egui::Sense::click());
                        let resp = ui.add(link);
                        if resp.clicked() {
                            let _ = open::that(&folder);
                        }
                        resp.on_hover_text(i18n::tr("Click to open the folder"));
                    });
                    ui.end_row();
                }
                if let Some((base, hashes)) = &self.sha_done {
                    if base == &row.base && !hashes.is_empty() {
                        let value = if hashes.len() > 1 {
                            hashes
                                .iter()
                                .enumerate()
                                .map(|(i, (_part, sha))| {
                                    format!(
                                        "{}: {}",
                                        i18n::tr_f("Part {n}", &[("n", &(i + 1).to_string())]),
                                        sha
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join("\n")
                        } else {
                            hashes[0].1.clone()
                        };
                        fact(ui, i18n::tr("SHA-256"), &value);
                    }
                } else if self.sha_busy {
                    ui.label(i18n::tr("SHA-256"));
                    ui.spinner();
                    ui.end_row();
                } else if !row.oid.is_empty() {
                    fact(ui, i18n::tr("SHA-256"), &row.oid);
                }
            });

        if cache.is_some() {
            ui.add_space(6.0);
            if crate::gguf::hardware_known() {
                ui.label(egui::RichText::new(i18n::tr("Hardware")).strong());
                ui.label(
                    egui::RichText::new(
                        crate::gguf::format_hw_hardware(&crate::gguf::get_hardware()).join(" · "),
                    )
                    .small(),
                );
            }
            if let Some(c) = cache {
                let advice = crate::gguf::build_model_advice(
                    row.local_size.unwrap_or(0),
                    &c.summary,
                    &crate::gguf::get_hardware(),
                );
                if !advice.is_empty() {
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(i18n::tr("Recommendations")).strong());
                    for a in advice {
                        ui.label(egui::RichText::new(format!("• {a}")).small());
                    }
                }
            }
        } else if row.local {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(i18n::tr("Reading pack metadata…")).small().weak());
        }

        // Last benchmark record line (original overview).
        let hist = crate::bench::load_bench_history();
        let rows = hist.get(&row.name).and_then(|v| v.as_array());
        if let Some(first) = rows.and_then(|v| v.first()) {
            let when = first.get("when").and_then(|v| v.as_str()).unwrap_or("");
            let dur = first.get("dur").and_then(|v| v.as_i64()).unwrap_or(0);
            let ok = first.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            let state = if ok { i18n::tr("Done") } else { i18n::tr("Failed") };
            let dur_str = crate::bench::format_bench_elapsed(dur);
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(i18n::tr_f(
                    "Last benchmark: {when} · {state} · {dur}",
                    &[("when", when), ("state", &state), ("dur", &dur_str)],
                ))
                .small(),
            );
        }
    }

    fn ui_params_sections(&mut self, ui: &mut Ui, row: &ViewRow, cache: Option<&ParamsCache>) {
        if !row.local {
            ui.label(
                egui::RichText::new(i18n::tr(
                    "The model is not installed — only the overview is available.",
                ))
                .weak(),
            );
            return;
        }
        let Some(cache) = cache else {
            ui.label(egui::RichText::new(i18n::tr("Sections")).strong());
            return;
        };
        let total: i64 = cache
            .header
            .sections
            .iter()
            .map(|s| s.size as i64)
            .sum::<i64>()
            .max(1);
        let caption = if cache.header.sections.is_empty() {
            i18n::tr("Sections").to_string()
        } else {
            let size = i18n::format_bytes(Some(
                (cache.header.total_size as i64).max(row.local_size.unwrap_or(0)).max(total),
            ));
            let total_caption = i18n::tr_f(
                "total {n} · {size}",
                &[
                    ("n", &cache.header.sections.len().to_string()),
                    ("size", &size),
                ],
            );
            format!("{} · {}", i18n::tr("Sections"), total_caption)
        };
        ui.label(egui::RichText::new(caption).strong());
        ui.add_space(4.0);

        let mut sort = self.sections_sort;
        let mut changed = false;
        egui::Grid::new("model_sections")
            .num_columns(3)
            .spacing([12.0, 3.0])
            .show(ui, |ui| {
                if section_header(ui, &i18n::tr("Section"), 0, &mut sort, &mut changed) {}
                if section_header(ui, &i18n::tr("Size"), 1, &mut sort, &mut changed) {}
                if section_header(ui, &i18n::tr("Share"), 2, &mut sort, &mut changed) {}
                ui.end_row();

                // Default sort: size descending; clicking the same header flips,
                // a different one starts ascending for text and descending for
                // numeric columns (original `_on_section_header_click`).
                if changed {
                    self.sections_sort = sort;
                }
                let mut secs: Vec<&crate::gguf::BasaltSection> =
                    cache.header.sections.iter().collect();
                secs.sort_by(|a, b| {
                    if sort.0 == 0 {
                        a.name.to_lowercase().cmp(&b.name.to_lowercase())
                    } else {
                        a.size.cmp(&b.size)
                    }
                });
                if sort.1 {
                    secs.reverse();
                }
                for sec in &secs {
                    let share = sec.size as f64 * 100.0 / total as f64;
                    let name_resp = ui.add(
                        egui::Label::new(egui::RichText::new(&sec.name).monospace()),
                    );
                    if !sec.sha256.is_empty() {
                        name_resp.on_hover_text(i18n::wrap_tip(&sec.sha256, 50));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(i18n::format_bytes(Some(sec.size as i64)));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(format!("{share:.1} %"));
                    });
                    ui.end_row();
                }
                if cache.header.sections.is_empty() {
                    ui.label(i18n::tr("No sections."));
                    ui.end_row();
                }
            });
    }

    fn ui_params_meta(&mut self, ui: &mut Ui, cache: Option<&ParamsCache>) {
        // Original `_render_meta_tab`: flat prefix groups (single-segment keys
        // under "—"), ordered general / arch / tokenizer / rest, bold group
        // headers with direct-key counts, values shortened with tooltips and a
        // filter that hides empty groups.
        let Some(cache) = cache else {
            ui.label(
                egui::RichText::new(i18n::tr("No readable pack metadata (not a .basalt v2 file?)"))
                    .weak(),
            );
            return;
        };
        let kv = &cache.meta.gguf_kv;
        if kv.is_empty() {
            ui.label(
                egui::RichText::new(i18n::tr("No readable pack metadata (not a .basalt v2 file?)"))
                    .weak(),
            );
            return;
        }
        ui.add(
            egui::TextEdit::singleline(&mut self.meta_filter)
                .hint_text(i18n::tr("Filter parameters…"))
                .font(egui::TextStyle::Monospace),
        );
        ui.add_space(4.0);

        struct MetaGroup {
            name: String,
            items: Vec<MetaRow>,
        }
        let arch = cache.summary.arch.clone();
        let mut groups_map: std::collections::BTreeMap<String, Vec<MetaRow>> =
            std::collections::BTreeMap::new();
        for (key, value) in kv {
            let parts: Vec<&str> = key.split('.').collect();
            let group = if parts.len() > 1 {
                parts[..parts.len() - 1].join(".")
            } else {
                "—".to_string()
            };
            let (shown, tip) = meta_value_text(value);
            let tail = parts.last().copied().unwrap_or("").to_string();
            groups_map
                .entry(group)
                .or_default()
                .push(MetaRow { tail, shown, full: key.clone(), tip });
        }
        let bucket = |group: &str| -> (usize, String) {
            let b = if group == "general" {
                0
            } else if !arch.is_empty() && (group == arch || group.starts_with(&format!("{arch}."))) {
                1
            } else if group.starts_with("tokenizer") {
                2
            } else {
                3
            };
            (b, group.to_string())
        };
        let mut groups: Vec<MetaGroup> = groups_map
            .into_iter()
            .map(|(name, mut items)| {
                items.sort_by(|a, b| {
                    (&a.tail, &a.shown, &a.full, &a.tip).cmp(&(&b.tail, &b.shown, &b.full, &b.tip))
                });
                MetaGroup { name, items }
            })
            .collect();
        groups.sort_by_key(|g| bucket(&g.name));

        let needle = self.meta_filter.trim().to_lowercase();
        let filter_on = !needle.is_empty();

        // Tail column width: widest visible tail (original column ResizeToContents).
        let font_id = egui::FontId::monospace(13.0);
        let mut tail_w = 0.0f32;
        for g in &groups {
            for r in &g.items {
                let hit = !filter_on
                    || format!("{} {} {}", r.full.to_lowercase(), r.tail.to_lowercase(), r.shown.to_lowercase())
                        .contains(&needle);
                if hit {
                    let mut w = 0.0f32;
                    ui.ctx().fonts_mut(|f| {
                        let galley =
                            f.layout_no_wrap(r.tail.clone(), font_id.clone(), egui::Color32::WHITE);
                        w = galley.size().x;
                    });
                    tail_w = tail_w.max(w);
                }
            }
        }
        tail_w = (tail_w + 10.0).clamp(48.0, (ui.available_width() * 0.42).max(48.0));

        ui.horizontal(|ui| {
            ui.add_sized(
                [tail_w, 0.0],
                egui::Label::new(egui::RichText::new(i18n::tr("Parameter")).strong()),
            );
            ui.label(egui::RichText::new(i18n::tr("Value")).strong());
        });
        ui.separator();

        for (gi, g) in groups.iter().enumerate() {
            let mut hits: Vec<&MetaRow> = Vec::new();
            for r in &g.items {
                let hay = format!(
                    "{} {} {}",
                    r.full.to_lowercase(),
                    r.tail.to_lowercase(),
                    r.shown.to_lowercase()
                );
                let hit = !filter_on || hay.contains(&needle);
                if hit {
                    hits.push(r);
                }
            }
            if filter_on && hits.is_empty() {
                continue;
            }
            let header = format!("{} · {}", g.name, g.items.len());
            // Filter change resets expansion (original expandAll when filtered,
            // collapseAll otherwise): include the needle in the id so each
            // filter change gets a fresh default-open state.
            let salt = (g.name.clone(), gi, needle.clone());
            egui::collapsing_header::CollapsingHeader::new(
                egui::RichText::new(header).strong(),
            )
            .id_salt(salt)
            .default_open(filter_on)
            .show(ui, |ui| {
                if filter_on {
                    for r in &hits {
                        meta_row(ui, tail_w, r);
                    }
                } else {
                    for r in &g.items {
                        meta_row(ui, tail_w, r);
                    }
                }
            });
        }
    }

    fn ui_params_hf(&mut self, ui: &mut Ui, row: &ViewRow) {
        // Original `_render_hf_tab` / `_render_hf_payload`: a single
        // QTextBrowser document built with setMarkdown().
        if row.repo.is_empty() {
            return;
        }
        self.start_hf_info(&row.repo);
        match self.hf_cache.get(&row.repo).cloned() {
            Some(info) => {
                let doc = hf_payload_markdown(&row.repo, &info);
                render_markdown(ui, &doc);
            }
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(i18n::tr("Loading model card…"));
                });
            }
        }
    }

}

impl Drop for ModelsApp {
    fn drop(&mut self) {
        if self.split_dirty {
            self.persist_split();
        }
    }
}

/// One (label, value) fact row (value wraps — long oids must not inflate
/// the parameters pane).
fn fact(ui: &mut Ui, label: impl AsRef<str>, value: impl AsRef<str>) {
    ui.label(egui::RichText::new(label.as_ref()).weak());
    ui.horizontal_wrapped(|ui| {
        ui.label(value.as_ref());
    });
    ui.end_row();
}

/// Tab-bar tab (documentMode look): flat text button with a coloured
/// underline for the selected tab; disabled tabs grey out.
fn tab_widget(ui: &mut Ui, label: &str, selected: bool, enabled: bool) -> egui::Response {
    let disabled_color = ui.visuals().widgets.noninteractive.fg_stroke.color;
    let selected_color = ui.visuals().selection.stroke.color;
    let idle_color = ui.visuals().widgets.inactive.fg_stroke.color;
    let color = if !enabled {
        disabled_color
    } else if selected {
        selected_color
    } else {
        idle_color
    };
    let mut text = egui::RichText::new(label).color(color);
    if selected {
        text = text.strong();
    }
    let resp = ui.add_enabled(
        enabled,
        egui::Button::new(text).frame(false).min_size(egui::vec2(0.0, 26.0)),
    );
    if selected {
        ui.painter().hline(
            resp.rect.x_range(),
            resp.rect.max.y - 1.0,
            egui::Stroke::new(2.0, selected_color),
        );
    }
    resp
}

/// Sections table column header: clickable, displays the active sort arrow.
/// Sets `changed` and returns whether the column was clicked.
fn section_header(
    ui: &mut Ui,
    label: &str,
    col: usize,
    sort: &mut (usize, bool),
    changed: &mut bool,
) -> bool {
    let arrow = if sort.0 == col {
        if sort.1 { " ▼" } else { " ▲" }
    } else {
        ""
    };
    let resp = ui.add(
        egui::Button::new(egui::RichText::new(format!("{label}{arrow}")).strong())
            .frame(false),
    );
    if resp.clicked() {
        if sort.0 == col {
            sort.1 = !sort.1;
        } else {
            sort.0 = col;
            sort.1 = col != 0;
        }
        *changed = true;
        true
    } else {
        false
    }
}

/// Pack base name: file name without `.basalt` and without a part suffix
/// (`NAME-02.basalt` → `NAME`), used for merged multi-part rows and titles.
fn base_pack_name(file_name: &str) -> String {
    let stem = file_name.strip_suffix(".basalt").unwrap_or(file_name);
    let re = Regex::new(r"^(.*)-\d{2}$").unwrap();
    re.captures(stem)
        .map(|c| c.get(1).map(|m| m.as_str().to_string()).unwrap_or_default())
        .unwrap_or_else(|| stem.to_string())
}

/// A sortable table header cell with the sort arrow (original's headers).
fn sort_header(ui: &mut Ui, app: &mut ModelsApp, col: SortCol, label: impl AsRef<str>) {
    let arrow = match app.sort {
        Some((c, true)) if c == col => " ▲",
        Some((c, false)) if c == col => " ▼",
        _ => "",
    };
    if ui
        .button(egui::RichText::new(format!("{}{arrow}", label.as_ref())).strong())
        .clicked()
    {
        // Same column flips direction, a new column sorts ascending.
        app.sort = match app.sort {
            Some((c, a)) if c == col => Some((c, !a)),
            _ => Some((col, true)),
        };
    }
}

struct MetaRow {
    tail: String,
    shown: String,
    full: String,
    tip: String,
}

/// Truncated display + tooltip for a gguf_kv value (original `_meta_value_text`):
/// lists show `[N]` with their joined values as tooltip (capped at 4000 chars),
/// strings longer than 64 chars show `first28…last16` with the full string.
fn meta_value_text(value: &serde_json::Value) -> (String, String) {
    match value {
        serde_json::Value::Array(items) => {
            let joined = items
                .iter()
                .map(meta_scalar)
                .collect::<Vec<_>>()
                .join(", ");
            let tip = if joined.chars().count() <= 4000 {
                joined
            } else {
                let mut cut: String = joined.chars().take(4000).collect();
                cut.push('…');
                cut
            };
            (format!("[{}]", items.len()), tip)
        }
        other => {
            let text = meta_scalar(other);
            if text.chars().count() > 64 {
                let chars: Vec<char> = text.chars().collect();
                let first: String = chars.iter().take(28).collect();
                let last: String = chars[chars.len() - 16..].iter().collect();
                (format!("{first}…{last}"), text)
            } else {
                (text.clone(), text)
            }
        }
    }
}

/// Python `str(value)` for a JSON value (booleans capitalised, null -> None).
fn meta_scalar(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Bool(true) => "True".to_string(),
        serde_json::Value::Bool(false) => "False".to_string(),
        serde_json::Value::Null => "None".to_string(),
        serde_json::Value::Array(_) => format_value(v),
        other => other.to_string(),
    }
}

/// One metadata child row: tail key in the first column, shortened value in the
/// second; hover tips wrapped to 50 chars (value tooltip omitted when equal to
/// the shown text, as in the original).
fn meta_row(ui: &mut Ui, tail_w: f32, r: &MetaRow) {
    ui.horizontal(|ui| {
        let tail_resp = ui.add_sized(
            [tail_w, 0.0],
            egui::Label::new(egui::RichText::new(&r.tail).monospace()),
        );
        tail_resp.on_hover_text(i18n::wrap_tip(&r.full, 50));
        let value_resp = ui.add(
            egui::Label::new(egui::RichText::new(&r.shown).monospace()),
        );
        let tip = i18n::wrap_tip(&r.tip, 50);
        if !tip.is_empty() && r.tip != r.shown {
            value_resp.on_hover_text(tip);
        }
    });
}

/// Thousands separated by spaces (original's `self._num`).
fn fmt_num(v: i64) -> String {
    let neg = v < 0;
    let digits = v.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(c);
    }
    if neg {
        format!("-{out}")
    } else {
        out
    }
}

fn format_value(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(a) => a
            .iter()
            .map(format_value)
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    }
}

/// Markdown renderer for the HF model card — parity with the original's
/// `QTextBrowser.setMarkdown(...)`: headings (ATX and setext), paragraphs with
/// inline **bold** / *italic* / `code` / ~~strike~~ / [links](url), nested
/// bullet/ordered/task lists, GFM tables, fenced code blocks, blockquotes,
/// horizontal rules and inline HTML tags/entities.
#[derive(Clone, Copy, Default, PartialEq)]
struct MdStyle {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
}

#[derive(Clone)]
struct MdSeg {
    text: String,
    style: MdStyle,
    url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum MdListKind {
    Bullet,
    Ordered(i64),
    Task(bool),
}

struct MdListItem {
    level: usize,
    kind: MdListKind,
    content: String,
}

fn render_markdown(ui: &mut Ui, text: &str) {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    render_markdown_lines(ui, &lines);
}

fn render_markdown_lines(ui: &mut Ui, lines: &[&str]) {
    let mut i = 0usize;
    let mut table_no = 0usize;
    while i < lines.len() {
        let raw = lines[i];
        if raw.trim().is_empty() {
            i += 1;
            continue;
        }

        // 1. Fenced code block (``` / ~~~).
        if let Some((fch, fcount)) = fence_marker(raw) {
            let mut code_lines: Vec<&str> = Vec::new();
            i += 1;
            while i < lines.len() {
                if is_fence_close(lines[i], fch, fcount) {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            let code_text = code_lines.join("\n");
            egui::Frame::new()
                .fill(ui.visuals().extreme_bg_color)
                .inner_margin(6.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    // Small copy badge in the upper-right corner (user request):
                    // click copies the fenced block to the clipboard, briefly
                    // showing "Copied".
                    let now = ui.input(|i| i.time);
                    let fb_id = egui::Id::unique(("md_copy_feedback", code_text.as_str()));
                    let copied_until: f64 = ui
                        .ctx()
                        .data_mut(|d| d.get_temp::<f64>(fb_id))
                        .unwrap_or(0.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        let dark_bg = ui.visuals().dark_mode;
                        let rgba = crate::icon::make_mono_menu_icon("copy", 16, dark_bg);
                        let img = egui::ColorImage::from_rgba_unmultiplied([16, 16], &rgba);
                        let tex = ui.ctx().load_texture(
                            format!("glyph_copy_{dark_bg}"),
                            img,
                            egui::TextureOptions::LINEAR,
                        );
                        let btn = ui.add(
                            egui::Button::image(
                                egui::Image::from_texture(&tex).max_size(egui::vec2(14.0, 14.0)),
                            )
                            .frame(false)
                            .small(),
                        );
                        let btn = btn.on_hover_text(i18n::tr("Copy"));
                        if btn.clicked() {
                            ui.ctx().copy_text(code_text.clone());
                            ui.ctx().data_mut(|d| d.insert_temp(fb_id, now + 1.5));
                        }
                        if copied_until > now {
                            ui.label(
                                egui::RichText::new(i18n::tr("Copied"))
                                    .small()
                                    .color(ui.visuals().selection.stroke.color),
                            );
                        }
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
                    });
                    if code_lines.is_empty() {
                        ui.add_space(6.0);
                    }
                    for line in &code_lines {
                        if line.is_empty() {
                            ui.add_space(6.0);
                        } else {
                            ui.add(egui::Label::new(RichText::new(*line).monospace()));
                        }
                    }
                });
            ui.add_space(6.0);
            continue;
        }

        // 2. ATX heading.
        if let Some((level, content)) = atx_heading(raw) {
            let segs = parse_inline(content);
            ui.horizontal_wrapped(|ui| render_segments(ui, &segs, Some(level), true));
            ui.add_space(5.0);
            i += 1;
            continue;
        }

        // 3. Thematic break.
        if is_thematic_break(raw) {
            ui.separator();
            ui.add_space(3.0);
            i += 1;
            continue;
        }

        // 4. Blockquote.
        if raw.trim_start().starts_with('>') {
            let mut quote = String::new();
            while i < lines.len() && lines[i].trim_start().starts_with('>') {
                let t = lines[i].trim_start();
                let mut rest = t.strip_prefix('>').unwrap_or(t);
                if rest.starts_with(' ') {
                    rest = &rest[1..];
                }
                quote.push_str(rest);
                quote.push('\n');
                i += 1;
            }
            let qlines: Vec<&str> = quote.lines().collect();
            ui.horizontal(|ui| {
                ui.add_space(14.0);
                ui.vertical(|ui| render_markdown_lines(ui, &qlines));
            });
            ui.add_space(4.0);
            continue;
        }

        // 5. GFM table: header + delimiter row + body rows.
        if raw.contains('|') && i + 1 < lines.len() && is_table_delimiter(lines[i + 1]) {
            let mut rows: Vec<Vec<String>> = vec![split_table_row(raw)];
            i += 2;
            while i < lines.len() {
                let l = lines[i];
                if l.trim().is_empty() || !l.contains('|') || is_thematic_break(l) {
                    break;
                }
                rows.push(split_table_row(l));
                i += 1;
            }
            let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0).max(1);
            // Borderless table (user request: no vertical column stripes and
            // no boxed frame; Qt's document-mode QTextBrowser look).
            egui::Grid::new(format!("hf_md_table_{table_no}"))
                .num_columns(cols)
                .spacing([14.0, 3.0])
                .show(ui, |ui| {
                    for (ri, row) in rows.iter().enumerate() {
                        for c in 0..cols {
                            let cell = row.get(c).map(|s| s.as_str()).unwrap_or("");
                            let segs = parse_inline(cell);
                            ui.horizontal(|ui| render_segments(ui, &segs, None, ri == 0));
                        }
                        ui.end_row();
                    }
                });
            ui.add_space(5.0);
            table_no += 1;
            continue;
        }

        // 6. List (bullet / ordered / task, nested by indentation).
        if let Some((base_indent, _, _)) = parse_list_marker(raw) {
            let (items, next) = collect_list(lines, i, base_indent);
            for item in &items {
                render_list_item(ui, item);
            }
            ui.add_space(2.0);
            i = next;
            continue;
        }

        // 7. Setext heading: text line followed by === / --- underline.
        if i + 1 < lines.len() && !is_thematic_break(raw) {
            if let Some(level) = setext_underline(lines[i + 1]) {
                let segs = parse_inline(raw.trim());
                ui.horizontal_wrapped(|ui| render_segments(ui, &segs, Some(level), true));
                ui.add_space(5.0);
                i += 2;
                continue;
            }
        }

        // 8. Paragraph: join soft line breaks with spaces until a blank line
        // or another block starts.
        let mut para = String::new();
        let mut started = false;
        while i < lines.len() {
            let line = lines[i];
            if line.trim().is_empty() {
                break;
            }
            if started && starts_block_at(lines, i) {
                break;
            }
            let hard = line.trim_end().ends_with("  ") || line.trim_end().ends_with('\\');
            if started {
                if !para.ends_with('\n') {
                    para.push(if hard { '\n' } else { ' ' });
                }
            }
            let mut content = line.trim().to_string();
            if content.ends_with('\\') {
                content.pop();
            }
            para.push_str(content.trim_end());
            started = true;
            i += 1;
        }
        if !para.is_empty() {
            let segs = parse_inline(&para);
            ui.horizontal_wrapped(|ui| render_segments(ui, &segs, None, false));
            ui.add_space(4.0);
        }
    }
}

fn fence_marker(line: &str) -> Option<(char, usize)> {
    let t = line.trim_start();
    let ch = t.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let run = t.chars().take_while(|c| *c == ch).count();
    (run >= 3).then_some((ch, run))
}

fn is_fence_close(line: &str, ch: char, min: usize) -> bool {
    let t = line.trim_start();
    let run = t.chars().take_while(|c| *c == ch).count();
    run >= min && t[run..].trim().is_empty()
}

fn atx_heading(line: &str) -> Option<(usize, &str)> {
    let t = line.trim_start();
    let n = t.chars().take_while(|c| *c == '#').count();
    if n == 0 || n > 6 {
        return None;
    }
    let rest = &t[n..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let mut content = rest.trim();
    let trimmed_end = content.trim_end_matches('#');
    if trimmed_end.len() < content.len()
        && (trimmed_end.is_empty() || trimmed_end.ends_with(' '))
    {
        content = trimmed_end.trim();
    }
    Some((n, content))
}

fn is_thematic_break(line: &str) -> bool {
    let compact: String = line
        .trim()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if compact.len() < 3 {
        return false;
    }
    let first = compact.chars().next().unwrap();
    matches!(first, '-' | '*' | '_') && compact.chars().all(|c| c == first)
}

fn setext_underline(line: &str) -> Option<usize> {
    let t = line.trim();
    if t.is_empty() {
        return None;
    }
    if t.chars().all(|c| c == '=') {
        Some(1)
    } else if t.chars().all(|c| c == '-') {
        Some(2)
    } else {
        None
    }
}

fn parse_angle(text: &str, start: usize) -> Option<(&str, usize)> {
    let rest = &text[start + 1..];
    let j = rest.find('>')?;
    let inner = &rest[..j];
    if inner.is_empty() || inner.contains('\n') {
        return None;
    }
    Some((inner, start + 1 + j + 1))
}

fn parse_link_at(text: &str, bracket_idx: usize) -> Option<(&str, String, usize)> {
    // Find the matching `]` for the `[` at bracket_idx.
    let mut depth = 0usize;
    let mut close_bracket = None;
    for (off, ch) in text[bracket_idx..].char_indices() {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    close_bracket = Some(bracket_idx + off);
                    break;
                }
            }
            _ => {}
        }
    }
    let close_bracket = close_bracket?;
    let after = close_bracket + 1;
    if !text[after..].starts_with('(') {
        return None;
    }
    // Balanced parentheses for the URL destination.
    let mut pdepth = 0usize;
    let mut end_paren = None;
    for (off, ch) in text[after..].char_indices() {
        match ch {
            '(' => pdepth += 1,
            ')' => {
                pdepth = pdepth.saturating_sub(1);
                if pdepth == 0 {
                    end_paren = Some(after + off);
                    break;
                }
            }
            _ => {}
        }
    }
    let end_paren = end_paren?;
    let label = &text[bracket_idx + 1..close_bracket];
    let raw = text[after + 1..end_paren].trim();
    let url = if let Some(after_lt) = raw.strip_prefix('<') {
        after_lt
            .split('>')
            .next()
            .unwrap_or("")
            .trim()
            .to_string()
    } else {
        raw.split_whitespace().next().unwrap_or("").to_string()
    };
    Some((label, url, end_paren + 1))
}

fn count_run(text: &str, start: usize, ch: char) -> usize {
    let mut n = 0usize;
    let mut pos = start;
    while pos < text.len() {
        let c = text[pos..].chars().next().unwrap();
        if c == ch {
            n += 1;
            pos += c.len_utf8();
        } else {
            break;
        }
    }
    n
}

/// Find a closing delimiter run. For single-character emphasis, runs of two or
/// more of the same char are skipped (so **bold** inside *italic* doesn't
/// close the italic), and code spans are ignored.
fn char_before(text: &str, idx: usize) -> Option<char> {
    text[..idx].chars().next_back()
}

fn md_is_ws(c: char) -> bool {
    c.is_whitespace()
}

fn md_is_punct(c: char) -> bool {
    !c.is_alphanumeric() && !c.is_whitespace() && c != '_' && c != '*' && c != '~'
}

/// CommonMark-ish flanking predicates for emphasis runs (approximate Qt's
/// markdown parser: intraword `_` stays literal, `*` can delimit intraword).
fn md_flanking(text: &str, start: usize, run: usize, ch: char) -> (bool, bool) {
    let end = start + run;
    let prev = char_before(text, start);
    let next = text[end..].chars().next();
    let left = next.is_some_and(|c| !md_is_ws(c))
        && (!next.is_some_and(md_is_punct)
            || prev.is_none_or(|p| md_is_ws(p) || md_is_punct(p)));
    let right = prev.is_some_and(|c| !md_is_ws(c))
        && (!prev.is_some_and(md_is_punct)
            || next.is_none_or(|c| md_is_ws(c) || md_is_punct(c)));
    let dotted = ch == '_';
    let can_open = left && (!dotted || !right || prev.is_none_or(md_is_punct));
    let can_close = right && (!dotted || !left || next.is_none_or(md_is_punct));
    (can_open, can_close)
}

fn find_closing_run(text: &str, start: usize, ch: char, n: usize) -> Option<(usize, usize)> {
    let mut i = start;
    while i < text.len() {
        let c = text[i..].chars().next().unwrap();
        if c == '\\' {
            i += c.len_utf8();
            if i < text.len() {
                i += text[i..].chars().next().unwrap().len_utf8();
            }
            continue;
        }
        if c == '`' && ch != '`' {
            let run = count_run(text, i, '`');
            if let Some((j, m)) = find_closing_run(text, i + run, '`', run) {
                i = j + m;
            } else {
                i += run;
            }
            continue;
        }
        if c == ch {
            let run = count_run(text, i, ch);
            let ok = match n {
                1 => run == 1,
                2 => run >= 2,
                _ => run >= 3,
            };
            let closes = if ch == '*' || ch == '_' {
                md_flanking(text, i, run, ch).1
            } else {
                true
            };
            if ok && closes {
                return Some((i, n));
            }
            i += run;
            continue;
        }
        i += c.len_utf8();
    }
    None
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::new();
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        if let Some(semi) = rest.find(';') {
            let ent = &rest[1..semi];
            let replacement = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                _ => {
                    if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                        u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                    } else if let Some(dec) = ent.strip_prefix('#') {
                        dec.parse::<u32>().ok().and_then(char::from_u32)
                    } else {
                        None
                    }
                }
            };
            if let Some(c) = replacement {
                out.push(c);
                rest = &rest[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &rest[1..];
    }
    out.push_str(rest);
    out
}

fn flush_plain(plain: &mut String, style: MdStyle, url: Option<&str>, out: &mut Vec<MdSeg>) {
    if plain.is_empty() {
        return;
    }
    let text = decode_entities(plain);
    if !text.is_empty() {
        out.push(MdSeg {
            text,
            style,
            url: url.map(str::to_string),
        });
    }
    plain.clear();
}

fn parse_inline(text: &str) -> Vec<MdSeg> {
    let mut out = Vec::new();
    parse_inline_ctx(text, MdStyle::default(), None, &mut out, false);
    out
}

fn parse_inline_ctx(
    text: &str,
    base: MdStyle,
    url: Option<&str>,
    out: &mut Vec<MdSeg>,
    in_link: bool,
) {
    let mut plain = String::new();
    let mut i = 0usize;
    while i < text.len() {
        let ch = text[i..].chars().next().unwrap();
        let clen = ch.len_utf8();
        match ch {
            '\\' => {
                let ni = i + clen;
                if let Some(nc) = text[ni..].chars().next() {
                    if nc.is_ascii_punctuation() {
                        plain.push(nc);
                        i = ni + nc.len_utf8();
                        continue;
                    }
                }
                plain.push('\\');
                i = ni;
            }
            '`' => {
                let run = count_run(text, i, '`');
                if let Some((j, m)) = find_closing_run(text, i + run, '`', run) {
                    flush_plain(&mut plain, base, url, out);
                    let mut content = &text[i + run..j];
                    if content.len() >= 2
                        && content.starts_with(' ')
                        && content.ends_with(' ')
                        && !content.trim().is_empty()
                    {
                        content = &content[1..content.len() - 1];
                    }
                    let mut st = base;
                    st.code = true;
                    if !content.is_empty() {
                        out.push(MdSeg {
                            text: content.to_string(),
                            style: st,
                            url: url.map(str::to_string),
                        });
                    }
                    i = j + m;
                } else {
                    plain.push_str(&text[i..i + run]);
                    i += run;
                }
            }
            '!' => {
                let ni = i + clen;
                if text[ni..].starts_with('[') {
                    if let Some((_label, _url, end)) = parse_link_at(text, ni) {
                        // Images are rendered as image elements by Qt without
                        // a fetched resource; show nothing for the syntax.
                        i = end;
                        continue;
                    }
                }
                plain.push('!');
                i = ni;
            }
            '[' => {
                if !in_link {
                    if let Some((label, link_url, end)) = parse_link_at(text, i) {
                        flush_plain(&mut plain, base, url, out);
                        parse_inline_ctx(label, base, Some(link_url.as_str()), out, true);
                        i = end;
                        continue;
                    }
                }
                plain.push('[');
                i += clen;
            }
            '<' => {
                if let Some((inner, end)) = parse_angle(text, i) {
                    let low = inner.trim().to_ascii_lowercase();
                    if low.starts_with("http://")
                        || low.starts_with("https://")
                        || low.starts_with("mailto:")
                    {
                        flush_plain(&mut plain, base, url, out);
                        let display = if let Some(rest) = low.strip_prefix("mailto:") {
                            rest.to_string()
                        } else {
                            inner.trim().to_string()
                        };
                        out.push(MdSeg {
                            text: display,
                            style: base,
                            url: Some(inner.trim().to_string()),
                        });
                    } else {
                        flush_plain(&mut plain, base, url, out);
                        if low == "br" || low == "br/" || low.starts_with("br ") {
                            out.push(MdSeg {
                                text: "\n".to_string(),
                                style: base,
                                url: url.map(str::to_string),
                            });
                        }
                        // Other inline HTML tags are dropped; their text stays.
                    }
                    i = end;
                    continue;
                }
                plain.push('<');
                i += clen;
            }
            '*' | '_' | '~' => {
                let run = count_run(text, i, ch);
                let n = if ch == '~' {
                    if run >= 2 {
                        2
                    } else {
                        0
                    }
                } else if run >= 3 {
                    3
                } else if run == 2 {
                    2
                } else {
                    1
                };
                if n == 0 {
                    plain.push_str(&text[i..i + run]);
                    i += run;
                    continue;
                }
                let can_open = if ch == '*' || ch == '_' {
                    md_flanking(text, i, run, ch).0
                } else {
                    !text[i + run..]
                        .chars()
                        .next()
                        .is_none_or(|c| md_is_ws(c))
                };
                if !can_open {
                    plain.push_str(&text[i..i + run]);
                    i += run;
                    continue;
                }
                if let Some((j, m)) = find_closing_run(text, i + n, ch, n) {
                    flush_plain(&mut plain, base, url, out);
                    let mut st = base;
                    match (ch, n) {
                        ('~', 2) => st.strike = true,
                        ('*' | '_', 1) => st.italic = true,
                        ('*' | '_', 2) => st.bold = true,
                        ('*' | '_', 3) => {
                            st.bold = true;
                            st.italic = true;
                        }
                        _ => {}
                    }
                    parse_inline_ctx(&text[i + n..j], st, url, out, in_link);
                    i = j + m;
                    continue;
                }
                plain.push_str(&text[i..i + run]);
                i += run;
            }
            _ => {
                plain.push(ch);
                i += clen;
            }
        }
    }
    flush_plain(&mut plain, base, url, out);
}

fn starts_block_at(lines: &[&str], idx: usize) -> bool {
    let l = lines[idx];
    if fence_marker(l).is_some()
        || atx_heading(l).is_some()
        || is_thematic_break(l)
        || l.trim_start().starts_with('>')
        || parse_list_marker(l).is_some()
    {
        return true;
    }
    if l.contains('|') && idx + 1 < lines.len() && is_table_delimiter(lines[idx + 1]) {
        return true;
    }
    if idx + 1 < lines.len() && setext_underline(lines[idx + 1]).is_some() && !is_thematic_break(l) {
        // A paragraph line followed by an underline starts a setext heading.
        return false;
    }
    false
}

fn parse_list_marker(line: &str) -> Option<(usize, MdListKind, String)> {
    let mut indent = 0usize;
    let mut byte = line.len();
    for (idx, ch) in line.char_indices() {
        if ch == ' ' {
            indent += 1;
            continue;
        }
        if ch == '\t' {
            indent += 4;
            continue;
        }
        byte = idx;
        break;
    }
    if byte >= line.len() {
        return None;
    }
    let rest = &line[byte..];
    let first = rest.chars().next()?;
    if matches!(first, '-' | '*' | '+') {
        let after = &rest[first.len_utf8()..];
        if after.is_empty() || after.starts_with(' ') || after.starts_with('\t') {
            return Some((indent, MdListKind::Bullet, after.trim_start().to_string()));
        }
    }
    let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && digits <= 9 {
        let after = &rest[digits..];
        let delim = after.chars().next();
        if matches!(delim, Some('.') | Some(')')) {
            let after2 = &after[1..];
            if after2.is_empty() || after2.starts_with(' ') || after2.starts_with('\t') {
                let num = rest[..digits].parse::<i64>().unwrap_or(1);
                return Some((indent, MdListKind::Ordered(num), after2.trim_start().to_string()));
            }
        }
    }
    None
}

fn split_task(kind: MdListKind, content: &str) -> (MdListKind, String) {
    if matches!(kind, MdListKind::Bullet) {
        let t = content.trim_start();
        if let Some(rest) = t.strip_prefix("[ ]") {
            return (MdListKind::Task(false), rest.trim_start().to_string());
        }
        if let Some(rest) = t
            .strip_prefix("[x]")
            .or_else(|| t.strip_prefix("[X]"))
        {
            return (MdListKind::Task(true), rest.trim_start().to_string());
        }
    }
    (kind, content.to_string())
}

fn collect_list(lines: &[&str], start: usize, base_indent: usize) -> (Vec<MdListItem>, usize) {
    let mut items: Vec<MdListItem> = Vec::new();
    let mut i = start;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim().is_empty() {
                j += 1;
            }
            if j < lines.len() {
                if let Some((indent, _, _)) = parse_list_marker(lines[j]) {
                    if indent >= base_indent {
                        i = j;
                        continue;
                    }
                }
            }
            i = j;
            break;
        }
        if let Some((indent, kind, content)) = parse_list_marker(line) {
            if indent < base_indent {
                break;
            }
            let diff = indent - base_indent;
            let level = match diff {
                0 => 0,
                1..=4 => 1,
                5..=8 => 2,
                _ => 3 + (diff - 9) / 4,
            };
            let (kind2, content2) = split_task(kind, &content);
            items.push(MdListItem {
                level,
                kind: kind2,
                content: content2.trim().to_string(),
            });
            i += 1;
            continue;
        }
        // Continuation / lazy line of the previous list item.
        if starts_block_at(lines, i) {
            break;
        }
        if let Some(last) = items.last_mut() {
            let t = line.trim();
            if !t.is_empty() {
                if !last.content.is_empty() {
                    last.content.push(' ');
                }
                last.content.push_str(t);
            }
            i += 1;
            continue;
        }
        break;
    }
    (items, i)
}

fn split_table_row(line: &str) -> Vec<String> {
    let mut t = line.trim();
    if let Some(rest) = t.strip_prefix('|') {
        t = rest;
    }
    if t.ends_with('|') && !t.ends_with("\\|") {
        t = &t[..t.len() - 1];
    }
    let mut cells: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut chars = t.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            cur.push('|');
            chars.next();
            continue;
        }
        if ch == '|' {
            cells.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

fn is_table_delimiter(line: &str) -> bool {
    let cells = split_table_row(line);
    if cells.is_empty() {
        return false;
    }
    cells.iter().all(|cell| {
        let c = cell.trim();
        let inner = c.trim_matches(':');
        !inner.is_empty() && inner.len() >= 3 && inner.chars().all(|ch| ch == '-')
    })
}

fn render_list_item(ui: &mut Ui, item: &MdListItem) {
    let indent = item.level as f32 * 14.0;
    let (marker, checked) = match item.kind {
        MdListKind::Bullet => ("•".to_string(), None),
        MdListKind::Ordered(n) => (format!("{}.", n), None),
        MdListKind::Task(false) => ("☐".to_string(), Some(false)),
        MdListKind::Task(true) => ("☒".to_string(), Some(true)),
    };
    ui.horizontal(|ui| {
        if indent > 0.0 {
            ui.add_space(indent);
        }
        let mut rt = RichText::new(marker);
        rt = match checked {
            Some(true) => rt.color(egui::Color32::from_rgb(120, 190, 120)),
            _ => rt.weak(),
        };
        ui.label(rt);
        ui.add_space(4.0);
        ui.vertical(|ui| {
            let segs = parse_inline(&item.content);
            ui.horizontal_wrapped(|ui| render_segments(ui, &segs, None, false));
        });
    });
}

fn render_segments(
    ui: &mut Ui,
    segs: &[MdSeg],
    heading: Option<usize>,
    force_bold: bool,
) {
    // Adjacent inline segments must be laid out without the widget gap:
    // `**License**: mit` renders as "License: mit", not "License : mit".
    let saved_gap = ui.spacing().item_spacing.x;
    ui.spacing_mut().item_spacing.x = 0.0;
    for seg in segs {
        if seg.text.is_empty() {
            continue;
        }
        let mut rt = RichText::new(seg.text.clone());
        if force_bold || seg.style.bold {
            rt = rt.strong();
        }
        if seg.style.italic {
            rt = rt.italics();
        }
        if seg.style.strike {
            rt = rt.strikethrough();
        }
        if seg.style.code {
            rt = rt.code();
        }
        if let Some(level) = heading {
            let size = match level {
                1 => 22.0,
                2 => 19.0,
                3 => 16.0,
                4 => 15.0,
                _ => 14.0,
            };
            rt = rt.size(size).strong();
        }
        if let Some(url) = &seg.url {
            ui.add(egui::Hyperlink::from_label_and_url(rt, url));
        } else {
            ui.label(rt);
        }
    }
    ui.spacing_mut().item_spacing.x = saved_gap;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(segs: &[MdSeg]) -> String {
        segs.iter().map(|s| s.text.as_str()).collect::<String>()
    }

    #[test]
    fn inline_styles_links_code_and_images() {
        let segs = parse_inline(
            "a **b** *i* `c()` ~~s~~ [d](https://example.com) ![img](x.png) end",
        );
        assert!(texts(&segs).contains("b"));
        assert!(texts(&segs).contains("d"));
        assert!(texts(&segs).contains("end"));
        assert!(!texts(&segs).contains("img"));
        assert!(!texts(&segs).contains("x.png"));
        let find = |t: &str| {
            segs.iter().find(|s| s.text == t).cloned().unwrap_or_else(|| {
                panic!("missing {t}; have {:?}", segs.iter().map(|s| s.text.as_str()).collect::<Vec<_>>())
            })
        };
        assert!(find("b").style.bold);
        assert!(find("i").style.italic);
        assert!(find("c()").style.code);
        assert!(find("s").style.strike);
        let d = find("d");
        assert_eq!(d.url.as_deref(), Some("https://example.com"));
    }

    #[test]
    fn intraword_underscores_stay_literal() {
        let segs = parse_inline("model_name and block_size and _real_");
        let joined = texts(&segs);
        assert_eq!(joined, "model_name and block_size and real");
        let names = segs.iter().filter(|s| s.text.contains('_')).collect::<Vec<_>>();
        assert_eq!(names.len(), 1);
        assert!(!names[0].style.italic);
        let real = segs.iter().find(|s| s.text == "real").unwrap();
        assert!(real.style.italic);
    }

    #[test]
    fn hf_payload_matches_original_layout() {
        let info = HfRepoInfo {
            meta_ok: true,
            meta_err: String::new(),
            license: "mit".to_string(),
            tags: vec!["basalt".to_string(), "moe".to_string()],
            likes: Some(41),
            downloads: Some(555_280),
            last_modified: "2026-12-15T21:58:24.000Z".to_string(),
            readme: "# Title\n\nBody".to_string(),
            readme_truncated: true,
        };
        let md = hf_payload_markdown("jesdga/Model", &info);
        assert!(md.contains("**[jesdga/Model](https://huggingface.co/jesdga/Model)**"));
        assert!(md.contains(&format!("**{}**: mit", i18n::tr("License"))));
        assert!(md.contains(&format!("**{}**: basalt, moe", i18n::tr("Tags"))));
        assert!(md.contains(&format!("**{}**: 41", i18n::tr("Likes"))));
        assert!(md.contains(&format!("**{}**: 555 280", i18n::tr("Downloads"))));
        assert!(md.contains("\n\n---\n\n# Title\n\nBody…"));
        assert!(md.starts_with("**[jesdga/Model]("));
        assert!(!md.contains(&i18n::tr("HF size")));

        let failed = HfRepoInfo {
            meta_ok: false,
            meta_err: "Connection refused".to_string(),
            license: String::new(),
            tags: Vec::new(),
            likes: None,
            downloads: None,
            last_modified: String::new(),
            readme: String::new(),
            readme_truncated: false,
        };
        let md = hf_payload_markdown("jesdga/Model", &failed);
        assert!(md.contains(&format!(
            "{}: Connection refused",
            i18n::tr("Model card unavailable")
        )));
    }

    #[test]
    fn repo_quote_and_char_truncation() {
        assert_eq!(quote_repo("a b/c?x"), "a%20b/c%3Fx");
        assert_eq!(truncate_chars("αβγ", 2), ("αβ".to_string(), true));
        assert_eq!(truncate_chars("αβ", 2), ("αβ".to_string(), false));
    }

    #[test]
    fn inline_nested_emphasis_and_link_parens() {
        let segs = parse_inline("**bold _it_ end** [x](https://e.com/a_(b))");
        let it = segs.iter().find(|s| s.text == "it").unwrap();
        assert!(it.style.bold && it.style.italic);
        let link = segs.iter().find(|s| s.text == "x").unwrap();
        assert_eq!(link.url.as_deref(), Some("https://e.com/a_(b)"));
    }

    #[test]
    fn entities_and_html() {
        assert_eq!(decode_entities("&amp; &lt; &#65; &nbsp; &#x41;"), "& < A \u{a0} A");
        let segs = parse_inline("hello <br> world <b>bold</b> <https://e.com>");
        let joined = texts(&segs);
        assert!(joined.contains("hello"));
        assert!(joined.contains("bold"));
        assert!(segs.iter().any(|s| s.url.as_deref() == Some("https://e.com")));
        assert!(joined.contains('\n'));
    }

    #[test]
    fn block_detection() {
        assert_eq!(atx_heading("# H1"), Some((1, "H1")));
        assert_eq!(atx_heading("## H2 ##"), Some((2, "H2")));
        assert_eq!(atx_heading("#nospace"), None);
        assert!(is_thematic_break("---"));
        assert!(is_thematic_break("* * *"));
        assert!(!is_thematic_break("- item"));
        assert_eq!(setext_underline("======"), Some(1));
        assert_eq!(setext_underline("---"), Some(2));
        assert_eq!(fence_marker("```rust"), Some(('`', 3)));
        assert!(is_fence_close("```", '`', 3));
        assert!(is_fence_close(" ~~~~ ", '~', 3));
    }

    #[test]
    fn list_markers_and_tasks() {
        assert_eq!(
            parse_list_marker("- item"),
            Some((0, MdListKind::Bullet, "item".to_string()))
        );
        assert_eq!(
            parse_list_marker("  * nested"),
            Some((2, MdListKind::Bullet, "nested".to_string()))
        );
        assert_eq!(
            parse_list_marker("3) third"),
            Some((0, MdListKind::Ordered(3), "third".to_string()))
        );
        let (kind, content) = split_task(MdListKind::Bullet, "[ ] todo");
        assert_eq!(kind, MdListKind::Task(false));
        assert_eq!(content, "todo");
        let (kind, content) = split_task(MdListKind::Bullet, "[x] done");
        assert_eq!(kind, MdListKind::Task(true));
        assert_eq!(content, "done");
    }

    #[test]
    fn table_cells_and_delimiters() {
        assert!(is_table_delimiter("| --- | :---: |"));
        assert!(!is_table_delimiter("| a | b |"));
        assert_eq!(
            split_table_row("| a | b \\| c |"),
            vec!["a".to_string(), "b | c".to_string()]
        );
    }
}
