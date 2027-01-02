//! Torrents window in qBittorrent layout: toolbar (open/start/stop/delete/
//! copy/save), search + state filter, left status/tracker sidebar, 8-column
//! transfer table (sortable headers, autosize on header-boundary double click),
//! bottom detail tabs (General/Trackers/Peers/Web seeds/Files) and a status
//! bar (DHT nodes + total speeds/volumes). All data comes from live runtime
//! snapshots ([`crate::ui::torrent_runtime::torrent_snapshots`]) — no fake rows.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use egui::{Rect, Ui, pos2};

use crate::i18n;
use crate::torrent::create::{quote_path, torrent_with_url_list};
use crate::torrent::load_torrent_registry;
use crate::torrent::telemetry::{
    FileDetail, PeerDetail, TorrentPhase, TorrentSnapshot, TrackerDetail, WebSeedDetail,
};
use crate::ui::vector_icons::VectorIcon;
use crate::ui::{Shared, widgets};

/// Seeder spec for a registry entry (used by the models-table context-menu
/// seeding toggle and the share window actions).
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
    let entry = load_torrent_registry()
        .into_iter()
        .find(|(k, _)| k == name)?;
    let obj = entry.1.as_object()?;
    let files: Vec<String> = obj
        .get("files")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|f| f.as_str())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let rels: Vec<String> = if files.is_empty() {
        vec![name.to_string()]
    } else {
        files
    };
    let entries: Vec<(String, PathBuf)> = {
        // The row's files live in its save_path (the folder the user picked
        // when the download started), else the configured models dir.
        let base_dir = super::torrent_runtime::registry_save_path(obj, &models_dir);
        rels.iter()
            .map(|rel| (rel.clone(), base_dir.join(rel)))
            .collect()
    };
    if entries.is_empty() || !entries.iter().all(|(_, p)| p.is_file()) {
        return None;
    }
    let trackers: Vec<String> = obj
        .get("trackers")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|t| t.as_str())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let dht_nodes: Vec<String> = cfg
        .extra
        .get("dht_nodes")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    Some(crate::torrent::seeder::SeederSpec {
        name: name.to_string(),
        entries,
        trackers: if trackers.is_empty() {
            crate::torrent::torrent_trackers(&cfg)
        } else {
            trackers
        },
        webseed_port: cfg.webseed_port,
        comment: String::new(),
        seeding_port: cfg.seeding_port,
        dht_enabled: cfg.dht_enabled,
        dht_nodes,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickerAction {
    OpenTorrent,
    CreateTorrent,
}

#[cfg(test)]
/// Headless-test hook for the destination folder picker (user request
/// 31.12.2026: every new download asks where to save it first): replaces the
/// native dialog with a queue so tests can drive the ask → answer → start
/// chain without a display.
#[derive(Default)]
pub struct TestPickerHook {
    /// Sources passed to [`TorrentShareApp::ask_destination`], in order.
    pub asked: Vec<crate::torrent::client::TorrentSource>,
    /// Queued folder-picker answers consumed by `ask_destination`:
    /// `Some(path)` = the chosen folder, `None` = cancelled.
    pub answers: std::collections::VecDeque<Option<PathBuf>>,
    /// (source, dest) pairs that reached the runtime instead of a real job.
    pub started: Vec<(crate::torrent::client::TorrentSource, Option<PathBuf>)>,
}

pub struct TorrentShareApp {
    shared: Shared,
    snapshots: Vec<TorrentSnapshot>,
    /// First runtime snapshot fetched (false while the list area would be
    /// blank on page open; drives the synchronous loading placeholder).
    polled: bool,
    /// Selected row identity: `TorrentSnapshot::registry_key`.
    selected_key: Option<String>,
    /// Sidebar/state combo filter: all/seeding/downloading/stopped/error.
    state_filter: String,
    /// Tracker URL filter from the sidebar (None = all trackers).
    tracker_filter: Option<String>,
    filter_text: String,
    sort_col: Option<usize>,
    sort_desc: bool,
    col_w_override: [Option<f32>; 8],
    detail_tab: usize,
    /// Height of the resizable info (details) section in px, persisted under
    /// `split_sizes["torrents_details"]` (drag grip, user request 29.12.2026).
    details_h: f32,
    last_refresh: Instant,
    pending_status: HashMap<String, (String, Instant)>,
    pending_clipboard: Option<String>,
    ctx_menu_rect: Option<Rect>,
    pub should_close: bool,
    /// Hosted as a main-window page: Esc does not close the window.
    pub page_mode: bool,
    picker_rx: Option<Receiver<String>>,
    picker_action: PickerAction,
    address_rx: Option<Receiver<Option<String>>>,
    remove_rx: Option<Receiver<(String, String, String, bool)>>,
    /// Source waiting for the native folder-picker answer: every NEW download
    /// asks where to save it first (user request 31.12.2026).
    pending_source: Option<crate::torrent::client::TorrentSource>,
    /// Folder-picker answer channel (a disconnected sender = cancelled).
    dest_rx: Option<Receiver<String>>,
    #[cfg(test)]
    /// Headless-test hook for the destination picker (see [`TestPickerHook`]).
    pub test_picker: Option<TestPickerHook>,
}

/// Default widths for the eight qBittorrent columns (Name/Size/Progress/
/// Status/Seeds/Peers/Download/Upload).
const DEFAULT_COL_W: [f32; 8] = [260.0, 90.0, 95.0, 190.0, 70.0, 70.0, 90.0, 90.0];
const HEAD_H: f32 = 26.0;
const ROW_H: f32 = 24.0;
const STATUS_BAR_H: f32 = 24.0;
const DETAILS_MIN_H: f32 = 150.0;
const DETAILS_DEFAULT_H: f32 = 230.0;
/// Max height of the resizable info section (drag grip, user request
/// 29.12.2026: «секцию информации можно двигать»).
const DETAILS_MAX_H: f32 = 560.0;
/// Height of the transparent grip band between the table and the info section
/// (kept at the uniform 8 px panel gap; the 6 px pill sits inside it).
const GRIP_BAND_H: f32 = 8.0;
const SIDEBAR_W: f32 = 200.0;

/// Format a transfer rate (`k/M/G` units via the app's byte formatter).
fn format_speed(bps: u64) -> String {
    if bps == 0 {
        String::new()
    } else {
        format!("{}/s", i18n::format_bytes(Some(bps as i64)))
    }
}

fn format_progress(progress: f64) -> String {
    format!("{:.1}%", (progress * 100.0).clamp(0.0, 100.0))
}

fn phase_color(ui: &Ui, phase: TorrentPhase) -> egui::Color32 {
    match phase {
        TorrentPhase::Seeding | TorrentPhase::Completed => {
            super::models::theme_row_color(ui, "loaded").unwrap_or(ui.visuals().strong_text_color())
        }
        TorrentPhase::Metadata | TorrentPhase::Checking | TorrentPhase::Downloading => {
            crate::ui::theme::current(ui).tokens.accent.into()
        }
        TorrentPhase::Error => ui.visuals().error_fg_color,
        _ => ui.visuals().weak_text_color(),
    }
}

/// Status caption for a snapshot (qBittorrent-style progress phase text).
fn share_status_text(snap: &TorrentSnapshot) -> String {
    match snap.phase {
        TorrentPhase::Metadata => i18n::tr("Downloading metadata…"),
        TorrentPhase::Checking => {
            if snap.validate_total > 0 {
                i18n::tr_f(
                    "Validating: {done} / {total}",
                    &[
                        ("done", &snap.validate_done.to_string()),
                        ("total", &snap.validate_total.to_string()),
                    ],
                )
            } else {
                i18n::tr("Checking")
            }
        }
        TorrentPhase::Downloading => format!(
            "{} {}",
            i18n::tr("Downloading"),
            format_progress(snap.progress)
        ),
        TorrentPhase::Seeding => i18n::tr("Seeding"),
        TorrentPhase::Completed => i18n::tr("Completed"),
        TorrentPhase::Stopped => i18n::tr("Stopped"),
        TorrentPhase::Error => format!("{}: {}", i18n::tr("Error"), snap.error),
    }
}

/// Pending caption (Starting…/Stopping…) wins ONLY while the row is not
/// actively working: a live Metadata/Checking/Downloading/Seeding phase (or
/// an Error) renders its real status. The old unconditional override froze
/// «Starting…» for 5 s over a start that was already hashing, then snapped
/// back to «Stopped» even though the seeder was running.
fn pending_or_live(pending: Option<&str>, snap: &TorrentSnapshot) -> String {
    let working = matches!(
        snap.phase,
        TorrentPhase::Metadata
            | TorrentPhase::Checking
            | TorrentPhase::Downloading
            | TorrentPhase::Seeding
            | TorrentPhase::Error
    );
    if working {
        share_status_text(snap)
    } else {
        match pending {
            Some(p) => p.to_string(),
            None => share_status_text(snap),
        }
    }
}

pub fn tracker_status_label(status: &str) -> String {
    match status {
        "Working" => i18n::tr("Working"),
        "Updating" => i18n::tr("Updating"),
        "Not contacted" => i18n::tr("Not contacted"),
        "Stopped" => i18n::tr("Stopped"),
        "Error" => i18n::tr("Error"),
        other => other.to_string(),
    }
}

fn direction_label(dir: &str) -> String {
    match dir {
        "Inbound" => i18n::tr("Inbound"),
        "Outbound" => i18n::tr("Outbound"),
        other => other.to_string(),
    }
}

fn peer_state_label(state: &str) -> String {
    match state {
        "Seed" => i18n::tr("Seed"),
        "Peering" => i18n::tr("Peering"),
        "Interested" => i18n::tr("Interested"),
        "Choked" => i18n::tr("Choked"),
        "Unchoked" => i18n::tr("Unchoked"),
        "Serving" => i18n::tr("Serving"),
        other => other.to_string(),
    }
}

fn webseed_status_label(status: &str) -> String {
    match status {
        "Active" => i18n::tr("Active"),
        "Downloading" => i18n::tr("Downloading"),
        "Stopped" => i18n::tr("Stopped"),
        "Error" => i18n::tr("Error"),
        other => other.to_string(),
    }
}

/// Known seeds from tracker swarm data (max reported `seeds`).
fn known_seeds(snap: &TorrentSnapshot) -> u32 {
    snap.trackers
        .iter()
        .filter_map(|t| t.seeds)
        .max()
        .unwrap_or(0)
}

/// Known leechers from tracker swarm data (max reported `leechers`); fallback
/// to discovered peer count when no tracker reported counts (DHT/PEX/x.pe).
fn known_leechers(snap: &TorrentSnapshot) -> u32 {
    if let Some(max) = snap.trackers.iter().filter_map(|t| t.leechers).max() {
        return max;
    }
    let k = snap.peers_known as u32;
    if k > 0 { k } else { 0 }
}

/// Sorting comparator over the 8 transfer columns (pure, testable).
/// 0 Name, 1 Size, 2 Progress, 3 Status, 4 Seeds, 5 Peers, 6 Download, 7 Upload.
pub fn share_snapshot_cmp(
    col: usize,
    desc: bool,
    a: &TorrentSnapshot,
    b: &TorrentSnapshot,
) -> std::cmp::Ordering {
    let ord = match col {
        1 => a.size.cmp(&b.size),
        2 => a
            .progress
            .partial_cmp(&b.progress)
            .unwrap_or(std::cmp::Ordering::Equal),
        3 => share_status_text(a)
            .to_lowercase()
            .cmp(&share_status_text(b).to_lowercase()),
        4 => a.seeds_connected.cmp(&b.seeds_connected),
        5 => a
            .peers_connected
            .saturating_sub(a.seeds_connected)
            .cmp(&b.peers_connected.saturating_sub(b.seeds_connected)),
        6 => a.dl_bps.cmp(&b.dl_bps),
        7 => a.up_bps.cmp(&b.up_bps),
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    };
    let ord = if desc { ord.reverse() } else { ord };
    if ord == std::cmp::Ordering::Equal {
        a.name.to_lowercase().cmp(&b.name.to_lowercase())
    } else {
        ord
    }
}

/// Text shown in one table cell (also used for auto-size measurement).
fn cell_text(snap: &TorrentSnapshot, col: usize) -> String {
    match col {
        0 => snap.name.clone(),
        1 => i18n::format_bytes(Some(snap.size as i64)),
        2 => format_progress(snap.progress),
        3 => share_status_text(snap),
        4 => format!("{} ({})", snap.seeds_connected, known_seeds(snap)),
        5 => {
            let leechers = snap.peers_connected.saturating_sub(snap.seeds_connected);
            format!("{} ({})", leechers, known_leechers(snap))
        }
        6 => format_speed(snap.dl_bps),
        7 => format_speed(snap.up_bps),
        _ => String::new(),
    }
}

fn share_headers() -> [String; 8] {
    [
        i18n::tr("Name"),
        i18n::tr("Size"),
        i18n::tr("Progress"),
        i18n::tr("Status"),
        i18n::tr("Seeds"),
        i18n::tr("Peers"),
        i18n::tr("Download"),
        i18n::tr("Upload"),
    ]
}

/// Tracker host (for the compact sidebar list) + optional port.
fn tracker_host(url: &str) -> String {
    let stripped = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    if stripped.starts_with('[') {
        if let Some(end) = stripped.find(']') {
            return stripped[..end + 1].to_string();
        }
    }
    stripped
        .split(['/', '?'])
        .next()
        .unwrap_or(stripped)
        .to_string()
}

/// Give a web seed URL its port (for the Web seeds column).
fn url_port(url: &str) -> String {
    let host = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or(url);
    host.rsplit_once(':')
        .map(|(_, p)| p.to_string())
        .unwrap_or_else(|| {
            if url.starts_with("https://") {
                "443".to_string()
            } else {
                "80".to_string()
            }
        })
}

/// Initial value for «Open torrent from address»: prefill the field only when
/// the clipboard already contains a usable magnet link, HTTP(S) .torrent URL or
/// info-hash. Any other clipboard text leaves the prompt empty (user request
/// 31.12.2026: «если в буфере обмена подходящая ссылка, то заполнить автоматически»).
pub fn open_address_default(clipboard_text: &str) -> String {
    let text = clipboard_text.trim();
    if text.is_empty() || source_from_text(text).is_err() {
        return String::new();
    }
    text.to_string()
}

/// Parse the free-text «Open address» input: magnet, .torrent URL or info
/// hash. Returns a source or a localized error caption.
pub fn source_from_text(text: &str) -> Result<crate::torrent::client::TorrentSource, String> {
    let t = text.trim();
    if t.is_empty() {
        return Err(i18n::tr("Empty torrent address"));
    }
    if t.starts_with("magnet:") || t.starts_with("MAGNET:") {
        crate::torrent::meta::parse_magnet(t).map_err(|_| i18n::tr("Invalid magnet link"))?;
        return Ok(crate::torrent::client::TorrentSource::Magnet(t.to_string()));
    }
    if t.starts_with("http://") || t.starts_with("https://") {
        return Ok(crate::torrent::client::TorrentSource::Url(t.to_string()));
    }
    if crate::torrent::meta::parse_info_hash(t).is_some() {
        return Ok(crate::torrent::client::TorrentSource::Hash(t.to_string()));
    }
    Err(i18n::tr("Unsupported torrent address"))
}

/// Persisted column widths of the distribution table
/// (`config.table_columns["torrent_share.main"]`, base scale).
fn saved_share_widths() -> [Option<f32>; 8] {
    let mut out = [None; 8];
    if let Some(w) = widgets::saved_column_widths().get("torrent_share.main") {
        if w.len() == 8 {
            for (i, o) in out.iter_mut().enumerate() {
                *o = Some(w[i]);
            }
        }
    }
    out
}

/// Record the current column widths of the distribution table.
fn persist_share_widths(overrides: &[Option<f32>; 8]) {
    let base: Vec<f32> = (0..8)
        .map(|c| overrides[c].unwrap_or(DEFAULT_COL_W[c]))
        .collect();
    widgets::remember_column_widths(Some("torrent_share.main"), &base);
}

/// Effective widths of the eight distribution-table columns at the current
/// zoom. The last column stretches to consume spare viewport width unless its
/// width was explicitly resized. `needs_h_scroll` is true only when the real
/// column total exceeds the viewport by more than a sub-pixel rounding tail;
/// an exactly fitting table must not paint a horizontal scrollbar.
fn share_table_widths(overrides: &[Option<f32>; 8], panel_w: f32, zoom: f32) -> (Vec<f32>, bool) {
    let mut widths: Vec<f32> = (0..8)
        .map(|c| overrides[c].unwrap_or(DEFAULT_COL_W[c]) * zoom)
        .collect();
    if overrides[7].is_none() {
        let sum: f32 = widths.iter().sum();
        if sum < panel_w {
            widths[7] += panel_w - sum;
        }
    }
    let sum: f32 = widths.iter().sum();
    (widths, sum > panel_w + 0.5)
}

impl TorrentShareApp {
    pub(crate) fn new(shared: Shared) -> Self {
        let details_h = shared
            .with_config(|c| {
                c.split_sizes
                    .get("torrents_details")
                    .and_then(|v| v.first().copied())
                    .map(|h| (h as f32).clamp(DETAILS_MIN_H + 8.0, DETAILS_MAX_H))
            })
            .unwrap_or(DETAILS_DEFAULT_H + 8.0);
        Self {
            shared,
            snapshots: Vec::new(),
            polled: false,
            selected_key: None,
            state_filter: "all".to_string(),
            tracker_filter: None,
            filter_text: String::new(),
            sort_col: None,
            sort_desc: false,
            col_w_override: saved_share_widths(),
            detail_tab: 0,
            details_h,
            last_refresh: Instant::now() - Duration::from_secs(5),
            pending_status: HashMap::new(),
            pending_clipboard: None,
            ctx_menu_rect: None,
            should_close: false,
            page_mode: false,
            picker_rx: None,
            picker_action: PickerAction::OpenTorrent,
            address_rx: None,
            remove_rx: None,
            pending_source: None,
            dest_rx: None,
            #[cfg(test)]
            test_picker: None,
        }
    }

    /// Persist the info-section height (`split_sizes["torrents_details"]`),
    /// mirroring the models/home splitter persistence.
    fn persist_details_h(&self) {
        {
            let mut cfg = self.shared.cfg.lock().unwrap();
            cfg.split_sizes
                .insert("torrents_details".to_string(), vec![self.details_h as u32]);
        }
        self.shared.save_config();
    }

    fn service_title(&self) -> String {
        let svc = self.shared.with_config(|c| c.service.clone());
        if svc.trim().is_empty() {
            crate::paths::DEFAULT_SERVICE.to_string()
        } else {
            svc
        }
    }

    fn fetch_snapshots(&self) -> Vec<TorrentSnapshot> {
        if crate::ipc::is_child() {
            crate::ipc::request_torrent_snapshots()
        } else {
            super::torrent_runtime::torrent_snapshots(&self.shared)
        }
    }

    fn refresh(&mut self, force: bool) {
        let active = self.snapshots.iter().any(|s| s.is_active());
        let interval = if active {
            Duration::from_millis(450)
        } else {
            Duration::from_millis(1000)
        };
        let now = Instant::now();
        if !force && now.duration_since(self.last_refresh) < interval {
            return;
        }
        self.last_refresh = now;
        self.snapshots = self.fetch_snapshots();
        self.polled = true;
        self.pending_status
            .retain(|_, (_, at)| now.duration_since(*at) < Duration::from_secs(5));
        if let Some(sel) = self.selected_key.clone() {
            if !self.snapshots.iter().any(|s| s.registry_key == sel) {
                self.selected_key = None;
            }
        }
    }

    /// Poll the runtime snapshot immediately, bypassing the idle interval.
    /// Used when the page switches to the transfer list right after a search
    /// result was added to OUR torrents, so the new row shows up at once
    /// (user request 29.12.2026).
    pub fn force_refresh(&mut self) {
        self.refresh(true);
    }

    fn selected_snapshot(&self) -> Option<&TorrentSnapshot> {
        let key = self.selected_key.as_deref()?;
        self.snapshots.iter().find(|s| s.registry_key == key)
    }

    /// Status caption with optimistic pending transition (Starting/Stopping);
    /// a live working phase always wins (see [`pending_or_live`]).
    fn status_with_pending(&self, snap: &TorrentSnapshot) -> String {
        let pending = self
            .pending_status
            .get(&snap.info_hash)
            .or_else(|| self.pending_status.get(&snap.registry_key))
            .map(|(t, _)| t.clone());
        pending_or_live(pending.as_deref(), snap)
    }

    fn row_passes(&self, snap: &TorrentSnapshot) -> bool {
        if !snap.matches_kind(&self.state_filter) {
            return false;
        }
        if let Some(t) = &self.tracker_filter {
            if !snap.trackers.iter().any(|tr| &tr.url == t) {
                return false;
            }
        }
        let needle = self.filter_text.trim().to_lowercase();
        if !needle.is_empty() {
            let name_match = snap.name.to_lowercase().contains(&needle);
            let hash_match = snap.info_hash.to_lowercase().contains(&needle);
            let file_match = snap
                .files
                .iter()
                .any(|f| f.path.to_lowercase().contains(&needle));
            if !name_match && !hash_match && !file_match {
                return false;
            }
        }
        true
    }

    /// Start a download in a given folder (the picker answer or a resume).
    fn start_source_with_dest(
        &mut self,
        source: crate::torrent::client::TorrentSource,
        dest: Option<PathBuf>,
    ) {
        #[cfg(test)]
        if let Some(hook) = self.test_picker.as_mut() {
            hook.started.push((source, dest));
            return;
        }
        super::torrent_runtime::start_download(self.shared.clone(), source, dest);
        self.pending_status.clear();
    }

    /// Every NEW download first asks the native folder picker where to save
    /// it (user request 31.12.2026). The chosen folder is passed to the
    /// runtime as the install destination; cancelling drops the job quietly
    /// (no error). The initial folder is the configured models dir.
    fn ask_destination(&mut self, source: crate::torrent::client::TorrentSource) {
        #[cfg(test)]
        if let Some(hook) = self.test_picker.as_mut() {
            hook.asked.push(source.clone());
            if let Some(Some(path)) = hook.answers.pop_front() {
                hook.started.push((source, Some(path)));
            }
            return;
        }
        let (tx, rx) = channel();
        self.pending_source = Some(source);
        self.dest_rx = Some(rx);
        let initial = super::torrent_runtime::models_dir_of_shared(&self.shared)
            .to_string_lossy()
            .into_owned();
        super::native_file_dialog::open(true, &i18n::tr("Choose download folder"), &initial, tx);
    }

    fn poll_channels(&mut self) {
        // File picker answer → start download or create+seed the chosen file.
        if let Some(rx) = self.picker_rx.take() {
            match rx.try_recv() {
                Ok(path) => match self.picker_action {
                    PickerAction::OpenTorrent => {
                        // The chosen .torrent starts as a download once the
                        // user picked its save folder (next step).
                        self.ask_destination(crate::torrent::client::TorrentSource::TorrentFile(
                            PathBuf::from(path),
                        ));
                    }
                    PickerAction::CreateTorrent => {
                        let cfg = self.shared.config();
                        let models_dir = {
                            let d = cfg.models_dir.trim();
                            if d.is_empty() {
                                crate::paths::default_models_dir()
                            } else {
                                crate::util::expanduser(d)
                            }
                        };
                        let p = PathBuf::from(&path);
                        // Accept either a picked file or a folder of model files.
                        let entries: Vec<(String, PathBuf)> = if p.is_dir() {
                            std::fs::read_dir(&p)
                                .ok()
                                .into_iter()
                                .flatten()
                                .flatten()
                                .map(|e| e.path())
                                .filter(|e| e.extension().map(|x| x == "basalt").unwrap_or(false))
                                .map(|e| {
                                    let rel = e
                                        .file_name()
                                        .map(|s| s.to_string_lossy().into_owned())
                                        .unwrap_or_default();
                                    (rel, e)
                                })
                                .collect()
                        } else {
                            let rel = p
                                .file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            vec![(rel, p.clone())]
                        };
                        if !entries.is_empty() {
                            let name = entries
                                .first()
                                .map(|(rel, _)| rel.clone())
                                .unwrap_or_else(|| "torrent".to_string());
                            let dht_nodes = cfg
                                .extra
                                .get("dht_nodes")
                                .and_then(|v| v.as_array())
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|v| v.as_str())
                                        .map(String::from)
                                        .collect()
                                })
                                .unwrap_or_default();
                            let spec = crate::torrent::seeder::SeederSpec {
                                name,
                                entries,
                                trackers: crate::torrent::torrent_trackers(&cfg),
                                webseed_port: cfg.webseed_port,
                                comment: String::new(),
                                seeding_port: cfg.seeding_port,
                                dht_enabled: cfg.dht_enabled,
                                dht_nodes,
                            };
                            super::start_seeding(self.shared.clone(), spec);
                            let _ = models_dir;
                        } else {
                            crate::notify::notify(
                                &self.service_title(),
                                &i18n::tr("No model files found"),
                            );
                        }
                    }
                },
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.picker_rx = Some(rx);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }
        }
        // Address prompt answer → parse and add torrent (the folder picker
        // asks for the save location before the job starts).
        if let Some(rx) = self.address_rx.take() {
            match rx.try_recv() {
                Ok(res) => {
                    if let Some(text) = res {
                        match source_from_text(&text) {
                            Ok(src) => self.ask_destination(src),
                            Err(e) => {
                                crate::notify::notify(&self.service_title(), &e);
                            }
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.address_rx = Some(rx);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }
        }
        // Folder-picker answer → start the pending download in the chosen
        // folder. A cancelled picker (the worker disconnected without a
        // path) drops the job quietly — no error, no job.
        if let Some(rx) = self.dest_rx.take() {
            match rx.try_recv() {
                Ok(path) => {
                    if let Some(src) = self.pending_source.take() {
                        self.start_source_with_dest(src, Some(PathBuf::from(path)));
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.dest_rx = Some(rx);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.pending_source = None;
                }
            }
        }
        // Remove confirmation → issue removal command.
        if let Some(rx) = self.remove_rx.take() {
            match rx.try_recv() {
                Ok((selector, info_hash, _name, delete_files)) => {
                    super::torrent_runtime::remove_torrent(
                        self.shared.clone(),
                        &selector,
                        &info_hash,
                        delete_files,
                    );
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.remove_rx = Some(rx);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }
        }
    }

    fn request_open_address(&mut self) {
        let sh = self.shared.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            // Clipboard access is best-effort and may fail (no clipboard
            // owner, Wayland restriction); a failed read is simply an empty
            // field. Validation uses the exact same parser as the OK button.
            let clipboard = arboard::Clipboard::new()
                .and_then(|mut c| c.get_text())
                .unwrap_or_default();
            let initial = open_address_default(&clipboard);
            let answer = super::install::ask_text(
                &sh,
                &i18n::tr("Open torrent from address"),
                &i18n::tr("Paste a magnet link, .torrent URL or info hash"),
                &initial,
            );
            let _ = tx.send(answer);
        });
        self.address_rx = Some(rx);
    }

    fn request_open_torrent(&mut self) {
        let initial = crate::paths::torrents_dir().to_string_lossy().to_string();
        let (tx, rx) = channel();
        self.picker_action = PickerAction::OpenTorrent;
        self.picker_rx = Some(rx);
        super::native_file_dialog::open(false, &i18n::tr("Open .torrent…"), &initial, tx);
    }

    fn request_create_torrent(&mut self) {
        let initial = {
            let cfg = self.shared.config();
            let d = cfg.models_dir.trim();
            if d.is_empty() {
                crate::paths::default_models_dir()
            } else {
                crate::util::expanduser(d)
            }
        };
        let (tx, rx) = channel();
        self.picker_action = PickerAction::CreateTorrent;
        self.picker_rx = Some(rx);
        super::native_file_dialog::open(
            false,
            &i18n::tr("Create torrent…"),
            &initial.to_string_lossy(),
            tx,
        );
    }

    /// qBittorrent-style delete dialog: one question + «also delete the
    /// content files» checkbox; `remove_torrent` gets `delete_files` from the
    /// checkbox (user request 29.12.2026).
    fn request_remove(&mut self, snap: &TorrentSnapshot) {
        let sh = self.shared.clone();
        let (tx, rx) = channel();
        let selector = snap.registry_key.clone();
        let info_hash = snap.info_hash.clone();
        let name = snap.name.clone();
        let title = i18n::tr("Remove torrents");
        let text = i18n::tr_f(
            "Are you sure you want to remove «{name}» from the torrent list?",
            &[("name", &name)],
        );
        std::thread::spawn(move || {
            if let Some(delete_files) = super::install::ask_confirm(
                &sh,
                &title,
                &text,
                Some(&i18n::tr("Also delete the content files")),
                &i18n::tr("Remove torrent"),
                &i18n::tr("Cancel"),
            ) {
                let _ = tx.send((selector, info_hash, name, delete_files));
            }
        });
        self.remove_rx = Some(rx);
    }

    fn stop_row(&mut self, snap: &TorrentSnapshot) {
        let key = if snap.info_hash.len() == 40 {
            snap.info_hash.clone()
        } else {
            snap.registry_key.clone()
        };
        self.pending_status
            .insert(key, (i18n::tr("Stopping…"), Instant::now()));
        super::torrent_runtime::stop_torrent(&self.shared, &snap.registry_key);
    }

    fn resume_row(&mut self, snap: &TorrentSnapshot) {
        let key = if snap.info_hash.len() == 40 {
            snap.info_hash.clone()
        } else {
            snap.registry_key.clone()
        };
        self.pending_status
            .insert(key, (i18n::tr("Starting…"), Instant::now()));
        super::torrent_runtime::resume_torrent(self.shared.clone(), &snap.registry_key);
    }

    fn copy_magnet(&mut self, snap: &TorrentSnapshot) {
        if snap.magnet.is_empty() {
            return;
        }
        self.pending_clipboard = Some(snap.magnet.clone());
        crate::notify::notify(
            &self.service_title(),
            &i18n::tr("The magnet link was copied to the clipboard"),
        );
    }

    fn copy_info_hash(&mut self, snap: &TorrentSnapshot) {
        if snap.info_hash.is_empty() {
            return;
        }
        self.pending_clipboard = Some(snap.info_hash.clone());
        crate::notify::notify(
            &self.service_title(),
            &i18n::tr("Info hash copied to the clipboard"),
        );
    }

    fn open_folder(&mut self, snap: &TorrentSnapshot) {
        let cfg = self.shared.config();
        let models_dir = {
            let d = cfg.models_dir.trim();
            if d.is_empty() {
                crate::paths::default_models_dir()
            } else {
                crate::util::expanduser(d)
            }
        };
        let folder = if !snap.save_path.trim().is_empty() {
            PathBuf::from(snap.save_path.clone())
        } else {
            models_dir
        };
        let _ = open::that(&folder);
    }

    fn save_webseed(&mut self, snap: &TorrentSnapshot) {
        let svc = self.service_title();
        if snap.torrent_path.is_empty() || !PathBuf::from(&snap.torrent_path).is_file() {
            crate::notify::notify(&svc, &i18n::tr("The .torrent file is missing."));
            return;
        }
        let mut port = if snap.webseed_port != 0 {
            snap.webseed_port
        } else {
            self.shared.with_config(|c| c.webseed_port)
        };
        if port == 0 {
            port = 8081;
        }
        let mut hosts: Vec<String> = Vec::new();
        let lan = crate::platform::primary_lan_ip();
        if lan != "127.0.0.1" && !hosts.contains(&lan) {
            hosts.push(lan);
        }
        hosts.push("127.0.0.1".to_string());
        let files: Vec<String> = if snap.files.is_empty() {
            vec![snap.name.clone()]
        } else {
            snap.files.iter().map(|f| f.path.clone()).collect()
        };
        let url_list: Vec<String> = if files.len() == 1 {
            hosts
                .iter()
                .map(|h| format!("http://{h}:{port}/{}", quote_path(&files[0])))
                .collect()
        } else {
            hosts
                .iter()
                .map(|h| format!("http://{h}:{port}/"))
                .collect()
        };
        match std::fs::read(&snap.torrent_path) {
            Ok(blob) => match torrent_with_url_list(&blob, &url_list) {
                Ok(new_blob) => {
                    let dir = crate::paths::torrents_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    let out = dir.join(format!("{}.webseed.torrent", snap.name));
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
                    &i18n::tr_f(
                        "Could not read the .torrent: {err}",
                        &[("err", &e.to_string())],
                    ),
                );
            }
        }
    }

    /// Persist the Torrents sidebar group collapse state (merge-safe config
    /// save; user request 29.12.2026: groups fold to header + total).
    fn persist_ts_collapse(&self, state_group: bool, val: bool) {
        {
            let mut cfg = self.shared.cfg.lock().unwrap();
            if state_group {
                cfg.ts_state_collapsed = val;
            } else {
                cfg.ts_trackers_collapsed = val;
            }
        }
        self.shared.save_config();
    }

    fn apply_action(&mut self, action: UiAction) {
        match action {
            UiAction::OpenTorrent => self.request_open_torrent(),
            UiAction::OpenAddress => self.request_open_address(),
            UiAction::CreateTorrent => self.request_create_torrent(),
            UiAction::Start(s) => self.resume_row(&s),
            UiAction::Stop(s) => self.stop_row(&s),
            UiAction::OpenFolder(s) => self.open_folder(&s),
            UiAction::CopyMagnet(s) => self.copy_magnet(&s),
            UiAction::CopyHash(s) => self.copy_info_hash(&s),
            UiAction::SaveWebseed(s) => self.save_webseed(&s),
            UiAction::Remove(s) => self.request_remove(&s),
        }
    }

    /// Render the qBittorrent-style Torrents window (dialog mode: the
    /// toolbar sits on top of the body, one row).
    pub fn render(&mut self, ui: &mut Ui) {
        if !self.page_mode && super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }
        self.render_toolbar(ui);
        self.render_body(ui);
    }

    /// Top toolbar: ONE ribbon row with the filter field (user request
    /// 29.12.2026: «фильтр перенести наверх, не надо делать двухэтажное
    /// меню»). The state combo used to live in the second row and duplicated
    /// the sidebar «СОСТОЯНИЕ» group — it is gone; state is filtered from the
    /// sidebar only («убрать инструмент из тулбара где сейчас написано все»).
    ///
    /// This is the dialog/standalone composition: it owns the toolbar panel.
    /// The unified main window calls [`Self::render_toolbar_cells`] inside its
    /// single page menu instead.
    pub fn render_toolbar(&mut self, ui: &mut Ui) {
        let toolbar = egui::Panel::top("ts_toolbar")
            .show_separator_line(false)
            .frame(widgets::toolbar_frame(ui));
        toolbar.show(ui, |ui| self.render_toolbar_cells(ui));
    }

    /// Toolbar CONTENT only (no panel/frame): the caller owns the surrounding
    /// toolbar band. Actions are applied immediately, as in dialog mode.
    pub(crate) fn render_toolbar_cells(&mut self, ui: &mut Ui) {
        let pre_sel = self.selected_snapshot().cloned();
        let mut action: Option<UiAction> = None;

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            use crate::ui::vector_icons::VectorIcon;
            if widgets::tool_button(ui, VectorIcon::Folder, &i18n::tr("Open .torrent…"), true)
                .clicked()
            {
                action = Some(UiAction::OpenTorrent);
            }
            if widgets::tool_button(ui, VectorIcon::Link, &i18n::tr("Open address…"), true)
                .clicked()
            {
                action = Some(UiAction::OpenAddress);
            }
            if widgets::tool_button(ui, VectorIcon::Plus, &i18n::tr("Create torrent…"), true)
                .clicked()
            {
                action = Some(UiAction::CreateTorrent);
            }
            widgets::tool_separator(ui);
            let has_sel = pre_sel.is_some();
            if widgets::tool_button(ui, VectorIcon::Trash, &i18n::tr("Delete"), has_sel).clicked() {
                if let Some(s) = pre_sel.clone() {
                    action = Some(UiAction::Remove(s));
                }
            }
            let sel_active = pre_sel
                .as_ref()
                .map(|s| {
                    matches!(
                        s.phase,
                        TorrentPhase::Seeding
                            | TorrentPhase::Downloading
                            | TorrentPhase::Metadata
                            | TorrentPhase::Checking
                            | TorrentPhase::Completed
                    )
                })
                .unwrap_or(false);
            let sel_stopped = pre_sel
                .as_ref()
                .map(|s| matches!(s.phase, TorrentPhase::Stopped | TorrentPhase::Error))
                .unwrap_or(false);
            if widgets::tool_button(ui, VectorIcon::Play, &i18n::tr("Start"), sel_stopped).clicked()
            {
                if let Some(s) = pre_sel.clone() {
                    action = Some(UiAction::Start(s));
                }
            }
            if widgets::tool_button(ui, VectorIcon::Stop, &i18n::tr("Stop"), sel_active).clicked() {
                if let Some(s) = pre_sel.clone() {
                    action = Some(UiAction::Stop(s));
                }
            }
            widgets::tool_separator(ui);
            if widgets::tool_button(ui, VectorIcon::Folder, &i18n::tr("Open folder"), has_sel)
                .clicked()
            {
                if let Some(s) = pre_sel.clone() {
                    action = Some(UiAction::OpenFolder(s));
                }
            }
            widgets::tool_separator(ui);
            let can_magnet = pre_sel
                .as_ref()
                .map(|s| !s.magnet.is_empty() && s.info_hash.len() == 40)
                .unwrap_or(false);
            let r =
                widgets::tool_button(ui, VectorIcon::Copy, &i18n::tr("Copy magnet"), can_magnet)
                    .on_hover_text(i18n::tr("Copy magnet link"));
            if r.clicked() {
                if let Some(s) = pre_sel.clone() {
                    action = Some(UiAction::CopyMagnet(s));
                }
            }
            let can_save = pre_sel
                .as_ref()
                .map(|s| !s.torrent_path.is_empty() && PathBuf::from(&s.torrent_path).is_file())
                .unwrap_or(false);
            let r =
                widgets::tool_button(ui, VectorIcon::Save, &i18n::tr("Save .torrent"), can_save)
                    .on_hover_text(i18n::tr("Save .torrent with web seed"));
            if r.clicked() {
                if let Some(s) = pre_sel.clone() {
                    action = Some(UiAction::SaveWebseed(s));
                }
            }
            widgets::tool_separator(ui);
            // Stacked compact filter control in the SAME row (single-
            // storey toolbar): icon above a narrow short field.
            let _field = widgets::tool_field(
                ui,
                VectorIcon::Filter,
                &mut self.filter_text,
                &i18n::tr("Filter"),
                widgets::FIELD_W,
                false,
            );
            // The «{shown} of {total} torrents» counter was removed (user
            // request 30.12.2026: «убери эту надпись»): it always read
            // «N of N» (shown == total), carrying no information.
        });
        if let Some(act) = action {
            self.apply_action(act);
        }
    }

    /// Everything below the toolbar: status bar, the collapsible sidebar
    /// groups, the details panel and the central table. Page mode calls this
    /// inside the tab pane; dialog mode calls it right after
    /// [`Self::render_toolbar`].
    pub fn render_body(&mut self, ui: &mut Ui) {
        if let Some(text) = self.pending_clipboard.take() {
            ui.ctx().copy_text(text);
        }
        self.poll_channels();
        self.refresh(false);
        ui.ctx()
            .request_repaint_after(if self.snapshots.iter().any(|s| s.is_active()) {
                Duration::from_millis(400)
            } else {
                Duration::from_millis(900)
            });

        // --- 2. Status bar (bottom-most stripe) ------------------------------
        {
            let (mut down, mut up, mut dl_bps, mut up_bps, mut dht_nodes) =
                (0u64, 0u64, 0u64, 0u64, 0usize);
            for s in &self.snapshots {
                down = down.saturating_add(s.downloaded);
                up = up.saturating_add(s.uploaded);
                dl_bps = dl_bps.saturating_add(s.dl_bps);
                up_bps = up_bps.saturating_add(s.up_bps);
                dht_nodes += s.dht_nodes;
            }
            let left = i18n::tr_f("DHT nodes: {count}", &[("count", &dht_nodes.to_string())]);
            let rate0 = |v: u64| -> String {
                if v == 0 {
                    format!("{}/s", i18n::format_bytes(Some(0)))
                } else {
                    format_speed(v)
                }
            };
            let right = format!(
                "↓ {} ({})    ↑ {} ({})",
                i18n::format_bytes(Some(down as i64)),
                rate0(dl_bps),
                i18n::format_bytes(Some(up as i64)),
                rate0(up_bps)
            );
            egui::Panel::bottom("ts_status_bar")
                .exact_size(STATUS_BAR_H + 8.0)
                .resizable(false)
                .show_separator_line(false)
                // Separate rounded card (user request 29.12.2026: the page
                // regions must read as distinct cards, not one surface):
                // 8 px outer gap on top, pane-fill background.
                .frame(widgets::card_frame(
                    ui,
                    egui::Margin::symmetric(8, 2),
                    egui::Margin {
                        top: 8,
                        ..Default::default()
                    },
                ))
                .show(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.label(left);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(right);
                        });
                    });
                });
        }

        // --- 3. Left sidebar: state + trackers groups ------------------------
        let mut side_action: Option<String> = None;
        egui::Panel::left("ts_sidebar")
            .resizable(false)
            .show_separator_line(false)
            // Separate rounded card floating on the backing with an AIR
            // FRAME around it (user request 30.12.2026: «воздушная рамка
            // 8 px снаружи» — NOT an outline: «у нас нигде по стилю нет
            // такой обводки», cards stay borderless): 8 px of backing show
            // on the left / top / right of the card (the bottom 8 px gap to
            // the status card comes from the status' own outer margin), so
            // the segment reads as a separate floating block. The allocation
            // carries the left + right gaps so the card keeps SIDEBAR_W. The
            // fill is LIGHTER than the backing («светлее подложки»):
            // `tab_pane_fill` — the raised one-step-lighter tone, the same
            // as the details card.
            .exact_size(SIDEBAR_W + 16.0)
            .frame(
                egui::Frame::new()
                    .fill(widgets::tab_pane_fill(ui))
                    .inner_margin(egui::Margin::symmetric(8, 2))
                    .corner_radius(egui::CornerRadius::same(widgets::CORNER_R as u8))
                    .outer_margin(egui::Margin {
                        left: 8,
                        top: 8,
                        right: 8,
                        ..Default::default()
                    }),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("ts_sidebar_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // Collapsible groups: the header folds the group
                        // down to «header + total count» (user request
                        // 29.12.2026), persisted in the config.
                        let mut state_collapsed = self.shared.with_config(|c| c.ts_state_collapsed);
                        let total_all = self.snapshots.len();
                        if sidebar_group_header(
                            ui,
                            &i18n::tr("State").to_uppercase(),
                            state_collapsed,
                            total_all,
                        ) {
                            state_collapsed = !state_collapsed;
                            self.persist_ts_collapse(true, state_collapsed);
                        }
                        if !state_collapsed {
                            let states = [
                                ("all", i18n::tr("All")),
                                ("seeding", i18n::tr("Seeding")),
                                ("downloading", i18n::tr("Downloading")),
                                ("stopped", i18n::tr("Stopped")),
                                ("error", i18n::tr("Error")),
                            ];
                            for (kind, label) in states {
                                let count = self
                                    .snapshots
                                    .iter()
                                    .filter(|s| s.matches_kind(kind))
                                    .count();
                                let selected = self.state_filter == kind;
                                if sidebar_row(ui, &label, count, selected).clicked() {
                                    side_action = Some(format!("kind:{kind}"));
                                }
                            }
                        }
                        ui.add_space(8.0);
                        let mut trackers_collapsed =
                            self.shared.with_config(|c| c.ts_trackers_collapsed);
                        let mut urls: Vec<String> = Vec::new();
                        for s in &self.snapshots {
                            for t in &s.trackers {
                                if !urls.iter().any(|u| u == &t.url) {
                                    urls.push(t.url.clone());
                                }
                            }
                        }
                        if sidebar_group_header(
                            ui,
                            &i18n::tr("Trackers").to_uppercase(),
                            trackers_collapsed,
                            urls.len(),
                        ) {
                            trackers_collapsed = !trackers_collapsed;
                            self.persist_ts_collapse(false, trackers_collapsed);
                        }
                        if !trackers_collapsed {
                            if urls.is_empty() {
                                ui.add_space(4.0);
                                ui.label(egui::RichText::new("—").weak());
                            }
                            for url in urls {
                                let count = self
                                    .snapshots
                                    .iter()
                                    .filter(|s| s.trackers.iter().any(|t| t.url == url))
                                    .count();
                                let selected = self.tracker_filter.as_deref() == Some(url.as_str());
                                let label = tracker_host(&url);
                                let resp = sidebar_row(ui, &label, count, selected);
                                if resp.clicked() {
                                    side_action = Some(format!("tracker:{url}"));
                                }
                                let resp = resp.on_hover_text(url.clone());
                                let _ = resp;
                            }
                        }
                    });
            });
        if let Some(act) = side_action {
            if let Some(kind) = act.strip_prefix("kind:") {
                self.state_filter = kind.to_string();
                self.selected_key = None;
            } else if let Some(url) = act.strip_prefix("tracker:") {
                if self.tracker_filter.as_deref() == Some(url) {
                    self.tracker_filter = None;
                } else {
                    self.tracker_filter = Some(url.to_string());
                }
                self.selected_key = None;
            }
        }

        // --- Build visible sorted rows with precomputed cell captions --------
        let mut visible_idx: Vec<usize> = (0..self.snapshots.len())
            .filter(|i| self.row_passes(&self.snapshots[*i]))
            .collect();
        if let Some(col) = self.sort_col {
            let desc = self.sort_desc;
            visible_idx.sort_by(|a, b| {
                share_snapshot_cmp(col, desc, &self.snapshots[*a], &self.snapshots[*b])
            });
        }
        let rows_view: Vec<(TorrentSnapshot, [String; 8])> = visible_idx
            .iter()
            .map(|i| {
                let snap = self.snapshots[*i].clone();
                let mut cells = [
                    cell_text(&snap, 0),
                    cell_text(&snap, 1),
                    cell_text(&snap, 2),
                    cell_text(&snap, 3),
                    cell_text(&snap, 4),
                    cell_text(&snap, 5),
                    cell_text(&snap, 6),
                    cell_text(&snap, 7),
                ];
                cells[3] = self.status_with_pending(&snap);
                (snap, cells)
            })
            .collect();
        // Clear selection when the row is hidden by filters.
        if let Some(sel) = self.selected_key.clone() {
            if !rows_view.iter().any(|(s, _)| s.registry_key == sel) {
                self.selected_key = None;
            }
        }
        let selected_snapshot = self.selected_snapshot().cloned();
        let headers = share_headers();

        // --- 4. Details panel (bottom, above status bar, right of sidebar) ---
        let mut detail_tab = self.detail_tab;
        egui::Panel::bottom("ts_details")
            .resizable(false)
            .show_separator_line(false)
            // The drag grip lives in its own band between the table and this
            // panel (user request 29.12.2026), so no top outer margin here;
            // height is driven by that grip, persisted in split_sizes. The
            // panel frame is TRANSPARENT (the body is one `pane_fill`
            // backing now); the chips sit directly on it and the content in
            // the shared `tab_pane` card (our common tab style).
            .exact_size(self.details_h)
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::TRANSPARENT)
                    .inner_margin(egui::Margin::ZERO)
                    // 8 px gap to the backing's right edge (user request
                    // 30.12.2026: «внутренний таб прилеплен к правому краю,
                    // без зазора» — the details row + card step away from
                    // the right edge, symmetric to the sidebar gap on the
                    // left).
                    .outer_margin(egui::Margin {
                        right: 8,
                        ..Default::default()
                    })
                    .stroke(egui::Stroke::NONE),
            )
            .show(ui, |ui| {
                let specs: Vec<widgets::TabSpec> = vec![
                    widgets::TabSpec::new(i18n::tr("General")).icon(VectorIcon::TabGeneral),
                    widgets::TabSpec::new(i18n::tr("Trackers")).icon(VectorIcon::TabTrackers),
                    widgets::TabSpec::new(i18n::tr("Peers")).icon(VectorIcon::TabPeers),
                    widgets::TabSpec::new(i18n::tr("Web seeds")).icon(VectorIcon::TabWebseeds),
                    widgets::TabSpec::new(i18n::tr("Files")).icon(VectorIcon::TabFiles),
                ];
                // 8 px gap above the row (user request 30.12.2026: «сделать
                // отступ от верхнего границ таба, чтобы они не прилипали к
                // верхнему блоку»).
                ui.add_space(8.0);
                // Chips: the app-wide standard tab style (user request
                // 30.12.2026: «просто повтори табы которые используются в
                // других местах!» + «не все табы должны иметь одинаковый
                // цвет, только выделенная»): plain `tab_bar` — the selected
                // chip gets the pane tone + accent underline + strong text,
                // the inactive chips the standard grey. The chips and the
                // content below both sit directly on the one `pane_fill`
                // backing — no lighter card edge anywhere («убрать светлую
                // кромку карточки»).
                // Legacy chip row (user request 31.12.2026: the Torrents details tabs
                // keep the pre-strip look, no full-width band).
                let bar = widgets::tab_bar_legacy(ui, "ts_detail_tabs", &specs, detail_tab);
                if let Some(i) = bar.clicked {
                    detail_tab = i;
                }
                // Content card: the STANDARD tab pane card (the card itself
                // was «нормальная», user request 30.12.2026) — but drawn so
                // the content fills the card EDGE-TO-EDGE: no bare tone
                // bands at the card top (under the chip row) or bottom
                // (above the status), so the card edges no longer read as
                // light strips on the backing («кромки сверху/снизу»). The
                // chip-row overflow is covered by the card fill; the
                // scrollbar is `VisibleWhenNeeded` (hidden while the data
                // fits, visible for scrolling when it does not).
                // The card starts exactly at the chip row's bottom edge
                // (`bar.bottom`), NOT at the post-row cursor — the row's
                // trailing spacing would otherwise leave a bare band under
                // the chips (the card fill covers it). The geometry helper is
                // shared with the Torrents page body and `widgets::tab_pane`.
                let frame_rect = widgets::tab_pane_backing_rect(ui, &bar);
                // Square top-left corner under the tab chips; the other
                // three corners stay rounded.
                ui.painter().rect_filled(
                    frame_rect,
                    widgets::tab_pane_square_top_radius(),
                    bar.pane_fill,
                );
                let _ = ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(frame_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("ts_details_tab_scroll")
                            .auto_shrink([false, false])
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                            )
                            .show(ui, |ui| {
                                // 8 px padding inside the card body so the
                                // data doesn't stick to the card edges (user
                                // request 30.12.2026: «в самом теле таба
                                // сделай отступ чтобы не прилипали данные к
                                // краям»).
                                egui::Frame::new().inner_margin(egui::Margin::same(8)).show(
                                    ui,
                                    |ui| match &selected_snapshot {
                                        Some(snap) => render_detail_body(ui, detail_tab, snap),
                                        None => {
                                            ui.add_space(12.0);
                                            ui.label(
                                                egui::RichText::new(i18n::tr(
                                                    "No torrent selected",
                                                ))
                                                .weak(),
                                            );
                                        }
                                    },
                                );
                            });
                    },
                );
            });
        self.detail_tab = detail_tab;

        // --- 4b. Grip band: the drag handle lives BETWEEN the table and the
        // info section (user request 29.12.2026: «хендл должен между секциями,
        // а не на секции»); hovering shows the resize-arrow cursor.
        egui::Panel::bottom("ts_grip")
            .exact_size(GRIP_BAND_H)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::TRANSPARENT)
                    .inner_margin(egui::Margin::ZERO)
                    .stroke(egui::Stroke::NONE),
            )
            .show(ui, |ui| {
                let (rect, resp) = ui.allocate_at_least(
                    egui::vec2(ui.available_width(), GRIP_BAND_H),
                    egui::Sense::click_and_drag(),
                );
                let pill = Rect::from_center_size(rect.center(), egui::vec2(40.0, 6.0));
                let hot = resp.hovered() || resp.dragged();
                paint_details_grip(ui, pill, hot);
                if hot {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
                }
                if resp.dragged() {
                    let dy = ui.input(|i| i.pointer.delta().y);
                    self.details_h =
                        (self.details_h - dy).clamp(DETAILS_MIN_H + 8.0, DETAILS_MAX_H);
                }
                if resp.drag_stopped() {
                    self.persist_details_h();
                }
            });

        // --- 5. Central transfer table ---------------------------------------
        let mut selected_click: Option<usize> = None;
        let mut row_ui_action: Option<UiAction> = None;
        let mut menu_rect = self.ctx_menu_rect;
        let align_right = [false, true, true, false, true, true, true, true];

        // Separate rounded card for the table (user request 29.12.2026:
        // regions must read as distinct cards): pane-fill background with a
        // small inner margin so rows/selection never bleed past the corners.
        egui::CentralPanel::default()
            .frame(widgets::card_frame(
                ui,
                egui::Margin::same(6),
                egui::Margin::ZERO,
            ))
            .show(ui, |ui| {
                if !self.polled {
                    // Synchronous placeholder until the first runtime snapshot
                    // arrives (user report 29.12.2026: toolbar renders first,
                    // content fills later).
                    ui.label(egui::RichText::new(i18n::tr("Loading data…")).weak());
                    ui.add_space(4.0);
                }
                let panel_w = ui.available_width().max(320.0);
                // Global table zoom (Ctrl+wheel, 26.12.2026): stored column
                // widths are base-scale and rendered scaled by the zoom
                // (proportional table scaling — user: «масштабирование очень
                // резкое»); the trailing column absorbs the remaining viewport
                // width in SCREEN space.
                let zoom = widgets::table_zoom();
                // Size the trailing column to the ACTUAL central viewport (after
                // the sidebar took its width); measuring from the root UI made the
                // table wider than the panel and clipped the last columns.
                let (widths, needs_h_scroll) =
                    share_table_widths(&self.col_w_override, panel_w, zoom);
                let total_w: f32 = widths.iter().sum::<f32>().max(panel_w);
                let border = widgets::border_color(ui);
                let stroke = egui::Stroke::new(1.0, border);
                let head_h = HEAD_H * zoom;
                let row_h = ROW_H * zoom;
                widgets::wheel_zoom(ui, ui.available_rect_before_wrap());
                // Natural widths for double-click autosize (header + widest
                // cell), converted back to base scale (fonts are zoom-scaled).
                let natural: [f32; 8] = {
                    let mut nat = [0.0f32; 8];
                    for col in 0..8 {
                        let header = format!("{} ▲", headers[col]);
                        let mut max_w = measure_text_width(ui, &header);
                        for (_, cells) in &rows_view {
                            max_w = max_w.max(measure_text_width(ui, &cells[col]));
                        }
                        nat[col] = ((max_w + 16.0).clamp(60.0, 800.0)) / zoom.max(f32::EPSILON);
                    }
                    nat
                };

                egui::ScrollArea::horizontal()
                    .id_salt("ts_hscroll")
                    .auto_shrink([false, false])
                    // An exactly fitting table has nothing to scroll horizontally;
                    // never let rounding reserve/paint its bar in that case.
                    .scroll_bar_visibility(if needs_h_scroll {
                        egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded
                    } else {
                        egui::scroll_area::ScrollBarVisibility::AlwaysHidden
                    })
                    .show(ui, |ui| {
                        ui.set_min_width(if needs_h_scroll { total_w } else { panel_w });
                        // Stationary header band.
                        let head_pos = ui.cursor().min;
                        let head_rect = ui
                            .allocate_rect(
                                Rect::from_min_size(head_pos, egui::vec2(total_w, head_h)),
                                egui::Sense::hover(),
                            )
                            .rect;
                        let hp = ui.painter();
                        // Photo-style table header (27.12.2026): bandless,
                        // uppercase weak captions + a hairline underneath.
                        hp.hline(head_rect.x_range(), head_rect.bottom() - 0.5, stroke);
                        let hfont = widgets::scale_font(&egui::TextStyle::Body.resolve(ui.style()));
                        let hcolor = ui.visuals().weak_text_color();
                        let mut hx = head_rect.left();
                        for col in 0..8 {
                            let w = widths[col];
                            let cell_rect = Rect::from_min_size(
                                egui::pos2(hx, head_rect.top()),
                                egui::vec2(w, head_h),
                            );
                            let sort_rect = Rect::from_min_max(
                                egui::pos2(cell_rect.left() + 4.0, cell_rect.top()),
                                egui::pos2(cell_rect.right() - 4.0, cell_rect.bottom()),
                            );
                            let resp = ui.interact(
                                sort_rect,
                                egui::Id::unique(("ts_hdr_sort", col)),
                                egui::Sense::click(),
                            );
                            if resp.clicked() {
                                if self.sort_col == Some(col) {
                                    self.sort_desc = !self.sort_desc;
                                } else {
                                    self.sort_col = Some(col);
                                    self.sort_desc = false;
                                }
                                self.selected_key = None;
                            }
                            if resp.hovered() {
                                hp.rect_filled(sort_rect, 0, widgets::header_fill(ui));
                            }
                            let sep = Rect::from_center_size(
                                egui::pos2(cell_rect.right(), cell_rect.center().y),
                                egui::vec2(7.0, head_h),
                            );
                            let sresp = ui.interact(
                                sep,
                                egui::Id::unique(("ts_sep", col)),
                                egui::Sense::click_and_drag(),
                            );
                            if sresp.double_clicked() {
                                self.col_w_override[col] = Some(natural[col]);
                                persist_share_widths(&self.col_w_override);
                            } else if sresp.dragged() {
                                if let Some(p) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                                    let left = head_rect.left() + widths[..col].iter().sum::<f32>();
                                    let new_w = (p.x - left).clamp(60.0, 800.0);
                                    // Stored overrides are base-scale so the zoom
                                    // keeps scaling them proportionally.
                                    self.col_w_override[col] = Some(new_w / zoom.max(f32::EPSILON));
                                    persist_share_widths(&self.col_w_override);
                                }
                            }
                            if sresp.hovered() || sresp.dragged() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                                hp.vline(
                                    cell_rect.right(),
                                    head_rect.y_range().shrink(3.0),
                                    egui::Stroke::new(2.0, ui.visuals().weak_text_color()),
                                );
                            }
                            let arrow = if self.sort_col == Some(col) {
                                if self.sort_desc { " ▼" } else { " ▲" }
                            } else {
                                ""
                            };
                            let label = format!("{}{arrow}", headers[col].to_uppercase());
                            let galley = ui
                                .ctx()
                                .fonts_mut(|f| f.layout_no_wrap(label, hfont.clone(), hcolor));
                            let pos = if align_right[col] {
                                egui::pos2(
                                    hx + w - 8.0 - galley.size().x,
                                    head_rect.center().y - galley.size().y * 0.5,
                                )
                            } else {
                                egui::pos2(hx + 8.0, head_rect.center().y - galley.size().y * 0.5)
                            };
                            hp.galley(pos, galley, hcolor);
                            hx += w;
                        }

                        // Scrollable body under the stationary header (same
                        // horizontal scroll lane as the header).
                        let body_h = ui.available_height().max(60.0);
                        egui::ScrollArea::vertical()
                            .id_salt("ts_vscroll")
                            .auto_shrink([false, false])
                            .max_height(body_h)
                            .show(ui, |ui| {
                                ui.set_min_width(total_w);
                                let body_font =
                                    widgets::scale_font(&egui::TextStyle::Body.resolve(ui.style()));
                                // Keyboard navigation (user request
                                // 02.01.2027: arrows page the selection, the
                                // area scrolls to follow; Tab stays focus
                                // navigation — «таб всегда было переключение
                                // по полям»). Rows are contiguous, so the
                                // target rect is computed from the row pitch.
                                let body_top = ui.cursor().min.y;
                                let body_x = ui.cursor().min.x;
                                let (up, down) = ui.input(|i| {
                                    (
                                        i.key_pressed(egui::Key::ArrowUp),
                                        i.key_pressed(egui::Key::ArrowDown),
                                    )
                                });
                                if (up || down) && !rows_view.is_empty() {
                                    let cur = self.selected_key.as_deref().and_then(|k| {
                                        rows_view
                                            .iter()
                                            .position(|(snap, _)| snap.registry_key == k)
                                    });
                                    let next = if down {
                                        match cur {
                                            None => 0,
                                            Some(i) => (i + 1).min(rows_view.len() - 1),
                                        }
                                    } else {
                                        match cur {
                                            None => rows_view.len() - 1,
                                            Some(i) => i.saturating_sub(1),
                                        }
                                    };
                                    if let Some((snap, _)) = rows_view.get(next) {
                                        self.selected_key = Some(snap.registry_key.clone());
                                    }
                                    let rect = Rect::from_min_size(
                                        egui::pos2(body_x, body_top + next as f32 * row_h),
                                        egui::vec2(total_w, row_h),
                                    );
                                    ui.scroll_to_rect(rect, Some(egui::Align::Center));
                                }
                                for (ri, (snap, cells)) in rows_view.iter().enumerate() {
                                    let row_pos = ui.cursor().min;
                                    let resp = ui.allocate_rect(
                                        Rect::from_min_size(row_pos, egui::vec2(total_w, row_h)),
                                        egui::Sense::click(),
                                    );
                                    let row_rect = resp.rect;
                                    let selected = self
                                        .selected_key
                                        .as_deref()
                                        .map(|k| k == snap.registry_key)
                                        .unwrap_or(false);
                                    let painter = ui.painter().with_clip_rect(row_rect);
                                    if selected {
                                        painter.rect_filled(
                                            row_rect,
                                            0.0,
                                            ui.visuals().selection.bg_fill,
                                        );
                                    }
                                    let base_color = if selected {
                                        text_on_selection(ui)
                                    } else {
                                        ui.visuals().text_color()
                                    };
                                    let name_color = if matches!(
                                        snap.phase,
                                        TorrentPhase::Seeding | TorrentPhase::Completed
                                    ) && !selected
                                    {
                                        phase_color(ui, snap.phase)
                                    } else {
                                        base_color
                                    };
                                    let mut cx = row_rect.left();
                                    for col in 0..8 {
                                        let w = widths[col];
                                        let cell_rect = Rect::from_min_size(
                                            egui::pos2(cx, row_rect.top()),
                                            egui::vec2(w, row_h),
                                        );
                                        let ccolor = if selected {
                                            // Qt HighlightedText paints every cell
                                            // of the selected row in one colour.
                                            base_color
                                        } else if col == 0 {
                                            name_color
                                        } else if col == 3 && snap.phase == TorrentPhase::Error {
                                            ui.visuals().error_fg_color
                                        } else {
                                            base_color
                                        };
                                        if col == 2 {
                                            // Bar text sits on the theme track, not
                                            // the selection highlight.
                                            paint_progress_cell(
                                                ui,
                                                cell_rect,
                                                snap.progress,
                                                snap.phase,
                                                &cells[2],
                                                ui.visuals().text_color(),
                                            );
                                        } else {
                                            let g = widgets::elide_galley(
                                                ui,
                                                &cells[col],
                                                &body_font,
                                                ccolor,
                                                w - 14.0,
                                            );
                                            let pos_x = if align_right[col] {
                                                cx + w - 8.0 - g.size().x
                                            } else {
                                                cx + 8.0
                                            };
                                            painter.galley(
                                                egui::pos2(
                                                    pos_x,
                                                    row_rect.center().y - g.size().y * 0.5,
                                                ),
                                                g,
                                                ccolor,
                                            );
                                        }
                                        cx += w;
                                    }
                                    painter.hline(
                                        row_rect.x_range(),
                                        row_rect.bottom() - 0.5,
                                        stroke,
                                    );

                                    // Context menu (flat native rows, closes on
                                    // click away / focus loss via shared helper).
                                    let mut ctx_kind: Option<RowActionKind> = None;
                                    widgets::context_menu_close_away(&resp, &mut menu_rect, |ui| {
                                        let active = matches!(
                                            snap.phase,
                                            TorrentPhase::Seeding
                                                | TorrentPhase::Downloading
                                                | TorrentPhase::Metadata
                                                | TorrentPhase::Checking
                                                | TorrentPhase::Completed
                                        );
                                        // Flat menu rows with leading glyphs (user
                                        // request 29.12.2026: no separator strips,
                                        // icons in every context menu).
                                        if active {
                                            if widgets::menu_item_icon(
                                                ui,
                                                &i18n::tr("Stop"),
                                                true,
                                                Some(VectorIcon::Stop),
                                            ) {
                                                ctx_kind = Some(RowActionKind::Stop);
                                                ui.close();
                                            }
                                        } else if widgets::menu_item_icon(
                                            ui,
                                            &i18n::tr("Start"),
                                            true,
                                            Some(VectorIcon::Play),
                                        ) {
                                            ctx_kind = Some(RowActionKind::Start);
                                            ui.close();
                                        }
                                        if widgets::menu_item_icon(
                                            ui,
                                            &i18n::tr("Open folder"),
                                            true,
                                            Some(VectorIcon::Folder),
                                        ) {
                                            ctx_kind = Some(RowActionKind::OpenFolder);
                                            ui.close();
                                        }
                                        let can_mag = !snap.magnet.is_empty();
                                        if widgets::menu_item_icon(
                                            ui,
                                            &i18n::tr("Copy magnet link"),
                                            can_mag,
                                            Some(VectorIcon::Link),
                                        ) {
                                            ctx_kind = Some(RowActionKind::CopyMagnet);
                                            ui.close();
                                        }
                                        let can_hash = !snap.info_hash.is_empty();
                                        if widgets::menu_item_icon(
                                            ui,
                                            &i18n::tr("Copy info hash"),
                                            can_hash,
                                            Some(VectorIcon::Info),
                                        ) {
                                            ctx_kind = Some(RowActionKind::CopyHash);
                                            ui.close();
                                        }
                                        let can_save = !snap.torrent_path.is_empty()
                                            && PathBuf::from(&snap.torrent_path).is_file();
                                        if widgets::menu_item_icon(
                                            ui,
                                            &i18n::tr("Save .torrent with web seed"),
                                            can_save,
                                            Some(VectorIcon::Save),
                                        ) {
                                            ctx_kind = Some(RowActionKind::SaveWebseed);
                                            ui.close();
                                        }
                                        if widgets::menu_item_icon(
                                            ui,
                                            &i18n::tr("Remove torrent"),
                                            true,
                                            Some(VectorIcon::Trash),
                                        ) {
                                            ctx_kind = Some(RowActionKind::Remove);
                                            ui.close();
                                        }
                                    });

                                    if resp.clicked() || resp.secondary_clicked() {
                                        selected_click = Some(ri);
                                    }
                                    if let Some(kind) = ctx_kind {
                                        selected_click = Some(ri);
                                        row_ui_action = Some(match kind {
                                            RowActionKind::Start => UiAction::Start(snap.clone()),
                                            RowActionKind::Stop => UiAction::Stop(snap.clone()),
                                            RowActionKind::OpenFolder => {
                                                UiAction::OpenFolder(snap.clone())
                                            }
                                            RowActionKind::CopyMagnet => {
                                                UiAction::CopyMagnet(snap.clone())
                                            }
                                            RowActionKind::CopyHash => {
                                                UiAction::CopyHash(snap.clone())
                                            }
                                            RowActionKind::SaveWebseed => {
                                                UiAction::SaveWebseed(snap.clone())
                                            }
                                            RowActionKind::Remove => UiAction::Remove(snap.clone()),
                                        });
                                    }
                                }
                            });
                    });
                // Keep the scroll area/buffer result ignored; selection is applied below.
            });

        if let Some(ri) = selected_click {
            if let Some((snap, _)) = rows_view.get(ri) {
                self.selected_key = Some(snap.registry_key.clone());
            }
        }
        if let Some(act) = row_ui_action {
            self.apply_action(act);
        }
        self.ctx_menu_rect = menu_rect.filter(|r| r.is_finite() && *r != Rect::NOTHING);
    }
}

