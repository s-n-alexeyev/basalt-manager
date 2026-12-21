//! Seeder orchestration: build a `.torrent` for a model (with a webseed
//! url-list), start the web seed HTTP server, announce to trackers, record it
//! in the torrent registry, and manage the start/stop lifecycle. Mirrors the
//! seeding side of `TorrentSeeder` / `TorrentShareDialog`.
//!
//! Distribution is webseed (HTTP) + tracker announce **plus full P2P**: a peer
//! wire listener/connector serves pieces to peers, and a DHT node discovers
//! peers and announces the torrent (see [`super::peer`] / [`super::dht`]).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};

use super::bencode;
use super::create::{build_torrent, magnet_link, torrent_piece_length};
use super::dht::{spawn_dht, Addr};
use super::ldp::spawn_ldp;
use super::peer::{spawn_peer_connector, spawn_peer_listener, SeedData};
use super::tracker::{http_announce, udp_announce, AnnounceResponse};
use super::webseed::{spawn_webseed, WebSeed, WebSeedEntry};
use super::{load_torrent_registry, save_torrent_registry};
use crate::paths;

/// Cap on simultaneous peer connections (inbound + outbound), mirroring the
/// original's `max_peers` default.
const MAX_PEERS: usize = 50;

/// What to seed.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SeederSpec {
    /// Model name — registry key and torrent title.
    pub name: String,
    /// (relative path in the torrent, file on disk). One entry = single file.
    pub entries: Vec<(String, PathBuf)>,
    /// Trackers to announce to.
    pub trackers: Vec<String>,
    /// Web seed HTTP port (0 = pick a free port).
    pub webseed_port: u16,
    /// Torrent comment.
    pub comment: String,
    /// Peer wire listen port (0 = pick a free port).
    pub seeding_port: u16,
    /// Whether to run a DHT node for peer discovery / announce.
    pub dht_enabled: bool,
    /// Extra DHT bootstrap nodes from the config (`dht_nodes`).
    pub dht_nodes: Vec<String>,
}

/// A running seeder.
pub struct Seeder {
    pub name: String,
    pub info_hash: String,
    pub magnet: String,
    pub torrent_path: PathBuf,
    pub webseed_port: u16,
    /// Actual peer wire listen port (after any fallback).
    pub seeding_port: u16,
    /// Live inbound+outbound peer connections (status caption).
    pub live: Arc<AtomicUsize>,
    /// Total bytes served to peers (status caption).
    pub uploaded: Arc<AtomicU64>,
    webseed: Option<WebSeed>,
    announce_handle: Option<tokio::task::JoinHandle<()>>,
    /// Peer listener / connector / DHT task handles.
    peer_handles: Vec<tokio::task::JoinHandle<()>>,
    running: Arc<AtomicBool>,
}

impl Seeder {
    /// Stop seeding: web seed server, announce loop, P2P tasks, registry flag.
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(h) = self.announce_handle.take() {
            h.abort();
        }
        for h in self.peer_handles.drain(..) {
            h.abort();
        }
        if let Some(mut ws) = self.webseed.take() {
            ws.stop();
        }
        // Mark not seeding in the registry.
        let mut reg = load_torrent_registry();
        if let Some(entry) = reg.get_mut(&self.name).and_then(|v| v.as_object_mut()) {
            entry.insert("seeding".to_string(), json!(false));
        }
        save_torrent_registry(&reg);
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }
}

/// Generate a 20-byte peer id (BitTorrent-style prefix + random).
fn make_peer_id() -> [u8; 20] {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let mut id = [0u8; 20];
    // Prefix "-BM0001-" (20 bytes total: 8 prefix + 12 random).
    let prefix = b"-BM0001-";
    id[..8].copy_from_slice(prefix);
    for b in &mut id[8..] {
        *b = rng.gen_range(0..255);
    }
    id
}

