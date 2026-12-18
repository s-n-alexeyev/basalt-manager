//! Settings dialog — parity with the Python original's `SettingsDialog`:
//! one flat form (QFormLayout) with the original's rows in the original
//! order, its labels/tooltips and Save/Cancel + "Engine setup wizard…"
//! buttons; fixed 520-px column like the original.

use egui::Ui;

use crate::config::{Config, LAUNCH_MODE_COMMAND, LAUNCH_MODE_DAEMON};
use crate::i18n;
use crate::ui::{DialogKind, Shared};

/// Which field a pending file-picker result should fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerTarget {
    ModelsDir,
    Config,
    Locales,
}

pub struct SettingsApp {
    shared: Shared,
    draft: Config,
    lang_choices: Vec<(String, String)>,
    /// Aliases of the models in the engine config (for the startup-model combo).
    model_aliases: Vec<String>,
    status: String,
    /// Pending file-picker result channel + what it fills.
    picker: Option<(PickerTarget, std::sync::mpsc::Receiver<String>)>,
    /// Last content-fit window size we requested (auto-size throttle).
    desired_w: f32,
    desired_h: f32,
    /// Last measured grid extent (diagnostics/auto-size).
    grid_size: egui::Vec2,
    /// Uniform field width (content-driven, see `new`).
    field_w: f32,
    /// Set by the Cancel button; the host closes the viewport.
    pub should_close: bool,
}

impl SettingsApp {
    pub(crate) fn new(shared: Shared) -> Self {
        let draft = shared.config();
        let lang_choices = i18n::available_languages();
        let model_aliases =
            crate::engine::basalt_config_model_aliases(&draft, &shared.sudo);
        // Uniform field width: the widest field content plus padding,
        // clamped — the form stays compact for short values and grows when
        // the text is longer (the window follows the measured grid).
        let mctx = egui::Context::default();
        // Warm the font atlas: the first layout pass on a fresh context can
        // report degenerate widths before the font files are loaded.
        let _ = mctx.fonts_mut(|f| {
            f.layout_no_wrap("warm".to_owned(), egui::FontId::proportional(14.0), egui::Color32::WHITE)
        });
        let mut content_w = 0.0f32;
        for txt in [
            draft.service.clone(),
            draft.launch_command.clone(),
            draft.models_dir.clone(),
            draft.basalt_config.clone(),
            draft.locales_dir.clone(),
            i18n::tr("Built into the executable"),
        ] {
            let w = mctx.fonts_mut(|f| {
                f.layout_no_wrap(txt, egui::FontId::proportional(14.0), egui::Color32::WHITE)
                    .size()
                    .x
            });
            content_w = content_w.max(w);
        }
        let field_w = (content_w + 28.0).clamp(240.0, 420.0);
        let mut app = Self {
            shared,
            draft,
            lang_choices,
            model_aliases,
            status: String::new(),
            picker: None,
            desired_w: 0.0,
            desired_h: 0.0,
            grid_size: egui::Vec2::ZERO,
            field_w,
            should_close: false,
        };
        // Headless measure pass: the window is created at the content-fit size
        // (runtime resizing is impossible on Wayland), so measure once here.
        let ctx = egui::Context::default();
        // Wide headless viewport: the grid must measure unconstrained column
        // ideals (the default headless width squeezes the field column).
        let mut input = egui::RawInput::default();
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(4000.0, 3000.0),
                )),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        out.textures_delta.clear();
        app
    }

    /// Content-fit window size measured by the headless pass.
    pub fn auto_size(&self) -> [f32; 2] {
        [self.desired_w.max(480.0), self.desired_h.max(320.0)]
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

    /// Drain a picker result (if the picker sent one).
    fn drain_picker(&mut self) {
        if let Some((target, rx)) = self.picker.take() {
            if let Ok(path) = rx.try_recv() {
                match target {
                    PickerTarget::ModelsDir => self.draft.models_dir = path,
                    PickerTarget::Config => self.draft.basalt_config = path,
                    PickerTarget::Locales => self.draft.locales_dir = path,
                }
            } else {
                self.picker = Some((target, rx));
            }
        }
    }
}

impl SettingsApp {
    /// Render the dialog into `ui` (host viewport).
    pub fn render(&mut self, ui: &mut Ui) {
        // Escape closes the dialog (Qt QDialog reject parity).
        if super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }

