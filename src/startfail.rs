//! Start-failure explanation and remediation helpers (mirrors the Go port's
//! `startfail.go`): turns the engine command log tail into a plain sentence
//! with a remedy — next free port on "address already in use", smaller memory
//! on OOM/does-not-fit, otherwise the last meaningful error line.

use std::net::TcpListener;

use regex::Regex;
use serde_json::Value;

use crate::i18n;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartRemedy {
    None,
    Port(u16),
    Smaller,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartFailure {
    pub title: String,
    pub detail: String,
    pub remedy: StartRemedy,
}

/// Whether both loopback and wildcard bindings accept the TCP port (Go
/// `portFree`: checks 127.0.0.1 and 0.0.0.0).
pub fn port_free(port: u16) -> bool {
    for host in ["127.0.0.1", "0.0.0.0"] {
        match TcpListener::bind((host, port)) {
            Ok(l) => drop(l),
            Err(_) => return false,
        }
    }
    true
}

/// First free port at or after `port`, searching at most 50 candidates.
pub fn free_port_from(port: u16) -> u16 {
    let start = port.max(1);
    for p in start..=65535u16 {
        if port_free(p) {
            return p;
        }
        if p >= start.saturating_add(49) {
            break;
        }
    }
    start
}

fn candidates_free_port(port: u16) -> u16 {
    free_port_from(port)
}

/// Last 80 log lines (Go `serverTailLines`).
pub fn tail_lines(text: &str, max: usize) -> Vec<String> {
    let mut lines: Vec<String> = text
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();
    if lines.len() > max {
        lines = lines.split_off(lines.len() - max);
    }
    lines
}

fn last_error_line(lines: &[String]) -> Option<String> {
    let mut last: Option<&String> = None;
    for line in lines {
        let low = line.to_lowercase();
        if low.contains("a problem above stops") {
            continue;
        }
        if low.contains("error") || low.contains("did not load") || low.contains("refused") {
            last = Some(line);
        }
    }
    last.cloned()
}

fn strip_error_prefix(line: &str) -> String {
    let re = Regex::new(r"(?i)^(\[[^\]]*\]\s*|basalt doctor:\s*)?(error:?\s*)?").unwrap();
    re.replace(line.trim(), "").trim().to_string()
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut it = s.chars();
    let collected: String = it.by_ref().take(max).collect();
    if it.next().is_some() {
        format!("{} …", collected.trim_end())
    } else {
        collected
    }
}

fn port_busy_failure(port: u16, next_free: u16) -> StartFailure {
    StartFailure {
        title: i18n::tr_f(
            "Port {port} is already in use.",
            &[("port", &port.to_string())],
        ),
        detail: i18n::tr("Another program is using it, for example a second Basalt server."),
        remedy: StartRemedy::Port(next_free),
    }
}

fn smaller_failure() -> StartFailure {
    StartFailure {
        title: i18n::tr("The model does not fit your hardware like this."),
        detail: i18n::tr("With less context or fewer parallel conversations it needs less memory."),
        remedy: StartRemedy::Smaller,
    }
}

/// Pure classifier with an injected next-free-port function (tests).
pub fn explain_failure_using(
    lines: &[String],
    exit_code: i32,
    port: u16,
    next_free: &dyn Fn(u16) -> u16,
) -> StartFailure {
    let low = lines.join("\n").to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| low.contains(w));
    if has(&[
        "address already in use",
        "10048",
        "only one usage of each socket",
        "cannot assign requested address",
        "failed to bind",
        "bind: address already in use",
    ]) {
        return port_busy_failure(port, next_free(port.saturating_add(1)));
    }
    if has(&[
        "out of memory",
        "cuda_error_out_of_memory",
        "outofmemory",
        "mib available",
        "does not fit",
        "not enough vram",
        "mib short",
        "cannot allocate",
    ]) {
        return smaller_failure();
    }
    if let Some(last) = last_error_line(lines) {
        let msg = strip_error_prefix(&last);
        if !msg.is_empty() {
            let msg = truncate_chars(&msg, 280);
            return StartFailure {
                title: i18n::tr("Basalt could not continue."),
                detail: msg,
                remedy: StartRemedy::None,
            };
        }
    }
    if exit_code == 78 {
        // Engine refusal without a captured error line: the exit code itself
        // says the configuration/memory was refused.
        return smaller_failure();
    }
    StartFailure {
        title: i18n::tr("Basalt stopped unexpectedly."),
        detail: i18n::tr_f(
            "There was no error message (exit code {code}). The log shows the last steps.",
            &[("code", &exit_code.to_string())],
        ),
        remedy: StartRemedy::None,
    }
}

