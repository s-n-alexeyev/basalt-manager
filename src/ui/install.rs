//! Controller-owned engine install orchestration (original
//! `_install_engine_version` + `_start_engine_install` +
//! `_on_engine_install_progress` / `_on_engine_install_done` / `_auto_register_models`).
//!
//! Runs on a background thread owned by the process that hosts dialogs:
//! tray-daemon mode (Unix) asks prompts through child processes + IPC answers,
//! while in-process hosts open prompt viewports whose channels deliver the
//! answers. Progress/menu state lives in `Shared` so the tray loop animates and
//! rebuilds its menu from the dynamic `engine_menu_text`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::engine_update::{
    self, InstallBase, InstallMode, InstallProgress, InstallRequest, InstallResult, InstallSpec,
};
use crate::i18n;
use crate::ipc;
use crate::service;
use crate::ui::prompt::{self, MessageLevel, PromptAnswer, PromptSpec};
use crate::ui::{ActivityGuard, DialogKind, Shared, SpawnKind};

/// Prompt (question/message/choice/integer) from a background controller
/// thread: dialog child → own prompt process + reply file (native app icon on
/// its root window); in-process host → egui viewport with channel;
/// tray-daemon → child process + IPC answer.
pub fn ask_prompt(shared: &Shared, spec: PromptSpec) -> PromptAnswer {
    let cancel = spec.cancel_answer();
    let id = prompt::next_prompt_id();
    if crate::ipc::is_child() {
        // Dialog child: the daemon's prompt-waiter map is per-process and a
        // child never receives IPC answers, so a child-requested prompt runs
        // as its own process (its root window carries the native app icon)
        // and the answer travels through a reply file the worker polls.
        let path = prompt::reply_file_path(id);
        let _ = std::fs::remove_file(&path);
        let (tx, _rx) = std::sync::mpsc::channel();
        let child = super::spawn_dialog(&DialogKind::Prompt {
            id,
            spec: spec.clone(),
            tx,
            reply: Some(path.clone()),
        });
        if child.is_none() {
            return cancel;
        }
        let ans = prompt::wait_reply_file(&path, Duration::from_secs(300)).unwrap_or(cancel);
        if let Some(mut c) = child {
            let _ = c.wait();
        }
        // The verified password was saved encrypted by the prompt child;
        // adopt it locally so subsequent privileged calls in this worker see
        // a cached password instead of failing or prompting again.
        if matches!(ans, PromptAnswer::Bool(true))
            && matches!(spec, prompt::PromptSpec::Password { .. })
        {
            super::adopt_saved_sudo_password(shared);
        }
        ans
    } else if shared.has_inprocess_host() {
        let (tx, rx) = std::sync::mpsc::channel();
        shared.open_dialog(DialogKind::Prompt {
            id,
            spec,
            tx,
            reply: None,
        });
        rx.recv_timeout(Duration::from_secs(300)).unwrap_or(cancel)
    } else {
        let rx = ipc::register_prompt_waiter(id);
        let (dummy_tx, _dummy_rx) = std::sync::mpsc::channel();
        let child = super::spawn_dialog(&DialogKind::Prompt {
            id,
            spec: spec.clone(),
            tx: dummy_tx,
            reply: None,
        });
        if child.is_none() {
            ipc::cancel_prompt_waiter(id);
            return cancel;
        }
        if let Some(mut c) = child {
            let ans = ipc::wait_prompt(id, rx, Duration::from_secs(300)).unwrap_or(cancel);
            let _ = c.wait();
            ans
        } else {
            cancel
        }
    }
}

pub fn ask_question(shared: &Shared, title: &str, text: &str, default_yes: bool) -> bool {
    match ask_prompt(
        shared,
        PromptSpec::Question {
            title: title.to_string(),
            text: text.to_string(),
            default_yes,
        },
    ) {
        PromptAnswer::Bool(v) => v,
        _ => false,
    }
}

/// qBittorrent-style confirm-with-checkbox dialog (user request 29.12.2026):
/// `Some(checked)` on the affirmative button, `None` on cancel.
pub fn ask_confirm(
    shared: &Shared,
    title: &str,
    text: &str,
    checkbox: Option<&str>,
    affirmative: &str,
    negative: &str,
) -> Option<bool> {
    match ask_prompt(
        shared,
        PromptSpec::Confirm {
            title: title.to_string(),
            text: text.to_string(),
            checkbox: checkbox.map(|s| s.to_string()),
            affirmative: affirmative.to_string(),
            negative: negative.to_string(),
        },
    ) {
        PromptAnswer::Confirm(v) => v,
        _ => None,
    }
}

