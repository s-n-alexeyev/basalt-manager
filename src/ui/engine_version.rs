//! Engine Version dialog — parity with the Python original `EngineVersionDialog`:
//! bold current version, sortable Version/Date table (newest first; header
//! clicks toggle direction), installed-row coloring, wrapped tooltips
//! (installed · pre-release · No archive for this platform), disabled rows
//! without an archive, hidden status label until an error, busy overlay
//! `Loading data…`, first install-eligible row selected, dynamic
//! `Install {version}` / `Reinstall {version}` button labels, and accept sends
//! the install request to the controller before closing (the installer is
//! controller-owned in the original, not run inside the dialog).

use std::sync::mpsc;

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Rect, RichText, Sense, Stroke, Ui, pos2, vec2,
};

use crate::engine_update::{self, EngineRelease, InstallRequest};
use crate::i18n;
use crate::paths;
use crate::ui::vector_icons::VectorIcon;
use crate::ui::{Shared, widgets};

struct ReleaseLoad {
    ok: bool,
    releases: Vec<EngineRelease>,
    local: String,
    err: String,
}

pub struct EngineVersionApp {
    shared: Shared,
    current: String,
    rx: Option<mpsc::Receiver<ReleaseLoad>>,
    releases: Vec<EngineRelease>,
    loading: bool,
    error: String,
    selected: Option<usize>,
    sort_col: Option<usize>,
    sort_desc: bool,
    /// User-dragged Version column width; `None` = content-sized (click on
    /// the separator snaps back to the content width, Qt `HeaderAutosize`).
    col0_override: Option<f32>,
    pub should_close: bool,
}

/// Whether `tag` is the installed version (original `is_installed`:
/// `not _is_newer_version(current, tag) and not _is_newer_version(tag, current)`).
/// Note `_is_newer_version` falls back to string comparison when the numeric
/// tuples are equal but formatted differently, so `1.2` and `1.2.0` differ.
pub fn tag_is_installed(current: &str, tag: &str) -> bool {
    let c = current.trim();
    !c.is_empty()
        && !engine_update::is_newer_version(c, tag)
        && !engine_update::is_newer_version(tag, c)
}

/// Pure version sort (`_sort_releases`): column 0 = version tuple, column 1 =
/// date string.
pub fn sort_releases(releases: &mut [EngineRelease], col: usize, desc: bool) {
    if col == 0 {
        releases.sort_by(|a, b| {
            engine_update::parse_version_tuple(&a.tag)
                .cmp(&engine_update::parse_version_tuple(&b.tag))
        });
    } else {
        releases.sort_by(|a, b| a.date.cmp(&b.date));
    }
    if desc {
        releases.reverse();
    }
}

/// First install-eligible row (non-empty archive URL), as selected by
/// `set_releases`.
pub fn first_selectable_index(releases: &[EngineRelease]) -> Option<usize> {
    releases.iter().position(|r| !r.url.is_empty())
}

/// Dynamic Install button label/enabled state (`_sync_button`).
pub fn install_button_label(current: &str, selected: Option<&EngineRelease>) -> (String, bool) {
    let Some(rel) = selected else {
        return (i18n::tr("Install"), false);
    };
    let enabled = !rel.url.is_empty();
    if tag_is_installed(current, &rel.tag) {
        (
            i18n::tr_f("Reinstall {version}", &[("version", rel.tag.as_str())]),
            enabled,
        )
    } else {
        (
            i18n::tr_f("Install {version}", &[("version", rel.tag.as_str())]),
            enabled,
        )
    }
}

