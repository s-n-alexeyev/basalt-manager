//! Torrent distribution dialog: lists the torrents in the registry, manages
//! active seeders (stop), copies magnet links, and saves a `.torrent` with an
//! HTTP webseed url-list. Mirrors `TorrentShareDialog`.

use std::path::PathBuf;

use egui::Ui;

use crate::i18n;
use crate::torrent::create::{magnet_link, torrent_with_url_list};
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
        let torrent_path = PathBuf::from(obj.get("torrent_path").and_then(|v| v.as_str()).unwrap_or(""));
        let webseed_port = obj.get("webseed_port").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
        out.push(Entry {
            name: name.to_string(),
            size,
            seeding,
            info_hash,
            trackers,
            torrent_path,
            webseed_port,
        });
    }
    out
}

pub struct TorrentShareApp {
    shared: Shared,
    entries: Vec<Entry>,
    status: String,
    status_ok: bool,
    pending_clipboard: Option<String>,
    /// Set by the Close button; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
}

impl TorrentShareApp {
    pub(crate) fn new(shared: Shared) -> Self {
        Self {
            shared,
            entries: load_entries(),
            status: String::new(),
            status_ok: true,
            pending_clipboard: None,
            should_close: false,
        }
    }

    fn copy_magnet(&mut self, entry: &Entry) {
        let trackers = if entry.trackers.is_empty() {
            DEFAULT_TORRENT_TRACKERS.iter().map(|s| s.to_string()).collect()
        } else {
            entry.trackers.clone()
        };
        let link = magnet_link(&entry.info_hash, &entry.name, &trackers);
        // egui clipboard is set via the output; store for the next frame.
        self.status = i18n::tr("The magnet link was copied to the clipboard");
        self.status_ok = true;
        self.pending_clipboard = Some(link);
        let title = self.shared.with_config(|c| c.service.clone());
        crate::notify::notify(&title, &i18n::tr("The magnet link was copied to the clipboard"));
    }

    fn save_webseed(&mut self, entry: &Entry) {
        if !entry.torrent_path.is_file() {
            self.status = i18n::tr("The .torrent file is missing.");
            self.status_ok = false;
            return;
        }
        let port = if entry.webseed_port != 0 {
            entry.webseed_port
        } else {
            self.shared.with_config(|c| c.webseed_port)
        };
        let url_list = vec![format!("http://127.0.0.1:{port}/{}", entry.name)];
        match std::fs::read(&entry.torrent_path) {
            Ok(blob) => match torrent_with_url_list(&blob, &url_list) {
                Ok(new_blob) => {
                    let dir = crate::paths::torrents_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    let out = dir.join(format!("{}.webseed.torrent", entry.name));
                    match std::fs::write(&out, new_blob) {
                        Ok(()) => {
                            self.status = i18n::tr_f("Web seed torrent saved: {path}", &[("path", &out.to_string_lossy())]);
                            self.status_ok = true;
                            let title = self.shared.with_config(|c| c.service.clone());
                            crate::notify::notify(
                                &title,
                                &self.status,
                            );
                        }
                        Err(e) => {
                            self.status = i18n::tr_f("Could not save: {err}", &[("err", &e.to_string())]);
                            self.status_ok = false;
                            let title = self.shared.with_config(|c| c.service.clone());
                            crate::notify::notify(&title, &self.status);
                        }
                    }
                }
                Err(e) => {
                    self.status = i18n::tr_f("Could not create the torrent file: {err}", &[("err", &e)]);
                    self.status_ok = false;
                    let title = self.shared.with_config(|c| c.service.clone());
                    crate::notify::notify(&title, &self.status);
                }
            },
            Err(e) => {
                self.status = i18n::tr_f("Could not read the .torrent: {err}", &[("err", &e.to_string())]);
                self.status_ok = false;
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

        let mut close = false;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading(i18n::tr("Torrent distribution"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(i18n::tr("Close")).clicked() {
                        close = true;
                    }
                    if ui.button(i18n::tr("Refresh")).clicked() {
                        self.entries = load_entries();
                    }
                });
            });

            if self.entries.is_empty() {
                ui.add_space(8.0);
                ui.label(i18n::tr("No torrents yet. Share a model from the Models Manager to seed it."));
            } else {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    // Snapshot names to avoid borrowing self.entries while mutating status.
                    let names: Vec<String> = self.entries.iter().map(|e| e.name.clone()).collect();
                    let mut stop_name: Option<String> = None;
                    let mut copy_idx: Option<usize> = None;
                    let mut webseed_idx: Option<usize> = None;
                    for (i, name) in names.iter().enumerate() {
                        let entry = &self.entries[i];
                        let active = self
                            .shared
                            .seeders
                            .lock()
                            .map(|m| m.contains_key(name))
                            .unwrap_or(false);
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(egui::RichText::new(name).monospace());
                                let mut sub = format!("{}", i18n::format_bytes(Some(entry.size)));
                                sub.push_str(if active || entry.seeding {
                                    " · seeding"
                                } else {
                                    " · stopped"
                                });
                                if entry.webseed_port != 0 {
                                    sub.push_str(&format!(" · webseed :{}", entry.webseed_port));
                                }
                                ui.label(egui::RichText::new(sub).small().weak());
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button(i18n::tr("Copy magnet")).clicked() {
                                    copy_idx = Some(i);
                                }
                                if ui.button(i18n::tr("Save .torrent")).clicked() {
                                    webseed_idx = Some(i);
                                }
                                if active {
                                    if ui.button(i18n::tr("Stop")).clicked() {
                                        stop_name = Some(name.clone());
                                    }
                                }
                            });
                        });
                        ui.separator();
                    }
                    if let Some(i) = copy_idx {
                        let e = self.entries[i].clone();
                        self.copy_magnet(&e);
                    }
                    if let Some(i) = webseed_idx {
                        let e = self.entries[i].clone();
                        self.save_webseed(&e);
                    }
                    if let Some(name) = stop_name {
                        crate::ui::stop_seeding(&self.shared, &name);
                        self.entries = load_entries();
                        self.status = i18n::tr("Seeding stopped");
                        self.status_ok = true;
                    }
                });
            }

            if !self.status.is_empty() {
                let color = if self.status_ok {
                    egui::Color32::GREEN
                } else {
                    egui::Color32::RED
                };
                ui.colored_label(color, &self.status);
            }
        });
        if close {
            self.should_close = true;
        }
    }
}

