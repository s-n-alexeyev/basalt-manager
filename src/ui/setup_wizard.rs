//! First-run setup wizard: choose engine directory, launch mode, port, config
//! and models directory, tune engine parameters from the hardware suggestion,
//! and optionally download/install the engine. Mirrors `SetupWizardDialog` +
//! the controller's `_apply_setup_settings` (config-move and auto-register are
//! deferred).

use std::sync::{Arc, Mutex};

use egui::Ui;
use serde_json::{Map, Value};

use crate::config::Config;
use crate::engine_update::{self, InstallMode, InstallProgress, InstallSpec};
use crate::i18n;
use crate::paths;
use crate::ui::Shared;

/// What the engine setup detection found.
#[derive(Debug, Clone, Default)]
pub struct DetectedSetup {
    pub install_dir: String,
    pub config_path: String,
    pub config_found: String,
    pub models_dir: String,
    pub port: u16,
    pub engine_found: bool,
}

/// Detect the current engine setup (mirrors `_detect_engine_setup`).
pub fn detect_engine_setup(cfg: &Config, sudo: &crate::sudo::Sudo) -> DetectedSetup {
    let target = {
        let d = cfg.engine_dir.trim();
        if d.is_empty() {
            engine_update::engine_default_dir().to_string_lossy().into_owned()
        } else {
            crate::util::expanduser(d).to_string_lossy().into_owned()
        }
    };
    let config_path = {
        let raw = cfg.basalt_config.trim();
        if !raw.is_empty() {
            crate::util::expanduser(raw).to_string_lossy().into_owned()
        } else {
            let in_target = engine_update::engine_config_path(std::path::Path::new(&target));
            if in_target.is_file() {
                in_target.to_string_lossy().into_owned()
            } else {
                paths::engine_default_config().to_string_lossy().into_owned()
            }
        }
    };
    let config_found = {
        let detected = crate::engine::resolve_basalt_config_path(cfg, sudo);
        match detected {
            Some(p) if p.is_file() => {
                let rp = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
                let cp = crate::util::expanduser(&config_path);
                let rcp = std::fs::canonicalize(&cp).unwrap_or(cp);
                if rp != rcp {
                    p.to_string_lossy().into_owned()
                } else {
                    String::new()
                }
            }
            _ => String::new(),
        }
    };
    let models_dir = {
        let m = cfg.models_dir.trim();
        if m.is_empty() {
            paths::default_models_dir().to_string_lossy().into_owned()
        } else {
            crate::util::expanduser(m).to_string_lossy().into_owned()
        }
    };
    let port = crate::engine::resolve_monitor_port(cfg, sudo).unwrap_or(engine_update::ENGINE_DEFAULT_PORT);
    let target_path = std::path::Path::new(&target);
    let engine_found = engine_update::engine_bin_path(target_path).is_file()
        || target_path.join("VERSION").is_file();
    DetectedSetup {
        install_dir: target,
        config_path,
        config_found,
        models_dir,
        port,
        engine_found,
    }
}

/// Whether setup is needed (mirrors `_setup_needed`).
pub fn setup_needed(cfg: &Config, sudo: &crate::sudo::Sudo) -> bool {
    if !cfg.setup_done {
        return true;
    }
    let detected = detect_engine_setup(cfg, sudo);
    // Engine binary missing in the target dir.
    if !detected.install_dir.is_empty() {
        let target = std::path::Path::new(&detected.install_dir);
        if !engine_update::engine_bin_path(target).is_file() && !target.join("VERSION").is_file() {
            return true;
        }
    }
    // No resolvable engine config.
    if crate::engine::resolve_basalt_config_path(cfg, sudo).is_none() {
        return true;
    }
    // Models dir missing.
    let models = crate::util::expanduser(&detected.models_dir);
    if !models.is_dir() {
        return true;
    }
    false
}

/// The wizard's choice.
#[derive(Debug, Clone)]
pub struct WizardChoice {
    pub install_dir: String,
    pub config_path: String,
    pub models_dir: String,
    pub port: u16,
    pub launch_mode: String,
    pub skip_download: bool,
    pub engine_tuning: Map<String, Value>,
    pub apply_tuning_existing: bool,
}

