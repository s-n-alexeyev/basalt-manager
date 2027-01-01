//! Application configuration: typed known fields plus a catch-all map that
//! preserves every other key, mirroring the Python `defaults.update(data)`
//! shallow-merge semantics. The Rust port and a Python copy share the same
//! `~/.config/basalt-manager/config.json`, so unknown keys must round-trip.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::paths;
use crate::ui::main_window::MainTarget;

/// Launch mode for the engine: a systemd unit (`daemon`) or a local command.
pub const LAUNCH_MODE_DAEMON: &str = "daemon";
pub const LAUNCH_MODE_COMMAND: &str = "command";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    // --- engine / service ---
    pub service: String,
    pub launch_mode: String,
    pub launch_command: String,
    pub models_dir: String,
    pub basalt_config: String,
    pub engine_dir: String,
    pub setup_done: bool,

    // --- Hugging Face / monitor ---
    pub hf_owner: String,
    pub hf_search_filter: String,
    pub monitor_url: String,

    // --- behaviour ---
    pub autostart_on_launch: bool,
    pub show_menu_icons: bool,
    pub click_middle: String,
    /// Last page/subpage shown in the unified main window (user request
    /// 31.12.2026: the tray left-click reopens the manager there).
    #[serde(default)]
    pub last_main_target: MainTarget,
    pub update_check_interval_h: i64,
    pub keep_prev_versions: i64,
    pub poll_ms: u64,
    pub log_lines: i64,
    pub autostart_model: String,

    // --- i18n ---
    pub lang: String,
    pub locales_dir: String,

    // --- icons ---
    pub icon_theme: String,
    pub icon_animation: bool,

    // --- appearance ---
    /// Active color theme: `system`, `basalt-dark`, `basalt-light`,
    /// `user:<name>` or `kde:<path>`. Missing/invalid values fall back to
    /// `system` when the theme is resolved, so older copies and corrupt files
    /// remain safe.
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Accent source on top of the theme (user request 01.01.2027: the accent
    /// must be selectable, not only picked up automatically):
    /// `auto` = the theme's own accent, with a ready-made KDE scheme honoring
    /// the KDE global accent (`kdeglobals`), `theme` = always the scheme's own
    /// accent, `custom` = [`Self::theme_accent`].
    #[serde(default = "default_accent_source")]
    pub theme_accent_source: String,
    /// Custom accent color (`#rrggbb`) used when `theme_accent_source` is
    /// `custom`.
    #[serde(default)]
    pub theme_accent: Option<String>,

    // --- window geometry ---
    /// Per-window geometry. This Wayland-only port writes `[width, height]`
    /// (Wayland exposes no client-readable toplevel position); legacy PyQt
    /// X11 entries `[width, height, x, y]` are still preserved byte-for-byte
    /// on round-trip but ignored beyond size on open.
    pub window_sizes: HashMap<String, Vec<u32>>,
    pub split_sizes: HashMap<String, Vec<u32>>,
    /// Main-window sidebar collapsed to the icon rail (user request
    /// 25.12.2026): persisted so the choice survives a restart.
    pub sidebar_collapsed: bool,
    /// Torrents page sidebar group collapse (user request 29.12.2026: each
    /// group folds down to its header and the total count): persisted per
    /// group so the choice survives a restart.
    pub ts_state_collapsed: bool,
    pub ts_trackers_collapsed: bool,
    /// Global table zoom factor (user request 26.12.2026: Ctrl+wheel scales
    /// every table): 1.0 = default geometry; clamped to 0.7..=1.5 at use.
    #[serde(default = "default_table_zoom")]
    pub table_zoom: f64,
    /// Persisted table column widths per table key (user request 26.12.2026:
    /// «размеры сохранять как и масштаб страницы»): base-scale (zoom-
    /// independent) widths, written when the user resizes/auto-fits a
    /// column. Empty = every table fits to content as before.
    #[serde(default)]
    pub table_columns: HashMap<String, Vec<f32>>,

    // --- seeding / torrent ---
    pub seeding_port: u16,
    pub webseed_port: u16,
    pub external_port: u16,
    pub dht_enabled: bool,
    pub torrent_sources: Vec<String>,
    pub torrent_trackers: Vec<String>,
    pub engine_tuning: Map<String, Value>,

    // --- sudo password cache ---
    pub sudo_pass_salt: String,
    pub sudo_pass_hash: String,
    /// Encrypted sudo password (AES-GCM under a machine-local key, hex
    /// blob): lets a restart reuse the password without a prompt. Written
    /// together with the legacy salt+hash pair (the PyQt copy sharing the
    /// config verifies re-entered passwords with its hash).
    pub sudo_pass_enc: String,

    /// Any keys not covered by the typed fields above. Preserved verbatim so a
    /// Python copy's settings survive a round-trip through the Rust binary.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            service: paths::DEFAULT_SERVICE.to_string(),
            launch_mode: LAUNCH_MODE_COMMAND.to_string(),
            launch_command: String::new(),
            models_dir: String::new(),
            basalt_config: String::new(),
            engine_dir: String::new(),
            setup_done: false,
            hf_owner: paths::DEFAULT_HF_OWNER.to_string(),
            hf_search_filter: paths::DEFAULT_HF_SEARCH_FILTER.to_string(),
            monitor_url: paths::DEFAULT_MONITOR_URL.to_string(),
            autostart_on_launch: true,
            show_menu_icons: true,
            click_middle: "log".to_string(),
            last_main_target: MainTarget::default(),
            update_check_interval_h: 24,
            keep_prev_versions: 0,
            poll_ms: 5000,
            log_lines: 150,
            autostart_model: String::new(),
            lang: "auto".to_string(),
            locales_dir: String::new(),
            icon_theme: "color".to_string(),
            icon_animation: true,
            theme: default_theme(),
            theme_accent_source: default_accent_source(),
            theme_accent: None,
            window_sizes: default_window_sizes(),
            split_sizes: HashMap::new(),
            sidebar_collapsed: false,
            ts_state_collapsed: false,
            ts_trackers_collapsed: false,
            table_zoom: 1.0,
            table_columns: HashMap::new(),
            seeding_port: 6881,
            webseed_port: 8081,
            external_port: 0,
            dht_enabled: true,
            torrent_sources: paths::TORRENT_SOURCES
                .iter()
                .map(|s| s.to_string())
                .collect(),
            torrent_trackers: Vec::new(),
            engine_tuning: Map::new(),
            sudo_pass_salt: String::new(),
            sudo_pass_hash: String::new(),
            sudo_pass_enc: String::new(),
            extra: Map::new(),
        }
    }
}

