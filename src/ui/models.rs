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
    tab: Tab,
    /// Set by the Close button; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Local,
    Catalog,
    Search,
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
            tab: Tab::Local,
            should_close: false,
        };
        app.refresh_scan();
        app
    }

    fn refresh_scan(&mut self) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        let (tx, rx) = mpsc::channel();
        self.scan_rx = Some(rx);
        let dir = self.models_dir.clone();
        let owner = self.owner.clone();
        let rt = self.shared.rt.clone();
        rt.spawn(async move {
            let result = models::scan(&dir, &owner).await;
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

    /// Start seeding a local model via torrent (webseed + trackers).
    fn share_model(&mut self, name: &str) {
        let path = self.models_dir.join(name);
        if !path.is_file() {
            self.status = i18n::tr("Model file not found.");
            return;
        }
        let already = self
            .shared
            .seeders
            .lock()
            .map(|m| m.contains_key(name))
            .unwrap_or(false);
        if already {
            self.status = i18n::tr("Already seeding this model.");
            return;
        }
        let cfg = self.shared.config();
        let trackers = crate::torrent::torrent_trackers(&cfg);
        let webseed_port = cfg.webseed_port;
        let dht_nodes = cfg
            .extra
            .get("dht_nodes")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).map(String::from).collect())
            .unwrap_or_default();
        let rel = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| name.to_string());
        let spec = crate::torrent::seeder::SeederSpec {
            name: name.to_string(),
            entries: vec![(rel, path)],
            trackers,
            webseed_port,
            comment: String::new(),
            seeding_port: cfg.seeding_port,
            dht_enabled: cfg.dht_enabled,
            dht_nodes,
        };
        super::start_seeding(self.shared.clone(), spec);
        self.status = i18n::tr_f("Seeding {name}…", &[("name", name)]);
    }

    fn poll_results(&mut self) {
        if let Some(rx) = &self.scan_rx {
            if let Ok(result) = rx.try_recv() {
                self.local = result.local;
                self.remote_only = result.remote_only;
                self.hf_error = result.hf_error;
                self.scanning = false;
                self.scan_rx = None;
            }
        }
        if let Some(rx) = &self.search_rx {
            if let Ok(results) = rx.try_recv() {
                self.search_results = results;
                self.searching = false;
                self.search_rx = None;
            }
        }
    }
}

impl ModelsApp {
    /// Render the dialog into `ui` (host viewport or legacy window).
    pub fn render(&mut self, ui: &mut Ui) {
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
        if any_active {
            ui.ctx().request_repaint();
        }

        let mut close = false;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading(i18n::tr("Models Manager"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(i18n::tr("Close")).clicked() {
                        close = true;
                    }
                    if ui.button(i18n::tr("Refresh")).clicked() {
                        self.refresh_scan();
                    }
                    if ui.button(i18n::tr("Engine config")).clicked() {
                        self.shared.open_dialog(crate::ui::DialogKind::EngineConfig);
                    }
                });
            });
            ui.label(egui::RichText::new(self.models_dir.to_string_lossy()).small().weak());

            // Hardware summary (shown once the cache is warmed).
            if crate::gguf::hardware_known() {
                let hw = crate::gguf::get_hardware();
                let lines = crate::gguf::format_hw_hardware(&hw);
                ui.collapsing(i18n::tr("Hardware"), |ui| {
                    for line in &lines {
                        ui.label(egui::RichText::new(line).small());
                    }
                });
            }

            // Active downloads.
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

            if !self.hf_error.is_empty() {
                ui.colored_label(egui::Color32::YELLOW, format!("HF: {}", self.hf_error));
            }
            if !self.status.is_empty() {
                ui.colored_label(egui::Color32::GREEN, &self.status);
            }

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Local, i18n::tr("Local"));
                ui.selectable_value(&mut self.tab, Tab::Catalog, i18n::tr("HF catalog"));
                ui.selectable_value(&mut self.tab, Tab::Search, i18n::tr("Search"));
                if self.scanning {
                    ui.spinner();
                    ui.label(i18n::tr("Scanning…"));
                }
            });
            ui.separator();

            match self.tab {
                Tab::Local => self.ui_local(ui),
                Tab::Catalog => self.ui_catalog(ui),
                Tab::Search => self.ui_search(ui),
            }
        });
        if close {
            self.should_close = true;
        }
    }
}

