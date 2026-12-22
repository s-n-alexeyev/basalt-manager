//! Torrent distribution dialog — parity with `TorrentShareDialog` plus the
//! user-requested seeding UX rework: a table (Model / Size / Status) with a
//! per-row seeding toggle button (optimistic pending states), row selection,
//! a row context menu, and the bottom action row (Save .torrent with web
//! seed / Copy magnet link / Close).

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::{Rect, Ui};

use crate::i18n;
use crate::torrent::create::{magnet_link, quote_path, torrent_with_url_list};
use crate::torrent::{load_torrent_registry, DEFAULT_TORRENT_TRACKERS};
use crate::ui::Shared;

/// A registry entry for the dialog.
#[derive(Clone)]
struct Entry {
    name: String,
    size: i64,
    seeding: bool,
    info_hash: String,
    trackers: Vec<String>,
    files: Vec<String>,
    torrent_path: PathBuf,
    webseed_port: u16,
}

/// Seeder spec for a registry entry (used by the share dialog and by the
/// models-table context-menu seeding toggle).
pub(crate) fn seeder_spec_for(
    shared: &Shared,
    name: &str,
) -> Option<crate::torrent::seeder::SeederSpec> {
    let cfg = shared.config();
    let models_dir = {
        let d = cfg.models_dir.trim();
        if d.is_empty() {
            crate::paths::default_models_dir()
        } else {
            crate::util::expanduser(d)
        }
    };
    let entry = load_entries().into_iter().find(|e| e.name == name)?;
    let rels: Vec<String> = if entry.files.is_empty() {
        vec![name.to_string()]
    } else {
        entry.files.clone()
    };
    let entries: Vec<(String, PathBuf)> = rels
        .iter()
        .map(|rel| (rel.clone(), models_dir.join(rel)))
        .collect();
    if entries.is_empty() || !entries.iter().all(|(_, p)| p.is_file()) {
        return None;
    }
    let dht_nodes: Vec<String> = cfg
        .extra
        .get("dht_nodes")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).map(String::from).collect())
        .unwrap_or_default();
    Some(crate::torrent::seeder::SeederSpec {
        name: name.to_string(),
        entries,
        trackers: if entry.trackers.is_empty() {
            crate::torrent::torrent_trackers(&cfg)
        } else {
            entry.trackers.clone()
        },
        webseed_port: cfg.webseed_port,
        comment: String::new(),
        seeding_port: cfg.seeding_port,
        dht_enabled: cfg.dht_enabled,
        dht_nodes,
    })
}

fn load_entries() -> Vec<Entry> {
    let reg = load_torrent_registry();
    let mut names: Vec<&String> = reg.keys().collect();
    names.sort();
    let mut out = Vec::new();
    for name in names {
        let Some(obj) = reg.get(name).and_then(|v| v.as_object()) else {
            continue;
        };
        let size = obj.get("size").and_then(|v| v.as_i64()).unwrap_or(0);
        let seeding = obj.get("seeding").and_then(|v| v.as_bool()).unwrap_or(false);
        let info_hash = obj.get("info_hash").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let trackers: Vec<String> = obj
            .get("trackers")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|t| t.as_str()).map(|s| s.to_string()).collect())
            .unwrap_or_default();
        let files: Vec<String> = obj
            .get("files")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|f| f.as_str()).map(|s| s.to_string()).collect())
            .unwrap_or_default();
        let torrent_path =
            PathBuf::from(obj.get("torrent_path").and_then(|v| v.as_str()).unwrap_or(""));
        let webseed_port = obj.get("webseed_port").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
        out.push(Entry {
            name: name.to_string(),
            size,
            seeding,
            info_hash,
            trackers,
            files,
            torrent_path,
            webseed_port,
        });
    }
    out
}

/// Optimistic seeding toggle state: the requested direction until the live
/// status confirms it (or 20 s pass).
#[derive(Clone)]
pub(crate) struct PendingSeed {
    desired: bool,
    since: Instant,
}

