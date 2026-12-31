//! Torrent runtime management for the UI: start/stop/resume/remove downloads
//! and seeders, persist active downloads into the torrent registry, and build
//! the merged [`TorrentSnapshot`] list (live jobs + stopped registry entries)
//! for the qBittorrent-style transfer window.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::config::Config;
use crate::torrent::client::{DownloadEnd, DownloadParams, TorrentSource};
use crate::torrent::meta::{parse_info_hash, parse_magnet, parse_torrent_bytes};
use crate::torrent::telemetry::{
    FileDetail, TorrentPhase, TorrentSnapshot, TorrentTelemetry, TrackerDetail,
};
use crate::torrent::{load_torrent_registry, save_torrent_registry};
use crate::ui::Shared;

static JOB_SEQ: AtomicU64 = AtomicU64::new(1);

/// A running download job held in [`crate::ui::Context::downloads`].
pub struct DownloadJob {
    pub telemetry: Arc<TorrentTelemetry>,
    pub running: Arc<AtomicBool>,
    pub source: TorrentSource,
    pub removed: Arc<AtomicBool>,
    pub delete_on_remove: Arc<AtomicBool>,
}

fn models_dir_from_cfg(cfg: &Config) -> PathBuf {
    let d = cfg.models_dir.trim();
    if d.is_empty() {
        crate::paths::default_models_dir()
    } else {
        crate::util::expanduser(d)
    }
}

fn dht_nodes_from_cfg(cfg: &Config) -> Vec<String> {
    cfg.extra
        .get("dht_nodes")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// Synchronous best-effort preview of a source: known info hash + display
/// name (used for immediate registry/telemetry rows before the async job
/// resolves; URL/remote inputs are unknown until fetched).
pub(crate) fn preview_source(src: &TorrentSource) -> (String, String) {
    match src {
        TorrentSource::Magnet(raw) => match parse_magnet(raw) {
            Ok(m) => {
                let name = if m.name.trim().is_empty() {
                    format!("{}…", &m.info_hash_hex[..12])
                } else {
                    m.name
                };
                (m.info_hash_hex, name)
            }
            Err(_) => (String::new(), "magnet link".to_string()),
        },
        TorrentSource::Hash(h) => {
            let hash = parse_info_hash(h).map(hex::encode).unwrap_or_default();
            let name = if hash.len() >= 12 {
                format!("{}…", &hash[..12])
            } else {
                h.clone()
            };
            (hash, name)
        }
        TorrentSource::TorrentFile(path) => match std::fs::read(path)
            .ok()
            .and_then(|b| parse_torrent_bytes(&b).ok())
        {
            Some(meta) => (meta.info_hash_hex, meta.name),
            None => {
                let name = path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "torrent".to_string());
                (String::new(), name)
            }
        },
        TorrentSource::Url(url) => {
            let seg = url
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or("URL")
                .to_string();
            (String::new(), seg)
        }
    }
}

/// True when a download/seeding job for this info hash is actively running in
/// THIS process (live downloads, live seeders, in-flight `Checking` starts).
/// Stopped registry entries must NOT count: the old fallback read
/// `seeding || !paused` from the registry, and a stopped entry (`seeding:
/// false`, `paused` absent) read as "still active" — «Start» on a stopped row
/// did nothing.
fn hash_present(shared: &Shared, hash: &str) -> bool {
    if hash.is_empty() {
        return false;
    }
    let low = hash.to_lowercase();
    if let Ok(map) = shared.downloads.lock() {
        for job in map.values() {
            let h = job
                .telemetry
                .info_hash
                .lock()
                .map(|g| g.to_lowercase())
                .unwrap_or_default();
            if h == low {
                return true;
            }
        }
    }
    if let Ok(map) = shared.seeders.lock() {
        for seeder in map.values() {
            if seeder.info_hash.eq_ignore_ascii_case(hash) {
                return true;
            }
        }
    }
    if let Ok(map) = shared.seeding_pending.lock() {
        for p in map.values() {
            if !p.info_hash.is_empty() && p.info_hash.eq_ignore_ascii_case(&low) {
                return true;
            }
        }
    }
    false
}

/// True when a seeder (live or in-flight start) already owns this name.
fn seeder_name_active(shared: &Shared, name: &str) -> bool {
    if let Ok(map) = shared.seeders.lock() {
        if map.contains_key(name) {
            return true;
        }
    }
    if let Ok(map) = shared.seeding_pending.lock() {
        if map.contains_key(name) {
            return true;
        }
    }
    false
}

/// Outcome of [`start_download`] for the calling UI: lets the search tab
/// report «added» / «already active» instead of silently ignoring the click
/// (user request 29.12.2026).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartOutcome {
    /// The job was inserted and runs in this process.
    Started,
    /// A download/seeder for this hash is already active; nothing started.
    AlreadyActive,
    /// Delegated to the tray daemon over IPC and delivered.
    Forwarded,
    /// The tray daemon socket could not be reached (the user was notified).
    Unreachable,
}

