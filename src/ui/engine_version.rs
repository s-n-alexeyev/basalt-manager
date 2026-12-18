//! Engine Version dialog: shows the installed engine version and the GitHub
//! release list, and installs a chosen release (with sudo password prompt when
//! required). Mirrors `EngineVersionDialog` + the controller's install flow.

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use egui::Ui;

use crate::engine_update::{
    self, EngineRelease, InstallMode, InstallProgress, InstallSpec,
};
use crate::i18n;
use crate::paths;
use crate::ui::Shared;

pub struct EngineVersionApp {
    shared: Shared,
    current: String,
    current_rx: Option<mpsc::Receiver<String>>,
    releases: Vec<EngineRelease>,
    releases_rx: Option<mpsc::Receiver<Result<Vec<EngineRelease>, String>>>,
    loading: bool,
    error: String,
    selected: Option<usize>,

    // install state
    installing: bool,
    install_state: Option<Arc<Mutex<InstallProgress>>>,
    pending_release: Option<EngineRelease>,
    pwd_rx: Option<mpsc::Receiver<bool>>,
    status: String,
    /// Set by the Cancel button; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
}

impl EngineVersionApp {
    pub(crate) fn new(shared: Shared) -> Self {
        let current = shared.with_config(|c| c.service.clone());
        let mut app = Self {
            shared,
            current: String::new(),
            current_rx: None,
            releases: Vec::new(),
            releases_rx: None,
            loading: true,
            error: String::new(),
            selected: None,
            installing: false,
            install_state: None,
            pending_release: None,
            pwd_rx: None,
            status: String::new(),
            should_close: false,
        };
        app.load_local_version();
        app.load_releases();
        let _ = current;
        app
    }

    fn load_local_version(&mut self) {
        let service = self.shared.with_config(|c| c.service.clone());
        let (tx, rx) = mpsc::channel();
        self.current_rx = Some(rx);
        let shared2 = self.shared.clone();
        std::thread::spawn(move || {
            let v = engine_update::detect_local_engine_version(&service, &shared2.sudo);
            let _ = tx.send(v);
        });
    }

    fn load_releases(&mut self) {
        let (tx, rx) = mpsc::channel();
        self.releases_rx = Some(rx);
        let rt = self.shared.rt.clone();
        rt.spawn(async move {
            let result = engine_update::fetch_all_engine_releases(paths::ENGINE_REPO_URL).await;
            let _ = tx.send(result);
        });
    }

    fn poll(&mut self) {
        if let Some(rx) = &self.current_rx {
            if let Ok(v) = rx.try_recv() {
                self.current = v;
                self.current_rx = None;
            }
        }
        if let Some(rx) = &self.releases_rx {
            if let Ok(result) = rx.try_recv() {
                match result {
                    Ok(rels) => {
                        self.releases = rels;
                        self.loading = false;
                    }
                    Err(e) => {
                        self.error = e;
                        self.loading = false;
                    }
                }
                self.releases_rx = None;
            }
        }
        // sudo password result -> proceed with install
        if let Some(rx) = &self.pwd_rx {
            if let Ok(ok) = rx.try_recv() {
                self.pwd_rx = None;
                if ok {
                    if let Some(rel) = self.pending_release.take() {
                        self.start_install(rel);
                    }
                }
            }
        }
    }

    fn on_install(&mut self) {
        let Some(idx) = self.selected else { return };
        let Some(rel) = self.releases.get(idx).cloned() else { return };
        if rel.url.is_empty() {
            self.status = i18n::tr("No build for this architecture.");
            return;
        }
        if self.shared.sudo.password().is_empty() {
            // Need sudo: prompt, then install.
            let (tx, rx) = mpsc::channel();
            self.pwd_rx = Some(rx);
            self.pending_release = Some(rel);
            self.shared.open_dialog(crate::ui::DialogKind::Password(tx));
            return;
        }
        self.start_install(rel);
    }

    fn start_install(&mut self, rel: EngineRelease) {
        if self.installing {
            return;
        }
        let spec = self.build_spec(&rel);
        let state = Arc::new(Mutex::new(InstallProgress::default()));
        self.install_state = Some(state.clone());
        self.installing = true;
        let rt = self.shared.rt.clone();
        let sudo = self.shared.clone();
        let activity = self.shared.activity.clone();
        rt.spawn(async move {
            // Keep the tray icon animated while the engine install runs.
            let _guard = crate::ui::ActivityGuard::new(activity);
            let _ = engine_update::install_engine(spec, &sudo.sudo, state).await;
        });
    }