pub struct TorrentShareApp {
    shared: Shared,
    entries: Vec<Entry>,
    selected: Option<usize>,
    /// Live seeder status per model (original `_seeder_status_text` inputs).
    stats: HashMap<String, crate::ipc::SeederStats>,
    /// `(uploaded, at)` per model for the kB/s rate caption.
    rate_prev: HashMap<String, (u64, Instant)>,
    rate: HashMap<String, f64>,
    pending: HashMap<String, PendingSeed>,
    last_refresh: Instant,
    pending_clipboard: Option<String>,
    /// Rect of the row context menu shown last frame
    /// (see `widgets::context_menu_close_away`).
    ctx_menu_rect: Option<egui::Rect>,
    /// Header sort (user request 23.12.2026: every table sorts by clicking
    /// its header): 0 = Model, 1 = Size, 2 = Status; `None` = registry order.
    sort_col: Option<usize>,
    sort_desc: bool,
    /// Per-column width overrides (drag / double-click on the header
    /// boundary, Excel parity); `None` = derived default width.
    col_w_override: [Option<f32>; 3],
    /// Set by the Close button; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
}

/// Pure ordering of the three sortable columns of the seeding table
/// (0 = Model name, 1 = Size bytes, 2 = Status caption), with direction.
pub fn share_triple_cmp(
    col: usize,
    desc: bool,
    a: &(String, i64, String),
    b: &(String, i64, String),
) -> std::cmp::Ordering {
    let ord = match col {
        1 => a.1.cmp(&b.1),
        2 => a.2.to_lowercase().cmp(&b.2.to_lowercase()),
        _ => a.0.to_lowercase().cmp(&b.0.to_lowercase()),
    };
    if desc {
        ord.reverse()
    } else {
        ord
    }
}

/// Original `_seeder_status_text`: `Stopped`, or the seeding caption with
/// peers / rate / uploaded bytes.
pub fn seeder_status_text(stats: &crate::ipc::SeederStats, rate: f64) -> String {
    if !stats.seeding {
        return i18n::tr("Stopped");
    }
    i18n::tr_f(
        "Seeding: {peers} peers · {rate} kB/s · {uploaded} uploaded",
        &[
            ("peers", &stats.peers.to_string()),
            ("rate", &format!("{:.1}", rate)),
            ("uploaded", &i18n::format_bytes(Some(stats.uploaded as i64))),
        ],
    )
}

/// Content-fit width of one seeding-table column: widest of the header
/// label and the row cell texts plus padding (double-click auto-size).
fn share_col_natural(
    ui: &egui::Ui,
    col: usize,
    entries: &[Entry],
    stats: &HashMap<String, crate::ipc::SeederStats>,
    rate: &HashMap<String, f64>,
    header: &str,
) -> f32 {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley_w = |text: &str| {
        ui.ctx()
            .fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::WHITE))
            .size()
            .x
    };
    let mut w = galley_w(header) + 16.0;
    for e in entries {
        let text = match col {
            0 => e.name.clone(),
            1 => i18n::format_bytes(Some(e.size)),
            _ => {
                let st = stats.get(&e.name).cloned().unwrap_or_default();
                seeder_status_text(
                    &st,
                    rate.get(&e.name).copied().unwrap_or(0.0),
                )
            }
        };
        w = w.max(galley_w(&text) + 16.0);
    }
    w
}

impl TorrentShareApp {
    pub(crate) fn new(shared: Shared) -> Self {
        Self {
            shared,
            entries: load_entries(),
            selected: None,
            stats: HashMap::new(),
            rate_prev: HashMap::new(),
            rate: HashMap::new(),
            pending: HashMap::new(),
            last_refresh: Instant::now(),
            pending_clipboard: None,
            ctx_menu_rect: None,
            sort_col: None,
            sort_desc: false,
            col_w_override: [None, None, None],
            should_close: false,
        }
    }

    /// Refresh live seeder status (`force` skips the ~1 s cadence, used right
    /// after a toggle so the UI reacts immediately).
    fn refresh_stats(&mut self, force: bool) {
        let now = Instant::now();
        if !force && now.duration_since(self.last_refresh) < Duration::from_secs(1) {
            return;
        }
        self.last_refresh = now;
        for entry in &self.entries {
            let stats = if crate::ipc::is_child() {
                crate::ipc::request_seeder_stats(&entry.name).unwrap_or_default()
            } else {
                super::seeder_stats(&self.shared, &entry.name)
            };
            let uploaded = if stats.seeding { stats.uploaded } else { 0 };
            if stats.seeding {
                if let Some((prev, at)) = self.rate_prev.get(&entry.name) {
                    let dt = now.duration_since(*at).as_secs_f64();
                    if dt > 0.0 {
                        let delta = uploaded.saturating_sub(*prev) as f64 / 1024.0;
                        self.rate.insert(entry.name.clone(), delta / dt);
                    }
                }
                self.rate_prev.insert(entry.name.clone(), (uploaded, now));
            } else {
                self.rate_prev.remove(&entry.name);
                self.rate.remove(&entry.name);
            }
            // Resolve optimistic toggles once the live status confirms them.
            if let Some(p) = self.pending.get(&entry.name) {
                let confirmed = stats.seeding == p.desired;
                let timed_out = now.duration_since(p.since) >= Duration::from_secs(20);
                if confirmed || timed_out {
                    self.pending.remove(&entry.name);
                }
            }
            self.stats.insert(entry.name.clone(), stats);
        }
    }