/// Start a download job (magnet/URL/.torrent/hash) or focus/ignore duplicates.
/// `dest` is the folder the user picked for this download (native folder
/// picker, user request 31.12.2026): the files are installed there; `None`
/// falls back to the configured models dir (resumes of already-recorded
/// downloads pass their registry `save_path`). In tray-daemon dialog children
/// the work is delegated to the daemon via IPC (the folder travels with it).
pub fn start_download(
    shared: Shared,
    source: TorrentSource,
    dest: Option<PathBuf>,
) -> StartOutcome {
    if crate::ipc::is_child() {
        return if ipc_lost_notice(&crate::ipc::Msg::TorrentStart { source, dest }) {
            StartOutcome::Forwarded
        } else {
            StartOutcome::Unreachable
        };
    }
    let cfg = shared.config();
    let (hash_hint, name_hint) = preview_source(&source);
    if !hash_hint.is_empty() && hash_present(&shared, &hash_hint) {
        return StartOutcome::AlreadyActive;
    }
    let telemetry = Arc::new(TorrentTelemetry::new(&name_hint, &hash_hint));
    telemetry.set_name(&name_hint);
    telemetry.set_source(&source.caption());
    telemetry.set_phase(TorrentPhase::Metadata);
    let running = Arc::new(AtomicBool::new(true));
    let removed = Arc::new(AtomicBool::new(false));
    let delete_on_remove = Arc::new(AtomicBool::new(false));
    let job_key = format!("dl-{}", JOB_SEQ.fetch_add(1, Ordering::Relaxed));
    {
        // Atomic duplicate check: two rapid clicks on the same source used to
        // spawn two parallel jobs (the hash is only known after the pre-check
        // above resolved the source).
        let mut map = shared.downloads.lock().unwrap();
        if !hash_hint.is_empty() {
            let low = hash_hint.to_lowercase();
            if map.values().any(|job| {
                job.telemetry
                    .info_hash
                    .lock()
                    .map(|g| g.to_lowercase())
                    .unwrap_or_default()
                    == low
            }) {
                return StartOutcome::AlreadyActive;
            }
        }
        map.insert(
            job_key.clone(),
            DownloadJob {
                telemetry: telemetry.clone(),
                running: running.clone(),
                source: source.clone(),
                removed: removed.clone(),
                delete_on_remove: delete_on_remove.clone(),
            },
        );
    }
    let models_dir = models_dir_from_cfg(&cfg);
    // The user-picked folder is the install destination; without one the
    // configured models dir is used (resume paths keep their recorded
    // `save_path`). Staging always lives under the configured models dir.
    let dest_dir = dest.unwrap_or_else(|| models_dir.clone());
    let torrents_dir = crate::paths::torrents_dir();
    let default_trackers = crate::torrent::torrent_trackers(&cfg);
    let seeding_port = cfg.seeding_port;
    let webseed_port = cfg.webseed_port;
    let dht_enabled = cfg.dht_enabled;
    let dht_nodes = dht_nodes_from_cfg(&cfg);
    let service = cfg.service.clone();

    let shared2 = shared.clone();
    shared.rt.spawn(async move {
        // Persist the active download into the registry (monitor) so a crash
        // / restart can resume it. Writes are keyed by info hash until the
        // completion step moves the entry to the final model name.
        let monitor_done = Arc::new(AtomicBool::new(false));
        let mon_shared = shared2.clone();
        let mon_telemetry = telemetry.clone();
        let mon_source = source.clone();
        let mon_dest = dest_dir.clone();
        let mon_done = monitor_done.clone();
        let monitor = tokio::spawn(async move {
            let mut last = Instant::now() - Duration::from_secs(5);
            while !mon_done.load(Ordering::Relaxed) {
                if Instant::now().duration_since(last) >= Duration::from_millis(300) {
                    last = Instant::now();
                    upsert_download_registry(&mon_shared, &mon_telemetry, &mon_source, &mon_dest);
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        });

        let finalize_dest = dest_dir.clone();
        let params = DownloadParams {
            source: source.clone(),
            models_dir,
            dest_dir,
            torrents_dir,
            default_trackers,
            seeding_port,
            dht_enabled,
            dht_nodes,
            running: running.clone(),
            telemetry: telemetry.clone(),
        };
        let end = crate::torrent::client::run_download(params).await;
        monitor_done.store(true, Ordering::Relaxed);
        monitor.abort();
        let was_removed = removed.load(Ordering::Relaxed);
        let delete_files = delete_on_remove.load(Ordering::Relaxed);

        if let Ok(mut map) = shared2.downloads.lock() {
            map.remove(&job_key);
        }
        let hash = telemetry
            .info_hash
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let snap_down = telemetry.downloaded.load(Ordering::Relaxed);

        match end {
            DownloadEnd::Completed(outcome) => {
                if was_removed {
                    cleanup_registry_for_hash(&hash);
                    let _ = std::fs::remove_dir_all(
                        models_dir_of_shared(&shared2)
                            .join(".torrent-download")
                            .join(&outcome.meta.info_hash_hex),
                    );
                    if delete_files {
                        for (_, path) in &outcome.entries {
                            let _ = std::fs::remove_file(path);
                        }
                    }
                    return;
                }
                cleanup_registry_for_hash(&hash);
                let _ = crate::torrent::client::mark_registry_for_reuse(&outcome);
                let spec = crate::torrent::seeder::SeederSpec {
                    name: outcome.meta.name.clone(),
                    entries: outcome.entries.clone(),
                    trackers: outcome.meta.trackers.clone(),
                    webseed_port,
                    comment: String::new(),
                    seeding_port,
                    dht_enabled,
                    dht_nodes: dht_nodes_from_cfg(&shared2.config()),
                };
                crate::ui::start_seeding(shared2.clone(), spec);
                if !service.trim().is_empty() {
                    crate::notify::notify(
                        &service,
                        &crate::i18n::tr_f(
                            "Downloaded and now seeding: {name}",
                            &[("name", outcome.meta.name.as_str())],
                        ),
                    );
                }
            }
            DownloadEnd::Stopped => {
                if was_removed {
                    cleanup_registry_for_hash(&hash);
                    let _ = std::fs::remove_dir_all(
                        models_dir_of_shared(&shared2)
                            .join(".torrent-download")
                            .join(&hash),
                    );
                    if delete_files {
                        cleanup_installed_files_for_hash(&shared2, &hash);
                    }
                    return;
                }
                finalize_download_registry(
                    &shared2,
                    &telemetry,
                    &source,
                    false,
                    "",
                    snap_down,
                    &finalize_dest,
                );
            }
            DownloadEnd::Failed(err) => {
                if was_removed {
                    cleanup_registry_for_hash(&hash);
                    let _ = std::fs::remove_dir_all(
                        models_dir_of_shared(&shared2)
                            .join(".torrent-download")
                            .join(&hash),
                    );
                    if delete_files {
                        cleanup_installed_files_for_hash(&shared2, &hash);
                    }
                    return;
                }
                finalize_download_registry(
                    &shared2,
                    &telemetry,
                    &source,
                    true,
                    &err,
                    snap_down,
                    &finalize_dest,
                );
                if !service.trim().is_empty() && !hash.is_empty() {
                    crate::notify::notify(&service, &err);
                }
            }
        }
    });
    StartOutcome::Started
}

/// Configured models directory of a live context (the download fallback).
pub(crate) fn models_dir_of_shared(shared: &Shared) -> PathBuf {
    models_dir_from_cfg(&shared.config())
}

/// Folder a registry entry's files live in: its recorded `save_path` (the
/// folder the user picked when the download started, user request
/// 31.12.2026), else the fallback (the configured models dir).
pub(crate) fn registry_save_path(obj: &serde_json::Map<String, Value>, fallback: &Path) -> PathBuf {
    obj.get("save_path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| fallback.to_path_buf())
}

/// Child→daemon torrent command with delivery feedback: a stale/dead daemon
/// used to swallow start/stop/resume/remove silently (the row simply never
/// changed). Warn loudly instead. Returns whether the command was delivered.
fn ipc_lost_notice(msg: &crate::ipc::Msg) -> bool {
    if !crate::ipc::emit_checked(msg) {
        let cfg = crate::config::Config::load();
        let service = if cfg.service.trim().is_empty() {
            crate::paths::DEFAULT_SERVICE.to_string()
        } else {
            cfg.service.clone()
        };
        crate::notify::notify(
            &service,
            &crate::i18n::tr("Could not reach the tray daemon; the command was not executed."),
        );
        false
    } else {
        true
    }
}

/// Upsert a registry entry for an active download keyed by info hash, storing
/// the source and the install destination so startup can resume it.
fn upsert_download_registry(
    _shared: &Shared,
    telemetry: &Arc<TorrentTelemetry>,
    source: &TorrentSource,
    dest_dir: &Path,
) {
    let hash = telemetry
        .info_hash
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    if hash.len() != 40 {
        return;
    }
    let snap = telemetry.snapshot();
    // Telemetry carries the destination once the client resolved it; until
    // then (metadata phase) the job's own destination is authoritative.
    let save_path = if !snap.save_path.trim().is_empty() {
        snap.save_path.clone()
    } else {
        dest_dir.to_string_lossy().into_owned()
    };
    let reg = load_torrent_registry();
    let Some((key, entry)) = download_registry_entry(&reg, &hash, &snap, source, &save_path) else {
        return;
    };
    let mut reg = reg;
    reg.insert(key, entry);
    save_torrent_registry(&reg);
}

/// Build the registry row for an active download (pure — the monitor loop and
/// its tests share it). Finds an existing same-hash entry (a paused or
/// in-progress download) and reuses its key, refusing to overwrite a finished
/// installed entry (`seeding` and not paused → `None`). `save_path` is the
/// folder this download installs into (the user-picked destination).
fn download_registry_entry(
    reg: &serde_json::Map<String, Value>,
    hash: &str,
    snap: &TorrentSnapshot,
    source: &TorrentSource,
    save_path: &str,
) -> Option<(String, Value)> {
    // Find an existing same-hash entry (a paused or in-progress download);
    // refuse to overwrite a finished installed entry.
    let mut key = hash.to_lowercase();
    if let Some((k, v)) = reg
        .iter()
        .find(|(_, v)| {
            v.as_object()
                .and_then(|o| o.get("info_hash"))
                .and_then(|h| h.as_str())
                .map(|h| h.eq_ignore_ascii_case(&hash))
                .unwrap_or(false)
        })
        .map(|(k, v)| (k.clone(), v.clone()))
    {
        let paused = v
            .as_object()
            .and_then(|o| o.get("paused"))
            .and_then(|p| p.as_bool())
            .unwrap_or(false);
        let seeding = v
            .as_object()
            .and_then(|o| o.get("seeding"))
            .and_then(|p| p.as_bool())
            .unwrap_or(false);
        if seeding && !paused {
            // Already installed/seeding: do not clobber.
            return None;
        }
        key = k;
    }
    let trackers: Vec<String> = snap.trackers.iter().map(|t| t.url.clone()).collect();
    let files: Vec<String> = snap.files.iter().map(|f| f.path.clone()).collect();
    let file_sizes: Vec<u64> = snap.files.iter().map(|f| f.size).collect();
    let mut entry = Map::new();
    entry.insert("info_hash".to_string(), json!(hash));
    entry.insert("name".to_string(), json!(snap.name));
    entry.insert("size".to_string(), json!(snap.size as i64));
    entry.insert("downloaded".to_string(), json!(snap.downloaded as i64));
    entry.insert("trackers".to_string(), json!(trackers));
    entry.insert("seeding".to_string(), json!(false));
    entry.insert("downloading".to_string(), json!(true));
    entry.insert("paused".to_string(), json!(false));
    entry.insert("files".to_string(), json!(files));
    entry.insert("file_sizes".to_string(), json!(file_sizes));
    entry.insert("save_path".to_string(), json!(save_path));
    entry.insert(
        "source".to_string(),
        serde_json::to_value(source).unwrap_or(Value::Null),
    );
    entry.insert("source_name".to_string(), json!(source.caption()));
    Some((key, Value::Object(entry)))
}

/// Mark a stopped/failed download in the registry (paused=true, optionally
/// recording the error string for the UI Error state). `dest_dir` is the
/// job's install destination: the stopped row keeps the folder its files
/// were going to land in (its own recorded `save_path` wins when present).
fn finalize_download_registry(
    _shared: &Shared,
    telemetry: &Arc<TorrentTelemetry>,
    source: &TorrentSource,
    failed: bool,
    err: &str,
    downloaded: u64,
    dest_dir: &Path,
) {
    let hash = telemetry
        .info_hash
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    if hash.len() != 40 {
        return;
    }
    let snap = telemetry.snapshot();
    let mut reg = load_torrent_registry();
    let key = reg
        .iter()
        .find(|(_, v)| {
            v.as_object()
                .and_then(|o| o.get("info_hash"))
                .and_then(|h| h.as_str())
                .map(|h| h.eq_ignore_ascii_case(&hash))
                .unwrap_or(false)
        })
        .map(|(k, _)| k.clone())
        .unwrap_or_else(|| hash.to_lowercase());
    let existing = reg
        .get(&key)
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    let mut entry = Map::new();
    entry.insert("info_hash".to_string(), json!(hash));
    let name = if !snap.name.is_empty() {
        snap.name.clone()
    } else {
        existing
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    entry.insert("name".to_string(), json!(name));
    entry.insert(
        "size".to_string(),
        json!(
            existing
                .get("size")
                .and_then(|v| v.as_i64())
                .unwrap_or(snap.size as i64)
        ),
    );
    entry.insert("downloaded".to_string(), json!(downloaded as i64));
    let trackers: Vec<String> = snap.trackers.iter().map(|t| t.url.clone()).collect();
    let trackers = if trackers.is_empty() {
        existing.get("trackers").cloned().unwrap_or(json!([]))
    } else {
        json!(trackers)
    };
    entry.insert("trackers".to_string(), trackers);
    entry.insert("seeding".to_string(), json!(false));
    entry.insert("downloading".to_string(), json!(false));
    entry.insert("paused".to_string(), json!(true));
    if failed {
        entry.insert("error".to_string(), json!(err));
    }
    let files: Vec<String> = snap.files.iter().map(|f| f.path.clone()).collect();
    let files = if files.is_empty() {
        existing.get("files").cloned().unwrap_or(json!([]))
    } else {
        json!(files)
    };
    entry.insert("files".to_string(), files);
    let file_sizes: Vec<u64> = snap.files.iter().map(|f| f.size).collect();
    if !file_sizes.is_empty() {
        entry.insert("file_sizes".to_string(), json!(file_sizes));
    }
    entry.insert(
        "source".to_string(),
        serde_json::to_value(source).unwrap_or(Value::Null),
    );
    entry.insert("source_name".to_string(), json!(source.caption()));
    // Keep the folder this download was going to install into: the row's own
    // recorded save_path (set while downloading) wins, else the job dest.
    let save_path = registry_save_path(&existing, dest_dir);
    entry.insert("save_path".to_string(), json!(save_path.to_string_lossy()));
    reg.insert(key, Value::Object(entry));
    save_torrent_registry(&reg);
}

/// Remove all temporary/in-progress registry entries matching this info hash
/// (download rows keyed by hash); leaves final model-name entries alone when
/// they are completed installed torrents.
fn cleanup_registry_for_hash(hash: &str) {
    if hash.is_empty() {
        return;
    }
    let mut reg = load_torrent_registry();
    let before = reg.len();
    let keys: Vec<String> = reg
        .iter()
        .filter(|(k, v)| {
            let same_hash = v
                .as_object()
                .and_then(|o| o.get("info_hash"))
                .and_then(|h| h.as_str())
                .map(|h| h.eq_ignore_ascii_case(hash))
                .unwrap_or(false);
            let downloading = v
                .as_object()
                .and_then(|o| o.get("downloading"))
                .and_then(|b| b.as_bool())
                .unwrap_or(false);
            same_hash && (downloading || k.eq_ignore_ascii_case(hash))
        })
        .map(|(k, _)| k.clone())
        .collect();
    for k in keys {
        reg.remove(&k);
    }
    if reg.len() != before {
        save_torrent_registry(&reg);
    }
}

/// Delete installed files listed under registry entries with this info hash.
fn cleanup_installed_files_for_hash(shared: &Shared, hash: &str) {
    let models_dir = models_dir_of_shared(shared);
    let reg = load_torrent_registry();
    for entry in reg.values() {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let same = obj
            .get("info_hash")
            .and_then(|v| v.as_str())
            .map(|h| h.eq_ignore_ascii_case(hash))
            .unwrap_or(false);
        if !same {
            continue;
        }
        // The row's files live in its save_path (user-picked destination).
        let base_dir = registry_save_path(obj, &models_dir);
        if let Some(arr) = obj.get("files").and_then(|v| v.as_array()) {
            for f in arr {
                if let Some(rel) = f.as_str() {
                    let _ = std::fs::remove_file(base_dir.join(rel));
                }
            }
        }
    }
}

/// Stop an active download or seeding torrent. `selector` is
/// `TorrentSnapshot::registry_key` (a `dl:<job>` prefix for live download jobs,
/// a model name for seeders) or an info hash.
pub fn stop_torrent(shared: &Shared, selector: &str) {
    if crate::ipc::is_child() {
        ipc_lost_notice(&crate::ipc::Msg::TorrentStop(selector.to_string()));
        return;
    }
    // `dl:<job>` selectors map directly to a live download job key.
    if let Some(job_key) = selector.strip_prefix("dl:") {
        if stop_download_job_key(shared, job_key) {
            return;
        }
    }
    let mut stopped = false;
    if let Ok(map) = shared.downloads.lock() {
        for job in map.values() {
            let hash = job
                .telemetry
                .info_hash
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            if selector == job.source.caption()
                || (!hash.is_empty() && hash.eq_ignore_ascii_case(selector))
            {
                job.running.store(false, Ordering::Relaxed);
                stopped = true;
            }
        }
    }
    // Fallback/also: selector <-> job registry_key is `dl:<job>` mapped by the
    // UI snapshot; stop by direct data hash if present.
    if let Ok(map) = shared.downloads.lock() {
        for job in map.values() {
            let hash = job
                .telemetry
                .info_hash
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            if !hash.is_empty() && hash.eq_ignore_ascii_case(selector) {
                job.running.store(false, Ordering::Relaxed);
                stopped = true;
            }
        }
    }
    let mut names_to_stop: Vec<String> = Vec::new();
    if let Ok(map) = shared.seeders.lock() {
        for (name, seeder) in map.iter() {
            if name == selector || seeder.info_hash.eq_ignore_ascii_case(selector) {
                names_to_stop.push(name.clone());
            }
        }
    }
    // A start still in flight (`Checking`) is cancelled through its flag.
    if let Ok(map) = shared.seeding_pending.lock() {
        for (name, p) in map.iter() {
            if name == selector
                || (!selector.is_empty() && p.info_hash.eq_ignore_ascii_case(selector))
            {
                names_to_stop.push(name.clone());
            }
        }
    }
    for n in names_to_stop {
        crate::ui::stop_seeding(shared, &n);
        stopped = true;
    }
    let _ = stopped;
}

/// Stop a specific live download job key (used by UI row `registry_key`
/// "dl:<job>"). Returns true when found.
pub fn stop_download_job_key(shared: &Shared, job_key: &str) -> bool {
    if let Ok(map) = shared.downloads.lock() {
        if let Some(job) = map.get(job_key) {
            job.running.store(false, Ordering::Relaxed);
            return true;
        }
    }
    false
}

/// Resume a stopped torrent by registry key (download with persisted source,
/// or re-seed installed files).
pub fn resume_torrent(shared: Shared, selector: &str) {
    if crate::ipc::is_child() {
        ipc_lost_notice(&crate::ipc::Msg::TorrentResume(selector.to_string()));
        return;
    }
    let reg = load_torrent_registry();
    let found: Option<(String, Map<String, Value>)> = if let Some(v) = reg.get(selector) {
        v.as_object().map(|o| (selector.to_string(), o.clone()))
    } else {
        reg.iter().find_map(|(k, v)| {
            let o = v.as_object()?;
            let h = o.get("info_hash").and_then(|x| x.as_str()).unwrap_or("");
            if !h.is_empty() && h.eq_ignore_ascii_case(selector) {
                Some((k.clone(), o.clone()))
            } else {
                None
            }
        })
    };
    let Some((key, obj)) = found else {
        return;
    };
    let hash = obj
        .get("info_hash")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    // Already active? Do nothing. Only LIVE work counts — a stopped registry
    // entry must not block the resume (the old `hash_present` fallback did).
    if !hash.is_empty() && hash_present(&shared, &hash) {
        return;
    }
    if seeder_name_active(&shared, &key) {
        return;
    }
    let has_source = obj.get("source").map(|v| !v.is_null()).unwrap_or(false);
    let files: Vec<String> = obj
        .get("files")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let models_dir = models_dir_from_cfg(&shared.config());
    // The row's files live in its recorded save_path (the folder the user
    // picked for the download), else the configured models dir.
    let base_dir = registry_save_path(&obj, &models_dir);
    // The seeder name IS the registry key (torrent title); a 40-hex key
    // belongs to a download row whose final name is still unknown.
    let looks_like_hash = key.len() == 40 && key.chars().all(|c| c.is_ascii_hexdigit());
    let name = if !looks_like_hash {
        key.clone()
    } else {
        obj.get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(String::from)
            .or_else(|| files.first().cloned())
            .unwrap_or_default()
    };
    // Legacy entries without a `files` list: the name is the single file.
    let rels: Vec<String> = if files.is_empty() {
        vec![name.clone()]
    } else {
        files
    };
    let all_files_exist = !rels.is_empty() && rels.iter().all(|f| base_dir.join(f).is_file());
    if all_files_exist && !name.trim().is_empty() {
        // Re-seed installed files from the registry entry.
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
        let cfg = shared.config();
        let entries: Vec<(String, PathBuf)> = rels
            .iter()
            .map(|rel| (rel.clone(), base_dir.join(rel)))
            .collect();
        let spec = crate::torrent::seeder::SeederSpec {
            name,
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
            dht_nodes: dht_nodes_from_cfg(&cfg),
        };
        crate::ui::start_seeding(shared.clone(), spec);
    } else if has_source {
        // Persisted download source (magnet/URL/file/hash): resume the
        // download (staging state is reused by the client) into the folder
        // it recorded (the user-picked destination).
        if let Some(src_val) = obj.get("source") {
            if let Ok(src) = serde_json::from_value::<TorrentSource>(src_val.clone()) {
                start_download(shared.clone(), src, Some(base_dir));
                return;
            }
        }
        notify_missing_files(&shared, &name);
    } else {
        notify_missing_files(&shared, &name);
    }
}

/// Tell the user why a resume did nothing (files gone from disk).
fn notify_missing_files(shared: &Shared, name: &str) {
    let service = shared.with_config(|c| c.service.clone());
    let service = if service.trim().is_empty() {
        crate::paths::DEFAULT_SERVICE.to_string()
    } else {
        service
    };
    crate::notify::notify(
        &service,
        &crate::i18n::tr_f(
            "Could not start seeding: {name} files are missing",
            &[("name", name)],
        ),
    );
}

/// Registry keys to drop when removing the torrent identified by `selector`
/// (an exact registry key / `dl:` job key) and/or `hash_to_delete` (an exact
/// info-hash). Tight matching only: an entry is removed when its KEY equals
/// the selector or its INFO-HASH equals the target hash — nothing else, so
/// removing one torrent can never pull unrelated entries into the delete set
/// (user report 29.12.2026: removing one download wiped the others).
fn registry_remove_keys(
    reg: &serde_json::Map<String, Value>,
    selector: &str,
    hash_to_delete: &str,
) -> Vec<String> {
    reg.iter()
        .filter(|(k, v)| {
            let o = match v.as_object() {
                Some(o) => o,
                None => return false,
            };
            let h = o.get("info_hash").and_then(|x| x.as_str()).unwrap_or("");
            k.as_str() == selector
                || (!h.is_empty()
                    && !hash_to_delete.is_empty()
                    && h.eq_ignore_ascii_case(hash_to_delete))
        })
        .map(|(k, _)| k.clone())
        .collect()
}

/// Remove a torrent row: stop any active job/seeder, drop registry entries and
/// delete staging (always for unfinished) plus installed files when
/// `delete_files` is set.
pub fn remove_torrent(shared: Shared, selector: &str, info_hash: &str, delete_files: bool) {
    if crate::ipc::is_child() {
        ipc_lost_notice(&crate::ipc::Msg::TorrentRemove {
            selector: selector.to_string(),
            info_hash: info_hash.to_string(),
            delete_files,
        });
        return;
    }
    // Active download job: mark removed + stop; worker cleans staging/registry
    // and (if requested) any files it installed.
    let mut active_job_hash = String::new();
    if let Ok(map) = shared.downloads.lock() {
        // Iterate with keys: the `dl:` selector branch must match ONLY the job
        // whose key equals the selector's job key (iterating values() and
        // testing mere existence matched EVERY job). The lock is held for the
        // whole loop — never re-lock `shared.downloads` inside it (a second
        // lock of the same non-reentrant mutex from one thread deadlocked the
        // caller; user report 29.12.2026: deleting a downloading row froze the
        // whole app until killed).
        for (job_key, job) in map.iter() {
            let h = job
                .telemetry
                .info_hash
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let matches_selector = selector
                .strip_prefix("dl:")
                .map(|jkey| jkey == job_key)
                .unwrap_or(false)
                || selector == job.source.caption()
                || (!h.is_empty() && h.eq_ignore_ascii_case(selector));
            let matches_hash = !info_hash.is_empty() && h.eq_ignore_ascii_case(info_hash);
            if matches_selector || matches_hash {
                job.removed.store(true, Ordering::Relaxed);
                if delete_files {
                    job.delete_on_remove.store(true, Ordering::Relaxed);
                }
                job.running.store(false, Ordering::Relaxed);
                active_job_hash = h;
            }
        }
    }
    let mut names_to_stop: Vec<String> = Vec::new();
    if let Ok(map) = shared.seeders.lock() {
        for (name, seeder) in map.iter() {
            let matches = name == selector
                || (!info_hash.is_empty() && seeder.info_hash.eq_ignore_ascii_case(info_hash))
                || (!selector.is_empty()
                    && !selector.starts_with("dl:")
                    && seeder.info_hash.eq_ignore_ascii_case(selector));
            if matches {
                names_to_stop.push(name.clone());
            }
        }
    }
    // Cancel in-flight starts too (the worker's cleanup is idempotent).
    if let Ok(map) = shared.seeding_pending.lock() {
        for (name, p) in map.iter() {
            let matches = name == selector
                || (!info_hash.is_empty() && p.info_hash.eq_ignore_ascii_case(info_hash))
                || (!selector.is_empty()
                    && !selector.starts_with("dl:")
                    && p.info_hash.eq_ignore_ascii_case(selector));
            if matches {
                names_to_stop.push(name.clone());
            }
        }
    }
    for n in names_to_stop {
        crate::ui::stop_seeding(&shared, &n);
    }

    let models_dir = models_dir_from_cfg(&shared.config());
    let reg = load_torrent_registry();
    // Resolve the target hash ONCE, before any deletion: the caller's
    // info-hash, else the matched live job's hash. It is never widened during
    // the delete (the old code mutated it mid-loop and reused it in a second
    // filter, which could pull unrelated entries into the delete set).
    let hash_to_delete = if !info_hash.is_empty() {
        info_hash.to_string()
    } else {
        active_job_hash
    };
    let keys = registry_remove_keys(&reg, selector, &hash_to_delete);
    let mut reg_changed = false;
    for k in &keys {
        if let Some(obj) = reg.get(k).and_then(|v| v.as_object()) {
            if delete_files {
                // Installed files live in the row's save_path (the folder the
                // user picked for the download), else the models dir.
                let base_dir = registry_save_path(obj, &models_dir);
                if let Some(arr) = obj.get("files").and_then(|v| v.as_array()) {
                    for f in arr {
                        if let Some(rel) = f.as_str() {
                            let _ = std::fs::remove_file(base_dir.join(rel));
                        }
                    }
                }
                if let Some(tp) = obj.get("torrent_path").and_then(|v| v.as_str()) {
                    let _ = std::fs::remove_file(tp);
                }
            }
        }
        reg_changed = true;
    }
    if reg_changed {
        let mut reg2 = reg.clone();
        for k in &keys {
            reg2.remove(k);
        }
        save_torrent_registry(&reg2);
    }
    // Always remove unfinished staging for this hash (even without file
    // deletion: incomplete data has no registry value).
    if !hash_to_delete.is_empty() {
        let _ = std::fs::remove_dir_all(
            models_dir
                .join(".torrent-download")
                .join(hash_to_delete.to_lowercase()),
        );
    }
}

/// Build a stopped/error snapshot from a registry entry (no live runtime).
/// Per-file rows for a registry-backed snapshot. Legacy/single-file entries
/// lack `file_sizes`: fall back to the pack size for the sole file so the
/// Files detail tab reports the real model size (and per-file progress).
fn registry_file_details(
    files_list: &[String],
    file_sizes: &[u64],
    size: u64,
    seeding: bool,
    progress: f64,
) -> Vec<FileDetail> {
    let single_fallback = files_list.len() == 1 && file_sizes.is_empty();
    files_list
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let fsize =
                file_sizes
                    .get(i)
                    .copied()
                    .unwrap_or(if single_fallback { size } else { 0 });
            // Registry entries only carry pack-level progress; per-file
            // distribution is unknown until a live download/seed snapshot.
            let fprog = if seeding { 1.0 } else { progress };
            FileDetail {
                path: f.clone(),
                size: fsize,
                progress: fprog,
            }
        })
        .collect()
}

fn registry_entry_snapshot(key: &str, obj: &Map<String, Value>) -> TorrentSnapshot {
    let models_dir = models_dir_from_cfg(&crate::config::Config::load());
    let info_hash = obj
        .get("info_hash")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(key)
        .to_string();
    let size = obj.get("size").and_then(|v| v.as_i64()).unwrap_or(0).max(0) as u64;
    let downloaded = obj
        .get("downloaded")
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
        .clamp(0, size as i64) as u64;
    let seeding = obj
        .get("seeding")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let downloading = obj
        .get("downloading")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let paused = obj.get("paused").and_then(|v| v.as_bool()).unwrap_or(false);
    let error = obj
        .get("error")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let phase = if !error.is_empty() {
        TorrentPhase::Error
    } else if downloading && !paused {
        TorrentPhase::Metadata
    } else if seeding {
        TorrentPhase::Seeding
    } else {
        TorrentPhase::Stopped
    };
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
    let files_list: Vec<String> = obj
        .get("files")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|t| t.as_str())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let file_sizes: Vec<u64> = obj
        .get("file_sizes")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_u64()).collect())
        .unwrap_or_default();
    let progress = if size > 0 {
        (downloaded as f64 / size as f64).clamp(0.0, 1.0)
    } else if seeding {
        1.0
    } else {
        0.0
    };
    let files = registry_file_details(&files_list, &file_sizes, size, seeding, progress);
    let seeding_port = obj
        .get("seeding_port")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u16;
    let webseed_port = obj
        .get("webseed_port")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u16;
    let mut hints = Vec::new();
    if seeding_port > 0 {
        hints = crate::torrent::create::peer_hints_for_port(seeding_port);
    }
    let ws_hints: Vec<String> = if webseed_port > 0 && !files_list.is_empty() {
        crate::torrent::create::web_seed_hints_for_port(&files_list, webseed_port)
    } else {
        Vec::new()
    };
    let magnet = if info_hash.len() == 40 {
        crate::torrent::create::magnet_link_with_hints(
            &info_hash, &name, &trackers, &hints, &ws_hints,
        )
    } else {
        String::new()
    };
    let torrent_path = obj
        .get("torrent_path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let source_name = obj
        .get("source_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    TorrentSnapshot {
        name,
        registry_key: key.to_string(),
        info_hash,
        size,
        phase,
        error,
        progress,
        downloaded,
        uploaded: 0,
        dl_bps: 0,
        up_bps: 0,
        pieces_have: Vec::new(),
        ratio: 0.0,
        seeds_connected: 0,
        peers_connected: 0,
        peers_known: 0,
        trackers: trackers
            .iter()
            .map(|u| TrackerDetail {
                url: u.clone(),
                status: "Not contacted".to_string(),
                ..Default::default()
            })
            .collect(),
        peer_details: Vec::new(),
        webseeds: ws_hints
            .iter()
            .map(|u| crate::torrent::telemetry::WebSeedDetail {
                url: u.clone(),
                status: "Stopped".to_string(),
                uploaded: 0,
            })
            .collect(),
        files,
        dht_nodes: 0,
        dht_enabled: false,
        port_mapped: None,
        seeding_port,
        webseed_port,
        magnet,
        torrent_path,
        save_path: registry_save_path(obj, &models_dir)
            .to_string_lossy()
            .to_string(),
        source: source_name,
        pieces_total: 0,
        piece_length: 0,
        validate_done: 0,
        validate_total: 0,
    }
}

