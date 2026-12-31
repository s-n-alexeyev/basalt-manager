//! Windows engine-dependency bootstrap (user request 31.12.2026: the startup
//! engine checks report missing cuBLAS DLLs, missing FFmpeg libraries and a
//! broken engine venv; the manager must detect these problems, propose the
//! fix and download + install the missing pieces).
//!
//! The pure helpers (issue detection, redist-zip selection, DLL selection,
//! engine-root resolution) are platform-independent and unit-tested; the
//! executor shells out to the system `curl.exe` (ships with Windows 10+),
//! unpacks with the `zip` crate, writes the DLLs beside `basalt.exe` and
//! recreates the engine venv with the bundled `uv.exe`.

use std::path::{Path, PathBuf};

/// A missing engine dependency the manager knows how to install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepIssue {
    /// cuBLAS 13 DLLs (`cublas64_13` / `cublasLt64_13`) missing beside the
    /// engine executable.
    Cublas,
    /// FFmpeg shared libraries missing (video input only; text/images work).
    Ffmpeg,
    /// The engine venv interpreter cannot run `serve/doctor.py`.
    Venv,
}

impl DepIssue {
    /// Map one `basalt doctor` check (id + message) to a known dependency
    /// problem; `None` for problems the manager cannot repair.
    pub fn from_check(id: &str, message: &str) -> Option<DepIssue> {
        let hay = format!("{id} {message}").to_lowercase();
        if hay.contains("cublas") {
            Some(DepIssue::Cublas)
        } else if hay.contains("ffmpeg") || hay.contains("avformat") {
            Some(DepIssue::Ffmpeg)
        } else if hay.contains("uv sync")
            || (hay.contains("python") && hay.contains("did not run"))
            || hay.contains(".venv")
        {
            Some(DepIssue::Venv)
        } else {
            None
        }
    }
}

/// Live event from the dependency worker to the engine page (the modal
/// progress overlay, user request 31.12.2026).
#[derive(Debug, Clone)]
pub enum DepEvent {
    /// One human-readable action/progress line.
    Line(String),
    /// The worker finished; `Err` carries the failure message.
    Done(Result<(), String>),
}

/// The repairable problems a `basalt doctor` report contains, in check
/// order and without duplicates.
pub fn issues_from_report(rep: &crate::engine_diag::PreflightReport) -> Vec<DepIssue> {
    let mut out: Vec<DepIssue> = Vec::new();
    if let Some(doc) = &rep.doctor {
        for c in &doc.checks {
            if let Some(issue) = DepIssue::from_check(&c.id, &c.message) {
                if !out.contains(&issue) {
                    out.push(issue);
                }
            }
        }
    }
    out
}

/// Directory listing of the NVIDIA cuBLAS redist for Windows x86_64.
pub const CUBLAS_REDIST_DIR: &str =
    "https://developer.download.nvidia.com/compute/cuda/redist/libcublas/windows-x86_64/";
/// BtbN FFmpeg shared build (`bin/*.dll`), latest master release.
pub const FFMPEG_ZIP_URL: &str = "https://github.com/BtbN/FFmpeg-Builds/releases/latest/download/ffmpeg-master-latest-win64-gpl-shared.zip";
/// astral-sh `uv` release zip for Windows x86_64 (installed into the engine
/// home `bin` dir when no uv.exe is found; user request 31.12.2026: «так
/// надо делать когда нет uv»).
pub const UV_ZIP_URL: &str =
    "https://github.com/astral-sh/uv/releases/latest/download/uv-x86_64-pc-windows-msvc.zip";

const CUBLAS_PREFIX: &str = "libcublas-windows-x86_64-";