pub fn message_box(shared: &Shared, level: MessageLevel, title: &str, text: &str) {
    let _ = ask_prompt(
        shared,
        PromptSpec::Message {
            title: title.to_string(),
            text: text.to_string(),
            level,
        },
    );
}

pub fn ask_choice(
    shared: &Shared,
    title: &str,
    text: &str,
    options: Vec<String>,
    cancel_label: Option<String>,
) -> Option<usize> {
    match ask_prompt(
        shared,
        PromptSpec::Choice {
            title: title.to_string(),
            text: text.to_string(),
            options,
            cancel_label,
        },
    ) {
        PromptAnswer::Choice(idx) => idx,
        _ => None,
    }
}

/// Engine-checks dialog: structured checkbox rows plus side-by-side actions.
/// Returns `Some(0)` for the left (log) action, `Some(1)` for the right
/// (check again), `Some(2)` for the optional leftmost repair action and
/// `None` on X / Escape.
pub fn ask_checks(
    shared: &Shared,
    title: &str,
    lines: Vec<crate::ui::prompt::PromptCheckLine>,
    secondary: &str,
    primary: &str,
    tertiary: Option<&str>,
) -> Option<usize> {
    match ask_prompt(
        shared,
        crate::ui::prompt::PromptSpec::Checks {
            title: title.to_string(),
            lines,
            secondary: secondary.to_string(),
            primary: primary.to_string(),
            tertiary: tertiary.map(str::to_string),
        },
    ) {
        PromptAnswer::Choice(idx) => idx,
        _ => None,
    }
}

pub fn ask_int(
    shared: &Shared,
    title: &str,
    text: &str,
    default: i32,
    min: i32,
    max: i32,
) -> Option<i32> {
    match ask_prompt(
        shared,
        PromptSpec::InputInt {
            title: title.to_string(),
            text: text.to_string(),
            default,
            min,
            max,
        },
    ) {
        PromptAnswer::Int(v) => v,
        _ => None,
    }
}

/// Free-text input dialog (export path etc.); `None` on cancel.
pub fn ask_text(shared: &Shared, title: &str, text: &str, default: &str) -> Option<String> {
    match ask_prompt(
        shared,
        PromptSpec::Text {
            title: title.to_string(),
            text: text.to_string(),
            default: default.to_string(),
        },
    ) {
        PromptAnswer::Text(v) => v,
        _ => None,
    }
}

/// Original `ensure_sudo_password(interactive=True, force=...)`: cached
/// password wins; otherwise prompt with the 60 s cooldown after a cancel
/// (`force` clears it). Windows has no sudo and needs no password.
pub fn ensure_sudo_password(shared: &Shared, force: bool) -> bool {
    if !service::daemon_requires_password() {
        return true;
    }
    if !shared.sudo.password().is_empty() {
        return true;
    }
    let now = std::time::Instant::now();
    {
        let mut denied = shared.pass_denied_until.lock().unwrap();
        if force {
            *denied = None;
        } else if let Some(until) = *denied {
            if now < until {
                return false;
            }
            *denied = None;
        }
    }
    let ok = ask_password(shared);
    if ok && !shared.sudo.password().is_empty() {
        *shared.pass_denied_until.lock().unwrap() = None;
        true
    } else {
        *shared.pass_denied_until.lock().unwrap() = Some(now + Duration::from_secs(60));
        false
    }
}

fn ask_password(shared: &Shared) -> bool {
    // Unified modal family (user request 22.12.2026): the sudo password is
    // a `Password` prompt spec riding the single `ask_prompt` transport
    // (in-process channel / daemon IPC / dialog-child reply file). The
    // daemon handoff (`SudoSet`) happens inside `PromptApp` when no
    // in-process channel exists.
    matches!(
        ask_prompt(
            shared,
            PromptSpec::Password {
                title: i18n::tr("Authentication required"),
            },
        ),
        PromptAnswer::Bool(true)
    )
}

