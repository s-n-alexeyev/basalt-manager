//! Shared torrent telemetry: live per-torrent state (phase, progress, rates,
//! trackers, peers, web seeds, files, DHT node count) painted by the
//! qBittorrent-style transfer window. Workers (seeder/leecher) update the
//! atomics and maps; [`TorrentTelemetry::snapshot`] turns them into the
//! serializable [`TorrentSnapshot`] used by IPC and the UI.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Instant;

use serde::{Deserialize, Serialize};

/// Lifecycle phase of one torrent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TorrentPhase {
    #[default]
    Metadata,
    /// A seeding start is in flight: the `.torrent` is being (re)hashed. The
    /// progress of the hash build is reported via the validate counters.
    Checking,
    Downloading,
    Seeding,
    Completed,
    Stopped,
    Error,
}

impl TorrentPhase {
    /// Machine key persisted in the registry and used by the UI filter.
    pub fn key(self) -> &'static str {
        match self {
            TorrentPhase::Metadata => "metadata",
            TorrentPhase::Checking => "checking",
            TorrentPhase::Downloading => "downloading",
            TorrentPhase::Seeding => "seeding",
            TorrentPhase::Completed => "completed",
            TorrentPhase::Stopped => "stopped",
            TorrentPhase::Error => "error",
        }
    }

    /// Human label (localised) for table/status rows.
    pub fn label(self) -> String {
        match self {
            TorrentPhase::Metadata => crate::i18n::tr("Downloading metadata…"),
            TorrentPhase::Checking => crate::i18n::tr("Checking"),
            TorrentPhase::Downloading => crate::i18n::tr("Downloading"),
            TorrentPhase::Seeding => crate::i18n::tr("Seeding"),
            TorrentPhase::Completed => crate::i18n::tr("Completed"),
            TorrentPhase::Stopped => crate::i18n::tr("Stopped"),
            TorrentPhase::Error => crate::i18n::tr("Error"),
        }
    }
}

/// One tracker line (qBittorrent «Trackers» tab).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TrackerDetail {
    pub url: String,
    /// Working / Updating / Not contacted / Error
    pub status: String,
    pub error: String,
    pub interval: Option<u32>,
    pub next_announce_secs: Option<u64>,
    pub seeds: Option<u32>,
    pub leechers: Option<u32>,
    pub peers: usize,
}

/// One connected peer row (qBittorrent «Peers» tab).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PeerDetail {
    pub ip: String,
    pub port: u16,
    /// Inbound / Outbound
    pub direction: String,
    /// qBittorrent flags: D (we download), U (peer downloads), I/O
    pub flags: String,
    pub client: String,
    /// Peer's piece progress 0..1 (from its bitfield).
    pub progress: f64,
    pub dl_bps: u64,
    pub up_bps: u64,
    pub state: String,
}

/// One web-seed row (qBittorrent «HTTP Sources» / «Web seeds» tab).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WebSeedDetail {
    pub url: String,
    pub status: String,
    pub uploaded: u64,
}

/// One file row (qBittorrent «Content» / «Files» tab).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FileDetail {
    pub path: String,
    pub size: u64,
    pub progress: f64,
}

/// Serializable snapshot of one torrent for the UI (both in-process and over
/// IPC daemon↔dialog-child).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TorrentSnapshot {
    pub name: String,
    /// Registry key/identity used by UI commands (model name or info hash for
    /// in-progress downloads).
    pub registry_key: String,
    pub info_hash: String,
    pub size: u64,
    pub phase: TorrentPhase,
    pub error: String,
    /// 0..1
    pub progress: f64,
    pub downloaded: u64,
    pub uploaded: u64,
    pub dl_bps: u64,
    pub up_bps: u64,
    pub ratio: f64,
    pub seeds_connected: usize,
    pub peers_connected: usize,
    pub peers_known: usize,
    pub trackers: Vec<TrackerDetail>,
    pub peer_details: Vec<PeerDetail>,
    pub webseeds: Vec<WebSeedDetail>,
    pub files: Vec<FileDetail>,
    pub dht_nodes: usize,
    pub dht_enabled: bool,
    pub port_mapped: Option<bool>,
    pub seeding_port: u16,
    pub webseed_port: u16,
    pub magnet: String,
    pub torrent_path: String,
    pub save_path: String,
    pub source: String,
    pub pieces_total: u64,
    pub piece_length: u64,
    /// Per-piece downloaded state (0/1) for the piece-map progress bar.
    pub pieces_have: Vec<u8>,
    /// Hash-build progress of a `Checking` phase (pieces hashed / total).
    pub validate_done: u64,
    pub validate_total: u64,
}

