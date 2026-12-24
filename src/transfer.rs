//! Resumable model downloads: HTTP `Range` resume into a `.<name>.part` file,
//! SHA-256 / size verification, atomic replace, previous-version retention and
//! retry-with-reconnect. Mirrors `ModelTransferWorker` and friends.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::i18n;

const MAX_ATTEMPTS: u32 = 2;
const RECONNECT_DELAY: Duration = Duration::from_millis(2500);

/// Life-cycle of one transfer, polled by the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TransferPhase {
    #[default]
    Pending,
    Running,
    Reconnecting,
    Done,
    Cancelled,
    Failed,
}

/// Shared, UI-visible progress for a single transfer.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TransferState {
    pub downloaded: i64,
    pub total: i64,
    pub pct: f64,
    pub status: String,
    pub phase: TransferPhase,
    pub error_kind: String,
    pub error_detail: String,
    pub dest_path: String,
    pub prev_kept: String,
    /// Smoothed download speed in bytes per second (0 until measured).
    pub speed_bps: f64,
    /// Estimated seconds left at the current speed (`None` when unknown).
    pub eta_secs: Option<u64>,
    /// Previous progress sample for the speed delta.
    #[serde(skip)]
    last_sample: Option<(Instant, i64)>,
}

/// What a finished transfer produced.
#[derive(Debug, Clone)]
pub enum TransferOutcome {
    Done {
        dest: PathBuf,
        prev_kept: Option<PathBuf>,
    },
    Cancelled,
    Failed {
        kind: String,
        detail: String,
    },
}

/// A classified network error (kind, retryable, human detail).
#[derive(Debug, Clone)]
pub struct TransferError {
    pub kind: String,
    pub retryable: bool,
    pub detail: String,
}

impl TransferError {
    fn new(kind: &str, detail: impl Into<String>, retryable: bool) -> Self {
        Self {
            kind: kind.to_string(),
            detail: detail.into(),
            retryable,
        }
    }
}

/// Parameters for one download.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferSpec {
    pub url: String,
    pub dest: PathBuf,
    pub expected_oid: String,
    pub expected_size: i64,
    pub resume: bool,
    pub keep_prev: i64,
}

/// sha256 of a file, lower-hex.
pub fn compute_file_sha256(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        use std::io::Read;
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return None,
        }
    }
    Some(hex::encode(hasher.finalize()))
}

/// Map a reqwest error to the app's error taxonomy. `detail` stays a technical
/// (English) string; the localized text comes from `net_error_text(kind)`.
fn classify_err(e: &reqwest::Error) -> TransferError {
    let msg = e.to_string();
    let lower = msg.to_lowercase();
    if e.is_timeout() {
        return TransferError::new(
            "timeout",
            if msg.is_empty() {
                "read timeout".into()
            } else {
                msg
            },
            true,
        );
    }
    if e.is_connect() {
        if lower.contains("dns")
            || lower.contains("resolve")
            || lower.contains("name resolution")
            || lower.contains("nodename")
        {
            return TransferError::new(
                "dns",
                if msg.is_empty() {
                    "name resolution failed".into()
                } else {
                    msg
                },
                true,
            );
        }
        if lower.contains("refused") {
            return TransferError::new(
                "refused",
                if msg.is_empty() {
                    "connection refused".into()
                } else {
                    msg
                },
                true,
            );
        }
        if lower.contains("reset") || lower.contains("closed") || lower.contains("broken pipe") {
            return TransferError::new(
                "reset",
                if msg.is_empty() {
                    "connection reset".into()
                } else {
                    msg
                },
                true,
            );
        }
        return TransferError::new(
            "network",
            if msg.is_empty() {
                "connection failed".into()
            } else {
                msg
            },
            true,
        );
    }
    if e.is_body() || e.is_decode() {
        return TransferError::new(
            "stream",
            if msg.is_empty() {
                "stream interrupted".into()
            } else {
                msg
            },
            true,
        );
    }
    TransferError::new(
        "network",
        if msg.is_empty() {
            "network error".into()
        } else {
            msg
        },
        true,
    )
}

/// Human-readable text for an error kind (translated).
pub fn net_error_text(kind: &str) -> String {
    match kind {
        "timeout" => i18n::tr("The connection to the server timed out."),
        "reset" => i18n::tr("The connection to the server dropped during the download."),
        "dns" => i18n::tr("No internet connection: could not find the server address."),
        "refused" => i18n::tr("The server refused the connection."),
        "server" | "http4xx" => i18n::tr("The server returned an error."),
        "stream" => i18n::tr("The download was interrupted before the file was complete."),
        "verify" => i18n::tr("The downloaded file did not match the expected checksum."),
        "io" => i18n::tr("Failed to write the file to disk."),
        _ => i18n::tr("A network error occurred."),
    }
}

