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
    hf_loading: Option<String>,
    hf_rx: Option<mpsc::Receiver<(String, HfRepoInfo)>>,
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
    license: String,
    tags: Vec<String>,
    likes: Option<i64>,
    downloads: Option<i64>,
    last_modified: String,
    readme: String,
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
            hf_loading: None,
            hf_rx: None,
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
                "—".to_string()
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
                repo,
                local: true,
                url: parts.iter().map(|m| m.download_url.clone()).find(|u| !u.is_empty()).unwrap_or_default(),
                oid: pi.first().map(|p| p.oid.clone()).unwrap_or_default(),
                parts: pi,
                local_size: Some(local_size),
                remote_size,
                mtime: parts.iter().map(|m| m.mtime.clone()).filter(|t| !t.is_empty()).last().unwrap_or_default(),
                status,
                path: self.models_dir.join(parts.first().map(|m| m.name.clone()).unwrap_or_default()),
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

        // --- bottom bar (original: check/update/delete + HF search left;
        // engine actions right) ---
        egui::Panel::bottom("models_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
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
                        .desired_width(110.0),
                );
                if super::glyph_button(&self.shared, ui, "search", "", true).clicked() {
                    self.start_search();
                }
                if self.scanning {
                    ui.spinner();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                    let local_sel = sel.map(|r| r.local).unwrap_or(false);
                    if super::glyph_button(&self.shared, ui, "torrent", i18n::tr("Find in torrents…"), local_sel)
                        .clicked()
                    {
                        if let Some(r) = sel {
                            self.shared
                                .open_dialog(crate::ui::DialogKind::TorrentSearch(Some(r.name.clone())));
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
                    if super::glyph_button(&self.shared, ui, "pencil", i18n::tr("Edit Config"), true)
                        .clicked()
                    {
                        self.shared.open_dialog(crate::ui::DialogKind::EngineConfig);
                    }
                    if super::glyph_button(&self.shared, ui, "start", i18n::tr("Load into Engine"), local_sel)
                        .clicked()
                    {
                        if let Some(r) = sel {
                            self.load_into_engine(&r.name);
                        }
                    }
                });
            });
            if !self.status.is_empty() {
                ui.colored_label(egui::Color32::GREEN, &self.status);
            }
        });

        // --- right pane: model parameters ---
        egui::Panel::right("models_params")
            .default_size(520.0)
            .show(ui, |ui| {
                self.ui_params(ui, sel);
            });

        // --- center: the models table ---
        egui::CentralPanel::default().show(ui, |ui| {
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
            egui::ScrollArea::vertical().show(ui, |ui| {
                egui::Grid::new("models_table")
                    .num_columns(5)
                    .spacing([10.0, 4.0])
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
            // Active downloads (transfer progress).
            if !self.download_order.is_empty() {
                ui.add_space(4.0);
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
            }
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
            let meta: serde_json::Value = match client.get(&api).send().await.ok() {
                Some(r) => r.json().await.ok().unwrap_or(serde_json::Value::Null),
                None => serde_json::Value::Null,
            };
            let readme = match client
                .get(format!("https://huggingface.co/{repo}/raw/main/README.md"))
                .send()
                .await
                .ok()
            {
                Some(r) => r.text().await.ok().unwrap_or_default(),
                None => String::new(),
            };
            let license = meta
                .get("cardData")
                .and_then(|c| c.get("license"))
                .and_then(|v| v.as_str())
                .or_else(|| meta.get("license").and_then(|v| v.as_str()))
                .unwrap_or("")
                .to_string();
            let tags = meta
                .get("tags")
                .and_then(|t| t.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str())
                        .take(16)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            let likes = meta.get("likes").and_then(|v| v.as_i64());
            let downloads = meta.get("downloads").and_then(|v| v.as_i64());
            let last_modified = meta
                .get("lastModified")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let _ = tx.send((
                repo,
                HfRepoInfo {
                    license,
                    tags,
                    likes,
                    downloads,
                    last_modified,
                    readme,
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
        ui.group(|ui| {
            ui.label(egui::RichText::new(i18n::tr("Model Parameters")).strong());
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
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.params_tab, PTab::Overview, i18n::tr("Overview"));
                ui.selectable_value(&mut self.params_tab, PTab::Sections, i18n::tr("Sections"));
                ui.selectable_value(&mut self.params_tab, PTab::Meta, i18n::tr("Pack Metadata"));
                ui.selectable_value(&mut self.params_tab, PTab::Hf, i18n::tr("HF"));
            });
            ui.separator();
            match self.params_tab {
                PTab::Overview => self.ui_params_overview(ui, row, cache.as_ref()),
                PTab::Sections => self.ui_params_sections(ui, row, cache.as_ref()),
                PTab::Meta => self.ui_params_meta(ui, cache.as_ref()),
                PTab::Hf => self.ui_params_hf(ui, row),
            }
        });
    }

    fn ui_params_overview(&mut self, ui: &mut Ui, row: &ViewRow, cache: Option<&ParamsCache>) {
        ui.hyperlink_to(&row.repo, format!("https://huggingface.co/{}", row.repo));
        let mut title = row.base.clone();
        let mut tags = Vec::new();
        if let Some(c) = cache {
            if c.summary.experts > 0 {
                tags.push(i18n::tr("MoE"));
            }
            if c.meta.has_vision {
                tags.push(i18n::tr("vision"));
            }
        }
        if !tags.is_empty() {
            title.push_str(&format!(" · {}", tags.join(" · ")));
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(title).strong());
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
                meta_segments.push(format!("heads {}/{}", s.n_head, s.n_kv));
            }
            if s.experts > 0 {
                meta_segments.push(format!(
                    "{} {} ({} {})",
                    i18n::tr("experts"),
                    s.experts,
                    s.expert_used,
                    i18n::tr("active")
                ));
            }
            if !meta_segments.is_empty() {
                ui.label(egui::RichText::new(meta_segments.join(" · ")).small().weak());
            }
            // Engine limits line (original: type/context/GPUs/inputs).
            let hw = crate::gguf::get_hardware();
            let gpus = hw.gpus.len().max(1);
            let type_ = if s.experts > 0 { i18n::tr("MoE") } else { "dense".to_string() };
            let mut inputs = vec!["text".to_string()];
            if c.meta.has_vision {
                inputs.push("image".to_string());
            }
            ui.label(i18n::tr_f(
                "Engine limits: {type} model, context up to {ctx} tokens, up to {gpus} GPU(s), inputs: {inputs}.",
                &[
                    ("type", &type_),
                    ("ctx", &s.context.to_string()),
                    ("gpus", &gpus.to_string()),
                    ("inputs", &inputs.join(", ")),
                ],
            ));
        }
        ui.add_space(4.0);
        egui::Grid::new("model_facts")
            .num_columns(2)
            .spacing([8.0, 2.0])
            .show(ui, |ui| {
                fact(ui, i18n::tr("Status"), row.status.as_deref().unwrap_or("—"));
                fact(ui, i18n::tr("Disk size"), i18n::format_bytes(row.local_size));
                fact(ui, i18n::tr("HF size"), i18n::format_bytes(row.remote_size));
                if !row.mtime.is_empty() {
                    fact(ui, i18n::tr("Modified"), &row.mtime);
                }
                if row.local {
                    ui.label(i18n::tr("Path"));
                    let path_str = row.path.to_string_lossy().to_string();
                    if ui.button(path_str).clicked() {
                        let _ = open::that(&row.path);
                    }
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
                    egui::RichText::new(crate::gguf::format_hw_hardware(&crate::gguf::get_hardware()).join(" · "))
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
        }
    }

    fn ui_params_sections(&mut self, ui: &mut Ui, row: &ViewRow, cache: Option<&ParamsCache>) {
        let Some(cache) = cache else {
            ui.label(egui::RichText::new(i18n::tr("No sections.")).weak());
            return;
        };
        egui::Grid::new("model_sections")
            .num_columns(3)
            .spacing([8.0, 2.0])
            .show(ui, |ui| {
                ui.label(egui::RichText::new(i18n::tr("Section")).strong());
                ui.label(egui::RichText::new(i18n::tr("Size")).strong());
                ui.label(egui::RichText::new(i18n::tr("Share")).strong());
                ui.end_row();
                for sec in &cache.header.sections {
                    let share = if cache.header.total_size > 0 {
                        sec.size as f64 * 100.0 / cache.header.total_size as f64
                    } else {
                        0.0
                    };
                    ui.label(sec.name.clone());
                    ui.label(i18n::format_bytes(Some(sec.size as i64)));
                    ui.label(format!("{share:.1}%"));
                    ui.end_row();
                }
                if cache.header.sections.is_empty() {
                    ui.label(i18n::tr("No sections."));
                    ui.end_row();
                }
                let _ = row;
            });
    }

    fn ui_params_meta(&mut self, ui: &mut Ui, cache: Option<&ParamsCache>) {
        // Original: "Фильтр параметров…" + Parameter/Value tree grouped by
        // key prefix with collapsible groups and counts.
        let Some(cache) = cache else {
            ui.label(egui::RichText::new(i18n::tr("No readable pack metadata (not a .basalt v2 file?)")).weak());
            return;
        };
        ui.add(
            egui::TextEdit::singleline(&mut self.meta_filter)
                .hint_text(i18n::tr("Filter parameters…")),
        );
        let filter = self.meta_filter.to_lowercase();
        let mut tree: MetaNode = MetaNode::default();
        for (k, v) in &cache.meta.gguf_kv {
            tree.insert(k, &format_value(v));
        }
        egui::Grid::new("model_sections")
            .num_columns(2)
            .spacing([8.0, 2.0])
            .show(ui, |ui| {
                ui.label(egui::RichText::new(i18n::tr("Parameter")).strong());
                ui.label(egui::RichText::new(i18n::tr("Value")).strong());
                ui.end_row();
            });
        egui::ScrollArea::vertical().show(ui, |ui| {
            tree.render(ui, &filter, 0);
        });
    }

    fn ui_params_hf(&mut self, ui: &mut Ui, row: &ViewRow) {
        ui.hyperlink_to(&row.repo, format!("https://huggingface.co/{}", row.repo));
        ui.label(i18n::tr("HF size"));
        ui.label(i18n::format_bytes(row.remote_size));
        if !row.oid.is_empty() {
            ui.label(format!("oid: {}", row.oid));
        }
        self.start_hf_info(&row.repo);
        match self.hf_cache.get(&row.repo).cloned() {
            Some(info) => {
                egui::Grid::new("hf_facts")
                    .num_columns(2)
                    .spacing([8.0, 2.0])
                    .show(ui, |ui| {
                        if !info.license.is_empty() {
                            fact(ui, i18n::tr("License"), &info.license);
                        }
                        if let Some(v) = info.likes {
                            fact(ui, i18n::tr("Likes"), &fmt_num(v));
                        }
                        if let Some(v) = info.downloads {
                            fact(ui, i18n::tr("Downloads"), &fmt_num(v));
                        }
                        if !info.last_modified.is_empty() {
                            fact(ui, i18n::tr("Updated"), &info.last_modified);
                        }
                    });
                if !info.tags.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new(i18n::tr("Tags")).weak());
                        ui.label(info.tags.join(", "));
                    });
                }
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);
                if info.readme.trim().is_empty() {
                    ui.label(egui::RichText::new(i18n::tr("No model card.")).weak());
                } else {
                    render_markdown(ui, &info.readme);
                }
            }
            None => {
                ui.spinner();
                ui.label(i18n::tr("Loading model card…"));
            }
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