impl TorrentSnapshot {
    /// Filter bucket matching the qBittorrent sidebar: `kinds` argument is one
    /// of `all`/`seeding`/`downloading`/`stopped`/`error`.
    pub fn matches_kind(&self, kind: &str) -> bool {
        match kind {
            "all" | "" => true,
            "seeding" => self.phase == TorrentPhase::Seeding,
            "downloading" => matches!(
                self.phase,
                TorrentPhase::Metadata
                    | TorrentPhase::Checking
                    | TorrentPhase::Downloading
                    | TorrentPhase::Completed
            ),
            "stopped" => self.phase == TorrentPhase::Stopped,
            "error" => self.phase == TorrentPhase::Error,
            _ => true,
        }
    }

    /// True while the torrent has active network work (repaint fast cadence).
    pub fn is_active(&self) -> bool {
        matches!(
            self.phase,
            TorrentPhase::Metadata
                | TorrentPhase::Checking
                | TorrentPhase::Downloading
                | TorrentPhase::Seeding
        )
    }
}

/// Client fingerprint from a 20-byte peer id.
pub fn client_name_from_peer_id(peer_id: &[u8; 20]) -> String {
    if peer_id.starts_with(b"-qB") {
        return "qBittorrent".to_string();
    }
    if peer_id.starts_with(b"-BM") {
        return "Basalt Manager".to_string();
    }
    if peer_id.starts_with(b"-aria") {
        return "aria2".to_string();
    }
    if peer_id.starts_with(b"-lt") || peer_id.starts_with(b"-LT") {
        return "libtorrent".to_string();
    }
    if peer_id.starts_with(b"-TR") {
        return "Transmission".to_string();
    }
    if peer_id.starts_with(b"-AZ") {
        return "Azureus".to_string();
    }
    if peer_id.starts_with(b"-UT") {
        return "uTorrent".to_string();
    }
    // Not a recognised Azureus-style prefix: show a printable piece or hex.
    let printable = peer_id.iter().filter(|b| b.is_ascii_graphic() || **b == b' ').count();
    if printable >= 12 {
        let s: String = peer_id
            .iter()
            .map(|b| if b.is_ascii_graphic() { *b as char } else { '?' })
            .collect();
        return s.trim().to_string();
    }
    hex::encode(peer_id)
}

/// Internal peer record (byte counters + sampling state on top of the public
/// [`PeerDetail`]).
#[derive(Clone, Debug)]
pub struct PeerRecord {
    pub detail: PeerDetail,
    pub seed: bool,
    pub dl_bytes: u64,
    pub up_bytes: u64,
    pub prev_dl: u64,
    pub prev_up: u64,
    pub last_sample: Instant,
}

static PEER_KEY_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn next_peer_key() -> u64 {
    PEER_KEY_SEQ.fetch_add(1, Ordering::Relaxed)
}

