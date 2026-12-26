//! Torrent search dialog — parity with `TorrentSearchDialog`: sources menu
//! button + "Show all", search field with Search/Stop, magnet paste row with
//! Open magnet, hint + status labels, a sortable results table (Name/Size/
//! Seeds/Source) with an Open/Copy magnet context menu, and Close.

use std::collections::HashMap;
use std::sync::mpsc;

use egui::Ui;

use crate::i18n;
use crate::torrent::fetch::{self, SearchResult, LOCAL_SOURCE, TORRENT_SOURCES};
use crate::torrent::search::{self, TorrentRow};
use crate::torrent::load_torrent_registry;
use crate::ui::widgets::{TableConfig, TableState, UiCell, UiRow};
use crate::ui::Shared;

pub struct TorrentSearchApp {
    shared: Shared,
    query: String,
    sources: Vec<String>,
    show_all: bool,
    searching: bool,
    search_rx: Option<mpsc::Receiver<SearchResult>>,
    /// Merged rows of the last search (before relevance filtering).
    all_rows: Vec<TorrentRow>,
    counts: HashMap<String, usize>,
    failed: Vec<(String, String)>,
    search_done: bool,
    /// Transient status messages (copy feedback, hash notice, network error).
    message: Option<String>,
    magnet_input: String,
    sort_col: Option<usize>,
    sort_desc: bool,
    table_state: TableState,
    selected: Option<usize>,
    /// Clipboard text applied on the next frame (egui writes via the output).
    pending_copy: Option<String>,
    /// Set by the Close button; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
}

/// Results shown in the table: relevance filter unless "Show all".
pub fn displayed_rows(query: &str, rows: &[TorrentRow], show_all: bool) -> Vec<TorrentRow> {
    if show_all {
        return rows.to_vec();
    }
    let thr = search::relevance_threshold(query).max(1);
    rows.iter()
        .filter(|r| search::relevance(query, &r.name) >= thr)
        .cloned()
        .collect()
}

