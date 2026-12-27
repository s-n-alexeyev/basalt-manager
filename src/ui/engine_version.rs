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

use egui::{Color32, Align2, Sense, Stroke, Ui};

use crate::engine_update::{self, EngineRelease, InstallRequest};
use crate::i18n;
use crate::paths;
use crate::ui::Shared;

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
            engine_update::parse_version_tuple(&a.tag).cmp(&engine_update::parse_version_tuple(&b.tag))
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
            let result = match engine_update::fetch_all_engine_releases(paths::ENGINE_REPO_URL).await {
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
            self.error = i18n::tr_f(
                "Failed to load engine releases: {err}",
                &[("err", err)],
            );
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
        let Some(rel) = self.releases.get(idx).cloned() else { return };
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
        self.should_close = true;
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
                ui.add(
                    egui::Label::new(self.error.clone()).wrap(),
                );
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
                        [rect.left_bottom() + egui::vec2(0.0, -1.0), rect.right_bottom() + egui::vec2(0.0, -1.0)],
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
                        let sense = if has_url { Sense::click() } else { Sense::hover() };
                        let (rect, resp) = ui.allocate_exact_size(
                            egui::vec2(col0 + col1, row_h),
                            sense,
                        );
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
                        ui.add(egui::Spinner::new().size(28.0).color(ui.visuals().strong_text_color()));
                        ui.add_space(6.0);
                        ui.label(i18n::tr("Loading data…"));
                    });
                });
        }
    }
}

fn draw_backdrop(ui: &Ui) {
    let screen = ui.ctx().content_rect();
    egui::Area::new(egui::Id::unique("engine_version_backdrop"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ui.ctx(), |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(rect, 0.0, Color32::from_black_alpha(70));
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
        }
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
        assert_eq!(install_button_label("v1.1.0", None), ("Install".to_string(), false));
        assert_eq!(first_selectable_index(&[rel("a", "", "", false)]), None);
    }

    #[test]
    fn row_tooltips_join_parts_in_original_order() {
        let t = row_tooltip(true, true, false);
        assert_eq!(t, i18n::wrap_tip("installed · pre-release · No archive for this platform", 50));
        assert!(t.replace('\n', " ").contains("installed · pre-release · No archive for this platform"));
        assert_eq!(row_tooltip(false, false, true), "");
        assert_eq!(row_tooltip(false, true, true), "pre-release");
        let wrapped = i18n::wrap_tip("x", 50);
        assert_eq!(wrapped, "x");
    }
}
