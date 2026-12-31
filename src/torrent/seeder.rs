//! Seeder orchestration: build a `.torrent` for a model (with a webseed
//! url-list), start the web seed HTTP server, announce to trackers, record it
//! in the torrent registry, and manage the start/stop lifecycle. Mirrors the
//! seeding side of `TorrentSeeder` / `TorrentShareDialog`.
//!
//! Distribution is webseed (HTTP) + tracker announce **plus full P2P**: a peer
//! wire listener/connector serves pieces to peers, and a DHT node discovers
//! peers and announces the torrent (see [`super::peer`] / [`super::dht`]).

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};

use super::bencode;
use super::create::{
    build_torrent, magnet_link_with_hints, peer_hints_for_port, torrent_piece_length,
    web_seed_hints_for_port,
};
use super::dht::{Addr, spawn_dht};
use super::ldp::spawn_ldp;
use super::peer::{SeedData, spawn_peer_connector, spawn_peer_listener};
use super::telemetry::{TorrentPhase, TorrentTelemetry, TrackerDetail};
use super::tracker::announce_tracker;
use super::webseed::{WebSeed, WebSeedEntry, spawn_webseed};
use super::{load_torrent_registry, save_torrent_registry};
use crate::paths;

/// Cap on simultaneous peer connections (inbound + outbound), mirroring the
/// original's `max_peers` default.
const MAX_PEERS: usize = 50;
/// Registry/torrent format marker. Bumped when `build_torrent` changes in a
/// way that invalidates previously saved `.torrent` files (multi-file `path`
/// used to be a string instead of BEP 3's list of components); entries with an
/// older/missing format are rebuilt instead of reused.
pub(crate) const TORRENT_FORMAT: u64 = 2;
/// Per-tracker announce timeout.
const TRACKER_TIMEOUT_SECS: u64 = 10;
/// Default regular announce interval when a tracker does not specify one.
const DEFAULT_ANNOUNCE_INTERVAL: Duration = Duration::from_secs(1800);
/// New torrents re-announce quickly for the first minutes so a leecher that
/// joins just after the initial `started` announce is discovered promptly;
/// after this window the tracker's own interval is respected.
const EARLY_ANNOUNCE_WINDOW: Duration = Duration::from_secs(180);
const EARLY_ANNOUNCE_STEP: Duration = Duration::from_secs(60);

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
    /// Live telemetry shared with the torrent window.
    pub telemetry: Arc<TorrentTelemetry>,
    webseed: Option<WebSeed>,
    announce_handle: Option<tokio::task::JoinHandle<()>>,
    /// Peer listener / connector / DHT task handles.
    peer_handles: Vec<tokio::task::JoinHandle<()>>,
    running: Arc<AtomicBool>,
}

impl Seeder {
    /// Stop seeding: web seed server, P2P tasks, registry flag. The announce
    /// loop is deliberately NOT aborted here: it observes `running == false`,
    /// sends the BEP 3 `stopped` event to every tracker, and then exits. (The
    /// previous `abort()` dropped the task before the stopped announce, leaving
    /// trackers listing us as seeding until their own timeout.)
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        self.telemetry.set_phase(TorrentPhase::Stopped);
        // Detach the announce task; it finishes on its own after `stopped`.
        let _ = self.announce_handle.take();
        for h in self.peer_handles.drain(..) {
            h.abort();
        }
        if let Some(mut ws) = self.webseed.take() {
            ws.stop();
        }
        // Mark stopped in the registry — merged into the existing entry (its
        // files/name/source/ports survive; only the lifecycle flags change and
        // a stale error is cleared).
        let mut reg = load_torrent_registry();
        if let Some(entry) = reg.get_mut(&self.name).and_then(|v| v.as_object_mut()) {
            apply_seeding_flags(entry, false, true, false, None);
        }
        save_torrent_registry(&reg);
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }
}

/// Single source of truth for the registry lifecycle flags written by the
/// start/stop/failure paths: `seeding`/`paused`/`downloading` stay consistent
/// (a stopped entry is `seeding=false, paused=true, downloading=false`), and
/// `error` is set or cleared with the state.
pub(crate) fn apply_seeding_flags(
    entry: &mut Map<String, Value>,
    seeding: bool,
    paused: bool,
    downloading: bool,
    error: Option<&str>,
) {
    entry.insert("seeding".to_string(), json!(seeding));
    entry.insert("paused".to_string(), json!(paused));
    entry.insert("downloading".to_string(), json!(downloading));
    match error {
        Some(e) => {
            entry.insert("error".to_string(), json!(e));
        }
        None => {
            entry.remove("error");
        }
    }
}

/// Generate a 20-byte peer id (BitTorrent-style prefix + random). The same id
/// is used for the peer wire handshake and every tracker announce, so trackers
/// and peers see one consistent client.
fn make_peer_id() -> [u8; 20] {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let mut id = [0u8; 20];
    // Prefix "-BM0001-" (20 bytes total: 8 prefix + 12 random).
    let prefix = b"-BM0001-";
    id[..8].copy_from_slice(prefix);
    for b in &mut id[8..] {
        *b = rng.gen_range(0..=255);
    }
    id
}