/// Original `_render_search_status` text for the finished search.
pub fn search_status_text(
    query: &str,
    count: usize,
    raw_total: usize,
    counts: &HashMap<String, usize>,
    failed: &[(String, String)],
    show_all: bool,
    sources: &[String],
) -> String {
    let mut parts: Vec<String> = Vec::new();
    for source in sources {
        if let Some((_, err)) = failed.iter().find(|(s, _)| s == source) {
            parts.push(format!("{source}: {err}"));
        } else {
            parts.push(format!("{}: {}", source, counts.get(source).copied().unwrap_or(0)));
        }
    }
    if count == 0 && raw_total > 0 && !show_all {
        return i18n::tr_f("No relevant matches for {query}.", &[("query", query)]);
    }
    i18n::tr_f(
        "Torrents found: {count} — {sources}",
        &[("count", &count.to_string()), ("sources", &parts.join(" · "))],
    )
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
            all_rows: Vec::new(),
            counts: HashMap::new(),
            failed: Vec::new(),
            search_done: false,
            message: None,
            magnet_input: String::new(),
            sort_col: None,
            sort_desc: false,
            table_state: TableState::default().with_key("torrent_search.results"),
            selected: None,
            pending_copy: None,
            should_close: false,
        };
        // Auto-search on open if prefilled.
        if !app.query.trim().is_empty() {
            app.start_search();
        }
        app
    }

    fn persist_sources(&mut self) {
        let mut cfg = self.shared.cfg.lock().unwrap();
        cfg.torrent_sources = self.sources.clone();
    }

    fn start_search(&mut self) {
        let query = self.query.trim().to_string();
        if query.is_empty() || self.searching || self.sources.is_empty() {
            return;
        }
        // Magnet / info hash pasted into the search field opens directly.
        if !search::normalize_magnet(&query).is_empty() {
            self.open_magnet(&query);
            return;
        }
        if query.chars().count() == 64 && query.chars().all(|c| c.is_ascii_hexdigit()) {
            self.message = Some(i18n::tr(
                "This is a file hash (SHA-256), not a torrent info-hash (40 characters).",
            ));
            return;
        }
        self.searching = true;
        self.message = None;
        self.search_done = false;
        self.search_rx = None;
        let (tx, rx) = mpsc::channel();
        self.search_rx = Some(rx);
        let rt = self.shared.rt.clone();
        let sources = self.sources.clone();
        rt.spawn(async move {
            let result = fetch::search_torrents(&query, &sources).await;
            let _ = tx.send(result);
        });
    }

    fn open_magnet(&mut self, text: &str) {
        let normalized = search::normalize_magnet(text);
        let target = if normalized.is_empty() { text } else { normalized.as_str() };
        if target.is_empty() {
            return;
        }
        if open::that(target).is_err() {
            // Original `_open_magnet`: fall back to copying the link.
            self.copy_text(target);
        }
    }

    fn copy_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.message = Some(i18n::tr("The magnet link was copied to the clipboard"));
        self.pending_copy = Some(text.to_string());
    }

    /// Row action (context menu): open or copy the magnet; without a magnet
    /// the detail page opens instead.
    fn row_action(&mut self, row: &TorrentRow, copy: bool) {
        if !row.magnet.is_empty() {
            if copy {
                self.copy_text(&row.magnet);
            } else {
                self.open_magnet(&row.magnet);
            }
            return;
        }
        if !row.detail.is_empty() {
            let _ = open::that(&row.detail);
        }
    }

    fn displayed(&self) -> Vec<TorrentRow> {
        let mut rows = displayed_rows(&self.query, &self.all_rows, self.show_all);
        if let Some(col) = self.sort_col {
            rows.sort_by(|a, b| {
                let ord = match col {
                    0 => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                    1 => a.size.cmp(&b.size),
                    2 => a.seeds.cmp(&b.seeds),
                    _ => a.source.to_lowercase().cmp(&b.source.to_lowercase()),
                };
                if self.sort_desc {
                    ord.reverse()
                } else {
                    ord
                }
            });
        }
        rows
    }
}