fn default_table_zoom() -> f64 {
    1.0
}

fn default_theme() -> String {
    crate::theme::THEME_SYSTEM.to_string()
}

fn default_accent_source() -> String {
    "auto".to_string()
}

fn default_window_sizes() -> HashMap<String, Vec<u32>> {
    paths::default_window_sizes()
        .into_iter()
        .map(|(k, v)| (k.to_string(), vec![v.0, v.1]))
        .collect()
}

/// Old configs may hold `"last_main_target":{"Page":"Logs"}` from the removed
/// duplicate Logs page. Rewrite it to the canonical Engine «Журнал» tab
/// (`{"Engine":"Log"}`) before deserializing so the setting survives.
fn migrate_legacy_logs_target(obj: &mut serde_json::Map<String, Value>) {
    if obj
        .get("last_main_target")
        .and_then(|v| v.get("Page"))
        .and_then(|p| p.as_str())
        == Some("Logs")
    {
        obj.insert(
            "last_main_target".to_string(),
            serde_json::json!({"Engine": "Log"}),
        );
    }
}

impl Config {
    /// Move `~/.config/basalt-manage` to `~/.config/basalt-manager` once, then
    /// load `config.json` merged over the defaults. Never fails: a corrupt or
    /// missing file simply yields defaults.
    pub fn load() -> Self {
        migrate_legacy_config();
        let path = paths::config_path();
        let first_launch = !path.exists();
        let mut cfg = Self::default();
        if first_launch {
            cfg.icon_theme = detect_system_icon_theme();
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(&text) {
                // A pre-existing config may predate the icon-style field. In
                // that case detect the system light/dark theme instead of
                // silently keeping the internal `color` default (user request
                // 31.12.2026: persist the first-launch value).
                let icon_theme_missing = !obj.contains_key("icon_theme");
                let detected_icon_theme = detect_system_icon_theme();
                if icon_theme_missing {
                    cfg.icon_theme = detected_icon_theme.clone();
                }
                // Old configs may hold the removed duplicate Logs page in
                // `last_main_target`: migrate it to the Engine «Журнал» tab
                // before deserializing (user 01.01.2027).
                migrate_legacy_logs_target(&mut obj);
                match serde_json::from_value::<Config>(Value::Object(obj.clone())) {
                    Ok(loaded) => {
                        cfg = loaded;
                        // serde fills the missing field with its internal
                        // default; restore the detected first-launch value.
                        if icon_theme_missing {
                            cfg.icon_theme = detected_icon_theme;
                        }
                    }
                    Err(_) => {
                        // Unparseable file: keep defaults but preserve raw keys.
                        cfg.extra = obj;
                    }
                }
            }
        }
        // The tray left-click binding was removed (user request 31.12.2026):
        // drop the legacy key so the next save cleans it from the file.
        cfg.extra.remove("click_left");
        if cfg.launch_mode != LAUNCH_MODE_DAEMON && cfg.launch_mode != LAUNCH_MODE_COMMAND {
            cfg.launch_mode = LAUNCH_MODE_COMMAND.to_string();
        }
        // Legacy Windows launch commands were saved with POSIX single-quote
        // quoting; the Windows engine splitter keeps backslashes literal, so
        // rewrite the generated form to double quotes once (30.12.2026).
        #[cfg(windows)]
        {
            cfg.launch_command = crate::util::normalize_windows_launch_command(&cfg.launch_command);
            if cfg.launch_command.trim().is_empty() && !cfg.engine_dir.trim().is_empty() {
                let target = crate::util::expanduser(&cfg.engine_dir);
                let cfg_path = if cfg.basalt_config.trim().is_empty() {
                    None
                } else {
                    Some(crate::util::expanduser(&cfg.basalt_config))
                };
                cfg.launch_command = crate::engine_update::engine_launch_command(
                    &target,
                    cfg_path.as_deref(),
                    cfg.autostart_on_launch,
                );
            }
        }
        Self::strip_stale_window_sizes(&mut cfg);
        cfg
    }