/// Pick the cuBLAS zip to download from a redist directory listing: the
/// newest `libcublas-windows-x86_64-<ver>-archive.zip` with major 13 (the
/// DLLs the engine loads are `cublas64_13`), falling back to the newest of
/// any major. `None` for an empty or unparsable listing.
pub fn cublas_zip_url(listing: &str) -> Option<String> {
    let mut best13: Option<(Vec<u32>, String)> = None;
    let mut best: Option<(Vec<u32>, String)> = None;
    let mut rest = listing;
    while let Some(pos) = rest.find(CUBLAS_PREFIX) {
        let tail = &rest[pos + CUBLAS_PREFIX.len()..];
        let Some(end) = tail.find("-archive.zip") else {
            break;
        };
        let ver = &tail[..end];
        rest = &tail[end..];
        let parts: Vec<u32> = ver
            .split('.')
            .map(|p| p.parse::<u32>().ok())
            .collect::<Option<Vec<u32>>>()?;
        let name = format!("{CUBLAS_PREFIX}{ver}-archive.zip");
        let entry = (parts, name);
        if entry.0.first() == Some(&13) {
            if best13.as_ref().is_none_or(|(v, _)| entry.0 > *v) {
                best13 = Some(entry.clone());
            }
        } else if best.as_ref().is_none_or(|(v, _)| entry.0 > *v) {
            best = Some(entry);
        }
    }
    let (_, name) = best13.or(best)?;
    Some(format!("{CUBLAS_REDIST_DIR}{name}"))
}

/// cuBLAS DLL entries inside the redist zip (`…/cublas64_13.dll`,
/// `…/cublasLt64_13.dll`).
pub fn cublas_dll_entry(name: &str) -> bool {
    let n = name.replace('\\', "/").to_lowercase();
    n.ends_with("/cublas64_13.dll") || n.ends_with("/cublaslt64_13.dll")
}

/// FFmpeg shared DLL entries (`*/bin/*.dll`).
pub fn ffmpeg_dll_entry(name: &str) -> bool {
    let n = name.replace('\\', "/").to_lowercase();
    n.contains("/bin/") && n.ends_with(".dll")
}

/// Where the manager stores tools it installs itself (`%USERPROFILE%\.basalt\bin`
/// on Windows) — outside the engine dir so an engine update purge cannot
/// remove them.
pub fn tools_dir() -> PathBuf {
    crate::paths::engine_home_dir().join("bin")
}

/// The `uv.exe`: next to the manager executable (bundled dist), in the
/// manager tools dir, else one from PATH.
pub fn uv_exe() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        let near = exe.with_file_name("uv.exe");
        if near.is_file() {
            return Some(near);
        }
    }
    let tools = tools_dir().join("uv.exe");
    if tools.is_file() {
        return Some(tools);
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|d| {
        let c = d.join("uv.exe");
        c.is_file().then_some(c)
    })
}

/// `uv.exe` / `uvx.exe` entries inside the astral-sh release zip.
pub fn uv_zip_entry(name: &str) -> bool {
    let n = name.replace('\\', "/").to_lowercase();
    n == "uv.exe" || n == "uvx.exe" || n.ends_with("/uv.exe") || n.ends_with("/uvx.exe")
}

/// Where the engine's binaries (and the DLLs they load) live: the `bin` dir
/// of the engine root (user report 31.12.2026: the DLLs were put into the
/// root instead of `Engine\bin` next to `basalt.exe`).
pub fn engine_bin_dir(engine_dir: &Path) -> PathBuf {
    let bin = engine_dir.join("bin");
    if bin.is_dir() {
        bin
    } else {
        engine_dir.to_path_buf()
    }
}

/// The engine root for the dependency repair: the configured `engine_dir`
/// when set, else `~/.basalt/Engine` when it looks like an engine root, else
/// the platform default (user hit: the Windows engine lives in
/// `%USERPROFILE%\.basalt\Engine`, not `%ProgramFiles%\basalt`).
pub fn resolve_engine_dir(configured: &str) -> PathBuf {
    if !configured.trim().is_empty() {
        return PathBuf::from(configured.trim());
    }
    let home_engine = crate::paths::home_dir().join(".basalt").join("Engine");
    if home_engine.join("serve").is_dir() || home_engine.join("basalt.exe").is_file() {
        return home_engine;
    }
    crate::platform::engine_default_dir()
}