/// Live shared telemetry of one torrent (seeder or downloader).
pub struct TorrentTelemetry {
    pub name: Mutex<String>,
    pub info_hash: Mutex<String>,
    pub phase: Mutex<TorrentPhase>,
    pub error: Mutex<String>,
    pub total: AtomicU64,
    pub downloaded: Arc<AtomicU64>,
    pub uploaded: Arc<AtomicU64>,
    pub dl_bps: AtomicU64,
    pub up_bps: AtomicU64,
    pub peers_connected: Arc<AtomicUsize>,
    pub seeds_connected: Arc<AtomicUsize>,
    pub peers_known: AtomicUsize,
    pub dht_nodes: AtomicUsize,
    pub dht_enabled: AtomicBool,
    pub seeding_port: AtomicU32,
    pub webseed_port: AtomicU32,
    pub active: AtomicBool,
    pub port_mapped: Mutex<Option<bool>>,
    pub magnet: Mutex<String>,
    pub torrent_path: Mutex<String>,
    pub save_path: Mutex<String>,
    pub source: Mutex<String>,
    pub pieces_total: AtomicU64,
    pub piece_length: AtomicU64,
    /// Per-piece downloaded state (0/1), indexed by piece — powers the
    /// qBittorrent-style piece-map progress bar (user request 29.12.2026:
    /// «показываться какие части скачались»).
    pub pieces_have: Mutex<Vec<u8>>,
    pub validate_done: AtomicU64,
    pub validate_total: AtomicU64,
    pub trackers: Mutex<Vec<TrackerDetail>>,
    pub peers: Mutex<HashMap<u64, PeerRecord>>,
    pub webseeds: Mutex<Vec<WebSeedDetail>>,
    pub files: Mutex<Vec<FileDetail>>,
}

impl TorrentTelemetry {
    pub fn new(name: &str, info_hash: &str) -> Self {
        Self {
            name: Mutex::new(name.to_string()),
            info_hash: Mutex::new(info_hash.to_string()),
            phase: Mutex::new(TorrentPhase::Metadata),
            error: Mutex::new(String::new()),
            total: AtomicU64::new(0),
            downloaded: Arc::new(AtomicU64::new(0)),
            uploaded: Arc::new(AtomicU64::new(0)),
            dl_bps: AtomicU64::new(0),
            up_bps: AtomicU64::new(0),
            peers_connected: Arc::new(AtomicUsize::new(0)),
            seeds_connected: Arc::new(AtomicUsize::new(0)),
            peers_known: AtomicUsize::new(0),
            dht_nodes: AtomicUsize::new(0),
            dht_enabled: AtomicBool::new(false),
            seeding_port: AtomicU32::new(0),
            webseed_port: AtomicU32::new(0),
            active: AtomicBool::new(false),
            port_mapped: Mutex::new(None),
            magnet: Mutex::new(String::new()),
            torrent_path: Mutex::new(String::new()),
            save_path: Mutex::new(String::new()),
            source: Mutex::new(String::new()),
            pieces_total: AtomicU64::new(0),
            piece_length: AtomicU64::new(0),
            pieces_have: Mutex::new(Vec::new()),
            validate_done: AtomicU64::new(0),
            validate_total: AtomicU64::new(0),
            trackers: Mutex::new(Vec::new()),
            peers: Mutex::new(HashMap::new()),
            webseeds: Mutex::new(Vec::new()),
            files: Mutex::new(Vec::new()),
        }
    }

    pub fn set_phase(&self, p: TorrentPhase) {
        if let Ok(mut g) = self.phase.lock() {
            *g = p;
        }
        self.active.store(
            matches!(
                p,
                TorrentPhase::Metadata
                    | TorrentPhase::Checking
                    | TorrentPhase::Downloading
                    | TorrentPhase::Seeding
            ),
            Ordering::Relaxed,
        );
    }

    pub fn phase(&self) -> TorrentPhase {
        self.phase.lock().map(|g| *g).unwrap_or(TorrentPhase::Stopped)
    }

    /// Hash-build progress of a `Checking` phase (pieces hashed / total).
    pub fn set_validate_progress(&self, done: u64, total: u64) {
        self.validate_done.store(done, Ordering::Relaxed);
        self.validate_total.store(total, Ordering::Relaxed);
    }

    pub fn set_info_hash(&self, hash: &str) {
        if let Ok(mut g) = self.info_hash.lock() {
            *g = hash.to_string();
        }
    }

    pub fn set_error(&self, msg: String) {
        if let Ok(mut g) = self.error.lock() {
            *g = msg;
        }
        self.set_phase(TorrentPhase::Error);
    }

    pub fn set_name(&self, name: &str) {
        if let Ok(mut g) = self.name.lock() {
            *g = name.to_string();
        }
    }

    pub fn set_magnet(&self, m: &str) {
        if let Ok(mut g) = self.magnet.lock() {
            *g = m.to_string();
        }
    }

