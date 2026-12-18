//! Engine config editor: reads the engine's `basalt_config.json`, lets the user
//! edit it as JSON, validates and writes it back (privileged + backup). Also
//! warns about config entries whose model files are missing on disk. A focused
//! port of the core of the Python `EngineConfigDialog` (the in-dialog
//! translation / keys-panel polish is deferred).

use std::path::PathBuf;
use std::sync::mpsc;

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
    /// "Launch keys" side panel (original's `_build_keys_panel`).
    keys_visible: bool,
    keys_filter: String,
    keys: Vec<(String, String)>,
    keys_rx: Option<mpsc::Receiver<Vec<(String, String)>>>,
    /// JSON validation status (original's `_validate_json`).
    json_err: Option<(u64, u64, String)>,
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
            keys_visible: false,
            keys_filter: String::new(),
            keys: Vec::new(),
            keys_rx: None,
            json_err: None,
            should_close: false,
        };
        app.load();
        app.load_keys();
        app
    }

    /// Fetch `<engine> --help` and parse the launch keys (original's
    /// `fetch_engine_help_text` + `parse_engine_cli_help`).
    fn load_keys(&mut self) {
        if self.keys_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.keys_rx = Some(rx);
        let service = self.shared.with_config(|c| c.service.clone());
        let (exec_path, work_dir) =
            crate::service::resolve_engine_target(&service, &self.shared.sudo);
        let bin = exec_path.or_else(|| work_dir.map(|wd| wd.join("basalt")));
        std::thread::spawn(move || {
            let Some(bin) = bin else { return };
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

        // Launch keys worker result.
        if let Some(rx) = self.keys_rx.as_ref() {
            if let Ok(keys) = rx.try_recv() {
                self.keys = keys;
                self.keys_rx = None;
            }
        }
        // JSON validation (original's `_validate_json`).
        self.json_err = match serde_json::from_str::<Value>(&self.text) {
            Ok(_) => None,
            Err(e) => Some((e.line() as u64, e.column() as u64, e.to_string())),
        };

        let mut close = false;
        if self.keys_visible {
            egui::Panel::right("config_keys")
                .default_size(320.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(i18n::tr("Launch keys")).strong());
                        if ui.button(i18n::tr("Hide")).clicked() {
                            self.keys_visible = false;
                        }
                    });
                    ui.add(
                        egui::TextEdit::singleline(&mut self.keys_filter)
                            .hint_text(i18n::tr("Filter keys…")),
                    );
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        let fl = self.keys_filter.to_lowercase();
                        for (key, desc) in self.keys.clone() {
                            if !fl.is_empty() && !key.to_lowercase().contains(&fl) {
                                continue;
                            }
                            ui.add_space(2.0);
                            ui.label(egui::RichText::new(key).monospace().strong());
                            for line in desc.split('\n') {
                                ui.label(egui::RichText::new(line).small().weak());
                            }
                        }
                    });
                });
        }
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
            if let Some((line, col, reason)) = &self.json_err {
                ui.colored_label(
                    egui::Color32::from_rgb(242, 139, 130),
                    i18n::tr_f(
                        "Invalid JSON at line {line}, column {col}: {reason}",
                        &[
                            ("line", &line.to_string()),
                            ("col", &col.to_string()),
                            ("reason", reason),
                        ],
                    ),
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
                if ui.button(i18n::tr("Launch keys")).clicked() {
                    self.keys_visible = !self.keys_visible;
                }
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


/// CLI flag token test (original `_cli_token_is_flag`).
fn cli_token_is_flag(tok: &str) -> bool {
    tok.starts_with("--") && tok.len() > 2 && tok[2..].chars().next().map(|c| c.is_alphanumeric()).unwrap_or(false)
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
    if tok.chars().count() == 1 && tok.chars().next().map(|c| c.is_alphabetic() && c.is_uppercase()).unwrap_or(false) {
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
            // Tokens with spans for the gap rule.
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
    use super::parse_cli_help;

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
}