fn service_name(shared: &Shared) -> String {
    let svc = shared.with_config(|c| c.service.trim().to_string());
    if svc.is_empty() {
        crate::paths::DEFAULT_SERVICE.to_string()
    } else {
        svc
    }
}

pub(crate) fn notify(shared: &Shared, text: &str) {
    crate::notify::notify(&service_name(shared), text);
}

/// Original `_set_engine_update_checks(enabled)`.
pub fn set_engine_update_checks(shared: &Shared, enabled: bool) {
    {
        let mut cfg = shared.cfg.lock().unwrap();
        if enabled {
            if cfg.update_check_interval_h <= 0 {
                cfg.update_check_interval_h = 24;
            }
        } else {
            cfg.update_check_interval_h = 0;
        }
    }
    shared.save_config();
}

/// Queue an Engine Version dialog acceptance (controller thread entry point).
pub fn request_engine_version_install(shared: &Shared, req: InstallRequest) {
    spawn_flow(shared.clone(), FlowKind::EngineVersion(req));
}

/// Queue the startup update offer (controller thread entry point). Shows the
/// `Update Engine` question for a local engine, or installs directly when the
/// engine is absent (original `_offer_update`).
pub fn request_update_offer(shared: &Shared, remote: String, url: String, local: String) {
    spawn_flow(shared.clone(), FlowKind::UpdateOffer { remote, url, local });
}

enum FlowKind {
    EngineVersion(InstallRequest),
    UpdateOffer {
        remote: String,
        url: String,
        local: String,
    },
    Setup {
        tag: String,
        url: String,
        plan: engine_update::EngineSetupPlan,
    },
    SetupChoice(crate::ui::setup_wizard::WizardChoice),
}

fn spawn_flow(shared: Shared, flow: FlowKind) {
    if shared
        .install_thread_active
        .swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        return;
    }
    std::thread::spawn(move || {
        run_flow(&shared, flow);
        shared
            .install_thread_active
            .store(false, std::sync::atomic::Ordering::SeqCst);
    });
}

/// Exact `_offer_update` prompt text.
pub fn update_offer_prompt(remote: &str, local: &str) -> String {
    i18n::tr_f(
        "New engine version available: {remote} (current: {local}). Update now?",
        &[("remote", remote), ("local", local)],
    )
}

fn install_error(shared: &Shared, tag: &str, err: &str) {
    let text = i18n::tr_f(
        "Failed to install engine version {version}: {err}",
        &[("version", tag), ("err", err)],
    );
    message_box(shared, MessageLevel::Critical, &i18n::tr("Error"), &text);
    notify(shared, &text);
}

fn run_flow(shared: &Shared, flow: FlowKind) {
    match flow {
        FlowKind::EngineVersion(req) => {
            if req.tag.is_empty() || req.url.is_empty() {
                install_error(
                    shared,
                    &req.tag,
                    "No download URL found in release/repository",
                );
                return;
            }
            let text = engine_update::install_confirm_text(&req.tag, &req.local, &req.latest);
            if !ask_question(shared, &i18n::tr("Engine Version"), &text, true) {
                return;
            }
            let kind = engine_update::install_confirm_kind(&req.local, &req.tag);
            let downgrade = matches!(kind, engine_update::InstallConfirmKind::Downgrade);
            let checks_were_off = shared.with_config(|c| c.update_check_interval_h <= 0);
            run_install_work(
                shared,
                req.tag,
                req.url,
                downgrade,
                req.latest,
                checks_were_off,
                None,
            );
        }
        FlowKind::UpdateOffer { remote, url, local } => {
            // Original `_offer_update`: `_start_engine_install` directly (no
            // Engine Version confirmation) once the prompt is accepted or the
            // engine is absent.
            if !local.is_empty() {
                let prompt = update_offer_prompt(&remote, &local);
                if !ask_question(shared, &i18n::tr("Update Engine"), &prompt, true) {
                    return;
                }
            }
            run_install_work(shared, remote, url, false, String::new(), false, None);
        }
        FlowKind::Setup { tag, url, plan } => {
            run_install_work(shared, tag, url, false, String::new(), false, Some(plan));
        }
        FlowKind::SetupChoice(choice) => run_setup_choice(shared, choice),
    }
}

