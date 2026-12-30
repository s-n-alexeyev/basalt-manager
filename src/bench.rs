//! Benchmark backend: locate the engine's `basalt-bench`/`basalt-probe` tools and
//! fixtures, the five run presets, command building with pre-checks, result
//! parsing/headline, and the per-model run history. Mirrors the `_bench_*` /
//! `bench_*` family and `BenchWorker`'s data side. (The process runner + dialog
//! are separate; this module is the pure logic + history.)

use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config::Config;
use crate::i18n;
use crate::paths;
use crate::service;
use crate::sudo::Sudo;
use crate::util::{expanduser, split_command_line};

pub const BENCH_HISTORY_LIMIT: usize = 50;

/// Where bench run folders live (`<config_dir>/bench/<timestamp>`).
pub fn bench_root() -> PathBuf {
    paths::config_dir().join("bench")
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match std::fs::metadata(p) {
            Ok(m) => m.is_file() && m.permissions().mode() & 0o111 != 0,
            Err(_) => false,
        }
    }
    #[cfg(not(unix))]
    {
        // Windows has no unix execute bits; an existing file is the candidate
        // (the engine tools are `.exe`).
        match std::fs::metadata(p) {
            Ok(m) => m.is_file(),
            Err(_) => false,
        }
    }
}

/// The directory next to the engine binary (basalt-bench/probe live there too).
fn bench_bin_dir(cfg: &Config, sudo: &Sudo) -> Option<PathBuf> {
    if !cfg.launch_mode_is_daemon() {
        let command = cfg.launch_command.trim();
        if !command.is_empty() {
            let argv = split_command_line(command);
            if let Some(first) = argv.first() {
                let p = expanduser(first);
                if let Some(par) = p.parent() {
                    if !par.as_os_str().is_empty() {
                        return Some(par.to_path_buf());
                    }
                }
            }
        }
    }
    let svc = if cfg.service.trim().is_empty() {
        paths::DEFAULT_SERVICE
    } else {
        cfg.service.trim()
    };
    let (exec_path, _work) = service::resolve_engine_target(svc, sudo);
    exec_path.and_then(|ep| ep.parent().map(|p| p.to_path_buf()))
}

/// Where the engine utilities live and whether the fixtures are intact.
#[derive(Debug, Clone, Default)]
pub struct BenchTools {
    pub bench: Option<PathBuf>,
    pub probe: Option<PathBuf>,
    pub fixtures: PathBuf,
    pub fixtures_ok: bool,
}

impl BenchTools {
    pub fn tool(&self, binary: &str) -> Option<&Path> {
        match binary {
            "bench" => self.bench.as_deref(),
            "probe" => self.probe.as_deref(),
            _ => None,
        }
    }
}

