//! Benchmark dialog: pick a run mode, run it (live log), show parsed results and
//! the per-model run history. Mirrors `BenchDialog`. Opened per-model from the
//! Models Manager.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

use egui::Ui;

use crate::bench::{
    self, BenchPreset, BenchRecord, BenchRunResult, BenchTools,
};
use crate::i18n;
use crate::ui::Shared;

pub struct BenchApp {
    shared: Shared,
    model_name: String,
    model_path: PathBuf,
    tools: BenchTools,
    presets: Vec<BenchPreset>,
    selected: usize,
    submitter: String,

    running: bool,
    log_rx: Option<Receiver<String>>,
    result_rx: Option<Receiver<BenchRunResult>>,
    cancel: Option<Arc<AtomicBool>>,
    run_start: Option<std::time::Instant>,
    log_lines: Vec<String>,
    result: Option<BenchRunResult>,
    headline: Vec<(String, String)>,

    history: Vec<BenchRecord>,
    status: String,
    status_ok: bool,
    /// Set by the Close button; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
}

impl BenchApp {
    pub(crate) fn new(shared: Shared, model_name: String, model_path: PathBuf) -> Self {
        let cfg = shared.config();
        let tools = bench::resolve_bench_tools(&cfg, &shared.sudo);
        let presets = bench::bench_presets(&tools);
        let mut app = Self {
            shared,
            model_name,
            model_path,
            tools,
            presets,
            selected: 0,
            submitter: String::new(),
            running: false,
            log_rx: None,
            result_rx: None,
            cancel: None,
            run_start: None,
            log_lines: Vec::new(),
            result: None,
            headline: Vec::new(),
            history: Vec::new(),
            status: String::new(),
            status_ok: true,
            should_close: false,
        };
        app.reload_history();
        app
    }

    fn reload_history(&mut self) {
        let hist = bench::load_bench_history();
        self.history = hist
            .get(&self.model_name)
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| serde_json::from_value::<BenchRecord>(v.clone()).ok()).collect())
            .unwrap_or_default();
    }

    fn start_run(&mut self) {
        if self.running {
            return;
        }
        let Some(preset) = self.presets.get(self.selected) else {
            return;
        };
        if !preset.available {
            self.status = i18n::tr("This benchmark tool is not available.");
            self.status_ok = false;
            return;
        }
        let model = if self.model_path.is_file() {
            Some(self.model_path.as_path())
        } else {
            None
        };
        let argv = match bench::build_bench_command(
            preset,
            &self.tools,
            model,
            &self.submitter,
            None,
            None,
            None,
        ) {
            Ok(argv) => argv,
            Err(key) => {
                self.status = bench_error_text(&key);
                self.status_ok = false;
                return;
            }
        };

        // Run dir: <config_dir>/bench/<timestamp>.
        let ts = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        let run_dir = bench::bench_root().join(ts);
        let (log_tx, log_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_task = cancel.clone();

        let rt = self.shared.rt.clone();
        rt.spawn(async move {
            let result = bench::run_bench(argv, run_dir, cancel_task, log_tx).await;
            let _ = result_tx.send(result);
        });

        self.running = true;
        self.log_rx = Some(log_rx);
        self.result_rx = Some(result_rx);
        self.cancel = Some(cancel);
        self.run_start = Some(std::time::Instant::now());
        self.log_lines = Vec::new();
        self.result = None;
        self.headline = Vec::new();
        self.status = String::new();
    }

    fn cancel_run(&mut self) {
        if let Some(c) = &self.cancel {
            c.store(true, Ordering::Relaxed);
        }
    }

    fn poll(&mut self) {
        if let Some(rx) = &self.log_rx {
            let mut lines = Vec::new();
            while let Ok(l) = rx.try_recv() {
                lines.push(l);
            }
            if !lines.is_empty() {
                self.log_lines.extend(lines);
                // Cap the log tail.
                if self.log_lines.len() > 2000 {
                    let drop = self.log_lines.len() - 2000;
                    self.log_lines.drain(..drop);
                }
            }
        }
        if let Some(rx) = &self.result_rx {
            if let Ok(result) = rx.try_recv() {
                self.running = false;
                self.log_rx = None;
                self.result_rx = None;
                self.cancel = None;
                let preset_id = self
                    .presets
                    .get(self.selected)
                    .map(|p| p.id.clone())
                    .unwrap_or_default();
                let preset_label = self
                    .presets
                    .get(self.selected)
                    .map(|p| p.label.clone())
                    .unwrap_or_default();
                // Parse + headline.
                let parsed = bench::parse_bench_result(&preset_id, &result.text);
                self.headline = parsed
                    .json
                    .as_ref()
                    .map(|j| bench::bench_headline(j))
                    .unwrap_or_default();
                let dur = self
                    .run_start
                    .map(|t| t.elapsed().as_secs() as i64)
                    .unwrap_or(0);
                // Record in history.
                let rec = BenchRecord {
                    preset: preset_id.clone(),
                    preset_label: preset_label.clone(),
                    model: self.model_name.clone(),
                    when: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
                    dur,
                    ok: result.ok,
                    cancelled: result.cancelled,
                    code: result.code,
                    run_dir: Some(result.run_dir.to_string_lossy().into_owned()),
                };
                if !result.cancelled {
                    bench::record_bench_run(&self.model_name, &rec);
                }
                let cancelled = result.cancelled;
                let ok = result.ok;
                let code = result.code;
                self.result = Some(result);
                self.reload_history();
                self.status = if cancelled {
                    i18n::tr("Benchmark cancelled.")
                } else if ok {
                    i18n::tr("Benchmark finished.")
                } else {
                    i18n::tr_f("Benchmark failed (exit {code}).", &[("code", &code.to_string())])
                };
                self.status_ok = ok;
            }
        }
    }
}

