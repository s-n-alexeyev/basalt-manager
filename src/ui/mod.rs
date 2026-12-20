//! UI shell: shared application context, the tray event loop, and the egui
//! dialog windows. The tray runs on the main thread; each dialog is an
//! `eframe::run_native` on its own thread (matching the original's separate
//! QDialog windows). Shared mutable state lives in [`Context`].

pub mod about;
pub mod bench;
pub mod engine_config;
pub mod engine_version;
pub mod file_picker;
pub mod host;
pub mod logs;
pub mod model_params;
pub mod models;
pub mod password;
pub mod settings;
pub mod setup_wizard;
pub mod torrent_search;
pub mod torrent_share;
pub mod widgets;

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use std::collections::HashMap;

use tokio::runtime::Handle;

use crate::config::Config;
use crate::sudo::Sudo;
use crate::torrent::seeder::{Seeder, SeederSpec};

/// RAII guard for the global activity counter: increments on creation,
/// decrements on drop. Held by a background operation (download / install) so
/// the tray can animate its icon while work is in flight.
pub struct ActivityGuard {
    activity: Arc<AtomicUsize>,
}

impl ActivityGuard {
    pub fn new(activity: Arc<AtomicUsize>) -> Self {
        activity.fetch_add(1, Ordering::SeqCst);
        if crate::ipc::is_child() {
            crate::ipc::send(&crate::ipc::Msg::Activity(1));
        }
        Self { activity }
    }
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        self.activity.fetch_sub(1, Ordering::SeqCst);
        if crate::ipc::is_child() {
            crate::ipc::send(&crate::ipc::Msg::Activity(-1));
        }
    }
}

/// State shared between the tray loop and every dialog thread.
pub struct Context {
    /// Current application config (save on mutation).
    pub cfg: Mutex<Config>,
    /// Privileged-command runner with the cached sudo password.
    pub sudo: Sudo,
    /// Tokio handle for background tasks (downloads, HF search, …).
    pub rt: Handle,
    /// Active engine process group in command mode (None in daemon mode).
    pub cmd_group: Mutex<Option<i32>>,
    /// Active torrent seeders by model name.
    pub seeders: Mutex<HashMap<String, Seeder>>,
    /// Engine process group registered by a dialog child (tray menu stop).
    pub engine_group: Mutex<Option<i32>>,
    /// Number of in-flight background operations (downloads / installs); the
    /// tray animates its icon while this is positive.
    pub activity: Arc<AtomicUsize>,
    /// Dialog opener installed by the UI host (single event loop); dialogs
    /// open siblings (models → engine config, …) via [`Context::open_dialog`].
    pub dialog_opener: Mutex<Option<DialogOpener>>,
}

pub type Shared = Arc<Context>;

pub fn new_context(cfg: Config, sudo: Sudo, rt: Handle) -> Shared {
    Arc::new(Context {
        cfg: Mutex::new(cfg),
        sudo,
        rt,
        cmd_group: Mutex::new(None),
        seeders: Mutex::new(HashMap::new()),
        engine_group: Mutex::new(None),
        activity: Arc::new(AtomicUsize::new(0)),
        dialog_opener: Mutex::new(None),
    })
}

/// Start seeding a model in the background: build the `.torrent`, serve it via
/// webseed, announce to trackers, record it in the registry, and keep the
/// [`Seeder`] in the shared map. Mirrors the controller's `start_seeding`.
pub fn start_seeding(shared: Shared, spec: SeederSpec) {
    // Dialog children delegate to the parent (the seeder map lives there).
    if crate::ipc::is_child() {
        crate::ipc::send(&crate::ipc::Msg::SeedStart(Box::new(spec)));
        return;
    }
    let name = spec.name.clone();
    let rt = shared.rt.clone();
    rt.spawn(async move {
        match crate::torrent::seeder::start_seeder(spec).await {
            Ok(seeder) => {
                if let Ok(mut map) = shared.seeders.lock() {
                    map.insert(name, seeder);
                }
            }
            Err(e) => crate::util::warn(&format!("seeding failed: {e}")),
        }
    });
}

/// Stop an active seeder (by name), if running.
pub fn stop_seeding(shared: &Shared, name: &str) {
    if let Ok(mut map) = shared.seeders.lock() {
        if let Some(mut seeder) = map.remove(name) {
            seeder.stop();
        }
    }
}