    /// One-shot cleanup (user request 22.12.2026): `engine_version` left the
    /// `window_sizes` memory — drop its stale entry so the dead key never
    /// restores a squashed dialog and stops confusing config-file readers.
    fn strip_stale_window_sizes(cfg: &mut Config) {
        cfg.window_sizes.remove("engine_version");
    }

    /// Write `config.json` (pretty, UTF-8, non-ASCII preserved), creating the
    /// directory if needed.
    pub fn save(&self) -> std::io::Result<()> {
        let path = paths::config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // serde_json emits raw UTF-8 (no \uXXXX escaping), matching Python's
        // ensure_ascii=False; pretty printer uses 2-space indent.
        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(path, text)
    }

    /// True when a sudo password is stored (legacy hash pair or the
    /// encrypted entry).
    pub fn sudo_password_stored(&self) -> bool {
        (!self.sudo_pass_hash.is_empty() && !self.sudo_pass_salt.is_empty())
            || !self.sudo_pass_enc.is_empty()
    }

    pub fn launch_mode_is_daemon(&self) -> bool {
        self.launch_mode == LAUNCH_MODE_DAEMON
    }
}

/// `basalt-manage` -> `basalt-manager`: move the old settings directory once.
fn migrate_legacy_config() {
    let new_path = paths::config_path();
    let legacy = paths::legacy_config_dir();
    let legacy_file = legacy.join("config.json");
    if new_path.exists() || !legacy_file.is_file() {
        return;
    }
    let new_dir = paths::config_dir();
    let result = (|| -> std::io::Result<()> {
        if !new_dir.exists() {
            if let Some(parent) = new_dir.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::rename(&legacy, &new_dir)?;
        } else {
            std::fs::create_dir_all(&new_dir)?;
            std::fs::copy(&legacy_file, &new_path)?;
        }
        Ok(())
    })();
    let _ = result;
}

/// Best-effort light/dark detection of the system theme (window visuals and
/// the first-launch icon theme).
pub fn detect_system_theme() -> String {
    detect_system_icon_theme()
}

/// Cached light/dark detection (30 s TTL): menu glyph colors need the system
/// palette lightness on every rebuild without re-reading kdeglobals per frame
/// (original `_mono_menu_color` reads the live Qt palette).
pub fn detect_system_theme_cached() -> String {
    static CACHE: std::sync::Mutex<Option<(std::time::Instant, String)>> =
        std::sync::Mutex::new(None);
    let now = std::time::Instant::now();
    if let Ok(g) = CACHE.lock() {
        if let Some((at, v)) = &*g {
            if now.duration_since(*at).as_secs() < 30 {
                return v.clone();
            }
        }
    }
    let v = detect_system_icon_theme();
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((now, v.clone()));
    }
    v
}

/// True when `config.json` has no `icon_theme` key yet (missing file counts as
/// first launch). Used by startup to persist the detected light/dark value.
pub fn icon_theme_unspecified() -> bool {
    match std::fs::read_to_string(paths::config_path()) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(obj)) => !obj.contains_key("icon_theme"),
            // A malformed object cannot provide the field either.
            _ => true,
        },
        Err(_) => true,
    }
}

/// Parse `reg query ... /v AppsUseLightTheme` output: `0x1` is the Windows
/// light theme, `0x0` is dark. Returns `None` for malformed/missing output.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_windows_icon_theme_output(text: &str) -> Option<&'static str> {
    let value = text.lines().rev().find_map(|line| {
        line.split_whitespace()
            .find_map(|tok| tok.strip_prefix("0x"))
    })?;
    match value {
        "1" => Some("light"),
        "0" => Some("dark"),
        _ => None,
    }
}

