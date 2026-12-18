//! UI shell: shared application context, the tray event loop, and the egui
//! dialog windows. The tray runs on the main thread; each dialog is an
//! `eframe::run_native` on its own thread (matching the original's separate
//! QDialog windows). Shared mutable state lives in [`Context`].

pub mod about;
pub mod bench;
pub mod engine_config;
pub mod engine_version;
pub mod logs;
pub mod model_params;
pub mod models;
pub mod password;
pub mod settings;
pub mod setup_wizard;
pub mod torrent_search;
pub mod torrent_share;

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
        Self { activity }
    }
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        self.activity.fetch_sub(1, Ordering::SeqCst);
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
    /// Number of in-flight background operations (downloads / installs); the
    /// tray animates its icon while this is positive.
    pub activity: Arc<AtomicUsize>,
}

pub type Shared = Arc<Context>;

pub fn new_context(cfg: Config, sudo: Sudo, rt: Handle) -> Shared {
    Arc::new(Context {
        cfg: Mutex::new(cfg),
        sudo,
        rt,
        cmd_group: Mutex::new(None),
        seeders: Mutex::new(HashMap::new()),
        activity: Arc::new(AtomicUsize::new(0)),
    })
}

/// Start seeding a model in the background: build the `.torrent`, serve it via
/// webseed, announce to trackers, record it in the registry, and keep the
/// [`Seeder`] in the shared map. Mirrors the controller's `start_seeding`.
pub fn start_seeding(shared: Shared, spec: SeederSpec) {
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
}

/// Whether the engine is currently active. Daemon mode: the service state
/// (systemd on Unix, SCM on Windows); command mode: the tracked command
/// process. Mirrors the original's `is_active`.
pub fn engine_is_active(shared: &Shared) -> bool {
    let cfg = shared.config();
    if !cfg.launch_mode_is_daemon() {
        let gid = *shared.cmd_group.lock().unwrap();
        return match gid {
            Some(g) => crate::service::pid_alive(g),
            None => false,
        };
    }
    crate::service::service_is_active(&shared.sudo, &cfg.service)
}

/// Stop the engine: daemon mode stops the service, command mode terminates the
/// tracked process group. Best effort (mirrors the original's `_stop_backend`).
pub fn stop_backend(shared: &Shared) {
    let cfg = shared.config();
    if cfg.launch_mode_is_daemon() {
        let _ = crate::service::stop_daemon(&shared.sudo, &cfg.service);
    } else {
        let gid = *shared.cmd_group.lock().unwrap();
        if let Some(g) = gid {
            let _ = crate::service::stop_command_group(g);
        }
        *shared.cmd_group.lock().unwrap() = None;
    }
}

/// Start the engine: daemon mode starts the service (on Unix that needs a
/// cached sudo password), command mode spawns the launch command. Returns
/// whether the start was dispatched. Mirrors the original's `_start_backend`.
pub fn start_backend(shared: &Shared) -> bool {
    let cfg = shared.config();
    if cfg.launch_mode_is_daemon() {
        if crate::service::daemon_requires_password() && shared.sudo.password().is_empty() {
            return false;
        }
        match crate::service::start_daemon(&shared.sudo, &cfg.service) {
            Ok(()) => true,
            Err(e) => {
                crate::util::warn(&format!("start failed: {e}"));
                false
            }
        }
    } else {
        match crate::service::start_command(&cfg) {
            Ok(proc) => {
                *shared.cmd_group.lock().unwrap() = Some(proc.group_id());
                true
            }
            Err(e) => {
                crate::util::warn(&format!("start failed: {e}"));
                false
            }
        }
    }
}

/// Minimum window size worth persisting (mirrors the original's 200×150).
const MIN_GEO_W: u32 = 200;
const MIN_GEO_H: u32 = 150;

/// Wraps a dialog app to track its window geometry (size always; position on
/// X11, where the platform exposes it). The current geometry is kept in a
/// shared slot that `spawn_window` persists once the window closes.
struct GeoApp {
    inner: Box<dyn eframe::App>,
    current: Arc<Mutex<Vec<u32>>>,
}

impl eframe::App for GeoApp {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.inner.logic(ctx, frame);
    }
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        // Size is available everywhere (egui derives it from the window inner
        // size); position only where the platform reports it (X11, not Wayland).
        let size = ui.max_rect().size();
        let w = size.x as u32;
        let h = size.y as u32;
        self.inner.ui(ui, frame);
        if w < MIN_GEO_W || h < MIN_GEO_H {
            return;
        }
        let pos = ui.ctx().input(|i| {
            i.raw
                .viewports
                .get(&egui::ViewportId::ROOT)
                .and_then(|vi| vi.inner_rect)
                .map(|r| (r.min.x, r.min.y))
        });
        let next = match pos {
            Some((x, y)) => vec![w, h, x as u32, y as u32],
            None => vec![w, h],
        };
        if let Ok(mut geo) = self.current.lock() {
            if *geo != next {
                *geo = next;
            }
        }
    }
}