/// Reload the config from disk (a dialog child process saved it) and re-apply
/// the interface language. Used by the tray daemon on config-change IPC.
pub fn reload_config(shared: &Shared) {
    let new = Config::load();
    let lang = new.lang.clone();
    *shared.cfg.lock().unwrap() = new;
    let cfg = shared.config();
    crate::i18n::set_language(&lang, Some(&cfg));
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
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).map(String::from).collect())
        .unwrap_or_default();
    let reg = crate::torrent::load_torrent_registry();
    for (name, entry) in reg {
        let Some(obj) = entry.as_object() else { continue };
        if !obj.get("seeding").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        // Reconstruct the file entries: the stored `files` (rel paths), or —
        // for legacy entries — the model name as a single file.
        let files_val: Option<Vec<String>> = obj
            .get("files")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).map(String::from).collect());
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
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).map(String::from).collect())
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
        let cfg = self.cfg.lock().unwrap().clone();
        let _ = cfg.save();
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

/// Whether the engine is currently active. Daemon mode: the service state
/// (systemd on Unix, SCM on Windows); command mode: the tracked command
/// process. Mirrors the original's `is_active`.
pub fn engine_is_active(shared: &Shared) -> bool {
    let cfg = shared.config();
    if !cfg.launch_mode_is_daemon() {
        let gid = *shared.cmd_group.lock().unwrap();
        let gid = gid.or(*shared.engine_group.lock().unwrap());
        return match gid {
            Some(g) => crate::service::pid_alive(g),
            None => false,
        };
    }
    crate::service::service_is_active(&shared.sudo, &cfg.service)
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
    if cfg.launch_mode_is_daemon() {
        let res = crate::service::stop_daemon(&shared.sudo, &cfg.service);
        if res.is_ok() {
            crate::ipc::send(&crate::ipc::Msg::ConfigChanged);
        }
        res
    } else {
        let gid = *shared.cmd_group.lock().unwrap();
        let gid = gid.or(*shared.engine_group.lock().unwrap());
        let res = match gid {
            Some(g) => crate::service::stop_command_group(g),
            None => Ok(()),
        };
        *shared.cmd_group.lock().unwrap() = None;
        *shared.engine_group.lock().unwrap() = None;
        res
    }
}

/// Start the engine: daemon mode starts the service (on Unix that needs a
/// cached sudo password), command mode spawns the launch command. Returns
/// whether the start was dispatched. Mirrors the original's `_start_backend`.
pub fn start_backend(shared: &Shared) -> Result<(), String> {
    let cfg = shared.config();
    if cfg.launch_mode_is_daemon() {
        if crate::service::daemon_requires_password() && shared.sudo.password().is_empty() {
            return Err("sudo password required".to_string());
        }
        match crate::service::start_daemon(&shared.sudo, &cfg.service) {
            Ok(()) => Ok(()),
            Err(e) => {
                crate::util::warn(&format!("start failed: {e}"));
                Err(e)
            }
        }
    } else {
        match crate::service::start_command(&cfg) {
            Ok(proc) => {
                let gid = proc.group_id();
                *shared.cmd_group.lock().unwrap() = Some(gid);
                if crate::ipc::is_child() {
                    *shared.engine_group.lock().unwrap() = Some(gid);
                    crate::ipc::send(&crate::ipc::Msg::EngineGroup(gid));
                }
                Ok(())
            }
            Err(e) => {
                crate::util::warn(&format!("start failed: {e}"));
                Err(e)
            }
        }
    }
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
    /// Sudo password prompt; the result (ok/cancel) goes through the channel.
    Password(std::sync::mpsc::Sender<bool>),
    /// File/folder picker (the original's QFileDialog rows): `dir` selects a
    /// folder, otherwise a file; the chosen path goes through the channel.
    FilePicker {
        dir: bool,
        title: String,
        initial: String,
        tx: std::sync::mpsc::Sender<String>,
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
            DialogKind::EngineVersion => "Engine Version",
            DialogKind::EngineConfig => "Engine config",
            DialogKind::TorrentSearch(_) => "Torrent Search",
            DialogKind::TorrentShare => "Torrent distribution",
            DialogKind::Bench(..) => "Benchmark",
            DialogKind::ModelParams(_) => "Launch parameters",
            DialogKind::Password(_) => "Authentication",
            DialogKind::FilePicker { .. } => "File Picker",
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
            DialogKind::EngineVersion => [560.0, 460.0],
            DialogKind::EngineConfig => [860.0, 620.0],
            DialogKind::TorrentSearch(_) => [900.0, 540.0],
            DialogKind::TorrentShare => [780.0, 460.0],
            DialogKind::Bench(..) => [760.0, 620.0],
            DialogKind::ModelParams(_) => [480.0, 580.0],
            DialogKind::Password(_) => [420.0, 190.0],
            DialogKind::FilePicker { .. } => [560.0, 480.0],
            DialogKind::SetupWizard => [620.0, 640.0],
        }
    }

    /// Minimum viewport size for dialogs with an original `setMinimumSize`
    /// (Benchmark: 760×560).
    pub fn min_size(&self) -> Option<[f32; 2]> {
        match self {
            DialogKind::Bench(..) => Some([760.0, 560.0]),
            _ => None,
        }
    }

    /// Whether the viewport may be resized (the original's Settings dialog is
    /// fixed-size via `setFixedSize`).
    pub fn resizable(&self) -> bool {
        !matches!(self, DialogKind::Settings | DialogKind::SetupWizard)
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
            DialogKind::Logs => {
                crate::i18n::tr_f("{service} Service Log", &[("service", service)])
            }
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
            DialogKind::Bench(name, _) => crate::i18n::tr_f(
                "Benchmark · {model}",
                &[("model", if name.is_empty() { "—" } else { name.as_str() })],
            ),
            DialogKind::ModelParams(path) => crate::i18n::tr_f(
                "Launch parameters — {name}",
                &[("name", &path.file_stem().map(|s| s.to_string_lossy()).unwrap_or_default().to_string())],
            ),
            DialogKind::Password(_) => crate::i18n::tr("Authentication"),
            DialogKind::FilePicker { .. } => "File Picker".to_string(),
            DialogKind::SetupWizard => self.geo_key().to_string(),
        }
    }

    /// Unique viewport id (kind + arguments), so e.g. two parameter dialogs
    /// for different models coexist.
    pub fn viewport_id(&self) -> egui::ViewportId {        let key = match self {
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
            other => other.geo_key().to_string(),
        };
        egui::ViewportId::from_hash_of(key)
    }

    /// Stable single-instance key: one live window per dialog kind, ignoring
    /// arguments (prefill, model path, picker title/initial). Any invocation
    /// while a window with this key is open focuses/reuses that window.
    pub fn instance_key(&self) -> &'static str {
        self.geo_key()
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
            DialogKind::Password(_) => SpawnKind::Password,
            DialogKind::FilePicker { .. } => return None,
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
    Password,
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
            SpawnKind::Bench(n, p) => DialogKind::Bench(n.clone(), p.clone()),
            SpawnKind::ModelParams(p) => DialogKind::ModelParams(p.clone()),
            SpawnKind::SetupWizard => DialogKind::SetupWizard,
            SpawnKind::Password => DialogKind::Password(std::sync::mpsc::channel().0),
        }
    }
}

