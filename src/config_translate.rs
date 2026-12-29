//! Engine-config editor helpers: on-hover key help (English table), token
//! detection in the JSON editor, value facts from a model pack, and the three
//! translation providers (Google Translate / MyMemory / local engine model).
//! Mirrors the corresponding Python helper functions.

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Value};


pub const GOOGLE_TRANSLATE_URL: &str = "https://translate.googleapis.com/translate_a/single";
pub const MYMEMORY_TRANSLATE_URL: &str = "https://api.mymemory.translated.net/get";

pub const CONFIG_KEY_HELP_KEYS: [&str; 17] = [
    "alias",
    "model",
    "max-context",
    "kv",
    "vision",
    "gpu",
    "gpu-mode",
    "vram-reserve-mib",
    "ram-reserve-mib",
    "prompt-cache",
    "resident-experts",
    "resident-budget-gib",
    "spec",
    "suffix-draft",
    "route-prior",
    "route-tail-skip",
    "port",
];

/// Help text for an editor-hover key: the curated table first (richer,
/// model-aware), then the parsed `basalt --help` descriptions so EVERY key
/// gets a tooltip — not just the hardcoded 17 (user complaint 29.12.2026:
/// «тултип появляется не для всех значений… нет ple-io»). `keys` is the
/// `parse_cli_help` result (key without dashes → description).
pub fn hover_help_desc(keys: &[(String, String)], key: &str) -> Option<String> {
    config_key_help(key)
        .map(|s| s.to_string())
        .or_else(|| {
            keys.iter()
                .find(|(k, _)| k == key)
                .map(|(_, d)| d.clone())
        })
}

/// `_CONFIG_KEY_HELP`: help text shown in the editor hover bubble.
pub fn config_key_help(key: &str) -> Option<&'static str> {
    Some(match key {
        "alias" => "Model name the engine serves under in the API (the \"model\" field of chat requests).",
        "model" => "Path to the model pack file on disk.",
        "max-context" => "Maximum context length in tokens for this model. Engine default: 8192. The engine refuses values the model does not support; every model has its own maximum context.",
        "kv" => "KV cache quantization type (key-value attention cache). A wrong value for the architecture stops the engine start.",
        "vision" => "Vision input mode; \"dynamic\" enables the vision encoder only for requests with images.",
        "gpu" => "Comma-separated GPU indices the model may use, e.g. \"0\" or \"0,1\".",
        "gpu-mode" => "How the listed GPUs cooperate: \"peer\" enables direct P2P access between them.",
        "vram-reserve-mib" => "VRAM reserved for the engine's overhead, in MiB.",
        "ram-reserve-mib" => "System RAM reserved for the engine's overhead, in MiB.",
        "prompt-cache" => "Number of prompt prefixes kept in cache.",
        "resident-experts" => "Keep MoE expert weights resident in memory instead of streaming them from disk.",
        "resident-budget-gib" => "RAM budget for resident MoE experts, in GiB.",
        "spec" => "Size of the speculative-decoding verification window in tokens; 0 or 1 turns speculation off. Engine default depends on the model's drafter (8 for MTP, 6 for DSpark).",
        "suffix-draft" => "Prompt-lookup drafting: fill a window from an earlier repeat of at least N tokens; 0 leaves only the drafter. Engine default: 3.",
        "route-prior" => "MoE routing prior: adds a bonus (LAMBDA) to the router scores of the experts held in memory, so fewer experts are read from disk. true uses the model's default bonus. Changes the output.",
        "route-tail-skip" => "Skips the experts that no GPU holds when they rank low (R or worse) in every window entry. true uses the default rank. Changes the output.",
        "port" => "Server port the engine listens on.",
        _ => return None,
    })
}

/// English name of a UI language code (`_LANG_EN_NAMES`).
pub fn lang_english_name(code: &str) -> String {
    match code {
        "ar" => "Arabic".to_string(),
        "be" => "Belarusian".to_string(),
        "de" => "German".to_string(),
        "en" => "English".to_string(),
        "es" => "Spanish".to_string(),
        "fr" => "French".to_string(),
        "it" => "Italian".to_string(),
        "ja" => "Japanese".to_string(),
        "kk" => "Kazakh".to_string(),
        "ko" => "Korean".to_string(),
        "pl" => "Polish".to_string(),
        "pt" => "Portuguese".to_string(),
        "ru" => "Russian".to_string(),
        "tr" => "Turkish".to_string(),
        "uk" => "Ukrainian".to_string(),
        "zh" => "Chinese".to_string(),
        other => other.to_string(),
    }
}

