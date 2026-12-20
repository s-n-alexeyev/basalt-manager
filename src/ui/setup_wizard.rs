//! First-run setup wizard: choose engine directory, launch mode, port, config
//! and models directory, tune engine parameters from the hardware suggestion,
//! and optionally download/install the engine. Mirrors `SetupWizardDialog` +
//! the controller's `_apply_setup_settings` (engine-config migration from an
//! existing location, the backend-restart / systemd-unit-rewrite side effects,
//! the leftover-service offer, and the post-setup `_auto_register_models`
//! offer).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use egui::Ui;
use serde_json::{Map, Value};

use crate::config::Config;
use crate::engine_update::{self, InstallMode, InstallProgress, InstallSpec};
use crate::i18n;
use crate::paths;
use crate::sudo::Sudo;
use crate::ui::Shared;
use super::{engine_is_active, start_backend, stop_backend};

/// What the engine setup detection found.
#[derive(Debug, Clone, Default)]
pub struct DetectedSetup {
    pub install_dir: String,
    pub config_path: String,
    pub config_found: String,
    pub models_dir: String,
    pub port: u16,
    pub engine_found: bool,
}

/// Detect the current engine setup (mirrors `_detect_engine_setup`).
pub fn detect_engine_setup(cfg: &Config, sudo: &crate::sudo::Sudo) -> DetectedSetup {
    let target = {
        let d = cfg.engine_dir.trim();
        if d.is_empty() {
            engine_update::engine_default_dir().to_string_lossy().into_owned()
        } else {
            crate::util::expanduser(d).to_string_lossy().into_owned()
        }
    };
    let config_path = {
        let raw = cfg.basalt_config.trim();
        if !raw.is_empty() {
            crate::util::expanduser(raw).to_string_lossy().into_owned()
        } else {
            let in_target = engine_update::engine_config_path(std::path::Path::new(&target));
            if in_target.is_file() {
                in_target.to_string_lossy().into_owned()
            } else {
                paths::engine_default_config().to_string_lossy().into_owned()
            }
        }
    };
    let config_found = {
        let detected = crate::engine::resolve_basalt_config_path(cfg, sudo);
        match detected {
            Some(p) if p.is_file() => {
                let rp = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
                let cp = crate::util::expanduser(&config_path);
                let rcp = std::fs::canonicalize(&cp).unwrap_or(cp);
                if rp != rcp {
                    p.to_string_lossy().into_owned()
                } else {
                    String::new()
                }
            }
            _ => String::new(),
        }
    };
    let models_dir = {
        let m = cfg.models_dir.trim();
        if m.is_empty() {
            paths::default_models_dir().to_string_lossy().into_owned()
        } else {
            crate::util::expanduser(m).to_string_lossy().into_owned()
        }
    };
    let port = crate::engine::resolve_monitor_port(cfg, sudo).unwrap_or(engine_update::ENGINE_DEFAULT_PORT);
    let target_path = std::path::Path::new(&target);
    let engine_found = engine_update::engine_bin_path(target_path).is_file()
        || target_path.join("VERSION").is_file();
    DetectedSetup {
        install_dir: target,
        config_path,
        config_found,
        models_dir,
        port,
        engine_found,
    }
}

/// Whether setup is needed (mirrors `_setup_needed`).
pub fn setup_needed(cfg: &Config, sudo: &crate::sudo::Sudo) -> bool {
    if !cfg.setup_done {
        return true;
    }
    let detected = detect_engine_setup(cfg, sudo);
    // Engine binary missing in the target dir.
    if !detected.install_dir.is_empty() {
        let target = std::path::Path::new(&detected.install_dir);
        if !engine_update::engine_bin_path(target).is_file() && !target.join("VERSION").is_file() {
            return true;
        }
    }
    // No resolvable engine config.
    if crate::engine::resolve_basalt_config_path(cfg, sudo).is_none() {
        return true;
    }
    // Models dir missing.
    let models = crate::util::expanduser(&detected.models_dir);
    if !models.is_dir() {
        return true;
    }
    false
}

/// The wizard's choice.
#[derive(Debug, Clone)]
pub struct WizardChoice {
    pub install_dir: String,
    pub config_path: String,
    /// An existing engine config to copy from (empty = none). Mirrors the
    /// original's `config_source`; the original file is left untouched.
    pub config_source: String,
    pub models_dir: String,
    pub port: u16,
    pub launch_mode: String,
    pub skip_download: bool,
    pub engine_tuning: Map<String, Value>,
    pub apply_tuning_existing: bool,
}

/// Apply the wizard choice: save config, seed/merge the engine config, mark
/// setup done, then run the original's `_apply_setup_settings` side effects:
/// restart the engine when it was active and its config changed, rewrite the
/// systemd unit when the config was moved (daemon mode). Seed/merge failures
/// are collected as notes (warn + continue — the original notifies and
/// continues; setup is already marked done). Returns the notes (shown with
/// the wizard's next status, also logged). A config-migration failure aborts
/// before anything is saved.
pub fn apply_wizard_choice(shared: &Shared, choice: &WizardChoice) -> Result<Vec<String>, String> {
    let target = crate::util::expanduser(&choice.install_dir);
    let config_path = crate::util::expanduser(&choice.config_path);

    // Migrate an existing engine config from another location: copy it to the
    // target (model paths made absolute), leaving the original untouched. A
    // failure aborts before anything is saved (mirrors the original).
    let source_raw = choice.config_source.trim();
    let mut moved = false;
    if !source_raw.is_empty() {
        let source = crate::util::expanduser(source_raw);
        if source != config_path {
            migrate_engine_config(&source, &config_path, &shared.sudo)?;
            moved = true;
        }
    }

    let launch_mode = if choice.launch_mode == "command" {
        crate::config::LAUNCH_MODE_COMMAND
    } else {
        crate::config::LAUNCH_MODE_DAEMON
    };
    let lazy = shared.with_config(|c| c.autostart_on_launch);
    let launch_command = engine_update::engine_launch_command(&target, Some(&config_path), lazy);

    {
        let mut cfg = shared.cfg.lock().unwrap();
        cfg.engine_dir = target.to_string_lossy().into_owned();
        cfg.launch_mode = launch_mode.to_string();
        cfg.launch_command = launch_command;
        cfg.basalt_config = config_path.to_string_lossy().into_owned();
        cfg.models_dir = choice.models_dir.clone();
        cfg.engine_tuning = choice.engine_tuning.clone();
        cfg.setup_done = true;
    }
    shared.save_config();

    let mut notes: Vec<String> = Vec::new();
    if moved {
        notes.push(i18n::tr_f(
            "The engine config was moved to {path}; the original file was left untouched.",
            &[("path", &config_path.to_string_lossy())],
        ));
    }

    let was_active = engine_is_active(shared);
    let mut cfg_changed = false;
    // Seed or merge the engine config — failures warn and continue (parity
    // with the original's notify-and-continue).
    if config_path.is_file() {
        if choice.apply_tuning_existing && !choice.engine_tuning.is_empty() {
            match merge_tuning_into_config(&config_path, &choice.engine_tuning, &shared.sudo) {
                Ok(()) => cfg_changed = true,
                Err(e) => notes.push(i18n::tr_f(
                    "The engine parameters could not be written to the config: {err}",
                    &[("err", &e)],
                )),
            }
        }
    } else {
        let text = engine_update::engine_seed_config_text(choice.port, Some(&choice.engine_tuning));
        if let Some(parent) = config_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let err = shared.sudo.write_text_file(&config_path, &text);
        if err.is_empty() {
            cfg_changed = true;
        } else {
            notes.push(i18n::tr_f(
                "The engine config file could not be created: {err}",
                &[("err", &err)],
            ));
        }
    }

    // Side effects (mirror the tail of `_apply_setup_settings`): restart the
    // engine when it was active and the config moved/changed; rewrite the
    // systemd unit when the config moved in daemon mode.
    #[cfg(unix)]
    let mut restart_needed = was_active && (moved || cfg_changed);
    #[cfg(not(unix))]
    let restart_needed = was_active && (moved || cfg_changed);
    #[cfg(unix)]
    if moved
        && launch_mode == crate::config::LAUNCH_MODE_DAEMON
        && unit_exists(shared)
    {
        let svc = service_name(shared);
        match engine_update::rewrite_unit_config(&svc, &target, &config_path, lazy, &shared.sudo) {
            Ok(()) => {
                if was_active {
                    stop_backend(shared);
                    let _ = start_backend(shared);
                } else if crate::engine::engine_config_has_models(&shared.config(), &shared.sudo)
                    == Some(true)
                {
                    let _ = start_backend(shared);
                }
            }
            Err(warn) => notes.push(warn),
        }
        restart_needed = false;
    }
    if restart_needed {
        stop_backend(shared);
        let _ = start_backend(shared);
    }

    for n in &notes {
        crate::util::warn(n);
    }
    Ok(notes)
}

