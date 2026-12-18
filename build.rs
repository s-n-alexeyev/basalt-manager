// Build script: embeds the Windows app icon + version info via winres.
//
// Only the Windows target gets resources; other platforms return early (the
// winres crate still compiles on the host, but is never invoked). Requires
// the target's resource compiler: mingw-w64 distros ship target-prefixed
// binaries (`x86_64-w64-mingw32-windres`/`-ar`) instead of a plain `windres`,
// so probe the PATH and point winres at whichever exists.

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