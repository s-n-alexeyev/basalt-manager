//! Translation layer: loads the bundled locale catalogs (plus optional override
//! directories), selects the active language, and exposes `tr` / `tr_n` with
//! `{placeholder}` substitution and CLDR-style plural rules. Mirrors the Python
//! `_LANGS` / `_CURRENT` globals and `tr()` / `tr_n()`.

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

use serde::Deserialize;

use crate::config::Config;
use crate::paths;

/// A catalog value: either a plain string or a map of grammatical-number forms.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum TrValue {
    Str(String),
    Plural(HashMap<String, String>),
}

#[derive(Debug, Clone)]
pub struct LangMeta {
    pub code: String,
    pub name: String,
    pub strings: HashMap<String, TrValue>,
}

#[derive(Debug, Default)]
struct I18nState {
    langs: HashMap<String, LangMeta>,
    current: HashMap<String, TrValue>,
    current_code: String,
}

static STATE: OnceLock<RwLock<I18nState>> = OnceLock::new();

fn state() -> &'static RwLock<I18nState> {
    STATE.get_or_init(|| RwLock::new(I18nState::default()))
}

/// Built-in catalogs embedded in the binary, keyed by file stem.
const BUILTIN_LOCALES: &[(&str, &str)] = &[
    ("arabic", include_str!("../locales/Arabic.json")),
    ("belarusian", include_str!("../locales/Belarusian.json")),
    ("chinese", include_str!("../locales/Chinese.json")),
    ("french", include_str!("../locales/French.json")),
    ("german", include_str!("../locales/German.json")),
    ("italian", include_str!("../locales/Italian.json")),
    ("japanese", include_str!("../locales/Japanese.json")),
    ("kazakh", include_str!("../locales/Kazakh.json")),
    ("korean", include_str!("../locales/Korean.json")),
    ("polish", include_str!("../locales/Polish.json")),
    ("portuguese", include_str!("../locales/Portuguese.json")),
    ("russian", include_str!("../locales/Russian.json")),
    ("spanish", include_str!("../locales/Spanish.json")),
    ("turkish", include_str!("../locales/Turkish.json")),
    ("ukrainian", include_str!("../locales/Ukrainian.json")),
];

#[derive(Debug, Deserialize)]
struct CatalogFile {
    #[serde(default)]
    code: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    strings: HashMap<String, TrValue>,
}

fn parse_catalog(json: &str, stem: &str) -> Option<LangMeta> {
    let data: CatalogFile = serde_json::from_str(json).ok()?;
    let code = if data.code.trim().is_empty() {
        stem.to_string()
    } else {
        data.code.trim().to_lowercase()
    };
    if code.is_empty() {
        return None;
    }
    Some(LangMeta {
        code: code.clone(),
        name: if data.name.trim().is_empty() {
            code.clone()
        } else {
            data.name
        },
        strings: data.strings,
    })
}

fn merge_into(langs: &mut HashMap<String, LangMeta>, meta: LangMeta) {
    let entry = langs.entry(meta.code.clone()).or_insert_with(|| LangMeta {
        code: meta.code.clone(),
        name: meta.name.clone(),
        strings: HashMap::new(),
    });
    if meta.name != entry.code {
        entry.name = meta.name;
    }
    for (k, v) in meta.strings {
        entry.strings.insert(k, v);
    }
}

/// (Re)load catalogs: embedded base, then `cfg.locales_dir`, then
/// `$BASALT_LOCALES`. Returns the number of languages excluding English.
pub fn load_languages(cfg: Option<&Config>) -> usize {
    let mut langs: HashMap<String, LangMeta> = HashMap::new();
    for (_stem, json) in BUILTIN_LOCALES {
        if let Some(meta) = parse_catalog(json, _stem) {
            merge_into(&mut langs, meta);
        }
    }
    // Override directories (later wins per key).
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Some(cfg) = cfg {
        let raw = cfg.locales_dir.trim();
        if !raw.is_empty() {
            dirs.push(expand_dir(raw));
        }
    }
    let env_dir = std::env::var("BASALT_LOCALES").unwrap_or_default();
    if !env_dir.trim().is_empty() {
        dirs.push(expand_dir(env_dir.trim()));
    }
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        let mut entries: Vec<_> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().map(|x| x == "json").unwrap_or(false))
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if let Ok(json) = std::fs::read_to_string(&path) {
                if let Some(meta) = parse_catalog(&json, &stem) {
                    merge_into(&mut langs, meta);
                }
            }
        }
    }
    // English is always present (identity: empty strings -> keys returned as-is).
    langs
        .entry(paths::BASE_LANG.to_string())
        .or_insert_with(|| LangMeta {
            code: paths::BASE_LANG.to_string(),
            name: "English".to_string(),
            strings: HashMap::new(),
        });

    let count = langs.len().saturating_sub(1);
    if let Ok(mut st) = state().write() {
        st.langs = langs;
    }
    count
}