/// Start seeding a model: build the torrent, serve it via webseed, announce to
/// trackers, and record it in the registry.
pub async fn start_seeder(spec: SeederSpec) -> Result<Seeder, String> {
    if spec.entries.is_empty() {
        return Err("no files to seed".to_string());
    }
    // Per-file signature (mtime+size) — the reuse/validation cache; also the
    // total size.
    let sig = file_signature(&spec.entries)?;
    let total_size: i64 = sig.iter().map(|p| p[1]).sum();
    if total_size <= 0 {
        return Err("empty files".to_string());
    }
    let piece_length = torrent_piece_length(total_size);

    let dir = paths::torrents_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let torrent_path = dir.join(format!("{}.torrent", spec.name));

    // Reuse the saved .torrent when the files are unchanged (signature match);
    // otherwise rebuild from the files. This avoids re-hashing large models on
    // every (re)share / resume.
    let prev_reg = load_torrent_registry();
    let cached_sig = prev_reg.get(&spec.name).and_then(|v| v.get("validated")).cloned();
    let reuse = torrent_path.is_file() && sig_matches(cached_sig.as_ref(), &sig);

    let mut torrent_bytes = if reuse {
        std::fs::read(&torrent_path).map_err(|e| e.to_string())?
    } else {
        // Webseed url-list: one URL per entry. The actual port is resolved
        // after binding; use the requested port when non-zero, else re-bencode.
        let url_list: Vec<String> = if spec.webseed_port != 0 {
            spec.entries
                .iter()
                .map(|(rel, _)| format!("http://127.0.0.1:{}/{rel}", spec.webseed_port))
                .collect()
        } else {
            Vec::new()
        };
        let (bytes, _info_hash) = build_torrent(
            &spec.entries,
            &spec.name,
            piece_length,
            &spec.trackers,
            &spec.comment,
            if url_list.is_empty() {
                None
            } else {
                Some(&url_list)
            },
            None,
        )?;
        bytes
    };

    // Start the web seed server (port 0 → free port), then fix up the url-list.
    let webseed_entries: Vec<WebSeedEntry> = spec.entries.clone();
    let webseed = spawn_webseed(webseed_entries, spec.webseed_port).await?;
    let actual_port = webseed.port;
    if spec.webseed_port == 0 {
        // Re-bencode the torrent with the resolved webseed port in the url-list.
        let urls: Vec<String> = spec
            .entries
            .iter()
            .map(|(rel, _)| format!("http://127.0.0.1:{actual_port}/{rel}"))
            .collect();
        torrent_bytes = super::create::torrent_with_url_list(&torrent_bytes, &urls)?;
    }

    // info hash + raw info dict (ut_metadata) from the (possibly reused) torrent.
    let info_raw = extract_info_raw(&torrent_bytes)?;
    let mut hasher = Sha1::new();
    hasher.update(&info_raw);
    let info_hash = hex::encode(hasher.finalize());

    // Save the .torrent file.
    std::fs::write(&torrent_path, &torrent_bytes).map_err(|e| e.to_string())?;

    // Record in the registry (with the validation signature + file list, so
    // seeding can be resumed and the .torrent reused while files are unchanged).
    let mut reg = load_torrent_registry();
    let mut entry = Map::new();
    entry.insert("info_hash".to_string(), json!(info_hash));
    entry.insert("size".to_string(), json!(total_size));
    entry.insert("trackers".to_string(), json!(spec.trackers));
    entry.insert("seeding".to_string(), json!(true));
    entry.insert("torrent_path".to_string(), json!(torrent_path.to_string_lossy()));
    entry.insert("webseed_port".to_string(), json!(actual_port));
    entry.insert("validated".to_string(), sig_json(&sig));
    entry.insert(
        "files".to_string(),
        json!(spec.entries.iter().map(|(rel, _)| rel.clone()).collect::<Vec<String>>()),
    );
    reg.insert(spec.name.clone(), Value::Object(entry));
    save_torrent_registry(&reg);

    let magnet = magnet_link(&info_hash, &spec.name, &spec.trackers);

    // --- P2P: peer wire listener/connector + DHT ---
    let running = Arc::new(AtomicBool::new(true));
    let live = Arc::new(AtomicUsize::new(0));
    let (peer_tx, peer_rx) = tokio::sync::mpsc::unbounded_channel::<Addr>();

    // SeedData for serving pieces to peers (info_raw computed above).
    let info_hash_bytes: [u8; 20] = hex::decode(&info_hash)
        .map_err(|e| e.to_string())?
        .try_into()
        .map_err(|_| "info hash is not 20 bytes".to_string())?;
    let mut sizes: Vec<u64> = Vec::new();
    let mut offsets: Vec<u64> = Vec::new();
    let mut acc: u64 = 0;
    for (_, path) in &spec.entries {
        let sz = std::fs::metadata(path).map_err(|e| e.to_string())?.len() as u64;
        offsets.push(acc);
        acc += sz;
        sizes.push(sz);
    }
    let uploaded = Arc::new(AtomicU64::new(0));
    let data = Arc::new(SeedData {
        entries: spec.entries.clone(),
        sizes,
        offsets,
        total: acc,
        piece_length: piece_length as u64,
        info_hash: info_hash_bytes,
        info_raw,
        peer_id: make_peer_id(),
        uploaded: uploaded.clone(),
    });

    let mut peer_handles: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    // Inbound peer listener (falls back to a free port if seeding_port is taken).
    let (actual_seeding_port, listener_handle) = spawn_peer_listener(
        running.clone(),
        data.clone(),
        spec.seeding_port,
        MAX_PEERS,
        live.clone(),
    )
    .await?;
    peer_handles.push(listener_handle);

    // Outbound connector (dials peers discovered via DHT / tracker).
    let connector = spawn_peer_connector(running.clone(), data.clone(), peer_rx, MAX_PEERS, live.clone());
    peer_handles.push(connector);

    // DHT node (peer discovery + announce_peer).
    if spec.dht_enabled {
        let dht = spawn_dht(
            running.clone(),
            info_hash_bytes,
            actual_seeding_port,
            peer_tx.clone(),
            &spec.dht_nodes,
        );
        peer_handles.push(dht);
    }

    // Local Peer Discovery (LAN peers via multicast BT-SEARCH); best effort.
    let ldp = spawn_ldp(running.clone(), info_hash_bytes, actual_seeding_port, peer_tx.clone());
    peer_handles.push(ldp);

    // Periodic tracker announce loop (feeds discovered peers to the connector).
    let handle = {
        let running = running.clone();
        let info_hash = info_hash.clone();
        let trackers = spec.trackers.clone();
        let announce_port = actual_seeding_port;
        let name = spec.name.clone();
        tokio::spawn(async move {
            announce_loop(running, info_hash, trackers, announce_port, peer_tx, name).await;
        })
    };

    Ok(Seeder {
        name: spec.name,
        info_hash,
        magnet,
        torrent_path,
        webseed_port: actual_port,
        seeding_port: actual_seeding_port,
        live: live.clone(),
        uploaded,
        webseed: Some(webseed),
        announce_handle: Some(handle),
        peer_handles,
        running,
    })
}

