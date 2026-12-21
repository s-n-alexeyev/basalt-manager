//! Torrent distribution dialog — parity with `TorrentShareDialog`: a table
//! (Model / Size / Status / Seed checkbox) with row selection, live seeder
//! status captions, and the bottom action row (Save .torrent with web seed /
//! Copy magnet link / stretch / Close).

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::Ui;

use crate::i18n;
use crate::torrent::create::{magnet_link, torrent_with_url_list};
use crate::torrent::{load_torrent_registry, DEFAULT_TORRENT_TRACKERS};
use crate::ui::widgets::{TableConfig, TableState, UiCell, UiRow};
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

pub struct TorrentShareApp {
    shared: Shared,
    entries: Vec<Entry>,
    table_state: TableState,
    selected: Option<usize>,
    /// Live seeder status per model (original `_seeder_status_text` inputs).
    stats: HashMap<String, crate::ipc::SeederStats>,
    /// `(uploaded, at)` per model for the kB/s rate caption.
    rate_prev: HashMap<String, (u64, Instant)>,
    rate: HashMap<String, f64>,
    last_refresh: Instant,
    pending_clipboard: Option<String>,
    /// Set by the Close button; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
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

impl TorrentShareApp {
    pub(crate) fn new(shared: Shared) -> Self {
        Self {
            shared,
            entries: load_entries(),
            table_state: TableState::default(),
            selected: None,
            stats: HashMap::new(),
            rate_prev: HashMap::new(),
            rate: HashMap::new(),
            last_refresh: Instant::now(),
            pending_clipboard: None,
            should_close: false,
        }
    }

    /// Refresh live seeder status (~1 s cadence): in-process reads the
    /// shared seeder map, a dialog child asks the tray daemon over IPC.
    fn refresh_stats(&mut self) {
        let now = Instant::now();
        if now.duration_since(self.last_refresh) < Duration::from_secs(1) {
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
            self.stats.insert(entry.name.clone(), stats);
        }
    }

    /// Seed checkbox toggled: start or stop the seeder (original
    /// `_on_item_changed` on the Seed column).
    fn toggle_seeding(&mut self, name: &str) {
        let stats = self.stats.get(name).cloned().unwrap_or_default();
        if stats.seeding || self.entry_seeding(name) {
            super::stop_seeding(&self.shared, name);
            self.entries = load_entries();
            return;
        }
        let Some(spec) = self.seeder_spec(name) else {
            return;
        };
        super::start_seeding(self.shared.clone(), spec);
        self.entries = load_entries();
    }

    fn entry_seeding(&self, name: &str) -> bool {
        self.entries
            .iter()
            .find(|e| e.name == name)
            .map(|e| e.seeding)
            .unwrap_or(false)
    }

    /// Rebuild the seeding spec from the registry entry (same construction
    /// as `resume_seeders`).
    fn seeder_spec(&self, name: &str) -> Option<crate::torrent::seeder::SeederSpec> {
        let cfg = self.shared.config();
        let models_dir = {
            let d = cfg.models_dir.trim();
            if d.is_empty() {
                crate::paths::default_models_dir()
            } else {
                crate::util::expanduser(d)
            }
        };
        let entry = self.entries.iter().find(|e| e.name == name)?;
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
        let port = if entry.webseed_port != 0 {
            entry.webseed_port
        } else {
            self.shared.with_config(|c| c.webseed_port)
        };
        let url_list: Vec<String> = if entry.files.len() == 1 {
            vec![format!("http://127.0.0.1:{port}/{}", entry.files[0])]
        } else {
            vec![format!("http://127.0.0.1:{port}/")]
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

        self.refresh_stats();
        ui.ctx().request_repaint_after(Duration::from_millis(500));

        let mut close = false;
        let mut toggle_name: Option<String> = None;
        let mut action: Option<(usize, &'static str)> = None;

        // Bottom action row (original `btns`): web seed save + magnet copy on
        // the left, Close on the right; both actions need a selected row.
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
                    action = self.selected.map(|i| (i, "webseed"));
                }
                if ui
                    .add_enabled(has_row, egui::Button::new(i18n::tr("Copy magnet link")))
                    .clicked()
                {
                    action = self.selected.map(|i| (i, "copy"));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(i18n::tr("Close")).clicked() {
                        close = true;
                    }
                });
            });
        });

        egui::CentralPanel::default().show(ui, |ui| {
            let rows: Vec<UiRow> = self
                .entries
                .iter()
                .map(|entry| {
                    let stats = self.stats.get(&entry.name).cloned().unwrap_or_default();
                    let rate = self.rate.get(&entry.name).copied().unwrap_or(0.0);
                    let name_cell = UiCell::new(entry.name.clone()).mono().tip_text(entry.name.clone());
                    let size_cell = UiCell::new(i18n::format_bytes(Some(entry.size))).right();
                    let status_cell = UiCell::new(seeder_status_text(&stats, rate));
                    let seed_cell = UiCell::new("").check(stats.seeding || entry.seeding);
                    UiRow::new(vec![name_cell, size_cell, status_cell, seed_cell])
                })
                .collect();
            let headers = [
                i18n::tr("Model"),
                i18n::tr("Size"),
                i18n::tr("Status"),
                i18n::tr("Seed"),
            ];
            let outcome = crate::ui::widgets::table(
                ui,
                &mut self.table_state,
                TableConfig::new("torrent_share", &headers, &rows)
                    .selectable(true)
                    .selected(self.selected)
                    .stretch(Some(0))
                    .stretch_min_content(true)
                    .row_height(24.0)
                    .header_height(26.0),
            );
            if let Some(ri) = outcome.clicked_row {
                self.selected = Some(ri);
            }
            if let Some((ri, col)) = outcome.check_toggle {
                if col == 3 {
                    if let Some(entry) = self.entries.get(ri) {
                        toggle_name = Some(entry.name.clone());
                    }
                }
            }
        });

        if let Some(name) = toggle_name {
            self.toggle_seeding(&name);
        }
        if let Some((idx, kind)) = action {
            if let Some(entry) = self.entries.get(idx).cloned() {
                match kind {
                    "webseed" => self.save_webseed(&entry),
                    _ => self.copy_magnet(&entry),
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
}
