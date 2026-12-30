//! Engine resolution: locate the basalt config file, read its server/port/host,
//! derive the monitor URL and API key, and list model ids from the engine
//! config. Mirrors `_find_basalt_config_path`, `resolve_monitor_url`,
//! `resolve_api_key` and `_basalt_config_model_ids`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::config::Config;
use crate::paths;
use crate::service;
use crate::sudo::Sudo;
use crate::util::{argv_option, expanduser, split_command_line};

/// ENGINE_DEFAULT_DIR — `/opt/basalt` on Unix, `%ProgramFiles%\basalt` on
/// Windows (delegates to [`crate::platform::engine_default_dir`]).
pub fn engine_default_dir() -> PathBuf {
    crate::platform::engine_default_dir()
}

/// LEGACY_ENGINE_DIRS — `/opt/Basalt`.
pub fn legacy_engine_dirs() -> Vec<PathBuf> {
    vec![PathBuf::from("/opt/Basalt")]
}

/// Resolve the engine config path for the current config, or `None`.
pub fn find_basalt_config_path(cfg: &Config, argv: &[String], work_dir: Option<&Path>) -> Option<PathBuf> {
    let configured = cfg.basalt_config.trim();
    if !configured.is_empty() {
        let explicit = expanduser(configured);
        if explicit.is_file() {
            return Some(explicit);
        }
    }
    let raw_config = argv_option(argv, "--config");
    let mut candidates: Vec<PathBuf> = Vec::new();

    if !raw_config.is_empty() {
        let expanded = expanduser(&raw_config);
        if expanded.is_absolute() {
            candidates.push(expanded);
        } else {
            let mut bases: Vec<PathBuf> = Vec::new();
            if let Some(wd) = work_dir {
                bases.push(wd.to_path_buf());
            }
            bases.push(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            if let Some(first) = argv.first() {
                let exe = expanduser(first);
                if exe.is_absolute() {
                    if let Some(p) = exe.parent() {
                        bases.push(p.to_path_buf());
                        if let Some(gp) = p.parent() {
                            bases.push(gp.to_path_buf());
                        }
                    }
                }
            }
            for base in bases {
                candidates.push(base.join(&expanded));
            }
        }
    } else {
        let mut roots: Vec<PathBuf> = Vec::new();
        if let Some(wd) = work_dir {
            roots.push(wd.to_path_buf());
        }
        if let Some(first) = argv.first() {
            let exe = expanduser(first);
            if exe.is_absolute() {
                if let Some(p) = exe.parent() {
                    if let Some(gp) = p.parent() {
                        roots.push(gp.to_path_buf());
                    }
                    roots.push(p.to_path_buf());
                }
            }
        }
        let svc = if cfg.service.trim().is_empty() {
            paths::DEFAULT_SERVICE
        } else {
            cfg.service.trim()
        };
        roots.push(paths::engine_home_dir());
        roots.push(PathBuf::from(format!("/opt/{svc}")));
        roots.extend(legacy_engine_dirs());
        roots.push(engine_default_dir());
        roots.push(paths::home_dir().join(".config").join(svc));
        roots.push(paths::home_dir().join(".config").join("basalt"));

        for root in roots {
            candidates.push(root.join("config").join("basalt_config.json"));
            candidates.push(root.join("basalt_config.json"));
            candidates.push(root.join("config.json"));
        }
    }

    let mut seen = std::collections::HashSet::new();
    for candidate in candidates {
        let key = candidate.to_string_lossy().to_string();
        if !seen.insert(key) {
            continue;
        }
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Read a basalt config JSON file into a map (empty on any error).
pub fn read_basalt_config_file(path: Option<&Path>) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();
    let Some(path) = path else { return out };
    if let Ok(raw) = std::fs::read_to_string(path) {
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw) {
            out = obj;
        }
    }
    out
}

/// Resolve (config map, config path) for the current setup.
pub fn resolve_basalt_config(cfg: &Config, sudo: &Sudo) -> (serde_json::Map<String, Value>, Option<PathBuf>) {
    let (argv, work_dir) = service::service_argv_and_dir(cfg, sudo);
    let path = find_basalt_config_path(cfg, &argv, work_dir.as_deref());
    (read_basalt_config_file(path.as_deref()), path)
}

/// Engine config path: the `basalt_config` setting wins, otherwise auto-detection.
/// Mirrors `resolve_basalt_config_path`.
pub fn resolve_basalt_config_path(cfg: &Config, sudo: &Sudo) -> Option<PathBuf> {
    let configured = cfg.basalt_config.trim();
    if !configured.is_empty() {
        return Some(crate::util::expanduser(configured));
    }
    let (argv, work_dir) = service::service_argv_and_dir(cfg, sudo);
    find_basalt_config_path(cfg, &argv, work_dir.as_deref())
}

/// Whether the engine config has at least one model. `None` — could not check
/// (no config file / unreadable / unparseable). Mirrors `_engine_config_has_models`.
pub fn engine_config_has_models(cfg: &Config, sudo: &Sudo) -> Option<bool> {
    let cfg_file = resolve_basalt_config_path(cfg, sudo)?;
    if !cfg_file.is_file() {
        return None;
    }
    let (raw, err) = sudo.read_text_file(&cfg_file);
    if !err.is_empty() && raw.trim().is_empty() {
        return None;
    }
    let data: Value = serde_json::from_str(&raw).ok()?;
    let obj = data.as_object()?;
    if let Some(Value::Array(models)) = obj.get("models") {
        for item in models {
            let value = match item {
                Value::Object(o) => o.get("model").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                other => other.as_str().unwrap_or("").to_string(),
            };
            if !value.trim().is_empty() {
                return Some(true);
            }
        }
        return Some(false);
    }
    if let Some(Value::String(s)) = obj.get("models") {
        if !s.trim().is_empty() {
            return Some(true);
        }
    }
    if let Some(Value::String(s)) = obj.get("model") {
        if !s.trim().is_empty() {
            return Some(true);
        }
    }
    Some(false)
}

/// Derive the monitor URL from the engine config / argv, else the configured
/// fallback. Mirrors `resolve_monitor_url`.
pub fn resolve_monitor_url(cfg: &Config, sudo: &Sudo) -> String {
    let fallback = {
        let m = cfg.monitor_url.trim();
        if m.is_empty() {
            paths::DEFAULT_MONITOR_URL
        } else {
            m
        }
    }
    .to_string();

    let (argv, work_dir) = service::service_argv_and_dir(cfg, sudo);
    let path = find_basalt_config_path(cfg, &argv, work_dir.as_deref());
    let data = read_basalt_config_file(path.as_deref());
    let server = data.get("server").and_then(|v| v.as_object());

    let port_str = {
        let from_argv = argv_option(&argv, "--port");
        if !from_argv.is_empty() {
            from_argv
        } else if let Some(srv) = server {
            num_str(srv.get("port")).or_else(|| num_str(data.get("port"))).unwrap_or_default()
        } else {
            num_str(data.get("port")).unwrap_or_default()
        }
    };
    let Ok(port) = port_str.trim().parse::<u16>() else {
        return fallback;
    };
    if port == 0 {
        return fallback;
    }

    let host_raw = {
        let from_argv = argv_option(&argv, "--host");
        if !from_argv.is_empty() {
            from_argv
        } else if let Some(srv) = server {
            srv.get("host").and_then(|v| v.as_str()).unwrap_or("").to_string()
        } else {
            String::new()
        }
    };
    let host = {
        let h = host_raw.trim();
        if h.is_empty() || matches!(h, "0.0.0.0" | "*" | "::" | "[::]") {
            "127.0.0.1".to_string()
        } else if h.contains(':') && !h.starts_with('[') {
            format!("[{h}]")
        } else {
            h.to_string()
        }
    };
    format!("http://{host}:{port}")
}

/// Resolve just the engine server port (argv `--port`, else config), if valid.
pub fn resolve_monitor_port(cfg: &Config, sudo: &Sudo) -> Option<u16> {
    let (argv, work_dir) = service::service_argv_and_dir(cfg, sudo);
    let path = find_basalt_config_path(cfg, &argv, work_dir.as_deref());
    let data = read_basalt_config_file(path.as_deref());
    let server = data.get("server").and_then(|v| v.as_object());
    let port_str = {
        let from_argv = argv_option(&argv, "--port");
        if !from_argv.is_empty() {
            from_argv
        } else if let Some(srv) = server {
            num_str(srv.get("port")).or_else(|| num_str(data.get("port"))).unwrap_or_default()
        } else {
            num_str(data.get("port")).unwrap_or_default()
        }
    };
    port_str.trim().parse::<u16>().ok().filter(|p| *p > 0)
}

fn num_str(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

/// Resolve the engine API key (launch command, argv, or key file).
pub fn resolve_api_key(cfg: &Config, sudo: &Sudo) -> String {
    let key = launch_command_api_key(cfg);
    if !key.is_empty() {
        return key;
    }
    let (argv, work_dir) = service::service_argv_and_dir(cfg, sudo);
    let key = argv_option(&argv, "--api-key");
    if !key.is_empty() {
        return key;
    }
    let key_file = argv_option(&argv, "--api-key-file");
    if key_file.is_empty() {
        return String::new();
    }
    let mut path = expanduser(&key_file);
    if !path.is_absolute() {
        if let Some(wd) = &work_dir {
            path = wd.join(path);
        }
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return String::new();
    };
    text.lines().map(|l| l.trim()).find(|l| !l.is_empty()).unwrap_or("").to_string()
}

fn launch_command_api_key(cfg: &Config) -> String {
    let command = cfg.launch_command.trim();
    if command.is_empty() {
        return String::new();
    }
    let argv = split_command_line(command);
    for (i, arg) in argv.iter().enumerate() {
        if arg == "--api-key" && i + 1 < argv.len() {
            return argv[i + 1].clone();
        }
        if let Some(rest) = arg.strip_prefix("--api-key=") {
            return rest.to_string();
        }
        let mut key_file = String::new();
        if arg == "--api-key-file" && i + 1 < argv.len() {
            key_file = argv[i + 1].clone();
        } else if let Some(rest) = arg.strip_prefix("--api-key-file=") {
            key_file = rest.to_string();
        }
        if !key_file.is_empty() {
            let Ok(text) = std::fs::read_to_string(expanduser(&key_file)) else {
                return String::new();
            };
            return text.lines().map(|l| l.trim()).find(|l| !l.is_empty()).unwrap_or("").to_string();
        }
    }
    String::new()
}

/// Map of model file name -> alias from the engine config's `models` list.
pub fn basalt_config_model_ids(cfg: &Config, sudo: &Sudo) -> std::collections::HashMap<String, String> {
    let (data, _) = resolve_basalt_config(cfg, sudo);
    let mut mapping = std::collections::HashMap::new();
    let Some(Value::Array(models)) = data.get("models") else {
        return mapping;
    };
    for entry in models {
        let Some(obj) = entry.as_object() else { continue };
        let model_path = obj.get("model").and_then(|v| v.as_str()).unwrap_or("").trim();
        if model_path.is_empty() {
            continue;
        }
        let cleaned = model_path.replace('\\', "/");
        let cleaned = cleaned.trim_end_matches('/');
        let name = cleaned.rsplit('/').next().unwrap_or("").to_string();
        if name.is_empty() {
            continue;
        }
        let alias = obj.get("alias").and_then(|v| v.as_str()).unwrap_or(&name).to_string();
        mapping.insert(name, alias);
    }
    mapping
}

/// Aliases of the models in the engine config, **in config order** (the
/// startup-model picker needs "first in config" to be deterministic, unlike
/// the HashMap returned by `basalt_config_model_ids`).
pub fn basalt_config_model_aliases(cfg: &Config, sudo: &Sudo) -> Vec<String> {
    let (data, _) = resolve_basalt_config(cfg, sudo);
    let mut out = Vec::new();
    let Some(Value::Array(models)) = data.get("models") else {
        return out;
    };
    for entry in models {
        let Some(obj) = entry.as_object() else { continue };
        let model_path = obj.get("model").and_then(|v| v.as_str()).unwrap_or("").trim();
        if model_path.is_empty() {
            continue;
        }
        let cleaned = model_path.replace('\\', "/");
        let cleaned = cleaned.trim_end_matches('/');
        let name = cleaned.rsplit('/').next().unwrap_or("").to_string();
        if name.is_empty() {
            continue;
        }
        let alias = obj.get("alias").and_then(|v| v.as_str()).unwrap_or(&name).to_string();
        out.push(alias);
    }
    out
}

/// Server model states that mean the model is loaded into engine memory
/// (original `ENGINE_LOADED_STATES`).
pub const ENGINE_LOADED_STATES: [&str; 3] = ["loaded", "ready", "running"];

/// Normalize a server-reported model state (original `_norm_server_state`):
/// strip, lowercase, hyphens to underscores. `None`/empty → `""`.
pub fn normalize_server_state(value: &str) -> String {
    value.trim().to_lowercase().replace('-', "_")
}

/// Whether a server state means the model is loaded/ready/running.
pub fn is_loaded_server_state(value: &str) -> bool {
    let norm = normalize_server_state(value);
    ENGINE_LOADED_STATES.contains(&norm.as_str())
}

/// Python truthy string coercion used by `_on_loaded_models`: empty/null/false/0
/// become `""`, booleans become `"True"`, numbers their decimal text.
fn server_state_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::Bool(false)) => String::new(),
        Some(Value::Bool(true)) => "True".to_string(),
        Some(Value::Number(n)) => {
            if n.as_f64() == Some(0.0) {
                String::new()
            } else {
                n.to_string()
            }
        }
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

/// One row of `/v1/models` with the facts the Overview model strip shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerModelRow {
    pub id: String,
    /// Raw status text (`loaded`, `unloaded`, `loading`, …).
    pub status: String,
    /// Context length (`context_length`, falling back to `meta.n_ctx`).
    pub context_length: Option<i64>,
    /// Card count (`basalt.gpus`).
    pub gpus: Option<i64>,
    /// The model accepts image inputs (`architecture.input_modalities`).
    pub image: bool,
    /// The model accepts video inputs (`architecture.input_modalities` or
    /// `basalt.video`).
    pub video: bool,
}