pub trait DialogOpenerImpl: Fn(DialogKind) + Send + Sync {}
impl<F: Fn(DialogKind) + Send + Sync> DialogOpenerImpl for F {}

/// Spawn a dialog child process (hex-encoded JSON kind + child env marker).
pub fn spawn_dialog(kind: &DialogKind) -> Option<std::process::Child> {
    // The file picker returns through a channel: in-process hosts only.
    let Some(spawn) = kind.to_spawn_kind() else {
        return None;
    };
    let Ok(exe) = std::env::current_exe() else { return None };
    let Ok(json) = serde_json::to_string(&spawn) else { return None };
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

/// Button with a rasterised monochrome glyph before the text (the original's
/// buttons carry icons). `text` may be empty for an icon-only button.
pub fn glyph_button(
    shared: &Shared,
    ui: &mut egui::Ui,
    kind: &str,
    text: impl AsRef<str>,
    enabled: bool,
) -> egui::Response {
    let dark_bg = shared.with_config(|c| c.icon_theme == "dark");
    let rgba = crate::icon::make_mono_menu_icon(kind, 16, dark_bg);
    let img = egui::ColorImage::from_rgba_unmultiplied([16, 16], &rgba);
    let tex = ui.ctx().load_texture(
        format!("glyph_{kind}"),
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
    fn singleton_instance_keys_ignore_arguments() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let bench_a = DialogKind::Bench("m1".into(), PathBuf::from("/m1.basalt"));
        let bench_b = DialogKind::Bench("m2".into(), PathBuf::from("/m2.basalt"));
        assert_eq!(bench_a.instance_key(), "Benchmark");
        assert_eq!(bench_a.instance_key(), bench_b.instance_key());
        assert_ne!(bench_a.viewport_id(), bench_b.viewport_id());

        let ts_a = DialogKind::TorrentSearch(None);
        let ts_b = DialogKind::TorrentSearch(Some("qwen".into()));
        assert_eq!(ts_a.instance_key(), "Torrent Search");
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
        assert!(matches!(
            DialogKind::Password(std::sync::mpsc::channel().0).to_spawn_kind(),
            Some(SpawnKind::Password)
        ));
        assert!(matches!(
            bench_a.to_spawn_kind(),
            Some(SpawnKind::Bench(_, _))
        ));
    }
}