/// Extract the raw bencoded `info` dictionary from a `.torrent` (served via
/// ut_metadata). Re-encoding the parsed info reproduces the canonical bytes
/// whose SHA-1 is the info hash.
fn extract_info_raw(torrent_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let decoded = bencode::decode(torrent_bytes)?;
    let info = decoded
        .as_dict()
        .and_then(|m| m.get("info"))
        .cloned()
        .ok_or_else(|| "torrent has no info dict".to_string())?;
    Ok(bencode::encode(&info))
}

/// Per-file signature `[mtime_ns, size]` — the reuse/validation cache. When it
/// is unchanged since the last seed, the saved `.torrent` can be reused
/// instead of re-hashing the (large) files.
fn file_signature(entries: &[(String, PathBuf)]) -> Result<Vec<[i64; 2]>, String> {
    let mut sig = Vec::with_capacity(entries.len());
    for (_, path) in entries {
        let md = std::fs::metadata(path).map_err(|e| e.to_string())?;
        let mtime = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        sig.push([mtime, md.len() as i64]);
    }
    Ok(sig)
}

/// Encode a signature as a JSON value (registry storage).
fn sig_json(sig: &[[i64; 2]]) -> Value {
    Value::Array(sig.iter().map(|p| json!([p[0], p[1]])).collect())
}

/// Whether the cached (registry) signature matches the current file signature.
fn sig_matches(cached: Option<&Value>, sig: &[[i64; 2]]) -> bool {
    let Some(arr) = cached.and_then(|v| v.as_array()) else {
        return false;
    };
    if arr.len() != sig.len() {
        return false;
    }
    arr.iter().enumerate().all(|(i, item)| {
        item.as_array()
            .map(|p| {
                p.len() == 2 && p[0].as_i64() == Some(sig[i][0]) && p[1].as_i64() == Some(sig[i][1])
            })
            .unwrap_or(false)
    })
}

/// Tracker announce events: 2=started, 1=completed, 0=regular, 3=stopped.
const EVT_STARTED: u32 = 2;
const EVT_REGULAR: u32 = 0;
const EVT_STOPPED: u32 = 3;

/// Transport-agnostic announce event.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TrkEvent {
    Started,
    Regular,
    Stopped,
}

