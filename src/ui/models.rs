//! Models Manager dialog: local `.basalt` packs with update detection, the
//! official HF catalog, HF-wide search, and resumable downloads with live
//! progress. Mirrors the core of the Python `ModelsManagerDialog`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use egui::{Color32, Rect, RichText, Ui};
use regex::Regex;

use crate::engine;
use crate::i18n;
use crate::models::{self, LocalModel, RemoteModel, ScanResult};
use crate::transfer::{self, TransferPhase, TransferSpec, TransferState};
use crate::ui::Shared;
use crate::ui::bench::BenchApp;
use crate::ui::model_settings::ModelSettingsTab;
use crate::ui::vector_icons::VectorIcon;
use crate::ui::widgets::{self, AutoTableConfig, TableConfig, TableState, UiCell, UiRow, UiSpan};

/// Horizontal splitter handle width and minimum pane width (the original
/// QSplitter never collapses its children: `setChildrenCollapsible(False)`).
/// The handle is wide enough to grab and carries a visible grip (user
/// request 26.12.2026: the invisible 6 px strip could not be grabbed).
const SPLIT_HANDLE_W: f32 = 10.0;
const SPLIT_MIN_SIDE: f32 = 220.0;
/// Default split ratio (user screenshot 26.12.2026): the table pane takes
/// ~31% and the parameters pane ~69%; a saved `split_sizes["models_main"]`
/// still wins over this default.
const SPLIT_DEFAULT_FRAC: f32 = 0.307;

/// Original `ROW_COLOR_SCHEME`: `(dark-theme, light-theme)` hex pairs. Two
/// states are NOT here any more (user requests 29.12.2026): «loaded» is
/// highlighted with the live system accent at the call site, and a plain
/// «up to date» status reads as the text colour (white on the dark theme)
/// instead of green — only the active (loaded) row stays coloured.
pub(crate) fn theme_row_color(ui: &Ui, key: &str) -> Option<Color32> {
    let t = &crate::ui::theme::current(ui).tokens;
    Some(match key {
        "update_available" | "obsolete" => t.row_update.into(),
        "dup_hash" => t.row_dup_hash.into(),
        "models_state_downloading" => t.row_downloading.into(),
        "st_partial" => t.row_partial.into(),
        _ => return None,
    })
}

pub struct ModelsApp {
    shared: Shared,
    models_dir: PathBuf,
    owner: String,

    scanning: bool,
    scan_rx: Option<mpsc::Receiver<ScanResult>>,
    local: Vec<LocalModel>,
    remote_only: Vec<RemoteModel>,
    hf_error: String,

    search_query: String,
    /// Name filter for the repository (search) view: rows whose name does
    /// not contain the (case-insensitive) substring are hidden (user
    /// request 26.12.2026: «фильтр по названию или части названия»).
    repo_filter: String,
    /// Sort dropdown open flag (the control is a custom field-styled
    /// button; user request 26.12.2026: its background must not blend
    /// into the strip).
    sort_menu_open: bool,
    /// HF-wide search sort order: `downloads` (Popular) or `lastModified`
    /// (Newest), mirroring the Go Add-model HF tab.
    hf_sort: String,
    /// Non-empty when the current search input parsed as `owner/repo` or a
    /// Hugging Face URL: the results are that repository's file list.
    hf_direct_repo: String,
    searching: bool,
    search_rx: Option<mpsc::Receiver<Vec<RemoteModel>>>,
    search_results: Vec<RemoteModel>,
    /// repo -> (downloads, likes) from HF (owner list + search responses),
    /// feeding the metrics columns (user request 27.12.2026).
    hf_metrics: HashMap<String, (i64, i64)>,

    downloads: HashMap<String, Arc<Mutex<TransferState>>>,
    /// Partial (`.part` / sha-bad) files on disk (original `_partials`,
    /// `_partials_bad`, `_partial_paths` via `_refresh_partials`).
    partials: Vec<crate::transfer::PartialInfo>,
    /// Delete confirmation/execution runs on a worker thread (the prompt
    /// dialogs are windows of this process; the loop must stay free to draw
    /// them). The thread reports back through `delete_rx` (true = rescan the
    /// table); `deleting` guards a second run while it is in flight.
    deleting: bool,
    delete_rx: Option<mpsc::Receiver<bool>>,
    /// Config generation this app last reacted to (cached config-derived
    /// state refreshes when it changes — user request 22.12.2026).
    cfg_gen: u64,
    download_order: Vec<String>,
    /// Download worker snapshot generation the UI last reconciled.
    worker_epoch: u64,
    /// Terminal job names already handled, so the worker's persisted final
    /// snapshot is not re-applied every poll after the worker exits.
    worker_seen: HashSet<String>,

    /// Selected row index in the current view list (original's table
    /// selection; drives the bottom buttons and the parameters pane).
    selected: Option<usize>,
    /// Rows and selected row computed by the latest `prepare_page` pass. The
    /// unified page contract paints the menu before the body, so both phases
    /// must see exactly the same table snapshot (as the old single `render`
    /// did). Replaced on every frame; never used for persistence.
    frame_rows: Vec<ViewRow>,
    frame_selected: Option<ViewRow>,
    /// The table shows HF search results instead of local models once a
    /// search returned (the original's table doubles as the search view).
    view_search: bool,
    params_tab: PTab,
    /// «Model settings» tab editor (user request 28.12.2026: the tab lives
    /// in the Models section, not Overview): lazily opened for the selected
    /// installed row and reset when another row is selected.
    model_settings: Option<ModelSettingsTab>,
    /// Benchmark tab instance for the selected installed row. Kept while the
    /// user browses other tabs so a running benchmark is not interrupted by
    /// tab navigation; replaced when another model is selected.
    bench: Option<BenchApp>,
    /// Config name the embedded benchmark instance belongs to.
    bench_for: Option<String>,
    /// In-flight engine restart after «Save and restart» in that tab.
    restart_rx: Option<mpsc::Receiver<Result<(), String>>>,
    /// Path the parameters cache was computed for.
    params_for: Option<PathBuf>,
    params_cache: Option<ParamsCache>,
    /// SHA-256 worker results: (model name, hex or error).
    sha_rx: Option<mpsc::Receiver<(String, Vec<(String, String)>, bool, u64, u64)>>,
    sha_prog_rx: Option<mpsc::Receiver<(u64, u64, f64)>>,
    sha_cancel: Option<Arc<AtomicBool>>,
    sha_pct: Option<f64>,
    sha_done_bytes: u64,
    sha_total_bytes: u64,
    sha_base: String,
    sha_busy: bool,
    /// Engine-load worker results: (model name, ok).
    load_rx: Option<mpsc::Receiver<(String, bool)>>,
    /// HF repository info cache (original's `_HF_REPO_CACHE`), metadata only.
    /// Insertion order for the LRU cap (`hf_cache_order`).
    hf_cache: HashMap<String, HfRepoInfo>,
    hf_cache_order: Vec<String>,
    /// The model card of the SELECTED repo only (user request 22.12.2026:
    /// keep only what is on screen in memory). A readme from another repo is
    /// dropped on selection change; `norm` is the normalised text (CR stripped)
    /// with a trailing ellipsis baked in when truncated, so rendering never
    /// copies or re-normalises the (up to 256 Ki char) card per frame.
    hf_readme: Option<HfReadme>,
    /// Table sort (column + ascending).
    sort: Option<(SortCol, bool)>,
    /// Computed SHA-256 per part: (base, [(part name, hex)]).
    sha_done: Option<(String, Vec<(String, String)>)>,
    /// Metadata parameter filter.
    meta_filter: String,
    /// Sections tab sort: column + descending (original default: size desc).
    sections_sort: (usize, bool),
    /// Engine model registry (models.json), loaded lazily for the overview notes.
    engine_reg: Option<Vec<serde_json::Map<String, serde_json::Value>>>,
    hf_loading: Option<String>,
    hf_rx: Option<mpsc::Receiver<(String, HfRepoInfo)>>,
    /// Horizontal splitter ratio (left pane fraction) — original QSplitter
    /// with `setChildrenCollapsible(False)` and persisted
    /// `split_sizes["models_main"]`.
    split_frac: f32,
    /// Splitter was dragged since the last persisted config write.
    split_dirty: bool,
    /// Last rendered pane widths in px (persisted on drag release / close).
    last_split_px: [u32; 2],
    /// Persisted column widths / fitted state for the resizable grids
    /// (main table and Sections). Pack Metadata is a tree, not a grid.
    main_table: TableState,
    sections_table: TableState,
    /// Keyboard cursor over the sections table rows (arrows / Tab page it,
    /// the table scrolls to follow).
    sections_cursor: Option<usize>,
    /// Expanded Pack Metadata prefix groups (QTreeWidget default-collapsed;
    /// filtering expands all groups).
    meta_expanded: HashSet<String>,
    /// Last meta filter text applied to the tree expansion/refit logic.
    meta_filter_applied: String,
    /// Engine config mapping model file name → alias (`basalt_config_model_ids`).
    model_ids: HashMap<String, String>,
    /// Latest `/v1/models` states: model id → raw status string.
    server_model_states: HashMap<String, String>,
    /// Background `/v1/models` poller results: `(engine_active, states)`.
    server_rx: Option<mpsc::Receiver<(bool, HashMap<String, String>)>>,
    /// Set by the Close button; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
    /// Embedded as a page of the unified main window: Esc must not close the
    /// window.
    pub page_mode: bool,
}

/// Parameters-pane tab (original's `params_tabs`).
#[derive(PartialEq, Clone, Copy)]
enum PTab {
    Overview,
    ModelSettings,
    Bench,
    Sections,
    Meta,
    Hf,
}

/// GGUF-derived parameters for one pack (computed once per selection).
#[derive(Clone)]
struct ParamsCache {
    header: crate::gguf::BasaltHeader,
    meta: crate::gguf::PackMeta,
    summary: crate::gguf::GgufSummary,
}

/// HF repository info for the parameters pane (original's `_render_hf_payload`).
#[derive(Clone)]
struct HfRepoInfo {
    meta_ok: bool,
    meta_err: String,
    license: String,
    tags: Vec<String>,
    likes: Option<i64>,
    downloads: Option<i64>,
    last_modified: String,
    readme: String,
    readme_truncated: bool,
}

/// Original `_HF_README_MAX_CHARS`.
const HF_README_MAX_CHARS: usize = 262_144;

/// Hard byte cap while downloading a model card: the worst-case UTF-8 size of
/// the char limit (4 bytes/char). The original loaded the WHOLE README into
/// memory before truncating; a pathological multi-MB card spiked RAM.
const HF_README_MAX_BYTES: usize = HF_README_MAX_CHARS * 4;

/// Metadata cache cap (original `_HF_REPO_CACHE` was unbounded; user request
/// 22.12.2026: keep only what is needed).
const HF_CACHE_MAX: usize = 64;

/// The model card of the currently selected repo (see `hf_readme`).
struct HfReadme {
    repo: String,
    /// Normalised text (CR stripped) with the trailing ellipsis baked in when
    /// truncated, ready to render without per-frame copies.
    norm: String,
}

/// Python's `urllib.parse.quote(repo, safe="/")`: keep unreserved URL chars
/// and `/`, percent-encode everything else.
fn quote_repo(repo: &str) -> String {
    let mut out = String::new();
    for b in repo.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Truncate to `max` chars (original slices Python str, i.e. Unicode chars)
/// and tell whether anything was cut.
fn truncate_chars(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((idx, _)) => (text[..idx].to_string(), true),
        None => (text.to_string(), false),
    }
}

/// Download a model card with a hard byte cap (`HF_README_MAX_BYTES`) instead
/// of buffering the whole response: a pathological multi-MB README used to
/// spike RAM before the char truncation. Stops reading at the cap.
async fn fetch_readme_stream(client: &reqwest::Client, repo: &str) -> (String, bool) {
    let resp = match client
        .get(format!("https://huggingface.co/{repo}/raw/main/README.md"))
        .header("User-Agent", "basalt-manager")
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
    {
        Ok(r) => match r.error_for_status() {
            Ok(r) => r,
            Err(_) => return (String::new(), false),
        },
        Err(_) => return (String::new(), false),
    };
    let mut buf: Vec<u8> = Vec::new();
    let mut truncated = false;
    let mut stream = resp;
    while let Ok(Some(chunk)) = stream.chunk().await {
        buf.extend_from_slice(&chunk);
        if buf.len() >= HF_README_MAX_BYTES {
            truncated = true;
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let (cut, char_trunc) = truncate_chars(&text, HF_README_MAX_CHARS);
    (cut, truncated || char_trunc)
}

/// Assemble the HF model-card markdown exactly like `_render_hf_payload`:
/// repo link, License/Tags/Likes/Downloads/Updated, `---`, README (+ `…`
/// when truncated), or the unavailable marker when nothing came back.
#[cfg(test)]
fn hf_payload_markdown(repo: &str, info: &HfRepoInfo) -> String {
    let mut lines: Vec<String> = Vec::new();
    if !repo.is_empty() {
        lines.push(format!(
            "**[{}](https://huggingface.co/{})**",
            repo,
            quote_repo(repo)
        ));
    }
    if !info.license.is_empty() {
        lines.push(format!("**{}**: {}", i18n::tr("License"), info.license));
    }
    if !info.tags.is_empty() {
        lines.push(format!(
            "**{}**: {}",
            i18n::tr("Tags"),
            info.tags.join(", ")
        ));
    }
    if let Some(likes) = info.likes {
        lines.push(format!("**{}**: {}", i18n::tr("Likes"), likes));
    }
    if let Some(downloads) = info.downloads {
        lines.push(format!(
            "**{}**: {}",
            i18n::tr("Downloads"),
            fmt_num(downloads)
        ));
    }
    if !info.last_modified.is_empty() {
        lines.push(format!(
            "**{}**: {}",
            i18n::tr("Updated"),
            info.last_modified
        ));
    }
    if !info.readme.is_empty() {
        lines.push("---".to_string());
        let readme = if info.readme_truncated {
            format!("{}…", info.readme)
        } else {
            info.readme.clone()
        };
        lines.push(readme);
    } else if !info.meta_ok {
        let mut line = i18n::tr("Model card unavailable");
        if !info.meta_err.is_empty() {
            line.push_str(&format!(": {}", info.meta_err));
        }
        lines.push(line);
    }
    lines.join("\n\n")
}

/// One part file of a (possibly multi-part) pack.
#[derive(Clone)]
struct PartInfo {
    name: String,
    oid: String,
    /// Catalog download url for the part (original starts one transfer per
    /// part name with the part's url/oid/size).
    url: String,
    size: Option<i64>,
}

/// One row of the models table: a local pack (parts merged) or a catalog file
/// that is not installed yet (original: "He установлена" rows).
#[derive(Clone)]
struct ViewRow {
    name: String,
    base: String,
    repo: String,
    local: bool,
    url: String,
    oid: String,
    parts: Vec<PartInfo>,
    local_size: Option<i64>,
    remote_size: Option<i64>,
    mtime: String,
    status: Option<String>,
    path: PathBuf,
    official: bool,
}

impl ViewRow {
    /// Name the engine config knows the row by (original `_row_config_name`):
    /// part 1's file name for a multi-part pack, the row name for a file.
    fn config_name(&self) -> String {
        if self.local {
            self.parts
                .first()
                .map(|p| p.name.clone())
                .unwrap_or_else(|| self.name.clone())
        } else {
            self.name.clone()
        }
    }
}

/// The file operations queued by a delete confirmation (executed on Yes).
#[derive(Clone)]
enum PendingDelete {
    /// Not-installed row: unlink the `.part`/sha-bad file and drop its
    /// registry entry.
    Partial { part_path: PathBuf },
    /// Installed row: model files + metadata sidecars + `.part` files +
    /// hidden previous versions; optionally unregister from the engine
    /// config afterwards.
    Files {
        file_paths: Vec<PathBuf>,
        meta_paths: Vec<PathBuf>,
        part_paths: Vec<PathBuf>,
        prev_files: Vec<PathBuf>,
        unregister: Option<PathBuf>,
    },
}

/// Confirmation texts of the delete flow (original `delete_selected_model` /
/// `_delete_pack_row` templates), built on the UI thread; the questions
/// themselves open as prompt-dialog windows from the worker thread.
fn partial_delete_text(name: &str, size: u64, bad: bool) -> String {
    let size = i18n::format_bytes(Some(size as i64));
    if bad {
        i18n::tr_f(
            "Delete the corrupt part \"{name}\" ({size})? The downloaded bytes will be lost.",
            &[("name", name), ("size", &size)],
        )
    } else {
        i18n::tr_f(
            "Delete the partial download file \"{name}\" ({size})? The download will have to start over.",
            &[("name", name), ("size", &size)],
        )
    }
}

/// First confirm of an installed single-file row (name + path + leftover).
fn single_delete_text(name: &str, path: &Path, leftover: u64) -> String {
    let mut body = i18n::tr_f(
        "Delete local model '{name}'?\n{path}",
        &[("name", name), ("path", &path.to_string_lossy())],
    );
    append_leftover_note(&mut body, leftover);
    body
}

/// First confirm of a multi-part pack row (original `_delete_pack_row`).
fn pack_delete_text(base: &str, count: usize, total_bytes: i64, leftover: u64) -> String {
    let size_note = if total_bytes > 0 {
        format!(", {}", i18n::format_bytes(Some(total_bytes)))
    } else {
        String::new()
    };
    let mut body = i18n::tr_n(
        "Delete local model '{name}' ({count} parts{size_note})?",
        count as i64,
        &[("name", base), ("size_note", &size_note)],
    );
    append_leftover_note(&mut body, leftover);
    body
}

fn append_leftover_note(body: &mut String, leftover: u64) {
    if leftover > 0 {
        body.push_str("\n\n");
        body.push_str(&i18n::tr_f(
            "The unfinished part ({size}) will be deleted together with the model.",
            &[("size", &i18n::format_bytes(Some(leftover as i64)))],
        ));
    }
}

/// Second confirm of the installed flow: hidden previous versions.
fn prev_versions_text(count: usize) -> String {
    i18n::tr_n(
        "{count} hidden previous version(s) of this file will be deleted too.",
        count as i64,
        &[("count", &count.to_string())],
    )
}

/// Hidden previous versions of the given model files (original glob
/// `.{name}.prev-*` in the file's directory), sorted.
fn prev_version_files(file_paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for p in file_paths {
        let Some(stem) = p.file_name().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        let prefix = format!(".{stem}.prev-");
        let Some(parent) = p.parent() else { continue };
        if let Ok(rd) = std::fs::read_dir(parent) {
            for e in rd.flatten() {
                let fname = e.file_name().to_string_lossy().into_owned();
                if fname.starts_with(&prefix) {
                    out.push(e.path());
                }
            }
        }
    }
    out.sort();
    out
}

/// The file half of a confirmed deletion (worker thread): unlink the model
/// files / the partial file, the metadata sidecars and the `.part` files
/// (dropping their registry entries). Errors surface as the original's
/// critical box from the worker thread.
fn execute_pending_delete(pending: &PendingDelete) -> Result<(), String> {
    match pending {
        PendingDelete::Partial { part_path } => {
            std::fs::remove_file(part_path).map_err(|e| e.to_string())?;
            transfer::remove_partial_source(part_path);
            Ok(())
        }
        PendingDelete::Files {
            file_paths,
            meta_paths,
            part_paths,
            prev_files,
            ..
        } => {
            for p in file_paths.iter().chain(prev_files.iter()) {
                if p.is_file() {
                    std::fs::remove_file(p).map_err(|e| e.to_string())?;
                }
            }
            for m in meta_paths {
                if m.is_file() {
                    let _ = std::fs::remove_file(m);
                }
            }
            for pp in part_paths {
                if pp.is_file() {
                    let _ = std::fs::remove_file(pp);
                    transfer::remove_partial_source(pp);
                }
            }
            Ok(())
        }
    }
}

/// Drop the deleted model's entry from the engine config (original
/// `unregister_model_in_config`; failures surface as the original's warn box).
fn unregister_deleted_model(shared: &Shared, model_path: &Path) -> Result<(), String> {
    let cfg = shared.config();
    let Some(cfg_file) = engine::resolve_basalt_config_path(&cfg, &shared.sudo) else {
        return Ok(());
    };
    if !cfg_file.is_file() {
        return Ok(());
    }
    crate::model_config::remove_model_from_config(&cfg_file, model_path, &shared.sudo).map(|_| ())
}

/// Server model-state poll interval (the original controller refreshes its
/// poll timer every 2 s while a window is open) and monitor-access cache TTL.
const SERVER_POLL_INTERVAL: Duration = Duration::from_secs(2);
const SERVER_ACCESS_CACHE: Duration = Duration::from_secs(60);

/// Background poller for `/v1/models` states (original controller
/// `_refresh_loaded_models` / `_on_loaded_models`). Polls only while the
/// engine is active (clears states when it stops), resolves the monitor URL /
/// API key at most once per minute, and feeds a one-slot channel with the
/// latest snapshot so a slow UI never backs up.
fn spawn_server_state_poll(shared: Shared) -> mpsc::Receiver<(bool, HashMap<String, String>)> {
    let (tx, rx) = mpsc::sync_channel(1);
    let rt = shared.rt.clone();
    rt.spawn(async move {
        let mut cached: Option<(Instant, String, String)> = None;
        loop {
            let active = crate::ui::engine_is_active_current(&shared);
            let mut states = HashMap::new();
            if active {
                let stale = cached
                    .as_ref()
                    .map(|(t, _, _)| t.elapsed() >= SERVER_ACCESS_CACHE)
                    .unwrap_or(true);
                if stale {
                    let cfg = shared.config();
                    let url = engine::resolve_monitor_url(&cfg, &shared.sudo);
                    let key = engine::resolve_api_key(&cfg, &shared.sudo);
                    cached = Some((Instant::now(), url, key));
                }
                let (url, key) = match &cached {
                    Some((_, url, key)) => (url.clone(), key.clone()),
                    None => unreachable!(),
                };
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_millis(2500))
                    .build()
                    .ok();
                if let Some(client) = client {
                    let mut req = client.get(format!("{}/v1/models", url.trim_end_matches('/')));
                    if !key.is_empty() {
                        req = req.bearer_auth(&key);
                    }
                    if let Ok(resp) = req.send().await {
                        if resp.status() == reqwest::StatusCode::OK {
                            if let Ok(payload) = resp.json::<serde_json::Value>().await {
                                states = engine::parse_server_model_states(&payload);
                            }
                        }
                    }
                }
            }
            match tx.try_send((active, states)) {
                Ok(()) | Err(mpsc::TrySendError::Full(_)) => {}
                Err(mpsc::TrySendError::Disconnected(_)) => break,
            }
            tokio::time::sleep(SERVER_POLL_INTERVAL).await;
        }
    });
    rx
}

/// Table sort state (original: clickable column headers with an arrow).
#[derive(PartialEq, Clone, Copy)]
enum SortCol {
    Name,
    Size,
    Downloads,
    Likes,
    Status,
}

/// Size cell value for the models table: the unit lives in the column header
/// («Размер (ГБ)»), the cell carries the bare number in GiB (user request
/// 27.12.2026: «единицы измерения перенеси в шапку, из колонок убери ГБ»).
fn size_gib_value(bytes: Option<i64>) -> String {
    match bytes {
        Some(b) if b >= 0 => format!("{:.2}", b as f64 / (1024.0 * 1024.0 * 1024.0)),
        _ => "—".to_string(),
    }
}

/// The download/update toolbar button is actionable only when there is
/// something to act on (user request 27.12.2026: «она должна быть
/// недоступная, если обновлений нет»): a catalog row to download, or an
/// installed row with an update available. An installed row inside the
/// search view reads «Installed» and stays disabled.
fn download_button_enabled(
    installed: bool,
    installed_in_search: bool,
    update_available: bool,
) -> bool {
    !installed_in_search && (!installed || update_available)
}

/// Pick the model id to reload after the restart: the first currently-loaded
/// alias from `/v1/models`, else the edited entry's alias (fallback).
fn reload_target_from_loaded(loaded: &[String], fallback: &str) -> String {
    loaded
        .iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.trim())
        .to_string()
}

/// A row of the models table as displayed: an owner group title or a
/// model row (user request 26.12.2026: the Repository column left the table
/// and became group header rows; grouping is per HF owner).
#[derive(PartialEq, Debug)]
enum DispRow {
    Group(String),
    Model(usize),
}

/// Display rows for the models table (user request 26.12.2026, follow-up
/// «эти все модели относятся к одному репозиторию» → решение заказчика:
/// «по владельцу»): ONE group per HF owner (the part before the first `/`
/// of the repository id; empty repositories read `local_group`) with its
/// models below in the given (already sorted) order, plus the
/// display→model and model→display mappings used by selection, context menus
/// and the progress overlay.
fn build_model_display(
    rows: &[ViewRow],
    local_group: &str,
) -> (Vec<DispRow>, Vec<usize>, Vec<usize>) {
    let row_group_key = |r: &ViewRow| -> String {
        let repo = r.repo.trim();
        if repo.is_empty() {
            return local_group.to_string();
        }
        match repo.find('/') {
            Some(i) if i > 0 => repo[..i].to_string(),
            _ => repo.to_string(),
        }
    };
    let mut group_keys: Vec<String> = Vec::new();
    for r in rows {
        let key = row_group_key(r);
        if !group_keys.contains(&key) {
            group_keys.push(key);
        }
    }
    let mut disp_rows: Vec<DispRow> = Vec::new();
    let mut model_to_disp: Vec<usize> = vec![usize::MAX; rows.len()];
    // display index → model index (usize::MAX for group rows).
    let mut disp_to_model: Vec<usize> = Vec::new();
    for key in &group_keys {
        disp_rows.push(DispRow::Group(key.clone()));
        disp_to_model.push(usize::MAX);
        for (mi, r) in rows.iter().enumerate() {
            if &row_group_key(r) == key {
                model_to_disp[mi] = disp_rows.len();
                disp_rows.push(DispRow::Model(mi));
                disp_to_model.push(mi);
            }
        }
    }
    (disp_rows, model_to_disp, disp_to_model)
}

/// Visible grip handle for the model/parameters splitter (user request
/// 26.12.2026: «нарисуй подсказку-хэндл»): a rounded pill with three grip
/// dots centred in the divider — accent-coloured while hovered/dragged,
/// theme border tone at rest.
fn paint_split_grip(ui: &Ui, rect: Rect, active: bool) {
    let center = rect.center();
    let pill = Rect::from_center_size(center, egui::vec2(6.0, 34.0));
    let fill = if active {
        crate::ui::theme::current(ui).tokens.accent.into()
    } else {
        widgets::pane_border_color(ui)
    };
    ui.painter().rect_filled(pill, 3.0, fill);
    let dot_color = widgets::page_fill(ui);
    for dy in [-6.0, 0.0, 6.0] {
        ui.painter()
            .circle_filled(egui::pos2(center.x, center.y + dy), 1.2, dot_color);
    }
}

impl ModelsApp {
    pub(crate) fn new(shared: Shared) -> Self {
        let cfg = shared.config();
        let models_dir = {
            let d = cfg.models_dir.trim();
            if d.is_empty() {
                crate::paths::default_models_dir()
            } else {
                crate::util::expanduser(d)
            }
        };
        let owner = if cfg.hf_owner.trim().is_empty() {
            crate::paths::DEFAULT_HF_OWNER.to_string()
        } else {
            cfg.hf_owner.trim().to_string()
        };
        // Restore the persisted QSplitter sizes (`split_sizes["models_main"]`);
        // fall back to the ~31/69 default ratio.
        let split_frac = {
            let saved = cfg
                .split_sizes
                .get("models_main")
                .cloned()
                .unwrap_or_default();
            if saved.len() >= 2 && saved[0] > 0 && saved[1] > 0 {
                saved[0] as f32 / (saved[0] as f32 + saved[1] as f32)
            } else {
                SPLIT_DEFAULT_FRAC
            }
        };
        let model_ids = engine::basalt_config_model_ids(&cfg, &shared.sudo);
        let server_rx = spawn_server_state_poll(shared.clone());
        let cfg_gen = shared.cfg_generation.load(Ordering::SeqCst);
        let mut app = Self {
            shared,
            models_dir,
            owner,
            scanning: false,
            scan_rx: None,
            local: Vec::new(),
            remote_only: Vec::new(),
            hf_error: String::new(),
            search_query: String::new(),
            repo_filter: String::new(),
            sort_menu_open: false,
            hf_sort: "downloads".to_string(),
            hf_direct_repo: String::new(),
            searching: false,
            search_rx: None,
            search_results: Vec::new(),
            hf_metrics: HashMap::new(),
            downloads: HashMap::new(),
            partials: Vec::new(),
            deleting: false,
            delete_rx: None,
            cfg_gen,
            download_order: Vec::new(),
            worker_epoch: 0,
            worker_seen: HashSet::new(),
            selected: None,
            frame_rows: Vec::new(),
            frame_selected: None,
            view_search: false,
            params_tab: PTab::Overview,
            model_settings: None,
            bench: None,
            bench_for: None,
            restart_rx: None,
            params_for: None,
            params_cache: None,
            sha_rx: None,
            sha_prog_rx: None,
            sha_cancel: None,
            sha_pct: None,
            sha_done_bytes: 0,
            sha_total_bytes: 0,
            sha_base: String::new(),
            sha_busy: false,
            load_rx: None,
            hf_cache: HashMap::new(),
            hf_cache_order: Vec::new(),
            hf_readme: None,
            sort: None,
            sha_done: None,
            meta_filter: String::new(),
            sections_sort: (1, true),
            engine_reg: None,
            hf_loading: None,
            hf_rx: None,
            split_frac,
            split_dirty: false,
            last_split_px: [0, 0],
            main_table: TableState::default().with_key("models.main"),
            sections_table: TableState::default().with_key("models.sections"),
            sections_cursor: None,
            meta_expanded: HashSet::new(),
            meta_filter_applied: String::new(),
            model_ids,
            server_model_states: HashMap::new(),
            server_rx: Some(server_rx),
            should_close: false,
            page_mode: false,
        };
        app.refresh_scan();
        app
    }

    /// Test-only constructor: a bare app for the delete-flow tests (no
    /// scanning, no network, no server poll).
    #[cfg(test)]
    fn test_new(shared: Shared, models_dir: PathBuf) -> Self {
        let cfg_gen = shared.cfg_generation.load(Ordering::SeqCst);
        Self {
            shared,
            models_dir,
            owner: "test".to_string(),
            scanning: false,
            scan_rx: None,
            local: Vec::new(),
            remote_only: Vec::new(),
            hf_error: String::new(),
            search_query: String::new(),
            repo_filter: String::new(),
            sort_menu_open: false,
            hf_sort: "downloads".to_string(),
            hf_direct_repo: String::new(),
            searching: false,
            search_rx: None,
            search_results: Vec::new(),
            hf_metrics: HashMap::new(),
            downloads: HashMap::new(),
            partials: Vec::new(),
            deleting: false,
            delete_rx: None,
            cfg_gen,
            download_order: Vec::new(),
            worker_epoch: 0,
            worker_seen: HashSet::new(),
            selected: None,
            frame_rows: Vec::new(),
            frame_selected: None,
            view_search: false,
            params_tab: PTab::Overview,
            model_settings: None,
            bench: None,
            bench_for: None,
            restart_rx: None,
            params_for: None,
            params_cache: None,
            sha_rx: None,
            sha_prog_rx: None,
            sha_cancel: None,
            sha_pct: None,
            sha_done_bytes: 0,
            sha_total_bytes: 0,
            sha_base: String::new(),
            sha_busy: false,
            load_rx: None,
            hf_cache: HashMap::new(),
            hf_cache_order: Vec::new(),
            hf_readme: None,
            sort: None,
            sha_done: None,
            meta_filter: String::new(),
            sections_sort: (1, true),
            engine_reg: None,
            hf_loading: None,
            hf_rx: None,
            split_frac: SPLIT_DEFAULT_FRAC,
            split_dirty: false,
            last_split_px: [0, 0],
            main_table: TableState::default().with_key("models.main"),
            sections_table: TableState::default().with_key("models.sections"),
            sections_cursor: None,
            meta_expanded: HashSet::new(),
            meta_filter_applied: String::new(),
            model_ids: HashMap::new(),
            server_model_states: HashMap::new(),
            server_rx: None,
            should_close: false,
            page_mode: false,
        }
    }

    /// React to a config change made elsewhere (Settings save, another
    /// process): the models dir or HF owner may have moved — refresh the
    /// cached paths and rescan when they did.
    fn on_config_changed(&mut self) {
        let cfg = self.shared.config();
        let models_dir = {
            let d = cfg.models_dir.trim();
            if d.is_empty() {
                crate::paths::default_models_dir()
            } else {
                crate::util::expanduser(d)
            }
        };
        let owner = if cfg.hf_owner.trim().is_empty() {
            crate::paths::DEFAULT_HF_OWNER.to_string()
        } else {
            cfg.hf_owner.trim().to_string()
        };
        if models_dir != self.models_dir || owner != self.owner {
            self.models_dir = models_dir;
            self.owner = owner;
            self.refresh_scan();
        }
    }

    fn refresh_scan(&mut self) {
        // Local list appears immediately (synchronous scan); the HF check
        // (update detection + catalog remainder) runs in the background.
        self.local = models::scan_local(&self.models_dir);
        self.refresh_partials();
        let cfg = self.shared.config();
        self.model_ids = engine::basalt_config_model_ids(&cfg, &self.shared.sudo);
        self.main_table.refit();
        if self.scanning {
            return;
        }
        self.scanning = true;
        let (tx, rx) = mpsc::channel();
        self.scan_rx = Some(rx);
        let dir = self.models_dir.clone();
        let owner = self.owner.clone();
        let current = self.local.clone();
        let rt = self.shared.rt.clone();
        rt.spawn(async move {
            let result = models::scan_updates(&dir, &owner, &current).await;
            let _ = tx.send(result);
        });
    }

    /// Rescan `.part`/sha-bad files (original `_refresh_partials`).
    fn refresh_partials(&mut self) {
        self.partials = crate::transfer::find_partial_downloads(&self.models_dir);
    }

    /// Clear the search and return to the default repository listing (user
    /// request 26.12.2026): stop the in-flight search, drop results /
    /// direct-repo state and rescan the configured owner's catalog.
    fn clear_search(&mut self) {
        self.searching = false;
        self.search_rx = None;
        self.search_results.clear();
        self.repo_filter.clear();
        self.hf_direct_repo.clear();
        self.hf_error.clear();
        self.view_search = false;
        self.search_query.clear();
        self.refresh_scan();
    }

