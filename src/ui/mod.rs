//! UI shell: shared application context, the tray event loop, and the egui
//! dialog windows. The tray runs on the main thread; each dialog is an
//! `eframe::run_native` on its own thread (matching the original's separate
//! QDialog windows). Shared mutable state lives in [`Context`].

pub mod about;
pub mod bench;
pub mod engine_config;
pub mod engine_page;
pub mod engine_version;
pub mod file_picker;
pub mod home_board;
pub mod host;
pub mod install;
pub mod logs;
pub mod main_window;
pub mod model_params;
pub mod model_settings;
pub mod models;
pub mod password;
pub mod prompt;
pub mod settings;
pub mod setup_wizard;
pub mod start_remedy;
pub mod torrent_create;
pub mod torrent_runtime;
pub mod torrent_search;
pub mod torrent_share;
pub mod update_check;
pub mod vector_icons;
pub mod widgets;

pub use prompt::{MessageLevel, PromptAnswer, PromptSpec};

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use std::collections::HashMap;

use tokio::runtime::Handle;

use crate::config::Config;
use crate::sudo::Sudo;
use crate::torrent::seeder::{Seeder, SeederSpec};

/// Which background operation keeps the tray icon spinning (the original
/// distinguishes downloads from engine installs for the tooltip caption).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityKind {
    Generic,
    Transfer,
    Install,
}

/// RAII guard for the global activity counter: increments on creation,
/// decrements on drop. Held by a background operation (download / install) so
/// the tray can animate its icon while work is in flight.
pub struct ActivityGuard {
    activity: Arc<AtomicUsize>,
    transfers: Option<Arc<AtomicUsize>>,
    installs: Option<Arc<AtomicUsize>>,
    kind: ActivityKind,
}

impl ActivityGuard {
    /// Generic background op (legacy API): spins the icon only.
    pub fn new(activity: Arc<AtomicUsize>) -> Self {
        activity.fetch_add(1, Ordering::SeqCst);
        if crate::ipc::is_child() {
            crate::ipc::send(&crate::ipc::Msg::Activity(1));
        }
        Self {
            activity,
            transfers: None,
            installs: None,
            kind: ActivityKind::Generic,
        }
    }

    /// Model download / transfer: spins the tray and names it in the tooltip.
    pub fn transfer(shared: &Shared) -> Self {
        shared.activity.fetch_add(1, Ordering::SeqCst);
        shared.transfers.fetch_add(1, Ordering::SeqCst);
        if crate::ipc::is_child() {
            crate::ipc::send(&crate::ipc::Msg::Activity(1));
            crate::ipc::send(&crate::ipc::Msg::TransferActivity(1));
        }
        Self {
            activity: shared.activity.clone(),
            transfers: Some(shared.transfers.clone()),
            installs: None,
            kind: ActivityKind::Transfer,
        }
    }

    /// Engine install: spins the tray and shows the install percentage.
    pub fn install(shared: &Shared) -> Self {
        shared.activity.fetch_add(1, Ordering::SeqCst);
        shared.installs.fetch_add(1, Ordering::SeqCst);
        if crate::ipc::is_child() {
            crate::ipc::send(&crate::ipc::Msg::Activity(1));
            crate::ipc::send(&crate::ipc::Msg::InstallActivity(1));
        }
        Self {
            activity: shared.activity.clone(),
            transfers: None,
            installs: Some(shared.installs.clone()),
            kind: ActivityKind::Install,
        }
    }
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        self.activity.fetch_sub(1, Ordering::SeqCst);
        if let Some(t) = &self.transfers {
            t.fetch_sub(1, Ordering::SeqCst);
        }
        if let Some(i) = &self.installs {
            i.fetch_sub(1, Ordering::SeqCst);
        }
        if crate::ipc::is_child() {
            crate::ipc::send(&crate::ipc::Msg::Activity(-1));
            match self.kind {
                ActivityKind::Transfer => crate::ipc::send(&crate::ipc::Msg::TransferActivity(-1)),
                ActivityKind::Install => crate::ipc::send(&crate::ipc::Msg::InstallActivity(-1)),
                ActivityKind::Generic => {}
            }
        }
    }
}

/// State shared between the tray loop and every dialog thread.
/// A seeding start in flight (see [`Context::seeding_pending`]): the hash
/// build runs with progress on the telemetry and aborts when `cancel` is set.
#[derive(Clone)]
pub struct PendingSeed {
    pub telemetry: Arc<crate::torrent::telemetry::TorrentTelemetry>,
    pub cancel: Arc<AtomicBool>,
    /// Known info hash (prefilled from the registry so the pending row
    /// dedupes against the stopped entry and stop-by-hash works).
    pub info_hash: String,
}

pub struct Context {
    /// Current application config (save on mutation).
    pub cfg: Mutex<Config>,
    /// Config as loaded by THIS process: the merge baseline for
    /// [`Context::save_config`] (a dialog child must not clobber fields
    /// another process changed since this process started).
    pub cfg_at_load: Config,
    /// Privileged-command runner with the cached sudo password.
    pub sudo: Sudo,
    /// Tokio handle for background tasks (downloads, HF search, …).
    pub rt: Handle,
    /// Active engine process group in command mode (None in daemon mode).
    pub cmd_group: Mutex<Option<i32>>,
    /// Active torrent seeders by model name.
    pub seeders: Mutex<HashMap<String, Seeder>>,
    /// Seeding starts in flight (the `.torrent` hash build) but not yet a
    /// live [`Seeder`]: the share window renders them as `Checking` rows with
    /// hash progress; a stop cancels them through the flag.
    pub seeding_pending: Mutex<HashMap<String, PendingSeed>>,
    /// Active torrent download jobs keyed by unique job id.
    pub downloads: Mutex<HashMap<String, crate::ui::torrent_runtime::DownloadJob>>,
    /// Engine process group registered by a dialog child (tray menu stop).
    pub engine_group: Mutex<Option<i32>>,
    /// Number of in-flight background operations (downloads / installs); the
    /// tray animates its icon while this is positive.
    pub activity: Arc<AtomicUsize>,
    /// Downloads/transfers in flight (tooltip caption).
    pub transfers: Arc<AtomicUsize>,
    /// Engine installs in flight and last install progress percentage.
    pub installs: Arc<AtomicUsize>,
    pub install_pct: Arc<AtomicU32>,
    /// Engine start spin window (60 s timeout or cleared once active).
    pub engine_starting: Arc<AtomicBool>,
    /// Models currently loading/unloading (`(id, state)`) and loaded list.
    pub model_busy: Arc<Mutex<Vec<(String, String)>>>,
    pub loaded_models: Arc<Mutex<Vec<String>>>,
    /// Active transfer jobs as `(name, detail)` for the tray tooltip.
    pub transfer_details: Arc<Mutex<Vec<(String, String)>>>,
    /// Live `/api/state/stream` snapshot (phase, tokens/s, expert map) shown
    /// in the tray tooltip and Models status bar.
    pub engine_activity: Arc<Mutex<Option<crate::engine_activity::EngineActivity>>>,
    /// Full SSE dashboard snapshot (requests, slots, totals, hardware, expert
    /// map) for the Overview Console page; kept in-process, not on IPC.
    pub engine_dashboard: Arc<Mutex<Option<crate::engine_dashboard::EngineDashboard>>>,
    /// Current engine version for the dynamic menu item (original
    /// `_engine_menu_text`): warm-read at startup and set after installs.
    pub engine_version: Mutex<String>,
    /// Engine Version dialog install requests queued by in-process dialogs
    /// (the host drains them in its logic tick; tray-daemon children send IPC).
    pub install_requests: Mutex<Vec<crate::engine_update::InstallRequest>>,
    /// Setup wizard closed with a choice: applied + install flow run by the
    /// controller (in-process hosts drain here; tray-daemon children use IPC).
    pub wizard_requests: Mutex<Vec<crate::ui::setup_wizard::WizardChoice>>,
    /// Whether an install orchestration thread is currently running
    /// (original `_engine_install_thread is not None`).
    pub install_thread_active: Arc<AtomicBool>,
    /// Sudo password prompt cooldown after cancel/failure (original
    /// `_pass_denied_until`, 60 s; `force` clears it).
    pub pass_denied_until: Mutex<Option<std::time::Instant>>,
    /// Startup update-check scheduler (first 4000 ms check, warm 1200 ms
    /// local version, recurring timer, wizard/transfer deferral, dedup).
    pub update: Mutex<crate::ui::update_check::UpdateScheduler>,
    /// Dialog opener installed by the UI host (single event loop); dialogs
    /// open siblings (models → engine config, …) via [`Context::open_dialog`].
    pub dialog_opener: Mutex<Option<DialogOpener>>,
    /// Config-file mtime last seen by this process. Own writes update it in
    /// [`Context::save_config`], so they never trigger a self-reload; the
    /// dialog/child watcher ([`poll_config_change`]) compares against it.
    pub cfg_mtime_seen: Mutex<Option<std::time::SystemTime>>,
    /// Bumped on every config change this process observes (own save or an
    /// external file change). Windows with cached config-derived state
    /// (Models rescan, Logs follow source, Bench tools) refresh when it
    /// changes; language and theme apply globally by themselves.
    pub cfg_generation: Arc<AtomicU64>,
}

pub type Shared = Arc<Context>;

pub fn new_context(cfg: Config, sudo: Sudo, rt: Handle) -> Shared {
    let cfg_at_load = cfg.clone();
    Arc::new(Context {
        cfg: Mutex::new(cfg),
        cfg_at_load,
        sudo,
        rt,
        cmd_group: Mutex::new(None),
        seeders: Mutex::new(HashMap::new()),
        seeding_pending: Mutex::new(HashMap::new()),
        downloads: Mutex::new(HashMap::new()),
        engine_group: Mutex::new(None),
        activity: Arc::new(AtomicUsize::new(0)),
        transfers: Arc::new(AtomicUsize::new(0)),
        installs: Arc::new(AtomicUsize::new(0)),
        install_pct: Arc::new(AtomicU32::new(0)),
        engine_starting: Arc::new(AtomicBool::new(false)),
        model_busy: Arc::new(Mutex::new(Vec::new())),
        loaded_models: Arc::new(Mutex::new(Vec::new())),
        transfer_details: Arc::new(Mutex::new(Vec::new())),
        engine_activity: Arc::new(Mutex::new(None)),
        engine_dashboard: Arc::new(Mutex::new(None)),
        engine_version: Mutex::new(String::new()),
        install_requests: Mutex::new(Vec::new()),
        wizard_requests: Mutex::new(Vec::new()),
        install_thread_active: Arc::new(AtomicBool::new(false)),
        pass_denied_until: Mutex::new(None),
        update: Mutex::new(crate::ui::update_check::UpdateScheduler::default()),
        dialog_opener: Mutex::new(None),
        cfg_mtime_seen: Mutex::new(
            std::fs::metadata(crate::paths::config_path())
                .and_then(|m| m.modified())
                .ok(),
        ),
        cfg_generation: Arc::new(AtomicU64::new(0)),
    })
}

/// Dynamic tray-menu engine label (original `_engine_menu_text`):
/// installing → `Installing engine… {pct}%`, known version → `Engine ({version})…`,
/// otherwise `Engine…`.
pub fn engine_menu_text(shared: &Shared) -> String {
    if shared.installs.load(Ordering::SeqCst) > 0 {
        let pct = shared.install_pct.load(Ordering::SeqCst);
        return crate::i18n::tr_f("Installing engine… {pct}%", &[("pct", &pct.to_string())]);
    }
    let ver = shared
        .engine_version
        .lock()
        .map(|v| v.clone())
        .unwrap_or_default();
    if !ver.trim().is_empty() {
        return crate::i18n::tr_f("Engine ({version})…", &[("version", ver.trim())]);
    }
    crate::i18n::tr("Engine…")
}

