//! `.basalt` pack introspection (BASALTMF header + `meta` section), GGUF
//! summary, hardware detection and model advice. Mirrors `inspect_basalt_header`,
//! `read_basalt_pack_meta`, `gguf_summary`, `detect_hardware`,
//! `suggest_model_entry`, `build_model_advice` and the arch tables.
//!
//! All of this is heavy/blocking — call from background threads.

use std::path::{Path, PathBuf};

use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::i18n;

pub const BASALTMF_HEADER_SIZE: usize = 65536;
pub const BASALTMF_ENTRY_SIZE: usize = 128;
pub const BASALTMF_FIRST_ENTRY: usize = 64;
pub const BASALTMF_META_MAX_BYTES: usize = 24 * 1024 * 1024;

// ---------------------------------------------------------------------------
// BASALTMF header
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct BasaltSection {
    pub name: String,
    pub offset: u64,
    pub size: u64,
    pub sha256: String,
    pub part: u8,
}

#[derive(Debug, Clone, Default)]
pub struct BasaltHeader {
    pub version: u32,
    pub total_size: u64,
    pub sections: Vec<BasaltSection>,
    pub part: u8,
    pub extra_parts: u8,
    pub pack_id: String,
}

fn read_u32(buf: &[u8], off: usize) -> u32 {
    let mut b = [0u8; 4];
    if off + 4 <= buf.len() {
        b.copy_from_slice(&buf[off..off + 4]);
    }
    u32::from_le_bytes(b)
}

fn read_u64(buf: &[u8], off: usize) -> u64 {
    let mut b = [0u8; 8];
    if off + 8 <= buf.len() {
        b.copy_from_slice(&buf[off..off + 8]);
    }
    u64::from_le_bytes(b)
}

fn hex_bytes(buf: &[u8]) -> String {
    hex::encode(buf)
}

/// Parse the BASALTMF v2/v3 header. Empty `sections` for a non-BASALTMF file.
pub fn inspect_basalt_header(path: &Path) -> BasaltHeader {
    let mut info = BasaltHeader::default();
    let Ok(file) = std::fs::File::open(path) else {
        return info;
    };
    use std::io::Read;
    let mut raw_head = vec![0u8; BASALTMF_HEADER_SIZE];
    let mut reader = std::io::BufReader::new(file);
    if reader.read(&mut raw_head).unwrap_or(0) < 8 {
        return info;
    }
    if &raw_head[0..8] != b"BASALTMF" {
        return info;
    }
    let version = read_u32(&raw_head, 8);
    let n_sections = read_u32(&raw_head, 12);
    let total_size = read_u64(&raw_head, 16);
    info.version = version;
    info.total_size = total_size;
    let limit = (n_sections as usize).min(511);
    for i in 0..limit {
        let base = BASALTMF_FIRST_ENTRY + i * BASALTMF_ENTRY_SIZE;
        if base + BASALTMF_ENTRY_SIZE > raw_head.len() {
            break;
        }
        let name_end = raw_head[base..base + 64]
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(64);
        let name = String::from_utf8_lossy(&raw_head[base..base + name_end]).into_owned();
        if name.is_empty() {
            continue;
        }
        let offset = read_u64(&raw_head, base + 64);
        let size = read_u64(&raw_head, base + 72);
        let sha = hex_bytes(&raw_head[base + 80..base + 112]);
        let sec_part = if version >= 3 {
            raw_head[base + 112]
        } else {
            0
        };
        info.sections.push(BasaltSection {
            name,
            offset,
            size,
            sha256: sha,
            part: sec_part,
        });
    }
    if version >= 3 {
        info.part = raw_head[24];
        info.extra_parts = raw_head[25];
        info.pack_id = hex_bytes(&raw_head[32..64]);
    }
    info
}

/// The sibling file of a multi-part pack part by 0-based index
/// (NAME-01.basalt, NAME-02.basalt, …). `None` when the file carries no part
/// suffix but another part is needed.
fn pack_sibling_path(path: &Path, part_index: i64) -> Option<PathBuf> {
    if part_index <= 0 {
        return Some(path.to_path_buf());
    }
    let re = Regex::new(r"^(.+)-(\d{2})\.basalt$").unwrap();
    let name = path.file_name().map(|s| s.to_string_lossy().into_owned())?;
    let caps = re.captures(&name)?;
    let base = caps.get(1)?.as_str();
    let new_name = format!("{base}-{:02}.basalt", part_index + 1);
    Some(path.with_file_name(new_name))
}