    fn start_search(&mut self) {
        let raw = self.search_query.trim().to_string();
        if self.searching || raw.is_empty() {
            return;
        }
        self.hf_error.clear();
        self.searching = true;
        let (tx, rx) = mpsc::channel();
        self.search_rx = Some(rx);
        let rt = self.shared.rt.clone();
        // Go Add-model parity: `owner/repo` or a Hugging Face URL opens that
        // repository's file list directly; otherwise run a sorted HF search.
        match models::parse_hf_repo_input(&raw) {
            Some(repo) => {
                self.hf_direct_repo = repo.clone();
                rt.spawn(async move {
                    let result = models::fetch_repo_files(&repo).await.unwrap_or_default();
                    let _ = tx.send(result);
                });
            }
            None => {
                self.hf_direct_repo.clear();
                let sort = self.hf_sort.clone();
                rt.spawn(async move {
                    let result = models::search_sorted(&raw, &sort).await.unwrap_or_default();
                    let _ = tx.send(result);
                });
            }
        }
    }

    fn start_download(&mut self, name: &str, url: &str, oid: &str, size: Option<i64>) {
        if let Some(st) = self.downloads.get(name) {
            if st
                .lock()
                .map(|s| crate::transfer_worker::phase_active(s.phase))
                .unwrap_or(false)
            {
                return;
            }
        }
        // Restarting the same part name must be processed as a new job even
        // if the previous terminal state was already acknowledged.
        self.worker_seen.remove(name);
        let dest = self.models_dir.join(name);
        let keep_prev = self.shared.with_config(|c| c.keep_prev_versions);
        let spec = TransferSpec {
            url: url.to_string(),
            dest,
            expected_oid: oid.to_string(),
            expected_size: size.unwrap_or(0),
            resume: true,
            keep_prev,
        };
        // Downloads live in a separate shared worker process (`transfer_worker`),
        // not in this window's runtime: closing Models must not kill them.
        let _ = crate::transfer_worker::submit(name, spec);
    }

    /// Cancel one or more running downloads via the shared worker.
    fn cancel_downloads(&mut self, names: &[String]) {
        for n in names {
            let _ = crate::transfer_worker::cancel(n);
        }
    }

    /// Reconcile the UI's transfer map with the worker's published snapshot:
    /// active jobs are created/updated (also after reopening Models), terminal
    /// jobs trigger a partial refresh once, and stale snapshots from a crashed
    /// worker never leave a ghost download row.
    fn sync_worker(&mut self) {
        let Some(snap) = crate::transfer_worker::read_snapshot() else {
            return;
        };
        self.apply_worker_snapshot(&snap);
    }

    fn apply_worker_snapshot(&mut self, snap: &crate::transfer_worker::WorkerSnapshot) {
        let alive = crate::transfer_worker::snapshot_alive(snap);
        let new_epoch = snap.epoch != self.worker_epoch;
        if new_epoch {
            self.worker_epoch = snap.epoch;
            self.worker_seen.clear();
        }
        let mut present: HashSet<String> = HashSet::new();
        let mut refreshed = false;
        for job in &snap.jobs {
            let name = job.name.clone();
            if crate::transfer_worker::phase_active(job.state.phase) {
                if !alive {
                    // Worker died/crashed mid-transfer: the `.part` file stays
                    // resumable; drop the ghost row and refresh partials.
                    if self.downloads.remove(&name).is_some() {
                        self.download_order.retain(|n| n != &name);
                        refreshed = true;
                    }
                    continue;
                }
                present.insert(name.clone());
                if let Some(cur) = self.downloads.get(&name) {
                    if let Ok(mut st) = cur.lock() {
                        *st = job.state.clone();
                    }
                } else {
                    self.downloads
                        .insert(name.clone(), Arc::new(Mutex::new(job.state.clone())));
                    if !self.download_order.contains(&name) {
                        self.download_order.push(name);
                    }
                }
            } else if self.worker_seen.insert(name.clone()) {
                if let Some(cur) = self.downloads.get(&name) {
                    if let Ok(mut st) = cur.lock() {
                        *st = job.state.clone();
                    }
                    self.downloads.remove(&name);
                    self.download_order.retain(|n| n != &name);
                    refreshed = true;
                }
            }
        }
        if new_epoch {
            // A fresh worker session owns the live set; drop entries from the
            // previous generation that no longer exist.
            let stale: Vec<String> = self
                .download_order
                .iter()
                .filter(|n| !present.contains(*n))
                .cloned()
                .collect();
            for n in stale {
                if self.downloads.remove(&n).is_some() {
                    self.download_order.retain(|x| x != &n);
                    refreshed = true;
                }
            }
        }
        if refreshed {
            self.refresh_partials();
        }
    }

    /// `.part` file path of a download (original `.{name}.part` in models dir).
    fn part_path_for(&self, name: &str) -> PathBuf {
        self.models_dir.join(format!(".{name}.part"))
    }

    /// HF metadata sidecar of a model file (original
    /// `.cache/huggingface/download/{name}.metadata`).
    fn meta_path_for(&self, name: &str) -> PathBuf {
        self.models_dir
            .join(".cache")
            .join("huggingface")
            .join("download")
            .join(format!("{name}.metadata"))
    }

    /// Partial/corrupt bytes on disk for a transfer name (original
    /// `_partials.get(n) or _partials_bad.get(n)` — truthy when nonzero).
    fn partial_bytes_for(&self, name: &str) -> u64 {
        self.partials
            .iter()
            .filter(|p| p.name == name)
            .map(|p| p.size)
            .sum()
    }

    /// Delete button/menu enable condition (original
    /// `(installed or partial_del or has_files) and not sel_downloading`):
    /// a row with partial bytes and no active download is deletable even
    /// when the model is not installed.
    fn delete_enabled_for(&self, r: &ViewRow, sel_downloading: bool) -> bool {
        let names: Vec<String> = if r.parts.is_empty() {
            vec![r.name.clone()]
        } else {
            r.parts.iter().map(|p| p.name.clone()).collect()
        };
        let partial_del = names.iter().any(|n| self.partial_bytes_for(n) > 0);
        (r.local || partial_del) && !sel_downloading
    }

    /// Queue the delete confirmation for a row (original
    /// `delete_selected_model`): not-installed rows ask about the `.part`
    /// file only; installed rows ask about the model, then (when hidden
    /// previous versions exist) about those too.
    /// Queue the delete confirmation for a row (original
    /// `delete_selected_model`): the questions open as prompt-dialog windows
    /// from a worker thread (the UI loop stays free to draw them); the thread
    /// runs the second confirm (hidden previous versions), the file deletion
    /// and the engine-config unregister, then reports back for a rescan.
    fn request_delete(&mut self, r: &ViewRow) {
        if self.deleting {
            return;
        }
        // Names the row's partials are keyed by (original `_row_transfer_names`).
        let names: Vec<String> = if r.parts.is_empty() {
            vec![r.name.clone()]
        } else {
            r.parts.iter().map(|p| p.name.clone()).collect()
        };
        if !r.local {
            // Not installed: only a `.part`/sha-bad file with bytes can be
            // deleted (original early return otherwise).
            let name = r.name.clone();
            let part_path = self.part_path_for(&name);
            let bytes = self.partial_bytes_for(&name);
            if bytes == 0 || !part_path.is_file() {
                return;
            }
            let bad = self.partials.iter().any(|p| p.name == name && p.bad);
            self.spawn_delete_worker(
                PendingDelete::Partial { part_path },
                partial_delete_text(&name, bytes, bad),
                false,
            );
            return;
        }
        // Installed row: every part file + its metadata sidecar + partials;
        // the hidden previous versions are globbed on the worker thread
        // (original globs them after the first question).
        let mut file_paths: Vec<PathBuf> = Vec::new();
        let mut meta_paths: Vec<PathBuf> = Vec::new();
        for p in &r.parts {
            file_paths.push(self.models_dir.join(&p.name));
            meta_paths.push(self.meta_path_for(&p.name));
        }
        let mut leftover: u64 = 0;
        let mut part_paths: Vec<PathBuf> = Vec::new();
        for n in &names {
            leftover += self.partial_bytes_for(n);
            let pp = self.part_path_for(n);
            if pp.is_file() {
                part_paths.push(pp);
            }
        }
        let (first_text, unregister) = if r.parts.len() > 1 {
            // Pack (original `_delete_pack_row`): unregister under part 1.
            let total: i64 = file_paths
                .iter()
                .filter_map(|p| std::fs::metadata(p).ok())
                .map(|m| m.len() as i64)
                .sum();
            (
                pack_delete_text(&r.base, r.parts.len(), total, leftover),
                Some(self.models_dir.join(format!("{}-01.basalt", r.base))),
            )
        } else {
            (
                single_delete_text(&r.name, &r.path, leftover),
                Some(r.path.clone()),
            )
        };
        self.spawn_delete_worker(
            PendingDelete::Files {
                file_paths,
                meta_paths,
                part_paths,
                prev_files: Vec::new(),
                unregister,
            },
            first_text,
            true,
        );
    }

    /// Spawn the delete worker thread (confirm → delete → unregister) and keep
    /// its result channel for the render tick; `deleting` guards a second run.
    fn spawn_delete_worker(&mut self, pending: PendingDelete, first_text: String, installed: bool) {
        self.deleting = true;
        let (tx, rx) = mpsc::channel::<bool>();
        self.delete_rx = Some(rx);
        let sh = self.shared.clone();
        std::thread::spawn(move || {
            let title = i18n::tr("Delete Selected");
            if !crate::ui::install::ask_question(&sh, &title, &first_text, false) {
                let _ = tx.send(false);
                return;
            }
            let mut pending = pending;
            if installed {
                let prev = prev_version_files(match &pending {
                    PendingDelete::Files { file_paths, .. } => file_paths.as_slice(),
                    PendingDelete::Partial { .. } => &[],
                });
                if !prev.is_empty()
                    && !crate::ui::install::ask_question(
                        &sh,
                        &title,
                        &prev_versions_text(prev.len()),
                        false,
                    )
                {
                    let _ = tx.send(false);
                    return;
                }
                if let PendingDelete::Files { prev_files, .. } = &mut pending {
                    *prev_files = prev;
                }
            }
            if let Err(e) = execute_pending_delete(&pending) {
                crate::ui::install::message_box(
                    &sh,
                    crate::ui::MessageLevel::Critical,
                    &i18n::tr("Error"),
                    &e,
                );
                let _ = tx.send(false);
                return;
            }
            let unregister = match &pending {
                PendingDelete::Files { unregister, .. } => unregister.clone(),
                PendingDelete::Partial { .. } => None,
            };
            if let Some(path) = unregister {
                if let Err(e) = unregister_deleted_model(&sh, &path) {
                    crate::ui::install::message_box(
                        &sh,
                        crate::ui::MessageLevel::Warning,
                        &i18n::tr("Models Manager"),
                        &i18n::tr_f(
                            "Model deleted, but its entry could not be removed from the engine config: {err}",
                            &[("err", &e)],
                        ),
                    );
                }
            }
            let _ = tx.send(true);
        });
    }

    fn poll_results(&mut self) {
        // Drain the latest `/v1/models` snapshot (engine active + states).
        // Inactive engine ticks carry an empty state map, clearing highlights
        // exactly like the original's `apply_server_states({})`.
        if let Some(rx) = &self.server_rx {
            loop {
                match rx.try_recv() {
                    Ok((_active, states)) => {
                        // Feed the tray animation/tooltip (loading/unloading and
                        // loaded-model lines) even while this dialog is open.
                        super::apply_server_model_states(&self.shared, &states);
                        self.server_model_states = states;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.server_rx = None;
                        break;
                    }
                }
            }
        }
        if let Some(rx) = &self.restart_rx {
            match rx.try_recv() {
                Ok(res) => {
                    self.restart_rx = None;
                    if let Some(tab) = self.model_settings.as_mut() {
                        tab.set_restart_busy(false);
                        if res.is_ok() {
                            tab.note_restart_finished();
                        }
                    }
                    if let Err(e) = res {
                        if !e.trim().is_empty() {
                            let service = self.shared.with_config(|c| c.service.clone());
                            crate::notify::notify(&service, &e);
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.restart_rx = None;
                    if let Some(tab) = self.model_settings.as_mut() {
                        tab.set_restart_busy(false);
                    }
                }
            }
        }
        if let Some(rx) = &self.scan_rx {
            if let Ok(result) = rx.try_recv() {
                self.local = result.local;
                self.remote_only = result.remote_only;
                // Repo popularity metrics feed the downloads/likes columns.
                for (repo, m) in result.metrics {
                    self.hf_metrics.insert(repo, m);
                }
                // Refit only in the default repository view: refitting while
                // the search view is up would stretch columns to the search
                // result values (user request 26.12.2026: «при поиске не надо
                // растягивать поля под размер значений»).
                if !self.view_search {
                    self.main_table.refit();
                }
                if !result.hf_error.is_empty() {
                    let title = self.shared.with_config(|c| c.service.clone());
                    crate::notify::notify(
                        &title,
                        &i18n::tr_f(
                            "Failed to check models: {err}",
                            &[("err", result.hf_error.as_str())],
                        ),
                    );
                }
                self.hf_error = result.hf_error;
                self.scanning = false;
                self.scan_rx = None;
            }
        }
        if let Some(rx) = &self.hf_rx {
            if let Ok((repo, mut info)) = rx.try_recv() {
                // Metadata stays in the (LRU-capped) cache; the model card
                // goes to the single selected-repo slot, normalised once
                // (CR stripped, ellipsis baked in) so rendering never copies
                // or re-normalises it per frame.
                let readme = std::mem::take(&mut info.readme);
                let truncated = info.readme_truncated;
                info.readme = String::new();
                info.readme_truncated = false;
                self.hf_cache.insert(repo.clone(), info);
                self.hf_cache_order.push(repo.clone());
                while self.hf_cache_order.len() > HF_CACHE_MAX {
                    if let Some(old) = self.hf_cache_order.first().cloned() {
                        self.hf_cache_order.remove(0);
                        self.hf_cache.remove(&old);
                    }
                }
                let mut norm = readme.replace("\r\n", "\n").replace('\r', "\n");
                if truncated && !norm.is_empty() {
                    norm.push('…');
                }
                self.hf_readme = Some(HfReadme { repo, norm });
                self.hf_loading = None;
                self.hf_rx = None;
            }
        }
        // Drain the progress channel fully each frame: the worker emits one
        // message per 1 MiB chunk (thousands per job) and a single recv per
        // frame made the displayed percentage lag the real progress by
        // orders of magnitude (user: bar stalls at 3-4% then jumps to done).
        if let Some(rx) = &self.sha_prog_rx {
            while let Ok((done, total, pct)) = rx.try_recv() {
                self.sha_done_bytes = done;
                self.sha_total_bytes = total;
                self.sha_pct = Some(pct);
            }
        }
        if let Some(rx) = &self.sha_rx {
            let mut final_msg = None;
            while let Ok((base, out, cancelled, _done, _total)) = rx.try_recv() {
                final_msg = Some((base, out, cancelled));
            }
            if let Some((base, out, cancelled)) = final_msg {
                self.sha_busy = false;
                self.sha_pct = None;
                self.sha_cancel = None;
                if !cancelled {
                    self.sha_done = Some((base, out));
                }
                self.sha_rx = None;
            }
        }
        // Reconcile transfer rows with the shared download worker snapshot.
        self.sync_worker();
        if let Some(rx) = &self.load_rx {
            if let Ok((name, ok)) = rx.try_recv() {
                self.load_rx = None;
                // Success stays silent (the button/state reflect it); a
                // failure must not vanish — notify like the original does
                // for engine errors.
                if !ok {
                    let service = self.shared.with_config(|c| c.service.clone());
                    crate::notify::notify(
                        &service,
                        &i18n::tr_f("Failed to load into engine: {name}", &[("name", &name)]),
                    );
                }
            }
        }
        if let Some(rx) = &self.search_rx {
            if let Ok(results) = rx.try_recv() {
                let title = self.shared.with_config(|c| c.service.clone());
                crate::notify::notify(
                    &title,
                    &i18n::tr_f(
                        "Hugging Face search: {count} file(s) found",
                        &[("count", &results.len().to_string())],
                    ),
                );
                self.view_search = !results.is_empty() || !self.hf_direct_repo.is_empty();
                let metrics: Vec<(String, (i64, i64))> = results
                    .iter()
                    .map(|r| (r.repo.clone(), (r.downloads, r.likes)))
                    .collect();
                self.search_results = results;
                for (repo, m) in metrics {
                    self.hf_metrics.insert(repo, m);
                }
                // No refit here: the table keeps the column widths it had
                // before the search instead of stretching them to the
                // result values (user request 26.12.2026).
                self.searching = false;
                self.search_rx = None;
            }
        }
    }
}

/// Resolve one row's raw server state (original `_row_server_state`): map the
/// config file name through the engine model ids; when there is exactly one
/// state and exactly one local model file, fall back to that sole state.
fn lookup_server_state(
    states: &HashMap<String, String>,
    model_ids: &HashMap<String, String>,
    cfg_name: &str,
    local_count: usize,
) -> String {
    let id = model_ids
        .get(cfg_name)
        .map(String::as_str)
        .unwrap_or(cfg_name);
    let mut state = states.get(id).cloned().unwrap_or_default();
    if state.is_empty() && states.len() == 1 && local_count == 1 {
        if let Some(sole) = states.values().next() {
            state = sole.clone();
        }
    }
    state
}

/// Original `_row_is_loaded` predicate: uninstalled rows never count, an
/// installed row is loaded when its normalized state is loaded/ready/running.
fn row_loaded_flag(installed: bool, state: &str) -> bool {
    installed && engine::is_loaded_server_state(state)
}

/// Whether a raw server state means the engine is loading/unloading the
/// model (original `_sync_row_animation`: those rows get the walking sweep —
/// same animation as the download rows, user request 22.12.2026).
fn row_animating_flag(raw_state: &str) -> bool {
    let norm = engine::normalize_server_state(raw_state);
    matches!(norm.as_str(), "loading" | "unloading")
}

impl ModelsApp {
    /// Raw server state for one row (original `_row_server_state`).
    fn row_server_state(&self, row: &ViewRow) -> String {
        lookup_server_state(
            &self.server_model_states,
            &self.model_ids,
            &row.config_name(),
            self.local.len(),
        )
    }

    /// Whether a row is installed and its state is loaded/ready/running
    /// (original `_row_is_loaded`).
    fn row_is_loaded(&self, row: &ViewRow) -> bool {
        row_loaded_flag(row.local, &self.row_server_state(row))
    }

    /// The table's row list: local packs (parts merged) plus catalog files
    /// that are not installed yet; HF search results replace it once a search
    /// returned (original: installed rows first, then "He установлена").
    fn view_rows(&self) -> Vec<ViewRow> {
        if self.view_search {
            // Client-side re-sorting (user request 26.12.2026: switching
            // Popular/Newest must NOT re-read the repository): the HF
            // metrics live on the fetched results, so the order follows the
            // selected key without any network call. Stable sort keeps the
            // server order for ties.
            let mut results = self.search_results.clone();
            if self.hf_sort == "lastModified" {
                results.sort_by(|a, b| b.last_modified.cmp(&a.last_modified));
            } else {
                results.sort_by(|a, b| b.downloads.cmp(&a.downloads));
            }
            let mut rows: Vec<ViewRow> = results
                .iter()
                .map(|m| {
                    // Installed files show as Installed in search results
                    // (Go HF tab parity); local_size and path come from the
                    // matching local model.
                    let installed = self
                        .local
                        .iter()
                        .find(|l| l.name.eq_ignore_ascii_case(&m.name));
                    ViewRow {
                        name: m.name.clone(),
                        base: base_pack_name(&m.name),
                        repo: m.repo.clone(),
                        local: installed.is_some(),
                        url: m.download_url.clone(),
                        oid: m.oid.clone(),
                        parts: vec![],
                        local_size: installed.map(|l| l.local_size),
                        remote_size: m.size,
                        mtime: String::new(),
                        status: installed.map(|_| i18n::tr("Installed")),
                        path: installed.map(|l| l.path.clone()).unwrap_or_default(),
                        official: m.official,
                    }
                })
                .collect();
            // Name filter (user request 26.12.2026): hide rows whose name /
            // pack base does not contain the filter substring.
            let filt = self.repo_filter.trim().to_lowercase();
            if !filt.is_empty() {
                rows.retain(|r| {
                    r.name.to_lowercase().contains(&filt) || r.base.to_lowercase().contains(&filt)
                });
            }
            self.sort_rows(&mut rows);
            return rows;
        }
        // Group local files by pack base (multi-part packs merge into one row).
        let mut groups: Vec<(String, Vec<&crate::models::LocalModel>)> = Vec::new();
        for m in &self.local {
            let base = base_pack_name(&m.name);
            match groups.iter_mut().find(|(b, _)| *b == base) {
                Some((_, v)) => v.push(m),
                None => groups.push((base, vec![m])),
            }
        }
        let mut rows: Vec<ViewRow> = Vec::new();
        for (base, mut parts) in groups {
            parts.sort_by(|a, b| a.name.cmp(&b.name));
            let n = parts.len();
            let name = if n > 1 {
                format!("{} ({})", base, i18n::tr_n("{count} parts", n as i64, &[]))
            } else {
                parts[0].name.clone()
            };
            let repo = parts
                .iter()
                .map(|m| m.repo.clone())
                .find(|r| !r.is_empty())
                .unwrap_or_default();
            let local_size: i64 = parts.iter().map(|m| m.local_size).sum();
            let remote_size: Option<i64> = {
                let sizes: Vec<i64> = parts.iter().filter_map(|m| m.remote_size).collect();
                if sizes.len() == parts.len() && !sizes.is_empty() {
                    Some(sizes.iter().sum())
                } else {
                    None
                }
            };
            let has_update = parts.iter().any(|m| m.has_update);
            let not_on_hf = parts.iter().all(|m| m.status == "not_on_hf");
            let status = Some(if has_update {
                i18n::tr("Update available")
            } else if not_on_hf {
                i18n::tr("Not on HF")
            } else {
                i18n::tr("Up to date")
            });
            let pi: Vec<PartInfo> = parts
                .iter()
                .map(|m| PartInfo {
                    name: m.name.clone(),
                    oid: m.oid.clone(),
                    url: m.download_url.clone(),
                    size: m.remote_size,
                })
                .collect();
            rows.push(ViewRow {
                name,
                base: base.clone(),
                repo: repo.clone(),
                local: true,
                url: parts
                    .iter()
                    .map(|m| m.download_url.clone())
                    .find(|u| !u.is_empty())
                    .unwrap_or_default(),
                oid: pi.first().map(|p| p.oid.clone()).unwrap_or_default(),
                parts: pi,
                local_size: Some(local_size),
                remote_size,
                mtime: parts
                    .iter()
                    .map(|m| m.mtime.clone())
                    .filter(|t| !t.is_empty())
                    .last()
                    .unwrap_or_default(),
                status,
                path: self
                    .models_dir
                    .join(parts.first().map(|m| m.name.clone()).unwrap_or_default()),
                official: repo.is_empty() || repo.starts_with(&format!("{}/", self.owner)),
            });
        }
        // Catalog files that are not installed yet.
        let mut remote: Vec<ViewRow> = self
            .remote_only
            .iter()
            .map(|m| ViewRow {
                name: m.name.clone(),
                base: base_pack_name(&m.name),
                repo: m.repo.clone(),
                local: false,
                url: m.download_url.clone(),
                oid: m.oid.clone(),
                parts: vec![],
                local_size: None,
                remote_size: m.size,
                mtime: String::new(),
                status: Some(i18n::tr("Not installed")),
                path: PathBuf::new(),
                official: m.official,
            })
            .collect();
        remote.sort_by(|a, b| a.name.cmp(&b.name));
        rows.append(&mut remote);
        // Orphan partials (original `_rebuild_rows`: a `.part`/sha-bad file
        // without a catalog or local entry still gets a row so its status
        // stays visible and resumable).
        let mut known_names: HashSet<String> = rows
            .iter()
            .flat_map(|r| {
                let mut v = vec![r.name.clone(), r.base.clone()];
                v.extend(r.parts.iter().map(|p| p.name.clone()));
                v
            })
            .collect();
        for p in &self.partials {
            if known_names.contains(&p.name) {
                continue;
            }
            known_names.insert(p.name.clone());
            rows.push(ViewRow {
                name: p.name.clone(),
                base: base_pack_name(&p.name),
                repo: p.repo.clone(),
                local: false,
                url: p.url.clone(),
                oid: p.oid.clone(),
                parts: vec![PartInfo {
                    name: p.name.clone(),
                    oid: p.oid.clone(),
                    url: p.url.clone(),
                    size: None,
                }],
                local_size: None,
                remote_size: None,
                mtime: String::new(),
                status: None,
                path: self.models_dir.join(&p.name),
                official: false,
            });
        }
        self.sort_rows(&mut rows);
        rows
    }

    fn sort_rows(&self, rows: &mut Vec<ViewRow>) {
        let Some((col, asc)) = self.sort else { return };
        let key = |r: &ViewRow| -> String {
            match col {
                SortCol::Name => r.name.to_lowercase(),
                SortCol::Size => format!("{:020}", r.local_size.or(r.remote_size).unwrap_or(0)),
                SortCol::Downloads | SortCol::Likes => {
                    let slot = if col == SortCol::Downloads { 0 } else { 1 };
                    format!(
                        "{:020}",
                        self.hf_metrics
                            .get(&r.repo)
                            .map(|m| if slot == 0 { m.0 } else { m.1 })
                            .unwrap_or(-1)
                    )
                }
                SortCol::Status => r.status.clone().unwrap_or_default(),
            }
        };
        rows.sort_by(|a, b| {
            let (ka, kb) = (key(a), key(b));
            if asc { ka.cmp(&kb) } else { kb.cmp(&ka) }
        });
    }

    /// Render the dialog into `ui` (host viewport). The unified main window
    /// does not call this method: it drives [`Self::prepare_page`],
    /// [`Self::render_page_toolbar`] and [`Self::render_page_body`] through
    /// its single page menu, while standalone dialog hosts keep their own
    /// toolbar panel around the same phases.
    pub fn render(&mut self, ui: &mut Ui) {
        // Escape closes the dialog (Qt QDialog reject parity); when hosted
        // as a page of the main window it does nothing.
        if !self.page_mode && super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }
        self.prepare_page(ui.ctx());

        // Unified top toolbar (user request 26.12.2026): the former bottom
        // action rows of both panes live here — one panel across the whole
        // page, big SVG icon + caption per action. With the Benchmark data
        // tab active this exact panel is replaced by the Benchmark menu.
        let bar = egui::Panel::top("models_toolbar")
            .show_separator_line(false)
            .frame(widgets::toolbar_frame(ui));
        bar.show(ui, |ui| self.render_page_toolbar(ui));
        self.render_page_body(ui);
    }

    /// Phase 1 of the unified page contract: drain workers, refresh the row
    /// snapshot and keep the selected tab valid BEFORE the menu is painted.
    pub(crate) fn prepare_page(&mut self, ctx: &egui::Context) -> bool {
        // Delete worker result: rescan the table when the deletion reached
        // the reload step (the worker shows its own error/warn boxes).
        if let Some(rx) = &self.delete_rx {
            let mut reload = false;
            let mut done = false;
            while let Ok(v) = rx.try_recv() {
                done = true;
                reload |= v;
            }
            if done {
                self.delete_rx = None;
                self.deleting = false;
                if reload {
                    self.refresh_scan();
                }
            }
        }

        self.poll_results();
        // Config generation hook (user request 22.12.2026): settings saved
        // in another window/process take effect immediately — rescan when
        // the models dir or HF owner changed.
        let cfg_gen_now = self.shared.cfg_generation.load(Ordering::SeqCst);
        if cfg_gen_now != self.cfg_gen {
            self.cfg_gen = cfg_gen_now;
            self.on_config_changed();
        }
        // Wake periodically to drain `/v1/models` states changed while idle
        // (1 s heartbeat: a full Models pass at 2 fps kept ~54% CPU in idle,
        // user report 22.12.2026; row-state freshness of ≤1 s is fine).
        ctx.request_repaint_after(Duration::from_millis(1000));
        // Repaint while any download is active; the tray host separately polls
        // the worker snapshot (`transfer_worker::poll_host`), so tooltip and
        // animation survive closing this window.
        let any_active = self.download_order.iter().any(|name| {
            self.downloads
                .get(name)
                .and_then(|st| st.lock().ok().map(|s| s.phase))
                .map(crate::transfer_worker::phase_active)
                .unwrap_or(false)
        });
        // Engine loading/unloading rows animate with the walking sweep like
        // the download rows (original `_sync_row_animation`, user request
        // 22.12.2026) — keep the 60 ms ticks alive while any row animates.
        let any_loading_row = self
            .server_model_states
            .values()
            .any(|v| row_animating_flag(v));
        if any_active || self.sha_busy || any_loading_row {
            // Row sweep animation (original `_on_anim_tick`: 60 ms ticks).
            ctx.request_repaint_after(Duration::from_millis(60));
        }
        if any_active
            || self.searching
            || self.scanning
            || self.sha_busy
            || any_loading_row
            || self.hf_loading.is_some()
        {
            // Bounded tick, not a bare `request_repaint()`: a stuck flag must
            // never turn the window into a max-FPS repaint loop (the 60 ms
            // sweep tick above keeps animations smooth either way).
            ctx.request_repaint_after(Duration::from_millis(60));
        }

        self.frame_rows = self.view_rows();
        if let Some(i) = self.selected {
            if i >= self.frame_rows.len() {
                self.selected = None;
            }
        }
        self.frame_selected = self.selected.and_then(|i| self.frame_rows.get(i).cloned());
        // Keep the selected tab valid before the top toolbar decides which
        // menu to paint. The Benchmark tab owns the whole top bar when it is
        // selected (user request 31.12.2026: «меню должно сверху и заменяться
        // на меню из бенчмарка»).
        if let Some(row) = self.frame_selected.clone() {
            self.normalize_params_tab(Some(&row));
        }
        let bench_toolbar_active = self
            .frame_selected
            .as_ref()
            .map(|r| r.local && self.params_tab == PTab::Bench)
            .unwrap_or(false);
        if bench_toolbar_active {
            if let Some(row) = self.frame_selected.clone() {
                self.ensure_bench_for_row(&row);
            }
        }
        false
    }

    /// Phase 2: menu CONTENT only. The caller owns the toolbar panel/frame.
    pub(crate) fn render_page_toolbar(&mut self, ui: &mut Ui) {
        let sel = self.frame_selected.clone();
        let bench_toolbar_active = sel
            .as_ref()
            .map(|r| r.local && self.params_tab == PTab::Bench)
            .unwrap_or(false);
        if bench_toolbar_active {
            if let Some(bench) = self.bench.as_mut() {
                bench.render_embedded_toolbar(ui);
            }
            return;
        }
        let flags = self.render_top_toolbar(ui, sel.as_ref());
        self.handle_toolbar_flags(&flags, sel.as_ref());
    }

    /// Phase 3: the two-pane body. It uses the snapshot prepared before the
    /// menu, exactly like the previous single `render` pass.
    pub(crate) fn render_page_body(&mut self, ui: &mut Ui) {
        let rows = std::mem::take(&mut self.frame_rows);
        let sel = self.frame_selected.clone();
        // --- two-pane horizontal splitter (original QSplitter: stable pane
        // widths from `split_sizes["models_main"]` or the ~31/69 default;
        // children never collapse; content cannot resize the splitter) ---
        // Transparent, margin-free panels (user request 26.12.2026): the
        // data area must not carry its own `panel_fill` backing rectangle.
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let avail = ui.available_rect_before_wrap();
            let usable = (avail.width() - SPLIT_HANDLE_W).max(1.0);
            let min_frac = (SPLIT_MIN_SIDE / usable).min(0.45);
            let frac = self.split_frac.clamp(min_frac, 1.0 - min_frac);
            self.split_frac = frac;
            let left_w = (usable * frac).round();
            let right_w = usable - left_w;
            self.last_split_px = [
                left_w.max(1.0).round() as u32,
                right_w.max(1.0).round() as u32,
            ];
            let sep_rect = egui::Rect::from_min_size(
                egui::pos2(avail.min.x + left_w, avail.min.y),
                egui::vec2(SPLIT_HANDLE_W, avail.height()),
            );
            let left_rect =
                egui::Rect::from_min_size(avail.min, egui::vec2(left_w, avail.height()));
            let right_rect = egui::Rect::from_min_size(
                egui::pos2(avail.min.x + left_w + SPLIT_HANDLE_W, avail.min.y),
                egui::vec2(right_w, avail.height()),
            );
            let pane_layout = egui::Layout::top_down(egui::Align::Min);

            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(left_rect)
                    .layout(pane_layout),
                |ui| {
                    ui.set_clip_rect(left_rect);
                    self.ui_left_pane(ui, &rows, sel.as_ref());
                },
            );

            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(right_rect)
                    .layout(pane_layout),
                |ui| {
                    ui.set_clip_rect(right_rect);
                    self.ui_right_pane(ui, sel.as_ref());
                },
            );

            // Splitter handle LAST: registered after both panes so no widget
            // inside them steals the hover/drag (egui hit-tests the latest
            // overlapping widget first), and painted on top with a visible
            // grip (user request 26.12.2026: «нарисуй подсказку-хэндл»).
            let handle_id = ui.scope_id().with("models_split_handle");
            let sep_resp = ui.interact(sep_rect, handle_id, egui::Sense::click_and_drag());
            if sep_resp.dragged() {
                if let Some(px) = ui.input(|i| i.pointer.interact_pos().map(|p| p.x)) {
                    let wanted = px - avail.min.x - SPLIT_HANDLE_W / 2.0;
                    let lo = usable * min_frac;
                    let hi = usable * (1.0 - min_frac);
                    let new_left = wanted.clamp(lo, hi).round();
                    let new_frac = new_left / usable;
                    self.split_frac = new_frac;
                    self.last_split_px = [
                        new_left.max(1.0) as u32,
                        (usable - new_left).max(1.0) as u32,
                    ];
                    self.split_dirty = true;
                    ui.ctx().request_repaint();
                }
            }
            if sep_resp.drag_stopped() && self.split_dirty {
                self.persist_split();
            }
            let hovered = sep_resp.hovered() || sep_resp.dragged();
            if hovered {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            paint_split_grip(ui, sep_rect, hovered || sep_resp.dragged());
        });
        self.frame_rows = rows;

        // Data refresh in progress: the waiting cursor replaces the inline
        // toolbar spinner (user request 26.12.2026: «это что за значок
        // появляется при обновлении, его там не должно быть… когда данные
        // обновляются, сделай указатель мыши который ожидает»). Set after
        // every widget so hover cursors cannot override it.
        if self.scanning || self.searching {
            // `Progress` = classic arrow pointer + busy ring; KDE's `Wait`
            // shape is a big arrowless two-colour spinner (user clarified
            // 26.12.2026: «надо не KDE Wait — классический wait-курсор,
            // указатель с wait»).
            ui.ctx().set_cursor_icon(egui::CursorIcon::Progress);
        }
    }

    /// Persist the current splitter widths (`split_sizes["models_main"]`),
    /// mirroring the original `_save_split_sizes`.
    fn persist_split(&mut self) {
        if self.last_split_px[0] == 0 || self.last_split_px[1] == 0 {
            return;
        }
        {
            let mut cfg = self.shared.cfg.lock().unwrap();
            cfg.split_sizes
                .insert("models_main".to_string(), self.last_split_px.to_vec());
        }
        self.shared.save_config();
        self.split_dirty = false;
    }
}