fn expand_dir(raw: &str) -> std::path::PathBuf {
    let expanded = if raw.starts_with('~') {
        if let Some(home) = dirs::home_dir() {
            home.join(raw.trim_start_matches('~').trim_start_matches('/'))
        } else {
            std::path::PathBuf::from(raw)
        }
    } else {
        std::path::PathBuf::from(raw)
    };
    expanded
}

/// Language part of a locale string: `ru-RU` / `ru_RU.UTF-8` / `pt-BR` →
/// `ru` / `ru` / `pt` (lowercase).
pub fn lang_code_from_locale(locale: &str) -> String {
    locale
        .split(['-', '_', '.', ' ', '@'])
        .next()
        .unwrap_or("")
        .to_lowercase()
}

/// Windows user UI locale (`GetUserDefaultLocaleName`, e.g. `ru-RU`); empty
/// when the API fails.
#[cfg(windows)]
fn windows_user_locale() -> String {
    let mut buf = [0u16; 85];
    let n = unsafe { windows::Win32::Globalization::GetUserDefaultLocaleName(&mut buf) };
    if n > 1 {
        let len = (n as usize - 1).min(buf.len());
        return String::from_utf16_lossy(&buf[..len]);
    }
    String::new()
}

/// System language code: on Windows the user's UI locale from the OS (user
/// report 31.12.2026: «на windows автоматически неправильно определяет
/// язык» — LANG is unset there, so «auto» always fell back to English);
/// elsewhere `LANG`/`LC_ALL`.
pub fn detect_system_lang() -> String {
    #[cfg(windows)]
    {
        let locale = windows_user_locale();
        let code = lang_code_from_locale(&locale);
        if !code.is_empty() {
            return code;
        }
    }
    let locale = std::env::var("LANG")
        .or_else(|_| std::env::var("LC_ALL"))
        .unwrap_or_default();
    lang_code_from_locale(&locale)
}

pub fn resolve_lang(lang_pref: &str) -> String {
    let pref = if lang_pref == "auto" {
        detect_system_lang()
    } else {
        lang_pref.trim().to_lowercase()
    };
    let st = state().read().ok();
    let known = st.map(|s| s.langs.contains_key(&pref)).unwrap_or(false);
    if known {
        pref
    } else {
        paths::BASE_LANG.to_string()
    }
}

/// Set the active language; returns the resolved code.
pub fn set_language(lang_pref: &str, cfg: Option<&Config>) -> String {
    load_languages(cfg);
    let code = resolve_lang(lang_pref);
    if let Ok(mut st) = state().write() {
        st.current = st
            .langs
            .get(&code)
            .map(|m| m.strings.clone())
            .unwrap_or_default();
        st.current_code = code.clone();
    }
    code
}

pub fn current_lang() -> String {
    state()
        .read()
        .map(|s| s.current_code.clone())
        .unwrap_or_else(|_| paths::BASE_LANG.to_string())
}

pub fn current_code() -> String {
    current_lang()
}

/// English-keyed map of a language (presence checks / heritage).
pub fn tr_dict(lang_pref: &str) -> HashMap<String, TrValue> {
    let code = resolve_lang(lang_pref);
    state()
        .read()
        .ok()
        .and_then(|s| s.langs.get(&code).map(|m| m.strings.clone()))
        .unwrap_or_default()
}