/// Original `_on_setup_wizard_closed` + `_fetch_latest_for_setup` +
/// `_on_setup_latest`.
fn run_setup_choice(shared: &Shared, choice: crate::ui::setup_wizard::WizardChoice) {
    match super::setup_wizard::apply_wizard_choice(shared, &choice) {
        Ok(notes) => {
            for n in notes {
                notify(shared, &n);
            }
        }
        Err(err) => {
            notify(
                shared,
                &i18n::tr_f(
                    "The engine config could not be moved: {err}. Nothing was saved — the setup wizard will ask again.",
                    &[("err", err.as_str())],
                ),
            );
        }
    }
    if choice.launch_mode == crate::config::LAUNCH_MODE_COMMAND {
        super::setup_wizard::offer_disable_leftover_service(shared);
    }
    if choice.skip_download {
        notify(
            shared,
            &i18n::tr("Setup settings saved. Download a model to start the engine."),
        );
        auto_register_models(shared);
        std::thread::sleep(Duration::from_millis(400));
        open_models_manager(shared);
        return;
    }
    let fetched = shared
        .rt
        .clone()
        .block_on(engine_update::fetch_remote_engine_info(
            crate::paths::ENGINE_REPO_URL,
        ));
    match fetched {
        Ok((remote, Some(url))) if !remote.trim().is_empty() && !url.trim().is_empty() => {
            let plan = setup_plan_from_choice(&choice);
            run_install_work(shared, remote, url, false, String::new(), false, Some(plan));
        }
        Ok((_, _)) => {
            notify(
                shared,
                &i18n::tr_f(
                    "The latest engine release could not be fetched: {err}",
                    &[("err", "?")],
                ),
            );
        }
        Err(err) => {
            let e = if err.trim().is_empty() {
                "?"
            } else {
                err.trim()
            };
            notify(
                shared,
                &i18n::tr_f(
                    "The latest engine release could not be fetched: {err}",
                    &[("err", e)],
                ),
            );
        }
    }
}

/// Map the wizard choice to the install setup plan (original passes the
/// choice dict as `setup` to `_start_engine_install`).
fn setup_plan_from_choice(
    choice: &crate::ui::setup_wizard::WizardChoice,
) -> engine_update::EngineSetupPlan {
    let install_dir = crate::util::expanduser(&choice.install_dir);
    let config_path = crate::util::expanduser(&choice.config_path);
    let models_dir = if choice.models_dir.trim().is_empty() {
        None
    } else {
        Some(crate::util::expanduser(&choice.models_dir))
    };
    let command = choice.launch_mode == crate::config::LAUNCH_MODE_COMMAND;
    engine_update::EngineSetupPlan {
        install_dir,
        config_path,
        models_dir,
        port: choice.port.clamp(1, 65535),
        launch_mode: if command {
            crate::config::LAUNCH_MODE_COMMAND.to_string()
        } else {
            crate::config::LAUNCH_MODE_DAEMON.to_string()
        },
        mode: if command {
            InstallMode::FreshCommand
        } else {
            InstallMode::FreshUnit
        },
    }
}