/// Actions requested by the unified top toolbar in one pass.
#[derive(Default)]
struct ToolFlags {
    refresh: bool,
    update: bool,
    delete: bool,
    stop: bool,
    search: bool,
    search_enter: bool,
    clear_search: bool,
    load: bool,
    sha: bool,
    sha_cancel: bool,
    torrents: bool,
}

/// Glyph string of [`ModelsApp::engine_btn_state`] → toolbar vector icon.
fn tool_icon(glyph: &str) -> VectorIcon {
    match glyph {
        // Unload: outlined up-triangle over a bar (the old eject glyph).
        "upload" => VectorIcon::TriangleUp,
        // Load: its vertical mirror (user request 26.12.2026: «используй
        // треугольные» — one style family for the pair).
        _ => VectorIcon::TriangleDown,
    }
}

impl ModelsApp {
    /// One top toolbar across the page (user request 26.12.2026): table
    /// actions + HF search on the left, model actions on the right; the
    /// row wraps instead of clipping on narrow windows.
    fn render_top_toolbar(&mut self, ui: &mut Ui, sel: Option<&ViewRow>) -> ToolFlags {
        let mut f = ToolFlags::default();
        // Precomputed outside the closure: the row only mutates the search
        // field; every other flag derives from immutable state.
        let sel_downloading = sel
            .map(|r| {
                self.downloads.contains_key(&r.name)
                    || r.parts.iter().any(|p| self.downloads.contains_key(&p.name))
            })
            .unwrap_or(false);
        let sel_installed_search = self.view_search && sel.map(|r| r.local).unwrap_or(false);
        // An installed row has something to update only when the scan found
        // an update (user request 27.12.2026: «она должна быть недоступная,
        // если обновлений нет»).
        let upd_key = i18n::tr("Update available");
        let sel_update = sel
            .map(|r| r.status.as_deref() == Some(upd_key.as_str()))
            .unwrap_or(false);
        let download_enabled = sel.is_some()
            && download_button_enabled(
                sel.map(|r| r.local).unwrap_or(false),
                sel_installed_search,
                sel_update,
            );
        let download_label = if sel_installed_search {
            i18n::tr("Installed")
        } else {
            i18n::tr(if sel.map(|r| r.local).unwrap_or(false) {
                "Update Selected"
            } else {
                "Download Model"
            })
        };
        // Original delete enable: `(installed or partial_del or has_files)
        // and not sel_downloading`.
        let delete_enabled = sel
            .map(|r| self.delete_enabled_for(r, sel_downloading) && !self.deleting)
            .unwrap_or(false);
        let local_sel = sel.map(|r| r.local).unwrap_or(false);
        // Original `_apply_model_action_state`: the load button mirrors the
        // selected model's load state (label, eject/run glyph, enabled).
        let (btn_label, btn_glyph, btn_enabled, btn_tip) = sel
            .map(|r| {
                let (label, glyph, enabled) = Self::engine_btn_state(
                    self.row_is_loaded(r),
                    &self.row_server_state(r),
                    r.local,
                );
                let tip = if self.row_is_loaded(r) {
                    i18n::tr("Remove the selected model from the engine's memory")
                } else {
                    i18n::tr("Start the selected model in the running engine's memory")
                };
                (label, glyph, enabled, tip)
            })
            .unwrap_or((
                "Load into Engine",
                "start",
                false,
                i18n::tr("Start the selected model in the running engine's memory"),
            ));
        let sha_busy = self.sha_busy;
        let can_cancel = self
            .sha_cancel
            .as_ref()
            .map(|c| !c.load(Ordering::Relaxed))
            .unwrap_or(true);
        let searching = self.searching;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if widgets::tool_button(ui, VectorIcon::Refresh, &i18n::tr("Refresh / Check"), true)
                .clicked()
            {
                f.refresh = true;
            }
            if sel_downloading {
                // Python parity: while the selected row downloads, the same
                // button stops the download ("Stop Download").
                if widgets::tool_button(ui, VectorIcon::Stop, &i18n::tr("Stop Download"), true)
                    .clicked()
                {
                    f.stop = true;
                }
            } else {
                let mut download_resp = widgets::tool_button(
                    ui,
                    VectorIcon::TriangleDown,
                    &download_label,
                    download_enabled,
                );
                // Keep the previous disable rule («no update» → unavailable)
                // but explain it in the tooltip instead of leaving a silent
                // grey button (user question 31.12.2026).
                if !download_enabled {
                    let tip = if sel_installed_search {
                        i18n::tr("Installed")
                    } else if sel.map(|r| r.local).unwrap_or(false) {
                        i18n::tr("Up to date")
                    } else {
                        String::new()
                    };
                    if !tip.is_empty() {
                        download_resp = download_resp.on_hover_text(tip);
                    }
                }
                if download_resp.clicked() {
                    f.update = true;
                }
            }
            if widgets::tool_button(
                ui,
                VectorIcon::Trash,
                &i18n::tr("Delete Selected"),
                delete_enabled,
            )
            .clicked()
            {
                f.delete = true;
            }
            // Logical group separator: repository/file actions, search,
            // engine actions, torrent discovery (user request 31.12.2026:
            // «разбей меню на логические группы»).
            widgets::tool_separator(ui);
            // Stacked compact search control (user request 26.12.2026):
            // magnifier above a narrow short field with the short hint.
            // No group separators at its edges (user request 26.12.2026).
            let field = widgets::tool_field(
                ui,
                VectorIcon::Search,
                &mut self.search_query,
                &i18n::tr("Search on HF"),
                widgets::FIELD_W,
                true,
            );
            if field.field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                f.search_enter = true;
            }
            if field.icon_clicked {
                f.search = true;
            }
            if field.clear_clicked {
                // `tool_field` already cleared the query; this flag also
                // returns the table from the search view (previous Models
                // search-clear behavior).
                f.clear_search = true;
            }
            if searching {
                // Busy ring rotating on the search icon itself (user
                // request 26.12.2026: the search progress is visible on
                // the icon; the 60 ms repaint tick below keeps it moving).
                let phase = (ui.input(|i| i.time) as f32 * 1.3).fract();
                widgets::paint_busy_arc(
                    ui,
                    field.icon_rect.center(),
                    12.5,
                    phase,
                    crate::ui::theme::current(ui).tokens.accent.into(),
                );
                field
                    .icon_resp
                    .on_hover_text(i18n::tr("Searching Hugging Face…"));
            }
            widgets::tool_separator(ui);
            // No inline spinner next to the search field (user request
            // 26.12.2026: «это что за значок появляется при обновлении, его
            // там не должно быть»); the busy cursor marks the data refresh
            // instead — see the end of `render`.
            let mut load_resp =
                widgets::tool_button(ui, tool_icon(btn_glyph), &i18n::tr(btn_label), btn_enabled);
            load_resp = load_resp.on_hover_text(btn_tip);
            if load_resp.clicked() {
                f.load = true;
            }
            // The «Edit Config» toolbar button is gone (user request
            // 26.12.2026): the engine config is a dedicated sidebar item
            // («Конфигурация») now, so editing it from the Models toolbar
            // is redundant. The right-click context menu keeps its entry.
            if sha_busy {
                // Python parity: the compute button becomes Stop while the
                // verification runs.
                if widgets::tool_button(
                    ui,
                    VectorIcon::Cancel,
                    &i18n::tr("Cancel verification"),
                    can_cancel,
                )
                .clicked()
                {
                    f.sha_cancel = true;
                }
            } else if widgets::tool_button(
                ui,
                VectorIcon::Hash,
                &i18n::tr("Compute SHA-256"),
                local_sel,
            )
            .clicked()
            {
                f.sha = true;
            }
            // Benchmark lives in the model data pane as a tab now; the toolbar
            // only keeps the torrent search action.
            widgets::tool_separator(ui);
            if widgets::tool_button(
                ui,
                VectorIcon::Torrents,
                &i18n::tr("Find in torrents…"),
                sel.is_some(),
            )
            .clicked()
            {
                f.torrents = true;
            }
        });
        f
    }

    /// Apply one toolbar pass (left-table + right-model actions).
    fn handle_toolbar_flags(&mut self, f: &ToolFlags, sel: Option<&ViewRow>) {
        if f.refresh {
            self.view_search = false;
            self.refresh_scan();
        }
        if f.clear_search {
            self.clear_search();
        }
        if f.update {
            if let Some(r) = sel {
                // Original: one transfer per part name of the pack (the row
                // percentage is the average of the active parts).
                if r.parts.is_empty() {
                    self.start_download(&r.name, &r.url, &r.oid, r.remote_size.or(r.local_size));
                } else {
                    for p in &r.parts {
                        self.start_download(&p.name, &p.url, &p.oid, p.size);
                    }
                }
            }
        }
        if f.stop {
            if let Some(r) = sel {
                let names: Vec<String> = if r.parts.is_empty() {
                    vec![r.name.clone()]
                } else {
                    r.parts.iter().map(|p| p.name.clone()).collect()
                };
                self.cancel_downloads(&names);
            }
            // The `.part` stays on disk for resume: refresh the partial status.
            self.refresh_partials();
        }
        if f.delete {
            if let Some(r) = sel {
                self.request_delete(r);
            }
        }
        if f.search || f.search_enter {
            self.start_search();
        }
        if let Some(r) = sel {
            if f.load {
                // Toggle like the context menu (original `engine_toggle`):
                // a loaded model unloads, otherwise it loads.
                if self.row_is_loaded(r) {
                    self.unload_into_engine(&r.config_name());
                } else {
                    self.load_into_engine(&r.name);
                }
            }
            if f.sha {
                let names: Vec<String> = if r.parts.is_empty() {
                    vec![r.name.clone()]
                } else {
                    r.parts.iter().map(|p| p.name.clone()).collect()
                };
                self.compute_sha(r.base.clone(), names);
            }
            if f.sha_cancel {
                if let Some(c) = &self.sha_cancel {
                    c.store(true, Ordering::Relaxed);
                }
            }
            if f.torrents {
                self.shared
                    .open_dialog(crate::ui::DialogKind::TorrentSearch(Some(r.name.clone())));
            }
        }
    }

    /// Left pane: directory group, models table (both scrollbars) plus
    /// active download progress; the action row moved to the unified top
    /// toolbar (user request 26.12.2026).
    fn ui_left_pane(&mut self, ui: &mut Ui, rows: &[ViewRow], _sel: Option<&ViewRow>) {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            // The old directory heading ("/run/media/...") is intentionally
            // omitted (user request: no window caption / path heading).
            if !self.hf_error.is_empty() {
                ui.colored_label(
                    crate::ui::theme::current(ui).tokens.warning,
                    format!("HF: {}", self.hf_error),
                );
            }
            // Sort + filter strip as the top segment of the table block
            // (user requests 26.12.2026: «верни как было … сделай всё
            // аккуратно чтобы смотрелось как часть таблицы»; only for a
            // repository-wide search — the direct repository view and the
            // default view have no strip).
            let strip = self.view_search && self.hf_direct_repo.is_empty();
            if strip {
                let strip_h = widgets::CTRL_H + 10.0;
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), strip_h),
                    egui::Sense::hover(),
                );
                let r = widgets::TABLE_FRAME_RADIUS;
                let fill = widgets::header_fill(ui);
                let cr = egui::CornerRadius {
                    nw: r as u8,
                    ne: r as u8,
                    sw: 0,
                    se: 0,
                };
                // Borderless control strip (user decision 27.12.2026): the
                // fill alone separates it from the card below.
                ui.painter().rect_filled(rect, cr, fill);
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("models_sort_filter_strip")
                        .max_rect(rect.shrink2(egui::vec2(8.0, 4.0)))
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                child.label(i18n::tr("Sort"));
                // Sort control styled as a field: the stock ComboBox button
                // background equalled the strip fill and vanished into it
                // (user request 26.12.2026: «само поле не должно сливаться
                // с цветом бара»). Black field background + chevron, click
                // opens a flat menu.
                let cur = if self.hf_sort == "lastModified" {
                    i18n::tr("Newest")
                } else {
                    i18n::tr("Popular")
                };
                let (combo_rect, combo_resp) = child
                    .allocate_exact_size(egui::vec2(120.0, widgets::FIELD_H), egui::Sense::click());
                let field_bg = child.visuals().extreme_bg_color;
                child.painter().rect(
                    combo_rect,
                    egui::CornerRadius::same(4),
                    field_bg,
                    egui::Stroke::NONE,
                    egui::StrokeKind::Inside,
                );
                let cap_font = egui::FontId::proportional(widgets::FIELD_FONT_PX);
                let galley = child.ctx().fonts_mut(|f| {
                    f.layout_no_wrap(cur.clone(), cap_font.clone(), child.visuals().text_color())
                });
                child.painter().galley(
                    egui::pos2(
                        combo_rect.left() + 8.0,
                        combo_rect.center().y - galley.size().y * 0.5,
                    ),
                    galley,
                    child.visuals().text_color(),
                );
                // Down chevron at the right edge.
                let ax = combo_rect.right() - 14.0;
                let ay = combo_rect.center().y - 2.0;
                child.painter().add(egui::epaint::Shape::line(
                    vec![
                        egui::pos2(ax, ay),
                        egui::pos2(ax + 4.0, ay + 4.0),
                        egui::pos2(ax + 8.0, ay),
                    ],
                    egui::Stroke::new(1.5, child.visuals().text_color()),
                ));
                if combo_resp.clicked() {
                    self.sort_menu_open = !self.sort_menu_open;
                }
                let mut picked: Option<String> = None;
                egui::Popup::from_response(&combo_resp)
                    .open_bool(&mut self.sort_menu_open)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .layout(egui::Layout::top_down_justified(egui::Align::Min))
                    .show(|ui| {
                        let mark_pop = if self.hf_sort == "downloads" {
                            "✓ "
                        } else {
                            ""
                        };
                        let mark_new = if self.hf_sort == "lastModified" {
                            "✓ "
                        } else {
                            ""
                        };
                        if widgets::menu_item(
                            ui,
                            &format!("{mark_pop}{}", i18n::tr("Popular")),
                            true,
                        ) && self.hf_sort != "downloads"
                        {
                            picked = Some("downloads".to_string());
                        }
                        if widgets::menu_item(
                            ui,
                            &format!("{mark_new}{}", i18n::tr("Newest")),
                            true,
                        ) && self.hf_sort != "lastModified"
                        {
                            picked = Some("lastModified".to_string());
                        }
                    });
                if let Some(sort) = picked {
                    self.hf_sort = sort;
                    self.sort_menu_open = false;
                }
                child.add_space(10.0);
                child.label(i18n::tr("Filter"));
                // Same size as the search field (user request 26.12.2026:
                // «размер поля сделай такого же размера как и поиск»); no
                // hint inside (the label next to it says «Фильтр»).
                let filt_resp = child.add_sized(
                    egui::vec2(widgets::FIELD_W, widgets::FIELD_H),
                    widgets::text_field_sized(&mut self.repo_filter, ""),
                );
                // Clear button always visible while the strip is up, like
                // the search field's (user request 26.12.2026: «сделай
                // такое же поведение очистки и в поиске»).
                if widgets::field_clear_button(
                    &child,
                    filt_resp.rect,
                    !self.repo_filter.trim().is_empty(),
                    &i18n::tr("Clear filter"),
                ) {
                    self.repo_filter.clear();
                }
            }
            if rows.is_empty() {
                ui.label(if self.view_search {
                    i18n::tr_f(
                        "No relevant matches for {query}.",
                        &[("query", &self.search_query)],
                    )
                } else {
                    i18n::tr("No local models.")
                });
                return;
            }
            let up_to_date = i18n::tr("Up to date");
            let update_avail = i18n::tr("Update available");
            let not_installed = i18n::tr("Not installed");
            let not_on_hf = i18n::tr("Not on HF");
            let headers: [String; 5] = [
                i18n::tr("Model"),
                // The unit lives in the header, the cells carry bare numbers
                // (user request 27.12.2026: «единицы измерения перенеси в
                // шапку, из колонок убери ГБ»).
                format!("{} ({})", i18n::tr("Size"), i18n::tr("GB")),
                i18n::tr("Downloads"),
                i18n::tr("Likes"),
                i18n::tr("Status"),
            ];
            // Colors mirror the original `ROW_COLOR_SCHEME` / `_apply_row_colors`
            // with one deliberate deviation (user request 29.12.2026): a
            // loaded model — name AND status column included — is highlighted
            // with the live system accent instead of green; installed rows
            // keep default text except status colors, uninstalled rows are
            // dimmed (alpha 140).
            let visuals = ui.visuals().clone();
            let loaded_color = visuals.selection.bg_fill;
            let update_color =
                theme_row_color(ui, "update_available").unwrap_or(visuals.text_color());
            let text = visuals.text_color();
            let dim_color = Color32::from_rgba_unmultiplied(text.r(), text.g(), text.b(), 140);
            let loaded_flags: Vec<bool> = rows.iter().map(|r| self.row_is_loaded(r)).collect();
            // HF popularity metrics for the downloads/likes columns (user
            // request 27.12.2026); cloned once per render for the row map.
            let metrics_by_repo: HashMap<String, (i64, i64)> = self.hf_metrics.clone();
            // Live download percentages for the status column (original
            // `_dl_active` → `_refresh_row_status` override).
            let dl_snapshot: HashMap<String, (f64, String)> = self
                .downloads
                .iter()
                .filter_map(|(n, st)| {
                    st.lock()
                        .ok()
                        .map(|s| (n.clone(), (s.pct, s.status.clone())))
                })
                .collect();
            // Original `_row_override`: partial (and corrupt) files on disk
            // override the status when no transfer/SHA job is active.
            let partial_lookup: HashMap<String, (bool, u64, String)> = self
                .partials
                .iter()
                .map(|p| {
                    (
                        p.name.clone(),
                        (p.bad, p.size, p.part_path.to_string_lossy().into_owned()),
                    )
                })
                .collect();
            // Original `_row_override`: an active SHA job overrides the row
            // status with its percentage too.
            let sha_active = self.sha_busy.then(|| {
                (
                    self.sha_base.clone(),
                    self.sha_done_bytes,
                    self.sha_total_bytes,
                    self.sha_pct.unwrap_or(0.0),
                )
            });
            // Repository group headers (user request 26.12.2026): the
            // Repository column left the table — models sit under a title
            // row per repository; an empty repo group reads «Local».
            // Groups keep the first-appearance order; members follow the
            // active sort.
            let (disp_rows, model_to_disp, disp_to_model) =
                build_model_display(&rows, &i18n::tr("Local"));
            let ui_rows: Vec<UiRow> = disp_rows
                .iter()
                .map(|d| match d {
                    DispRow::Group(label) => UiRow::group_header(label.clone()),
                    DispRow::Model(idx) => {
                        let idx = *idx;
                        let r = &rows[idx];
                        let loaded = loaded_flags[idx];
                        let installed = r.local;
                        let base_color = if !installed {
                            Some(dim_color)
                        } else if loaded {
                            Some(loaded_color)
                        } else {
                            None
                        };
                        let mut name_cell = UiCell::new(r.name.clone()).mono();
                        if let Some(c) = base_color {
                            name_cell = name_cell.color(c);
                        }
                        // No explicit «Model loaded» tip (user request
                        // 26.12.2026: the tooltip must carry the FULL model
                        // name); the table's overflow tooltip shows the whole
                        // cell text when the name is elided.
                        let mut size_cell =
                            UiCell::new(size_gib_value(r.local_size.or(r.remote_size))).right();
                        if let Some(c) = base_color {
                            size_cell = size_cell.color(c);
                        }
                        // Downloads / likes columns (user request 27.12.2026):
                        // glyph headers, numeric cells; «—» while the repo's HF
                        // metrics are unknown.
                        let metrics = metrics_by_repo.get(&r.repo).copied();
                        let mut dl_cell = UiCell::new(
                            metrics
                                .map(|m| crate::ui::home_board::group_digits(m.0))
                                .unwrap_or_else(|| "—".to_string()),
                        )
                        .mono()
                        .right();
                        let mut likes_cell = UiCell::new(
                            metrics
                                .map(|m| crate::ui::home_board::group_digits(m.1))
                                .unwrap_or_else(|| "—".to_string()),
                        )
                        .mono()
                        .right();
                        if let Some(c) = base_color {
                            dl_cell = dl_cell.color(c);
                            likes_cell = likes_cell.color(c);
                        }
                        let base_status = r.status.clone().unwrap_or_default();
                        let mut status_text = base_status.clone();
                        // Word statuses become their glyph (user request
                        // 27.12.2026): the glyph keeps the same colour the word
                        // had; the full translated status stays in the tooltip.
                        let mut status_icon = status_glyph(
                            &base_status,
                            &up_to_date,
                            &update_avail,
                            &not_installed,
                            &not_on_hf,
                        );
                        let mut status_color = if loaded {
                            loaded_color
                        } else if base_status == up_to_date {
                            // Plain status reads as text colour (white on the
                            // dark theme), not green (user request 29.12.2026:
                            // «в моделях статус сделай белым, а не зеленым,
                            // кроме активного») — the loaded (active) row keeps
                            // the accent colour above.
                            visuals.text_color()
                        } else if base_status == update_avail {
                            update_color
                        } else {
                            dim_color
                        };
                        // Original `_row_override` / `_override_tooltip`: active
                        // transfers override the status cell with the averaged
                        // percentage ("{pct:.2f}%"), the details live in the row
                        // tooltip; the SHA job overrides the same way. A
                        // percentage is progress data, not a status word, so it
                        // stays as text instead of a glyph.
                        let mut names: Vec<String> = vec![r.name.clone()];
                        names.extend(r.parts.iter().map(|p| p.name.clone()));
                        let entries: Vec<(String, f64, String)> = names
                            .iter()
                            .filter_map(|n| {
                                dl_snapshot.get(n).map(|(p, d)| (n.clone(), *p, d.clone()))
                            })
                            .collect();
                        let mut status_tip: Option<String> = None;
                        if !entries.is_empty() {
                            let pct = entries.iter().map(|(_, p, _)| p).sum::<f64>()
                                / entries.len() as f64;
                            status_text = format!("{pct:.2}%");
                            status_icon = None;
                            status_color = theme_row_color(ui, "models_state_downloading")
                                .unwrap_or(status_color);
                            status_tip = Some(if entries.len() == 1 {
                                entries[0].2.clone()
                            } else {
                                entries
                                    .iter()
                                    .map(|(n, p, d)| {
                                        let mut line = format!("{n} — {p:.2}%");
                                        if !d.is_empty() {
                                            line.push(' ');
                                            line.push_str(d);
                                        }
                                        line
                                    })
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            });
                        } else if let Some((base, done, total, pct)) = &sha_active {
                            if *base == r.base {
                                status_text = format!("{pct:.2}%");
                                status_icon = None;
                                status_color = theme_row_color(ui, "models_state_downloading")
                                    .unwrap_or(status_color);
                                status_tip = Some(format!(
                                    "{} / {} ({pct:.2}%)",
                                    i18n::format_bytes(Some(*done as i64)),
                                    i18n::format_bytes(Some(*total as i64))
                                ));
                            }
                        } else if let Some((key, text, tip)) = partial_status_override(
                            names.iter().find_map(|n| partial_lookup.get(n)),
                            r.remote_size,
                        ) {
                            if key == "st_sha_bad" {
                                // Corrupt part: warning glyph; the old long
                                // «Corrupt part: size» text moves into the
                                // tooltip together with the resume advice.
                                status_text = String::new();
                                status_icon = Some(VectorIcon::Warning);
                                status_color = theme_row_color(ui, "dup_hash").unwrap_or(dim_color);
                                status_tip = Some(format!("{text}\n{tip}"));
                            } else {
                                status_text = text;
                                status_icon = None;
                                status_color =
                                    theme_row_color(ui, "st_partial").unwrap_or(status_color);
                                status_tip = Some(tip);
                            }
                        }
                        if status_icon.is_some() && status_tip.is_none() {
                            status_tip = Some(base_status.clone());
                            status_text = String::new();
                        }
                        let mut status_cell = UiCell::new(status_text).color(status_color);
                        if let Some(icon) = status_icon {
                            status_cell = status_cell.icon(icon);
                        }
                        if let Some(t) = status_tip {
                            status_cell = status_cell.tip_text(t);
                        }
                        UiRow::new(vec![name_cell, size_cell, dl_cell, likes_cell, status_cell])
                    }
                })
                .collect();
            let sort = self.sort.map(|(col, asc)| {
                let idx = match col {
                    SortCol::Name => 0,
                    SortCol::Size => 1,
                    SortCol::Downloads => 2,
                    SortCol::Likes => 3,
                    SortCol::Status => 4,
                };
                // Widget table sort tuple is (column, descending).
                (idx, !asc)
            });
            // Original `RowProgressDelegate`: translucent sky-blue progress
            // bar painted over the row (percentage when known, walking sweep
            // band while the transfer has no percentage yet).
            let names_per_row: Vec<Vec<String>> = rows
                .iter()
                .map(|r| {
                    let mut v = vec![r.name.clone()];
                    v.extend(r.parts.iter().map(|p| p.name.clone()));
                    v
                })
                .collect();
            // Base names parallel to the rows: the SHA job is keyed by the
            // pack base (original `_sha_active` / `_sha_job_for_row`).
            let bases_per_row: Vec<String> = rows.iter().map(|r| r.base.clone()).collect();
            // Engine loading/unloading rows get the walking sweep like the
            // download rows (original `_sync_row_animation`).
            let animating_per_row: Vec<bool> = rows
                .iter()
                .map(|r| row_animating_flag(&self.row_server_state(r)))
                .collect();
            // The row-number column is gone (user request 26.12.2026): the
            // progress bar spans the full table width.
            let view_w = ui.available_width().max(1.0);
            let phase = (ui.input(|i| i.time) % 2.4) / 2.4;
            let dl_active: HashSet<String> = self.downloads.keys().cloned().collect();
            let sha_row = if self.sha_busy {
                self.sha_base.clone()
            } else {
                String::new()
            };
            let sha_pct = self.sha_pct.unwrap_or(0.0);
            let info: egui::Color32 = crate::ui::theme::current(ui).tokens.info.into();
            let overlay = |ri: usize, rect: egui::Rect, p: &egui::Painter, ph: f64| {
                // `ri` is a DISPLAY row: group headers carry no progress.
                let Some(&mi) = disp_to_model.get(ri) else {
                    return;
                };
                let Some(row_names) = names_per_row.get(mi) else {
                    return;
                };
                // The SHA job matches the row's pack base, not part names.
                let sha_here = !sha_row.is_empty()
                    && bases_per_row
                        .get(mi)
                        .map(|b| b == &sha_row)
                        .unwrap_or(false);
                let vals: Vec<f64> = row_names
                    .iter()
                    .filter_map(|n| dl_snapshot.get(n).map(|(p, _)| *p))
                    .collect();
                let pct = if !vals.is_empty() {
                    vals.iter().sum::<f64>() / vals.len() as f64
                } else if sha_here {
                    sha_pct
                } else {
                    0.0
                };
                // The row-number column is gone: the bar spans the full
                // table width from its left edge.
                let start_x = rect.left();
                let data_w = view_w.max(1.0);
                if pct > 0.0 {
                    let filled = progress_bar_fill(data_w as f64, pct) as f32;
                    let w = filled.min(rect.right() + 1.0 - start_x);
                    if w > 0.0 {
                        p.rect_filled(
                            egui::Rect::from_min_size(
                                egui::pos2(start_x, rect.top()),
                                egui::vec2(w, rect.height()),
                            ),
                            0,
                            egui::Color32::from_rgba_unmultiplied(info.r(), info.g(), info.b(), 60),
                        );
                        let edge_x = start_x + filled - 1.5;
                        if start_x <= edge_x && edge_x <= rect.right() + 1.0 {
                            p.rect_filled(
                                egui::Rect::from_min_size(
                                    egui::pos2(edge_x, rect.top()),
                                    egui::vec2(1.5, rect.height()),
                                ),
                                0,
                                egui::Color32::from_rgba_unmultiplied(
                                    info.r(),
                                    info.g(),
                                    info.b(),
                                    190,
                                ),
                            );
                        }
                    }
                } else if dl_active.iter().any(|n| row_names.contains(n))
                    || sha_here
                    || animating_per_row.get(mi).copied().unwrap_or(false)
                {
                    let (left, band) = sweep_band(data_w as f64, ph);
                    let left_abs = start_x + left as f32;
                    let band = band as f32;
                    let from = start_x.max(left_abs);
                    let to = (left_abs + band).min(rect.right() + 1.0);
                    let w = to - from;
                    if w > 0.0 {
                        p.rect_filled(
                            egui::Rect::from_min_size(
                                egui::pos2(from, rect.top()),
                                egui::vec2(w, rect.height()),
                            ),
                            0,
                            egui::Color32::from_rgba_unmultiplied(info.r(), info.g(), info.b(), 55),
                        );
                        let edge_x = left_abs + band - 1.5;
                        if from <= edge_x && edge_x <= rect.right() + 1.0 {
                            p.rect_filled(
                                egui::Rect::from_min_size(
                                    egui::pos2(edge_x, rect.top()),
                                    egui::vec2(1.5, rect.height()),
                                ),
                                0,
                                egui::Color32::from_rgba_unmultiplied(
                                    info.r(),
                                    info.g(),
                                    info.b(),
                                    170,
                                ),
                            );
                        }
                    }
                }
            };
            // Original `_show_table_menu`: dynamic per-row context menu.
            let seeded_names: HashSet<String> = self
                .shared
                .seeders
                .lock()
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            let reg = crate::torrent::load_torrent_registry();
            let per_row: Vec<RowCtxInfo> = rows
                .iter()
                .map(|r| {
                    let st = self.row_server_state(r);
                    let mut names = vec![r.name.clone()];
                    names.extend(r.parts.iter().map(|p| p.name.clone()));
                    RowCtxInfo {
                        installed: r.local,
                        installed_in_search: self.view_search,
                        loaded: self.row_is_loaded(r),
                        loading: st == "loading" || st == "unloading",
                        update: r.status.as_deref() == Some(i18n::tr("Update available").as_str()),
                        url: r.url.clone(),
                        base: r.base.clone(),
                        names: names.clone(),
                        has_partial: names.iter().any(|n| partial_lookup.contains_key(n)),
                        reg: reg.contains_key(&r.name),
                        seeded: seeded_names.contains(&r.name),
                    }
                })
                .collect();
            let sha_busy_local = self.sha_busy;
            let row_ctx =
                |ri: usize, items: &mut Vec<(String, String, bool, Option<VectorIcon>)>| {
                    // DISPLAY row → model row (group headers have no menu).
                    let Some(&mi) = disp_to_model.get(ri) else {
                        return;
                    };
                    let Some(info) = per_row.get(mi) else { return };
                    let dl = info.names.iter().any(|n| dl_active.contains(n));
                    let sha_here = sha_busy_local && sha_row == info.base;
                    items.append(&mut models_row_menu_items(info, dl, sha_here));
                };
            let (outcome, _kbd_region) = widgets::keyboard_region(ui, "models_main_kbd", |ui| {
                widgets::table(
                    ui,
                    &mut self.main_table,
                    TableConfig::new("models_main", &headers, &ui_rows)
                    .flush_top(strip)
                    // Headers: downloads and likes stay WORDS (user request
                    // 27.12.2026: «скачивания верни текстом», «лайки тоже
                    // текстом»); only the status column keeps its glyph with
                    // a tooltip (user request 27.12.2026: «вместо слова
                    // статус в шапке, сделаем глиф вместо надписи» +
                    // «на каждый добавленный глиф сделай тултип»).
                    .header_icon(4, VectorIcon::Check)
                    .header_tip(4, i18n::tr("Status"))
                    .selected(
                        self.selected
                            .and_then(|mi| model_to_disp.get(mi).copied())
                            .filter(|&d| d != usize::MAX),
                    )
                    .sort(sort)
                    .sortable(true)
                    .stretch(Some(4))
                    .stretch_min_content(false)
                    // User request 31.12.2026: the Models window must never
                    // offer horizontal scrolling; columns fit the viewport and
                    // long names stay ellipsised.
                    .fit_width(true)
                    .selectable(true)
                    .row_height(24.0)
                    .header_height(26.0)
                    .row_overlay(&overlay)
                    .overlay_phase(phase)
                        .row_context(&row_ctx),
                )
            });
            // Keyboard navigation (user request 02.01.2027: arrows page
            // through lists AND tables, the container scrolling so the
            // cursor stays visible): arrows move the display-row selection,
            // mapped back to the model row; the page has no competing text
            // field, and the same pattern as the torrent search table.
            let (up, down, tab, shift_tab) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::ArrowUp),
                    i.key_pressed(egui::Key::ArrowDown),
                    i.key_pressed(egui::Key::Tab) && !i.modifiers.shift,
                    i.key_pressed(egui::Key::Tab) && i.modifiers.shift,
                )
            });
            // Tab / Shift+Tab page through rows only while the pointer is
            // over the table, so native focus navigation between the other
            // controls keeps working.
            let tab_gate = ui
                .input(|i| i.pointer.hover_pos())
                .and_then(|p| outcome.row_rects.iter().position(|r| r.contains(p)))
                .is_some();
            if ((up || down) || (tab_gate && (tab || shift_tab))) && !ui_rows.is_empty() {
                let cur_disp = self
                    .selected
                    .and_then(|mi| model_to_disp.get(mi).copied())
                    .filter(|&d| d != usize::MAX);
                let next = if down || (tab_gate && tab) {
                    match cur_disp {
                        None => 0,
                        Some(d) => (d + 1).min(ui_rows.len() - 1),
                    }
                } else {
                    match cur_disp {
                        None => ui_rows.len() - 1,
                        Some(d) => d.saturating_sub(1),
                    }
                };
                if let Some(&mi) = disp_to_model.get(next) {
                    self.selected = Some(mi);
                }
                if let Some(rect) = outcome.row_rects.get(next) {
                    ui.scroll_to_rect(*rect, Some(egui::Align::Center));
                }
            }
            if let Some(ri) = outcome.right_clicked_row {
                if let Some(&mi) = disp_to_model.get(ri) {
                    self.selected = Some(mi);
                }
            }
            if let Some((ri, id)) = outcome.context_action {
                let mi = disp_to_model.get(ri).copied().unwrap_or(usize::MAX);
                if let Some(r) = rows.get(mi) {
                    let names: Vec<String> = {
                        let mut v = vec![r.name.clone()];
                        v.extend(r.parts.iter().map(|p| p.name.clone()));
                        v
                    };
                    match id.as_str() {
                        "toggle_load" => {
                            if self.row_is_loaded(r) {
                                self.unload_into_engine(&r.config_name());
                            } else {
                                self.load_into_engine(&r.name);
                            }
                        }
                        "stop_dl" => {
                            self.cancel_downloads(&names);
                            self.refresh_partials();
                        }
                        "download" => {
                            if r.parts.is_empty() {
                                self.start_download(
                                    &r.name,
                                    &r.url,
                                    &r.oid,
                                    r.remote_size.or(r.local_size),
                                );
                            } else {
                                for p in &r.parts {
                                    self.start_download(&p.name, &p.url, &p.oid, p.size);
                                }
                            }
                        }
                        "delete" => self.request_delete(r),
                        "sha" => self.compute_sha(r.base.clone(), names),
                        "sha_cancel" => {
                            if let Some(c) = &self.sha_cancel {
                                c.store(true, Ordering::Relaxed);
                            }
                        }
                        "torrents" => {
                            self.shared
                                .open_dialog(crate::ui::DialogKind::TorrentSearch(Some(
                                    r.name.clone(),
                                )));
                        }
                        "magnet" => {
                            if let Some(link) = magnet_link_for_registry(&r.name) {
                                ui.ctx().copy_text(link);
                                let title = self.shared.with_config(|c| c.service.clone());
                                crate::notify::notify(
                                    &title,
                                    &i18n::tr("The magnet link was copied to the clipboard"),
                                );
                            }
                        }
                        "create_torrent" => {
                            // Original `_on_share_model_clicked`: repeat clicks
                            // while a creation runs are ignored; an already
                            // registered model just copies its magnet again.
                            if MAKE_BUSY.load(Ordering::Relaxed) {
                                // ignore
                            } else if crate::torrent::load_torrent_registry().contains_key(&r.name)
                            {
                                if let Some(link) = magnet_link_for_registry(&r.name) {
                                    ui.ctx().copy_text(link);
                                    let title = self.shared.with_config(|c| c.service.clone());
                                    crate::notify::notify(
                                        &title,
                                        &i18n::tr("The magnet link was copied to the clipboard"),
                                    );
                                }
                            } else {
                                self.start_make_torrent(&r);
                            }
                        }
                        "seed" => {
                            if let Some(spec) =
                                super::torrent_share::seeder_spec_for(&self.shared, &r.name)
                            {
                                super::start_seeding(self.shared.clone(), spec);
                            }
                        }
                        "stop_seed" => super::stop_seeding(&self.shared, &r.name),
                        _ => {}
                    }
                }
            }
            if let Some(col) = outcome.sort_click {
                let mapped = match col {
                    0 => SortCol::Name,
                    1 => SortCol::Size,
                    2 => SortCol::Downloads,
                    3 => SortCol::Likes,
                    _ => SortCol::Status,
                };
                self.sort = match self.sort {
                    Some((c, a)) if c == mapped => Some((c, !a)),
                    _ => Some((mapped, true)),
                };
                // Sorting reorders rows only; refitting in the search view
                // would stretch columns to the result values (user request
                // 26.12.2026).
                if !self.view_search {
                    self.main_table.refit();
                }
            }
            if let Some(ri) = outcome.clicked_row {
                if let Some(&mi) = disp_to_model.get(ri) {
                    self.selected = Some(mi);
                    self.params_for = None;
                    self.meta_expanded.clear();
                }
            }
        });
    }

    /// State of the engine load/unload button at the bottom of the window
    /// (original `_apply_model_action_state`, basalt-manager.py): the label,
    /// glyph and enabled flag follow the selected model's load state — a
    /// loaded model offers "Unload from Engine" (the context menu already
    /// toggles the same way, the button used to stay on "Load into Engine").
    fn engine_btn_state(
        loaded: bool,
        state: &str,
        installed: bool,
    ) -> (&'static str, &'static str, bool) {
        let st = state.trim().to_lowercase();
        if st == "loading" {
            return ("Loading…", "start", false);
        }
        if st == "unloading" {
            return ("Unloading…", "upload", false);
        }
        if loaded {
            ("Unload from Engine", "upload", true)
        } else {
            ("Load into Engine", "start", installed)
        }
    }

    /// Right pane: scrollable model parameters (Overview/Sections/Meta/HF);
    /// the Load into Engine / SHA-256 / Find in torrents row
    /// moved to the unified top toolbar (user request 26.12.2026). The
    /// «Edit Config» action left the toolbar — the config is a dedicated
    /// sidebar item now (26.12.2026).
    fn ui_right_pane(&mut self, ui: &mut Ui, sel: Option<&ViewRow>) {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            self.ui_params(ui, sel);
        });
    }

    /// Fetch HF repository meta + model card for the parameters pane.
    /// Refetches when either the metadata cache or the single-slot readme
    /// (selected repo only) is missing for `repo`.
    fn start_hf_info(&mut self, repo: &str) {
        let meta_cached = self.hf_cache.contains_key(repo);
        let readme_cached = self
            .hf_readme
            .as_ref()
            .map(|r| r.repo == repo)
            .unwrap_or(false);
        if (meta_cached && readme_cached) || self.hf_loading.is_some() {
            return;
        }
        self.hf_loading = Some(repo.to_string());
        let (tx, rx) = mpsc::channel();
        self.hf_rx = Some(rx);
        let repo = repo.to_string();
        let rt = self.shared.rt.clone();
        rt.spawn(async move {
            let client = reqwest::Client::new();
            let api = format!("https://huggingface.co/api/models/{repo}");
            let mut meta_err = String::new();
            let meta: serde_json::Value = match client.get(&api).send().await {
                Ok(resp) => match resp.error_for_status() {
                    Ok(r) => match r.json::<serde_json::Value>().await {
                        Ok(v) if v.is_object() => v,
                        Ok(_) => serde_json::Value::Null,
                        Err(e) => {
                            meta_err = format!("JSON decode error: {e}");
                            serde_json::Value::Null
                        }
                    },
                    Err(e) => {
                        meta_err = e.to_string();
                        serde_json::Value::Null
                    }
                },
                Err(e) => {
                    meta_err = e.to_string();
                    serde_json::Value::Null
                }
            };
            let meta_ok = meta.as_object().map(|o| !o.is_empty()).unwrap_or(false);
            let (readme, readme_truncated) = fetch_readme_stream(&client, &repo).await;
            let card_data = meta.get("cardData").filter(|v| v.is_object());
            // Original: `str(card_data.get("license") or meta.get("license") or "")`
            // — empty values fall through to the top-level license.
            let license = card_data
                .and_then(|c| c.get("license"))
                .filter(|v| !v.is_null())
                .map(format_value)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    meta.get("license")
                        .filter(|v| !v.is_null())
                        .map(format_value)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_default();
            let tags = meta
                .get("tags")
                .and_then(|t| t.as_array())
                .map(|a| a.iter().take(16).map(format_value).collect())
                .unwrap_or_default();
            let likes = meta.get("likes").and_then(|v| v.as_f64()).map(|v| v as i64);
            let downloads = meta
                .get("downloads")
                .and_then(|v| v.as_f64())
                .map(|v| v as i64);
            let last_modified = meta
                .get("lastModified")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let _ = tx.send((
                repo,
                HfRepoInfo {
                    meta_ok,
                    meta_err,
                    license,
                    tags,
                    likes,
                    downloads,
                    last_modified,
                    readme,
                    readme_truncated,
                },
            ));
        });
    }

    /// SHA-256 worker for the selected pack (all its parts).
    /// Original `_on_share_model_clicked` → `_start_make_torrent`: hash the
    /// model (background thread, cancellable) behind a modal progress dialog,
    /// then record the `.torrent` in the registry and notify. Seeding is NOT
    /// started (the menu has a separate "Start seeding" item).
    fn start_make_torrent(&mut self, r: &ViewRow) {
        let (entries, title) = make_torrent_entries(r, &self.models_dir);
        let service = self.shared.with_config(|c| c.service.clone());
        if entries.is_empty() || entries.iter().any(|(_, p)| !p.is_file()) {
            crate::notify::notify(&service, &i18n::tr("No model files found"));
            return;
        }
        MAKE_BUSY.store(true, Ordering::Relaxed);
        let total: i64 = entries
            .iter()
            .map(|(_, p)| std::fs::metadata(p).map(|m| m.len() as i64).unwrap_or(0))
            .sum();
        let pl = crate::torrent::torrent_piece_length(total);
        let total_pieces = (((total + pl - 1) / pl).max(1)) as usize;
        let cfg = self.shared.config();
        let trackers = crate::torrent::torrent_trackers(&cfg);
        let out_path = crate::paths::torrents_dir()
            .join(format!("{}.torrent", title.replace(['/', '\\'], "_")));
        let handle = crate::ui::torrent_create::CreateHandle::new(&title);
        let worker = handle.clone();
        std::thread::spawn(move || {
            let result = crate::torrent::create::build_torrent(
                &entries,
                &title,
                pl,
                &trackers,
                "",
                None,
                Some(&mut |done: usize| -> bool { worker.send_progress(done, total_pieces) }),
            );
            let cancelled = worker.cancelled();
            let mut ok = true;
            match result {
                Ok((bytes, hash)) => {
                    let write = std::fs::create_dir_all(crate::paths::torrents_dir())
                        .and_then(|_| std::fs::write(&out_path, &bytes));
                    match write {
                        Ok(()) => {
                            let sizes: Vec<i64> = entries
                                .iter()
                                .map(|(_, p)| {
                                    std::fs::metadata(p).map(|m| m.len() as i64).unwrap_or(0)
                                })
                                .collect();
                            let rels: Vec<String> =
                                entries.iter().map(|(n, _)| n.clone()).collect();
                            // Validation signature (mtime+size) so the next
                            // seeding start reuses this .torrent instead of
                            // re-hashing the model (same cache as the seeder).
                            let validated = crate::torrent::seeder::file_signature(&entries)
                                .ok()
                                .map(|sig| crate::torrent::seeder::sig_json(&sig));
                            let mut reg = crate::torrent::load_torrent_registry();
                            let existing = reg.get(&title).and_then(|v| v.as_object()).cloned();
                            let entry = created_torrent_registry_entry(
                                existing.as_ref(),
                                &title,
                                &hash,
                                total,
                                pl,
                                &rels,
                                &sizes,
                                &trackers,
                                &out_path,
                                validated.as_ref(),
                            );
                            reg.insert(title.clone(), serde_json::Value::Object(entry));
                            crate::torrent::save_torrent_registry(&reg);
                            crate::notify::notify(
                                &service,
                                &i18n::tr_f("Torrent created for {name}", &[("name", &title)]),
                            );
                        }
                        Err(e) => {
                            ok = false;
                            crate::notify::notify(
                                &service,
                                &i18n::tr_f(
                                    "Could not create the torrent file: {err}",
                                    &[("err", &e.to_string())],
                                ),
                            );
                        }
                    }
                }
                Err(e) => {
                    ok = false;
                    if !cancelled {
                        crate::notify::notify(
                            &service,
                            &i18n::tr_f("Could not create the torrent file: {err}", &[("err", &e)]),
                        );
                    }
                }
            }
            worker.send_done(ok);
            worker.clear_cancel();
            MAKE_BUSY.store(false, Ordering::Relaxed);
        });
        self.shared
            .open_dialog(crate::ui::DialogKind::TorrentCreate {
                queue: handle.queue.clone(),
                cancel: handle.cancel.clone(),
            });
    }

    fn compute_sha(&mut self, base: String, part_names: Vec<String>) {
        if self.sha_busy {
            return;
        }
        self.sha_busy = true;
        self.sha_done = None;
        self.sha_base = base.clone();
        self.sha_done_bytes = 0;
        self.sha_pct = None;
        let dir = self.models_dir.clone();
        let (tx, rx) = mpsc::channel();
        self.sha_rx = Some(rx);
        // Cancellation + live progress (original `_on_sha_progress`).
        let cancel = Arc::new(AtomicBool::new(false));
        self.sha_cancel = Some(cancel.clone());
        let (ptx, prx) = mpsc::channel();
        self.sha_prog_rx = Some(prx);
        let total: u64 = part_names
            .iter()
            .map(|n| std::fs::metadata(dir.join(n)).map(|m| m.len()).unwrap_or(0))
            .sum();
        std::thread::spawn(move || {
            use sha2::{Digest, Sha256};
            let mut out: Vec<(String, String)> = Vec::new();
            let mut done_bytes: u64 = 0;
            'parts: for name in &part_names {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let path = dir.join(name);
                let hex = match std::fs::File::open(&path) {
                    Ok(mut f) => {
                        let mut h = Sha256::new();
                        let mut buf = vec![0u8; 1 << 20];
                        let mut failed = false;
                        loop {
                            if cancel.load(Ordering::Relaxed) {
                                break 'parts;
                            }
                            match std::io::Read::read(&mut f, &mut buf) {
                                Ok(0) => break,
                                Ok(n) => {
                                    h.update(&buf[..n]);
                                    done_bytes += n as u64;
                                    if total > 0 {
                                        let _ = ptx.send((
                                            done_bytes,
                                            total,
                                            done_bytes as f64 / total as f64 * 100.0,
                                        ));
                                    }
                                }
                                Err(_) => {
                                    failed = true;
                                    break;
                                }
                            }
                        }
                        if failed {
                            format!("read failed: {}", path.display())
                        } else {
                            hex::encode(h.finalize())
                        }
                    }
                    Err(e) => format!("open failed: {e}"),
                };
                out.push((name.clone(), hex));
            }
            let cancelled = cancel.load(Ordering::Relaxed);
            let _ = tx.send((base, out, cancelled, done_bytes, total));
        });
    }

    /// Unload the model from the running engine (POST /v1/unload, original
    /// `_do_model_action("unload")`).
    fn unload_into_engine(&mut self, name: &str) {
        self.engine_action(name, "unload");
    }

    /// Load the selected model into the running engine (POST /v1/load).
    fn load_into_engine(&mut self, name: &str) {
        self.engine_action(name, "load");
    }

    /// POST `{base}/v1/{action}` with {"model": name} (original
    /// `_do_model_action`); the reply feeds the load_rx status channel.
    fn engine_action(&mut self, name: &str, action: &str) {
        let (tx, rx) = mpsc::channel();
        self.load_rx = Some(rx);
        let name = name.to_string();
        let action = action.to_string();
        let cfg = self.shared.config();
        let monitor_url = crate::engine::resolve_monitor_url(&cfg, &self.shared.sudo);
        let api_key = crate::engine::resolve_api_key(&cfg, &self.shared.sudo);
        let rt = self.shared.rt.clone();
        rt.spawn(async move {
            let base = monitor_url.trim_end_matches('/');
            let client = reqwest::Client::new();
            let url = format!("{base}/v1/{action}");
            let mut req = client
                .post(&url)
                .json(&serde_json::json!({ "model": name }));
            if !api_key.is_empty() {
                req = req.bearer_auth(api_key);
            }
            let ok = req
                .timeout(std::time::Duration::from_secs(30))
                .send()
                .await
                .map(|r| r.status().is_success())
                .unwrap_or(false);
            let _ = tx.send((name.to_string(), ok));
        });
    }

    /// Original tab visibility: Sections/Meta/Model settings/Benchmark only
    /// for installed packs, HF disabled without a repository; an unavailable
    /// active tab falls back to Overview.
    fn normalize_params_tab(&mut self, sel: Option<&ViewRow>) {
        let Some(row) = sel else { return };
        let installed = row.local;
        let has_repo = !row.repo.is_empty();
        if matches!(
            self.params_tab,
            PTab::Sections | PTab::Meta | PTab::ModelSettings | PTab::Bench
        ) && !installed
        {
            self.params_tab = PTab::Overview;
        }
        if self.params_tab == PTab::Hf && !has_repo {
            self.params_tab = PTab::Overview;
        }
    }

    /// Create (or keep) the Benchmark instance for the selected installed row.
    /// The instance is keyed by the engine-config name and survives tab
    /// switches, so an in-flight run is neither adopted by another model nor
    /// interrupted by navigation inside the data pane.
    fn ensure_bench_for_row(&mut self, row: &ViewRow) {
        let key = row.config_name();
        let stale = self.bench_for.as_ref().map(|k| k != &key).unwrap_or(true);
        if stale || self.bench.is_none() {
            let path = if row.path.as_os_str().is_empty() {
                self.models_dir.join(&row.name)
            } else {
                row.path.clone()
            };
            self.bench = Some(BenchApp::new(self.shared.clone(), key.clone(), path));
            self.bench_for = Some(key);
        }
    }

    /// The right pane: "Model Parameters" with the original's tabs.
    fn ui_params(&mut self, ui: &mut Ui, sel: Option<&ViewRow>) {
        let Some(row) = sel else {
            ui.add_space(8.0);
            ui.label(egui::RichText::new(i18n::tr("Select a model to see its parameters.")).weak());
            return;
        };
        // Pack metadata only exists for installed packs; catalog rows show
        // repository data instead (original parity).
        let cache: Option<ParamsCache> = if row.local {
            let path = row.path.clone();
            if self.params_for.as_ref() != Some(&path) {
                let meta = crate::gguf::read_basalt_pack_meta(&path);
                let summary = crate::gguf::gguf_summary(&meta);
                self.params_cache = Some(ParamsCache {
                    header: crate::gguf::inspect_basalt_header(&path),
                    meta,
                    summary,
                });
                self.params_for = Some(path);
                self.sections_table.refit();
                self.meta_expanded.clear();
                self.meta_filter_applied.clear();
            }
            self.params_cache.clone()
        } else {
            None
        };

        // Original tab visibility: Sections/Meta only for installed packs, HF
        // disabled without a repository; an unavailable active tab falls back
        // to Overview. The top toolbar already normalised the same state
        // before choosing the Models vs Benchmark menu.
        self.normalize_params_tab(Some(row));
        let installed = row.local;
        let has_repo = !row.repo.is_empty();

        // Fixed framed tab bar (QTabWidget documentMode look with a
        // connected bordered pane): stays at the top while the content
        // below scrolls. Sections/Meta appear only for installed packs; HF
        // is disabled without a repository.
        let mut spec_ptabs: Vec<(PTab, widgets::TabSpec)> = Vec::new();
        spec_ptabs.push((PTab::Overview, widgets::TabSpec::new(i18n::tr("Overview"))));
        if installed {
            // «Model settings» (Russian label «Настройка») goes right AFTER
            // Overview (user request 28.12.2026: «помести после обзора,
            // назови настройка»).
            spec_ptabs.push((
                PTab::ModelSettings,
                widgets::TabSpec::new(i18n::tr("Model settings")),
            ));
            // Benchmark is a data-pane tab directly after model settings;
            // the toolbar and context-menu entries were removed deliberately.
            spec_ptabs.push((PTab::Bench, widgets::TabSpec::new(i18n::tr("Benchmark"))));
            spec_ptabs.push((PTab::Sections, widgets::TabSpec::new(i18n::tr("Sections"))));
            spec_ptabs.push((PTab::Meta, widgets::TabSpec::new(i18n::tr("Pack Metadata"))));
        }
        spec_ptabs.push((
            PTab::Hf,
            widgets::TabSpec::new(i18n::tr("HF")).enabled(has_repo),
        ));
        let selected_idx = spec_ptabs
            .iter()
            .position(|(p, _)| *p == self.params_tab)
            .unwrap_or(0);
        let specs: Vec<widgets::TabSpec> = spec_ptabs.iter().map(|(_, s)| s.clone()).collect();
        // User request 01.01.2027 («тут тоже самое», после «полосы тулбара/
        // табов = фон окна»): the params tab strip sits directly on the page
        // backdrop — no lighter strip band over the window backdrop.
        let bar = widgets::tab_bar_on_backdrop(ui, "models_params_tabs", &specs, selected_idx);
        if let Some(idx) = bar.clicked {
            if let Some((ptab, _)) = spec_ptabs.get(idx) {
                self.params_tab = *ptab;
            }
        }
        // Tables inside the right «Parameters» pane never scale with the
        // global Ctrl+wheel zoom (user request 26.12.2026): suppress it for
        // the whole pane content (Overview/Sections/Meta/HF tables, the
        // metadata tree and its header/placeholder rows).
        let _zoom_guard = widgets::ZoomSuppressGuard::enter();
        widgets::tab_pane(ui, &bar, |ui| {
            let h = ui.available_height().max(40.0);
            // Pack Metadata is a QTreeWidget-style tree with its own filter
            // header and scroll area; the other tabs scroll as whole pages.
            if self.params_tab == PTab::Meta {
                self.ui_params_meta(ui, cache.as_ref());
                return;
            }
            if self.params_tab == PTab::ModelSettings {
                self.ui_params_model_settings(ui, row);
                return;
            }
            if self.params_tab == PTab::Bench {
                self.ui_params_bench(ui, row);
                return;
            }
            egui::ScrollArea::vertical()
                .id_salt("models_params_scroll")
                .auto_shrink([false, false])
                .max_height(h)
                .show(ui, |ui| match self.params_tab {
                    PTab::Overview => self.ui_params_overview(ui, row, cache.as_ref()),
                    PTab::Sections => self.ui_params_sections(ui, row, cache.as_ref()),
                    PTab::Meta | PTab::ModelSettings | PTab::Bench => {}
                    PTab::Hf => self.ui_params_hf(ui, row),
                });
        });
    }

    /// «Model settings» tab: edits the engine-config entry for the selected
    /// installed row and previews its fit plan on this machine. Keyed by the
    /// row's config name (part 1 for multi-part packs), so selecting another
    /// model resets the editor; the debounced plan preview is polled while the
    /// tab is on screen. Saving while the engine runs asks to restart it and
    /// `poll_results` reports any error.
    fn ui_params_model_settings(&mut self, ui: &mut Ui, row: &ViewRow) {
        let key = row.config_name();
        let stale = self
            .model_settings
            .as_ref()
            .map(|s| s.model_key() != key)
            .unwrap_or(true);
        if stale {
            self.model_settings = Some(ModelSettingsTab::open(&self.shared, &key));
        }
        let shared = self.shared.clone();
        // Header state follows the SELECTED model (user report 28.12.2026:
        // «на любой выбранной модели пишет запущен!»): «Running» only when
        // this row is actually loaded in the engine, otherwise «Stopped»
        // like the desktop editor's running flag for the edited model.
        let loaded = self.row_is_loaded(row);
        let busy = self.restart_rx.is_some();
        let mut restart_fallback: Option<String> = None;
        if let Some(tab) = self.model_settings.as_mut() {
            tab.set_running(loaded);
            tab.set_restart_busy(busy);
            tab.poll(ui.ctx(), &shared);
            tab.render(ui, &shared);
            if tab.take_restart_request() {
                restart_fallback = Some(tab.model_title().to_string());
            }
        }
        if let Some(fallback) = restart_fallback {
            let target = self.reload_target(&fallback);
            self.spawn_engine_restart(&target);
        }
    }

    /// «Benchmark» tab body for one installed model. The toolbar is painted
    /// by [`ModelsApp::render`] in the page's top panel, not inside this tab.
    fn ui_params_bench(&mut self, ui: &mut Ui, row: &ViewRow) {
        self.ensure_bench_for_row(row);
        if let Some(bench) = self.bench.as_mut() {
            bench.render_embedded_body(ui);
        }
    }

    /// Which model the restart should reload after Save: the model loaded in
    /// the engine right now (so it comes back with the saved settings), the
    /// edited entry's alias as fallback when nothing is loaded.
    fn reload_target(&self, fallback: &str) -> String {
        let loaded = self
            .shared
            .loaded_models
            .lock()
            .map(|v| v.clone())
            .unwrap_or_default();
        if !loaded.is_empty() {
            return reload_target_from_loaded(&loaded, fallback);
        }
        // The swap poll may not have updated shared.loaded_models yet; use
        // our own `/v1/models` snapshot.
        let mut from_states: Vec<String> = self
            .server_model_states
            .iter()
            .filter(|(_, v)| {
                crate::engine::is_loaded_server_state(&crate::engine::normalize_server_state(v))
            })
            .map(|(k, _)| k.clone())
            .collect();
        from_states.sort();
        reload_target_from_loaded(&from_states, fallback)
    }

    fn spawn_engine_restart(&mut self, reload_model: &str) {
        if self.restart_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.restart_rx = Some(rx);
        if let Some(tab) = self.model_settings.as_mut() {
            tab.set_restart_busy(true);
        }
        let shared = self.shared.clone();
        let reload_model = reload_model.trim().to_string();
        std::thread::spawn(move || {
            let res = crate::ui::main_window::restart_engine(&shared, &reload_model);
            let _ = tx.send(res);
        });
    }

    fn ui_params_overview(&mut self, ui: &mut Ui, row: &ViewRow, cache: Option<&ParamsCache>) {
        // Engine docs/models/models.json entry (lazily loaded once): drives the
        // type badge, engine notes and the Overview facts (original parity).
        if row.local && self.engine_reg.is_none() {
            let service = {
                let svc = self.shared.config().service.trim().to_string();
                if svc.is_empty() {
                    crate::paths::DEFAULT_SERVICE.to_string()
                } else {
                    svc
                }
            };
            self.engine_reg = Some(crate::gguf::load_engine_model_registry(
                &service,
                &self.shared.sudo,
            ));
        }
        let pack_name = cache.map(|c| c.meta.pack_name.clone()).unwrap_or_default();
        let entry = if row.local {
            crate::gguf::engine_registry_entry(
                self.engine_reg.as_deref().unwrap_or(&[]),
                &row.repo,
                &row.base,
                &pack_name,
            )
        } else {
            serde_json::Map::new()
        };

        // Repository link (original `_params_repo_html`: "Repository : link" or "—").
        ui.horizontal_wrapped(|ui| {
            ui.label(i18n::tr("Repository"));
            ui.label(":");
            if !row.repo.is_empty() {
                ui.hyperlink_to(&row.repo, format!("https://huggingface.co/{}", row.repo));
            } else {
                let pack = entry.get("pack").and_then(|v| v.as_str()).unwrap_or("");
                if pack.starts_with("http") {
                    ui.hyperlink_to(
                        pack.split("://").nth(1).unwrap_or("").trim_end_matches('/'),
                        pack,
                    );
                } else {
                    ui.label("—");
                }
            }
        });

        let mut title = if !pack_name.is_empty() {
            pack_name.clone()
        } else {
            row.base.clone()
        };
        let mut badges: Vec<String> = Vec::new();
        let entry_type = entry.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let experts = cache.map(|c| c.summary.experts).unwrap_or(0);
        if entry_type == "moe" || experts > 0 {
            badges.push(i18n::tr("MoE"));
        } else if entry_type == "dense" {
            badges.push(i18n::tr("dense"));
        }
        if cache.map(|c| c.meta.has_vision).unwrap_or(false) {
            badges.push(i18n::tr("vision"));
        }
        if cache.map(|c| c.meta.has_mtp).unwrap_or(false) {
            badges.push(i18n::tr("MTP"));
        }
        if !row.official {
            badges.push(i18n::tr("Third-party"));
        }
        if !badges.is_empty() {
            title.push_str(&format!(" · {}", badges.join(" · ")));
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(title).strong().size(15.0));
        });

        if let Some(c) = cache {
            let s = &c.summary;
            let mut meta_segments: Vec<String> = Vec::new();
            if !s.arch.is_empty() {
                meta_segments.push(s.arch.clone());
            }
            if s.block_count > 0 {
                meta_segments.push(format!("{} {}", i18n::tr("layers"), s.block_count));
            }
            if s.embedding > 0 {
                meta_segments.push(format!("{} {}", i18n::tr("hidden"), s.embedding));
            }
            if s.n_head > 0 {
                meta_segments.push(format!(
                    "{} {}/{}",
                    i18n::tr("heads"),
                    s.n_head,
                    if s.n_kv > 0 { s.n_kv } else { s.n_head }
                ));
            }
            if s.experts > 0 {
                let mut bits = format!("{} {}", i18n::tr("experts"), s.experts);
                if s.expert_used > 0 {
                    bits.push_str(&format!(" ({} {})", i18n::tr("active"), s.expert_used));
                }
                meta_segments.push(bits);
            }
            if !meta_segments.is_empty() {
                ui.label(
                    egui::RichText::new(meta_segments.join(" · "))
                        .small()
                        .weak(),
                );
            }
            // Engine note from the model registry, otherwise the model context.
            let notes = crate::gguf::engine_entry_notes(&entry);
            if let Some(note) = notes.first() {
                ui.label(egui::RichText::new(note).small());
            } else if s.context > 0 {
                ui.label(
                    egui::RichText::new(i18n::tr_f(
                        "Model max context: {ctx} tokens",
                        &[("ctx", &fmt_num(s.context as i64))],
                    ))
                    .small(),
                );
            }
        }
        ui.add_space(4.0);

        // Facts table (no borders — original `_facts_html` with cellspacing 0).
        let total_size = row.remote_size.unwrap_or(0);
        let mut done_bytes = 0i64;
        let mut any_dl = false;
        let part_names: Vec<&str> = if row.parts.is_empty() {
            vec![row.name.as_str()]
        } else {
            row.parts.iter().map(|p| p.name.as_str()).collect()
        };
        for name in &part_names {
            if let Some(st) = self.downloads.get(*name) {
                if let Ok(st) = st.lock() {
                    if st.downloaded > 0 {
                        done_bytes += st.downloaded;
                        any_dl = true;
                    } else if matches!(
                        st.phase,
                        TransferPhase::Running
                            | TransferPhase::Reconnecting
                            | TransferPhase::Pending
                    ) && st.total > 0
                    {
                        done_bytes += (st.total as f64 * (st.pct / 100.0)) as i64;
                        any_dl = true;
                    }
                }
            }
        }
        let dl_line = if any_dl && total_size > 0 {
            Some(format!(
                "{} / {} ({:.2}%)",
                i18n::format_bytes(Some(done_bytes)),
                i18n::format_bytes(Some(total_size)),
                done_bytes as f64 * 100.0 / total_size as f64
            ))
        } else {
            None
        };

        // Facts grid: bordered, auto-width, wrapped values (original
        // `_facts_html` two-column table, now rendered as a real grid table).
        let mut facts: Vec<(String, UiCell)> = Vec::new();
        facts.push((
            i18n::tr("Status"),
            UiCell::new(row.status.clone().unwrap_or_else(|| "—".to_string())),
        ));
        if row.local {
            facts.push((
                i18n::tr("Disk size"),
                UiCell::new(i18n::format_bytes(row.local_size)),
            ));
        }
        facts.push((
            i18n::tr("HF size"),
            UiCell::new(i18n::format_bytes(row.remote_size)),
        ));
        if let Some(line) = &dl_line {
            facts.push((i18n::tr("Downloaded"), UiCell::new(line.clone())));
        }
        if row.local {
            let mtime = if row.mtime.is_empty() {
                "—"
            } else {
                row.mtime.as_str()
            };
            facts.push((i18n::tr("Modified"), UiCell::new(mtime)));
            let path_str = row.path.to_string_lossy().to_string();
            let folder = row
                .path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| row.path.clone());
            facts.push((
                i18n::tr("Path"),
                UiCell::new(path_str)
                    .color(ui.visuals().hyperlink_color)
                    .tip_text(i18n::tr("Click to open the folder"))
                    .link_url(folder.to_string_lossy().to_string()),
            ));
        }
        if let Some((base, hashes)) = &self.sha_done {
            if base == &row.base && !hashes.is_empty() {
                let value = if hashes.len() > 1 {
                    hashes
                        .iter()
                        .enumerate()
                        .map(|(i, (_part, sha))| {
                            format!(
                                "{}: {}",
                                i18n::tr_f("Part {n}", &[("n", &(i + 1).to_string())]),
                                sha
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                } else {
                    hashes[0].1.clone()
                };
                facts.push((i18n::tr("SHA-256"), UiCell::new(value).mono()));
            }
        } else if !row.oid.is_empty() {
            facts.push((i18n::tr("SHA-256"), UiCell::new(row.oid.clone()).mono()));
        }
        let fact_rows = widgets::label_value_rows(&facts);
        let fact_out = widgets::auto_table(
            ui,
            AutoTableConfig::new("model_facts", &fact_rows, ui.available_width().max(120.0))
                .min_col(84.0)
                .stretch_last(true),
        );
        if let Some(url) = fact_out.clicked_link {
            let _ = open::that(url);
        }

        if cache.is_some() {
            ui.add_space(6.0);
            if crate::gguf::hardware_known() {
                ui.label(egui::RichText::new(i18n::tr("Hardware")).strong());
                ui.label(
                    egui::RichText::new(
                        crate::gguf::format_hw_hardware(&crate::gguf::get_hardware()).join(" · "),
                    )
                    .small(),
                );
            }
            if let Some(c) = cache {
                let advice = crate::gguf::build_model_advice(
                    row.local_size.unwrap_or(0),
                    &c.summary,
                    &crate::gguf::get_hardware(),
                );
                if !advice.is_empty() {
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(i18n::tr("Recommendations")).strong());
                    for a in advice {
                        ui.label(egui::RichText::new(format!("• {a}")).small());
                    }
                }
            }
        } else if row.local {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(i18n::tr("Reading pack metadata…"))
                    .small()
                    .weak(),
            );
        }

        // Last benchmark record line (original overview).
        let hist = crate::bench::load_bench_history();
        let rows = hist.get(&row.name).and_then(|v| v.as_array());
        if let Some(first) = rows.and_then(|v| v.first()) {
            let when = first.get("when").and_then(|v| v.as_str()).unwrap_or("");
            let dur = first.get("dur").and_then(|v| v.as_i64()).unwrap_or(0);
            let ok = first.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            let state = if ok {
                i18n::tr("Done")
            } else {
                i18n::tr("Failed")
            };
            let dur_str = crate::bench::format_bench_elapsed(dur);
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(i18n::tr_f(
                    "Last benchmark: {when} · {state} · {dur}",
                    &[("when", when), ("state", &state), ("dur", &dur_str)],
                ))
                .small(),
            );
        }
    }

    fn ui_params_sections(&mut self, ui: &mut Ui, row: &ViewRow, cache: Option<&ParamsCache>) {
        if !row.local {
            ui.label(
                egui::RichText::new(i18n::tr(
                    "The model is not installed — only the overview is available.",
                ))
                .weak(),
            );
            return;
        }
        let Some(cache) = cache else {
            ui.label(egui::RichText::new(i18n::tr("Sections")).strong());
            return;
        };
        let total: i64 = cache
            .header
            .sections
            .iter()
            .map(|s| s.size as i64)
            .sum::<i64>()
            .max(1);
        let caption = if cache.header.sections.is_empty() {
            i18n::tr("Sections").to_string()
        } else {
            let size = i18n::format_bytes(Some(
                (cache.header.total_size as i64)
                    .max(row.local_size.unwrap_or(0))
                    .max(total),
            ));
            let total_caption = i18n::tr_f(
                "total {n} · {size}",
                &[
                    ("n", &cache.header.sections.len().to_string()),
                    ("size", &size),
                ],
            );
            format!("{} · {}", i18n::tr("Sections"), total_caption)
        };
        ui.label(egui::RichText::new(caption).strong());
        ui.add_space(4.0);

        let mut secs: Vec<&crate::gguf::BasaltSection> = cache.header.sections.iter().collect();
        let sort = self.sections_sort;
        secs.sort_by(|a, b| {
            if sort.0 == 0 {
                a.name.to_lowercase().cmp(&b.name.to_lowercase())
            } else {
                a.size.cmp(&b.size)
            }
        });
        if sort.1 {
            secs.reverse();
        }
        let headers: [String; 3] = [i18n::tr("Section"), i18n::tr("Size"), i18n::tr("Share")];
        let ui_rows: Vec<UiRow> = secs
            .iter()
            .map(|sec| {
                let share = sec.size as f64 * 100.0 / total as f64;
                let mut name_cell = UiCell::new(sec.name.clone()).mono();
                if !sec.sha256.is_empty() {
                    name_cell = name_cell.tip_text(sec.sha256.clone());
                }
                UiRow::new(vec![
                    name_cell,
                    UiCell::new(i18n::format_bytes(Some(sec.size as i64))).right(),
                    UiCell::new(format!("{share:.1} %")).right(),
                ])
            })
            .collect();
        let (outcome, _kbd_region) = widgets::keyboard_region(ui, "models_sections_kbd", |ui| {
            widgets::table(
                ui,
                &mut self.sections_table,
                TableConfig::new("model_sections", &headers, &ui_rows)
                .sort(Some((sort.0, sort.1)))
                .sortable(true)
                // Original: col 0 Stretch, cols 1-2 ResizeToContents (manual
                // resize + double-click auto-fit still work on those).
                .stretch(Some(0))
                .fit_width(true)
                // Borderless list like Pack Metadata (user request
                // 31.12.2026: «убери рамку, сделай также как в метаданные
                // пака»): rows sit on the pane, header hairline only.
                .plain(true)
                .selected(self.sections_cursor)
                .row_height(24.0)
                .header_height(26.0),
            )
        });
        // Keyboard navigation (user request 02.01.2027): arrows / Tab page
        // the section cursor, scrolled into view.
        let (up, down, tab, shift_tab) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::Tab) && !i.modifiers.shift,
                i.key_pressed(egui::Key::Tab) && i.modifiers.shift,
            )
        });
        let tab_gate = ui
            .input(|i| i.pointer.hover_pos())
            .and_then(|p| outcome.row_rects.iter().position(|r| r.contains(p)))
            .is_some();
        if ((up || down) || (tab_gate && (tab || shift_tab))) && !ui_rows.is_empty() {
            let cur = self.sections_cursor.unwrap_or(usize::MAX);
            let next = if down || (tab_gate && tab) {
                if cur == usize::MAX {
                    0
                } else {
                    (cur + 1).min(ui_rows.len() - 1)
                }
            } else if cur == usize::MAX {
                ui_rows.len() - 1
            } else {
                cur.saturating_sub(1)
            };
            self.sections_cursor = Some(next);
            if let Some(rect) = outcome.row_rects.get(next) {
                ui.scroll_to_rect(*rect, Some(egui::Align::Center));
            }
        }
        if let Some(col) = outcome.sort_click {
            if self.sections_sort.0 == col {
                self.sections_sort.1 = !self.sections_sort.1;
            } else {
                self.sections_sort.0 = col;
                // Numeric columns (Size/Share) start descending; Section asc.
                self.sections_sort.1 = col != 0;
            }
            self.sections_table.refit();
        }
        if cache.header.sections.is_empty() {
            ui.label(i18n::tr("No sections."));
        }
    }

    fn ui_params_meta(&mut self, ui: &mut Ui, cache: Option<&ParamsCache>) {
        // Original `_render_meta_tab`: prefix groups (single-segment keys under
        // "—"), ordered general / arch / tokenizer / rest, expandable group
        // rows with direct-key counts, indented children, shortened values and
        // tooltips, and a filter that hides empty groups while expanding all
        // matches. Rendered as a QTreeWidget-style tree/list, not a grid table.
        let meta_resp = ui.add(
            widgets::text_field(&mut self.meta_filter)
                .hint_text(i18n::tr("Filter parameters…"))
                .font(egui::TextStyle::Monospace),
        );
        if widgets::field_clear_button(
            ui,
            meta_resp.rect,
            !self.meta_filter.trim().is_empty(),
            &i18n::tr("Clear filter"),
        ) {
            self.meta_filter.clear();
        }
        ui.add_space(4.0);

        let Some(cache) = cache else {
            paint_meta_placeholder(
                ui,
                &i18n::tr("No readable pack metadata (not a .basalt v2 file?)"),
            );
            return;
        };
        let kv = &cache.meta.gguf_kv;
        if kv.is_empty() {
            paint_meta_placeholder(
                ui,
                &i18n::tr("No readable pack metadata (not a .basalt v2 file?)"),
            );
            return;
        }

        let groups = build_meta_groups(kv, &cache.summary.arch);

        let needle = self.meta_filter.trim().to_lowercase();
        if self.meta_filter_applied != self.meta_filter {
            self.meta_filter_applied = self.meta_filter.clone();
            // Filter change: expand all with a filter, collapse all when it
            // is cleared (original `_apply_meta_filter_rows`).
            self.meta_expanded = meta_filter_expansion(&groups, &needle);
        }

        if let Some(group) = render_meta_tree(ui, &groups, &needle, &self.meta_expanded) {
            if self.meta_expanded.contains(&group) {
                self.meta_expanded.remove(&group);
            } else {
                self.meta_expanded.insert(group);
            }
        }
    }

    fn ui_params_hf(&mut self, ui: &mut Ui, row: &ViewRow) {
        // Original `_render_hf_tab` / `_render_hf_payload`: a single
        // QTextBrowser document built with setMarkdown().
        if row.repo.is_empty() {
            return;
        }
        // Keep only the selected repo's model card in memory (user request
        // 22.12.2026): drop a readme belonging to another repo on selection
        // change; it is refetched on return.
        if self
            .hf_readme
            .as_ref()
            .map(|r| r.repo != row.repo)
            .unwrap_or(false)
        {
            self.hf_readme = None;
        }
        self.start_hf_info(&row.repo);
        // Borrowed, never cloned: the card text renders straight from the
        // single-slot normalised string (no per-frame copy / re-normalise).
        let info = self.hf_cache.get(&row.repo);
        let readme: Option<&str> = self
            .hf_readme
            .as_ref()
            .filter(|r| r.repo == row.repo)
            .map(|r| r.norm.as_str());
        match info {
            Some(info) => {
                // Facts as a borderless auto-width two-column list (user
                // request 31.12.2026: «в HF рамка тоже не нужна»), followed
                // by a separator and the wrapped README Markdown
                // (same content/order as `_render_hf_payload`).
                let mut facts: Vec<(String, UiCell)> = Vec::new();
                if !row.repo.is_empty() {
                    facts.push((
                        i18n::tr("Repository"),
                        UiCell::new(row.repo.clone())
                            .link_url(format!("https://huggingface.co/{}", quote_repo(&row.repo)))
                            .color(ui.visuals().hyperlink_color),
                    ));
                }
                if !info.license.is_empty() {
                    facts.push((i18n::tr("License"), UiCell::new(info.license.clone())));
                }
                if !info.tags.is_empty() {
                    facts.push((i18n::tr("Tags"), UiCell::new(info.tags.join(", "))));
                }
                if let Some(likes) = info.likes {
                    facts.push((i18n::tr("Likes"), UiCell::new(likes.to_string())));
                }
                if let Some(downloads) = info.downloads {
                    facts.push((i18n::tr("Downloads"), UiCell::new(fmt_num(downloads))));
                }
                if !info.last_modified.is_empty() {
                    facts.push((i18n::tr("Updated"), UiCell::new(info.last_modified.clone())));
                }
                if !facts.is_empty() {
                    let fact_rows = widgets::label_value_rows(&facts);
                    let out = widgets::auto_table(
                        ui,
                        AutoTableConfig::new(
                            "hf_facts",
                            &fact_rows,
                            ui.available_width().max(120.0),
                        )
                        .min_col(84.0)
                        .stretch_last(true)
                        // Borderless like Pack Metadata (user request
                        // 31.12.2026: «в HF рамка тоже не нужна»).
                        .plain(true),
                    );
                    if let Some(url) = out.clicked_link {
                        ui.ctx().open_url(egui::OpenUrl::same_tab(url));
                    }
                }
                match readme {
                    Some(text) if !text.is_empty() => {
                        ui.add_space(10.0);
                        // Already normalised at fetch time: no per-frame copy.
                        render_markdown_normalized(ui, text);
                    }
                    _ => {
                        if !info.meta_ok {
                            let mut line = i18n::tr("Model card unavailable");
                            if !info.meta_err.is_empty() {
                                line.push_str(&format!(": {}", info.meta_err));
                            }
                            render_markdown_normalized(ui, &line);
                        }
                    }
                }
            }
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(i18n::tr("Loading model card…"));
                });
            }
        }
    }
}

