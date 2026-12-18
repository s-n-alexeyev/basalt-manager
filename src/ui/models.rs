//! Models Manager dialog: local `.basalt` packs with update detection, the
//! official HF catalog, HF-wide search, and resumable downloads with live
//! progress. Mirrors the core of the Python `ModelsManagerDialog`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};

use egui::Ui;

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
    sha_rx: Option<mpsc::Receiver<(String, String)>>,
    sha_busy: bool,
    sha_done: Option<(String, String)>,
    /// Engine-load worker results: (model name, ok).
    load_rx: Option<mpsc::Receiver<(String, bool)>>,
    /// HF repository info cache (original's `_HF_REPO_CACHE`).
    hf_cache: HashMap<String, HfRepoInfo>,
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
struct HfRepoInfo {
    license: String,
    tags: Vec<String>,
    likes: Option<i64>,
    downloads: Option<i64>,
    last_modified: String,
    readme: String,
}

/// One row of the models table (local model or search result).
struct ViewRow {
    name: String,
    repo: String,
    local: bool,
    url: String,
    oid: String,
    local_size: Option<i64>,
    remote_size: Option<i64>,
    mtime: String,
    status: Option<String>,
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
            sha_done: None,
            load_rx: None,
            hf_cache: HashMap::new(),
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
    /// The table's row list: local models, or HF search results once a search
    /// returned (the original's table doubles as the search view).
    fn view_rows(&self) -> Vec<ViewRow> {
        if self.view_search {
            return self
                .search_results
                .iter()
                .map(|m| ViewRow {
                    name: m.name.clone(),
                    repo: m.repo.clone(),
                    local: false,
                    url: m.download_url.clone(),
                    oid: m.oid.clone(),
                    local_size: None,
                    remote_size: m.size,
                    mtime: String::new(),
                    status: None,
                })
                .collect();
        }
        self.local
            .iter()
            .map(|m| ViewRow {
                name: m.name.clone(),
                repo: m.repo.clone(),
                local: true,
                url: m.download_url.clone(),
                oid: m.oid.clone(),
                local_size: Some(m.local_size),
                remote_size: m.remote_size,
                mtime: m.mtime.clone(),
                status: Some(match m.status.as_str() {
                    "update_available" => i18n::tr("Update available"),
                    "up_to_date" => i18n::tr("Up to date"),
                    _ => "—".to_string(),
                }),
            })
            .collect()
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
        if any_active || self.searching || self.scanning || self.sha_busy {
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
                if ui.button(i18n::tr("Refresh / Check")).clicked() {
                    self.view_search = false;
                    self.refresh_scan();
                }
                let can_update = sel.is_some() && !self.downloads.contains_key(&sel.unwrap().name);
                if ui
                    .add_enabled(can_update, egui::Button::new(i18n::tr("Update Selected")))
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
                if ui
                    .add_enabled(sel.map(|r| r.local).unwrap_or(false), egui::Button::new(i18n::tr("Delete Selected")))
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
                if ui.button("🔎").clicked() {
                    self.start_search();
                }
                if self.scanning {
                    ui.spinner();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                    let local_sel = sel.map(|r| r.local).unwrap_or(false);
                    if ui
                        .add_enabled(local_sel, egui::Button::new(i18n::tr("Find in torrents…")))
                        .clicked()
                    {
                        if let Some(r) = sel {
                            self.shared
                                .open_dialog(crate::ui::DialogKind::TorrentSearch(Some(r.name.clone())));
                        }
                    }
                    if ui
                        .add_enabled(local_sel, egui::Button::new(i18n::tr("Benchmark")))
                        .clicked()
                    {
                        if let Some(r) = sel {
                            let path = self.models_dir.join(&r.name);
                            self.shared
                                .open_dialog(crate::ui::DialogKind::Bench(r.name.clone(), path));
                        }
                    }
                    if ui
                        .add_enabled(self.sha_busy || local_sel, egui::Button::new(i18n::tr("Compute SHA-256")))
                        .clicked()
                    {
                        if let Some(r) = sel {
                            self.compute_sha(&r.name);
                        }
                    }
                    if ui.button(i18n::tr("Edit Config")).clicked() {
                        self.shared.open_dialog(crate::ui::DialogKind::EngineConfig);
                    }
                    if ui
                        .add_enabled(local_sel, egui::Button::new(i18n::tr("Load into Engine")))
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
            .default_size(430.0)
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
                        ui.label(egui::RichText::new(i18n::tr("Model")).strong());
                        ui.label(egui::RichText::new(i18n::tr("Size")).strong());
                        ui.label(egui::RichText::new(i18n::tr("Repository")).strong());
                        ui.label(egui::RichText::new(i18n::tr("Status")).strong());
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

    /// SHA-256 worker for one local pack.
    fn compute_sha(&mut self, name: &str) {
        if self.sha_busy {
            return;
        }
        self.sha_busy = true;
        self.sha_done = None;
        let path = self.models_dir.join(name);
        let name = name.to_string();
        let (tx, rx) = mpsc::channel();
        self.sha_rx = Some(rx);
        std::thread::spawn(move || {
            use sha2::{Digest, Sha256};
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
            let _ = tx.send((name.to_string(), hex));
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
            if !row.local {
                ui.label(i18n::tr("The model is not installed — only the overview is available."));
                ui.hyperlink_to(&row.repo, format!("https://huggingface.co/{}", row.repo));
                ui.label(i18n::format_bytes(row.remote_size));
                return;
            }
            let path = self.models_dir.join(&row.name);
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
            let Some(cache) = self.params_cache.clone() else { return };
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.params_tab, PTab::Overview, i18n::tr("Overview"));
                ui.selectable_value(&mut self.params_tab, PTab::Sections, i18n::tr("Sections"));
                ui.selectable_value(&mut self.params_tab, PTab::Meta, i18n::tr("Pack Metadata"));
                ui.selectable_value(&mut self.params_tab, PTab::Hf, i18n::tr("HF"));
            });
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| match self.params_tab {
                PTab::Overview => self.ui_params_overview(ui, row, &cache),
                PTab::Sections => self.ui_params_sections(ui, row, &cache),
                PTab::Meta => self.ui_params_meta(ui, &cache),
                PTab::Hf => self.ui_params_hf(ui, row),
            });
        });
    }

    fn ui_params_overview(&mut self, ui: &mut Ui, row: &ViewRow, cache: &ParamsCache) {
        ui.hyperlink_to(&row.repo, format!("https://huggingface.co/{}", row.repo));
        let mut title = row.name.clone();
        let mut tags = Vec::new();
        if cache.summary.experts > 0 {
            tags.push(i18n::tr("MoE"));
        }
        if cache.meta.has_vision {
            tags.push(i18n::tr("vision"));
        }
        if !tags.is_empty() {
            title.push_str(&format!(" · {}", tags.join(" · ")));
        }
        ui.label(egui::RichText::new(title).strong());
        let s = &cache.summary;
        if !s.arch.is_empty() {
            let mut meta_line = format!("{} · ", s.arch);
            if s.block_count > 0 {
                meta_line.push_str(&format!("{} {} · ", i18n::tr("layers"), s.block_count));
            }
            if s.embedding > 0 {
                meta_line.push_str(&format!("{} {} · ", i18n::tr("hidden"), s.embedding));
            }
            if s.n_head > 0 {
                meta_line.push_str(&format!("heads {}/{} · ", s.n_head, s.n_kv));
            }
            if s.experts > 0 {
                meta_line.push_str(&format!(
                    "{} {} ({} {})",
                    i18n::tr("experts"),
                    s.experts,
                    s.expert_used,
                    i18n::tr("active")
                ));
            }
            ui.label(egui::RichText::new(meta_line).small().weak());
        }
        // Engine limits line (original: type/context/GPUs/inputs).
        let hw = crate::gguf::get_hardware();
        let gpus = hw.gpus.len().max(1);
        let type_ = if s.experts > 0 { i18n::tr("MoE") } else { "dense".to_string() };
        let mut inputs = vec!["text".to_string()];
        if cache.meta.has_vision {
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
                ui.label(i18n::tr("Path"));
                if ui.button(row.name.clone()).clicked() {
                    let _ = open::that(self.models_dir.join(&row.name));
                }
                ui.end_row();
                if let Some((name, sha)) = &self.sha_done {
                    if name == &row.name {
                        fact(ui, i18n::tr("SHA-256"), sha);
                    }
                } else if self.sha_busy {
                    ui.label(i18n::tr("SHA-256"));
                    ui.spinner();
                    ui.end_row();
                } else if !row.oid.is_empty() {
                    fact(ui, i18n::tr("SHA-256"), &row.oid);
                }
            });
        ui.add_space(6.0);
        if crate::gguf::hardware_known() {
            ui.label(egui::RichText::new(i18n::tr("Hardware")).strong());
            for line in crate::gguf::format_hw_hardware(&hw) {
                ui.label(egui::RichText::new(line).small());
            }
        }
        let advice = crate::gguf::build_model_advice(
            row.local_size.unwrap_or(0),
            &cache.summary,
            &hw,
        );
        if !advice.is_empty() {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(i18n::tr("Recommendations")).strong());
            for a in advice {
                ui.label(egui::RichText::new(format!("• {a}")).small());
            }
        }
    }

    fn ui_params_sections(&mut self, ui: &mut Ui, row: &ViewRow, cache: &ParamsCache) {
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

    fn ui_params_meta(&mut self, ui: &mut Ui, cache: &ParamsCache) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            if !cache.meta.pack_name.is_empty() {
                ui.label(format!("name: {}", cache.meta.pack_name));
            }
            if !cache.meta.license.is_empty() {
                ui.label(format!("license: {}", cache.meta.license));
            }
            if cache.meta.has_vision {
                ui.label("vision: yes");
            }
            if cache.meta.has_mtp {
                ui.label("mtp: yes");
            }
            for (k, v) in &cache.meta.gguf_kv {
                let val = match v {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                ui.label(egui::RichText::new(format!("{k}: {val}")).small().weak());
            }
            if cache.meta.gguf_kv.is_empty() {
                ui.label(i18n::tr("No readable pack metadata (not a .basalt v2 file?)"));
            }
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
        match self.hf_cache.get(&row.repo) {
            Some(info) => {
                if !info.license.is_empty() {
                    ui.label(format!("{}: {}", i18n::tr("License"), info.license));
                }
                if !info.tags.is_empty() {
                    ui.label(format!("{}: {}", i18n::tr("Tags"), info.tags.join(", ")));
                }
                if let Some(v) = info.likes {
                    ui.label(format!("{}: {}", i18n::tr("Likes"), v));
                }
                if let Some(v) = info.downloads {
                    ui.label(format!("{}: {}", i18n::tr("Downloads"), v));
                }
                if !info.last_modified.is_empty() {
                    ui.label(format!("{}: {}", i18n::tr("Modified"), info.last_modified));
                }
                if !info.readme.is_empty() {
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(&info.readme).small().weak());
                        });
                }
            }
            None => {
                ui.spinner();
                ui.label(i18n::tr("Loading model card…"));
            }
        }
    }
}

/// One (label, value) fact row.
fn fact(ui: &mut Ui, label: impl AsRef<str>, value: impl AsRef<str>) {
    ui.label(egui::RichText::new(label.as_ref()).weak());
    ui.label(value.as_ref());
    ui.end_row();
}