/// Run a transfer to completion (with retry/reconnect), updating `state` and
/// honouring `cancel`. Call from a tokio task.
pub async fn run_transfer(
    spec: TransferSpec,
    state: Arc<Mutex<TransferState>>,
    cancel: Arc<AtomicBool>,
) -> TransferOutcome {
    let tmp_path = part_path(&spec.dest);
    // Original: register the download source so an interrupted `.part` can
    // resume after a restart (even from a third-party repo).
    register_partial_source(
        &tmp_path,
        &spec.url,
        &spec.expected_oid,
        (spec.expected_size > 0).then_some(spec.expected_size),
    );
    let _ = std::fs::create_dir_all(spec.dest.parent().unwrap_or(Path::new(".")));
    if !spec.resume && tmp_path.exists() {
        let _ = std::fs::remove_file(&tmp_path);
    }

    let client = reqwest::Client::builder()
        .user_agent("basalt-manager")
        .connect_timeout(Duration::from_secs(15))
        .build()
        .unwrap_or_default();

    let mut last_err: Option<TransferError> = None;
    for attempt in 0..MAX_ATTEMPTS {
        if cancel.load(Ordering::Relaxed) {
            set_phase(&state, TransferPhase::Cancelled, "", "");
            return TransferOutcome::Cancelled;
        }
        match stream_to(&client, &spec, &tmp_path, &state, &cancel).await {
            Ok(()) => {
                last_err = None;
                break;
            }
            Err(err) => {
                if attempt + 1 >= MAX_ATTEMPTS || !err.retryable || cancel.load(Ordering::Relaxed) {
                    last_err = Some(err);
                    break;
                }
                if !wait_reconnect(&cancel).await {
                    set_phase(&state, TransferPhase::Cancelled, "", "");
                    return TransferOutcome::Cancelled;
                }
                emit_reconnecting(&state);
            }
        }
    }

    if let Some(err) = last_err {
        set_phase(&state, TransferPhase::Failed, &err.kind, &err.detail);
        return TransferOutcome::Failed {
            kind: err.kind,
            detail: err.detail,
        };
    }

    // Finalize: integrity check + atomic replace.
    match finalize(&spec, &tmp_path) {
        Ok((prev, dest)) => {
            {
                let mut s = state.lock().unwrap();
                s.pct = 100.0;
                s.status = "100%".to_string();
                s.phase = TransferPhase::Done;
                s.dest_path = dest.to_string_lossy().into_owned();
                if let Some(p) = &prev {
                    s.prev_kept = p.to_string_lossy().into_owned();
                }
            }
            remove_partial_source(&tmp_path);
            TransferOutcome::Done {
                dest,
                prev_kept: prev,
            }
        }
        Err(err) => {
            set_phase(&state, TransferPhase::Failed, &err.kind, &err.detail);
            TransferOutcome::Failed {
                kind: err.kind,
                detail: err.detail,
            }
        }
    }
}

fn part_path(dest: &Path) -> PathBuf {
    let name = dest
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "model".to_string());
    dest.parent()
        .unwrap_or(Path::new("."))
        .join(format!(".{name}.part"))
}

// ---------------------------------------------------------------------------
// Partial downloads and their source registry (original `find_partial_downloads`,
// `register_partial_source` / `remove_partial_source`, `_refresh_partials`).
// ---------------------------------------------------------------------------

/// One partial (or corrupt) download found on disk.
#[derive(Debug, Clone)]
pub struct PartialInfo {
    pub name: String,
    pub part_path: PathBuf,
    pub size: u64,
    pub bad: bool,
    pub url: String,
    pub oid: String,
    pub repo: String,
}

/// Registry of download sources keyed by `.part` path (original
/// `PARTIAL_SOURCES_PATH = CONFIG_DIR / "partial_sources.json"`).
pub fn partial_sources_path() -> PathBuf {
    crate::paths::config_dir().join("partial_sources.json")
}

fn load_partial_sources() -> serde_json::Value {
    std::fs::read_to_string(partial_sources_path())
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}))
}

fn write_partial_sources(value: &serde_json::Value) {
    let path = partial_sources_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(value) {
        let _ = std::fs::write(path, text);
    }
}