#[derive(Clone, Copy)]
enum RowActionKind {
    Start,
    Stop,
    OpenFolder,
    CopyMagnet,
    CopyHash,
    SaveWebseed,
    Remove,
}

enum UiAction {
    OpenTorrent,
    OpenAddress,
    CreateTorrent,
    Start(TorrentSnapshot),
    Stop(TorrentSnapshot),
    OpenFolder(TorrentSnapshot),
    CopyMagnet(TorrentSnapshot),
    CopyHash(TorrentSnapshot),
    SaveWebseed(TorrentSnapshot),
    Remove(TorrentSnapshot),
}

fn measure_text_width(ui: &Ui, text: &str) -> f32 {
    let font = widgets::scale_font(&egui::TextStyle::Body.resolve(ui.style()));
    ui.ctx().fonts_mut(|f| {
        f.layout_no_wrap(text.to_string(), font, egui::Color32::WHITE)
            .size()
            .x
    })
}

/// Foreground colour on a highlighted (selected) row/tab: pick white on dark
/// highlight fills and the normal text colour on light ones, like Qt's
/// HighlightedText role. Derived from the live selection colour, never a
/// hardcoded palette value.
fn text_on_selection(ui: &Ui) -> egui::Color32 {
    let bg = ui.visuals().selection.bg_fill;
    let lum = (0.299 * bg.r() as f32 + 0.587 * bg.g() as f32 + 0.114 * bg.b() as f32) / 255.0;
    let t = &crate::ui::theme::current(ui).tokens;
    if lum < 0.62 {
        t.on_accent.into()
    } else {
        t.text.into()
    }
}