impl Context {
    /// True when an in-process host installed its dialog opener (then prompts
    /// open as egui viewports; otherwise tray-daemon mode spawns child
    /// processes and waits for an IPC answer).
    pub fn has_inprocess_host(&self) -> bool {
        self.dialog_opener
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false)
    }

    /// Queue an engine install request for the host logic tick (in-process
    /// dialogs); tray-daemon child dialogs send IPC instead.
    pub fn push_install_request(&self, req: crate::engine_update::InstallRequest) {
        if let Ok(mut q) = self.install_requests.lock() {
            q.push(req);
        }
    }

    /// Queue the setup wizard's accepted choice for the host logic tick
    /// (in-process); tray-daemon child dialogs send `Msg::WizardChoice`.
    pub fn push_wizard_request(&self, choice: crate::ui::setup_wizard::WizardChoice) {
        if let Ok(mut q) = self.wizard_requests.lock() {
            q.push(choice);
        }
    }
}

/// Start seeding a model in the background: build the `.torrent`, serve it via
/// webseed, announce to trackers, record it in the registry, and keep the
/// [`Seeder`] in the shared map. Mirrors the controller's `start_seeding`.
///
/// While the build runs, a [`PendingSeed`] row (phase `Checking`) is visible
/// in the share window; a duplicate start for the same name is ignored (the
/// old code spawned parallel builds on two rapid clicks).
pub fn start_seeding(shared: Shared, spec: SeederSpec) {
    // Dialog children delegate to the parent (the seeder map lives there).
    if crate::ipc::is_child() {
        crate::ipc::send(&crate::ipc::Msg::SeedStart(Box::new(spec)));
        return;
    }
    let name = spec.name.clone();
    // Duplicate guard: a live seeder or an in-flight start already owns this
    // name. (A stopped registry entry does NOT — that was the «Start does
    // nothing» bug.)
    if shared
        .seeders
        .lock()
        .map(|m| m.contains_key(&name))
        .unwrap_or(false)
    {
        return;
    }
    // Prefill the known info hash from the registry (row identity + dedup).
    let info_hash = crate::torrent::load_torrent_registry()
        .get(&name)
        .and_then(|v| v.get("info_hash"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase();
    let telemetry = Arc::new(crate::torrent::telemetry::TorrentTelemetry::new(
        &name, &info_hash,
    ));
    telemetry.set_name(&name);
    telemetry.set_source("local files");
    telemetry.set_phase(crate::torrent::telemetry::TorrentPhase::Checking);
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut pending = shared.seeding_pending.lock().unwrap();
        if pending.contains_key(&name) {
            return;
        }
        pending.insert(
            name.clone(),
            PendingSeed {
                telemetry: telemetry.clone(),
                cancel: cancel.clone(),
                info_hash: info_hash.clone(),
            },
        );
    }
    let rt = shared.rt.clone();
    let shared2 = shared.clone();
    rt.spawn(async move {
        let res =
            crate::torrent::seeder::start_seeder_with(&spec, telemetry.clone(), cancel.clone())
                .await;
        // Drop OUR pending entry (a newer start may have replaced it).
        if let Ok(mut map) = shared2.seeding_pending.lock() {
            if map
                .get(&name)
                .map(|p| Arc::ptr_eq(&p.telemetry, &telemetry))
                .unwrap_or(false)
            {
                map.remove(&name);
            }
        }
        match res {
            Ok(mut seeder) => {
                if cancel.load(Ordering::Relaxed) {
                    // Stopped while the build was finishing: tear it down as a
                    // plain stop (registry: seeding=false, paused=true).
                    seeder.stop();
                    telemetry.set_phase(crate::torrent::telemetry::TorrentPhase::Stopped);
                    return;
                }
                if let Ok(mut map) = shared2.seeders.lock() {
                    map.insert(name, seeder);
                }
            }
            Err(e) => {
                let cancelled = cancel.load(Ordering::Relaxed) || e == "cancelled";
                if cancelled {
                    // Cancelled start: registry back to stopped WITHOUT an
                    // error and no failure notification (the user asked).
                    mark_seeding_stopped(&name);
                    telemetry.set_phase(crate::torrent::telemetry::TorrentPhase::Stopped);
                } else {
                    crate::util::warn(&format!("seeding failed: {e}"));
                    // A failed start must not leave the registry claiming that
                    // the model is seeding (the UI would show a green Seeding
                    // row that has no live seeder). Mark it stopped with the
                    // error and tell the user (original `_on_done`).
                    mark_seeding_failed(&name, &e);
                    telemetry.set_error(e.clone());
                    let service = shared2.with_config(|c| c.service.clone());
                    if !service.trim().is_empty() {
                        crate::notify::notify(
                            &service,
                            &crate::i18n::tr_f(
                                "Seeding failed for {name}: {err}",
                                &[("name", name.as_str()), ("err", e.as_str())],
                            ),
                        );
                    }
                }
            }
        }
    });
}

/// Registry lifecycle for a stopped/cancelled seeding start: `seeding=false,
/// paused=true, downloading=false`, stale error cleared (merged into the
/// existing entry — files/name/source/ports survive).
fn mark_seeding_stopped(name: &str) {
    let mut reg = crate::torrent::load_torrent_registry();
    if let Some(obj) = reg.get_mut(name).and_then(|v| v.as_object_mut()) {
        crate::torrent::seeder::apply_seeding_flags(obj, false, true, false, None);
        crate::torrent::save_torrent_registry(&reg);
    }
}

/// Registry lifecycle for a failed seeding start (error recorded + the caller
/// notifies).
fn mark_seeding_failed(name: &str, err: &str) {
    let mut reg = crate::torrent::load_torrent_registry();
    if let Some(obj) = reg.get_mut(name).and_then(|v| v.as_object_mut()) {
        crate::torrent::seeder::apply_seeding_flags(obj, false, true, false, Some(err));
        crate::torrent::save_torrent_registry(&reg);
    }
}

/// Stop an active seeder (by name), if running; a start still in flight
/// (`Checking`) is cancelled through its flag — the worker finalizes the
/// registry (stopped, no error) and drops the pending row.
pub fn stop_seeding(shared: &Shared, name: &str) {
    if let Ok(mut map) = shared.seeders.lock() {
        if let Some(mut seeder) = map.remove(name) {
            seeder.stop();
            return;
        }
    }
    let pending = shared
        .seeding_pending
        .lock()
        .ok()
        .and_then(|mut map| map.remove(name));
    if let Some(p) = pending {
        p.cancel.store(true, Ordering::Relaxed);
        p.telemetry
            .set_phase(crate::torrent::telemetry::TorrentPhase::Stopped);
        mark_seeding_stopped(name);
    }
}

/// Reload the config from disk (a dialog child process saved it) and re-apply
/// the interface language. Used by the tray daemon on config-change IPC.
pub fn reload_config(shared: &Shared) {
    let new = Config::load();
    let lang = new.lang.clone();
    let icon_theme = new.icon_theme.clone();
    *shared.cfg.lock().unwrap() = new;
    let cfg = shared.config();
    crate::i18n::set_language(&lang, Some(&cfg));
    // Apply a changed icon theme to the shared desktop-entry icon source
    // (taskbar icon for every window; monitor included).
    #[cfg(unix)]
    let _ = crate::icon::ensure_app_icon_entry(&icon_theme);
    #[cfg(not(unix))]
    let _ = icon_theme;
}

/// Config-file watcher for processes other than the tray daemon (dialog
/// children and the in-process host): when ANOTHER process changed the
/// config file, reload config + language and bump the generation so windows
/// with cached config-derived state refresh. Own writes update the mtime
/// tracker inside [`Context::save_config`], so they never trigger this.
/// Returns true when the config changed.
pub fn poll_config_change(shared: &Shared) -> bool {
    if !config_file_changed(shared) {
        return false;
    }
    reload_config(shared);
    shared.cfg_generation.fetch_add(1, Ordering::SeqCst);
    true
}

/// True when the config file changed on disk since this process last saw it
/// (the mtime tracker; own writes update it in [`Context::save_config`]).
/// Pure comparison — the caller decides what to reload.
pub fn config_file_changed(shared: &Shared) -> bool {
    let Ok(m) = std::fs::metadata(crate::paths::config_path()).and_then(|m| m.modified()) else {
        return false;
    };
    let mut seen = shared.cfg_mtime_seen.lock().unwrap();
    if *seen == Some(m) {
        return false;
    }
    *seen = Some(m);
    true
}

/// Resume seeders that were active when the app last exited (registry
/// `seeding: true`), reusing their saved `.torrent` (the signature cache makes
/// this fast — no re-hash while the files are unchanged). Best effort: entries
/// whose files are missing are skipped. Called once at startup.
pub fn resume_seeders(shared: Shared) {
    let cfg = shared.config();
    let models_dir = {
        let d = cfg.models_dir.trim();
        if d.is_empty() {
            crate::paths::default_models_dir()
        } else {
            crate::util::expanduser(d)
        }
    };
    let dht_nodes: Vec<String> = cfg
        .extra
        .get("dht_nodes")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let reg = crate::torrent::load_torrent_registry();
    for (name, entry) in reg {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        // Resume active downloads (downloading:true, not paused by the user):
        // the persisted source lets the client re-fetch metadata / staging
        // state. `--no-resume` is handled by the caller.
        let downloading = obj
            .get("downloading")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let paused = obj.get("paused").and_then(|v| v.as_bool()).unwrap_or(false);
        if downloading && !paused {
            if let Some(src_val) = obj.get("source") {
                if let Ok(src) =
                    serde_json::from_value::<crate::torrent::client::TorrentSource>(src_val.clone())
                {
                    torrent_runtime::start_download(shared.clone(), src);
                    continue;
                }
            }
        }
        if !obj
            .get("seeding")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            continue;
        }
        // Reconstruct the file entries: the stored `files` (rel paths), or —
        // for legacy entries — the model name as a single file.
        let files_val: Option<Vec<String>> =
            obj.get("files").and_then(|v| v.as_array()).map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(String::from)
                    .collect()
            });
        let rels: Vec<String> = match files_val {
            Some(r) if !r.is_empty() => r,
            _ => vec![name.clone()],
        };
        let entries: Vec<(String, PathBuf)> = rels
            .iter()
            .map(|rel| (rel.clone(), models_dir.join(rel)))
            .collect();
        if entries.is_empty() || !entries.iter().all(|(_, p)| p.is_file()) {
            continue; // files missing; cannot resume
        }
        let trackers: Vec<String> = obj
            .get("trackers")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        let spec = crate::torrent::seeder::SeederSpec {
            name: name.clone(),
            entries,
            trackers: if trackers.is_empty() {
                crate::torrent::torrent_trackers(&cfg)
            } else {
                trackers
            },
            webseed_port: cfg.webseed_port,
            comment: String::new(),
            seeding_port: cfg.seeding_port,
            dht_enabled: cfg.dht_enabled,
            dht_nodes: dht_nodes.clone(),
        };
        start_seeding(shared.clone(), spec);
    }
}