/// Apply the wizard choice: save config, seed/merge the engine config, mark
/// setup done. Returns an optional error message.
pub fn apply_wizard_choice(shared: &Shared, choice: &WizardChoice) -> Result<(), String> {
    let target = crate::util::expanduser(&choice.install_dir);
    let config_path = crate::util::expanduser(&choice.config_path);
    let launch_mode = if choice.launch_mode == "command" {
        crate::config::LAUNCH_MODE_COMMAND
    } else {
        crate::config::LAUNCH_MODE_DAEMON
    };
    let lazy = shared.with_config(|c| c.autostart_on_launch);
    let launch_command = engine_update::engine_launch_command(&target, Some(&config_path), lazy);

    {
        let mut cfg = shared.cfg.lock().unwrap();
        cfg.engine_dir = target.to_string_lossy().into_owned();
        cfg.launch_mode = launch_mode.to_string();
        cfg.launch_command = launch_command;
        cfg.basalt_config = config_path.to_string_lossy().into_owned();
        cfg.models_dir = choice.models_dir.clone();
        cfg.engine_tuning = choice.engine_tuning.clone();
        cfg.setup_done = true;
    }
    shared.save_config();

    // Seed or merge the engine config.
    if config_path.is_file() {
        if choice.apply_tuning_existing && !choice.engine_tuning.is_empty() {
            merge_tuning_into_config(&config_path, &choice.engine_tuning, &shared.sudo)?;
        }
    } else {
        let text = engine_update::engine_seed_config_text(choice.port, Some(&choice.engine_tuning));
        if let Some(parent) = config_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let err = shared.sudo.write_text_file(&config_path, &text);
        if !err.is_empty() {
            return Err(err);
        }
    }
    Ok(())
}

/// Merge an `engine` tuning block into an existing config JSON (privileged).
fn merge_tuning_into_config(config_path: &std::path::Path, tuning: &Map<String, Value>, sudo: &crate::sudo::Sudo) -> Result<(), String> {
    let (raw, err) = sudo.read_text_file(config_path);
    if !err.is_empty() && raw.trim().is_empty() {
        return Err(err);
    }
    let mut data: Value = if raw.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(&raw).unwrap_or(Value::Object(Map::new()))
    };
    if let Value::Object(obj) = &mut data {
        obj.insert("engine".to_string(), Value::Object(tuning.clone()));
    }
    let mut text = serde_json::to_string_pretty(&data).map_err(|e| e.to_string())?;
    text.push('\n');
    let err = sudo.write_text_file(config_path, &text);
    if !err.is_empty() {
        return Err(err);
    }
    Ok(())
}

pub struct SetupWizardApp {
    shared: Shared,
    detected: DetectedSetup,
    // form fields
    dir: String,
    mode: String,
    port: u16,
    config: String,
    models: String,
    skip_download: bool,
    apply_tuning: bool,
    // tuning
    resident_experts: bool,
    budget: i64,
    prompt_cache: i64,
    vram_reserve: i64,
    ram_reserve: i64,
    // install state
    installing: bool,
    install_state: Option<Arc<Mutex<InstallProgress>>>,
    status: String,
    status_ok: bool,
    done: bool,
}

fn tuning_int(tuning: &Map<String, Value>, key: &str, default: i64) -> i64 {
    tuning.get(key).and_then(|v| v.as_i64()).unwrap_or(default)
}

impl SetupWizardApp {
    fn new(shared: Shared) -> Self {
        let cfg = shared.config();
        let detected = detect_engine_setup(&cfg, &shared.sudo);
        let mut tuning = cfg.engine_tuning.clone();
        if tuning.is_empty() {
            tuning = crate::gguf::suggest_engine_tuning(&crate::gguf::ensure_hardware());
        }
        let resident_experts = tuning.get("resident-experts").and_then(|v| v.as_bool()).unwrap_or(true);
        let budget = tuning_int(&tuning, "resident-budget-gib", 8);
        let prompt_cache = tuning_int(&tuning, "prompt-cache", 4);
        let vram_reserve = tuning_int(&tuning, "vram-reserve-mib", 1024);
        let ram_reserve = tuning_int(&tuning, "ram-reserve-mib", 1024);
        let mode = if cfg.launch_mode_is_daemon() {
            crate::config::LAUNCH_MODE_DAEMON
        } else {
            crate::config::LAUNCH_MODE_COMMAND
        }
        .to_string();
        Self {
            shared,
            detected: detected.clone(),
            dir: detected.install_dir.clone(),
            mode,
            port: detected.port,
            config: detected.config_path.clone(),
            models: detected.models_dir.clone(),
            skip_download: detected.engine_found,
            apply_tuning: false,
            resident_experts,
            budget,
            prompt_cache,
            vram_reserve,
            ram_reserve,
            installing: false,
            install_state: None,
            status: String::new(),
            status_ok: true,
            done: false,
        }
    }