/// Grouped key/value tree for the "Pack Metadata" tab (original's parameter
/// tree): nodes are key prefixes, counts are direct keys per group.
#[derive(Default)]
struct MetaNode {
    children: std::collections::BTreeMap<String, MetaNode>,
    value: Option<String>,
}

impl MetaNode {
    fn insert(&mut self, key: &str, value: &str) {
        let mut segs = key.split('.');
        let first = segs.next().unwrap_or("").to_string();
        let rest: Vec<String> = segs.map(|s| s.to_string()).collect();
        let node = self.children.entry(first).or_default();
        if rest.is_empty() {
            node.value = Some(value.to_string());
        } else {
            node.insert(&rest.join("."), value);
        }
    }

    fn render(&self, ui: &mut Ui, filter: &str, depth: usize) {
        for (name, node) in &self.children {
            if node.children.is_empty() {
                // Leaf row: key: value.
                if let Some(v) = &node.value {
                    if !filter.is_empty()
                        && !name.to_lowercase().contains(filter)
                        && !v.to_lowercase().contains(filter)
                    {
                        continue;
                    }
                    ui.horizontal(|ui| {
                        ui.add_space(depth as f32 * 12.0);
                        ui.label(egui::RichText::new(name).monospace());
                        ui.label(v.clone());
                    });
                }
                continue;
            }
            let header = format!("{name} · {}", node.count_all());
            ui.collapsing(egui::RichText::new(header).strong(), |ui| {
                node.render(ui, filter, depth + 1);
            });
        }
    }