/// Best-effort light/dark detection for the first-launch icon theme.
fn detect_system_icon_theme() -> String {
    // KDE: ~/.config/kdeglobals
    let kdeglobals = paths::home_dir().join(".config").join("kdeglobals");
    if let Ok(text) = std::fs::read_to_string(&kdeglobals) {
        let lower = text.to_lowercase();
        for line in lower.lines() {
            if line.starts_with("colorscheme=") || line.starts_with("lookandfeelpackage=") {
                if line.contains("light") || (line.contains("breeze") && !line.contains("dark")) {
                    return "light".to_string();
                }
                if line.contains("dark") || line.contains("obsidian") || line.contains("nord") {
                    return "dark".to_string();
                }
            }
        }
    }
    // GNOME: gsettings color-scheme
    if let Ok(out) = crate::platform::hidden_command("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .output()
    {
        let v = String::from_utf8_lossy(&out.stdout);
        if v.contains("prefer-dark") {
            return "dark".to_string();
        }
        if v.contains("prefer-light") {
            return "light".to_string();
        }
    }
    #[cfg(windows)]
    {
        for value in ["AppsUseLightTheme", "SystemUsesLightTheme"] {
            let Ok(out) = crate::platform::hidden_command("reg")
                .args([
                    "query",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
                    "/v",
                    value,
                ])
                .output()
            else {
                continue;
            };
            if let Some(theme) =
                parse_windows_icon_theme_output(&String::from_utf8_lossy(&out.stdout))
            {
                return theme.to_string();
            }
        }
    }
    // GTK theme env var
    let gtk_theme = std::env::var("GTK_THEME")
        .unwrap_or_default()
        .to_lowercase();
    if gtk_theme.contains("dark") {
        return "dark".to_string();
    }
    if gtk_theme.contains("light") {
        return "light".to_string();
    }
    "dark".to_string()
}

/// System accent color (RGB) as the Qt original sees it through its palette:
/// `QPalette.Highlight`/`Accent`. On KDE `[Colors:Selection]/BackgroundNormal`
/// in `~/.config/kdeglobals` is exactly that value (verified live against the
/// PyQt6 original); `[General]/AccentColor` is the fallback.
pub fn parse_accent_kdeglobals(text: &str) -> Option<[u8; 3]> {
    let parse_rgb = |v: &str| -> Option<[u8; 3]> {
        let mut it = v.split(',').map(|p| p.trim().parse::<u16>().ok());
        let r = it.next()??;
        let g = it.next()??;
        let b = it.next()??;
        if r > 255 || g > 255 || b > 255 {
            return None;
        }
        Some([r as u8, g as u8, b as u8])
    };
    let mut section = String::new();
    let mut selection: Option<[u8; 3]> = None;
    let mut accent: Option<[u8; 3]> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = sec.to_lowercase();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_lowercase();
        if section == "colors:selection" && key == "backgroundnormal" {
            selection = parse_rgb(v);
        } else if section == "general" && key == "accentcolor" {
            accent = parse_rgb(v);
        }
    }
    selection.or(accent)
}

/// KDE *global* accent override: `[General]/AccentColor` in
/// `~/.config/kdeglobals`. Plasma writes the user's chosen accent here when it
/// comes from the wallpaper or was picked by hand; the key is absent (or
/// transparent / `invalid`) when the accent comes from the color scheme
/// itself. Returns `None` in those cases so the caller keeps the scheme's own
/// accent. Unlike [`parse_accent_kdeglobals`] (which prefers the materialized
/// `[Colors:Selection]` for the System theme), this reads ONLY the raw
/// `[General]/AccentColor` the user selected.
pub fn parse_kde_global_accent(text: &str) -> Option<[u8; 3]> {
    let mut section = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = sec.to_lowercase();
            continue;
        }
        if section != "general" {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if !k.trim().eq_ignore_ascii_case("accentcolor") {
            continue;
        }
        // `r,g,b` or `r,g,b,a`; a 4th alpha of 0 (transparent) or any malformed
        // value means "no override".
        let mut it = v.split(',').map(|p| p.trim());
        let r = it.next()?.parse::<u16>().ok()?;
        let g = it.next()?.parse::<u16>().ok()?;
        let b = it.next()?.parse::<u16>().ok()?;
        if r > 255 || g > 255 || b > 255 {
            return None;
        }
        if let Some(a) = it.next() {
            if !a.is_empty() && a.parse::<u16>().ok() == Some(0) {
                return None;
            }
        }
        if it.next().is_some() {
            return None;
        }
        return Some([r as u8, g as u8, b as u8]);
    }
    None
}