/// `https://huggingface.co/{owner}/{repo}/…` → `{owner}/{repo}` (original
/// `_repo_from_hf_url`).
fn repo_from_hf_url(url: &str) -> String {
    let rest = url.split("huggingface.co/").nth(1).unwrap_or("");
    let mut parts = rest.split('/').filter(|s| !s.is_empty());
    match (parts.next(), parts.next()) {
        (Some(a), Some(b)) => format!("{a}/{b}"),
        _ => String::new(),
    }
}

/// Record where a `.part` is downloaded from so it can resume after a restart
/// (original `register_partial_source`).
pub fn register_partial_source(part_path: &Path, url: &str, oid: &str, size: Option<i64>) {
    if url.is_empty() {
        return;
    }
    let mut sources = load_partial_sources();
    let mut entry = serde_json::Map::new();
    entry.insert("url".to_string(), serde_json::json!(url));
    entry.insert(
        "oid".to_string(),
        serde_json::json!(oid.trim().to_lowercase()),
    );
    entry.insert("repo".to_string(), serde_json::json!(repo_from_hf_url(url)));
    entry.insert(
        "ts".to_string(),
        serde_json::json!(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        ),
    );
    if let Some(s) = size {
        if s > 0 {
            entry.insert("size".to_string(), serde_json::json!(s));
        }
    }
    sources[part_path.to_string_lossy().as_ref()] = serde_json::Value::Object(entry);
    write_partial_sources(&sources);
}

/// Drop a finished download's registry entry (original
/// `remove_partial_source`).
pub fn remove_partial_source(part_path: &Path) {
    let mut sources = load_partial_sources();
    let key = part_path.to_string_lossy().into_owned();
    if sources
        .as_object_mut()
        .and_then(|o| o.remove(&key))
        .is_some()
    {
        write_partial_sources(&sources);
    }
}

