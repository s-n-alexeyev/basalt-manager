//! Launch-parameters form for a model. Mirrors `ModelParamsForm`: editable
//! startup parameters prefilled from the hardware/architecture suggestion
//! (`suggest_model_entry`); on save the params are written into the engine
//! config entry via `register_model_in_config`.

use std::path::PathBuf;

use egui::Ui;
use serde_json::{Map, Value};

use crate::gguf;
use crate::i18n;
use crate::model_config;
use crate::ui::Shared;

/// Context-length steps (mirrors CTX_STEPS).
const CTX_STEPS: [i64; 8] = [4096, 8192, 16384, 32768, 65536, 131072, 262144, 1048576];

/// A combo box: display options + parallel actual values (None = skip / engine
/// default) + selected index + enabled flag.
struct Combo {
    options: Vec<String>,
    values: Vec<Option<Value>>,
    sel: usize,
    enabled: bool,
}

impl Combo {
    fn new(
        options: Vec<String>,
        values: Vec<Option<Value>>,
        initial: Option<&Value>,
        enabled: bool,
    ) -> Self {
        let sel = match initial {
            Some(iv) => values
                .iter()
                .position(|v| v.as_ref() == Some(iv))
                .unwrap_or(0),
            None => 0,
        };
        Self {
            options,
            values,
            sel,
            enabled,
        }
    }
    fn selected_value(&self) -> Option<Value> {
        if !self.enabled {
            return None;
        }
        self.values.get(self.sel).and_then(|v| v.clone())
    }
}

fn render_combo(ui: &mut Ui, id: &str, label: String, combo: &mut Combo) {
    ui.horizontal(|ui| {
        ui.label(label);
        if combo.enabled {
            let opts = combo.options.clone();
            let sel_text = opts.get(combo.sel).cloned().unwrap_or_default();
            egui::ComboBox::from_id_salt(id)
                .selected_text(sel_text)
                .show_ui(ui, |ui| {
                    for (i, opt) in opts.iter().enumerate() {
                        ui.selectable_value(&mut combo.sel, i, opt);
                    }
                });
        } else {
            let cur = combo.options.get(combo.sel).cloned().unwrap_or_default();
            ui.label(egui::RichText::new(cur).weak());
        }
    });
}

fn str_val(s: &str) -> Option<Value> {
    if s.is_empty() {
        None
    } else {
        Some(Value::from(s))
    }
}

pub struct ModelParamsApp {
    shared: Shared,
    model_name: String,
    model_path: PathBuf,
    models_dir: PathBuf,
    service: String,

    alias: String,
    kv: Combo,
    ctx: Combo,
    gpu: String,
    mode: Combo,
    vision: Combo,
    vram_reserve: i64,
    reserve_touched: bool,
    spec: Combo,
    suffix: Combo,
    prior: Combo,
    tail: Combo,

    hints: Vec<String>,
    status: String,
    done: bool,
    /// Set by the Close button; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
}