impl Context {
    pub fn config(&self) -> Config {
        self.cfg.lock().unwrap().clone()
    }
    pub fn save_config(&self) {
        // NEVER write the real config from the test binary: a single test
        // saving a `Config::default()` context overwrote the user's settings
        // with defaults (observed: `cargo test` wiped paths, setup_done and
        // window sizes, so the setup wizard opened on the next launch).
        if cfg!(test) {
            return;
        }
        let mem = self.cfg.lock().unwrap().clone();
        // Lost-update-safe write: per top-level key, fields this process
        // changed since load win; unchanged fields take the file's (fresher)
        // value — a dialog child must not clobber e.g. `icon_theme` another
        // process set while this one was open (user report: light icon theme
        // resetting to dark on its own).
        let merged = crate::config::merge_config_values(
            &serde_json::to_value(&mem).unwrap_or_default(),
            &serde_json::to_value(&self.cfg_at_load).unwrap_or_default(),
            &crate::config::read_config_value(),
        );
        let _ = crate::config::write_config_value(&merged);
        // Own write: refresh the mtime tracker (the dialog watcher must not
        // reload it as an external change), bump the generation so windows
        // with cached config-derived state refresh, and notify the tray
        // daemon immediately (dialog children save through IPC otherwise).
        if let Ok(m) = std::fs::metadata(crate::paths::config_path()).and_then(|m| m.modified()) {
            if let Ok(mut seen) = self.cfg_mtime_seen.lock() {
                *seen = Some(m);
            }
        }
        self.cfg_generation.fetch_add(1, Ordering::SeqCst);
        if crate::ipc::is_child() {
            crate::ipc::send(&crate::ipc::Msg::ConfigChanged);
        }
    }
    pub fn with_config<R>(&self, f: impl FnOnce(&Config) -> R) -> R {
        let cfg = self.cfg.lock().unwrap();
        f(&cfg)
    }
    /// Install the host's dialog opener (called once at startup).
    pub fn install_dialog_opener(&self, opener: DialogOpener) {
        *self.dialog_opener.lock().unwrap() = Some(opener);
    }
    /// Open a dialog viewport through the installed host opener, or spawn a
    /// child process when no in-process host owns windows.
    pub fn open_dialog(&self, kind: DialogKind) {
        let opener = self.dialog_opener.lock().unwrap().clone();
        match opener {
            Some(op) => op(kind),
            // No in-process host: tray-mode dialog child. Route top-level
            // dialogs through the tray daemon so it can enforce one live
            // window per singleton key and focus an already-open one.
            None => {
                if crate::ipc::is_child() {
                    if let Some(spawn) = kind.to_spawn_kind() {
                        crate::ipc::send(&crate::ipc::Msg::OpenDialog(spawn));
                        return;
                    }
                }
                spawn_dialog(&kind);
            }
        }
    }
}

/// Live seeder status for one model (share dialog status column); `seeding`
/// is true when a seeder for `name` runs in this process. A start still in
/// flight (`Checking`) is reported through the validate counters.
pub fn seeder_stats(shared: &Shared, name: &str) -> crate::ipc::SeederStats {
    let mut out = crate::ipc::SeederStats::default();
    if let Ok(map) = shared.seeders.lock() {
        if let Some(seeder) = map.get(name) {
            out.seeding = true;
            out.peers = seeder.live.load(Ordering::Relaxed);
            out.uploaded = seeder.uploaded.load(Ordering::Relaxed);
        }
    }
    if !out.seeding {
        if let Ok(map) = shared.seeding_pending.lock() {
            if let Some(p) = map.get(name) {
                out.checking = true;
                out.validate_done = p.telemetry.validate_done.load(Ordering::Relaxed);
                out.validate_total = p.telemetry.validate_total.load(Ordering::Relaxed);
            }
        }
    }
    out
}

/// Update the tray tooltip's engine-install percentage, mirrored to the tray
/// daemon from dialog children.
pub fn set_install_pct(shared: &Shared, pct: u32) {
    shared.install_pct.store(pct, Ordering::SeqCst);
    if crate::ipc::is_child() {
        crate::ipc::send(&crate::ipc::Msg::InstallPct(pct));
    }
}

/// Apply a `/v1/models` state snapshot to the shared tray animation state:
/// loading/unloading models spin the icon and produce `Loading/Unloading
/// model` tooltip lines; the loaded list drives the shared poll state (the
/// tooltip's model line comes from the engine SSE `engine.model` instead).
/// Mirrors the original `_on_loaded_models`.
pub fn apply_server_model_states(shared: &Shared, states: &HashMap<String, String>) {
    let mut ids: Vec<&String> = states.keys().collect();
    ids.sort();
    let mut busy = Vec::new();
    let mut loaded = Vec::new();
    for id in ids {
        let value = &states[id];
        match crate::engine::normalize_server_state(value).as_str() {
            "loading" | "unloading" => {
                busy.push((id.clone(), crate::engine::normalize_server_state(value)))
            }
            s if crate::engine::is_loaded_server_state(s) => loaded.push(id.clone()),
            _ => {}
        }
    }
    if let Ok(mut b) = shared.model_busy.lock() {
        *b = busy.clone();
    }
    if let Ok(mut l) = shared.loaded_models.lock() {
        *l = loaded.clone();
    }
    if crate::ipc::is_child() {
        crate::ipc::send(&crate::ipc::Msg::ModelState(busy, loaded));
    }
}

/// POST `/v1/load` or `/v1/unload` for one model. Shared by the Engine
/// page's model menu and the Overview model strip; failed posts surface as a
/// notification with the action verb.
pub fn post_model_action(shared: &Shared, model: &str, verb: &str) {
    let shared = shared.clone();
    let rt = shared.rt.clone();
    let cfg = shared.config();
    let base = crate::engine::resolve_monitor_url(&cfg, &shared.sudo)
        .trim_end_matches('/')
        .to_string();
    let key = crate::engine::resolve_api_key(&cfg, &shared.sudo);
    let model = model.to_string();
    let verb = verb.to_string();
    rt.spawn(async move {
        let client = reqwest::Client::new();
        let url = format!("{}/v1/{}", base, verb);
        let mut req = client
            .post(&url)
            .json(&serde_json::json!({ "model": model }))
            .timeout(std::time::Duration::from_secs(30));
        if !key.is_empty() {
            req = req.bearer_auth(key);
        }
        let ok = req
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false);
        if !ok {
            crate::notify::notify(
                &shared.with_config(|c| c.service.clone()),
                &crate::i18n::tr_f("Model action failed: {err}", &[("err", verb.as_str())]),
            );
        }
    });
}

/// Original `_transfer_progress_text`: up to five `name — detail` lines and
/// `… +N` when more are active.
fn format_transfer_lines(jobs: &[(String, String)]) -> String {
    let mut lines: Vec<String> = jobs
        .iter()
        .take(5)
        .map(|(name, detail)| {
            let text = if detail.is_empty() {
                name.clone()
            } else {
                format!("{name} — {detail}")
            };
            text
        })
        .collect();
    if jobs.len() > 5 {
        lines.push(format!("… +{}", jobs.len() - 5));
    }
    lines.join("\n")
}

/// Publish the active transfer jobs for the tray tooltip (dialog children
/// forward this over IPC).
pub fn set_transfer_details(shared: &Shared, jobs: Vec<(String, String)>) {
    if let Ok(mut cur) = shared.transfer_details.lock() {
        *cur = jobs.clone();
    }
    if crate::ipc::is_child() {
        crate::ipc::send(&crate::ipc::Msg::TransferDetails(jobs));
    }
}

fn transfer_progress_text(shared: &Shared) -> String {
    let jobs = shared
        .transfer_details
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    format_transfer_lines(&jobs)
}

/// Tray tooltip: one block per distinct action (download/install/start, model
/// loading, model in memory, live activity), separated by a blank line. The
/// plain active/inactive caption is not shown. Empty job list prints `...`.
pub fn tray_tooltip(shared: &Shared, active: bool) -> String {
    let cfg = shared.config();
    let svc = cfg.service.trim().to_string();
    let svc = if svc.is_empty() {
        crate::paths::DEFAULT_SERVICE.to_string()
    } else {
        svc
    };
    let transfers = shared.transfers.load(Ordering::SeqCst);
    let installs = shared.installs.load(Ordering::SeqCst);
    let starting = shared.engine_starting.load(Ordering::SeqCst);
    // Status block only for actual actions (download/install/start); the plain
    // "active/inactive" caption was removed at the user's request (25.12.2026).
    let status: Option<String> = if transfers > 0 {
        let detail = transfer_progress_text(shared);
        Some(crate::i18n::tr_f(
            "Downloading model: {detail}",
            &[("detail", if detail.is_empty() { "..." } else { &detail })],
        ))
    } else if installs > 0 {
        let pct = shared.install_pct.load(Ordering::SeqCst).to_string();
        Some(crate::i18n::tr_f(
            "{service}: installing engine ({pct}%)",
            &[("service", &svc), ("pct", &pct)],
        ))
    } else if starting {
        Some(crate::i18n::tr_f(
            "{service}: starting engine",
            &[("service", &svc)],
        ))
    } else {
        None
    };

    // Logical blocks separated by a blank line so distinct actions read as
    // distinct groups (user request 25.12.2026).
    let mut groups: Vec<Vec<String>> = Vec::new();
    if let Some(status) = status {
        groups.push(vec![status]);
    }
    let mut busy_lines: Vec<String> = Vec::new();
    if let Ok(busy) = shared.model_busy.lock() {
        for (id, state) in busy.iter() {
            if state == "unloading" {
                busy_lines.push(crate::i18n::tr_f(
                    "Unloading model: {name}",
                    &[("name", id)],
                ));
            } else {
                busy_lines.push(crate::i18n::tr_f("Loading model: {name}", &[("name", id)]));
            }
        }
    }
    if !busy_lines.is_empty() {
        groups.push(busy_lines);
    }
    // ONE model-in-memory line (the loaded and running lines duplicated the
    // same model when they coincide). Source: the engine SSE `engine.model`;
    // when the stream has not delivered it yet (fresh restart, engine idle),
    // fall back to the loaded model so the line never disappears.
    let mut mem_lines: Vec<String> = Vec::new();
    if active {
        let running_model = shared
            .engine_activity
            .lock()
            .ok()
            .and_then(|a| a.as_ref().map(|act| act.model.trim().to_string()))
            .unwrap_or_default();
        let model_line = if !running_model.is_empty() {
            running_model
        } else {
            shared
                .loaded_models
                .lock()
                .ok()
                .and_then(|l| l.first().cloned())
                .unwrap_or_default()
        };
        if !model_line.is_empty() {
            mem_lines.push(crate::i18n::tr_f(
                "Model in memory: {model}",
                &[("model", &model_line)],
            ));
        }
    }
    if !mem_lines.is_empty() {
        groups.push(mem_lines);
    }
    let mut act_lines: Vec<String> = Vec::new();
    if active {
        if let Some(line) = crate::engine_activity::activity_status_line(shared) {
            act_lines.push(line);
        }
    }
    if !act_lines.is_empty() {
        groups.push(act_lines);
    }

    let mut parts: Vec<String> = Vec::new();
    for (i, g) in groups.iter().enumerate() {
        if i > 0 {
            parts.push(String::new()); // blank line between blocks
        }
        parts.extend(g.iter().cloned());
    }
    parts.join("\n")
}

/// Theme visuals with Qt-palette text colors (Breeze dark/light). egui's
/// defaults are dimmer than the original's palette, which made table rows,
/// tab labels and the HF markdown look washed out; the overrides match the
/// QPalette `Text` role the PyQt original inherits from the system theme.
pub fn themed_visuals(light: bool) -> egui::Visuals {
    themed_visuals_with_accent(light, accent_color(light))
}

/// [`themed_visuals`] with an explicit accent (used by the host tick that
/// already read the fresh system accent, so the selection fill and the tab
/// underline never disagree through the cache).
pub fn themed_visuals_with_accent(light: bool, accent: egui::Color32) -> egui::Visuals {
    let mut v = if light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    if light {
        v.override_text_color = Some(egui::Color32::from_rgb(0x23, 0x26, 0x29));
        v.weak_text_color = Some(egui::Color32::from_rgb(0x6B, 0x72, 0x80));
    } else {
        v.override_text_color = Some(egui::Color32::from_rgb(0xEF, 0xF0, 0xF1));
        v.weak_text_color = Some(egui::Color32::from_rgb(0x9A, 0xA0, 0xA8));
    }
    // Widget chrome (buttons, checkboxes, combos, tabs…) takes its text from
    // `widgets.*.fg_stroke`, NOT from `override_text_color` — without this the
    // whole UI stays dim grey next to the Qt palette.
    let chrome = if light {
        egui::Color32::from_rgb(0x23, 0x26, 0x29)
    } else {
        egui::Color32::from_rgb(0xEF, 0xF0, 0xF1)
    };
    v.widgets.inactive.fg_stroke.color = chrome;
    v.widgets.hovered.fg_stroke.color = chrome;
    v.widgets.active.fg_stroke.color = chrome;
    // Selected rows / buttons use the system accent (original Qt
    // QPalette.Highlight; fallback violet only when the system gives none),
    // same color as the selected tab underline.
    v.selection.bg_fill = accent;
    // Links follow the system accent as well (user request 29.12.2026:
    // «ссылки в обзоре и HF тоже акцентным цветом») — repository/path links
    // on Overview, README/tag links in the HF tab, everywhere.
    v.hyperlink_color = accent;
    v
}