impl ModelsApp {
    fn ui_local(&mut self, ui: &mut Ui) {
        if self.local.is_empty() {
            ui.label(i18n::tr("No local models."));
            return;
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for m in self.local.clone() {
                let mut note = String::new();
                if !m.arch.is_empty() {
                    note = m.arch.clone();
                    if m.context > 0 {
                        note.push_str(&format!(" · ctx {}", m.context));
                    }
                    if m.experts > 0 {
                        note.push_str(&format!(" · MoE {} experts", m.experts));
                        if m.expert_used > 0 {
                            note.push_str(&format!(" ({} active)", m.expert_used));
                        }
                    }
                }
                self.ui_model_row(ui, &m.name, Some(m.local_size), m.remote_size, m.has_update, m.download_url.clone(), m.oid.clone(), m.repo.clone(), true, note, &m.advice);
            }
        });
    }

    fn ui_catalog(&mut self, ui: &mut Ui) {
        if self.remote_only.is_empty() {
            ui.label(i18n::tr("No remote models in the catalog."));
            return;
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for m in self.remote_only.clone() {
                self.ui_model_row(ui, &m.name, None, m.size, false, m.download_url, m.oid, m.repo, false, String::new(), &[]);
            }
        });
    }

    fn ui_search(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(i18n::tr("Search HF:"));
            ui.text_edit_singleline(&mut self.search_query);
            if ui.button(i18n::tr("Search")).clicked() {
                self.start_search();
            }
        });
        if self.searching {
            ui.spinner();
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for m in self.search_results.clone() {
                self.ui_model_row(ui, &m.name, None, m.size, false, m.download_url, m.oid, m.repo, m.official, String::new(), &[]);
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn ui_model_row(
        &mut self,
        ui: &mut Ui,
        name: &str,
        local_size: Option<i64>,
        remote_size: Option<i64>,
        has_update: bool,
        url: String,
        oid: String,
        repo: String,
        is_local: bool,
        gguf_note: String,
        advice: &[String],
    ) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(name).monospace());
                let mut sub = format!("{}", repo);
                if let Some(ls) = local_size {
                    sub.push_str(&format!(" · {} local", i18n::format_bytes(Some(ls))));
                }
                if let Some(rs) = remote_size {
                    sub.push_str(&format!(" · {} remote", i18n::format_bytes(Some(rs))));
                }
                ui.label(egui::RichText::new(sub).small().weak());
                if !gguf_note.is_empty() {
                    ui.label(egui::RichText::new(gguf_note).small().weak());
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if is_local {
                    if ui.button(i18n::tr("Delete")).clicked() {
                        self.delete_local(name);
                    }
                    if ui.button(i18n::tr("Register")).clicked() {
                        let path = self.models_dir.join(name);
                        self.shared.open_dialog(crate::ui::DialogKind::ModelParams(path));
                    }
                    if ui.button(i18n::tr("Share")).clicked() {
                        self.share_model(name);
                    }
                    if ui.button(i18n::tr("Benchmark")).clicked() {
                        let path = self.models_dir.join(name);
                        self.shared
                            .open_dialog(crate::ui::DialogKind::Bench(name.to_string(), path));
                    }
                }
                let already = self.downloads.contains_key(name);
                let label = if has_update {
                    i18n::tr("Update")
                } else if is_local {
                    i18n::tr("Re-download")
                } else {
                    i18n::tr("Download")
                };
                if ui.add_enabled(!already, egui::Button::new(label)).clicked() {
                    self.start_download(name, &url, &oid, remote_size.or(local_size));
                }
            });
        });
        // Per-model advice (facts only) for local models.
        if !advice.is_empty() {
            for line in advice {
                ui.label(egui::RichText::new(line).small().weak());
            }
        }
        ui.separator();
    }
}