/// Collapsible sidebar group header: chevron + label + the total count on
/// the right; clicking folds the group down to «header + total» (user
/// request 29.12.2026: «сворачиваемым до заголовка и общей цифры»). Returns
/// true when the header was clicked (the caller flips the persisted state).
fn sidebar_group_header(ui: &mut Ui, label: &str, collapsed: bool, total: usize) -> bool {
    ui.add_space(6.0);
    let w = ui.available_width().max(80.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 24.0), egui::Sense::click());
    let painter = ui.painter();
    if resp.hovered() {
        painter.rect_filled(rect, 3.0, widgets::header_fill(ui));
    }
    let weak = ui.visuals().weak_text_color();
    let irect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + 4.0, rect.center().y - 6.0),
        egui::vec2(12.0, 12.0),
    );
    // One caret geometry for both directions (user request 29.12.2026:
    // «треугольники выглядят неидентично! сделай одинаковыми»): the svg
    // `TriangleRight` glyph and the hand-drawn down triangle differed in
    // proportions, so both directions are now painted from the same pure
    // caret polygon (no download-family bar involved).
    let pts = if collapsed {
        vec![
            egui::pos2(irect.left() + 3.0, irect.top() + 1.0),
            egui::pos2(irect.left() + 3.0, irect.bottom() - 1.0),
            egui::pos2(irect.right() - 1.0, irect.center().y),
        ]
    } else {
        vec![
            egui::pos2(irect.left() + 1.0, irect.top() + 3.0),
            egui::pos2(irect.right() - 1.0, irect.top() + 3.0),
            egui::pos2(irect.center().x, irect.bottom() - 1.0),
        ]
    };
    painter.add(egui::epaint::Shape::convex_polygon(
        pts,
        egui::Color32::TRANSPARENT,
        egui::Stroke::new(1.8, weak),
    ));
    let font = egui::FontId::proportional(11.0);
    painter.text(
        egui::pos2(rect.left() + 22.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        font.clone(),
        ui.visuals().text_color(),
    );
    painter.text(
        egui::pos2(rect.right() - 6.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        &total.to_string(),
        font,
        weak,
    );
    ui.add_space(2.0);
    resp.clicked()
}

fn sidebar_row(ui: &mut Ui, label: &str, count: usize, selected: bool) -> egui::Response {
    let w = ui.available_width().max(80.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 24.0), egui::Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 3.0, ui.visuals().selection.bg_fill);
    } else if resp.hovered() {
        painter.rect_filled(
            rect,
            3.0,
            if ui.visuals().dark_mode {
                egui::Color32::from_white_alpha(10)
            } else {
                egui::Color32::from_white_alpha(6)
            },
        );
    }
    let color = if selected {
        text_on_selection(ui)
    } else {
        ui.visuals().text_color()
    };
    let font = egui::TextStyle::Body.resolve(ui.style());
    let g_label = widgets::elide_galley(ui, label, &font, color, w - 52.0);
    painter.galley(
        egui::pos2(rect.left() + 10.0, rect.center().y - g_label.size().y * 0.5),
        g_label,
        color,
    );
    if count > 0 {
        let count_text = count.to_string();
        let g_count = ui.ctx().fonts_mut(|f| {
            f.layout_no_wrap(
                count_text.clone(),
                font.clone(),
                ui.visuals().weak_text_color(),
            )
        });
        let ccolor = if selected {
            text_on_selection(ui)
        } else {
            ui.visuals().weak_text_color()
        };
        painter.galley(
            egui::pos2(
                rect.right() - 10.0 - g_count.size().x,
                rect.center().y - g_count.size().y * 0.5,
            ),
            g_count,
            ccolor,
        );
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// `H:MM:SS` duration (language-neutral) for the qBittorrent-style General tab.
fn fmt_hms(secs: u64) -> String {
    format!("{}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
}

/// qBittorrent-style progress row: «Прогресс: [full-width bar] NN,N%», painted
/// manually so the bar spans the whole width (user request 29.12.2026).
fn progress_row(ui: &mut Ui, snap: &TorrentSnapshot) {
    let row_h = 16.0;
    let (row_rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h),
        egui::Sense::hover(),
    );
    let font = egui::TextStyle::Body.resolve(ui.style());
    let label_g = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(i18n::tr("Progress"), font.clone(), egui::Color32::WHITE));
    let pct = format_progress(snap.progress);
    let pct_g = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(pct, font.clone(), egui::Color32::WHITE));
    let cy = row_rect.center().y;
    let label_w = label_g.size().x;
    let label_h = label_g.size().y;
    ui.painter().galley(
        pos2(row_rect.left(), cy - label_h * 0.5),
        label_g,
        ui.visuals().weak_text_color(),
    );
    let pct_w = pct_g.size().x;
    let pct_h = pct_g.size().y;
    let bar_left = row_rect.left() + label_w + 8.0;
    let bar_right = row_rect.right() - pct_w - 8.0;
    if bar_right > bar_left {
        let bar = Rect::from_min_max(pos2(bar_left, cy - 5.0), pos2(bar_right, cy + 5.0));
        ui.painter().rect(
            bar,
            egui::CornerRadius::same(3),
            ui.visuals().widgets.noninteractive.bg_fill,
            egui::Stroke::NONE,
            egui::StrokeKind::Inside,
        );
        // qBittorrent-style piece map: one segment per piece, downloaded
        // pieces painted (user request 29.12.2026: «показываться какие части
        // скачались»). Fall back to a smooth fill when pieces are unknown.
        let n = snap.pieces_total as usize;
        if n > 0 && !snap.pieces_have.is_empty() {
            let seg_w = bar.width() / n as f32;
            let accent: egui::Color32 = crate::ui::theme::current(ui).tokens.accent.into();
            for (i, &have) in snap.pieces_have.iter().enumerate() {
                if have == 0 {
                    continue;
                }
                let x0 = bar.min.x + i as f32 * seg_w;
                let w = if seg_w >= 1.0 { seg_w } else { 1.5 };
                let x1 = (x0 + w).min(bar.max.x);
                if x1 > x0 {
                    ui.painter().rect(
                        Rect::from_min_max(pos2(x0, bar.min.y), pos2(x1, bar.max.y)),
                        egui::CornerRadius::same(1),
                        accent,
                        egui::Stroke::NONE,
                        egui::StrokeKind::Inside,
                    );
                }
            }
        } else {
            let fill_w = bar.width() * (snap.progress.clamp(0.0, 1.0) as f32);
            ui.painter().rect(
                Rect::from_min_size(bar.min, egui::vec2(fill_w, bar.height())),
                egui::CornerRadius::same(3),
                crate::ui::theme::current(ui).tokens.accent,
                egui::Stroke::NONE,
                egui::StrokeKind::Inside,
            );
        }
    }
    ui.painter().galley(
        pos2(row_rect.right() - pct_w, cy - pct_h * 0.5),
        pct_g,
        ui.visuals().text_color(),
    );
}