/// System accent color (what the original Qt app sees as `QPalette.Highlight`;
/// KDE `[Colors:Selection]/BackgroundNormal`), re-read on the same 30 s
/// cadence as the theme. The old violet is only a fallback for systems that
/// expose no accent color at all.
pub fn resolve_accent(system: Option<[u8; 3]>, light: bool) -> egui::Color32 {
    match system {
        Some([r, g, b]) => egui::Color32::from_rgb(r, g, b),
        None if light => egui::Color32::from_rgb(0x6D, 0x28, 0xD9),
        None => egui::Color32::from_rgb(0x8B, 0x5C, 0xF6),
    }
}

/// Colours of the tray-menu status toggle icon (user request 22.12.2026):
/// the track follows the system theme (the menu palette's strong text colour
/// when ON — the switch reads as "highlighted" — and gray when OFF), the ON
/// knob is the system accent colour, the OFF knob a neutral white. Returns
/// `(track, knob)` as RGB triplets for [`crate::icon::make_toggle_icon`].
pub fn status_toggle_colors(
    active: bool,
    light: bool,
    accent: Option<[u8; 3]>,
) -> ([u8; 3], [u8; 3]) {
    let track = if active {
        if light {
            [0x23, 0x26, 0x29]
        } else {
            [0xEF, 0xF0, 0xF1]
        }
    } else {
        [0x71, 0x71, 0x7A]
    };
    let knob = if active {
        let c = resolve_accent(accent, light);
        [c.r(), c.g(), c.b()]
    } else {
        [255, 255, 255]
    };
    (track, knob)
}

/// [`status_toggle_colors`] with the cached system theme and accent colour
/// (read live like the rest of the visuals, never hardcoded).
pub fn status_toggle_colors_live(active: bool) -> ([u8; 3], [u8; 3]) {
    let light = crate::config::detect_system_theme_cached() == "light";
    let accent = crate::config::detect_accent_color_cached();
    status_toggle_colors(active, light, accent)
}

/// The page background the accent is validated against (the darkest common
/// surface the accent is painted on: page strip, cards sit on top of it).
pub fn accent_bg(light: bool) -> egui::Color32 {
    if light {
        egui::Color32::from_rgb(0xEF, 0xF0, 0xF1)
    } else {
        egui::Color32::from_rgb(0x0F, 0x10, 0x12)
    }
}

/// Accent adjusted for readability on the app surfaces: a low-contrast
/// system accent is nudged slightly towards white/black (see
/// [`accent_for_bg`]) so EVERY element — buttons, tabs, selection, icons,
/// dialogs — stays visible, not only the sidebar menu (user request
/// 25.12.2026). A sufficiently contrasting accent passes through untouched.
pub fn adjusted_accent(accent: egui::Color32, light: bool) -> egui::Color32 {
    accent_for_bg(accent, accent_bg(light), light)
}

/// The adjusted system accent, computed ONCE per (raw accent, theme) pair
/// and then simply read by every element (user request 25.12.2026: the
/// correction is derived a single time, not re-computed per frame). The
/// cache key is the raw system accent, so a system change re-derives once.
pub fn adjusted_accent_cached(light: bool) -> egui::Color32 {
    static CACHE: std::sync::Mutex<Option<(Option<[u8; 3]>, bool, egui::Color32)>> =
        std::sync::Mutex::new(None);
    let raw = crate::config::detect_accent_color_cached();
    if let Ok(g) = CACHE.lock() {
        if let Some((r, l, c)) = &*g {
            if *r == raw && *l == light {
                return *c;
            }
        }
    }
    let c = adjusted_accent(resolve_accent(raw, light), light);
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((raw, light, c));
    }
    c
}

/// Accent color for the selected tab underline and selection fills.
pub fn accent_color(light: bool) -> egui::Color32 {
    adjusted_accent_cached(light)
}