/// Pure scan (original `find_partial_downloads` without the registry cleanup):
/// `.*.part` files plus `.*.part.sha-bad-*` corrupt markers; url/oid from the
/// HF metadata sidecar, repo/url/oid topped up from the source registry.
pub fn find_partial_downloads_in(
    models_dir: &Path,
    sources: &serde_json::Value,
) -> Vec<PartialInfo> {
    let mut found: Vec<PartialInfo> = Vec::new();
    let meta_dir = models_dir
        .join(".cache")
        .join("huggingface")
        .join("download");
    let mut parts: Vec<PathBuf> = match std::fs::read_dir(models_dir) {
        Ok(rd) => rd.filter_map(|e| e.ok().map(|e| e.path())).collect(),
        Err(_) => Vec::new(),
    };
    parts.sort();
    for part_file in parts {
        let fname = match part_file
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
        {
            Some(n) => n,
            None => continue,
        };
        let target = if fname.starts_with('.') && fname.ends_with(".part") {
            fname[1..fname.len() - 5].to_string()
        } else if fname.ends_with(".part") {
            fname[..fname.len() - 5].to_string()
        } else if fname.starts_with('.') && fname.contains(".part.sha-bad-") {
            let base = &fname[1..];
            match base.find(".part.sha-bad-") {
                Some(cut) if cut > 0 => base[..cut].to_string(),
                _ => continue,
            }
        } else {
            continue;
        };
        let bad = fname.contains(".part.sha-bad-");
        let size = std::fs::metadata(&part_file).map(|m| m.len()).unwrap_or(0);
        let (mut url, mut oid) = (String::new(), String::new());
        if !bad {
            let meta = meta_dir.join(format!("{target}.metadata"));
            if let Ok(text) = std::fs::read_to_string(&meta) {
                let lines: Vec<&str> = text.lines().collect();
                if let Some(l) = lines.first() {
                    if l.trim().starts_with("http") {
                        url = l.trim().to_string();
                    }
                }
                if let Some(l) = lines.get(1) {
                    oid = l.trim().trim_matches('"').to_lowercase();
                }
            }
            if let Some(entry) = sources.get(part_file.to_string_lossy().as_ref()) {
                if url.is_empty() {
                    if let Some(u) = entry.get("url").and_then(|v| v.as_str()) {
                        url = u.to_string();
                    }
                }
                if oid.is_empty() {
                    if let Some(o) = entry.get("oid").and_then(|v| v.as_str()) {
                        oid = o.to_string();
                    }
                }
            }
        }
        let repo = sources
            .get(part_file.to_string_lossy().as_ref())
            .and_then(|e| e.get("repo"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        found.push(PartialInfo {
            name: target,
            part_path: part_file,
            size,
            bad,
            url,
            oid,
            repo,
        });
    }
    found
}

/// Scan + stale registry cleanup (original: drop registry keys whose part
/// path no longer exists on disk).
pub fn find_partial_downloads(models_dir: &Path) -> Vec<PartialInfo> {
    let mut sources = load_partial_sources();
    let found = find_partial_downloads_in(models_dir, &sources);
    let alive: std::collections::HashSet<String> = found
        .iter()
        .map(|p| p.part_path.to_string_lossy().into_owned())
        .collect();
    let stale: Vec<String> = sources
        .as_object()
        .map(|o| {
            o.keys()
                .filter(|k| !alive.contains(k.as_str()))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if !stale.is_empty() {
        if let Some(obj) = sources.as_object_mut() {
            for k in stale {
                obj.remove(&k);
            }
            write_partial_sources(&sources);
        }
    }
    found
}

fn set_phase(state: &Arc<Mutex<TransferState>>, phase: TransferPhase, kind: &str, detail: &str) {
    if let Ok(mut s) = state.lock() {
        s.phase = phase;
        s.error_kind = kind.to_string();
        s.error_detail = detail.to_string();
    }
}

fn emit_progress(state: &Arc<Mutex<TransferState>>, downloaded: i64, total: i64) {
    if let Ok(mut s) = state.lock() {
        // Speed / ETA from the previous sample; only update every 0.2 s so a
        // burst of small chunks does not jitter the display.
        let now = Instant::now();
        if let Some((when, prev_bytes)) = s.last_sample {
            let dt = now.duration_since(when).as_secs_f64();
            if dt >= 0.2 {
                let delta = downloaded - prev_bytes;
                if delta > 0 {
                    let inst = delta as f64 / dt;
                    s.speed_bps = if s.speed_bps > 0.0 {
                        s.speed_bps * 0.7 + inst * 0.3
                    } else {
                        inst
                    };
                }
                s.last_sample = Some((now, downloaded));
            }
        } else {
            s.last_sample = Some((now, downloaded));
        }
        s.downloaded = downloaded;
        s.total = total;
        if total > 0 && downloaded < total && s.speed_bps > 1.0 {
            let rem = (total - downloaded).max(0) as f64;
            s.eta_secs = Some((rem / s.speed_bps).ceil() as u64);
        } else if total > 0 && downloaded >= total {
            s.eta_secs = Some(0);
        }
        if total > 0 {
            let exact = (downloaded as f64 * 100.0) / total as f64;
            s.pct = exact;
            let mut status = format!(
                "{} / {} ({:.2}%)",
                i18n::format_bytes(Some(downloaded)),
                i18n::format_bytes(Some(total)),
                exact
            );
            if s.speed_bps >= 1024.0 && downloaded < total {
                status.push_str(&format!(" · {:.1} MB/s", s.speed_bps / 1_048_576.0));
                if let Some(eta) = s.eta_secs.filter(|e| *e > 0) {
                    let mins = ((eta + 59) / 60).max(1);
                    status.push_str(&format!(" · ~{mins} min"));
                }
            }
            s.status = status;
        } else if downloaded > 0 {
            s.pct = 0.0;
            s.status = i18n::format_bytes(Some(downloaded));
        }
    }
}

fn emit_reconnecting(state: &Arc<Mutex<TransferState>>) {
    if let Ok(mut s) = state.lock() {
        s.phase = TransferPhase::Reconnecting;
        let mut pct = 0.0;
        if s.total > 0 {
            let exact = (s.downloaded as f64 * 100.0) / s.total as f64;
            pct = if s.downloaded > 0 && exact < 1.0 {
                1.0
            } else {
                exact.min(100.0)
            };
        }
        s.pct = pct;
        s.status = i18n::tr("reconnecting after a drop…");
        s.speed_bps = 0.0;
        s.eta_secs = None;
        s.last_sample = None;
    }
}

async fn wait_reconnect(cancel: &Arc<AtomicBool>) -> bool {
    let deadline = tokio::time::Instant::now() + RECONNECT_DELAY;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        if tokio::time::Instant::now() >= deadline {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// One connection: resume from `.part` via Range and read to EOF.
async fn stream_to(
    client: &reqwest::Client,
    spec: &TransferSpec,
    tmp_path: &Path,
    state: &Arc<Mutex<TransferState>>,
    cancel: &Arc<AtomicBool>,
) -> Result<(), TransferError> {
    use tokio::io::AsyncWriteExt;

    let existing_size = if spec.resume && tmp_path.is_file() {
        tmp_path.metadata().map(|m| m.len()).unwrap_or(0) as i64
    } else {
        0
    };

    let mut req = client.get(&spec.url);
    if existing_size > 0 {
        req = req.header("Range", format!("bytes={existing_size}-"));
    }
    let resp = req.send().await.map_err(|e| classify_err(&e))?;
    let status = resp.status().as_u16();

    let (append_mode, mut downloaded, total) = if existing_size > 0 && status == 206 {
        let crange = resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .trim()
            .to_string();
        // Verify the server resumed at exactly our offset.
        if let Some(start) = parse_range_start(&crange) {
            if start != existing_size {
                return Err(TransferError::new(
                    "http4xx",
                    format!(
                        "server resumed at offset {start}, not {existing_size}; part left intact"
                    ),
                    false,
                ));
            }
        }
        let rem_len: i64 = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let mut total = parse_total_from_content_range(&crange);
        if total <= 0 && rem_len > 0 {
            total = existing_size + rem_len;
        }
        (true, existing_size, total)
    } else {
        let existing = if existing_size > 0 && status == 200 {
            0
        } else {
            existing_size
        };
        let total: i64 = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        (false, existing, total)
    };

    emit_progress(state, downloaded, total);

    let file = if append_mode {
        std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(tmp_path)
            .map_err(|e| TransferError::new("io", e.to_string(), false))?
    } else {
        std::fs::File::create(tmp_path)
            .map_err(|e| TransferError::new("io", e.to_string(), false))?
    };
    let mut file = tokio::fs::File::from_std(file);

    let mut stream = resp.bytes_stream();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(TransferError::new("stream", "cancelled", false));
        }
        match stream.next().await {
            None => break,
            Some(Err(e)) => {
                return Err(classify_err(&e));
            }
            Some(Ok(chunk)) => {
                downloaded += chunk.len() as i64;
                if let Err(e) = file.write_all(&chunk).await {
                    return Err(TransferError::new("io", e.to_string(), false));
                }
                emit_progress(state, downloaded, total);
            }
        }
    }
    let _ = file.flush().await;

    let written = tmp_path.metadata().map(|m| m.len()).unwrap_or(0) as i64;
    if total > 0 && written < total {
        return Err(TransferError::new(
            "stream",
            format!("stream ended early: got {written} of {total} bytes; part kept for resume"),
            true,
        ));
    }
    if total <= 0
        && spec.expected_oid.is_empty()
        && spec.expected_size > 0
        && written < spec.expected_size
    {
        return Err(TransferError::new(
            "stream",
            format!("short read: got {written} of {}", spec.expected_size),
            true,
        ));
    }
    Ok(())
}

fn parse_range_start(crange: &str) -> Option<i64> {
    // "bytes 1234-5678/9012"
    let rest = crange.strip_prefix("bytes ")?;
    let dash = rest.find('-')?;
    rest[..dash].parse().ok()
}

fn parse_total_from_content_range(crange: &str) -> i64 {
    if let Some(idx) = crange.find('/') {
        crange[idx + 1..].trim().parse().unwrap_or(0)
    } else {
        0
    }
}

/// Integrity check + atomic replace + metadata write.
fn finalize(
    spec: &TransferSpec,
    tmp_path: &Path,
) -> Result<(Option<PathBuf>, PathBuf), TransferError> {
    let written = tmp_path.metadata().map(|m| m.len()).unwrap_or(0) as i64;
    let expected_oid = spec.expected_oid.trim().to_lowercase();
    let sha_known = expected_oid.len() == 64;

    if !sha_known && spec.expected_size > 0 && written != spec.expected_size {
        return Err(TransferError::new(
            "verify",
            format!(
                "size mismatch: got {written}, expected {}; part kept",
                spec.expected_size
            ),
            false,
        ));
    }

    if sha_known {
        let actual = compute_file_sha256(tmp_path).unwrap_or_default();
        if actual != expected_oid {
            let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
            let bad_path = tmp_path.with_file_name(format!(
                "{}.sha-bad-{}",
                tmp_path.file_name().unwrap_or_default().to_string_lossy(),
                stamp
            ));
            let _ = std::fs::rename(tmp_path, &bad_path);
            return Err(TransferError::new(
                "verify",
                format!(
                    "SHA-256 mismatch: expected {}…, got {}…; downloaded part kept at {}",
                    &expected_oid[..12.min(expected_oid.len())],
                    &actual[..12.min(actual.len())],
                    bad_path.display()
                ),
                false,
            ));
        }
    }

    let prev = if spec.keep_prev > 0 {
        keep_previous_version(&spec.dest)
    } else {
        None
    };
    std::fs::rename(tmp_path, &spec.dest)
        .map_err(|e| TransferError::new("io", e.to_string(), false))?;

    prune_prev_backups(
        spec.dest.parent().unwrap_or(Path::new(".")),
        spec.keep_prev,
        spec.dest
            .file_name()
            .map(|s| s.to_string_lossy().into_owned()),
    );

    // HF metadata sidecar.
    let meta_dir = spec
        .dest
        .parent()
        .unwrap_or(Path::new("."))
        .join(".cache")
        .join("huggingface")
        .join("download");
    let _ = std::fs::create_dir_all(&meta_dir);
    let etag = if expected_oid.is_empty() {
        String::new()
    } else {
        expected_oid.clone()
    };
    let meta_file = meta_dir.join(format!(
        "{}.metadata",
        spec.dest.file_name().unwrap_or_default().to_string_lossy()
    ));
    let _ = std::fs::write(meta_file, format!("{}\n{}\n", spec.url, etag));

    Ok((prev, spec.dest.clone()))
}

/// Move an existing destination aside as `<name>.prev-<stamp>` before overwrite.
fn keep_previous_version(dest: &Path) -> Option<PathBuf> {
    if !dest.is_file() {
        return None;
    }
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    let prev = dest.with_file_name(format!("{name}.prev-{stamp}"));
    std::fs::rename(dest, &prev).ok()?;
    Some(prev)
}

/// Keep only the newest `keep` `.prev-*` backups for `name`; `keep == 0`
/// removes all of them (original: "0 = keep none, saves disk space").
fn prune_prev_backups(dir: &Path, keep: i64, name: Option<String>) {
    let mut backups: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let fname = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if fname.contains(".prev-")
                && name
                    .as_ref()
                    .map(|n| fname.starts_with(n.as_str()))
                    .unwrap_or(true)
            {
                Some(p)
            } else {
                None
            }
        })
        .collect();
    backups.sort();
    let to_remove = if keep <= 0 {
        backups.len()
    } else {
        backups.len().saturating_sub(keep as usize)
    };
    for p in backups.into_iter().take(to_remove) {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_adds_speed_and_eta_to_status() {
        let state = Arc::new(Mutex::new(TransferState::default()));
        let total = 4 * 1024 * 1024;
        emit_progress(&state, 0, total);
        std::thread::sleep(Duration::from_millis(220));
        emit_progress(&state, 1024 * 1024, total);
        let s = state.lock().unwrap();
        assert!(s.speed_bps > 0.0, "speed not measured: {}", s.speed_bps);
        assert!(s.eta_secs.is_some());
        assert!(s.status.contains("MB/s"), "{}", s.status);
        assert!(s.status.contains("min"), "{}", s.status);
    }

    #[test]
    fn find_partial_downloads_lists_parts_and_corrupt_markers() {
        let dir = std::env::temp_dir().join("basalt_partial_scan_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".cache").join("huggingface").join("download")).unwrap();
        std::fs::write(dir.join(".Model-A.basalt.part"), vec![0u8; 100]).unwrap();
        std::fs::write(
            dir.join(".cache")
                .join("huggingface")
                .join("download")
                .join("Model-A.basalt.metadata"),
            "https://huggingface.co/jesdga/Model-A/resolve/main/Model-A.basalt\n\"abc\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join(".Model-B.basalt.part.sha-bad-20260101-000000"),
            vec![0u8; 50],
        )
        .unwrap();
        let sources = serde_json::json!({
            dir.join(".Model-A.basalt.part").to_string_lossy(): {
                "url": "https://huggingface.co/jesdga/Model-A",
                "oid": "def",
                "repo": "jesdga/Model-A",
            }
        });
        let found = find_partial_downloads_in(&dir, &sources);
        assert_eq!(found.len(), 2);
        let a = found.iter().find(|p| p.name == "Model-A.basalt").unwrap();
        assert!(!a.bad);
        assert_eq!(a.size, 100);
        assert_eq!(a.repo, "jesdga/Model-A");
        assert_eq!(a.oid, "abc");
        assert!(a.url.starts_with("https://huggingface.co/jesdga/Model-A"));
        let b = found.iter().find(|p| p.name == "Model-B.basalt").unwrap();
        assert!(b.bad);
        assert_eq!(b.size, 50);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