/// Wrapped row tooltip (`installed · pre-release · No archive for this platform`).
pub fn row_tooltip(installed: bool, prerelease: bool, has_url: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    if installed {
        parts.push(i18n::tr("installed"));
    }
    if prerelease {
        parts.push(i18n::tr("pre-release"));
    }
    if !has_url {
        parts.push(i18n::tr("No archive for this platform"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        i18n::wrap_tip(&parts.join(" · "), 50)
    }
}

fn loaded_row_color(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(0x4A, 0xDE, 0x80)
    } else {
        Color32::from_rgb(0x15, 0x80, 0x3D)
    }
}

impl EngineVersionApp {
    pub(crate) fn new(shared: Shared) -> Self {
        let current = shared
            .engine_version
            .lock()
            .map(|v| v.clone())
            .unwrap_or_default();
        let mut app = Self {
            shared,
            current,
            rx: None,
            releases: Vec::new(),
            loading: true,
            error: String::new(),
            selected: None,
            sort_col: None,
            sort_desc: false,
            col0_override: super::widgets::saved_column_widths()
                .get("engine_version.col0")
                .and_then(|w| w.first().copied()),
            should_close: false,
        };
        app.load();
        app
    }

    /// Top-bar for the Versions tab: only the refresh cell / loading spinner.
    /// The current-version and actuality captions were removed from the
    /// toolbar (user request 31.12.2026); the installed version row already
    /// carries that information with the «Actual» pill.
    pub fn render_bar(&mut self, ui: &mut Ui) {
        if self.loading {
            ui.add(
                egui::Spinner::new()
                    .size(16.0)
                    .color(ui.visuals().strong_text_color()),
            );
        } else if widgets::tool_button(ui, VectorIcon::Refresh, &i18n::tr("Refresh"), true)
            .clicked()
        {
            self.load();
        }
    }

    fn load(&mut self) {
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let service = {
            let s = self.shared.with_config(|c| c.service.trim().to_string());
            if s.is_empty() {
                paths::DEFAULT_SERVICE.to_string()
            } else {
                s
            }
        };
        let sh = self.shared.clone();
        let rt = self.shared.rt.clone();
        rt.spawn(async move {
            let local = tokio::task::spawn_blocking(move || {
                engine_update::detect_local_engine_version(&service, &sh.sudo)
            })
            .await
            .ok()
            .unwrap_or_default();
            let result =
                match engine_update::fetch_all_engine_releases(paths::ENGINE_REPO_URL).await {
                    Ok(releases) => ReleaseLoad {
                        ok: true,
                        releases,
                        local,
                        err: String::new(),
                    },
                    Err(err) => ReleaseLoad {
                        ok: false,
                        releases: Vec::new(),
                        local,
                        err,
                    },
                };
            let _ = tx.send(result);
        });
    }

    fn apply_local(&mut self, local: &str) {
        let v = local.trim();
        if v.is_empty() || v == self.current {
            return;
        }
        self.current = v.to_string();
        if crate::ipc::is_child() {
            crate::ipc::send(&crate::ipc::Msg::EngineVersionLocal(v.to_string()));
        } else if let Ok(mut cur) = self.shared.engine_version.lock() {
            *cur = v.to_string();
        }
    }

    fn poll(&mut self) {
        let outcome = match self.rx.as_ref() {
            Some(rx) => match rx.try_recv() {
                Ok(x) => Some(x),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(ReleaseLoad {
                    ok: false,
                    releases: Vec::new(),
                    local: String::new(),
                    err: "error".to_string(),
                }),
            },
            None => None,
        };
        let Some(load) = outcome else { return };
        self.rx = None;
        self.loading = false;
        if !load.local.is_empty() {
            self.apply_local(&load.local);
        }
        if !load.ok {
            let err = if load.err.trim().is_empty() {
                "error"
            } else {
                load.err.trim()
            };
            self.error = i18n::tr_f("Failed to load engine releases: {err}", &[("err", err)]);
            self.releases.clear();
            self.selected = None;
            return;
        }
        if load.releases.is_empty() {
            self.error = i18n::tr("No engine releases found in the repository.");
            self.releases.clear();
            self.selected = None;
            return;
        }
        self.error.clear();
        self.releases = load.releases;
        if let Some(col) = self.sort_col {
            sort_releases(&mut self.releases, col, self.sort_desc);
        }
        self.selected = first_selectable_index(&self.releases);
    }

    fn on_header_click(&mut self, col: usize) {
        if self.sort_col == Some(col) {
            self.sort_desc = !self.sort_desc;
        } else {
            self.sort_col = Some(col);
            self.sort_desc = false;
        }
        let sel_tag = self
            .selected
            .and_then(|i| self.releases.get(i))
            .map(|r| r.tag.clone());
        if let Some(c) = self.sort_col {
            sort_releases(&mut self.releases, c, self.sort_desc);
        }
        self.selected = first_selectable_index(&self.releases);
        if let Some(tag) = sel_tag {
            if let Some(pos) = self.releases.iter().position(|r| r.tag == tag) {
                self.selected = Some(pos);
            }
        }
    }

    fn submit_install(&mut self) {
        let Some(idx) = self.selected else { return };
        let Some(rel) = self.releases.get(idx).cloned() else {
            return;
        };
        if rel.url.is_empty() {
            return;
        }
        let req = InstallRequest {
            tag: rel.tag,
            url: rel.url,
            local: self.current.clone(),
            latest: self
                .releases
                .first()
                .map(|r| r.tag.clone())
                .unwrap_or_default(),
        };
        if crate::ipc::is_child() {
            crate::ipc::send(&crate::ipc::Msg::EngineVersionInstall(req));
        } else {
            self.shared.push_install_request(req);
        }
        self.selected = None;
    }

    /// Engine → Versions tab (basalt-desktop look): installed count +
    /// Refresh above a list of releases (tag, installed/pre-release chip,
    /// date · size · notes with tooltip, right status hexagon), clicking a
    /// downloadable release sends the install request to the controller, and
    /// the Previous-versions stepper at the bottom edits `keep_prev_versions`.
    /// Standalone composition used by headless tests: the in-row Refresh
    /// cell is shown. The Engine page uses `render_versions_tab_in_page`.
    #[cfg(test)]
    pub(crate) fn render_versions_tab(&mut self, ui: &mut Ui) {
        self.render_versions_tab_inner(ui, true);
    }

    /// Same body for the Engine page: the Refresh cell lives in the page's
    /// single menu, so the body must not repeat it.
    pub(crate) fn render_versions_tab_in_page(&mut self, ui: &mut Ui) {
        self.render_versions_tab_inner(ui, false);
    }

    fn render_versions_tab_inner(&mut self, ui: &mut Ui, show_refresh: bool) {
        use crate::ui::widgets;
        self.poll();
        if self.loading {
            ui.ctx().request_repaint();
        }
        let weak = ui.visuals().weak_text_color();
        let strong = ui.visuals().strong_text_color();
        let green = crate::ui::main_window::success_color(ui);
        let accent = ui.visuals().selection.bg_fill;

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let installed_n = usize::from(!self.current.trim().is_empty());
            let installed_s = installed_n.to_string();
            ui.label(
                RichText::new(i18n::tr_f("{n} installed", &[("n", installed_s.as_str())]))
                    .size(13.0)
                    .color(weak),
            );
            widgets::right_in_row(ui, |ui| {
                if self.loading {
                    ui.add(egui::Spinner::new().size(16.0).color(strong));
                } else if show_refresh
                    && widgets::tool_button(ui, VectorIcon::Refresh, &i18n::tr("Refresh"), true)
                        .clicked()
                {
                    self.load();
                }
            });
        });
        if !self.error.is_empty() {
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(self.error.as_str()).color(ui.visuals().error_fg_color),
                )
                .wrap(),
            );
        }
        ui.add_space(8.0);

        let footer_h = 66.0;
        let list_h = (ui.available_height() - footer_h - 4.0).max(80.0);
        let mut clicked_row: Option<usize> = None;
        egui::ScrollArea::vertical()
            .id_salt("engine_versions_list")
            .max_height(list_h)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if self.releases.is_empty() && !self.loading {
                    ui.label(
                        RichText::new(i18n::tr("No engine releases found in the repository."))
                            .weak(),
                    );
                } else if self.releases.is_empty() && self.loading {
                    // Synchronous placeholder: the list area is never blank
                    // while the releases load (user report 29.12.2026:
                    // toolbar renders first, content fills later).
                    ui.label(RichText::new(i18n::tr("Loading data…")).weak());
                }
                for (idx, rel) in self.releases.iter().enumerate() {
                    let installed = tag_is_installed(&self.current, &rel.tag);
                    let has_url = !rel.url.is_empty();
                    let actionable = has_url && !self.loading;
                    // Date · size · notes, wrapped over several lines (user
                    // request 29.12.2026: «информация о билде движка не
                    // должна обрезаться, делай ее в несколько строк»): the
                    // galley is measured at the row's text width first so the
                    // row height follows the real wrapped line count instead
                    // of truncating to one line with an ellipsis.
                    let notes = if rel.notes.is_empty() {
                        String::new()
                    } else {
                        format!(" · {}", rel.notes)
                    };
                    let mut parts: Vec<String> = Vec::new();
                    if !rel.date.is_empty() {
                        parts.push(rel.date.clone());
                    }
                    if let Some(size) = rel.size {
                        parts.push(human_size(size));
                    }
                    let desc = format!("{}{}", parts.join(" · "), notes);
                    let desc_width = (ui.available_width() - 62.0).max(60.0);
                    let desc_font = FontId::proportional(12.5);
                    let desc_h = ui.ctx().fonts_mut(|f| {
                        let mut job = egui::text::LayoutJob::default();
                        job.text = desc.clone();
                        job.sections.push(egui::text::LayoutSection {
                            leading_space: 0.0,
                            wrap_indent: 0.0,
                            byte_range: egui::text::ByteIndex::from(0)
                                ..egui::text::ByteIndex::from(desc.len()),
                            format: egui::TextFormat::simple(
                                desc_font.clone(),
                                egui::Color32::WHITE,
                            ),
                        });
                        job.wrap = egui::text::TextWrapping {
                            max_width: desc_width,
                            ..Default::default()
                        };
                        job.justify = false;
                        f.layout_job(job).size().y
                    });
                    let row_h = (4.0 + 20.0 + 2.0 + desc_h + 4.0).max(54.0);
                    let (rect, resp) = ui.allocate_exact_size(
                        vec2(ui.available_width(), row_h),
                        if actionable {
                            Sense::click()
                        } else {
                            Sense::hover()
                        },
                    );
                    if resp.hovered() && actionable {
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same(widgets::CORNER_R as u8),
                            ui.visuals().widgets.hovered.bg_fill,
                        );
                    } else if installed {
                        // Installed row: subtle accent wash.
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same(widgets::CORNER_R as u8),
                            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 26),
                        );
                    }
                    ui.painter().hline(
                        rect.x_range(),
                        rect.bottom() - 0.5,
                        Stroke::new(1.0, widgets::border_color(ui)),
                    );
                    let mut title_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(Rect::from_min_size(
                                pos2(rect.left() + 8.0, rect.top() + 4.0),
                                vec2((rect.width() - 62.0).max(60.0), rect.height() - 8.0),
                            ))
                            .layout(egui::Layout::top_down(Align::Min)),
                    );
                    title_ui.spacing_mut().item_spacing.y = 2.0;
                    title_ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(
                            RichText::new(format!("Basalt {}", rel.tag))
                                .size(15.0)
                                .strong(),
                        );
                        // Installed releases carry an ACTUAL pill: the row
                        // is the version currently installed in the engine
                        // (user request 31.12.2026: replace «Verified» with
                        // «Actual»). Pre-releases without an install stay plain.
                        if installed {
                            let word = i18n::tr("Actual").to_uppercase();
                            let g = ui.ctx().fonts_mut(|f| {
                                f.layout_no_wrap(word, FontId::proportional(10.0), green)
                            });
                            let (chip, _) = ui
                                .allocate_exact_size(vec2(g.size().x + 12.0, 18.0), Sense::hover());
                            ui.painter().rect(
                                chip,
                                CornerRadius::same(5),
                                Color32::from_rgba_unmultiplied(
                                    green.r(),
                                    green.g(),
                                    green.b(),
                                    28,
                                ),
                                Stroke::new(
                                    1.0,
                                    Color32::from_rgba_unmultiplied(
                                        green.r(),
                                        green.g(),
                                        green.b(),
                                        150,
                                    ),
                                ),
                                egui::StrokeKind::Inside,
                            );
                            ui.painter().galley(
                                pos2(
                                    chip.center().x - g.size().x * 0.5,
                                    chip.center().y - g.size().y * 0.5,
                                ),
                                g,
                                green,
                            );
                        } else if rel.prerelease {
                            ui.label(
                                RichText::new(i18n::tr("pre-release").to_uppercase())
                                    .size(10.0)
                                    .color(weak)
                                    .strong(),
                            );
                        }
                    });
                    // Full notes text, wrapped (no ellipsis): the row height
                    // above already fits the measured galley.
                    title_ui.add(egui::Label::new(RichText::new(desc).size(12.5).weak()).wrap());
                    // Right status hexagon (static status colour: the accent
                    // treatment belongs to the Overview hourglass, not here).
                    let center = pos2(rect.right() - 26.0, rect.center().y);
                    let status_col = if installed { green } else { weak };
                    paint_versions_hex(ui.painter(), center, 8.0, status_col, installed);
                    if resp.clicked() && actionable {
                        clicked_row = Some(idx);
                    }
                }
            });
        if let Some(idx) = clicked_row {
            self.selected = Some(idx);
            self.submit_install();
        }

        // Previous versions stepper (keep_prev_versions config).
        ui.with_layout(egui::Layout::bottom_up(Align::LEFT), |ui| {
            let rem = ui.available_width();
            let _ = rem;
            let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
            let mut left = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(Rect::from_min_size(
                        row.left_top(),
                        vec2(row.width() - 136.0, row.height()),
                    ))
                    .layout(egui::Layout::top_down(Align::Min)),
            );
            left.label(RichText::new(i18n::tr("Previous versions")).size(14.0));
            left.label(
                RichText::new(i18n::tr("Keep these installed for quick switching."))
                    .size(11.0)
                    .weak(),
            );
            let cur = self.shared.config().keep_prev_versions.clamp(0, 50);
            let mut changed: Option<i64> = None;
            let mut stepper = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(Rect::from_min_size(
                        pos2(row.right() - 120.0, row.top() + 6.0),
                        vec2(120.0, 32.0),
                    ))
                    .layout(egui::Layout::left_to_right(Align::Center)),
            );
            stepper.spacing_mut().item_spacing.x = 4.0;
            if stepper
                .add_enabled(
                    cur > 0,
                    egui::Button::new(RichText::new("−").size(17.0))
                        .min_size(vec2(28.0, 30.0))
                        .fill(ui.visuals().extreme_bg_color)
                        .stroke(Stroke::NONE),
                )
                .clicked()
            {
                changed = Some(cur - 1);
            }
            stepper.label(RichText::new(cur.to_string()).monospace().size(15.0));
            if stepper
                .add_enabled(
                    cur < 50,
                    egui::Button::new(RichText::new("+").size(17.0))
                        .min_size(vec2(28.0, 30.0))
                        .fill(ui.visuals().extreme_bg_color)
                        .stroke(Stroke::NONE),
                )
                .clicked()
            {
                changed = Some(cur + 1);
            }
            if let Some(v) = changed {
                if let Ok(mut cfg) = self.shared.cfg.lock() {
                    cfg.keep_prev_versions = v.clamp(0, 50);
                }
                self.shared.save_config();
                ui.ctx().request_repaint();
            }
        });
    }

    pub fn render(&mut self, ui: &mut Ui) {
        if super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }
        self.poll();
        if self.loading {
            ui.ctx().request_repaint();
        }

        // Unified top toolbar (user request 26.12.2026): Install/Reinstall
        // and Cancel on top, right-aligned; the old bottom row is gone.
        let (install_label, install_enabled) = install_button_label(
            &self.current,
            self.selected.and_then(|i| self.releases.get(i)),
        );
        let loading = self.loading;
        let mut install_clicked = false;
        let mut cancel_clicked = false;
        egui::Panel::top("engine_version_toolbar")
            .show_separator_line(false)
            .frame(super::widgets::toolbar_frame(ui))
            .show(ui, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    use crate::ui::vector_icons::VectorIcon;
                    if super::widgets::tool_button(
                        ui,
                        VectorIcon::Cancel,
                        &i18n::tr("Cancel"),
                        true,
                    )
                    .clicked()
                    {
                        cancel_clicked = true;
                    }
                    if super::widgets::tool_button(
                        ui,
                        VectorIcon::TriangleDown,
                        &install_label,
                        install_enabled && !loading,
                    )
                    .clicked()
                    {
                        install_clicked = true;
                    }
                });
            });
        if install_clicked {
            self.submit_install();
        }
        if cancel_clicked {
            self.should_close = true;
        }

        let mut header_click: Option<usize> = None;
        let mut row_click: Option<usize> = None;
        egui::CentralPanel::no_frame().show(ui, |ui| {
            ui.add_space(8.0);
            let cur = if self.current.is_empty() {
                i18n::tr("unknown")
            } else {
                self.current.clone()
            };
            ui.label(
                egui::RichText::new(i18n::tr_f(
                    "Current version: {version}",
                    &[("version", cur.as_str())],
                ))
                .strong(),
            );
            // Status label is hidden until an error exists (`status_lbl.hide()`).
            if !self.error.is_empty() {
                ui.add_space(2.0);
                ui.add(egui::Label::new(self.error.clone()).wrap());
            }
            ui.add_space(6.0);

            let dark = ui.visuals().dark_mode;
            let text_color = ui.visuals().text_color();
            let weak_color = ui.visuals().weak_text_color();
            // Global table zoom (Ctrl+wheel, 26.12.2026): stored column
            // widths are base-scale, rendered scaled by the zoom
            // (proportional table scaling).
            let zoom = super::widgets::table_zoom();
            let row_h = 26.0 * zoom;
            super::widgets::wheel_zoom(ui, ui.available_rect_before_wrap());
            let full_w = ui.available_width().max(200.0);
            let max_tag_chars = self
                .releases
                .iter()
                .map(|r| r.tag.chars().count())
                .max()
                .unwrap_or(0);
            let hdr_version = i18n::tr("Version");
            let hdr_date = i18n::tr("Date");
            let col0_base = self.col0_override.unwrap_or_else(|| {
                ((max_tag_chars.max(hdr_version.chars().count() + 2) as f32)
                    * 8.4
                    * super::widgets::TABLE_FONT_BASE_SCALE
                    + 26.0)
                    .clamp(120.0, 240.0)
            });
            let col0 = (col0_base * zoom).min((full_w - 60.0).max(60.0));
            let col1 = (full_w - col0).max(60.0);

            // Header (clickable columns for sorting; arrow indicator shown).
            let mut hdr0_rect = egui::Rect::ZERO;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let mut paint_header = |ui: &mut Ui, col: usize, w: f32, label: &str| {
                    let (rect, resp) =
                        ui.allocate_exact_size(egui::vec2(w, row_h + 2.0), Sense::click());
                    if col == 0 {
                        hdr0_rect = rect;
                    }
                    let painter = ui.painter();
                    let arrow = if self.sort_col == Some(col) {
                        if self.sort_desc { "▼" } else { "▲" }
                    } else {
                        ""
                    };
                    // Photo-style table header (27.12.2026): bandless,
                    // uppercase weak captions + a hairline underneath.
                    painter.line_segment(
                        [
                            rect.left_bottom() + egui::vec2(0.0, -1.0),
                            rect.right_bottom() + egui::vec2(0.0, -1.0),
                        ],
                        Stroke::new(1.0, super::widgets::border_color(ui)),
                    );
                    painter.text(
                        rect.left_center() + egui::vec2(8.0, 0.0),
                        Align2::LEFT_CENTER,
                        label.to_uppercase(),
                        super::widgets::scale_font(&egui::TextStyle::Body.resolve(ui.style())),
                        weak_color,
                    );
                    if !arrow.is_empty() {
                        painter.text(
                            rect.right_center() - egui::vec2(8.0, 0.0),
                            Align2::RIGHT_CENTER,
                            arrow,
                            super::widgets::scale_font(&egui::TextStyle::Body.resolve(ui.style())),
                            weak_color,
                        );
                    }
                    if resp.clicked() {
                        header_click = Some(col);
                    }
                };
                paint_header(ui, 0, col0, &hdr_version);
                paint_header(ui, 1, col1, &hdr_date);
            });

            // Column separator between Version and Date: a DOUBLE click snaps
            // the column back to its content width (Qt `HeaderAutosize`), a
            // drag resizes it; a single click does nothing (user request
            // 23.12.2026).
            let sep = egui::Rect::from_center_size(
                egui::pos2(hdr0_rect.right(), hdr0_rect.center().y),
                egui::vec2(7.0, row_h + 2.0),
            );
            let sep_resp =
                ui.interact(sep, egui::Id::unique("ev_hdr_sep"), Sense::click_and_drag());
            if sep_resp.double_clicked() {
                self.col0_override = None;
                super::widgets::remember_column_widths(
                    Some("engine_version.col0"),
                    &self.col0_override.into_iter().collect::<Vec<f32>>(),
                );
            } else if sep_resp.dragged() {
                if let Some(p) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                    let new_w = (p.x - hdr0_rect.left()).clamp(80.0, full_w - 60.0);
                    // Stored override is base-scale so the zoom keeps
                    // scaling it proportionally.
                    self.col0_override = Some(new_w / zoom.max(f32::EPSILON));
                    super::widgets::remember_column_widths(
                        Some("engine_version.col0"),
                        &self.col0_override.into_iter().collect::<Vec<f32>>(),
                    );
                }
            }

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (idx, rel) in self.releases.iter().enumerate() {
                        let installed = tag_is_installed(&self.current, &rel.tag);
                        let has_url = !rel.url.is_empty();
                        let tip = row_tooltip(installed, rel.prerelease, has_url);
                        let sense = if has_url {
                            Sense::click()
                        } else {
                            Sense::hover()
                        };
                        let (rect, resp) =
                            ui.allocate_exact_size(egui::vec2(col0 + col1, row_h), sense);
                        let painter = ui.painter();
                        if installed {
                            painter.rect_filled(rect, 0.0, loaded_row_color(dark));
                        } else if self.selected == Some(idx) {
                            painter.rect_filled(rect, 0.0, ui.visuals().selection.bg_fill);
                        }
                        // No outline around the selected row (photo-style
                        // tables, 27.12.2026): the selection fill alone marks it.
                        let tcolor = if !has_url {
                            weak_color
                        } else if installed {
                            text_color
                        } else {
                            text_color
                        };
                        let font =
                            super::widgets::scale_font(&egui::TextStyle::Body.resolve(ui.style()));
                        painter.text(
                            rect.left_center() + egui::vec2(8.0, 0.0),
                            Align2::LEFT_CENTER,
                            &rel.tag,
                            font.clone(),
                            tcolor,
                        );
                        painter.text(
                            rect.left_center() + egui::vec2(col0, 0.0),
                            Align2::LEFT_CENTER,
                            &rel.date,
                            font,
                            tcolor,
                        );
                        painter.hline(
                            rect.x_range(),
                            rect.bottom() - 0.5,
                            Stroke::new(1.0, super::widgets::border_color(ui)),
                        );
                        let clicked = has_url && resp.clicked();
                        if !tip.is_empty() {
                            let _ = resp.on_hover_text(tip);
                        }
                        if clicked {
                            row_click = Some(idx);
                        }
                    }
                });
        });
        if let Some(col) = header_click {
            self.on_header_click(col);
        }
        if let Some(idx) = row_click {
            self.selected = Some(idx);
        }

        // Busy overlay (`BusyOverlay`: centered spinner + caption above content).
        if self.loading {
            draw_backdrop(ui);
            egui::Area::new(egui::Id::unique("engine_version_busy_overlay"))
                .order(egui::Order::Foreground)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ui.ctx(), |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add(
                            egui::Spinner::new()
                                .size(28.0)
                                .color(ui.visuals().strong_text_color()),
                        );
                        ui.add_space(6.0);
                        ui.label(i18n::tr("Loading data…"));
                    });
                });
        }
    }
}