/// The configured service name (or the default). Unix-only: the wizard's
/// systemd-unit and leftover-service flows are Unix concepts.
#[cfg(unix)]
fn service_name(shared: &Shared) -> String {
    shared.with_config(|c| {
        if c.service.trim().is_empty() {
            paths::DEFAULT_SERVICE.to_string()
        } else {
            c.service.trim().to_string()
        }
    })
}

/// Whether the systemd unit file exists. Unix-only concept.
#[cfg(unix)]
fn unit_exists(shared: &Shared) -> bool {
    Path::new(&format!(
        "/etc/systemd/system/{}.service",
        service_name(shared)
    ))
    .is_file()
}

/// A leftover systemd service that would hold the engine port in command
/// mode (mirrors the original's `_offer_disable_system_service` detection).
/// Unix-only concept.
#[cfg(unix)]
#[derive(Debug, Clone)]
struct LeftoverService {
    service: String,
    unit: String,
    is_active: bool,
    is_enabled: bool,
}

/// `systemctl <verb> --quiet <unit>` exit status (0 == yes). Plain call, no
/// sudo — the queries need no root.
#[cfg(unix)]
fn systemctl_quiet(unit: &str, verb: &str) -> bool {
    std::process::Command::new("systemctl")
        .args([verb, "--quiet", unit])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map(|o| o.status.code() == Some(0))
        .unwrap_or(false)
}

/// Detect a leftover systemd service for `service`: unit file exists, or the
/// unit is active, or enabled. `None` when nothing is left over. Unix-only.
#[cfg(unix)]
fn check_leftover_service(service: &str) -> Option<LeftoverService> {
    let unit = format!("{service}.service");
    let unit_exists = Path::new(&format!("/etc/systemd/system/{unit}")).is_file();
    let is_active = systemctl_quiet(&unit, "is-active");
    let is_enabled = systemctl_quiet(&unit, "is-enabled");
    if !unit_exists && !is_active && !is_enabled {
        return None;
    }
    Some(LeftoverService {
        service: service.to_string(),
        unit,
        is_active,
        is_enabled,
    })
}

