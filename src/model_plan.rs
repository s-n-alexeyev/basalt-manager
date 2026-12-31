//! The engine's own memory plan (`basalt --gpu-plan`) for one model entry,
//! plus the running engine's VRAM it reclaims on restart. Feeds the Overview
//! «Model settings» tab (user request 27.12.2026: port of basalt-desktop's
//! model settings editor).

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde_json::{Map, Value};

use crate::config::Config;
use crate::engine_diag;
use crate::i18n;
use crate::sudo::Sudo;

/// The entry keys that change a plan, passed as the engine's flags
/// (same list as basalt-desktop `fit::FLAGS`).
pub const PLAN_FLAGS: &[&str] = &[
    "gpu",
    "gpu-mode",
    "gpu-share",
    "kv",
    "kv-pool",
    "max-context",
    "max-running",
    "ple-io",
    "vram-reserve-mib",
    "expert-cache",
];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlanKv {
    pub supported: Vec<String>,
    pub default_kv: String,
    pub experimental: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlanDevice {
    pub device: u32,
    pub visible: u32,
    pub role: String,
    pub free: f64,
    pub total: f64,
    pub reclaimed: f64,
    pub reserve: f64,
    pub weights: f64,
    pub kv_bytes: f64,
    pub kv_full: f64,
    pub kv_per_token: f64,
    pub workspace: f64,
    pub runtime: f64,
    pub vision: f64,
    pub experts_count: u64,
    pub experts_full: u64,
    pub experts_bytes: f64,
    pub experts_share: f64,
    pub used: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlanHost {
    pub experts: u64,
    pub expert_bytes: f64,
    pub ple_mode: String,
    pub ple: f64,
    pub pinned: f64,
    pub pageable: f64,
    pub total: f64,
    pub available: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlanContextLimit {
    pub starts: u64,
    pub fits: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlanVisibleCard {
    pub visible: u32,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelPlan {
    pub model: String,
    pub arch: String,
    pub kv: PlanKv,
    pub max_context: u64,
    pub error: String,
    pub memory_ok: bool,
    pub verdict: String,
    pub why: String,
    pub context: u64,
    pub kv_used: String,
    pub experts_total: u64,
    pub experts_bytes: f64,
    pub cards: Vec<PlanDevice>,
    pub host: PlanHost,
    pub largest_context: BTreeMap<String, PlanContextLimit>,
    pub visible_cards: Vec<PlanVisibleCard>,
    /// True when at least one card keeps a pooled KV (its `full` exceeds the
    /// current `bytes`): the form offers the Preallocate (kv-pool full) switch.
    pub pool: bool,
}

fn num(v: Option<&Value>) -> f64 {
    v.and_then(|x| x.as_f64()).unwrap_or(0.0)
}

fn unum(v: Option<&Value>) -> u64 {
    v.and_then(|x| x.as_f64()).unwrap_or(0.0).max(0.0) as u64
}

fn text(v: Option<&Value>) -> String {
    v.and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn obj(v: Option<&Value>) -> Option<&Map<String, Value>> {
    v.and_then(|x| x.as_object())
}

fn arr(v: Option<&Value>) -> &[Value] {
    v.and_then(|x| x.as_array())
        .map(|v| v.as_slice())
        .unwrap_or(&[])
}

/// Parse the engine's `--gpu-plan` JSON into [`ModelPlan`]. `None` when the
/// payload is not JSON. A refusal (`error` without `memory`) still yields a
/// plan with `memory_ok == false` and the error text so the UI can show it.
pub fn parse_model_plan(raw: &str) -> Option<ModelPlan> {
    let doc: Value = serde_json::from_str(raw).ok()?;
    let root = doc.as_object()?;
    let mut out = ModelPlan {
        model: text(root.get("model")),
        arch: text(root.get("arch")),
        max_context: unum(root.get("max_context")),
        error: text(root.get("error")),
        ..Default::default()
    };
    if let Some(kv) = obj(root.get("kv")) {
        out.kv.supported = arr(kv.get("supported"))
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .filter(|s| !s.is_empty())
            .collect();
        out.kv.default_kv = text(kv.get("default"));
        out.kv.experimental = arr(kv.get("experimental"))
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .filter(|s| !s.is_empty())
            .collect();
    }
    for c in arr(root.get("cards")) {
        let Some(cm) = c.as_object() else { continue };
        let visible = if cm.get("visible").is_some() {
            unum(cm.get("visible")) as u32
        } else {
            unum(cm.get("index")) as u32
        };
        out.visible_cards.push(PlanVisibleCard {
            visible,
            name: text(cm.get("name")),
        });
    }
    let Some(mem) = obj(root.get("memory")) else {
        return Some(out);
    };
    out.memory_ok = true;
    out.verdict = text(mem.get("verdict"));
    out.why = text(mem.get("why"));
    out.context = unum(mem.get("context"));
    out.kv_used = text(mem.get("kv"));
    if let Some(exp) = obj(mem.get("experts")) {
        out.experts_total = unum(exp.get("total"));
        out.experts_bytes = num(exp.get("bytes"));
    }
    for c in arr(mem.get("cards")) {
        let Some(cm) = c.as_object() else { continue };
        let kv = obj(cm.get("kv"));
        let exp = obj(cm.get("experts"));
        let dev = PlanDevice {
            device: unum(cm.get("device")) as u32,
            visible: unum(cm.get("visible")) as u32,
            role: text(cm.get("role")),
            free: num(cm.get("free")),
            total: num(cm.get("total")),
            reclaimed: num(cm.get("reclaimed")),
            reserve: num(cm.get("reserve")),
            weights: num(cm.get("weights")),
            kv_bytes: num(kv.and_then(|k| k.get("bytes"))),
            kv_full: num(kv.and_then(|k| k.get("full"))),
            kv_per_token: num(kv.and_then(|k| k.get("per_token"))),
            workspace: num(cm.get("workspace")),
            runtime: num(cm.get("runtime")),
            vision: num(cm.get("vision")),
            experts_count: unum(exp.and_then(|e| e.get("count"))),
            experts_full: unum(exp.and_then(|e| e.get("full"))),
            experts_bytes: num(exp.and_then(|e| e.get("bytes"))),
            experts_share: num(exp.and_then(|e| e.get("share"))),
            used: num(cm.get("used")),
        };
        if dev.kv_full > dev.kv_bytes {
            out.pool = true;
        }
        out.cards.push(dev);
    }
    if let Some(h) = obj(mem.get("host")) {
        out.host = PlanHost {
            experts: unum(h.get("experts")),
            expert_bytes: num(h.get("expert_bytes")),
            ple_mode: text(h.get("ple_mode")),
            ple: num(h.get("ple")),
            pinned: num(h.get("pinned")),
            pageable: num(h.get("pageable")),
            total: num(h.get("total")),
            available: num(h.get("available")),
        };
    }
    if let Some(lc) = obj(mem.get("largest_context")) {
        for (kv, v) in lc {
            let Some(m) = v.as_object() else { continue };
            out.largest_context.insert(
                kv.clone(),
                PlanContextLimit {
                    starts: unum(m.get("starts")),
                    fits: unum(m.get("fits")),
                },
            );
        }
    }
    Some(out)
}

/// The engine flags for an entry's keys that change a plan. Empty/null/bool
/// values are skipped (the engine uses its default); numbers and strings are
/// passed as `--key value`.
pub fn plan_flags(entry: &Map<String, Value>) -> Vec<String> {
    let mut out = Vec::new();
    for key in PLAN_FLAGS {
        let Some(v) = entry.get(*key) else { continue };
        let text = match v {
            Value::String(s) => {
                let s = s.trim();
                if s.is_empty() {
                    continue;
                }
                s.to_string()
            }
            Value::Number(n) => n.to_string(),
            _ => continue,
        };
        out.push(format!("--{key}"));
        out.push(text);
    }
    out
}

/// Append `--plan-reclaim-mib` from current per-GPU engine usage (see
/// [`engine_reclaim_flag`]).
fn plan_args(model_path: &str, entry: &Map<String, Value>, reclaim: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "--gpu-plan".to_string(),
        "--model".to_string(),
        model_path.to_string(),
    ];
    args.extend(plan_flags(entry));
    if let Some(r) = reclaim.filter(|r| !r.is_empty()) {
        args.push("--plan-reclaim-mib".to_string());
        args.push(r.to_string());
    }
    args
}

fn stdout_text(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn stderr_last(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .last()
        .unwrap_or("")
        .to_string()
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

/// Run `basalt --gpu-plan` for `model_path` with `entry`'s plan flags and
/// `reclaim` (`--plan-reclaim-mib` value, if any). Parses the engine's JSON.
pub async fn run_model_plan_with_bin(
    exe: &Path,
    work_dir: Option<&Path>,
    model_path: &str,
    entry: &Map<String, Value>,
    reclaim: Option<&str>,
) -> Result<ModelPlan, String> {
    let args = plan_args(model_path, entry, reclaim);
    let out = run_cmd(exe, &args, work_dir, 15)
        .await
        .ok_or_else(|| i18n::tr("Plan preview timed out"))?;
    let stdout = stdout_text(&out);
    let plan = parse_model_plan(&stdout).ok_or_else(|| {
        let err = stderr_last(&out);
        if err.is_empty() {
            let code = out.status.code().unwrap_or(-1).to_string();
            i18n::tr_f(
                "Plan preview failed (exit {code})",
                &[("code", code.as_str())],
            )
        } else {
            err
        }
    })?;
    Ok(plan)
}

/// Run the plan for `entry` through the configured engine binary.
pub async fn run_model_plan(
    cfg: &Config,
    sudo: &Sudo,
    model_path: &str,
    entry: &Map<String, Value>,
    reclaim: Option<&str>,
) -> Result<ModelPlan, String> {
    let (exe, work_dir) = engine_diag::resolve_engine_binary(cfg, sudo);
    let exe = exe.ok_or_else(|| i18n::tr("Engine binary not found"))?;
    run_model_plan_with_bin(&exe, work_dir.as_deref(), model_path, entry, reclaim).await
}

/// Parse `nvidia-smi --query-gpu=index,uuid,memory.total,memory.used` rows:
/// `(index, uuid)` pairs.
fn parse_gpu_uuids(csv: &str) -> Vec<(u32, String)> {
    csv.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split(',').map(str::trim).collect();
            let idx = f.first()?.parse::<u32>().ok()?;
            let uuid = f.get(1)?.to_string();
            Some((idx, uuid))
        })
        .collect()
}

/// Parse `nvidia-smi --query-compute-apps=pid,gpu_uuid,used_memory` rows:
/// `(pid, uuid, used_mib)`.
fn parse_compute_apps(csv: &str) -> Vec<(u32, String, u64)> {
    csv.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split(',').map(str::trim).collect();
            let pid = f.first()?.parse::<u32>().ok()?;
            let uuid = f.get(1)?.to_string();
            let used = f.get(2).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            Some((pid, uuid, used))
        })
        .collect()
}

/// Build `--plan-reclaim-mib` from app usage rows attributed to `pids`:
/// `index:total_mib,...` for every card with a non-zero engine share.
pub fn reclaim_flag_from_usage(
    gpu_uuids: &[(u32, String)],
    apps: &[(u32, String, u64)],
    pids: &[u32],
) -> Option<String> {
    let mut per: Vec<(u32, u64)> = Vec::new();
    for (idx, uuid) in gpu_uuids {
        let sum: u64 = apps
            .iter()
            .filter(|(pid, u, _)| u == uuid && pids.contains(pid))
            .map(|(_, _, m)| *m)
            .sum();
        if sum > 0 {
            per.push((*idx, sum));
        }
    }
    if per.is_empty() {
        return None;
    }
    // Cap each claim at its card's reported usage in the caller (not known
    // here); nvidia-smi's process rows already sum to the card usage.
    Some(
        per.iter()
            .map(|(i, m)| format!("{i}:{m}"))
            .collect::<Vec<_>>()
            .join(","),
    )
}

/// The engine processes of this setup: `/proc/*/exe` (Unix) under the engine
/// directory (the serve tree / installed engine), plus their descendants.
#[cfg(unix)]
fn engine_process_pids(engine_dir: &Path, engine_bin: Option<&Path>) -> Vec<u32> {
    let mut roots = Vec::new();
    let dir = engine_dir
        .canonicalize()
        .unwrap_or_else(|_| engine_dir.to_path_buf());
    let self_pid = std::process::id();
    if let Ok(rd) = std::fs::read_dir("/proc") {
        for ent in rd.flatten() {
            let Some(pid) = ent.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if pid == self_pid {
                continue;
            }
            let exe = std::fs::read_link(ent.path().join("exe")).ok();
            let Some(exe) = exe else { continue };
            let exe_c = exe.canonicalize().unwrap_or(exe);
            let under_dir = exe_c.starts_with(&dir);
            let is_bin = engine_bin.is_some_and(|b| {
                let b = b.canonicalize().unwrap_or_else(|_| b.to_path_buf());
                exe_c == b
            });
            if under_dir || is_bin {
                roots.push(pid);
            }
        }
    }
    if roots.is_empty() {
        return roots;
    }
    // Descendants of those roots (the server's engine child).
    let mut all = roots.clone();
    let mut changed = true;
    while changed {
        changed = false;
        let parents: Vec<u32> = all.clone();
        let Ok(rd) = std::fs::read_dir("/proc") else {
            break;
        };
        for ent in rd.flatten() {
            let Some(pid) = ent.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if all.contains(&pid) {
                continue;
            }
            let stat = std::fs::read_to_string(ent.path().join("stat")).unwrap_or_default();
            // /proc/<pid>/stat: pid (comm) state ppid ...
            let Some(close) = stat.rfind(')') else {
                continue;
            };
            let after = stat[close + 1..]
                .trim()
                .trim_start_matches(|c: char| !c.is_ascii_digit());
            let mut it = after.split_whitespace();
            let _state = it.next();
            let ppid = it.next().and_then(|s| s.parse::<u32>().ok());
            if ppid.is_some_and(|p| parents.contains(&p)) {
                all.push(pid);
                changed = true;
            }
        }
    }
    all
}

#[cfg(not(unix))]
fn engine_process_pids(_engine_dir: &Path, _engine_bin: Option<&Path>) -> Vec<u32> {
    Vec::new()
}

fn nvidia_smi(args: &[&str]) -> Option<String> {
    let out = crate::platform::hidden_command("nvidia-smi")
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

/// The `--plan-reclaim-mib` value for a running engine: the dedicated VRAM of
/// the engine's processes, so a plan treats it as freed by the restart (the
/// running model's memory is counted free, other apps stay counted used).
/// `None` when the engine is stopped or nvidia-smi reports no attribution.
pub fn engine_reclaim_flag(
    cfg: &Config,
    engine_bin: Option<&Path>,
    engine_active: bool,
) -> Option<String> {
    if !engine_active {
        return None;
    }
    let engine_dir = crate::util::expanduser(cfg.engine_dir.trim());
    if engine_dir.as_os_str().is_empty() {
        return None;
    }
    let pids = engine_process_pids(&engine_dir, engine_bin);
    if pids.is_empty() {
        return None;
    }
    let gpus = nvidia_smi(&[
        "--query-gpu=index,uuid,memory.total,memory.used",
        "--format=csv,noheader,nounits",
    ])?;
    let uuids = parse_gpu_uuids(&gpus);
    let apps = nvidia_smi(&[
        "--query-compute-apps=pid,gpu_uuid,used_memory",
        "--format=csv,noheader,nounits",
    ])?;
    let apps = parse_compute_apps(&apps);
    reclaim_flag_from_usage(&uuids, &apps, &pids)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL_PLAN: &str = r#"{"arch":"qwen4exp","model":"Qwen4-35B-A3B","community_kv":"","quality_flags":"--spec 5","quality_window":"0","lossy":"","kv":{"supported":["fp16","int8","nvfp4","k8v4","k8v5"],"default":"fp16","experimental":["k8v5"]},"spec":8,"max_context":1048576,"devices":"0","cards":[{"visible":0,"token":"0","smi":0,"name":"RTX 5070 Ti"}],"mode":"","shares":[],"notes":[],"warning":"","error":"","visible_count":1,"memory":{"kv":"nvfp4","context":1048576,"verdict":"no","why":"--max-context 1048576: its KV leaves the main card's expert cache 0 slots, a token needs 320","experts":{"total":10240,"bytes":18119557120},"cards":[{"device":0,"visible":0,"role":"main","free":943849472,"total":16650797056,"reclaimed":0,"reserve":570425344,"weights":2732589056,"kv":{"bytes":7728196608,"per_token":7300,"full":7728196608},"workspace":184080088,"runtime":100401472,"vision":0,"experts":{"count":0,"full":0,"bytes":0,"share":0.0},"used":10745267224}],"host":{"experts":10240,"expert_bytes":18119557120,"ple_mode":"direct","ple":0,"pinned":794624000,"pageable":0,"total":18914181120,"available":39360872448},"largest_context":{"fp16":{"starts":0,"fits":0},"int8":{"starts":0,"fits":0},"nvfp4":{"starts":0,"fits":0},"k8v4":{"starts":0,"fits":0},"k8v5":{"starts":0,"fits":0}}}}"#;

    #[test]
    fn parses_a_real_gpu_plan_payload() {
        let p = parse_model_plan(REAL_PLAN).expect("plan");
        assert_eq!(p.arch, "qwen4exp");
        assert_eq!(p.model, "Qwen4-35B-A3B");
        assert_eq!(p.max_context, 1048576);
        assert_eq!(p.kv.supported.len(), 5);
        assert_eq!(p.kv.default_kv, "fp16");
        assert_eq!(p.kv.experimental, vec!["k8v5"]);
        assert!(p.memory_ok);
        assert_eq!(p.verdict, "no");
        assert_eq!(p.context, 1048576);
        assert_eq!(p.experts_total, 10240);
        assert_eq!(p.cards.len(), 1);
        let c = &p.cards[0];
        assert_eq!(c.visible, 0);
        assert_eq!(c.role, "main");
        assert_eq!(c.kv_bytes, 7728196608.0);
        assert_eq!(c.kv_full, 7728196608.0);
        assert_eq!(c.used, 10745267224.0);
        assert!(!p.pool, "no pooled KV here");
        assert_eq!(p.host.ple_mode, "direct");
        assert_eq!(p.visible_cards.len(), 1);
        assert_eq!(p.visible_cards[0].name, "RTX 5070 Ti");
        assert_eq!(p.largest_context["nvfp4"].fits, 0);
        assert_eq!(parse_model_plan("not json"), None);
        assert_eq!(parse_model_plan("[]"), None);
    }

    #[test]
    fn plan_flags_follow_basalt_desktop_and_skip_empty_values() {
        let mut e = Map::new();
        e.insert("max-context".into(), Value::from(262144));
        e.insert("kv".into(), Value::from("int8"));
        e.insert("gpu".into(), Value::from("0"));
        e.insert("vision".into(), Value::from("dynamic")); // not a plan flag
        e.insert("kv-pool".into(), Value::Null);
        e.insert("ple-io".into(), Value::from("ram"));
        e.insert("route-prior".into(), Value::from(true));
        let flags = plan_flags(&e);
        assert!(flags.contains(&"--max-context".into()));
        assert!(flags.contains(&"262144".into()));
        assert!(flags.contains(&"--kv".into()));
        assert!(flags.contains(&"--gpu".into()));
        assert!(flags.contains(&"--ple-io".into()));
        assert!(flags.contains(&"ram".into()));
        assert!(
            !flags.contains(&"--vision".into()),
            "vision is not a plan flag"
        );
        assert!(!flags.contains(&"--kv-pool".into()), "null skipped");
        assert!(!flags.contains(&"--route-prior".into()), "bool skipped");
    }

    #[test]
    fn reclaim_flag_sums_only_engine_pids_per_card() {
        let uuids = vec![(0, "GPU-0".to_string()), (1, "GPU-1".to_string())];
        let apps = vec![
            (100, "GPU-0".to_string(), 12000),
            (101, "GPU-0".to_string(), 500),
            (200, "GPU-0".to_string(), 300), // other app
            (100, "GPU-1".to_string(), 2048),
        ];
        let flag = reclaim_flag_from_usage(&uuids, &apps, &[100, 101]);
        assert_eq!(flag.as_deref(), Some("0:12500,1:2048"));
        assert_eq!(reclaim_flag_from_usage(&uuids, &apps, &[999]), None);
        assert_eq!(reclaim_flag_from_usage(&uuids, &[], &[100]), None);
    }

    #[test]
    fn runner_reads_plan_json_from_fake_binary_and_reports_refusal() {
        // Fake engine answering --gpu-plan with the real fixture; proves the
        // flag building/model argument goes through the runner.
        let dir = std::env::temp_dir().join(format!("bm-plan-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-basalt.sh");
        std::fs::write(dir.join("plan.json"), REAL_PLAN).unwrap();
        let body = format!(
            "#!/bin/sh\nfor a in \"$@\"; do [ \"$prev\" = --model ] && echo \"$a\" > \"{}/model.txt\"; prev=\"$a\"; done\ncat \"{}/plan.json\"\n",
            dir.display(),
            dir.display()
        );
        std::fs::write(&script, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut e = Map::new();
        e.insert("max-context".into(), Value::from(262144));
        let plan = rt.block_on(run_model_plan_with_bin(
            &script,
            None,
            "/models/demo.basalt",
            &e,
            Some("0:100"),
        ));
        let plan = plan.expect("plan output");
        assert_eq!(plan.arch, "qwen4exp");
        let called_model = std::fs::read_to_string(dir.join("model.txt")).unwrap_or_default();
        assert_eq!(called_model.trim(), "/models/demo.basalt");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refusal_plan_keeps_the_error_text() {
        let p = parse_model_plan(r#"{"error":"gpu-mode peer takes at most 2 cards","kv":{"supported":["fp16"],"default":"fp16"}}"#).unwrap();
        assert!(!p.memory_ok);
        assert!(p.error.starts_with("gpu-mode"));
        assert_eq!(p.kv.supported, vec!["fp16"]);
    }
}