/// Merged snapshot list for the transfer window (live downloads/seeders +
/// stopped registry entries, deduplicated by info hash).
pub fn torrent_snapshots(shared: &Shared) -> Vec<TorrentSnapshot> {
    let mut snaps: Vec<TorrentSnapshot> = Vec::new();
    let mut live_hashes: HashSet<String> = HashSet::new();
    let mut live_names: HashSet<String> = HashSet::new();

    let mut job_keys: Vec<(String, DownloadJob, TorrentSnapshot)> = Vec::new();
    if let Ok(map) = shared.downloads.lock() {
        for (job_key, job) in map.iter() {
            let mut s = job.telemetry.snapshot();
            let h = s.info_hash.to_lowercase();
            if !h.is_empty() {
                live_hashes.insert(h);
            }
            if s.name.is_empty() {
                s.name = job.source.caption();
            }
            s.registry_key = format!("dl:{job_key}");
            job_keys.push((
                job_key.clone(),
                DownloadJob {
                    telemetry: job.telemetry.clone(),
                    running: job.running.clone(),
                    source: job.source.clone(),
                    removed: job.removed.clone(),
                    delete_on_remove: job.delete_on_remove.clone(),
                },
                s,
            ));
        }
    }
    for (_, _, s) in job_keys {
        snaps.push(s);
    }
    if let Ok(map) = shared.seeders.lock() {
        for (name, seeder) in map.iter() {
            let mut s = seeder.telemetry.snapshot();
            if s.name.is_empty() {
                s.name = name.clone();
            }
            if s.info_hash.len() == 40 {
                live_hashes.insert(s.info_hash.to_lowercase());
            }
            s.registry_key = name.clone();
            live_names.insert(name.clone());
            snaps.push(s);
        }
    }
    // In-flight seeding starts (`Checking`): the share window shows them as
    // live rows with hash-build progress instead of the stopped registry
    // entry underneath.
    if let Ok(map) = shared.seeding_pending.lock() {
        for (name, p) in map.iter() {
            let mut s = p.telemetry.snapshot();
            if s.name.is_empty() {
                s.name = name.clone();
            }
            if s.info_hash.is_empty() && !p.info_hash.is_empty() {
                s.info_hash = p.info_hash.clone();
            }
            s.registry_key = name.clone();
            live_names.insert(name.clone());
            if s.info_hash.len() == 40 {
                live_hashes.insert(s.info_hash.to_lowercase());
            }
            snaps.push(s);
        }
    }
    let reg = load_torrent_registry();
    for (key, val) in reg.iter() {
        let Some(obj) = val.as_object() else {
            continue;
        };
        let h = obj
            .get("info_hash")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        if !h.is_empty() && live_hashes.contains(&h) {
            continue;
        }
        if live_names.contains(key) {
            continue;
        }
        snaps.push(registry_entry_snapshot(key, obj));
    }
    snaps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    snaps
}

