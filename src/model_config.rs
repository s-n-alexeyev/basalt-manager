//! Model registration into the engine config: alias suggestion and
//! add/update of a `models` entry. Mirrors `suggest_model_alias`,
//! `_model_file_stem`, `_model_pack_base`, `_model_entry_defaults`,
//! `_find_target_config_file` and `register_model_in_config`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::{Map, Value};

use crate::config::Config;
use crate::paths;
use crate::sudo::Sudo;

const MODEL_FILE_SUFFIXES: &[&str] = &[
    ".basalt", ".gguf", ".ggml", ".safetensors", ".bin", ".model", ".updr",
];

const MODEL_NAME_NOISE_TOKENS: &[&str] = &[
    "nvfp4", "mxfp4", "fp8only", "ud", "fn", "it", "instruct", "chat", "base", "sft",
    "slim", "official", "gguf", "ggml", "unquantized", "original", "safetensors", "nohypo",
];

/// Filename without a known model-file suffix.
fn model_file_stem(name: &str) -> String {
    let lowered = name.to_lowercase();
    for suffix in MODEL_FILE_SUFFIXES {
        if lowered.ends_with(suffix) {
            return name[..name.len() - suffix.len()].to_string();
        }
    }
    name.to_string()
}

/// Base name of a multi-part pack file (DeepSeek-X-01.basalt -> DeepSeek-X);
/// "" when the name carries no -NN part suffix.
fn model_pack_base(name: &str) -> String {
    let re = Regex::new(r"^(.+)-(\d{2})\.basalt$").unwrap();
    match re.captures(name) {
        Some(c) => c[1].to_string(),
        None => String::new(),
    }
}

/// Part number encoded in a multi-part pack filename (`-NN.basalt`), 0 for a
/// plain file (original `_model_pack_part_num`).
pub fn model_pack_part_num(name: &str) -> u32 {
    let re = Regex::new(r"^(.+)-(\d{2})\.basalt$").unwrap();
    re.captures(name)
        .and_then(|c| c.get(2))
        .and_then(|g| g.as_str().parse::<u32>().ok())
        .unwrap_or(0)
}

fn split_tokens(stem: &str) -> Vec<String> {
    let re = Regex::new(r"[- ]+").unwrap();
    re.split(stem).filter(|t| !t.is_empty()).map(|s| s.to_string()).collect()
}

/// Build a clean alias in the style used in the engine config:
/// `Qwen3.8-FN-UD-IQ3_XXS.basalt` -> `Qwen3.8-iq3`. Drops the part suffix for
/// multi-part packs, extracts a quant token, filters noise tokens, de-dups.
pub fn suggest_model_alias(model_path: &Path, existing_aliases: &[String]) -> String {
    let name = model_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut stem = model_file_stem(&name);
    let base = model_pack_base(&name);
    if !base.is_empty() {
        stem = base;
    }
    let tokens = split_tokens(&stem);

    let quant_re =
        Regex::new(r"(?i)^(?P<pre>iq|dq|nq|qq|hqq|q|mx|nf|fp|f)(?P<num>\d+)(?P<sub>[a-z0-9_]*)$").unwrap();
    let mut quant = String::new();
    let mut quant_idx = -1isize;
    for idx in (0..tokens.len()).rev() {
        if let Some(caps) = quant_re.captures(&tokens[idx]) {
            let pre = caps["pre"].to_lowercase();
            let num = &caps["num"];
            let sub = caps["sub"].trim_matches('_').to_lowercase();
            if matches!(pre.as_str(), "mx" | "nf" | "fp" | "f") {
                quant = format!("{}{}", pre.to_uppercase(), num);
            } else {
                quant = format!("{}{}", pre, num);
                if sub.starts_with('k') {
                    quant.push_str(&sub.replace('_', ""));
                }
            }
            quant_idx = idx as isize;
            break;
        }
    }

    let name_tokens: Vec<String> = tokens
        .iter()
        .enumerate()
        .filter(|(idx, tok)| {
            *idx as isize != quant_idx && !MODEL_NAME_NOISE_TOKENS.contains(&tok.to_lowercase().as_str())
        })
        .map(|(_, tok)| tok.clone())
        .collect();

    let mut parts = name_tokens;
    if !quant.is_empty() {
        parts.push(quant);
    }
    let mut alias = if parts.is_empty() {
        model_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        parts.join("-")
    };

    let mut taken: HashSet<String> = existing_aliases
        .iter()
        .map(|a| a.trim().to_lowercase())
        .filter(|a| !a.is_empty())
        .collect();
    if taken.contains(&alias.to_lowercase()) {
        taken.insert(alias.to_lowercase());
        let mut counter = 2u32;
        while taken.contains(&format!("{}-{}", alias, counter).to_lowercase()) {
            counter += 1;
        }
        alias = format!("{}-{}", alias, counter);
    }
    alias
}