/// (code, native name) sorted by name case-insensitively; English always present.
pub fn available_languages() -> Vec<(String, String)> {
    let st = match state().read() {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let mut items: Vec<(String, String)> = st
        .langs
        .iter()
        .map(|(code, m)| {
            (
                code.clone(),
                if m.name.is_empty() {
                    code.clone()
                } else {
                    m.name.clone()
                },
            )
        })
        .collect();
    items.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
    items
}

fn lookup(text: &str) -> Option<TrValue> {
    state().read().ok()?.current.get(text).cloned()
}

/// Translate by English literal. Without arguments the raw translation (with
/// `{...}` placeholders intact) is returned; with arguments, placeholders are
/// substituted. Mirrors Python `tr(text, **fmt)`.
/// Active language is right-to-left (rows mirror, parity with Qt layoutDirection).
pub fn is_rtl() -> bool {
    matches!(current_lang().as_str(), "ar" | "fa" | "he" | "ur")
}

pub fn tr(text: &str) -> String {
    match lookup(text) {
        Some(TrValue::Str(s)) => s,
        Some(TrValue::Plural(forms)) => forms
            .get("other")
            .cloned()
            .unwrap_or_else(|| text.to_string()),
        None => text.to_string(),
    }
}

/// Translate with `{name}` substitutions.
pub fn tr_f(text: &str, args: &[(&str, &str)]) -> String {
    let base = tr(text);
    apply_format(&base, args)
}

/// Plural-aware translation. The catalog value may be a dict of number forms
/// (one/few/many/two/zero/other) picked by the active language's rule, or a
/// plain string. `count` is always available to `{count}` substitution.
pub fn tr_n(text: &str, count: i64, args: &[(&str, &str)]) -> String {
    let raw = lookup(text);
    let form = match raw {
        Some(TrValue::Plural(forms)) => {
            let cat = plural_category(count);
            forms
                .get(cat)
                .or_else(|| forms.get("other"))
                .cloned()
                .unwrap_or_else(|| text.to_string())
        }
        Some(TrValue::Str(s)) => s,
        None => text.to_string(),
    };
    let mut full: Vec<(&str, String)> = args.iter().map(|(k, v)| (*k, v.to_string())).collect();
    if !args.iter().any(|(k, _)| *k == "count") {
        full.push(("count", count.to_string()));
    }
    let refs: Vec<(&str, &str)> = full.iter().map(|(k, v)| (*k, v.as_str())).collect();
    apply_format(&form, &refs)
}

fn plural_category(n: i64) -> &'static str {
    let code = current_code();
    match code.as_str() {
        "ru" | "uk" | "be" | "pl" => plural_slavic(n),
        "ar" => plural_arabic(n),
        _ => plural_simple(n),
    }
}

fn plural_simple(n: i64) -> &'static str {
    if n == 1 { "one" } else { "other" }
}

fn plural_slavic(n: i64) -> &'static str {
    if n % 10 == 1 && n % 100 != 11 {
        "one"
    } else if (2..=4).contains(&(n % 10)) && !(12..=14).contains(&(n % 100)) {
        "few"
    } else {
        "many"
    }
}

fn plural_arabic(n: i64) -> &'static str {
    if n == 0 {
        "zero"
    } else if n == 1 {
        "one"
    } else if n == 2 {
        "two"
    } else if (3..=10).contains(&n) {
        "few"
    } else if (11..=99).contains(&n) {
        "many"
    } else {
        "other"
    }
}