/// Centred group title (our borderless style, no qBittorrent box).
fn group_title(ui: &mut Ui, title: &str) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 18.0), egui::Sense::hover());
    let font = egui::TextStyle::Body.resolve(ui.style());
    let g = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(i18n::tr(title), font, egui::Color32::WHITE));
    ui.painter().galley(
        pos2(
            rect.center().x - g.size().x * 0.5,
            rect.center().y - g.size().y * 0.5,
        ),
        g,
        ui.visuals().strong_text_color(),
    );
}

/// Row-major label:value grid, 3 pairs per row, each pair in a fixed-width
/// slot with a fixed-width label so values align across rows (qBittorrent
/// alignment, user request 29.12.2026: «вся информация скомкана»). Painted
/// manually — egui Grid sizes columns to content and misaligns them.
fn pair_grid(ui: &mut Ui, _salt: &'static str, pairs: &[(&str, String)]) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let label_w = ui.ctx().fonts_mut(|f| {
        pairs
            .iter()
            .map(|(k, _)| {
                f.layout_no_wrap(
                    format!("{}:", i18n::tr(k)),
                    font.clone(),
                    egui::Color32::WHITE,
                )
                .size()
                .x
            })
            .fold(0.0, f32::max)
            + 4.0
    });
    let row_h = ui.ctx().fonts_mut(|f| f.row_height(&font));
    let slot_w = (ui.available_width() / 3.0).max(label_w + 80.0);
    let weak = ui.visuals().weak_text_color();
    let text = ui.visuals().text_color();
    for chunk in pairs.chunks(3) {
        ui.horizontal(|ui| {
            for (k, v) in chunk {
                let (slot, _) =
                    ui.allocate_at_least(egui::vec2(slot_w, row_h), egui::Sense::hover());
                let cy = slot.center().y;
                let lg = ui.ctx().fonts_mut(|f| {
                    f.layout_no_wrap(
                        format!("{}:", i18n::tr(k)),
                        font.clone(),
                        egui::Color32::WHITE,
                    )
                });
                ui.painter()
                    .galley(pos2(slot.left(), cy - lg.size().y * 0.5), lg, weak);
                let vg = ui
                    .ctx()
                    .fonts_mut(|f| f.layout_no_wrap(v.clone(), font.clone(), egui::Color32::WHITE));
                ui.painter().galley(
                    pos2(slot.left() + label_w, cy - vg.size().y * 0.5),
                    vg,
                    text,
                );
            }
        });
    }
}

