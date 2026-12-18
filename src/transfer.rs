//! Resumable model downloads: HTTP `Range` resume into a `.<name>.part` file,
//! SHA-256 / size verification, atomic replace, previous-version retention and
//! retry-with-reconnect. Mirrors `ModelTransferWorker` and friends.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
#[derive(Debug, Clone, Default)]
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
}

/// What a finished transfer produced.
#[derive(Debug, Clone)]
pub enum TransferOutcome {
    Done { dest: PathBuf, prev_kept: Option<PathBuf> },
    Cancelled,
    Failed { kind: String, detail: String },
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
#[derive(Debug, Clone)]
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
        return TransferError::new("timeout", if msg.is_empty() { "read timeout".into() } else { msg }, true);
    }
    if e.is_connect() {
        if lower.contains("dns") || lower.contains("resolve") || lower.contains("name resolution") || lower.contains("nodename") {
            return TransferError::new("dns", if msg.is_empty() { "name resolution failed".into() } else { msg }, true);
        }
        if lower.contains("refused") {
            return TransferError::new("refused", if msg.is_empty() { "connection refused".into() } else { msg }, true);
        }
        if lower.contains("reset") || lower.contains("closed") || lower.contains("broken pipe") {
            return TransferError::new("reset", if msg.is_empty() { "connection reset".into() } else { msg }, true);
        }
        return TransferError::new("network", if msg.is_empty() { "connection failed".into() } else { msg }, true);
    }
    if e.is_body() || e.is_decode() {
        return TransferError::new("stream", if msg.is_empty() { "stream interrupted".into() } else { msg }, true);
    }
    TransferError::new("network", if msg.is_empty() { "network error".into() } else { msg }, true)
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
            TransferOutcome::Done { dest, prev_kept: prev }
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

fn set_phase(state: &Arc<Mutex<TransferState>>, phase: TransferPhase, kind: &str, detail: &str) {
    if let Ok(mut s) = state.lock() {
        s.phase = phase;
        s.error_kind = kind.to_string();
        s.error_detail = detail.to_string();
    }
}

fn emit_progress(state: &Arc<Mutex<TransferState>>, downloaded: i64, total: i64) {
    if let Ok(mut s) = state.lock() {
        s.downloaded = downloaded;
        s.total = total;
        if total > 0 {
            let exact = (downloaded as f64 * 100.0) / total as f64;
            s.pct = exact;
            s.status = format!(
                "{} / {} ({:.2}%)",
                i18n::format_bytes(Some(downloaded)),
                i18n::format_bytes(Some(total)),
                exact
            );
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
        let existing = if existing_size > 0 && status == 200 { 0 } else { existing_size };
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
    if total <= 0 && spec.expected_oid.is_empty() && spec.expected_size > 0 && written < spec.expected_size {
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
fn finalize(spec: &TransferSpec, tmp_path: &Path) -> Result<(Option<PathBuf>, PathBuf), TransferError> {
    let written = tmp_path.metadata().map(|m| m.len()).unwrap_or(0) as i64;
    let expected_oid = spec.expected_oid.trim().to_lowercase();
    let sha_known = expected_oid.len() == 64;

    if !sha_known && spec.expected_size > 0 && written != spec.expected_size {
        return Err(TransferError::new(
            "verify",
            format!("size mismatch: got {written}, expected {}; part kept", spec.expected_size),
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
        spec.dest.file_name().map(|s| s.to_string_lossy().into_owned()),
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
            let fname = p.file_name().unwrap_or_default().to_string_lossy().to_string();
            if fname.contains(".prev-") && name.as_ref().map(|n| fname.starts_with(n.as_str())).unwrap_or(true) {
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