#[derive(Debug, Clone, Default)]
pub struct PackMeta {
    pub pack_name: String,
    pub license: String,
    pub gguf_kv: Map<String, Value>,
    pub has_vision: bool,
    pub has_mtp: bool,
    /// Destination quantization type of the pack's n-gram (PLE/engram) table
    /// tensor `per_layer_token_embd.weight`, when the pack carries one
    /// (hover facts for `--ple-io`; the engine's side-table readers —
    /// qwen4exp/deepseek41/hy4flash — all look up exactly this tensor).
    pub ple_tensor_type: Option<String>,
}

/// Scan a parsed pack `meta` object for the n-gram (PLE/engram) table tensor
/// `per_layer_token_embd.weight` and return its destination type (e.g.
/// `IQ4_NL`). Pure helper over the already-parsed JSON (the 12 MB meta is
/// parsed once per path and cached by the caller); `None` when the pack has
/// no such tensor (models without a PLE table — `--ple-io` is inert there).
pub fn ple_tensor_type_from_meta(obj: &Map<String, Value>) -> Option<String> {
    let tensors = obj.get("tensors").and_then(|v| v.as_array())?;
    for t in tensors {
        let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name == "per_layer_token_embd.weight" {
            return Some(
                t.get("dst_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            );
        }
    }
    None
}

/// Parse the first JSON value of the pack `meta` section text, tolerating
/// trailing padding bytes / leading junk (original's tolerant `raw_decode`).
fn parse_pack_meta_json(text: &str) -> Option<Value> {
    let mut de = serde_json::Deserializer::from_str(text);
    if let Ok(v) = Value::deserialize(&mut de) {
        return Some(v);
    }
    if let Some(start) = text.find('{') {
        let mut de2 = serde_json::Deserializer::from_str(&text[start..]);
        if let Ok(v) = Value::deserialize(&mut de2) {
            return Some(v);
        }
    }
    None
}

/// Read the pack's `meta` section (JSON with gguf_kv, name, license).
pub fn read_basalt_pack_meta(path: &Path) -> PackMeta {
    let header = inspect_basalt_header(path);
    if header.sections.is_empty() {
        return PackMeta::default();
    }
    let Some(meta_sec) = header.sections.iter().find(|s| s.name == "meta") else {
        return PackMeta::default();
    };
    let Some(source) = pack_sibling_path(path, meta_sec.part as i64) else {
        return PackMeta::default();
    };
    if !source.is_file() {
        return PackMeta::default();
    }
    let Ok(file) = std::fs::File::open(&source) else {
        return PackMeta::default();
    };
    use std::io::{Seek, SeekFrom};
    let mut reader = std::io::BufReader::new(file);
    if reader.seek(SeekFrom::Start(meta_sec.offset)).is_err() {
        return PackMeta::default();
    }
    let max = (meta_sec.size as usize).min(BASALTMF_META_MAX_BYTES);
    // The `meta` section carries the JSON followed by padding/trailing
    // bytes: read the whole section (read_to_end, not one `read`, which may
    // return short) and parse the first JSON value — parity with the
    // original's tolerant `raw_decode` parsing.
    let mut blob = Vec::with_capacity(max.min(24 * 1024 * 1024));
    {
        use std::io::Read;
        if reader.take(max as u64).read_to_end(&mut blob).is_err() || blob.is_empty() {
            return PackMeta::default();
        }
    }
    let text = String::from_utf8_lossy(&blob);
    let parsed: Value = match parse_pack_meta_json(&text) {
        Some(v) => v,
        None => return PackMeta::default(),
    };
    let Some(obj) = parsed.as_object() else {
        return PackMeta::default();
    };
    let Some(gguf_kv) = obj.get("gguf_kv").and_then(|v| v.as_object()) else {
        return PackMeta::default();
    };
    let pack_name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let license_name = obj
        .get("license")
        .and_then(|v| v.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let has_vision = header
        .sections
        .iter()
        .any(|s| s.name.starts_with("vision/"));
    let has_mtp = header.sections.iter().any(|s| s.name.starts_with("mtp/"));
    let ple_tensor_type = ple_tensor_type_from_meta(obj);
    PackMeta {
        pack_name,
        license: license_name,
        gguf_kv: gguf_kv.clone(),
        has_vision,
        has_mtp,
        ple_tensor_type,
    }
}

// ---------------------------------------------------------------------------
// GGUF summary
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct GgufSummary {
    pub kv_layers: u32,
    pub arch: String,
    pub block_count: u32,
    pub context: u32,
    pub n_head: u32,
    pub n_kv: u32,
    pub head_dim: u32,
    pub embedding: u32,
    pub experts: u32,
    pub expert_used: u32,
    pub sampling: Map<String, Value>,
}

fn gguf_int(kv: &Map<String, Value>, arch: &str, keys: &[&str]) -> u32 {
    for key in keys {
        for prefix in [format!("{arch}."), "general.".to_string()] {
            if let Some(v) = kv.get(&format!("{prefix}{key}")) {
                if let Some(n) = v.as_i64() {
                    return n as u32;
                }
                if let Some(f) = v.as_f64() {
                    return f as u32;
                }
            }
        }
    }
    0
}

/// Derive architecture/layers/heads/context/experts/sampling from gguf_kv.
pub fn gguf_summary(pack_meta: &PackMeta) -> GgufSummary {
    let kv = &pack_meta.gguf_kv;
    let arch = kv
        .get("general.architecture")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let block_count = gguf_int(kv, &arch, &["block_count"]);
    let context = gguf_int(kv, &arch, &["context_length"]);
    let n_head = gguf_int(kv, &arch, &["attention.head_count", "head_count"]);
    let mut n_kv = gguf_int(
        kv,
        &arch,
        &[
            "attention.head_count_kv",
            "head_count_kv",
            "attention.head_count",
        ],
    );
    let emb = gguf_int(kv, &arch, &["embedding_length"]);
    let mut head_dim = gguf_int(
        kv,
        &arch,
        &["attention.key_length", "attention.value_length", "head_dim"],
    );
    if head_dim == 0 && n_head > 0 && emb > 0 {
        head_dim = emb / n_head;
    }
    if n_kv == 0 {
        n_kv = n_head;
    }
    let interval = gguf_int(kv, &arch, &["full_attention_interval"]).max(1);
    let kv_layers = if block_count > 0 && interval > 1 {
        block_count / interval
    } else {
        block_count
    };
    let mut sampling = Map::new();
    for (k, v) in kv {
        if let Some(rest) = k.strip_prefix("general.sampling.") {
            sampling.insert(rest.to_string(), v.clone());
        }
    }
    let experts = gguf_int(kv, &arch, &["expert_count"]);
    let expert_used = gguf_int(kv, &arch, &["expert_used_count"]);
    GgufSummary {
        kv_layers,
        arch,
        block_count,
        context,
        n_head,
        n_kv,
        head_dim,
        embedding: emb,
        experts,
        expert_used,
        sampling,
    }
}

/// Upper-bound KV cache per token at `--kv int8` (1 byte/value, K and V).
pub fn estimate_kv_per_token(summary: &GgufSummary) -> i64 {
    let layers = if summary.kv_layers > 0 {
        summary.kv_layers
    } else {
        summary.block_count
    };
    if layers == 0 || summary.n_kv == 0 || summary.head_dim == 0 {
        return 0;
    }
    2 * (layers as i64) * (summary.n_kv as i64) * (summary.head_dim as i64)
}

// ---------------------------------------------------------------------------
// Hardware
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct Gpu {
    pub name: String,
    pub vram: i64,
    pub cc: String,
}

#[derive(Debug, Clone, Default)]
pub struct Hardware {
    pub gpus: Vec<Gpu>,
    pub ram_total: i64,
    pub ram_avail: i64,
    pub cpus: u32,
}

#[derive(Debug, Clone, Default)]
pub struct HardwareProfile {
    pub blackwell: bool,
    pub blackwell_count: usize,
    pub main_vram: i64,
    pub low_vram: bool,
    pub ram_total: i64,
    pub known: bool,
}

/// Detect GPU (nvidia-smi), RAM (/proc/meminfo) and core count.
pub fn detect_hardware() -> Hardware {
    let mut hw = Hardware {
        cpus: std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(0),
        ..Default::default()
    };
    if let Ok(out) = crate::platform::hidden_command("nvidia-smi")
        .args([
            "--query-gpu=name,memory.total,compute_cap",
            "--format=csv,noheader,nounits",
        ])
        .output()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        let cc_re = Regex::new(r"^\d+\.\d+$").unwrap();
        for line in text.lines() {
            let parts: Vec<&str> = line.split(',').map(|p| p.trim()).collect();
            if parts.len() >= 2 {
                let vram = parts[1]
                    .parse::<f64>()
                    .map(|m| (m * 1024.0 * 1024.0) as i64)
                    .unwrap_or(0);
                let mut cc = String::new();
                if parts.len() >= 3 && cc_re.is_match(parts[2]) {
                    cc = parts[2].to_string();
                }
                hw.gpus.push(Gpu {
                    name: parts[0].to_string(),
                    vram,
                    cc,
                });
            }
        }
    }
    #[cfg(unix)]
    {
        if let Ok(text) = std::fs::read_to_string("/proc/meminfo") {
            for line in text.lines() {
                let mut cols = line.split_whitespace();
                let key = cols.next().unwrap_or("");
                let kb: i64 = cols.next().unwrap_or("0").parse().unwrap_or(0);
                match key {
                    "MemTotal:" => hw.ram_total = kb * 1024,
                    "MemAvailable:" => hw.ram_avail = kb * 1024,
                    _ => {}
                }
            }
        }
    }
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status = MEMORYSTATUSEX::default();
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut status) }.is_ok() {
            hw.ram_total = status.ullTotalPhys as i64;
            hw.ram_avail = status.ullAvailPhys as i64;
        }
    }
    hw
}