/// One full-width «label: value» row (hashes / paths / comment), value on the
/// same line — never a vertical column (user request 29.12.2026).
fn single_row(ui: &mut Ui, key: &str, value: &str, mono: bool) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(format!("{}:", i18n::tr(key))).weak());
        if mono {
            ui.add(egui::Label::new(
                egui::RichText::new(value.to_string())
                    .monospace()
                    .size(11.0),
            ));
        } else {
            ui.label(value.to_string());
        }
    });
}

/// Horizontal drag grip pill for the resizable info section (user request
/// 29.12.2026): a rounded pill with three dots, accent when hovered/dragged.
fn paint_details_grip(ui: &egui::Ui, rect: Rect, active: bool) {
    let color = if active {
        crate::ui::theme::current(ui).tokens.accent.into()
    } else {
        widgets::pane_border_color(ui)
    };
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(3),
        color,
        egui::Stroke::NONE,
        egui::StrokeKind::Inside,
    );
    let dot = 1.5;
    for dx in [-8.0, 0.0, 8.0] {
        let c = rect.center() + egui::vec2(dx, 0.0);
        ui.painter()
            .circle(c, dot, ui.visuals().window_fill(), egui::Stroke::NONE);
    }
}

/// Draw the progress track + filled bar in the «Progress» column and center
/// the percentage text above it (qBittorrent progress-bar delegate look).
fn paint_progress_cell(
    ui: &Ui,
    cell_rect: Rect,
    progress: f64,
    phase: TorrentPhase,
    text: &str,
    text_color: egui::Color32,
) {
    let p = progress.clamp(0.0, 1.0);
    let bar = Rect::from_min_size(
        egui::pos2(cell_rect.left() + 8.0, cell_rect.center().y - 7.0),
        egui::vec2((cell_rect.width() - 16.0).max(4.0), 14.0),
    );
    let painter = ui.painter().with_clip_rect(cell_rect);
    // Theme-adaptive track (no hardcoded palette): same band as table headers.
    let track = widgets::header_fill(ui);
    painter.rect_filled(bar, 2.0, track);
    if p > 0.0 {
        let c = phase_color(ui, phase);
        let alpha = if ui.visuals().dark_mode { 170 } else { 95 };
        let fill = egui::Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha);
        let mut filled = bar;
        filled.max.x = bar.left() + (bar.width() * p as f32).max(2.0);
        painter.rect_filled(filled, 2.0, fill);
    }
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(text.to_string(), font, text_color));
    painter.galley(cell_rect.center() - galley.size() * 0.5, galley, text_color);
}

