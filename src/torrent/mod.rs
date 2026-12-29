//! Torrent subsystem: bencode codec, torrent creation, magnet links, tracker
//! defaults, the torrent registry, UDP-tracker announce, webseed HTTP serving,
//! the seeder (webseed + tracker + full P2P), torrent search, the DHT
//! (Kademlia) client and the peer wire protocol.

pub mod bencode;
pub mod create;
pub mod dht;
pub mod fetch;
pub mod ldp;
pub mod peer;
pub mod client;
pub mod meta;
pub mod search;
pub mod seeder;
pub mod telemetry;
pub mod tracker;
pub mod upnp;
pub mod webseed;

pub use create::{
    build_torrent, magnet_link, magnet_link_with_hints, peer_hints_for_port,
    repair_torrent_file, torrent_piece_length, torrent_with_url_list, web_seed_hints_for_port,
};

use serde_json::{Map, Value};

use crate::config::Config;
use crate::paths;

/// Built-in tracker list used when `cfg["torrent_trackers"]` is empty.
pub const DEFAULT_TORRENT_TRACKERS: &[&str] = &[
    // Live-probed UDP trackers (BEP 15) first; the old archive.org HTTP pair
    // was dead in probes and only delayed announces.
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://open.stealth.si:80/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://tracker.dler.com:6969/announce",
    "udp://tracker.qu.ax:6969/announce",
    "udp://evan.im:6969/announce",
    "udp://tracker.opentrackr.com:1337/announce",
];

/// Tracker list for created torrents: a non-empty `torrent_trackers` config
/// list, otherwise the built-in defaults. Mirrors `_torrent_trackers`.
pub fn torrent_trackers(cfg: &Config) -> Vec<String> {
    let raw: Vec<String> = cfg
        .torrent_trackers
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if !raw.is_empty() {
        return raw;
    }
    DEFAULT_TORRENT_TRACKERS.iter().map(|s| s.to_string()).collect()
}

/// Load the torrent registry (`~/.config/basalt-manager/torrent_registry.json`).
pub fn load_torrent_registry() -> Map<String, Value> {
    std::fs::read_to_string(paths::torrent_registry_path())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// Save the torrent registry (pretty, UTF-8, non-ASCII preserved).
///
/// Atomic: write a temp file then `rename`, so a concurrent reader never sees
/// a truncated document. A half-written read used to fail `from_str` and fall
/// back to an EMPTY map, which the next writer then persisted — wiping every
/// other torrent's registry entry (user report 29.12.2026: «при удалении
/// определенной закачки вместе с данными удаляются все другие закачки и
/// раздачи»). `rename` keeps the swap atomic on POSIX; on Windows a failing
/// rename falls back to a direct write.
pub fn save_torrent_registry(reg: &Map<String, Value>) {
    // The test binary must never touch the user's registry (see save_config).
    if cfg!(test) {
        return;
    }
    let path = paths::torrent_registry_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(&Value::Object(reg.clone())) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp = path.with_extension(format!("json.{}.{}.tmp", std::process::id(), nanos));
        if std::fs::write(&tmp, &text).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
            return;
        }
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::write(&path, text);
    }
}