/// Stop + disable the leftover service (needs sudo). Collects errors.
#[cfg(unix)]
fn disable_leftover_service(info: &LeftoverService, sudo: &Sudo) -> Result<(), String> {
    let mut errs: Vec<String> = Vec::new();
    if info.is_active {
        let res = sudo.run_sudo(
            &["systemctl".to_string(), "stop".to_string(), info.unit.clone()],
            None,
        );
        if !res.success() {
            let err = res.stderr.trim();
            errs.push(if err.is_empty() {
                "systemctl stop".to_string()
            } else {
                err.to_string()
            });
        }
    }
    if info.is_enabled {
        let res = sudo.run_sudo(
            &["systemctl".to_string(), "disable".to_string(), info.unit.clone()],
            None,
        );
        if !res.success() {
            let err = res.stderr.trim();
            errs.push(if err.is_empty() {
                "systemctl disable".to_string()
            } else {
                err.to_string()
            });
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

/// Merge an `engine` tuning block into an existing config JSON (privileged).
fn merge_tuning_into_config(config_path: &std::path::Path, tuning: &Map<String, Value>, sudo: &crate::sudo::Sudo) -> Result<(), String> {
    let (raw, err) = sudo.read_text_file(config_path);
    if !err.is_empty() && raw.trim().is_empty() {
        return Err(err);
    }
    let mut data: Value = if raw.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(&raw).unwrap_or(Value::Object(Map::new()))
    };
    if let Value::Object(obj) = &mut data {
        obj.insert("engine".to_string(), Value::Object(tuning.clone()));
    }
    let mut text = serde_json::to_string_pretty(&data).map_err(|e| e.to_string())?;
    text.push('\n');
    let err = sudo.write_text_file(config_path, &text);
    if !err.is_empty() {
        return Err(err);
    }
    Ok(())
}

/// Copy an engine config from `source` to `dest`, turning relative `model`
/// paths into absolute ones (resolved against the source's directory). The
/// source file is left untouched. Mirrors `_migrate_engine_config`.
fn migrate_engine_config(source: &Path, dest: &Path, sudo: &Sudo) -> Result<(), String> {
    let (text, err) = sudo.read_text_file(source);
    if !err.is_empty() && text.trim().is_empty() {
        return Err(err);
    }
    let mut data: Value = serde_json::from_str(&text)
        .map_err(|_| i18n::tr_f("the file {path} is not valid JSON", &[("path", &source.to_string_lossy())]))?;
    let obj = data
        .as_object_mut()
        .ok_or_else(|| i18n::tr_f("the engine config in {path} is not an object", &[("path", &source.to_string_lossy())]))?;
    if let Some(Value::Array(models)) = obj.get_mut("models") {
        let base = source.parent().unwrap_or_else(|| Path::new("."));
        for entry in models.iter_mut() {
            let Some(em) = entry.as_object_mut() else { continue };
            let relative = match em.get("model") {
                Some(Value::String(raw)) => {
                    let raw = raw.trim();
                    !raw.is_empty() && !crate::util::expanduser(raw).is_absolute()
                }
                _ => false,
            };
            if relative {
                if let Some(Value::String(raw)) = em.get("model") {
                    let expanded = crate::util::expanduser(raw.trim());
                    let joined = base.join(expanded);
                    let resolved = std::fs::canonicalize(&joined).unwrap_or(joined);
                    em.insert("model".to_string(), Value::from(resolved.to_string_lossy().into_owned()));
                }
            }
        }
    }
    let mut new_text = serde_json::to_string_pretty(&data).map_err(|e| e.to_string())?;
    new_text.push('\n');
    let err = sudo.write_text_file(dest, &new_text);
    if !err.is_empty() {
        return Err(err);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Post-setup auto-register (mirrors `_auto_register_models`): offer to add
// *.basalt files from the models dir that are missing from the engine config,
// and to tune existing entries that have no hardware parameters.
// ---------------------------------------------------------------------------

fn real_path(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// What the post-setup scan found (models to add + bare entries to tune).
#[derive(Clone)]
pub struct AutoRegisterScan {
    pub cfg_file: PathBuf,
    pub models_dir: PathBuf,
    /// `.basalt` files in the models dir that are not listed in the config.
    pub missing: Vec<PathBuf>,
    /// Config entries that reference a model but carry no tuning parameters.
    pub bare_count: usize,
    /// The full config, kept for the write-back on confirm.
    pub data: Value,
}

impl AutoRegisterScan {
    pub fn is_empty(&self) -> bool {
        self.missing.is_empty() && self.bare_count == 0
    }
}

/// Scan for unregistered models + bare entries. `None` when there is nothing
/// to offer (no config / no models dir / no files / nothing missing).
pub fn scan_unregistered_models(cfg: &Config, sudo: &Sudo) -> Option<AutoRegisterScan> {
    let cfg_file = crate::engine::resolve_basalt_config_path(cfg, sudo)?;
    if !cfg_file.is_file() {
        return None;
    }
    let models_raw = cfg.models_dir.trim();
    if models_raw.is_empty() {
        return None;
    }
    let models_dir = crate::util::expanduser(models_raw);
    if !models_dir.is_dir() {
        return None;
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(&models_dir)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .map(|e| e.eq_ignore_ascii_case("basalt"))
                    .unwrap_or(false)
        })
        .collect();
    files.sort();
    if files.is_empty() {
        return None;
    }
    let (raw, err) = sudo.read_text_file(&cfg_file);
    if !err.is_empty() && raw.trim().is_empty() {
        return None;
    }
    let data: Value = serde_json::from_str(&raw).ok()?;
    if !data.is_object() {
        return None;
    }
    let models_list: Vec<Value> = data
        .get("models")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    // Listed model identifiers (realpath + basename) and existing aliases.
    let mut listed: std::collections::HashSet<String> = std::collections::HashSet::new();
    for item in &models_list {
        let mut value = String::new();
        if let Some(obj) = item.as_object() {
            value = obj.get("model").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        } else if let Some(s) = item.as_str() {
            value = s.trim().to_string();
        }
        if !value.is_empty() {
            listed.insert(real_path(Path::new(&value)).to_string_lossy().into_owned());
            if let Some(b) = Path::new(&value).file_name() {
                listed.insert(b.to_string_lossy().into_owned());
            }
        }
    }

    let missing: Vec<PathBuf> = files
        .into_iter()
        .filter(|f| {
            let rp = real_path(f);
            let name = f.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            !listed.contains(&rp.to_string_lossy().into_owned()) && !listed.contains(&name)
        })
        .collect();

    let bare_count = models_list
        .iter()
        .filter(|item| {
            if let Some(obj) = item.as_object() {
                let has_model = obj
                    .get("model")
                    .and_then(|v| v.as_str())
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false);
                has_model && !obj.contains_key("kv") && !obj.contains_key("max-context") && !obj.contains_key("gpu")
            } else {
                false
            }
        })
        .count();

    if missing.is_empty() && bare_count == 0 {
        return None;
    }
    Some(AutoRegisterScan {
        cfg_file,
        models_dir,
        missing,
        bare_count,
        data,
    })
}

/// Apply the auto-register: add the missing files (hardware-tuned entries) and
/// tune the bare ones, then write the config back. Returns (added, tuned).
pub fn execute_auto_register(sudo: &Sudo, scan: &AutoRegisterScan) -> Result<(usize, usize), String> {
    use crate::gguf;
    use crate::model_config;

    let hw = gguf::ensure_hardware();
    let hw_known = gguf::hardware_known();
    let mut data = scan.data.clone();
    let mut models_list: Vec<Value> = data
        .get("models")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    // Existing dict entries + aliases (for de-dup and defaults).
    let mut entries: Vec<Map<String, Value>> = models_list
        .iter()
        .filter_map(|e| e.as_object().cloned())
        .collect();
    let mut aliases: Vec<String> = entries
        .iter()
        .filter_map(|e| e.get("alias").and_then(|v| v.as_str()).map(str::to_string))
        .collect();

    let mut added = 0usize;
    for f in &scan.missing {
        let alias = model_config::suggest_model_alias(f, &aliases);
        let meta = gguf::read_basalt_pack_meta(f);
        let summary = gguf::gguf_summary(&meta);
        let arch = summary.arch.clone();
        let pack_size = std::fs::metadata(f).map(|m| m.len() as i64).unwrap_or(0);
        let mut entry = Map::new();
        entry.insert("alias".into(), Value::from(alias.clone()));
        entry.insert("model".into(), Value::from(f.to_string_lossy().into_owned()));
        if !arch.is_empty() && hw_known {
            for (k, v) in gguf::suggest_model_entry(&arch, &summary, &hw, pack_size) {
                entry.entry(k).or_insert(v);
            }
        } else {
            for (k, v) in model_config::model_entry_defaults(&entries, &alias) {
                entry.entry(k).or_insert(v);
            }
        }
        models_list.push(Value::Object(entry.clone()));
        entries.push(entry);
        aliases.push(alias);
        added += 1;
    }

    // Tune existing bare entries in place.
    let mut tuned = 0usize;
    for item in models_list.iter_mut() {
        let Some(obj) = item.as_object_mut() else { continue };
        let has_model = obj
            .get("model")
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        let is_bare = has_model && !obj.contains_key("kv") && !obj.contains_key("max-context") && !obj.contains_key("gpu");
        if !is_bare {
            continue;
        }
        let model_str = obj.get("model").and_then(|v| v.as_str()).unwrap_or("");
        let path = crate::util::expanduser(model_str);
        if !path.is_file() {
            continue;
        }
        let meta = gguf::read_basalt_pack_meta(&path);
        let summary = gguf::gguf_summary(&meta);
        let arch = summary.arch.clone();
        if arch.is_empty() {
            continue;
        }
        let pack_size = std::fs::metadata(&path).map(|m| m.len() as i64).unwrap_or(0);
        for (k, v) in gguf::suggest_model_entry(&arch, &summary, &hw, pack_size) {
            obj.entry(k).or_insert(v);
        }
        tuned += 1;
    }

    if added == 0 && tuned == 0 {
        return Ok((0, 0));
    }
    if let Some(obj) = data.as_object_mut() {
        obj.insert("models".to_string(), Value::Array(models_list));
    }
    let mut text = serde_json::to_string_pretty(&data).map_err(|e| e.to_string())?;
    text.push('\n');
    let err = sudo.write_text_file(&scan.cfg_file, &text);
    if !err.is_empty() {
        return Err(err);
    }
    Ok((added, tuned))
}

/// Fixed wizard width (headless-measured content height drives the window),
/// parity with the original's `setFixedSize` refit in `SetupWizardDialog`.
pub const WIZARD_WIDTH: f32 = 620.0;
const WIZ_FORM_MARGIN: f32 = 12.0;
const WIZ_LABEL_FIELD_GAP: f32 = 10.0;
const WIZ_ROW_HEIGHT: f32 = 26.0;
const WIZ_ROW_GAP: f32 = 6.0;
const WIZ_SPIN_W: f32 = 72.0;
const WIZ_PATH_BTN_W: f32 = 34.0;
const WIZ_PATH_BTN_GAP: f32 = 4.0;
const WIZ_MIN_FIELD_W: f32 = 120.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WizPicker {
    Dir,
    Config,
    Models,
}

pub struct SetupWizardApp {
    shared: Shared,
    detected: DetectedSetup,
    // form fields
    dir: String,
    mode: String,
    port: u16,
    config: String,
    models: String,
    skip_download: bool,
    apply_tuning: bool,
    /// Copy an existing engine config (found elsewhere) to the target path.
    move_config: bool,
    // tuning
    resident_experts: bool,
    budget: i64,
    prompt_cache: i64,
    vram_reserve: i64,
    ram_reserve: i64,
    // install state
    installing: bool,
    install_state: Option<Arc<Mutex<InstallProgress>>>,
    /// Post-setup offer to register unregistered models (skip-download path).
    auto_register: Option<AutoRegisterScan>,
    /// Pending confirmation to stop+disable a leftover systemd service
    /// (command mode; mirrors `_offer_disable_system_service`). Unix-only.
    #[cfg(unix)]
    leftover: Option<LeftoverService>,
    /// The wizard choice held while the leftover-service confirmation is open.
    #[cfg(unix)]
    pending_choice: Option<WizardChoice>,
    /// Notes from `apply_wizard_choice`, shown with the next status message.
    side_notes: Vec<String>,
    status: String,
    status_ok: bool,
    done: bool,
    /// Pending file/folder picker result channel + what it fills.
    picker: Option<(WizPicker, std::sync::mpsc::Receiver<String>)>,
    /// Last content-fit window size we requested (auto-size throttle).
    desired_w: f32,
    desired_h: f32,
    /// Height already communicated to the viewport (refit throttle).
    last_h: f32,
    /// Engine-found state seen last pass (skip checkbox enable/auto-check).
    last_found: Option<bool>,
    /// Set by the Cancel/Close buttons; the host closes the viewport (the
    /// legacy `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
}

fn tuning_int(tuning: &Map<String, Value>, key: &str, default: i64) -> i64 {
    tuning.get(key).and_then(|v| v.as_i64()).unwrap_or(default)
}

impl SetupWizardApp {
    pub(crate) fn new(shared: Shared) -> Self {
        let cfg = shared.config();
        let detected = detect_engine_setup(&cfg, &shared.sudo);
        let mut tuning = cfg.engine_tuning.clone();
        if tuning.is_empty() {
            tuning = crate::gguf::suggest_engine_tuning(&crate::gguf::ensure_hardware());
        }
        let resident_experts = tuning.get("resident-experts").and_then(|v| v.as_bool()).unwrap_or(true);
        let budget = tuning_int(&tuning, "resident-budget-gib", 8);
        let prompt_cache = tuning_int(&tuning, "prompt-cache", 4);
        let vram_reserve = tuning_int(&tuning, "vram-reserve-mib", 1024);
        let ram_reserve = tuning_int(&tuning, "ram-reserve-mib", 1024);
        let mode = if cfg.launch_mode_is_daemon() {
            crate::config::LAUNCH_MODE_DAEMON
        } else {
            crate::config::LAUNCH_MODE_COMMAND
        }
        .to_string();
        let mut app = Self {
            shared,
            detected: detected.clone(),
            dir: detected.install_dir.clone(),
            mode,
            port: detected.port,
            config: detected.config_path.clone(),
            models: detected.models_dir.clone(),
            skip_download: detected.engine_found,
            apply_tuning: true,
            move_config: true,
            resident_experts,
            budget,
            prompt_cache,
            vram_reserve,
            ram_reserve,
            installing: false,
            install_state: None,
            auto_register: None,
            #[cfg(unix)]
            leftover: None,
            #[cfg(unix)]
            pending_choice: None,
            side_notes: Vec::new(),
            status: String::new(),
            status_ok: true,
            done: false,
            picker: None,
            desired_w: WIZARD_WIDTH,
            desired_h: 0.0,
            last_h: 0.0,
            last_found: None,
            should_close: false,
        };
        // Headless measure pass at the exact fixed wizard width: the live
        // window is created at this content height (runtime resizing is not
        // reliable on Wayland) and `render` refits dynamically elsewhere.
        let ctx = egui::Context::default();
        let _ = ctx.fonts_mut(|f| {
            f.layout_no_wrap(
                "warm".to_owned(),
                egui::FontId::proportional(14.0),
                egui::Color32::WHITE,
            )
        });
        let mut input = egui::RawInput::default();
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(WIZARD_WIDTH, 3000.0),
                )),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        out.textures_delta.clear();
        app
    }

    /// Content-fit window size measured by the headless pass.
    pub fn auto_size(&self) -> [f32; 2] {
        [WIZARD_WIDTH, self.desired_h.max(320.0)]
    }

    fn current_tuning(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("resident-experts".into(), Value::from(self.resident_experts));
        m.insert("resident-budget-gib".into(), Value::from(self.budget));
        m.insert("prompt-cache".into(), Value::from(self.prompt_cache));
        m.insert("vram-reserve-mib".into(), Value::from(self.vram_reserve));
        m.insert("ram-reserve-mib".into(), Value::from(self.ram_reserve));
        m
    }

    /// The existing engine config to copy from, if any (mirrors
    /// `_config_source`): the typed config path when it is an existing file,
    /// otherwise the detected `config_found`.
    fn config_source(&self) -> Option<PathBuf> {
        let field = self.config.trim();
        if !field.is_empty() {
            let typed = crate::util::expanduser(field);
            if typed.is_file() {
                return Some(typed);
            }
        }
        let raw = self.detected.config_found.trim();
        if !raw.is_empty() {
            let found = crate::util::expanduser(raw);
            if found.is_file() {
                return Some(found);
            }
        }
        None
    }

    fn on_accept(&mut self) {
        if self.dir.trim().is_empty() {
            self.status = i18n::tr("Enter the engine installation directory.");
            self.status_ok = false;
            return;
        }
        let dir = crate::util::expanduser(self.dir.trim());
        if !dir.is_absolute() {
            self.status = i18n::tr("The engine installation directory must be an absolute path.");
            self.status_ok = false;
            return;
        }
        if self.config.trim().is_empty() {
            self.status = i18n::tr("Enter the engine config file.");
            self.status_ok = false;
            return;
        }
        let config_path = crate::util::expanduser(self.config.trim());
        if !config_path.is_absolute() {
            self.status = i18n::tr("The engine config file must be an absolute path.");
            self.status_ok = false;
            return;
        }
        if self.models.trim().is_empty() {
            self.status = i18n::tr("Enter the models directory.");
            self.status_ok = false;
            return;
        }
        let models = crate::util::expanduser(self.models.trim());
        if !models.is_absolute() {
            self.status = i18n::tr("The models directory must be an absolute path.");
            self.status_ok = false;
            return;
        }
        // Copy an existing config from another location when asked and it
        // differs from the target (mirrors the original's `config_source`).
        let config_source = if self.move_config {
            match self.config_source() {
                Some(src) if src != config_path => src.to_string_lossy().into_owned(),
                _ => String::new(),
            }
        } else {
            String::new()
        };
        let choice = WizardChoice {
            install_dir: dir.to_string_lossy().into_owned(),
            config_path: config_path.to_string_lossy().into_owned(),
            config_source,
            models_dir: models.to_string_lossy().into_owned(),
            port: self.port,
            launch_mode: self.mode.clone(),
            skip_download: self.skip_download,
            engine_tuning: self.current_tuning(),
            apply_tuning_existing: self.apply_tuning,
        };
        match apply_wizard_choice(&self.shared, &choice) {
            Err(e) => {
                self.status = i18n::tr_f("Setup failed: {err}", &[("err", &e)]);
                self.status_ok = false;
                return;
            }
            Ok(notes) => {
                self.side_notes = notes;
                // Command mode: a leftover systemd service of the same name
                // holds the port and misleads — offer to stop+disable it
                // (mirrors `_offer_disable_system_service`). Unix-only.
                #[cfg(unix)]
                if choice.launch_mode == crate::config::LAUNCH_MODE_COMMAND {
                    let svc = service_name(&self.shared);
                    if let Some(info) = check_leftover_service(&svc) {
                        self.pending_choice = Some(choice);
                        self.leftover = Some(info);
                        return; // the confirmation UI continues the flow
                    }
                }
                self.proceed_after_apply(choice);
            }
        }
    }

    /// Continue after `apply_wizard_choice`: skip-download status + the model
    /// registration offer, or start the engine install.
    fn proceed_after_apply(&mut self, choice: WizardChoice) {
        if choice.skip_download {
            let base = i18n::tr("Setup settings saved. Download a model to start the engine.");
            self.status = if self.side_notes.is_empty() {
                base
            } else {
                format!("{} {base}", self.side_notes.join(" "))
            };
            self.status_ok = true;
            // Offer to register models found but not yet in the engine config.
            let scan_cfg = self.shared.config();
            match scan_unregistered_models(&scan_cfg, &self.shared.sudo) {
                Some(scan) if !scan.is_empty() => {
                    self.auto_register = Some(scan);
                }
                _ => self.finalize_skip_setup(),
            }
            return;
        }
        // Install the engine: fetch the latest release, then install.
        self.start_install(&choice);
    }

    /// Answer the leftover-service confirmation: optionally stop+disable the
    /// service, then continue the setup flow. Unix-only.
    #[cfg(unix)]
    fn confirm_leftover(&mut self, stop_and_disable: bool) {
        let info = self.leftover.take();
        let choice = self.pending_choice.take();
        let (Some(info), Some(choice)) = (info, choice) else {
            return;
        };
        if stop_and_disable {
            if self.shared.sudo.password().is_empty() {
                crate::util::warn(
                    "The systemd service was left enabled: the administrator password was not provided.",
                );
            } else {
                match disable_leftover_service(&info, &self.shared.sudo) {
                    Ok(()) => self.side_notes.push(i18n::tr_f(
                        "The systemd service «{service}» was stopped and disabled.",
                        &[("service", &info.service)],
                    )),
                    Err(e) => self.side_notes.push(i18n::tr_f(
                        "The systemd service could not be disabled: {err}",
                        &[("err", &e)],
                    )),
                }
            }
        }
        self.proceed_after_apply(choice);
    }

    /// Whether the leftover-service confirmation is pending (Unix-only
    /// concept; always false elsewhere).
    fn leftover_pending(&self) -> bool {
        #[cfg(unix)]
        {
            self.leftover.is_some()
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// Finish the skip-download setup: mark done and open the Models Manager
    /// (mirrors the original's post-setup `open_models_manager`).
    fn finalize_skip_setup(&mut self) {
        self.done = true;
        self.shared.open_dialog(crate::ui::DialogKind::Models);
    }

    /// Confirm the auto-register offer: add/tune models, then finalize.
    fn confirm_auto_register(&mut self, add: bool) {
        if add {
            if let Some(scan) = self.auto_register.take() {
                match execute_auto_register(&self.shared.sudo, &scan) {
                    Ok((added, tuned)) => {
                        if added == 0 && tuned == 0 {
                            self.status = i18n::tr("Setup settings saved.");
                        } else {
                            let mut msg = i18n::tr_f("Added {count} models to the engine config.", &[("count", &added.to_string())]);
                            if tuned > 0 {
                                msg.push(' ');
                                msg.push_str(&i18n::tr_f("Configured {count} entries for this hardware.", &[("count", &tuned.to_string())]));
                            }
                            self.status = msg;
                            self.status_ok = true;
                        }
                    }
                    Err(e) => {
                        self.status = i18n::tr_f("Models could not be added to the engine config: {err}", &[("err", &e)]);
                        self.status_ok = false;
                    }
                }
            }
        }
        self.finalize_skip_setup();
    }

    fn start_install(&mut self, choice: &WizardChoice) {
        if self.installing {
            return;
        }
        self.installing = true;
        self.status = i18n::tr("Fetching the latest engine release…");
        let state = Arc::new(Mutex::new(InstallProgress::default()));
        self.install_state = Some(state.clone());
        let rt = self.shared.rt.clone();
        let service = self.shared.with_config(|c| {
            if c.service.trim().is_empty() {
                paths::DEFAULT_SERVICE.to_string()
            } else {
                c.service.trim().to_string()
            }
        });
        let target = crate::util::expanduser(&choice.install_dir);
        let config_path = crate::util::expanduser(&choice.config_path);
        let tuning = choice.engine_tuning.clone();
        let port = choice.port;
        // Install mode follows the chosen launch mode (mirrors the original's
        // `_engine_setup_plan`: command → fresh_command, else fresh_unit).
        // On Windows systemd units do not exist, so installs are always
        // command-mode.
        let install_mode = {
            #[cfg(windows)]
            {
                InstallMode::FreshCommand
            }
            #[cfg(unix)]
            {
                if choice.launch_mode == crate::config::LAUNCH_MODE_COMMAND {
                    InstallMode::FreshCommand
                } else {
                    InstallMode::FreshUnit
                }
            }
        };
        let models_dir = if choice.models_dir.trim().is_empty() {
            None
        } else {
            Some(crate::util::expanduser(&choice.models_dir))
        };
        let shared = self.shared.clone();
        let activity = self.shared.activity.clone();
        rt.spawn(async move {
            // Keep the tray icon animated while fetch + install run.
            let _guard = crate::ui::ActivityGuard::new(activity);
            // Fetch latest release.
            let (version, url) = match engine_update::fetch_remote_engine_info(paths::ENGINE_REPO_URL).await {
                Ok(v) => v,
                Err(e) => {
                    if let Ok(mut s) = state.lock() {
                        s.done = true;
                        s.ok = false;
                        s.error = e;
                    }
                    return;
                }
            };
            let Some(url) = url else {
                if let Ok(mut s) = state.lock() {
                    s.done = true;
                    s.ok = false;
                    s.error = "no engine build for this architecture".to_string();
                }
                return;
            };
            let spec = InstallSpec {
                download_url: url,
                version: version.clone(),
                service: service.clone(),
                mode: install_mode,
                target_dir: target.clone(),
                exec_path: None,
                port,
                unit_path: None,
                restart_backend: false,
                config_path: Some(config_path.clone()),
                models_dir,
                tuning: Some(tuning),
                lazy: false,
            };
            let _ = engine_update::install_engine(spec, &shared.sudo, state).await;
        });
    }
}

/// Label for the daemon launch mode in the wizard: systemd units on Unix,
/// Windows services (SCM) on Windows.
fn daemon_label() -> &'static str {
    #[cfg(windows)]
    {
        "Windows service (SCM)"
    }
    #[cfg(unix)]
    {
        "System service (systemd)"
    }
}

impl SetupWizardApp {
    /// Drain a pending file/folder picker result into the matching field.
    fn drain_picker(&mut self) {
        if let Some((target, rx)) = self.picker.take() {
            match rx.try_recv() {
                Ok(path) => match target {
                    WizPicker::Dir => self.dir = path,
                    WizPicker::Config => self.config = path,
                    WizPicker::Models => self.models = path,
                },
                Err(_) => self.picker = Some((target, rx)),
            }
        }
    }

    /// Whether the engine binary (or a VERSION marker) exists in the target dir.
    fn engine_found_now(&self) -> bool {
        let raw = self.dir.trim();
        if raw.is_empty() {
            return false;
        }
        let target = crate::util::expanduser(raw);
        engine_update::engine_bin_path(&target).is_file() || target.join("VERSION").is_file()
    }

    /// Render the dialog into `ui` (host viewport or legacy window).
    pub fn render(&mut self, ui: &mut Ui) {
        // Escape closes the dialog (Qt QDialog reject parity).
        if super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }
        self.drain_picker();

        if self.installing {
            ui.ctx().request_repaint();
            let install_done = self
                .install_state
                .as_ref()
                .and_then(|state| state.lock().ok().map(|s| s.clone()))
                .filter(|s| s.done);
            if let Some(s) = install_done {
                self.installing = false;
                if s.ok {
                    let base = i18n::tr("Engine installed.");
                    self.status = if self.side_notes.is_empty() {
                        base
                    } else {
                        format!("{} {base}", self.side_notes.join(" "))
                    };
                    self.status_ok = true;
                    self.done = true;
                } else {
                    self.status = i18n::tr_f("Engine install failed: {err}", &[("err", &s.error)]);
                    self.status_ok = false;
                }
            }
        }

        // Sync parity (`_sync`): auto-check/disable the skip checkbox from the
        // engine-found state; keep user toggles otherwise.
        let found = self.engine_found_now();
        if self.last_found != Some(found) {
            if found {
                self.skip_download = true;
            } else if self.skip_download {
                self.skip_download = false;
            }
            self.last_found = Some(found);
        }

        let mut dir = self.dir.clone();
        let mut mode = self.mode.clone();
        let mut port = self.port;
        let mut config = self.config.clone();
        let mut models = self.models.clone();
        let mut skip = self.skip_download;
        let mut move_cb = self.move_config;
        let mut apply_cb = self.apply_tuning;
        let mut experts = self.resident_experts;
        let mut budget = self.budget;
        let mut prompt_cache = self.prompt_cache;
        let mut vram_reserve = self.vram_reserve;
        let mut ram_reserve = self.ram_reserve;

        let src_before = wiz_config_source(&config, &self.detected);
        let dest_path = wiz_path_or_none(&config);
        let dest_is_file = dest_path.as_ref().map(|p| p.is_file()).unwrap_or(false);
        let moving = match (src_before.as_ref(), dest_path.as_ref()) {
            (Some(s), Some(d)) => s != d,
            _ => false,
        };
        let apply_visible = dest_is_file;

        let move_dest_display = dest_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| paths::engine_default_config().to_string_lossy().into_owned());

        // Labels measured for the right-aligned QGridLayout column 0.
        let mut labels: Vec<String> = vec![
            i18n::tr("Engine installation directory:"),
            i18n::tr("Launch mode:"),
            i18n::tr("Engine port:"),
            i18n::tr("Engine config file:"),
            i18n::tr("Models directory:"),
            i18n::tr("Keep experts in RAM:"),
            i18n::tr("Expert budget (GiB):"),
            i18n::tr("Prompt cache (prompts):"),
            i18n::tr("VRAM reserve (MiB):"),
            i18n::tr("RAM reserve (MiB):"),
        ];
        let move_label = i18n::tr_f(
            "Move the engine config to {path}:",
            &[("path", &move_dest_display)],
        );
        if moving {
            labels.push(move_label.clone());
        }
        let apply_label = i18n::tr("Append engine parameters to the config:");
        if apply_visible {
            labels.push(apply_label.clone());
        }

        let mut close = false;
        let mut accept_clicked = false;
        #[cfg(unix)]
        let mut leftover_action: Option<bool> = None;
        #[cfg(not(unix))]
        let leftover_action: Option<bool> = None;
        let mut auto_action: Option<bool> = None;
        let mut picker_req: Option<(WizPicker, bool, String, String)> = None;

        let detected = self.detected.clone();
        let installed = self.installing;
        let done = self.done;
        let leftover_pending = self.leftover_pending();
        let skip_enabled = found;
        let skip_label = i18n::tr("Basalt already installed — don't download");
        let cancel_label = if done {
            i18n::tr("Close")
        } else {
            i18n::tr("Cancel")
        };
        let ok_enabled = !installed && !done && !leftover_pending;

        // Bottom bar: skip checkbox left, OK/Cancel right (original `buttons`
        // row). `right_to_left` lays widgets out from the right edge, so add
        // Cancel first to keep OK on the left of Cancel like the original.
        let bar_ir = egui::Panel::bottom("wizard_bar").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_enabled(
                    skip_enabled,
                    egui::Checkbox::new(&mut skip, skip_label),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(cancel_label).clicked() {
                        close = true;
                    }
                    let ok_label = if skip {
                        i18n::tr("Save settings")
                    } else {
                        i18n::tr("Install the engine")
                    };
                    if ui
                        .add_enabled(ok_enabled, egui::Button::new(ok_label))
                        .clicked()
                    {
                        accept_clicked = true;
                    }
                });
            });
            ui.add_space(2.0);
        });

        let mut content_h = 0.0;

        egui::CentralPanel::default()
            .frame(egui::Frame::new().inner_margin(WIZ_FORM_MARGIN))
            .show(ui, |ui| {
                let content_ir = ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = WIZ_ROW_GAP;

                    // Head sentence (original `_head_lbl`; word-wrapped).
                    ui.horizontal_wrapped(|ui| {
                        ui.label(i18n::tr(
                            "Choose where the engine, its config file and the models live — nothing will be downloaded until you confirm.",
                        ));
                    });
                    ui.add_space(2.0);

                    let inner_w = ui.available_width();
                    let label_meas = wiz_measure_labels(ui, &labels) + 1.0;
                    let label_w = label_meas.min(
                        (inner_w - WIZ_MIN_FIELD_W - WIZ_LABEL_FIELD_GAP).max(0.0),
                    );
                    let field_w = (inner_w - label_w - WIZ_LABEL_FIELD_GAP).max(0.0);

                    // 1. installation directory + browse
                    wiz_form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Engine installation directory:"),
                        None,
                        |ui| {
                            let initial = dir.clone();
                            wiz_path_row(
                                ui,
                                field_w,
                                &mut dir,
                                WizPicker::Dir,
                                true,
                                &i18n::tr("Engine installation directory:"),
                                initial,
                                &mut picker_req,
                            );
                        },
                    );

                    // 2. launch mode combo
                    wiz_form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Launch mode:"),
                        None,
                        |ui| {
                            let selected = if mode == crate::config::LAUNCH_MODE_COMMAND {
                                i18n::tr("Launch command (run by the app)")
                            } else {
                                i18n::tr(daemon_label())
                            };
                            egui::ComboBox::from_id_salt("wiz_mode")
                                .selected_text(selected)
                                .width(field_w)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut mode,
                                        crate::config::LAUNCH_MODE_DAEMON.to_string(),
                                        i18n::tr(daemon_label()),
                                    );
                                    ui.selectable_value(
                                        &mut mode,
                                        crate::config::LAUNCH_MODE_COMMAND.to_string(),
                                        i18n::tr("Launch command (run by the app)"),
                                    );
                                });
                        },
                    );

                    // 3. compact engine port spin
                    wiz_form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Engine port:"),
                        None,
                        |ui| {
                            let mut p = port as i64;
                            if ui
                                .add(
                                    egui::DragValue::new(&mut p)
                                        .range(1..=65535)
                                        .speed(1)
                                        .min_size(egui::vec2(WIZ_SPIN_W, 0.0)),
                                )
                                .changed()
                            {
                                port = p.clamp(1, 65535) as u16;
                            }
                        },
                    );

                    // 4. config file + browse
                    wiz_form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Engine config file:"),
                        None,
                        |ui| {
                            let initial = if config.trim().is_empty() {
                                paths::home_dir().to_string_lossy().into_owned()
                            } else {
                                config.clone()
                            };
                            wiz_path_row(
                                ui,
                                field_w,
                                &mut config,
                                WizPicker::Config,
                                false,
                                &i18n::tr("Engine config file:"),
                                initial,
                                &mut picker_req,
                            );
                        },
                    );

                    // 5. hidden move-config row (visible when a source config
                    // exists at a different path); dynamic label.
                    if moving {
                        let changed = wiz_form_row(
                            ui,
                            label_w,
                            field_w,
                            &move_label,
                            None,
                            |ui| ui.checkbox(&mut move_cb, "").changed(),
                        );
                        // `_on_move_toggled`: swap the config path when the
                        // current one is the source/default counterpart.
                        if changed {
                            if let Some(src) = src_before.clone() {
                                let default = paths::engine_default_config();
                                let cur = crate::util::expanduser(config.trim());
                                if move_cb && cur == src {
                                    config = default.to_string_lossy().into_owned();
                                } else if !move_cb && cur == default {
                                    config = src.to_string_lossy().into_owned();
                                }
                            }
                        }
                    }

                    // 6. hidden apply-tuning row (visible when the target config
                    // already exists).
                    if apply_visible {
                        wiz_form_row(
                            ui,
                            label_w,
                            field_w,
                            &apply_label,
                            None,
                            |ui| {
                                ui.checkbox(&mut apply_cb, "");
                            },
                        );
                    }

                    // 7. models directory + browse
                    wiz_form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Models directory:"),
                        None,
                        |ui| {
                            let initial = models.clone();
                            wiz_path_row(
                                ui,
                                field_w,
                                &mut models,
                                WizPicker::Models,
                                true,
                                &i18n::tr("Models directory:"),
                                initial,
                                &mut picker_req,
                            );
                        },
                    );

                    // Tuning block title + intro span both columns.
                    ui.add_space(2.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(i18n::tr(
                                "Engine parameters (global for all models)",
                            ))
                            .strong(),
                        );
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(i18n::tr(
                            "Suggested from this computer's hardware — adjust if needed.",
                        ));
                    });

                    // 8-12. tuning rows with 50-char wrapped tooltips on
                    // label+field (original `add_tuning_row`).
                    let experts_enabled = !apply_visible || apply_cb;
                    wiz_form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Keep experts in RAM:"),
                        Some(i18n::tr(
                            "MoE experts stay resident in system RAM instead of being read from disk on every request.",
                        )),
                        |ui| {
                            ui.add_enabled(experts_enabled, egui::Checkbox::new(&mut experts, ""))
                                .changed();
                        },
                    );
                    wiz_form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Expert budget (GiB):"),
                        Some(i18n::tr(
                            "How much system RAM the engine may keep for experts; suggested from the machine's memory (up to 1/8 of it).",
                        )),
                        |ui| {
                            ui.add_enabled_ui(experts_enabled && experts, |ui| {
                                let mut b = budget;
                                if ui
                                    .add(
                                        egui::DragValue::new(&mut b)
                                            .range(0..=4096)
                                            .speed(1)
                                            .min_size(egui::vec2(WIZ_SPIN_W, 0.0)),
                                    )
                                    .changed()
                                {
                                    budget = b;
                                }
                            });
                        },
                    );
                    wiz_form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("Prompt cache (prompts):"),
                        Some(i18n::tr(
                            "How many recent prompts the engine keeps cached for prefix reuse; suggested from the free RAM (one more per 32 GiB).",
                        )),
                        |ui| {
                            ui.add_enabled_ui(experts_enabled, |ui| {
                                let mut c = prompt_cache;
                                if ui
                                    .add(
                                        egui::DragValue::new(&mut c)
                                            .range(0..=4096)
                                            .speed(1)
                                            .min_size(egui::vec2(WIZ_SPIN_W, 0.0)),
                                    )
                                    .changed()
                                {
                                    prompt_cache = c;
                                }
                            });
                        },
                    );
                    wiz_form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("VRAM reserve (MiB):"),
                        Some(i18n::tr(
                            "Video memory reserved for the engine; suggested as 5% of the total VRAM.",
                        )),
                        |ui| {
                            ui.add_enabled_ui(experts_enabled, |ui| {
                                let mut v = vram_reserve;
                                if ui
                                    .add(
                                        egui::DragValue::new(&mut v)
                                            .range(0..=1048576)
                                            .speed(1)
                                            .min_size(egui::vec2(WIZ_SPIN_W, 0.0)),
                                    )
                                    .changed()
                                {
                                    vram_reserve = v;
                                }
                            });
                        },
                    );
                    wiz_form_row(
                        ui,
                        label_w,
                        field_w,
                        &i18n::tr("RAM reserve (MiB):"),
                        Some(i18n::tr(
                            "System memory reserved for the engine; suggested as ~1% of the total memory (1-4 GiB).",
                        )),
                        |ui| {
                            ui.add_enabled_ui(experts_enabled, |ui| {
                                let mut r = ram_reserve;
                                if ui
                                    .add(
                                        egui::DragValue::new(&mut r)
                                            .range(0..=1048576)
                                            .speed(1)
                                            .min_size(egui::vec2(WIZ_SPIN_W, 0.0)),
                                    )
                                    .changed()
                                {
                                    ram_reserve = r;
                                }
                            });
                        },
                    );

                    // Summary bullet list (original `summary_lbl` rich text).
                    let src_after = wiz_config_source(&config, &detected);
                    let dest_after = wiz_path_or_none(&config);
                    let moving_after = match (src_after.as_ref(), dest_after.as_ref()) {
                        (Some(s), Some(d)) => s != d,
                        _ => false,
                    };
                    let mut lines: Vec<String> = Vec::new();
                    if moving_after && move_cb {
                        lines.push(i18n::tr(
                            "Engine config: a copy will be moved to the new path, the original file stays untouched",
                        ));
                    } else if let Some(dest) = &dest_after {
                        if dest.is_file() {
                            if apply_cb {
                                lines.push(i18n::tr(
                                    "Engine config already exists, engine parameters will be merged into it",
                                ));
                            } else {
                                lines.push(i18n::tr(
                                    "Engine config already exists, it will not be overwritten",
                                ));
                            }
                        } else {
                            lines.push(i18n::tr_f(
                                "Engine config will be created (port {port})",
                                &[("port", &port.to_string())],
                            ));
                        }
                    }
                    if !lines.is_empty() {
                        ui.add_space(2.0);
                        for line in &lines {
                            ui.horizontal_wrapped(|ui| {
                                ui.label("•");
                                ui.label(line);
                            });
                        }
                    }

                    // Install progress.
                    if installed {
                        if let Some(state) = &self.install_state {
                            if let Ok(s) = state.lock() {
                                ui.add_space(4.0);
                                ui.add(
                                    egui::ProgressBar::new(s.pct as f32 / 100.0)
                                        .text(format!("{}%", s.pct)),
                                );
                                ui.label(&s.phase);
                            }
                        }
                    }

                    if !self.status.is_empty() {
                        let color = if self.status_ok {
                            egui::Color32::GREEN
                        } else {
                            egui::Color32::RED
                        };
                        ui.add_space(4.0);
                        ui.colored_label(color, &self.status);
                    }

                    // Leftover systemd service confirmation (command mode;
                    // mirrors the original's `_offer_disable_system_service`).
                    #[cfg(unix)]
                    if let Some(info) = self.leftover.clone() {
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new(i18n::tr("Engine Service")).strong());
                        let question = i18n::tr_f(
                            "The systemd service «{service}» is still installed on this system. Stop and disable it so the app can run the engine with its own launch command?",
                            &[("service", &info.service)],
                        );
                        ui.label(question);
                        ui.horizontal(|ui| {
                            if ui.button(i18n::tr("Stop and disable")).clicked() {
                                leftover_action = Some(true);
                            }
                            if ui.button(i18n::tr("Leave enabled")).clicked() {
                                leftover_action = Some(false);
                            }
                        });
                    }

                    // Post-setup offer to register unregistered models.
                    if let Some(scan) = self.auto_register.clone().filter(|_| !done) {
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new(i18n::tr("Missing Models")).strong());
                        let missing = scan.missing.len();
                        let bare = scan.bare_count;
                        let dir_s = scan.models_dir.to_string_lossy().into_owned();
                        let text = if missing > 0 && bare > 0 {
                            i18n::tr_f(
                                "Found {count} model files in {dir} that are not in the engine config, and {bare} entries without hardware-tuned parameters. Add and configure them?",
                                &[
                                    ("count", &missing.to_string()),
                                    ("dir", &dir_s),
                                    ("bare", &bare.to_string()),
                                ],
                            )
                        } else if missing > 0 {
                            i18n::tr_f(
                                "Found {count} model files in {dir} that are not in the engine config. Add them to the config?",
                                &[
                                    ("count", &missing.to_string()),
                                    ("dir", &dir_s),
                                ],
                            )
                        } else {
                            i18n::tr_f(
                                "{bare} model entries in the engine config have no parameters tuned for this machine. Configure them for this hardware?",
                                &[("bare", &bare.to_string())],
                            )
                        };
                        ui.label(text);
                        ui.horizontal(|ui| {
                            if ui.button(i18n::tr("Add models")).clicked() {
                                auto_action = Some(true);
                            }
                            if ui.button(i18n::tr("Skip")).clicked() {
                                auto_action = Some(false);
                            }
                        });
                    }
                });
                content_h = content_ir.response.rect.height();
            });

        // Commit form edits.
        self.dir = dir;
        self.mode = mode;
        self.port = port;
        self.config = config;
        self.models = models;
        self.skip_download = skip;
        self.move_config = move_cb;
        self.apply_tuning = apply_cb;
        self.resident_experts = experts;
        self.budget = budget;
        self.prompt_cache = prompt_cache;
        self.vram_reserve = vram_reserve;
        self.ram_reserve = ram_reserve;

        // Open a picked-file dialog (picker result drains next pass).
        if let Some((target, dir_pick, title, initial)) = picker_req {
            let (tx, rx) = std::sync::mpsc::channel();
            self.picker = Some((target, rx));
            self.shared.open_dialog(crate::ui::DialogKind::FilePicker {
                dir: dir_pick,
                title,
                initial,
                tx,
            });
        }

        #[cfg(unix)]
        if let Some(stop) = leftover_action {
            self.confirm_leftover(stop);
        }
        #[cfg(not(unix))]
        let _ = leftover_action;
        if let Some(add) = auto_action {
            self.confirm_auto_register(add);
        }

        // Content-fit height refit (original `_refit` after `_sync`): height =
        // content + bottom bar + margins, no leftover slack.
        self.desired_h = (content_h + bar_ir.response.rect.height() + WIZ_FORM_MARGIN * 2.0)
            .max(320.0);
        self.desired_w = WIZARD_WIDTH;
        // Fixed-size dialog: re-assert the content-fit size against the
        // compositor (KWin's remember-window-position scripts may restore a
        // stale remembered size over the requested one right after mapping).
        let actual = ui.ctx().input(|i| i.viewport_rect().size());
        if self.last_h == 0.0 {
            self.last_h = self.desired_h;
        } else if crate::ui::fixed_size_refit_needed(
            WIZARD_WIDTH,
            self.desired_h,
            self.last_h,
            actual.x,
            actual.y,
        ) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(
                egui::vec2(WIZARD_WIDTH, self.desired_h),
            ));
            self.last_h = self.desired_h;
        }

        if accept_clicked {
            self.on_accept();
        }
        if close {
            self.should_close = true;
        }
    }
}