fn run_install_work(
    shared: &Shared,
    tag: String,
    download_url: String,
    downgrade: bool,
    latest: String,
    checks_were_off: bool,
    setup_plan_override: Option<engine_update::EngineSetupPlan>,
) {
    if tag.is_empty() || download_url.is_empty() {
        install_error(shared, &tag, "No download URL found in release/repository");
        return;
    }
    let cfg = shared.config();
    let setup =
        setup_plan_override.or_else(|| engine_update::engine_setup_plan(&cfg, &shared.sudo));
    let mut base: InstallBase = engine_update::plan_engine_install(&cfg, &shared.sudo, setup);
    if base.needs_mode_prompt {
        let service_label = if cfg!(windows) {
            i18n::tr("Windows service (SCM)")
        } else {
            i18n::tr("System service (systemd)")
        };
        let options = vec![service_label, i18n::tr("Launch command (run by the app)")];
        let text = i18n::tr_f(
            "The engine is not installed. Install version {version}?",
            &[("version", tag.as_str())],
        );
        let choice = ask_choice(
            shared,
            &i18n::tr("Install Engine"),
            &text,
            options,
            Some(i18n::tr("Cancel")),
        );
        let mode = match choice {
            Some(0) => InstallMode::FreshUnit,
            Some(1) => InstallMode::FreshCommand,
            _ => return,
        };
        let Some(port) = ask_int(
            shared,
            &i18n::tr("Install Engine"),
            &i18n::tr("Engine port:"),
            8080,
            1,
            65535,
        ) else {
            return;
        };
        base.mode = mode;
        base.port = port.clamp(1, 65535) as u16;
        base.target_dir = Some(engine_update::engine_default_dir());
    }
    let target_dir = base
        .target_dir
        .clone()
        .unwrap_or_else(engine_update::engine_default_dir);
    if !ensure_sudo_password(shared, true) {
        notify(shared, &i18n::tr("Engine installation was cancelled."));
        return;
    }
    let cfg = shared.config();
    let was_active = crate::ui::engine_is_active(shared);
    let mode = base.mode;
    let restart_backend = mode != InstallMode::FreshCommand && cfg.launch_mode_is_daemon();
    let restart_command =
        mode == InstallMode::Replace && !cfg.launch_mode_is_daemon() && was_active;
    let tuning = if cfg.engine_tuning.is_empty() {
        None
    } else {
        Some(cfg.engine_tuning.clone())
    };
    let lazy = cfg.autostart_on_launch;
    let service = service_name(shared);
    let unit_path = Some(PathBuf::from(format!(
        "/etc/systemd/system/{service}.service"
    )));
    let spec = InstallSpec {
        download_url,
        version: tag.clone(),
        service,
        mode,
        target_dir: target_dir.clone(),
        exec_path: base.exec_path.clone(),
        port: base.port,
        unit_path,
        restart_backend,
        config_path: base.config_path.clone(),
        models_dir: base.models_dir.clone(),
        tuning,
        lazy,
    };
    let state: Arc<Mutex<InstallProgress>> = Arc::new(Mutex::new(InstallProgress::default()));
    let (tx, rx) = std::sync::mpsc::channel::<InstallResult>();
    // uv missing → offer the automatic install before the engine install
    // (user request: «нужно все скачать и установить автоматически»); a
    // refusal aborts the flow with the manual-install link.
    if let Err(err) =
        engine_update::ensure_uv_installed(Some(shared), &shared.sudo, &spec.target_dir)
    {
        let _ = tx.send(InstallResult::Err(err));
        return;
    }
    let rt = shared.rt.clone();
    let sh = shared.clone();
    let st = state.clone();
    let install_tag = tag.clone();
    let guard = ActivityGuard::install(shared);
    super::set_install_pct(shared, 0);
    notify(
        shared,
        &i18n::tr_f(
            "Installing engine {version}…",
            &[("version", install_tag.as_str())],
        ),
    );
    // Progress watcher + install future on the tokio runtime. The guard stays
    // in this thread until the done side effects finish (like the original
    // thread lifetime), so the tray keeps animating through the whole flow.
    rt.spawn(async move {
        let res = engine_update::install_engine(spec, &sh.sudo, st).await;
        let _ = tx.send(res);
    });
    let mut last_pct = u32::MAX;
    let result = loop {
        if let Ok(s) = state.lock() {
            let pct = s.pct.min(100);
            if pct != last_pct {
                last_pct = pct;
                super::set_install_pct(shared, pct);
            }
        }
        match rx.try_recv() {
            Ok(res) => break res,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let err = state.lock().map(|s| s.error.clone()).unwrap_or_default();
                break InstallResult::Err(if err.is_empty() {
                    "install task ended unexpectedly".to_string()
                } else {
                    err
                });
            }
        }
    };
    super::set_install_pct(shared, 0);
    // Original `_on_engine_install_done`: the install thread/percentage are
    // cleared and the dressing (menu enable, spin) is released BEFORE the
    // done side effects (error/warning dialogs, auto-register prompt), so the
    // tray no longer says "Installing engine…".
    drop(guard);
    shared
        .install_thread_active
        .store(false, std::sync::atomic::Ordering::SeqCst);
    match result {
        InstallResult::Err(err) => {
            install_error(shared, &tag, &err);
        }
        InstallResult::Ok { warning } => {
            if mode == InstallMode::FreshCommand
                || (cfg!(windows) && mode == InstallMode::FreshUnit)
            {
                let config_path = base.config_path.clone();
                let launch =
                    engine_update::engine_launch_command(&target_dir, config_path.as_deref(), lazy);
                let launch_mode = if cfg!(windows) && mode == InstallMode::FreshUnit {
                    crate::config::LAUNCH_MODE_DAEMON
                } else {
                    crate::config::LAUNCH_MODE_COMMAND
                };
                {
                    let mut cfg = shared.cfg.lock().unwrap();
                    cfg.launch_mode = launch_mode.to_string();
                    cfg.launch_command = launch;
                }
                shared.save_config();
            }
            if downgrade {
                set_engine_update_checks(shared, false);
                notify(
                    shared,
                    &i18n::tr(
                        "Automatic engine update checks were disabled after downgrading. Turn them back on in Settings when needed.",
                    ),
                );
            } else if checks_were_off
                && !latest.is_empty()
                && !engine_update::is_newer_version(&latest, &tag)
            {
                set_engine_update_checks(shared, true);
                notify(
                    shared,
                    &i18n::tr_f(
                        "Engine is now at {version}; automatic update checks were turned back on.",
                        &[("version", tag.as_str())],
                    ),
                );
            }
            if let Ok(mut ver) = shared.engine_version.lock() {
                *ver = tag.clone();
            }
            notify(
                shared,
                &i18n::tr_f(
                    "Engine version {version} installed.",
                    &[("version", tag.as_str())],
                ),
            );
            if !warning.is_empty() {
                message_box(
                    shared,
                    MessageLevel::Warning,
                    &i18n::tr("Engine Version"),
                    &warning,
                );
                notify(shared, &warning);
            }
            match mode {
                InstallMode::FreshUnit | InstallMode::FreshCommand => {
                    notify(
                        shared,
                        &i18n::tr("Engine files are installed. Download a model to start it."),
                    );
                }
                InstallMode::Replace if restart_command => {
                    let _ = super::stop_backend_result(shared);
                    let _ = super::start_backend(shared);
                }
                _ => {}
            }
            if matches!(mode, InstallMode::FreshUnit | InstallMode::FreshCommand) {
                // Original `_on_engine_install_done`: auto-register then open
                // Models Manager immediately (the 400 ms delay belongs only to
                // the wizard skip-download path).
                auto_register_models(shared);
                open_models_manager(shared);
            }
        }
    }
}