    fn count_all(&self) -> usize {
        let mut n = usize::from(self.value.is_some());
        for (_, node) in &self.children {
            n += node.count_all();
        }
        n
    }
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

/// Minimal markdown renderer for the HF model card (headings, bullets,
/// tables, links, bold) — the original shows the README in a QTextBrowser.
fn render_markdown(ui: &mut Ui, text: &str) {
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if let Some(rest) = line.strip_prefix("### ") {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(rest.trim()).strong().size(14.0));
            });
        } else if let Some(rest) = line.strip_prefix("## ") {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(rest.trim()).strong().size(16.0));
            });
        } else if let Some(rest) = line.strip_prefix("# ") {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(rest.trim()).strong().size(20.0));
            });
        } else if line.starts_with("- ") || line.starts_with("* ") {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("•"));
                inline_markdown(ui, line[2..].trim());
            });
        } else if line.starts_with('|') {
            // Table block: collect until a non-table line.
            let mut rows: Vec<Vec<String>> = Vec::new();
            while i < lines.len() && lines[i].starts_with('|') {
                let cells: Vec<String> = lines[i]
                    .trim_matches('|')
                    .split('|')
                    .map(|c| c.trim().to_string())
                    .collect();
                if !cells.iter().all(|c| c.chars().all(|ch| ch == '-' || ch == ':')) {
                    rows.push(cells);
                }
                i += 1;
            }
            for (ri, row) in rows.iter().enumerate() {
                ui.horizontal(|ui| {
                    for cell in row {
                        if ri == 0 {
                            ui.label(egui::RichText::new(cell).strong());
                        } else {
                            ui.label(cell.clone());
                        }
                    }
                });
            }
            continue;
        } else if line.trim().is_empty() {
            ui.add_space(4.0);
        } else {
            ui.horizontal_wrapped(|ui| inline_markdown(ui, line.trim()));
        }
        i += 1;
    }
}