fn bench_error_text(key: &str) -> String {
    match key {
        "bench_no_tool" => i18n::tr("Benchmark tool not found."),
        "bench_no_model" => i18n::tr("The model file is not available."),
        "bench_no_fixtures" => i18n::tr("Benchmark fixtures are missing."),
        "bench_submitter_bad" => i18n::tr("The submitter must be one word up to 40 characters."),
        _ => key.to_string(),
    }
}

impl BenchApp {
    /// Render the dialog into `ui` (host viewport or legacy window).
    pub fn render(&mut self, ui: &mut Ui) {
        // Escape closes the dialog (Qt QDialog reject parity).
        if super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }

        self.poll();
        if self.running {
            ui.ctx().request_repaint();
        }
        let mut close = false;
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading(i18n::tr_f("Benchmark · {model}", &[("model", &self.model_name)]));
                ui.add_space(4.0);

                // Preset choice.
                ui.label(egui::RichText::new(i18n::tr("Mode")).strong());
                let presets = self.presets.clone();
                let selected = self.selected;
                for (i, preset) in presets.iter().enumerate() {
                    let label = if preset.available {
                        format!("{} (~{}–{} min)", preset.label, preset.mins.0, preset.mins.1)
                    } else {
                        format!("{} (n/a)", preset.label)
                    };
                    if ui
                        .add_enabled(
                            preset.available,
                            egui::RadioButton::new(selected == i, label),
                        )
                        .clicked()
                    {
                        self.selected = i;
                    }
                    if selected == i && !preset.desc.is_empty() {
                        ui.label(egui::RichText::new(&preset.desc).small().weak());
                    }
                }

                // Submitter for community.
                if self.presets.get(self.selected).map(|p| p.id == "community").unwrap_or(false) {
                    ui.horizontal(|ui| {
                        ui.label(i18n::tr("Submitter:"));
                        ui.text_edit_singleline(&mut self.submitter);
                    });
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!self.running, egui::Button::new(i18n::tr("Run"))).clicked() {
                        self.start_run();
                    }
                    if ui.add_enabled(self.running, egui::Button::new(i18n::tr("Cancel"))).clicked() {
                        self.cancel_run();
                    }
                    if self.running {
                        ui.spinner();
                    }
                });

                if !self.status.is_empty() {
                    let color = if self.status_ok {
                        egui::Color32::GREEN
                    } else {
                        egui::Color32::RED
                    };
                    ui.colored_label(color, &self.status);
                }

                // Results headline.
                if !self.headline.is_empty() {
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(i18n::tr("Results")).strong());
                    for (k, v) in &self.headline {
                        ui.label(format!("  {k}: {v}"));
                    }
                }

                // Live log.
                ui.add_space(4.0);
                ui.label(egui::RichText::new(i18n::tr("Log")).strong());
                egui::ScrollArea::vertical()
                    .max_height(180.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for line in &self.log_lines {
                            ui.label(egui::RichText::new(line).monospace().small());
                        }
                    });

                // History.
                ui.add_space(6.0);
                ui.label(egui::RichText::new(i18n::tr("History")).strong());
                if self.history.is_empty() {
                    ui.label(egui::RichText::new(i18n::tr("No runs yet.")).small().weak());
                } else {
                    let mut delete_idx = None;
                    for (i, rec) in self.history.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let status = if rec.cancelled {
                                i18n::tr("cancelled")
                            } else if rec.ok {
                                i18n::tr("ok")
                            } else {
                                i18n::tr("failed")
                            };
                            ui.label(format!(
                                "{} · {} · {} · {}",
                                rec.preset_label,
                                rec.when,
                                bench::format_bench_elapsed(rec.dur),
                                status
                            ));
                            if ui.button(i18n::tr("Delete")).clicked() {
                                delete_idx = Some(i);
                            }
                        });
                    }
                    if let Some(i) = delete_idx {
                        if let Some(rec) = self.history.get(i) {
                            if let Some(rd) = &rec.run_dir {
                                bench::delete_bench_run(&self.model_name, rd);
                            }
                        }
                        self.reload_history();
                    }
                }

                ui.add_space(8.0);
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