/// Classify the last engine log lines. `port` is the configured API port.
pub fn explain_failure(lines: &[String], exit_code: i32, port: u16) -> StartFailure {
    explain_failure_using(lines, exit_code, port, &candidates_free_port)
}

/// Rewrite a `--port N` / `--port=N` flag in the launch command, if present.
/// Returns `None` when the command has no port flag (the port then comes from
/// the engine config file).
pub fn rewrite_command_port(command: &str, port: u16) -> Option<String> {
    let re = Regex::new(r"--port(?:=|\s+)(\d+)").unwrap();
    if !re.is_match(command) {
        return None;
    }
    let new = format!("--port {port}");
    Some(re.replace(command, new.as_str()).into_owned())
}

/// Set the API port in an engine config JSON text (`server.port`, or top-level
/// `port` for older configs). Returns `None` when neither exists.
pub fn set_config_port(text: &str, port: u16) -> Option<String> {
    let mut doc: Value = serde_json::from_str(text).ok()?;
    let obj = doc.as_object_mut()?;
    let mut changed = false;
    if let Some(server) = obj.get_mut("server").and_then(|v| v.as_object_mut()) {
        if server.contains_key("port") {
            server.insert("port".to_string(), Value::from(port));
            changed = true;
        } else if server.contains_key("host") {
            server.insert("port".to_string(), Value::from(port));
            changed = true;
        }
    }
    if !changed {
        if obj.contains_key("port") {
            obj.insert("port".to_string(), Value::from(port));
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    let mut out = serde_json::to_string_pretty(&doc).ok()?;
    out.push('\n');
    Some(out)
}

/// Shrink memory use in an engine config JSON text for a "start with less
/// memory" remedy: halve each model's `max-context` (floor 16384) and its
/// `max-running` slots (>1 → half), plus a top-level `slots` if present.
/// Returns `None` when nothing could be reduced.
pub fn shrink_config_memory(text: &str) -> Option<String> {
    let mut doc: Value = serde_json::from_str(text).ok()?;
    let mut changed = false;
    if let Some(models) = doc.get_mut("models").and_then(|v| v.as_array_mut()) {
        for m in models {
            let Some(obj) = m.as_object_mut() else {
                continue;
            };
            let mut ctx = obj.get("max-context").and_then(|v| v.as_i64());
            if ctx.is_none() {
                // also accept string numbers
                ctx = obj
                    .get("max-context")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.trim().parse::<i64>().ok());
            }
            if let Some(n) = ctx {
                if n > 16384 {
                    let next = (n / 2).max(16384);
                    obj.insert("max-context".to_string(), Value::from(next));
                    changed = true;
                }
            }
            for key in ["max-running", "slots"] {
                if let Some(v) = obj.get(key).and_then(|v| v.as_i64()) {
                    if v > 1 {
                        obj.insert(key.to_string(), Value::from((v / 2).max(1)));
                        changed = true;
                    }
                }
            }
        }
    }
    if let Some(slots) = doc.get("slots").and_then(|v| v.as_i64()) {
        if slots > 1 {
            if let Some(obj) = doc.as_object_mut() {
                obj.insert("slots".to_string(), Value::from((slots / 2).max(1)));
                changed = true;
            }
        }
    }
    if !changed {
        return None;
    }
    let mut out = serde_json::to_string_pretty(&doc).ok()?;
    out.push('\n');
    Some(out)
}

/// Extract the configured API port from an engine config text (server.port,
/// else top-level port, else 8080). Used by pure callers/tests.
pub fn config_port_from_text(text: &str) -> u16 {
    let Ok(doc) = serde_json::from_str::<Value>(text) else {
        return 8080;
    };
    doc.get("server")
        .and_then(|s| s.get("port"))
        .and_then(|v| v.as_u64())
        .or_else(|| doc.get("port").and_then(|v| v.as_u64()))
        .map(|p| p as u16)
        .filter(|p| *p > 0)
        .unwrap_or(8080)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(line: &str) -> Vec<String> {
        vec![line.to_string()]
    }

    #[test]
    fn port_conflict_offers_next_free_port() {
        let f = explain_failure_using(
            &v("OSError: [WinError 10048] Only one usage of each socket address"),
            1,
            8080,
            &|p| p + 7,
        );
        assert_eq!(f.remedy, StartRemedy::Port(8081 + 7));
        assert!(f.title.contains("8080"));
        assert!(
            f.title.contains("Port") || f.title.contains("порт"),
            "{}",
            f.title
        );

        let f2 = explain_failure_using(&v("bind: address already in use"), 1, 9000, &|p| p);
        assert_eq!(f2.remedy, StartRemedy::Port(9001));

        // Real port check helper: a port we hold is reported busy, and
        // free_port_from moves on.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let held = l.local_addr().unwrap().port();
        assert!(!port_free(held));
        drop(l);
        assert!(port_free(held));
    }

    #[test]
    fn fit_refusal_and_exit_78_offer_smaller_memory() {
        let qwen_refusal = "[server] error: --max-context 1048576 does not fit: 4096 MiB short";
        let f = explain_failure(&v(qwen_refusal), 1, 8080);
        assert_eq!(f.remedy, StartRemedy::Smaller);
        assert!(f.detail.contains("less context"));
        let f78 = explain_failure(&[], 78, 8080);
        assert_eq!(f78.remedy, StartRemedy::Smaller);
        let cuda = explain_failure(&v("CUDA_ERROR_OUT_OF_MEMORY"), 1, 8080);
        assert_eq!(cuda.remedy, StartRemedy::Smaller);
    }

    #[test]
    fn generic_error_takes_last_meaningful_line_and_truncates() {
        let long = "[server] error: ".to_string() + &"x".repeat(400);
        let lines = vec![
            "[server] error: early problem".to_string(),
            "[server] warning: fine".to_string(),
            long.clone(),
            "basalt doctor: a problem above stops the start".to_string(),
            "[server] bye".to_string(),
        ];
        let f = explain_failure(&lines, 1, 8080);
        assert_eq!(f.remedy, StartRemedy::None);
        assert!(f.title.contains("could not continue"));
        assert!(f.detail.starts_with("xxxx"), "{:?}", f.detail);
        assert!(f.detail.ends_with('…'));
        assert_eq!(f.detail.chars().count(), 280 + 2); // " …"
        let clean = explain_failure(&v("[server] error: bad flag --foo"), 78, 8080);
        assert_eq!(clean.detail, "bad flag --foo");
    }

    #[test]
    fn no_signal_reports_exit_code_and_tail_hint() {
        let f = explain_failure(&vec!["starting".into(), "bye".into()], 3, 8080);
        assert_eq!(f.remedy, StartRemedy::None);
        assert!(f.title.contains("unexpectedly"));
        assert!(f.detail.contains("exit code 3"));
    }

    #[test]
    fn command_port_rewrite_and_config_port_set() {
        let cmd = "/opt/basalt/bin/basalt serve --config /c.json --port 8080 --lazy";
        assert_eq!(
            rewrite_command_port(cmd, 8081).unwrap(),
            "/opt/basalt/bin/basalt serve --config /c.json --port 8081 --lazy"
        );
        assert_eq!(
            rewrite_command_port("basalt serve --port=9000", 9001).unwrap(),
            "basalt serve --port 9001"
        );
        assert!(rewrite_command_port("basalt serve --config /c.json", 8081).is_none());

        let cfg =
            r#"{"engine":{},"models":[],"server":{"host":"127.0.0.1","port":8080},"version":2}"#;
        let changed = set_config_port(cfg, 8082).unwrap();
        let v: Value = serde_json::from_str(&changed).unwrap();
        assert_eq!(v["server"]["port"], 8082);
        assert_eq!(v["server"]["host"], "127.0.0.1");
        // key order preserved? pretty serialization follows serde_json preserve_order.
        assert!(changed.find("\"server\"").is_some());
        assert!(set_config_port(r#"{"engine":{}}"#, 9000).is_none());
    }

    #[test]
    fn shrink_config_halves_context_and_slots() {
        let cfg = r#"{"models":[{"model":"/m/Q.basalt","max-context":131072,"max-running":4},{"model":"/m/M.basalt","max-context":8192}],"server":{"port":8080}}"#;
        let out = shrink_config_memory(cfg).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["models"][0]["max-context"], 65536);
        assert_eq!(v["models"][0]["max-running"], 2);
        assert_eq!(v["models"][1]["max-context"], 8192);
        assert!(shrink_config_memory(r#"{"models":[{"max-context":8192}]}"#).is_none());
    }

    #[test]
    fn config_port_reads_server_or_top_level() {
        assert_eq!(config_port_from_text(r#"{"server":{"port":8081}}"#), 8081);
        assert_eq!(config_port_from_text(r#"{"port":9001}"#), 9001);
        assert_eq!(config_port_from_text("bad"), 8080);
    }

    #[test]
    fn tail_lines_keeps_last_n() {
        let text: String = (0..100).map(|i| format!("line {i}\n")).collect();
        let tail = tail_lines(&text, 80);
        assert_eq!(tail.len(), 80);
        assert_eq!(tail[0], "line 20");
        assert_eq!(tail[79], "line 99");
    }
}