/// Inline markdown: **bold**, [text](url); image syntax is skipped.
fn inline_markdown(ui: &mut Ui, text: &str) {
    let mut rest = text;
    while !rest.is_empty() {
        if rest.starts_with("![") {
            // Images are not rendered; skip the syntax.
            rest = match rest.find(')') {
                Some(e) => &rest[e + 1..],
                None => "",
            };
            continue;
        }
        let bold = rest.find("**");
        let link = rest.find('[');
        let take_bold = match (bold, link) {
            (Some(b), Some(l)) => b <= l,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => {
                ui.label(RichText::new(rest));
                return;
            }
        };
        if take_bold {
            let b = bold.unwrap();
            if b > 0 {
                ui.label(RichText::new(&rest[..b]));
            }
            if let Some(end) = rest[b + 2..].find("**") {
                ui.label(RichText::new(&rest[b + 2..b + 2 + end]).strong());
                rest = &rest[b + 2 + end + 2..];
            } else {
                ui.label(RichText::new(&rest[b..]));
                rest = "";
            }
        } else {
            let l = link.unwrap();
            if l > 0 {
                ui.label(RichText::new(&rest[..l]));
            }
            if let Some(close) = rest[l..].find("](") {
                let label = &rest[l + 1..l + close];
                if let Some(end2) = rest[l..].find(')') {
                    let url = &rest[l + close + 2..l + end2];
                    ui.hyperlink_to(label, url);
                    rest = &rest[l + end2 + 1..];
                    continue;
                }
            }
            ui.label(RichText::new(&rest[l..]));
            rest = "";
        }
    }
}
