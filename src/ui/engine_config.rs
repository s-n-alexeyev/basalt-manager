//! Engine config editor: reads the engine's `basalt_config.json`, lets the user
//! edit it as JSON, validates and writes it back (privileged + backup). Also
//! warns about config entries whose model files are missing on disk. A focused
//! port of the core of the Python `EngineConfigDialog` (the in-dialog
//! translation / keys-panel polish is deferred).

use std::path::PathBuf;

use egui::Ui;
use serde_json::Value;

use crate::i18n;
use crate::ui::Shared;

pub struct EngineConfigApp {
    shared: Shared,
    cfg_path: Option<PathBuf>,
    text: String,
    load_error: String,
    missing_models: Vec<String>,
    status: String,
    status_ok: bool,
    done: bool,
    /// Set by the Close button; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
}

impl EngineConfigApp {
    pub(crate) fn new(shared: Shared) -> Self {
        let cfg = shared.config();
        let cfg_path = crate::engine::resolve_basalt_config_path(&cfg, &shared.sudo);
        let mut app = Self {
            shared,
            cfg_path: cfg_path.clone(),
            text: String::new(),
            load_error: String::new(),
            missing_models: Vec::new(),
            status: String::new(),
            status_ok: true,
            done: false,
            should_close: false,
        };
        app.load();
        app
    }

    fn load(&mut self) {
        let Some(path) = self.cfg_path.clone() else {
            self.load_error = i18n::tr("Engine config file was not found.");
            return;
        };
        let (raw, err) = self.shared.sudo.read_text_file(&path);
        if !err.is_empty() && raw.trim().is_empty() {
            self.load_error = err;
            return;
        }
        self.text = raw;
        self.check_models();
    }

    /// Warn about `models` entries whose file is missing on disk.
    fn check_models(&mut self) {
        self.missing_models.clear();
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&self.text) else {
            return;
        };
        let Some(Value::Array(models)) = obj.get("models") else {
            return;
        };
        for entry in models {
            let model = match entry {
                Value::Object(o) => o.get("model").and_then(|v| v.as_str()).unwrap_or(""),
                Value::String(s) => s.as_str(),
                _ => "",
            };
            let model = model.trim();
            if model.is_empty() {
                continue;
            }
            let p = crate::util::expanduser(model);
            if !p.is_file() {
                self.missing_models.push(model.to_string());
            }
        }
    }

    fn save(&mut self) {
        let Some(path) = self.cfg_path.clone() else {
            self.status = i18n::tr("Engine config file was not found.");
            self.status_ok = false;
            return;
        };
        // Validate JSON.
        if serde_json::from_str::<Value>(&self.text).is_err() {
            self.status = i18n::tr("Invalid JSON — fix the errors before saving.");
            self.status_ok = false;
            return;
        }
        // Ensure a trailing newline, then write (privileged + backup).
        let mut text = self.text.clone();
        if !text.ends_with('\n') {
            text.push('\n');
        }
        let err = self.shared.sudo.write_text_file(&path, &text);
        if err.is_empty() {
            self.status = i18n::tr("Engine config saved.");
            self.status_ok = true;
            self.done = true;
            self.check_models();
        } else {
            self.status = i18n::tr_f("Save failed: {err}", &[("err", &err)]);
            self.status_ok = false;
        }
    }
}

impl EngineConfigApp {
    /// Render the dialog into `ui` (host viewport or legacy window).
    pub fn render(&mut self, ui: &mut Ui) {
        // Ctrl+S saves (the original's save shortcut).
        if ui.input(|i| i.key_pressed(egui::Key::S) && i.modifiers.ctrl) {
            self.save();
        }

        // Escape closes the dialog (Qt QDialog reject parity).
        if super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }

        let mut close = false;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading(i18n::tr("Engine config"));
            if let Some(p) = &self.cfg_path {
                ui.label(egui::RichText::new(p.to_string_lossy()).small().weak());
            }
            if !self.load_error.is_empty() {
                ui.colored_label(egui::Color32::RED, &self.load_error);
            }
            if !self.missing_models.is_empty() {
                ui.colored_label(
                    egui::Color32::from_rgb(200, 160, 40),
                    i18n::tr_f("Missing model files: {names}", &[("names", &self.missing_models.join(", "))]),
                );
            }
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .max_height(ui.available_height() - 90.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.text)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY),
                    );
                });
            if !self.status.is_empty() {
                let color = if self.status_ok {
                    egui::Color32::GREEN
                } else {
                    egui::Color32::RED
                };
                ui.colored_label(color, &self.status);
            }
            ui.horizontal(|ui| {
                if ui.button(i18n::tr("Save")).clicked() {
                    self.save();
                }
                if ui.button(i18n::tr("Reload")).clicked() {
                    self.load();
                    self.status = String::new();
                }
                if ui.button(i18n::tr("Close")).clicked() {
                    close = true;
                }
            });
        });
        if close {
            self.should_close = true;
        }
    }
}