fn draw_table_grid(ui: &mut Ui, id: &str, headers: &[&str], rows: &[Vec<String>]) {
    // Global table zoom scales the grid text too (26.12.2026).
    let fs = widgets::table_font_scale();
    let body_size = egui::TextStyle::Body.resolve(ui.style()).size * fs;
    widgets::wheel_zoom(ui, ui.available_rect_before_wrap());
    egui::ScrollArea::horizontal()
        .id_salt(format!("{id}_hscroll"))
        // Horizontal scrolling is the enabled axis; height must follow the
        // grid, not the whole details pane. Filling the pane here made the
        // outer vertical ScrollArea think a short table overflowed by the
        // wrapper's margins and painted an unnecessary scrollbar.
        .auto_shrink([false, true])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            egui::Grid::new(id)
                .num_columns(headers.len())
                .striped(true)
                .spacing([18.0, 4.0])
                .show(ui, |ui| {
                    for h in headers {
                        ui.label(egui::RichText::new(*h).strong().size(body_size));
                    }
                    ui.end_row();
                    for row in rows {
                        for c in row {
                            ui.label(egui::RichText::new(c.clone()).size(body_size));
                        }
                        ui.end_row();
                    }
                });
        });
}

fn fact_value_or_dash(v: &str) -> String {
    if v.is_empty() {
        "—".to_string()
    } else {
        v.to_string()
    }
}

