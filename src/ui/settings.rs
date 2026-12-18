//! Settings dialog: edit the core configuration fields and persist them.
//! Mirrors the main rows of the Python `SettingsDialog`.

use egui::Ui;

use crate::config::{Config, LAUNCH_MODE_COMMAND, LAUNCH_MODE_DAEMON};
use crate::i18n;
use crate::paths;
use crate::ui::Shared;

pub struct SettingsApp {
    shared: Shared,
    draft: Config,
    lang_choices: Vec<(String, String)>,
    /// Aliases of the models in the engine config (for the startup-model combo).
    model_aliases: Vec<String>,
    status: String,
    /// Set by the Cancel button; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
}

impl SettingsApp {
    pub(crate) fn new(shared: Shared) -> Self {
        let draft = shared.config();
        let lang_choices = i18n::available_languages();
        let model_aliases =
            crate::engine::basalt_config_model_aliases(&draft, &shared.sudo);
        Self {
            shared,
            draft,
            lang_choices,
            model_aliases,
            status: String::new(),
            should_close: false,
        }
    }

    fn save(&mut self) {
        {
            let mut cfg = self.shared.cfg.lock().unwrap();
            *cfg = self.draft.clone();
        }
        self.shared.save_config();
        // Apply language change immediately.
        let lang = self.draft.lang.clone();
        i18n::set_language(&lang, Some(&self.draft));
        self.status = i18n::tr("Saved");
    }
}

