// Build script: embeds the Windows app icon + version info via winres.
//
// Only the Windows target gets resources; other platforms return early (the
// winres crate still compiles on the host, but is never invoked). Requires
// the target's resource compiler: mingw-w64 distros ship target-prefixed
// binaries (`x86_64-w64-mingw32-windres`/`-ar`) instead of a plain `windres`,
// so probe the PATH and point winres at whichever exists.

/// Writes `OUT_DIR/build_info.rs` with `BUILD_COMMIT` / `BUILD_DATE`.
fn write_build_info() {
    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
    let commit = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    // UTC date from the system time (no chrono dependency in build.rs).
    let date = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| {
            let days = (d.as_secs() / 86400) as i64;
            let (y, m, dd) = civil_from_days(days);
            format!("{y:04}-{m:02}-{dd:02}")
        })
        .unwrap_or_else(|_| "unknown".to_string());
    let path = std::path::Path::new(&out_dir).join("build_info.rs");
    let new = format!(
        "pub const BUILD_COMMIT: &str = {commit:?};\npub const BUILD_DATE: &str = {date:?};\n"
    );
    // Only rewrite when the content changed: cargo treats a rewritten
    // (mtime-bumped) build-script output as dirty and would otherwise
    // recompile the whole crate on every build-script rerun.
    let unchanged = std::fs::read_to_string(&path)
        .map(|old| old == new)
        .unwrap_or(false);
    if !unchanged {
        let _ = std::fs::write(&path, new);
    }
}

/// Howard Hinnant's `civil_from_days` (days since 1970-01-01 -> y/m/d).
fn civil_from_days(z: i64) -> (i64, u64, u64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn on_path(tool: &str) -> bool {
    // Both separators: ':' on unix hosts, ';' on windows hosts.
    std::env::var("PATH")
        .map(|p| {
            p.split([':', ';'])
                .any(|d| std::path::Path::new(d).join(tool).is_file())
        })
        .unwrap_or(false)
}

fn main() {
    // Build stamp (commit + UTC date) so every binary self-identifies in the
    // About dialog / --self-test (user keeps hitting stale-binary confusion).
    write_build_info();
    // Rerun on every commit: a commit to the current branch rewrites the
    // branch ref, NOT `.git/HEAD` (its content stays `ref: refs/heads/…`),
    // so watching `.git/HEAD` alone never fired and the stamp stayed stale
    // (observed: About showed the previous commit after a release build).
    // Watch the ref `.git/HEAD` points at, plus HEAD itself for checkouts.
    println!("cargo:rerun-if-changed=.git/HEAD");
    if let Ok(head) = std::fs::read_to_string(".git/HEAD") {
        if let Some(ref_path) = head.strip_prefix("ref: ").map(|s| s.trim().to_string()) {
            println!("cargo:rerun-if-changed={ref_path}");
        }
    }

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let mut res = winres::WindowsResource::new();
    res.set_icon("assets/app-icon.ico");
    // VS fixed versions want four components; pad the cargo version.
    let ver = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let mut parts: Vec<String> = ver.split('.').map(|s| s.to_string()).collect();
    while parts.len() < 4 {
        parts.push("0".to_string());
    }
    let ver4 = parts.join(".");
    res.set("ProductName", "basalt-manager");
    res.set("FileDescription", "Tray manager for the basalt inference engine");
    res.set("FileVersion", &ver4);
    res.set("ProductVersion", &ver4);
    res.set("LegalCopyright", "GPL-3.0-or-later");
    res.set("OriginalFilename", "basalt-manager.exe");
    // mingw (gnu) targets: use the target-prefixed binutils when present
    // (distros ship `x86_64-w64-mingw32-windres`/`-ar`, not plain `windres`).
    // MSVC targets keep winres' default (rc.exe) path.
    if target_env == "gnu" {
        let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
        let prefixed_windres = format!("{arch}-w64-mingw32-windres");
        if on_path(&prefixed_windres) {
            res.set_windres_path(&prefixed_windres);
        }
        let prefixed_ar = format!("{arch}-w64-mingw32-ar");
        if on_path(&prefixed_ar) {
            res.set_ar_path(&prefixed_ar);
        }
    }
    if let Err(e) = res.compile() {
        panic!("winres failed: {e}");
    }
    // GNU ld skips archive members that define no needed symbols, so the
    // `-l static=resource` winres emits never lands in the exe; link the
    // windres output object directly instead (gnu targets only — the MSVC
    // toolkit path links differently).
    if target_env == "gnu" {
        let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
        println!("cargo:rustc-link-arg={out_dir}/resource.o");
    }
}