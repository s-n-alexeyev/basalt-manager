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
use crate::torrent::client::TorrentSource;
use crate::torrent::fetch::{self, LOCAL_SOURCE, SearchResult, TORRENT_SOURCES};
use crate::torrent::load_torrent_registry;
use crate::torrent::search::{self, TorrentRow};
use crate::ui::Shared;
use crate::ui::widgets::{TableConfig, TableState, UiCell, UiRow};

/// What the user asked a search result to do. The primary action is an
/// internal download (user request 29.12.2026: «по двойному клику надо
/// добавлять на закачку в наш торрент, а не внешний!»); external opening was
/// removed at the user's request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowAction {
    Download,
    CopyMagnet,
    CopyInfoHash,
}

/// Headless-test record of a triggered action (see [`TorrentSearchApp`]).
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedAction {
    pub name: String,
    pub action: RowAction,
    /// The folder the destination picker chose for the download (user
    /// request 31.12.2026); `None` = the configured models dir / not asked.
    pub dest: Option<std::path::PathBuf>,
}

/// How a search result can be fed to the internal torrent client.
pub enum RowPlan {
    /// Ready to start now (magnet / info hash / direct .torrent URL).
    Direct(TorrentSource),
    /// A detail page (TorLock) that only yields the magnet after fetching.
    FetchDetail(String),
    /// Nothing usable (no magnet, no valid hash, no detail link).
    Unavailable,
}

/// Categorise a search result for the internal download (pure, testable).
pub fn row_download_plan(row: &TorrentRow) -> RowPlan {
    if !row.magnet.is_empty() {
        if let Ok(src) = super::torrent_share::source_from_text(&row.magnet) {
            return RowPlan::Direct(src);
        }
    }
    if !row.infohash.is_empty() && crate::torrent::meta::parse_info_hash(&row.infohash).is_some() {
        return RowPlan::Direct(TorrentSource::Hash(row.infohash.clone()));
    }
    if !row.detail.is_empty() {
        if row.detail.to_lowercase().contains(".torrent") {
            return RowPlan::Direct(TorrentSource::Url(row.detail.clone()));
        }
        return RowPlan::FetchDetail(row.detail.clone());
    }
    RowPlan::Unavailable
}

fn row_can_download(row: &TorrentRow) -> bool {
    !matches!(row_download_plan(row), RowPlan::Unavailable)
}

/// Stable identity of a result row so the selection survives sorting,
/// filtering and fresh search results.
fn row_identity(row: &TorrentRow) -> String {
    if !row.infohash.is_empty() {
        row.infohash.to_lowercase()
    } else if !row.magnet.is_empty() {
        row.magnet.clone()
    } else {
        format!("{}:{}", row.source, row.name)
    }
}