/// Substitute `{key}` placeholders (and `{{`/`}}` escapes) in `template`.
fn apply_format(template: &str, args: &[(&str, &str)]) -> String {
    if args.is_empty() {
        return unescape_braces(template);
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(pos) = rest.find(['{', '}']) {
        let (head, after) = rest.split_at(pos);
        out.push_str(head);
        if after.starts_with('{') {
            if after.starts_with("{{") {
                out.push('{');
                rest = &after[2..];
                continue;
            }
            if let Some(rel) = after.find('}') {
                let key = &after[1..rel];
                // Allow a trailing format spec after ':' by stripping it.
                let key_name = key.split(':').next().unwrap_or(key).trim();
                if let Some((_, v)) = args.iter().find(|(k, _)| *k == key_name) {
                    out.push_str(v);
                    rest = &after[rel + 1..];
                    continue;
                }
            }
            out.push('{');
            rest = &after[1..];
        } else {
            if after.starts_with("}}") {
                out.push('}');
                rest = &after[2..];
                continue;
            }
            out.push('}');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    out
}

fn unescape_braces(template: &str) -> String {
    if template.contains("{{") || template.contains("}}") {
        template.replace("{{", "{").replace("}}", "}")
    } else {
        template.to_string()
    }
}

/// Human-readable byte size using translated units.
pub fn format_bytes(num: Option<i64>) -> String {
    let num = match num {
        None => return "—".to_string(),
        Some(n) if n < 0 => return "—".to_string(),
        Some(n) => n,
    };
    let units = [tr("B"), tr("KB"), tr("MB"), tr("GB"), tr("TB")];
    let mut val = num as f64;
    for (idx, u) in units.iter().enumerate() {
        if val < 1024.0 || idx == units.len() - 1 {
            if idx > 0 {
                return format!("{val:.2} {u}");
            }
            return format!("{} {u}", val as i64);
        }
        val /= 1024.0;
    }
    format!("{num} {}", tr("B"))
}

/// Wrap tooltip text at word boundaries so long tips stay readable.
pub fn wrap_tip(text: &str, width: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    for para in text.split('\n') {
        if para.chars().count() <= width {
            lines.push(para.to_string());
            continue;
        }
        let mut line = String::new();
        for word in para.split(' ') {
            let cur = line.chars().count();
            if !line.is_empty() && cur + 1 + word.chars().count() > width {
                lines.push(std::mem::take(&mut line));
                line.push_str(word);
            } else if line.is_empty() {
                line.push_str(word);
            } else {
                line.push(' ');
                line.push_str(word);
            }
        }
        lines.push(line);
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_round_two_keys_present_in_every_locale() {
        let keys = [
            "Choose a model",
            "Basalt is running",
            "Basalt is stopped",
            "Support the project",
            "Select a model to see its parameters.",
        ];
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in keys {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
            }
        }
    }

    #[test]
    fn search_tab_key_present_in_every_locale() {
        // The Torrents page tab is called «Поиск», not «Поиск торрентов»
        // (user request 29.12.2026): every catalog carries the label.
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            assert!(
                strings.contains_key("Search tab"),
                "{_stem} missing Search tab"
            );
        }
    }

    #[test]
    fn uv_offer_key_lives_inside_strings_in_every_locale() {
        // The catalog loader deserializes ONLY `strings`; a key that landed
        // on the top level of the JSON silently falls back to English
        // (user report 02.01.2027: «диалог не переведен» — the buttons were
        // translated, the uv-offer text was not).
        let key = "uv not found. Download and install automatically?";
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            assert!(
                strings.contains_key(key),
                "{_stem} missing {key} inside strings"
            );
            assert!(v.get(key).is_none(), "{_stem} keeps a top-level stray {key}");
        }
    }

    #[test]
    fn qbittorrent_general_keys_present_in_every_locale() {
        // The qBittorrent-style «General» details tab (user request
        // 29.12.2026: «вкладку главное оформи как в qbittorrent, только стиль
        // применяй наш») needs its field labels translated in every catalog.
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in [
                "Torrent",
                "Information",
                "Remaining time",
                "Connections",
                "Download threshold",
                "Upload threshold",
                "Rating",
                "Seen completely",
                "Lost",
                "Demand",
                "Total size",
                "Parts",
                "Created by",
                "Added on",
                "Completion date",
                "Created on",
                "Private",
                "Info hash v1",
                "Info hash v2",
                "Comment",
            ] {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
            }
        }
    }

    #[test]
    fn torrent_delete_dialog_keys_present_in_every_locale() {
        // The qBittorrent-style delete dialog (user request 29.12.2026:
        // «при удалении торрента должен быть такой диалог как у qbittorentd,
        // с запросом на удаление содержимого») needs its labels translated.
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in [
                "Remove torrents",
                "Are you sure you want to remove «{name}» from the torrent list?",
                "Also delete the content files",
            ] {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
            }
        }
    }

    #[test]
    fn torrent_download_keys_present_in_every_locale() {
        // The search tab's internal-download action (user request 29.12.2026:
        // «по двойному клику надо добавлять на закачку в наш торрент») needs
        // its labels / status messages translated in every catalog.
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in [
                "Download torrent",
                "Added to torrent downloads: {name}",
                "Already active in torrents: {name}",
                "Could not add the torrent: {error}",
                "No magnet link found on the detail page",
                "Enter a query above and press Enter to search.",
            ] {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
            }
        }
    }

    /// The OS locale name maps to its language part (Windows auto-detect,
    /// user report 31.12.2026).
    #[test]
    fn locale_names_map_to_language_codes() {
        assert_eq!(lang_code_from_locale("ru-RU"), "ru");
        assert_eq!(lang_code_from_locale("ru_RU.UTF-8"), "ru");
        assert_eq!(lang_code_from_locale("pt-BR"), "pt");
        assert_eq!(lang_code_from_locale("zh-Hans-CN"), "zh");
        assert_eq!(lang_code_from_locale("DE_de"), "de");
        assert_eq!(lang_code_from_locale("C.UTF-8"), "c");
        assert_eq!(lang_code_from_locale(""), "");
    }

    #[test]
    fn engine_dependency_keys_present_in_every_locale() {
        // The Windows dependency-repair action and its notifications
        // (user request 31.12.2026) need their catalogs.
        let keys = [
            "Install missing",
            "Engine dependencies",
            "Installing missing engine dependencies…",
            "Engine dependencies installed.",
            "Engine dependencies install failed: {err}",
            // Pre-start readiness gate (user request 02.01.2027).
            "uv not found",
            "Engine is not installed",
            "The engine is not installed. Install it on the Versions tab first.",
            "The engine was not started: required components are missing.",
        ];
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in keys {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
            }
        }
    }

    #[test]
    fn download_folder_picker_key_present_in_every_locale() {
        // Every new download asks the native folder picker where to save it
        // (user request 31.12.2026): the dialog title needs its catalog.
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            assert!(
                strings.contains_key("Choose download folder"),
                "{_stem} missing Choose download folder"
            );
        }
    }

    #[test]
    fn auth_dialog_keys_present_in_every_locale() {
        // The polkit-style password dialog (user request 22.12.2026) needs its
        // title / user line / placeholder translated in every catalog.
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in [
                "Authentication required",
                "Authentication of user {user}",
                "Enter password…",
            ] {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
            }
        }
    }

    #[test]
    fn sidebar_toggle_keys_present_in_every_locale() {
        // The sidebar collapse/expand tooltips (user request 25.12.2026).
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in ["Collapse menu", "Expand menu"] {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
            }
        }
    }

    #[test]
    fn engine_config_menu_key_present_in_every_locale() {
        // The sidebar footer page label (user request 26.12.2026: the engine
        // config became a separate menu item above Settings).
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            assert!(
                strings.contains_key("Engine config"),
                "{_stem} missing Engine config"
            );
        }
    }

    #[test]
    fn config_value_help_keys_present_in_every_locale() {
        // The editor hover value explanations and model facts (user request
        // 29.12.2026: «все переводились значения и подсвечивались
        // дополнительные данные для модели»).
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in [
                "Value {value}: the whole n-gram table is locked in RAM at start (mmap); its rows are read from memory.",
                "Value {value}: the table's rows are read from the SSD on demand (4 KiB reads); the table stays out of RAM. Default mode.",
                "Value {value}: the vision encoder runs only for requests with images.",
                "Value {value}: image input is disabled.",
                "Value {value}: the KV pool is preallocated in full at start.",
                "Value {value}: the listed GPUs exchange data directly (P2P).",
                "Value {value}: the model is split between the GPUs.",
                "Value {value} is supported by this model's architecture.",
                "Value {value} is not supported by this model's architecture; the engine will not start.",
                "This model has an n-gram (PLE) table.",
                "This model has no n-gram (PLE) table.",
            ] {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
                // The {value} placeholder must survive the translation.
                if key.contains("{value}") {
                    let tr = strings.get(key).and_then(|v| v.as_str()).unwrap_or("");
                    assert!(tr.contains("{value}"), "{_stem} lost {{value}} in {key}");
                }
            }
        }
    }

    #[test]
    fn translate_button_key_present_in_every_locale() {
        // The «Translate» toolbar button caption (user request 26.12.2026:
        // «сделай заголовок кнопки Перевод»). The Google menu entry is the
        // plain brand «Google», which falls back to the key itself, so it
        // needs no catalog entry.
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in ["Translate", "Off"] {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
            }
        }
    }

    #[test]
    fn window_button_keys_present_in_every_locale() {
        // Self-drawn window top bar buttons (user request 25.12.2026).
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in ["Minimize", "Maximize", "Restore", "Close"] {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
            }
        }
    }

    #[test]
    fn diagnostics_startfail_hf_and_activity_keys_present_in_every_locale() {
        // Version 1.4.1 additions (Go-inspired diagnostics/startfail/HF/SSE
        // strings) must be translated in all 15 catalogs.
        let keys = [
            "Another program is using it, for example a second Basalt server.",
            "Basalt could not continue.",
            "Basalt stopped unexpectedly.",
            "Config check found problems",
            "Config check passed",
            "Config check unavailable",
            "Could not change the port: {err}",
            "Could not reduce the memory settings: {err}",
            "Doctor check found problems",
            "Doctor check passed",
            "Doctor check unavailable",
            "GPU memory plan",
            "GPU memory plan unavailable",
            "Generating: {rate} tok/s",
            "Installed",
            "Newest",
            "No problems found.",
            "Nothing to reduce: no context or parallel slots above their minimum.",
            "Popular",
            "Port {port} is already in use.",
            "Preflight check",
            "Downloading model: {detail}",
            "Reading: {tokens} tokens",
            "Model in memory: {model}",
            "Search on HF or enter owner/repo / URL",
            "Sort",
            "Start with less memory?",
            "Start with port {port}?",
            "The engine config has no server port to change.",
            "The model does not fit your hardware like this.",
            "There was no error message (exit code {code}). The log shows the last steps.",
            "Third-party uploads: Hugging Face results are community models and are not vetted by Basalt or Basalt Manager. Only download packs from authors you trust — unofficial files may not load or may behave unexpectedly.",
            "With less context or fewer parallel conversations it needs less memory.",
            " · ",
        ];
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in keys {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
            }
        }
    }

    /// The compact toolbar field hints (user request 26.12.2026) must be
    /// translated in every catalog.
    #[test]
    fn toolbar_field_keys_present_in_every_locale() {
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in [
                "Search on HF",
                "Filter",
                "Clear search",
                "Clear filter",
                "Interface",
                "systemd service",
                "Windows service",
            ] {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
            }
        }
    }

    #[test]
    fn checking_key_present_in_every_locale() {
        // The `Checking` phase of a seeding start (hash-build progress) needs
        // its label translated in every catalog.
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            assert!(strings.contains_key("Checking"), "{_stem} missing Checking");
        }
    }

    #[test]
    fn hourglass_empty_matrix_key_present_in_every_locale() {
        // The empty-matrix hourglass placeholder explains itself in its hover
        // tooltip; the key must be translated in every catalog.
        let key = "Waiting for data — the matrix fills in with the first request.";
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            assert!(strings.contains_key(key), "{_stem} missing {key}");
        }
    }

    #[test]
    fn overview_console_keys_present_in_every_locale() {
        let keys = [
            "Decode",
            "Prefill",
            "Experts",
            "Weights",
            "All slots",
            "Last request",
            "Slots busy: {active} of {total}",
            "Last prompt: {tokens} tokens in {seconds} s · {pct}% cached",
            "Last prompt: {tokens} tokens in {seconds} s",
            "{total} experts · {per} per cell",
            "SSD spill: {n} experts ({gib} GiB)",
            "Start the engine to see live decoding, prefill and expert placement.",
            "Ready",
            "Generating",
            "Reading",
            "Requests",
            "Slots",
            "Slot {n}",
            "Queue",
            "Queue empty — no request waiting",
            "Queue: {n} waiting",
            "Recent requests",
            "Time",
            "Endpoint",
            "Output",
            "Rate",
            "Tokens per request",
            "Prompt read",
            "Generated",
            "Totals",
            "Requests served",
            "Tokens written",
            "Prompt tokens",
            "Reused from cache",
            "Time reading",
            "Time generating",
            "Average decode",
            "Counting since",
            "Context",
            "Idle",
            "Page cache",
            "Uptime",
            "Driver",
            "No GPU readings",
        ];
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in keys {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
            }
        }
    }

    /// The Overview hero v2 (web-Console parity: hero qualifiers, hover
    /// read-outs, expert tiers, tooltips) needs every key translated.
    #[test]
    fn overview_hero_v2_keys_present_in_every_locale() {
        let keys = [
            // Header endpoint link (user request 02.01.2027).
            "Copy endpoint URL",
            "Engine endpoint copied.",
            "Copied to clipboard",
            "all slots",
            "last 2 s",
            "last request",
            "last read",
            "1 slot · busy",
            "1 slot · idle",
            "{total} slots · {active} busy",
            "{total} slots · idle",
            "last prompt {tokens} tok",
            "last prompt {tokens} tok · {pct}% cached",
            "last prompt {tokens} tok in {seconds} s",
            "last prompt {tokens} tok in {seconds} s · {pct}% cached",
            "Last prompt {tokens} tok",
            "Last prompt {tokens} tok in {seconds} s",
            "Best {rate} tok/s ({id}, {tokens} tokens, {time})",
            "Best {rate} tok/s ({id}, {tokens} tokens read)",
            "{n} chat cached · {gib} GiB",
            "Prefix cache hit {pct}%",
            "idle · {ago} s ago",
            "{rate} tok/s · {ago} s ago",
            "{rate} tok/s · now",
            "Each cell is {per} experts in layer order ({cells} cells, {total} experts). Tint: the slowest place serving over a quarter of its lookups (violet: a peer card, slate: CPU, outline: SSD). Glow and sparks: busier than most cells right now.",
            "{per} experts a cell · Glow: busier than usual",
            "{n} experts on SSD ({gib} GiB) · needs {gib} GiB more RAM",
            "SSD in use",
            "All in VRAM",
            "Where the last request's expert lookups were served",
            "Each cell is 1/{cells} of the last request's expert lookups, coloured by where they were served.",
            "The weights in 576 slices, layer by layer from the top row down, each tinted by where it lives. While a request runs, the pass moves down a row at a time; it runs faster as decode does, and slows where the weights come from RAM.",
            "{gib} GiB of weights in RAM",
            "{gib} GiB of weights on SSD",
            "RAM in use",
            "On the GPU",
            "slower decode",
            "Each cell is 1/{cells} of the weights' bytes, coloured by where they sit.",
            "{slots} of {total} experts held in VRAM slots",
            "{slots} of {total} in VRAM",
            "no lookups reported",
            "no request yet",
            "last request's lookups",
            "PCIe",
            "Downloads",
            "Likes",
            "Peer card",
            "Peer cards ×{n}",
            "GiB",
        ];
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in keys {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
            }
        }
    }

    /// The Overview «Model settings» tab (user request 27.12.2026: context /
    /// KV / Vision / Preallocate / N-gram / cards + plan preview / save)
    /// needs its labels, hints and verdicts translated in every catalog.
    #[test]
    fn model_settings_keys_present_in_every_locale() {
        let keys = [
            "All VRAM",
            "Balanced",
            "Buffers",
            "Can't start like this",
            "Card mode",
            "Cards",
            "Compact",
            "Default",
            "Doesn't fit",
            "Engine binary not found",
            "Experimental",
            "Expert overflow",
            "Experts in RAM",
            "Faster reads",
            "Fits on the cards",
            "From the SSD",
            "Full context held",
            "Full precision",
            "Grows as used",
            "In RAM",
            "KV",
            "KV cache",
            "Kept free",
            "Largest",
            "Layers divided",
            "Max",
            "Max context {ctx}",
            "Measuring on your hardware",
            "Model settings",
            "Model settings unavailable",
            "N-gram table",
            "Near-lossless",
            "No fit preview",
            "On",
            "Other apps",
            "Peer",
            "Plan preview failed (exit {code})",
            "Reload",
            "Versions",
            "System",
            "Graphics cards",
            "VRAM",
            "{gib} GB held by the engine",
            "Engine memory unknown",
            "No engine memory allocated",
            "No graphics cards reported.",
            "{active} of {total} in use",
            "Power",
            "Temperature",
            "cores",
            "{n} installed",
            "Refresh",
            "Previous versions",
            "Keep these installed for quick switching.",
            "All checks passed",
            "Check engine",
            "Checks",
            "Check failed",
            "Engine checks",
            "Check again",
            "Open log",
            "No check results yet",
            "Loading",
            "Loaded",
            "Unloaded",
            "Load",
            "Unload",
            "All",
            "Manager",
            "Warnings",
            "Errors",
            "Pause",
            "Stopping the engine interrupts active requests.",
            "Engine operation in progress",
            "No log output yet.",
            "unavailable",
            "Graphics driver",
            "System memory",
            "Engine endpoint",
            "{count} models",
            "Verified",
            "Actual",
            "Unverified",
            "Plan preview timed out",
            "Preallocate",
            "Prompt help",
            "Running",
            "Save and restart",
            "Saved model settings.",
            "Short {size}",
            "Smallest",
            "Split",
            "System RAM",
            "The config could not be read: {error}",
            "The context length is a whole number of at least 1,024 tokens.",
            "Workspace",
            "needs {need} · {free} free",
            "of {total} GiB",
            "{name} reads at most {max} tokens.",
            "{pct}% in VRAM",
            "{now}% in VRAM · {full}% when the context is full",
        ];
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in keys {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
            }
        }
    }

    #[test]
    fn bench_history_and_sources_keys_present_in_every_locale() {
        let keys = ["No history yet.", "Sources"];
        for (_stem, json) in BUILTIN_LOCALES {
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            let strings = v
                .get("strings")
                .and_then(|s| s.as_object())
                .unwrap_or_else(|| panic!("{_stem}: no strings object"));
            for key in keys {
                assert!(strings.contains_key(key), "{_stem} missing {key}");
            }
        }
    }

    #[test]
    fn slavic_plurals() {
        assert_eq!(plural_slavic(1), "one");
        assert_eq!(plural_slavic(21), "one");
        assert_eq!(plural_slavic(2), "few");
        assert_eq!(plural_slavic(4), "few");
        assert_eq!(plural_slavic(5), "many");
        assert_eq!(plural_slavic(11), "many");
        assert_eq!(plural_slavic(12), "many");
        assert_eq!(plural_slavic(0), "many");
    }

    #[test]
    fn arabic_plurals() {
        assert_eq!(plural_arabic(0), "zero");
        assert_eq!(plural_arabic(1), "one");
        assert_eq!(plural_arabic(2), "two");
        assert_eq!(plural_arabic(5), "few");
        assert_eq!(plural_arabic(11), "many");
        assert_eq!(plural_arabic(100), "other");
    }

    #[test]
    fn simple_plurals() {
        assert_eq!(plural_simple(1), "one");
        assert_eq!(plural_simple(0), "other");
        assert_eq!(plural_simple(42), "other");
    }

    #[test]
    fn format_substitution() {
        assert_eq!(
            apply_format("Hello {name}", &[("name", "World")]),
            "Hello World"
        );
        assert_eq!(apply_format("{count} parts", &[("count", "3")]), "3 parts");
        assert_eq!(apply_format("no placeholders", &[]), "no placeholders");
        assert_eq!(
            apply_format("{a} and {b}", &[("a", "1"), ("b", "2")]),
            "1 and 2"
        );
        // Unknown key left as-is.
        assert_eq!(apply_format("{missing}", &[("other", "x")]), "{missing}");
        // Multibyte translations must survive substitution byte-safely.
        assert_eq!(
            apply_format(
                "Версия {version} ниже {current}",
                &[("version", "1.2"), ("current", "1.0")]
            ),
            "Версия 1.2 ниже 1.0"
        );
        assert_eq!(
            apply_format(
                "Лицензия: {l}. Исходный код: {r}.",
                &[("l", "GPL"), ("r", "url")]
            ),
            "Лицензия: GPL. Исходный код: url."
        );
    }

    #[test]
    fn format_bytes_units() {
        // format_bytes uses tr() for units; with no language loaded units are
        // the English keys B/KB/MB/…
        assert_eq!(format_bytes(Some(0)), "0 B");
        assert!(format_bytes(Some(1536)).contains("KB"));
        assert_eq!(format_bytes(None), "—");
        assert_eq!(format_bytes(Some(-5)), "—");
    }
}