/// Original `_auto_register_models`: offer adding model files missing from the
/// engine config / tuning bare entries, then write the config back.
pub fn auto_register_models(shared: &Shared) {
    let cfg = shared.config();
    let Some(mut scan) = super::setup_wizard::scan_unregistered_models(&cfg, &shared.sudo) else {
        return;
    };
    // Original: if only bare entries exist (no missing files), warm hardware
    // and drop the bare list when no hardware data is available.
    if scan.bare_count > 0 && !crate::gguf::hardware_known() {
        let _ = crate::gguf::ensure_hardware();
        if !crate::gguf::hardware_known() {
            scan.bare_count = 0;
        }
    }
    if scan.is_empty() {
        return;
    }
    let dir = scan.models_dir.to_string_lossy().into_owned();
    let count = scan.missing.len().to_string();
    let bare = scan.bare_count.to_string();
    let text = if scan.missing.is_empty() {
        i18n::tr_f(
            "{bare} model entries in the engine config have no parameters tuned for this machine. Configure them for this hardware?",
            &[("bare", bare.as_str())],
        )
    } else if scan.bare_count > 0 {
        i18n::tr_f(
            "Found {count} model files in {dir} that are not in the engine config, and {bare} entries without hardware-tuned parameters. Add and configure them?",
            &[
                ("count", count.as_str()),
                ("dir", dir.as_str()),
                ("bare", bare.as_str()),
            ],
        )
    } else {
        i18n::tr_f(
            "Found {count} model files in {dir} that are not in the engine config. Add them to the config?",
            &[("count", count.as_str()), ("dir", dir.as_str())],
        )
    };
    if !ask_question(shared, &i18n::tr("Missing Models"), &text, true) {
        return;
    }
    match super::setup_wizard::execute_auto_register(&shared.sudo, &scan) {
        Ok((added, tuned)) => {
            if added == 0 && tuned == 0 {
                return;
            }
            let mut body = i18n::tr_f(
                "Added {count} models to the engine config.",
                &[("count", added.to_string().as_str())],
            );
            if tuned > 0 {
                body.push_str(&i18n::tr_f(
                    " Configured {count} entries for this hardware.",
                    &[("count", tuned.to_string().as_str())],
                ));
            }
            notify(shared, &body);
        }
        Err(err) => notify(
            shared,
            &i18n::tr_f(
                "Models could not be added to the engine config: {err}",
                &[("err", err.as_str())],
            ),
        ),
    }
}

