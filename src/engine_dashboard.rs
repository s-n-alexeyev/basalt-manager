//! Full SSE snapshot for the Overview dashboard, mirroring the state that
//! basalt's web Console (`serve/web/app.js`) draws: live rates, slots, recent
//! requests, session totals, hardware and the expert map. Parsed from the
//! same `/api/state/stream` line as [`crate::engine_activity::EngineActivity`]
//! (the lean activity struct stays on the IPC path for the tray tooltip; this
//! richer dashboard stays in-process).

use serde_json::Value;

#[derive(Clone, Debug, Default)]
pub struct EngineDashboard {
    pub live: DashLive,
    pub engine: DashEngine,
    pub experts_map: DashExpertsMap,
    pub hardware: DashHardware,
    pub hardware_static: DashHardwareStatic,
    pub history: DashHistory,
    pub requests: Vec<DashRequest>,
    pub best: DashBest,
    pub totals: DashTotals,
    pub slots: Vec<DashSlot>,
    pub started: Option<f64>,
    pub conversation: DashConversation,
}

#[derive(Clone, Debug, Default)]
pub struct DashLive {
    pub state: String,
    pub tok_s: f64,
    pub prefill_tok_s_mean: f64,
    pub prompt_tokens: i64,
    pub queued: i64,
    pub slots_total: i64,
    pub slots_active: i64,
    pub kv_used: i64,
    pub kv_capacity: i64,
}

#[derive(Clone, Debug, Default)]
pub struct DashEngine {
    pub model: String,
    pub max_context: i64,
    pub context: i64,
    pub quant: String,
    pub kv: String,
    pub version: String,
    pub commit: String,
    pub gpus: String,
    pub expert_slots: i64,
    pub expert_total: i64,
    pub ram_experts_mib: i64,
    /// Present when the engine reports `spill` at all.
    pub spill_experts: Option<i64>,
    pub spill_bytes: Option<f64>,
    pub host_weight_bytes: Option<f64>,
    pub host_embedding_bytes: Option<f64>,
    pub host_vision_bytes: Option<f64>,
    pub gpu_weight_bytes: Option<f64>,
    pub running: i64,
}

#[derive(Clone, Debug, Default)]
pub struct DashExpertsMap {
    pub kind: String,
    pub total: i64,
    pub tier: Vec<i64>,
    pub routed: Vec<f64>,
    pub recent: Vec<f64>,
}

/// Radius `k` of the largest centred hexagonal number `3k(k+1)+1 <= n`. Only a
/// centred hexagonal cell count tiles a regular hexagon with clean edges; any
/// other count leaves stepped edges (user request 27.12.2026 «подбирай такое
/// количество ячеек чтобы они ровно укладывались в форму»).
pub(crate) fn centered_hex_radius(n: usize) -> usize {
    let mut k = 0;
    while 3 * (k + 1) * (k + 2) + 1 <= n {
        k += 1;
    }
    k
}

/// Cell count of a centred hexagonal arrangement of radius `k`.
pub(crate) fn centered_hex_count(k: usize) -> usize {
    3 * k * (k + 1) + 1
}

/// Proportionally aggregate `src` (len >= target) down to `target` cells: output
/// cell `j` covers the source range `[j*src/target, (j+1)*src/target)`. Preserves
/// the source ordering (layers) while fitting the engine's slice count to a
/// centred hexagonal number.
fn remap_agg_i64(src: &[i64], target: usize) -> Vec<i64> {
    let n = src.len();
    let mut out = Vec::with_capacity(target);
    for j in 0..target {
        let start = (j * n) / target;
        let end = ((((j + 1) * n) / target).max(start + 1)).min(n);
        out.push(src[start..end].iter().copied().max().unwrap_or(0));
    }
    out
}

fn remap_agg_f64(src: &[f64], target: usize) -> Vec<f64> {
    let n = src.len();
    let mut out = Vec::with_capacity(target);
    for j in 0..target {
        let start = (j * n) / target;
        let end = ((((j + 1) * n) / target).max(start + 1)).min(n);
        out.push(src[start..end].iter().sum());
    }
    out
}

