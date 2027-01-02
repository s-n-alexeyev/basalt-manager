//! Engine diagnostics: run the engine's own `config check --json`,
//! `doctor --json` and `--gpu-plan` and parse their output for the Models
//! checks / preflight flows. Mirrors the pure parts of `preflight.go`
//! (`runBasaltConfigCheck`, `runBasaltDoctor`, `runModelMemoryDryRun`,
//! `parsePlanKVAndMemory`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use crate::config::Config;
use crate::i18n;
use crate::service;
use crate::sudo::Sudo;
use crate::util::{expanduser, split_command_line};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DoctorCheck {
    pub id: String,
    pub status: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DoctorReport {
    pub schema: i64,
    pub ok: bool,
    pub checks: Vec<DoctorCheck>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigCheckError {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigCheckReport {
    pub file: String,
    pub ok: bool,
    pub errors: Vec<ConfigCheckError>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContextLimit {
    pub starts: u64,
    pub fits: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuPlanSummary {
    pub verdict: String,
    pub why: String,
    pub supported_kv: Vec<String>,
    pub default_kv: String,
    pub total_experts: u64,
    pub expert_total_bytes: u64,
    pub vram_experts: u64,
    pub vram_experts_full: u64,
    pub vram_share: f64,
    pub card_used_mib: u64,
    pub card_total_mib: u64,
    pub host_experts: u64,
    pub host_total_gib: f64,
    pub host_available_gib: f64,
    pub largest_context: BTreeMap<String, ContextLimit>,
}

/// Manager-side readiness checks (not the engine's own doctor): the pieces
/// the manager installs/repairs before starting the engine (user request
/// 02.01.2027: the start-check dialog must cover `uv` and the engine
/// itself).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagerChecks {
    /// Resolved `uv` (`path`, `--version` output) or `None` when no uv runs.
    pub uv: Option<(PathBuf, String)>,
    /// The engine binary was resolved (the engine is installed).
    pub engine_installed: bool,
}

/// Result of running the diagnostic commands for one config text.
#[derive(Debug, Clone, Default)]
pub struct PreflightReport {
    /// The engine binary was found and at least one command could be attempted.
    pub available: bool,
    pub config: Option<ConfigCheckReport>,
    pub doctor: Option<DoctorReport>,
    pub gpu: Option<GpuPlanSummary>,
    pub gpu_model: String,
    /// Manager-side checks (uv, engine installed); filled by the caller that
    /// has the `Shared`/`Sudo` context.
    pub manager: ManagerChecks,
}

#[derive(Deserialize)]
struct DoctorRaw {
    #[serde(default)]
    schema: i64,
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    checks: Vec<DoctorCheckRaw>,
}

#[derive(Deserialize)]
struct DoctorCheckRaw {
    #[serde(default)]
    id: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
struct ConfigCheckRaw {
    #[serde(default)]
    file: String,
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    errors: Vec<ConfigCheckErrorRaw>,
}

#[derive(Deserialize)]
struct ConfigCheckErrorRaw {
    #[serde(default)]
    path: String,
    #[serde(default)]
    message: String,
}

/// Parse `basalt doctor --json`.
pub fn parse_doctor_json(raw: &str) -> Option<DoctorReport> {
    let doc: DoctorRaw = serde_json::from_str(raw).ok()?;
    if doc.schema == 0 {
        return None;
    }
    Some(DoctorReport {
        schema: doc.schema,
        ok: doc.ok,
        checks: doc
            .checks
            .into_iter()
            .map(|c| DoctorCheck {
                id: c.id,
                status: c.status,
                message: c.message,
            })
            .collect(),
    })
}

/// Parse `basalt config check <file> --json`.
pub fn parse_config_check_json(raw: &str) -> Option<ConfigCheckReport> {
    let doc: ConfigCheckRaw = serde_json::from_str(raw).ok()?;
    Some(ConfigCheckReport {
        file: doc.file,
        ok: doc.ok,
        errors: doc
            .errors
            .into_iter()
            .map(|e| ConfigCheckError {
                path: e.path,
                message: e.message,
            })
            .collect(),
    })
}

fn bytes_to_mib(v: f64) -> u64 {
    ((v / (1024.0 * 1024.0)) * 1.0).round() as u64
}

fn bytes_to_gib10(v: f64) -> f64 {
    ((v / (1024.0 * 1024.0 * 1024.0)) * 10.0).round() / 10.0
}

/// Parse `basalt --gpu-plan ...` JSON, mirroring `parsePlanKVAndMemory` in
/// the Go port: KV support, memory verdict/why, expert counts and bytes,
/// card/host totals and the per-KV `largest_context` table.
pub fn parse_gpu_plan_json(raw: &str) -> Option<GpuPlanSummary> {
    let doc: Value = serde_json::from_str(raw).ok()?;
    let mut out = GpuPlanSummary::default();
    if let Some(kv) = doc.get("kv").and_then(|v| v.as_object()) {
        if let Some(arr) = kv.get("supported").and_then(|v| v.as_array()) {
            out.supported_kv = arr
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .filter(|s| !s.is_empty())
                .collect();
        }
        if let Some(d) = kv.get("default").and_then(|v| v.as_str()) {
            out.default_kv = d.to_string();
        }
    }
    let Some(mem) = doc.get("memory").and_then(|v| v.as_object()) else {
        return Some(out);
    };
    if let Some(v) = mem.get("verdict").and_then(|v| v.as_str()) {
        out.verdict = v.to_string();
    }
    if let Some(v) = mem.get("why").and_then(|v| v.as_str()) {
        out.why = v.to_string();
    }
    if let Some(exp) = mem.get("experts").and_then(|v| v.as_object()) {
        out.total_experts = exp.get("total").and_then(|v| v.as_f64()).unwrap_or(0.0) as u64;
        let b = exp.get("bytes").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if b > 0.0 {
            out.expert_total_bytes = b as u64;
        }
    }
    let mut sum_exp = 0u64;
    let mut sum_full = 0u64;
    let mut sum_used = 0f64;
    let mut sum_total = 0f64;
    if let Some(cards) = mem.get("cards").and_then(|v| v.as_array()) {
        for c in cards {
            let Some(cm) = c.as_object() else { continue };
            if let Some(exp) = cm.get("experts").and_then(|v| v.as_object()) {
                sum_exp += exp.get("count").and_then(|v| v.as_f64()).unwrap_or(0.0) as u64;
                sum_full += exp.get("full").and_then(|v| v.as_f64()).unwrap_or(0.0) as u64;
                if out.vram_share == 0.0 {
                    out.vram_share = exp.get("share").and_then(|v| v.as_f64()).unwrap_or(0.0);
                }
            }
            sum_used += cm.get("used").and_then(|v| v.as_f64()).unwrap_or(0.0);
            sum_total += cm.get("total").and_then(|v| v.as_f64()).unwrap_or(0.0);
        }
    }
    out.vram_experts = sum_exp;
    out.vram_experts_full = sum_full;
    if out.total_experts > 0 {
        out.vram_share = (sum_exp as f64 / out.total_experts as f64 * 1000.0).round() / 1000.0;
    }
    out.card_used_mib = bytes_to_mib(sum_used);
    out.card_total_mib = bytes_to_mib(sum_total);
    if let Some(host) = mem.get("host").and_then(|v| v.as_object()) {
        out.host_experts = host.get("experts").and_then(|v| v.as_f64()).unwrap_or(0.0) as u64;
        out.host_total_gib =
            bytes_to_gib10(host.get("total").and_then(|v| v.as_f64()).unwrap_or(0.0));
        out.host_available_gib = bytes_to_gib10(
            host.get("available")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
        );
    }
    if let Some(lc) = mem.get("largest_context").and_then(|v| v.as_object()) {
        for (kv, raw) in lc {
            let Some(m) = raw.as_object() else { continue };
            out.largest_context.insert(
                kv.clone(),
                ContextLimit {
                    starts: m.get("starts").and_then(|v| v.as_f64()).unwrap_or(0.0) as u64,
                    fits: m.get("fits").and_then(|v| v.as_f64()).unwrap_or(0.0) as u64,
                },
            );
        }
    }
    Some(out)
}

/// Resolve the engine executable for diagnostics: the command's own argv[0]
/// (command mode) or the resolved service/well-known target (daemon mode).
pub fn resolve_engine_binary(cfg: &Config, sudo: &Sudo) -> (Option<PathBuf>, Option<PathBuf>) {
    if !cfg.launch_mode_is_daemon() {
        let argv = split_command_line(cfg.launch_command.trim());
        if let Some(first) = argv.first() {
            let exe = expanduser(first);
            if exe.is_file() {
                let work_dir = exe.parent().map(|p| p.to_path_buf());
                return (Some(exe), work_dir);
            }
        }
    }
    let (exec_path, work_dir) = service::resolve_engine_target(&cfg.service, sudo);
    let bin = exec_path.filter(|p| p.is_file()).or_else(|| {
        work_dir.as_ref().and_then(|wd| {
            for rel in ["bin/basalt", "basalt", "bin/basalt.exe"] {
                let p = wd.join(rel);
                if p.is_file() {
                    return Some(p);
                }
            }
            None
        })
    });
    (bin, work_dir)
}

async fn run_cmd(
    program: &Path,
    args: &[String],
    work_dir: Option<&Path>,
    timeout_secs: u64,
) -> Option<std::process::Output> {
    let mut cmd = crate::platform::hidden_tokio_command(program);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(wd) = work_dir {
        if wd.is_dir() {
            cmd.current_dir(wd);
        }
    }
    match tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output()).await {
        Ok(Ok(out)) => Some(out),
        _ => None,
    }
}

fn stdout_text(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Build `--gpu-plan` argv for the first model in a config map. Only keys
/// that map cleanly to documented CLI flags are forwarded; everything else
/// stays at the engine's defaults.
fn gpu_plan_args_for_config(cfg: &Value) -> Option<(String, Vec<String>)> {
    let models = cfg.get("models").and_then(|v| v.as_array())?;
    let first = models.first()?.as_object()?;
    let model_path = first
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if model_path.is_empty() {
        return None;
    }
    let name = first
        .get("alias")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| {
            model_path
                .replace('\\', "/")
                .rsplit('/')
                .next()
                .unwrap_or(model_path)
                .to_string()
        });
    let mut args = vec![
        "--gpu-plan".to_string(),
        "--model".to_string(),
        model_path.to_string(),
    ];
    for (key, flag) in [
        ("max-context", "--max-context"),
        ("kv", "--kv"),
        ("gpu", "--gpu"),
        ("gpu-mode", "--gpu-mode"),
        ("gpu-share", "--gpu-share"),
        ("vision", "--vision"),
        ("kv-pool", "--kv-pool"),
        ("kv-resident", "--kv-resident"),
        ("slots", "--slots"),
        ("expert-cache", "--expert-cache"),
    ] {
        if let Some(v) = first.get(key) {
            let text = match v {
                Value::String(s) => s.trim().to_string(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => {
                    if *b {
                        "true".to_string()
                    } else {
                        "false".to_string()
                    }
                }
                _ => continue,
            };
            if text.is_empty() || text == "0" && key == "gpu" {
                continue;
            }
            args.push(flag.to_string());
            args.push(text);
        }
    }
    Some((name, args))
}

fn temp_config_path() -> PathBuf {
    let uid = crate::platform::user_token();
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    crate::platform::temp_dir().join(format!("basalt-preflight-{uid}-{ts}.json"))
}

/// Run config check, doctor and the first model's GPU plan for the given
/// config text. `None` binary → an unavailable report (no commands run).
/// Best effort everywhere: a missing/failing command simply omits its part.
pub async fn run_preflight(
    engine_bin: Option<&Path>,
    work_dir: Option<&Path>,
    config_text: &str,
    models_dir: Option<&Path>,
) -> PreflightReport {
    let mut report = PreflightReport::default();
    // Manager-side readiness (user request 02.01.2027): filled here so every
    // consumer (checks dialog, pre-start gate, post-failure diagnostics)
    // sees the same uv / engine-installed state.
    report.manager.uv = crate::engine_deps::uv_status();
    let Some(exe) = engine_bin.filter(|p| p.is_file()) else {
        return report;
    };
    report.available = true;
    report.manager.engine_installed = true;
    if config_text.trim().is_empty() {
        return report;
    }
    let tmp = temp_config_path();
    if std::fs::write(&tmp, config_text).is_err() {
        return report;
    }
    // config check
    let args = vec![
        "config".to_string(),
        "check".to_string(),
        tmp.to_string_lossy().to_string(),
        "--json".to_string(),
    ];
    if let Some(out) = run_cmd(exe, &args, work_dir, 12).await {
        if let Some(rep) = parse_config_check_json(&stdout_text(&out)) {
            report.config = Some(rep);
        }
    }
    // doctor
    let mut args = vec!["doctor".to_string(), "--json".to_string()];
    args.push("--config".to_string());
    args.push(tmp.to_string_lossy().to_string());
    if let Some(dir) = models_dir.filter(|d| d.is_dir()) {
        args.push("--models-dir".to_string());
        args.push(dir.to_string_lossy().to_string());
    }
    if let Some(out) = run_cmd(exe, &args, work_dir, 15).await {
        if let Some(rep) = parse_doctor_json(&stdout_text(&out)) {
            report.doctor = Some(rep);
        }
    }
    // GPU plan for the first configured model
    if let Ok(cfg_val) = serde_json::from_str::<Value>(config_text) {
        if let Some((model, args)) = gpu_plan_args_for_config(&cfg_val) {
            if let Some(out) = run_cmd(exe, &args, work_dir, 12).await {
                if out.status.success() {
                    if let Some(gpu) = parse_gpu_plan_json(&stdout_text(&out)) {
                        report.gpu = Some(gpu);
                        report.gpu_model = model;
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    report
}

impl PreflightReport {
    /// Any blocking problem (manager checks, config errors, failed doctor
    /// checks, GPU plan verdict other than ok/fits). Missing commands do not
    /// count as errors.
    pub fn has_problems(&self) -> bool {
        if !self.manager.engine_installed || self.manager.uv.is_none() {
            return true;
        }
        if let Some(cc) = &self.config {
            if !cc.ok || !cc.errors.is_empty() {
                return true;
            }
        }
        if let Some(doc) = &self.doctor {
            if doc
                .checks
                .iter()
                .any(|c| c.status.eq_ignore_ascii_case("fail"))
            {
                return true;
            }
        }
        if let Some(gpu) = &self.gpu {
            let v = gpu.verdict.to_lowercase();
            if !v.is_empty() && !matches!(v.as_str(), "ok" | "yes" | "full" | "on") {
                return true;
            }
        }
        false
    }

    /// Human-readable lines for the Check Models / preflight dialog. Mostly
    /// technical engine wording (like the engine's own logs) with localized
    /// headings. Manager-side readiness lines (uv, engine) come first.
    pub fn summary_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        match &self.manager.uv {
            Some((path, version)) => {
                lines.push(format!("✓ {version} ({})", path.display()));
            }
            None => {
                lines.push(format!("✗ {}", i18n::tr("uv not found")));
            }
        }
        if !self.manager.engine_installed {
            lines.push(format!("✗ {}", i18n::tr("Engine is not installed")));
        }
        match &self.config {
            Some(cc) if cc.ok && cc.errors.is_empty() => {
                lines.push(format!("✓ {}", i18n::tr("Config check passed")));
            }
            Some(cc) => {
                lines.push(format!("✗ {}", i18n::tr("Config check found problems")));
                for e in &cc.errors {
                    if e.path.is_empty() {
                        lines.push(format!("  {}", e.message));
                    } else {
                        lines.push(format!("  {}: {}", e.path, e.message));
                    }
                }
            }
            None => {
                lines.push(format!("· {}", i18n::tr("Config check unavailable")));
            }
        }
        match &self.doctor {
            Some(doc) => {
                let fails: Vec<&DoctorCheck> = doc
                    .checks
                    .iter()
                    .filter(|c| c.status.eq_ignore_ascii_case("fail"))
                    .collect();
                let warns: Vec<&DoctorCheck> = doc
                    .checks
                    .iter()
                    .filter(|c| c.status.eq_ignore_ascii_case("warn"))
                    .collect();
                if fails.is_empty() && warns.is_empty() {
                    lines.push(format!("✓ {}", i18n::tr("Doctor check passed")));
                } else {
                    lines.push(format!("✗ {}", i18n::tr("Doctor check found problems")));
                    for c in fails.iter().chain(warns.iter()) {
                        lines.push(format!("  {} ({}): {}", c.id, c.status, c.message));
                    }
                }
            }
            None => {
                lines.push(format!("· {}", i18n::tr("Doctor check unavailable")));
            }
        }
        if let Some(gpu) = &self.gpu {
            let model = if self.gpu_model.is_empty() {
                String::new()
            } else {
                format!(" ({})", self.gpu_model)
            };
            lines.push(format!(
                "{}{}: {}",
                i18n::tr("GPU memory plan"),
                model,
                gpu.verdict
            ));
            if !gpu.why.is_empty() {
                lines.push(format!("  {}", gpu.why));
            }
            if gpu.total_experts > 0 {
                lines.push(format!(
                    "  experts: {} in VRAM ({:.1}%), {} on host; card {} / {} MiB; hi RAM {:.1} / {:.1} GiB",
                    gpu.vram_experts,
                    gpu.vram_share * 100.0,
                    gpu.host_experts,
                    gpu.card_used_mib,
                    gpu.card_total_mib,
                    gpu.host_available_gib,
                    gpu.host_total_gib
                ));
            }
            if !gpu.largest_context.is_empty() {
                let mut parts: Vec<String> = Vec::new();
                for (kv, v) in &gpu.largest_context {
                    parts.push(format!("{kv}: starts={} fits={}", v.starts, v.fits));
                }
                lines.push(format!("  largest context: {}", parts.join(", ")));
            }
        } else if !self.gpu_model.is_empty() || self.available {
            lines.push(format!("· {}", i18n::tr("GPU memory plan unavailable")));
        }
        if !self.has_problems() {
            lines.push(i18n::tr("No problems found."));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_json_parses_checks_and_rejects_empty_schema() {
        let raw = r#"{"schema":1,"ok":false,"checks":[
            {"id":"driver","status":"fail","message":"the driver is missing"},
            {"id":"cuda","status":"ok","message":"cuBLAS found"},
            {"id":"ram","status":"warn","message":"low RAM"}
        ]}"#;
        let doc = parse_doctor_json(raw).unwrap();
        assert_eq!(doc.schema, 1);
        assert!(!doc.ok);
        assert_eq!(doc.checks.len(), 3);
        assert_eq!(doc.checks[0].id, "driver");
        assert_eq!(doc.checks[0].status, "fail");
        assert_eq!(doc.checks[0].message, "the driver is missing");
        assert!(parse_doctor_json("{}").is_none());
        assert!(parse_doctor_json("not json").is_none());
    }

    #[test]
    fn config_check_json_parses_errors() {
        let raw = r#"{"file":"/tmp/x.json","ok":false,"errors":[
            {"path":"models[0].max-context","message":"must be positive"}
        ]}"#;
        let cc = parse_config_check_json(raw).unwrap();
        assert!(!cc.ok);
        assert_eq!(cc.file, "/tmp/x.json");
        assert_eq!(cc.errors.len(), 1);
        assert_eq!(cc.errors[0].path, "models[0].max-context");
        assert_eq!(cc.errors[0].message, "must be positive");
        let ok = parse_config_check_json(r#"{"file":"x","ok":true,"errors":[]}"#).unwrap();
        assert!(ok.errors.is_empty());
    }

    #[test]
    fn gpu_plan_json_matches_go_parse_plan_kv_and_memory() {
        let raw = r#"{
          "kv":{"supported":["fp16","int8","nvfp4"],"default":"fp16"},
          "memory":{
            "verdict":"no","why":"KV leaves 0 slots",
            "experts":{"total":10240,"bytes":18119557120},
            "cards":[{"experts":{"count":512,"full":1000,"share":0.8},"used":1112854731.84,"total":16674154489.6}],
            "host":{"experts":9728,"total":18914181120,"available":44929822720},
            "largest_context":{"fp16":{"starts":0,"fits":2},"nvfp4":{"starts":262144,"fits":4}}
          }
        }"#;
        let g = parse_gpu_plan_json(raw).unwrap();
        assert_eq!(g.verdict, "no");
        assert_eq!(g.why, "KV leaves 0 slots");
        assert_eq!(g.supported_kv, vec!["fp16", "int8", "nvfp4"]);
        assert_eq!(g.default_kv, "fp16");
        assert_eq!(g.total_experts, 10240);
        assert_eq!(g.vram_experts, 512);
        assert_eq!(g.vram_experts_full, 1000);
        // share recomputed from counts (0.05), like Go overwrites the card's share.
        assert!((g.vram_share - 0.05).abs() < 1e-9);
        assert_eq!(g.card_used_mib, 1061);
        assert_eq!(g.card_total_mib, 15902);
        assert_eq!(g.host_experts, 9728);
        assert_eq!(g.host_total_gib, 17.6);
        assert_eq!(g.host_available_gib, 41.8);
        assert_eq!(
            g.largest_context["nvfp4"],
            ContextLimit {
                starts: 262144,
                fits: 4
            }
        );
        assert_eq!(
            g.largest_context["fp16"],
            ContextLimit { starts: 0, fits: 2 }
        );
        assert!(parse_gpu_plan_json("{}").is_some()); // no memory block → default summary
        assert!(parse_gpu_plan_json("nope").is_none());
    }

    #[test]
    fn gpu_plan_args_only_forward_known_flags() {
        let cfg: Value = serde_json::from_str(
            r#"{"models":[{"model":"/m/Q.basalt","alias":"Q","max-context":131072,"kv":"nvfp4","gpu":"0","vision":"dynamic","custom":"x"}]}"#,
        )
        .unwrap();
        let (name, args) = gpu_plan_args_for_config(&cfg).unwrap();
        assert_eq!(name, "Q");
        assert!(args.contains(&"--gpu-plan".to_string()));
        assert!(args.contains(&"--max-context".to_string()));
        assert!(args.contains(&"131072".to_string()));
        assert!(args.contains(&"--kv".to_string()));
        assert!(!args.iter().any(|a| a.contains("custom")));
        assert!(!args.iter().any(|a| a == "--gpu")); // "0" is the default device, skipped
        let none: Value = serde_json::from_str(r#"{"models":[]}"#).unwrap();
        assert!(gpu_plan_args_for_config(&none).is_none());
    }

    #[test]
    fn summary_flags_config_errors_doctor_fails_and_ok() {
        let mut rep = PreflightReport::default();
        rep.available = true;
        rep.config = Some(ConfigCheckReport {
            file: "x".into(),
            ok: false,
            errors: vec![ConfigCheckError {
                path: "models[0].kv".into(),
                message: "unknown kv".into(),
            }],
        });
        rep.doctor = Some(DoctorReport {
            schema: 1,
            ok: false,
            checks: vec![DoctorCheck {
                id: "driver".into(),
                status: "fail".into(),
                message: "missing".into(),
            }],
        });
        rep.gpu = Some(GpuPlanSummary {
            verdict: "no".into(),
            why: "too big".into(),
            total_experts: 100,
            vram_experts: 60,
            host_experts: 40,
            vram_share: 0.6,
            card_used_mib: 15000,
            card_total_mib: 16000,
            host_available_gib: 30.0,
            host_total_gib: 64.0,
            ..Default::default()
        });
        assert!(rep.has_problems());
        let lines = rep.summary_lines();
        assert!(lines.iter().any(|l| l.contains("models[0].kv: unknown kv")));
        assert!(lines.iter().any(|l| l.contains("driver (fail): missing")));
        assert!(lines.iter().any(|l| l.contains("experts: 60 in VRAM")));
        assert!(!lines.iter().any(|l| l.contains("No problems")));

        let mut ok = PreflightReport::default();
        ok.manager.engine_installed = true;
        ok.manager.uv = Some((PathBuf::from("/usr/bin/uv"), "uv 0.14.0".into()));
        assert!(!ok.has_problems());
        assert!(ok.summary_lines().iter().any(|l| l.contains("No problems")));
    }

    /// Manager-side readiness feeds `has_problems` / `summary_lines`
    /// (user request 02.01.2027: the start checks cover uv + engine).
    #[test]
    fn manager_checks_feed_problems_and_summary() {
        let mut rep = PreflightReport::default();
        rep.available = true;
        rep.manager.engine_installed = true;
        rep.manager.uv = Some((PathBuf::from("/usr/bin/uv"), "uv 0.14.0".into()));
        assert!(!rep.has_problems());
        assert!(rep
            .summary_lines()
            .iter()
            .any(|l| l.starts_with('✓') && l.contains("uv 0.14.0")));
        rep.manager.uv = None;
        assert!(rep.has_problems());
        assert!(rep
            .summary_lines()
            .iter()
            .any(|l| l.starts_with('✗') && l.contains("uv not found")));
        rep.manager.engine_installed = false;
        assert!(rep
            .summary_lines()
            .iter()
            .any(|l| l.contains("Engine is not installed")));
    }

    #[cfg(unix)]
    #[test]
    fn run_preflight_invokes_all_three_commands_and_parses_them() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("bm_diag_runner_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-basalt");
        std::fs::write(
            &script,
            r#"#!/bin/sh
case "$1" in
  config) echo '{"file":"x","ok":true,"errors":[]}' ;;
  doctor) echo '{"schema":1,"ok":true,"checks":[{"id":"driver","status":"ok","message":"fine"}]}' ;;
  --gpu-plan) echo '{"kv":{"supported":["fp16"],"default":"fp16"},"memory":{"verdict":"ok","why":"fine","experts":{"total":10,"bytes":1000},"cards":[{"experts":{"count":10,"full":10,"share":1},"used":100,"total":200}],"host":{"experts":0,"total":0,"available":0},"largest_context":{}}}' ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let text = r#"{"models":[{"model":"/tmp/Q.basalt","alias":"Q","max-context":131072}],"server":{"port":8080}}"#;
        let report = rt.block_on(run_preflight(Some(&script), Some(&dir), text, Some(&dir)));
        assert!(report.available);
        assert_eq!(report.config.as_ref().map(|c| c.ok), Some(true));
        assert_eq!(report.doctor.as_ref().map(|d| d.checks.len()), Some(1));
        assert_eq!(report.gpu.as_ref().map(|g| g.verdict.as_str()), Some("ok"));
        assert_eq!(report.gpu_model, "Q");
        assert!(!report.has_problems());
        assert!(
            report
                .summary_lines()
                .iter()
                .any(|l| l.contains("No problems"))
        );
        // Missing binary → unavailable report, no commands attempted.
        let missing = rt.block_on(run_preflight(Some(&dir.join("missing")), None, text, None));
        assert!(!missing.available);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
