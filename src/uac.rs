//! UAC (User Account Control) helpers — Windows-only.
//!
//! The manager normally runs unelevated. Installing the engine into a
//! protected directory (e.g. `%ProgramFiles%\basalt`) needs admin rights: the
//! install then re-launches itself through a hidden, elevated helper process
//! (`ShellExecuteW` with the `runas` verb and the `--uac-install-worker`
//! flag) and waits for its result file. Service control errors are reported
//! with an elevation hint instead of auto-elevating (a UAC prompt per engine
//! toggle would be too intrusive).

use std::path::Path;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

/// Whether the current process runs elevated (an admin access token).
pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        // SAFETY: the current-process pseudo-handle is valid; TOKEN_QUERY is
        // enough to read the elevation token information.
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION {
            TokenIsElevated: 0,
        };
        let mut returned = 0u32;
        // SAFETY: `elev` is a valid TOKEN_ELEVATION of the right size for the
        // whole call.
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut TOKEN_ELEVATION as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        );
        let _ = CloseHandle(token);
        ok.is_ok() && elev.TokenIsElevated != 0
    }
}

/// Run `exe args…` elevated (shows the UAC consent prompt). The helper window
/// is hidden. `Err` when the launch fails or the user declines the prompt.
pub fn run_elevated(exe: &Path, args: &[String]) -> Result<(), String> {
    let verb = HSTRING::from("runas");
    let file = HSTRING::from(exe.to_string_lossy().as_ref());
    let mut params = String::new();
    for a in args {
        if !params.is_empty() {
            params.push(' ');
        }
        params.push_str(&quote_arg(a));
    }
    let params = HSTRING::from(params.as_str());
    // SAFETY: all string params are HSTRINGs that outlive the call; NULL
    // directory selects the caller's working directory; SW_HIDE keeps the
    // helper windowless.
    let ret = unsafe {
        ShellExecuteW(
            HWND::default(),
            &verb,
            &file,
            &params,
            PCWSTR::null(),
            SW_HIDE,
        )
    };
    // ShellExecuteW returns an HINSTANCE; values <= 32 are SE_ERR_* failures
    // (including SE_ERR_FOK/ERROR on a declined prompt, which surfaces as
    // ERROR_CANCELLED via the return value).
    if ret.0 as isize <= 32 {
        Err("elevation declined or failed (UAC prompt not accepted)".to_string())
    } else {
        Ok(())
    }
}

/// Quote one command-line argument (Windows convention: wrap in double quotes
/// when it contains spaces; escape embedded quotes).
fn quote_arg(s: &str) -> String {
    if s.is_empty() || s.contains(' ') {
        format!("\"{}\"", s.replace('"', "\\\""))
    } else {
        s.to_string()
    }
}

/// Whether writing into `dir` (creating it if needed) requires elevation.
/// Probe: create the directory and a temp file inside; a permission failure
/// means admin rights are needed (e.g. `%ProgramFiles%` for an unelevated
/// process). Side effect: the directory may be created even if a later step
/// fails — harmless (the install purges it anyway).
pub fn needs_elevation(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return true;
    }
    let probe = dir.join(format!(".basalt-manager-uac-probe-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            false
        }
        Err(_) => true,
    }
}