impl ModelParamsApp {
    pub(crate) fn new(shared: Shared, model_path: PathBuf) -> Self {
        let cfg = shared.config();
        let models_dir = {
            let d = cfg.models_dir.trim();
            if d.is_empty() {
                crate::paths::default_models_dir()
            } else {
                crate::util::expanduser(d)
            }
        };
        let service = if cfg.service.trim().is_empty() {
            crate::paths::DEFAULT_SERVICE.to_string()
        } else {
            cfg.service.trim().to_string()
        };
        let model_name = model_path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();

        // Pack meta -> summary -> arch, hardware, suggestion.
        let meta = gguf::read_basalt_pack_meta(&model_path);
        let summary = gguf::gguf_summary(&meta);
        let hw = gguf::ensure_hardware();
        let pack_size = std::fs::metadata(&model_path)
            .map(|m| m.len() as i64)
            .unwrap_or(0);
        let arch = summary.arch.clone();
        let known = gguf::arch_known(&arch);
        let initial = gguf::suggest_model_entry(&arch, &summary, &hw, pack_size);

        // Suggested alias (de-dup against existing config aliases).
        let cfg_path = crate::engine::resolve_basalt_config_path(&cfg, &shared.sudo);
        let existing_aliases: Vec<String> = match cfg_path.as_deref() {
            Some(p) => {
                let data = crate::engine::read_basalt_config_file(Some(p));
                data.get("models")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|e| {
                                e.get("alias").and_then(|v| v.as_str()).map(str::to_string)
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }
            None => Vec::new(),
        };
        let alias = model_config::suggest_model_alias(&model_path, &existing_aliases);

        let get = |k: &str| initial.get(k);
        let get_i64 = |k: &str| initial.get(k).and_then(|v| v.as_i64());

        // kv options from arch spec.
        let kv_opts = gguf::arch_kv_options(&arch);
        let kv_values: Vec<Option<Value>> = kv_opts
            .iter()
            .map(|s| Some(Value::from(s.clone())))
            .collect();
        let kv = Combo::new(kv_opts, kv_values, get("kv"), known);

        // context steps up to the cap.
        let cap = if known {
            262144
        } else {
            if summary.context > 0 {
                summary.context as i64
            } else {
                1048576
            }
        };
        let mut ctx_steps: Vec<i64> = CTX_STEPS.iter().cloned().filter(|s| *s <= cap).collect();
        if ctx_steps.is_empty() {
            ctx_steps = vec![cap];
        }
        let ctx_opts: Vec<String> = ctx_steps.iter().map(|s| s.to_string()).collect();
        let ctx_values: Vec<Option<Value>> =
            ctx_steps.iter().map(|s| Some(Value::from(*s))).collect();
        let ctx = Combo::new(ctx_opts, ctx_values, get("max-context"), true);

        let mode = Combo::new(
            vec![
                "(default)".into(),
                "peer".into(),
                "split".into(),
                "pool".into(),
            ],
            vec![None, str_val("peer"), str_val("split"), str_val("pool")],
            get("gpu-mode"),
            known,
        );
        let vision = Combo::new(
            vec![
                "(default)".into(),
                "dynamic".into(),
                "cpu".into(),
                "off".into(),
            ],
            vec![None, str_val("dynamic"), str_val("cpu"), str_val("off")],
            get("vision"),
            known,
        );
        let spec_opts: Vec<String> = std::iter::once("Engine default".to_string())
            .chain((0..=8).map(|i| i.to_string()))
            .collect();
        let spec_values: Vec<Option<Value>> = std::iter::once(None)
            .chain((0..=8).map(|i| Some(Value::from(i))))
            .collect();
        let spec = Combo::new(spec_opts.clone(), spec_values.clone(), get("spec"), known);
        let suffix = Combo::new(spec_opts, spec_values, get("suffix-draft"), known);

        let prior_opts: Vec<String> = vec![
            "Engine default".into(),
            "true".into(),
            "0.5".into(),
            "1".into(),
            "2".into(),
        ];
        let prior_values: Vec<Option<Value>> = vec![
            None,
            Some(Value::from(true)),
            Some(Value::from(0.5)),
            Some(Value::from(1)),
            Some(Value::from(2)),
        ];
        let prior = Combo::new(prior_opts, prior_values, get("route-prior"), known);
        let tail_opts: Vec<String> = vec![
            "Engine default".into(),
            "true".into(),
            "1".into(),
            "2".into(),
            "3".into(),
        ];
        let tail_values: Vec<Option<Value>> = vec![
            None,
            Some(Value::from(true)),
            Some(Value::from(1)),
            Some(Value::from(2)),
            Some(Value::from(3)),
        ];
        let tail = Combo::new(tail_opts, tail_values, get("route-tail-skip"), known);

        let gpu = get("gpu")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let vram_reserve = get_i64("vram-reserve-mib").unwrap_or(500);
        let reserve_touched = get("vram-reserve-mib").is_some();

        // Hints.
        let profile = gguf::hardware_profile(&hw);
        let mut hints = Vec::new();
        if profile.low_vram {
            hints.push(i18n::tr(
                "Low-VRAM card: a smaller KV cache and context were chosen.",
            ));
        }
        if !known {
            hints.push(i18n::tr(
                "Unknown architecture: only safe fields are set — the engine applies its defaults.",
            ));
        }

        Self {
            shared,
            model_name,
            model_path,
            models_dir,
            service,
            alias,
            kv,
            ctx,
            gpu,
            mode,
            vision,
            vram_reserve,
            reserve_touched,
            spec,
            suffix,
            prior,
            tail,
            hints,
            status: String::new(),
            done: false,
            should_close: false,
        }
    }

    fn values(&self) -> Map<String, Value> {
        let mut out = Map::new();
        if let Some(v) = self.kv.selected_value() {
            out.insert("kv".into(), v);
        }
        if let Some(v) = self.ctx.selected_value() {
            out.insert("max-context".into(), v);
        }
        if !self.gpu.trim().is_empty() {
            out.insert("gpu".into(), Value::from(self.gpu.trim()));
        }
        if let Some(v) = self.mode.selected_value() {
            out.insert("gpu-mode".into(), v);
        }
        if let Some(v) = self.vision.selected_value() {
            out.insert("vision".into(), v);
        }
        if self.reserve_touched {
            out.insert("vram-reserve-mib".into(), Value::from(self.vram_reserve));
        }
        if let Some(v) = self.spec.selected_value() {
            out.insert("spec".into(), v);
        }
        if let Some(v) = self.suffix.selected_value() {
            out.insert("suffix-draft".into(), v);
        }
        if let Some(v) = self.prior.selected_value() {
            out.insert("route-prior".into(), v);
        }
        if let Some(v) = self.tail.selected_value() {
            out.insert("route-tail-skip".into(), v);
        }
        out
    }

    fn save(&mut self) {
        let cfg = self.shared.config();
        let params = self.values();
        match model_config::register_model_in_config(
            &self.model_path,
            &self.models_dir,
            &self.service,
            &cfg,
            &self.alias,
            &self.shared.sudo,
            Some(&params),
        ) {
            Ok((cfg_path, alias)) => {
                self.status = i18n::tr_f(
                    "Registered {name} as {alias} in {cfg}",
                    &[
                        ("name", &self.model_name),
                        ("alias", &alias),
                        ("cfg", &cfg_path),
                    ],
                );
                self.done = true;
            }
            Err(e) => {
                self.status = i18n::tr_f("Register failed: {err}", &[("err", &e)]);
            }
        }
    }
}

impl ModelParamsApp {
    /// Render the dialog into `ui` (host viewport or legacy window).
    pub fn render(&mut self, ui: &mut Ui) {
        // Escape closes the dialog (Qt QDialog reject parity).
        if super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }

