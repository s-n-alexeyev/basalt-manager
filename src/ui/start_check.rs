//! Pre-start readiness gate (user request 02.01.2027): before a MANUAL
//! engine start the manager runs the same checks the Engine page shows —
//! plus the manager-side readiness checks (`uv`, engine installed) — and
//! when something is missing or broken it opens that checks dialog instead
//! of starting a doomed engine. The engine starts only once every check is
//! green; closing the dialog cancels the start. The dependency install (uv
//! included) reports into the SAME modal overlay as cuBLAS/FFmpeg
//! (`Shared::dep_repair`), per user request: «установку uv показывай в том
//! же окне где идет установка cuBLAS и прочих».
//!
//! Blocking: call from a worker thread, never the UI thread.

use crate::i18n;
use crate::ui::Shared;

/// Outcome of the pre-start gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartGate {
    /// No problems (or the user fixed them): the caller may start the engine.
    Start,
    /// The user asked to open the engine log.
    OpenLog,
    /// The user closed the dialog: do not start.
    Cancel,
}

/// Run the pre-start checks; when something is wrong show the Engine-checks
/// dialog and loop until green / log / cancel.
pub fn gate_start(shared: &Shared) -> StartGate {
    let mut report = crate::ui::engine_page::compute_checks(shared);
    let mut issues = crate::engine_deps::issues_from_report(&report);
    if !report.has_problems() {
        return StartGate::Start;
    }
    loop {
        let lines = crate::ui::engine_page::check_items(&report);
        let tertiary = if issues.is_empty() {
            None
        } else {
            Some(i18n::tr("Install missing"))
        };
        let ans = crate::ui::install::ask_checks(
            shared,
            &i18n::tr("Engine checks"),
            lines,
            &i18n::tr("Open log"),
            &i18n::tr("Check again"),
            tertiary.as_deref(),
        );
        match ans {
            Some(0) => return StartGate::OpenLog,
            Some(1) => {
                report = crate::ui::engine_page::compute_checks(shared);
                issues = crate::engine_deps::issues_from_report(&report);
                if !report.has_problems() {
                    return StartGate::Start;
                }
            }
            Some(2) => {
                if issues.contains(&crate::engine_deps::DepIssue::Engine) {
                    // The engine install is its own dialog-driven flow:
                    // queue the latest release and let the installer run
                    // (it starts the engine itself on success).
                    let _ = start_engine_install(shared);
                    return StartGate::Cancel;
                }
                run_dep_repair(shared, &issues);
                report = crate::ui::engine_page::compute_checks(shared);
                issues = crate::engine_deps::issues_from_report(&report);
                if !report.has_problems() {
                    return StartGate::Start;
                }
            }
            _ => return StartGate::Cancel,
        }
    }
}

/// Download + install the missing dependencies with progress in the shared
/// dep-repair overlay (the same window as cuBLAS/FFmpeg — user request
/// 02.01.2027).
fn run_dep_repair(shared: &Shared, issues: &[crate::engine_deps::DepIssue]) {
    let engine_dir =
        crate::engine_deps::resolve_engine_dir(&shared.with_config(|c| c.engine_dir.clone()));
    shared.dep_repair_begin();
    let res = crate::engine_deps::install_missing(issues, &shared.sudo, &engine_dir, &|msg| {
        crate::util::warn(&format!("[deps] {msg}"));
        shared.dep_repair_line(msg);
    });
    shared.dep_repair_end();
    if let Err(e) = res {
        crate::util::warn(&format!("[deps] {e}"));
        crate::ui::install::notify(
            shared,
            &i18n::tr_f("Engine dependencies install failed: {err}", &[("err", &e)]),
        );
    }
}

/// Queue the engine install (latest release) through the existing install
/// flow; the installer asks for mode/port and starts the engine on success.
fn start_engine_install(shared: &Shared) -> bool {
    let releases = match shared
        .rt
        .block_on(crate::engine_update::fetch_all_engine_releases(
            crate::paths::ENGINE_REPO_URL,
        ))
    {
        Ok(r) => r,
        Err(e) => {
            crate::ui::install::notify(
                shared,
                &i18n::tr_f("Failed to load engine releases: {err}", &[("err", &e)]),
            );
            return false;
        }
    };
    let Some(rel) = releases.iter().find(|r| !r.url.is_empty()) else {
        crate::ui::install::notify(
            shared,
            &i18n::tr("No engine releases found in the repository."),
        );
        return false;
    };
    let req = crate::engine_update::InstallRequest {
        tag: rel.tag.clone(),
        url: rel.url.clone(),
        local: String::new(),
        latest: rel.tag.clone(),
    };
    if crate::ipc::is_child() {
        crate::ipc::send(&crate::ipc::Msg::EngineVersionInstall(req));
    } else {
        shared.push_install_request(req);
    }
    true
}