/// Theme accent source as persisted in the config file: `(source, custom)`.
/// `source` is `auto` (theme's own accent; ready-made KDE schemes honor the
/// KDE global accent), `theme` (always the scheme's own accent) or `custom`
/// ([`Config::theme_accent`]). Missing/malformed values degrade to `auto`.
pub fn theme_accent_mode() -> (String, Option<[u8; 3]>) {
    #[cfg(test)]
    {
        let guard = TEST_THEME_ACCENT.lock().unwrap();
        if let Some(v) = guard.as_ref() {
            return v.clone();
        }
    }
    let Ok(text) = std::fs::read_to_string(paths::config_path()) else {
        return ("auto".to_string(), None);
    };
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&text) else {
        return ("auto".to_string(), None);
    };
    let source = obj
        .get("theme_accent_source")
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_string();
    let custom = obj
        .get("theme_accent")
        .and_then(Value::as_str)
        .and_then(|s| crate::theme::Rgb::from_hex(s))
        .map(|c| [c.0, c.1, c.2]);
    (source, custom)
}

/// Test-only override of [`theme_accent_mode`] (process-global, restored by
/// the guard). `set_test_theme_accent(None)` restores reading the config file.
#[cfg(test)]
static TEST_THEME_ACCENT: std::sync::Mutex<Option<(String, Option<[u8; 3]>)>> =
    std::sync::Mutex::new(None);

/// Restores the previous [`TEST_THEME_ACCENT`] on drop.
#[cfg(test)]
pub struct TestThemeAccentGuard(Option<(String, Option<[u8; 3]>)>);

#[cfg(test)]
impl Drop for TestThemeAccentGuard {
    fn drop(&mut self) {
        *TEST_THEME_ACCENT.lock().unwrap() = self.0.take();
    }
}

/// Override the theme accent source for a test.
#[cfg(test)]
pub fn set_test_theme_accent(mode: Option<(String, Option<[u8; 3]>)>) -> TestThemeAccentGuard {
    let previous = std::mem::replace(&mut *TEST_THEME_ACCENT.lock().unwrap(), mode);
    TestThemeAccentGuard(previous)
}

/// Read the KDE global accent (`[General]/AccentColor`) from
/// `~/.config/kdeglobals`. `None` when the file is missing, the key is absent,
/// or it is transparent/malformed — ready-made KDE schemes then keep their own
/// accent.
pub fn detect_kde_global_accent() -> Option<[u8; 3]> {
    #[cfg(test)]
    {
        // Test override: `Some(None)` forces «no global accent» so tests do not
        // depend on the host's kdeglobals.
        let guard = TEST_GLOBAL_ACCENT.lock().unwrap();
        if let Some(inner) = guard.as_ref() {
            return *inner;
        }
    }
    let kdeglobals = paths::home_dir().join(".config").join("kdeglobals");
    if let Ok(text) = std::fs::read_to_string(&kdeglobals) {
        return parse_kde_global_accent(&text);
    }
    None
}

/// Test-only override of [`detect_kde_global_accent`] (process-global, restored
/// by the guard). `set_test_global_accent(None)` forces «no global accent».
#[cfg(test)]
static TEST_GLOBAL_ACCENT: std::sync::Mutex<Option<Option<[u8; 3]>>> = std::sync::Mutex::new(None);

/// Restores the previous [`TEST_GLOBAL_ACCENT`] on drop.
#[cfg(test)]
pub struct TestGlobalAccentGuard(Option<Option<[u8; 3]>>);

#[cfg(test)]
impl Drop for TestGlobalAccentGuard {
    fn drop(&mut self) {
        *TEST_GLOBAL_ACCENT.lock().unwrap() = self.0.take();
    }
}

/// Override the KDE global accent for a test.
#[cfg(test)]
pub fn set_test_global_accent(accent: Option<[u8; 3]>) -> TestGlobalAccentGuard {
    let previous = std::mem::replace(&mut *TEST_GLOBAL_ACCENT.lock().unwrap(), Some(accent));
    TestGlobalAccentGuard(previous)
}

/// Read the system accent color from `~/.config/kdeglobals` (KDE) or the
/// Windows colorization registry value. `None` when nothing readable is found
/// (the UI keeps a fallback color in that case).
pub fn detect_accent_color() -> Option<[u8; 3]> {
    let kdeglobals = paths::home_dir().join(".config").join("kdeglobals");
    if let Ok(text) = std::fs::read_to_string(&kdeglobals) {
        if let Some(rgb) = parse_accent_kdeglobals(&text) {
            return Some(rgb);
        }
    }
    #[cfg(windows)]
    {
        if let Some(rgb) = detect_accent_windows() {
            return Some(rgb);
        }
    }
    None
}