    fn current_tuning(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("resident-experts".into(), Value::from(self.resident_experts));
        m.insert("resident-budget-gib".into(), Value::from(self.budget));
        m.insert("prompt-cache".into(), Value::from(self.prompt_cache));
        m.insert("vram-reserve-mib".into(), Value::from(self.vram_reserve));
        m.insert("ram-reserve-mib".into(), Value::from(self.ram_reserve));
        m
    }

    fn on_accept(&mut self) {
        let dir = crate::util::expanduser(self.dir.trim());
        if !dir.is_absolute() {
            self.status = i18n::tr("The engine installation directory must be an absolute path.");
            self.status_ok = false;
            return;
        }
        let config_path = crate::util::expanduser(self.config.trim());
        if !config_path.is_absolute() {
            self.status = i18n::tr("The engine config file must be an absolute path.");
            self.status_ok = false;
            return;
        }
        let models = crate::util::expanduser(self.models.trim());
        if !models.is_absolute() {
            self.status = i18n::tr("The models directory must be an absolute path.");
            self.status_ok = false;
            return;
        }
        let choice = WizardChoice {
            install_dir: dir.to_string_lossy().into_owned(),
            config_path: config_path.to_string_lossy().into_owned(),
            models_dir: models.to_string_lossy().into_owned(),
            port: self.port,
            launch_mode: self.mode.clone(),
            skip_download: self.skip_download,
            engine_tuning: self.current_tuning(),
            apply_tuning_existing: self.apply_tuning,
        };
        if let Err(e) = apply_wizard_choice(&self.shared, &choice) {
            self.status = i18n::tr_f("Setup failed: {err}", &[("err", &e)]);
            self.status_ok = false;
            return;
        }
        if choice.skip_download {
            self.status = i18n::tr("Setup settings saved. Download a model to start the engine.");
            self.status_ok = true;
            self.done = true;
            return;
        }
        // Install the engine: fetch the latest release, then install.
        self.start_install(&choice);
    }

    fn start_install(&mut self, choice: &WizardChoice) {
        if self.installing {
            return;
        }
        self.installing = true;
        self.status = i18n::tr("Fetching the latest engine release…");
        let state = Arc::new(Mutex::new(InstallProgress::default()));
        self.install_state = Some(state.clone());
        let rt = self.shared.rt.clone();
        let service = self.shared.with_config(|c| {
            if c.service.trim().is_empty() {
                paths::DEFAULT_SERVICE.to_string()
            } else {
                c.service.trim().to_string()
            }
        });
        let target = crate::util::expanduser(&choice.install_dir);
        let config_path = crate::util::expanduser(&choice.config_path);
        let tuning = choice.engine_tuning.clone();
        let port = choice.port;
        let shared = self.shared.clone();
        rt.spawn(async move {
            // Fetch latest release.
            let (version, url) = match engine_update::fetch_remote_engine_info(paths::ENGINE_REPO_URL).await {
                Ok(v) => v,
                Err(e) => {
                    if let Ok(mut s) = state.lock() {
                        s.done = true;
                        s.ok = false;
                        s.error = e;
                    }
                    return;
                }
            };
            let Some(url) = url else {
                if let Ok(mut s) = state.lock() {
                    s.done = true;
                    s.ok = false;
                    s.error = "no engine build for this architecture".to_string();
                }
                return;
            };
            let spec = InstallSpec {
                download_url: url,
                version: version.clone(),
                service: service.clone(),
                mode: if service.starts_with('.') {
                    InstallMode::FreshCommand
                } else {
                    InstallMode::FreshUnit
                },
                target_dir: target.clone(),
                exec_path: None,
                port,
                unit_path: None,
                restart_backend: false,
                config_path: Some(config_path.clone()),
                models_dir: None,
                tuning: Some(tuning),
                lazy: false,
            };
            let _ = engine_update::install_engine(spec, &shared.sudo, state).await;
        });
    }
}