impl TorrentSearchApp {
    /// Render the dialog into `ui` (host viewport or legacy window).
    pub fn render(&mut self, ui: &mut Ui) {
        // Escape closes the dialog (Qt QDialog reject parity).
        if super::esc_pressed(ui) {
            self.persist_sources();
            self.should_close = true;
            return;
        }

        // Poll search results.
        if let Some(rx) = self.search_rx.as_ref() {
            if let Ok(result) = rx.try_recv() {
                self.searching = false;
                self.search_rx = None;
                self.all_rows = result.rows.clone();
                self.counts = result.counts.clone();
                self.failed = result.failed.clone();
                self.search_done = true;
                if result.rows.is_empty() && !result.failed.is_empty() {
                    self.message = result
                        .failed
                        .first()
                        .map(|(_, e)| e.clone())
                        .filter(|e| !e.is_empty());
                }
            }
        }
        if self.searching {
            ui.ctx().request_repaint();
        }

        let mut close = false;
        let mut row_action: Option<(usize, bool)> = None;

        // Unified top toolbar (user request 26.12.2026): sources menu, Show
        // all, search field + Search/Stop, magnet field + Open magnet and
        // Close in one top panel — the old bottom Close row is gone.
        let bar = egui::Panel::top("search_toolbar")
            .show_separator_line(false)
            .frame(crate::ui::widgets::toolbar_frame(ui));
        bar.show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let enabled = self.sources.len();
                let total = TORRENT_SOURCES.len();
                let label = i18n::tr_f(
                    "Sources: {enabled} of {total}",
                    &[
                        ("enabled", &enabled.to_string()),
                        ("total", &total.to_string()),
                    ],
                );
                ui.menu_button(label, |ui| {
                    for source in TORRENT_SOURCES {
                        let mut on = self.sources.contains(&source.to_string());
                        if ui.checkbox(&mut on, *source).changed() {
                            if on {
                                if !self.sources.iter().any(|s| s == source) {
                                    self.sources.push(source.to_string());
                                }
                            } else {
                                self.sources.retain(|s| s != source);
                            }
                        }
                    }
                });
                ui.checkbox(&mut self.show_all, i18n::tr("Show all")).on_hover_text(i18n::tr(
                    "Show every returned row, including results that share no words with the query.",
                ));
                crate::ui::widgets::tool_separator(ui);
                let resp = ui.add(
                    crate::ui::widgets::text_field(&mut self.query)
                        .hint_text(i18n::tr("Search torrents…"))
                        .desired_width(200.0),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    self.start_search();
                }
                if self.searching {
                    if crate::ui::widgets::tool_button(
                        ui,
                        crate::ui::vector_icons::VectorIcon::Stop,
                        &i18n::tr("Stop"),
                        true,
                    )
                    .clicked()
                    {
                        self.searching = false;
                        self.search_rx = None;
                    }
                } else {
                    let can = !self.query.trim().is_empty() && !self.sources.is_empty();
                    if crate::ui::widgets::tool_button(
                        ui,
                        crate::ui::vector_icons::VectorIcon::Search,
                        &i18n::tr("Search"),
                        can,
                    )
                    .clicked()
                    {
                        self.start_search();
                    }
                }
                crate::ui::widgets::tool_separator(ui);
                let mresp = ui.add(
                    crate::ui::widgets::text_field(&mut self.magnet_input)
                        .hint_text(i18n::tr("Paste magnet link…"))
                        .desired_width(200.0),
                );
                let magnet_enter =
                    mresp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let can_open = !search::normalize_magnet(&self.magnet_input).is_empty();
                let open_clicked = crate::ui::widgets::tool_button(
                    ui,
                    crate::ui::vector_icons::VectorIcon::Link,
                    &i18n::tr("Open magnet"),
                    can_open,
                )
                .clicked();
                if magnet_enter || open_clicked {
                    let text = self.magnet_input.clone();
                    self.open_magnet(&text);
                }
                crate::ui::widgets::tool_separator(ui);
                if crate::ui::widgets::tool_button(
                    ui,
                    crate::ui::vector_icons::VectorIcon::Close,
                    &i18n::tr("Close"),
                    true,
                )
                .clicked()
                {
                    close = true;
                }
            });
        });

        egui::CentralPanel::no_frame().show(ui, |ui| {
            // Hint label (gray, word wrap) + status label.
            ui.add(
                egui::Label::new(
                    egui::RichText::new(i18n::tr(
                        "Torrent indexes are searched by name; a magnet link or a 40-character info hash pasted above opens without searching.",
                    ))
                    .weak()
                    .small(),
                )
                .wrap(),
            );
            let status = if self.searching {
                Some(i18n::tr("Searching…"))
            } else if let Some(m) = &self.message {
                Some(m.clone())
            } else if self.search_done {
                let count = displayed_rows(&self.query, &self.all_rows, self.show_all).len();
                let mut sources: Vec<String> = self
                    .sources
                    .iter()
                    .filter(|s| TORRENT_SOURCES.contains(&s.as_str()))
                    .cloned()
                    .collect();
                sources.sort_by_key(|s| TORRENT_SOURCES.iter().position(|x| *x == s.as_str()).unwrap_or(usize::MAX));
                Some(search_status_text(
                    &self.query,
                    count,
                    self.all_rows.len(),
                    &self.counts,
                    &self.failed,
                    self.show_all,
                    &sources,
                ))
            } else {
                None
            };
            if let Some(s) = status {
                ui.add(egui::Label::new(egui::RichText::new(s)).wrap());
            }
            ui.add_space(6.0);

            // Results table (Name / Size / Seeds / Source).
            let rows = self.displayed();
            let seeding: std::collections::HashSet<String> = {
                let reg = load_torrent_registry();
                reg.iter()
                    .filter(|(_, v)| v.get("seeding").and_then(|s| s.as_bool()).unwrap_or(false))
                    .map(|(k, _)| k.clone())
                    .collect()
            };
            let table_rows: Vec<UiRow> = rows
                .iter()
                .map(|r| {
                    let own = r.source == LOCAL_SOURCE;
                    let seeds_text = if own && seeding.contains(&r.name) {
                        i18n::tr("Seeding")
                    } else {
                        r.seeds.to_string()
                    };
                    let size_text = if r.size > 0 {
                        i18n::format_bytes(Some(r.size))
                    } else {
                        "—".to_string()
                    };
                    UiRow::new(vec![
                        UiCell::new(r.name.clone()).tip_text(r.name.clone()),
                        UiCell::new(size_text),
                        UiCell::new(seeds_text),
                        UiCell::new(r.source.clone()),
                    ])
                })
                .collect();
            let headers = [
                i18n::tr("Name"),
                i18n::tr("Size"),
                i18n::tr("Seeds"),
                i18n::tr("Source"),
            ];
            let sort = self.sort_col.map(|c| (c, !self.sort_desc));
            let outcome = crate::ui::widgets::table(
                ui,
                &mut self.table_state,
                TableConfig::new("torrent_search", &headers, &table_rows)
                    .selectable(true)
                    .selected(self.selected)
                    .sortable(true)
                    .sort(sort)
                    .stretch(Some(0))
                    .stretch_min_content(false)
                    .context(&[
                        ("open", i18n::tr("Open magnet").as_str()),
                        ("copy", i18n::tr("Copy magnet").as_str()),
                    ])
                    .row_height(24.0)
                    .header_height(26.0),
            );
            if let Some(col) = outcome.sort_click {
                if self.sort_col == Some(col) {
                    self.sort_desc = !self.sort_desc;
                } else {
                    self.sort_col = Some(col);
                    self.sort_desc = false;
                }
                // Sorting reorders rows only: no refit, so the columns keep
                // their widths instead of stretching to the longest result
                // value (user request 26.12.2026).
            }
            if let Some(ri) = outcome.clicked_row {
                self.selected = Some(ri);
            }
            if let Some((ri, action)) = outcome.context_action {
                self.selected = Some(ri);
                row_action = Some((ri, action == "copy"));
            }
        });

        // Apply row action + deferred clipboard copy.
        if let Some((idx, copy)) = row_action {
            if let Some(row) = self.displayed().get(idx).cloned() {
                self.row_action(&row, copy);
            }
        }
        if let Some(text) = self.pending_copy.take() {
            ui.ctx().copy_text(text);
        }
        if close {
            self.persist_sources();
            self.should_close = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, size: i64, seeds: i64) -> TorrentRow {
        TorrentRow {
            name: name.into(),
            size,
            seeds,
            source: "apibay".into(),
            magnet: String::new(),
            infohash: String::new(),
            detail: String::new(),
        }
    }

    #[test]
    fn relevance_filter_and_status_text_follow_original() {
        // Asserts default-language strings: serialized against the
        // language-switch test via the shared i18n lock.
        let _lang = crate::ui::lang_test_guard();
        let rows = vec![row("ubuntu 24.04 iso", 100, 5), row("something else", 200, 1)];
        let shown = displayed_rows("ubuntu", &rows, false);
        assert_eq!(shown.len(), 1);
        assert_eq!(displayed_rows("ubuntu", &rows, true).len(), 2);
        let mut counts = HashMap::new();
        counts.insert("apibay".to_string(), 2usize);
        let text = search_status_text("ubuntu", 1, 2, &counts, &[], false, &["apibay".into()]);
        assert!(text.contains("Torrents found: 1"));
        assert!(text.contains("apibay: 2"));
        let none = search_status_text("ubuntu", 0, 2, &counts, &[], false, &["apibay".into()]);
        assert!(none.contains(&i18n::tr_f("No relevant matches for {query}.", &[("query", "ubuntu")])));
    }
}