fn render_detail_body(ui: &mut Ui, tab: usize, snap: &TorrentSnapshot) {
    match tab {
        0 => {
            // qBittorrent-style «General» tab (user request 29.12.2026:
            // «вкладку главное оформи как в qbittorrent, только стиль
            // применяй наш»): a progress bar on top, then the «Torrent»
            // (transfer) and «Information» groups as row-major label:value
            // grids; fields we don't track show «—».
            let dash = "—".to_string();
            let ratio = if snap.downloaded > 0 {
                snap.uploaded as f64 / snap.downloaded as f64
            } else {
                0.0
            };
            let eta = if snap.progress < 1.0 && snap.dl_bps > 0 {
                fmt_hms((snap.size.saturating_sub(snap.downloaded)) / snap.dl_bps.max(1) as u64)
            } else {
                "∞".to_string()
            };
            let torrent_rows: Vec<(&str, String)> = vec![
                ("Uptime", dash.clone()),
                ("Remaining time", eta),
                ("Connections", snap.peers_connected.to_string()),
                (
                    "Downloaded",
                    i18n::format_bytes(Some(snap.downloaded as i64)),
                ),
                ("Uploaded", i18n::format_bytes(Some(snap.uploaded as i64))),
                ("Seeds", snap.seeds_connected.to_string()),
                (
                    "Download speed",
                    fact_value_or_dash(&format_speed(snap.dl_bps)),
                ),
                (
                    "Upload speed",
                    fact_value_or_dash(&format_speed(snap.up_bps)),
                ),
                (
                    "Peers",
                    format!("{} ({})", snap.peers_connected, snap.peers_known),
                ),
                ("Download threshold", dash.clone()),
                ("Upload threshold", dash.clone()),
                ("Lost", dash.clone()),
                ("Rating", format!("{:.2}", ratio)),
                ("Next announce", dash.clone()),
                ("Seen completely", dash.clone()),
                ("Demand", dash.clone()),
            ];
            let info_rows: Vec<(&str, String)> = vec![
                ("Total size", i18n::format_bytes(Some(snap.size as i64))),
                (
                    "Parts",
                    format!(
                        "{} × {}",
                        snap.pieces_total,
                        i18n::format_bytes(Some(snap.piece_length as i64))
                    ),
                ),
                ("Created by", fact_value_or_dash(&snap.source)),
                ("Added on", dash.clone()),
                ("Completion date", dash.clone()),
                ("Created on", dash.clone()),
                ("Private", dash.clone()),
                ("Info hash v1", snap.info_hash.clone()),
                ("Info hash v2", dash.clone()),
                ("Save path", fact_value_or_dash(&snap.save_path)),
                ("Comment", dash.clone()),
            ];
            // No nested vertical scroll here: the outer details tab scroll
            // owns vertical overflow and shows its bar only when needed.
            progress_row(ui, snap);
            ui.add_space(6.0);
            group_title(ui, "Torrent");
            ui.add_space(2.0);
            pair_grid(ui, "ts_gen_torrent_grid", &torrent_rows);
            ui.add_space(6.0);
            group_title(ui, "Information");
            ui.add_space(2.0);
            pair_grid(ui, "ts_gen_info_grid", &info_rows[..6]);
            for (k, v, mono) in [
                ("Private", info_rows[6].1.clone(), false),
                ("Info hash v1", info_rows[7].1.clone(), true),
                ("Info hash v2", info_rows[8].1.clone(), true),
                ("Save path", info_rows[9].1.clone(), true),
                ("Comment", info_rows[10].1.clone(), false),
            ] {
                single_row(ui, k, &v, mono);
            }
        }
        1 => {
            let headers = [
                i18n::tr("URL"),
                i18n::tr("Status"),
                i18n::tr("Error"),
                i18n::tr("Interval"),
                i18n::tr("Next announce"),
                i18n::tr("Seeds"),
                i18n::tr("Leechers"),
            ];
            let rows: Vec<Vec<String>> = snap
                .trackers
                .iter()
                .map(|t: &TrackerDetail| {
                    vec![
                        t.url.clone(),
                        tracker_status_label(&t.status),
                        t.error.clone(),
                        t.interval
                            .map(|v| format!("{v} s"))
                            .unwrap_or_else(|| "—".to_string()),
                        t.next_announce_secs
                            .map(|v| format!("{v} s"))
                            .unwrap_or_else(|| "—".to_string()),
                        t.seeds
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "—".to_string()),
                        t.leechers
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "—".to_string()),
                    ]
                })
                .collect();
            if rows.is_empty() {
                ui.label(egui::RichText::new("—").weak());
            } else {
                draw_table_grid(
                    ui,
                    "ts_trackers_grid",
                    &headers.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                    &rows,
                );
            }
        }
        2 => {
            let headers = [
                i18n::tr("IP"),
                i18n::tr("Port"),
                i18n::tr("Direction"),
                i18n::tr("Flags"),
                i18n::tr("Client"),
                i18n::tr("Progress"),
                i18n::tr("Download"),
                i18n::tr("Upload"),
                i18n::tr("State"),
            ];
            let rows: Vec<Vec<String>> = snap
                .peer_details
                .iter()
                .map(|p: &PeerDetail| {
                    vec![
                        p.ip.clone(),
                        p.port.to_string(),
                        direction_label(&p.direction),
                        p.flags.clone(),
                        p.client.clone(),
                        format_progress(p.progress),
                        format_speed(p.dl_bps),
                        format_speed(p.up_bps),
                        peer_state_label(&p.state),
                    ]
                })
                .collect();
            if rows.is_empty() {
                ui.label(egui::RichText::new("—").weak());
            } else {
                draw_table_grid(
                    ui,
                    "ts_peers_grid",
                    &headers.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                    &rows,
                );
            }
        }
        3 => {
            let headers = [
                i18n::tr("URL"),
                i18n::tr("Port"),
                i18n::tr("Status"),
                i18n::tr("Uploaded"),
            ];
            let rows: Vec<Vec<String>> = snap
                .webseeds
                .iter()
                .map(|w: &WebSeedDetail| {
                    vec![
                        w.url.clone(),
                        url_port(&w.url),
                        webseed_status_label(&w.status),
                        i18n::format_bytes(Some(w.uploaded as i64)),
                    ]
                })
                .collect();
            if rows.is_empty() {
                ui.label(egui::RichText::new("—").weak());
            } else {
                draw_table_grid(
                    ui,
                    "ts_webseeds_grid",
                    &headers.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                    &rows,
                );
            }
        }
        4 => {
            let headers = [i18n::tr("Path"), i18n::tr("Size"), i18n::tr("Progress")];
            let rows: Vec<Vec<String>> = snap
                .files
                .iter()
                .map(|f: &FileDetail| {
                    vec![
                        f.path.clone(),
                        i18n::format_bytes(Some(f.size as i64)),
                        format_progress(f.progress),
                    ]
                })
                .collect();
            if rows.is_empty() {
                ui.label(egui::RichText::new("—").weak());
            } else {
                draw_table_grid(
                    ui,
                    "ts_files_grid",
                    &headers.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                    &rows,
                );
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(name: &str, size: u64, progress: f64, phase: TorrentPhase) -> TorrentSnapshot {
        TorrentSnapshot {
            name: name.to_string(),
            size,
            progress,
            phase,
            ..Default::default()
        }
    }

    #[test]
    fn snapshot_comparator_orders_all_columns() {
        let mut a = snap("beta", 100, 0.2, TorrentPhase::Downloading);
        a.seeds_connected = 1;
        a.peers_connected = 4;
        a.dl_bps = 100;
        a.up_bps = 50;
        let mut b = snap("alpha", 300, 0.5, TorrentPhase::Seeding);
        b.seeds_connected = 2;
        b.peers_connected = 9;
        b.dl_bps = 200;
        b.up_bps = 20;
        // Name ascending/descending
        assert_eq!(
            share_snapshot_cmp(0, false, &a, &b),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            share_snapshot_cmp(0, true, &a, &b),
            std::cmp::Ordering::Less
        );
        // Size, progress numeric
        assert_eq!(
            share_snapshot_cmp(1, false, &a, &b),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            share_snapshot_cmp(2, false, &a, &b),
            std::cmp::Ordering::Less
        );
        // Speeds
        assert_eq!(
            share_snapshot_cmp(6, false, &a, &b),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            share_snapshot_cmp(7, true, &a, &b),
            std::cmp::Ordering::Less
        );
        // Same name tie-breaks stably.
        let c = a.clone();
        assert_eq!(
            share_snapshot_cmp(3, true, &a, &c),
            std::cmp::Ordering::Equal
        );
    }

    #[test]
    fn source_from_text_recognizes_magnet_url_and_hash() {
        let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=x";
        assert!(matches!(
            source_from_text(magnet),
            Ok(crate::torrent::client::TorrentSource::Magnet(_))
        ));
        assert!(matches!(
            source_from_text("https://example.com/model.torrent"),
            Ok(crate::torrent::client::TorrentSource::Url(_))
        ));
        assert!(matches!(
            source_from_text("0123456789abcdef0123456789abcdef01234567"),
            Ok(crate::torrent::client::TorrentSource::Hash(_))
        ));
        assert!(source_from_text("not a torrent").is_err());
        assert!(source_from_text("").is_err());
    }

    #[test]
    fn open_address_prefills_only_valid_clipboard_torrent_sources() {
        let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=x";
        let hash = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(open_address_default(&format!("  {magnet}\n")), magnet);
        assert_eq!(
            open_address_default("https://example.com/model.torrent"),
            "https://example.com/model.torrent"
        );
        assert_eq!(open_address_default(hash), hash);
        assert!(open_address_default("   ").is_empty());
        assert!(open_address_default("ordinary clipboard text").is_empty());
        assert!(open_address_default("magnet:?xt=broken").is_empty());
    }

    #[test]
    fn status_and_tracker_labels_localise_known_states() {
        let mut s = snap("m", 10, 0.0, TorrentPhase::Metadata);
        assert_eq!(share_status_text(&s), i18n::tr("Downloading metadata…"));
        s.phase = TorrentPhase::Downloading;
        s.progress = 0.342;
        assert!(share_status_text(&s).contains("34.2%"));
        s.phase = TorrentPhase::Seeding;
        assert_eq!(share_status_text(&s), i18n::tr("Seeding"));
        assert_eq!(tracker_status_label("Working"), i18n::tr("Working"));
        assert_eq!(tracker_status_label("Error"), i18n::tr("Error"));
    }

    #[test]
    fn checking_status_shows_hash_progress() {
        // A seeding start in flight reports the hash-build progress
        // («Validating: done / total», original `_seeder_status_text`).
        let mut s = snap("m", 1000, 0.0, TorrentPhase::Checking);
        assert_eq!(share_status_text(&s), i18n::tr("Checking"));
        s.validate_total = 100;
        s.validate_done = 37;
        assert_eq!(
            share_status_text(&s),
            i18n::tr_f(
                "Validating: {done} / {total}",
                &[("done", "37"), ("total", "100")]
            )
        );
        // Checking belongs to the downloading filter bucket and is active.
        assert!(s.matches_kind("downloading"));
        assert!(s.is_active());
    }

    #[test]
    fn pending_caption_never_hides_a_working_phase_or_an_error() {
        // Stopped row: the optimistic «Starting…» shows.
        let stopped = snap("m", 10, 0.0, TorrentPhase::Stopped);
        assert_eq!(pending_or_live(Some("Starting…"), &stopped), "Starting…");
        // A live Checking/Seeding phase wins over the stale pending text
        // (the old override froze «Starting…» for 5 s over a running start).
        let checking = snap("m", 10, 0.0, TorrentPhase::Checking);
        assert_eq!(
            pending_or_live(Some("Starting…"), &checking),
            i18n::tr("Checking")
        );
        let seeding = snap("m", 10, 1.0, TorrentPhase::Seeding);
        assert_eq!(
            pending_or_live(Some("Stopping…"), &seeding),
            i18n::tr("Seeding")
        );
        // Errors are never hidden behind a pending caption.
        let mut err = snap("m", 10, 0.0, TorrentPhase::Error);
        err.error = "boom".to_string();
        assert_eq!(
            pending_or_live(Some("Starting…"), &err),
            format!("{}: {}", i18n::tr("Error"), "boom")
        );
        // No pending → the live text either way.
        assert_eq!(pending_or_live(None, &stopped), i18n::tr("Stopped"));
    }

    #[test]
    fn stats_helpers_use_real_tracker_counts() {
        let mut s = snap("m", 10, 1.0, TorrentPhase::Seeding);
        s.seeds_connected = 0;
        s.peers_connected = 2;
        s.trackers = vec![TrackerDetail {
            seeds: Some(3),
            leechers: Some(7),
            ..Default::default()
        }];
        assert_eq!(known_seeds(&s), 3);
        assert_eq!(known_leechers(&s), 7);
        assert_eq!(cell_text(&s, 4), "0 (3)");
        assert_eq!(cell_text(&s, 5), "2 (7)");
        s.trackers.clear();
        s.peers_known = 5;
        assert_eq!(known_leechers(&s), 5);
    }

    /// The toolbar is a single row: the state combo («Все …») is gone (state
    /// lives in the sidebar group) and the filter field sits in the cells row
    /// (user request 29.12.2026: «убрать инструмент из тулбара где сейчас
    /// написано все», «фильтр перенести наверх, не надо делать двухэтажное
    /// меню»).
    #[test]
    fn torrents_toolbar_single_row_without_state_combo() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentShareApp::new(shared);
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
        let mut out = ctx.run_ui(input, |ui| app.render_toolbar(ui));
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
            !texts.iter().any(|t| t == &i18n::tr("All")),
            "state combo must be gone from the toolbar: {joined}"
        );
        assert!(
            joined.contains(&i18n::tr("Filter")),
            "filter field in the toolbar row: {joined}"
        );
        assert!(
            joined.contains(&i18n::tr("Open .torrent…")),
            "ribbon cells stay in the toolbar: {joined}"
        );
        assert!(
            !joined.contains(&i18n::tr("Settings")),
            "the settings gear must not be part of the Torrents toolbar: {joined}"
        );
        let pos = |label: &str| {
            joined
                .find(label)
                .unwrap_or_else(|| panic!("{label} missing from toolbar: {joined}"))
        };
        assert!(pos(&i18n::tr("Open .torrent…")) < pos(&i18n::tr("Open address…")));
        assert!(pos(&i18n::tr("Open address…")) < pos(&i18n::tr("Create torrent…")));
        assert!(pos(&i18n::tr("Create torrent…")) < pos(&i18n::tr("Delete")));
        assert!(pos(&i18n::tr("Delete")) < pos(&i18n::tr("Start")));
        assert!(pos(&i18n::tr("Start")) < pos(&i18n::tr("Stop")));
        assert!(pos(&i18n::tr("Stop")) < pos(&i18n::tr("Open folder")));
        assert!(pos(&i18n::tr("Open folder")) < pos(&i18n::tr("Copy magnet")));
        assert!(pos(&i18n::tr("Copy magnet")) < pos(&i18n::tr("Save .torrent")));
        assert!(pos(&i18n::tr("Save .torrent")) < pos(&i18n::tr("Filter")));
    }

    #[test]
    fn share_table_widths_request_horizontal_scroll_only_on_real_overflow() {
        let exact: [Option<f32>; 8] = Default::default();
        let (widths, needs) = share_table_widths(&exact, 955.0, 1.0);
        assert!(!needs);
        assert_eq!(widths.iter().sum::<f32>(), 955.0);

        let (widths, needs) = share_table_widths(&exact, 1200.0, 1.0);
        assert!(!needs);
        assert_eq!(widths.iter().sum::<f32>(), 1200.0);

        let mut wide = exact;
        wide[0] = Some(1000.0);
        let (_, needs) = share_table_widths(&wide, 955.0, 1.0);
        assert!(needs);
    }

    /// Collapsed sidebar groups fold down to the header with the total
    /// count (user request 29.12.2026: «сворачиваемым до заголовка и общей
    /// цифры»); the state rows disappear while the header stays.
    #[test]
    fn torrents_sidebar_collapsed_groups_hide_rows_keep_header() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.ts_state_collapsed = true;
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let mut app = TorrentShareApp::new(shared);
        app.last_refresh = std::time::Instant::now();
        let ctx = egui::Context::default();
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
        let mut out = ctx.run_ui(input, |ui| app.render_body(ui));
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
            !joined.contains(&i18n::tr("Seeding")),
            "collapsed state group must hide its rows: {joined}"
        );
        assert!(
            joined.contains(&i18n::tr("State").to_uppercase()),
            "group header stays: {joined}"
        );
        // The trackers group is NOT collapsed: its header is there too.
        assert!(
            joined.contains(&i18n::tr("Trackers").to_uppercase()),
            "trackers header stays: {joined}"
        );
    }

    /// Every region of the Torrents page is its own rounded card with an
    /// 8 px gap to the neighbours (user request 29.12.2026: «сделай чтобы
    /// визуально были разграничения между таблицей, нижними вкладками и
    /// левым меню, а то все как в одной куче»): sidebar / table / details /
    /// status each sit on a `pane_fill` card over the pane background.
    #[test]
    fn torrents_page_regions_are_separate_cards_with_gaps() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentShareApp::new(shared);
        app.last_refresh = std::time::Instant::now();
        let ctx = egui::Context::default();
        let size = egui::vec2(1200.0, 700.0);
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
        let mut card_fill = egui::Color32::TRANSPARENT;
        let mut pane_tone = egui::Color32::TRANSPARENT;
        let mut strip_tone = egui::Color32::TRANSPARENT;
        let mut out = ctx.run_ui(input, |ui| {
            card_fill = widgets::pane_fill(ui);
            pane_tone = widgets::tab_pane_fill(ui);
            strip_tone = widgets::tab_strip_fill(ui);
            app.render_body(ui);
        });
        out.textures_delta.clear();
        // Region cards: status / table are pane-fill cards; the sidebar
        // (lighter `tab_pane_fill`) and the details tab card are located
        // separately below.
        let radius = egui::CornerRadius::same(widgets::CORNER_R as u8);
        let cards: Vec<Rect> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r)
                    if r.fill == card_fill && r.corner_radius == radius =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            cards.len(),
            2,
            "expected 2 pane region cards, got {cards:?}"
        );
        // The sidebar card is LIGHTER than the backing (`tab_pane_fill`,
        // user request 30.12.2026: «светлее подложки») and floats inside an
        // 8 px AIR FRAME («воздушная рамка 8 px снаружи» — borderless, the
        // backing shows around it), so it is located separately from the
        // pane cards: left edge ≈ 8, not 0.
        let sidebar = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r)
                    if r.fill == pane_tone
                        && r.corner_radius == radius
                        && (r.rect.left() - 8.0).abs() < 1.5
                        && r.rect.width() < 300.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .next()
            .expect("sidebar card");
        let status = cards
            .iter()
            .copied()
            .find(|r| r.bottom() > size.y - 1.0)
            .expect("status card");
        let central = cards
            .iter()
            .copied()
            .find(|r| r.left() > 100.0 && r.top() < 10.0)
            .expect("central table card");
        // The details card (content fills it edge-to-edge) has a square
        // top-left corner under the chips; the other three stay rounded.
        let details_radius = egui::CornerRadius {
            nw: 0,
            ne: widgets::CORNER_R as u8,
            sw: widgets::CORNER_R as u8,
            se: widgets::CORNER_R as u8,
        };
        let details = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r)
                    if r.fill == pane_tone
                        && r.corner_radius == details_radius
                        && r.rect.left() > 100.0
                        && r.rect.top() > 100.0
                        && r.rect.height() > 50.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .next()
            .expect("details card");
        assert_eq!(details_radius.nw, 0, "details top-left corner stays square");
        // Cards keep their designed sizes.
        assert!(
            (sidebar.width() - SIDEBAR_W).abs() < 1.5,
            "sidebar card width: {:?}",
            sidebar.width()
        );
        assert!(
            (status.height() - STATUS_BAR_H).abs() < 1.5,
            "status card height: {:?}",
            status.height()
        );
        assert!(
            (details.height() - (DETAILS_DEFAULT_H - widgets::TAB_H)).abs() < 2.0,
            "details card height: {:?}",
            details.height()
        );
        // The selected detail chip: the pane-tone rounded rect of chip
        // height (TAB_H + CORNER_R fill overflow) — the pre-strip row
        // restored on user request 31.12.2026 («верни как было»), standard
        // tab style
        // (user request: «повтори табы в других местах»), so only the
        // selected chip carries pane_tone in the details area. There is no
        // details CARD anymore (user request 30.12.2026: «убрать светлую
        // кромку карточки» — the content sits directly on the backing), so
        // no card rect is asserted.
        let chip_h = widgets::TAB_H + widgets::CORNER_R as f32;
        let chip_idx = out
            .shapes
            .iter()
            .position(|sh| {
                matches!(
                    &sh.shape,
                    egui::epaint::Shape::Rect(r)
                        if r.fill == pane_tone
                            && r.corner_radius == radius
                            && r.rect.top() > 100.0
                            && (r.rect.height() - chip_h).abs() < 1.5
                )
            })
            .expect("selected detail chip");
        let chip = match &out.shapes[chip_idx].shape {
            egui::epaint::Shape::Rect(r) => r.rect,
            _ => unreachable!(),
        };
        assert!(chip.width() > 0.0, "detail chip has width");
        // The pre-strip row draws NO full-width strip band behind the chips.
        let strip_bands = out
            .shapes
            .iter()
            .filter(|sh| {
                matches!(
                    &sh.shape,
                    egui::epaint::Shape::Rect(r)
                        if r.fill == strip_tone
                            && r.stroke.width == 0.0
                            && r.rect.width() > 600.0
                            && r.rect.height() <= widgets::TAB_H + 0.5
                )
            })
            .count();
        assert_eq!(strip_bands, 0, "no strip band on the Torrents details row");
        // Uniform 8 px gaps between the regions (backing shows); the
        // table↔details gap spans the grip band + the 8 px space above the
        // chip row (the chip top IS the row top — there is no details card
        // anymore).
        let gap = |a: f32, b: f32| (a - b - 8.0).abs();
        assert!(
            gap(central.left(), sidebar.right()) < 1.5,
            "sidebar↔table gap: {:?}",
            central.left() - sidebar.right()
        );
        assert!(
            (chip.top() - central.bottom() - 8.0 - 8.0).abs() < 2.0,
            "table↔details gap: {:?}",
            chip.top() - central.bottom()
        );
        assert!(
            gap(status.top(), details.bottom()) < 1.5,
            "details↔status gap: {:?}",
            status.top() - details.bottom()
        );
        assert!(
            gap(status.top(), sidebar.bottom()) < 1.5,
            "sidebar↔status gap: {:?}",
            status.top() - sidebar.bottom()
        );
    }

    /// Fresh page shows a synchronous loading placeholder until the first
    /// runtime snapshot arrives (user report 29.12.2026: «сначала рендерится
    /// тулбар, а потом уже все остальное» — the list area must never be
    /// blank between the toolbar and the data).
    #[test]
    fn torrents_page_shows_loading_placeholder_before_first_poll() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentShareApp::new(shared);
        // Hold the poll interval open so the first frame renders before any
        // snapshot fetch (the placeholder window a user actually sees).
        app.last_refresh = std::time::Instant::now();
        let ctx = egui::Context::default();
        let size = egui::vec2(1000.0, 600.0);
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
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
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

    /// Raw input with the ROOT viewport laid out to `size` (torrent_share tests).
    fn share_input(size: egui::Vec2, ev: Vec<egui::Event>) -> egui::RawInput {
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

    /// The info section is resizable by dragging its grip (user request
    /// 29.12.2026: «секцию информации можно двигать»): dragging the pill down
    /// shrinks `details_h` and the height persists under split_sizes.
    #[test]
    fn details_grip_resizes_and_persists() {
        let _guard = crate::ui::measure_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentShareApp::new(shared.clone());
        app.polled = true;
        app.last_refresh = std::time::Instant::now();
        let ctx = egui::Context::default();
        let size = egui::vec2(1200.0, 700.0);
        let mut out = ctx.run_ui(share_input(size, vec![]), |ui| app.render_body(ui));
        out.textures_delta.clear();
        // The grip pill is the only ~40x6 rounded rect on the page.
        let grip = out
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r)
                    if (r.rect.width() - 40.0).abs() < 1.0
                        && (r.rect.height() - 6.0).abs() < 1.0 =>
                {
                    Some(r.rect.center())
                }
                _ => None,
            })
            .expect("grip pill rendered");
        // Hovering the handle shows the resize-arrow cursor (user request
        // 29.12.2026: «при наведении мышкой на хендл, курсор не принимает вид
        // стрелок»).
        let mut out = ctx.run_ui(
            share_input(size, vec![egui::Event::PointerMoved(grip)]),
            |ui| app.render_body(ui),
        );
        out.textures_delta.clear();
        assert_eq!(
            out.platform_output.cursor_icon,
            egui::CursorIcon::ResizeVertical,
            "hover over the grip shows resize arrows"
        );
        let before = app.details_h;
        let at = |pressed: bool, dy: f32| {
            vec![
                egui::Event::PointerMoved(egui::pos2(grip.x, grip.y + dy)),
                egui::Event::PointerButton {
                    pos: egui::pos2(grip.x, grip.y + dy),
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::default(),
                },
            ]
        };
        let mut out = ctx.run_ui(share_input(size, at(true, 0.0)), |ui| app.render_body(ui));
        out.textures_delta.clear();
        let mut out = ctx.run_ui(share_input(size, at(true, 40.0)), |ui| app.render_body(ui));
        out.textures_delta.clear();
        let mut out = ctx.run_ui(share_input(size, at(false, 40.0)), |ui| app.render_body(ui));
        out.textures_delta.clear();
        assert!(
            app.details_h < before,
            "dragging down shrinks the info section: {before} -> {}",
            app.details_h
        );
        assert!(
            shared.config().split_sizes.contains_key("torrents_details"),
            "details height persisted under split_sizes"
        );
    }

    /// Short detail tabs must not paint a scrollbar when their content fits.
    /// Covers Trackers / Peers / Web seeds / Files: the nested table wrapper
    /// must follow the grid height instead of stretching to the whole pane.
    #[test]
    fn short_details_tab_hides_scrollbars() {
        let _guard = crate::ui::measure_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentShareApp::new(shared);
        app.polled = true;
        app.last_refresh = std::time::Instant::now();
        app.details_h = DETAILS_MAX_H;
        let mut s = snap("short", 1000, 0.5, TorrentPhase::Downloading);
        s.registry_key = "k".into();
        s.trackers = (0..7)
            .map(|i| TrackerDetail {
                url: format!("http://t/{i}"),
                ..Default::default()
            })
            .collect();
        s.peer_details = (0..2)
            .map(|i| PeerDetail {
                ip: format!("127.0.0.{i}"),
                ..Default::default()
            })
            .collect();
        s.webseeds = (0..2)
            .map(|i| WebSeedDetail {
                url: format!("http://127.0.0.1:8081/file-{i}.basalt"),
                ..Default::default()
            })
            .collect();
        s.files = (0..2)
            .map(|i| FileDetail {
                path: format!("file-{i}.basalt"),
                ..Default::default()
            })
            .collect();
        app.snapshots = vec![s];
        app.selected_key = Some("k".into());
        let ctx = egui::Context::default();
        let size = egui::vec2(1200.0, 500.0);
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
        for tab in 1..=4 {
            app.detail_tab = tab;
            let mut out = ctx.run_ui(input.clone(), |ui| app.render_body(ui));
            out.textures_delta.clear();
            // Vertical scrollbars paint as narrow tall rects. None should
            // exist while these short tables fit in the panel.
            let bars: Vec<Rect> = out
                .shapes
                .iter()
                .filter_map(|sh| match &sh.shape {
                    egui::epaint::Shape::Rect(r)
                        if r.rect.left() > 200.0
                            && r.rect.width() <= 12.0
                            && r.rect.height() > 20.0 =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect();
            assert!(
                bars.is_empty(),
                "details tab {tab} fits and must not paint scrollbars: {bars:?}"
            );
        }
    }

    /// The «General» tab follows the qBittorrent layout (user request
    /// 29.12.2026: «вкладку главное оформи как в qbittorrent, только стиль
    /// применяй наш»): progress bar + «Torrent» / «Information» groups.
    #[test]
    fn general_tab_follows_qbittorrent_layout() {
        let _guard = crate::ui::measure_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentShareApp::new(shared);
        app.polled = true;
        app.last_refresh = std::time::Instant::now();
        // Enough room for the whole General tab (progress + both groups).
        app.details_h = DETAILS_MAX_H;
        let mut s = snap("gta", 1000, 0.5, TorrentPhase::Downloading);
        s.registry_key = "k".into();
        s.info_hash = "ff949314d03e7bf498bd24757822a9d86851e0e8".into();
        s.dl_bps = 1000;
        app.snapshots = vec![s];
        app.selected_key = Some("k".into());
        let ctx = egui::Context::default();
        let size = egui::vec2(1200.0, 800.0);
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
        let mut out = ctx.run_ui(i, |ui| app.render_body(ui));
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
            joined.contains(&i18n::tr("Torrent")),
            "Torrent group: {joined}"
        );
        assert!(
            joined.contains(&i18n::tr("Information")),
            "Information group: {joined}"
        );
        assert!(
            joined.contains(&i18n::tr("Remaining time")),
            "eta row: {joined}"
        );
        assert!(
            joined.contains(&i18n::tr("Info hash v1")),
            "info hash v1 row: {joined}"
        );
        assert!(joined.contains("50.0%"), "progress percent: {joined}");
    }

    /// The General-tab progress bar is a qBittorrent-style piece map: one
    /// segment per piece, downloaded pieces painted (user request
    /// 29.12.2026: «показываться какие части скачались»).
    #[test]
    fn general_piece_map_paints_downloaded_pieces() {
        let _guard = crate::ui::measure_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentShareApp::new(shared);
        app.polled = true;
        app.last_refresh = std::time::Instant::now();
        app.details_h = DETAILS_MAX_H;
        let mut s = snap("gta", 1000, 0.25, TorrentPhase::Downloading);
        s.registry_key = "k".into();
        s.pieces_total = 8;
        s.pieces_have = vec![1, 0, 0, 1, 0, 0, 0, 0];
        app.snapshots = vec![s];
        app.selected_key = Some("k".into());
        let ctx = egui::Context::default();
        // Deterministic theme: the widgets paint `theme::current(ui)`'s
        // accent, so install an explicit theme and assert against its
        // tokens instead of the order-dependent fallback cache.
        let theme = std::sync::Arc::new(
            crate::theme::catalog::load(crate::theme::THEME_BASALT_DARK),
        );
        crate::ui::theme::install(&ctx, &theme);
        let accent: egui::Color32 = theme.tokens.accent.into();
        let size = egui::vec2(1200.0, 800.0);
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
        let mut out = ctx.run_ui(i, |ui| app.render_body(ui));
        out.textures_delta.clear();
        let segs = out
            .shapes
            .iter()
            .filter(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => {
                    // piece segments are the ~10 px-tall bar segments; the
                    // selected tab's accent underline is 2 px and must not
                    // count.
                    r.fill == accent && r.rect.height() > 4.0 && r.rect.height() < 14.0
                }
                _ => false,
            })
            .count();
        assert_eq!(
            segs, 2,
            "exactly the two downloaded pieces painted as segments: {segs}"
        );
    }

    /// Every new download asks the native folder picker where to save it
    /// (user request 31.12.2026): the «Open .torrent…» file pick becomes a
    /// pending download whose folder is asked next — no job starts before
    /// the answer.
    #[test]
    fn open_torrent_picks_folder_before_starting() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentShareApp::new(shared.clone());
        app.test_picker = Some(TestPickerHook::default());
        let (tx, rx) = channel();
        let _ = tx.send("/tmp/bm/model.torrent".to_string());
        app.picker_rx = Some(rx);
        app.picker_action = PickerAction::OpenTorrent;
        app.poll_channels();
        {
            let hook = app.test_picker.as_ref().unwrap();
            assert_eq!(
                hook.asked,
                vec![crate::torrent::client::TorrentSource::TorrentFile(
                    PathBuf::from("/tmp/bm/model.torrent")
                )],
                "the picked .torrent is what the folder is asked for"
            );
            assert!(
                hook.started.is_empty(),
                "no folder answer yet: nothing may start"
            );
        }
        assert!(
            shared.downloads.lock().unwrap().is_empty(),
            "the runtime must not have a job before the folder answer"
        );
    }

    /// The folder the user picks reaches the runtime as the install
    /// destination; cancelling the picker drops the job quietly (no start,
    /// no pending state, no error).
    #[test]
    fn destination_folder_propagates_and_cancel_is_quiet() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = TorrentShareApp::new(shared.clone());
        let mut hook = TestPickerHook::default();
        hook.answers
            .push_back(Some(PathBuf::from("/picked/models")));
        app.test_picker = Some(hook);
        let (tx, rx) = channel();
        let _ = tx.send("/tmp/bm/model.torrent".to_string());
        app.picker_rx = Some(rx);
        app.picker_action = PickerAction::OpenTorrent;
        app.poll_channels();
        {
            let hook = app.test_picker.as_ref().unwrap();
            assert_eq!(hook.started.len(), 1, "the answer started exactly one job");
            assert_eq!(
                hook.started[0].1,
                Some(PathBuf::from("/picked/models")),
                "the picked folder is the install destination"
            );
            assert!(matches!(
                hook.started[0].0,
                crate::torrent::client::TorrentSource::TorrentFile(_)
            ));
        }
        // Cancelled picker (queued `None`): the job must NOT start.
        let mut app2 = TorrentShareApp::new(shared.clone());
        let mut hook2 = TestPickerHook::default();
        hook2.answers.push_back(None);
        app2.test_picker = Some(hook2);
        let (tx2, rx2) = channel();
        let _ = tx2.send("/tmp/bm/other.torrent".to_string());
        app2.picker_rx = Some(rx2);
        app2.picker_action = PickerAction::OpenTorrent;
        app2.poll_channels();
        {
            let hook2 = app2.test_picker.as_ref().unwrap();
            assert_eq!(hook2.asked.len(), 1);
            assert!(
                hook2.started.is_empty(),
                "a cancelled folder picker must not start the download"
            );
        }
        // A disconnected picker channel (the real cancel signal) clears the
        // pending source without touching the runtime.
        app2.pending_source = Some(crate::torrent::client::TorrentSource::Hash(
            "0123456789abcdef0123456789abcdef01234567".to_string(),
        ));
        let (tx3, rx3) = channel::<String>();
        drop(tx3);
        app2.dest_rx = Some(rx3);
        app2.poll_channels();
        assert!(
            app2.pending_source.is_none(),
            "cancel clears the pending source"
        );
        assert!(
            shared.downloads.lock().unwrap().is_empty(),
            "no job reached the runtime on cancel"
        );
    }
}