/// WCAG-style contrast ratio between two opaque colours (1.0..21.0).
pub fn contrast_ratio(a: egui::Color32, b: egui::Color32) -> f32 {
    let lum = |c: egui::Color32| {
        let lin = |v: u8| {
            let cs = v as f32 / 255.0;
            if cs <= 0.04045 {
                cs / 12.92
            } else {
                ((cs + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    };
    let (l1, l2) = (lum(a), lum(b));
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// Nudge `accent` slightly so it stays readable on `bg`: when the contrast
/// ratio is below 3.0 the colour is shifted towards white (dark theme) or
/// black (light theme) in 15% steps (at most four), stopping at the first
/// step that reaches the threshold. A sufficiently contrasting accent is
/// returned unchanged (user request 25.12.2026: a dark accent on the dark
/// panel must not melt into it).
pub fn accent_for_bg(accent: egui::Color32, bg: egui::Color32, light: bool) -> egui::Color32 {
    const MIN_RATIO: f32 = 3.0;
    if contrast_ratio(accent, bg) >= MIN_RATIO {
        return accent;
    }
    let target = if light {
        egui::Color32::BLACK
    } else {
        egui::Color32::WHITE
    };
    let mut cur = accent;
    for _ in 0..4 {
        let blend = |c: u8, t: u8| -> u8 { (c as f32 * 0.85 + t as f32 * 0.15).round() as u8 };
        cur = egui::Color32::from_rgb(
            blend(cur.r(), target.r()),
            blend(cur.g(), target.g()),
            blend(cur.b(), target.b()),
        );
        if contrast_ratio(cur, bg) >= MIN_RATIO {
            break;
        }
    }
    cur
}

/// RGBA app logo for native window icons. `egui::ViewportBuilder::with_icon`
/// feeds this to winit (implemented on Windows); on Wayland winit ignores it
/// and [`crate::wayland_icon`] attaches the same logo through
/// xdg-toplevel-icon-v1.
pub fn window_icon_logo(theme: &str) -> egui::IconData {
    // Window icons are the static application logo for every window (no
    // engine-status recolouring): taskbar icons must be identical across
    // windows. The tray indicator keeps its own dynamic status icon.
    let rgba = crate::icon::make_logo_icon(64, false, theme);
    egui::IconData {
        rgba,
        width: 64,
        height: 64,
    }
}

/// Global `/v1/models` poller for the tray host (original controller polls
/// every 2 s while the engine is active, regardless of open dialogs). Mirrors
/// the Models Manager poller; sends `(active, states)` snapshots.
pub fn spawn_global_model_poll(
    shared: Shared,
) -> std::sync::mpsc::Receiver<(bool, HashMap<String, String>)> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let rt = shared.rt.clone();
    rt.spawn(async move {
        let mut cached: Option<(std::time::Instant, String, String)> = None;
        loop {
            let active = if crate::ipc::is_child() {
                crate::ipc::request_engine_active().unwrap_or(false)
            } else {
                engine_is_active(&shared)
            };
            let mut states: HashMap<String, String> = HashMap::new();
            if active {
                let stale = cached
                    .as_ref()
                    .map(|(t, _, _)| t.elapsed() >= std::time::Duration::from_secs(60))
                    .unwrap_or(true);
                if stale {
                    let cfg = shared.config();
                    let url = crate::engine::resolve_monitor_url(&cfg, &shared.sudo);
                    let key = crate::engine::resolve_api_key(&cfg, &shared.sudo);
                    cached = Some((std::time::Instant::now(), url, key));
                }
                if let Some((_, url, key)) = &cached {
                    let client = reqwest::Client::builder()
                        .timeout(std::time::Duration::from_millis(2500))
                        .build()
                        .ok();
                    if let Some(client) = client {
                        let mut req =
                            client.get(format!("{}/v1/models", url.trim_end_matches('/')));
                        if !key.is_empty() {
                            req = req.bearer_auth(key);
                        }
                        if let Ok(resp) = req.send().await {
                            if resp.status() == reqwest::StatusCode::OK {
                                if let Ok(payload) = resp.json::<serde_json::Value>().await {
                                    states = crate::engine::parse_server_model_states(&payload);
                                }
                            }
                        }
                    }
                }
            }
            match tx.try_send((active, states)) {
                Ok(()) | Err(std::sync::mpsc::TrySendError::Full(_)) => {}
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => break,
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    });
    rx
}

/// Whether the engine is currently active. Daemon mode: the service state
/// (systemd on Unix, SCM on Windows); command mode: the tracked command
/// process. Mirrors the original's `is_active`.
pub fn engine_is_active(shared: &Shared) -> bool {
    let cfg = shared.config();
    if !cfg.launch_mode_is_daemon() {
        // Command mode (original `is_active`): the tracked process group
        // first (cheap), then the /proc scan for the configured launch
        // command (engine launched externally or surviving a manager
        // restart; cached briefly — the loops poll engine state per frame).
        let mut gid_guard = shared.cmd_group.lock().unwrap();
        let gid = gid_guard.or(*shared.engine_group.lock().unwrap());
        if let Some(g) = gid {
            if !crate::service::process_group_pids(g).is_empty()
                || (cfg!(windows) && crate::service::pid_alive(g))
            {
                return true;
            }
            if gid_guard.is_some() {
                *gid_guard = None;
            }
        }
        let cmd = cfg.launch_command.trim();
        if !cmd.is_empty()
            && !crate::service::command_process_pids_cached(cmd, std::time::Duration::from_secs(1))
                .is_empty()
        {
            return true;
        }
        return false;
    }
    let svc = crate::service::resolved_service_name(&cfg);
    crate::service::service_is_active(&shared.sudo, &svc)
}

/// Engine-active check for dialog children: the tray daemon owns the command
/// mode process group, so ask it over IPC and fall back to the local check.
pub fn engine_is_active_current(shared: &Shared) -> bool {
    if crate::ipc::is_child() {
        if let Some(v) = crate::ipc::request_engine_active() {
            return v;
        }
    }
    engine_is_active(shared)
}

/// Launch-mode mismatch (user request 22.12.2026): settings say the engine
/// launches via command line, but the service is really active. Returns the
/// service name while the mismatch holds (None when the mode is `daemon` or
/// the service is inactive) — the caller offers to switch the launch mode.
pub fn launch_mode_service_mismatch(shared: &Shared) -> Option<String> {
    let cfg = shared.config();
    if cfg.launch_mode_is_daemon() {
        return None;
    }
    let svc = if cfg.service.trim().is_empty() {
        crate::paths::DEFAULT_SERVICE.to_string()
    } else {
        cfg.service.trim().to_string()
    };
    if crate::service::service_is_active(&shared.sudo, &svc) {
        Some(svc)
    } else {
        None
    }
}

/// Persist the offered switch: `launch_mode=daemon` + save + reload in this
/// process, so the status/menu update on the next poll tick.
pub fn apply_switch_to_service_mode(shared: &Shared) {
    {
        let mut cfg = shared.cfg.lock().unwrap();
        cfg.launch_mode = crate::config::LAUNCH_MODE_DAEMON.to_string();
    }
    shared.save_config();
    reload_config(shared);
}

/// Stop the engine, delegating to the daemon when called from a dialog child
/// (command-mode group lives in the tray process). Returns the original
/// `(ok, err)` result.
pub fn stop_backend_result_current(shared: &Shared) -> Result<(), String> {
    if crate::ipc::is_child() {
        if let Some(r) = crate::ipc::request_stop_engine() {
            return r;
        }
    }
    stop_backend_result(shared)
}

/// Start the engine; child dialogs delegate to the daemon so the spawned
/// process group stays owned and visible to the tray loop.
pub fn start_backend_current(shared: &Shared) -> Result<(), String> {
    if crate::ipc::is_child() {
        if let Some(r) = crate::ipc::request_start_engine() {
            return r;
        }
    }
    start_backend(shared)
}

/// Stop the engine: daemon mode stops the service, command mode terminates the
/// tracked process group. Best effort (mirrors the original's `_stop_backend`).
pub fn stop_backend(shared: &Shared) {
    let _ = stop_backend_result(shared);
}

/// Like [`stop_backend`] but reports the failure (the benchmark stop prompt
/// shows the error), mirroring the original's `_stop_backend` `(ok, err)`.
pub fn stop_backend_result(shared: &Shared) -> Result<(), String> {
    let cfg = shared.config();
    // Original `_stop_backend`: clears the engine-start spin and model spin.
    shared.engine_starting.store(false, Ordering::SeqCst);
    if let Ok(mut busy) = shared.model_busy.lock() {
        busy.clear();
    }
    if crate::ipc::is_child() {
        crate::ipc::send(&crate::ipc::Msg::StopBusy);
    }
    if cfg.launch_mode_is_daemon() {
        let svc = crate::service::resolved_service_name(&cfg);
        let res = crate::service::stop_daemon(&shared.sudo, &svc);
        if res.is_ok() {
            crate::ipc::send(&crate::ipc::Msg::ConfigChanged);
        }
        res
    } else {
        let gid = shared.cmd_group.lock().unwrap().take().or(shared
            .engine_group
            .lock()
            .unwrap()
            .take());
        crate::service::stop_command(&cfg, gid)
    }
}

/// Start the engine: daemon mode starts the service (on Unix that needs a
/// cached sudo password), command mode spawns the launch command. Returns
/// whether the start was dispatched. Mirrors the original's `_start_backend`.
pub fn start_backend(shared: &Shared) -> Result<(), String> {
    let cfg = shared.config();
    let result = if cfg.launch_mode_is_daemon() {
        if crate::service::daemon_requires_password() && shared.sudo.password().is_empty() {
            return Err("sudo password required".to_string());
        }
        #[cfg(windows)]
        if let Err(e) = crate::service::ensure_windows_service(&cfg) {
            crate::util::warn(&format!("start failed: {e}"));
            return Err(e);
        }
        let svc = crate::service::resolved_service_name(&cfg);
        match crate::service::start_daemon(&shared.sudo, &svc) {
            Ok(()) => Ok(()),
            Err(e) => {
                crate::util::warn(&format!("start failed: {e}"));
                Err(e)
            }
        }
    } else {
        let log_path = crate::service::command_log_path(&cfg);
        let log_offset = std::fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);
        // Capture whether the API port was already taken before we spawn, so
        // the failure watcher does not mistake another program's listener for
        // our engine coming up (port conflict remediation must fire).
        let port = start_remedy::engine_port(&shared);
        let port_busy_at_start = !crate::startfail::port_free(port);
        // Go StartServer parity: a port already taken by another program is
        // refused before spawning, and the prompt offers the next free port
        // right away (no doomed child process / no bind-error log dependency).
        if port_busy_at_start && !cfg!(test) {
            shared
                .engine_starting
                .store(false, std::sync::atomic::Ordering::SeqCst);
            start_remedy::offer_port_busy_start(shared.clone(), port);
            return Ok(());
        }
        match crate::service::start_command(&cfg) {
            Ok(proc) => {
                let gid = proc.group_id();
                let pid = proc.pid();
                *shared.cmd_group.lock().unwrap() = Some(gid);
                if crate::ipc::is_child() {
                    *shared.engine_group.lock().unwrap() = Some(gid);
                    crate::ipc::send(&crate::ipc::Msg::EngineGroup(gid));
                }
                // Watch the just-started process for an early exit and offer
                // an actionable remedy (next free port / less memory / error).
                // Skipped in the test binary so unit tests never open prompt
                // windows or spawn background threads that outlive the test.
                if !cfg!(test) {
                    start_remedy::spawn_start_watch(
                        shared.clone(),
                        pid,
                        gid,
                        log_offset,
                        port,
                        port_busy_at_start,
                    );
                }
                Ok(())
            }
            Err(e) => {
                crate::util::warn(&format!("start failed: {e}"));
                Err(e)
            }
        }
    };
    if result.is_ok() {
        // Original `_begin_engine_spin`: rotate the tray icon for up to 60 s or
        // until the engine becomes active.
        shared.engine_starting.store(true, Ordering::SeqCst);
    }
    result
}

// --- single-event-loop dialog registry --------------------------------------

/// Identifies a dialog for the host's viewport registry (see [`crate::ui::host`]).
/// Dialogs that need arguments receive them at construction; `geo_key` is the
/// `window_sizes` config key (the same names the old thread-per-dialog
/// `spawn_window` path used, so saved geometry keeps working).
#[derive(Debug, Clone)]
pub enum DialogKind {
    About,
    Settings,
    Logs,
    Models,
    EngineVersion,
    EngineConfig,
    TorrentSearch(Option<String>),
    TorrentShare,
    Bench(String, PathBuf),
    ModelParams(PathBuf),
    /// Unified modal dialog family (user request 22.12.2026): questions,
    /// message boxes, choices, integer/text input and the sudo password
    /// prompt all live here. In-process dialogs deliver the answer over
    /// `tx`; controller-spawned processes use `id` + IPC, or the reply file
    /// (`reply`) for dialog children.
    Prompt {
        id: u64,
        spec: PromptSpec,
        tx: std::sync::mpsc::Sender<PromptAnswer>,
        reply: Option<PathBuf>,
    },
    /// File/folder picker (the original's QFileDialog rows): `dir` selects a
    /// folder, otherwise a file; the chosen path goes through the channel.
    FilePicker {
        dir: bool,
        title: String,
        initial: String,
        tx: std::sync::mpsc::Sender<String>,
    },
    /// Modal progress dialog for model torrent creation (original
    /// `QProgressDialog`); progress travels through a file queue so the
    /// dialog can run as its own child process (blank modal title-bar icon).
    TorrentCreate {
        queue: PathBuf,
        cancel: PathBuf,
    },
    SetupWizard,
}

impl DialogKind {
    /// `window_sizes` config key.
    pub fn geo_key(&self) -> &'static str {
        match self {
            DialogKind::About => "About basalt-manager",
            DialogKind::Settings => "Settings",
            DialogKind::Logs => "log",
            DialogKind::Models => "models",
            // Geometry keys match the Python original's `window_sizes` keys so
            // both copies share one remembered geometry.
            DialogKind::EngineVersion => "engine_version",
            DialogKind::EngineConfig => "engine_config",
            DialogKind::TorrentSearch(_) => "torrent_search",
            DialogKind::TorrentShare => "Torrent distribution",
            DialogKind::Bench(..) => "Benchmark",
            DialogKind::ModelParams(_) => "Launch parameters",
            DialogKind::Prompt { .. } => "Prompt",
            DialogKind::FilePicker { .. } => "File Picker",
            DialogKind::TorrentCreate { .. } => "torrent_create",
            DialogKind::SetupWizard => "Basalt Manager Setup",
        }
    }

    /// Default viewport size [w, h].
    pub fn default_size(&self) -> [f32; 2] {
        match self {
            DialogKind::About => [420.0, 360.0],
            DialogKind::Settings => [600.0, 660.0],
            DialogKind::Logs => [760.0, 460.0],
            DialogKind::Models => [940.0, 580.0],
            DialogKind::EngineVersion => [560.0, 420.0],
            DialogKind::EngineConfig => [860.0, 620.0],
            DialogKind::TorrentSearch(_) => [900.0, 540.0],
            DialogKind::TorrentShare => [1200.0, 720.0],
            DialogKind::Bench(..) => [760.0, 620.0],
            DialogKind::ModelParams(_) => [480.0, 580.0],
            // Password prompts are a `PromptSpec::Password` variant with the
            // fixed polkit-style geometry (576×160).
            DialogKind::Prompt { spec, .. } => spec.desired_size(),
            DialogKind::FilePicker { .. } => [560.0, 480.0],
            // Modal progress dialog: content-fit height measured headlessly
            // through the shared uniform modal frame (user request
            // 29.12.2026).
            DialogKind::TorrentCreate { .. } => torrent_create::desired_size(),
            DialogKind::SetupWizard => [620.0, 640.0],
        }
    }

    /// Modal dialogs (user request 22.12.2026): never part of the
    /// `window_sizes` geometry memory, fixed min=max size, keep-above, and —
    /// per user request 23.12.2026 — NO icon in the title bar (the round
    /// question/key icons live in the dialog BODY only).
    pub fn is_modal_dialog(&self) -> bool {
        matches!(
            self,
            DialogKind::Prompt { .. } | DialogKind::TorrentCreate { .. }
        )
    }

    /// Fixed inner size for modal dialogs: sent as BOTH min and max at window
    /// creation so the compositor cannot resize or restore a stale size
    /// (winit Wayland maps these to xdg_toplevel set_min/max_size).
    pub fn fixed_inner_size(&self) -> Option<[f32; 2]> {
        if self.is_modal_dialog() {
            Some(self.default_size())
        } else {
            None
        }
    }

    /// Minimum viewport size for dialogs with an original `setMinimumSize`
    /// (Benchmark: 760×560).
    pub fn min_size(&self) -> Option<[f32; 2]> {
        match self {
            DialogKind::Bench(..) => Some([760.0, 560.0]),
            DialogKind::TorrentShare => Some([980.0, 600.0]),
            _ => None,
        }
    }

    /// Whether the viewport may be resized. Modal dialogs stay fixed-size:
    /// min=max size hints hold the content-fit geometry against compositor
    /// restores (observed 560x112 → 420x150 without them), and the decoration
    /// drops the maximize button.
    pub fn resizable(&self) -> bool {
        !matches!(
            self,
            DialogKind::About
                | DialogKind::Settings
                | DialogKind::SetupWizard
                | DialogKind::Prompt { .. }
                | DialogKind::TorrentCreate { .. }
        )
    }

    /// Whether the window size is remembered in `window_sizes` on close — the
    /// original's `_save_window_size`/`_save_window_geometry` set: models, log,
    /// engine_config, torrent_search (plus the monitor window). Deliberate
    /// deviation (user request 22.12.2026): `engine_version` stays out of the
    /// memory — a stale saved size once opened the dialog squashed instead of
    /// at its designed size, and the user asked for no geometry/position
    /// memory for it.
    pub fn persists_geometry(&self) -> bool {
        matches!(
            self,
            DialogKind::Logs
                | DialogKind::Models
                | DialogKind::EngineConfig
                | DialogKind::TorrentSearch(_)
        )
    }

    /// Window title with parity to the original's `_reg_title` strings
    /// (translated; re-evaluated per pass so a language change applies).
    pub fn title(&self, cfg: &Config) -> String {
        let service = if cfg.service.trim().is_empty() {
            crate::paths::DEFAULT_SERVICE
        } else {
            cfg.service.trim()
        };
        match self {
            DialogKind::About => {
                crate::i18n::tr_f("About {app}", &[("app", crate::paths::APP_NAME)])
            }
            DialogKind::Settings => {
                crate::i18n::tr_f("Settings — {service}", &[("service", service)])
            }
            DialogKind::Logs => crate::i18n::tr_f("{service} Service Log", &[("service", service)]),
            // The Models window carries no caption (user request): winit sets
            // an empty window title; the in-window directory heading is gone too.
            DialogKind::Models => {
                let _ = cfg;
                String::new()
            }
            DialogKind::EngineVersion => crate::i18n::tr("Engine Version"),
            DialogKind::EngineConfig => crate::i18n::tr_f(
                "Engine config — {path}",
                &[("path", cfg.basalt_config.trim())],
            ),
            DialogKind::TorrentSearch(_) => crate::i18n::tr("Torrent Search"),
            DialogKind::TorrentShare => crate::i18n::tr("Torrent distribution"),
            DialogKind::TorrentCreate { .. } => crate::i18n::tr("Create torrent…"),
            DialogKind::Bench(name, _) => crate::i18n::tr_f(
                "Benchmark · {model}",
                &[(
                    "model",
                    if name.is_empty() {
                        "—"
                    } else {
                        name.as_str()
                    },
                )],
            ),
            DialogKind::ModelParams(path) => crate::i18n::tr_f(
                "Launch parameters — {name}",
                &[(
                    "name",
                    &path
                        .file_stem()
                        .map(|s| s.to_string_lossy())
                        .unwrap_or_default()
                        .to_string(),
                )],
            ),
            DialogKind::Prompt { spec, .. } => spec.title().to_string(),
            DialogKind::FilePicker { .. } => "File Picker".to_string(),
            DialogKind::SetupWizard => self.geo_key().to_string(),
        }
    }

    /// Unique viewport id (kind + arguments), so e.g. two parameter dialogs
    /// for different models coexist.
    pub fn viewport_id(&self) -> egui::ViewportId {
        let key = match self {
            DialogKind::Bench(name, path) => {
                format!("Benchmark|{name}|{}", path.to_string_lossy())
            }
            DialogKind::ModelParams(path) => {
                format!("Launch parameters|{}", path.to_string_lossy())
            }
            DialogKind::TorrentSearch(prefill) => {
                format!("Torrent Search|{}", prefill.as_deref().unwrap_or(""))
            }
            DialogKind::FilePicker { dir, initial, .. } => {
                format!("File Picker|{dir}|{initial}")
            }
            DialogKind::Prompt { id, .. } => format!("Prompt|{id}"),
            other => other.geo_key().to_string(),
        };
        egui::ViewportId::from_hash_of(key)
    }

    /// Stable single-instance key: one live window per dialog kind, ignoring
    /// arguments (prefill, model path, picker title/initial). Prompts are
    /// per-id so consecutive modal prompts never collide.
    pub fn instance_key(&self) -> String {
        match self {
            DialogKind::Prompt { id, .. } => format!("Prompt|{id}"),
            other => other.geo_key().to_string(),
        }
    }

    /// Dialogs whose answer travels back through an in-process channel (the
    /// opener's `tx`). A dialog child must open these as nested viewports of
    /// its own process: routing them to the tray daemon would orphan the
    /// channel (the answer arrives over IPC, which the daemon has no waiter
    /// for — the waiting thread would never be woken).
    pub fn is_channel_backed_dialog(&self) -> bool {
        matches!(
            self,
            DialogKind::FilePicker { .. } | DialogKind::Prompt { .. }
        )
    }

    /// Serializable kind for a dialog child process (`None` for the picker,
    /// which returns through an in-process channel only).
    pub fn to_spawn_kind(&self) -> Option<SpawnKind> {
        Some(match self {
            DialogKind::About => SpawnKind::About,
            DialogKind::Settings => SpawnKind::Settings,
            DialogKind::Logs => SpawnKind::Logs,
            DialogKind::Models => SpawnKind::Models,
            DialogKind::EngineVersion => SpawnKind::EngineVersion,
            DialogKind::EngineConfig => SpawnKind::EngineConfig,
            DialogKind::TorrentSearch(p) => SpawnKind::TorrentSearch(p.clone()),
            DialogKind::TorrentShare => SpawnKind::TorrentShare,
            DialogKind::Bench(n, p) => SpawnKind::Bench(n.clone(), p.clone()),
            DialogKind::ModelParams(p) => SpawnKind::ModelParams(p.clone()),
            DialogKind::SetupWizard => SpawnKind::SetupWizard,
            DialogKind::Prompt {
                id, spec, reply, ..
            } => SpawnKind::Prompt {
                id: *id,
                spec: spec.clone(),
                reply: reply.clone(),
            },
            DialogKind::FilePicker { .. } => return None,
            DialogKind::TorrentCreate { queue, cancel } => SpawnKind::TorrentCreate {
                queue: queue.clone(),
                cancel: cancel.clone(),
            },
        })
    }
}

/// Callback the host installs so dialogs (and the tray/menu layer) can open
/// dialog viewports through [`Context::open_dialog`].
pub type DialogOpener = Arc<dyn DialogOpenerImpl>;

/// Dialog kinds that can run as a child process (tray mode has no window of
/// its own; every dialog is a separate process so no invisible root window
/// ever maps and no taskbar entry appears while no dialog is open).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum SpawnKind {
    About,
    Settings,
    Logs,
    Models,
    EngineVersion,
    EngineConfig,
    TorrentSearch(Option<String>),
    TorrentShare,
    Bench(String, PathBuf),
    ModelParams(PathBuf),
    SetupWizard,
    Prompt {
        id: u64,
        spec: PromptSpec,
        reply: Option<PathBuf>,
    },
    /// Modal torrent-creation progress dialog (file-based handle).
    TorrentCreate {
        queue: PathBuf,
        cancel: PathBuf,
    },
}

impl SpawnKind {
    pub fn to_dialog_kind(&self) -> DialogKind {
        match self {
            SpawnKind::About => DialogKind::About,
            SpawnKind::Settings => DialogKind::Settings,
            SpawnKind::Logs => DialogKind::Logs,
            SpawnKind::Models => DialogKind::Models,
            SpawnKind::EngineVersion => DialogKind::EngineVersion,
            SpawnKind::EngineConfig => DialogKind::EngineConfig,
            SpawnKind::TorrentSearch(p) => DialogKind::TorrentSearch(p.clone()),
            SpawnKind::TorrentShare => DialogKind::TorrentShare,
            SpawnKind::TorrentCreate { queue, cancel } => DialogKind::TorrentCreate {
                queue: queue.clone(),
                cancel: cancel.clone(),
            },
            SpawnKind::Bench(n, p) => DialogKind::Bench(n.clone(), p.clone()),
            SpawnKind::ModelParams(p) => DialogKind::ModelParams(p.clone()),
            SpawnKind::SetupWizard => DialogKind::SetupWizard,
            SpawnKind::Prompt { id, spec, reply } => DialogKind::Prompt {
                id: *id,
                spec: spec.clone(),
                tx: std::sync::mpsc::channel().0,
                reply: reply.clone(),
            },
        }
    }
}

pub trait DialogOpenerImpl: Fn(DialogKind) + Send + Sync {}
impl<F: Fn(DialogKind) + Send + Sync> DialogOpenerImpl for F {}

/// Spawn a modal dialog as its own root-window process even when an
/// in-process host (window mode / a dialog child) is available: nested egui
/// viewports cannot attach the blank toplevel icon, so the compositor showed
/// the generic `wayland` glyph in their title bars. Prompt answers travel
/// through a reply file bridged back into the caller's channel; the torrent
/// creation progress dialog already uses its file queue/cancel pair.
pub fn spawn_modal_child(shared: &Shared, kind: DialogKind) -> bool {
    match kind {
        DialogKind::Prompt {
            id,
            spec,
            tx,
            reply,
            ..
        } => {
            let path = reply.unwrap_or_else(|| prompt::reply_file_path(id));
            let _ = std::fs::remove_file(&path);
            let (dummy_tx, _dummy_rx) = std::sync::mpsc::channel();
            let child = spawn_dialog(&DialogKind::Prompt {
                id,
                spec: spec.clone(),
                tx: dummy_tx,
                reply: Some(path.clone()),
            });
            let Some(mut child) = child else {
                let _ = tx.send(spec.cancel_answer());
                return false;
            };
            let shared_for_bridge = shared.clone();
            std::thread::spawn(move || {
                let answer = prompt::wait_reply_file(&path, std::time::Duration::from_secs(300))
                    .unwrap_or_else(|| spec.cancel_answer());
                // The password prompt process verified the password and saved
                // it encrypted to the shared config; mirror it into THIS
                // process's sudo cache and reload the freshly saved config.
                if matches!(answer, PromptAnswer::Bool(true))
                    && matches!(spec, prompt::PromptSpec::Password { .. })
                {
                    adopt_saved_sudo_password(&shared_for_bridge);
                }
                let _ = tx.send(answer);
                let _ = child.wait();
            });
            true
        }
        DialogKind::TorrentCreate { queue, cancel } => {
            spawn_dialog(&DialogKind::TorrentCreate { queue, cancel }).is_some()
        }
        other => {
            // Only modal kinds are routed here; anything else falls back to a
            // normal child spawn.
            spawn_dialog(&other).is_some()
        }
    }
}

/// Adopt the sudo password saved encrypted by a verified password prompt
/// child: decrypt it from the shared config into this process's sudo cache
/// and reload the freshly saved config. A prompt child is a separate process,
/// so the caller's `Shared::sudo` cache would otherwise stay empty after the
/// user typed the correct password.
pub fn adopt_saved_sudo_password(shared: &Shared) {
    let cfg = crate::config::Config::load();
    let pw = crate::sudo::initial_sudo_password(&cfg, "");
    if !pw.is_empty() {
        shared.sudo.set_password(&pw);
    }
    reload_config(shared);
    shared
        .cfg_generation
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// Spawn a dialog child process (hex-encoded JSON kind + child env marker).
pub fn spawn_dialog(kind: &DialogKind) -> Option<std::process::Child> {
    // The file picker returns through a channel: in-process hosts only.
    let Some(spawn) = kind.to_spawn_kind() else {
        return None;
    };
    let Ok(exe) = std::env::current_exe() else {
        return None;
    };
    let Ok(json) = serde_json::to_string(&spawn) else {
        return None;
    };
    let arg = hex::encode(json.as_bytes());
    let parent_pid = std::process::id();
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--dialog")
        .arg(arg)
        .env("BASALT_MANAGER_CHILD", "1")
        .env("BASALT_MANAGER_PARENT_PID", parent_pid.to_string());
    // Until the child installs its SIGUSR1 handler, the signal must be
    // ignored rather than taking the default terminate action (a duplicate
    // invocation racing startup would otherwise kill the child).
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::signal(libc::SIGUSR1, libc::SIG_IGN);
                libc::signal(libc::SIGUSR2, libc::SIG_IGN);
                Ok(())
            });
        }
    }
    match cmd.spawn() {
        Ok(c) => Some(c),
        Err(e) => {
            crate::util::warn(&format!("dialog spawn: {e}"));
            None
        }
    }
}