        let mut close = false;
        egui::CentralPanel::no_frame().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading(i18n::tr_f("Launch parameters — {name}", &[("name", &self.model_name)]));
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(i18n::tr(
                        "Chosen from this machine and the pack's architecture. Everything is editable; the engine applies its own limits.",
                    ))
                    .small()
                    .weak(),
                );
                ui.add_space(6.0);

                // Alias.
                ui.horizontal(|ui| {
                    ui.label(i18n::tr("Alias:"));
                    ui.text_edit_singleline(&mut self.alias);
                });

                render_combo(ui, "kv", i18n::tr("KV cache (kv)"), &mut self.kv);
                render_combo(ui, "ctx", i18n::tr("Max context (max-context)"), &mut self.ctx);
                ui.horizontal(|ui| {
                    ui.label(i18n::tr("GPUs (gpu)"));
                    ui.text_edit_singleline(&mut self.gpu);
                });
                render_combo(ui, "mode", i18n::tr("GPU mode"), &mut self.mode);
                render_combo(ui, "vision", i18n::tr("Vision"), &mut self.vision);
                ui.horizontal(|ui| {
                    ui.label(i18n::tr("VRAM reserve, MiB"));
                    let mut v = self.vram_reserve;
                    if ui
                        .add(egui::DragValue::new(&mut v).range(64..=16384).speed(128))
                        .changed()
                    {
                        self.vram_reserve = v;
                        self.reserve_touched = true;
                    }
                });
                render_combo(ui, "spec", i18n::tr("Spec windows (spec)"), &mut self.spec);
                render_combo(ui, "suffix", i18n::tr("Suffix draft (suffix-draft)"), &mut self.suffix);
                render_combo(ui, "prior", i18n::tr("Route prior (route-prior)"), &mut self.prior);
                render_combo(ui, "tail", i18n::tr("Route tail skip (route-tail-skip)"), &mut self.tail);

                if !self.hints.is_empty() {
                    ui.add_space(4.0);
                    ui.colored_label(
                        egui::Color32::from_rgb(200, 160, 40),
                        self.hints.join(" · "),
                    );
                }
                if !self.status.is_empty() {
                    ui.add_space(4.0);
                    let color = if self.done {
                        egui::Color32::GREEN
                    } else {
                        egui::Color32::RED
                    };
                    ui.colored_label(color, &self.status);
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(i18n::tr("Save")).clicked() {
                        self.save();
                    }
                    if ui.button(i18n::tr("Close")).clicked() {
                        close = true;
                    }
                });
            });
        });
        if close {
            self.should_close = true;
        }
    }
}