    /// Seeding toggle button / context menu action (user-requested rework:
    /// explicit per-row control instead of a tiny table checkbox).
    fn request_seed(&mut self, name: &str, desired: bool) {
        self.pending
            .insert(name.to_string(), PendingSeed { desired, since: Instant::now() });
        if desired {
            if let Some(spec) = self.seeder_spec(name) {
                super::start_seeding(self.shared.clone(), spec);
            }
        } else {
            super::stop_seeding(&self.shared, name);
        }
        self.entries = load_entries();
        self.refresh_stats(true);
    }

    fn entry_seeding(&self, name: &str) -> bool {
        self.entries
            .iter()
            .find(|e| e.name == name)
            .map(|e| e.seeding)
            .unwrap_or(false)
    }

    fn seeding_state(&self, name: &str) -> bool {
        self.stats.get(name).map(|s| s.seeding).unwrap_or(false) || self.entry_seeding(name)
    }

    /// Rebuild the seeding spec from the registry entry (same construction
    /// as `resume_seeders`).
    fn seeder_spec(&self, name: &str) -> Option<crate::torrent::seeder::SeederSpec> {
        seeder_spec_for(&self.shared, name)
    }
    fn copy_magnet(&mut self, entry: &Entry) {
        let trackers = if entry.trackers.is_empty() {
            DEFAULT_TORRENT_TRACKERS.iter().map(|s| s.to_string()).collect()
        } else {
            entry.trackers.clone()
        };
        let link = magnet_link(&entry.info_hash, &entry.name, &trackers);
        // egui clipboard is set via the output; store for the next frame.
        self.pending_clipboard = Some(link);
        let title = self.shared.with_config(|c| c.service.clone());
        crate::notify::notify(&title, &i18n::tr("The magnet link was copied to the clipboard"));
    }

    fn save_webseed(&mut self, entry: &Entry) {
        let svc = self.shared.with_config(|c| c.service.clone());
        if !entry.torrent_path.is_file() {
            crate::notify::notify(&svc, &i18n::tr("The .torrent file is missing."));
            return;
        }
        let mut port = if entry.webseed_port != 0 {
            entry.webseed_port
        } else {
            self.shared.with_config(|c| c.webseed_port)
        };
        if port == 0 {
            port = 8081; // original's fallback when no web-seed port is known
        }
        // Reachable web-seed hosts: the primary LAN address first, then
        // loopback (original `_save_webseed_torrent`). A 127.0.0.1-only URL
        // list is useless to remote peers. File names are percent-encoded.
        let mut hosts: Vec<String> = Vec::new();
        let lan = crate::platform::primary_lan_ip();
        if lan != "127.0.0.1" && !hosts.contains(&lan) {
            hosts.push(lan);
        }
        if !hosts.contains(&"127.0.0.1".to_string()) {
            hosts.push("127.0.0.1".to_string());
        }
        let url_list: Vec<String> = if entry.files.len() == 1 {
            hosts
                .iter()
                .map(|h| format!("http://{h}:{port}/{}", quote_path(&entry.files[0])))
                .collect()
        } else {
            hosts.iter().map(|h| format!("http://{h}:{port}/")).collect()
        };
        match std::fs::read(&entry.torrent_path) {
            Ok(blob) => match torrent_with_url_list(&blob, &url_list) {
                Ok(new_blob) => {
                    let dir = crate::paths::torrents_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    let out = dir.join(format!("{}.webseed.torrent", entry.name));
                    match std::fs::write(&out, new_blob) {
                        Ok(()) => {
                            crate::notify::notify(
                                &svc,
                                &i18n::tr_f(
                                    "Web seed torrent saved: {path}",
                                    &[("path", &out.to_string_lossy())],
                                ),
                            );
                        }
                        Err(e) => {
                            crate::notify::notify(
                                &svc,
                                &i18n::tr_f("Could not save: {err}", &[("err", &e.to_string())]),
                            );
                        }
                    }
                }
                Err(e) => {
                    crate::notify::notify(
                        &svc,
                        &i18n::tr_f(
                            "Could not create the web seed torrent: {err}",
                            &[("err", &e.to_string())],
                        ),
                    );
                }
            },
            Err(e) => {
                crate::notify::notify(
                    &svc,
                    &i18n::tr_f("Could not read the .torrent: {err}", &[("err", &e.to_string())]),
                );
            }
        }
    }
}