impl Drop for ModelsApp {
    fn drop(&mut self) {
        if self.split_dirty {
            self.persist_split();
        }
    }
}

/// One creation run at a time per process (original guard
/// `self._make_torrent_worker is not None`).
static MAKE_BUSY: AtomicBool = AtomicBool::new(false);

/// Magnet for a registered model (original `_copy_magnet`): info hash,
/// trackers plus local peer/web-seed hints.
fn magnet_link_for_registry(name: &str) -> Option<String> {
    let reg = crate::torrent::load_torrent_registry();
    let obj = reg.get(name).and_then(|v| v.as_object())?;
    let info_hash = obj
        .get("info_hash")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut trackers: Vec<String> = obj
        .get("trackers")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|t| t.as_str())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default();
    if trackers.is_empty() {
        trackers = crate::torrent::DEFAULT_TORRENT_TRACKERS
            .iter()
            .map(|s| s.to_string())
            .collect();
    }
    let seeding_port = obj
        .get("seeding_port")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u16;
    let webseed_port = obj
        .get("webseed_port")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u16;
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
    let hints = if seeding_port > 0 {
        crate::torrent::peer_hints_for_port(seeding_port)
    } else {
        Vec::new()
    };
    let ws = if webseed_port > 0 && !files.is_empty() {
        crate::torrent::web_seed_hints_for_port(&files, webseed_port)
    } else {
        Vec::new()
    };
    Some(crate::torrent::magnet_link_with_hints(
        &info_hash, name, &trackers, &hints, &ws,
    ))
}