    fn build_spec(&self, rel: &EngineRelease) -> InstallSpec {
        let cfg = self.shared.config();
        let service = if cfg.service.trim().is_empty() {
            paths::DEFAULT_SERVICE.to_string()
        } else {
            cfg.service.trim().to_string()
        };
        // Target dir: explicit engine_dir, else resolved work dir, else /opt/basalt.
        let target_dir = {
            let d = cfg.engine_dir.trim();
            if !d.is_empty() {
                crate::util::expanduser(d)
            } else {
                let (_, wd) = crate::service::resolve_engine_target(&service, &self.shared.sudo);
                wd.unwrap_or_else(engine_update::engine_default_dir)
            }
        };
        let unit_path = PathBuf::from(format!("/etc/systemd/system/{service}.service"));
        let mode = {
            #[cfg(windows)]
            {
                // systemd units are Unix-only; Windows installs are Replace
                // (engine already present) or FreshCommand.
                if engine_update::engine_bin_path(&target_dir).is_file()
                    || target_dir.join("VERSION").is_file()
                {
                    InstallMode::Replace
                } else {
                    InstallMode::FreshCommand
                }
            }
            #[cfg(unix)]
            {
                if cfg.launch_mode_is_daemon() {
                    if unit_path.exists() || engine_update::engine_bin_path(&target_dir).is_file() {
                        InstallMode::Replace
                    } else {
                        InstallMode::FreshUnit
                    }
                } else {
                    InstallMode::FreshCommand
                }
            }
        };
        let config_path = {
            let resolved = crate::engine::resolve_basalt_config(&cfg, &self.shared.sudo).1;
            resolved.unwrap_or_else(|| engine_update::engine_config_path(&target_dir))
        };
        let models_dir = {
            let d = cfg.models_dir.trim();
            if d.is_empty() {
                None
            } else {
                Some(crate::util::expanduser(d))
            }
        };
        let port = crate::engine::resolve_monitor_port(&cfg, &self.shared.sudo)
            .unwrap_or(engine_update::ENGINE_DEFAULT_PORT);
        InstallSpec {
            download_url: rel.url.clone(),
            version: rel.tag.clone(),
            service,
            mode,
            target_dir,
            exec_path: None,
            port,
            unit_path: Some(unit_path),
            restart_backend: true,
            config_path: Some(config_path),
            models_dir,
            tuning: if cfg.engine_tuning.is_empty() {
                None
            } else {
                Some(cfg.engine_tuning.clone())
            },
            lazy: cfg.autostart_on_launch,
        }
    }
}

impl EngineVersionApp {
    /// Render the dialog into `ui` (host viewport or legacy window).
    pub fn render(&mut self, ui: &mut Ui) {
        // Escape closes the dialog (Qt QDialog reject parity).
        if super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }

        self.poll();
        if self.installing {
            ui.ctx().request_repaint();
        }
        let mut close = false;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading(i18n::tr("Engine Version"));
            ui.add_space(4.0);
            let cur = if self.current.is_empty() {
                i18n::tr("unknown")
            } else {
                self.current.clone()
            };
            ui.label(egui::RichText::new(i18n::tr_f("Current version: {version}", &[("version", &cur)])).strong());

            // Install progress.
            if self.installing {
                if let Some(state) = &self.install_state {
                    if let Ok(s) = state.lock() {
                        ui.add_space(6.0);
                        ui.add(egui::ProgressBar::new(s.pct as f32 / 100.0).text(format!("{}%", s.pct)));
                        ui.label(&s.phase);
                        if s.done {
                            self.installing = false;
                            if s.ok {
                                self.status = if s.warning.is_empty() {
                                    i18n::tr("Engine installed.")
                                } else {
                                    s.warning.clone()
                                };
                            } else {
                                self.status = s.error.clone();
                            }
                        }
                    }
                }
            }

            if !self.error.is_empty() {
                ui.colored_label(egui::Color32::YELLOW, &self.error);
            }
            if !self.status.is_empty() {
                ui.colored_label(egui::Color32::GREEN, &self.status);
            }

            ui.add_space(4.0);
            ui.separator();
            if self.loading {
                ui.spinner();
                ui.label(i18n::tr("Loading data…"));
            } else {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    let mut do_select = None;
                    for (i, rel) in self.releases.iter().enumerate() {
                        let label = format!("{}  {}", rel.tag, rel.date);
                        let selected = self.selected == Some(i);
                        if ui.selectable_label(selected, label).clicked() {
                            do_select = Some(i);
                        }
                    }
                    if let Some(i) = do_select {
                        self.selected = Some(i);
                    }
                });
            }

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let can_install = self.selected.is_some()
                    && !self.installing
                    && self
                        .releases
                        .get(self.selected.unwrap_or(0))
                        .map(|r| !r.url.is_empty())
                        .unwrap_or(false);
                if ui.add_enabled(can_install, egui::Button::new(i18n::tr("Install"))).clicked() {
                    self.on_install();
                }
                if ui.button(i18n::tr("Cancel")).clicked() {
                    close = true;
                }
            });
        });
        if close {
            self.should_close = true;
        }
    }
}

