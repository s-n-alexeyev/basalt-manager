//! Seeder orchestration: build a `.torrent` for a model (with a webseed
//! url-list), start the web seed HTTP server, announce to trackers, record it
//! in the torrent registry, and manage the start/stop lifecycle. Mirrors the
//! seeding side of `TorrentSeeder` / `TorrentShareDialog`.
//!
//! Note: distribution here is webseed (HTTP) + tracker announce. The full
//! peer wire protocol (serving pieces directly to P2P peers) and DHT peer
//! discovery are separate, larger extensions.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Map, Value};

use super::create::{build_torrent, magnet_link, torrent_piece_length};
use super::tracker::{udp_announce, AnnounceResponse};
use super::webseed::{spawn_webseed, WebSeed, WebSeedEntry};
use super::{load_torrent_registry, save_torrent_registry};
use crate::paths;

/// What to seed.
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
}

/// A running seeder.
pub struct Seeder {
    pub name: String,
    pub info_hash: String,
    pub magnet: String,
    pub torrent_path: PathBuf,
    pub webseed_port: u16,
    webseed: Option<WebSeed>,
    announce_handle: Option<tokio::task::JoinHandle<()>>,
    running: Arc<AtomicBool>,
}

impl Seeder {
    /// Stop seeding: web seed server, announce loop, and registry flag.
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(h) = self.announce_handle.take() {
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
    // Total size + piece length.
    let mut total_size: i64 = 0;
    for (_, path) in &spec.entries {
        let sz = std::fs::metadata(path).map_err(|e| e.to_string())?.len() as i64;
        total_size += sz;
    }
    if total_size <= 0 {
        return Err("empty files".to_string());
    }
    let piece_length = torrent_piece_length(total_size);

    // Webseed url-list: one URL per entry (webseed serves by rel path / basename).
    // The actual port is resolved after binding; use the requested port for the
    // URL when non-zero, else re-bencode after bind.
    let url_list: Vec<String> = if spec.webseed_port != 0 {
        spec.entries
            .iter()
            .map(|(rel, _)| format!("http://127.0.0.1:{}/{rel}", spec.webseed_port))
            .collect()
    } else {
        Vec::new()
    };

    let (mut torrent_bytes, info_hash) = build_torrent(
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

    // Save the .torrent file.
    let dir = paths::torrents_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let torrent_path = dir.join(format!("{}.torrent", spec.name));
    std::fs::write(&torrent_path, &torrent_bytes).map_err(|e| e.to_string())?;

    // Record in the registry.
    let mut reg = load_torrent_registry();
    let mut entry = Map::new();
    entry.insert("info_hash".to_string(), json!(info_hash));
    entry.insert("size".to_string(), json!(total_size));
    entry.insert("trackers".to_string(), json!(spec.trackers));
    entry.insert("seeding".to_string(), json!(true));
    entry.insert("torrent_path".to_string(), json!(torrent_path.to_string_lossy()));
    entry.insert("webseed_port".to_string(), json!(actual_port));
    reg.insert(spec.name.clone(), Value::Object(entry));
    save_torrent_registry(&reg);

    let magnet = magnet_link(&info_hash, &spec.name, &spec.trackers);

    // Spawn the periodic tracker announce loop.
    let running = Arc::new(AtomicBool::new(true));
    let handle = {
        let running = running.clone();
        let info_hash = info_hash.clone();
        let trackers = spec.trackers.clone();
        let announce_port = actual_port;
        let name = spec.name.clone();
        tokio::spawn(async move {
            announce_loop(running, info_hash, trackers, announce_port, name).await;
        })
    };

    Ok(Seeder {
        name: spec.name,
        info_hash,
        magnet,
        torrent_path,
        webseed_port: actual_port,
        webseed: Some(webseed),
        announce_handle: Some(handle),
        running,
    })
}

/// Tracker announce events: 2=started, 1=completed, 0=regular, 3=stopped.
const EVT_STARTED: u32 = 2;
const EVT_REGULAR: u32 = 0;
const EVT_STOPPED: u32 = 3;

/// Periodically announce to UDP trackers (started, then regular every interval,
/// stopped on shutdown). Best effort: tracker failures are logged, not fatal.
async fn announce_loop(
    running: Arc<AtomicBool>,
    info_hash_hex: String,
    trackers: Vec<String>,
    port: u16,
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
        let event = if first { EVT_STARTED } else { EVT_REGULAR };
        first = false;
        for tracker in &trackers {
            if !running.load(Ordering::Relaxed) {
                break;
            }
            if tracker.starts_with("udp://") {
                match udp_announce(
                    tracker,
                    &info_hash20,
                    &peer_id,
                    port,
                    0,
                    0,
                    0,
                    event,
                    10,
                )
                .await
                {
                    Ok(AnnounceResponse { interval: iv, .. }) if iv > 0 => {
                        if first {
                            // keep default; subsequent rounds use the tracker interval
                        }
                        interval = Duration::from_secs(iv as u64);
                    }
                    Ok(_) => {}
                    Err(_) => {
                        // tracker unreachable; skip
                    }
                }
            }
            // HTTP trackers: announce URL built but fetch deferred (best effort).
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
        if tracker.starts_with("udp://") {
            let _ = udp_announce(
                tracker, &info_hash20, &peer_id, port, 0, 0, 0, EVT_STOPPED, 10,
            )
            .await;
        }
    }
}
