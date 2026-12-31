//! Filesystem locations and application constants, mirroring the Python original.
//!
//! All paths resolve under the current user's home / `/tmp`, exactly as the
//! single-file PyQt6 app does, so the Rust port shares config, locks and
//! registries with an already-installed Python copy.

use std::path::PathBuf;

pub const APP_NAME: &str = "basalt-manager";
pub const APP_VERSION: &str = "2.2.0";
pub const AUTHOR_NAME: &str = "Sergey Alexeyev";
pub const AUTHOR_EMAIL: &str = "s.n.alexeyev@gmail.com";
pub const REPO_OWNER: &str = "s-n-alexeyev";
pub const REPO_NAME: &str = "basalt-manager";
pub const REPO_SLUG: &str = "s-n-alexeyev/basalt-manager";
pub const REPO_URL: &str = "https://github.com/s-n-alexeyev/basalt-manager";
pub const DOCS_URL: &str = "https://github.com/s-n-alexeyev/basalt-manager#readme";
pub const LICENSE_NAME: &str = "GNU GPL v3";
pub const LICENSE_URL: &str = "https://www.gnu.org/licenses/gpl-3.0.html";

/// Engine repository that provides releases used by the update checker.
pub const ENGINE_REPO_URL: &str = "https://github.com/jesdga95/basalt";
/// Default Hugging Face owner for the model catalog.
pub const DEFAULT_HF_OWNER: &str = "jesdga";
/// Default substring filter for HF-wide search.
pub const DEFAULT_HF_SEARCH_FILTER: &str = "basalt";
/// Default local monitor URL.
pub const DEFAULT_MONITOR_URL: &str = "http://127.0.0.1:8080";
/// Default systemd unit name.
pub const DEFAULT_SERVICE: &str = "basalt";

/// Donation links shown in the Overview donations card.
pub const DONATE_PAYPAL_URL: &str = "https://paypal.me/acenotass";
pub const DONATE_PAYPAL_TEXT: &str = "paypal.me/acenotass";
pub const DONATE_BTC: &str = "bc1qgv99594a4yrnsm6lhmej228rf0avygz73zjjy";
pub const DONATE_ETH: &str = "0x73A79e93900Ca6526783dD70cd435e2644c9C8C5";

pub const ENGINE_LOADED_STATES: &[&str] = &["loaded", "ready", "running"];

/// Base language code (identity translation).
pub const BASE_LANG: &str = "en";

/// Torrent search sources, in menu order.
pub const TORRENT_SOURCES: &[&str] = &["YourBittorrent", "apibay", "therarbg", "BTDigg", "TorLock"];

pub fn home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// `~/.basalt` — the engine home directory.
pub fn engine_home_dir() -> PathBuf {
    home_dir().join(".basalt")
}

/// `~/.basalt/basalt_config.json` — default engine config path.
pub fn engine_default_config() -> PathBuf {
    engine_home_dir().join("basalt_config.json")
}

/// `~/.basalt/models` — default model directory.
pub fn default_models_dir() -> PathBuf {
    engine_home_dir().join("models")
}

/// Per-platform base dir for app config: `~/.config` on Unix (kept for
/// compatibility with the PyQt6 copy), `%APPDATA%` on Windows.
#[cfg(unix)]
fn config_base() -> PathBuf {
    home_dir().join(".config")
}

#[cfg(not(unix))]
fn config_base() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| home_dir().join("AppData").join("Roaming"))
}

/// `~/.config/basalt-manager` (Unix) / `%APPDATA%\basalt-manager` (Windows)
pub fn config_dir() -> PathBuf {
    config_base().join(APP_NAME)
}

/// `…/basalt-manager/config.json`
pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

/// Pre-rename directory, migrated on first load.
pub fn legacy_config_dir() -> PathBuf {
    config_base().join("basalt-manage")
}

pub fn partial_sources_path() -> PathBuf {
    config_dir().join("partial_sources.json")
}

pub fn bench_history_path() -> PathBuf {
    config_dir().join("bench_history.json")
}

pub fn torrent_registry_path() -> PathBuf {
    config_dir().join("torrent_registry.json")
}

pub fn torrents_dir() -> PathBuf {
    config_dir().join("torrents")
}

pub fn dht_nodes_path() -> PathBuf {
    config_dir().join("dht_nodes.json")
}

/// Current single-instance lock file (`/tmp/basalt-manager-<uid>.lock` on Unix,
/// `%TEMP%\basalt-manager-<user>.lock` on Windows — see `platform`).
pub fn app_lock_path() -> PathBuf {
    crate::platform::lock_path(APP_NAME)
}

/// Legacy lock, still taken to block old copies.
pub fn legacy_lock_path() -> PathBuf {
    crate::platform::legacy_lock_path()
}

/// Default window sizes per dialog key (width, height).
pub fn default_window_sizes() -> Vec<(&'static str, (u32, u32))> {
    vec![
        ("monitor", (980, 640)),
        ("models", (940, 580)),
        ("log", (760, 460)),
        ("engine_version", (560, 420)),
        ("engine_config", (860, 620)),
        ("torrent_search", (900, 540)),
    ]
}