/// Persisted column widths of the search results table. Versioned because the
/// old stretch-first layout let Size/Seeds collapse to ~47 px (truncated
/// headers «РА…»/«СИ…»); the v2 layout stretches the last Source column like
/// the Models table, so stale broken widths under the old key are ignored.
const TORRENT_SEARCH_WIDTHS_KEY: &str = "torrent_search.results.v2";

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
    /// Identity (infohash / magnet / source:name) of the selected row so the
    /// highlight survives sorting, filtering and fresh search results.
    selected_key: Option<String>,
    /// Magnet resolution in flight for a detail-only row (TorLock): the fetch
    /// channel is polled by the toolbar each frame.
    detail_fetch_rx: Option<mpsc::Receiver<Result<String, String>>>,
    /// Source + display name waiting for the native folder-picker answer:
    /// every NEW download asks where to save it first (user request
    /// 31.12.2026).
    pending_start: Option<(TorrentSource, String)>,
    /// Folder-picker answer channel (a disconnected sender = cancelled).
    dest_rx: Option<mpsc::Receiver<String>>,
    /// Set when a download was accepted; the main window consumes it to switch
    /// the Torrents page to the transfer list (user request 29.12.2026).
    pub switch_to_share: bool,
    /// Clipboard text applied on the next frame (egui writes via the output).
    pending_copy: Option<String>,
    /// Set on Esc / window X; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
    /// Headless-test hook: when `Some`, [`TorrentSearchApp::execute_row_action`]
    /// and [`TorrentSearchApp::start_internal`] record here instead of starting
    /// real jobs / hitting the network.
    #[cfg(test)]
    pub test_actions: Option<Vec<RecordedAction>>,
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
            parts.push(format!(
                "{}: {}",
                source,
                counts.get(source).copied().unwrap_or(0)
            ));
        }
    }
    if count == 0 && raw_total > 0 && !show_all {
        return i18n::tr_f("No relevant matches for {query}.", &[("query", query)]);
    }
    i18n::tr_f(
        "Torrents found: {count} — {sources}",
        &[
            ("count", &count.to_string()),
            ("sources", &parts.join(" · ")),
        ],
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
            table_state: TableState::default().with_key(TORRENT_SEARCH_WIDTHS_KEY),
            selected: None,
            selected_key: None,
            detail_fetch_rx: None,
            pending_start: None,
            dest_rx: None,
            switch_to_share: false,
            pending_copy: None,
            should_close: false,
            #[cfg(test)]
            test_actions: None,
        };
        // Auto-search on open if prefilled.
        if !app.query.trim().is_empty() {
            app.start_search();
        }
        app
    }

    fn persist_sources(&mut self) {
        {
            let mut cfg = self.shared.cfg.lock().unwrap();
            cfg.torrent_sources = self.sources.clone();
        }
        // Page mode never reaches the dialog's Esc save, so the source
        // selection is persisted right away (user request 29.12.2026).
        self.shared.save_config();
    }

    fn start_search(&mut self) {
        let query = self.query.trim().to_string();
        if query.is_empty() || self.searching || self.sources.is_empty() {
            return;
        }
        // Magnet / info hash pasted into the search field is added to OUR
        // torrent downloads (user request 29.12.2026), not handed to an
        // external client. The folder picker asks where to save it first
        // (user request 31.12.2026).
        let normalized = search::normalize_magnet(&query);
        if !normalized.is_empty() {
            match super::torrent_share::source_from_text(&normalized) {
                Ok(src) => {
                    let name = super::torrent_runtime::preview_source(&src).1;
                    self.ask_destination(src, &name);
                }
                Err(e) => self.set_could_not_add(&e),
            }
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

    fn set_could_not_add(&mut self, error: &str) {
        self.message = Some(i18n::tr_f(
            "Could not add the torrent: {error}",
            &[("error", error)],
        ));
    }

    fn copy_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.message = Some(i18n::tr("The magnet link was copied to the clipboard"));
        self.pending_copy = Some(text.to_string());
    }

    /// Perform (or, under `cfg(test)` with the hook set, record) a row action.
    fn execute_row_action(&mut self, row: &TorrentRow, action: RowAction) {
        #[cfg(test)]
        if let Some(log) = &mut self.test_actions {
            log.push(RecordedAction {
                name: row.name.clone(),
                action,
                dest: None,
            });
            return;
        }
        match action {
            RowAction::Download => self.request_download(row),
            RowAction::CopyMagnet => {
                if !row.magnet.is_empty() {
                    self.copy_text(&row.magnet);
                }
            }
            RowAction::CopyInfoHash => {
                if !row.infohash.is_empty() {
                    self.pending_copy = Some(row.infohash.clone());
                }
            }
        }
    }

    /// Feed a search result to the internal torrent runtime. Every new
    /// download first asks the native folder picker where to save it (user
    /// request 31.12.2026).
    fn request_download(&mut self, row: &TorrentRow) {
        match row_download_plan(row) {
            RowPlan::Direct(src) => self.ask_destination(src, &row.name),
            RowPlan::FetchDetail(url) => {
                // TorLock-style rows: the magnet lives on the detail page.
                self.message = Some(i18n::tr("Fetching magnet link…"));
                let (tx, rx) = mpsc::channel();
                self.detail_fetch_rx = Some(rx);
                let rt = self.shared.rt.clone();
                rt.spawn(async move {
                    let _ = tx.send(fetch::resolve_detail_magnet(&url).await);
                });
            }
            RowPlan::Unavailable => {
                self.set_could_not_add(&i18n::tr("Empty torrent address"));
            }
        }
    }

    /// Ask the native folder picker where to save a new download. The chosen
    /// folder is passed to the runtime as the install destination; a
    /// cancelled picker drops the job quietly (no job, no error — user
    /// request 31.12.2026). The initial folder is the configured models dir.
    fn ask_destination(&mut self, source: TorrentSource, name: &str) {
        #[cfg(test)]
        if self.test_actions.is_some() {
            // Headless test: skip the native picker; the start is recorded
            // without a destination.
            self.start_internal(source, name, None);
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.pending_start = Some((source, name.to_string()));
        self.dest_rx = Some(rx);
        let initial = super::torrent_runtime::models_dir_of_shared(&self.shared)
            .to_string_lossy()
            .into_owned();
        super::native_file_dialog::open(true, &i18n::tr("Choose download folder"), &initial, tx);
    }

    /// Poll the folder-picker answer: `Some(path)` starts the pending
    /// download in the chosen folder; a disconnected sender (cancelled
    /// picker) drops it silently.
    fn poll_destination(&mut self) {
        let Some(rx) = self.dest_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(path) => {
                if let Some((source, name)) = self.pending_start.take() {
                    self.start_internal(source, &name, Some(std::path::PathBuf::from(path)));
                }
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.dest_rx = Some(rx);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                // Cancelled: do NOT start the job; stay quiet (no error).
                self.pending_start = None;
            }
        }
    }

    /// Start an internal download in `dest` and report the outcome in the
    /// status strip.
    fn start_internal(
        &mut self,
        source: TorrentSource,
        name: &str,
        dest: Option<std::path::PathBuf>,
    ) {
        #[cfg(test)]
        if let Some(log) = &mut self.test_actions {
            log.push(RecordedAction {
                name: name.to_string(),
                action: RowAction::Download,
                dest: dest.clone(),
            });
            return;
        }
        match super::torrent_runtime::start_download(self.shared.clone(), source, dest) {
            super::torrent_runtime::StartOutcome::Started
            | super::torrent_runtime::StartOutcome::Forwarded => {
                self.message = Some(i18n::tr_f(
                    "Added to torrent downloads: {name}",
                    &[("name", name)],
                ));
                self.switch_to_share = true;
            }
            super::torrent_runtime::StartOutcome::AlreadyActive => {
                self.message = Some(i18n::tr_f(
                    "Already active in torrents: {name}",
                    &[("name", name)],
                ));
            }
            super::torrent_runtime::StartOutcome::Unreachable => {
                self.message = Some(i18n::tr(
                    "Could not reach the tray daemon; the command was not executed.",
                ));
            }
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
                if self.sort_desc { ord.reverse() } else { ord }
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
    ///
    /// This is the dialog/standalone composition: it owns the toolbar panel.
    /// The unified main window calls [`Self::render_search_toolbar_cells`]
    /// inside its single page menu instead.
    pub fn render_search_toolbar(&mut self, ui: &mut Ui) {
        let bar = egui::Panel::top("search_toolbar")
            .show_separator_line(false)
            .frame(crate::ui::widgets::toolbar_frame(ui));
        bar.show(ui, |ui| self.render_search_toolbar_cells(ui));
    }

    /// Search toolbar CONTENT only (no panel/frame): the caller owns the
    /// surrounding toolbar band. Polling and row actions stay exactly as in
    /// dialog mode.
    pub(crate) fn render_search_toolbar_cells(&mut self, ui: &mut Ui) {
        // Folder-picker answer for a pending new download (user request
        // 31.12.2026): start it in the chosen folder, or drop it on cancel.
        self.poll_destination();
        // Poll search results.
        if let Some(rx) = self.search_rx.as_ref() {
            if let Ok(result) = rx.try_recv() {
                self.searching = false;
                self.search_rx = None;
                self.all_rows = result.rows.clone();
                self.counts = result.counts.clone();
                self.failed = result.failed.clone();
                self.search_done = true;
                // Per-source failures are surfaced by the status line (and the
                // empty-table hint) instead of being flattened into one message.
            }
        }
        // Magnet resolution for a detail-only row (TorLock) finished?
        if let Some(rx) = self.detail_fetch_rx.as_ref() {
            match rx.try_recv() {
                Ok(Ok(magnet)) => {
                    self.detail_fetch_rx = None;
                    match super::torrent_share::source_from_text(&magnet) {
                        Ok(src) => {
                            let name = super::torrent_runtime::preview_source(&src).1;
                            self.ask_destination(src, &name);
                        }
                        Err(e) => self.set_could_not_add(&e),
                    }
                }
                Ok(Err(e)) => {
                    self.detail_fetch_rx = None;
                    self.set_could_not_add(&e);
                }
                Err(mpsc::TryRecvError::Empty) => {
                    // Keep polling; the fetch runs on the shared runtime.
                    ui.ctx().request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.detail_fetch_rx = None;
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
        // Third toolbar group: the same selected-row actions as the table's
        // context menu (user request 31.12.2026: «продублируй в контекстное
        // меню и в тулбаре, сам тулбар разбей по категориям»).
        let selected_row = self.selected.and_then(|i| self.displayed().get(i).cloned());
        let mut row_action: Option<RowAction> = None;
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
            // The popup closure borrows `self.sources_menu_open` (via
            // `open_bool`) for its whole duration, so the config save is
            // deferred to a flag and applied after the popup closes.
            let mut sources_toggled = false;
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
                        if crate::ui::widgets::menu_item(ui, &format!("{mark}{source}"), true) {
                            if self.sources.iter().any(|s| s == source) {
                                self.sources.retain(|s| s != source);
                            } else {
                                self.sources.push(source.to_string());
                            }
                            sources_toggled = true;
                        }
                    }
                });
            if sources_toggled {
                self.persist_sources();
            }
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
            // Clicking outside the query field gives the table the
            // keyboard back (user request 29.12.2026: arrows/Enter must
            // work right after a row click, even when the text edit never
            // reported a focus loss).
            let press_outside = ui.input(|i| {
                i.pointer.primary_pressed()
                    && i.pointer
                        .interact_pos()
                        .is_some_and(|p| !outcome.field_rect.contains(p))
            });
            if press_outside && self.field_focused {
                self.field_focused = false;
                let field_id = outcome.field.id;
                ui.ctx().memory_mut(|m| m.surrender_focus(field_id));
            }
            let enter = outcome.field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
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
                    crate::ui::theme::current(ui).tokens.accent.into(),
                );
                let _ = outcome.icon_resp.on_hover_text(i18n::tr("Searching…"));
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(60));
            }
            crate::ui::widgets::tool_separator(ui);
            let can_download = selected_row.as_ref().map(row_can_download).unwrap_or(false);
            let can_copy_magnet = selected_row
                .as_ref()
                .map(|r| !r.magnet.is_empty())
                .unwrap_or(false);
            let can_copy_hash = selected_row
                .as_ref()
                .map(|r| !r.infohash.is_empty())
                .unwrap_or(false);
            if crate::ui::widgets::tool_button(
                ui,
                VectorIcon::TriangleDown,
                &i18n::tr("Download torrent"),
                can_download,
            )
            .clicked()
            {
                row_action = Some(RowAction::Download);
            }
            if crate::ui::widgets::tool_button(
                ui,
                VectorIcon::Copy,
                &i18n::tr("Copy magnet"),
                can_copy_magnet,
            )
            .clicked()
            {
                row_action = Some(RowAction::CopyMagnet);
            }
            if crate::ui::widgets::tool_button(
                ui,
                VectorIcon::Info,
                &i18n::tr("Copy info hash"),
                can_copy_hash,
            )
            .clicked()
            {
                row_action = Some(RowAction::CopyInfoHash);
            }
        });
        if let (Some(row), Some(action)) = (selected_row, row_action) {
            self.execute_row_action(&row, action);
        }
    }

    /// Search body: the bottom status strip and the results table.
    pub fn render_search_body(&mut self, ui: &mut Ui) {
        let rows = self.displayed();
        // The selection is pinned to the row identity so sorting / filtering /
        // fresh results keep the highlight on the SAME row.
        if let Some(key) = self.selected_key.clone() {
            self.selected = rows.iter().position(|r| row_identity(r) == key);
        }
        let mut row_action: Option<(usize, RowAction)> = None;

        // Selection details card (user request 29.12.2026: «панель деталей
        // выбора … как параметры модели в Моделях»): the selected result
        // with its facts and actions above the status strip. The primary
        // action is an internal download (user request 29.12.2026).
        if let Some(sel) = self.selected {
            if let Some(row) = rows.get(sel).cloned() {
                let mut details_action: Option<RowAction> = None;
                egui::Panel::bottom("ts_search_details")
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(
                        egui::Frame::new()
                            .fill(crate::ui::widgets::pane_fill(ui))
                            .inner_margin(egui::Margin::same(8))
                            .corner_radius(egui::CornerRadius::same(
                                crate::ui::widgets::CORNER_R as u8,
                            ))
                            .outer_margin(egui::Margin {
                                top: 8,
                                ..Default::default()
                            }),
                    )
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
                            if crate::ui::widgets::tool_button(
                                ui,
                                crate::ui::vector_icons::VectorIcon::TriangleDown,
                                &i18n::tr("Download torrent"),
                                row_can_download(&row),
                            )
                            .clicked()
                            {
                                details_action = Some(RowAction::Download);
                            }
                            if !row.magnet.is_empty()
                                && crate::ui::widgets::tool_button(
                                    ui,
                                    crate::ui::vector_icons::VectorIcon::Copy,
                                    &i18n::tr("Copy magnet"),
                                    true,
                                )
                                .clicked()
                            {
                                details_action = Some(RowAction::CopyMagnet);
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
                                details_action = Some(RowAction::CopyInfoHash);
                            }
                        });
                    });
                if let Some(action) = details_action {
                    self.execute_row_action(&row, action);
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
        // Empty-table hint: explain the blank body where the user is looking
        // (user request 29.12.2026: an empty search table read as broken).
        let empty_text = if rows.is_empty() {
            Some(
                status
                    .clone()
                    .unwrap_or_else(|| i18n::tr("Enter a query above and press Enter to search.")),
            )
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

        let rows_ref = &rows;
        egui::CentralPanel::no_frame().show(ui, |ui| {
            // Results table (Name / Size / Seeds / Source).
            let seeding: std::collections::HashSet<String> = {
                let reg = load_torrent_registry();
                reg.iter()
                    .filter(|(_, v)| v.get("seeding").and_then(|s| s.as_bool()).unwrap_or(false))
                    .map(|(k, _)| k.clone())
                    .collect()
            };
            let table_rows: Vec<UiRow> = rows_ref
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
                    // Last column stretches, exactly like the Models table's
                    // trailing Status column (user report 30.12.2026: column
                    // resize behaved strangely with stretch-first Name, and
                    // Size/Seeds/Source huddled at the right edge). Name, Size
                    // and Seeds are content-fit and resized from their own
                    // right border; Source absorbs the remainder.
                    .stretch(Some(headers.len().saturating_sub(1)))
                    .stretch_min_content(true)
                    .empty_text(empty_text)
                    // Context menu with leading glyphs (user request
                    // 29.12.2026: icons in every context menu). The primary
                    // entry is an internal download; external opening was
                    // removed at the user's request.
                    .row_context(&|ri, items| {
                        let Some(r) = rows_ref.get(ri) else { return };
                        items.push((
                            i18n::tr("Download torrent").to_string(),
                            "download".to_string(),
                            row_can_download(r),
                            Some(crate::ui::vector_icons::VectorIcon::TriangleDown),
                        ));
                        if !r.magnet.is_empty() {
                            items.push((
                                i18n::tr("Copy magnet").to_string(),
                                "copy".to_string(),
                                true,
                                Some(crate::ui::vector_icons::VectorIcon::Copy),
                            ));
                        }
                        if !r.infohash.is_empty() {
                            items.push((
                                i18n::tr("Copy info hash").to_string(),
                                "copy_hash".to_string(),
                                true,
                                Some(crate::ui::vector_icons::VectorIcon::Info),
                            ));
                        }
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
                self.selected_key = rows_ref.get(ri).map(row_identity);
            }
            // Right click selects the row before the context menu opens
            // (parity with the Models table).
            if let Some(ri) = outcome.right_clicked_row {
                self.selected = Some(ri);
                self.selected_key = rows_ref.get(ri).map(row_identity);
            }
            // Double click adds the result to OUR torrent downloads
            // (user request 29.12.2026), not an external client.
            if let Some(ri) = outcome.double_clicked_row {
                self.selected = Some(ri);
                self.selected_key = rows_ref.get(ri).map(row_identity);
                row_action = Some((ri, RowAction::Download));
            }
            // Keyboard navigation: arrows move the selection (scrolled into
            // view on the next frame), Enter runs the primary action; both
            // ignored while the query field owns the keyboard.
            if !self.field_focused {
                let rows_len = rows_ref.len();
                let (up, down, enter, space) = ui.input(|i| {
                    (
                        i.key_pressed(egui::Key::ArrowUp),
                        i.key_pressed(egui::Key::ArrowDown),
                        i.key_pressed(egui::Key::Enter),
                        i.key_pressed(egui::Key::Space),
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
                    self.selected_key = rows_ref.get(next).map(row_identity);
                    if let Some(rect) = outcome.row_rects.get(next) {
                        ui.scroll_to_rect(*rect, Some(egui::Align::Center));
                    }
                }
                if enter || space {
                    if let Some(ri) = self.selected {
                        row_action = Some((ri, RowAction::Download));
                    }
                }
            }
            if let Some((ri, action)) = outcome.context_action {
                self.selected = Some(ri);
                self.selected_key = rows_ref.get(ri).map(row_identity);
                row_action = Some((
                    ri,
                    match action.as_str() {
                        "copy" => RowAction::CopyMagnet,
                        "copy_hash" => RowAction::CopyInfoHash,
                        _ => RowAction::Download,
                    },
                ));
            }
        });

        // Apply row action + deferred clipboard copy.
        if let Some((idx, action)) = row_action {
            if let Some(row) = rows.get(idx).cloned() {
                self.execute_row_action(&row, action);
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

    /// Headless raw input with the ROOT viewport laid out to `size`.
    fn ts_input(size: egui::Vec2, ev: Vec<egui::Event>) -> egui::RawInput {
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
        i.events.extend(ev);
        i
    }

    /// Centre-ish point of the text galley equal to `needle` (for clicks).
    fn text_point(out: &egui::FullOutput, needle: &str) -> Option<egui::Pos2> {
        out.shapes.iter().find_map(|sh| match &sh.shape {
            egui::epaint::Shape::Text(t) if t.galley.text().to_string() == needle => Some(
                egui::pos2(t.pos.x + 20.0, t.pos.y + t.galley.size().y * 0.5),
            ),
            _ => None,
        })
    }

    /// The download planner categorises each result shape (pure, no UI).
    #[test]
    fn row_download_plan_categorizes_rows() {
        let mut m = row("m", 1, 1);
        m.magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=m".into();
        assert!(matches!(
            row_download_plan(&m),
            RowPlan::Direct(TorrentSource::Magnet(_))
        ));
        let mut h = row("h", 1, 1);
        h.infohash = "0123456789abcdef0123456789abcdef01234567".into();
        assert!(matches!(
            row_download_plan(&h),
            RowPlan::Direct(TorrentSource::Hash(_))
        ));
        let mut u = row("u", 1, 1);
        u.detail = "https://example.com/model.torrent".into();
        assert!(matches!(
            row_download_plan(&u),
            RowPlan::Direct(TorrentSource::Url(_))
        ));
        let mut d = row("d", 1, 1);
        d.detail = "https://www.torlock.com/torrent/123/x.html".into();
        assert!(matches!(row_download_plan(&d), RowPlan::FetchDetail(_)));
        let empty = row("e", 1, 1);
        assert!(matches!(row_download_plan(&empty), RowPlan::Unavailable));
    }

    /// Double click adds the result to OUR torrent downloads (user request
    /// 29.12.2026: «по двойному клику надо добавлять на закачку в наш торрент,
    /// а не внешний!») — the primary action is an internal download, never
    /// `open::that`.
    #[test]
    fn search_double_click_adds_to_our_torrent() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentSearchApp::new(shared, None);
        app.test_actions = Some(Vec::new());
        app.search_done = true;
        app.show_all = true;
        app.query = "x".to_string();
        let mut r0 = row("alpha", 100, 1);
        r0.magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=alpha".into();
        app.all_rows = vec![r0];
        let ctx = egui::Context::default();
        let size = egui::vec2(900.0, 500.0);
        let mut out = ctx.run_ui(ts_input(size, vec![]), |ui| app.render_search_body(ui));
        out.textures_delta.clear();
        let point = text_point(&out, "alpha").expect("row text rendered");
        for pressed in [true, false, true, false] {
            let mut out = ctx.run_ui(
                ts_input(
                    size,
                    vec![
                        egui::Event::PointerMoved(point),
                        egui::Event::PointerButton {
                            pos: point,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::default(),
                        },
                    ],
                ),
                |ui| app.render_search_body(ui),
            );
            out.textures_delta.clear();
        }
        let actions = app.test_actions.take().unwrap();
        assert_eq!(actions.len(), 1, "one download action: {actions:?}");
        assert_eq!(actions[0].action, RowAction::Download);
        assert_eq!(actions[0].name, "alpha");
        assert!(!app.switch_to_share, "the test hook must not flip the tab");
    }

    /// Enter runs the same internal download on the selected row.
    #[test]
    fn search_enter_adds_selected_to_our_torrent() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentSearchApp::new(shared, None);
        app.test_actions = Some(Vec::new());
        app.search_done = true;
        app.show_all = true;
        app.query = "x".to_string();
        let mut r0 = row("alpha", 100, 1);
        r0.magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=alpha".into();
        app.all_rows = vec![r0];
        let ctx = egui::Context::default();
        let size = egui::vec2(900.0, 500.0);
        let key = |k: egui::Key| {
            vec![egui::Event::Key {
                key: k,
                pressed: true,
                modifiers: egui::Modifiers::default(),
                physical_key: None,
                repeat: false,
            }]
        };
        let mut out = ctx.run_ui(ts_input(size, key(egui::Key::ArrowDown)), |ui| {
            app.render_search_body(ui)
        });
        out.textures_delta.clear();
        assert_eq!(app.selected, Some(0));
        let mut out = ctx.run_ui(ts_input(size, key(egui::Key::Enter)), |ui| {
            app.render_search_body(ui)
        });
        out.textures_delta.clear();
        let actions = app.test_actions.take().unwrap();
        assert_eq!(
            actions.len(),
            1,
            "Enter downloads the selection: {actions:?}"
        );
        assert_eq!(actions[0].action, RowAction::Download);
        assert_eq!(actions[0].name, "alpha");
    }

    /// The selection is pinned to the row identity, so sorting keeps the
    /// highlight (and the details panel) on the SAME result.
    #[test]
    fn selection_survives_sort_by_identity() {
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
        let mut a = row("alpha", 100, 1);
        a.infohash = "aa11bb22".into();
        let mut b = row("beta", 200, 2);
        b.infohash = "cc33dd44".into();
        app.all_rows = vec![a, b];
        // Select beta, then sort by name ascending (alpha, beta): beta is index 1.
        app.selected_key = Some("cc33dd44".to_string());
        app.sort_col = Some(0);
        app.sort_desc = false;
        let ctx = egui::Context::default();
        let size = egui::vec2(900.0, 500.0);
        let mut out = ctx.run_ui(ts_input(size, vec![]), |ui| app.render_search_body(ui));
        out.textures_delta.clear();
        assert_eq!(
            app.selected,
            Some(1),
            "selection follows the row identity across sorting"
        );
    }

    /// An empty results table explains itself instead of showing a blank body
    /// (user request 29.12.2026: the blank table read as «broken»).
    #[test]
    fn empty_table_draws_hint() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentSearchApp::new(shared, None);
        app.query = String::new();
        app.all_rows = Vec::new();
        let ctx = egui::Context::default();
        let size = egui::vec2(900.0, 500.0);
        let mut out = ctx.run_ui(ts_input(size, vec![]), |ui| app.render_search_body(ui));
        out.textures_delta.clear();
        let joined: String = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("|");
        assert!(
            joined.contains(&i18n::tr("Enter a query above and press Enter to search.")),
            "empty-table hint missing: {joined}"
        );
    }

    /// Toggling a source persists the selection into the shared config right
    /// away (page mode never reaches the dialog's Esc save).
    #[test]
    fn persist_sources_writes_config() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentSearchApp::new(shared.clone(), None);
        app.sources = vec!["apibay".to_string()];
        app.persist_sources();
        assert_eq!(shared.config().torrent_sources, vec!["apibay".to_string()]);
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

    /// The search toolbar is split into categories and repeats the selected
    /// row's context-menu actions (user request 31.12.2026).
    #[test]
    fn toolbar_repeats_row_actions_and_groups_categories() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentSearchApp::new(shared, None);
        app.query = "ubuntu".to_string();
        let mut r = row("ubuntu 24.04 iso", 100, 5);
        r.magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=ubuntu".into();
        r.infohash = "0123456789abcdef0123456789abcdef01234567".into();
        app.all_rows = vec![r];
        app.selected = Some(0);
        app.test_actions = Some(Vec::new());
        let ctx = egui::Context::default();
        let size = egui::vec2(1100.0, 500.0);
        let frame = |app: &mut TorrentSearchApp, ev: Vec<egui::Event>| {
            let mut out = ctx.run_ui(ts_input(size, ev), |ui| app.render(ui));
            out.textures_delta.clear();
            out
        };
        let out = frame(&mut app, vec![]);
        let texts: Vec<(String, egui::Rect)> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some((
                    t.galley.text().to_string(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect();
        let has = |key: &str| texts.iter().any(|(t, _)| t == &i18n::tr(key));
        assert!(has("Sources"), "sources group");
        assert!(has("Show all"), "sources group");
        let caption_lines = widgets::wrap_caption_lines(
            &ctx,
            &i18n::tr("Download torrent"),
            widgets::TOOL_CAP_MAX_W,
            widgets::TOOL_CAP_MAX_ROWS,
        );
        // `Download torrent` wraps into two ribbon-caption lines.
        for line in &caption_lines {
            assert!(
                texts.iter().any(|(t, y)| y.top() < 60.0 && t == line),
                "download action caption {line:?}: {texts:?}"
            );
        }
        assert!(has("Copy magnet"), "magnet action group");
        assert!(has("Copy info hash"), "hash action group");
        let separators = out
            .shapes
            .iter()
            .filter(|sh| {
                matches!(
                    &sh.shape,
                    egui::Shape::LineSegment { points, .. }
                        if (points[0].x - points[1].x).abs() < 0.1
                            && (points[0].y - points[1].y).abs() <= 18.5
                )
            })
            .count();
        assert_eq!(separators, 2, "toolbar has three logical groups");

        let download_rect = texts
            .iter()
            .find(|(t, y)| t == &caption_lines[0] && y.top() < 60.0)
            .map(|(_, r)| *r)
            .expect("download caption");
        let at = download_rect.center();
        frame(
            &mut app,
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ],
        );
        let mut at_release = ts_input(size, vec![egui::Event::PointerMoved(at)]);
        at_release.events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        });
        let mut out = ctx.run_ui(at_release, |ui| app.render(ui));
        out.textures_delta.clear();
        let actions = app.test_actions.clone().unwrap_or_default();
        assert_eq!(
            actions.len(),
            1,
            "toolbar Download must trigger the row action"
        );
        assert_eq!(actions[0].action, RowAction::Download);
    }

    /// Search table columns behave like the Models table (user report
    /// 30.12.2026: «нормально не изменяется размер столбцов, очень странно
    /// изменяется, сделай поведение как в таблице с моделями»): Name/Size/
    /// Seeds are content-fit and each divider resizes its own left column from
    /// its right edge; the trailing Source column stretches and absorbs the
    /// delta. The new width is recorded under the v2 table key.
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
        // Deterministic starting widths restored on the first frame:
        // Name 120 / Size 90 / Seeds 70 / Source 100 (natural minimum).
        let old_widths = widgets::saved_column_widths();
        widgets::set_saved_column_widths(&HashMap::from([(
            TORRENT_SEARCH_WIDTHS_KEY.to_string(),
            vec![120.0, 90.0, 70.0, 100.0],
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
        // Name does NOT stretch now: its right border is the divider at 120.
        // Dragging it right by 40 grows Name by 40; the trailing Source
        // column absorbs the loss (view 900 = 120 + 90 + 70 + 620).
        let divider_x = 120.0;
        let head_y = 13.0;
        frame(vec![egui::Event::PointerMoved(egui::pos2(
            divider_x, head_y,
        ))]);
        frame(vec![
            egui::Event::PointerMoved(egui::pos2(divider_x, head_y)),
            egui::Event::PointerButton {
                pos: egui::pos2(divider_x, head_y),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
        ]);
        frame(vec![egui::Event::PointerMoved(egui::pos2(
            divider_x + 40.0,
            head_y,
        ))]);
        frame(vec![
            egui::Event::PointerMoved(egui::pos2(divider_x + 40.0, head_y)),
            egui::Event::PointerButton {
                pos: egui::pos2(divider_x + 40.0, head_y),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ]);
        let persisted = widgets::saved_column_widths()
            .get(TORRENT_SEARCH_WIDTHS_KEY)
            .cloned()
            .expect("widths recorded under the v2 table key");
        assert!(
            (persisted[0] - 160.0).abs() < 1.0,
            "the Name column must grow by the drag delta: {persisted:?}"
        );
        for (i, want) in [(1, 90.0), (2, 70.0), (3, 100.0)] {
            assert!(
                (persisted[i] - want).abs() < 1.0,
                "other columns keep their widths [{i}]={}, want {want}: {persisted:?}",
                persisted[i]
            );
        }
        // Drain the dirty set the drag filled, then restore the map: the
        // round-trip probe asserts an empty dirty set when it runs.
        widgets::take_column_width_changes();
        widgets::set_saved_column_widths(&old_widths);
    }

    /// Old stretch-first search widths (e.g. Size 47 / Seeds 46, truncated
    /// headers «РА…»/«СИ…» in the user's screenshot) live under the legacy
    /// key and must not be restored by the v2 stretch-last layout.
    #[test]
    fn search_table_ignores_stale_stretch_first_widths() {
        let _guard = crate::ui::measure_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentSearchApp::new(shared, None);
        let old_widths = widgets::saved_column_widths();
        widgets::set_saved_column_widths(&HashMap::from([(
            "torrent_search.results".to_string(),
            vec![95.375, 47.151, 46.784, 94.625],
        )]));
        let ctx = egui::Context::default();
        let size = egui::vec2(1100.0, 600.0);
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
        let mut texts: Vec<String> = Vec::new();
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
        let joined = texts.join("|");
        for header in ["Name", "Size", "Seeds", "Source"] {
            let full = i18n::tr(header).to_uppercase();
            assert!(
                texts.contains(&full),
                "header {header:?} must render un-truncated as {full:?}: {joined}"
            );
        }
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
        assert!(
            joined.contains("beta"),
            "details panel shows the name: {joined}"
        );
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
        assert!(
            joined.contains(&i18n::tr("Sources")),
            "sources cell: {joined}"
        );
        assert!(
            joined.contains("5/5"),
            "enabled-count sub-caption: {joined}"
        );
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
        // Deterministic theme: the widgets paint `theme::current(ui)`'s
        // accent, so install an explicit theme and assert against its
        // tokens instead of the order-dependent fallback cache.
        let theme = std::sync::Arc::new(
            crate::theme::catalog::load(crate::theme::THEME_BASALT_DARK),
        );
        crate::ui::theme::install(&ctx, &theme);
        let accent: egui::Color32 = theme.tokens.accent.into();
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
        let rows = vec![
            row("ubuntu 24.04 iso", 100, 5),
            row("something else", 200, 1),
        ];
        let shown = displayed_rows("ubuntu", &rows, false);
        assert_eq!(shown.len(), 1);
        assert_eq!(displayed_rows("ubuntu", &rows, true).len(), 2);
        let mut counts = HashMap::new();
        counts.insert("apibay".to_string(), 2usize);
        let text = search_status_text("ubuntu", 1, 2, &counts, &[], false, &["apibay".into()]);
        assert!(text.contains("Torrents found: 1"));
        assert!(text.contains("apibay: 2"));
        let none = search_status_text("ubuntu", 0, 2, &counts, &[], false, &["apibay".into()]);
        assert!(none.contains(&i18n::tr_f(
            "No relevant matches for {query}.",
            &[("query", "ubuntu")]
        )));
    }

    /// A magnet / 40-hex info-hash pasted into the search field still starts
    /// as a source (user request 29.12.2026) — now through the destination
    /// folder picker (user request 31.12.2026); under the headless hook the
    /// picker is skipped and the start recorded.
    #[test]
    fn pasted_magnet_or_hash_still_starts_as_source() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentSearchApp::new(shared, None);
        app.test_actions = Some(Vec::new());
        let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=alpha";
        app.query = magnet.to_string();
        app.start_search();
        let actions = app.test_actions.take().unwrap();
        assert_eq!(
            actions.len(),
            1,
            "the pasted magnet starts one download: {actions:?}"
        );
        assert_eq!(actions[0].action, RowAction::Download);
        // The 40-hex info-hash form goes through the same path.
        let rt2 = tokio::runtime::Runtime::new().unwrap();
        let mut app2 = TorrentSearchApp::new(
            crate::ui::new_context(
                crate::config::Config::default(),
                crate::sudo::Sudo::new(""),
                rt2.handle().clone(),
            ),
            None,
        );
        app2.test_actions = Some(Vec::new());
        app2.query = "0123456789abcdef0123456789abcdef01234567".to_string();
        app2.start_search();
        let actions2 = app2.test_actions.take().unwrap();
        assert_eq!(
            actions2.len(),
            1,
            "the pasted info-hash starts one download: {actions2:?}"
        );
        assert!(matches!(actions2[0].action, RowAction::Download));
    }

    /// The folder the picker chose reaches the runtime as the download
    /// destination (user request 31.12.2026).
    #[test]
    fn destination_picker_answer_propagates_folder() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentSearchApp::new(shared, None);
        app.test_actions = Some(Vec::new());
        let source = TorrentSource::Hash("0123456789abcdef0123456789abcdef01234567".to_string());
        app.pending_start = Some((source, "alpha".to_string()));
        let (tx, rx) = mpsc::channel();
        let _ = tx.send("/picked/models".to_string());
        app.dest_rx = Some(rx);
        app.poll_destination();
        let actions = app.test_actions.take().unwrap();
        assert_eq!(
            actions.len(),
            1,
            "the picker answer starts the download: {actions:?}"
        );
        assert_eq!(actions[0].action, RowAction::Download);
        assert_eq!(actions[0].name, "alpha");
        assert_eq!(
            actions[0].dest,
            Some(std::path::PathBuf::from("/picked/models")),
            "the chosen folder is the install destination"
        );
        assert!(app.pending_start.is_none());
        assert!(app.dest_rx.is_none());
    }

    /// Cancelling the folder picker must NOT start the job and stays quiet
    /// (no error status — user request 31.12.2026).
    #[test]
    fn destination_picker_cancel_is_quiet_and_starts_nothing() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentSearchApp::new(shared, None);
        app.test_actions = Some(Vec::new());
        let source = TorrentSource::Hash("0123456789abcdef0123456789abcdef01234567".to_string());
        app.pending_start = Some((source, "alpha".to_string()));
        let (tx, rx) = mpsc::channel::<String>();
        drop(tx); // the picker worker ended without a selection: cancelled
        app.dest_rx = Some(rx);
        app.poll_destination();
        let actions = app.test_actions.take().unwrap();
        assert!(
            actions.is_empty(),
            "a cancelled picker must not start a job: {actions:?}"
        );
        assert!(app.message.is_none(), "cancellation stays quiet (no error)");
        assert!(app.pending_start.is_none());
        assert!(app.dest_rx.is_none());
        assert!(
            !app.switch_to_share,
            "the cancelled download must not flip the tab"
        );
    }
}