pub fn resolve_bench_tools(cfg: &Config, sudo: &Sudo) -> BenchTools {
    let svc = if cfg.service.trim().is_empty() {
        paths::DEFAULT_SERVICE
    } else {
        cfg.service.trim()
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = bench_bin_dir(cfg, sudo) {
        dirs.push(d);
    }
    dirs.push(PathBuf::from("/opt/basalt/bin"));
    dirs.push(PathBuf::from("/opt/Basalt/bin"));
    dirs.push(paths::engine_home_dir().join("bin"));
    dirs.push(PathBuf::from(format!("/opt/{svc}/bin")));

    let mut bench: Option<PathBuf> = None;
    let mut probe: Option<PathBuf> = None;
    for cand in &dirs {
        if bench.is_none() {
            let c = cand.join("basalt-bench");
            if is_executable(&c) {
                bench = Some(c);
            }
        }
        if probe.is_none() {
            let c = cand.join("basalt-probe");
            if is_executable(&c) {
                probe = Some(c);
            }
        }
        if bench.is_some() && probe.is_some() {
            break;
        }
    }

    let fixture_names = ["conv.ids", "struct.ids", "prose.ids"];
    let fixture_dirs = [
        PathBuf::from("/opt/basalt/data/bench"),
        PathBuf::from("/opt/Basalt/data/bench"),
        paths::engine_home_dir().join("data").join("bench"),
    ];
    let fixtures = fixture_dirs
        .iter()
        .find(|d| fixture_names.iter().all(|n| d.join(n).is_file()))
        .cloned()
        .unwrap_or_else(|| fixture_dirs[0].clone());
    let fixtures_ok = fixture_names.iter().all(|n| fixtures.join(n).is_file());

    BenchTools {
        bench,
        probe,
        fixtures,
        fixtures_ok,
    }
}

/// One benchmark run mode.
#[derive(Debug, Clone)]
pub struct BenchPreset {
    pub id: String,
    pub binary: String,
    pub args: Vec<String>,
    pub mins: (i64, i64),
    pub needs_engine: bool,
    pub needs_model: bool,
    pub label: String,
    pub desc: String,
    pub available: bool,
}

/// The five run modes (mirrors `_BENCH_PRESET_EN` + the defs table).
pub fn bench_presets(tools: &BenchTools) -> Vec<BenchPreset> {
    let defs: [(&str, &str, &[&str], (i64, i64), bool, bool, &str, &str); 5] = [
        (
            "quick",
            "bench",
            &["-p", "16384", "-t", "conv,struct,prose", "-o", "json"],
            (3, 10),
            true,
            true,
            "Quick",
            "One 16k prefill and the conv/struct/prose fixtures: a fast decode-and-prefill picture.",
        ),
        (
            "full",
            "bench",
            &["-p", "16384,32768,65536", "-t", "conv,struct,prose", "-o", "json", "-r", "2"],
            (10, 25),
            true,
            true,
            "Full",
            "Prefills 16k/32k/65k over 2 repeats: slower, with mean ± standard deviation.",
        ),
        (
            "community",
            "bench",
            &["--community"],
            (5, 20),
            true,
            true,
            "Community row",
            "The fixed public preset with int8 KV and cold engine processes: comparable numbers for the shared table. Needs a free GPU; refuse to submit if experts are read from disk.",
        ),
        (
            "probe",
            "probe",
            &[],
            (3, 8),
            true,
            true,
            "Probe",
            "basalt-probe: rates, decode speeds and recommended values for this machine and model. Nothing is saved.",
        ),
        (
            "hardware",
            "bench",
            &["--hardware"],
            (1, 2),
            false,
            false,
            "Hardware only",
            "basalt-bench --hardware: CPU, RAM read speed, PCIe and copy speed per GPU. The engine is not started.",
        ),
    ];
    defs.iter()
        .map(|(id, binary, args, mins, needs_engine, needs_model, label_en, desc_en)| BenchPreset {
            id: id.to_string(),
            binary: binary.to_string(),
            args: args.iter().map(|s| s.to_string()).collect(),
            mins: *mins,
            needs_engine: *needs_engine,
            needs_model: *needs_model,
            label: i18n::tr(label_en),
            desc: i18n::tr(desc_en),
            available: tools.tool(binary).is_some(),
        })
        .collect()
}

/// Build the run argv, or `Err(error_key)` on a pre-check failure.
#[allow(clippy::too_many_arguments)]
pub fn build_bench_command(
    preset: &BenchPreset,
    tools: &BenchTools,
    model_path: Option<&Path>,
    submitter: &str,
    community_dir: Option<&Path>,
    logs_dir: Option<&Path>,
    manual_args: Option<&[String]>,
) -> Result<Vec<String>, String> {
    let binary = if preset.binary.is_empty() {
        "bench"
    } else {
        preset.binary.as_str()
    };
    let Some(bin_path) = tools.tool(binary) else {
        return Err("bench_no_tool".to_string());
    };
    if preset.needs_model {
        match model_path {
            Some(mp) if mp.is_file() => {}
            _ => return Err("bench_no_model".to_string()),
        }
    }
    if preset.needs_engine && !tools.fixtures_ok {
        return Err("bench_no_fixtures".to_string());
    }

    let mut argv = vec![bin_path.to_string_lossy().into_owned()];
    if preset.id == "community" {
        let name = submitter.trim();
        let re = Regex::new(r"\A\S{1,40}\z").unwrap();
        if !re.is_match(name) {
            return Err("bench_submitter_bad".to_string());
        }
        argv.push("--community".to_string());
        argv.push("--submitter".to_string());
        argv.push(name.to_string());
        if let Some(cd) = community_dir {
            argv.push("--community-dir".to_string());
            argv.push(cd.to_string_lossy().into_owned());
        }
    } else if let Some(ma) = manual_args {
        argv.extend(ma.iter().cloned());
    } else {
        argv.extend(preset.args.iter().cloned());
    }

    if preset.needs_model {
        if let Some(mp) = model_path {
            argv.push("--model".to_string());
            argv.push(mp.to_string_lossy().into_owned());
        }
    }
    if preset.needs_engine {
        if community_dir.is_some() && preset.id != "community" {
            argv.push("--fixtures".to_string());
            argv.push(tools.fixtures.to_string_lossy().into_owned());
        }
        if let Some(ld) = logs_dir {
            argv.push("--logs".to_string());
            argv.push(ld.to_string_lossy().into_owned());
        }
    }
    Ok(argv)
}

/// A parsed benchmark result.
#[derive(Debug, Clone)]
pub struct BenchResult {
    pub preset: String,
    pub json: Option<Value>,
    pub text: String,
}

/// Take the first JSON value from the output (tolerant of surrounding text).
pub fn first_json(text: &str) -> Option<Value> {
    let start = text.find('{')?;
    let de = serde_json::Deserializer::from_str(&text[start..]);
    de.into_iter::<Value>().next().and_then(|r| r.ok())
}

pub fn parse_bench_result(pid: &str, text: &str) -> BenchResult {
    BenchResult {
        preset: pid.to_string(),
        json: first_json(text),
        text: text.to_string(),
    }
}

/// Format a numeric value the way the headline does: grouped thousands with
/// spaces + 2 decimals for large/non-integer values, plain int otherwise.
fn bench_num(v: &Value) -> String {
    let Some(f) = v.as_f64() else {
        return v.to_string();
    };
    if f.abs() >= 1000.0 || f != f.trunc() {
        format_grouped_2dp(f)
    } else {
        (f as i64).to_string()
    }
}

fn format_grouped_2dp(f: f64) -> String {
    let neg = f < 0.0;
    let abs = f.abs();
    let scaled = (abs * 100.0).round() as i64;
    let int_part = scaled / 100;
    let frac_part = scaled % 100;
    let int_str = group_three(&int_part.to_string());
    let mut s = format!("{int_str}.{frac_part:02}");
    if neg {
        s = format!("-{s}");
    }
    s
}

/// Insert a space every 3 digits from the right.
fn group_three(digits: &str) -> String {
    let chars: Vec<char> = digits.chars().collect();
    let n = chars.len();
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        if i > 0 && (n - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(*c);
    }
    out
}

fn walk_headline(node: &Value, out: &mut Vec<(String, String)>) {
    match node {
        Value::Object(map) => {
            for (k, v) in map {
                if v.is_boolean() {
                    continue;
                }
                let key = k.to_lowercase();
                if v.is_number()
                    && ["tps", "tokens_per", "accept", "draft_len", "draft"]
                        .iter()
                        .any(|w| key.contains(w))
                {
                    out.push((k.clone(), bench_num(v)));
                } else if v.is_object() || v.is_array() {
                    walk_headline(v, out);
                }
            }
        }
        Value::Array(arr) => {
            for it in arr.iter().take(30) {
                walk_headline(it, out);
            }
        }
        _ => {}
    }
}

/// Readable numbers from the result JSON: fields with tps/tokens/accept/draft.
pub fn bench_headline(data: &Value) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    walk_headline(data, &mut found);
    let mut seen = std::collections::HashSet::new();
    let mut uniq: Vec<(String, String)> = Vec::new();
    for (k, v) in found {
        if seen.insert(k.clone()) {
            uniq.push((k, v));
        }
    }
    uniq.truncate(8);
    uniq
}