/// Machine profile: Blackwell presence/count, main VRAM, low-VRAM flag, RAM.
pub fn hardware_profile(hw: &Hardware) -> HardwareProfile {
    let blackwell: Vec<&Gpu> = hw.gpus.iter().filter(|g| g.cc.starts_with("12.")).collect();
    let main_vram = blackwell.first().map(|g| g.vram).unwrap_or(0);
    HardwareProfile {
        blackwell: !blackwell.is_empty(),
        blackwell_count: blackwell.len(),
        main_vram,
        low_vram: !blackwell.is_empty() && main_vram > 0 && main_vram < 12 * 1024 * 1024 * 1024,
        ram_total: hw.ram_total,
        known: !hw.gpus.is_empty(),
    }
}

// ---------------------------------------------------------------------------
// Architecture tables
// ---------------------------------------------------------------------------

struct ArchSpec {
    allowed: &'static [&'static str],
    rec: &'static str,
    small: &'static str,
}

fn arch_kv(arch: &str) -> Option<ArchSpec> {
    let s = match arch {
        "qwen4exp" => ArchSpec {
            allowed: &["fp16", "int8", "nvfp4", "q4_0", "k8v4", "k8v5"],
            rec: "int8",
            small: "q4_0",
        },
        "qwen35" => ArchSpec {
            allowed: &["fp16", "int8", "nvfp4", "k8v5"],
            rec: "int8",
            small: "k8v5",
        },
        "qwen35moe" => ArchSpec {
            allowed: &["fp16", "int8", "nvfp4", "k8v5"],
            rec: "int8",
            small: "k8v5",
        },
        "deepseek41" => ArchSpec {
            allowed: &["fp8", "fp16"],
            rec: "fp8",
            small: "fp8",
        },
        "hy4flash" => ArchSpec {
            allowed: &["fp16", "fp8"],
            rec: "fp8",
            small: "fp8",
        },
        "inkling2" => ArchSpec {
            allowed: &["fp16", "fp8", "int8", "nvfp4"],
            rec: "int8",
            small: "int8",
        },
        "ernie55" => ArchSpec {
            allowed: &["fp8", "fp16"],
            rec: "fp8",
            small: "fp8",
        },
        "gemma4" => ArchSpec {
            allowed: &["fp16", "fp8"],
            rec: "fp8",
            small: "fp8",
        },
        "glm5next" => ArchSpec {
            allowed: &["fp16"],
            rec: "fp16",
            small: "fp16",
        },
        _ => return None,
    };
    Some(s)
}