/// Announce to a single tracker (UDP or HTTP(S)); `None` when unreachable or
/// the scheme is unsupported. Best effort.
async fn announce_one(
    tracker: &str,
    info_hash: &[u8; 20],
    peer_id: &[u8; 20],
    port: u16,
    event: TrkEvent,
    timeout_secs: u64,
) -> Option<AnnounceResponse> {
    if tracker.starts_with("udp://") {
        let ev = match event {
            TrkEvent::Started => EVT_STARTED,
            TrkEvent::Regular => EVT_REGULAR,
            TrkEvent::Stopped => EVT_STOPPED,
        };
        udp_announce(tracker, info_hash, peer_id, port, 0, 0, 0, ev, timeout_secs)
            .await
            .ok()
    } else if tracker.starts_with("http://") || tracker.starts_with("https://") {
        let ev = match event {
            TrkEvent::Started => "started",
            TrkEvent::Regular => "none",
            TrkEvent::Stopped => "stopped",
        };
        http_announce(tracker, info_hash, peer_id, port, 0, ev, timeout_secs)
            .await
            .ok()
    } else {
        None
    }
}

/// Periodically announce to trackers (UDP and HTTP(S)): started, then regular
/// every interval, stopped on shutdown. Discovered peers are fed to the
/// outbound connector. Best effort: tracker failures are skipped, not fatal.
async fn announce_loop(
    running: Arc<AtomicBool>,
    info_hash_hex: String,
    trackers: Vec<String>,
    port: u16,
    peer_tx: tokio::sync::mpsc::UnboundedSender<Addr>,
    _name: String,
) {
    let Ok(info_hash) = hex::decode(&info_hash_hex) else {
        return;
    };
    let Ok(info_hash20): Result<[u8; 20], _> = info_hash.try_into() else {
        return;
    };
    let peer_id = make_peer_id();
    let mut interval = Duration::from_secs(1800);
    let mut first = true;
    while running.load(Ordering::Relaxed) {
        let event = if first { TrkEvent::Started } else { TrkEvent::Regular };
        first = false;
        for tracker in &trackers {
            if !running.load(Ordering::Relaxed) {
                break;
            }
            if let Some(resp) = announce_one(tracker, &info_hash20, &peer_id, port, event, 10).await {
                // Feed discovered peers to the outbound connector.
                for p in resp.peers {
                    let _ = peer_tx.send(p);
                }
                if resp.interval > 0 {
                    interval = Duration::from_secs(resp.interval as u64);
                }
            }
        }
        // Sleep in small increments so shutdown is responsive.
        let mut elapsed = Duration::ZERO;
        let step = Duration::from_millis(500);
        while elapsed < interval && running.load(Ordering::Relaxed) {
            tokio::time::sleep(step).await;
            elapsed += step;
        }
    }
    // Stopped event (best effort).
    for tracker in &trackers {
        let _ = announce_one(tracker, &info_hash20, &peer_id, port, TrkEvent::Stopped, 10).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_info_raw_matches_info_hash() {
        let dir = std::env::temp_dir().join("bm_seeder_info");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("m.basalt");
        std::fs::write(&f, b"some model content").unwrap();
        let entries = vec![("m.basalt".to_string(), f.clone())];
        let (torrent_bytes, info_hash) =
            build_torrent(&entries, "m", 16384, &[], "", None, None).unwrap();
        let info_raw = extract_info_raw(&torrent_bytes).unwrap();
        // Re-extracting the info dict and re-encoding it must reproduce the
        // exact bytes whose SHA-1 is the info hash (so ut_metadata is valid).
        use sha1::{Digest, Sha1};
        let mut h = Sha1::new();
        h.update(&info_raw);
        assert_eq!(hex::encode(h.finalize()), info_hash);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_info_raw_rejects_garbage() {
        assert!(extract_info_raw(b"not a torrent").is_err());
    }

    #[test]
    fn file_signature_and_match() {
        let dir = std::env::temp_dir().join("bm_seeder_sig");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("m.basalt");
        std::fs::write(&f, b"content").unwrap();
        let entries = vec![("m.basalt".to_string(), f.clone())];
        let sig = file_signature(&entries).unwrap();
        assert_eq!(sig.len(), 1);
        assert_eq!(sig[0][1], 7); // size of "content"
        // JSON round-trip + match (the reuse decision).
        let json = sig_json(&sig);
        assert!(sig_matches(Some(&json), &sig));
        // A changed file (different size) does not match → would rebuild.
        let other = vec![[0i64, 999]];
        assert!(!sig_matches(Some(&json), &other));
        // No cached signature → no match.
        assert!(!sig_matches(None, &sig));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