/// `M:SS` or `H:MM:SS`.
pub fn format_bench_elapsed(seconds: i64) -> String {
    let total = seconds.max(0);
    let m = total / 60;
    let s = total % 60;
    if m >= 60 {
        let h = m / 60;
        let m2 = m % 60;
        format!("{h}:{m2:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// A history record for one run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchRecord {
    pub preset: String,
    #[serde(default)]
    pub preset_label: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub when: String,
    #[serde(default)]
    pub dur: i64,
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default)]
    pub code: i64,
    #[serde(default)]
    pub run_dir: Option<String>,
}

pub fn bench_history_path() -> PathBuf {
    paths::bench_history_path()
}

/// Load the bench history (model name → list of records, newest first).
pub fn load_bench_history() -> Map<String, Value> {
    std::fs::read_to_string(bench_history_path())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn write_history(hist: &Map<String, Value>) {
    let path = bench_history_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(&Value::Object(hist.clone())) {
        let _ = std::fs::write(path, text);
    }
}

/// Record a run (newest first, capped at BENCH_HISTORY_LIMIT).
pub fn record_bench_run(model_name: &str, rec: &BenchRecord) {
    if model_name.is_empty() {
        return;
    }
    let mut hist = load_bench_history();
    let mut rows: Vec<Value> = hist
        .get(model_name)
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if let Ok(val) = serde_json::to_value(rec) {
        rows.insert(0, val);
    }
    rows.truncate(BENCH_HISTORY_LIMIT);
    hist.insert(model_name.to_string(), Value::Array(rows));
    write_history(&hist);
}

/// Actual duration (seconds) of the last successful run of a preset.
pub fn bench_last_estimate(model_name: &str, preset_id: &str) -> Option<i64> {
    let hist = load_bench_history();
    let rows = hist.get(model_name).and_then(|v| v.as_array())?;
    for rec in rows {
        if rec.get("preset").and_then(|v| v.as_str()) == Some(preset_id)
            && rec.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
        {
            if let Some(dur) = rec.get("dur").and_then(|v| v.as_i64()) {
                if dur > 0 {
                    return Some(dur);
                }
            }
        }
    }
    None
}

/// Remove a run from history and delete its folder (only inside bench_root).
pub fn delete_bench_run(model_name: &str, run_dir: &str) {
    let mut hist = load_bench_history();
    let rows: Vec<Value> = hist
        .get(model_name)
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.get("run_dir").and_then(|v| v.as_str()) != Some(run_dir))
        .collect();
    if rows.is_empty() {
        hist.remove(model_name);
    } else {
        hist.insert(model_name.to_string(), Value::Array(rows));
    }
    write_history(&hist);

    if !run_dir.is_empty() {
        if let Ok(target) = std::fs::canonicalize(run_dir) {
            let bench_root = bench_root();
            if let Ok(root) = std::fs::canonicalize(&bench_root) {
                if target.is_dir() && target.starts_with(&root) {
                    let _ = std::fs::remove_dir_all(&target);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Process runner (phase 2): spawn the bench command, stream stderr as live log,
// kill the process group on cancel, capture stdout to the result file.
// ---------------------------------------------------------------------------

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Outcome of one bench run.
#[derive(Debug, Clone)]
pub struct BenchRunResult {
    pub ok: bool,
    pub cancelled: bool,
    pub code: i64,
    pub text: String,
    pub run_dir: PathBuf,
    pub err: Option<String>,
}

/// Append one live log line to the shared capped tail (6000 lines).
fn push_log_tail(tail: Option<&Mutex<Vec<String>>>, line: &str) {
    if let Some(tail) = tail {
        if let Ok(mut v) = tail.lock() {
            v.push(line.to_string());
            if v.len() > 6000 {
                let drop = v.len() - 6000;
                v.drain(..drop);
            }
        }
    }
}

/// Spawn a bench process group, stream stderr lines to `log_tx`, capture stdout
/// to `<run_dir>/result.txt`, and honour cancellation (SIGTERM → SIGKILL the
/// group). Mirrors `BenchWorker`.
pub async fn run_bench(
    argv: Vec<String>,
    run_dir: PathBuf,
    cancel: Arc<AtomicBool>,
    log_tx: std::sync::mpsc::Sender<String>,
) -> BenchRunResult {
    run_bench_tracked(argv, run_dir, cancel, log_tx, None).await
}

/// Same as [`run_bench`], additionally appending every live output line to a
/// shared capped tail so a reopened dialog can adopt a run in progress.
pub async fn run_bench_tracked(
    argv: Vec<String>,
    run_dir: PathBuf,
    cancel: Arc<AtomicBool>,
    log_tx: std::sync::mpsc::Sender<String>,
    tail: Option<Arc<Mutex<Vec<String>>>>,
) -> BenchRunResult {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let fail = |err: String, cancelled: bool| BenchRunResult {
        ok: false,
        cancelled,
        code: -1,
        text: String::new(),
        run_dir: run_dir.clone(),
        err: Some(err),
    };

    if let Err(e) = std::fs::create_dir_all(&run_dir) {
        return fail(format!("run dir: {e}"), false);
    }
    let out_path = run_dir.join("result.txt");
    if argv.is_empty() {
        return fail("empty command".to_string(), false);
    }

    // Merged output (original: QProcess MergedChannels): both streams feed
    // the live log and the parsed result text.
    let merged = Arc::new(Mutex::new(String::new()));
    let mut cmd = tokio::process::Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(&run_dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return fail(e.to_string(), false),
    };

    let log_tx_err = log_tx.clone();
    let stdout_task = child.stdout.take().map(|stream| {
        let merged = merged.clone();
        let tail = tail.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) => break,
                    Ok(_) => {
                        let l = line.trim_end().to_string();
                        if !l.is_empty() {
                            let _ = log_tx.send(l.clone());
                            push_log_tail(tail.as_deref(), &l);
                            if let Ok(mut m) = merged.lock() {
                                m.push_str(&l);
                                m.push('\n');
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        })
    });
    let stderr_task = child.stderr.take().map(|stream| {
        let merged = merged.clone();
        let tail = tail.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) => break,
                    Ok(_) => {
                        let l = line.trim_end().to_string();
                        if !l.is_empty() {
                            let _ = log_tx_err.send(l.clone());
                            push_log_tail(tail.as_deref(), &l);
                            if let Ok(mut m) = merged.lock() {
                                m.push_str(&l);
                                m.push('\n');
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        })
    });

    // Wait, polling for cancellation.
    let mut cancelled = false;
    let mut exited: Option<std::process::ExitStatus> = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            #[cfg(unix)]
            if let Some(pid) = child.id() {
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGTERM);
                }
            }
            // Give it a moment, then SIGKILL.
            for _ in 0..15 {
                match child.try_wait() {
                    Ok(Some(s)) => {
                        exited = Some(s);
                        break;
                    }
                    Ok(None) => tokio::time::sleep(std::time::Duration::from_millis(200)).await,
                    Err(_) => break,
                }
            }
            if exited.is_none() {
                #[cfg(unix)]
                if let Some(pid) = child.id() {
                    unsafe {
                        libc::kill(-(pid as i32), libc::SIGKILL);
                    }
                }
                let _ = child.wait().await;
            }
            break;
        }
        match child.try_wait() {
            Ok(Some(s)) => {
                exited = Some(s);
                break;
            }
            Ok(None) => tokio::time::sleep(std::time::Duration::from_millis(200)).await,
            Err(e) => return fail(e.to_string(), cancelled),
        }
    }

    if let Some(t) = stdout_task {
        let _ = t.await;
    }
    if let Some(t) = stderr_task {
        let _ = t.await;
    }

    let code = match &exited {
        Some(s) => s.code().unwrap_or(-1) as i64,
        None => if cancelled { -9 } else { -1 },
    };
    let text = merged.lock().map(|m| m.clone()).unwrap_or_default();
    let _ = std::fs::write(&out_path, &text);
    let ok = !cancelled && exited.map(|s| s.success()).unwrap_or(false);
    BenchRunResult {
        ok,
        cancelled,
        code,
        text,
        run_dir,
        err: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_format() {
        assert_eq!(format_bench_elapsed(0), "0:00");
        assert_eq!(format_bench_elapsed(65), "1:05");
        assert_eq!(format_bench_elapsed(599), "9:59");
        assert_eq!(format_bench_elapsed(3661), "1:01:01");
        assert_eq!(format_bench_elapsed(-5), "0:00");
    }

    #[test]
    fn bench_num_formatting() {
        // < 1000 and integer → plain int.
        assert_eq!(bench_num(&Value::from(5)), "5");
        // grouped + 2 decimals for large / non-integer.
        assert_eq!(bench_num(&serde_json::json!(1234.5)), "1 234.50");
        assert_eq!(bench_num(&serde_json::json!(100000)), "100 000.00");
        assert_eq!(bench_num(&Value::from(0.5)), "0.50");
        assert_eq!(bench_num(&serde_json::json!(-1234.5)), "-1 234.50");
    }

    #[test]
    fn first_json_extracts() {
        assert_eq!(first_json(r#"prefix {"tps": 42} suffix"#), Some(serde_json::json!({"tps": 42})));
        assert_eq!(first_json("no json here"), None);
    }

    #[test]
    fn headline_finds_tps() {
        let data = serde_json::json!({"decode": {"tps": 1200.5, "other": 1}, "accept_rate": 0.9});
        let h = bench_headline(&data);
        let keys: Vec<&str> = h.iter().map(|(k, _)| k.as_str()).collect();
        assert!(keys.contains(&"tps"));
        assert!(keys.contains(&"accept_rate"));
    }

    #[test]
    fn presets_have_five_modes() {
        let tools = BenchTools::default();
        let presets = bench_presets(&tools);
        assert_eq!(presets.len(), 5);
        let ids: Vec<&str> = presets.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, vec!["quick", "full", "community", "probe", "hardware"]);
        // No tools → nothing available.
        assert!(presets.iter().all(|p| !p.available));
    }

    #[test]
    fn build_command_no_tool() {
        let tools = BenchTools::default();
        let presets = bench_presets(&tools);
        let quick = presets.iter().find(|p| p.id == "quick").unwrap();
        assert_eq!(build_bench_command(quick, &tools, None, "", None, None, None), Err("bench_no_tool".to_string()));
    }

    #[test]
    fn build_command_quick_with_model_and_fixtures() {
        let dir = std::env::temp_dir().join("bm_bench_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let model = dir.join("m.basalt");
        std::fs::write(&model, b"x").unwrap();
        let tools = BenchTools {
            bench: Some(dir.join("basalt-bench")),
            probe: None,
            fixtures: dir.join("data"),
            fixtures_ok: true,
        };
        let presets = bench_presets(&tools);
        let quick = presets.iter().find(|p| p.id == "quick").unwrap();
        let argv = build_bench_command(quick, &tools, Some(&model), "", None, Some(&dir.join("logs")), None).unwrap();
        assert!(argv[0].ends_with("basalt-bench"));
        assert!(argv.contains(&"-p".to_string()));
        assert!(argv.contains(&"--model".to_string()));
        assert!(argv.contains(&"--logs".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_bench_captures_output_and_logs() {
        let dir = std::env::temp_dir().join("bm_bench_run");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (log_tx, log_rx) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let argv = vec![
            "sh".to_string(),
            "-c".to_string(),
            "echo stdout-line; echo stderr-line >&2".to_string(),
        ];
        let result = run_bench(argv, dir.clone(), cancel, log_tx).await;
        assert!(result.ok, "err: {:?}", result.err);
        assert_eq!(result.code, 0);
        assert!(result.text.contains("stdout-line"));
        let mut logs = Vec::new();
        while let Ok(l) = log_rx.try_recv() {
            logs.push(l);
        }
        assert!(logs.iter().any(|l| l.contains("stderr-line")), "logs: {logs:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_bench_cancel_kills() {
        let dir = std::env::temp_dir().join("bm_bench_cancel");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (log_tx, _log_rx) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            c2.store(true, Ordering::Relaxed);
        });
        let argv = vec!["sh".to_string(), "-c".to_string(), "sleep 30".to_string()];
        let result = run_bench(argv, dir.clone(), cancel, log_tx).await;
        assert!(result.cancelled);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_command_community_submitter_check() {
        let dir = std::env::temp_dir().join("bm_bench_comm");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let model = dir.join("m.basalt");
        std::fs::write(&model, b"x").unwrap();
        let tools = BenchTools {
            bench: Some(dir.join("basalt-bench")),
            probe: None,
            fixtures: dir.join("data"),
            fixtures_ok: true,
        };
        let presets = bench_presets(&tools);
        let comm = presets.iter().find(|p| p.id == "community").unwrap();
        // Bad submitter (has space).
        assert_eq!(
            build_bench_command(comm, &tools, Some(&model), "two words", None, None, None),
            Err("bench_submitter_bad".to_string())
        );
        // Good submitter.
        let argv = build_bench_command(comm, &tools, Some(&model), "alice", None, None, None).unwrap();
        assert!(argv.contains(&"--submitter".to_string()));
        assert!(argv.contains(&"alice".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod merge_tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn run_bench_merges_stdout_and_stderr() {
        let dir = std::env::temp_dir().join(format!("bm-bench-merge-{}", std::process::id()));
        let result = run_bench(
            vec![
                "sh".to_string(),
                "-c".to_string(),
                "echo out-line; echo err-line >&2".to_string(),
            ],
            dir.clone(),
            Arc::new(AtomicBool::new(false)),
            std::sync::mpsc::channel().0,
        )
        .await;
        let _ = std::fs::remove_dir_all(&dir);
        assert!(result.ok);
        assert!(result.text.contains("out-line"), "{}", result.text);
        assert!(result.text.contains("err-line"), "{}", result.text);
    }
}