/// Existing engine config source for a config-path field (original
/// `_config_source`): the typed path when it exists, else the detected
/// `config_found` when that exists.
fn wiz_config_source(config_field: &str, detected: &DetectedSetup) -> Option<PathBuf> {
    let field = config_field.trim();
    if !field.is_empty() {
        let typed = crate::util::expanduser(field);
        if typed.is_file() {
            return Some(typed);
        }
    }
    let raw = detected.config_found.trim();
    if !raw.is_empty() {
        let found = crate::util::expanduser(raw);
        if found.is_file() {
            return Some(found);
        }
    }
    None
}

/// Expanded config path, or None when the field is empty.
fn wiz_path_or_none(field: &str) -> Option<PathBuf> {
    let f = field.trim();
    if f.is_empty() {
        None
    } else {
        Some(crate::util::expanduser(f))
    }
}

fn wiz_measure_labels(ui: &Ui, labels: &[String]) -> f32 {
    let font_id = egui::TextStyle::Body.resolve(ui.style());
    let mut w = 0.0f32;
    ui.ctx().fonts_mut(|f| {
        for s in labels {
            let galley = f.layout_no_wrap(s.clone(), font_id.clone(), egui::Color32::WHITE);
            w = w.max(galley.size().x);
        }
    });
    w
}