/// Original `_model_pack_base`: base of a multi-part pack name, `None` for a
/// plain file without a `-NN` part suffix.
fn pack_base_of(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".basalt").unwrap_or(name);
    let re = Regex::new(r"^(.*)-\d{2}$").unwrap();
    re.captures(stem)
        .map(|c| c.get(1).map(|m| m.as_str().to_string()).unwrap_or_default())
}

/// Original `_start_make_torrent` entries/title: a multi-part pack becomes one
/// torrent titled with the pack base; a plain file is created as itself.
fn make_torrent_entries(r: &ViewRow, models_dir: &Path) -> (Vec<(String, PathBuf)>, String) {
    if r.parts.is_empty() {
        let path = if r.path.is_file() {
            r.path.clone()
        } else {
            models_dir.join(&r.name)
        };
        (vec![(r.name.clone(), path)], r.name.clone())
    } else {
        let base = pack_base_of(&r.parts[0].name).unwrap_or_else(|| r.name.clone());
        let entries = r
            .parts
            .iter()
            .map(|p| (p.name.clone(), models_dir.join(&p.name)))
            .collect();
        (entries, base)
    }
}

/// Registry entry for a freshly created `.torrent` — merged into any existing
/// record (download metadata, ports, … survive) and carrying the validation
/// signature + format marker so the next seeding start reuses the file
/// instead of re-hashing it. The created torrent is stopped: `seeding=false,
/// paused=true, downloading=false`, no error (single lifecycle source with
/// [`crate::torrent::seeder::apply_seeding_flags`]).
fn created_torrent_registry_entry(
    existing: Option<&serde_json::Map<String, serde_json::Value>>,
    title: &str,
    info_hash: &str,
    total: i64,
    piece_length: i64,
    rels: &[String],
    sizes: &[i64],
    trackers: &[String],
    out_path: &std::path::Path,
    validated: Option<&serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    use serde_json::json;
    let mut entry = existing.cloned().unwrap_or_default();
    entry.insert("name".to_string(), json!(title));
    entry.insert("info_hash".to_string(), json!(info_hash));
    entry.insert("size".to_string(), json!(total));
    entry.insert("piece_length".to_string(), json!(piece_length));
    entry.insert("files".to_string(), json!(rels));
    entry.insert("file_sizes".to_string(), json!(sizes));
    entry.insert("trackers".to_string(), json!(trackers));
    crate::torrent::seeder::apply_seeding_flags(&mut entry, false, true, false, None);
    entry.insert(
        "torrent_path".to_string(),
        json!(out_path.to_string_lossy()),
    );
    entry.insert("path".to_string(), json!(out_path.to_string_lossy()));
    entry.insert(
        "created".to_string(),
        json!(chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()),
    );
    entry.insert(
        "torrent_format".to_string(),
        json!(crate::torrent::seeder::TORRENT_FORMAT),
    );
    if let Some(v) = validated {
        entry.insert("validated".to_string(), v.clone());
    }
    entry
}

/// Pack base name: file name without `.basalt` and without a part suffix
/// (`NAME-02.basalt` → `NAME`), used for merged multi-part rows and titles.
fn base_pack_name(file_name: &str) -> String {
    let stem = file_name.strip_suffix(".basalt").unwrap_or(file_name);
    let re = Regex::new(r"^(.*)-\d{2}$").unwrap();
    re.captures(stem)
        .map(|c| c.get(1).map(|m| m.as_str().to_string()).unwrap_or_default())
        .unwrap_or_else(|| stem.to_string())
}

struct MetaRow {
    tail: String,
    shown: String,
    full: String,
    tip: String,
}

/// One Pack Metadata prefix group (QTreeWidget top-level item).
struct MetaGroup {
    name: String,
    items: Vec<MetaRow>,
}

/// Uniform row height (QTreeWidget `setUniformRowHeights(True)`).
const META_ROW_H: f32 = 24.0;
const META_HEADER_H: f32 = 24.0;
const META_INDENT: f32 = 20.0;
const META_PAD: f32 = 7.0;

/// Build the Pack Metadata tree model: keys grouped by all but the last
/// dot-separated segment (single-segment keys under "—"), children sorted by
/// `(tail, shown, full, tip)`, groups ordered by
/// `(bucket, group)` with general=0, arch/arch.*=1, tokenizer*=2, rest=3.
/// Mirrors `_render_meta_tab`.
fn build_meta_groups(
    kv: &serde_json::Map<String, serde_json::Value>,
    arch: &str,
) -> Vec<MetaGroup> {
    let mut groups_map: std::collections::BTreeMap<String, Vec<MetaRow>> =
        std::collections::BTreeMap::new();
    for (key, value) in kv {
        let parts: Vec<&str> = key.split('.').collect();
        let group = if parts.len() > 1 {
            parts[..parts.len() - 1].join(".")
        } else {
            "—".to_string()
        };
        let (shown, tip) = meta_value_text(value);
        let tail = parts.last().copied().unwrap_or("").to_string();
        groups_map.entry(group).or_default().push(MetaRow {
            tail,
            shown,
            full: key.clone(),
            tip,
        });
    }
    let bucket = |group: &str| -> (usize, String) {
        let b = if group == "general" {
            0
        } else if group == arch || group.starts_with(&format!("{arch}.")) {
            1
        } else if group.starts_with("tokenizer") {
            2
        } else {
            3
        };
        (b, group.to_string())
    };
    let mut groups: Vec<MetaGroup> = groups_map
        .into_iter()
        .map(|(name, mut items)| {
            items.sort_by(|a, b| {
                (&a.tail, &a.shown, &a.full, &a.tip).cmp(&(&b.tail, &b.shown, &b.full, &b.tip))
            });
            MetaGroup { name, items }
        })
        .collect();
    groups.sort_by_key(|g| bucket(&g.name));
    groups
}

/// `_apply_meta_filter_rows` haystack match: full key, tail and shown value,
/// all lowercase, needle already trimmed/lowercased.
fn meta_row_matches(row: &MetaRow, needle: &str) -> bool {
    needle.is_empty()
        || format!(
            "{} {} {}",
            row.full.to_lowercase(),
            row.tail.to_lowercase(),
            row.shown.to_lowercase()
        )
        .contains(needle)
}

/// A group is hidden while a filter is active when none of its children
/// match; with no filter every group stays visible.
fn meta_group_visible(group: &MetaGroup, needle: &str) -> bool {
    needle.is_empty() || group.items.iter().any(|row| meta_row_matches(row, needle))
}

/// `_apply_meta_filter_rows` expansion rule: a non-empty filter expands every
/// group (empty-hit groups are then hidden by `meta_group_visible`); clearing
/// the filter collapses everything.
fn meta_filter_expansion(groups: &[MetaGroup], needle: &str) -> HashSet<String> {
    if needle.is_empty() {
        HashSet::new()
    } else {
        groups.iter().map(|g| g.name.clone()).collect()
    }
}

/// Truncated display + tooltip for a gguf_kv value (original `_meta_value_text`):
/// lists show `[N]` with their joined values as tooltip (capped at 4000 chars),
/// strings longer than 64 chars show `first28…last16` with the full string.
/// Column 0 width for the Parameter column (QHeaderView ResizeToContents):
/// wide enough for the displayed child names and the header label, capped so
/// the Stretch Value column keeps useful room.
fn meta_col0_width(ui: &Ui, groups: &[MetaGroup], headers: &[String; 2], avail_w: f32) -> f32 {
    let style = ui.style().clone();
    let mono = widgets::scale_font(&egui::TextStyle::Monospace.resolve(&style));
    let body = widgets::scale_font(&egui::TextStyle::Body.resolve(&style));
    let header_w = ui.ctx().fonts_mut(|f| {
        f.layout_no_wrap(headers[0].clone(), body, Color32::WHITE)
            .size()
            .x
    });
    let mut desired = header_w + 2.0 * META_PAD;
    for g in groups {
        for r in &g.items {
            let w = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(r.tail.clone(), mono.clone(), Color32::WHITE)
                    .size()
                    .x
            });
            desired = desired.max(META_INDENT + 2.0 * META_PAD + w + 4.0);
        }
    }
    let cap = (avail_w - 140.0).max(90.0);
    let lo = cap.min(120.0);
    desired.min(cap).max(lo)
}

/// Paint the unbordered QTreeWidget header row ("Parameter" / "Value") and
/// return its rect.
fn paint_meta_header(ui: &mut Ui, headers: &[String; 2], avail_w: f32, col0_w: f32) -> egui::Rect {
    let zoom = widgets::table_zoom();
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(avail_w, META_HEADER_H * zoom),
        egui::Sense::hover(),
    );
    let painter = ui.painter().with_clip_rect(rect);
    // Photo-style table header (27.12.2026): bandless, uppercase weak
    // captions with a single hairline underneath.
    let style = ui.style().clone();
    let font = widgets::scale_font(&egui::TextStyle::Body.resolve(&style));
    let color = ui.visuals().weak_text_color();
    painter.hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        egui::Stroke::new(1.0, widgets::border_color(ui)),
    );
    let cols = [col0_w.max(0.0), (avail_w - col0_w).max(0.0)];
    let mut x = rect.left();
    for (i, w) in cols.iter().copied().enumerate() {
        let cell =
            egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(w, rect.height()));
        let head = headers.get(i).map(|s| s.to_uppercase()).unwrap_or_default();
        let galley = widgets::elide_galley(ui, &head, &font, color, (w - 2.0 * META_PAD).max(0.0));
        let pos = egui::pos2(
            cell.left() + META_PAD,
            cell.center().y - galley.size().y * 0.5,
        );
        ui.painter().with_clip_rect(cell).galley(pos, galley, color);
        x += w;
    }
    rect
}

/// Disabled placeholder item in the metadata tree (`_add_meta_placeholder`):
/// header stays visible, body shows a weak disabled message.
fn paint_meta_placeholder(ui: &mut Ui, message: &str) {
    let headers: [String; 2] = [i18n::tr("Parameter"), i18n::tr("Value")];
    let avail_w = ui.available_width().max(40.0);
    let col0_w = meta_col0_width(ui, &[], &headers, avail_w);
    paint_meta_header(ui, &headers, avail_w, col0_w);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(avail_w, META_ROW_H * widgets::table_zoom()),
        egui::Sense::hover(),
    );
    let style = ui.style().clone();
    let font = widgets::scale_font(&egui::TextStyle::Monospace.resolve(&style));
    let color = ui.visuals().weak_text_color();
    let galley = widgets::elide_galley(
        ui,
        message,
        &font,
        color,
        (avail_w - 2.0 * META_PAD).max(0.0),
    );
    let pos = egui::pos2(
        rect.left() + META_PAD,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().with_clip_rect(rect).galley(pos, galley, color);
}

/// Render the expandable Pack Metadata tree. Group rows are clickable to
/// collapse/expand (QTreeWidget arrow), children are indented in two columns
/// with wrapped tooltips on the full key and on a value tooltip that differs
/// from the shown text. Returns the clicked top-level group name, if any.
fn render_meta_tree(
    ui: &mut Ui,
    groups: &[MetaGroup],
    needle: &str,
    expanded: &HashSet<String>,
) -> Option<String> {
    let headers: [String; 2] = [i18n::tr("Parameter"), i18n::tr("Value")];
    let avail_w = ui.available_width().max(40.0);
    // Ctrl+wheel over the tree zooms every table (26.12.2026).
    widgets::wheel_zoom(ui, ui.available_rect_before_wrap());
    let zoom = widgets::table_zoom();
    let row_h = META_ROW_H * zoom;
    let col0_w = meta_col0_width(ui, groups, &headers, avail_w);
    paint_meta_header(ui, &headers, avail_w, col0_w);

    let filter_on = !needle.is_empty();
    let visuals = ui.visuals().clone();
    let hover_bg: egui::Color32 = crate::ui::theme::current(ui).tokens.table_hover.into();
    let text_color = visuals.text_color();
    let strong_color = visuals.strong_text_color();
    let arrow_color = visuals.weak_text_color();
    let mut clicked: Option<String> = None;

    let list_h = ui.available_height().max(60.0);
    egui::ScrollArea::vertical()
        .id_salt("model_meta_tree")
        .auto_shrink([false, false])
        .max_height(list_h)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let style = ui.style().clone();
            let mono = widgets::scale_font(&egui::TextStyle::Monospace.resolve(&style));
            let row_w = ui.available_width().max(40.0);
            for g in groups {
                if !meta_group_visible(g, needle) {
                    continue;
                }
                let hits: Vec<&MetaRow> = if filter_on {
                    g.items
                        .iter()
                        .filter(|r| meta_row_matches(r, needle))
                        .collect()
                } else {
                    g.items.iter().collect()
                };
                let is_expanded = expanded.contains(&g.name);
                // Top-level group row: arrow + bold group name + item count.
                let (rect, resp) =
                    ui.allocate_exact_size(egui::vec2(row_w, row_h), egui::Sense::click());
                if resp.hovered() {
                    ui.painter().rect_filled(rect, 0, hover_bg);
                }
                let arrow = if is_expanded { "▾" } else { "▸" };
                let arrow_galley = ui
                    .ctx()
                    .fonts_mut(|f| f.layout_no_wrap(arrow.to_owned(), mono.clone(), arrow_color));
                let arrow_w = arrow_galley.size().x;
                let arrow_pos = egui::pos2(
                    rect.left() + META_PAD,
                    rect.center().y - arrow_galley.size().y * 0.5,
                );
                ui.painter()
                    .with_clip_rect(rect)
                    .galley(arrow_pos, arrow_galley, arrow_color);
                let label = format!("{} · {}", g.name, g.items.len());
                let galley = widgets::elide_galley(
                    ui,
                    &label,
                    &mono,
                    strong_color,
                    (row_w - 2.0 * META_PAD - arrow_w - 6.0).max(0.0),
                );
                let pos = egui::pos2(
                    rect.left() + META_PAD + arrow_w + 6.0,
                    rect.center().y - galley.size().y * 0.5,
                );
                ui.painter()
                    .with_clip_rect(rect)
                    .galley(pos, galley, strong_color);
                if resp.clicked() {
                    clicked = Some(g.name.clone());
                }
                if !is_expanded {
                    continue;
                }
                // Indented children: tail in column 0, shown value in column 1.
                for r in hits {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.add_space(META_INDENT);
                        let name_w = (col0_w - META_INDENT).max(20.0);
                        let value_w = (row_w - col0_w).max(20.0);
                        let (name_rect, name_resp) =
                            ui.allocate_exact_size(egui::vec2(name_w, row_h), egui::Sense::hover());
                        let ng = widgets::elide_galley(
                            ui,
                            &r.tail,
                            &mono,
                            text_color,
                            (name_w - 2.0 * META_PAD).max(0.0),
                        );
                        let npos = egui::pos2(
                            name_rect.left() + META_PAD,
                            name_rect.center().y - ng.size().y * 0.5,
                        );
                        ui.painter()
                            .with_clip_rect(name_rect)
                            .galley(npos, ng, text_color);
                        let _ = name_resp.on_hover_text(i18n::wrap_tip(&r.full, 50));

                        let (value_rect, value_resp) = ui
                            .allocate_exact_size(egui::vec2(value_w, row_h), egui::Sense::hover());
                        let vg = widgets::elide_galley(
                            ui,
                            &r.shown,
                            &mono,
                            text_color,
                            (value_w - 2.0 * META_PAD).max(0.0),
                        );
                        let vpos = egui::pos2(
                            value_rect.left() + META_PAD,
                            value_rect.center().y - vg.size().y * 0.5,
                        );
                        ui.painter()
                            .with_clip_rect(value_rect)
                            .galley(vpos, vg, text_color);
                        if !r.tip.is_empty() && r.tip != r.shown {
                            let _ = value_resp.on_hover_text(i18n::wrap_tip(&r.tip, 50));
                        }
                    });
                }
            }
        });
    clicked
}

/// Truncated display + tooltip for a gguf_kv value (original `_meta_value_text`):
/// lists show `[N]` with their joined values as tooltip (capped at 4000 chars),
/// strings longer than 64 chars show `first28…last16` with the full string.

/// Original `RowProgressDelegate` geometry: filled width of the progress bar
/// over a row (`viewport_width * pct/100`, clamped).
fn progress_bar_fill(view_w: f64, pct: f64) -> f64 {
    view_w * (pct / 100.0).clamp(0.0, 1.0)
}

/// Original `_paint_sweep` geometry: walking band `(left, width)` — band is
/// `max(60, 25% of viewport)`, position walks the viewport plus margins with
/// the animation phase.
fn sweep_band(view_w: f64, phase: f64) -> (f64, f64) {
    let band: f64 = 60.0_f64.max(view_w * 0.25);
    (-band + phase * (view_w + 2.0_f64 * band), band)
}

/// Per-row state snapshot for the models table context menu (original
/// `_show_table_menu` inputs).
struct RowCtxInfo {
    installed: bool,
    /// The table shows HF search results (installed rows read «Installed»,
    /// mirroring `download_button_enabled` for the context menu).
    installed_in_search: bool,
    loaded: bool,
    loading: bool,
    update: bool,
    url: String,
    base: String,
    names: Vec<String>,
    has_partial: bool,
    reg: bool,
    seeded: bool,
}

/// Context menu items for one row, in the original's order (empty label =
/// separator; third element = enabled).
/// Right-click menu rows of the Models table: `(label, action id, enabled,
/// leading glyph)`. No separator strips and no «Править конфиг» (user request
/// 29.12.2026: «убрать разделительную полосу, убрать править конфиг»); every
/// row carries a vector glyph (user request 29.12.2026: «добавить в
/// контекстное мню значки, во всех контекстных меню»).
fn models_row_menu_items(
    info: &RowCtxInfo,
    dl: bool,
    sha_here: bool,
) -> Vec<(String, String, bool, Option<VectorIcon>)> {
    let mut items: Vec<(String, String, bool, Option<VectorIcon>)> = Vec::new();
    if info.installed {
        items.push((
            i18n::tr(if info.loaded {
                "Unload from Engine"
            } else {
                "Load into Engine"
            })
            .to_string(),
            "toggle_load".to_string(),
            !info.loading,
            Some(if info.loaded {
                VectorIcon::TriangleUp
            } else {
                VectorIcon::TriangleDown
            }),
        ));
    }
    if dl {
        items.push((
            i18n::tr("Stop Download").to_string(),
            "stop_dl".to_string(),
            true,
            Some(VectorIcon::Stop),
        ));
    } else if download_button_enabled(info.installed, info.installed_in_search, info.update) {
        // Same logic as the toolbar update button (user request 28.12.2026:
        // «обновить выбранную не должно появляться, если не нуждается в
        // обновлении, логика такая же как и с кнопкой обновления»): an
        // installed up-to-date row (or an installed row in the search view)
        // gets NO download/update entry at all; catalog rows keep Download
        // Model and installed rows with a found update get Update Selected.
        let label = if info.installed && info.update {
            i18n::tr("Update Selected")
        } else {
            i18n::tr("Download Model")
        };
        items.push((
            label.to_string(),
            "download".to_string(),
            !info.url.is_empty(),
            Some(VectorIcon::TriangleDown),
        ));
    }
    if info.installed || info.has_partial {
        items.push((
            i18n::tr("Delete Selected").to_string(),
            "delete".to_string(),
            !dl,
            Some(VectorIcon::Trash),
        ));
    }
    if info.installed {
        items.push((
            i18n::tr(if sha_here {
                "Cancel verification"
            } else {
                "Compute SHA-256"
            })
            .to_string(),
            if sha_here { "sha_cancel" } else { "sha" }.to_string(),
            true,
            // Hashtag glyph for the hash computation, matching the toolbar
            // cell (user request 29.12.2026: «значок посчитать sha256 …
            // значком хэштега»).
            Some(if sha_here {
                VectorIcon::Cancel
            } else {
                VectorIcon::Hash
            }),
        ));
    }
    // Benchmark is a Models data-pane tab now and must not duplicate itself
    // in the context menu. Find in torrents is available for every selected
    // row and uses the same torrent glyph as the toolbar.
    items.push((
        i18n::tr("Find in torrents…").to_string(),
        "torrents".to_string(),
        true,
        Some(VectorIcon::Torrents),
    ));
    if info.installed {
        items.push((
            i18n::tr(if info.reg {
                "Copy magnet link"
            } else {
                "Create torrent…"
            })
            .to_string(),
            if info.reg { "magnet" } else { "create_torrent" }.to_string(),
            true,
            Some(if info.reg {
                VectorIcon::Link
            } else {
                VectorIcon::Plus
            }),
        ));
    }
    if info.installed && info.reg {
        items.push((
            i18n::tr(if info.seeded {
                "Stop seeding"
            } else {
                "Start seeding"
            })
            .to_string(),
            if info.seeded { "stop_seed" } else { "seed" }.to_string(),
            true,
            Some(if info.seeded {
                VectorIcon::Stop
            } else {
                VectorIcon::Play
            }),
        ));
    }
    // The menu must not advertise actions that cannot work for this row.
    items.retain(|(_, _, enabled, _)| *enabled);
    items
}

/// Glyph for a word status in the Models table (user request 27.12.2026:
/// «глиф должен заменять статусное слово, отражать его»). Percentages and
/// byte sizes are progress data, not statuses, and never reach this mapping.
fn status_glyph(
    status: &str,
    up_to_date: &str,
    update_avail: &str,
    not_installed: &str,
    not_on_hf: &str,
) -> Option<VectorIcon> {
    if status == up_to_date {
        Some(VectorIcon::Check)
    } else if status == update_avail {
        Some(VectorIcon::Restart)
    } else if status == not_installed {
        Some(VectorIcon::CircleDashed)
    } else if status == not_on_hf {
        Some(VectorIcon::CloudOff)
    } else {
        None
    }
}

/// Status override for partial / corrupt downloads on disk (original
/// `_row_override` tail): `st_partial` with the percentage of `remote_size`
/// (or raw bytes when the size is unknown) and the `.part` path as tooltip;
/// `st_sha_bad` with the corrupt-part message and the renamed path.
fn partial_status_override(
    part: Option<&(bool, u64, String)>,
    remote_size: Option<i64>,
) -> Option<(&'static str, String, String)> {
    let (bad, size, path) = part?;
    if *bad {
        return Some((
            "st_sha_bad",
            i18n::tr_f(
                "Corrupt part: {size}",
                &[("size", &i18n::format_bytes(Some(*size as i64)))],
            ),
            i18n::tr_f(
                "SHA-256 mismatch — the app renamed the downloaded part, it cannot be resumed: {path}",
                &[("path", path)],
            ),
        ));
    }
    let total = remote_size.unwrap_or(0);
    let text = if total > 0 {
        format!("{:.2}%", *size as f64 * 100.0 / total as f64)
    } else {
        i18n::format_bytes(Some(*size as i64))
    };
    Some(("st_partial", text, path.clone()))
}