/// System + user messages sent to the local engine for model translation
/// (`build_engine_tr_messages`).
pub fn build_engine_tr_messages(key: &str, text: &str, lang: &str) -> Vec<Value> {
    let mut system = format!(
        "You translate descriptions of command-line options of a local LLM inference engine (Basalt) into {}.",
        lang_english_name(lang)
    );
    if !key.is_empty() {
        system.push_str(&format!(" The option being described is --{key}."));
    }
    system.push_str(
        " Rules: output only the translated text, no commentary; keep option names, flag identifiers and code identifiers exactly as in the source; use established technical terminology of the target language for LLM inference; in this domain \"KV\" means the key-value attention cache (never kilovolt, voltage or electrical power), \"state\" means the KV-cache or model state (never a political state), \"prompt cache\" means a cache of prompt prefixes; render \"(default N)\" idiomatically.",
    );
    vec![
        json!({"role": "system", "content": system}),
        json!({"role": "user", "content": text}),
    ]
}

/// Parse Google Translate `translate_a/single?dt=t` JSON: first element is a
/// list of rows; concatenate `row[0]` strings from each list row.
pub fn parse_google_translate_json(raw: &str) -> String {
    let Ok(data) = serde_json::from_str::<Value>(raw) else {
        return String::new();
    };
    let Some(rows) = data.get(0).and_then(|v| v.as_array()) else {
        return String::new();
    };
    let mut out = String::new();
    for row in rows {
        if let Some(arr) = row.as_array() {
            if let Some(first) = arr.first().and_then(|v| v.as_str()) {
                out.push_str(first);
            }
        }
    }
    out
}