fn wiz_form_row<R>(
    ui: &mut Ui,
    label_w: f32,
    field_w: f32,
    label: &str,
    tip: Option<String>,
    body: impl FnOnce(&mut Ui) -> R,
) -> R {
    let mut result = None;
    let tip_wrapped = tip.map(|t| i18n::wrap_tip(&t, 50));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = WIZ_LABEL_FIELD_GAP;
        let label_resp = ui
            .allocate_ui_with_layout(
                egui::vec2(label_w, WIZ_ROW_HEIGHT),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| ui.add(egui::Label::new(label).truncate()),
            )
            .inner;
        let field_ir = ui.allocate_ui_with_layout(
            egui::vec2(field_w, WIZ_ROW_HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            body,
        );
        if let Some(t) = &tip_wrapped {
            label_resp.on_hover_text(t);
            ui.interact(
                field_ir.response.rect,
                ui.scope_id().with(("wizard_tip", label)),
                egui::Sense::hover(),
            )
            .on_hover_text(t);
        }
        result = Some(field_ir.inner);
    });
    result.expect("wizard form_row body runs immediately")
}

#[allow(clippy::too_many_arguments)]
fn wiz_path_row(
    ui: &mut Ui,
    field_w: f32,
    value: &mut String,
    target: WizPicker,
    dir: bool,
    title: &str,
    initial: String,
    request: &mut Option<(WizPicker, bool, String, String)>,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = WIZ_PATH_BTN_GAP;
        let edit_w = (field_w - WIZ_PATH_BTN_W - WIZ_PATH_BTN_GAP).max(60.0);
        ui.add(egui::TextEdit::singleline(value).desired_width(edit_w));
        if ui
            .add(
                egui::Button::new("…")
                    .min_size(egui::vec2(WIZ_PATH_BTN_W, WIZ_ROW_HEIGHT)),
            )
            .clicked()
        {
            *request = Some((target, dir, title.to_string(), initial));
        }
    });
}