/// Total live download/seed counts for the tray spin (used to schedule fast
/// repaint in the share dialog).
pub fn any_torrent_active(shared: &Shared) -> bool {
    if let Ok(map) = shared.downloads.lock() {
        if map.values().any(|j| j.running.load(Ordering::Relaxed)) {
            return true;
        }
    }
    if let Ok(map) = shared.seeders.lock() {
        if map.values().any(|s| s.is_running()) {
            return true;
        }
    }
    if let Ok(map) = shared.seeding_pending.lock() {
        if !map.is_empty() {
            return true;
        }
    }
    false
}

impl Clone for DownloadJob {
    fn clone(&self) -> Self {
        Self {
            telemetry: self.telemetry.clone(),
            running: self.running.clone(),
            source: self.source.clone(),
            removed: self.removed.clone(),
            delete_on_remove: self.delete_on_remove.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shared context with a real tokio runtime handle (for the pending /
    /// snapshot tests below).
    fn test_shared() -> Shared {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        // Keep the runtime alive as long as the context (spawned handles).
        std::mem::forget(rt);
        shared
    }

    fn insert_pending(shared: &Shared, name: &str, info_hash: &str) -> Arc<TorrentTelemetry> {
        let telemetry = Arc::new(TorrentTelemetry::new(name, info_hash));
        telemetry.set_phase(TorrentPhase::Checking);
        telemetry.set_validate_progress(3, 10);
        shared.seeding_pending.lock().unwrap().insert(
            name.to_string(),
            crate::ui::PendingSeed {
                telemetry: telemetry.clone(),
                cancel: Arc::new(AtomicBool::new(false)),
                info_hash: info_hash.to_string(),
            },
        );
        telemetry
    }

    #[test]
    fn hash_present_counts_only_live_and_pending_work() {
        let shared = test_shared();
        let hash = "0123456789abcdef0123456789abcdef01234567";
        // Nothing live: a stopped registry entry must NOT block (the old
        // `seeding || !paused` fallback made «Start» on a stopped row a
        // no-op) — hash_present no longer reads the registry at all.
        assert!(!hash_present(&shared, hash));
        // An in-flight (Checking) seeding start counts.
        insert_pending(&shared, "m.basalt", hash);
        assert!(hash_present(&shared, hash));
        // …and so does the name itself.
        assert!(seeder_name_active(&shared, "m.basalt"));
        assert!(!seeder_name_active(&shared, "other.basalt"));
        assert!(any_torrent_active(&shared));
    }

    #[test]
    fn pending_start_renders_as_checking_snapshot_row() {
        let shared = test_shared();
        let name = "zz-pending-test.basalt";
        let hash = "abcdef0123456789abcdef0123456789abcdef01";
        insert_pending(&shared, name, hash);
        let snaps = torrent_snapshots(&shared);
        let row = snaps
            .iter()
            .find(|s| s.registry_key == name)
            .unwrap_or_else(|| panic!("pending row missing: {snaps:?}"));
        assert_eq!(row.phase, TorrentPhase::Checking);
        assert_eq!(row.name, name);
        assert_eq!(row.info_hash, hash);
        assert_eq!(row.validate_done, 3);
        assert_eq!(row.validate_total, 10);
        // Exactly one row for the pending name (registry dedup via live_names).
        assert_eq!(snaps.iter().filter(|s| s.registry_key == name).count(), 1);
    }

    #[test]
    fn registry_file_details_fill_legacy_and_multi_sizes() {
        // Legacy single-file entry (no file_sizes): use the pack size.
        let files = registry_file_details(&["model.basalt".to_string()], &[], 1_000, false, 0.25);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "model.basalt");
        assert_eq!(files[0].size, 1_000);
        assert!((files[0].progress - 0.25).abs() < 1e-9);

        // Seeding: every file is complete.
        let seed = registry_file_details(&["model.basalt".to_string()], &[], 1_000, true, 0.0);
        assert_eq!(seed[0].size, 1_000);
        assert_eq!(seed[0].progress, 1.0);

        // Multi-part pack with explicit per-file sizes uses them verbatim.
        let multi = registry_file_details(
            &["a.basalt".to_string(), "b.basalt".to_string()],
            &[400, 600],
            1_000,
            false,
            0.5,
        );
        assert_eq!(multi[0].size, 400);
        assert_eq!(multi[1].size, 600);
        assert_eq!(multi[0].progress, 0.5);
        assert_eq!(multi[1].progress, 0.5);
    }

    /// Registry deletion matches ONLY the target (exact key or exact hash);
    /// unrelated entries are never pulled into the delete set (user report
    /// 29.12.2026: removing one torrent wiped the others).
    #[test]
    fn registry_remove_keys_matches_only_the_target() {
        let mut reg = Map::new();
        reg.insert(
            "aaa111".to_string(),
            json!({"info_hash": "aaa111", "name": "one"}),
        );
        reg.insert(
            "bbb222".to_string(),
            json!({"info_hash": "bbb222", "name": "two"}),
        );
        reg.insert(
            "Model-3.basalt".to_string(),
            json!({"info_hash": "ccc333", "name": "three"}),
        );
        // By key: exactly that entry.
        assert_eq!(
            registry_remove_keys(&reg, "Model-3.basalt", ""),
            vec!["Model-3.basalt".to_string()]
        );
        // By hash: exactly the entry carrying that hash.
        assert_eq!(
            registry_remove_keys(&reg, "", "bbb222"),
            vec!["bbb222".to_string()]
        );
        // Key + a different hash: both, and only those two.
        let mut keys = registry_remove_keys(&reg, "Model-3.basalt", "bbb222");
        keys.sort();
        assert_eq!(
            keys,
            vec!["Model-3.basalt".to_string(), "bbb222".to_string()]
        );
        // Empty selector + empty hash: nothing.
        assert!(registry_remove_keys(&reg, "", "").is_empty());
    }

    /// Removing one download leaves the other live jobs untouched (user
    /// report 29.12.2026: «вместе с данными удаляются все другие закачки»).
    #[test]
    fn remove_torrent_keeps_other_downloads() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "bm-remove-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let mut cfg = Config::default();
        cfg.models_dir = tmp.to_string_lossy().to_string();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let h1 = "0123456789abcdef0123456789abcdef01234567";
        let h2 = "7654321098fedcba7654321098fedcba76543210";
        for (key, h) in [("dl-1", h1), ("dl-2", h2)] {
            shared.downloads.lock().unwrap().insert(
                key.to_string(),
                DownloadJob {
                    telemetry: Arc::new(TorrentTelemetry::new(key, h)),
                    running: Arc::new(AtomicBool::new(true)),
                    source: TorrentSource::Hash(h.to_string()),
                    removed: Arc::new(AtomicBool::new(false)),
                    delete_on_remove: Arc::new(AtomicBool::new(false)),
                },
            );
        }
        remove_torrent(shared.clone(), "", h1, false);
        let map = shared.downloads.lock().unwrap();
        let j1 = map.get("dl-1").unwrap();
        let j2 = map.get("dl-2").unwrap();
        assert!(j1.removed.load(Ordering::Relaxed), "target marked removed");
        assert!(!j1.running.load(Ordering::Relaxed), "target stopped");
        assert!(
            !j2.removed.load(Ordering::Relaxed),
            "the other job is NOT removed"
        );
        assert!(j2.running.load(Ordering::Relaxed), "the other job runs on");
        drop(map);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Removing a DOWNLOADING row (selector `dl:<job key>`) used to (a) re-lock
    /// `shared.downloads` from inside its own guard and deadlock the caller —
    /// the whole app froze until killed (user report 29.12.2026) — and (b)
    /// match every job instead of the target. The removal must complete (no
    /// hang, enforced by a receive timeout) and leave the other jobs untouched.
    #[test]
    fn remove_torrent_dl_selector_does_not_hang_and_keeps_others() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "bm-remove-dl-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let mut cfg = Config::default();
        cfg.models_dir = tmp.to_string_lossy().to_string();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let h1 = "0123456789abcdef0123456789abcdef01234567";
        let h2 = "7654321098fedcba7654321098fedcba76543210";
        for (key, h) in [("dl-1", h1), ("dl-2", h2)] {
            shared.downloads.lock().unwrap().insert(
                key.to_string(),
                DownloadJob {
                    telemetry: Arc::new(TorrentTelemetry::new(key, h)),
                    running: Arc::new(AtomicBool::new(true)),
                    source: TorrentSource::Hash(h.to_string()),
                    removed: Arc::new(AtomicBool::new(false)),
                    delete_on_remove: Arc::new(AtomicBool::new(false)),
                },
            );
        }
        // Run on a worker thread and wait with a timeout: the old re-lock
        // deadlock would never deliver the result.
        let (tx, rx) = std::sync::mpsc::channel();
        let shared2 = shared.clone();
        std::thread::spawn(move || {
            remove_torrent(shared2, "dl:dl-1", "", false);
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok(),
            "remove_torrent with a dl: selector deadlocked"
        );
        let map = shared.downloads.lock().unwrap();
        let j1 = map.get("dl-1").unwrap();
        let j2 = map.get("dl-2").unwrap();
        assert!(j1.removed.load(Ordering::Relaxed), "target marked removed");
        assert!(!j1.running.load(Ordering::Relaxed), "target stopped");
        assert!(
            !j2.removed.load(Ordering::Relaxed),
            "the dl: selector must NOT match the other job"
        );
        assert!(j2.running.load(Ordering::Relaxed), "the other job runs on");
        drop(map);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The registry `save_path` (the folder the user picked for the download,
    /// user request 31.12.2026) wins over the configured models dir; legacy
    /// entries without it fall back.
    #[test]
    fn registry_save_path_prefers_recorded_folder() {
        let fallback = Path::new("/home/user/.basalt/models");
        let mut obj = Map::new();
        obj.insert("info_hash".to_string(), json!("aaa"));
        assert_eq!(registry_save_path(&obj, fallback), fallback);
        obj.insert("save_path".to_string(), json!("/picked models dir"));
        assert_eq!(
            registry_save_path(&obj, fallback),
            PathBuf::from("/picked models dir")
        );
        // Empty/whitespace save_path: fallback (never an empty dir).
        obj.insert("save_path".to_string(), json!("  "));
        assert_eq!(registry_save_path(&obj, fallback), fallback);
    }

    /// The download registry row carries the picked destination as
    /// `save_path`, reuses the key of a paused same-hash row and never
    /// clobbers a finished installed entry (duplicate protection).
    #[test]
    fn download_registry_entry_records_save_path_and_never_clobbers() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let source = TorrentSource::Hash(hash.to_string());
        let mut snap = TorrentSnapshot::default();
        snap.name = "model.basalt".to_string();
        snap.info_hash = hash.to_string();
        snap.save_path = "/picked/models".to_string();
        // No existing row: key = hash, save_path recorded.
        let empty = Map::new();
        let (key, entry) = download_registry_entry(&empty, hash, &snap, &source, "/picked/models")
            .expect("row built");
        assert_eq!(key, hash);
        assert_eq!(entry["info_hash"], json!(hash));
        assert_eq!(entry["save_path"], json!("/picked/models"));
        assert_eq!(entry["downloading"], json!(true));
        // Paused same-hash row: its key is reused, the row stays a download.
        let mut reg = Map::new();
        reg.insert(
            "paused-key".to_string(),
            json!({"info_hash": hash, "paused": true, "seeding": false}),
        );
        let (key, entry) = download_registry_entry(&reg, hash, &snap, &source, "/picked/models")
            .expect("row built");
        assert_eq!(key, "paused-key");
        assert_eq!(entry["save_path"], json!("/picked/models"));
        // Finished installed entry (seeding, not paused): refuse to clobber.
        let mut reg2 = Map::new();
        reg2.insert(
            "model.basalt".to_string(),
            json!({"info_hash": hash, "paused": false, "seeding": true}),
        );
        assert!(
            download_registry_entry(&reg2, hash, &snap, &source, "/picked/models").is_none(),
            "an installed/seeding row must not be overwritten by a download"
        );
    }
}