/// Candidate engine-config files when none is configured/resolved.
pub fn find_target_config_file(models_dir: &Path, service: &str) -> PathBuf {
    let parent = models_dir.parent().unwrap_or(models_dir);
    let candidates = vec![
        paths::engine_default_config(),
        models_dir.join("config.json"),
        models_dir.join("config").join("config.json"),
        parent.join("config.json"),
        parent.join("config").join("config.json"),
        PathBuf::from(format!("/opt/{service}/config.json")),
        PathBuf::from(format!("/opt/{service}/config/config.json")),
        PathBuf::from("/opt/Basalt/config.json"),
        PathBuf::from("/opt/basalt/config.json"),
        paths::home_dir().join(".config").join(service).join("config.json"),
        paths::home_dir().join(".config").join("basalt").join("config.json"),
    ];
    for c in &candidates {
        if c.is_file() {
            return c.clone();
        }
    }
    let roots = vec![
        models_dir.to_path_buf(),
        parent.to_path_buf(),
        PathBuf::from(format!("/opt/{service}")),
        PathBuf::from("/opt/Basalt"),
        paths::engine_home_dir(),
    ];
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        for ext in [".toml", ".yaml", ".yml", ".ini", ".conf", ".env"] {
            for name in [format!("config{ext}"), format!("settings{ext}"), ".env".to_string()] {
                let p = root.join(&name);
                if p.is_file() {
                    return p;
                }
            }
        }
    }
    models_dir.join("config.json")
}