/// Button label for a row's seeding control (optimistic pending states).
pub(crate) fn seed_button_label(pending: Option<&PendingSeed>, seeding: bool) -> String {
    if let Some(p) = pending {
        return if p.desired {
            i18n::tr("Starting…")
        } else {
            i18n::tr("Stopping…")
        };
    }
    if seeding {
        i18n::tr("Stop")
    } else {
        i18n::tr("Seed")
    }
}

impl TorrentShareApp {
    /// Render the dialog into `ui` (host viewport or legacy window).
    pub fn render(&mut self, ui: &mut Ui) {
        // Escape closes the dialog (Qt QDialog reject parity).
        if super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }

        // Apply a pending clipboard copy.
        if let Some(text) = self.pending_clipboard.take() {
            ui.ctx().copy_text(text);
        }

        self.refresh_stats(false);
        ui.ctx().request_repaint_after(Duration::from_millis(500));

        let mut close = false;
        let mut toggle: Option<(String, bool)> = None;
        let mut row_action: Option<(usize, &'static str)> = None;

        // Bottom action row (original `btns`).
        egui::Panel::bottom("share_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                let has_row = self.selected.is_some();
                if ui
                    .add_enabled(
                        has_row,
                        egui::Button::new(i18n::tr("Save .torrent with web seed")),
                    )
                    .clicked()
                {
                    row_action = self.selected.map(|i| (i, "webseed"));
                }
                if ui
                    .add_enabled(has_row, egui::Button::new(i18n::tr("Copy magnet link")))
                    .clicked()
                {
                    row_action = self.selected.map(|i| (i, "copy"));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(i18n::tr("Close")).clicked() {
                        close = true;
                    }
                });
            });
        });

        egui::CentralPanel::default().show(ui, |ui| {
            let avail = ui.available_width().max(320.0);
            let action_w = 110.0;
            let head_h = 26.0;
            let row_h = 24.0;
            // Column widths with per-column overrides (drag / double-click on
            // the header boundary; Excel parity, user request 23.12.2026).
            let model_w = self
                .col_w_override[0]
                .unwrap_or((avail - 90.0 - 160.0 - action_w).max(120.0));
            let size_w = self.col_w_override[1].unwrap_or(90.0);
            let status_w = self
                .col_w_override[2]
                .unwrap_or((avail - model_w - size_w - action_w).max(80.0));
            let widths = [model_w, size_w, status_w, action_w];
            let headers = [
                i18n::tr("Model"),
                i18n::tr("Size"),
                i18n::tr("Status"),
                i18n::tr("Seed"),
            ];
            // Content-fit widths for the double-click auto-size.
            let natural = [0usize, 1, 2].map(|col| {
                share_col_natural(
                    ui,
                    col,
                    &self.entries,
                    &self.stats,
                    &self.rate,
                    &headers[col],
                )
            });

            // Stationary header band (same 26 px as table headers elsewhere).
            let head_rect = ui
                .allocate_rect(egui::Rect::from_min_size(ui.cursor().min, egui::vec2(avail, head_h)), egui::Sense::hover())
                .rect;
            let hpainter = ui.painter();
            let head_bg = crate::ui::widgets::header_fill(ui);
            let line = crate::ui::widgets::border_color(ui);
            let stroke = egui::Stroke::new(1.0, line);
            hpainter.rect_filled(head_rect, 0.0, head_bg);
            hpainter.line_segment(
                [
                    head_rect.left_bottom() + egui::vec2(0.0, -1.0),
                    head_rect.right_bottom() + egui::vec2(0.0, -1.0),
                ],
                stroke,
            );
            let hfont = egui::TextStyle::Body.resolve(ui.style());
            let hcolor = ui.visuals().strong_text_color();
            let mut hx = head_rect.left();
            // Sortable header cells (user request 23.12.2026: sorting only by
            // a click on the header); the Seed action column is not sortable.
            let aligns = [false, true, false, false];
            for col in 0..widths.len() {
                let w = widths[col];
                let label: &str = headers[col].as_str();
                let align_right = aligns[col];
                let cell_rect = egui::Rect::from_min_size(
                    egui::pos2(hx, head_rect.top()),
                    egui::vec2(w, head_h),
                );
                if col < 3 {
                    // Sort zone inset from both edges so a click on the
                    // boundary never lands on a sort rect (user report
                    // 23.12.2026: boundary clicks must not sort).
                    let sort_rect = egui::Rect::from_min_max(
                        egui::pos2(cell_rect.left() + 4.0, cell_rect.top()),
                        egui::pos2(cell_rect.right() - 4.0, cell_rect.bottom()),
                    );
                    let resp = ui.interact(
                        sort_rect,
                        egui::Id::unique(("share_hdr_sort", col)),
                        egui::Sense::click(),
                    );
                    if resp.clicked() {
                        if self.sort_col == Some(col) {
                            self.sort_desc = !self.sort_desc;
                        } else {
                            self.sort_col = Some(col);
                            self.sort_desc = false;
                        }
                        self.selected = None;
                    }
                    if resp.hovered() {
                        hpainter.rect_filled(
                            sort_rect,
                            0,
                            egui::Color32::from_white_alpha(
                                if ui.visuals().dark_mode { 10 } else { 6 },
                            ),
                        );
                    }
                    // Boundary handle: drag resizes, double click auto-sizes,
                    // a single click does nothing (Excel parity, user request
                    // 23.12.2026).
                    let sep = egui::Rect::from_center_size(
                        egui::pos2(cell_rect.right(), cell_rect.center().y),
                        egui::vec2(7.0, head_h),
                    );
                    let sresp = ui.interact(
                        sep,
                        egui::Id::unique(("share_sep", col)),
                        egui::Sense::click_and_drag(),
                    );
                    if sresp.double_clicked() {
                        self.col_w_override[col] = Some(natural[col]);
                    } else if sresp.dragged() {
                        if let Some(p) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                            let left = head_rect.left()
                                + widths[..col].iter().sum::<f32>();
                            self.col_w_override[col] =
                                Some((p.x - left).clamp(60.0, 800.0));
                        }
                    }
                    if sresp.hovered() || sresp.dragged() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                        hpainter.vline(
                            cell_rect.right(),
                            head_rect.y_range().shrink(3.0),
                            egui::Stroke::new(2.0, ui.visuals().weak_text_color()),
                        );
                    }
                }
                let arrow = if self.sort_col == Some(col) {
                    if self.sort_desc {
                        " ▼"
                    } else {
                        " ▲"
                    }
                } else {
                    ""
                };
                let galley = ui.ctx().fonts_mut(|f| {
                    f.layout_no_wrap(format!("{label}{arrow}"), hfont.clone(), hcolor)
                });
                let pos = if align_right {
                    egui::pos2(
                        hx + w - 8.0 - galley.size().x,
                        head_rect.center().y - galley.size().y * 0.5,
                    )
                } else {
                    egui::pos2(hx + 8.0, head_rect.center().y - galley.size().y * 0.5)
                };
                hpainter.galley(pos, galley, hcolor);
                hx += w;
                if col < 3 {
                    hpainter.vline(hx, head_rect.y_range(), stroke);
                }
            }

            egui::ScrollArea::vertical()
                .id_salt("torrent_share_rows")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // Row order follows the header sort (user request
                    // 23.12.2026); the triples drive the pure comparator.
                    let mut ordered: Vec<(Entry, (String, i64, String))> = self
                        .entries
                        .iter()
                        .cloned()
                        .map(|e| {
                            let st = self.stats.get(&e.name).cloned().unwrap_or_default();
                            let rate = self.rate.get(&e.name).copied().unwrap_or(0.0);
                            let triple = (
                                e.name.clone(),
                                e.size,
                                seeder_status_text(&st, rate),
                            );
                            (e, triple)
                        })
                        .collect();
                    if let Some(col) = self.sort_col {
                        let desc = self.sort_desc;
                        ordered.sort_by(|a, b| share_triple_cmp(col, desc, &a.1, &b.1));
                    }
                    let mut ctx_menu: Option<(usize, &'static str)> = None;
                    for (ri, (entry, _)) in ordered.iter().enumerate() {
                        let name = entry.name.clone();
                        let stats = self.stats.get(&name).cloned().unwrap_or_default();
                        let rate = self.rate.get(&name).copied().unwrap_or(0.0);
                        let pending = self.pending.get(&name).cloned();
                        let seeding = self.seeding_state(&name);
                        let row_rect = ui
                            .allocate_rect(
                                egui::Rect::from_min_size(
                                    ui.cursor().min,
                                    egui::vec2(avail, row_h),
                                ),
                                egui::Sense::hover(),
                            )
                            .rect;
                        let selected = self.selected == Some(ri);
                        let painter = ui.painter().with_clip_rect(row_rect);
                        if selected {
                            painter.rect_filled(row_rect, 0.0, ui.visuals().selection.bg_fill);
                        }
                        let text_color = ui.visuals().text_color();
                        let mono = egui::TextStyle::Monospace.resolve(ui.style());
                        let body = egui::TextStyle::Body.resolve(ui.style());
                        // Model
                        let galley = ui.ctx().fonts_mut(|f| {
                            f.layout_no_wrap(
                                name.clone(),
                                mono.clone(),
                                if selected { ui.visuals().strong_text_color() } else { text_color },
                            )
                        });
                        painter.galley(
                            egui::pos2(
                                row_rect.left() + 8.0,
                                row_rect.center().y - galley.size().y * 0.5,
                            ),
                            galley,
                            if selected { ui.visuals().strong_text_color() } else { text_color },
                        );
                        // Size (right aligned)
                        let size_text = i18n::format_bytes(Some(entry.size));
                        let galley = ui.ctx().fonts_mut(|f| {
                            f.layout_no_wrap(size_text, body.clone(), text_color)
                        });
                        painter.galley(
                            egui::pos2(
                                row_rect.left() + model_w + size_w - 8.0 - galley.size().x,
                                row_rect.center().y - galley.size().y * 0.5,
                            ),
                            galley,
                            text_color,
                        );
                        // Status
                        let status_text = seeder_status_text(&stats, rate);
                        let galley = ui.ctx().fonts_mut(|f| {
                            f.layout_no_wrap(status_text, body.clone(), text_color)
                        });
                        painter.galley(
                            egui::pos2(
                                row_rect.left() + model_w + size_w + 8.0,
                                row_rect.center().y - galley.size().y * 0.5,
                            ),
                            galley,
                            text_color,
                        );
                        // Row grid lines
                        painter.vline(row_rect.left() + model_w, row_rect.y_range(), stroke);
                        painter.vline(row_rect.left() + model_w + size_w, row_rect.y_range(), stroke);
                        painter.hline(row_rect.x_range(), row_rect.bottom() - 0.5, stroke);

                        // Selection area excludes the action column; anchored
                        // at the row's TOP-left (left_bottom shifted the hit
                        // area one row down).
                        let select_rect = Rect::from_min_size(
                            row_rect.left_top(),
                            egui::vec2(avail - action_w, row_h),
                        );
                        let resp = ui.interact(
                            select_rect,
                            egui::Id::unique(("share_row", ri)),
                            egui::Sense::click(),
                        );
                        if resp.clicked() {
                            self.selected = Some(ri);
                        }
                        super::widgets::context_menu_close_away(
                            &resp,
                            &mut self.ctx_menu_rect,
                            |ui| {
                                if super::widgets::menu_item(ui, &i18n::tr("Seed"), true) {
                                    ctx_menu = Some((ri, "seed"));
                                    ui.close();
                                }
                                if super::widgets::menu_item(ui, &i18n::tr("Stop"), true) {
                                    ctx_menu = Some((ri, "stop"));
                                    ui.close();
                                }
                                if super::widgets::menu_item(
                                    ui,
                                    &i18n::tr("Save .torrent with web seed"),
                                    true,
                                ) {
                                    ctx_menu = Some((ri, "webseed"));
                                    ui.close();
                                }
                                if super::widgets::menu_item(
                                    ui,
                                    &i18n::tr("Copy magnet link"),
                                    true,
                                ) {
                                    ctx_menu = Some((ri, "copy"));
                                    ui.close();
                                }
                            },
                        );

                        // Per-row seeding toggle button (action column),
                        // anchored at the row's top-left inside the row.
                        let btn_rect = Rect::from_min_size(
                            row_rect.left_top() + egui::vec2(avail - action_w + 6.0, 3.0),
                            egui::vec2(action_w - 12.0, row_h - 6.0),
                        );
                        let btn_resp = ui.interact(btn_rect, egui::Id::unique(("share_btn", ri)), egui::Sense::click());
                        let label = seed_button_label(pending.as_ref(), seeding);
                        let galley = ui.ctx().fonts_mut(|f| {
                            f.layout_no_wrap(label.clone(), body.clone(), ui.visuals().strong_text_color())
                        });
                        let bg = ui.visuals().widgets.inactive.bg_fill;
                        ui.painter().rect_filled(btn_rect, 3.0, bg);
                        ui.painter().rect_stroke(
                            btn_rect,
                            3.0,
                            egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
                            egui::StrokeKind::Inside,
                        );
                        ui.painter().galley(
                            btn_rect.center() - galley.size() * 0.5,
                            galley,
                            ui.visuals().strong_text_color(),
                        );
                        if btn_resp.clicked() {
                            toggle = Some((name.clone(), !seeding));
                        }
                        let hover = btn_resp.hovered();
                        if hover {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                    }
                    if let Some((ri, action)) = ctx_menu {
                        row_action = Some((ri, match action {
                            "seed" => "seed_on",
                            "stop" => "seed_off",
                            "webseed" => "webseed",
                            _ => "copy",
                        }));
                    }
                });
        });

        if let Some((name, desired)) = toggle {
            self.request_seed(&name, desired);
        }
        if let Some((idx, action)) = row_action {
            if let Some(entry) = self.entries.get(idx).cloned() {
                match action {
                    "webseed" => self.save_webseed(&entry),
                    "copy" => self.copy_magnet(&entry),
                    "seed_on" => self.request_seed(&entry.name, true),
                    _ => self.request_seed(&entry.name, false),
                }
            }
        }
        if close {
            self.should_close = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeder_status_captions_follow_original_format() {
        let stopped = crate::ipc::SeederStats::default();
        assert_eq!(seeder_status_text(&stopped, 0.0), i18n::tr("Stopped"));
        let stats = crate::ipc::SeederStats {
            seeding: true,
            peers: 2,
            uploaded: 2048,
        };
        let text = seeder_status_text(&stats, 340.5);
        assert!(text.contains("2 peers"));
        assert!(text.contains("340.5 kB/s"));
        assert!(text.contains(&i18n::format_bytes(Some(2048))));
    }

    #[test]
    fn seed_button_labels_show_pending_states() {
        let pending_on = PendingSeed { desired: true, since: Instant::now() };
        let pending_off = PendingSeed { desired: false, since: Instant::now() };
        assert_eq!(seed_button_label(Some(&pending_on), false), i18n::tr("Starting…"));
        assert_eq!(seed_button_label(Some(&pending_off), true), i18n::tr("Stopping…"));
        assert_eq!(seed_button_label(None, true), i18n::tr("Stop"));
        assert_eq!(seed_button_label(None, false), i18n::tr("Seed"));
    }

    #[test]
    fn share_header_sort_orders_each_column_with_direction() {
        let a = ("beta.basalt".to_string(), 100, "Stopped".to_string());
        let b = ("alpha.basalt".to_string(), 300, "Seeding: 2 peers".to_string());
        // Model: case-insensitive name.
        assert_eq!(share_triple_cmp(0, false, &a, &b), std::cmp::Ordering::Greater);
        assert_eq!(share_triple_cmp(0, true, &a, &b), std::cmp::Ordering::Less);
        // Size: numeric.
        assert_eq!(share_triple_cmp(1, false, &a, &b), std::cmp::Ordering::Less);
        assert_eq!(share_triple_cmp(1, true, &a, &b), std::cmp::Ordering::Greater);
        // Status: case-insensitive caption.
        assert_eq!(
            share_triple_cmp(2, false, &a, &b),
            std::cmp::Ordering::Greater
        );
        // Equal keys keep a stable direction (no panic, no swap surprise).
        let c = a.clone();
        assert_eq!(share_triple_cmp(2, true, &a, &c), std::cmp::Ordering::Equal);
    }
}