impl eframe::App for SetupWizardApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        if self.installing {
            ui.ctx().request_repaint();
            if let Some(state) = &self.install_state {
                if let Ok(s) = state.lock() {
                    if s.done {
                        self.installing = false;
                        if s.ok {
                            self.status = i18n::tr("Engine installed.");
                            self.status_ok = true;
                            self.done = true;
                        } else {
                            self.status = i18n::tr_f("Engine install failed: {err}", &[("err", &s.error)]);
                            self.status_ok = false;
                        }
                    }
                }
            }
        }
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading(i18n::tr("Basalt Manager Setup"));
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(i18n::tr(
                        "Choose where the engine, its config file and the models live — nothing will be downloaded until you confirm.",
                    ))
                    .small()
                    .weak(),
                );
                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    ui.label(i18n::tr("Engine installation directory:"));
                    ui.add(egui::TextEdit::singleline(&mut self.dir).desired_width(f32::INFINITY));
                });
                ui.horizontal(|ui| {
                    ui.label(i18n::tr("Launch mode:"));
                    egui::ComboBox::from_id_salt("wiz_mode")
                        .selected_text(if self.mode == crate::config::LAUNCH_MODE_DAEMON {
                            i18n::tr("System service (systemd)")
                        } else {
                            i18n::tr("Launch command (run by the app)")
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.mode, crate::config::LAUNCH_MODE_DAEMON.to_string(), i18n::tr("System service (systemd)"));
                            ui.selectable_value(&mut self.mode, crate::config::LAUNCH_MODE_COMMAND.to_string(), i18n::tr("Launch command (run by the app)"));
                        });
                });
                ui.horizontal(|ui| {
                    ui.label(i18n::tr("Engine port:"));
                    let mut p = self.port as i64;
                    if ui.add(egui::DragValue::new(&mut p).range(1..=65535)).changed() {
                        self.port = p.clamp(1, 65535) as u16;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(i18n::tr("Engine config file:"));
                    ui.add(egui::TextEdit::singleline(&mut self.config).desired_width(f32::INFINITY));
                });
                ui.horizontal(|ui| {
                    ui.label(i18n::tr("Models directory:"));
                    ui.add(egui::TextEdit::singleline(&mut self.models).desired_width(f32::INFINITY));
                });

                // Tuning block.
                ui.add_space(6.0);
                ui.label(egui::RichText::new(i18n::tr("Engine parameters (global for all models)")).strong());
                ui.checkbox(&mut self.resident_experts, i18n::tr("Keep experts in RAM:"));
                ui.horizontal(|ui| {
                    ui.label(i18n::tr("Expert budget (GiB):"));
                    ui.add(egui::DragValue::new(&mut self.budget).range(0..=4096));
                });
                ui.horizontal(|ui| {
                    ui.label(i18n::tr("Prompt cache (prompts):"));
                    ui.add(egui::DragValue::new(&mut self.prompt_cache).range(0..=4096));
                });
                ui.horizontal(|ui| {
                    ui.label(i18n::tr("VRAM reserve (MiB):"));
                    ui.add(egui::DragValue::new(&mut self.vram_reserve).range(0..=1048576));
                });
                ui.horizontal(|ui| {
                    ui.label(i18n::tr("RAM reserve (MiB):"));
                    ui.add(egui::DragValue::new(&mut self.ram_reserve).range(0..=1048576));
                });

                ui.add_space(6.0);
                ui.checkbox(&mut self.skip_download, i18n::tr("Basalt already installed — don't download"));
                if !self.detected.config_found.is_empty() {
                    ui.checkbox(&mut self.apply_tuning, i18n::tr("Append engine parameters to the existing config"));
                }

                // Install progress.
                if self.installing {
                    if let Some(state) = &self.install_state {
                        if let Ok(s) = state.lock() {
                            ui.add(egui::ProgressBar::new(s.pct as f32 / 100.0).text(format!("{}%", s.pct)));
                            ui.label(&s.phase);
                        }
                    }
                }

                if !self.status.is_empty() {
                    let color = if self.status_ok {
                        egui::Color32::GREEN
                    } else {
                        egui::Color32::RED
                    };
                    ui.colored_label(color, &self.status);
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let ok_label = if self.skip_download {
                        i18n::tr("Save settings")
                    } else {
                        i18n::tr("Install the engine")
                    };
                    if ui.add_enabled(!self.installing && !self.done, egui::Button::new(ok_label)).clicked() {
                        self.on_accept();
                    }
                    if ui.button(i18n::tr("Cancel")).clicked() {
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if self.done && ui.button(i18n::tr("Close")).clicked() {
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
            });
        });
    }
}

pub fn setup_wizard_factory(shared: Shared) -> Box<dyn eframe::App> {
    Box::new(SetupWizardApp::new(shared))
}