/// Decode a `--dialog` argument (hex JSON) into a spawn kind.
pub fn decode_dialog_kind(arg: &str) -> Option<SpawnKind> {
    let bytes = hex::decode(arg.trim()).ok()?;
    serde_json::from_slice::<SpawnKind>(&bytes).ok()
}

/// Process-wide headless measurement context (user request 22.12.2026:
/// memory efficiency). About/Settings/Wizard measure their content-fit size
/// before the real window exists; creating a fresh `egui::Context` per dialog
/// rebuilt the whole font system (atlas rasterisation + galley cache) every
/// time. One shared context builds the atlas once per process and is reused
/// by every measuring dialog.
pub fn measure_context() -> &'static egui::Context {
    static MEASURE_CTX: std::sync::OnceLock<egui::Context> = std::sync::OnceLock::new();
    MEASURE_CTX.get_or_init(|| {
        let ctx = egui::Context::default();
        // Warm the proportional atlas once so every measuring dialog starts
        // from the same font state.
        let _ = ctx.fonts_mut(|f| {
            f.layout_no_wrap(
                "warm".to_owned(),
                egui::FontId::proportional(14.0),
                egui::Color32::WHITE,
            )
        });
        ctx
    })
}

/// Serialises headless measurement passes: the shared [`measure_context`]
/// egui `Context` is not safe for concurrent `run_ui` borrows (parallel
/// threads measuring two dialogs at once panicked with "root Ui already
/// borrowed"). The real app measures on the UI thread only; this guard keeps
/// the test suite and any future multi-threaded caller correct.
pub fn measure_guard() -> std::sync::MutexGuard<'static, ()> {
    static MEASURE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    MEASURE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Serialises tests that mutate the global i18n language or assert