/// Allowed `kv` values for an architecture (empty for unknown arch).
pub fn arch_kv_options(arch: &str) -> Vec<String> {
    arch_kv(arch)
        .map(|s| s.allowed.iter().map(|x| x.to_string()).collect())
        .unwrap_or_default()
}

/// Whether the architecture is known to the engine (gates kv/gpu-mode/vision
/// and the flag combos in the params form).
pub fn arch_known(arch: &str) -> bool {
    arch_kv(arch).is_some()
}

fn arch_vision(arch: &str) -> bool {
    matches!(
        arch,
        "qwen4exp" | "qwen35" | "qwen35moe" | "deepseek41" | "hy4flash" | "inkling2" | "gemma4"
    )
}

/// Whether the architecture supports the vision encoder (`ARCH_VISION`).
pub fn arch_vision_supported(arch: &str) -> bool {
    arch_vision(arch)
}

fn arch_peer(arch: &str) -> bool {
    matches!(
        arch,
        "qwen4exp"
            | "qwen35"
            | "qwen35moe"
            | "deepseek41"
            | "hy4flash"
            | "inkling2"
            | "ernie55"
            | "glm5next"
    )
}

/// Whether the architecture supports peer GPU mode (`ARCH_PEER`).
pub fn arch_peer_supported(arch: &str) -> bool {
    arch_peer(arch)
}