        self.drain_picker();
        let mut close = false;
        let mut grid_size = egui::Vec2::ZERO;
        let bar_ir = egui::Panel::bottom("settings_bar").show(ui, |ui| {
            // Fixed bottom bar (always visible, outside the scroll area):
            // wizard left, Save/Cancel right — like the original's button row.
            ui.add_space(6.0);
            ui.horizontal(|ui| {
            if super::glyph_button(&self.shared, ui, "wand", i18n::tr("Engine setup wizard…"), true)
                .on_hover_text(i18n::tr(
                    "Re-run the setup wizard: engine directory, launch mode, config file, models directory and global engine parameters.",
                ))
                .clicked()
            {
                self.shared.open_dialog(DialogKind::SetupWizard);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                if super::glyph_button(&self.shared, ui, "cancel", i18n::tr("Cancel"), true).clicked() {
                    close = true;
                }
                if super::glyph_button(&self.shared, ui, "save", i18n::tr("Save"), true).clicked() {
                    self.save();
                }
            });
            });
            if !self.status.is_empty() {
                ui.colored_label(egui::Color32::GREEN, &self.status);
            }
        });
        egui::CentralPanel::default()
            .frame(egui::Frame::new().inner_margin(12.0))
            .show(ui, |ui| {
            {
                let model_aliases = self.model_aliases.clone();
                let d = &mut self.draft;

                let grid_ir = egui::Grid::new("settings_form")
                    .num_columns(2)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        // 1. service name
                        row_label(ui, service_name_label(), None);
                        ui.add(
                            egui::TextEdit::singleline(&mut d.service)
                                .desired_width(self.field_w),
                        );
                        ui.end_row();

                        // 2. sudo password
                        row_label(ui, i18n::tr("sudo password:"), None);
                        ui.horizontal(|ui| {
                            let stored = self.shared.with_config(|c| c.sudo_password_stored());
                            ui.label(if stored {
                                i18n::tr("A sudo password is stored.")
                            } else {
                                i18n::tr("No sudo password stored.")
                            });
                            if ui.button(i18n::tr("Set…")).clicked() {
                                let (tx, rx) = std::sync::mpsc::channel();
                                self.shared
                                    .open_dialog(DialogKind::Password(tx));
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
                        ui.end_row();

                        // 3. launch mode
                        row_label(ui, i18n::tr("Launch mode:"), None);
                        combo(
                            ui,
                            self.field_w,
                            "launch_mode",
                            if d.launch_mode == LAUNCH_MODE_DAEMON {
                                daemon_label()
                            } else {
                                "local command"
                            },
                            |ui| {
                                ui.selectable_value(
                                    &mut d.launch_mode,
                                    LAUNCH_MODE_DAEMON.to_string(),
                                    i18n::tr(daemon_label()),
                                );
                                ui.selectable_value(
                                    &mut d.launch_mode,
                                    LAUNCH_MODE_COMMAND.to_string(),
                                    i18n::tr("local command"),
                                );
                            },
                        );
                        ui.end_row();

                        // 4. launch command (enabled in command mode only)
                        row_label(ui, i18n::tr("Launch command:"), None);
                        ui.add_enabled_ui(d.launch_mode == LAUNCH_MODE_COMMAND, |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut d.launch_command)
                                    .desired_width(self.field_w),
                            );
                        });
                        ui.end_row();

                        // 5. load engine on start
                        row_label(ui, i18n::tr("Load the engine on app start:"), None);
                        field_cell(ui, self.field_w, |ui| {
                            ui.checkbox(&mut d.autostart_on_launch, "");
                        });
                        ui.end_row();

                        // 6. model at startup
                        row_label(ui, i18n::tr("Model at startup:"), None);
                        combo(
                            ui,
                            self.field_w,
                            "autostart_model",
                            {
                                let cur = d.autostart_model.trim();
                                if cur.is_empty() {
                                    i18n::tr("First in config")
                                } else if cur == "none" {
                                    i18n::tr("Don't load")
                                } else {
                                    cur.to_string()
                                }
                            },
                            |ui| {
                                ui.selectable_value(
                                    &mut d.autostart_model,
                                    String::new(),
                                    i18n::tr("First in config"),
                                );
                                ui.selectable_value(
                                    &mut d.autostart_model,
                                    "none".to_string(),
                                    i18n::tr("Don't load"),
                                );
                                for alias in model_aliases.iter() {
                                    ui.selectable_value(
                                        &mut d.autostart_model,
                                        alias.clone(),
                                        alias.clone(),
                                    );
                                }
                            },
                        );
                        ui.end_row();

                        // 7. models directory (+ browse)
                        row_label(ui, i18n::tr("Models directory:"), None);
                        let initial = d.models_dir.clone();
                        path_row(
                            ui,
                            self.field_w,
                            &mut d.models_dir,
                            &self.shared,
                            PickerTarget::ModelsDir,
                            true,
                            i18n::tr("Models directory:").as_str(),
                            initial,
                            &mut self.picker,
                        );
                        ui.end_row();

                        // 8. engine config file (+ browse)
                        row_label(ui, i18n::tr("Engine config file:"), None);
                        let initial = d.basalt_config.clone();
                        path_row(
                            ui,
                            self.field_w,
                            &mut d.basalt_config,
                            &self.shared,
                            PickerTarget::Config,
                            false,
                            i18n::tr("Engine config file:").as_str(),
                            initial,
                            &mut self.picker,
                        );
                        ui.end_row();

                        // 9. poll interval
                        row_label(
                            ui,
                            i18n::tr("Status poll interval (ms):"),
                            None,
                        );
                        {
                            let mut poll = d.poll_ms as i64;
                            if ui
                                .add(
                                    egui::DragValue::new(&mut poll)
                                        .range(500..=60000)
                                        .speed(100)
                                        .min_size(egui::vec2(self.field_w, 0.0)),
                                )
                                .changed()
                            {
                                d.poll_ms = poll.max(500) as u64;
                            }
                        }
                        ui.end_row();

                        // 10. initial log lines
                        row_label(ui, i18n::tr("Initial log lines:"), None);
                        spin(ui, self.field_w, &mut d.log_lines, 10, 10000, 10);
                        ui.end_row();

                        // 11-13. ports
                        row_label(ui, i18n::tr("Seeding port:"), None);
                        spin_u16(ui, self.field_w, &mut d.seeding_port, 1024);
                        ui.end_row();
                        row_label(ui, i18n::tr("Web seed port:"), None);
                        spin_u16(ui, self.field_w, &mut d.webseed_port, 1024);
                        ui.end_row();
                        row_label(
                            ui,
                            i18n::tr("Advertised external port:"),
                            None,
                        );
                        spin_u16(ui, self.field_w, &mut d.external_port, 0);
                        ui.end_row();

                        // 14. DHT
                        row_label(ui, i18n::tr("Use DHT:"), None);
                        field_cell(ui, self.field_w, |ui| {
                            ui.checkbox(&mut d.dht_enabled, "");
                        });
                        ui.end_row();

                        // 15. tray icon style
                        row_label(ui, i18n::tr("Tray icon style:"), None);
                        combo(
                            ui,
                            self.field_w,
                            "icon_theme",
                            i18n::tr(match d.icon_theme.as_str() {
                                "dark" => "Dark theme",
                                "light" => "Light theme",
                                _ => "Color",
                            }),
                            |ui| {
                                ui.selectable_value(
                                    &mut d.icon_theme,
                                    "color".to_string(),
                                    i18n::tr("Color"),
                                );
                                ui.selectable_value(
                                    &mut d.icon_theme,
                                    "dark".to_string(),
                                    i18n::tr("Dark theme"),
                                );
                                ui.selectable_value(
                                    &mut d.icon_theme,
                                    "light".to_string(),
                                    i18n::tr("Light theme"),
                                );
                            },
                        );
                        ui.end_row();

                        // 16-17. icon animation / menu icons
                        row_label(ui, i18n::tr("Icon animation:"), None);
                        field_cell(ui, self.field_w, |ui| {
                            ui.checkbox(&mut d.icon_animation, "");
                        });
                        ui.end_row();
                        row_label(ui, i18n::tr("Show menu item icons:"), None);
                        field_cell(ui, self.field_w, |ui| {
                            ui.checkbox(&mut d.show_menu_icons, "");
                        });
                        ui.end_row();

                        // 18-19. tray click behaviour
                        row_label(ui, i18n::tr("Left mouse button click:"), None);
                        click_combo(ui, self.field_w, "click_left", &mut d.click_left);
                        ui.end_row();
                        row_label(ui, i18n::tr("Middle mouse button click:"), None);
                        click_combo(ui, self.field_w, "click_middle", &mut d.click_middle);
                        ui.end_row();

                        // 20. basalt update interval
                        row_label(
                            ui,
                            i18n::tr("Basalt update:"),
                            Some(i18n::tr(
                                "How often the app checks for a newer engine version (Never disables all checks).",
                            )),
                        );
                        combo(
                            ui,
                            self.field_w,
                            "update_interval",
                            i18n::tr(update_interval_label(d.update_check_interval_h)),
                            |ui| {
                                for hours in [0i64, 6, 12, 24, 72, 168] {
                                    ui.selectable_value(
                                        &mut d.update_check_interval_h,
                                        hours,
                                        i18n::tr(update_interval_label(hours)),
                                    );
                                }
                            },
                        );
                        ui.end_row();

                        // 21. keep old versions
                        row_label(
                            ui,
                            i18n::tr("Keep old versions:"),
                            Some(i18n::tr(
                                "How many copies of the previous model version to keep after an update (0 = keep none, saves disk space)",
                            )),
                        );
                        combo(
                            ui,
                            self.field_w,
                            "keep_prev",
                            i18n::tr(keep_prev_label(d.keep_prev_versions)),
                            |ui| {
                                ui.selectable_value(
                                    &mut d.keep_prev_versions,
                                    0,
                                    i18n::tr("None (no backups)"),
                                );
                                ui.selectable_value(
                                    &mut d.keep_prev_versions,
                                    1,
                                    i18n::tr("Last version (1)"),
                                );
                                ui.selectable_value(
                                    &mut d.keep_prev_versions,
                                    2,
                                    i18n::tr("Last 2 versions"),
                                );
                            },
                        );
                        ui.end_row();

                        // 22. interface language (applied immediately)
                        row_label(ui, i18n::tr("Interface language:"), None);
                        let lang_before = d.lang.clone();
                        combo(
                            ui,
                            self.field_w,
                            "lang",
                            self.lang_choices
                                .iter()
                                .find(|(c, _)| *c == d.lang)
                                .map(|(_, n)| n.clone())
                                .unwrap_or_else(|| {
                                    if d.lang == "auto" {
                                        i18n::tr("Auto-detect")
                                    } else {
                                        d.lang.clone()
                                    }
                                }),
                            |ui| {
                                ui.selectable_value(
                                    &mut d.lang,
                                    "auto".to_string(),
                                    i18n::tr("Auto-detect"),
                                );
                                for (code, name) in &self.lang_choices {
                                    if code == "en" {
                                        continue;
                                    }
                                    ui.selectable_value(&mut d.lang, code.clone(), name.clone());
                                }
                            },
                        );
                        if d.lang != lang_before {
                            // The original retranslates immediately on change.
                            i18n::set_language(&d.lang.clone(), None);
                        }
                        ui.end_row();

                        // 23. translations folder (+ browse)
                        row_label(
                            ui,
                            i18n::tr("Translations folder:"),
                            Some(i18n::tr(
                                "If set, <lang>.json files from this folder override built-in translations key by key (edit a language without rebuilding); invalid files are ignored. Env BASALT_LOCALES takes priority.",
                            )),
                        );
                        let initial = d.locales_dir.clone();
                        path_row_hint(
                            ui,
                            self.field_w,
                            &mut d.locales_dir,
                            i18n::tr("Built into the executable").as_str(),
                            &self.shared,
                            PickerTarget::Locales,
                            true,
                            i18n::tr("Translations folder:").as_str(),
                            initial,
                            &mut self.picker,
                        );
                        ui.end_row();
                    });
                grid_size = grid_ir.response.rect.size();
            }
        });
        // Content-fit size (measured per language; the window is created at
        // this size — runtime resizing is impossible on Wayland).
        self.grid_size = grid_size;
        self.desired_w = (grid_size.x + 24.0).max(480.0);
        self.desired_h = (grid_size.y + bar_ir.response.rect.height() + 30.0).max(320.0);
        if close {
            self.should_close = true;
        }
    }
}