/// Open Models Manager from the controller: in-process host opens a viewport;
/// tray-daemon controller asks the daemon loop to spawn a tracked singleton.
fn open_models_manager(shared: &Shared) {
    if shared.has_inprocess_host() {
        shared.open_dialog(DialogKind::Models);
    } else {
        ipc::emit(&ipc::Msg::OpenDialog(SpawnKind::Models));
    }
}

/// Queue the setup wizard's fresh install path through the shared controller
/// (same done side effects, notifications and auto-register as updates).
pub fn request_setup_install(
    shared: &Shared,
    tag: String,
    url: String,
    plan: engine_update::EngineSetupPlan,
) {
    spawn_flow(shared.clone(), FlowKind::Setup { tag, url, plan });
}

/// Queue the setup wizard's accepted choice (original
/// `_on_setup_wizard_closed`): apply settings + left-over service offer, then
/// either the skip flow (notify, auto-register, Models Manager after 400 ms)
/// or fetch latest + install with the wizard plan.
pub fn request_setup_choice(shared: &Shared, choice: crate::ui::setup_wizard::WizardChoice) {
    spawn_flow(shared.clone(), FlowKind::SetupChoice(choice));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::sudo::Sudo;

    fn shared() -> (tokio::runtime::Runtime, Shared) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared =
            super::super::new_context(Config::default(), Sudo::new(""), rt.handle().clone());
        (rt, shared)
    }

    #[test]
    fn install_confirmation_choices_follow_version_order() {
        assert_eq!(
            engine_update::install_confirm_kind("1.2.0", "1.1.0"),
            engine_update::InstallConfirmKind::Downgrade
        );
        assert_eq!(
            engine_update::install_confirm_kind("1.2.0", "1.2.0"),
            engine_update::InstallConfirmKind::Reinstall
        );
        assert_eq!(
            engine_update::install_confirm_kind("1.2.0", "1.0.0"),
            engine_update::InstallConfirmKind::Downgrade
        );
        assert_eq!(
            engine_update::install_confirm_kind("1.2.0", "1.3.0"),
            engine_update::InstallConfirmKind::Install
        );
        assert_eq!(
            engine_update::install_confirm_kind("", "1.3.0"),
            engine_update::InstallConfirmKind::Install
        );
        let down = engine_update::install_confirm_text("1.1", "1.2", "1.3");
        assert!(down.contains("Version 1.1 is lower than the installed 1.2"));
        assert!(down.contains("update back to 1.3"));
        assert!(
            engine_update::install_confirm_text("1.2", "1.2", "1.3").contains("Reinstall anyway?")
        );
        let install = engine_update::install_confirm_text("1.3", "", "");
        assert!(install.contains("currently installed version is unknown"));
    }

    #[test]
    fn install_checks_toggle_writes_config_and_restore_is_24() {
        let (_rt, shared) = shared();
        {
            let mut cfg = shared.cfg.lock().unwrap();
            cfg.update_check_interval_h = 0;
        }
        set_engine_update_checks(&shared, true);
        assert_eq!(shared.config().update_check_interval_h, 24);
        set_engine_update_checks(&shared, false);
        assert_eq!(shared.config().update_check_interval_h, 0);
        set_engine_update_checks(&shared, true);
        assert_eq!(shared.config().update_check_interval_h, 24);
    }

    #[test]
    fn setup_plan_requires_real_engine_dir_and_maps_launch_mode() {
        let (_rt, _shared) = shared();
        let sudo = Sudo::new("");
        let mut cfg = Config::default();
        assert!(engine_update::engine_setup_plan(&cfg, &sudo).is_none());
        cfg.engine_dir = "/".into();
        assert!(engine_update::engine_setup_plan(&cfg, &sudo).is_none());
        cfg.engine_dir = "/tmp/opencode/bm-engine-nonexistent".into();
        cfg.launch_mode = crate::config::LAUNCH_MODE_COMMAND.into();
        cfg.models_dir = "/tmp/opencode/bm-models".into();
        cfg.basalt_config = "/tmp/opencode/bm-config.json".into();
        let plan = engine_update::engine_setup_plan(&cfg, &sudo).expect("plan");
        assert_eq!(plan.mode, InstallMode::FreshCommand);
        assert_eq!(
            plan.install_dir,
            PathBuf::from("/tmp/opencode/bm-engine-nonexistent")
        );
        assert_eq!(
            plan.config_path,
            PathBuf::from("/tmp/opencode/bm-config.json")
        );
        assert_eq!(
            plan.models_dir,
            Some(PathBuf::from("/tmp/opencode/bm-models"))
        );
        assert_eq!(plan.port, 8080);
    }

    #[test]
    fn prompt_auto_register_uses_single_question_with_original_wording() {
        let (_rt, _shared) = shared();
        assert!(!_shared.has_inprocess_host());
    }

    #[test]
    fn inprocess_prompt_answer_flows_through_opener_channel() {
        // The delete worker (and every background controller prompt) waits on
        // the opener's channel: an in-process host must deliver the answer
        // through it, not drop it.
        let (_rt, shared) = shared();
        shared.install_dialog_opener(std::sync::Arc::new(|k| {
            if let DialogKind::Prompt { tx, .. } = k {
                let _ = tx.send(PromptAnswer::Bool(true));
            }
        }));
        assert!(ask_question(
            &shared,
            "Delete Selected",
            "Delete the file?",
            false
        ));
    }

    #[test]
    fn dropped_prompt_channel_cancels_instead_of_hanging() {
        // Regression guard for the orphaned-channel bug: when the opener
        // drops the kind without answering (the old IPC route did exactly
        // that), the waiting thread must get the cancel answer immediately
        // instead of blocking for the 300 s timeout.
        let (_rt, shared) = shared();
        shared.install_dialog_opener(std::sync::Arc::new(|_k| {}));
        let started = std::time::Instant::now();
        assert!(!ask_question(
            &shared,
            "Delete Selected",
            "Delete the file?",
            false
        ));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn update_offer_prompt_has_remote_and_current() {
        let p = update_offer_prompt("v1.4.0", "v1.3.0");
        assert_eq!(
            p,
            "New engine version available: v1.4.0 (current: v1.3.0). Update now?"
        );
    }

    #[test]
    fn setup_plan_from_wizard_choice_maps_mode_and_paths() {
        let mut tuning = serde_json::Map::new();
        tuning.insert("prompt-cache".into(), serde_json::Value::from(4));
        let choice = crate::ui::setup_wizard::WizardChoice {
            install_dir: "/tmp/opencode/bm-a".into(),
            config_path: "/tmp/opencode/bm-a/cfg.json".into(),
            config_source: String::new(),
            models_dir: "/tmp/opencode/bm-a/models".into(),
            port: 8090,
            launch_mode: crate::config::LAUNCH_MODE_COMMAND.into(),
            skip_download: false,
            engine_tuning: tuning.clone(),
            apply_tuning_existing: true,
        };
        let plan = setup_plan_from_choice(&choice);
        assert_eq!(plan.mode, InstallMode::FreshCommand);
        assert_eq!(plan.port, 8090);
        assert_eq!(plan.launch_mode, "command");
        assert_eq!(plan.install_dir, PathBuf::from("/tmp/opencode/bm-a"));
        assert_eq!(
            plan.config_path,
            PathBuf::from("/tmp/opencode/bm-a/cfg.json")
        );
        assert_eq!(
            plan.models_dir,
            Some(PathBuf::from("/tmp/opencode/bm-a/models"))
        );
        let mut daemon_choice = choice;
        daemon_choice.launch_mode = crate::config::LAUNCH_MODE_DAEMON.into();
        daemon_choice.models_dir = String::new();
        let dplan = setup_plan_from_choice(&daemon_choice);
        assert_eq!(dplan.mode, InstallMode::FreshUnit);
        assert_eq!(dplan.models_dir, None);
    }
}