fn is_route_flag_arch(arch: &str) -> bool {
    matches!(arch, "qwen4exp" | "deepseek41" | "hy4flash" | "ernie55")
}

/// Initial model-entry fields for this machine + the pack's architecture.
pub fn suggest_model_entry(
    arch: &str,
    summary: &GgufSummary,
    hw: &Hardware,
    pack_size: i64,
) -> Map<String, Value> {
    let profile = hardware_profile(hw);
    let mut entry = Map::new();
    let arch = arch.to_string();
    if let Some(spec) = arch_kv(&arch) {
        let kv = if profile.low_vram {
            spec.small
        } else {
            spec.rec
        };
        let kv = if spec.allowed.contains(&kv) {
            kv
        } else {
            spec.allowed[0]
        };
        entry.insert("kv".to_string(), Value::from(kv));
        entry.insert(
            "max-context".to_string(),
            Value::from(if profile.low_vram { 65536 } else { 262144 }),
        );
    } else {
        let ctx = if summary.context > 0 {
            summary.context
        } else {
            8192
        };
        entry.insert("max-context".to_string(), Value::from(ctx as i64));
    }
    if profile.low_vram {
        entry.insert("vram-reserve-mib".to_string(), Value::from(1024));
    }
    if arch_vision(&arch) {
        entry.insert("vision".to_string(), Value::from("dynamic"));
    }
    if profile.blackwell {
        if profile.blackwell_count >= 2 && arch_peer(&arch) {
            entry.insert("gpu".to_string(), Value::from("0,1"));
            entry.insert("gpu-mode".to_string(), Value::from("peer"));
        } else {
            entry.insert("gpu".to_string(), Value::from("0"));
        }
    }
    let mem_total = profile.ram_total + profile.main_vram;
    let heavy_moe = arch_kv(&arch).is_some()
        && summary.experts > 0
        && mem_total > 0
        && pack_size > 2 * mem_total;
    if heavy_moe {
        entry.insert("max-context".to_string(), Value::from(65536));
        entry.insert("vram-reserve-mib".to_string(), Value::from(100));
        entry.insert("spec".to_string(), Value::from(0));
        if is_route_flag_arch(&arch) {
            entry.insert("route-prior".to_string(), Value::from(true));
            entry.insert("route-tail-skip".to_string(), Value::from(true));
        }
    }
    entry
}

// ---------------------------------------------------------------------------
// Advice / hardware formatting
// ---------------------------------------------------------------------------

/// Human-readable hardware lines.
pub fn format_hw_hardware(hw: &Hardware) -> Vec<String> {
    let mut lines = Vec::new();
    if hw.gpus.is_empty() {
        lines.push(i18n::tr("GPU: not detected"));
    } else {
        for g in &hw.gpus {
            lines.push(i18n::tr_f(
                "GPU: {gpu} — {vram} (sm {cc})",
                &[
                    ("gpu", &g.name),
                    ("vram", &i18n::format_bytes(Some(g.vram))),
                    ("cc", if g.cc.is_empty() { "?" } else { &g.cc }),
                ],
            ));
        }
    }
    if hw.ram_total > 0 {
        lines.push(i18n::tr_f(
            "RAM: {free} available of {total}",
            &[
                ("free", &i18n::format_bytes(Some(hw.ram_avail))),
                ("total", &i18n::format_bytes(Some(hw.ram_total))),
            ],
        ));
    }
    if hw.cpus > 0 {
        lines.push(i18n::tr_f("CPU: {n} cores", &[("n", &hw.cpus.to_string())]));
    }
    lines
}