fn positive_i64(value: Option<&Value>) -> Option<i64> {
    let n = match value? {
        Value::Number(v) => v
            .as_i64()
            .or_else(|| v.as_f64().map(|f| f as i64))?,
        Value::String(s) => s.trim().parse::<i64>().ok()?,
        _ => return None,
    };
    (n > 0).then_some(n)
}

/// Parse `/v1/models` into structured rows in server order. Prefers the
/// `data` list and falls back to `models`; empty ids are skipped. `status`
/// may be an object with `value` or a scalar.
pub fn parse_server_models(payload: &Value) -> Vec<ServerModelRow> {
    let mut out = Vec::new();
    let rows = payload
        .get("data")
        .and_then(|v| v.as_array())
        .or_else(|| payload.get("models").and_then(|v| v.as_array()));
    for row in rows.into_iter().flatten() {
        let Some(obj) = row.as_object() else { continue };
        let id = server_state_text(obj.get("id"));
        if id.is_empty() {
            continue;
        }
        let status = match obj.get("status") {
            Some(Value::Object(o)) => server_state_text(o.get("value")),
            Some(v) => server_state_text(Some(v)),
            None => String::new(),
        };
        let context_length = positive_i64(obj.get("context_length")).or_else(|| {
            positive_i64(obj.get("meta").and_then(|m| m.get("n_ctx")))
        });
        let basalt = obj.get("basalt");
        let gpus = positive_i64(basalt.and_then(|b| b.get("gpus")));
        let mut image = false;
        let mut video = basalt
            .and_then(|b| b.get("video"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if let Some(mods) = obj
            .get("architecture")
            .and_then(|a| a.get("input_modalities"))
            .and_then(|m| m.as_array())
        {
            for m in mods {
                match m.as_str().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
                    Some("image") => image = true,
                    Some("video") => video = true,
                    _ => {}
                }
            }
        }
        out.push(ServerModelRow {
            id,
            status,
            context_length,
            gpus,
            image,
            video,
        });
    }
    out
}

/// OpenAI-style context length for the compact model menu: `1048576 → 1M`,
/// `524288 → 512k`, small values stay literal.
pub fn format_context_length(n: i64) -> String {
    if n >= 1_048_576 {
        let m = n as f64 / 1_048_576.0;
        if (m - m.round()).abs() < 0.05 {
            format!("{:.0}M", m)
        } else {
            format!("{:.1}M", m)
        }
    } else if n >= 1024 {
        format!("{}k", ((n as f64) / 1024.0).round() as i64)
    } else {
        n.to_string()
    }
}

/// Parse `/v1/models` into `model_id -> raw status string` (original
/// `_on_loaded_models`): prefer the `data` list, fall back to `models`; each
/// row's `status` may be an object with `value` or a scalar. Empty ids skipped.
pub fn parse_server_model_states(payload: &Value) -> HashMap<String, String> {
    parse_server_models(payload)
        .into_iter()
        .map(|m| (m.id, m.status))
        .collect()
}

/// Pick the model to load at startup (mirrors `_pick_autostart_model_id`):
/// `want == "none"` → nothing; `want` is a configured alias → that alias;
/// otherwise (empty = "first in config", or a stale value) → the first alias,
/// or nothing when the config has no models.
pub fn pick_autostart_model_id(want: &str, aliases: &[String]) -> String {
    let want = want.trim();
    if want == "none" {
        return String::new();
    }
    if !want.is_empty() && aliases.iter().any(|a| a == want) {
        return want.to_string();
    }
    aliases.first().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_model_state_parse_and_normalize() {
        use serde_json::json;
        let payload = json!({
            "data": [
                {"id": "qwen", "status": {"value": "Loaded"}},
                {"id": "llama", "status": "ready"},
                {"id": "gemma", "status": "loading-model"},
                {"id": "", "status": "running"},
                {"id": "bad", "status": false},
                {"id": "num", "status": 2},
                17
            ]
        });
        let states = parse_server_model_states(&payload);
        assert_eq!(states.len(), 5);
        assert_eq!(states.get("qwen").map(String::as_str), Some("Loaded"));
        assert_eq!(states.get("llama").map(String::as_str), Some("ready"));
        assert_eq!(states.get("gemma").map(String::as_str), Some("loading-model"));
        assert_eq!(states.get("bad").map(String::as_str), Some(""));
        assert_eq!(states.get("num").map(String::as_str), Some("2"));
        assert!(is_loaded_server_state(" Loaded "));
        assert!(is_loaded_server_state("READY"));
        assert!(is_loaded_server_state("running"));
        assert!(!is_loaded_server_state("loading"));
        assert_eq!(normalize_server_state(" Loading-Now "), "loading_now");

        // `models` fallback when `data` is not a list.
        let fallback = json!({
            "data": {},
            "models": [{"id": "a", "status": "running"}]
        });
        let st = parse_server_model_states(&fallback);
        assert_eq!(st.get("a").map(String::as_str), Some("running"));
        assert!(parse_server_model_states(&json!("nope")).is_empty());
    }

    #[test]
    fn server_models_parse_context_gpus_and_modalities() {
        use serde_json::json;
        let payload = json!({
            "data": [
                {
                    "id": "DeepSeek-V4.1-Flash-1214-iq1",
                    "status": {"value": "loaded"},
                    "context_length": 1048576,
                    "architecture": {"input_modalities": ["text", "image", "video"]},
                    "basalt": {"gpus": 1, "video": false}
                },
                {
                    "id": "Qwen-32B",
                    "status": "unloaded",
                    "meta": {"n_ctx": 524288},
                    "architecture": {"input_modalities": ["text", "image"]},
                    "basalt": {"gpus": 2, "video": true}
                },
                {"id": "plain", "status": {"value": "loading"}}
            ]
        });
        let rows = parse_server_models(&payload);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].id, "DeepSeek-V4.1-Flash-1214-iq1");
        assert_eq!(rows[0].status, "loaded");
        assert_eq!(rows[0].context_length, Some(1_048_576));
        assert_eq!(rows[0].gpus, Some(1));
        assert!(rows[0].image && rows[0].video);
        assert_eq!(rows[1].context_length, Some(524_288));
        assert_eq!(rows[1].gpus, Some(2));
        assert!(rows[1].image && rows[1].video);
        assert_eq!(rows[2].context_length, None);
        assert_eq!(rows[2].gpus, None);
        assert!(!rows[2].image && !rows[2].video);
        assert_eq!(format_context_length(1_048_576), "1M");
        assert_eq!(format_context_length(1_572_864), "1.5M");
        assert_eq!(format_context_length(524_288), "512k");
        assert_eq!(format_context_length(8192), "8k");
        assert_eq!(format_context_length(512), "512");
    }

    #[test]
    fn pick_autostart_model_id_logic() {
        let aliases = vec!["first".to_string(), "second".to_string()];
        // "none" → load nothing.
        assert_eq!(pick_autostart_model_id("none", &aliases), "");
        // A configured alias → itself.
        assert_eq!(pick_autostart_model_id("second", &aliases), "second");
        // Empty ("first in config") → the first alias.
        assert_eq!(pick_autostart_model_id("", &aliases), "first");
        // A stale alias (no longer in the config) → the first alias.
        assert_eq!(pick_autostart_model_id("gone", &aliases), "first");
        // No models configured → nothing.
        assert_eq!(pick_autostart_model_id("", &[]), "");
        assert_eq!(pick_autostart_model_id("first", &[]), "");
    }
}