    pub fn set_torrent_path(&self, p: &str) {
        if let Ok(mut g) = self.torrent_path.lock() {
            *g = p.to_string();
        }
    }

    pub fn set_save_path(&self, p: &str) {
        if let Ok(mut g) = self.save_path.lock() {
            *g = p.to_string();
        }
    }

    pub fn set_source(&self, s: &str) {
        if let Ok(mut g) = self.source.lock() {
            *g = s.to_string();
        }
    }

    pub fn set_ports(&self, seeding_port: u16, webseed_port: u16) {
        self.seeding_port.store(seeding_port as u32, Ordering::Relaxed);
        self.webseed_port.store(webseed_port as u32, Ordering::Relaxed);
    }

    /// Record whether the router accepted a UPnP port mapping for the seeder.
    pub fn set_port_mapped(&self, mapped: bool) {
        if let Ok(mut g) = self.port_mapped.lock() {
            *g = Some(mapped);
        }
    }

    /// Replace the initial tracker rows (status "Not contacted").
    pub fn set_trackers(&self, trackers: &[String]) {
        if let Ok(mut g) = self.trackers.lock() {
            *g = trackers
                .iter()
                .map(|u| TrackerDetail {
                    url: u.clone(),
                    status: "Not contacted".to_string(),
                    ..Default::default()
                })
                .collect();
        }
    }

    pub fn tracker_update(&self, f: impl FnOnce(&mut Vec<TrackerDetail>)) {
        if let Ok(mut g) = self.trackers.lock() {
            f(&mut g);
        }
    }

    pub fn tracker_set(&self, url: &str, detail: TrackerDetail) {
        if let Ok(mut g) = self.trackers.lock() {
            if let Some(t) = g.iter_mut().find(|t| t.url == url) {
                *t = detail;
            } else {
                g.push(detail);
            }
        }
    }

    pub fn set_webseeds(&self, urls: &[String]) {
        if let Ok(mut g) = self.webseeds.lock() {
            *g = urls
                .iter()
                .map(|u| WebSeedDetail {
                    url: u.clone(),
                    status: "Active".to_string(),
                    uploaded: 0,
                })
                .collect();
        }
    }

    pub fn set_webseed_uploaded(&self, url: &str, uploaded: u64) {
        if let Ok(mut g) = self.webseeds.lock() {
            if let Some(w) = g.iter_mut().find(|w| w.url == url) {
                w.uploaded = uploaded;
            }
        }
    }

    pub fn set_webseed_status(&self, url: &str, status: &str) {
        if let Ok(mut g) = self.webseeds.lock() {
            if let Some(w) = g.iter_mut().find(|w| w.url == url) {
                w.status = status.to_string();
            } else {
                g.push(WebSeedDetail {
                    url: url.to_string(),
                    status: status.to_string(),
                    uploaded: 0,
                });
            }
        }
    }

    pub fn set_files(&self, files: Vec<FileDetail>) {
        if let Ok(mut g) = self.files.lock() {
            *g = files;
        }
    }

    pub fn file_progress(&self, path: &str, progress: f64) {
        if let Ok(mut g) = self.files.lock() {
            if let Some(f) = g.iter_mut().find(|f| f.path == path) {
                f.progress = progress;
            }
        }
    }

    /// Register a connected peer, returning its key for later updates.
    pub fn register_peer(
        &self,
        ip: String,
        port: u16,
        direction: &str,
        flags: &str,
        client: String,
        seed: bool,
        progress: f64,
    ) -> u64 {
        let key = next_peer_key();
        let now = Instant::now();
        if let Ok(mut g) = self.peers.lock() {
            g.insert(
                key,
                PeerRecord {
                    detail: PeerDetail {
                        ip,
                        port,
                        direction: direction.to_string(),
                        flags: flags.to_string(),
                        client,
                        progress,
                        dl_bps: 0,
                        up_bps: 0,
                        state: String::new(),
                    },
                    seed,
                    dl_bytes: 0,
                    up_bytes: 0,
                    prev_dl: 0,
                    prev_up: 0,
                    last_sample: now,
                },
            );
        }
        self.peers_connected.fetch_add(1, Ordering::Relaxed);
        if seed {
            self.seeds_connected.fetch_add(1, Ordering::Relaxed);
        }
        key
    }