/// FACTS-only model advice for this machine (no "will it fit" predictions).
pub fn build_model_advice(size: i64, summary: &GgufSummary, hw: &Hardware) -> Vec<String> {
    let mut advice = Vec::new();
    if hw.gpus.is_empty() {
        advice.push(i18n::tr("GPU inference needs an NVIDIA Blackwell (sm_120) card; no GPU was detected, so this model will not run here."));
        return advice;
    }
    let blackwell: Vec<&Gpu> = hw.gpus.iter().filter(|g| g.cc.starts_with("12.")).collect();
    if blackwell.is_empty() {
        let g = &hw.gpus[0];
        advice.push(i18n::tr_f(
            "{gpu} (sm {cc}) is not Blackwell: the engine runs GPU inference on Blackwell only (older cards serve as a second peer card for some models).",
            &[("gpu", &g.name), ("cc", if g.cc.is_empty() { "?" } else { &g.cc })],
        ));
        return advice;
    }
    let experts = summary.experts as i64;
    let active = summary.expert_used as i64;
    if experts > 0 {
        advice.push(i18n::tr_f(
            "MoE: {experts} experts, {active} active. The whole pack is {size} — that is the point of MoE: part of the weights stays in memory, the rest streams from disk, so speed depends on the disk.",
            &[
                ("experts", &experts.to_string()),
                ("active", &active.to_string()),
                ("size", &i18n::format_bytes(Some(size))),
            ],
        ));
    } else if size > 0 {
        advice.push(i18n::tr_f(
            "Dense model: all {size} of weights must stay in memory.",
            &[("size", &i18n::format_bytes(Some(size)))],
        ));
    }
    let kv_rate = estimate_kv_per_token(summary);
    if kv_rate > 0 {
        advice.push(i18n::tr_f(
            "KV cache estimate (--kv int8): up to {kv} per 1024 tokens.",
            &[("kv", &i18n::format_bytes(Some(kv_rate * 1024)))],
        ));
    }
    advice
}

/// Official model limits from the engine's docs/models/models.json entry.
pub fn engine_entry_notes(entry: &Map<String, Value>) -> Vec<String> {
    if entry.is_empty() {
        return Vec::new();
    }
    let mtype = entry
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let inputs: Vec<String> = entry
        .get("input")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default();
    let inputs = inputs.join(", ");
    let max_context = entry
        .get("maxContext")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let max_gpus = entry.get("maxGpus").and_then(|v| v.as_i64()).unwrap_or(0);
    if mtype.is_empty() && inputs.is_empty() && max_context == 0 && max_gpus == 0 {
        return Vec::new();
    }
    let num = |n: i64| -> String {
        if n == 0 {
            "?".to_string()
        } else {
            format!("{n}").replace(|c| c == ',', " ")
        }
    };
    let ctx_str = num(max_context);
    let gpus_str = num(max_gpus);
    let type_str = if mtype.is_empty() {
        "?"
    } else {
        mtype.as_str()
    };
    let inputs_str = if inputs.is_empty() {
        "?"
    } else {
        inputs.as_str()
    };
    vec![i18n::tr_f(
        "Engine limits: {type} model, context up to {ctx} tokens, up to {gpus} GPU(s), inputs: {inputs}.",
        &[
            ("type", type_str),
            ("ctx", ctx_str.as_str()),
            ("gpus", gpus_str.as_str()),
            ("inputs", inputs_str),
        ],
    )]
}

/// Load the engine's docs/models/models.json registry (best effort).
pub fn load_engine_model_registry(
    service: &str,
    sudo: &crate::sudo::Sudo,
) -> Vec<Map<String, Value>> {
    let (exec_path, work_dir) = crate::service::resolve_engine_target(service, sudo);
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(wd) = &work_dir {
        candidates.push(wd.join("docs").join("models").join("models.json"));
    }
    if let Some(ep) = &exec_path {
        if ep
            .parent()
            .map(|p| p.file_name().map(|n| n == "bin").unwrap_or(false))
            .unwrap_or(false)
        {
            if let Some(gp) = ep.parent().and_then(|p| p.parent()) {
                candidates.push(gp.join("docs").join("models").join("models.json"));
            }
        }
    }
    candidates.push(PathBuf::from(format!(
        "/opt/{service}/docs/models/models.json"
    )));
    for cand in candidates {
        if !cand.is_file() {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&cand) {
            if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&text) {
                if let Some(Value::Array(models)) = obj.get("models") {
                    return models
                        .iter()
                        .filter_map(|m| m.as_object().cloned())
                        .collect();
                }
            }
        }
    }
    Vec::new()
}