/// A grid label cell (right-aligned to the field column, like QFormLayout),
/// with optional tooltip.
/// A field cell of the uniform width: the cell (and thus the column) is
/// `w` wide; contents are left-aligned inside it.
fn field_cell(ui: &mut Ui, w: f32, body: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(w, 24.0),
        egui::Layout::left_to_right(egui::Align::Center),
        body,
    );
}

fn row_label(ui: &mut Ui, text: impl AsRef<str>, tip: Option<String>) {
    let resp = ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.label(text.as_ref())
    });
    if let Some(t) = tip {
        resp.inner.on_hover_text(t);
    }
}

/// A generic combo cell.
fn combo(
    ui: &mut Ui,
    w: f32,
    id: &str,
    selected: impl AsRef<str>,
    body: impl FnOnce(&mut Ui),
) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(selected.as_ref())
        .width(w)
        .show_ui(ui, body);
}

/// An integer drag-value cell.
fn spin(ui: &mut Ui, w: f32, value: &mut i64, lo: i64, hi: i64, speed: i64) {
    let mut v = *value;
    if ui
        .add(
            egui::DragValue::new(&mut v)
                .range(lo..=hi)
                .speed(speed as f64)
                .min_size(egui::vec2(w, 0.0)),
        )
        .changed()
    {
        *value = v;
    }
}