fn meta_value_text(value: &serde_json::Value) -> (String, String) {
    match value {
        serde_json::Value::Array(items) => {
            let joined = items.iter().map(meta_scalar).collect::<Vec<_>>().join(", ");
            let tip = if joined.chars().count() <= 4000 {
                joined
            } else {
                let mut cut: String = joined.chars().take(4000).collect();
                cut.push('…');
                cut
            };
            (format!("[{}]", items.len()), tip)
        }
        other => {
            let text = meta_scalar(other);
            if text.chars().count() > 64 {
                let chars: Vec<char> = text.chars().collect();
                let first: String = chars.iter().take(28).collect();
                let last: String = chars[chars.len() - 16..].iter().collect();
                (format!("{first}…{last}"), text)
            } else {
                (text.clone(), text)
            }
        }
    }
}

/// Python `str(value)` for a JSON value (booleans capitalised, null -> None).
fn meta_scalar(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Bool(true) => "True".to_string(),
        serde_json::Value::Bool(false) => "False".to_string(),
        serde_json::Value::Null => "None".to_string(),
        serde_json::Value::Array(_) => format_value(v),
        other => other.to_string(),
    }
}

/// Thousands separated by spaces (original's `self._num`).
fn fmt_num(v: i64) -> String {
    let neg = v < 0;
    let digits = v.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(c);
    }
    if neg { format!("-{out}") } else { out }
}

fn format_value(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(a) => a.iter().map(format_value).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    }
}

/// Markdown renderer for the HF model card — parity with the original's
/// `QTextBrowser.setMarkdown(...)`: headings (ATX and setext), paragraphs with
/// inline **bold** / *italic* / `code` / ~~strike~~ / [links](url), nested
/// bullet/ordered/task lists, GFM tables, fenced code blocks, blockquotes,
/// horizontal rules and inline HTML tags/entities.
#[derive(Clone, Copy, Default, PartialEq)]
struct MdStyle {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
}

#[derive(Clone)]
struct MdSeg {
    text: String,
    style: MdStyle,
    url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum MdListKind {
    Bullet,
    Ordered(i64),
    Task(bool),
}

struct MdListItem {
    level: usize,
    kind: MdListKind,
    content: String,
}

/// Render an already-normalised markdown document. The HF card is normalised
/// once at fetch time, so the per-frame `replace` copies (two full-document
/// buffers) never happen for it (user request 22.12.2026: memory).
fn render_markdown_normalized(ui: &mut Ui, normalized: &str) {
    let lines: Vec<&str> = normalized.lines().collect();
    // Clip for the copy-badge overlay: the badge must never paint (or take
    // clicks) over the bottom action row when the text is scrolled.
    let clip = ui.clip_rect();
    render_markdown_lines(ui, &lines, clip);
}

#[derive(Clone)]
struct LinkHit {
    start: usize,
    end: usize,
    url: String,
}

/// Lay out inline Markdown segments into one wrapping LayoutJob galley and
/// record the character ranges of links. Prose wraps at word boundaries with
/// the engine's any-character fallback for very long tokens; code uses
/// anywhere breaking so commands cannot overflow the pane.
fn layout_inline(
    ui: &Ui,
    segs: &[MdSeg],
    heading: Option<usize>,
    force_bold: bool,
    max_width: f32,
    break_anywhere: bool,
) -> (std::sync::Arc<egui::Galley>, Vec<LinkHit>) {
    let style = ui.style().clone();
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = max_width.max(20.0);
    job.wrap.break_anywhere = break_anywhere;
    let mut hits: Vec<LinkHit> = Vec::new();
    let mut char_pos = 0usize;
    for seg in segs {
        if seg.text.is_empty() {
            continue;
        }
        let count = seg.text.chars().count();
        let start = char_pos;
        char_pos += count;
        let mut rt = RichText::new(seg.text.clone());
        if force_bold || seg.style.bold {
            rt = rt.strong();
        }
        if seg.style.italic {
            rt = rt.italics();
        }
        if seg.style.strike {
            rt = rt.strikethrough();
        }
        if seg.style.code {
            rt = rt.code();
        }
        if let Some(level) = heading {
            let size = match level {
                1 => 22.0,
                2 => 19.0,
                3 => 16.0,
                4 => 15.0,
                _ => 14.0,
            };
            rt = rt.size(size).strong();
        }
        if let Some(url) = &seg.url {
            rt = rt.color(ui.visuals().hyperlink_color);
            hits.push(LinkHit {
                start,
                end: char_pos,
                url: url.clone(),
            });
        }
        rt.append_to(
            &mut job,
            &style,
            egui::FontSelection::Default,
            egui::Align::Center,
        );
    }
    let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
    (galley, hits)
}

fn hit_link(galley: &egui::Galley, hits: &[LinkHit], rel: egui::Vec2) -> Option<String> {
    if hits.is_empty() {
        return None;
    }
    let idx = galley.cursor_from_pos(rel).index.0;
    hits.iter()
        .find(|h| idx >= h.start && idx < h.end)
        .map(|h| h.url.clone())
}

fn render_inline(ui: &mut Ui, segs: &[MdSeg], heading: Option<usize>, force_bold: bool) {
    let max_width = ui.available_width().max(20.0);
    let (galley, hits) = layout_inline(ui, segs, heading, force_bold, max_width, false);
    let response = ui.add(
        egui::Label::new(egui::WidgetText::Galley(galley.clone())).sense(egui::Sense::click()),
    );
    let pointer = ui.input(|i| i.pointer.hover_pos());
    if let Some(p) = pointer {
        if let Some(rel) = response.rect.contains(p).then(|| p - response.rect.min) {
            if let Some(url) = hit_link(&galley, &hits, rel) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                if response.clicked() {
                    ui.ctx().open_url(egui::OpenUrl::same_tab(url));
                }
            }
        }
    }
}

/// `true` when the published active-download job list differs from `jobs`.
#[allow(dead_code)]
fn shared_transfer_details_changed(shared: &Shared, jobs: &[(String, String)]) -> bool {
    let cur = shared
        .transfer_details
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    cur != jobs
}

/// Narrow right padding reserved for the top-right copy badge so code text
/// never runs under it.
const CODE_COPY_RIGHT_PAD: f32 = 26.0;

fn render_code_block(ui: &mut Ui, code_lines: &[&str], clip: Rect) {
    let code_text = code_lines.join("\n");
    let outer_w = ui.available_width().max(96.0);
    let margin = 6.0f32;
    let inner_w = (outer_w - 2.0 * margin).max(48.0);
    let wrap_w = (inner_w - CODE_COPY_RIGHT_PAD).max(48.0);
    let badge_id = ui.next_auto_id();
    let fb_id = badge_id.with("copy_feedback");
    let now = ui.input(|i| i.time);
    let copied_until: f64 = ui
        .ctx()
        .data_mut(|d| d.get_temp::<f64>(fb_id))
        .unwrap_or(0.0);
    let frame_rect = egui::Frame::new()
        .fill(ui.visuals().extreme_bg_color)
        .inner_margin(margin)
        .show(ui, |ui| {
            // Constrain content to the pane width so long lines wrap instead
            // of widening the block and pushing the overlay badge off-screen.
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            if code_lines.is_empty() {
                ui.add_space(6.0);
            }
            let style = ui.style().clone();
            let mut base_font = egui::TextStyle::Monospace.resolve(&style);
            base_font.size = 13.0;
            let color = ui.visuals().strong_text_color();
            let line_h = ui.ctx().fonts_mut(|f| f.row_height(&base_font));
            for line in code_lines {
                if line.trim_end().is_empty() {
                    ui.add_space(line_h);
                    continue;
                }
                let mut job = egui::text::LayoutJob::default();
                job.wrap.max_width = wrap_w;
                job.wrap.break_anywhere = true;
                let mut format = egui::text::TextFormat::default();
                format.font_id = base_font.clone();
                format.color = color;
                job.append(line, 0.0, format);
                let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
                ui.add(egui::Label::new(egui::WidgetText::Galley(galley)));
            }
        })
        .response
        .rect;

    // Copy badge overlays the top-right corner (no reserved top row).
    let badge_pos = egui::pos2(
        frame_rect.right() - margin - 22.0,
        frame_rect.top() + margin,
    );
    // The badge is clipped to the enclosing scroll viewport: when the block
    // scrolls out it must not paint (or take clicks) over the bottom buttons.
    let badge_rect = Rect::from_min_size(badge_pos, egui::vec2(22.0, 20.0));
    let mut just_clicked = false;
    if clip.intersects(badge_rect) {
        egui::Area::new(badge_id)
            .order(egui::Order::Foreground)
            .fixed_pos(badge_pos)
            .show(ui.ctx(), |ui| {
                ui.set_clip_rect(clip);
                // No hardcoded colours: the glyph takes the theme's code-text
                // colour and sits on a theme-derived chip (same recipe as the
                // "Copied" pill), so it stays visible on any block fill in both
                // themes. The texture key carries the colour so a theme switch
                // can never reuse a stale palette.
                let tc = ui.visuals().strong_text_color();
                let glyph_color = (tc.r(), tc.g(), tc.b());
                let rgba = crate::icon::cached_mono_icon_with_color("copy", 16, glyph_color);
                let img = egui::ColorImage::from_rgba_unmultiplied([16, 16], &rgba);
                let tex = ui.ctx().load_texture_cached(
                    format!(
                        "glyph_copy_{}_{}_{}",
                        glyph_color.0, glyph_color.1, glyph_color.2
                    ),
                    egui::Id::unique(("glyph_copy", glyph_color.0, glyph_color.1, glyph_color.2)),
                    img,
                    egui::TextureOptions::LINEAR,
                );
                let chip = egui::Frame::new()
                    .fill(ui.visuals().window_fill)
                    .stroke(egui::Stroke::new(1.0, super::widgets::border_color(ui)))
                    .corner_radius(4.0)
                    .inner_margin(egui::Margin::same(2));
                let mut btn_resp = None;
                chip.show(ui, |ui| {
                    // Explicit centring: the glyph rect is derived from the
                    // allocated inner rect's centre, so the icon sits exactly
                    // mid-chip on both axes (Button::image layout left it
                    // crooked — user report).
                    let (rect, resp) =
                        ui.allocate_exact_size(egui::vec2(22.0, 20.0), egui::Sense::click());
                    ui.painter().image(
                        tex.id(),
                        egui::Rect::from_center_size(rect.center(), egui::vec2(14.0, 14.0)),
                        // uv = the full texture; Rect::EVERYTHING here sampled
                        // outside the texture (transparent edge) and painted an
                        // empty chip.
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                    btn_resp = Some(resp.on_hover_text(i18n::tr("Copy")));
                });
                let btn = btn_resp.unwrap();
                // Clicks outside the scroll viewport never reach the badge.
                let inside = ui
                    .input(|i| i.pointer.hover_pos())
                    .map(|p| clip.contains(p))
                    .unwrap_or(false);
                if btn.clicked() && inside {
                    ui.ctx().copy_text(code_text.clone());
                    ui.ctx().data_mut(|d| d.insert_temp(fb_id, now + 1.5));
                    just_clicked = true;
                }
            });
    }
    if (just_clicked || copied_until > now) && clip.intersects(badge_rect) {
        // Overlay feedback pill to the left of the badge (no layout jump).
        let fb_pos = egui::pos2(
            frame_rect.right() - margin - 22.0 - 52.0,
            frame_rect.top() + margin + 2.0,
        );
        egui::Area::new(badge_id.with("copied"))
            .order(egui::Order::Foreground)
            .fixed_pos(fb_pos)
            .show(ui.ctx(), |ui| {
                ui.set_clip_rect(clip);
                egui::Frame::new()
                    .fill(ui.visuals().window_fill)
                    .stroke(egui::Stroke::new(1.0, super::widgets::border_color(ui)))
                    .corner_radius(4)
                    .inner_margin(egui::Margin::symmetric(3, 1))
                    .show(ui, |ui| {
                        ui.label(
                            // The accent colour, not `selection.stroke`: after the
                            // selection-text fix the stroke is the on-accent white,
                            // which would vanish on the window-fill pill.
                            egui::RichText::new(i18n::tr("Copied"))
                                .small()
                                .color(crate::ui::theme::current(ui).tokens.accent),
                        );
                    });
            });
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(250));
    }
}

fn render_markdown_lines(ui: &mut Ui, lines: &[&str], clip: Rect) {
    let mut i = 0usize;
    let mut table_no = 0usize;
    while i < lines.len() {
        let raw = lines[i];
        if raw.trim().is_empty() {
            i += 1;
            continue;
        }

        // 1. Fenced code block (``` / ~~~).
        if let Some((fch, fcount)) = fence_marker(raw) {
            let mut code_lines: Vec<&str> = Vec::new();
            i += 1;
            while i < lines.len() {
                if is_fence_close(lines[i], fch, fcount) {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            render_code_block(ui, &code_lines, clip);
            ui.add_space(6.0);
            continue;
        }

        // 2. ATX heading.
        if let Some((level, content)) = atx_heading(raw) {
            let segs = parse_inline(content);
            render_inline(ui, &segs, Some(level), true);
            ui.add_space(5.0);
            i += 1;
            continue;
        }

        // 3. Thematic break.
        if is_thematic_break(raw) {
            ui.separator();
            ui.add_space(3.0);
            i += 1;
            continue;
        }

        // 4. Blockquote.
        if raw.trim_start().starts_with('>') {
            let mut quote = String::new();
            while i < lines.len() && lines[i].trim_start().starts_with('>') {
                let t = lines[i].trim_start();
                let mut rest = t.strip_prefix('>').unwrap_or(t);
                if rest.starts_with(' ') {
                    rest = &rest[1..];
                }
                quote.push_str(rest);
                quote.push('\n');
                i += 1;
            }
            let qlines: Vec<&str> = quote.lines().collect();
            ui.horizontal(|ui| {
                ui.add_space(14.0);
                ui.vertical(|ui| render_markdown_lines(ui, &qlines, clip));
            });
            ui.add_space(4.0);
            continue;
        }

        // 5. GFM table: header + delimiter row + body rows, rendered as a
        // bordered auto-width grid whose cells wrap inline segments.
        if raw.contains('|') && i + 1 < lines.len() && is_table_delimiter(lines[i + 1]) {
            let mut rows: Vec<Vec<String>> = vec![split_table_row(raw)];
            i += 2;
            while i < lines.len() {
                let l = lines[i];
                if l.trim().is_empty() || !l.contains('|') || is_thematic_break(l) {
                    break;
                }
                rows.push(split_table_row(l));
                i += 1;
            }
            let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0).max(1);
            let ui_rows: Vec<UiRow> = rows
                .iter()
                .enumerate()
                .map(|(ri, row)| {
                    let cells: Vec<UiCell> = (0..cols)
                        .map(|c| {
                            let cell = row.get(c).map(|s| s.as_str()).unwrap_or("");
                            let segs = parse_inline(cell);
                            let spans: Vec<UiSpan> = segs
                                .iter()
                                .map(|seg| {
                                    let mut sp = UiSpan::new(seg.text.clone());
                                    if seg.style.bold || ri == 0 {
                                        sp = sp.bold();
                                    }
                                    if seg.style.italic {
                                        sp = sp.italic();
                                    }
                                    if seg.style.strike {
                                        sp = sp.strike();
                                    }
                                    if seg.style.code {
                                        sp = sp.code();
                                    }
                                    sp.url(seg.url.clone())
                                })
                                .collect();
                            UiCell::new("").spans(spans)
                        })
                        .collect();
                    UiRow::new(cells)
                })
                .collect();
            let out = widgets::auto_table(
                ui,
                AutoTableConfig::new(
                    &format!("hf_md_table_{table_no}"),
                    &ui_rows,
                    ui.available_width().max(120.0),
                )
                .header_rows(1)
                .min_col(42.0)
                .stretch_last(true),
            );
            if let Some(url) = out.clicked_link {
                ui.ctx().open_url(egui::OpenUrl::same_tab(url));
            }
            ui.add_space(5.0);
            table_no += 1;
            continue;
        }

        // 6. List (bullet / ordered / task, nested by indentation).
        if let Some((base_indent, _, _)) = parse_list_marker(raw) {
            let (items, next) = collect_list(lines, i, base_indent);
            for item in &items {
                render_list_item(ui, item);
            }
            ui.add_space(2.0);
            i = next;
            continue;
        }

        // 7. Setext heading: text line followed by === / --- underline.
        if i + 1 < lines.len() && !is_thematic_break(raw) {
            if let Some(level) = setext_underline(lines[i + 1]) {
                let segs = parse_inline(raw.trim());
                render_inline(ui, &segs, Some(level), true);
                ui.add_space(5.0);
                i += 2;
                continue;
            }
        }

        // 8. Paragraph: join soft line breaks with spaces until a blank line
        // or another block starts.
        let mut para = String::new();
        let mut started = false;
        while i < lines.len() {
            let line = lines[i];
            if line.trim().is_empty() {
                break;
            }
            if started && starts_block_at(lines, i) {
                break;
            }
            let hard = line.trim_end().ends_with("  ") || line.trim_end().ends_with('\\');
            if started {
                if !para.ends_with('\n') {
                    para.push(if hard { '\n' } else { ' ' });
                }
            }
            let mut content = line.trim().to_string();
            if content.ends_with('\\') {
                content.pop();
            }
            para.push_str(content.trim_end());
            started = true;
            i += 1;
        }
        if !para.is_empty() {
            let segs = parse_inline(&para);
            render_inline(ui, &segs, None, false);
            ui.add_space(4.0);
        }
    }
}

fn fence_marker(line: &str) -> Option<(char, usize)> {
    let t = line.trim_start();
    let ch = t.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let run = t.chars().take_while(|c| *c == ch).count();
    (run >= 3).then_some((ch, run))
}

fn is_fence_close(line: &str, ch: char, min: usize) -> bool {
    let t = line.trim_start();
    let run = t.chars().take_while(|c| *c == ch).count();
    run >= min && t[run..].trim().is_empty()
}

fn atx_heading(line: &str) -> Option<(usize, &str)> {
    let t = line.trim_start();
    let n = t.chars().take_while(|c| *c == '#').count();
    if n == 0 || n > 6 {
        return None;
    }
    let rest = &t[n..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let mut content = rest.trim();
    let trimmed_end = content.trim_end_matches('#');
    if trimmed_end.len() < content.len() && (trimmed_end.is_empty() || trimmed_end.ends_with(' ')) {
        content = trimmed_end.trim();
    }
    Some((n, content))
}

fn is_thematic_break(line: &str) -> bool {
    let compact: String = line.trim().chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() < 3 {
        return false;
    }
    let first = compact.chars().next().unwrap();
    matches!(first, '-' | '*' | '_') && compact.chars().all(|c| c == first)
}

fn setext_underline(line: &str) -> Option<usize> {
    let t = line.trim();
    if t.is_empty() {
        return None;
    }
    if t.chars().all(|c| c == '=') {
        Some(1)
    } else if t.chars().all(|c| c == '-') {
        Some(2)
    } else {
        None
    }
}

fn parse_angle(text: &str, start: usize) -> Option<(&str, usize)> {
    let rest = &text[start + 1..];
    let j = rest.find('>')?;
    let inner = &rest[..j];
    if inner.is_empty() || inner.contains('\n') {
        return None;
    }
    Some((inner, start + 1 + j + 1))
}

fn parse_link_at(text: &str, bracket_idx: usize) -> Option<(&str, String, usize)> {
    // Find the matching `]` for the `[` at bracket_idx.
    let mut depth = 0usize;
    let mut close_bracket = None;
    for (off, ch) in text[bracket_idx..].char_indices() {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    close_bracket = Some(bracket_idx + off);
                    break;
                }
            }
            _ => {}
        }
    }
    let close_bracket = close_bracket?;
    let after = close_bracket + 1;
    if !text[after..].starts_with('(') {
        return None;
    }
    // Balanced parentheses for the URL destination.
    let mut pdepth = 0usize;
    let mut end_paren = None;
    for (off, ch) in text[after..].char_indices() {
        match ch {
            '(' => pdepth += 1,
            ')' => {
                pdepth = pdepth.saturating_sub(1);
                if pdepth == 0 {
                    end_paren = Some(after + off);
                    break;
                }
            }
            _ => {}
        }
    }
    let end_paren = end_paren?;
    let label = &text[bracket_idx + 1..close_bracket];
    let raw = text[after + 1..end_paren].trim();
    let url = if let Some(after_lt) = raw.strip_prefix('<') {
        after_lt.split('>').next().unwrap_or("").trim().to_string()
    } else {
        raw.split_whitespace().next().unwrap_or("").to_string()
    };
    Some((label, url, end_paren + 1))
}

fn count_run(text: &str, start: usize, ch: char) -> usize {
    let mut n = 0usize;
    let mut pos = start;
    while pos < text.len() {
        let c = text[pos..].chars().next().unwrap();
        if c == ch {
            n += 1;
            pos += c.len_utf8();
        } else {
            break;
        }
    }
    n
}

/// Find a closing delimiter run. For single-character emphasis, runs of two or
/// more of the same char are skipped (so **bold** inside *italic* doesn't
/// close the italic), and code spans are ignored.
fn char_before(text: &str, idx: usize) -> Option<char> {
    text[..idx].chars().next_back()
}

fn md_is_ws(c: char) -> bool {
    c.is_whitespace()
}

fn md_is_punct(c: char) -> bool {
    !c.is_alphanumeric() && !c.is_whitespace() && c != '_' && c != '*' && c != '~'
}

/// CommonMark-ish flanking predicates for emphasis runs (approximate Qt's
/// markdown parser: intraword `_` stays literal, `*` can delimit intraword).
fn md_flanking(text: &str, start: usize, run: usize, ch: char) -> (bool, bool) {
    let end = start + run;
    let prev = char_before(text, start);
    let next = text[end..].chars().next();
    let left = next.is_some_and(|c| !md_is_ws(c))
        && (!next.is_some_and(md_is_punct) || prev.is_none_or(|p| md_is_ws(p) || md_is_punct(p)));
    let right = prev.is_some_and(|c| !md_is_ws(c))
        && (!prev.is_some_and(md_is_punct) || next.is_none_or(|c| md_is_ws(c) || md_is_punct(c)));
    let dotted = ch == '_';
    let can_open = left && (!dotted || !right || prev.is_none_or(md_is_punct));
    let can_close = right && (!dotted || !left || next.is_none_or(md_is_punct));
    (can_open, can_close)
}

fn find_closing_run(text: &str, start: usize, ch: char, n: usize) -> Option<(usize, usize)> {
    let mut i = start;
    while i < text.len() {
        let c = text[i..].chars().next().unwrap();
        if c == '\\' {
            i += c.len_utf8();
            if i < text.len() {
                i += text[i..].chars().next().unwrap().len_utf8();
            }
            continue;
        }
        if c == '`' && ch != '`' {
            let run = count_run(text, i, '`');
            if let Some((j, m)) = find_closing_run(text, i + run, '`', run) {
                i = j + m;
            } else {
                i += run;
            }
            continue;
        }
        if c == ch {
            let run = count_run(text, i, ch);
            let ok = match n {
                1 => run == 1,
                2 => run >= 2,
                _ => run >= 3,
            };
            let closes = if ch == '*' || ch == '_' {
                md_flanking(text, i, run, ch).1
            } else {
                true
            };
            if ok && closes {
                return Some((i, n));
            }
            i += run;
            continue;
        }
        i += c.len_utf8();
    }
    None
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::new();
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        if let Some(semi) = rest.find(';') {
            let ent = &rest[1..semi];
            let replacement = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                _ => {
                    if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                        u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                    } else if let Some(dec) = ent.strip_prefix('#') {
                        dec.parse::<u32>().ok().and_then(char::from_u32)
                    } else {
                        None
                    }
                }
            };
            if let Some(c) = replacement {
                out.push(c);
                rest = &rest[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &rest[1..];
    }
    out.push_str(rest);
    out
}

fn flush_plain(plain: &mut String, style: MdStyle, url: Option<&str>, out: &mut Vec<MdSeg>) {
    if plain.is_empty() {
        return;
    }
    let text = decode_entities(plain);
    if !text.is_empty() {
        out.push(MdSeg {
            text,
            style,
            url: url.map(str::to_string),
        });
    }
    plain.clear();
}

fn parse_inline(text: &str) -> Vec<MdSeg> {
    let mut out = Vec::new();
    parse_inline_ctx(text, MdStyle::default(), None, &mut out, false);
    out
}

fn parse_inline_ctx(
    text: &str,
    base: MdStyle,
    url: Option<&str>,
    out: &mut Vec<MdSeg>,
    in_link: bool,
) {
    let mut plain = String::new();
    let mut i = 0usize;
    while i < text.len() {
        let ch = text[i..].chars().next().unwrap();
        let clen = ch.len_utf8();
        match ch {
            '\\' => {
                let ni = i + clen;
                if let Some(nc) = text[ni..].chars().next() {
                    if nc.is_ascii_punctuation() {
                        plain.push(nc);
                        i = ni + nc.len_utf8();
                        continue;
                    }
                }
                plain.push('\\');
                i = ni;
            }
            '`' => {
                let run = count_run(text, i, '`');
                if let Some((j, m)) = find_closing_run(text, i + run, '`', run) {
                    flush_plain(&mut plain, base, url, out);
                    let mut content = &text[i + run..j];
                    if content.len() >= 2
                        && content.starts_with(' ')
                        && content.ends_with(' ')
                        && !content.trim().is_empty()
                    {
                        content = &content[1..content.len() - 1];
                    }
                    let mut st = base;
                    st.code = true;
                    if !content.is_empty() {
                        out.push(MdSeg {
                            text: content.to_string(),
                            style: st,
                            url: url.map(str::to_string),
                        });
                    }
                    i = j + m;
                } else {
                    plain.push_str(&text[i..i + run]);
                    i += run;
                }
            }
            '!' => {
                let ni = i + clen;
                if text[ni..].starts_with('[') {
                    if let Some((_label, _url, end)) = parse_link_at(text, ni) {
                        // Images are rendered as image elements by Qt without
                        // a fetched resource; show nothing for the syntax.
                        i = end;
                        continue;
                    }
                }
                plain.push('!');
                i = ni;
            }
            '[' => {
                if !in_link {
                    if let Some((label, link_url, end)) = parse_link_at(text, i) {
                        flush_plain(&mut plain, base, url, out);
                        parse_inline_ctx(label, base, Some(link_url.as_str()), out, true);
                        i = end;
                        continue;
                    }
                }
                plain.push('[');
                i += clen;
            }
            '<' => {
                if let Some((inner, end)) = parse_angle(text, i) {
                    let low = inner.trim().to_ascii_lowercase();
                    if low.starts_with("http://")
                        || low.starts_with("https://")
                        || low.starts_with("mailto:")
                    {
                        flush_plain(&mut plain, base, url, out);
                        let display = if let Some(rest) = low.strip_prefix("mailto:") {
                            rest.to_string()
                        } else {
                            inner.trim().to_string()
                        };
                        out.push(MdSeg {
                            text: display,
                            style: base,
                            url: Some(inner.trim().to_string()),
                        });
                    } else {
                        flush_plain(&mut plain, base, url, out);
                        if low == "br" || low == "br/" || low.starts_with("br ") {
                            out.push(MdSeg {
                                text: "\n".to_string(),
                                style: base,
                                url: url.map(str::to_string),
                            });
                        }
                        // Other inline HTML tags are dropped; their text stays.
                    }
                    i = end;
                    continue;
                }
                plain.push('<');
                i += clen;
            }
            '*' | '_' | '~' => {
                let run = count_run(text, i, ch);
                let n = if ch == '~' {
                    if run >= 2 { 2 } else { 0 }
                } else if run >= 3 {
                    3
                } else if run == 2 {
                    2
                } else {
                    1
                };
                if n == 0 {
                    plain.push_str(&text[i..i + run]);
                    i += run;
                    continue;
                }
                let can_open = if ch == '*' || ch == '_' {
                    md_flanking(text, i, run, ch).0
                } else {
                    !text[i + run..].chars().next().is_none_or(|c| md_is_ws(c))
                };
                if !can_open {
                    plain.push_str(&text[i..i + run]);
                    i += run;
                    continue;
                }
                if let Some((j, m)) = find_closing_run(text, i + n, ch, n) {
                    flush_plain(&mut plain, base, url, out);
                    let mut st = base;
                    match (ch, n) {
                        ('~', 2) => st.strike = true,
                        ('*' | '_', 1) => st.italic = true,
                        ('*' | '_', 2) => st.bold = true,
                        ('*' | '_', 3) => {
                            st.bold = true;
                            st.italic = true;
                        }
                        _ => {}
                    }
                    parse_inline_ctx(&text[i + n..j], st, url, out, in_link);
                    i = j + m;
                    continue;
                }
                plain.push_str(&text[i..i + run]);
                i += run;
            }
            _ => {
                plain.push(ch);
                i += clen;
            }
        }
    }
    flush_plain(&mut plain, base, url, out);
}

fn starts_block_at(lines: &[&str], idx: usize) -> bool {
    let l = lines[idx];
    if fence_marker(l).is_some()
        || atx_heading(l).is_some()
        || is_thematic_break(l)
        || l.trim_start().starts_with('>')
        || parse_list_marker(l).is_some()
    {
        return true;
    }
    if l.contains('|') && idx + 1 < lines.len() && is_table_delimiter(lines[idx + 1]) {
        return true;
    }
    if idx + 1 < lines.len() && setext_underline(lines[idx + 1]).is_some() && !is_thematic_break(l)
    {
        // A paragraph line followed by an underline starts a setext heading.
        return false;
    }
    false
}

fn parse_list_marker(line: &str) -> Option<(usize, MdListKind, String)> {
    let mut indent = 0usize;
    let mut byte = line.len();
    for (idx, ch) in line.char_indices() {
        if ch == ' ' {
            indent += 1;
            continue;
        }
        if ch == '\t' {
            indent += 4;
            continue;
        }
        byte = idx;
        break;
    }
    if byte >= line.len() {
        return None;
    }
    let rest = &line[byte..];
    let first = rest.chars().next()?;
    if matches!(first, '-' | '*' | '+') {
        let after = &rest[first.len_utf8()..];
        if after.is_empty() || after.starts_with(' ') || after.starts_with('\t') {
            return Some((indent, MdListKind::Bullet, after.trim_start().to_string()));
        }
    }
    let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && digits <= 9 {
        let after = &rest[digits..];
        let delim = after.chars().next();
        if matches!(delim, Some('.') | Some(')')) {
            let after2 = &after[1..];
            if after2.is_empty() || after2.starts_with(' ') || after2.starts_with('\t') {
                let num = rest[..digits].parse::<i64>().unwrap_or(1);
                return Some((
                    indent,
                    MdListKind::Ordered(num),
                    after2.trim_start().to_string(),
                ));
            }
        }
    }
    None
}

fn split_task(kind: MdListKind, content: &str) -> (MdListKind, String) {
    if matches!(kind, MdListKind::Bullet) {
        let t = content.trim_start();
        if let Some(rest) = t.strip_prefix("[ ]") {
            return (MdListKind::Task(false), rest.trim_start().to_string());
        }
        if let Some(rest) = t.strip_prefix("[x]").or_else(|| t.strip_prefix("[X]")) {
            return (MdListKind::Task(true), rest.trim_start().to_string());
        }
    }
    (kind, content.to_string())
}

fn collect_list(lines: &[&str], start: usize, base_indent: usize) -> (Vec<MdListItem>, usize) {
    let mut items: Vec<MdListItem> = Vec::new();
    let mut i = start;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim().is_empty() {
                j += 1;
            }
            if j < lines.len() {
                if let Some((indent, _, _)) = parse_list_marker(lines[j]) {
                    if indent >= base_indent {
                        i = j;
                        continue;
                    }
                }
            }
            i = j;
            break;
        }
        if let Some((indent, kind, content)) = parse_list_marker(line) {
            if indent < base_indent {
                break;
            }
            let diff = indent - base_indent;
            let level = match diff {
                0 => 0,
                1..=4 => 1,
                5..=8 => 2,
                _ => 3 + (diff - 9) / 4,
            };
            let (kind2, content2) = split_task(kind, &content);
            items.push(MdListItem {
                level,
                kind: kind2,
                content: content2.trim().to_string(),
            });
            i += 1;
            continue;
        }
        // Continuation / lazy line of the previous list item.
        if starts_block_at(lines, i) {
            break;
        }
        if let Some(last) = items.last_mut() {
            let t = line.trim();
            if !t.is_empty() {
                if !last.content.is_empty() {
                    last.content.push(' ');
                }
                last.content.push_str(t);
            }
            i += 1;
            continue;
        }
        break;
    }
    (items, i)
}