/// Download + install every missing dependency, reporting progress.
#[cfg(windows)]
pub fn install_missing(
    issues: &[DepIssue],
    engine_dir: &Path,
    progress: &dyn Fn(String),
) -> Result<(), String> {
    for issue in issues {
        match issue {
            DepIssue::Cublas => install_cublas(engine_dir, progress)?,
            DepIssue::Ffmpeg => install_ffmpeg(engine_dir, progress)?,
            DepIssue::Venv => install_venv(engine_dir, progress)?,
        }
    }
    Ok(())
}

/// Non-Windows hosts have no DLL bootstrap; the UI only offers the repair
/// where it can actually run.
#[cfg(not(windows))]
pub fn install_missing(
    _issues: &[DepIssue],
    _engine_dir: &Path,
    _progress: &dyn Fn(String),
) -> Result<(), String> {
    Err("dependency install is Windows-only".to_string())
}

#[cfg(windows)]
fn curl(args: &[&str]) -> Result<String, String> {
    let out = crate::platform::hidden_command("curl.exe")
        .args(args)
        .output()
        .map_err(|e| format!("curl.exe: {e}"))?;
    if !out.status.success() {
        return Err(format!("curl.exe exited with {}", out.status));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(windows)]
fn install_cublas(engine_dir: &Path, progress: &dyn Fn(String)) -> Result<(), String> {
    progress("cuBLAS: reading the redist listing".into());
    let listing = curl(&["-sL", CUBLAS_REDIST_DIR])?;
    let url = cublas_zip_url(&listing)
        .ok_or_else(|| "no cuBLAS zip found in the redist listing".to_string())?;
    let zip = std::env::temp_dir().join(format!("basalt-cublas-{}.zip", std::process::id()));
    progress(format!("cuBLAS: downloading {url}"));
    curl(&["-sL", "-o", zip.to_str().ok_or("temp zip path")?, &url])?;
    let dest = engine_bin_dir(engine_dir);
    progress(format!("cuBLAS: copying DLLs into {}", dest.display()));
    extract(&zip, &dest, &cublas_dll_entry, progress)?;
    let _ = std::fs::remove_file(&zip);
    Ok(())
}

#[cfg(windows)]
fn install_ffmpeg(engine_dir: &Path, progress: &dyn Fn(String)) -> Result<(), String> {
    let zip = std::env::temp_dir().join(format!("basalt-ffmpeg-{}.zip", std::process::id()));
    progress(format!("FFmpeg: downloading {FFMPEG_ZIP_URL}"));
    curl(&[
        "-sL",
        "-o",
        zip.to_str().ok_or("temp zip path")?,
        FFMPEG_ZIP_URL,
    ])?;
    let dest = engine_bin_dir(engine_dir);
    progress(format!("FFmpeg: copying DLLs into {}", dest.display()));
    extract(&zip, &dest, &ffmpeg_dll_entry, progress)?;
    let _ = std::fs::remove_file(&zip);
    Ok(())
}

/// Find `uv.exe`, else download + unpack the astral-sh release zip into the
/// manager tools dir.
#[cfg(windows)]
fn ensure_uv(progress: &dyn Fn(String)) -> Result<PathBuf, String> {
    if let Some(uv) = uv_exe() {
        return Ok(uv);
    }
    let dest = tools_dir();
    std::fs::create_dir_all(&dest).map_err(|e| format!("mkdir {}: {e}", dest.display()))?;
    let zip = std::env::temp_dir().join(format!("basalt-uv-{}.zip", std::process::id()));
    progress(format!("uv: downloading {UV_ZIP_URL}"));
    curl(&[
        "-sL",
        "-o",
        zip.to_str().ok_or("temp zip path")?,
        UV_ZIP_URL,
    ])?;
    extract(&zip, &dest, &uv_zip_entry, progress)?;
    let _ = std::fs::remove_file(&zip);
    let uv = dest.join("uv.exe");
    if uv.is_file() {
        Ok(uv)
    } else {
        Err(format!(
            "uv.exe missing after unpacking into {}",
            dest.display()
        ))
    }
}

#[cfg(windows)]
fn install_venv(engine_dir: &Path, progress: &dyn Fn(String)) -> Result<(), String> {
    let venv = engine_dir.join(".venv");
    if venv.is_dir() {
        progress("venv: removing the broken .venv".into());
        std::fs::remove_dir_all(&venv).map_err(|e| format!("remove .venv: {e}"))?;
    }
    let uv = ensure_uv(progress)?;
    progress(format!("venv: uv sync ({})", uv.display()));
    let out = crate::platform::hidden_command(&uv)
        .arg("sync")
        .current_dir(engine_dir)
        .output()
        .map_err(|e| format!("uv sync: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "uv sync failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn extract(
    zip_path: &Path,
    dest: &Path,
    pick: &dyn Fn(&str) -> bool,
    progress: &dyn Fn(String),
) -> Result<(), String> {
    let file = std::fs::File::open(zip_path).map_err(|e| format!("zip open: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("zip: {e}"))?;
    let mut copied = 0usize;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("zip entry: {e}"))?;
        let name = entry.name().to_string();
        if !pick(&name) {
            continue;
        }
        let file_name = Path::new(&name)
            .file_name()
            .ok_or_else(|| format!("zip entry without a file name: {name}"))?
            .to_owned();
        let out = dest.join(file_name);
        let mut buf = Vec::new();
        std::io::copy(&mut entry, &mut buf).map_err(|e| format!("zip read: {e}"))?;
        std::fs::write(&out, &buf).map_err(|e| format!("write {}: {e}", out.display()))?;
        copied += 1;
    }
    if copied == 0 {
        return Err("no matching DLL entries in the archive".to_string());
    }
    progress(format!("copied {copied} DLL(s) beside the engine"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The doctor messages from the user's Windows startup checks map to the
    /// three repairable problems (user request 31.12.2026).
    #[test]
    fn doctor_messages_map_to_dep_issues() {
        assert_eq!(
            DepIssue::from_check(
                "cublas",
                "cuBLAS 13 not load (cublasLt64_13.dll is not beside the executable or in a PATH directory): download a CUDA 13 libcublas zip from https://developer.download.nvidia.com/compute/cuda/redist/libcublas/windows-x86_64/ and copy bin\\x64\\cublasLt64_13.dll and bin\\x64\\cublas64_13.dll beside basalt.exe (or put that folder on PATH), or install the CUDA 13 toolkit from https://developer.nvidia.com/cuda-downloads"
            ),
            Some(DepIssue::Cublas)
        );
        assert_eq!(
            DepIssue::from_check(
                "video",
                "video input is off (no FFmpeg libraries found (tried avformat-63.dll, avformat-62.dll, avformat-61.dll, avformat-60.dll)): install FFmpeg 6, 7, 8 or 9 to read video (docs/platforms.md#ffmpeg-for-video); images and text work without it"
            ),
            Some(DepIssue::Ffmpeg)
        );
        assert_eq!(
            DepIssue::from_check(
                "venv",
                r"C:\Users\User\.basalt\Engine\.venv\Scripts\python.exe did not run serve/doctor.py (exit code 106): run `uv sync` in C:\Users\User\.basalt\Engine, or name an interpreter with --python"
            ),
            Some(DepIssue::Venv)
        );
        assert_eq!(
            DepIssue::from_check("driver", "the NVIDIA driver 621.14 (CUDA 13.5)"),
            None
        );
        assert_eq!(
            DepIssue::from_check("ram", "RAM: 63 GiB total, 57 GiB available"),
            None
        );
    }

    /// The redist listing picker takes the newest cuBLAS 13 zip, falling back
    /// to the newest of any major.
    #[test]
    fn cublas_zip_url_picks_newest_13() {
        let listing = "<html><a href='libcublas-windows-x86_64-13.4.1.3-archive.zip'>x</a>\
                       <a href='libcublas-windows-x86_64-13.8.0.4-archive.zip'>y</a>\
                       <a href='libcublas-windows-x86_64-12.9.0.1-archive.zip'>z</a></html>";
        assert_eq!(
            cublas_zip_url(listing).as_deref(),
            Some(
                "https://developer.download.nvidia.com/compute/cuda/redist/libcublas/windows-x86_64/libcublas-windows-x86_64-13.8.0.4-archive.zip"
            )
        );
        let no13 = "<a href='libcublas-windows-x86_64-12.9.0.1-archive.zip'>z</a>\
                    <a href='libcublas-windows-x86_64-12.4.0.0-archive.zip'>w</a>";
        assert_eq!(
            cublas_zip_url(no13).as_deref(),
            Some(
                "https://developer.download.nvidia.com/compute/cuda/redist/libcublas/windows-x86_64/libcublas-windows-x86_64-12.9.0.1-archive.zip"
            )
        );
        assert_eq!(cublas_zip_url("<html>nothing here</html>"), None);
    }

    #[test]
    fn dll_entry_selection() {
        assert!(cublas_dll_entry("libcublas/bin/x64/cublas64_13.dll"));
        assert!(cublas_dll_entry(r"bin\x64\cublasLt64_13.dll"));
        assert!(!cublas_dll_entry("bin/x64/cublas64_12.dll"));
        assert!(!cublas_dll_entry("include/cublas_api.h"));
        assert!(ffmpeg_dll_entry(
            "ffmpeg-master-latest-win64-gpl-shared/bin/avformat-61.dll"
        ));
        assert!(!ffmpeg_dll_entry(
            "ffmpeg-master-latest-win64-gpl-shared/bin/ffmpeg.exe"
        ));
        assert!(!ffmpeg_dll_entry(
            "ffmpeg-master-latest-win64-gpl-shared/doc/manual.html"
        ));
    }

    /// DLLs go into the engine's `bin` dir next to `basalt.exe` (user report
    /// 31.12.2026: `Engine\bin`), not the engine root.
    #[test]
    fn engine_bin_dir_prefers_bin_subdir() {
        let dir = std::env::temp_dir().join(format!("bm-deps-bindir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(engine_bin_dir(&dir), dir, "no bin subdir → engine root");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        assert_eq!(engine_bin_dir(&dir), dir.join("bin"), "bin subdir wins");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uv_zip_entries_select_uv_and_uvx() {
        assert!(uv_zip_entry("uv.exe"));
        assert!(uv_zip_entry("uvx.exe"));
        assert!(uv_zip_entry("uv-x86_64-pc-windows-msvc/uv.exe"));
        assert!(uv_zip_entry(r"uv-x86_64-pc-windows-msvc\uvx.exe"));
        assert!(!uv_zip_entry("uv-x86_64-pc-windows-msvc/uvw.exe"));
        assert!(!uv_zip_entry("uv-x86_64-pc-windows-msvc/LICENSE"));
    }

    #[test]
    fn tools_dir_lives_under_engine_home_bin() {
        let d = tools_dir();
        assert!(d.ends_with("bin"));
        assert!(d.to_string_lossy().contains(".basalt"));
    }

    /// The configured engine dir wins; without one the Windows engine root
    /// `~/.basalt/Engine` is preferred over the platform default.
    #[test]
    fn resolve_engine_dir_prefers_configured() {
        assert_eq!(
            resolve_engine_dir("/opt/basalt"),
            PathBuf::from("/opt/basalt")
        );
        // With an empty config the home Engine root or the platform default
        // answers (never panics, never empty).
        let d = resolve_engine_dir("");
        assert!(!d.as_os_str().is_empty());
    }
}