/// A port drag-value cell (u16).
fn spin_u16(ui: &mut Ui, w: f32, value: &mut u16, lo: u16) {
    let mut v = *value as i64;
    if ui
        .add(
            egui::DragValue::new(&mut v)
                .range(lo as i64..=65535)
                .speed(1)
                .min_size(egui::vec2(w, 0.0)),
        )
        .changed()
    {
        *value = v.clamp(lo as i64, 65535) as u16;
    }
}

/// A text-edit + "…" browse button cell.
#[allow(clippy::too_many_arguments)]
fn path_row(
    ui: &mut Ui,
    w: f32,
    value: &mut String,
    shared: &Shared,
    target: PickerTarget,
    dir: bool,
    title: &str,
    initial: String,
    slot: &mut Option<(PickerTarget, std::sync::mpsc::Receiver<String>)>,
) {
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(value).desired_width(w));
        if ui.button("…").clicked() {
            let (tx, rx) = std::sync::mpsc::channel();
            *slot = Some((target, rx));
            shared.open_dialog(DialogKind::FilePicker {
                dir,
                title: title.to_string(),
                initial,
                tx,
            });
        }
    });
}

/// Like [`path_row`] but with a placeholder hint.
#[allow(clippy::too_many_arguments)]
fn path_row_hint(
    ui: &mut Ui,
    w: f32,
    value: &mut String,
    hint: &str,
    shared: &Shared,
    target: PickerTarget,
    dir: bool,
    title: &str,
    initial: String,
    slot: &mut Option<(PickerTarget, std::sync::mpsc::Receiver<String>)>,
) {
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(value)
                .hint_text(hint)
                .desired_width(w),
        );
        if ui.button("…").clicked() {
            let (tx, rx) = std::sync::mpsc::channel();
            *slot = Some((target, rx));
            shared.open_dialog(DialogKind::FilePicker {
                dir,
                title: title.to_string(),
                initial,
                tx,
            });
        }
    });
}

/// The tray click-behaviour combo (original's `_fill_click_combo`).
fn click_combo(ui: &mut Ui, w: f32, id: &str, value: &mut String) {
    let items = [
        ("monitor", i18n::tr("Monitoring")),
        ("log", i18n::tr("View Logs")),
        ("toggle", i18n::tr("Start / stop service")),
        ("models", i18n::tr("Models Manager")),
        ("settings", i18n::tr("Settings")),
    ];
    let selected = items
        .iter()
        .find(|(v, _)| v == value)
        .map(|(_, l)| l.clone())
        .unwrap_or_else(|| value.clone());
    combo(ui, w, id, selected, |ui| {
        for (v, l) in items {
            ui.selectable_value(value, v.to_string(), l);
        }
    });
}

fn update_interval_label(hours: i64) -> &'static str {
    match hours {
        0 => "Never",
        6 => "Every 6 hours",
        12 => "Every 12 hours",
        24 => "Every day",
        72 => "Every 3 days",
        _ => "Every week",
    }
}

fn keep_prev_label(n: i64) -> &'static str {
    match n {
        1 => "Last version (1)",
        2 => "Last 2 versions",
        _ => "None (no backups)",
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