/// Match a registry entry for a model row (by repo pack URL, then by name).
pub fn engine_registry_entry(
    registry: &[Map<String, Value>],
    repo: &str,
    name: &str,
    pack_name: &str,
) -> Map<String, Value> {
    let repo = repo.trim().to_lowercase().trim_end_matches('/').to_string();
    if !repo.is_empty() {
        for entry in registry {
            let pack = entry
                .get("pack")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase()
                .trim_end_matches('/')
                .to_string();
            if pack.is_empty() {
                continue;
            }
            let pack_path = if pack.contains("://") {
                pack.split("/").last().unwrap_or("").to_string()
            } else {
                pack.clone()
            };
            if !pack_path.is_empty()
                && (pack_path == repo || pack_path.ends_with(&format!("/{repo}")))
            {
                return entry.clone();
            }
        }
    }
    let names = [name.to_string(), pack_name.to_string()];
    let mut best: Option<(usize, Map<String, Value>)> = None;
    for entry in registry {
        for token in [
            entry.get("id").and_then(|v| v.as_str()).unwrap_or(""),
            entry.get("name").and_then(|v| v.as_str()).unwrap_or(""),
        ] {
            let token_l = token.to_lowercase();
            if token_l.is_empty() {
                continue;
            }
            for fname in &names {
                if fname.to_lowercase().contains(&token_l) {
                    if best
                        .as_ref()
                        .map(|(l, _)| token_l.len() > *l)
                        .unwrap_or(true)
                    {
                        best = Some((token_l.len(), entry.clone()));
                    }
                }
            }
        }
    }
    best.map(|(_, e)| e).unwrap_or_default()
}

/// Hardware cache (warmed by a background thread at startup; read elsewhere).
pub static HW_CACHE: std::sync::RwLock<Option<Hardware>> = std::sync::RwLock::new(None);

/// Measure the hardware (heavy: nvidia-smi) and store it in the cache.
pub fn warm_hardware() -> Hardware {
    let hw = detect_hardware();
    if let Ok(mut c) = HW_CACHE.write() {
        *c = Some(hw.clone());
    }
    hw
}

/// Cached hardware (empty until warmed).
pub fn get_hardware() -> Hardware {
    HW_CACHE
        .read()
        .ok()
        .and_then(|c| c.clone())
        .unwrap_or_default()
}

/// Whether the hardware cache has been warmed.
pub fn hardware_known() -> bool {
    HW_CACHE.read().map(|c| c.is_some()).unwrap_or(false)
}

/// Return cached hardware, warming it first if not yet warmed.
pub fn ensure_hardware() -> Hardware {
    if hardware_known() {
        get_hardware()
    } else {
        warm_hardware()
    }
}