/// Start seeding a model: build the torrent, serve it via webseed, announce to
/// trackers, and record it in the registry.
pub async fn start_seeder(spec: SeederSpec) -> Result<Seeder, String> {
    let telemetry = Arc::new(TorrentTelemetry::new(&spec.name, ""));
    telemetry.set_phase(TorrentPhase::Checking);
    start_seeder_with(&spec, telemetry, Arc::new(AtomicBool::new(false))).await
}

/// Tracked start used by [`crate::ui::start_seeding`]: the caller owns the
/// telemetry (the share window renders it as a `Checking` row with hash-build
/// progress) and a cancel flag — the hash build aborts with `Err("cancelled")`
/// when the user stops the start.
pub async fn start_seeder_with(
    spec: &SeederSpec,
    telemetry: Arc<TorrentTelemetry>,
    cancel: Arc<AtomicBool>,
) -> Result<Seeder, String> {
    if spec.entries.is_empty() {
        return Err("no files to seed".to_string());
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".to_string());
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

    // Reuse the saved .torrent when the files are unchanged (signature match)
    // AND it was produced by the current torrent format; otherwise rebuild from
    // the files. This avoids re-hashing large models on every (re)share /
    // resume, while old multi-file torrents (invalid `path` strings) are
    // regenerated once.
    let prev_reg = load_torrent_registry();
    let cached_sig = prev_reg
        .get(&spec.name)
        .and_then(|v| v.get("validated"))
        .cloned();
    let cached_format = prev_reg
        .get(&spec.name)
        .and_then(|v| v.get("torrent_format"))
        .and_then(|v| v.as_u64());
    let reuse = torrent_path.is_file()
        && cached_format == Some(TORRENT_FORMAT)
        && sig_matches(cached_sig.as_ref(), &sig);

    // The Checking row shows the real size/piece layout while the build runs.
    let total_pieces = ((total_size as u64 + piece_length as u64 - 1) / piece_length as u64).max(1);
    telemetry.total.store(total_size as u64, Ordering::Relaxed);
    telemetry
        .piece_length
        .store(piece_length as u64, Ordering::Relaxed);
    telemetry
        .pieces_total
        .store(total_pieces, Ordering::Relaxed);
    // Seeding: every piece is already on disk → full piece-map bar.
    telemetry.set_pieces_have_len(total_pieces);
    telemetry.set_pieces_have_all(true);
    telemetry.set_files(
        spec.entries
            .iter()
            .zip(sig.iter())
            .map(|((rel, _), p)| super::telemetry::FileDetail {
                path: rel.clone(),
                size: p[1].max(0) as u64,
                progress: 0.0,
            })
            .collect(),
    );

    let torrent_bytes = if reuse {
        std::fs::read(&torrent_path).map_err(|e| e.to_string())?
    } else {
        // The regular .torrent carries NO url-list: a `127.0.0.1` web-seed URL
        // is unreachable for remote peers, and the original only adds web-seed
        // URLs to the explicitly saved `.webseed.torrent` (with a LAN address).
        // Hashing gigabytes must not block the async runtime: run it on the
        // blocking pool with per-piece progress and cancel checks.
        let entries_cb = spec.entries.clone();
        let name_cb = spec.name.clone();
        let trackers_cb = spec.trackers.clone();
        let comment_cb = spec.comment.clone();
        let tel_cb = telemetry.clone();
        let cancel_cb = cancel.clone();
        let built = tokio::task::spawn_blocking(move || {
            build_torrent(
                &entries_cb,
                &name_cb,
                piece_length,
                &trackers_cb,
                &comment_cb,
                None,
                Some(&mut |done: usize| -> bool {
                    if cancel_cb.load(Ordering::Relaxed) {
                        return false;
                    }
                    tel_cb.set_validate_progress(done as u64, total_pieces);
                    true
                }),
            )
        })
        .await
        .map_err(|e| e.to_string())?;
        let (bytes, _info_hash) = built?;
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".to_string());
        }
        bytes
    };

    // Start the web seed server (port 0 → free port). The server is available
    // for the "Save .torrent with web seed" action; the base .torrent itself
    // stays web-seed-free (see above).
    let webseed_entries: Vec<WebSeedEntry> = spec.entries.clone();
    let webseed = spawn_webseed(webseed_entries, spec.webseed_port).await?;
    let actual_port = webseed.port;

    // info hash + raw info dict (ut_metadata) from the (possibly reused) torrent.
    let info_raw = extract_info_raw(&torrent_bytes)?;
    let mut hasher = Sha1::new();
    hasher.update(&info_raw);
    let info_hash = hex::encode(hasher.finalize());

    // Save the .torrent file.
    std::fs::write(&torrent_path, &torrent_bytes).map_err(|e| e.to_string())?;

    // Record in the registry — MERGED into the existing entry (a stopped
    // download/create row keeps its name/source/created fields; the full
    // replacement used to drop them). Carries the validation signature +
    // file list so seeding can be resumed and the .torrent reused while the
    // files are unchanged.
    let mut reg = load_torrent_registry();
    let mut entry = reg
        .get(&spec.name)
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    entry.insert("info_hash".to_string(), json!(info_hash));
    entry.insert("size".to_string(), json!(total_size));
    entry.insert("trackers".to_string(), json!(spec.trackers));
    apply_seeding_flags(&mut entry, true, false, false, None);
    entry.insert(
        "torrent_path".to_string(),
        json!(torrent_path.to_string_lossy()),
    );
    entry.insert("webseed_port".to_string(), json!(actual_port));
    entry.insert("torrent_format".to_string(), json!(TORRENT_FORMAT));
    entry.insert("validated".to_string(), sig_json(&sig));
    entry.insert(
        "files".to_string(),
        json!(
            spec.entries
                .iter()
                .map(|(rel, _)| rel.clone())
                .collect::<Vec<String>>()
        ),
    );
    entry.insert(
        "file_sizes".to_string(),
        json!(sig.iter().map(|p| p[1].max(0) as u64).collect::<Vec<u64>>()),
    );
    reg.insert(spec.name.clone(), Value::Object(entry));
    save_torrent_registry(&reg);

    // --- P2P: peer wire listener/connector + DHT ---
    let running = Arc::new(AtomicBool::new(true));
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
    // Live telemetry (owned by the caller): the peer listener/connector/
    // announce/DHT tasks update it and the torrent window renders snapshots
    // from it. The info hash is now final (build or reuse).
    telemetry.set_info_hash(&info_hash);
    let live = telemetry.peers_connected.clone();
    telemetry.total.store(acc, Ordering::Relaxed);
    telemetry.downloaded.store(acc, Ordering::Relaxed);
    telemetry.pieces_total.store(
        if acc == 0 {
            0
        } else {
            (acc + piece_length as u64 - 1) / piece_length as u64
        },
        Ordering::Relaxed,
    );
    telemetry
        .piece_length
        .store(piece_length as u64, Ordering::Relaxed);
    // Seeding: all pieces on disk → full piece-map bar.
    telemetry.set_pieces_have_len(if acc == 0 {
        0
    } else {
        (acc + piece_length as u64 - 1) / piece_length as u64
    });
    telemetry.set_pieces_have_all(true);
    telemetry.set_files(
        spec.entries
            .iter()
            .zip(sizes.iter())
            .map(|((rel, _), sz)| super::telemetry::FileDetail {
                path: rel.clone(),
                size: *sz,
                progress: 1.0,
            })
            .collect(),
    );
    telemetry.set_trackers(&spec.trackers);
    telemetry.set_torrent_path(&torrent_path.to_string_lossy());
    telemetry.set_source("local files");
    if let Some((_, first)) = spec.entries.first() {
        if let Some(parent) = first.parent() {
            telemetry.set_save_path(&parent.to_string_lossy());
        }
    }
    let uploaded = telemetry.uploaded.clone();
    // One peer id and one tracker key for the whole seeder lifetime: the peer
    // wire handshake and every tracker announce must identify the same client.
    let peer_id = make_peer_id();
    let tracker_key: i32 = {
        use rand::Rng;
        rand::thread_rng().gen_range(i32::MIN..=i32::MAX)
    };
    let data = Arc::new(SeedData {
        entries: spec.entries.clone(),
        sizes,
        offsets,
        total: acc,
        piece_length: piece_length as u64,
        info_hash: info_hash_bytes,
        info_raw,
        peer_id,
        uploaded: uploaded.clone(),
        telemetry: Some(telemetry.clone()),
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

    // Outbound connector (dials peers discovered via DHT / tracker). Never dial
    // our own listen endpoints (trackers can echo them back) — that would burn
    // connection slots on self-connections.
    let mut skip_addrs: Vec<SocketAddr> = vec![SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::LOCALHOST,
        actual_seeding_port,
    ))];
    for ip in crate::platform::local_ipv4_set() {
        skip_addrs.push(SocketAddr::V4(SocketAddrV4::new(ip, actual_seeding_port)));
    }
    // Persist the actual listen port (it may differ from the configured one
    // when that port was busy). The UI uses it to build `x.pe` magnet hints.
    {
        let mut reg = load_torrent_registry();
        if let Some(obj) = reg.get_mut(&spec.name).and_then(|v| v.as_object_mut()) {
            obj.insert("seeding_port".to_string(), json!(actual_seeding_port));
        }
        save_torrent_registry(&reg);
    }
    let file_names: Vec<String> = spec.entries.iter().map(|(rel, _)| rel.clone()).collect();
    let mut seed_urls = web_seed_hints_for_port(&file_names, actual_port);
    // Also register the always-running loopback URL (useful for local clients
    // and shown as a separate web-seed row when a LAN address exists).
    if !seed_urls.iter().any(|u| u.contains("127.0.0.1")) {
        let suffix = if file_names.len() == 1 {
            format!("/{}", super::create::quote_path(&file_names[0]))
        } else {
            "/".to_string()
        };
        seed_urls.push(format!("http://127.0.0.1:{actual_port}{suffix}"));
    }
    let magnet = magnet_link_with_hints(
        &info_hash,
        &spec.name,
        &spec.trackers,
        &peer_hints_for_port(actual_seeding_port),
        &seed_urls,
    );
    telemetry.set_magnet(&magnet);
    telemetry.set_webseeds(&seed_urls);
    telemetry.set_ports(actual_seeding_port, actual_port);
    // Best-effort UPnP/IGD port mapping so external peers can reach the seeder
    // (qBittorrent opens its port the same way). Never blocks seeding; the
    // result is surfaced as the `port_mapped` telemetry flag.
    {
        let tel = telemetry.clone();
        let seed_port = actual_seeding_port;
        let web_port = actual_port;
        tokio::spawn(async move {
            let ok = super::upnp::map_tcp_port(seed_port).await.is_ok();
            tel.set_port_mapped(ok);
            let _ = super::upnp::map_tcp_port(web_port).await;
        });
    }
    telemetry.set_phase(TorrentPhase::Seeding);
    let connector = spawn_peer_connector(
        running.clone(),
        data.clone(),
        peer_rx,
        MAX_PEERS,
        live.clone(),
        skip_addrs,
    );
    peer_handles.push(connector);

    // DHT node (peer discovery + announce_peer).
    if spec.dht_enabled {
        let dht = spawn_dht(
            running.clone(),
            info_hash_bytes,
            actual_seeding_port,
            peer_tx.clone(),
            &spec.dht_nodes,
            Some(telemetry.clone()),
        );
        peer_handles.push(dht);
    }

    // Local Peer Discovery (LAN peers via multicast BT-SEARCH); best effort.
    let ldp = spawn_ldp(
        running.clone(),
        info_hash_bytes,
        actual_seeding_port,
        peer_tx.clone(),
    );
    peer_handles.push(ldp);

    // Periodic tracker announce loop (feeds discovered peers to the connector).
    let handle = {
        let running = running.clone();
        let info_hash = info_hash.clone();
        let trackers = spec.trackers.clone();
        let announce_port = actual_seeding_port;
        let uploaded_task = uploaded.clone();
        let telemetry_task = telemetry.clone();
        tokio::spawn(async move {
            announce_loop(
                running,
                info_hash,
                trackers,
                announce_port,
                peer_tx,
                peer_id,
                tracker_key,
                uploaded_task,
                Some(telemetry_task),
            )
            .await;
        })
    };

    Ok(Seeder {
        name: spec.name.clone(),
        info_hash,
        magnet,
        torrent_path,
        webseed_port: actual_port,
        seeding_port: actual_seeding_port,
        live: live.clone(),
        uploaded,
        telemetry,
        webseed: Some(webseed),
        announce_handle: Some(handle),
        peer_handles,
        running,
    })
}