#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn migrate_makes_model_paths_absolute() {
        let dir = tmp_dir("bm_wiz_migrate");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let source = dir.join("config.json");
        std::fs::write(&source, r#"{"models": [{"model": "sub/m.basalt", "alias": "m"}]}"#).unwrap();
        let dest = dir.join("new").join("config.json");
        let sudo = Sudo::new("");
        migrate_engine_config(&source, &dest, &sudo).unwrap();

        let dest_text = std::fs::read_to_string(&dest).unwrap();
        let dest_json: Value = serde_json::from_str(&dest_text).unwrap();
        let model = dest_json["models"][0]["model"].as_str().unwrap().to_string();
        assert!(Path::new(&model).is_absolute(), "model should be absolute: {model}");
        assert!(model.ends_with("sub/m.basalt"), "model: {model}");
        // The source is left untouched (still relative).
        let src_text = std::fs::read_to_string(&source).unwrap();
        assert!(src_text.contains("\"sub/m.basalt\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrate_rejects_non_json() {
        let dir = tmp_dir("bm_wiz_migrate_bad");
        let source = dir.join("config.json");
        std::fs::write(&source, b"not json").unwrap();
        let dest = dir.join("out.json");
        let sudo = Sudo::new("");
        assert!(migrate_engine_config(&source, &dest, &sudo).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scan_setup(dir: &Path, listed: Value) -> (Config, PathBuf, PathBuf) {
        let models_dir = dir.join("models");
        std::fs::create_dir_all(&models_dir).unwrap();
        std::fs::write(models_dir.join("a.basalt"), b"x").unwrap();
        std::fs::write(models_dir.join("b.basalt"), b"x").unwrap();
        let cfg_file = dir.join("basalt_config.json");
        std::fs::write(&cfg_file, serde_json::to_string_pretty(&listed).unwrap()).unwrap();
        let mut cfg = Config::default();
        cfg.basalt_config = cfg_file.to_string_lossy().into_owned();
        cfg.models_dir = models_dir.to_string_lossy().into_owned();
        (cfg, cfg_file, models_dir)
    }

    #[test]
    fn scan_finds_missing_models() {
        let dir = tmp_dir("bm_wiz_scan");
        let a = dir.join("models").join("a.basalt");
        let listed = serde_json::json!({
            "models": [ { "model": a.to_string_lossy(), "alias": "a", "kv": 8 } ]
        });
        let (cfg, _cfg_file, _models) = scan_setup(&dir, listed);
        let sudo = Sudo::new("");
        let scan = scan_unregistered_models(&cfg, &sudo).expect("should find missing b");
        assert_eq!(scan.missing.len(), 1);
        assert!(scan.missing[0].to_string_lossy().ends_with("b.basalt"));
        assert_eq!(scan.bare_count, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_detects_bare_entries() {
        let dir = tmp_dir("bm_wiz_bare");
        let a = dir.join("models").join("a.basalt");
        let b = dir.join("models").join("b.basalt");
        // Both listed but with no tuning params → bare (nothing missing).
        let listed = serde_json::json!({
            "models": [
                { "model": a.to_string_lossy(), "alias": "a" },
                { "model": b.to_string_lossy(), "alias": "b" }
            ]
        });
        let (cfg, _cfg_file, _models) = scan_setup(&dir, listed);
        let sudo = Sudo::new("");
        let scan = scan_unregistered_models(&cfg, &sudo).expect("should find bare entries");
        assert_eq!(scan.missing.len(), 0);
        assert_eq!(scan.bare_count, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_none_when_all_registered() {
        let dir = tmp_dir("bm_wiz_done");
        let a = dir.join("models").join("a.basalt");
        let b = dir.join("models").join("b.basalt");
        let listed = serde_json::json!({
            "models": [
                { "model": a.to_string_lossy(), "alias": "a", "kv": 8 },
                { "model": b.to_string_lossy(), "alias": "b", "kv": 8 }
            ]
        });
        let (cfg, _cfg_file, _models) = scan_setup(&dir, listed);
        let sudo = Sudo::new("");
        assert!(scan_unregistered_models(&cfg, &sudo).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn execute_adds_missing_models() {
        let dir = tmp_dir("bm_wiz_exec");
        let a = dir.join("models").join("a.basalt");
        let listed = serde_json::json!({
            "models": [ { "model": a.to_string_lossy(), "alias": "a", "kv": 8 } ]
        });
        let (cfg, cfg_file, _models) = scan_setup(&dir, listed);
        let sudo = Sudo::new("");
        let scan = scan_unregistered_models(&cfg, &sudo).unwrap();
        let (added, _tuned) = execute_auto_register(&sudo, &scan).unwrap();
        assert_eq!(added, 1);
        let (raw, _) = sudo.read_text_file(&cfg_file);
        let data: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(data["models"].as_array().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
