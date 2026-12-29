//! Torrent search tab — qBittorrent-style (user request 29.12.2026): one
//! toolbar row (sources menu + "Show all" + query field with Search/Stop),
//! a sortable results table (Name/Size/Seeds/Source) filling the tab with an
//! Open/Copy magnet context menu carrying glyphs, and the status line in a
//! bottom strip. Magnet-by-address lives in the Torrents page toolbar; the
//! window closes via X / Esc.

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
    /// Sources ribbon cell popup open state (user request 29.12.2026).
    sources_menu_open: bool,
    /// The query field owns the keyboard (arrow/Enter table navigation is
    /// ignored while it is focused).
    field_focused: bool,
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
    sort_col: Option<usize>,
    sort_desc: bool,
    table_state: TableState,
    selected: Option<usize>,
    /// Clipboard text applied on the next frame (egui writes via the output).
    pending_copy: Option<String>,
    /// Set on Esc / window X; the host closes the viewport (the legacy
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
            sources_menu_open: false,
            field_focused: false,
            show_all: false,
            searching: false,
            search_rx: None,
            all_rows: Vec::new(),
            counts: HashMap::new(),
            failed: Vec::new(),
            search_done: false,
            message: None,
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

        self.render_search_toolbar(ui);
        self.render_search_body(ui);
    }

    /// Search toolbar: ONE row (sources, show-all, query field, Search/Stop).
    /// On the Torrents page it is drawn ABOVE the tab strip while the
    /// «Поиск» tab is active (user request 29.12.2026: «тулбар при выборе
    /// ее тулбар должен заменяться на тулбар поиска»); dialog mode calls it
    /// right before [`Self::render_search_body`].
    pub fn render_search_toolbar(&mut self, ui: &mut Ui) {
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

        // qBittorrent-style search tab (user request 29.12.2026): ONE toolbar
        // row (sources, show-all, query field, Search/Stop) and the results
        // table filling the page; the status line sits in a bottom strip like
        // the client's status bar. The magnet paste / Open magnet / Close
        // cells are gone: adding a torrent by magnet address lives in the
        // page toolbar («Открыть адрес…» on the Torrents page), and the
        // window closes via X / Esc.
        let bar = egui::Panel::top("search_toolbar")
            .show_separator_line(false)
            .frame(crate::ui::widgets::toolbar_frame(ui));
        bar.show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                use crate::ui::vector_icons::VectorIcon;
                // Ribbon-cell vocabulary for the whole row (user request
                // 29.12.2026: «сделай нормальные кнопки у тулбара»): sources
                // cell with the enabled-count sub-caption and a check-marked
                // popup, a show-all toggle cell, the stacked search field and
                // the Search/Stop cell — no pill menu button, no bare
                // checkbox.
                let enabled = self.sources.len();
                let total = TORRENT_SOURCES.len();
                let sources_resp = crate::ui::widgets::tool_button_sub(
                    ui,
                    VectorIcon::Filter,
                    &i18n::tr("Sources"),
                    &format!("{enabled}/{total}"),
                    true,
                );
                if sources_resp.clicked() {
                    self.sources_menu_open = !self.sources_menu_open;
                }
                egui::Popup::from_response(&sources_resp)
                    .open_bool(&mut self.sources_menu_open)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .layout(egui::Layout::top_down_justified(egui::Align::Min))
                    .show(|ui| {
                        for source in TORRENT_SOURCES {
                            let mark = if self.sources.iter().any(|s| s == source) {
                                "✓ "
                            } else {
                                ""
                            };
                            if crate::ui::widgets::menu_item(
                                ui,
                                &format!("{mark}{source}"),
                                true,
                            ) {
                                if self.sources.iter().any(|s| s == source) {
                                    self.sources.retain(|s| s != source);
                                } else {
                                    self.sources.push(source.to_string());
                                }
                            }
                        }
                    });
                let show_all_resp = crate::ui::widgets::tool_toggle(
                    ui,
                    VectorIcon::Eye,
                    &i18n::tr("Show all"),
                    self.show_all,
                    true,
                )
                .on_hover_text(i18n::tr(
                    "Show every returned row, including results that share no words with the query.",
                ));
                if show_all_resp.clicked() {
                    self.show_all = !self.show_all;
                }
                crate::ui::widgets::tool_separator(ui);
                // The search trigger lives on the field's own magnifier
                // (user request 29.12.2026: «ты зачем отдельно кнопку найти
                // поилепил???» — no separate ribbon cell): click starts the
                // search, click during a search cancels it; the busy ring
                // rotates on the icon while running (Models pattern) and
                // Enter in the field also starts.
                let outcome = crate::ui::widgets::tool_field(
                    ui,
                    VectorIcon::Search,
                    &mut self.query,
                    &i18n::tr("Search torrents…"),
                    crate::ui::widgets::FIELD_W,
                    true,
                );
                if outcome.field.gained_focus() {
                    self.field_focused = true;
                }
                if outcome.field.lost_focus() {
                    self.field_focused = false;
                }
                let enter =
                    outcome.field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let can = !self.query.trim().is_empty() && !self.sources.is_empty();
                if outcome.icon_clicked {
                    if self.searching {
                        self.searching = false;
                        self.search_rx = None;
                    } else if can {
                        self.start_search();
                    }
                } else if enter && can && !self.searching {
                    self.start_search();
                }
                if self.searching {
                    let phase = (ui.input(|i| i.time) as f32 * 1.3).fract();
                    crate::ui::widgets::paint_busy_arc(
                        ui,
                        outcome.icon_rect.center(),
                        12.5,
                        phase,
                        crate::ui::accent_color(!ui.visuals().dark_mode),
                    );
                    let _ = outcome
                        .icon_resp
                        .on_hover_text(i18n::tr("Searching…"));
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(60));
                }
            });
        });
    }

    /// Search body: the bottom status strip and the results table.
    pub fn render_search_body(&mut self, ui: &mut Ui) {
        let mut row_action: Option<(usize, bool)> = None;

        // Selection details card (user request 29.12.2026: «панель деталей
        // выбора … как параметры модели в Моделях»): the selected result
        // with its facts and primary/copy actions above the status strip.
        if let Some(sel) = self.selected {
            if let Some(row) = self.displayed().get(sel).cloned() {
                let mut details_copy: Option<bool> = None;
                egui::Panel::bottom("ts_search_details")
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(egui::Frame::new()
                        .fill(crate::ui::widgets::pane_fill(ui))
                        .inner_margin(egui::Margin::same(8))
                        .corner_radius(egui::CornerRadius::same(
                            crate::ui::widgets::CORNER_R as u8,
                        ))
                        .outer_margin(egui::Margin {
                            top: 8,
                            ..Default::default()
                        }))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            ui.label(egui::RichText::new(row.name.clone()).strong());
                            ui.label(
                                egui::RichText::new(i18n::format_bytes(Some(row.size))).weak(),
                            );
                            ui.label(egui::RichText::new(row.seeds.to_string()).weak());
                            ui.label(egui::RichText::new(row.source.clone()).weak());
                            if !row.infohash.is_empty() {
                                ui.label(egui::RichText::new(&row.infohash).monospace().weak());
                            }
                            let can_open = !row.magnet.is_empty() || !row.detail.is_empty();
                            if crate::ui::widgets::tool_button(
                                ui,
                                crate::ui::vector_icons::VectorIcon::TriangleDown,
                                &i18n::tr("Open magnet"),
                                can_open,
                            )
                            .clicked()
                            {
                                details_copy = Some(false);
                            }
                            if crate::ui::widgets::tool_button(
                                ui,
                                crate::ui::vector_icons::VectorIcon::Copy,
                                &i18n::tr("Copy magnet"),
                                !row.magnet.is_empty(),
                            )
                            .clicked()
                            {
                                details_copy = Some(true);
                            }
                            if !row.infohash.is_empty()
                                && crate::ui::widgets::tool_button(
                                    ui,
                                    crate::ui::vector_icons::VectorIcon::Info,
                                    &i18n::tr("Copy info hash"),
                                    true,
                                )
                                .clicked()
                            {
                                self.pending_copy = Some(row.infohash.clone());
                            }
                        });
                    });
                if let Some(copy) = details_copy {
                    self.row_action(&row, copy);
                }
            }
        }

        // Bottom status strip (qBittorrent status bar parity): the search
        // status line lives at the bottom of the tab, not above the table.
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
            sources.sort_by_key(|s| {
                TORRENT_SOURCES
                    .iter()
                    .position(|x| *x == s.as_str())
                    .unwrap_or(usize::MAX)
            });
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
            egui::Panel::bottom("search_status")
                .show_separator_line(false)
                .frame(crate::ui::widgets::toolbar_frame(ui))
                .show(ui, |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(s)).wrap());
                });
        }

        egui::CentralPanel::no_frame().show(ui, |ui| {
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
                    // The table sits inside the tab pane card: blend its
                    // card into the pane instead of a framed card inside it
                    // (user request 29.12.2026: «сделай таблицу не внутри
                    // рамки»).
                    .table_bg(crate::ui::widgets::tab_pane_fill(ui))
                    .selectable(true)
                    .selected(self.selected)
                    .sortable(true)
                    .sort(sort)
                    .stretch(Some(0))
                    // Column fit parity with the Models table (user
                    // request 29.12.2026: table behaviour like Models).
                    .stretch_min_content(true)
                    // Context menu with leading glyphs (user request
                    // 29.12.2026: icons in every context menu).
                    .row_context(&|_ri, items| {
                        items.push((
                            i18n::tr("Open magnet").to_string(),
                            "open".to_string(),
                            true,
                            Some(crate::ui::vector_icons::VectorIcon::Link),
                        ));
                        items.push((
                            i18n::tr("Copy magnet").to_string(),
                            "copy".to_string(),
                            true,
                            Some(crate::ui::vector_icons::VectorIcon::Copy),
                        ));
                    })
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
            // Double click runs the primary action, like the Models table
            // (user request 29.12.2026).
            if let Some(ri) = outcome.double_clicked_row {
                self.selected = Some(ri);
                row_action = Some((ri, false));
            }
            // Keyboard navigation: arrows move the selection (scrolled into
            // view on the next frame), Enter runs the primary action; both
            // ignored while the query field owns the keyboard.
            if !self.field_focused {
                let rows_len = self.displayed().len();
                let (up, down, enter) = ui.input(|i| {
                    (
                        i.key_pressed(egui::Key::ArrowUp),
                        i.key_pressed(egui::Key::ArrowDown),
                        i.key_pressed(egui::Key::Enter),
                    )
                });
                if (up || down) && rows_len > 0 {
                    let cur = self.selected.unwrap_or(usize::MAX);
                    let next = if down {
                        if cur == usize::MAX {
                            0
                        } else {
                            (cur + 1).min(rows_len - 1)
                        }
                    } else if cur == usize::MAX {
                        rows_len - 1
                    } else {
                        cur.saturating_sub(1)
                    };
                    self.selected = Some(next);
                    if let Some(rect) = outcome.row_rects.get(next) {
                        ui.scroll_to_rect(*rect, Some(egui::Align::Center));
                    }
                }
                if enter {
                    if let Some(ri) = self.selected {
                        row_action = Some((ri, false));
                    }
                }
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::widgets;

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

    /// qBittorrent-style search tab (user request 29.12.2026): one toolbar
    // row without the Close / magnet-paste cells, the results table filling
    // the tab and the status line in a bottom strip.
    #[test]
    fn search_tab_has_single_toolbar_and_bottom_status() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentSearchApp::new(shared, None);
        app.search_done = true;
        app.query = "ubuntu".to_string();
        app.all_rows = vec![row("ubuntu 24.04 iso", 100, 5)];
        let ctx = egui::Context::default();
        let size = egui::vec2(900.0, 500.0);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        out.textures_delta.clear();
        let texts: Vec<(String, f32)> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos.y)),
                _ => None,
            })
            .collect();
        let joined = texts
            .iter()
            .map(|(t, _)| t.clone())
            .collect::<Vec<_>>()
            .join("|");
        assert!(
            !joined.contains(&i18n::tr("Close")),
            "no Close cell on the tab: {joined}"
        );
        assert!(
            !joined.contains("Paste magnet link"),
            "no magnet-paste cell on the tab: {joined}"
        );
        // Results table headers sit near the top (the table uppercases
        // headers)…
        assert!(
            joined.contains(&i18n::tr("Name").to_uppercase()),
            "headers: {joined}"
        );
        // …and the status line lives in the bottom strip, far below them.
        let bottom = texts
            .iter()
            .filter(|(t, y)| !t.is_empty() && *y > size.y - 60.0)
            .count();
        assert!(bottom >= 1, "status strip missing at the bottom: {texts:?}");
    }

    /// The search results table is stretch-FIRST (Name column): every
    /// divider must stay interactive (user request 29.12.2026: «я не могу
    /// менять размер столбцов!!! я же просил сделать поведение как в
    /// таблице с моделями!»). Dragging the Name|Size boundary resizes the
    /// Size column from its fixed right edge, and the width is recorded
    /// for persistence under the table key.
    #[test]
    fn search_table_divider_resizes_and_persists() {
        // The test swaps the global persisted-widths map; serialize with
        // the other headless table probes that read it.
        let _guard = crate::ui::measure_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentSearchApp::new(shared, None);
        // Deterministic starting widths: the keyed table restores them on
        // the first frame (Name 60 / Size 80 / Seeds 70 / Source 90).
        let old_widths = widgets::saved_column_widths();
        widgets::set_saved_column_widths(&HashMap::from([(
            "torrent_search.results".to_string(),
            vec![60.0, 80.0, 70.0, 90.0],
        )]));
        let ctx = egui::Context::default();
        let size = egui::vec2(900.0, 500.0);
        let mut frame = |ev: Vec<egui::Event>| {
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
            input.events.extend(ev);
            let mut out = ctx.run_ui(input, |ui| app.render_search_body(ui));
            out.textures_delta.clear();
        };
        frame(vec![]);
        // The Name column stretches: its right edge (the divider) sits at
        // view_w - (Size + Seeds + Source) = 900 - 240 = 660.
        let divider_x = size.x - (80.0 + 70.0 + 90.0);
        let head_y = 13.0;
        // Drag the divider 60 px left: Size grows from its fixed right edge.
        frame(vec![egui::Event::PointerMoved(egui::pos2(divider_x, head_y))]);
        frame(vec![
            egui::Event::PointerMoved(egui::pos2(divider_x, head_y)),
            egui::Event::PointerButton {
                pos: egui::pos2(divider_x, head_y),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
        ]);
        frame(vec![egui::Event::PointerMoved(egui::pos2(divider_x - 60.0, head_y))]);
        frame(vec![
            egui::Event::PointerMoved(egui::pos2(divider_x - 60.0, head_y)),
            egui::Event::PointerButton {
                pos: egui::pos2(divider_x - 60.0, head_y),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ]);
        let persisted = widgets::saved_column_widths()
            .get("torrent_search.results")
            .cloned()
            .expect("widths recorded under the table key");
        assert!(
            (persisted[1] - 140.0).abs() < 1.0,
            "Size column must grow by the drag delta: {persisted:?}"
        );
        assert!(
            (persisted[0] - 60.0).abs() < 1.0,
            "the stretched Name column keeps its stored width: {persisted:?}"
        );
        // Drain the dirty set the drag filled, then restore the map: the
        // round-trip probe asserts an empty dirty set when it runs.
        widgets::take_column_width_changes();
        widgets::set_saved_column_widths(&old_widths);
    }

    /// Keyboard navigation (↑/↓ move the selection, user request
    /// 29.12.2026) and the selection details panel with the result facts.
    #[test]
    fn search_keyboard_navigation_and_details_panel() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentSearchApp::new(shared, None);
        app.search_done = true;
        app.show_all = true;
        app.query = "x".to_string();
        let mut r0 = row("alpha", 100, 1);
        r0.infohash = "aa11bb22".to_string();
        let mut r1 = row("beta", 200, 2);
        r1.infohash = "cc33dd44".to_string();
        app.all_rows = vec![r0, r1];
        let ctx = egui::Context::default();
        let size = egui::vec2(1000.0, 700.0);
        let input = |key: Option<egui::Key>| {
            let mut i = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            if let Some(k) = key {
                i.events.push(egui::Event::Key {
                    key: k,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                    physical_key: None,
                    repeat: false,
                });
            }
            i
        };
        let mut out = ctx.run_ui(input(Some(egui::Key::ArrowDown)), |ui| {
            app.render_search_body(ui)
        });
        out.textures_delta.clear();
        assert_eq!(app.selected, Some(0), "first arrow selects the first row");
        let mut out = ctx.run_ui(input(Some(egui::Key::ArrowDown)), |ui| {
            app.render_search_body(ui)
        });
        out.textures_delta.clear();
        assert_eq!(app.selected, Some(1), "second arrow moves the selection");
        let mut out = ctx.run_ui(input(None), |ui| app.render_search_body(ui));
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        let joined = texts.join("|");
        assert!(joined.contains("beta"), "details panel shows the name: {joined}");
        assert!(
            joined.contains("cc33dd44"),
            "details panel shows the info hash: {joined}"
        );
    }

    /// The search toolbar uses the ribbon-cell vocabulary (user request
    /// 29.12.2026: «сделай нормальные кнопки у тулбара»): the sources cell
    /// carries the enabled-count sub-caption, «Показывать все» is a toggle
    /// cell — the old pill label «Sources: 5 of 5» is gone.
    #[test]
    fn search_toolbar_uses_ribbon_cells() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentSearchApp::new(shared, None);
        let ctx = egui::Context::default();
        let size = egui::vec2(1200.0, 400.0);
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
        let mut out = ctx.run_ui(input, |ui| app.render_search_toolbar(ui));
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        let joined = texts.join("|");
        assert!(joined.contains(&i18n::tr("Sources")), "sources cell: {joined}");
        assert!(joined.contains("5/5"), "enabled-count sub-caption: {joined}");
        assert!(
            !joined.contains("Sources: 5 of 5"),
            "old pill label must be gone: {joined}"
        );
        assert!(
            joined.contains(&i18n::tr("Show all")),
            "show-all toggle cell: {joined}"
        );
        assert!(
            !texts.iter().any(|t| t == &i18n::tr("Search")),
            "the separate «Найти» cell must be gone: {joined}"
        );
    }

    /// The results table blends into the tab pane card instead of being a
    /// framed card inside it (user request 29.12.2026: «сделай таблицу не
    /// внутри рамки»): its card tone equals the pane tone, not the old
    /// table-card tone.
    #[test]
    fn search_table_blends_into_tab_pane() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentSearchApp::new(shared, None);
        app.search_done = true;
        app.query = "x".to_string();
        let ctx = egui::Context::default();
        ctx.set_visuals(egui::Visuals::dark());
        let size = egui::vec2(1000.0, 700.0);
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
        let mut out = ctx.run_ui(input, |ui| app.render_search_body(ui));
        out.textures_delta.clear();
        // Dark-theme tones: pane card #22262A, old table card #1B1E20.
        let pane_tone = egui::Color32::from_rgb(0x22, 0x26, 0x2A);
        let old_table_tone = egui::Color32::from_rgb(0x1B, 0x1E, 0x20);
        let cr = egui::CornerRadius::same(crate::ui::widgets::CORNER_R as u8);
        let card = |tone: egui::Color32| -> bool {
            out.shapes.iter().any(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => {
                    r.fill == tone && r.corner_radius == cr && r.rect.height() > 60.0
                }
                _ => false,
            })
        };
        assert!(card(pane_tone), "table card blends into the pane tone");
        assert!(
            !card(old_table_tone),
            "old framed table card tone must be gone"
        );
    }

    /// While a search runs the busy ring rotates on the field's own
    /// magnifier (Models pattern, user request 29.12.2026: no separate
    /// search cell) — one extra painted shape versus the idle toolbar.
    #[test]
    fn search_toolbar_busy_ring_on_icon_while_searching() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let ctx = egui::Context::default();
        let size = egui::vec2(1200.0, 400.0);
        let input = || {
            let mut i = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
            ))
            .collect();
            i
        };
        let mut idle = TorrentSearchApp::new(shared.clone(), None);
        let mut busy = TorrentSearchApp::new(shared, None);
        busy.query = "x".to_string();
        busy.searching = true;
        let mut out_idle = ctx.run_ui(input(), |ui| idle.render_search_toolbar(ui));
        out_idle.textures_delta.clear();
        let mut out_busy = ctx.run_ui(input(), |ui| busy.render_search_toolbar(ui));
        out_busy.textures_delta.clear();
        // The busy ring is a 2 px accent-coloured path over the icon; the
        // idle toolbar has no such shape.
        let ring = |out: &egui::FullOutput| -> bool {
            let accent = crate::ui::accent_color(false);
            out.shapes.iter().any(|sh| match &sh.shape {
                egui::epaint::Shape::Path(p) => {
                    p.stroke.width == 2.0
                        && p.stroke.color == egui::epaint::ColorMode::Solid(accent)
                }
                _ => false,
            })
        };
        assert!(ring(&out_busy), "busy ring painted on the icon");
        assert!(!ring(&out_idle), "no ring while idle");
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