/// Windows: `ColorizationColor` (DWORD `0xAARRGGBB`) from the DWM registry key.
#[cfg(windows)]
fn detect_accent_windows() -> Option<[u8; 3]> {
    for key in [
        r"HKCU\Software\Microsoft\Windows\DWM",
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
    ] {
        let Ok(out) = crate::platform::hidden_command("reg")
            .args(["query", key, "/v", "ColorizationColor"])
            .output()
        else {
            continue;
        };
        let text = String::from_utf8_lossy(&out.stdout);
        let Some(value) = text.split_whitespace().find_map(|tok| {
            tok.strip_prefix("0x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
        }) else {
            continue;
        };
        return Some([
            ((value >> 16) & 0xFF) as u8,
            ((value >> 8) & 0xFF) as u8,
            (value & 0xFF) as u8,
        ]);
    }
    None
}

/// Cached system accent color (25 s TTL — just under the 30 s host theme
/// re-check so the re-check always sees a fresh value, without reading
/// kdeglobals every frame).
pub fn detect_accent_color_cached() -> Option<[u8; 3]> {
    static CACHE: std::sync::Mutex<Option<(std::time::Instant, Option<[u8; 3]>)>> =
        std::sync::Mutex::new(None);
    let now = std::time::Instant::now();
    if let Ok(g) = CACHE.lock() {
        if let Some((at, v)) = &*g {
            if now.duration_since(*at).as_secs() < 25 {
                return *v;
            }
        }
    }
    let v = detect_accent_color();
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((now, v));
    }
    v
}

/// Convenience: does the given path point inside the config dir? (unused helper
/// kept for parity with Python geometry helpers.)
#[allow(dead_code)]
pub fn under_config_dir(p: &Path) -> bool {
    p.starts_with(paths::config_dir())
}

/// Raw JSON object of the config file on disk (`{}` when missing/corrupt).
pub fn read_config_value() -> serde_json::Value {
    std::fs::read_to_string(paths::config_path())
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}))
}

/// Write a merged config object (see [`merge_config_values`]).
pub fn write_config_value(value: &serde_json::Value) -> std::io::Result<()> {
    let path = paths::config_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(value)?;
    std::fs::write(path, text)
}

