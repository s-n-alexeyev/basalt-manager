//! Torrent search dialog: keyword lookup across selected sources (async), a
//! results list, and magnet-link paste/open. Mirrors `TorrentSearchDialog`.

use std::sync::mpsc;

use egui::Ui;

use crate::i18n;
use crate::torrent::fetch::{self, SearchResult, TORRENT_SOURCES};
use crate::torrent::search::{self, TorrentRow};
use crate::ui::Shared;

pub struct TorrentSearchApp {
    shared: Shared,
    query: String,
    sources: Vec<String>,
    show_all: bool,
    searching: bool,
    search_rx: Option<mpsc::Receiver<SearchResult>>,
    results: Vec<TorrentRow>,
    status: String,
    magnet_input: String,
    prefill: Option<String>,
    /// Set by the Close button; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
}

impl TorrentSearchApp {
    pub(crate) fn new(shared: Shared, prefill: Option<String>) -> Self {
        let cfg = shared.config();
        let sources = if cfg.torrent_sources.is_empty() {
            TORRENT_SOURCES.iter().map(|s| s.to_string()).collect()
        } else {
            cfg.torrent_sources.clone()
        };
        let query = prefill.clone().unwrap_or_default();
        let mut app = Self {
            shared,
            query,
            sources,
            show_all: false,
            searching: false,
            search_rx: None,
            results: Vec::new(),
            status: String::new(),
            magnet_input: String::new(),
            prefill,
            should_close: false,
        };
        // Auto-search on open if prefilled.
        if app.prefill.take().is_some() && !app.query.trim().is_empty() {
            app.start_search();
        }
        app
    }

    fn start_search(&mut self) {
        if self.searching || self.query.trim().is_empty() {
            return;
        }
        self.searching = true;
        self.status = String::new();
        let (tx, rx) = mpsc::channel();
        self.search_rx = Some(rx);
        let query = self.query.clone();
        let sources = self.sources.clone();
        let rt = self.shared.rt.clone();
        rt.spawn(async move {
            let result = fetch::search_torrents(&query, &sources).await;
            let _ = tx.send(result);
        });
    }

    fn displayed_rows(&self) -> Vec<TorrentRow> {
        if self.show_all {
            return self.results.clone();
        }
        let thr = search::relevance_threshold(&self.query).max(1);
        self.results
            .iter()
            .filter(|r| search::relevance(&self.query, &r.name) >= thr)
            .cloned()
            .collect()
    }

    fn open_magnet(&self, magnet: &str) {
        let normalized = search::normalize_magnet(magnet);
        let target = if normalized.is_empty() { magnet } else { normalized.as_str() };
        let _ = open::that(target);
    }
}

impl TorrentSearchApp {
    /// Render the dialog into `ui` (host viewport or legacy window).
    pub fn render(&mut self, ui: &mut Ui) {
        // Escape closes the dialog (Qt QDialog reject parity).
        if super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }

        // Poll search results.
        if let Some(rx) = &self.search_rx {
            if let Ok(result) = rx.try_recv() {
                self.results = result.rows;
                self.searching = false;
                self.search_rx = None;
                let mut status = format!("{} rows", self.results.len());
                if !result.failed.is_empty() {
                    let failed: Vec<String> =
                        result.failed.iter().map(|(s, e)| format!("{s}: {e}")).collect();
                    status.push_str(&format!(" · failed: {}", failed.join(", ")));
                }
                self.status = status;
            }
        }
        if self.searching {
            ui.ctx().request_repaint();
        }

        let mut close = false;
        egui::CentralPanel::default().show(ui, |ui| {
            // Search row.
            ui.horizontal(|ui| {
                ui.label(i18n::tr("Sources:"));
                for source in TORRENT_SOURCES {
                    let mut on = self.sources.contains(&source.to_string());
                    if ui.checkbox(&mut on, *source).changed() {
                        if on {
                            self.sources.push(source.to_string());
                        } else {
                            self.sources.retain(|s| s != source);
                        }
                    }
                }
                ui.checkbox(&mut self.show_all, i18n::tr("Show all"));
            });
            ui.horizontal(|ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.query)
                        .hint_text(i18n::tr("Search torrents…"))
                        .desired_width(f32::INFINITY),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    self.start_search();
                }
                if ui.button(i18n::tr("Search")).clicked() {
                    self.start_search();
                }
                if self.searching {
                    ui.spinner();
                }
            });

            // Magnet row.
            ui.horizontal(|ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.magnet_input)
                        .hint_text(i18n::tr("Paste magnet link…"))
                        .desired_width(f32::INFINITY),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    self.open_magnet(&self.magnet_input.clone());
                }
                if ui.button(i18n::tr("Open magnet")).clicked() {
                    self.open_magnet(&self.magnet_input.clone());
                }
            });
            if !self.status.is_empty() {
                ui.label(egui::RichText::new(&self.status).small().weak());
            }
            ui.separator();

            // Results.
            let rows = self.displayed_rows();
            if rows.is_empty() {
                if !self.searching {
                    ui.label(i18n::tr("No results."));
                }
            } else {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for row in rows {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(egui::RichText::new(&row.name).monospace());
                                let mut sub = row.source.clone();
                                if row.size > 0 {
                                    sub.push_str(&format!(" · {}", i18n::format_bytes(Some(row.size))));
                                }
                                if row.seeds > 0 {
                                    sub.push_str(&format!(" · {} seeds", row.seeds));
                                }
                                ui.label(egui::RichText::new(sub).small().weak());
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if !row.magnet.is_empty() {
                                    if ui.button(i18n::tr("Open")).clicked() {
                                        self.open_magnet(&row.magnet);
                                    }
                                }
                                if !row.detail.is_empty() {
                                    if ui.button(i18n::tr("Page")).clicked() {
                                        let _ = open::that(&row.detail);
                                    }
                                }
                            });
                        });
                        ui.separator();
                    }
                });
            }

            ui.horizontal(|ui| {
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