/// Parse MyMemory response JSON.
pub fn parse_mymemory_json(raw: &str) -> String {
    let Ok(data) = serde_json::from_str::<Value>(raw) else {
        return String::new();
    };
    let status = data.get("responseStatus");
    // Python `data.get("responseStatus") != 200`: numeric 200/200.0 only.
    let ok = match status {
        Some(Value::Number(n)) => n.as_f64() == Some(200.0),
        _ => false,
    };
    if !ok {
        return String::new();
    }
    data.get("responseData")
        .and_then(|v| v.get("translatedText"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Parse engine chat-completion JSON (`choices[0].message.content`).
pub fn parse_chat_completion_json(raw: &str) -> String {
    let Ok(data) = serde_json::from_str::<Value>(raw) else {
        return String::new();
    };
    data.get("choices")
        .and_then(|v| v.get(0))
        .and_then(|v| v.get("message"))
        .and_then(|v| v.get("content"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn key_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#""([A-Za-z0-9_-]+)"\s*:\s*"#).unwrap())
}

fn value_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#""(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?|true|false|null"#).unwrap())
}

/// `_editor_hover_token(line, col)`: `(key, value)` when the cursor is on a
/// value under a key; `(key, "")` on the key itself; otherwise None.
/// `col` is a byte column into `line`.
pub fn editor_hover_token(line: &str, col: usize) -> Option<(String, String)> {
    let mut key: Option<String> = None;
    for m in key_re().find_iter(line) {
        if m.end() <= col {
            if let Some(c) = key_re().captures(&line[m.start()..m.end()]) {
                key = c.get(1).map(|g| g.as_str().to_string());
            }
        } else {
            break;
        }
    }
    for m in value_re().find_iter(line) {
        if m.start() <= col && col < m.end() {
            let tok = m.as_str();
            if tok.starts_with('"') {
                if line.as_bytes().get(m.end()) == Some(&b':') {
                    return Some((tok[1..tok.len() - 1].to_string(), String::new()));
                }
                return key.map(|k| (k, tok[1..tok.len() - 1].to_string()));
            }
            return key.map(|k| (k, tok.to_string()));
        }
    }
    None
}

/// `_editor_entry_model(lines, block_no)`: path from the `model` of the
/// nearest model entry above `block_no` (up to the entry boundary).
pub fn editor_entry_model(lines: &[String], block_no: usize) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let model_re = {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new(r#""model"\s*:\s*"((?:[^"\\]|\\.)*)""#).unwrap())
    };
    let mut i = block_no.min(lines.len() - 1) as isize;
    while i >= 0 {
        let s = lines[i as usize].trim();
        if s.is_empty() {
            i -= 1;
            continue;
        }
        if let Some(first) = s.chars().next() {
            if matches!(first, '{' | '}' | '[' | ']') {
                break;
            }
        }
        if let Some(c) = model_re.captures(&lines[i as usize]) {
            if let Some(g) = c.get(1) {
                let raw_value = format!("\"{}\"", g.as_str());
                if let Ok(Value::String(parsed)) = serde_json::from_str::<Value>(&raw_value) {
                    return parsed;
                }
                return g.as_str().to_string();
            }
        }
        i -= 1;
    }
    // Fallback: configs written with alphabetically sorted keys put `model`
    // BELOW keys like `kv`/`max-context`; scan down to the entry close brace
    // so the hover facts still resolve for such entries.
    let mut j = (block_no + 1).min(lines.len());
    while j < lines.len() {
        let s = lines[j].trim();
        if s.is_empty() {
            j += 1;
            continue;
        }
        if let Some(first) = s.chars().next() {
            if matches!(first, '{' | '}' | '[' | ']') {
                break;
            }
        }
        if let Some(c) = model_re.captures(&lines[j]) {
            if let Some(g) = c.get(1) {
                let raw_value = format!("\"{}\"", g.as_str());
                if let Ok(Value::String(parsed)) = serde_json::from_str::<Value>(&raw_value) {
                    return parsed;
                }
                return g.as_str().to_string();
            }
        }
        j += 1;
    }
    String::new()
}

/// Model facts for the hover bubble (`config_value_facts`): architecture and
/// context length read from the pack metadata, plus whether the pack carries
/// an n-gram (PLE/engram) table (the `per_layer_token_embd.weight` tensor).
#[derive(Debug, Clone, Default)]
pub struct ValueFacts {
    pub arch: String,
    pub context: u32,
    pub ple_present: bool,
}

/// Read the model facts for a pack path (None when unreadable/absent).
pub fn pack_value_facts(path: &Path) -> Option<ValueFacts> {
    if path.as_os_str().is_empty() || !path.is_file() {
        return None;
    }
    let meta = crate::gguf::read_basalt_pack_meta(path);
    let summary = crate::gguf::gguf_summary(&meta);
    if !summary.arch.is_empty() || summary.context > 0 {
        Some(ValueFacts {
            arch: summary.arch,
            context: summary.context,
            ple_present: meta.ple_tensor_type.is_some(),
        })
    } else {
        None
    }
}

/// Value-specific explanation for the hover bubble: what the hovered VALUE
/// of an enumerated key means (user request 29.12.2026: «все переводились
/// значения»). Locale-catalog text (deterministic translation, appended
/// after the machine-translated key description). `None` for keys/values
/// without a documented per-value semantics, or when hovering the key
/// itself (empty value).
pub fn config_value_help(key: &str, value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    let text = match (key, value) {
        ("ple-io", "ram") => crate::i18n::tr_f(
            "Value {value}: the whole n-gram table is locked in RAM at start (mmap); its rows are read from memory.",
            &[("value", value)],
        ),
        ("ple-io", "direct") => crate::i18n::tr_f(
            "Value {value}: the table's rows are read from the SSD on demand (4 KiB reads); the table stays out of RAM. Default mode.",
            &[("value", value)],
        ),
        ("vision", "dynamic") => crate::i18n::tr_f(
            "Value {value}: the vision encoder runs only for requests with images.",
            &[("value", value)],
        ),
        ("vision", "off") => crate::i18n::tr_f(
            "Value {value}: image input is disabled.",
            &[("value", value)],
        ),
        ("kv-pool", "full") => crate::i18n::tr_f(
            "Value {value}: the KV pool is preallocated in full at start.",
            &[("value", value)],
        ),
        ("gpu-mode", "peer") => crate::i18n::tr_f(
            "Value {value}: the listed GPUs exchange data directly (P2P).",
            &[("value", value)],
        ),
        ("gpu-mode", "split") => crate::i18n::tr_f(
            "Value {value}: the model is split between the GPUs.",
            &[("value", value)],
        ),
        _ => return None,
    };
    Some(text)
}

/// `config_value_facts`: facts about the model for the hover bubble. `value`
/// is the hovered value (empty when the key itself is hovered) — some facts
/// judge it (e.g. whether the kv format is allowed for this model).
pub fn config_value_facts(key: &str, value: &str, facts: Option<&ValueFacts>) -> Vec<String> {
    let mut out = Vec::new();
    let facts = match facts {
        Some(f) => f,
        None => return out,
    };
    let arch = facts.arch.as_str();
    if key == "max-context" && facts.context > 0 {
        out.push(crate::i18n::tr_f(
            "Model max context: {n} tokens",
            &[("n", &facts.context.to_string())],
        ));
    }
    if key == "kv" && crate::gguf::arch_known(arch) {
        let vals = crate::gguf::arch_kv_options(arch).join(", ");
        out.push(crate::i18n::tr_f(
            "Allowed kv values for this model: {values}",
            &[("values", &vals)],
        ));
        if !value.is_empty() {
            let allowed = crate::gguf::arch_kv_options(arch)
                .iter()
                .any(|v| v == value);
            out.push(if allowed {
                crate::i18n::tr_f(
                    "Value {value} is supported by this model's architecture.",
                    &[("value", value)],
                )
            } else {
                crate::i18n::tr_f(
                    "Value {value} is not supported by this model's architecture; the engine will not start.",
                    &[("value", value)],
                )
            });
        }
    }
    if key == "vision" && !arch.is_empty() {
        out.push(if crate::gguf::arch_vision_supported(arch) {
            crate::i18n::tr("Vision is supported by this model's architecture.")
        } else {
            crate::i18n::tr("Vision is not supported by this model's architecture.")
        });
    }
    if matches!(key, "gpu" | "gpu-mode") && !arch.is_empty() {
        out.push(if crate::gguf::arch_peer_supported(arch) {
            crate::i18n::tr("Peer GPU mode is supported by this model's architecture.")
        } else {
            crate::i18n::tr("Peer GPU mode is not supported by this model's architecture.")
        });
    }
    if key == "ple-io" {
        // The n-gram (PLE/engram) table tensor decides whether the mode has
        // any effect at all (models without the table never read it).
        out.push(if facts.ple_present {
            crate::i18n::tr("This model has an n-gram (PLE) table.")
        } else {
            crate::i18n::tr("This model has no n-gram (PLE) table.")
        });
    }
    out
}

/// Providers with a per-request query limit: MyMemory answers
/// `403 QUERY LENGTH LIMIT EXCEEDED. MAX ALLOWED QUERY : 500 CHARS`, and
/// long Google requests get throttled. Hover-translation of long help
/// blocks (user hit 26.12.2026: «почему этот длинный фрагмент текста при
/// наведении через гугул не переводится, хотя более короткие фрагменты
/// переводятся») therefore goes through chunks of at most this size.
pub const TR_CHUNK_MAX: usize = 450;

/// Split `text` into segments of at most `max` chars for the translation
/// providers with a per-request limit. Newlines are the preferred cut
/// points (each segment keeps its terminating `'\n'`), an over-long line is
/// split greedily at spaces, an over-long single word is hard-cut at a char
/// boundary. Concatenating the chunks restores `text` exactly. Pure layout
/// helper (unit-tested).
pub fn split_translation_chunks(text: &str, max: usize) -> Vec<String> {
    let mut chunks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for line in text.split_inclusive('\n') {
        if !cur.is_empty() && cur.chars().count() + line.chars().count() > max {
            chunks.push(std::mem::take(&mut cur));
        }
        if line.chars().count() > max {
            // Greedy word split inside the over-long line.
            let mut wcur = String::new();
            for word in line.split_inclusive(' ') {
                if !wcur.is_empty() && wcur.chars().count() + word.chars().count() > max {
                    chunks.push(std::mem::take(&mut wcur));
                }
                let mut w = word;
                while w.chars().count() > max {
                    let idx = w
                        .char_indices()
                        .nth(max)
                        .map(|(i, _)| i)
                        .unwrap_or(w.len());
                    chunks.push(w[..idx].to_string());
                    w = &w[idx..];
                }
                wcur.push_str(w);
            }
            if !wcur.is_empty() {
                chunks.push(wcur);
            }
            continue;
        }
        cur.push_str(line);
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

/// Fetch Google Translate (`fetch_google_translation`), 6 s timeout.
pub async fn fetch_google_translation(text: &str, lang: &str) -> Option<String> {
    // Google's translate endpoint rejects HTTP/2 requests from this client
    // with 429 Too Many Requests; HTTP/1.1 returns 200 with the same query.
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .http1_only()
        .build()
        .ok()?;
    let resp = client
        .get(GOOGLE_TRANSLATE_URL)
        .query(&[
            ("client", "gtx".to_string()),
            ("sl", "auto".to_string()),
            ("tl", lang.to_string()),
            ("dt", "t".to_string()),
            ("q", text.to_string()),
        ])
        .send()
        .await
        .ok()?;
    if resp.status() != reqwest::StatusCode::OK {
        return None;
    }
    let raw = resp.text().await.ok()?;
    let translated = parse_google_translate_json(&raw);
    if translated.is_empty() {
        None
    } else {
        Some(translated)
    }
}

/// Fetch MyMemory (`fetch_mymemory_translation`), 6 s timeout.
/// Google-then-MyMemory (or the reverse) fallback: Google rate-limits/blocks
/// some clients (429) while MyMemory stays up, and vice versa, so a single
/// provider outage used to leave the hover bubble empty. Returns the first
/// non-empty translation of the requested primary provider or the other one.
pub async fn fetch_translation_with_fallback(
    text: &str,
    lang: &str,
    primary: &str,
) -> Option<String> {
    if text.chars().count() <= TR_CHUNK_MAX {
        return fetch_one_provider(text, lang, primary).await;
    }
    // Long text: a provider that rejects the whole query (MyMemory's 500-char
    // limit) or throttles long requests still translates short chunks —
    // translate chunk by chunk and concatenate.
    let chunks = split_translation_chunks(text, TR_CHUNK_MAX);
    let mut out = String::new();
    for chunk in &chunks {
        out.push_str(&fetch_one_provider(chunk, lang, primary).await?);
    }
    Some(out)
}

/// Primary provider first, the other one as fallback (single request).
async fn fetch_one_provider(text: &str, lang: &str, primary: &str) -> Option<String> {
    if primary == "mymemory" {
        match fetch_mymemory_translation(text, lang).await {
            Some(t) => Some(t),
            None => fetch_google_translation(text, lang).await,
        }
    } else {
        match fetch_google_translation(text, lang).await {
            Some(t) => Some(t),
            None => fetch_mymemory_translation(text, lang).await,
        }
    }
}

pub async fn fetch_mymemory_translation(text: &str, lang: &str) -> Option<String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .build()
        .ok()?;
    let resp = client
        .get(MYMEMORY_TRANSLATE_URL)
        .query(&[
            ("q", text.to_string()),
            ("langpair", format!("en|{lang}")),
        ])
        .send()
        .await
        .ok()?;
    if resp.status() != reqwest::StatusCode::OK {
        return None;
    }
    let raw = resp.text().await.ok()?;
    let translated = parse_mymemory_json(&raw);
    if translated.is_empty() {
        None
    } else {
        Some(translated)
    }
}

/// Fetch a translation from the local engine chat endpoint
/// (`fetch_engine_translation`), 30 s timeout.
pub async fn fetch_engine_translation(
    url: &str,
    api_key: &str,
    model_id: &str,
    text: &str,
    lang: &str,
    key: &str,
) -> Option<String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .ok()?;
    let endpoint = format!("{}/v1/chat/completions", url.trim_end_matches('/'));
    let body = json!({
        "model": model_id,
        "stream": false,
        "messages": build_engine_tr_messages(key, text, lang),
    });
    let mut req = client.post(endpoint).json(&body);
    if !api_key.is_empty() {
        req = req.header("Authorization", format!("Bearer {api_key}"));
    }
    let resp = req.send().await.ok()?;
    if resp.status() != reqwest::StatusCode::OK {
        return None;
    }
    let raw = resp.text().await.ok()?;
    let translated = parse_chat_completion_json(&raw);
    if translated.is_empty() {
        None
    } else {
        Some(translated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_key_help_covers_17_keys() {
        assert_eq!(CONFIG_KEY_HELP_KEYS.len(), 17);
        for k in CONFIG_KEY_HELP_KEYS {
            assert!(config_key_help(k).is_some(), "missing help for {k}");
        }
    }

    #[test]
    fn hover_help_falls_back_to_parsed_cli_help_for_every_key() {
        // Parsed `basalt --help` descriptions (keys without dashes).
        let keys: Vec<(String, String)> = vec![
            ("ple-io".into(), "n-gram table reads.".into()),
            ("kv-pool".into(), "KV pool mode.".into()),
            ("kv".into(), "--kv help text.".into()),
        ];
        // A key OUTSIDE the curated 17 (ple-io) still gets a tooltip from --help.
        let ple = hover_help_desc(&keys, "ple-io");
        assert_eq!(ple.as_deref(), Some("n-gram table reads."));
        // Curated table wins for keys present in both (richer model-aware text).
        let kv = hover_help_desc(&keys, "kv");
        assert_eq!(kv.as_deref(), config_key_help("kv"));
        assert_ne!(kv.as_deref(), Some("--kv help text."));
        // Unknown key with no --help entry → no tooltip source.
        assert!(hover_help_desc(&keys, "no-such-key").is_none());
    }

    #[test]
    fn ple_tensor_detected_from_pack_meta() {
        // The n-gram (PLE/engram) table tensor `per_layer_token_embd.weight`
        // decides the `ple-io` hover facts (user hit 29.12.2026: «"ple-io":
        // "ram" в редакторе не переводится»). Synthetic meta JSON — the same
        // shape the real packs carry.
        let with = serde_json::json!({
            "tensors": [
                {"name": "token_embd.weight", "dst_type": "BF16"},
                {"name": "per_layer_token_embd.weight", "dst_type": "IQ4_NL"}
            ]
        });
        assert_eq!(
            crate::gguf::ple_tensor_type_from_meta(with.as_object().unwrap()).as_deref(),
            Some("IQ4_NL")
        );
        let without = serde_json::json!({
            "tensors": [{"name": "token_embd.weight", "dst_type": "BF16"}]
        });
        assert_eq!(
            crate::gguf::ple_tensor_type_from_meta(without.as_object().unwrap()),
            None
        );
        let no_array = serde_json::json!({"name": "x"});
        assert_eq!(
            crate::gguf::ple_tensor_type_from_meta(no_array.as_object().unwrap()),
            None
        );
    }

    #[test]
    fn value_help_explains_enumerated_values() {
        // User request 29.12.2026: «все переводились значения» — every
        // documented enumerated value gets its own explanation line (locale
        // catalog; the base language falls back to the English key).
        let _guard = crate::ui::lang_test_guard();
        let ram = config_value_help("ple-io", "ram").expect("ple-io ram");
        assert!(ram.contains("ram"), "{ram}");
        let direct = config_value_help("ple-io", "direct").expect("ple-io direct");
        assert!(direct.contains("direct"), "{direct}");
        assert_ne!(ram, direct, "the two modes must read differently");
        // Hovering the KEY itself (empty value) → no value line.
        assert!(config_value_help("ple-io", "").is_none());
        // Unknown keys/values → None.
        assert!(config_value_help("no-such-key", "x").is_none());
        assert!(config_value_help("ple-io", "turbo").is_none());
        // The other documented enums.
        assert!(config_value_help("vision", "dynamic").is_some());
        assert!(config_value_help("vision", "off").is_some());
        assert!(config_value_help("kv-pool", "full").is_some());
        assert!(config_value_help("gpu-mode", "peer").is_some());
        assert!(config_value_help("gpu-mode", "split").is_some());
    }

    #[test]
    fn value_facts_judge_values_and_ple_presence() {
        // Model-specific supplemental data for the hovered value (user
        // request 29.12.2026: «подсвечивались дополнительные данные для
        // модели»). Base language → English key text.
        let _guard = crate::ui::lang_test_guard();
        let with_ple = ValueFacts {
            arch: "deepseek41".to_string(),
            context: 0,
            ple_present: true,
        };
        let without_ple = ValueFacts {
            arch: "deepseek41".to_string(),
            context: 0,
            ple_present: false,
        };
        // ple-io: the table's presence decides whether the mode has effect.
        let with = config_value_facts("ple-io", "ram", Some(&with_ple));
        let without = config_value_facts("ple-io", "ram", Some(&without_ple));
        assert_eq!(with.len(), 1);
        assert_eq!(without.len(), 1);
        assert_ne!(with[0], without[0], "presence must change the fact");
        // The key itself (empty value) also gets the presence fact.
        assert_eq!(config_value_facts("ple-io", "", Some(&with_ple)).len(), 1);
        // kv: the hovered value is judged against the arch's allowed list.
        let ok = config_value_facts("kv", "fp8", Some(&with_ple));
        assert!(
            ok.iter().any(|s| s.contains("fp8") && s.contains("supported")),
            "{ok:?}"
        );
        let bad = config_value_facts("kv", "int8", Some(&with_ple));
        assert!(
            bad.iter().any(|s| s.contains("int8") && s.contains("not supported")),
            "{bad:?}"
        );
        // Empty value (key hover) → no verdict line, only the allowed list.
        let key_only = config_value_facts("kv", "", Some(&with_ple));
        assert_eq!(key_only.len(), 1, "{key_only:?}");
        // No facts at all → nothing.
        assert!(config_value_facts("ple-io", "ram", None).is_empty());
    }

    #[test]
    fn split_translation_chunks_keeps_concat_and_bounds() {
        // Multi-line help block (the long --kv description shape): chunks
        // stay within the limit and concatenate back to the original.
        let text = "line one\nline two\n".repeat(30);
        for max in [100usize, TR_CHUNK_MAX] {
            let chunks = split_translation_chunks(&text, max);
            assert!(
                chunks.iter().all(|c| c.chars().count() <= max),
                "chunk over limit at max {max}"
            );
            assert_eq!(chunks.concat(), text, "concat must restore text");
        }
        // Short text stays a single chunk.
        assert_eq!(
            split_translation_chunks("hello", TR_CHUNK_MAX),
            vec!["hello".to_string()]
        );
        // Over-long single word: hard-cut at char boundaries.
        let word = "x".repeat(1000);
        let chunks = split_translation_chunks(&word, TR_CHUNK_MAX);
        assert_eq!(chunks.concat(), word);
        assert!(chunks.iter().all(|c| c.chars().count() <= TR_CHUNK_MAX));
        // Over-long single line: greedy word split.
        let line: String = (0..60).map(|i| format!("word{i} ")).collect();
        let chunks = split_translation_chunks(&line, 100);
        assert_eq!(chunks.concat(), line);
        assert!(chunks.iter().all(|c| c.chars().count() <= 100));
    }

    #[test]
    fn max_context_fact_uses_max_wording() {
        // User request 22.12.2026: the value is the model's MAXIMUM context.
        let facts = ValueFacts {
            arch: "qwen".to_string(),
            context: 8192,
            ple_present: false,
        };
        let out = config_value_facts("max-context", "", Some(&facts));
        assert_eq!(out.len(), 1);
        assert!(out[0].contains("8192"));
        // The embedded catalogs must carry the renamed key and no longer the
        // old one (language-independent check on the raw JSON).
        for lang in ["Russian", "Ukrainian", "Belarusian", "Kazakh", "Polish", "German", "French", "Italian", "Spanish", "Portuguese", "Turkish", "Japanese", "Chinese", "Korean", "Arabic"] {
            let raw = match lang {
                "Russian" => include_str!("../locales/Russian.json"),
                "Ukrainian" => include_str!("../locales/Ukrainian.json"),
                "Belarusian" => include_str!("../locales/Belarusian.json"),
                "Kazakh" => include_str!("../locales/Kazakh.json"),
                "Polish" => include_str!("../locales/Polish.json"),
                "German" => include_str!("../locales/German.json"),
                "French" => include_str!("../locales/French.json"),
                "Italian" => include_str!("../locales/Italian.json"),
                "Spanish" => include_str!("../locales/Spanish.json"),
                "Portuguese" => include_str!("../locales/Portuguese.json"),
                "Turkish" => include_str!("../locales/Turkish.json"),
                "Japanese" => include_str!("../locales/Japanese.json"),
                "Chinese" => include_str!("../locales/Chinese.json"),
                "Korean" => include_str!("../locales/Korean.json"),
                _ => include_str!("../locales/Arabic.json"),
            };
            assert!(raw.contains("Model max context: {n} tokens"), "{lang} missing renamed key");
            assert!(raw.contains("Model max context: {ctx} tokens"), "{lang} missing renamed ctx key");
            assert!(!raw.contains("\"Model context: {n} tokens\""), "{lang} still has old key");
            assert!(!raw.contains("\"Model context: {ctx} tokens\""), "{lang} still has old ctx key");
        }
    }

    #[test]
    fn parses_provider_responses() {
        assert_eq!(
            parse_google_translate_json(r#"[[["Hello "],["world!"]]]"#),
            "Hello world!"
        );
        assert_eq!(
            parse_mymemory_json(r#"{"responseStatus":200,"responseData":{"translatedText":"  Привет  "}}"#),
            "Привет"
        );
        assert_eq!(
            parse_chat_completion_json(r#"{"choices":[{"message":{"content":"  Ответ  "}}]}"#),
            "Ответ"
        );
    }

    #[test]
    fn editor_hover_token_like_original() {
        let line = r#"  "kv": "int8","alias": "foo","max-context": 8192"#;
        // on key alias (string followed by colon -> key hit)
        let kb = line.find(r#""alias""#).unwrap() + 3;
        assert_eq!(editor_hover_token(line, kb), Some(("alias".into(), "".into())));
        // on value int8
        let vb = line.find("int8").unwrap() + 1;
        assert_eq!(editor_hover_token(line, vb), Some(("kv".into(), "int8".into())));
        // on numeric value
        let nb = line.find("8192").unwrap() + 2;
        assert_eq!(editor_hover_token(line, nb), Some(("max-context".into(), "8192".into())));
        assert_eq!(editor_hover_token(line, 0), None);
    }

    #[test]
    fn editor_entry_model_unescapes_path() {
        let lines = vec![
            "{".to_string(),
            r#"  "models": ["#.to_string(),
            r#"    "model": "C:\\models\\x.basalt","#.to_string(),
            r#"  ]"#.to_string(),
        ];
        let idx = lines.iter().position(|l| l.contains("\"model\":")).unwrap();
        assert_eq!(editor_entry_model(&lines, idx), r#"C:\models\x.basalt"#);
    }

    #[test]
    fn editor_entry_model_finds_model_below_sorted_keys() {
        // Alphabetically sorted configs put `model` after `kv`/`max-context`:
        // the upward scan stops at the entry brace, the downward fallback
        // still resolves the pack path for hover facts.
        let lines = vec![
            "{".to_string(),
            r#"  "alias": "a","#.to_string(),
            r#"  "kv": "fp8","#.to_string(),
            r#"  "max-context": 1048576,#.to_string(),
            r#"  "model": "/m/x.basalt","#.to_string(),
            "  },".to_string(),
        ];
        let kv = lines.iter().position(|l| l.contains("\"kv\":")).unwrap();
        assert_eq!(editor_entry_model(&lines, kv), "/m/x.basalt");
        // The downward scan stops at the entry close brace.
        let after = lines.iter().position(|l| l.trim() == "},").unwrap();
        assert_eq!(editor_entry_model(&lines, after), "");
    }

    #[test]
    fn engine_messages_follow_original() {
        let msgs = build_engine_tr_messages("kv", "KV help", "ru");
        assert_eq!(msgs.len(), 2);
        let sys = msgs[0]["content"].as_str().unwrap();
        assert!(sys.contains("into Russian."));
        assert!(sys.contains("--kv."));
        assert!(sys.contains("key-value attention cache"));
        assert_eq!(msgs[1]["content"], "KV help");
    }
}