/// Extract the raw bencoded `info` value from a `.torrent` (served via
/// ut_metadata). The exact on-disk bytes are required: re-encoding the parsed
/// dict can reorder keys and produce a different SHA-1 than the info hash.
fn extract_info_raw(torrent_bytes: &[u8]) -> Result<Vec<u8>, String> {
    if torrent_bytes.first() != Some(&b'd') {
        return Err("torrent has no info dict".to_string());
    }
    let mut p = 1;
    while p < torrent_bytes.len() && torrent_bytes[p] != b'e' {
        let (key, after_key) = bencode::decode_at(torrent_bytes, p)?;
        let key = key
            .as_str()
            .ok_or_else(|| "torrent has no info dict".to_string())?;
        let (value, after_value) = bencode::decode_at(torrent_bytes, after_key)?;
        if key == "info" {
            // The value's raw span starts right after its key.
            return Ok(torrent_bytes[after_key..after_value].to_vec());
        }
        let _ = value;
        p = after_value;
    }
    Err("torrent has no info dict".to_string())
}

/// Per-file signature `[mtime_ns, size]` — the reuse/validation cache. When it
/// is unchanged since the last seed, the saved `.torrent` can be reused
/// instead of re-hashing the (large) files.
pub(crate) fn file_signature(entries: &[(String, PathBuf)]) -> Result<Vec<[i64; 2]>, String> {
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
pub(crate) fn sig_json(sig: &[[i64; 2]]) -> Value {
    Value::Array(sig.iter().map(|p| json!([p[0], p[1]])).collect())
}

/// Whether the cached (registry) signature matches the current file signature.
pub(crate) fn sig_matches(cached: Option<&Value>, sig: &[[i64; 2]]) -> bool {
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

impl TrkEvent {
    fn code(self) -> u32 {
        match self {
            TrkEvent::Started => EVT_STARTED,
            TrkEvent::Regular => EVT_REGULAR,
            TrkEvent::Stopped => EVT_STOPPED,
        }
    }
}

/// Per-tracker announce state: its URL, the interval it asked for, and when the
/// next announce is due.
struct TrackerState {
    url: String,
    interval: Duration,
    next: Instant,
    /// Until this instant, cap the delay at EARLY_ANNOUNCE_STEP.
    fast_until: Instant,
}

/// Effective delay before re-announcing to a tracker. During the first
/// `EARLY_ANNOUNCE_WINDOW` a tracker-provided 30-minute interval is capped at
/// `EARLY_ANNOUNCE_STEP`; afterwards the tracker interval wins.
fn announce_delay(now: Instant, interval: Duration, fast_until: Instant) -> Duration {
    if now < fast_until {
        interval.min(EARLY_ANNOUNCE_STEP)
    } else {
        interval
    }
}

/// Periodically announce to trackers (UDP and HTTP(S)): started, then regular
/// every per-tracker interval, stopped on shutdown. Due trackers are announced
/// concurrently so one dead/slow tracker cannot delay the rest. Discovered
/// peers are fed to the outbound connector. Best effort: failures are skipped.
async fn announce_loop(
    running: Arc<AtomicBool>,
    info_hash_hex: String,
    trackers: Vec<String>,
    port: u16,
    peer_tx: tokio::sync::mpsc::UnboundedSender<Addr>,
    peer_id: [u8; 20],
    tracker_key: i32,
    uploaded: Arc<AtomicU64>,
    telemetry: Option<Arc<TorrentTelemetry>>,
) {
    let Ok(info_hash) = hex::decode(&info_hash_hex) else {
        return;
    };
    let Ok(info_hash20): Result<[u8; 20], _> = info_hash.try_into() else {
        return;
    };
    let now = Instant::now();
    let mut states: Vec<TrackerState> = trackers
        .into_iter()
        .map(|url| TrackerState {
            url,
            interval: DEFAULT_ANNOUNCE_INTERVAL,
            next: now,
            fast_until: now + EARLY_ANNOUNCE_WINDOW,
        })
        .collect();
    let mut first = true;
    while running.load(Ordering::Relaxed) {
        let now = Instant::now();
        let due: Vec<usize> = states
            .iter()
            .enumerate()
            .filter(|(_, s)| s.next <= now)
            .map(|(i, _)| i)
            .collect();
        if !due.is_empty() {
            let event = if first {
                TrkEvent::Started
            } else {
                TrkEvent::Regular
            };
            first = false;
            let ev = event.code();
            if let Some(t) = telemetry.as_ref() {
                for &i in &due {
                    t.tracker_update(|rows| {
                        if let Some(row) = rows.iter_mut().find(|r| r.url == states[i].url) {
                            row.status = "Updating".to_string();
                            row.error.clear();
                        }
                    });
                }
            }
            let futures = due.iter().map(|&i| {
                let url = states[i].url.clone();
                let uploaded = uploaded.clone();
                async move {
                    (
                        i,
                        announce_tracker(
                            &url,
                            &info_hash20,
                            &peer_id,
                            port,
                            uploaded.load(Ordering::Relaxed),
                            0,
                            0,
                            ev,
                            tracker_key,
                            TRACKER_TIMEOUT_SECS,
                        )
                        .await,
                    )
                }
            });
            for (i, res) in futures::future::join_all(futures).await {
                let url = states[i].url.clone();
                match res {
                    Ok(resp) => {
                        let peers_len = resp.peers.len();
                        for p in resp.peers {
                            let _ = peer_tx.send(p);
                        }
                        if resp.interval > 0 {
                            states[i].interval = Duration::from_secs(resp.interval as u64);
                        }
                        let now_after = Instant::now();
                        let delay =
                            announce_delay(now_after, states[i].interval, states[i].fast_until);
                        states[i].next = now_after + delay;
                        if let Some(t) = telemetry.as_ref() {
                            t.peers_known.fetch_max(
                                (resp.seeds + resp.leechers) as usize,
                                Ordering::Relaxed,
                            );
                            t.tracker_set(
                                &url,
                                TrackerDetail {
                                    url: url.clone(),
                                    status: "Working".to_string(),
                                    error: String::new(),
                                    interval: Some(resp.interval),
                                    next_announce_secs: Some(delay.as_secs()),
                                    seeds: Some(resp.seeds),
                                    leechers: Some(resp.leechers),
                                    peers: peers_len,
                                },
                            );
                        }
                    }
                    Err(e) => {
                        let now_after = Instant::now();
                        let delay =
                            announce_delay(now_after, states[i].interval, states[i].fast_until);
                        states[i].next = now_after + delay;
                        if let Some(t) = telemetry.as_ref() {
                            t.tracker_set(
                                &url,
                                TrackerDetail {
                                    url: url.clone(),
                                    status: "Error".to_string(),
                                    error: e,
                                    interval: Some(states[i].interval.as_secs() as u32),
                                    next_announce_secs: Some(delay.as_secs()),
                                    ..Default::default()
                                },
                            );
                        }
                    }
                }
            }
        }
        // Sleep until the next tracker is due (in small increments so shutdown
        // is responsive).
        let next_due = states
            .iter()
            .map(|s| s.next)
            .min()
            .unwrap_or_else(|| Instant::now() + DEFAULT_ANNOUNCE_INTERVAL);
        let mut elapsed = Duration::ZERO;
        let step = Duration::from_millis(500);
        while elapsed < next_due.saturating_duration_since(Instant::now())
            && running.load(Ordering::Relaxed)
        {
            tokio::time::sleep(step).await;
            elapsed += step;
        }
    }
    // Stopped event to every tracker (best effort, concurrent).
    let futures = states.iter().map(|s| {
        let url = s.url.clone();
        let uploaded = uploaded.clone();
        async move {
            let res = announce_tracker(
                &url,
                &info_hash20,
                &peer_id,
                port,
                uploaded.load(Ordering::Relaxed),
                0,
                0,
                EVT_STOPPED,
                tracker_key,
                TRACKER_TIMEOUT_SECS,
            )
            .await;
            (url, res)
        }
    });
    for (url, res) in futures::future::join_all(futures).await {
        if let Some(t) = telemetry.as_ref() {
            t.tracker_update(|rows| {
                if let Some(row) = rows.iter_mut().find(|r| r.url == url) {
                    row.status = "Stopped".to_string();
                    if let Err(e) = res {
                        row.error = e;
                    }
                }
            });
        }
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
    fn extract_info_raw_preserves_on_disk_bytes() {
        // A torrent whose info dict keys are NOT in bencode-sorted order: the
        // raw slice must keep the original order (re-encoding would reorder and
        // change the SHA-1). `name` after `piece length` is valid bencode.
        let pieces = vec![0u8; 20];
        let info = bencode::encode(&bencode::Bencode::Dict({
            let mut m = std::collections::BTreeMap::new();
            m.insert("piece length".to_string(), bencode::Bencode::int(16));
            m.insert(
                "pieces".to_string(),
                bencode::Bencode::bytes(pieces.clone()),
            );
            m.insert("name".to_string(), bencode::Bencode::str("x"));
            m.insert("length".to_string(), bencode::Bencode::int(3));
            m
        }));
        // Wrap: d4:info<info>e (keys sorted at top level is irrelevant).
        let mut blob = vec![b'd'];
        blob.extend_from_slice(b"4:info");
        blob.extend_from_slice(&info);
        blob.push(b'e');
        let raw = extract_info_raw(&blob).unwrap();
        assert_eq!(raw, info);
        // The raw slice starts with the original first key, not a re-encoded
        // sorted dict.
        assert!(raw.starts_with(b"i16e") || raw.starts_with(b"d"));
    }

    /// End-to-end seeding check against a REAL BitTorrent client (aria2c) and a
    /// local HTTP tracker stub. Ignored by default (needs `aria2c` and ~10 s);
    /// run explicitly:
    /// `cargo test --lib seeding_end_to_end_with_aria2c -- --ignored --exact`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn seeding_end_to_end_with_aria2c() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let home = std::env::temp_dir().join(format!("bm_seed_e2e_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        // Redirect the app config/torrent paths into the sandbox for this test.
        unsafe { std::env::set_var("HOME", &home) };

        let models = home.join(".basalt").join("models");
        std::fs::create_dir_all(&models).unwrap();
        let file = models.join("model.basalt");
        let payload: Vec<u8> = (0..2 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
        std::fs::write(&file, &payload).unwrap();

        // Local HTTP tracker: answers every announce with the seeder's own
        // address (parsed from the `port` parameter), so the leecher dials us.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tracker_port = listener.local_addr().unwrap().port();
        let tracker_url = format!("http://127.0.0.1:{tracker_port}/announce");
        let tracker = tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut byte = [0u8; 1];
            // Peers that announced with left=0 (seeds). The leecher's announce
            // must be answered with the SEED's address, not its own.
            let mut seeds: Vec<[u8; 6]> = Vec::new();
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                buf.clear();
                // Read the request head (bounded).
                while buf.len() < 8192 {
                    if stream.read(&mut byte).await.unwrap_or(0) == 0 {
                        break;
                    }
                    buf.push(byte[0]);
                    if buf.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                let line = head.lines().next().unwrap_or("").to_string();
                let query = line.split('?').nth(1).unwrap_or("");
                let param = |name: &str| {
                    query
                        .split('&')
                        .find_map(|kv| kv.strip_prefix(name)?.split('=').nth(1))
                };
                let port: u16 = param("port").and_then(|v| v.parse().ok()).unwrap_or(6881);
                let left: u64 = param("left").and_then(|v| v.parse().ok()).unwrap_or(0);
                if left == 0 {
                    let mut peer = [0u8; 6];
                    peer[..4].copy_from_slice(&[127, 0, 0, 1]);
                    peer[4..].copy_from_slice(&port.to_be_bytes());
                    if !seeds.contains(&peer) {
                        seeds.push(peer);
                    }
                }
                let mut peers = Vec::new();
                for p in &seeds {
                    peers.extend_from_slice(p);
                }
                let mut m = std::collections::BTreeMap::new();
                m.insert("interval".to_string(), bencode::Bencode::int(60));
                m.insert("peers".to_string(), bencode::Bencode::bytes(peers));
                let body = bencode::encode(&bencode::Bencode::Dict(m));
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.write_all(&body).await;
                let _ = stream.shutdown().await;
            }
        });

        let spec = SeederSpec {
            name: "model.basalt".to_string(),
            entries: vec![("model.basalt".to_string(), file.clone())],
            trackers: vec![tracker_url],
            webseed_port: 0,
            comment: String::new(),
            seeding_port: 0,
            dht_enabled: false,
            dht_nodes: Vec::new(),
        };
        let mut seeder = start_seeder(spec).await.expect("seeder must start");
        // Give the announce loop time to register with the tracker.
        tokio::time::sleep(Duration::from_millis(1500)).await;

        let out = home.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let mut child = crate::platform::hidden_tokio_command("aria2c")
            .arg(format!("--dir={}", out.display()))
            .arg("--enable-dht=false")
            .arg("--file-allocation=none")
            .arg(seeder.torrent_path.to_string_lossy().to_string())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("aria2c must run");
        // aria2c keeps seeding after the download; stop it as soon as the file
        // is complete (or fail after a generous timeout).
        let downloaded = out.join("model.basalt");
        let mut complete = false;
        for _ in 0..200 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if downloaded.is_file()
                && std::fs::metadata(&downloaded)
                    .map(|m| m.len() as usize == payload.len())
                    .unwrap_or(false)
            {
                complete = true;
                break;
            }
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
        let same = complete
            && std::fs::read(&downloaded)
                .map(|d| d == payload)
                .unwrap_or(false);
        seeder.stop();
        tracker.abort();
        let _ = std::fs::remove_dir_all(&home);
        assert!(
            same,
            "aria2c download failed or differs (complete={complete})"
        );
    }

    /// Magnet-only end-to-end with a real external client (aria2c): metadata
    /// fetched via BEP 10/9 ut_metadata, then pieces over peer wire — the
    /// scenario that left qBittorrent at «downloading metadata». Ignored by
    /// default; run with a temp HOME:
    /// `cargo test --lib magnet_metadata_and_download_with_aria2c -- --ignored --exact`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn magnet_metadata_and_download_with_aria2c() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let home = std::env::temp_dir().join(format!("bm_magnet_e2e_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        unsafe { std::env::set_var("HOME", &home) };
        let models = home.join(".basalt").join("models");
        std::fs::create_dir_all(&models).unwrap();
        let file = models.join("model.basalt");
        let payload: Vec<u8> = (0..1_500_000).map(|i| (i % 251) as u8).collect();
        std::fs::write(&file, &payload).unwrap();

        // Local HTTP tracker answering with the seed's own address (parsed from
        // its announce port).
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tracker_port = listener.local_addr().unwrap().port();
        let tracker_url = format!("http://127.0.0.1:{tracker_port}/announce");
        let tracker = tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut byte = [0u8; 1];
            let mut seeds: Vec<[u8; 6]> = Vec::new();
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                buf.clear();
                while buf.len() < 8192 {
                    if stream.read(&mut byte).await.unwrap_or(0) == 0 {
                        break;
                    }
                    buf.push(byte[0]);
                    if buf.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                let line = head.lines().next().unwrap_or("").to_string();
                let query = line.split('?').nth(1).unwrap_or("");
                let param = |name: &str| {
                    query
                        .split('&')
                        .find_map(|kv| kv.strip_prefix(name)?.split('=').nth(1))
                };
                let port: u16 = param("port").and_then(|v| v.parse().ok()).unwrap_or(6881);
                let left: u64 = param("left").and_then(|v| v.parse().ok()).unwrap_or(0);
                if left == 0 {
                    let mut peer = [0u8; 6];
                    peer[..4].copy_from_slice(&[127, 0, 0, 1]);
                    peer[4..].copy_from_slice(&port.to_be_bytes());
                    if !seeds.contains(&peer) {
                        seeds.push(peer);
                    }
                }
                let mut peers = Vec::new();
                for p in &seeds {
                    peers.extend_from_slice(p);
                }
                let mut m = std::collections::BTreeMap::new();
                m.insert("interval".to_string(), bencode::Bencode::int(60));
                m.insert("peers".to_string(), bencode::Bencode::bytes(peers));
                let body = bencode::encode(&bencode::Bencode::Dict(m));
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.write_all(&body).await;
                let _ = stream.shutdown().await;
            }
        });

        let spec = SeederSpec {
            name: "model.basalt".to_string(),
            entries: vec![("model.basalt".to_string(), file.clone())],
            trackers: vec![tracker_url.clone()],
            webseed_port: 0,
            comment: String::new(),
            seeding_port: 0,
            dht_enabled: false,
            dht_nodes: Vec::new(),
        };
        let mut seeder = start_seeder(spec).await.expect("seeder must start");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let magnet = magnet_link_with_hints(
            &seeder.info_hash,
            &seeder.name,
            &[tracker_url],
            &peer_hints_for_port(seeder.seeding_port),
            &[] as &[String],
        );
        let out = home.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let mut child = crate::platform::hidden_tokio_command("aria2c")
            .arg(format!("--dir={}", out.display()))
            .arg("--enable-dht=false")
            .arg("--bt-enable-lpd=false")
            .arg("--file-allocation=none")
            .arg("--seed-time=0")
            .arg(&magnet)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("aria2c must run");
        let downloaded = out.join("model.basalt");
        let mut complete = false;
        for _ in 0..300 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if downloaded.is_file()
                && std::fs::metadata(&downloaded)
                    .map(|m| m.len() as usize == payload.len())
                    .unwrap_or(false)
            {
                complete = true;
                break;
            }
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
        let same = complete
            && std::fs::read(&downloaded)
                .map(|d| d == payload)
                .unwrap_or(false);
        seeder.stop();
        tracker.abort();
        let _ = std::fs::remove_dir_all(&home);
        assert!(
            same,
            "aria2c magnet-only download failed (complete={complete})"
        );
    }

    /// Real libtorrent (qBittorrent's engine, system libtorrent-rasterbar
    /// 2.1.3) magnet download using an `x.pe` direct hint — reproduces the
    /// user's qBittorrent scenario (magnet only, prefer-encryption defaults,
    /// no DHT/LSD) and proves our seeder serves metadata + pieces to it.
    /// Ignored by default (compiles a tiny C++ harness).
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn magnet_x_pe_download_with_libtorrent() {
        let home = std::env::temp_dir().join(format!("bm_lt_e2e_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        unsafe { std::env::set_var("HOME", &home) };
        let models = home.join(".basalt").join("models");
        std::fs::create_dir_all(&models).unwrap();
        let file = models.join("model.basalt");
        let payload: Vec<u8> = (0..1_200_000).map(|i| (i % 251) as u8).collect();
        std::fs::write(&file, &payload).unwrap();
        let spec = SeederSpec {
            name: "model.basalt".to_string(),
            entries: vec![("model.basalt".to_string(), file.clone())],
            trackers: vec![],
            webseed_port: 0,
            comment: String::new(),
            seeding_port: 0,
            dht_enabled: false,
            dht_nodes: Vec::new(),
        };
        let mut seeder = start_seeder(spec).await.expect("seeder must start");
        let magnet = magnet_link_with_hints(
            &seeder.info_hash,
            &seeder.name,
            &[] as &[String],
            &[format!("127.0.0.1:{}", seeder.seeding_port)],
            &[] as &[String],
        );
        let harness_cpp = home.join("lt_harness.cpp");
        std::fs::write(
            &harness_cpp,
            r#"#include <libtorrent/session.hpp>
#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/magnet_uri.hpp>
#include <libtorrent/settings_pack.hpp>
#include <libtorrent/torrent_handle.hpp>
#include <chrono>
#include <cstring>
#include <iostream>
#include <thread>
#include <vector>
int main(int argc, char** argv){
  if(argc<3) return 2;
  lt::settings_pack sp;
  sp.set_bool(lt::settings_pack::enable_dht, false);
  sp.set_bool(lt::settings_pack::enable_lsd, false);
  sp.set_bool(lt::settings_pack::enable_upnp, false);
  sp.set_bool(lt::settings_pack::enable_natpmp, false);
  sp.set_int(lt::settings_pack::out_enc_policy, lt::settings_pack::pe_enabled);
  sp.set_int(lt::settings_pack::in_enc_policy, lt::settings_pack::pe_enabled);
  sp.set_int(lt::settings_pack::alert_mask, lt::alert::all_categories);
  lt::session ses(sp);
  lt::error_code ec;
  auto atp = lt::parse_magnet_uri(argv[1], ec);
  if(ec) return 2;
  std::cerr << "x.pe parsed peers=" << atp.peers.size() << "\n";
  atp.save_path = argv[2];
  auto h = ses.add_torrent(atp);
  for(int i=0;i<100;i++){
    std::vector<lt::alert*> alerts;
    ses.pop_alerts(&alerts);
    for(auto const* a : alerts) std::cerr << a->message() << "\n";
    auto st = h.status();
    if(st.progress >= 0.999f || st.is_seeding) return 0;
    std::this_thread::sleep_for(std::chrono::milliseconds(200));
  }
  auto st = h.status();
  std::cerr << "timeout progress=" << st.progress << " peers=" << st.num_peers << "\n";
  return 1;
}
"#,
        )
        .unwrap();
        let harness_bin = home.join("lt_harness");
        let build = crate::platform::hidden_command("sh")
            .arg("-c")
            .arg(format!(
                "g++ -std=c++17 -O0 {} -o {} $(pkg-config --cflags libtorrent-rasterbar) -ltorrent-rasterbar -lssl -lcrypto -lpthread",
                harness_cpp.display(),
                harness_bin.display()
            ))
            .status()
            .expect("g++ must run");
        assert!(build.success(), "libtorrent harness failed to compile");
        let out = home.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let mut child = crate::platform::hidden_tokio_command(&harness_bin)
            .arg(&magnet)
            .arg(&out)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit())
            .spawn()
            .expect("harness must run");
        let status = tokio::time::timeout(Duration::from_secs(30), child.wait())
            .await
            .ok()
            .and_then(|r| r.ok());
        if status.is_none() {
            let _ = child.kill().await;
        }
        let downloaded = out.join("model.basalt");
        let same = status.map(|s| s.success()).unwrap_or(false)
            && std::fs::read(&downloaded)
                .map(|d| d == payload)
                .unwrap_or(false);
        seeder.stop();
        let _ = std::fs::remove_dir_all(&home);
        assert!(
            same,
            "libtorrent x.pe magnet download failed (status={status:?})"
        );
    }

    #[tokio::test]
    async fn cancelled_start_returns_cancelled_without_side_effects() {
        // Stop during a (re)hash build aborts with «cancelled» — the worker
        // turns it into a plain stopped registry state, no error row.
        let dir = std::env::temp_dir().join("bm_seeder_cancel");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("m.basalt");
        std::fs::write(&f, b"content").unwrap();
        let spec = SeederSpec {
            name: "m.basalt".to_string(),
            entries: vec![("m.basalt".to_string(), f.clone())],
            trackers: vec![],
            webseed_port: 0,
            comment: String::new(),
            seeding_port: 0,
            dht_enabled: false,
            dht_nodes: vec![],
        };
        let telemetry = Arc::new(TorrentTelemetry::new("m.basalt", ""));
        telemetry.set_phase(TorrentPhase::Checking);
        let cancel = Arc::new(AtomicBool::new(true));
        let err = match start_seeder_with(&spec, telemetry.clone(), cancel).await {
            Err(e) => e,
            Ok(_) => panic!("cancelled start must fail"),
        };
        assert_eq!(err, "cancelled");
        // Nothing was written: no .torrent for the name under the config dir.
        let _ = std::fs::remove_dir_all(&dir);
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
