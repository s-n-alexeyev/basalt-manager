//! Live engine activity over the engine's SSE endpoint `/api/state/stream`
//! (mirrors the Go port's `activity.go`): parses `live.state/phase/tok_s`,
//! `experts_map.routed/tier`, expert placement counts and SSD read rate. The
//! tray tooltip and Models status bar show the current phase/speed.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::i18n;
use crate::ui::Shared;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct EngineActivity {
    /// Model currently served by the engine (`engine.model` in the SSE payload).
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub tokens_per_s: f64,
    #[serde(default)]
    pub prompt_tokens: i64,
    #[serde(default)]
    pub routed: Vec<f64>,
    #[serde(default)]
    pub tier: Vec<i64>,
    #[serde(default)]
    pub in_vram: u32,
    #[serde(default)]
    pub in_ram: u32,
    #[serde(default)]
    pub on_ssd: u32,
    #[serde(default)]
    pub ram_experts_mib: u32,
    #[serde(default)]
    pub disk_read_mb: f64,
}

#[derive(Deserialize)]
struct SseLine {
    #[serde(default)]
    live: Option<SseLive>,
    #[serde(default)]
    experts_map: Option<SseExperts>,
    #[serde(default)]
    engine: Option<SseEngine>,
    #[serde(default)]
    hardware: Option<SseHardware>,
}

#[derive(Deserialize)]
struct SseLive {
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    phase: Option<String>,
    #[serde(default)]
    tok_s: Option<f64>,
    #[serde(default)]
    prompt_tokens: Option<i64>,
}

#[derive(Deserialize)]
struct SseExperts {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    routed: Vec<f64>,
    #[serde(default)]
    tier: Vec<i64>,
}

#[derive(Deserialize)]
struct SseEngine {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    expert_slots: Option<i64>,
    #[serde(default)]
    expert_total: Option<i64>,
    #[serde(default)]
    ram_experts_mib: Option<i64>,
    #[serde(default)]
    spill: Option<SseSpill>,
}

#[derive(Deserialize)]
struct SseSpill {
    #[serde(default)]
    experts: Option<i64>,
}

#[derive(Deserialize)]
struct SseHardware {
    #[serde(default)]
    disk_read_mb: Option<f64>,
}

/// Parse one SSE `data: {...}` line. Mirrors Go `parseActivity`: requires a
/// `live` block; `routed` is ignored for `kind == "weights"`; placement counts
/// derive VRAM/RAM/SSD shares when total/slots are positive.
pub fn parse_activity_line(line: &str) -> Option<EngineActivity> {
    let raw = line.trim().strip_prefix("data:")?.trim();
    let msg: SseLine = serde_json::from_str(raw).ok()?;
    let live = msg.live.as_ref()?;
    let mut act = EngineActivity {
        // The engine's idle snapshots send JSON nulls for these fields; plain
        // defaults do NOT accept null (serde default only fills missing
        // keys), which used to drop every idle telemetry event.
        state: live.state.clone().unwrap_or_default(),
        phase: live.phase.clone().unwrap_or_default(),
        tokens_per_s: live.tok_s.unwrap_or(0.0),
        prompt_tokens: live.prompt_tokens.unwrap_or(0),
        disk_read_mb: msg
            .hardware
            .as_ref()
            .and_then(|h| h.disk_read_mb)
            .unwrap_or(0.0),
        ..Default::default()
    };
    if let Some(exp) = &msg.experts_map {
        act.tier = exp.tier.clone();
        if exp.kind != "weights" {
            act.routed = exp.routed.clone();
        }
    }
    if let Some(eng) = &msg.engine {
        if let Some(model) = &eng.model {
            if !model.trim().is_empty() {
                act.model = model.clone();
            }
        }
        let expert_total = eng.expert_total.unwrap_or(0);
        let expert_slots = eng.expert_slots.unwrap_or(0);
        if expert_total > 0 && expert_slots > 0 {
            let total = expert_total as u32;
            let slots = expert_slots as u32;
            act.in_vram = slots.min(total);
            if let Some(spill) = &eng.spill {
                let rest = total.saturating_sub(act.in_vram);
                act.on_ssd = (spill.experts.unwrap_or(0).max(0) as u32).min(rest);
            }
            act.in_ram = total.saturating_sub(act.in_vram).saturating_sub(act.on_ssd);
        }
        let ram_mib = eng.ram_experts_mib.unwrap_or(0);
        if ram_mib > 0 {
            act.ram_experts_mib = ram_mib as u32;
        }
    }
    Some(act)
}