/// Desktop Versions-tab Refresh control: redo icon beside the caption (not
/// the ribbon cell used by toolbars).

fn human_size(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 {
        format!("{:.2} GB", mb / 1024.0)
    } else {
        format!("{:.0} MB", mb)
    }
}

fn paint_versions_hex(p: &egui::Painter, center: egui::Pos2, r: f32, color: Color32, filled: bool) {
    let mut pts = Vec::with_capacity(6);
    for i in 0..6 {
        let a = i as f32 * std::f32::consts::FRAC_PI_3 - std::f32::consts::FRAC_PI_2;
        pts.push(egui::pos2(center.x + a.cos() * r, center.y + a.sin() * r));
    }
    if filled {
        p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
    } else {
        p.add(egui::Shape::convex_polygon(
            pts,
            Color32::TRANSPARENT,
            Stroke::new(1.2, color),
        ));
    }
}

fn draw_backdrop(ui: &Ui) {
    let screen = ui.ctx().content_rect();
    egui::Area::new(egui::Id::unique("engine_version_backdrop"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ui.ctx(), |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_black_alpha(70));
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(tag: &str, date: &str, url: &str, pre: bool) -> EngineRelease {
        EngineRelease {
            tag: tag.into(),
            url: url.into(),
            date: date.into(),
            prerelease: pre,
            notes: String::new(),
            size: None,
        }
    }

    /// The Versions toolbar no longer repeats the current version or its
    /// actuality status (user request 31.12.2026). It keeps only the refresh
    /// control / loading spinner; the installed row carries the «Actual» pill.
    #[test]
    fn versions_toolbar_has_no_current_version_caption() {
        let _lang = crate::ui::lang_test_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = EngineVersionApp::new(shared.clone());
        app.rx = None;
        app.loading = false;
        app.current = "v1.2.0".into();
        app.releases = vec![rel("v1.2.0", "2026-01-03", "u2", false)];
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(900.0, 600.0),
                )),
                ..Default::default()
            },
            |ui| app.render_bar(ui),
        );
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        let joined = texts.join(" | ");
        assert!(
            !joined.contains(&i18n::tr_f(
                "Current version: {version}",
                &[("version", "v1.2.0")],
            )),
            "version line must be gone from Versions toolbar: {joined}"
        );
        assert!(
            !joined.contains(&i18n::tr("Up to date")),
            "up-to-date caption must be gone: {joined}"
        );
        assert!(
            texts.iter().any(|t| t == &i18n::tr("Refresh")),
            "refresh control remains: {joined}"
        );
        app.current = "v1.1.0".into();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(900.0, 600.0),
                )),
                ..Default::default()
            },
            |ui| app.render_bar(ui),
        );
        out.textures_delta.clear();
        let joined = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(
            !joined.contains(&i18n::tr("Update available")),
            "update-available caption must be gone: {joined}"
        );
    }

    /// Status hexagons keep their static status colours (green filled for
    /// the installed row, weak outline for the rest): the accent / «живой»
    /// treatment belongs to the Overview hourglass (user clarification
    /// 29.12.2026: «я имел в виду анимация песочные часы захардкожена»).
    #[test]
    fn versions_hexagons_keep_static_status_colors() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = EngineVersionApp::new(shared.clone());
        app.rx = None;
        app.releases = vec![
            rel("v1.2.0", "2026-01-03", "u2", false),
            rel("v1.1.0", "2026-01-02", "u1", false),
        ];
        app.current = "v1.1.0".into();
        app.loading = false;
        app.error.clear();
        let ctx = egui::Context::default();
        let size = vec2(1100.0, 800.0);
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| app.render_versions_tab(ui));
        out.textures_delta.clear();
        let green = Color32::from_rgb(0x4A, 0xDE, 0x80); // dark-mode success colour
        let weak = ctx.global_style().visuals.weak_text_color();
        let mut filled_green = false;
        let mut outline_weak = false;
        for sh in &out.shapes {
            if let egui::epaint::Shape::Path(p) = &sh.shape {
                if p.stroke.width == 0.0 && p.fill == green {
                    filled_green = true;
                }
                if p.fill == Color32::TRANSPARENT
                    && p.stroke.color == egui::epaint::ColorMode::Solid(weak)
                {
                    outline_weak = true;
                }
            }
        }
        assert!(filled_green, "installed hexagon must be filled green");
        assert!(outline_weak, "other hexagons keep a weak outline");
    }

    /// While the releases load the list area shows a synchronous placeholder
    /// instead of staying blank (user report 29.12.2026).
    #[test]
    fn versions_list_shows_loading_placeholder() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = EngineVersionApp::new(shared.clone());
        app.rx = None;
        app.releases = Vec::new();
        app.loading = true;
        app.error.clear();
        let ctx = egui::Context::default();
        let size = vec2(1100.0, 800.0);
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| app.render_versions_tab(ui));
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.contains(&i18n::tr("Loading data…")),
            "loading placeholder missing: {texts:?}"
        );
    }

    /// Long release notes wrap over several lines instead of being cut with
    /// an ellipsis (user request 29.12.2026: «информация о билде движка не
    /// должна обрезаться, делай ее в несколько строк»).
    #[test]
    fn versions_notes_wrap_instead_of_truncating() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = EngineVersionApp::new(shared.clone());
        app.rx = None;
        let mut r = rel("v9.9.9", "2026-12-28", "u9", false);
        r.size = Some(84 * 1024 * 1024);
        r.notes = "Sentence one of a long note. ".repeat(12);
        app.releases = vec![r];
        app.current = String::new();
        app.loading = false;
        app.error.clear();
        let ctx = egui::Context::default();
        let size = vec2(1100.0, 800.0);
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| app.render_versions_tab(ui));
        out.textures_delta.clear();
        let desc = out.shapes.iter().find_map(|sh| match &sh.shape {
            egui::epaint::Shape::Text(t) if t.galley.text().starts_with("2026-12-28") => Some(t),
            _ => None,
        });
        let t = desc.expect("date · size · notes galley rendered");
        assert!(
            t.galley.text().contains("Sentence one of a long note."),
            "full notes in the galley, no ellipsis: {:?}",
            t.galley.text()
        );
        assert!(
            t.galley.rows.len() >= 2,
            "notes wrap over several lines: {} rows, {:?}",
            t.galley.rows.len(),
            t.galley.rect.height()
        );
    }

    fn sample() -> Vec<EngineRelease> {
        vec![
            rel("v1.3.0", "2026-01-03", "u3", false),
            rel("v1.1.0", "2026-01-01", "u1", false),
            rel("v1.2.0", "2026-01-02", "u2", false),
        ]
    }

    #[test]
    fn installed_detection_matches_version_equality() {
        assert!(tag_is_installed("1.2.0", "1.2.0"));
        assert!(tag_is_installed("v1.2.0", "v1.2.0"));
        assert!(!tag_is_installed("1.2.0", "1.3.0"));
        assert!(!tag_is_installed("1.2.0", "1.1.0"));
        assert!(!tag_is_installed("", "1.2.0"));
    }

    #[test]
    fn sorting_versions_and_dates_toggles_direction() {
        let mut rows = sample();
        sort_releases(&mut rows, 0, false);
        let tags: Vec<&str> = rows.iter().map(|r| r.tag.as_str()).collect();
        assert_eq!(tags, vec!["v1.1.0", "v1.2.0", "v1.3.0"]);
        sort_releases(&mut rows, 0, true);
        let tags: Vec<&str> = rows.iter().map(|r| r.tag.as_str()).collect();
        assert_eq!(tags, vec!["v1.3.0", "v1.2.0", "v1.1.0"]);
        let mut rows = sample();
        sort_releases(&mut rows, 1, false);
        let dates: Vec<&str> = rows.iter().map(|r| r.date.as_str()).collect();
        assert_eq!(dates, vec!["2026-01-01", "2026-01-02", "2026-01-03"]);
    }

    #[test]
    fn selection_and_button_labels_respect_url_and_installed() {
        // Asserts translated labels: serialized with the lang-mutating tests.
        let _lang = crate::ui::lang_test_guard();
        let rows = vec![
            rel("v1.2.0", "2026-01-02", "", false),
            rel("v1.1.0", "2026-01-01", "u1", false),
            rel("v1.0.0", "2026-01-01", "u0", false),
        ];
        assert_eq!(first_selectable_index(&rows), Some(1));
        let (label, enabled) = install_button_label("v1.1.0", Some(&rows[1]));
        assert_eq!(label, "Reinstall v1.1.0");
        assert!(enabled);
        let (label, enabled) = install_button_label("v1.1.0", Some(&rows[2]));
        assert_eq!(label, "Install v1.0.0");
        assert!(enabled);
        let (label, enabled) = install_button_label("v1.1.0", Some(&rows[0]));
        assert_eq!(label, "Install v1.2.0");
        assert!(!enabled);
        assert_eq!(
            install_button_label("v1.1.0", None),
            ("Install".to_string(), false)
        );
        assert_eq!(first_selectable_index(&[rel("a", "", "", false)]), None);
    }

    #[test]
    fn row_tooltips_join_parts_in_original_order() {
        // Asserts translated labels: serialized with the lang-mutating tests.
        let _lang = crate::ui::lang_test_guard();
        let t = row_tooltip(true, true, false);
        assert_eq!(
            t,
            i18n::wrap_tip("installed · pre-release · No archive for this platform", 50)
        );
        assert!(
            t.replace('\n', " ")
                .contains("installed · pre-release · No archive for this platform")
        );
        assert_eq!(row_tooltip(false, false, true), "");
        assert_eq!(row_tooltip(false, true, true), "pre-release");
        let wrapped = i18n::wrap_tip("x", 50);
        assert_eq!(wrapped, "x");
    }

    /// The Engine → Versions tab renders the desktop list: installed chip,
    /// date · size · cleaned notes, right status hexagon, Refresh and the
    /// Previous-versions stepper (all desktop-parity controls).
    #[test]
    fn versions_tab_renders_desktop_list_and_stepper() {
        // Asserts translated labels: serialized with the lang-mutating tests.
        let _lang = crate::ui::lang_test_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mk = |app: &mut EngineVersionApp| {
            let mut r2 = rel("v1.2.0", "2026-01-03", "u2", false);
            r2.size = Some(21 * 1024 * 1024);
            r2.notes = "Faster release.".into();
            let r1 = rel("v1.1.0", "2026-01-02", "u1", false);
            app.releases = vec![r2, r1];
            app.current = "v1.1.0".into();
            app.loading = false;
            app.error.clear();
        };
        let mut app = EngineVersionApp::new(shared.clone());
        // Overwrite the network-loaded state deterministically.
        app.rx = None;
        mk(&mut app);
        let ctx = egui::Context::default();
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(1100.0, 800.0),
            )),
            ..Default::default()
        };
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1100.0, 800.0),
                )),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| app.render_versions_tab(ui));
        out.textures_delta.clear();
        let mut texts = Vec::new();
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        walk(s, out);
                    }
                }
                _ => {}
            }
        }
        for sh in &out.shapes {
            walk(&sh.shape, &mut texts);
        }
        let joined = texts.join(" | ");
        assert!(texts.iter().any(|t| t == "Basalt v1.2.0"), "{joined}");
        assert!(texts.iter().any(|t| t == "Basalt v1.1.0"), "{joined}");
        assert!(joined.contains("2026-01-03"), "{joined}");
        assert!(joined.contains("21 MB"), "size in MB: {joined}");
        assert!(joined.contains("Faster release."), "notes: {joined}");
        assert!(
            texts
                .iter()
                .any(|t| t == &i18n::tr("Actual").to_uppercase()),
            "ACTUAL chip for the current row: {joined}"
        );
        assert!(
            !texts
                .iter()
                .any(|t| t == &i18n::tr("Verified").to_uppercase()),
            "old Verified chip must be replaced: {joined}"
        );
        assert!(
            !texts
                .iter()
                .any(|t| t == &i18n::tr("Installed").to_uppercase()),
            "old Installed chip must be replaced by the actual pill: {joined}"
        );
        assert!(texts.contains(&i18n::tr("Refresh")), "{joined}");
        assert!(texts.contains(&i18n::tr("Previous versions")), "{joined}");
        assert!(
            texts.contains(&i18n::tr("Keep these installed for quick switching.")),
            "{joined}"
        );
    }

    #[test]
    fn release_notes_strip_markdown_links_and_markers() {
        let raw = "# Faster now\n\nTaken from `main`. Build from [source](https://example/x.md) or archive.";
        let clean = crate::engine_update::plain_release_notes(raw);
        assert!(!clean.contains('['), "{clean}");
        assert!(!clean.contains('`'), "{clean}");
        assert!(!clean.contains("# "), "{clean}");
        assert!(clean.contains("Faster now"));
        assert!(clean.contains("Build from source"), "{clean}");
        assert!(clean.contains("or archive."));
    }
}