/// Suggested engine tuning for this machine (mirrors `suggest_engine_tuning`).
pub fn suggest_engine_tuning(hw: &Hardware) -> Map<String, Value> {
    let vram_total_mib: i64 = hw.gpus.iter().map(|g| g.vram).sum::<i64>() / (1024 * 1024);
    let vram_reserve = if vram_total_mib > 0 {
        let scaled = (vram_total_mib as f64) * 0.05 / 100.0;
        ((scaled.round() as i64) * 100).max(512)
    } else {
        1024
    };
    let gib = 1024f64.powi(3);
    let ram_total_gib = hw.ram_total as f64 / gib;
    let ram_avail_gib = hw.ram_avail as f64 / gib;
    let ram_reserve = ((ram_total_gib * 1024.0 * 0.01) as i64).clamp(1024, 4096);
    let prompt_cache = (4 + (ram_avail_gib as i64) / 32).clamp(4, 16);
    let budget = ((ram_total_gib / 8.0).round() as i64)
        .min(((ram_avail_gib as i64) / 2).max(2))
        .clamp(4, 16);
    let mut m = Map::new();
    m.insert("resident-experts".into(), Value::from(true));
    m.insert("resident-budget-gib".into(), Value::from(budget));
    m.insert("prompt-cache".into(), Value::from(prompt_cache));
    m.insert("vram-reserve-mib".into(), Value::from(vram_reserve));
    m.insert("ram-reserve-mib".into(), Value::from(ram_reserve));
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn gguf_summary_extracts_fields() {
        let mut gguf_kv = Map::new();
        gguf_kv.insert("general.architecture".into(), json!("qwen35"));
        gguf_kv.insert("qwen35.block_count".into(), json!(48));
        gguf_kv.insert("qwen35.context_length".into(), json!(32768));
        gguf_kv.insert("qwen35.expert_count".into(), json!(128));
        gguf_kv.insert("qwen35.expert_used_count".into(), json!(8));
        gguf_kv.insert("general.sampling.temp".into(), json!(0.7));
        let meta = PackMeta {
            gguf_kv,
            ..Default::default()
        };
        let s = gguf_summary(&meta);
        assert_eq!(s.arch, "qwen35");
        assert_eq!(s.block_count, 48);
        assert_eq!(s.context, 32768);
        assert_eq!(s.experts, 128);
        assert_eq!(s.expert_used, 8);
        assert_eq!(s.sampling.get("temp"), Some(&json!(0.7)));
    }

    #[test]
    fn meta_json_tolerates_trailing_garbage() {
        let text = r#"{"format":"basalt","name":"X","gguf_kv":{"general.architecture":"aa","a.b":3}}"garbage-tail\xff"#;
        let v = parse_pack_meta_json(text).expect("parses first JSON value");
        assert_eq!(v["name"], "X");
        assert_eq!(v["gguf_kv"]["general.architecture"], "aa");
        // Leading padding is tolerated too.
        let v2 = parse_pack_meta_json("  \x01\x00{\"gguf_kv\":{}}junk").unwrap();
        assert_eq!(v2["gguf_kv"], json!({}));
        assert!(parse_pack_meta_json("not json").is_none());
    }

    #[test]
    fn kv_estimate() {
        let s = GgufSummary {
            kv_layers: 12,
            n_kv: 8,
            head_dim: 128,
            ..Default::default()
        };
        assert_eq!(estimate_kv_per_token(&s), 2 * 12 * 8 * 128);
        let empty = GgufSummary::default();
        assert_eq!(estimate_kv_per_token(&empty), 0);
    }

    #[test]
    fn hardware_profile_blackwell() {
        let hw = Hardware {
            gpus: vec![Gpu {
                name: "RTX".into(),
                vram: 16 * 1024 * 1024 * 1024,
                cc: "12.0".into(),
            }],
            ram_total: 32 * 1024 * 1024 * 1024,
            ..Default::default()
        };
        let p = hardware_profile(&hw);
        assert!(p.blackwell);
        assert_eq!(p.blackwell_count, 1);
        assert!(!p.low_vram);
        assert!(p.known);
    }

    #[test]
    fn suggest_entry_unknown_arch_only_context() {
        let s = GgufSummary {
            context: 8192,
            ..Default::default()
        };
        let hw = Hardware::default();
        let entry = suggest_model_entry("unknown-arch", &s, &hw, 0);
        // Unknown arch: no kv, only max-context from summary.
        assert!(entry.get("kv").is_none());
        assert_eq!(entry.get("max-context"), Some(&json!(8192)));
    }

    #[test]
    fn advice_no_gpu() {
        let hw = Hardware::default();
        let s = GgufSummary::default();
        let advice = build_model_advice(1024, &s, &hw);
        assert_eq!(advice.len(), 1);
        assert!(advice[0].contains("Blackwell") || advice[0].contains("GPU"));
    }

    #[test]
    fn suggest_engine_tuning_with_hardware() {
        // 16 GiB VRAM GPU, 32 GiB RAM total, 16 GiB available.
        let hw = Hardware {
            gpus: vec![Gpu {
                name: "RTX".into(),
                vram: 16 * 1024 * 1024 * 1024,
                cc: "120".into(),
            }],
            ram_total: 32 * 1024 * 1024 * 1024,
            ram_avail: 16 * 1024 * 1024 * 1024,
            cpus: 8,
        };
        let t = suggest_engine_tuning(&hw);
        assert_eq!(t.get("resident-experts"), Some(&json!(true)));
        // vram reserve: 16384 MiB * 0.05 / 100 = 8.192 → round 8 → 800 (≥512).
        assert_eq!(t.get("vram-reserve-mib"), Some(&json!(800)));
        // ram reserve: 32*1024*0.01 = 327 → clamp to 1024.
        assert_eq!(t.get("ram-reserve-mib"), Some(&json!(1024)));
        // prompt cache: 4 + 16//32 = 4.
        assert_eq!(t.get("prompt-cache"), Some(&json!(4)));
        // budget: min(round(32/8)=4, max(2, 16//2)=8) = 4 → clamp 4.
        assert_eq!(t.get("resident-budget-gib"), Some(&json!(4)));
    }

    #[test]
    fn suggest_engine_tuning_empty_hardware() {
        let hw = Hardware::default();
        let t = suggest_engine_tuning(&hw);
        // No GPU → vram reserve defaults to 1024; everything clamps to floors.
        assert_eq!(t.get("vram-reserve-mib"), Some(&json!(1024)));
        assert_eq!(t.get("ram-reserve-mib"), Some(&json!(1024)));
        assert_eq!(t.get("prompt-cache"), Some(&json!(4)));
        assert_eq!(t.get("resident-budget-gib"), Some(&json!(4)));
    }
}