/// Fields for a new entry, copied from a similar already-tuned entry (family
/// match by alias, else the last entry). Mirrors `_model_entry_defaults`
/// (the hardware-suggested path is handled by the caller via `entry_defaults`).
pub fn model_entry_defaults(entries: &[Map<String, Value>], alias: &str) -> Map<String, Value> {
    if entries.is_empty() {
        return Map::new();
    }
    let alias_l = alias.to_lowercase();
    let family = match alias_l.rsplit_once('-') {
        Some((head, _)) => head.to_string(),
        None => alias_l.clone(),
    };
    let mut chosen: Option<&Map<String, Value>> = None;
    if !family.is_empty() {
        for entry in entries {
            let entry_alias = entry.get("alias").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
            if entry_alias == family || entry_alias.starts_with(&format!("{family}-")) {
                chosen = Some(entry);
            }
        }
    }
    let chosen: &Map<String, Value> = chosen.unwrap_or(&entries[entries.len() - 1]);
    let mut out = Map::new();
    for (k, v) in chosen {
        if k != "alias" && k != "model" {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

fn json_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

/// Add or update a model entry in the engine config. Returns
/// (config path, alias). Mirrors `register_model_in_config`.
pub fn register_model_in_config(
    model_path: &Path,
    models_dir: &Path,
    service: &str,
    cfg: &Config,
    alias: &str,
    sudo: &Sudo,
    entry_defaults: Option<&Map<String, Value>>,
) -> Result<(String, String), String> {
    let mut cfg_file = crate::engine::resolve_basalt_config_path(cfg, sudo);
    let needs_fallback = match &cfg_file {
        Some(p) => !p.is_file(),
        None => true,
    };
    if needs_fallback {
        cfg_file = Some(find_target_config_file(models_dir, service));
    }
    let cfg_file = cfg_file.ok_or_else(|| "could not resolve engine config file".to_string())?;
    if let Some(parent) = cfg_file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let model_str = model_path.to_string_lossy().into_owned();
    let file_name = model_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    let is_json = cfg_file
        .extension()
        .map(|e| e.eq_ignore_ascii_case("json"))
        .unwrap_or(false);

    let final_alias: String;
    let text: String;

    if is_json {
        let (raw, _) = sudo.read_text_file(&cfg_file);
        let mut data: Map<String, Value> = if raw.trim().is_empty() {
            Map::new()
        } else {
            serde_json::from_str::<Value>(&raw)
                .ok()
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default()
        };
        let models_value = data.get("models").cloned();
        match models_value {
            Some(Value::Array(list)) => {
                let entries: Vec<Map<String, Value>> =
                    list.iter().filter_map(|e| e.as_object().cloned()).collect();
                if !entries.is_empty() || entry_defaults.is_some() {
                    let existing: Vec<String> = entries
                        .iter()
                        .filter_map(|e| e.get("alias").and_then(|v| v.as_str()).map(str::to_string))
                        .collect();
                    let fa = if alias.trim().is_empty() {
                        suggest_model_alias(model_path, &existing)
                    } else {
                        alias.trim().to_string()
                    };
                    let defaults = entry_defaults
                        .cloned()
                        .unwrap_or_else(|| model_entry_defaults(&entries, &fa));
                    let mut new_list: Vec<Value> = Vec::new();
                    let mut found = false;
                    for e in list.iter() {
                        let is_target = e
                            .get("model")
                            .and_then(|v| v.as_str())
                            .map(|s| s.trim() == model_str)
                            .unwrap_or(false);
                        if is_target {
                            let mut obj = e.as_object().cloned().unwrap_or_default();
                            obj.insert("alias".into(), Value::from(fa.clone()));
                            obj.insert("model".into(), Value::from(model_str.clone()));
                            for (k, v) in &defaults {
                                obj.entry(k.clone()).or_insert_with(|| v.clone());
                            }
                            new_list.push(Value::Object(obj));
                            found = true;
                        } else {
                            new_list.push(e.clone());
                        }
                    }
                    if !found {
                        let mut obj = Map::new();
                        obj.insert("alias".into(), Value::from(fa.clone()));
                        obj.insert("model".into(), Value::from(model_str.clone()));
                        for (k, v) in &defaults {
                            obj.insert(k.clone(), v.clone());
                        }
                        new_list.push(Value::Object(obj));
                    }
                    data.insert("models".into(), Value::Array(new_list));
                    final_alias = fa;
                } else {
                    let mut new_list = list.clone();
                    if !new_list.iter().any(|e| e.as_str() == Some(model_str.as_str())) {
                        new_list.push(Value::from(model_str.clone()));
                    }
                    data.insert("models".into(), Value::Array(new_list));
                    final_alias = file_name.clone();
                }
            }
            _ => {
                let fa = if alias.trim().is_empty() {
                    suggest_model_alias(model_path, &[])
                } else {
                    alias.trim().to_string()
                };
                let defaults = entry_defaults.cloned().unwrap_or_default();
                let mut obj = Map::new();
                obj.insert("alias".into(), Value::from(fa.clone()));
                obj.insert("model".into(), Value::from(model_str.clone()));
                for (k, v) in &defaults {
                    obj.insert(k.clone(), v.clone());
                }
                data.insert("models".into(), Value::Array(vec![Value::Object(obj)]));
                final_alias = fa;
            }
        }
        if data.contains_key("model") {
            data.insert("model".into(), Value::from(model_str.clone()));
        }
        let mut t = serde_json::to_string_pretty(&Value::Object(data)).map_err(|e| e.to_string())?;
        t.push('\n');
        text = t;
    } else {
        // Non-JSON config: update/append the `model` line.
        let (raw, _) = sudo.read_text_file(&cfg_file);
        let mut lines: Vec<String> = raw.lines().map(|l| l.to_string()).collect();
        let re = Regex::new(r"(?i)^\s*model(?:_path)?\s*[:=]").unwrap();
        let mut updated = false;
        for line in lines.iter_mut() {
            if re.is_match(line) {
                let before_colon = line.split(':').next().unwrap_or("");
                let sep = if line.contains(':') && !before_colon.contains('=') {
                    ":"
                } else {
                    "="
                };
                *line = if sep == ":" {
                    format!("model: {}", json_string(&model_str))
                } else {
                    format!("model={}", json_string(&model_str))
                };
                updated = true;
                break;
            }
        }
        if !updated {
            lines.push(format!("model={}", json_string(&model_str)));
        }
        let joined = lines.join("\n");
        let mut t = joined.trim_start_matches('\n').to_string();
        t.push('\n');
        text = t;
        final_alias = if alias.trim().is_empty() {
            file_name.clone()
        } else {
            alias.trim().to_string()
        };
    }

    let err = sudo.write_text_file_if_changed(&cfg_file, &text);
    if !err.is_empty() {
        return Err(err);
    }
    Ok((cfg_file.to_string_lossy().into_owned(), final_alias))
}

/// Apply an edited model entry (the Overview «Model settings» tab) to the
/// engine config text: locate the entry by the original alias/model path,
/// refuse when the file changed or matches ambiguous entries (same rule as
/// basalt-desktop `model_settings::merge`), merge the draft keys into it —
/// `null` removes the key, everything else replaces it — and serialize the
/// config back (insertion order preserved by `preserve_order`).
pub fn apply_model_entry_change(
    source: &str,
    original: &Map<String, Value>,
    draft: &Map<String, Value>,
) -> Result<String, String> {
    let parsed: Value = serde_json::from_str(source)
        .map_err(|e| format!("The config could not be read: {e}"))?;
    let mut root = parsed
        .as_object()
        .cloned()
        .ok_or_else(|| "The config could not be read.".to_string())?;
    let alias = original
        .get("alias")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let path = original
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if alias.trim().is_empty() && path.trim().is_empty() {
        return Err("The model entry needs an alias.".to_string());
    }
    let models = root
        .get_mut("models")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| "The config has no models list.".to_string())?;
    let alias_idxs: Vec<usize> = models
        .iter()
        .enumerate()
        .filter(|(_, v)| {
            !alias.trim().is_empty()
                && v.get("alias")
                    .and_then(|x| x.as_str())
                    .map(|x| x.trim() == alias.trim())
                    .unwrap_or(false)
        })
        .map(|(i, _)| i)
        .collect();
    let path_idxs: Vec<usize> = models
        .iter()
        .enumerate()
        .filter(|(_, v)| {
            !path.trim().is_empty()
                && v.get("model")
                    .and_then(|x| x.as_str())
                    .map(|x| x.trim() == path.trim())
                    .unwrap_or(false)
        })
        .map(|(i, _)| i)
        .collect();
    // Desktop parity (`model_settings::merge`): an entry matches when its
    // alias equals the original alias OR its file path equals the original
    // path; the union must name exactly one entry.
    let mut matches: Vec<usize> = alias_idxs
        .iter()
        .chain(path_idxs.iter())
        .copied()
        .collect();
    matches.sort_unstable();
    matches.dedup();
    if matches.is_empty() {
        return Err("The model entry changed. Reopen settings before saving.".to_string());
    }
    if matches.len() > 1 {
        if alias_idxs.len() == 1 && path_idxs.len() == 1 && alias_idxs[0] != path_idxs[0] {
            return Err(format!(
                "The alias “{alias}” and the model file match different entries. Check the config."
            ));
        }
        return Err("Several entries match this model. Edit the config to choose one.".to_string());
    }
    let idx = matches[0];
    let dest = models[idx]
        .as_object_mut()
        .ok_or_else(|| "The model entry is not an object.".to_string())?;
    for (k, v) in draft {
        if v.is_null() {
            dest.remove(k);
        } else {
            dest.insert(k.clone(), v.clone());
        }
    }
    let mut text =
        serde_json::to_string_pretty(&Value::Object(root)).map_err(|e| e.to_string())?;
    text.push('\n');
    Ok(text)
}

/// Remove a model's entries from the engine config. Returns the number of
/// removed entries. Mirrors `remove_model_from_config`.
pub fn remove_model_from_config(
    cfg_file: &Path,
    model_path: &Path,
    sudo: &Sudo,
) -> Result<usize, String> {
    let (raw, _) = sudo.read_text_file(cfg_file);
    if raw.trim().is_empty() {
        return Ok(0);
    }
    let mut data: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let Some(obj) = data.as_object_mut() else {
        return Ok(0);
    };
    let target = model_path.to_string_lossy().into_owned();
    let resolved = std::fs::canonicalize(model_path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| target.clone());
    let model_name = model_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    let same = |value: Option<&Value>| -> bool {
        let v = value.and_then(|x| x.as_str()).unwrap_or("").trim();
        if v.is_empty() {
            return false;
        }
        if v == target {
            return true;
        }
        let cand = crate::util::expanduser(v);
        if cand.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default() != model_name {
            return false;
        }
        if !cand.is_absolute() || cand.parent() == model_path.parent() {
            return true;
        }
        std::fs::canonicalize(&cand)
            .map(|p| p.to_string_lossy() == resolved)
            .unwrap_or(false)
    };

    let mut removed = 0;
    if let Some(Value::Array(models)) = obj.get("models").cloned() {
        let count = models.len();
        let kept: Vec<Value> = models
            .into_iter()
            .filter(|e| {
                let m = match e {
                    Value::Object(o) => o.get("model").cloned(),
                    other => Some(other.clone()),
                };
                !same(m.as_ref())
            })
            .collect();
        removed = count.saturating_sub(kept.len());
        if removed > 0 {
            obj.insert("models".into(), Value::Array(kept));
        }
    }
    if let Some(Value::String(single)) = obj.get("model").cloned() {
        if same(Some(&Value::String(single.clone()))) {
            obj.remove("model");
            removed += 1;
        }
    }

    if removed > 0 {
        let mut text = serde_json::to_string_pretty(&Value::Object(obj.clone()))
            .map_err(|e| e.to_string())?;
        text.push('\n');
        let err = sudo.write_text_file_if_changed(cfg_file, &text);
        if !err.is_empty() {
            return Err(err);
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alias_strips_noise_and_extracts_quant() {
        // Qwen3.8-FN-UD-IQ3_XXS.basalt -> Qwen3.8-iq3 (FN/UD are noise, IQ3 -> iq3).
        let p = Path::new("Qwen3.8-FN-UD-IQ3_XXS.basalt");
        assert_eq!(suggest_model_alias(p, &[]), "Qwen3.8-iq3");
    }

    #[test]
    fn alias_drops_pack_part_suffix() {
        // DeepSeek-X-01.basalt -> DeepSeek-X
        let p = Path::new("DeepSeek-X-01.basalt");
        assert_eq!(suggest_model_alias(p, &[]), "DeepSeek-X");
    }

    #[test]
    fn alias_quant_token() {
        // Q4_0 -> pre=q, num=4, sub=_0 (not 'k'-prefixed, dropped) -> "q4".
        let q = Path::new("Llama-Q4_0.basalt");
        assert_eq!(suggest_model_alias(q, &[]), "Llama-q4");
        // Q4_K_M -> sub=_k_m -> "km" (k-prefixed, appended) -> "q4km".
        let k = Path::new("Mistral-Q4_K_M.basalt");
        assert_eq!(suggest_model_alias(k, &[]), "Mistral-q4km");
    }

    #[test]
    fn alias_dedups() {
        let p = Path::new("Model-A.basalt");
        let existing = vec!["Model-A".to_string()];
        assert_eq!(suggest_model_alias(p, &existing), "Model-A-2");
    }

    #[test]
    fn entry_defaults_copies_family() {
        let mut e1 = Map::new();
        e1.insert("alias".into(), Value::from("Qwen-7b"));
        e1.insert("model".into(), Value::from("/x/qwen.basalt"));
        e1.insert("kv".into(), Value::from("int8"));
        e1.insert("max-context".into(), Value::from(65536));
        let mut e2 = Map::new();
        e2.insert("alias".into(), Value::from("Other"));
        e2.insert("model".into(), Value::from("/x/o.basalt"));
        e2.insert("kv".into(), Value::from("fp8"));
        let entries = vec![e1, e2];
        // Family "qwen" matches e1.
        let d = model_entry_defaults(&entries, "Qwen-14b");
        assert_eq!(d.get("kv"), Some(&Value::from("int8")));
        assert_eq!(d.get("max-context"), Some(&Value::from(65536)));
        assert!(d.get("alias").is_none());
        assert!(d.get("model").is_none());
    }

    #[test]
    fn apply_model_entry_change_replaces_and_removes_keys_and_preserves_the_rest() {
        let source = r#"{
  "engine": {"prompt-cache": 5},
  "models": [
    {"alias": "A", "model": "/m/a.basalt", "kv": "nvfp4", "max-context": 1048576, "vision": "dynamic", "custom": 7},
    {"alias": "B", "model": "/m/b.basalt", "kv": "int8"}
  ]
}"#;
        let parsed: Value = serde_json::from_str(source).unwrap();
        let original = parsed["models"][0].as_object().unwrap().clone();
        let mut draft = original.clone();
        draft.insert("kv".into(), Value::from("fp16"));
        draft.insert("max-context".into(), Value::Null);
        draft.insert("kv-pool".into(), Value::from("full"));
        let out = apply_model_entry_change(source, &original, &draft).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let a = v["models"][0].as_object().unwrap();
        assert_eq!(a.get("kv"), Some(&Value::from("fp16")));
        assert!(a.get("max-context").is_none(), "null removes the key");
        assert_eq!(a.get("kv-pool"), Some(&Value::from("full")));
        assert_eq!(a.get("custom"), Some(&Value::from(7)), "untouched keys stay");
        assert_eq!(v["engine"]["prompt-cache"], 5);
        assert_eq!(v["models"][1]["alias"], "B");
    }

    #[test]
    fn apply_model_entry_change_refuses_a_changed_entry() {
        let source = r#"{"models":[{"alias":"A","model":"/m/a.basalt","kv":"nvfp4"}]}"#;
        let original = serde_json::from_str::<Value>(source).unwrap()["models"][0]
            .as_object()
            .unwrap()
            .clone();
        // The file entry was renamed (alias and file path both changed): it
        // no longer matches anything and the stale editor refuses to save.
        let mut changed = original.clone();
        changed.insert("alias".into(), Value::from("Renamed"));
        changed.insert("model".into(), Value::from("/m/renamed.basalt"));
        let draft = changed.clone();
        assert_eq!(
            apply_model_entry_change(source, &changed, &draft)
                .unwrap_err()
                .contains("changed"),
            true
        );
        // Original duplicated: ambiguity refused.
        let dup = r#"{"models":[{"alias":"A","model":"/m/a.basalt"},{"alias":"A","model":"/m/c.basalt"}]}"#;
        assert!(apply_model_entry_change(dup, &original, &original)
            .unwrap_err()
            .contains("Several entries"));
        // Alias and model path match different entries: refused.
        let mismatch = r#"{"models":[{"alias":"A","model":"/m/x.basalt"},{"alias":"B","model":"/m/a.basalt"}]}"#;
        assert!(apply_model_entry_change(mismatch, &original, &original)
            .unwrap_err()
            .contains("different entries"));
    }

    #[test]
    fn entry_defaults_falls_back_to_last() {
        let mut e1 = Map::new();
        e1.insert("alias".into(), Value::from("Alpha"));
        e1.insert("kv".into(), Value::from("int8"));
        let entries = vec![e1];
        let d = model_entry_defaults(&entries, "Zeta-9b");
        assert_eq!(d.get("kv"), Some(&Value::from("int8")));
    }
}