impl SettingsApp {
    /// Render the dialog into `ui` (host viewport or legacy window).
    pub fn render(&mut self, ui: &mut Ui) {
        let mut close = false;
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let model_aliases = self.model_aliases.clone();
                let d = &mut self.draft;

                ui.heading(i18n::tr("Settings"));
                ui.add_space(6.0);

                // --- engine / service ---
                ui.group(|ui| {
                    ui.label(egui::RichText::new(i18n::tr("Engine")).strong());
                    ui.horizontal(|ui| {
                        ui.label(i18n::tr(service_name_label()));
                        ui.text_edit_singleline(&mut d.service);
                    });
                    ui.horizontal(|ui| {
                        ui.label(i18n::tr("Launch mode:"));
                        egui::ComboBox::from_id_salt("launch_mode")
                            .selected_text(if d.launch_mode == LAUNCH_MODE_DAEMON {
                                i18n::tr(daemon_label())
                            } else {
                                i18n::tr("local command")
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut d.launch_mode, LAUNCH_MODE_DAEMON.to_string(), i18n::tr(daemon_label()));
                                ui.selectable_value(&mut d.launch_mode, LAUNCH_MODE_COMMAND.to_string(), i18n::tr("local command"));
                            });
                    });
                    ui.horizontal(|ui| {
                        ui.label(i18n::tr("Launch command:"));
                        ui.add(egui::TextEdit::singleline(&mut d.launch_command).desired_width(f32::INFINITY));
                    });
                    ui.checkbox(&mut d.autostart_on_launch, i18n::tr("Load the engine on app start:"));
                    ui.horizontal(|ui| {
                        ui.label(i18n::tr("Model at startup:"));
                        let cur = d.autostart_model.trim().to_string();
                        let selected = if cur.is_empty() {
                            i18n::tr("First in config")
                        } else if cur == "none" {
                            i18n::tr("Don't load")
                        } else {
                            cur
                        };
                        egui::ComboBox::from_id_salt("autostart_model")
                            .selected_text(selected)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut d.autostart_model, String::new(), i18n::tr("First in config"));
                                ui.selectable_value(&mut d.autostart_model, "none".to_string(), i18n::tr("Don't load"));
                                for alias in model_aliases.iter() {
                                    ui.selectable_value(&mut d.autostart_model, alias.clone(), alias.clone());
                                }
                            });
                    });
                    ui.horizontal(|ui| {
                        ui.label(i18n::tr("Models directory:"));
                        ui.add(egui::TextEdit::singleline(&mut d.models_dir).desired_width(f32::INFINITY));
                    });
                    ui.horizontal(|ui| {
                        ui.label(i18n::tr("Engine config file:"));
                        ui.add(egui::TextEdit::singleline(&mut d.basalt_config).desired_width(f32::INFINITY));
                    });
                });
                ui.add_space(6.0);

                // --- sudo ---
                ui.group(|ui| {
                    ui.label(egui::RichText::new(i18n::tr("sudo")).strong());
                    let stored = self.shared.with_config(|c| c.sudo_password_stored());
                    ui.label(if stored {
                        i18n::tr("A sudo password is stored.")
                    } else {
                        i18n::tr("No sudo password stored.")
                    });
                    ui.horizontal(|ui| {
                        if ui.button(i18n::tr("Set…")).clicked() {
                            let (tx, rx) = std::sync::mpsc::channel();
                            self.shared.open_dialog(crate::ui::DialogKind::Password(tx));
                            // Best-effort: drain the result without blocking the UI.
                            if let Ok(ok) = rx.try_recv() {
                                self.status = if ok {
                                    i18n::tr("sudo password set")
                                } else {
                                    i18n::tr("sudo password not set")
                                };
                            }
                        }
                        if ui.button(i18n::tr("Forget")).clicked() {
                            let mut cfg = self.shared.cfg.lock().unwrap();
                            cfg.sudo_pass_hash = String::new();
                            cfg.sudo_pass_salt = String::new();
                            drop(cfg);
                            self.shared.sudo.set_password("");
                            self.shared.save_config();
                            self.status = i18n::tr("sudo password forgotten");
                        }
                    });
                });
                ui.add_space(6.0);

                // --- behaviour ---
                ui.group(|ui| {
                    ui.label(egui::RichText::new(i18n::tr("Behaviour")).strong());
                    ui.horizontal(|ui| {
                        ui.label(i18n::tr("Status poll interval (ms):"));
                        let mut poll = d.poll_ms as i64;
                        if ui.add(egui::DragValue::new(&mut poll).range(500..=60000).speed(100)).changed() {
                            d.poll_ms = poll.max(500) as u64;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(i18n::tr("Initial log lines:"));
                        let mut lines = d.log_lines;
                        if ui.add(egui::DragValue::new(&mut lines).range(10..=10000).speed(10)).changed() {
                            d.log_lines = lines;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(i18n::tr("Language:"));
                        egui::ComboBox::from_id_salt("lang")
                            .selected_text(
                                self.lang_choices
                                    .iter()
                                    .find(|(c, _)| *c == d.lang)
                                    .map(|(_, n)| n.clone())
                                    .unwrap_or_else(|| d.lang.clone()),
                            )
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut d.lang, "auto".to_string(), i18n::tr("Auto (system)"));
                                for (code, name) in &self.lang_choices {
                                    if code == "en" {
                                        continue;
                                    }
                                    ui.selectable_value(&mut d.lang, code.clone(), name.clone());
                                }
                            });
                    });
                });
                ui.add_space(6.0);

                // --- icons ---
                ui.group(|ui| {
                    ui.label(egui::RichText::new(i18n::tr("Icons")).strong());
                    ui.horizontal(|ui| {
                        ui.label(i18n::tr("Tray icon style:"));
                        egui::ComboBox::from_id_salt("icon_theme")
                            .selected_text(&d.icon_theme)
                            .show_ui(ui, |ui| {
                                for theme in ["color", "light", "dark"] {
                                    ui.selectable_value(&mut d.icon_theme, theme.to_string(), theme);
                                }
                            });
                    });
                    ui.checkbox(&mut d.icon_animation, i18n::tr("Icon animation:"));
                    ui.checkbox(&mut d.show_menu_icons, i18n::tr("Show menu item icons:"));
                });
                ui.add_space(6.0);

                // --- seeding ---
                ui.group(|ui| {
                    ui.label(egui::RichText::new(i18n::tr("Seeding")).strong());
                    ui.horizontal(|ui| {
                        ui.label(i18n::tr("Seeding port:"));
                        let mut p = d.seeding_port as i64;
                        if ui.add(egui::DragValue::new(&mut p).range(1024..=65535)).changed() {
                            d.seeding_port = p.clamp(1024, 65535) as u16;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(i18n::tr("Web seed port:"));
                        let mut p = d.webseed_port as i64;
                        if ui.add(egui::DragValue::new(&mut p).range(1024..=65535)).changed() {
                            d.webseed_port = p.clamp(1024, 65535) as u16;
                        }
                    });
                    ui.checkbox(&mut d.dht_enabled, i18n::tr("Use DHT:"));
                });
                ui.add_space(8.0);

                if !self.status.is_empty() {
                    ui.colored_label(egui::Color32::GREEN, &self.status);
                }
                ui.horizontal(|ui| {
                    if ui.button(i18n::tr("Save")).clicked() {
                        self.save();
                    }
                    if ui.button(i18n::tr("Cancel")).clicked() {
                        close = true;
                    }
                });
                ui.label(egui::RichText::new(format!(
                    "{} v{} — {}",
                    paths::APP_NAME,
                    paths::APP_VERSION,
                    paths::LICENSE_NAME
                ))
                .small()
                .weak());
            });
        });
        if close {
            self.should_close = true;
        }
    }
}


/// Label for the service-name field: a systemd unit on Unix, a Windows
/// service on Windows.
fn service_name_label() -> &'static str {
    #[cfg(windows)]
    {
        "Service name:"
    }
    #[cfg(unix)]
    {
        "Systemd service name:"
    }
}

/// Label for the daemon launch mode: systemd units on Unix, Windows services
/// (SCM) on Windows.
fn daemon_label() -> &'static str {
    #[cfg(windows)]
    {
        "Windows service"
    }
    #[cfg(unix)]
    {
        "systemd service"
    }
}