/// Spawn an egui window on its own thread, built by `factory`. The window's
/// geometry is restored from / persisted to the config (`window_sizes[name]`).
/// Returns the thread handle (callers normally ignore it; the geometry
/// self-test joins it to await window close).
pub fn spawn_window<F>(name: &'static str, viewport: [f32; 2], shared: Shared, factory: F) -> std::thread::JoinHandle<()>
where
    F: FnOnce(Shared) -> Box<dyn eframe::App> + Send + 'static,
{
    // Restore a saved size (and position, if it was stored) for this window.
    let saved = shared.with_config(|c| c.window_sizes.get(name).cloned());
    let mut initial = viewport;
    if let Some(g) = saved.as_ref() {
        if g.len() >= 2 && g[0] >= MIN_GEO_W && g[1] >= MIN_GEO_H {
            initial = [g[0] as f32, g[1] as f32];
        }
    }
    let mut vb = egui::ViewportBuilder::default().with_inner_size(initial);
    if let Some(g) = saved.as_ref() {
        if g.len() >= 4 {
            vb = vb.with_position([g[2] as f32, g[3] as f32]);
        }
    }
    let current = Arc::new(Mutex::new(saved.unwrap_or_default()));

    std::thread::spawn(move || {
        let mut options = eframe::NativeOptions {
            viewport: vb,
            ..Default::default()
        };
        // winit refuses to create an event loop off the main thread unless
        // `any_thread` is set. Every dialog runs on its own thread, so allow it.
        // Both the x11 and wayland traits set the same shared flag, so picking
        // either one covers whichever backend is active at runtime.
        options.event_loop_builder = Some(Box::new(|builder| {
            #[cfg(target_os = "linux")]
            {
                use winit::platform::wayland::EventLoopBuilderExtWayland as _;
                builder.with_any_thread(true);
            }
            #[cfg(target_os = "windows")]
            {
                use winit::platform::windows::EventLoopBuilderExtWindows as _;
                builder.with_any_thread(true);
            }
        }));
        let geo = GeoApp {
            inner: factory(shared.clone()),
            current: current.clone(),
        };
        let _ = eframe::run_native(name, options, Box::new(move |_cc| Ok(Box::new(geo))));
        // Window closed → persist the last geometry.
        let geo_val = current.lock().unwrap().clone();
        if geo_val.len() >= 2 && geo_val[0] >= MIN_GEO_W && geo_val[1] >= MIN_GEO_H {
            {
                let mut cfg = shared.cfg.lock().unwrap();
                cfg.window_sizes.insert(name.to_string(), geo_val);
            }
            shared.save_config();
        }
    })
}

// --- dialog launchers -----------------------------------------------------

pub fn open_about(shared: Shared) {
    spawn_window("About basalt-manager", [420.0, 360.0], shared, about::about_factory);
}

pub fn open_settings(shared: Shared) {
    spawn_window("Settings", [560.0, 620.0], shared, settings::settings_factory);
}

pub fn open_logs(shared: Shared) {
    spawn_window("Logs", [760.0, 460.0], shared, logs::logs_factory);
}

pub fn open_models_manager(shared: Shared) {
    spawn_window("Models Manager", [940.0, 580.0], shared, models::models_factory);
}

pub fn open_engine_version(shared: Shared) {
    spawn_window("Engine Version", [560.0, 460.0], shared, engine_version::engine_version_factory);
}

pub fn open_model_params(shared: Shared, model_path: PathBuf) {
    spawn_window(
        "Launch parameters",
        [480.0, 580.0],
        shared,
        move |s| model_params::model_params_factory(s, model_path),
    );
}

pub fn open_engine_config(shared: Shared) {
    spawn_window("Engine config", [760.0, 560.0], shared, engine_config::engine_config_factory);
}

pub fn open_torrent_search(shared: Shared, prefill: Option<String>) {
    spawn_window(
        "Torrent Search",
        [900.0, 540.0],
        shared,
        move |s| torrent_search::torrent_search_factory(s, prefill),
    );
}

pub fn open_torrent_share(shared: Shared) {
    spawn_window("Torrent distribution", [780.0, 460.0], shared, torrent_share::torrent_share_factory);
}

pub fn open_bench(shared: Shared, model_name: String, model_path: PathBuf) {
    spawn_window(
        "Benchmark",
        [720.0, 620.0],
        shared,
        move |s| bench::bench_factory(s, model_name.clone(), model_path.clone()),
    );
}

pub fn open_setup_wizard(shared: Shared) {
    spawn_window(
        "Basalt Manager Setup",
        [620.0, 640.0],
        shared,
        setup_wizard::setup_wizard_factory,
    );
}

pub fn open_password_prompt(shared: Shared, result_tx: std::sync::mpsc::Sender<bool>) {
    spawn_window(
        "Authentication",
        [420.0, 190.0],
        shared,
        move |s| password::password_factory(s, result_tx),
    );
}