fn split_table_row(line: &str) -> Vec<String> {
    let mut t = line.trim();
    if let Some(rest) = t.strip_prefix('|') {
        t = rest;
    }
    if t.ends_with('|') && !t.ends_with("\\|") {
        t = &t[..t.len() - 1];
    }
    let mut cells: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut chars = t.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            cur.push('|');
            chars.next();
            continue;
        }
        if ch == '|' {
            cells.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

fn is_table_delimiter(line: &str) -> bool {
    let cells = split_table_row(line);
    if cells.is_empty() {
        return false;
    }
    cells.iter().all(|cell| {
        let c = cell.trim();
        let inner = c.trim_matches(':');
        !inner.is_empty() && inner.len() >= 3 && inner.chars().all(|ch| ch == '-')
    })
}

fn render_list_item(ui: &mut Ui, item: &MdListItem) {
    let indent = item.level as f32 * 14.0;
    let (marker, checked) = match item.kind {
        MdListKind::Bullet => ("•".to_string(), None),
        MdListKind::Ordered(n) => (format!("{}.", n), None),
        MdListKind::Task(false) => ("☐".to_string(), Some(false)),
        MdListKind::Task(true) => ("☒".to_string(), Some(true)),
    };
    ui.horizontal_top(|ui| {
        if indent > 0.0 {
            ui.add_space(indent);
        }
        let mut rt = RichText::new(marker);
        rt = match checked {
            Some(true) => rt.color(crate::ui::theme::current(ui).tokens.success),
            _ => rt.weak(),
        };
        ui.label(rt);
        ui.add_space(4.0);
        ui.vertical(|ui| {
            let segs = parse_inline(&item.content);
            render_inline(ui, &segs, None, false);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(segs: &[MdSeg]) -> String {
        segs.iter().map(|s| s.text.as_str()).collect::<String>()
    }

    #[test]
    fn model_display_groups_by_repository_with_mappings() {
        let mk = |name: &str, repo: &str| ViewRow {
            name: name.to_string(),
            base: base_pack_name(name),
            repo: repo.to_string(),
            local: false,
            url: String::new(),
            oid: String::new(),
            parts: Vec::new(),
            local_size: None,
            remote_size: None,
            mtime: String::new(),
            status: None,
            path: std::path::PathBuf::from(name),
            official: false,
        };
        let rows = vec![
            mk("a.basalt", "owner/x"),
            mk("b.basalt", ""),
            mk("c.basalt", "owner/x"),
            mk("d.basalt", "other/y"),
        ];
        let (disp, m2d, d2m) = build_model_display(&rows, "Local");
        // One group per OWNER (first-appearance order; empty repos read
        // «Local») — user decision 26.12.2026: «по владельцу (одна группа)».
        assert_eq!(
            disp,
            vec![
                DispRow::Group("owner".into()),
                DispRow::Model(0),
                DispRow::Model(2),
                DispRow::Group("Local".into()),
                DispRow::Model(1),
                DispRow::Group("other".into()),
                DispRow::Model(3),
            ]
        );
        // Mappings round-trip every model row; group rows map to MAX.
        assert_eq!(m2d, vec![1, 4, 2, 6]);
        assert_eq!(d2m, vec![usize::MAX, 0, 2, usize::MAX, 1, usize::MAX, 3]);
        for (mi, d) in m2d.iter().enumerate() {
            assert_eq!(d2m[*d], mi);
        }
    }

    #[test]
    fn model_display_groups_merge_repos_of_the_same_owner() {
        let mk = |name: &str, repo: &str| ViewRow {
            name: name.to_string(),
            base: base_pack_name(name),
            repo: repo.to_string(),
            local: false,
            url: String::new(),
            oid: String::new(),
            parts: Vec::new(),
            local_size: None,
            remote_size: None,
            mtime: String::new(),
            status: None,
            path: std::path::PathBuf::from(name),
            official: false,
        };
        let rows = vec![
            mk("a.basalt", "alice/same"),
            mk("b.basalt", "bob/other"),
            mk("c.basalt", "alice/unique"),
        ];
        let (disp, _, _) = build_model_display(&rows, "Local");
        // Both alice repos merge into ONE «alice» group; bob stays separate.
        assert_eq!(
            disp,
            vec![
                DispRow::Group("alice".into()),
                DispRow::Model(0),
                DispRow::Model(2),
                DispRow::Group("bob".into()),
                DispRow::Model(1),
            ]
        );
    }

    #[test]
    fn split_default_is_the_screenshot_ratio() {
        // User screenshot 26.12.2026: table pane ~31%, parameters pane ~69%.
        assert!((SPLIT_DEFAULT_FRAC - 0.307).abs() < 0.01);
        let _guard = crate::ui::measure_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("bm-split-default-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = crate::config::Config::default();
        cfg.models_dir = dir.to_string_lossy().into_owned();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let app = ModelsApp::test_new(shared, dir);
        assert!(
            (app.split_frac - SPLIT_DEFAULT_FRAC).abs() < 1e-6,
            "fresh config must open at the ~31/69 default: {}",
            app.split_frac
        );
    }

    #[test]
    fn split_handle_drag_resizes_panes() {
        let _guard = crate::ui::measure_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("bm-split-drag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = crate::config::Config::default();
        cfg.models_dir = dir.to_string_lossy().into_owned();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let mut app = ModelsApp::test_new(shared, dir);
        let ctx = egui::Context::default();
        let _ = ctx.fonts_mut(|f| {
            f.layout_no_wrap(
                "warm".to_owned(),
                egui::FontId::proportional(14.0),
                egui::Color32::WHITE,
            )
        });
        let size = egui::vec2(1200.0, 720.0);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), size));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), size)),
                ..Default::default()
            },
        ))
        .collect();

        // Frame 1 registers the widgets (the handle strip geometry).
        let mut out = ctx.run_ui(input.clone(), |ui| app.render(ui));
        out.textures_delta.clear();

        // Handle centre: the divider sits at `usable * split_frac` from the
        // left edge of the full-width central panel.
        let usable = size.x - SPLIT_HANDLE_W;
        let hx = (usable * app.split_frac).round() + SPLIT_HANDLE_W / 2.0;
        let hy = size.y / 2.0;
        let frac0 = app.split_frac;

        // Frame 2: press on the handle.
        input
            .events
            .push(egui::Event::PointerMoved(egui::pos2(hx, hy)));
        input.events.push(egui::Event::PointerButton {
            pos: egui::pos2(hx, hy),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        });
        let mut out = ctx.run_ui(input.clone(), |ui| app.render(ui));
        out.textures_delta.clear();

        // Frame 3: drag 100 px to the right, then release.
        input
            .events
            .push(egui::Event::PointerMoved(egui::pos2(hx + 100.0, hy)));
        let mut out = ctx.run_ui(input.clone(), |ui| app.render(ui));
        out.textures_delta.clear();
        input.events.push(egui::Event::PointerButton {
            pos: egui::pos2(hx + 100.0, hy),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        });
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        out.textures_delta.clear();

        assert!(
            app.split_frac > frac0 + 0.05,
            "dragging the splitter handle must widen the left pane: {} -> {}",
            frac0,
            app.split_frac
        );
        // The dragged widths are persisted for the next open.
        let saved = app.shared.config().split_sizes.get("models_main").cloned();
        let persisted = saved
            .as_ref()
            .map(|v| v.len() == 2 && v[0] > 0)
            .unwrap_or(false);
        assert!(
            persisted,
            "split sizes must be persisted after the drag: {:?}",
            saved
        );
    }

    #[test]
    fn make_torrent_entries_single_and_pack() {
        let dir = std::env::temp_dir().join("bm_make_torrent_entries");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("model.basalt"), b"x").unwrap();
        // Plain file: created as itself, title = file name.
        let single = ViewRow {
            name: "model.basalt".to_string(),
            base: "model".to_string(),
            repo: String::new(),
            local: true,
            url: String::new(),
            oid: String::new(),
            parts: Vec::new(),
            local_size: None,
            remote_size: None,
            mtime: String::new(),
            status: None,
            path: dir.join("model.basalt"),
            official: false,
        };
        let (entries, title) = make_torrent_entries(&single, &dir);
        assert_eq!(title, "model.basalt");
        assert_eq!(
            entries,
            vec![("model.basalt".to_string(), dir.join("model.basalt"))]
        );
        // Multi-part pack: one torrent titled with the pack base.
        let pack = ViewRow {
            name: "Pack".to_string(),
            base: "Pack".to_string(),
            repo: String::new(),
            local: true,
            url: String::new(),
            oid: String::new(),
            parts: vec![
                PartInfo {
                    name: "Pack-01.basalt".to_string(),
                    oid: String::new(),
                    url: String::new(),
                    size: Some(10),
                },
                PartInfo {
                    name: "Pack-02.basalt".to_string(),
                    oid: String::new(),
                    url: String::new(),
                    size: Some(10),
                },
            ],
            local_size: None,
            remote_size: None,
            mtime: String::new(),
            status: None,
            path: PathBuf::new(),
            official: false,
        };
        let (entries, title) = make_torrent_entries(&pack, &dir);
        assert_eq!(title, "Pack");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].0, "Pack-01.basalt");
        assert_eq!(entries[1].1, dir.join("Pack-02.basalt"));
        // Part-suffix detection mirrors the original `_model_pack_base`.
        assert_eq!(pack_base_of("Pack-02.basalt").as_deref(), Some("Pack"));
        assert_eq!(pack_base_of("model.basalt"), None);
    }

    #[test]
    fn created_torrent_entry_carries_reuse_markers_and_merges() {
        use serde_json::json;
        // The created-torrent record must let the next seeding start reuse
        // the .torrent without re-hashing: current format marker + validation
        // signature (same cache as the seeder), stopped lifecycle flags.
        let dir = std::env::temp_dir().join("bm_created_torrent_entry");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("model.basalt");
        std::fs::write(&f, b"content").unwrap();
        let entries = vec![("model.basalt".to_string(), f.clone())];
        let sig = crate::torrent::seeder::file_signature(&entries).unwrap();
        let validated = crate::torrent::seeder::sig_json(&sig);

        // An existing record (e.g. from an earlier download) keeps its fields.
        let existing = json!({
            "seeding_port": 6881,
            "source_name": "old source",
            "error": "stale failure",
        });
        let entry = created_torrent_registry_entry(
            Some(existing.as_object().unwrap()),
            "model.basalt",
            "0123456789abcdef0123456789abcdef01234567",
            7,
            1024,
            &["model.basalt".to_string()],
            &[7i64],
            &["udp://tracker.example:1337/announce".to_string()],
            std::path::Path::new("/tmp/model.torrent"),
            Some(&validated),
        );
        assert_eq!(
            entry["torrent_format"],
            json!(crate::torrent::seeder::TORRENT_FORMAT)
        );
        assert_eq!(entry["validated"], validated);
        // The signature stored by create must match the files (reuse decision).
        assert!(crate::torrent::seeder::sig_matches(
            Some(&entry["validated"]),
            &sig
        ));
        // Stopped lifecycle, stale error cleared, merged fields survive.
        assert_eq!(entry["seeding"], json!(false));
        assert_eq!(entry["paused"], json!(true));
        assert_eq!(entry["downloading"], json!(false));
        assert!(entry.get("error").is_none());
        assert_eq!(entry["seeding_port"], json!(6881));
        assert_eq!(entry["source_name"], json!("old source"));
        assert_eq!(entry["name"], json!("model.basalt"));
        assert_eq!(
            entry["info_hash"],
            json!("0123456789abcdef0123456789abcdef01234567")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inline_styles_links_code_and_images() {
        let segs =
            parse_inline("a **b** *i* `c()` ~~s~~ [d](https://example.com) ![img](x.png) end");
        assert!(texts(&segs).contains("b"));
        assert!(texts(&segs).contains("d"));
        assert!(texts(&segs).contains("end"));
        assert!(!texts(&segs).contains("img"));
        assert!(!texts(&segs).contains("x.png"));
        let find = |t: &str| {
            segs.iter()
                .find(|s| s.text == t)
                .cloned()
                .unwrap_or_else(|| {
                    panic!(
                        "missing {t}; have {:?}",
                        segs.iter().map(|s| s.text.as_str()).collect::<Vec<_>>()
                    )
                })
        };
        assert!(find("b").style.bold);
        assert!(find("i").style.italic);
        assert!(find("c()").style.code);
        assert!(find("s").style.strike);
        let d = find("d");
        assert_eq!(d.url.as_deref(), Some("https://example.com"));
    }

    #[test]
    fn intraword_underscores_stay_literal() {
        let segs = parse_inline("model_name and block_size and _real_");
        let joined = texts(&segs);
        assert_eq!(joined, "model_name and block_size and real");
        let names = segs
            .iter()
            .filter(|s| s.text.contains('_'))
            .collect::<Vec<_>>();
        assert_eq!(names.len(), 1);
        assert!(!names[0].style.italic);
        let real = segs.iter().find(|s| s.text == "real").unwrap();
        assert!(real.style.italic);
    }

    #[test]
    fn hf_payload_matches_original_layout() {
        let info = HfRepoInfo {
            meta_ok: true,
            meta_err: String::new(),
            license: "mit".to_string(),
            tags: vec!["basalt".to_string(), "moe".to_string()],
            likes: Some(41),
            downloads: Some(555_280),
            last_modified: "2026-12-15T21:58:24.000Z".to_string(),
            readme: "# Title\n\nBody".to_string(),
            readme_truncated: true,
        };
        let md = hf_payload_markdown("jesdga/Model", &info);
        assert!(md.contains("**[jesdga/Model](https://huggingface.co/jesdga/Model)**"));
        assert!(md.contains(&format!("**{}**: mit", i18n::tr("License"))));
        assert!(md.contains(&format!("**{}**: basalt, moe", i18n::tr("Tags"))));
        assert!(md.contains(&format!("**{}**: 41", i18n::tr("Likes"))));
        assert!(md.contains(&format!("**{}**: 555 280", i18n::tr("Downloads"))));
        assert!(md.contains("\n\n---\n\n# Title\n\nBody…"));
        assert!(md.starts_with("**[jesdga/Model]("));
        assert!(!md.contains(&i18n::tr("HF size")));

        let failed = HfRepoInfo {
            meta_ok: false,
            meta_err: "Connection refused".to_string(),
            license: String::new(),
            tags: Vec::new(),
            likes: None,
            downloads: None,
            last_modified: String::new(),
            readme: String::new(),
            readme_truncated: false,
        };
        let md = hf_payload_markdown("jesdga/Model", &failed);
        assert!(md.contains(&format!(
            "{}: Connection refused",
            i18n::tr("Model card unavailable")
        )));
    }

    #[test]
    fn repo_quote_and_char_truncation() {
        assert_eq!(quote_repo("a b/c?x"), "a%20b/c%3Fx");
        assert_eq!(truncate_chars("αβγ", 2), ("αβ".to_string(), true));
        assert_eq!(truncate_chars("αβ", 2), ("αβ".to_string(), false));
    }

    #[test]
    fn inline_nested_emphasis_and_link_parens() {
        let segs = parse_inline("**bold _it_ end** [x](https://e.com/a_(b))");
        let it = segs.iter().find(|s| s.text == "it").unwrap();
        assert!(it.style.bold && it.style.italic);
        let link = segs.iter().find(|s| s.text == "x").unwrap();
        assert_eq!(link.url.as_deref(), Some("https://e.com/a_(b)"));
    }

    #[test]
    fn entities_and_html() {
        assert_eq!(
            decode_entities("&amp; &lt; &#65; &nbsp; &#x41;"),
            "& < A \u{a0} A"
        );
        let segs = parse_inline("hello <br> world <b>bold</b> <https://e.com>");
        let joined = texts(&segs);
        assert!(joined.contains("hello"));
        assert!(joined.contains("bold"));
        assert!(
            segs.iter()
                .any(|s| s.url.as_deref() == Some("https://e.com"))
        );
        assert!(joined.contains('\n'));
    }

    #[test]
    fn block_detection() {
        assert_eq!(atx_heading("# H1"), Some((1, "H1")));
        assert_eq!(atx_heading("## H2 ##"), Some((2, "H2")));
        assert_eq!(atx_heading("#nospace"), None);
        assert!(is_thematic_break("---"));
        assert!(is_thematic_break("* * *"));
        assert!(!is_thematic_break("- item"));
        assert_eq!(setext_underline("======"), Some(1));
        assert_eq!(setext_underline("---"), Some(2));
        assert_eq!(fence_marker("```rust"), Some(('`', 3)));
        assert!(is_fence_close("```", '`', 3));
        assert!(is_fence_close(" ~~~~ ", '~', 3));
    }

    #[test]
    fn list_markers_and_tasks() {
        assert_eq!(
            parse_list_marker("- item"),
            Some((0, MdListKind::Bullet, "item".to_string()))
        );
        assert_eq!(
            parse_list_marker("  * nested"),
            Some((2, MdListKind::Bullet, "nested".to_string()))
        );
        assert_eq!(
            parse_list_marker("3) third"),
            Some((0, MdListKind::Ordered(3), "third".to_string()))
        );
        let (kind, content) = split_task(MdListKind::Bullet, "[ ] todo");
        assert_eq!(kind, MdListKind::Task(false));
        assert_eq!(content, "todo");
        let (kind, content) = split_task(MdListKind::Bullet, "[x] done");
        assert_eq!(kind, MdListKind::Task(true));
        assert_eq!(content, "done");
    }

    #[test]
    fn table_cells_and_delimiters() {
        assert!(is_table_delimiter("| --- | :---: |"));
        assert!(!is_table_delimiter("| a | b |"));
        assert_eq!(
            split_table_row("| a | b \\| c |"),
            vec!["a".to_string(), "b | c".to_string()]
        );
    }

    #[test]
    fn delete_confirm_texts_match_reference_templates() {
        // Partial vs corrupt part: different templates, both name the file.
        let part = partial_delete_text("M.basalt", 1234, false);
        let corrupt = partial_delete_text("M.basalt", 1234, true);
        assert!(part.contains("M.basalt") && corrupt.contains("M.basalt"));
        assert_ne!(part, corrupt);
        // Installed single file: name + path (+ leftover note when present).
        let single = single_delete_text("M.basalt", Path::new("/m/M.basalt"), 0);
        assert!(single.contains("M.basalt") && single.contains("/m/M.basalt"));
        let single_left = single_delete_text("M.basalt", Path::new("/m/M.basalt"), 4096);
        assert!(single_left.len() > single.len());
        assert!(single_left.contains(&i18n::format_bytes(Some(4096))));
        // Pack: part count + size note (+ leftover note).
        let pack = pack_delete_text("P", 2, 1000, 0);
        assert!(pack.contains("P"));
        assert!(pack.contains(&i18n::tr_n("{count} parts", 2, &[])));
        let pack_left = pack_delete_text("P", 2, 1000, 512);
        assert!(pack_left.len() > pack.len());
        // Second confirm mentions the count.
        assert!(prev_versions_text(3).contains('3'));
    }

    #[test]
    fn execute_pending_delete_removes_files_and_part_registry() {
        let dir = std::env::temp_dir().join(format!("bm-del-exec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Partial arm: the `.part` goes away.
        let part = dir.join(".M.basalt.part");
        std::fs::write(&part, vec![0u8; 8]).unwrap();
        execute_pending_delete(&PendingDelete::Partial {
            part_path: part.clone(),
        })
        .unwrap();
        assert!(!part.exists());
        // Files arm: model + metadata + `.part` + previous versions.
        let model = dir.join("M-01.basalt");
        let meta = dir.join("meta.metadata");
        let prev = dir.join(".M-01.basalt.prev-9");
        let part2 = dir.join(".M-01.basalt.part");
        for p in [&model, &meta, &prev, &part2] {
            std::fs::write(p, vec![0u8; 4]).unwrap();
        }
        let pending = PendingDelete::Files {
            file_paths: vec![model.clone()],
            meta_paths: vec![meta.clone()],
            part_paths: vec![part2.clone()],
            prev_files: vec![prev.clone()],
            unregister: None,
        };
        execute_pending_delete(&pending).unwrap();
        assert!(!model.exists() && !meta.exists() && !prev.exists() && !part2.exists());
        // Already-gone files are not an error (original unlink-if-exists).
        execute_pending_delete(&pending).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prev_version_files_globs_hidden_previous_versions() {
        let dir = std::env::temp_dir().join(format!("bm-del-prev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "A.basalt",
            ".A.basalt.prev-2",
            ".A.basalt.prev-1",
            ".B.basalt.prev-1",
            "A.basalt.prev-3",
        ] {
            std::fs::write(dir.join(name), vec![0u8; 2]).unwrap();
        }
        let got = prev_version_files(&[dir.join("A.basalt")]);
        assert_eq!(
            got,
            vec![dir.join(".A.basalt.prev-1"), dir.join(".A.basalt.prev-2")],
            "only hidden .NAME.prev-* of THIS model, sorted"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_enable_condition_parity() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("bm-del-en-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.models_dir = dir.to_string_lossy().into_owned();
        cfg.basalt_config = dir.join("engine.json").to_string_lossy().into_owned();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let mut app = ModelsApp::test_new(shared, dir.clone());
        app.scanning = true;
        app.partials = vec![crate::transfer::PartialInfo {
            name: "ModelX.basalt".to_string(),
            part_path: dir.join(".ModelX.basalt.part"),
            size: 1234,
            bad: false,
            url: String::new(),
            oid: String::new(),
            repo: String::new(),
        }];
        let row = |name: &str, local: bool| ViewRow {
            name: name.to_string(),
            base: base_pack_name(name),
            repo: String::new(),
            local,
            url: String::new(),
            oid: String::new(),
            parts: Vec::new(),
            local_size: None,
            remote_size: None,
            mtime: String::new(),
            status: None,
            path: dir.join(name),
            official: false,
        };
        // Partial row deletable without being installed; downloading rows are not.
        let x = row("ModelX.basalt", false);
        assert!(app.delete_enabled_for(&x, false));
        assert!(!app.delete_enabled_for(&x, true));
        // Row without partial bytes and not installed: not deletable.
        let z = row("ModelZ.basalt", false);
        assert!(!app.delete_enabled_for(&z, false));
        // Installed row deletable.
        let y = row("ModelY.basalt", true);
        assert!(app.delete_enabled_for(&y, false));
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn config_generation_refreshes_models_dir() {
        // User request 22.12.2026: settings saved elsewhere take effect in
        // open windows — the Models dialog rescans when models_dir moves.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir_a = std::env::temp_dir().join(format!("bm-cfg-a-{}", std::process::id()));
        let dir_b = std::env::temp_dir().join(format!("bm-cfg-b-{}", std::process::id()));
        for d in [&dir_a, &dir_b] {
            let _ = std::fs::remove_dir_all(d);
            std::fs::create_dir_all(d).unwrap();
        }
        let mut cfg = crate::config::Config::default();
        cfg.models_dir = dir_a.to_string_lossy().into_owned();
        cfg.basalt_config = dir_a.join("engine.json").to_string_lossy().into_owned();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let mut app = ModelsApp::test_new(shared.clone(), dir_a.clone());
        // Keep `refresh_scan` from spawning the network HF check in tests.
        app.scanning = true;
        // Unchanged config: nothing happens.
        app.on_config_changed();
        assert_eq!(app.models_dir, dir_a);
        // Another process moved the models dir; the generation bump makes
        // the open window adopt it.
        {
            let mut c = shared.cfg.lock().unwrap();
            c.models_dir = dir_b.to_string_lossy().into_owned();
        }
        shared.cfg_generation.fetch_add(1, Ordering::SeqCst);
        app.on_config_changed();
        assert_eq!(app.models_dir, dir_b);
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn loading_rows_animate_like_downloads() {
        // Original `_sync_row_animation`: loading/unloading rows get the
        // walking sweep (user request 22.12.2026).
        assert!(row_animating_flag("loading"));
        assert!(row_animating_flag("unloading"));
        assert!(row_animating_flag(" Loading "));
        assert!(!row_animating_flag("loaded"));
        assert!(!row_animating_flag("ready"));
        assert!(!row_animating_flag(""));
    }

    #[test]
    fn loaded_model_mapping_and_row_colors() {
        let states: HashMap<String, String> =
            [("qwen-alias", "Loaded"), ("llama", "loading-model")]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
        let ids: HashMap<String, String> =
            [("qwen-01.basalt", "qwen-alias"), ("llama.basalt", "llama")]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
        assert_eq!(
            lookup_server_state(&states, &ids, "qwen-01.basalt", 3),
            "Loaded"
        );
        assert_eq!(
            lookup_server_state(&states, &ids, "llama.basalt", 2),
            "loading-model"
        );
        assert_eq!(lookup_server_state(&states, &ids, "unmapped", 2), "");

        // Sole-state fallback applies only with one local file and one state.
        let sole: HashMap<String, String> = [("engine-id".to_string(), "Ready".to_string())]
            .into_iter()
            .collect();
        let empty_ids = HashMap::new();
        assert_eq!(
            lookup_server_state(&sole, &empty_ids, "x.basalt", 1),
            "Ready"
        );
        assert_eq!(lookup_server_state(&sole, &empty_ids, "x.basalt", 2), "");

        assert!(row_loaded_flag(true, "Loaded"));
        assert!(row_loaded_flag(true, " running "));
        assert!(row_loaded_flag(true, "ready"));
        assert!(!row_loaded_flag(true, "loading"));
        assert!(!row_loaded_flag(true, "unloaded"));
        assert!(!row_loaded_flag(false, "running"));

        // Multi-part pack config name = part 1 file; plain local file = name.
        let pack = ViewRow {
            name: "Qwen (2 parts)".to_string(),
            base: "Qwen".to_string(),
            repo: String::new(),
            local: true,
            url: String::new(),
            oid: String::new(),
            parts: vec![
                PartInfo {
                    name: "Qwen-01.basalt".to_string(),
                    oid: String::new(),
                    url: String::new(),
                    size: None,
                },
                PartInfo {
                    name: "Qwen-02.basalt".to_string(),
                    oid: String::new(),
                    url: String::new(),
                    size: None,
                },
            ],
            local_size: Some(2),
            remote_size: Some(2),
            mtime: String::new(),
            status: Some("Up to date".to_string()),
            path: PathBuf::new(),
            official: true,
        };
        assert_eq!(pack.config_name(), "Qwen-01.basalt");
        let single = ViewRow {
            parts: Vec::new(),
            name: "llama.basalt".to_string(),
            ..pack
        };
        assert_eq!(single.config_name(), "llama.basalt");
        let remote = ViewRow {
            local: false,
            parts: Vec::new(),
            ..single
        };
        assert_eq!(remote.config_name(), "llama.basalt");
        assert!(!row_loaded_flag(remote.local, "running"));

        // Row status colors come from the active theme; «loaded» intentionally
        // has no special token and is highlighted with the accent at the call
        // site.
        let ctx = egui::Context::default();
        let mut dark = (None, None, None, None);
        let mut _out = ctx.run_ui(Default::default(), |ui| {
            crate::ui::theme::install(
                ui.ctx(),
                &crate::theme::catalog::load(crate::theme::THEME_BASALT_DARK),
            );
            dark = (
                theme_row_color(ui, "loaded"),
                theme_row_color(ui, "up_to_date"),
                theme_row_color(ui, "update_available"),
                theme_row_color(ui, "unknown"),
            );
        });
        _out.textures_delta.clear();
        assert_eq!(
            dark,
            (None, None, Some(Color32::from_rgb(0xF5, 0x9E, 0x0B)), None)
        );
        let ctx = egui::Context::default();
        let mut light = None;
        let mut _out = ctx.run_ui(Default::default(), |ui| {
            crate::ui::theme::install(
                ui.ctx(),
                &crate::theme::catalog::load(crate::theme::THEME_BASALT_LIGHT),
            );
            light = theme_row_color(ui, "update_available");
        });
        _out.textures_delta.clear();
        assert_eq!(light, Some(Color32::from_rgb(0xB4, 0x53, 0x09)));
    }

    fn meta_fixture() -> Vec<MetaGroup> {
        let kv = serde_json::json!({
            "zz.tool": "bar",
            "general.alignment": "64",
            "tokenizer.ggml.model": "llama",
            "extra.x": true,
            "qwen.block_size": 32,
            "qwen.block_count": 32,
            "qwen.expert.foo": "eh",
            "qwen.attention.head_count": 8,
            "alone": "x",
            "mm.x": 1,
        });
        build_meta_groups(kv.as_object().unwrap(), "qwen")
    }

    #[test]
    fn meta_tree_groups_and_sorting_match_qtreewidget() {
        let groups = meta_fixture();
        let names: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
        // General → arch → tokenizer → rest; "—" is a rest bucket group and
        // sorts after ASCII names (U+2014 > 'z').
        assert_eq!(
            names,
            vec![
                "general",
                "qwen",
                "qwen.attention",
                "qwen.expert",
                "tokenizer.ggml",
                "extra",
                "mm",
                "zz",
                "—"
            ]
        );
        let qwen = groups.iter().find(|g| g.name == "qwen").unwrap();
        let tails: Vec<&str> = qwen.items.iter().map(|r| r.tail.as_str()).collect();
        assert_eq!(tails, vec!["block_count", "block_size"]);
        assert_eq!(qwen.items[0].shown, "32");
        assert_eq!(qwen.items[0].full, "qwen.block_count");
        let alone = groups.iter().find(|g| g.name == "—").unwrap();
        assert_eq!(alone.items[0].tail, "alone");
        assert_eq!(alone.items[0].full, "alone");
    }

    #[test]
    fn models_row_menu_matches_reference_order() {
        let base = |installed: bool, reg: bool| RowCtxInfo {
            installed,
            installed_in_search: false,
            loaded: false,
            loading: false,
            update: false,
            url: "u".to_string(),
            base: "b".to_string(),
            names: vec!["b.basalt".to_string()],
            has_partial: false,
            reg,
            seeded: false,
        };
        fn ids(v: &[(String, String, bool, Option<VectorIcon>)]) -> Vec<&str> {
            v.iter().map(|i| i.1.as_str()).collect()
        }
        // Installed, up to date (no update available): there is NO
        // download/update entry at all — same logic as the toolbar button
        // (user request 28.12.2026). Benchmark is a data-pane tab and no
        // longer belongs to this menu (user request 31.12.2026); every row
        // carries a glyph.
        let items = models_row_menu_items(&base(true, true), false, false);
        assert_eq!(
            ids(&items),
            vec!["toggle_load", "delete", "sha", "torrents", "magnet", "seed",]
        );
        assert!(!items.iter().any(|i| i.0 == i18n::tr("Update Selected")));
        assert!(!items.iter().any(|i| i.0.is_empty()));
        assert!(items.iter().all(|i| i.2));
        assert!(
            items.iter().all(|i| i.3.is_some()),
            "every context-menu row carries a glyph"
        );
        // Installed WITH an update: Update Selected appears (same label as
        // the toolbar button).
        let mut update = base(true, true);
        update.update = true;
        let items = models_row_menu_items(&update, false, false);
        assert_eq!(
            ids(&items),
            vec![
                "toggle_load",
                "download",
                "delete",
                "sha",
                "torrents",
                "magnet",
                "seed",
            ]
        );
        assert_eq!(items[1].0, i18n::tr("Update Selected"));
        assert!(items[1].2);
        // Installed row in the search view reads «Installed»: no update entry
        // even if a scan found one.
        let mut search = update;
        search.installed_in_search = true;
        let items = models_row_menu_items(&search, false, false);
        assert!(!items.iter().any(|i| i.1 == "download"));
        // Downloading row: Stop Download replaces the download item and the
        // unavailable delete action is hidden rather than shown disabled.
        let items = models_row_menu_items(&base(true, false), true, false);
        assert_eq!(items[1].1, "stop_dl");
        assert!(!items.iter().any(|i| i.1 == "delete"));
        assert!(items.iter().all(|i| i.2));
        // Uninstalled row: Download Model, no load/sha/seeding/magnet items.
        let items = models_row_menu_items(&base(false, true), false, false);
        assert_eq!(items[0].1, "download");
        assert_eq!(items[0].0, i18n::tr("Download Model"));
        assert!(
            !items
                .iter()
                .any(|i| i.1 == "sha" || i.1 == "toggle_load" || i.1 == "seed")
        );
        // Loaded + sha active + seeded: unload/cancel/stop labels.
        let mut info = base(true, true);
        info.loaded = true;
        info.seeded = true;
        info.update = true;
        let items = models_row_menu_items(&info, false, true);
        assert_eq!(items[0].0, i18n::tr("Unload from Engine"));
        assert_eq!(items[3].1, "sha_cancel");
        // No separator / edit-config / benchmark rows: the seeding toggle is
        // the last item (toggle_load, download, delete, sha_cancel, torrents,
        // magnet, stop_seed).
        assert_eq!(items[6].0, i18n::tr("Stop seeding"));
        let torrent = items.iter().find(|i| i.1 == "torrents").unwrap();
        assert_eq!(torrent.3, Some(VectorIcon::Torrents));
        // Unavailable actions never reach the menu: an empty URL removes
        // Download/Update instead of rendering a disabled row.
        let mut no_url = base(false, false);
        no_url.url.clear();
        let items = models_row_menu_items(&no_url, false, false);
        assert!(!items.iter().any(|i| i.1 == "download"));
    }

    #[test]
    fn row_progress_geometry_matches_reference() {
        assert_eq!(progress_bar_fill(1000.0, 42.0), 420.0);
        assert_eq!(progress_bar_fill(1000.0, 150.0), 1000.0);
        assert_eq!(progress_bar_fill(1000.0, -5.0), 0.0);
        let (left, band) = sweep_band(1000.0, 0.0);
        assert_eq!(band, 250.0);
        assert_eq!(left, -250.0);
        let (left, band) = sweep_band(1000.0, 0.5);
        assert_eq!(band, 250.0);
        assert_eq!(left, -250.0 + 0.5 * 1500.0);
        let (left, band) = sweep_band(200.0, 0.0);
        assert_eq!(band, 60.0);
        assert_eq!(left, -60.0);
    }

    #[test]
    fn partial_status_override_matches_reference() {
        let good = (false, 1048576u64, "/m/.A.basalt.part".to_string());
        let (key, text, tip) = partial_status_override(Some(&good), None).unwrap();
        assert_eq!(key, "st_partial");
        assert_eq!(tip, "/m/.A.basalt.part");
        assert!(text.contains("MB"), "{text}");
        let (key, text, _) = partial_status_override(Some(&good), Some(2097152)).unwrap();
        assert_eq!(key, "st_partial");
        assert_eq!(text, "50.00%");
        let bad = (true, 512u64, "/m/.B.basalt.part.sha-bad-1".to_string());
        let (key, text, tip) = partial_status_override(Some(&bad), None).unwrap();
        assert_eq!(key, "st_sha_bad");
        assert!(text.starts_with("Corrupt part:"), "{text}");
        assert!(tip.contains(".B.basalt.part.sha-bad-1"), "{tip}");
        assert!(partial_status_override(None, None).is_none());
    }

    #[test]
    fn status_glyph_replaces_word_statuses_with_matching_icons() {
        use crate::ui::vector_icons::VectorIcon;
        let up = i18n::tr("Up to date");
        let upd = i18n::tr("Update available");
        let absent = i18n::tr("Not installed");
        let nohf = i18n::tr("Not on HF");
        assert_eq!(
            status_glyph(&up, &up, &upd, &absent, &nohf),
            Some(VectorIcon::Check)
        );
        assert_eq!(
            status_glyph(&upd, &up, &upd, &absent, &nohf),
            Some(VectorIcon::Restart)
        );
        assert_eq!(
            status_glyph(&absent, &up, &upd, &absent, &nohf),
            Some(VectorIcon::CircleDashed)
        );
        assert_eq!(
            status_glyph(&nohf, &up, &upd, &absent, &nohf),
            Some(VectorIcon::CloudOff)
        );
        // Progress values are not word statuses: they stay as text.
        assert_eq!(status_glyph("42.00%", &up, &upd, &absent, &nohf), None);
        assert_eq!(status_glyph("", &up, &upd, &absent, &nohf), None);
    }

    #[test]
    fn meta_filter_matches_expands_all_and_collapses_on_clear() {
        let groups = meta_fixture();
        let row = |full: &str| -> &MetaRow {
            groups
                .iter()
                .flat_map(|g| g.items.iter())
                .find(|r| r.full == full)
                .unwrap()
        };
        assert!(meta_row_matches(row("general.alignment"), "64"));
        assert!(meta_row_matches(row("zz.tool"), "bar"));
        assert!(meta_row_matches(row("extra.x"), "true"));
        assert!(meta_row_matches(
            row("qwen.attention.head_count"),
            "attention"
        ));
        assert!(meta_row_matches(
            row("qwen.attention.head_count"),
            "qwen.att"
        ));
        assert!(meta_row_matches(row("general.alignment"), ""));
        assert!(!meta_row_matches(row("general.alignment"), "zzz"));

        // Original `_apply_meta_filter_rows`: a non-empty filter hides groups
        // without hits and expands all remaining ones; clearing collapses all.
        let needle = "attention";
        assert!(meta_group_visible(
            groups.iter().find(|g| g.name == "qwen.attention").unwrap(),
            needle
        ));
        assert!(!meta_group_visible(
            groups.iter().find(|g| g.name == "qwen").unwrap(),
            needle
        ));
        assert!(meta_group_visible(
            groups.iter().find(|g| g.name == "general").unwrap(),
            ""
        ));
        let expanded = meta_filter_expansion(&groups, needle);
        assert_eq!(expanded.len(), groups.len());
        assert!(expanded.contains("qwen.attention"));
        // Even groups absent from the filter expansion set (every group is
        // expanded) are hidden individually by `meta_group_visible`.
        assert!(meta_filter_expansion(&groups, "").is_empty());
        // Filtering by value text works as well.
        assert!(meta_group_visible(
            groups.iter().find(|g| g.name == "zz").unwrap(),
            "bar"
        ));
    }

    #[test]
    fn meta_value_text_truncates_strings_and_summarizes_arrays() {
        let long: String = (0..80).map(|i| (b'a' + (i % 26) as u8) as char).collect();
        let (shown, tip) = meta_value_text(&serde_json::Value::String(long.clone()));
        assert_eq!(tip, long);
        let expected = format!("{}…{}", &long[..28], &long[long.len() - 16..]);
        assert_eq!(shown, expected);
        assert_eq!(shown.chars().count(), 28 + 1 + 16);

        let short = serde_json::Value::String("x".repeat(64));
        assert_eq!(meta_value_text(&short), ("x".repeat(64), "x".repeat(64)));
        assert_eq!(
            meta_value_text(&serde_json::json!([1, "a", true])),
            ("[3]".to_string(), "1, a, True".to_string())
        );
        assert_eq!(
            meta_value_text(&serde_json::json!(true)),
            ("True".to_string(), "True".to_string())
        );
        assert_eq!(
            meta_value_text(&serde_json::Value::Null),
            ("None".to_string(), "None".to_string())
        );
    }

    #[test]
    fn engine_btn_state_mirrors_original_action_state() {
        // Original `_apply_model_action_state` (basalt-manager.py): pending
        // loading/unloading → disabled state label; loaded → "Unload from
        // Engine" with the up-triangle glyph; otherwise "Load into
        // Engine" with its down-triangle mirror — one style family,
        // enabled
        // only for installed models.
        assert_eq!(
            ModelsApp::engine_btn_state(false, "loading", true),
            ("Loading…", "start", false)
        );
        assert_eq!(
            ModelsApp::engine_btn_state(true, "Unloading", true),
            ("Unloading…", "upload", false)
        );
        assert_eq!(
            ModelsApp::engine_btn_state(true, "", true),
            ("Unload from Engine", "upload", true)
        );
        assert_eq!(
            ModelsApp::engine_btn_state(false, "", true),
            ("Load into Engine", "start", true)
        );
        assert_eq!(
            ModelsApp::engine_btn_state(false, "", false),
            ("Load into Engine", "start", false)
        );
    }

    #[test]
    fn search_view_has_no_community_warning_and_keeps_sort_selector() {
        // Renders and asserts translated labels against the GLOBAL language;
        // hold the lang guard so a concurrent language-mutating test (e.g. the
        // sidebar per-language card test) cannot swap the language mid-run.
        let _lang = crate::ui::lang_test_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = ModelsApp::test_new(shared, std::env::temp_dir().join("bm_hf_ui"));
        app.search_query = "qwen4".into();
        app.hf_sort = "lastModified".into();
        app.view_search = true;
        app.search_results = vec![RemoteModel {
            name: "Qwen4-35B-A3B-NVFP4.basalt".into(),
            repo: "jesdga/Qwen4-35B-A3B-Basalt".into(),
            size: Some(42),
            oid: String::new(),
            download_url: "https://huggingface.co/jesdga/Qwen4-35B-A3B-Basalt/resolve/main/Qwen4-35B-A3B-NVFP4.basalt".into(),
            official: false,
            downloads: 0,
            likes: 0,
            last_modified: String::new(),
        }];
        let ctx = egui::Context::default();
        let _ = ctx.fonts_mut(|f| {
            f.layout_no_wrap(
                "warm".to_owned(),
                egui::FontId::proportional(14.0),
                egui::Color32::WHITE,
            )
        });
        let input = {
            let mut i = egui::RawInput::default();
            let size = egui::vec2(1200.0, 720.0);
            i.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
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
        let galley_texts = |out: &egui::FullOutput| -> Vec<String> {
            out.shapes
                .iter()
                .filter_map(|sh| match &sh.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect()
        };
        let mut out = ctx.run_ui(input.clone(), |ui| app.render(ui));
        let warning_head: String = i18n::tr(
            "Third-party uploads: Hugging Face results are community models and are not vetted by Basalt or Basalt Manager. Only download packs from authors you trust — unofficial files may not load or may behave unexpectedly.",
        )
        .chars()
        .take(18)
        .collect();
        let texts = galley_texts(&out);
        out.textures_delta.clear();
        assert!(
            !texts.iter().any(|t| t.contains(&warning_head)),
            "community warning banner must be gone from the search view"
        );
        // Sort + filter live in the strip above the table (single block).
        assert!(
            texts.iter().any(|t| t == &i18n::tr("Sort")),
            "sort label missing from the strip"
        );
        assert!(
            texts.iter().any(|t| t == &i18n::tr("Filter")),
            "filter label missing from the strip"
        );
        // The combo shows the selected sort (test set `lastModified`).
        assert!(
            texts.iter().any(|t| t == &i18n::tr("Newest")),
            "sort combo must show the selected sort"
        );
    }

    /// Downloads/likes columns (user request 27.12.2026): formatted counts
    /// from the HF metrics per repo, «—» while the metrics are unknown.
    #[test]
    fn metrics_columns_show_counts_and_dash() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = ModelsApp::test_new(shared, std::env::temp_dir().join("bm_metrics_ui"));
        app.view_search = true;
        app.search_query = "q".into();
        app.search_results = vec![
            RemoteModel {
                name: "a.basalt".into(),
                repo: "owner/a".into(),
                size: Some(3 * 1024 * 1024 * 1024),
                oid: String::new(),
                download_url: String::new(),
                official: false,
                downloads: 1234,
                likes: 56,
                last_modified: String::new(),
            },
            RemoteModel {
                name: "b.basalt".into(),
                repo: "owner/b".into(),
                size: Some(1024 * 1024 * 1024),
                oid: String::new(),
                download_url: String::new(),
                official: false,
                downloads: 0,
                likes: 0,
                last_modified: String::new(),
            },
        ];
        // The metrics map is fed from the HF responses; here it is preset.
        app.hf_metrics.insert("owner/a".into(), (1234, 56));
        let ctx = egui::Context::default();
        let _ = ctx.fonts_mut(|f| {
            f.layout_no_wrap(
                "warm".to_owned(),
                egui::FontId::proportional(14.0),
                egui::Color32::WHITE,
            )
        });
        let size = egui::vec2(1200.0, 720.0);
        let mut i = egui::RawInput::default();
        i.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
        i.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(i, |ui| app.render(ui));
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
            texts.iter().any(|t| t == "1,234") && texts.iter().any(|t| t == "56"),
            "downloads/likes counts missing: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "—"),
            "unknown metrics must read «—»: {texts:?}"
        );
        // Downloads and likes headers stay WORDS (user request 27.12.2026:
        // «скачивания верни текстом», «лайки тоже текстом»).
        assert!(
            texts
                .iter()
                .any(|t| t == &i18n::tr("Downloads").to_uppercase()),
            "downloads header must stay the word: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == &i18n::tr("Likes").to_uppercase()),
            "likes header must stay the word: {texts:?}"
        );
        // The size unit lives in the header, the cells carry bare numbers
        // (user request 27.12.2026: «единицы измерения перенеси в шапку»).
        assert!(
            texts
                .iter()
                .any(|t| t == &format!("{} ({})", i18n::tr("Size"), i18n::tr("GB")).to_uppercase()),
            "size header must carry the unit: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "3.00") && texts.iter().any(|t| t == "1.00"),
            "size cells must be bare GiB numbers: {texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|t| t.ends_with(" GB") || t.ends_with("ГБ")),
            "size cells must not carry the unit: {texts:?}"
        );
    }

    /// The download/update button stays disabled when there is nothing to
    /// update (user request 27.12.2026: «она должна быть недоступная, если
    /// обновлений нет»).
    #[test]
    fn download_button_disabled_without_update() {
        // Catalog row: downloadable.
        assert!(download_button_enabled(false, false, false));
        // Installed with an update available: actionable.
        assert!(download_button_enabled(true, false, true));
        // Installed and up to date: nothing to update.
        assert!(!download_button_enabled(true, false, false));
        // Installed row in the search view reads «Installed»: disabled.
        assert!(!download_button_enabled(true, true, true));
    }

    /// Search results must NOT refit the table columns: the widths stay the
    /// ones the default view had (user request 26.12.2026: «при поиске не
    /// надо растягивать поля под размер значений»).
    #[test]
    fn search_results_do_not_refit_table_columns() {
        let _guard = crate::ui::measure_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("bm-search-norefit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let mut cfg = crate::config::Config::default();
        cfg.models_dir = dir.to_string_lossy().into_owned();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let mut app = ModelsApp::test_new(shared, dir.clone());
        let model_path = dir.join("Short.basalt");
        app.local = vec![crate::models::LocalModel {
            name: "Short.basalt".into(),
            path: model_path,
            repo: "owner/Repo".into(),
            status: "up_to_date".into(),
            has_update: false,
            local_size: 10,
            remote_size: Some(10),
            download_url: String::new(),
            oid: String::new(),
            mtime: String::new(),
            arch: String::new(),
            experts: 0,
            expert_used: 0,
            context: 0,
            advice: Vec::new(),
        }];
        let ctx = egui::Context::default();
        let size = egui::vec2(900.0, 600.0);
        let input = || {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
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
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let before = app.main_table.widths().to_vec();
        assert!(!before.is_empty(), "table must have fitted widths");
        // Deliver a search result with much longer names through the channel.
        let (tx, rx) = mpsc::channel();
        app.search_rx = Some(rx);
        app.searching = true;
        let _ = tx.send(vec![crate::models::RemoteModel {
            name: "A-very-long-search-result-model-name-that-would-never-fit.basalt".into(),
            repo: "owner/repo".into(),
            size: Some(1),
            oid: String::new(),
            download_url: String::new(),
            official: false,
            downloads: 0,
            likes: 0,
            last_modified: String::new(),
        }]);
        app.poll_results();
        assert!(app.view_search);
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        assert_eq!(
            app.main_table.widths(),
            before.as_slice(),
            "column widths must stay as they were before the search"
        );
    }

    /// The clear-search button resets the search state and returns to the
    /// default repository listing (user request 26.12.2026).
    #[test]
    fn clear_search_returns_to_default_repository_view() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("bm-clear-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = crate::config::Config::default();
        cfg.models_dir = dir.to_string_lossy().into_owned();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let mut app = ModelsApp::test_new(shared, dir);
        app.search_query = "basalt".into();
        app.view_search = true;
        app.searching = true;
        app.hf_direct_repo = "jesdga/x".into();
        app.hf_error = "boom".into();
        app.search_results = vec![crate::models::RemoteModel {
            name: "x".into(),
            repo: "a/b".into(),
            size: None,
            oid: String::new(),
            download_url: String::new(),
            official: false,
            downloads: 0,
            likes: 0,
            last_modified: String::new(),
        }];
        // Pre-set `scanning` so refresh_scan does not spawn the network scan.
        app.scanning = true;
        app.clear_search();
        assert!(app.search_query.is_empty());
        assert!(!app.view_search);
        assert!(!app.searching);
        assert!(app.search_rx.is_none());
        assert!(app.search_results.is_empty());
        assert!(app.hf_direct_repo.is_empty());
        assert!(app.hf_error.is_empty());
    }

    /// The repository view carries a name filter next to the sort combo:
    /// rows whose name does not contain the filter (case-insensitive) are
    /// hidden, and the field + sort appear once repository data is on
    /// screen (user request 26.12.2026).
    #[test]
    fn repo_filter_hides_non_matching_search_rows() {
        let _guard = crate::ui::measure_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("bm-repo-filter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = crate::config::Config::default();
        cfg.models_dir = dir.to_string_lossy().into_owned();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let mut app = ModelsApp::test_new(shared, dir);
        let mk = |name: &str| crate::models::RemoteModel {
            name: name.into(),
            repo: "owner/repo".into(),
            size: Some(1),
            oid: String::new(),
            download_url: String::new(),
            official: false,
            downloads: 0,
            likes: 0,
            last_modified: String::new(),
        };
        app.view_search = true;
        app.search_results = vec![mk("Qwen.basalt"), mk("gemma.basalt"), mk("QWEN-2.basalt")];
        app.repo_filter = "qwen".into();
        let rows = app.view_rows();
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["Qwen.basalt", "QWEN-2.basalt"]);
        // Empty filter shows everything again.
        app.repo_filter.clear();
        assert_eq!(app.view_rows().len(), 3);
        // The filter field and the sort selector are on screen with the
        // repository data.
        let ctx = egui::Context::default();
        let size = egui::vec2(1200.0, 720.0);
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
        let mut out = ctx.run_ui(input.clone(), |ui| app.render(ui));
        out.textures_delta.clear();
        let filter_label = i18n::tr("Filter");
        let sort_label = i18n::tr("Sort");
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == &filter_label),
            "filter field missing from the repository view"
        );
        assert!(
            texts.iter().any(|t| t == &sort_label),
            "sort selector missing from the repository view"
        );
        // Direct repository view: no sort/filter cells (user request
        // 26.12.2026: «должны быть только если был поиск по репозиториям»).
        app.hf_direct_repo = "owner/repo".into();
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
            !texts.iter().any(|t| t == &i18n::tr("Sort")),
            "sort cell must not appear in the direct repository view"
        );
        assert!(
            !texts.iter().any(|t| t == &i18n::tr("Filter")),
            "filter cell must not appear in the direct repository view"
        );
    }

    /// The sort control opens its menu on click and the menu marks the
    /// current sort (custom field-styled control; user request 26.12.2026).
    #[test]
    fn sort_menu_marks_current_and_offers_both() {
        let _guard = crate::ui::measure_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("bm-sort-menu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = crate::config::Config::default();
        cfg.models_dir = dir.to_string_lossy().into_owned();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let mut app = ModelsApp::test_new(shared, dir);
        app.view_search = true;
        app.hf_sort = "lastModified".to_string();
        let ctx = egui::Context::default();
        let size = egui::vec2(1200.0, 720.0);
        let input = || {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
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
        let texts = |out: &egui::FullOutput| -> Vec<String> {
            out.shapes
                .iter()
                .filter_map(|sh| match &sh.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect()
        };
        // Closed: control shows the current sort, no menu marks.
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        let t = texts(&out);
        out.textures_delta.clear();
        assert!(t.iter().any(|x| x == &i18n::tr("Newest")));
        assert!(!t.iter().any(|x| x.starts_with('✓')));
        // Open (first frame is the sizing pass, second paints).
        app.sort_menu_open = true;
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        let t = texts(&out);
        out.textures_delta.clear();
        assert!(
            t.iter().any(|x| x == &format!("✓ {}", i18n::tr("Newest"))),
            "menu must mark the current sort"
        );
        assert!(t.iter().any(|x| x == &i18n::tr("Popular")));
    }

    /// Popular/Newest re-sorting is client-side over the fetched results:
    /// no HF re-read, no search restart (user request 26.12.2026: «при
    /// применении фильтра не надо перечитывать репозиторий»).
    #[test]
    fn client_side_sort_follows_hf_sort_without_refetch() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("bm-client-sort-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = crate::config::Config::default();
        cfg.models_dir = dir.to_string_lossy().into_owned();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let mut app = ModelsApp::test_new(shared, dir);
        let mk = |name: &str, downloads: i64, last: &str| crate::models::RemoteModel {
            name: name.into(),
            repo: "owner/repo".into(),
            size: Some(1),
            oid: String::new(),
            download_url: String::new(),
            official: false,
            downloads,
            likes: 0,
            last_modified: last.into(),
        };
        app.view_search = true;
        app.search_results = vec![
            mk("a.basalt", 10, "2026-01-01"),
            mk("b.basalt", 100, "2025-01-01"),
            mk("c.basalt", 50, "2026-06-01"),
        ];
        app.hf_sort = "downloads".to_string();
        let names: Vec<String> = app.view_rows().iter().map(|r| r.name.clone()).collect();
        assert_eq!(names, vec!["b.basalt", "c.basalt", "a.basalt"]);
        app.hf_sort = "lastModified".to_string();
        let names: Vec<String> = app.view_rows().iter().map(|r| r.name.clone()).collect();
        assert_eq!(names, vec!["c.basalt", "a.basalt", "b.basalt"]);
        assert!(!app.searching, "re-sorting must not start a search");
        assert!(app.search_rx.is_none(), "re-sorting must not refetch");
    }

    /// Data refresh must not draw the old inline toolbar spinner; it shows
    /// the waiting cursor instead (user request 26.12.2026: the spinner next
    /// to the search field must go, use the waiting mouse cursor).
    #[test]
    fn refresh_uses_busy_pointer_cursor_without_toolbar_spinner() {
        let _guard = crate::ui::measure_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("bm-wait-cursor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = crate::config::Config::default();
        cfg.models_dir = dir.to_string_lossy().into_owned();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let mut app = ModelsApp::test_new(shared, dir);
        let ctx = egui::Context::default();
        let size = egui::vec2(1200.0, 720.0);
        let input = || {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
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
        // Warm up, then idle (no refresh): not waiting.
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        assert_ne!(out.platform_output.cursor_icon, egui::CursorIcon::Progress);
        // Refresh in progress: classic busy pointer (`Progress`, not KDE's
        // arrowless `Wait` ring) + no spinner arc (the old spinner drew a
        // 3-px wide ring line).
        app.scanning = true;
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        assert_eq!(out.platform_output.cursor_icon, egui::CursorIcon::Progress);
        // An in-flight HF search shows the same busy pointer (user request
        // 26.12.2026: «когда идет поиск, указатель мыши тоже должен быть
        // указатель стрелка с ожиданием»).
        app.scanning = false;
        app.searching = true;
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        assert_eq!(out.platform_output.cursor_icon, egui::CursorIcon::Progress);
        app.searching = false;
        let spinner_lines = out
            .shapes
            .iter()
            .filter(|sh| match &sh.shape {
                egui::epaint::Shape::Vec(v) => v.iter().any(|s| {
                    matches!(
                        s,
                        egui::epaint::Shape::LineSegment { stroke, .. }
                            if stroke.width >= 2.9
                    )
                }),
                _ => false,
            })
            .count();
        assert_eq!(
            spinner_lines, 0,
            "toolbar spinner must not be painted during refresh"
        );
    }

    #[test]
    fn worker_snapshot_drives_rows_and_clears_on_completion() {
        use crate::transfer_worker::{WorkerJob, WorkerSnapshot};
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("bm-worker-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.models_dir = dir.to_string_lossy().into_owned();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let mut app = ModelsApp::test_new(shared, dir.clone());

        let mut st = TransferState::default();
        st.phase = TransferPhase::Running;
        st.downloaded = 42;
        st.total = 100;
        st.pct = 42.0;
        st.status = "42%".into();
        let running = WorkerSnapshot {
            pid: std::process::id(),
            epoch: 11,
            updated_ms: 1,
            jobs: vec![WorkerJob {
                name: "A.basalt".into(),
                state: st.clone(),
            }],
        };
        app.apply_worker_snapshot(&running);
        assert!(app.downloads.contains_key("A.basalt"));
        assert_eq!(app.download_order, vec!["A.basalt".to_string()]);
        assert_eq!(
            app.downloads.get("A.basalt").unwrap().lock().unwrap().pct,
            42.0
        );

        // Reopening the dialog is represented by a fresh ModelsApp; the same
        // worker snapshot must restore the live row/progress immediately.
        let mut reopened = ModelsApp::test_new(app.shared.clone(), dir.clone());
        reopened.apply_worker_snapshot(&running);
        assert!(reopened.downloads.contains_key("A.basalt"));
        assert_eq!(reopened.download_order.len(), 1);

        // Progress updates replace the row state in place.
        let mut st2 = st.clone();
        st2.pct = 77.0;
        st2.downloaded = 77;
        let running2 = WorkerSnapshot {
            jobs: vec![WorkerJob {
                name: "A.basalt".into(),
                state: st2.clone(),
            }],
            ..running.clone()
        };
        app.apply_worker_snapshot(&running2);
        assert_eq!(
            app.downloads
                .get("A.basalt")
                .unwrap()
                .lock()
                .unwrap()
                .downloaded,
            77
        );

        // Terminal state removes the live row exactly once (the persisted final
        // snapshot after the worker exits must not resurrect it).
        let mut done = st2;
        done.phase = TransferPhase::Done;
        done.pct = 100.0;
        done.status = "100%".into();
        let terminal = WorkerSnapshot {
            jobs: vec![WorkerJob {
                name: "A.basalt".into(),
                state: done,
            }],
            ..running2
        };
        app.apply_worker_snapshot(&terminal);
        assert!(!app.downloads.contains_key("A.basalt"));
        assert!(app.download_order.is_empty());
        assert!(app.worker_seen.contains("A.basalt"));
        app.apply_worker_snapshot(&terminal);
        assert!(app.downloads.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Model-settings editor belongs to the Models section: its tab is
    /// the second parameter-pane tab for installed rows (user report
    /// 28.12.2026: it had been wrongly placed into Overview), it opens for the
    /// selected file-name entry and renders the form + fit plan; the Benchmark
    /// tab follows it, and with the engine active the footer offers Save and
    /// restart.
    #[cfg(unix)]
    #[test]
    fn model_settings_tab_belongs_to_models_and_renders_editor() {
        use std::os::unix::fs::PermissionsExt;
        let _lang = crate::ui::lang_test_guard();
        let dir = std::env::temp_dir().join(format!("bm-models-ms-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let plan = serde_json::json!({
            "arch": "deepseek41", "model": "M", "max_context": 131072,
            "kv": {"supported": ["fp8","fp16"], "default": "fp8"},
            "cards": [{"visible": 0, "name": "RTX 5070 Ti"}],
            "memory": {
                "kv": "fp8", "context": 131072, "verdict": "fits", "why": "",
                "experts": {"total": 1000, "bytes": 1000000000u64},
                "cards": [{
                    "device": 0, "visible": 0, "role": "main",
                    "free": 5000000000u64, "total": 16650797056u64, "reclaimed": 0,
                    "reserve": 500000000u64, "weights": 2000000000u64,
                    "kv": {"bytes": 1000000000u64, "per_token": 100, "full": 1000000000u64},
                    "workspace": 200000000u64, "runtime": 50000000u64, "vision": 0,
                    "experts": {"count": 1000, "full": 1000, "bytes": 1000000000u64, "share": 1.0},
                    "used": 3200000000u64
                }],
                "host": {
                    "experts": 1000, "expert_bytes": 1000000000u64, "ple_mode": "direct",
                    "ple": 1000000u64, "pinned": 700000000u64, "total": 1700000000u64,
                    "available": 20000000000u64
                },
                "largest_context": {"fp8": {"starts": 131072, "fits": 131072}}
            }
        });
        std::fs::write(dir.join("plan.json"), plan.to_string()).unwrap();
        let script = dir.join("fake-basalt.sh");
        std::fs::write(
            &script,
            format!("#!/bin/sh\ncat \"{}/plan.json\"\n", dir.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config_path = dir.join("basalt_config.json");
        let cfg_json = serde_json::json!({
            "models": [
                {"alias": "M", "model": "/models/M.basalt", "max-context": 131072, "kv": "fp8"},
                {"alias": "N", "model": "/models/N.basalt", "max-context": 65536, "kv": "int8"}
            ]
        });
        std::fs::write(&config_path, cfg_json.to_string()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.basalt_config = config_path.to_string_lossy().into_owned();
        cfg.launch_command = script.to_string_lossy().into_owned();
        cfg.engine_dir = dir.to_string_lossy().into_owned();
        cfg.service = "bm-no-such-service".into();
        cfg.launch_mode = crate::config::LAUNCH_MODE_COMMAND.to_string();
        cfg.models_dir = dir.to_string_lossy().into_owned();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let mut app = ModelsApp::test_new(shared, dir.clone());
        app.local = vec![
            LocalModel {
                name: "M.basalt".into(),
                path: dir.join("M.basalt"),
                repo: "owner/Repo".into(),
                status: "up_to_date".into(),
                has_update: false,
                local_size: 10,
                remote_size: Some(10),
                download_url: String::new(),
                oid: String::new(),
                mtime: String::new(),
                arch: String::new(),
                experts: 0,
                expert_used: 0,
                context: 0,
                advice: Vec::new(),
            },
            LocalModel {
                name: "N.basalt".into(),
                path: dir.join("N.basalt"),
                repo: "owner/Repo".into(),
                status: "up_to_date".into(),
                has_update: false,
                local_size: 12,
                remote_size: Some(12),
                download_url: String::new(),
                oid: String::new(),
                mtime: String::new(),
                arch: String::new(),
                experts: 0,
                expert_used: 0,
                context: 0,
                advice: Vec::new(),
            },
        ];
        app.selected = Some(0);
        let ctx = egui::Context::default();
        let size = egui::vec2(1400.0, 900.0);
        let input = || {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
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
        fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        collect(s, out);
                    }
                }
                _ => {}
            }
        }
        let gather = |out: &egui::FullOutput| -> Vec<String> {
            let mut v = Vec::new();
            for sh in &out.shapes {
                collect(&sh.shape, &mut v);
            }
            v
        };

        // Frame 1 in the default Overview tab: the «Model settings» tab label
        // is part of the Models parameter pane (not Overview).
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let t = gather(&out);
        assert!(
            t.iter().any(|x| x == &i18n::tr("Model settings")),
            "Model-settings tab missing from Models pane: {t:?}"
        );
        // Tab order: Overview → Model settings («Настройка») → Benchmark →
        // Sections → Pack Metadata → HF.
        let pos = |label: &str| {
            t.iter()
                .position(|x| x == &i18n::tr(label))
                .unwrap_or_else(|| panic!("tab label {label:?} missing: {t:?}"))
        };
        assert!(
            pos("Overview") < pos("Model settings")
                && pos("Model settings") < pos("Benchmark")
                && pos("Benchmark") < pos("Sections")
                && pos("Sections") < pos("Pack Metadata")
                && pos("Pack Metadata") < pos("HF"),
            "wrong Models tab order: {t:?}"
        );

        // Switch to it: the editor opens for the selected file-name entry and
        // the debounced plan preview eventually renders the verdict.
        app.params_tab = PTab::ModelSettings;
        let mut joined = String::new();
        for i in 0..120 {
            let mut out = ctx.run_ui(input(), |ui| app.render(ui));
            out.textures_delta.clear();
            joined = gather(&out).join(" | ");
            if joined.contains(&i18n::tr("Fits on the cards")) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
            if i == 0 {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        assert!(
            joined.contains(&i18n::tr("Fits on the cards")),
            "plan preview missing in Models tab: {joined}"
        );
        assert!(joined.contains(&i18n::tr("Context")), "{joined}");
        assert!(joined.contains(&i18n::tr("Save")), "{joined}");
        assert!(joined.contains(&i18n::tr("Reload")), "{joined}");
        assert!(joined.contains("basalt_config.json"), "{joined}");
        assert!(
            !joined.contains(&i18n::tr("Cancel")),
            "Cancel button removed: {joined}"
        );
        assert!(
            !joined.contains(&i18n::tr("Save and restart")),
            "Save button is always «Save»: {joined}"
        );
        // Nothing loaded yet: the header must say Stopped, not Running.
        assert!(joined.contains(&i18n::tr("Stopped")), "{joined}");
        assert!(
            !joined.contains(&i18n::tr("Running")),
            "unloaded selected model must not read Running: {joined}"
        );

        // Mark M.basalt loaded in the `/v1/models` snapshot: now the header
        // says Running and the Reload toggle is active; selecting the OTHER
        // (unloaded) model must go back to Stopped (user report 28.12.2026:
        // «на любой выбранной модели пишет запущен!»).
        app.server_model_states
            .insert("M.basalt".into(), "loaded".into());
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let joined_m = gather(&out).join(" | ");
        assert!(joined_m.contains(&i18n::tr("Running")), "{joined_m}");
        assert!(!joined_m.contains(&i18n::tr("Stopped")), "{joined_m}");
        assert!(joined_m.contains(&i18n::tr("Save")), "{joined_m}");
        assert!(joined_m.contains(&i18n::tr("Reload")), "{joined_m}");
        assert!(
            !joined_m.contains(&i18n::tr("Save and restart")),
            "Save label never changes: {joined_m}"
        );
        assert!(
            !joined_m.contains(&i18n::tr("Model settings unavailable")),
            "entry must be found by file name: {joined_m}"
        );

        app.selected = Some(1);
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let joined_n = gather(&out).join(" | ");
        assert!(
            joined_n.contains(&i18n::tr("Stopped")) && !joined_n.contains(&i18n::tr("Running")),
            "unloaded N must read Stopped while M is loaded: {joined_n}"
        );
        assert!(
            joined_n.contains(&i18n::tr("Save")),
            "Save visible for unlocked model: {joined_n}"
        );
        drop(app);
        drop(rt);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Benchmark tab owns the page's top toolbar: its Run/Export/Delete
    /// menu is painted above the data pane and replaces the Models toolbar,
    /// while the tab body itself starts with «Run mode» (user request
    /// 31.12.2026: «меню должно сверху и заменяться на меню из бенчмарка»).
    #[test]
    fn benchmark_tab_owns_the_top_toolbar() {
        let _lang = crate::ui::lang_test_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("bm-models-bench-top-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let mut cfg = crate::config::Config::default();
        cfg.basalt_config = dir.join("no.json").to_string_lossy().into_owned();
        cfg.launch_command = String::new();
        cfg.service = "bm-no-such-service".into();
        cfg.launch_mode = crate::config::LAUNCH_MODE_COMMAND.to_string();
        cfg.models_dir = dir.to_string_lossy().into_owned();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let mut app = ModelsApp::test_new(shared.clone(), dir.clone());
        app.local = vec![LocalModel {
            name: "M.basalt".into(),
            path: dir.join("M.basalt"),
            repo: String::new(),
            status: "up_to_date".into(),
            has_update: false,
            local_size: 10,
            remote_size: None,
            download_url: String::new(),
            oid: String::new(),
            mtime: String::new(),
            arch: String::new(),
            experts: 0,
            expert_used: 0,
            context: 0,
            advice: Vec::new(),
        }];
        app.selected = Some(0);
        app.params_tab = PTab::Bench;
        let ctx = egui::Context::default();
        let size = egui::vec2(1280.0, 820.0);
        let input = || {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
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
        fn placed(shape: &egui::Shape, out: &mut Vec<(String, f32)>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push((t.galley.text().to_string(), t.pos.y)),
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        placed(s, out);
                    }
                }
                _ => {}
            }
        }
        let gather = |out: &egui::FullOutput| -> Vec<(String, f32)> {
            let mut v = Vec::new();
            for sh in &out.shapes {
                placed(&sh.shape, &mut v);
            }
            v
        };
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let t = gather(&out);
        let texts: Vec<&str> = t.iter().map(|(s, _)| s.as_str()).collect();
        let joined = texts.join(" | ");
        assert!(
            texts.iter().any(|s| *s == i18n::tr("Run")),
            "Benchmark Run in top toolbar: {joined}"
        );
        assert!(texts.iter().any(|s| *s == i18n::tr("Export")), "{joined}");
        assert!(texts.iter().any(|s| *s == i18n::tr("Delete")), "{joined}");
        assert!(
            !texts.iter().any(|s| *s == i18n::tr("Refresh / Check")),
            "Models toolbar must be replaced on Benchmark tab: {joined}"
        );
        assert!(
            texts.iter().any(|s| *s == i18n::tr("Run mode")),
            "Benchmark body starts below the top menu: {joined}"
        );
        let run_y = t.iter().find(|(s, _)| s == &i18n::tr("Run")).unwrap().1;
        let tab_y = t
            .iter()
            .find(|(s, _)| s == &i18n::tr("Benchmark"))
            .unwrap()
            .1;
        assert!(
            run_y < tab_y,
            "Benchmark menu must be above the tab strip: run_y={run_y}, tab_y={tab_y}"
        );

        app.params_tab = PTab::Overview;
        let mut out = ctx.run_ui(input(), |ui| app.render(ui));
        out.textures_delta.clear();
        let t = gather(&out);
        let texts: Vec<&str> = t.iter().map(|(s, _)| s.as_str()).collect();
        let joined = texts.join(" | ");
        assert!(
            texts.iter().any(|s| *s == i18n::tr("Refresh / Check")),
            "Models toolbar returns on Overview: {joined}"
        );
        assert!(
            !texts.iter().any(|s| *s == i18n::tr("Run")),
            "Benchmark menu must not stay on Overview: {joined}"
        );
        // Three logical groups in the Models toolbar: repository actions |
        // search | engine/torrent actions.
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
        assert_eq!(
            separators, 3,
            "Models toolbar group separators: {separators}"
        );
        drop(app);
        drop(rt);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_target_prefers_the_loaded_model_over_the_edited_alias() {
        // The engine had DeepSeek loaded while another entry is edited: the
        // restart reloads the loaded model so its saved settings take effect.
        assert_eq!(
            reload_target_from_loaded(&["DeepSeek-V4.1-Flash-1214-iq1".to_string()], "Qwen3"),
            "DeepSeek-V4.1-Flash-1214-iq1"
        );
        // Nothing loaded yet: fall back to the edited entry's alias.
        assert_eq!(
            reload_target_from_loaded(&[], " Qwen4-35B-A3B "),
            "Qwen4-35B-A3B"
        );
        assert_eq!(
            reload_target_from_loaded(&[String::new()], "Wanted"),
            "Wanted"
        );
    }
}