/// translated strings: the i18n state is process-global, so a test that
/// switches the language races with parallel tests asserting the
/// default-language text (observed 26.12.2026: the language-switch
/// tooltip test failed the SSE/relevance tests mid-switch).
pub fn lang_test_guard() -> std::sync::MutexGuard<'static, ()> {
    static LANG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LANG_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Button with a rasterised monochrome glyph before the text (the original's
/// buttons carry icons). `text` may be empty for an icon-only button.
pub fn glyph_button(
    _shared: &Shared,
    ui: &mut egui::Ui,
    kind: &str,
    text: impl AsRef<str>,
    enabled: bool,
) -> egui::Response {
    // Original `_mono_menu_color`: system palette lightness (our visuals are
    // system-theme driven), not the icon_theme setting.
    let dark_bg = ui.visuals().dark_mode;
    // Cached rasterisation + cached GPU texture: the glyph image depends only
    // on (kind, theme lightness), so neither is rebuilt per frame.
    let rgba = crate::icon::cached_mono_menu_icon(kind, 16, dark_bg);
    let img = egui::ColorImage::from_rgba_unmultiplied([16, 16], &rgba);
    let tex = ui.ctx().load_texture_cached(
        format!("glyph_{kind}"),
        egui::Id::unique(("glyph", kind, dark_bg)),
        img,
        egui::TextureOptions::LINEAR,
    );
    ui.add_enabled(
        enabled,
        egui::Button::image_and_text(
            egui::Image::from_texture(&tex).max_size(egui::vec2(16.0, 16.0)),
            text.as_ref(),
        )
        .min_size(egui::vec2(0.0, widgets::CTRL_H)),
    )
}

/// Escape closes the dialog (parity with Qt's QDialog `reject`).
pub fn esc_pressed(ui: &egui::Ui) -> bool {
    ui.input(|i| i.key_pressed(egui::Key::Escape))
}

/// Minimum window size worth persisting (mirrors the original's 200×150).
pub const MIN_GEO_W: u32 = 200;
pub const MIN_GEO_H: u32 = 150;

/// Whether a fixed-content-size dialog (Settings / wizard) must re-send its
/// measured inner size. The compositor may restore a stale remembered size
/// right after mapping (KWin's remember-window-position script), so comparing
/// only the previously requested height is not enough: the current viewport
/// size must match the content-fit width and height too. `last_h == 0` is the
/// initial headless measure pass and must not emit a viewport command.
pub(crate) fn fixed_size_refit_needed(
    desired_w: f32,
    desired_h: f32,
    last_h: f32,
    actual_w: f32,
    actual_h: f32,
) -> bool {
    if last_h <= 0.0 {
        return false;
    }
    (desired_h - last_h).abs() > 0.5
        || (actual_w - desired_w).abs() > 0.5
        || (actual_h - desired_h).abs() > 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shared Overview/Engine model action posts the named model to
    /// `/v1/load` and `/v1/unload`.
    #[test]
    fn post_model_action_sends_load_and_unload_json() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                    .unwrap();
                let mut raw: Vec<u8> = Vec::new();
                let mut tmp = [0u8; 1024];
                let mut body_len = 0usize;
                let mut head_end = None;
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&tmp[..n]);
                    if head_end.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            head_end = Some(pos + 4);
                            let head = String::from_utf8_lossy(&raw[..pos]);
                            for line in head.lines() {
                                let l = line.to_ascii_lowercase();
                                if let Some(v) = l.strip_prefix("content-length:") {
                                    body_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                    if let Some(h) = head_end {
                        if raw.len() >= h + body_len {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&raw).to_string();
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                );
                let _ = tx.send(text);
            }
        });
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut cfg = Config::default();
        cfg.monitor_url = format!("http://127.0.0.1:{port}");
        // `--port` in the launch argv drives resolve_monitor_url without
        // touching the real ~/.basalt config.
        cfg.launch_mode = crate::config::LAUNCH_MODE_COMMAND.to_string();
        cfg.launch_command = format!("basalt serve --port {port}");
        let shared = new_context(cfg, Sudo::new(""), rt.handle().clone());
        post_model_action(&shared, "Qwen", "load");
        post_model_action(&shared, "Qwen", "unload");
        let a = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        let b = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        server.join().unwrap();
        let reqs = [a, b];
        assert!(reqs.iter().any(|r| r.starts_with("POST /v1/load ")), "{reqs:?}");
        assert!(reqs.iter().any(|r| r.starts_with("POST /v1/unload ")), "{reqs:?}");
        assert!(reqs.iter().all(|r| r.contains(r#"{"model":"Qwen"}"#)), "{reqs:?}");
    }

    #[test]
    fn prompt_spawn_kind_roundtrip_and_literal_decode() {
        let kind = SpawnKind::Prompt {
            id: 1,
            spec: PromptSpec::Question {
                title: "t".to_string(),
                text: "x".to_string(),
                default_yes: true,
            },
            reply: None,
        };
        let json = serde_json::to_string(&kind).unwrap();
        let decoded = decode_dialog_kind(&hex::encode(json.as_bytes()))
            .unwrap_or_else(|| panic!("roundtrip decode failed for {json}"));
        match decoded {
            SpawnKind::Prompt { id, reply, .. } => {
                assert_eq!(id, 1);
                assert!(reply.is_none());
            }
            _ => panic!("wrong kind decoded"),
        }
        // The literal shape accepted on the command line (--dialog hex).
        let lit = r#"{"Prompt":{"id":1,"spec":{"Question":{"title":"Remove torrent","text":"Remove torrent from the list?","default_yes":true}},"reply":null}}"#;
        assert!(
            decode_dialog_kind(&hex::encode(lit.as_bytes())).is_some(),
            "literal decode failed: {lit}"
        );
    }

    #[test]
    fn seeding_registry_flags_are_consistent_lifecycle() {
        use crate::torrent::seeder::apply_seeding_flags;
        // Start: seeding on, stopped flags off, stale error cleared.
        let mut entry = serde_json::Map::new();
        entry.insert("error".to_string(), serde_json::json!("old failure"));
        entry.insert("files".to_string(), serde_json::json!(["m.basalt"]));
        apply_seeding_flags(&mut entry, true, false, false, None);
        assert_eq!(entry["seeding"], serde_json::json!(true));
        assert_eq!(entry["paused"], serde_json::json!(false));
        assert_eq!(entry["downloading"], serde_json::json!(false));
        assert!(
            entry.get("error").is_none(),
            "error must be cleared on start"
        );
        // Merge keeps unrelated fields (the full-replacement bug dropped them).
        assert_eq!(entry["files"], serde_json::json!(["m.basalt"]));
        // Stop: stopped state, no error.
        apply_seeding_flags(&mut entry, false, true, false, None);
        assert_eq!(entry["seeding"], serde_json::json!(false));
        assert_eq!(entry["paused"], serde_json::json!(true));
        assert_eq!(entry["downloading"], serde_json::json!(false));
        assert!(entry.get("error").is_none());
        // Failure: stopped + error recorded.
        apply_seeding_flags(&mut entry, false, true, false, Some("disk full"));
        assert_eq!(entry["error"], serde_json::json!("disk full"));
    }

    #[test]
    fn fixed_size_refit_reasserts_compositor_restored_stale_size() {
        // Headless measure pass: never emit a command.
        assert!(!fixed_size_refit_needed(520.0, 804.0, 0.0, 520.0, 3000.0));
        // Compositor restored a stale 523.2×652.8 over the requested size.
        assert!(fixed_size_refit_needed(520.0, 804.0, 804.0, 523.2, 652.8));
        // Stale remembered height only.
        assert!(fixed_size_refit_needed(520.0, 804.0, 804.0, 520.0, 720.0));
        // Steady state: content-fit size applied.
        assert!(!fixed_size_refit_needed(520.0, 804.0, 804.0, 520.0, 804.0));
        assert!(!fixed_size_refit_needed(520.0, 804.0, 804.0, 519.9, 804.3));
        // Content height changed after language/state update.
        assert!(fixed_size_refit_needed(620.0, 539.0, 572.0, 620.0, 572.0));
    }

    #[test]
    fn transfer_details_lines_and_engine_menu_text_follow_original() {
        // Asserts translated menu/transfer strings against the GLOBAL
        // language; serialize with the language-mutating tests.
        let _lang = crate::ui::lang_test_guard();
        let jobs = vec![
            ("a.basalt".to_string(), "42%".to_string()),
            ("b.basalt".to_string(), String::new()),
        ];
        assert_eq!(format_transfer_lines(&jobs), "a.basalt — 42%\nb.basalt");
        let many: Vec<(String, String)> =
            (0..7).map(|i| (format!("m{i}"), format!("{i}%"))).collect();
        let text = format_transfer_lines(&many);
        assert_eq!(text.lines().count(), 6);
        assert!(text.ends_with("… +2"));
        assert_eq!(format_transfer_lines(&[]), "");

        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = new_context(Config::default(), Sudo::new(""), rt.handle().clone());
        assert_eq!(engine_menu_text(&shared), crate::i18n::tr("Engine…"));
        *shared.engine_version.lock().unwrap() = "1.4.0".into();
        assert_eq!(engine_menu_text(&shared), "Engine (1.4.0)…");
        shared.installs.store(1, Ordering::SeqCst);
        shared.install_pct.store(35, Ordering::SeqCst);
        assert_eq!(engine_menu_text(&shared), "Installing engine… 35%");
        shared.transfers.store(1, Ordering::SeqCst);
        set_transfer_details(&shared, jobs);
        let tip = tray_tooltip(&shared, false);
        assert!(tip.contains("Downloading model"));
        assert!(tip.contains("a.basalt — 42%"));
        shared.transfers.store(0, Ordering::SeqCst);
        shared.installs.store(0, Ordering::SeqCst);
        // Disabled checks tooltip order: active vs starting.
        shared.engine_starting.store(true, Ordering::SeqCst);
        assert!(tray_tooltip(&shared, true).contains("starting engine"));
    }

    /// The tray tooltip follows a language switch (user hit 26.12.2026:
    /// tooltips lingered in the previous language after a settings save —
    /// the daemon now forces a poll + tooltip push on ConfigChanged and
    /// clears the cached tooltip on language change; see host.rs).
    /// Holds [`lang_test_guard`]: the switch mutates process-global i18n.
    #[test]
    fn tray_tooltip_follows_language_switch() {
        let _lang = crate::ui::lang_test_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = new_context(Config::default(), Sudo::new(""), rt.handle().clone());
        // The plain active/inactive caption is gone (25.12.2026): drive the
        // translated "starting engine" status line so both languages emit
        // text instead of an empty tooltip.
        shared.engine_starting.store(true, Ordering::SeqCst);
        let orig = crate::i18n::current_lang();
        crate::i18n::set_language("ru", None);
        let tip_ru = tray_tooltip(&shared, false);
        crate::i18n::set_language("pl", None);
        let tip_pl = tray_tooltip(&shared, false);
        crate::i18n::set_language(&orig, None);
        // Assert only AFTER the restore: a failure must never leave the
        // language switched for the rest of the suite.
        assert!(
            tip_ru != tip_pl && !tip_ru.is_empty(),
            "tooltip must differ across languages: {tip_ru:?} vs {tip_pl:?}"
        );
        // Translated lines, not raw English keys.
        assert!(
            !tip_ru.contains("starting engine"),
            "ru tooltip must be translated: {tip_ru}"
        );
        assert!(
            !tip_pl.contains("starting engine"),
            "pl tooltip must be translated: {tip_pl}"
        );
    }

    #[test]
    fn tray_tooltip_shows_sse_activity_phase_and_speed() {
        // Asserts default-language strings: serialized against the
        // language-switch test via the shared i18n lock.
        let _lang = crate::ui::lang_test_guard();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = new_context(Config::default(), Sudo::new(""), rt.handle().clone());
        shared
            .loaded_models
            .lock()
            .unwrap()
            .push("Qwen3.8-iq3".to_string());
        *shared.engine_activity.lock().unwrap() = Some(crate::engine_activity::EngineActivity {
            model: "Qwen4-35B-A3B".into(),
            state: "generating".into(),
            phase: "decode".into(),
            tokens_per_s: 57.4,
            ..Default::default()
        });
        let tip = tray_tooltip(&shared, true);
        assert!(tip.contains("57"), "tooltip misses SSE speed line: {tip}");
        // The loaded-model line was removed (25.12.2026): the loaded list must
        // NOT duplicate the running model in the tooltip.
        assert!(
            !tip.contains("Loaded model") && !tip.contains("Qwen3.8-iq3"),
            "tooltip must drop the loaded-model line: {tip}"
        );
        assert!(
            tip.contains("Qwen4-35B-A3B") && tip.contains("Model in memory"),
            "tooltip misses the model-in-memory line from engine.model: {tip}"
        );
        // Line order: running model, then live activity.
        let running_pos = tip.find("Qwen4-35B-A3B").expect("running line");
        let speed_pos = tip.find("57").expect("speed line");
        assert!(
            running_pos < speed_pos,
            "running line must precede activity: {tip}"
        );
        *shared.engine_activity.lock().unwrap() = Some(crate::engine_activity::EngineActivity {
            model: "Qwen4-35B-A3B".into(),
            state: "reading".into(),
            phase: "reading".into(),
            prompt_tokens: 12345,
            ..Default::default()
        });
        let tip = tray_tooltip(&shared, true);
        assert!(
            tip.contains("12345"),
            "tooltip misses SSE reading line: {tip}"
        );
        *shared.engine_activity.lock().unwrap() = Some(crate::engine_activity::EngineActivity {
            state: "idle".into(),
            ..Default::default()
        });
        let idle = tray_tooltip(&shared, true);
        assert!(!idle.contains("57") && !idle.contains("12345"));
        // Empty SSE model falls back to the loaded model (single line, no dup):
        // with a loaded model present the running line shows the loaded one.
        *shared.engine_activity.lock().unwrap() = Some(crate::engine_activity::EngineActivity {
            state: "idle".into(),
            model: "  ".into(),
            ..Default::default()
        });
        let fb = tray_tooltip(&shared, true);
        assert!(
            fb.contains("Qwen3.8-iq3") && fb.contains("Model in memory"),
            "empty SSE model must fall back to the loaded model: {fb}"
        );
        assert!(
            !fb.contains("Loaded model"),
            "fallback must not reintroduce a separate loaded line: {fb}"
        );
        // With neither an SSE model nor a loaded model there is no model line.
        shared.loaded_models.lock().unwrap().clear();
        let none = tray_tooltip(&shared, true);
        assert!(
            !none.contains("Running model"),
            "no model line when empty: {none}"
        );
        // Activity and running model are not shown while the engine is inactive.
        *shared.engine_activity.lock().unwrap() = Some(crate::engine_activity::EngineActivity {
            model: "Qwen4-35B-A3B".into(),
            state: "generating".into(),
            tokens_per_s: 57.4,
            ..Default::default()
        });
        let inactive = tray_tooltip(&shared, false);
        assert!(!inactive.contains("57"));
        assert!(!inactive.contains("Qwen4-35B-A3B") && !inactive.contains("Running model"));
    }

    #[test]
    fn measure_context_is_shared_process_wide() {
        // About/Settings/Wizard all measure through one shared context: the
        // font atlas is built once per process instead of per dialog (user
        // request 22.12.2026: memory efficiency).
        let a = measure_context() as *const egui::Context;
        let b = measure_context() as *const egui::Context;
        assert_eq!(a, b, "measure contexts differ");
    }

    #[test]
    fn accent_comes_from_system_palette_with_violet_fallback() {
        // The accent is read from the system palette (Qt Highlight parity),
        // not hardcoded; themed visuals must use it for the selection fill.
        let sys = [0x4C, 0x50, 0x89];
        assert_eq!(
            resolve_accent(Some(sys), false),
            egui::Color32::from_rgb(0x4C, 0x50, 0x89)
        );
        assert_eq!(
            resolve_accent(Some(sys), true),
            egui::Color32::from_rgb(0x4C, 0x50, 0x89)
        );
        assert_eq!(
            resolve_accent(None, false),
            egui::Color32::from_rgb(0x8B, 0x5C, 0xF6)
        );
        assert_eq!(
            resolve_accent(None, true),
            egui::Color32::from_rgb(0x6D, 0x28, 0xD9)
        );
        assert_eq!(themed_visuals(false).selection.bg_fill, accent_color(false));
        assert_eq!(themed_visuals(true).selection.bg_fill, accent_color(true));
    }

    #[test]
    fn adjusted_accent_applies_to_every_element_surface() {
        let c = |r: u8, g: u8, b: u8| egui::Color32::from_rgb(r, g, b);
        // Low-contrast system accent on the dark page: adjusted once at the
        // source so every element (visuals selection, tabs, icons) gets it.
        let low = c(0x1A, 0x51, 0xA6);
        assert!(contrast_ratio(low, accent_bg(false)) < 3.0);
        let adjusted = adjusted_accent(low, false);
        assert_ne!(adjusted, low);
        assert!(contrast_ratio(adjusted, accent_bg(false)) >= 3.0);
        // accent_color feeds themed visuals, so the window-wide selection
        // fill carries the same adjusted color.
        // (detect_accent_color_cached is system-dependent; only the pure
        // helper is asserted here.)
        let bright = c(0xF8, 0xFA, 0xFC);
        assert_eq!(adjusted_accent(bright, false), bright);
        let pale = c(0xFA, 0xCC, 0x15);
        assert_ne!(adjusted_accent(pale, true), pale);
    }

    #[test]
    fn accent_for_bg_shifts_only_low_contrast_pairs() {
        let c = |r: u8, g: u8, b: u8| egui::Color32::from_rgb(r, g, b);
        // Dark blue accent on the dark Breeze panel: low contrast, must be
        // nudged towards white until readable.
        let bg = c(0x31, 0x36, 0x3B);
        let low = c(0x1D, 0x63, 0xED);
        assert!(contrast_ratio(low, bg) < 3.0);
        let shifted = accent_for_bg(low, bg, false);
        assert_ne!(shifted, low);
        assert!(contrast_ratio(shifted, bg) >= 3.0);
        // Already-readable accent stays untouched.
        let bright = c(0xFF, 0xFF, 0xFF);
        assert_eq!(accent_for_bg(bright, bg, false), bright);
        // Light theme: a pale accent on a light panel darkens.
        let lbg = c(0xEF, 0xF0, 0xF1);
        let pale = c(0xFA, 0xCC, 0x15);
        assert!(contrast_ratio(pale, lbg) < 3.0);
        let dark = accent_for_bg(pale, lbg, true);
        assert!(contrast_ratio(dark, lbg) >= 3.0);
        // The shift is slight: one or two steps, not a full rewrite.
        assert!(contrast_ratio(shifted, bg) <= 6.0);
    }

    #[test]
    fn singleton_instance_keys_ignore_arguments() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let bench_a = DialogKind::Bench("m1".into(), PathBuf::from("/m1.basalt"));
        let bench_b = DialogKind::Bench("m2".into(), PathBuf::from("/m2.basalt"));
        assert_eq!(bench_a.instance_key(), "Benchmark");
        assert_eq!(bench_a.instance_key(), bench_b.instance_key());
        assert_ne!(bench_a.viewport_id(), bench_b.viewport_id());

        let ts_a = DialogKind::TorrentSearch(None);
        let ts_b = DialogKind::TorrentSearch(Some("qwen".into()));
        assert_eq!(ts_a.instance_key(), "torrent_search");
        assert_eq!(ts_a.instance_key(), ts_b.instance_key());

        let mp_a = DialogKind::ModelParams(PathBuf::from("/a"));
        let mp_b = DialogKind::ModelParams(PathBuf::from("/b"));
        assert_eq!(mp_a.instance_key(), mp_b.instance_key());

        let fp_a = DialogKind::FilePicker {
            dir: true,
            title: "Dir".into(),
            initial: "/a".into(),
            tx: tx.clone(),
        };
        let fp_b = DialogKind::FilePicker {
            dir: false,
            title: "File".into(),
            initial: "/b".into(),
            tx,
        };
        assert_eq!(fp_a.instance_key(), fp_b.instance_key());
        assert!(fp_a.to_spawn_kind().is_none());
        // The unified modal family (incl. the password spec) spawns as a
        // Prompt child.
        assert!(matches!(
            DialogKind::Prompt {
                id: 7,
                spec: prompt::PromptSpec::Password {
                    title: "Authentication required".into(),
                },
                tx: std::sync::mpsc::channel().0,
                reply: None,
            }
            .to_spawn_kind(),
            Some(SpawnKind::Prompt { .. })
        ));
        assert!(matches!(
            bench_a.to_spawn_kind(),
            Some(SpawnKind::Bench(_, _))
        ));
    }

    #[test]
    fn engine_is_active_command_mode_finds_external_process() {
        // Command mode must detect an engine process started outside the
        // manager (original `is_active` → `_command_process_pids`).
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut cfg = Config::default();
        cfg.launch_mode = crate::config::LAUNCH_MODE_COMMAND.to_string();
        cfg.launch_command = "sleep 31.83".to_string();
        let shared = new_context(cfg, Sudo::new(""), rt.handle().clone());
        let mut child = std::process::Command::new("sleep")
            .arg("31.83")
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert!(engine_is_active(&shared), "external launch not detected");
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn status_toggle_colors_follow_theme_and_accent() {
        // ON: the track follows the theme palette, the knob is the accent.
        let (track, knob) = status_toggle_colors(true, false, Some([76, 80, 137]));
        assert_eq!(track, [0xEF, 0xF0, 0xF1]);
        assert_eq!(knob, [76, 80, 137]);
        let (track, knob) = status_toggle_colors(true, true, Some([76, 80, 137]));
        assert_eq!(track, [0x23, 0x26, 0x29]);
        assert_eq!(knob, [76, 80, 137]);
        // No system accent: the theme violet fallback (like `resolve_accent`).
        let (_, knob) = status_toggle_colors(true, false, None);
        assert_eq!(knob, [0x8B, 0x5C, 0xF6]);
        let (_, knob) = status_toggle_colors(true, true, None);
        assert_eq!(knob, [0x6D, 0x28, 0xD9]);
        // OFF: gray track and neutral white knob, regardless of the accent.
        let (track, knob) = status_toggle_colors(false, false, Some([76, 80, 137]));
        assert_eq!(track, [0x71, 0x71, 0x7A]);
        assert_eq!(knob, [255, 255, 255]);
        let (track, knob) = status_toggle_colors(false, true, None);
        assert_eq!(track, [0x71, 0x71, 0x7A]);
        assert_eq!(knob, [255, 255, 255]);
    }

    #[test]
    fn config_file_change_detection_tracks_mtime() {
        // Pure mtime comparison (no reload side effects): unchanged file →
        // false; rewound tracker (simulating another process's write) →
        // true once, then stable again.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = new_context(Config::default(), Sudo::new(""), rt.handle().clone());
        assert!(!config_file_changed(&shared), "fresh tracker must not fire");
        *shared.cfg_mtime_seen.lock().unwrap() = None;
        if crate::paths::config_path().is_file() {
            assert!(config_file_changed(&shared), "changed file must fire");
            assert!(!config_file_changed(&shared), "second check must be stable");
        }
    }

    #[test]
    fn launch_mode_mismatch_none_for_daemon_or_inactive_service() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        // Daemon mode never mismatches.
        let mut cfg = Config::default();
        cfg.launch_mode = crate::config::LAUNCH_MODE_DAEMON.to_string();
        cfg.service = "basalt-manager-test-no-such-service".to_string();
        let shared = new_context(cfg, Sudo::new(""), rt.handle().clone());
        assert_eq!(launch_mode_service_mismatch(&shared), None);
        // Command mode + inactive service: no offer.
        let mut cfg2 = Config::default();
        cfg2.launch_mode = crate::config::LAUNCH_MODE_COMMAND.to_string();
        cfg2.service = "basalt-manager-test-no-such-service".to_string();
        let shared2 = new_context(cfg2, Sudo::new(""), rt.handle().clone());
        assert_eq!(launch_mode_service_mismatch(&shared2), None);
    }
}