    pub fn update_peer(&self, key: u64, f: impl FnOnce(&mut PeerRecord)) {
        let mut seed_delta = 0i64;
        if let Ok(mut g) = self.peers.lock() {
            if let Some(rec) = g.get_mut(&key) {
                let was_seed = rec.seed;
                f(rec);
                if rec.seed != was_seed {
                    seed_delta = if rec.seed { 1 } else { -1 };
                }
            }
        }
        if seed_delta > 0 {
            self.seeds_connected.fetch_add(1, Ordering::Relaxed);
        } else if seed_delta < 0 {
            let cur = self.seeds_connected.load(Ordering::Relaxed);
            if cur > 0 {
                self.seeds_connected.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }

    pub fn unregister_peer(&self, key: u64) {
        let mut was_seed = false;
        let removed = if let Ok(mut g) = self.peers.lock() {
            g.remove(&key).map(|r| {
                was_seed = r.seed;
            })
        } else {
            None
        };
        if removed.is_some() {
            let cur = self.peers_connected.load(Ordering::Relaxed);
            if cur > 0 {
                self.peers_connected.fetch_sub(1, Ordering::Relaxed);
            }
            if was_seed {
                let cur = self.seeds_connected.load(Ordering::Relaxed);
                if cur > 0 {
                    self.seeds_connected.fetch_sub(1, Ordering::Relaxed);
                }
            }
        }
    }

    /// Resize the per-piece have vector to `total` pieces (all zero).
    pub fn set_pieces_have_len(&self, total: u64) {
        let mut g = self.pieces_have.lock().unwrap();
        g.resize(total as usize, 0);
    }

    /// Mark one piece as downloaded.
    pub fn set_piece_have(&self, index: u64) {
        let mut g = self.pieces_have.lock().unwrap();
        if (index as usize) < g.len() {
            g[index as usize] = 1;
        }
    }

    /// Replace the whole have vector from a resume/seed bitfield.
    pub fn set_pieces_have_from(&self, have: &[bool]) {
        let mut g = self.pieces_have.lock().unwrap();
        g.clear();
        g.extend(have.iter().map(|&h| if h { 1u8 } else { 0u8 }));
    }

    /// Set every piece to downloaded / not (seeding, re-check).
    pub fn set_pieces_have_all(&self, on: bool) {
        let mut g = self.pieces_have.lock().unwrap();
        for v in g.iter_mut() {
            *v = if on { 1 } else { 0 };
        }
    }

    /// Build a consistent snapshot (also refreshes the per-peer rate samples).
    pub fn snapshot(&self) -> TorrentSnapshot {
        let now = Instant::now();
        let dl = self.downloaded.load(Ordering::Relaxed);
        let up = self.uploaded.load(Ordering::Relaxed);
        let total = self.total.load(Ordering::Relaxed);
        let progress = if total > 0 {
            (dl as f64 / total as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let peers_connected = self.peers_connected.load(Ordering::Relaxed);
        let seeds_connected = self.seeds_connected.load(Ordering::Relaxed);
        let mut peer_details: Vec<PeerDetail> = {
            let mut g = self.peers.lock().unwrap();
            let mut out = Vec::with_capacity(g.len());
            for rec in g.values_mut() {
                let dt_ms = now.saturating_duration_since(rec.last_sample).as_millis() as f64;
                if dt_ms >= 100.0 {
                    rec.detail.dl_bps =
                        ((rec.dl_bytes.saturating_sub(rec.prev_dl)) as f64 * 1000.0 / dt_ms)
                            as u64;
                    rec.detail.up_bps =
                        ((rec.up_bytes.saturating_sub(rec.prev_up)) as f64 * 1000.0 / dt_ms)
                            as u64;
                    rec.prev_dl = rec.dl_bytes;
                    rec.prev_up = rec.up_bytes;
                    rec.last_sample = now;
                }
                out.push(rec.detail.clone());
            }
            out
        };
        peer_details.sort_by(|a, b| a.ip.cmp(&b.ip).then(a.port.cmp(&b.port)));
        // Aggregate rates = sum of the per-peer BYTE-granular rates. The
        // piece-granular `downloaded`/`uploaded` counters only move on piece
        // completion / per-chunk send, so their delta over a short UI window is
        // usually 0 and the aggregate ЗАГРУЗКА/ОТДАЧА columns + status bar read
        // 0 while a transfer is clearly running (user report 29.12.2026). The
        // per-peer counters advance per received/sent block and are held stable
        // on short intervals, so summing them yields the real aggregate rate.
        let dl_bps: u64 = peer_details.iter().map(|p| p.dl_bps).sum();
        let up_bps: u64 = peer_details.iter().map(|p| p.up_bps).sum();
        self.dl_bps.store(dl_bps, Ordering::Relaxed);
        self.up_bps.store(up_bps, Ordering::Relaxed);
        TorrentSnapshot {
            name: self.name.lock().map(|s| s.clone()).unwrap_or_default(),
            registry_key: String::new(),
            info_hash: self.info_hash.lock().map(|s| s.clone()).unwrap_or_default(),
            size: total,
            phase: self.phase(),
            error: self.error.lock().map(|s| s.clone()).unwrap_or_default(),
            progress,
            downloaded: dl,
            uploaded: up,
            dl_bps,
            up_bps,
            // BEP/qBittorrent share ratio = uploaded / downloaded.
            ratio: if dl > 0 { up as f64 / dl as f64 } else { 0.0 },
            seeds_connected,
            peers_connected,
            peers_known: self.peers_known.load(Ordering::Relaxed),
            trackers: self.trackers.lock().map(|g| g.clone()).unwrap_or_default(),
            peer_details,
            webseeds: self.webseeds.lock().map(|g| g.clone()).unwrap_or_default(),
            files: self.files.lock().map(|g| g.clone()).unwrap_or_default(),
            dht_nodes: self.dht_nodes.load(Ordering::Relaxed),
            dht_enabled: self.dht_enabled.load(Ordering::Relaxed),
            port_mapped: self.port_mapped.lock().ok().and_then(|g| *g),
            seeding_port: self.seeding_port.load(Ordering::Relaxed) as u16,
            webseed_port: self.webseed_port.load(Ordering::Relaxed) as u16,
            magnet: self.magnet.lock().map(|s| s.clone()).unwrap_or_default(),
            torrent_path: self.torrent_path.lock().map(|s| s.clone()).unwrap_or_default(),
            save_path: self.save_path.lock().map(|s| s.clone()).unwrap_or_default(),
            source: self.source.lock().map(|s| s.clone()).unwrap_or_default(),
            pieces_total: self.pieces_total.load(Ordering::Relaxed),
            piece_length: self.piece_length.load(Ordering::Relaxed),
            pieces_have: self.pieces_have.lock().map(|g| g.clone()).unwrap_or_default(),
            validate_done: self.validate_done.load(Ordering::Relaxed),
            validate_total: self.validate_total.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// The aggregate ЗАГРУЗКА/ОТДАЧА rates must reflect the per-peer
    /// BYTE-granular flow, not the piece-granular `downloaded` counter (whose
    /// delta over a short UI window is usually 0 and left the columns empty
    /// while a transfer was clearly running — user report 29.12.2026).
    #[test]
    fn snapshot_rates_sum_the_per_peer_byte_rates() {
        let tel = TorrentTelemetry::new(
            "t",
            "0123456789abcdef0123456789abcdef01234567",
        );
        let key = tel.register_peer("1.2.3.4".into(), 6881, "out", "D", "test".into(), false, 0.0);
        tel.update_peer(key, |rec| {
            rec.dl_bytes = 500_000;
            rec.up_bytes = 250_000;
            rec.prev_dl = 0;
            rec.prev_up = 0;
            // make the >=100 ms sample gate fire on the first snapshot
            rec.last_sample = Instant::now() - Duration::from_secs(1);
        });
        let snap = tel.snapshot();
        assert!(
            snap.dl_bps > 0,
            "aggregate download rate from peers: {}",
            snap.dl_bps
        );
        assert!(
            snap.up_bps > 0,
            "aggregate upload rate from peers: {}",
            snap.up_bps
        );
    }
}