/// Fit an experts-map slice count to the nearest centred hexagonal number below
/// it, aggregating the leftover slices into their neighbours, so the map renders
/// as a clean hexagon. No-op when the count already is a centred hexagonal one.
fn fit_experts_map_to_hex(map: &mut DashExpertsMap) {
    let src = map.tier.len();
    if src < 7 {
        return;
    }
    let target = centered_hex_count(centered_hex_radius(src));
    if target >= src {
        return;
    }
    map.tier = remap_agg_i64(&map.tier, target);
    if map.routed.len() == src {
        map.routed = remap_agg_f64(&map.routed, target);
    }
    if map.recent.len() == src {
        map.recent = remap_agg_f64(&map.recent, target);
    }
}

#[derive(Clone, Debug, Default)]
pub struct DashGpu {
    pub index: i64,
    pub util: Option<f64>,
    pub mem_used: Option<f64>,
    pub mem_total: Option<f64>,
    pub temp: Option<f64>,
    pub power: Option<f64>,
    pub power_limit: Option<f64>,
    pub pcie_gen: Option<i64>,
    pub pcie_width: Option<i64>,
    pub pcie_rx_mb: Option<f64>,
    pub pcie_tx_mb: Option<f64>,
    pub sm_clock: Option<f64>,
    pub mem_clock: Option<f64>,
    pub h2d_gbps: Option<f64>,
    pub throttle: String,
    pub expert_slots: Option<i64>,
    pub vram_experts: Option<f64>,
    pub vram_kv: Option<f64>,
    pub vram_other: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct DashHardware {
    pub gpus: Vec<DashGpu>,
    pub cpu: Option<f64>,
    pub ram_used: Option<f64>,
    pub ram_total: Option<f64>,
    pub disk_read_mb: Option<f64>,
    pub disk_hist: Vec<f64>,
    pub cpu_ccd: Vec<f64>,
    pub ram_experts: Option<f64>,
    pub ram_page_cache: Option<f64>,
    pub ram_other: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct DashNamedGpu {
    pub index: i64,
    pub name: String,
    pub bus: String,
}

#[derive(Clone, Debug, Default)]
pub struct DashHardwareStatic {
    pub gpus: Vec<DashNamedGpu>,
    pub cpu_name: String,
    pub cores: i64,
    pub threads: i64,
    pub driver: String,
    pub cuda: String,
}

#[derive(Clone, Debug, Default)]
pub struct DashHistory {
    pub tok_s: Vec<f64>,
    pub prefill_tok_s_mean: Vec<f64>,
    pub gpus: Vec<DashGpuHistory>,
}

#[derive(Clone, Debug, Default)]
pub struct DashGpuHistory {
    pub index: i64,
    pub util: Vec<f64>,
    pub power: Vec<f64>,
    pub temp: Vec<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct DashRequest {
    pub id: String,
    pub path: String,
    pub slot: i64,
    pub time: Option<f64>,
    pub duration_s: Option<f64>,
    pub finish: String,
    pub prompt_tokens: Option<i64>,
    pub reused: Option<i64>,
    pub output_tokens: Option<i64>,
    pub prompt_ms: Option<f64>,
    pub decode_tok_s: Option<f64>,
    pub hit_rate: Option<f64>,
    pub pcie_share: Option<f64>,
    pub ssd_share: Option<f64>,
    pub ttft_s: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct DashBestEntry {
    pub tok_s: Option<f64>,
    pub id: String,
    pub time: Option<f64>,
    pub output_tokens: Option<i64>,
    pub read_tokens: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct DashBest {
    pub decode: Option<DashBestEntry>,
    pub prefill: Option<DashBestEntry>,
}

#[derive(Clone, Debug, Default)]
pub struct DashTotals {
    pub since: Option<f64>,
    pub requests: Option<i64>,
    pub prompt: Option<i64>,
    pub reused: Option<i64>,
    pub written: Option<i64>,
    pub prompt_ms: Option<f64>,
    pub decode_ms: Option<f64>,
    pub cost_usd: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct DashSlot {
    pub id: i64,
    pub n_ctx: Option<i64>,
    pub is_processing: bool,
    pub state: String,
    pub tok_s: Option<f64>,
    pub generated: Option<i64>,
    pub max_tokens: Option<i64>,
    pub prompt_tokens: Option<i64>,
    pub prefill_done: Option<i64>,
    pub reused: Option<i64>,
    pub ttft_s: Option<f64>,
    pub ctx_used: Option<i64>,
    pub draft_len: Option<f64>,
    pub model: String,
    pub api: String,
    pub path: String,
    pub prompt_ms: Option<f64>,
    pub started: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct DashConversation {
    pub parked: i64,
    pub bytes: Option<f64>,
    pub cache_slots: i64,
    pub evictions: i64,
}

fn jstr(v: Option<&Value>) -> String {
    v.and_then(|x| x.as_str()).map(|s| s.to_string()).unwrap_or_default()
}
fn jf(v: Option<&Value>) -> Option<f64> {
    v.and_then(|x| x.as_f64())
}
fn ji(v: Option<&Value>) -> Option<i64> {
    v.and_then(|x| {
        x.as_i64()
            .or_else(|| x.as_f64().map(|f| f.round() as i64))
    })
}
fn arr<'a>(v: Option<&'a Value>) -> &'a [Value] {
    v.and_then(|x| x.as_array()).map(|v| v.as_slice()).unwrap_or(&[])
}
fn vec_f64(v: Option<&Value>) -> Vec<f64> {
    arr(v)
        .iter()
        .filter_map(|x| x.as_f64())
        .collect()
}
fn vec_i64(v: Option<&Value>) -> Vec<i64> {
    arr(v)
        .iter()
        .map(|x| {
            x.as_i64()
                .or_else(|| x.as_f64().map(|f| f.round() as i64))
                .unwrap_or(0)
        })
        .collect()
}
fn obj<'a>(v: Option<&'a Value>) -> Option<&'a serde_json::Map<String, Value>> {
    v.and_then(|x| x.as_object())
}

fn parse_request(v: &Value) -> Option<DashRequest> {
    let o = v.as_object()?;
    Some(DashRequest {
        id: jstr(o.get("id")),
        path: jstr(o.get("path")),
        slot: ji(o.get("slot")).unwrap_or(0),
        time: jf(o.get("time")),
        duration_s: jf(o.get("duration_s")),
        finish: jstr(o.get("finish")),
        prompt_tokens: ji(o.get("prompt_tokens")),
        reused: ji(o.get("reused")),
        output_tokens: ji(o.get("output_tokens")),
        prompt_ms: jf(o.get("prompt_ms")),
        decode_tok_s: jf(o.get("decode_tok_s")),
        hit_rate: jf(o.get("hit_rate")),
        pcie_share: jf(o.get("pcie_share")),
        ssd_share: jf(o.get("ssd_share")),
        ttft_s: jf(o.get("ttft_s")),
    })
}

fn parse_best_entry(v: Option<&Value>) -> Option<DashBestEntry> {
    let o = obj(v)?;
    Some(DashBestEntry {
        tok_s: jf(o.get("tok_s")),
        id: jstr(o.get("id")),
        time: jf(o.get("time")),
        output_tokens: ji(o.get("output_tokens")),
        read_tokens: ji(o.get("read_tokens")),
    })
}

fn parse_slot(v: &Value) -> Option<DashSlot> {
    let o = v.as_object()?;
    Some(DashSlot {
        id: ji(o.get("id")).unwrap_or(0),
        n_ctx: ji(o.get("n_ctx")),
        is_processing: o
            .get("is_processing")
            .and_then(|x| x.as_bool())
            .unwrap_or(false),
        state: jstr(o.get("state")),
        tok_s: jf(o.get("tok_s")),
        generated: ji(o.get("generated")),
        max_tokens: ji(o.get("max_tokens")),
        prompt_tokens: ji(o.get("prompt_tokens")),
        prefill_done: ji(o.get("prefill_done")),
        reused: ji(o.get("reused")),
        ttft_s: jf(o.get("ttft_s")),
        ctx_used: ji(o.get("ctx_used")),
        draft_len: jf(o.get("draft_len")),
        model: jstr(o.get("model")),
        api: jstr(o.get("api")),
        path: jstr(o.get("path")),
        prompt_ms: jf(o.get("prompt_ms")),
        started: jf(o.get("started")),
    })
}

fn parse_gpu(v: &Value) -> Option<DashGpu> {
    let o = v.as_object()?;
    let parts = obj(o.get("vram_parts"));
    Some(DashGpu {
        index: ji(o.get("index")).unwrap_or(0),
        util: jf(o.get("util")),
        mem_used: jf(o.get("mem_used")),
        mem_total: jf(o.get("mem_total")),
        temp: jf(o.get("temp")),
        power: jf(o.get("power")),
        power_limit: jf(o.get("power_limit")),
        pcie_gen: ji(o.get("pcie_gen")),
        pcie_width: ji(o.get("pcie_width")),
        pcie_rx_mb: jf(o.get("pcie_rx_mb")),
        pcie_tx_mb: jf(o.get("pcie_tx_mb")),
        sm_clock: jf(o.get("sm_clock")),
        mem_clock: jf(o.get("mem_clock")),
        h2d_gbps: jf(o.get("h2d_gbps")),
        throttle: jstr(o.get("throttle")),
        expert_slots: ji(o.get("expert_slots")),
        vram_experts: parts.and_then(|p| jf(p.get("experts"))),
        vram_kv: parts.and_then(|p| jf(p.get("kv"))),
        vram_other: parts.and_then(|p| jf(p.get("other"))),
    })
}

/// Parse the dashboard fields of one SSE JSON value. Requires a `live` block
/// (same gate as the activity parser: frames without telemetry are ignored).
pub fn parse_dashboard_value(v: &Value) -> Option<EngineDashboard> {
    let root = v.as_object()?;
    let live = root.get("live")?.as_object()?;
    let mut d = EngineDashboard::default();

    d.live.state = jstr(live.get("state"));
    d.live.tok_s = jf(live.get("tok_s")).unwrap_or(0.0);
    d.live.prefill_tok_s_mean = jf(live.get("prefill_tok_s_mean")).unwrap_or(0.0);
    d.live.prompt_tokens = ji(live.get("prompt_tokens")).unwrap_or(0);
    d.live.queued = ji(live.get("queued")).unwrap_or(0);
    if let Some(s) = obj(live.get("slots")) {
        d.live.slots_total = ji(s.get("total")).unwrap_or(0);
        d.live.slots_active = ji(s.get("active")).unwrap_or(0);
    }
    if let Some(kv) = obj(live.get("kv")) {
        d.live.kv_used = ji(kv.get("used_tokens")).unwrap_or(0);
        d.live.kv_capacity = ji(kv.get("capacity_tokens")).unwrap_or(0);
    }

    if let Some(e) = obj(root.get("engine")) {
        d.engine.model = jstr(e.get("model"));
        d.engine.max_context = ji(e.get("max_context")).unwrap_or(0);
        d.engine.context = ji(e.get("context")).unwrap_or(0);
        d.engine.quant = jstr(e.get("quant"));
        d.engine.kv = jstr(e.get("kv"));
        d.engine.version = jstr(e.get("engine"));
        d.engine.commit = jstr(e.get("commit"));
        d.engine.gpus = jstr(e.get("gpus"));
        d.engine.expert_slots = ji(e.get("expert_slots")).unwrap_or(0);
        d.engine.expert_total = ji(e.get("expert_total")).unwrap_or(0);
        d.engine.ram_experts_mib = ji(e.get("ram_experts_mib")).unwrap_or(0);
        d.engine.running = ji(e.get("running")).unwrap_or(0);
        if let Some(sp) = obj(e.get("spill")) {
            d.engine.spill_experts = Some(ji(sp.get("experts")).unwrap_or(0));
            d.engine.spill_bytes = jf(sp.get("bytes"));
        }
        d.engine.host_weight_bytes = jf(e.get("host_weight_bytes"));
        d.engine.host_embedding_bytes = jf(e.get("host_embedding_bytes"));
        d.engine.host_vision_bytes = jf(e.get("host_vision_bytes"));
        d.engine.gpu_weight_bytes = jf(e.get("gpu_weight_bytes"));
    }

    if let Some(em) = obj(root.get("experts_map")) {
        d.experts_map.kind = jstr(em.get("kind"));
        d.experts_map.total = ji(em.get("total")).unwrap_or(0);
        d.experts_map.tier = vec_i64(em.get("tier"));
        d.experts_map.routed = vec_f64(em.get("routed"));
        d.experts_map.recent = vec_f64(em.get("recent"));
        fit_experts_map_to_hex(&mut d.experts_map);
    }

    if let Some(hw) = obj(root.get("hardware")) {
        d.hardware.gpus = arr(hw.get("gpus"))
            .iter()
            .filter_map(parse_gpu)
            .collect();
        d.hardware.cpu = jf(hw.get("cpu"));
        d.hardware.ram_used = jf(hw.get("ram_used"));
        d.hardware.ram_total = jf(hw.get("ram_total"));
        d.hardware.disk_read_mb = jf(hw.get("disk_read_mb"));
        d.hardware.disk_hist = vec_f64(hw.get("disk_hist"));
        d.hardware.cpu_ccd = vec_f64(hw.get("cpu_ccd"));
        if let Some(rp) = obj(hw.get("ram_parts")) {
            d.hardware.ram_experts = jf(rp.get("experts"));
            d.hardware.ram_page_cache = jf(rp.get("page_cache"));
            d.hardware.ram_other = jf(rp.get("other"));
        }
    }

    if let Some(st) = obj(root.get("hardware_static")) {
        d.hardware_static.gpus = arr(st.get("gpus"))
            .iter()
            .filter_map(|v| {
                let o = v.as_object()?;
                Some(DashNamedGpu {
                    index: ji(o.get("index")).unwrap_or(0),
                    name: jstr(o.get("name")),
                    bus: jstr(o.get("bus")),
                })
            })
            .collect();
        d.hardware_static.cpu_name = jstr(st.get("cpu_name"));
        d.hardware_static.cores = ji(st.get("cores")).unwrap_or(0);
        d.hardware_static.threads = ji(st.get("threads")).unwrap_or(0);
        d.hardware_static.driver = jstr(st.get("driver"));
        d.hardware_static.cuda = jstr(st.get("cuda"));
    }

    if let Some(h) = obj(root.get("history")) {
        d.history.tok_s = vec_f64(h.get("tok_s"));
        d.history.prefill_tok_s_mean = vec_f64(h.get("prefill_tok_s_mean"));
        d.history.gpus = arr(h.get("gpus"))
            .iter()
            .filter_map(|v| {
                let o = v.as_object()?;
                Some(DashGpuHistory {
                    index: ji(o.get("index")).unwrap_or(0),
                    util: vec_f64(o.get("util")),
                    power: vec_f64(o.get("power")),
                    temp: vec_f64(o.get("temp")),
                })
            })
            .collect();
    }

    d.requests = arr(root.get("requests"))
        .iter()
        .filter_map(parse_request)
        .take(12)
        .collect();

    if let Some(b) = obj(root.get("best")) {
        d.best.decode = parse_best_entry(b.get("decode"));
        d.best.prefill = parse_best_entry(b.get("prefill"));
    }

    if let Some(t) = obj(root.get("totals")) {
        d.totals = DashTotals {
            since: jf(t.get("since")),
            requests: ji(t.get("requests")),
            prompt: ji(t.get("prompt")),
            reused: ji(t.get("reused")),
            written: ji(t.get("written")),
            prompt_ms: jf(t.get("prompt_ms")),
            decode_ms: jf(t.get("decode_ms")),
            cost_usd: jf(t.get("cost_usd")),
        };
    }

    d.slots = arr(root.get("slots"))
        .iter()
        .filter_map(parse_slot)
        .collect();

    d.started = jf(root.get("started"));

    if let Some(c) = obj(root.get("conversation")) {
        d.conversation = DashConversation {
            parked: ji(c.get("parked")).unwrap_or(0),
            bytes: jf(c.get("bytes")),
            cache_slots: ji(c.get("cache_slots")).unwrap_or(0),
            evictions: ji(c.get("evictions")).unwrap_or(0),
        };
    }
    Some(d)
}

/// Parse one SSE `data: {...}` line into the dashboard snapshot.
pub fn parse_dashboard_line(line: &str) -> Option<EngineDashboard> {
    let raw = line.trim().strip_prefix("data:")?.trim();
    let v: Value = serde_json::from_str(raw).ok()?;
    parse_dashboard_value(&v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dashboard_parses_live_requests_slots_hardware_history() {
        let line = r#"data: {"slots":[{"id":0,"n_ctx":524288,"is_processing":false,"state":"idle","tok_s":0.0,"generated":0,"prompt_tokens":0,"ctx_used":176204,"model":null}],"engine":{"model":"DeepSeek-V4.1-Flash","max_context":524288,"context":524288,"quant":"IQ1_M","kv":"fp8+fp4","engine":"0.11.0","commit":"14a54d7236","gpus":"0000:01:00.0","expert_slots":640,"expert_total":15360,"ram_experts_mib":8208,"spill":{"experts":14400,"bytes":123951513600},"running":0},"live":{"state":"generating","tok_s":57.4,"prefill_tok_s_mean":null,"prompt_tokens":12,"queued":2,"slots":{"total":1,"active":1},"kv":{"used_tokens":176204,"capacity_tokens":524288}},"experts_map":{"kind":"experts","total":15360,"tier":[3,0,2,3],"routed":[0.85,4.25,7.66,1.7],"recent":[15.5,37.86,19.2,21.22]},"hardware":{"gpus":[{"index":0,"util":18,"mem_used":15973810176,"mem_total":17094934528,"temp":54,"power":75.839,"power_limit":300.0,"sm_clock":2865,"mem_clock":13801,"vram_parts":{"experts":5488246784,"kv":184549376,"other":10301014016}}],"cpu":20.6,"ram_used":21463552000,"ram_total":66751840256,"disk_read_mb":1349.07,"disk_hist":[3960.88,3877.8],"ram_parts":{"experts":8606711808,"page_cache":49072713728,"other":12856840192}},"hardware_static":{"gpus":[{"index":0,"name":"NVIDIA GeForce RTX 5070 Ti","bus":"0000:01:00.0"}],"cpu_name":"AMD Ryzen 7 7700","cores":8,"threads":16,"driver":"620.85.02","cuda":"13.5"},"history":{"tok_s":[9.62,9.38],"prefill_tok_s_mean":[0,1200],"gpus":[{"index":0,"util":[99,100],"power":[88.5,92.4],"temp":[60,61]}]},"requests":[{"id":"r_4022","path":"/v1/chat/completions","slot":0,"time":1798305722.37,"duration_s":51.8,"finish":"stop","prompt_tokens":175746,"reused":175528,"output_tokens":459,"prompt_ms":5751.8,"decode_tok_s":10.0,"hit_rate":0.569,"pcie_share":0.0,"ssd_share":0.214,"ttft_s":5.92}],"best":{"decode":{"tok_s":11.7,"id":"r_4003"},"prefill":{"tok_s":936.8,"id":"r_3997","read_tokens":257237}},"totals":{"since":1797651455,"requests":4022,"prompt":733633910,"reused":718451057,"written":3467937,"prompt_ms":55781961.4,"decode_ms":333951435.7,"cost_usd":0.0},"started":1798293699,"conversation":{"parked":1,"bytes":251878964,"cache_slots":4,"evictions":0}}"#;
        let d = parse_dashboard_line(line).unwrap();
        assert_eq!(d.live.state, "generating");
        assert_eq!(d.live.tok_s, 57.4);
        assert_eq!(d.live.queued, 2);
        assert_eq!(d.live.slots_total, 1);
        assert_eq!(d.engine.model, "DeepSeek-V4.1-Flash");
        assert_eq!(d.engine.expert_slots, 640);
        assert_eq!(d.engine.spill_experts, Some(14400));
        assert!((d.engine.spill_bytes.unwrap() - 123951513600.0).abs() < 1.0);
        assert_eq!(d.experts_map.tier, vec![3, 0, 2, 3]);
        assert_eq!(d.experts_map.recent.len(), 4);
        assert_eq!(d.hardware.gpus.len(), 1);
        assert_eq!(d.hardware.gpus[0].temp, Some(54.0));
        assert_eq!(d.hardware_static.cpu_name, "AMD Ryzen 7 7700");
        assert_eq!(d.hardware_static.driver, "620.85.02");
        assert_eq!(d.history.tok_s, vec![9.62, 9.38]);
        assert_eq!(d.history.gpus[0].util, vec![99.0, 100.0]);
        assert_eq!(d.requests.len(), 1);
        assert_eq!(d.requests[0].id, "r_4022");
        assert_eq!(d.requests[0].hit_rate, Some(0.569));
        assert_eq!(d.best.decode.unwrap().tok_s, Some(11.7));
        assert_eq!(d.best.prefill.unwrap().read_tokens, Some(257237));
        assert_eq!(d.totals.requests, Some(4022));
        assert_eq!(d.slots.len(), 1);
        assert_eq!(d.slots[0].ctx_used, Some(176204));
        assert_eq!(d.started, Some(1798293699.0));
        assert_eq!(d.conversation.parked, 1);
    }

    #[test]
    fn experts_map_slice_count_fits_to_a_centred_hexagon() {
        // 576 slices fit down to the nearest centred hexagonal number, 547
        // (k=13); the leftover slices are aggregated into their neighbours so
        // the map tiles a clean hexagon (user request 27.12.2026).
        let mut map = DashExpertsMap {
            kind: "experts".into(),
            total: 15360,
            tier: (0..576_i64).map(|i| (i % 4) as i64).collect(),
            routed: (0..576).map(|i| i as f64).collect(),
            recent: vec![1.0; 576],
        };
        fit_experts_map_to_hex(&mut map);
        assert_eq!(map.tier.len(), 547);
        assert_eq!(map.routed.len(), 547);
        assert_eq!(map.recent.len(), 547);
        assert!(map.tier.iter().all(|&t| (0..4).contains(&t)));
        // A count that already is a centred hexagonal number is untouched.
        let mut exact = DashExpertsMap {
            tier: vec![2; 547],
            routed: vec![3.0; 547],
            recent: vec![1.0; 547],
            ..Default::default()
        };
        fit_experts_map_to_hex(&mut exact);
        assert_eq!(exact.tier.len(), 547);
        assert!(exact.tier.iter().all(|&t| t == 2));
        // Tiny counts (< 7) are left alone.
        let mut small = DashExpertsMap {
            tier: vec![0; 4],
            routed: vec![0.0; 4],
            recent: vec![0.0; 4],
            ..Default::default()
        };
        fit_experts_map_to_hex(&mut small);
        assert_eq!(small.tier.len(), 4);
    }

    #[test]
    fn idle_nulls_and_missing_blocks_default_safely() {
        let d = parse_dashboard_line(
            r#"data: {"live":{"state":"idle","tok_s":null,"phase":null,"prompt_tokens":null,"queued":0}}"#,
        )
        .unwrap();
        assert_eq!(d.live.state, "idle");
        assert_eq!(d.live.tok_s, 0.0);
        assert!(d.requests.is_empty());
        assert!(d.experts_map.tier.is_empty());
        assert_eq!(d.engine.spill_experts, None);
        assert!(parse_dashboard_line("data: {\"hardware\":{}}").is_none());
        assert!(parse_dashboard_line("not data").is_none());
        assert!(parse_dashboard_line("data: {bad json").is_none());
    }
}