/// Lost-update-safe merge for [`crate::ui::Context::save_config`].
///
/// Every dialog runs as its own process with its own in-memory copy of the
/// config; a naive whole-struct write lets a stale copy clobber fields
/// another process changed in the meantime (observed: `icon_theme` resetting
/// to dark when a dialog persisted its window geometry). Rule per top-level
/// key: a field this process CHANGED since load wins over the file; a field
/// this process did NOT change takes the file's value (the file is fresher —
/// it was written by whoever changed it). Keys absent from the file keep the
/// local value (first-launch / new keys).
pub fn merge_config_values(
    mem: &serde_json::Value,
    at_load: &serde_json::Value,
    file: &serde_json::Value,
) -> serde_json::Value {
    let mem_obj = mem.as_object();
    let file_obj = file.as_object();
    let at_obj = at_load.as_object();
    let (Some(mem_obj), Some(file_obj), Some(at_obj)) = (mem_obj, file_obj, at_obj) else {
        return mem.clone();
    };
    let mut out = file_obj.clone();
    for (key, mv) in mem_obj {
        let av = at_obj.get(key);
        let changed = av != Some(mv);
        if !changed {
            // Unchanged locally: the file wins when it knows the key.
            if let Some(fv) = file_obj.get(key) {
                out.insert(key.clone(), fv.clone());
            }
            continue;
        }
        out.insert(key.clone(), mv.clone());
    }
    serde_json::Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::main_window::MainPage;

    /// The tray left-click binding was removed (user request 31.12.2026):
    /// the config no longer carries `click_left` (load() drops the legacy
    /// key); the manager's last opened page persists instead, with a serde
    /// default so old config files keep loading.
    #[test]
    fn click_left_gone_and_last_main_target_roundtrips() {
        let cfg = Config::default();
        assert_eq!(cfg.last_main_target, MainTarget::default());
        let legacy = r#"{"service":"basalt","click_left":"window"}"#;
        let back: Config = serde_json::from_str(legacy).unwrap();
        // The unknown legacy key lands in `extra` (load() drops it later).
        assert!(back.extra.contains_key("click_left"));
        assert_eq!(back.last_main_target, MainTarget::default());
        let mut cfg2 = Config::default();
        cfg2.last_main_target = MainTarget::Page(MainPage::Models);
        let json = serde_json::to_string(&cfg2).unwrap();
        let back2: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back2.last_main_target, MainTarget::Page(MainPage::Models));
    }

    #[test]
    fn legacy_logs_page_target_migrates_to_engine_log() {
        let mut obj = match serde_json::from_str::<Value>(
            r#"{"last_main_target":{"Page":"Logs"},"service":"basalt"}"#,
        )
        .unwrap()
        {
            Value::Object(o) => o,
            _ => unreachable!(),
        };
        migrate_legacy_logs_target(&mut obj);
        let cfg: Config = serde_json::from_value(Value::Object(obj)).unwrap();
        assert_eq!(
            cfg.last_main_target,
            MainTarget::Engine(crate::ui::engine_page::EngineTab::Log)
        );
        assert_eq!(cfg.service, "basalt");
        // Other targets are left untouched.
        let mut ok = serde_json::Map::new();
        ok.insert(
            "last_main_target".into(),
            serde_json::json!({"Page": "Models"}),
        );
        migrate_legacy_logs_target(&mut ok);
        assert_eq!(
            ok["last_main_target"],
            serde_json::json!({"Page": "Models"})
        );
    }

    #[test]
    fn defaults_match_python() {
        let cfg = Config::default();
        assert_eq!(cfg.service, "basalt");
        assert_eq!(cfg.launch_mode, LAUNCH_MODE_COMMAND);
        assert_eq!(cfg.hf_owner, "jesdga");
        assert_eq!(cfg.monitor_url, "http://127.0.0.1:8080");
        assert_eq!(cfg.poll_ms, 5000);
        assert_eq!(cfg.log_lines, 150);
        assert_eq!(cfg.seeding_port, 6881);
        assert_eq!(cfg.webseed_port, 8081);
        assert!(cfg.autostart_on_launch);
        assert!(cfg.dht_enabled);
    }

    #[test]
    fn theme_defaults_to_system_and_roundtrips() {
        let cfg = Config::default();
        assert_eq!(cfg.theme, crate::theme::THEME_SYSTEM);
        let mut value = serde_json::to_value(&cfg).unwrap();
        value["theme"] = serde_json::json!(crate::theme::THEME_BASALT_DARK);
        let loaded: Config = serde_json::from_value(value).unwrap();
        assert_eq!(loaded.theme, crate::theme::THEME_BASALT_DARK);

        let old: Config = serde_json::from_str(r#"{"service":"basalt"}"#).unwrap();
        assert_eq!(old.theme, crate::theme::THEME_SYSTEM);
    }

    #[test]
    fn roundtrip_preserves_known_and_extra() {
        let mut cfg = Config::default();
        cfg.service = "myservice".to_string();
        cfg.poll_ms = 1234;
        cfg.extra
            .insert("custom_key".to_string(), serde_json::json!(42));
        cfg.extra
            .insert("nested".to_string(), serde_json::json!({"a": [1, 2]}));

        let text = serde_json::to_string_pretty(&cfg).unwrap();
        // Non-ASCII is not escaped (matches ensure_ascii=False).
        let loaded: Config = serde_json::from_str(&text).unwrap();
        assert_eq!(loaded.service, "myservice");
        assert_eq!(loaded.poll_ms, 1234);
        assert_eq!(loaded.extra.get("custom_key"), Some(&serde_json::json!(42)));
        assert_eq!(
            loaded.extra.get("nested"),
            Some(&serde_json::json!({"a": [1, 2]}))
        );
    }

    #[test]
    fn window_sizes_roundtrip() {
        let mut cfg = Config::default();
        // Size-only entry written by this port and a legacy PyQt X11
        // size+position entry preserved on round-trip.
        cfg.window_sizes
            .insert("Models Manager".to_string(), vec![940, 580]);
        cfg.window_sizes
            .insert("Settings".to_string(), vec![560, 620, 100, 50]);
        let text = serde_json::to_string_pretty(&cfg).unwrap();
        let loaded: Config = serde_json::from_str(&text).unwrap();
        assert_eq!(
            loaded.window_sizes.get("Models Manager"),
            Some(&vec![940u32, 580])
        );
        assert_eq!(
            loaded.window_sizes.get("Settings"),
            Some(&vec![560u32, 620, 100, 50])
        );
    }

    #[test]
    fn stale_engine_version_size_is_stripped_on_load() {
        let mut cfg = Config::default();
        cfg.window_sizes
            .insert("engine_version".to_string(), vec![248, 458]);
        cfg.window_sizes
            .insert("models".to_string(), vec![940, 580]);
        Config::strip_stale_window_sizes(&mut cfg);
        assert!(cfg.window_sizes.get("engine_version").is_none());
        assert_eq!(cfg.window_sizes.get("models"), Some(&vec![940u32, 580]));
    }

    #[test]
    fn merge_semantics_like_python_update() {
        // A file with only some keys: known keys override defaults, others keep
        // defaults, unknown keys land in extra.
        let file_json = serde_json::json!({
            "service": "units",
            "poll_ms": 999,
            "future_key": "keep me",
        });
        let loaded: Config = serde_json::from_value(file_json).unwrap();
        assert_eq!(loaded.service, "units");
        assert_eq!(loaded.poll_ms, 999);
        // Defaults preserved for absent keys.
        assert_eq!(loaded.hf_owner, "jesdga");
        assert_eq!(
            loaded.extra.get("future_key"),
            Some(&serde_json::json!("keep me"))
        );
    }

    #[test]
    fn launch_mode_normalisation() {
        let mut cfg = Config::default();
        cfg.launch_mode = "nonsense".to_string();
        // load() normalises; here we just check the helper logic path.
        assert!(!cfg.launch_mode_is_daemon());
        cfg.launch_mode = LAUNCH_MODE_DAEMON.to_string();
        assert!(cfg.launch_mode_is_daemon());
    }

    #[test]
    fn windows_icon_theme_registry_output_is_parsed() {
        assert_eq!(
            parse_windows_icon_theme_output(
                "\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\n    AppsUseLightTheme    REG_DWORD    0x1\n"
            ),
            Some("light")
        );
        assert_eq!(
            parse_windows_icon_theme_output("    AppsUseLightTheme    REG_DWORD    0x0\n"),
            Some("dark")
        );
        assert_eq!(
            parse_windows_icon_theme_output("The system was denied access."),
            None
        );
        assert_eq!(
            parse_windows_icon_theme_output("AppsUseLightTheme REG_SZ garbage"),
            None
        );
    }

    #[test]
    fn kdeglobals_accent_prefers_selection_background() {
        let text = "[Colors:Selection]\nBackgroundNormal=76,80,137\nDecorationFocus=1,2,3\n\n[General]\nAccentColor=101,106,186\n";
        assert_eq!(parse_accent_kdeglobals(text), Some([76, 80, 137]));
    }

    #[test]
    fn kdeglobals_accent_falls_back_to_general_accent_color() {
        let text =
            "[General]\nAccentColor=101,106,186\n[Colors:Window]\nBackgroundNormal=32,35,38\n";
        assert_eq!(parse_accent_kdeglobals(text), Some([101, 106, 186]));
    }

    #[test]
    fn kdeglobals_accent_missing_or_malformed_is_none() {
        assert_eq!(parse_accent_kdeglobals(""), None);
        assert_eq!(
            parse_accent_kdeglobals("[Colors:Selection]\nBackgroundNormal=300,0,0\n"),
            None
        );
        assert_eq!(
            parse_accent_kdeglobals("[Colors:Selection]\nBackgroundNormal=nope\n"),
            None
        );
    }

    #[test]
    fn merge_config_values_tracks_second_change_after_saved_baseline() {
        let a = serde_json::json!({"icon_theme": "color", "poll_ms": 10});
        // First save: color -> dark.
        let mem1 = serde_json::json!({"icon_theme": "dark", "poll_ms": 10});
        let file1 = merge_config_values(&mem1, &a, &a);
        assert_eq!(file1["icon_theme"], serde_json::json!("dark"));
        // Second save in the same process: dark -> light. The process baseline
        // is now the last saved value (dark), so the new value wins.
        let mem2 = serde_json::json!({"icon_theme": "light", "poll_ms": 10});
        let file2 = merge_config_values(&mem2, &mem1, &file1);
        assert_eq!(file2["icon_theme"], serde_json::json!("light"));
        // Third save changes BACK to the original load-time value. Comparing
        // with the original at_load would call this unchanged and keep light;
        // comparing with the last saved value correctly writes color.
        let file3 = merge_config_values(&a, &mem2, &file2);
        assert_eq!(file3["icon_theme"], serde_json::json!("color"));
        // Unchanged local keys still take a fresher file value.
        let foreign = serde_json::json!({"icon_theme": "color", "poll_ms": 99});
        let mem3 = serde_json::json!({"icon_theme": "color", "poll_ms": 10});
        let file4 = merge_config_values(&mem3, &mem2, &foreign);
        assert_eq!(file4["poll_ms"], serde_json::json!(99));
    }

    #[test]
    fn merge_config_values_stale_writer_keeps_foreign_changes() {
        // Process A loaded the file, then set icon_theme=light and saved.
        let at_load = serde_json::json!({"icon_theme": "dark", "lang": "ru"});
        let a_mem = serde_json::json!({"icon_theme": "light", "lang": "ru"});
        let file = merge_config_values(&a_mem, &at_load, &at_load);
        assert_eq!(file["icon_theme"], serde_json::json!("light"));
        // Process B (still holding the stale copy, icon_theme=dark) changes
        // only lang: its save must keep A's icon_theme.
        let b_mem = serde_json::json!({"icon_theme": "dark", "lang": "en"});
        let merged = merge_config_values(&b_mem, &at_load, &file);
        assert_eq!(merged["icon_theme"], serde_json::json!("light"));
        assert_eq!(merged["lang"], serde_json::json!("en"));
        // A key absent from the file keeps the local value.
        let mem_new = serde_json::json!({"icon_theme": "light", "lang": "en", "fresh": 1});
        let merged2 = merge_config_values(&mem_new, &at_load, &file);
        assert_eq!(merged2["fresh"], serde_json::json!(1));
    }
}