/// Parse an arbitrary JSON value as an SSE event (testing/parsing helper).
pub fn parse_activity_value(v: &Value) -> Option<EngineActivity> {
    let line = format!("data: {}", serde_json::to_string(v).ok()?);
    parse_activity_line(&line)
}

fn activity_url(shared: &Shared) -> (String, String) {
    let cfg = shared.config();
    let url = crate::engine::resolve_monitor_url(&cfg, &shared.sudo);
    let key = crate::engine::resolve_api_key(&cfg, &shared.sudo);
    (
        format!("{}/api/state/stream", url.trim_end_matches('/')),
        key,
    )
}

/// Spawn the SSE follower. Reconnects every 2 s while the engine is active and
/// clears the stored activity when the engine goes inactive. The task lives
/// for the process lifetime (same as the Go `followActivity` goroutine).
pub fn spawn_activity_stream(shared: Shared) {
    let rt = shared.rt.clone();
    rt.spawn(async move {
        // One streaming client with no overall timeout (an SSE stream stays
        // open until the server ends). connect_timeout protects the dial-up.
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .ok();
        loop {
            let active = if crate::ipc::is_child() {
                // A daemon-spawned child asks the daemon; a standalone
                // `--main-window`/`--dialog` test launch has no daemon and
                // falls back to the local service/process check instead of
                // never connecting.
                crate::ipc::request_engine_active()
                    .unwrap_or_else(|| crate::ui::engine_is_active(&shared))
            } else {
                crate::ui::engine_is_active(&shared)
            };
            if !active {
                let had_activity = shared
                    .engine_activity
                    .lock()
                    .map(|mut a| a.take().is_some())
                    .unwrap_or(false);
                if let Ok(mut dash) = shared.engine_dashboard.lock() {
                    dash.take();
                }
                if had_activity && crate::ipc::is_child() {
                    crate::ipc::send(&crate::ipc::Msg::EngineActivity(None));
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            let (url, key) = activity_url(&shared);
            let Some(client) = client.as_ref() else {
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            };
            let mut req = client.get(&url);
            if !key.is_empty() {
                req = req.bearer_auth(&key);
            }
            let resp = match req.send().await {
                Ok(r) if r.status().is_success() => r,
                _ => {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
            };
            use futures::StreamExt;
            let mut stream = resp.bytes_stream();
            let mut buf: Vec<u8> = Vec::new();
            let mut last_ok = false;
            while let Some(chunk) = stream.next().await {
                let Ok(bytes) = chunk else { break };
                buf.extend_from_slice(&bytes);
                while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                    let line = String::from_utf8_lossy(&buf[..pos]).trim().to_string();
                    buf.drain(..=pos);
                    if let Some(act) = parse_activity_line(&line) {
                        last_ok = true;
                        if let Ok(mut slot) = shared.engine_activity.lock() {
                            *slot = Some(act.clone());
                        }
                        if let Some(dash) = crate::engine_dashboard::parse_dashboard_line(&line) {
                            if let Ok(mut slot) = shared.engine_dashboard.lock() {
                                *slot = Some(dash);
                            }
                        }
                        if crate::ipc::is_child() {
                            crate::ipc::send(&crate::ipc::Msg::EngineActivity(Some(act)));
                        }
                    }
                }
            }
            let _ = last_ok;
            // Stream ended (engine stopped or network broke): reconnect delay.
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}

/// Status-bar caption for the current live phase (`Generating: X tok/s`,
/// `Reading: N tokens`). `None` while idle/no telemetry.
pub fn activity_status_line(shared: &Shared) -> Option<String> {
    let act = shared.engine_activity.lock().ok()?.clone()?;
    let state = act.state.to_lowercase();
    let phase = act.phase.to_lowercase();
    if state == "idle" {
        return None;
    }
    if state.starts_with("reading") || phase.starts_with("reading") {
        if act.prompt_tokens > 0 {
            return Some(i18n::tr_f(
                "Reading: {tokens} tokens",
                &[("tokens", &act.prompt_tokens.to_string())],
            ));
        }
        return None;
    }
    if act.tokens_per_s > 0.0 {
        return Some(i18n::tr_f(
            "Generating: {rate} tok/s",
            &[("rate", &format!("{:.0}", act.tokens_per_s))],
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_idle_snapshot_still_parses_model_and_hardware() {
        let line = r#"data: {"live":{"state":"idle","prompt_tokens":null,"generated":null,"elapsed_s":null,"tok_s":null,"phase":null},"experts_map":{"kind":"experts","tier":[2,0],"routed":[0.64,1.0]},"engine":{"model":"Qwen4-35B-A3B","expert_slots":760,"expert_total":15360,"ram_experts_mib":8208,"spill":{"experts":14400}},"hardware":{"disk_read_mb":3954.65}}"#;
        let act = parse_activity_line(line).unwrap();
        assert_eq!(act.model, "Qwen4-35B-A3B");
        assert_eq!(act.state, "idle");
        assert_eq!(act.tokens_per_s, 0.0);
        assert_eq!(act.in_vram, 760);
        assert_eq!(act.on_ssd, 14400);
        assert_eq!(act.in_ram, 200);
        assert_eq!(act.ram_experts_mib, 8208);
        assert!((act.disk_read_mb - 3954.65).abs() < 1e-3);
    }

    #[test]
    fn parse_activity_matches_go_shape() {
        let line = r#"data: {"live":{"state":"generating","phase":"decode","tok_s":57.4,"prompt_tokens":12},"experts_map":{"kind":"routed","routed":[1,2,3],"tier":[0,1,2,3]},"engine":{"model":"Qwen4-35B-A3B","expert_slots":512,"expert_total":1024,"ram_experts_mib":2048,"spill":{"experts":100}},"hardware":{"disk_read_mb":3.5}}"#;
        let act = parse_activity_line(line).unwrap();
        assert_eq!(act.model, "Qwen4-35B-A3B");
        assert_eq!(act.state, "generating");
        assert_eq!(act.phase, "decode");
        assert_eq!(act.tokens_per_s, 57.4);
        assert_eq!(act.prompt_tokens, 12);
        assert_eq!(act.routed, vec![1.0, 2.0, 3.0]);
        assert_eq!(act.tier, vec![0, 1, 2, 3]);
        assert_eq!(act.in_vram, 512);
        assert_eq!(act.on_ssd, 100);
        assert_eq!(act.in_ram, 1024 - 512 - 100);
        assert_eq!(act.ram_experts_mib, 2048);
        assert_eq!(act.disk_read_mb, 3.5);
        assert!(parse_activity_line("not data").is_none());
        assert!(parse_activity_line("data: {\"hardware\":{}}").is_none());
    }

    #[test]
    fn weights_kind_drops_routed_and_placement_clamps() {
        let act = parse_activity_line(
            r#"data: {"live":{"state":"reading","phase":"reading","tok_s":0,"prompt_tokens":9999},"experts_map":{"kind":"weights","routed":[1,2],"tier":[0]},"engine":{"expert_slots":10,"expert_total":100,"spill":{"experts":500}}}"#,
        )
        .unwrap();
        assert!(act.routed.is_empty());
        assert_eq!(act.tier, vec![0]);
        assert_eq!(act.in_vram, 10);
        assert_eq!(act.on_ssd, 90); // clamped to total - slots
        assert_eq!(act.in_ram, 0);
        // `engine.model` is optional: an older payload without it still parses.
        assert!(act.model.is_empty());
    }

    #[test]
    fn status_line_uses_current_language_keys() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        *shared.engine_activity.lock().unwrap() = Some(EngineActivity {
            state: "generating".into(),
            tokens_per_s: 57.4,
            ..Default::default()
        });
        let line = activity_status_line(&shared).unwrap();
        assert!(line.contains("57"), "{line}");
        *shared.engine_activity.lock().unwrap() = Some(EngineActivity {
            state: "reading".into(),
            phase: "reading".into(),
            prompt_tokens: 12345,
            ..Default::default()
        });
        let line = activity_status_line(&shared).unwrap();
        assert!(line.contains("12345"), "{line}");
        *shared.engine_activity.lock().unwrap() = Some(EngineActivity {
            state: "idle".into(),
            ..Default::default()
        });
        assert!(activity_status_line(&shared).is_none());
    }
}
