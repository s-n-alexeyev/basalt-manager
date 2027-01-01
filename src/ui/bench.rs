//! Benchmark dialog: pick a run mode, run it (live log), show parsed results and
//! the per-model run history. Mirrors the Python `BenchDialog` / controller
//! `run_bench` / `_on_bench_done` path: presets with estimates and wrapped
//! tooltips, editable arguments + monospaced command preview, Results / History
//! / Log tabs, sortable history with Export/Delete (context menu + confirm),
//! engine stop/restart prompts, status notifications and adoption of a live run
//! when the dialog is reopened.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use egui::{Color32, RichText, Ui};

use crate::bench::{self, BenchPreset, BenchRecord, BenchRunResult, BenchTools};
use crate::i18n;
use crate::paths;
use crate::ui::Shared;
use crate::ui::widgets::{self, TableConfig, TableState, UiCell, UiRow};

const LOG_VIEW_MAX: usize = 6000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BenchTab {
    Results,
    History,
    Log,
}

#[derive(Clone)]
struct ActiveJob {
    id: String,
    model_name: String,
    preset_id: String,
    preset_label: String,
    started: Instant,
    run_dir: PathBuf,
    stopped_engine: bool,
    log_tail: Arc<Mutex<Vec<String>>>,
    cancel: Arc<AtomicBool>,
    done: Arc<Mutex<Option<BenchRunResult>>>,
    restart_requested: Arc<AtomicBool>,
}

fn active_job_slot() -> &'static Mutex<Option<ActiveJob>> {
    static ACTIVE: OnceLock<Mutex<Option<ActiveJob>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(None))
}

fn active_job() -> Option<ActiveJob> {
    active_job_slot().lock().ok().and_then(|g| g.clone())
}

/// Dialog child exit hook: stop an in-flight benchmark and wait until its
/// task has killed the child process and recorded the cancelled run in the
/// history (keeps the original's record-every-run behavior while preventing
/// an orphaned `basalt-bench`). Returns `true` when the job completed in time.
pub fn cancel_active_bench_and_wait(timeout: Duration) -> bool {
    let Some(job) = active_job() else {
        return true;
    };
    job.cancel.store(true, Ordering::Relaxed);
    let deadline = Instant::now() + timeout;
    loop {
        if active_job().is_none() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn set_active_job(job: Option<ActiveJob>) {
    if let Ok(mut g) = active_job_slot().lock() {
        *g = job;
    }
}

#[derive(Debug, Clone)]
struct RunOutcome {
    ok: bool,
    cancelled: bool,
    code: i64,
    preset: String,
    dur: i64,
    text: String,
    run_dir: Option<PathBuf>,
    err: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModalKind {
    Info,
    Error,
    Confirm,
}

#[derive(Debug, Clone)]
enum ModalAction {
    Dismiss,
    RunBench { stopped_engine: bool },
    RestartEngine,
    DeleteHistory { run_dir: String },
}

#[derive(Default)]
struct UiActions {
    run_stop: bool,
    export_last: bool,
    tab: Option<BenchTab>,
    sort_click: Option<usize>,
    history_pick: Option<BenchRecord>,
    history_del_clicked: bool,
    history_exp_clicked: bool,
    ctx_export: Option<BenchRecord>,
    ctx_delete: Option<BenchRecord>,
}

fn merge_actions(a: UiActions, b: UiActions) -> UiActions {
    UiActions {
        run_stop: a.run_stop || b.run_stop,
        export_last: a.export_last || b.export_last,
        tab: a.tab.or(b.tab),
        sort_click: a.sort_click.or(b.sort_click),
        history_pick: a.history_pick.or(b.history_pick),
        history_del_clicked: a.history_del_clicked || b.history_del_clicked,
        history_exp_clicked: a.history_exp_clicked || b.history_exp_clicked,
        ctx_export: a.ctx_export.or(b.ctx_export),
        ctx_delete: a.ctx_delete.or(b.ctx_delete),
    }
}

pub struct BenchApp {
    shared: Shared,
    model_name: String,
    model_path: PathBuf,
    tools: BenchTools,
    presets: Vec<BenchPreset>,
    preset_lang: String,
    selected: Option<usize>,
    args_text: String,
    submitter: String,
    tab: BenchTab,

    running: bool,
    job: Option<ActiveJob>,
    log_prefix: Option<String>,
    log_lines: Vec<String>,
    elapsed_secs: Option<i64>,
    last_run: Option<RunOutcome>,
    view_result: Option<RunOutcome>,

    history: Vec<BenchRecord>,
    history_table: TableState,
    hist_sort_col: Option<usize>,
    hist_sort_desc: bool,
    selected_history_key: Option<String>,

    /// Prompt-dialog continuations (proper dialog windows, reference
    /// standard): worker threads ask and report the answers back, drained in
    /// `poll`.
    modal_rx: Option<mpsc::Receiver<bool>>,
    pending_modal_action: Option<(ModalAction, bool)>,
    export_rx: Option<mpsc::Receiver<Option<String>>>,
    export_text: Option<String>,
    /// Config generation this app last reacted to (bench tools/presets are
    /// re-resolved from the new config when it changes — user request
    /// 22.12.2026: saved settings take effect immediately).
    cfg_gen: u64,
    pub should_close: bool,
}

impl BenchApp {
    pub(crate) fn new(shared: Shared, model_name: String, model_path: PathBuf) -> Self {
        let cfg = shared.config();
        let tools = bench::resolve_bench_tools(&cfg, &shared.sudo);
        let presets = bench::bench_presets(&tools);
        let preset_lang = i18n::current_lang();
        let cfg_gen = shared.cfg_generation.load(Ordering::SeqCst);
        let mut app = Self {
            shared,
            model_name,
            model_path,
            tools,
            presets,
            preset_lang,
            selected: None,
            args_text: String::new(),
            submitter: String::new(),
            tab: BenchTab::Results,
            running: false,
            job: None,
            log_prefix: None,
            log_lines: Vec::new(),
            elapsed_secs: None,
            last_run: None,
            view_result: None,
            history: Vec::new(),
            history_table: TableState::default().with_key("bench.history"),
            hist_sort_col: None,
            hist_sort_desc: false,
            selected_history_key: None,
            modal_rx: None,
            pending_modal_action: None,
            export_rx: None,
            export_text: None,
            cfg_gen,
            should_close: false,
        };
        if let Some(idx) = app.presets.iter().position(|p| p.available) {
            app.select_preset(idx);
        }
        app.reload_history();
        app.adopt_live();
        app
    }

    // -- state helpers -----------------------------------------------------

    fn current_preset(&self) -> Option<&BenchPreset> {
        self.selected.and_then(|i| self.presets.get(i))
    }

    fn select_preset(&mut self, idx: usize) {
        self.selected = Some(idx);
        if let Some(p) = self.presets.get(idx) {
            self.args_text = p.args.join(" ");
        }
    }

    fn refresh_presets_if_needed(&mut self) {
        let lang = i18n::current_lang();
        if lang == self.preset_lang {
            return;
        }
        let old_id = self.current_preset().map(|p| p.id.clone());
        self.presets = bench::bench_presets(&self.tools);
        self.preset_lang = lang;
        if let Some(id) = old_id {
            self.selected = self.presets.iter().position(|p| p.id == id);
        }
    }

    /// React to a config change made elsewhere (user request 22.12.2026):
    /// bench tools/presets depend on the engine config — re-resolve them,
    /// keeping the selected preset by id.
    fn on_config_changed(&mut self) {
        let cfg = self.shared.config();
        let tools = bench::resolve_bench_tools(&cfg, &self.shared.sudo);
        let old_id = self.current_preset().map(|p| p.id.clone());
        self.tools = tools;
        self.presets = bench::bench_presets(&self.tools);
        if let Some(id) = old_id {
            self.selected = self.presets.iter().position(|p| p.id == id);
        }
    }

    fn community_dir() -> PathBuf {
        paths::config_dir().join("community")
    }

    fn manual_args(&self, preset: &BenchPreset) -> Option<Vec<String>> {
        if preset.id == "community" {
            return None;
        }
        Some(crate::util::split_command_line(&self.args_text))
    }

    fn build_current_command(&self, preset: &BenchPreset) -> Result<Vec<String>, String> {
        let community = Self::community_dir();
        let manual = self.manual_args(preset);
        bench::build_bench_command(
            preset,
            &self.tools,
            Some(self.model_path.as_path()),
            &self.submitter,
            Some(&community),
            None,
            manual.as_deref(),
        )
    }

    fn desc_text(&self) -> String {
        let Some(preset) = self.current_preset() else {
            return String::new();
        };
        let mut base = format!("{} {}", preset.desc, preset_mins_text(preset.mins));
        if let Some(secs) = bench::bench_last_estimate(&self.model_name, &preset.id) {
            let dur = bench::format_bench_elapsed(secs);
            base.push_str(&format!(
                " {}",
                i18n::tr_f("Last run of this mode took {dur}.", &[("dur", &dur)])
            ));
        }
        base
    }

    fn command_preview(&self) -> String {
        let Some(preset) = self.current_preset() else {
            return String::new();
        };
        match self.build_current_command(preset) {
            Ok(argv) => {
                let joined = argv.join(" ");
                format!("{} {}", i18n::tr("Command:"), joined)
            }
            Err(key) => bench_error_text(&key),
        }
    }

    fn reload_history(&mut self) {
        let hist = bench::load_bench_history();
        self.history = hist
            .get(&self.model_name)
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| serde_json::from_value::<BenchRecord>(v.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        if let Some(key) = &self.selected_history_key {
            if !self.history.iter().any(|r| record_key(r) == *key) {
                self.selected_history_key = None;
            }
        }
        self.apply_history_sort();
        self.history_table.refit();
    }

    fn history_preset_label(&self, rec: &BenchRecord) -> String {
        self.presets
            .iter()
            .find(|p| p.id == rec.preset)
            .map(|p| p.label.clone())
            .unwrap_or_else(|| rec.preset.clone())
    }

    fn apply_history_sort(&mut self) {
        let Some(col) = self.hist_sort_col else {
            return;
        };
        let desc = self.hist_sort_desc;
        let labels: HashMap<String, String> = self
            .presets
            .iter()
            .map(|p| (p.id.clone(), p.label.clone()))
            .collect();
        self.history.sort_by(|a, b| {
            let ord = match col {
                0 => {
                    let la = labels
                        .get(&a.preset)
                        .cloned()
                        .unwrap_or_else(|| a.preset.clone())
                        .to_lowercase();
                    let lb = labels
                        .get(&b.preset)
                        .cloned()
                        .unwrap_or_else(|| b.preset.clone())
                        .to_lowercase();
                    la.cmp(&lb)
                }
                1 => a.model.to_lowercase().cmp(&b.model.to_lowercase()),
                2 => a.when.cmp(&b.when),
                3 => a.dur.cmp(&b.dur),
                4 => a
                    .run_dir
                    .clone()
                    .unwrap_or_default()
                    .cmp(&b.run_dir.clone().unwrap_or_default()),
                _ => std::cmp::Ordering::Equal,
            };
            if desc { ord.reverse() } else { ord }
        });
    }

    fn on_history_header_sort(&mut self, col: usize) {
        if self.hist_sort_col == Some(col) {
            self.hist_sort_desc = !self.hist_sort_desc;
        } else {
            self.hist_sort_col = Some(col);
            self.hist_sort_desc = false;
        }
        self.apply_history_sort();
    }

    fn selected_history_record(&self) -> Option<&BenchRecord> {
        let key = self.selected_history_key.as_deref()?;
        self.history.iter().find(|r| record_key(r) == key)
    }

    fn pick_history(&mut self, rec: &BenchRecord) {
        self.selected_history_key = Some(record_key(rec));
        let run_dir = rec
            .run_dir
            .clone()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let text = run_dir
            .as_ref()
            .map(|d| d.join("result.txt"))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        self.view_result = Some(RunOutcome {
            ok: rec.ok,
            cancelled: rec.cancelled,
            code: rec.code,
            preset: rec.preset.clone(),
            dur: rec.dur,
            text,
            run_dir,
            err: None,
        });
        self.tab = BenchTab::Results;
    }

    fn export_stem(&self) -> String {
        if self.model_name.is_empty() {
            "bench".to_string()
        } else {
            self.model_name.clone()
        }
    }

    fn default_export_path(&self, run_dir: Option<&str>) -> String {
        let dir = run_dir.filter(|s| !s.is_empty()).unwrap_or("");
        Path::new(dir)
            .join(format!("{}.json", self.export_stem()))
            .to_string_lossy()
            .into_owned()
    }

    fn open_export_text(&mut self, text: String, path: String) {
        // Export path through the Text prompt dialog (proper window); the
        // worker thread reports the entered path back over a channel.
        let sh = self.shared.clone();
        let (tx, rx) = mpsc::channel();
        self.export_rx = Some(rx);
        self.export_text = Some(text);
        std::thread::spawn(move || {
            let v = super::install::ask_text(
                &sh,
                &i18n::tr("Export"),
                &i18n::tr("Export path:"),
                &path,
            );
            let _ = tx.send(v);
        });
    }

    /// Open a confirm/info/error dialog through the prompt mechanism (proper
    /// dialog windows, reference standard): a worker thread asks and reports
    /// the answer back over a channel drained in `poll`.
    fn request_modal(
        &mut self,
        title: String,
        body: String,
        kind: ModalKind,
        yes_action: ModalAction,
    ) {
        let sh = self.shared.clone();
        let (tx, rx) = mpsc::channel();
        self.modal_rx = Some(rx);
        self.pending_modal_action = Some((yes_action, kind == ModalKind::Confirm));
        match kind {
            ModalKind::Confirm => std::thread::spawn(move || {
                let yes = super::install::ask_question(&sh, &title, &body, false);
                let _ = tx.send(yes);
            }),
            other => std::thread::spawn(move || {
                let level = if other == ModalKind::Error {
                    super::MessageLevel::Critical
                } else {
                    super::MessageLevel::Info
                };
                super::install::message_box(&sh, level, &title, &body);
                let _ = tx.send(false);
            }),
        };
    }

    fn open_export_last(&mut self) {
        let Some(run) = self.last_run.clone() else {
            return;
        };
        if run.text.trim().is_empty() {
            return;
        }
        let dir = run
            .run_dir
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned());
        let path = self.default_export_path(dir.as_deref());
        self.open_export_text(run.text, path);
    }

    fn open_export_history(&mut self, rec: &BenchRecord) {
        let run_dir = rec
            .run_dir
            .clone()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let text = run_dir
            .as_ref()
            .map(|d| d.join("result.txt"))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        if text.trim().is_empty() {
            return;
        }
        let dir_s = rec.run_dir.clone();
        let path = self.default_export_path(dir_s.as_deref());
        self.open_export_text(text, path);
    }

    fn open_delete_confirm(&mut self, rec: &BenchRecord) {
        let label = self.history_preset_label(rec);
        let body = i18n::tr_f(
            "Delete the {preset} run from {when} together with its result folder?",
            &[("preset", &label), ("when", &rec.when)],
        );
        self.request_modal(
            i18n::tr("Delete"),
            body,
            ModalKind::Confirm,
            ModalAction::DeleteHistory {
                run_dir: rec.run_dir.clone().unwrap_or_default(),
            },
        );
    }

    fn save_export(&mut self, path: &str, text: String) {
        let p = Path::new(path.trim());
        if p.as_os_str().is_empty() {
            return;
        }
        match std::fs::write(p, text.as_bytes()) {
            Ok(()) => {
                self.request_modal(
                    i18n::tr("Export"),
                    i18n::tr_f("Saved to {path}", &[("path", &p.to_string_lossy())]),
                    ModalKind::Info,
                    ModalAction::Dismiss,
                );
            }
            Err(e) => {
                self.request_modal(
                    i18n::tr("Error"),
                    e.to_string(),
                    ModalKind::Error,
                    ModalAction::Dismiss,
                );
            }
        }
    }

    // -- live run adoption and polling -----------------------------------

    fn adopt_live(&mut self) {
        let Some(job) = active_job() else { return };
        if job.model_name != self.model_name {
            return;
        }
        self.running = true;
        self.job = Some(job.clone());
        if let Some(idx) = self.presets.iter().position(|p| p.id == job.preset_id) {
            self.select_preset(idx);
        }
        self.log_prefix = None;
        self.elapsed_secs = Some(job.started.elapsed().as_secs() as i64);
        self.tab = BenchTab::Log;
        self.last_run = None;
    }

    fn poll(&mut self) {
        // Prompt-dialog continuations (proper dialog windows): worker
        // threads report their answers here.
        if let Some(rx) = &self.modal_rx {
            let mut yes = None;
            while let Ok(v) = rx.try_recv() {
                yes = Some(v);
            }
            if let Some(yes) = yes {
                self.modal_rx = None;
                if yes {
                    if let Some((action, true)) = self.pending_modal_action.take() {
                        self.run_modal_action(action);
                    } else {
                        self.pending_modal_action = None;
                    }
                }
            }
        }
        if let Some(rx) = &self.export_rx {
            let mut done = None;
            while let Ok(v) = rx.try_recv() {
                done = Some(v);
            }
            if let Some(v) = done {
                self.export_rx = None;
                if let Some(text) = self.export_text.take() {
                    if let Some(path) = v {
                        self.save_export(&path, text);
                    }
                }
            }
        }
        let Some(job) = self.job.clone() else { return };
        if !self.running {
            return;
        }
        let tail_lines = job.log_tail.lock().map(|v| v.clone()).unwrap_or_default();
        let mut lines: Vec<String> = Vec::new();
        if let Some(prefix) = &self.log_prefix {
            lines.push(prefix.clone());
        }
        lines.extend(tail_lines);
        if lines.len() > LOG_VIEW_MAX {
            let drop = lines.len() - LOG_VIEW_MAX;
            lines.drain(..drop);
        }
        self.log_lines = lines;
        self.elapsed_secs = Some(job.started.elapsed().as_secs() as i64);

        let finished = job.done.lock().ok().and_then(|g| g.clone());
        if let Some(result) = finished {
            let dur = job.started.elapsed().as_secs() as i64;
            self.running = false;
            self.elapsed_secs = Some(dur);
            let outcome = RunOutcome {
                ok: result.ok,
                cancelled: result.cancelled,
                code: result.code,
                preset: job.preset_id.clone(),
                dur,
                text: result.text,
                run_dir: Some(result.run_dir),
                err: result.err,
            };
            self.last_run = Some(outcome.clone());
            self.view_result = Some(outcome);
            self.tab = BenchTab::Results;
            self.job = None;
            self.log_prefix = None;
            self.reload_history();
            if job.stopped_engine && !job.restart_requested.swap(true, Ordering::SeqCst) {
                self.request_modal(
                    i18n::tr("Benchmark"),
                    i18n::tr("The benchmark finished. Start the engine again?"),
                    ModalKind::Confirm,
                    ModalAction::RestartEngine,
                );
            }
        }
    }

    fn cancel_run(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn show_message(&mut self, title: &str, body: String, kind: ModalKind) {
        self.request_modal(title.to_string(), body, kind, ModalAction::Dismiss);
    }

    fn on_run_button(&mut self) {
        if self.running {
            self.cancel_run();
            return;
        }
        self.request_run();
    }

    fn request_run(&mut self) {
        if active_job().is_some() {
            self.show_message(
                &i18n::tr("Benchmark"),
                i18n::tr("A benchmark is already running. Wait for it to finish or stop it."),
                ModalKind::Info,
            );
            return;
        }
        if self.shared.activity.load(Ordering::SeqCst) > 0 {
            self.show_message(
                &i18n::tr("Benchmark"),
                i18n::tr(
                    "Model downloads are running — the benchmark competes for RAM and disk. Finish them first.",
                ),
                ModalKind::Info,
            );
            return;
        }
        let Some(preset) = self.current_preset().cloned() else {
            return;
        };
        if preset.id == "community" {
            let _ = std::fs::create_dir_all(Self::community_dir());
        }
        if let Err(key) = self.build_current_command(&preset) {
            self.show_message(
                &i18n::tr("Benchmark"),
                bench_error_text(&key),
                ModalKind::Info,
            );
            return;
        }
        if preset.needs_engine && super::engine_is_active_current(&self.shared) {
            self.request_modal(
                i18n::tr("Benchmark"),
                i18n::tr(
                    "The benchmark needs the GPU to itself, but the engine is running. Stop the engine?",
                ),
                ModalKind::Confirm,
                ModalAction::RunBench {
                    stopped_engine: true,
                },
            );
            return;
        }
        self.execute_run(false);
    }

    fn execute_run(&mut self, stopped_engine: bool) {
        let Some(preset) = self.current_preset().cloned() else {
            return;
        };
        if stopped_engine {
            if let Err(err) = super::stop_backend_result_current(&self.shared) {
                let body = i18n::tr_f("Could not stop the engine: {err}", &[("err", &err)]);
                self.show_message(&i18n::tr("Benchmark"), body, ModalKind::Error);
                return;
            }
        }
        if preset.id == "community" {
            let _ = std::fs::create_dir_all(Self::community_dir());
        }
        let argv = match self.build_current_command(&preset) {
            Ok(argv) => argv,
            Err(key) => {
                self.show_message(
                    &i18n::tr("Benchmark"),
                    bench_error_text(&key),
                    ModalKind::Info,
                );
                return;
            }
        };

        let ts = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        let run_dir = bench::bench_root().join(&ts);
        if let Err(e) = std::fs::create_dir_all(&run_dir) {
            self.show_message(&i18n::tr("Benchmark"), e.to_string(), ModalKind::Error);
            return;
        }

        let started = Instant::now();
        let job = ActiveJob {
            id: ts,
            model_name: self.model_name.clone(),
            preset_id: preset.id.clone(),
            preset_label: preset.label.clone(),
            started,
            run_dir: run_dir.clone(),
            stopped_engine,
            log_tail: Arc::new(Mutex::new(Vec::new())),
            cancel: Arc::new(AtomicBool::new(false)),
            done: Arc::new(Mutex::new(None)),
            restart_requested: Arc::new(AtomicBool::new(false)),
        };
        set_active_job(Some(job.clone()));

        let log_prefix = format!("$ {}", argv.join(" "));
        let (log_tx, log_rx) = std::sync::mpsc::channel::<String>();
        let tail = job.log_tail.clone();
        let cancel = job.cancel.clone();
        let done = job.done.clone();
        let meta = job.clone();
        let rt = self.shared.rt.clone();
        rt.spawn(async move {
            // Keep the unused receiver alive for the duration so sends do not
            // accumulate unboundedly; the shared tail is the real consumer.
            let _log_rx = log_rx;
            let result = bench::run_bench_tracked(argv, run_dir, cancel, log_tx, Some(tail)).await;
            if let Ok(mut slot) = done.lock() {
                *slot = Some(result.clone());
            }
            // Record every run (including stopped/failed), as the original does.
            let dur = meta.started.elapsed().as_secs() as i64;
            let rec = BenchRecord {
                preset: meta.preset_id.clone(),
                preset_label: meta.preset_label.clone(),
                model: meta.model_name.clone(),
                when: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
                dur,
                ok: result.ok,
                cancelled: result.cancelled,
                code: result.code,
                run_dir: Some(meta.run_dir.to_string_lossy().into_owned()),
            };
            bench::record_bench_run(&meta.model_name, &rec);

            if let Ok(mut g) = active_job_slot().lock() {
                let same = g.as_ref().map(|j| j.id == meta.id).unwrap_or(false);
                if same {
                    *g = None;
                }
            }

            let title = i18n::tr("Benchmark");
            let body = if result.cancelled {
                i18n::tr("The benchmark was stopped.")
            } else if result.ok {
                i18n::tr_f(
                    "Benchmark finished in {dur}.",
                    &[("dur", &bench::format_bench_elapsed(dur))],
                )
            } else {
                i18n::tr_f(
                    "The benchmark failed (exit code {code}).",
                    &[("code", &result.code.to_string())],
                )
            };
            crate::notify::notify(&title, &body);
        });

        self.running = true;
        self.job = Some(job);
        self.log_prefix = Some(log_prefix);
        self.log_lines = vec![self.log_prefix.clone().unwrap_or_default()];
        self.elapsed_secs = Some(0);
        self.last_run = None;
        self.tab = BenchTab::Log;
        let started_notice =
            i18n::tr_f("Benchmark started: {preset}", &[("preset", &preset.label)]);
        crate::notify::notify(&i18n::tr("Benchmark"), &started_notice);
    }

    // -- rendering ---------------------------------------------------------

    /// Render the dialog into `ui` (host viewport or legacy window).
    pub fn render(&mut self, ui: &mut Ui) {
        self.prepare();
        self.repaint_if_running(ui);
        // Escape closes a real dialog window (Qt QDialog reject); an embedded
        // tab must leave Escape to the enclosing window and never close itself.
        if super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }
        let toolbar_actions = self.render_toolbar(ui, false);
        let body_actions = self.render_body(ui, false);
        self.handle_actions(merge_actions(toolbar_actions, body_actions));
    }

    /// Render Benchmark inside the Models data pane. Unlike the dialog mode
    /// this has no model title line and no Escape-to-close behaviour: the
    /// enclosing tab owns navigation, while the benchmark run itself keeps
    /// living in this app instance.
    ///
    /// The toolbar and body are separate entry points: the Models page puts
    /// the Benchmark toolbar into its own top panel when this tab is active
    /// (user request 31.12.2026: «меню должно сверху и заменяться на меню из
    /// бенчмарка»), while the body starts directly with «Run mode».
    pub fn render_embedded(&mut self, ui: &mut Ui) {
        self.render_embedded_toolbar(ui);
        self.render_embedded_body(ui);
    }

    /// Embedded Benchmark toolbar only. The caller provides the top-panel
    /// frame; this method only paints the controls.
    pub fn render_embedded_toolbar(&mut self, ui: &mut Ui) {
        self.prepare();
        self.repaint_if_running(ui);
        let actions = self.render_toolbar(ui, true);
        self.handle_actions(actions);
    }

    /// Embedded Benchmark body only (no toolbar, no model heading).
    pub fn render_embedded_body(&mut self, ui: &mut Ui) {
        self.prepare();
        self.repaint_if_running(ui);
        let actions = self.render_body(ui, true);
        self.handle_actions(actions);
    }

    fn prepare(&mut self) {
        // Config generation hook (user request 22.12.2026): bench tools and
        // presets depend on the engine config — re-resolve them when the
        // config changed elsewhere.
        let cfg_gen_now = self.shared.cfg_generation.load(Ordering::SeqCst);
        if cfg_gen_now != self.cfg_gen {
            self.cfg_gen = cfg_gen_now;
            self.on_config_changed();
        }
        self.refresh_presets_if_needed();
        self.poll();
    }

    fn repaint_if_running(&self, ui: &Ui) {
        if self.running {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
    }

    fn render_toolbar(&mut self, ui: &mut Ui, embedded: bool) -> UiActions {
        let presets = self.presets.clone();
        let running = self.running;
        let any_available = presets.iter().any(|p| p.available);
        let can_export = !running
            && self
                .last_run
                .as_ref()
                .is_some_and(|r| !r.text.trim().is_empty());
        let elapsed_text = self
            .elapsed_secs
            .map(|s| {
                i18n::tr_f(
                    "Elapsed: {dur}",
                    &[("dur", &bench::format_bench_elapsed(s))],
                )
            })
            .unwrap_or_default();
        let selected_exists = self.selected_history_record().is_some();
        let history_tab_active = self.tab == BenchTab::History;
        let mut actions = UiActions::default();
        let mut toolbar_content = |ui: &mut Ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let run_label = if running {
                    i18n::tr("Stop")
                } else {
                    i18n::tr("Run")
                };
                let run_icon = if running {
                    crate::ui::vector_icons::VectorIcon::Stop
                } else {
                    crate::ui::vector_icons::VectorIcon::Play
                };
                let enabled = running || any_available;
                let resp = widgets::tool_button(ui, run_icon, &run_label, enabled);
                let resp = if !running && !any_available {
                    resp.on_hover_text(i18n::wrap_tip(
                        &i18n::tr("basalt-bench not found next to the engine binary."),
                        50,
                    ))
                } else {
                    resp
                };
                if resp.clicked() {
                    actions.run_stop = true;
                }
                if !elapsed_text.is_empty() {
                    ui.label(&elapsed_text);
                }
                // Export routes to the selected history record on the
                // History tab, otherwise to the last result.
                widgets::tool_separator(ui);
                let export_enabled = can_export || (history_tab_active && selected_exists);
                if widgets::tool_button(
                    ui,
                    crate::ui::vector_icons::VectorIcon::Save,
                    &i18n::tr("Export"),
                    export_enabled,
                )
                .clicked()
                {
                    if history_tab_active && selected_exists {
                        actions.history_exp_clicked = true;
                    } else {
                        actions.export_last = true;
                    }
                }
                if widgets::tool_button(
                    ui,
                    crate::ui::vector_icons::VectorIcon::Trash,
                    &i18n::tr("Delete"),
                    selected_exists,
                )
                .clicked()
                {
                    actions.history_del_clicked = true;
                }
            });
        };
        if embedded {
            toolbar_content(ui);
        } else {
            egui::Panel::top("bench_toolbar")
                .show_separator_line(false)
                .frame(widgets::toolbar_frame(ui))
                .show(ui, toolbar_content);
        }
        actions
    }

    fn render_body(&mut self, ui: &mut Ui, embedded: bool) -> UiActions {
        let presets = self.presets.clone();
        let selected = self.selected;
        let running = self.running;
        let desc_text = self.desc_text();
        let cmd_text = self.command_preview();
        let is_community = self
            .current_preset()
            .map(|p| p.id == "community")
            .unwrap_or(false);
        let model_label = if self.model_name.is_empty() {
            "—"
        } else {
            self.model_name.as_str()
        };
        let head_text = i18n::tr_f("Model: {model}", &[("model", model_label)]);

        let mut actions = UiActions::default();
        let mut args_buf = self.args_text.clone();
        let mut submitter_buf = self.submitter.clone();
        let tab_clicked = std::cell::Cell::new(None::<BenchTab>);
        let preset_clicked = std::cell::Cell::new(None::<usize>);
        let mut body = |ui: &mut Ui| {
            if !embedded {
                ui.label(RichText::new(head_text.as_str()).strong());
            }

            // Run mode choices use the application's plain controls; the old
            // thin QGroupBox outline was explicitly rejected by the user.
            ui.label(RichText::new(i18n::tr("Run mode")).strong());
            for (i, preset) in presets.iter().enumerate() {
                let label = format!("{}  ·  {}", preset.label, preset_mins_text(preset.mins));
                let enabled = preset.available && !running;
                // Accent hover on the radio circle (user request
                // 31.12.2026: «radio button тоже должен иметь везде hover
                // акцентного цвета»).
                let resp = widgets::radio_button(ui, selected == Some(i), &label, enabled);
                let mut tip = preset.desc.clone();
                if !preset.available {
                    tip.push('\n');
                    tip.push_str(&i18n::tr(
                        "basalt-bench not found next to the engine binary.",
                    ));
                }
                let resp = resp.on_hover_text(i18n::wrap_tip(&tip, 50));
                if resp.clicked() {
                    preset_clicked.set(Some(i));
                }
            }
            if !desc_text.is_empty() {
                ui.add(egui::Label::new(RichText::new(&desc_text).italics()));
            }

            if is_community {
                ui.horizontal(|ui| {
                    ui.label(i18n::tr("Submitter"));
                    let resp = ui.add(
                        widgets::text_field(&mut submitter_buf)
                            .hint_text(i18n::tr("Your name for the community table"))
                            .desired_width(f32::INFINITY),
                    );
                    resp.on_hover_text(i18n::wrap_tip(
                        &i18n::tr(
                            "One word, up to 40 characters. Shown in the public benchmark table.",
                        ),
                        50,
                    ));
                });
            }

            ui.add_space(2.0);
            ui.label(i18n::tr("Arguments (editable)"));
            let args_enabled = !running && !is_community;
            ui.add_enabled(
                args_enabled,
                // Flat field without any outline (user request 31.12.2026:
                // «убрать рамку поля „Параметры“»): the builder frame
                // overrides the themed hover/focus accent stroke too.
                widgets::text_field(&mut args_buf)
                    .desired_width(f32::INFINITY)
                    .frame(
                        egui::Frame::new()
                            .fill(egui::Color32::TRANSPARENT)
                            .stroke(egui::Stroke::NONE),
                    ),
            );
            if !cmd_text.is_empty() {
                ui.add(egui::Label::new(RichText::new(&cmd_text).monospace()).wrap());
            }

            // Framed QTabBar-style tabs connected to a bordered pane.
            ui.add_space(2.0);
            let specs = [
                widgets::TabSpec::new(i18n::tr("Results"))
                    .icon(crate::ui::vector_icons::VectorIcon::Check),
                widgets::TabSpec::new(i18n::tr("History"))
                    .icon(crate::ui::vector_icons::VectorIcon::History),
                widgets::TabSpec::new(i18n::tr("Log"))
                    .icon(crate::ui::vector_icons::VectorIcon::Logs),
            ];
            let selected_idx = match self.tab {
                BenchTab::Results => 0,
                BenchTab::History => 1,
                BenchTab::Log => 2,
            };
            // Same execution as the Overview tab row (user request
            // 31.12.2026: «как табы на странице Обзор»): legacy chips +
            // tab_pane, no strip band.
            let bar = widgets::tab_bar_legacy(ui, "bench_tabs", &specs, selected_idx);
            if let Some(idx) = bar.clicked {
                tab_clicked.set(Some(match idx {
                    0 => BenchTab::Results,
                    1 => BenchTab::History,
                    _ => BenchTab::Log,
                }));
            }
            widgets::tab_pane(ui, &bar, |ui| {
                self.render_tab_content(ui, &mut actions, embedded);
            });
        };
        if embedded {
            // Overview-like page area (user request 31.12.2026: «делай как
            // в Обзор», «не надо рамка в рамке в рамке»): a flat page-coloured
            // backdrop WITHOUT its own rounded frame, so the legacy tab row
            // and the single tab_pane card read exactly like the Overview
            // page (selected chip and pane card stay visible against it).
            // User request 01.01.2027 («зачем цвета для отдельной страницы?!
            // все должно быть унифицированно!»): the backdrop is the SAME
            // page tone every other page sits on — no Benchmark-specific
            // color token.
            let area = ui.available_rect_before_wrap();
            let bench_bg: egui::Color32 = crate::ui::widgets::page_fill(ui);
            ui.painter().rect_filled(area, 0, bench_bg);
            // No wrapper margin: the tab row and the tab_pane card span the
            // full width like the Overview tab panes (user request
            // 31.12.2026: «сделай стандартные» отступы нижнего блока).
            body(ui);
        } else {
            egui::CentralPanel::no_frame().show(ui, body);
        }

        if args_buf != self.args_text {
            self.args_text = args_buf;
        }
        if submitter_buf != self.submitter {
            self.submitter = submitter_buf;
        }
        if let Some(idx) = preset_clicked.get() {
            self.select_preset(idx);
        }
        if let Some(tab) = tab_clicked.get() {
            actions.tab = Some(tab);
        }
        actions
    }

    fn handle_actions(&mut self, actions: UiActions) {
        // Base-UI actions.
        {
            if let Some(tab) = actions.tab {
                self.tab = tab;
            }
            if let Some(col) = actions.sort_click {
                self.on_history_header_sort(col);
            }
            if let Some(rec) = actions.history_pick.clone() {
                self.pick_history(&rec);
            }
            if let Some(rec) = actions.ctx_export.clone() {
                self.selected_history_key = Some(record_key(&rec));
                self.open_export_history(&rec);
            }
            if let Some(rec) = actions.ctx_delete.clone() {
                self.selected_history_key = Some(record_key(&rec));
                self.open_delete_confirm(&rec);
            }
            if actions.history_del_clicked {
                if let Some(rec) = self.selected_history_record().cloned() {
                    self.open_delete_confirm(&rec);
                }
            }
            if actions.history_exp_clicked {
                if let Some(rec) = self.selected_history_record().cloned() {
                    self.open_export_history(&rec);
                }
            }
            if actions.export_last {
                self.open_export_last();
            }
            if actions.run_stop {
                self.on_run_button();
            }
        }
    }

    fn run_modal_action(&mut self, action: ModalAction) {
        match action {
            ModalAction::Dismiss => {}
            ModalAction::RunBench { stopped_engine } => {
                self.execute_run(stopped_engine);
            }
            ModalAction::RestartEngine => {
                if let Err(err) = super::start_backend_current(&self.shared) {
                    let cfg = self.shared.config();
                    let service = if cfg.service.trim().is_empty() {
                        paths::DEFAULT_SERVICE.to_string()
                    } else {
                        cfg.service.trim().to_string()
                    };
                    let body = i18n::tr_f(
                        "Failed to start {service}: {err}",
                        &[("service", &service), ("err", &err)],
                    );
                    crate::notify::notify(&service, &body);
                }
            }
            ModalAction::DeleteHistory { run_dir } => {
                bench::delete_bench_run(&self.model_name, &run_dir);
                self.reload_history();
            }
        }
    }

    fn render_tab_content(&mut self, ui: &mut Ui, actions: &mut UiActions, embedded: bool) {
        let avail_h = ui.available_height().max(80.0);
        match self.tab {
            BenchTab::Results => {
                egui::ScrollArea::vertical()
                    .id_salt("bench_results_scroll")
                    .auto_shrink([false, false])
                    .max_height(avail_h)
                    .show(ui, |ui| {
                        if let Some(outcome) = self.view_result.clone() {
                            render_result(ui, &outcome);
                        } else {
                            ui.add(egui::Label::new(
                                RichText::new(i18n::tr("The result will appear here after a run."))
                                    .weak(),
                            ));
                        }
                    });
            }
            BenchTab::History => {
                self.render_history_tab(ui, actions, avail_h, embedded);
            }
            BenchTab::Log => {
                let lines = self.log_lines.clone();
                let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 2.0;
                let stick = self.running;
                let log_color = ui.visuals().text_color();
                egui::ScrollArea::both()
                    .id_salt("bench_log_scroll")
                    .auto_shrink([false, false])
                    .max_height(avail_h)
                    .stick_to_bottom(stick)
                    .show_rows(ui, row_h, lines.len(), |ui, range| {
                        for i in range {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(lines[i].as_str())
                                        .monospace()
                                        .color(log_color),
                                )
                                .wrap_mode(egui::TextWrapMode::Extend)
                                .selectable(false),
                            );
                        }
                    });
            }
        }
    }

    fn render_history_tab(
        &mut self,
        ui: &mut Ui,
        actions: &mut UiActions,
        avail_h: f32,
        embedded: bool,
    ) {
        let _ = avail_h;
        let labels: [String; 5] = [
            i18n::tr("Mode"),
            i18n::tr("Model"),
            i18n::tr("When"),
            i18n::tr("Duration"),
            i18n::tr("Folder"),
        ];
        let history = self.history.clone();
        let selected_key = self.selected_history_key.clone();
        let sort_col = self.hist_sort_col;
        let sort_desc = self.hist_sort_desc;
        let export_txt = i18n::tr("Export");
        let delete_txt = i18n::tr("Delete");
        let ctx_actions: [(&str, &str); 2] = [
            (export_txt.as_str(), "export"),
            (delete_txt.as_str(), "delete"),
        ];
        let ui_rows: Vec<UiRow> = history
            .iter()
            .map(|rec| {
                let label = self.history_preset_label(rec);
                let model = if rec.model.is_empty() {
                    if self.model_name.is_empty() {
                        "—".to_string()
                    } else {
                        self.model_name.clone()
                    }
                } else {
                    rec.model.clone()
                };
                let state = if rec.ok {
                    i18n::tr("Done")
                } else if rec.cancelled {
                    i18n::tr("Stopped")
                } else {
                    i18n::tr("Failed")
                };
                let dur_text = bench::format_bench_elapsed(rec.dur);
                let folder = rec.run_dir.clone().unwrap_or_default();
                let color = if !rec.ok {
                    if rec.cancelled {
                        crate::ui::theme::current(ui).tokens.weak_text.into()
                    } else {
                        crate::ui::theme::current(ui).tokens.error.into()
                    }
                } else {
                    ui.visuals().text_color()
                };
                let cells = [
                    UiCell::new(label).color(color),
                    UiCell::new(model).color(color).tip_text(state.clone()),
                    UiCell::new(rec.when.clone())
                        .color(color)
                        .tip_text(state.clone()),
                    UiCell::new(dur_text).color(color).tip_text(state.clone()),
                    UiCell::new(folder.clone()).color(color).tip_text(folder),
                ];
                UiRow::new(cells.to_vec())
            })
            .collect();

        // The Delete/Export row moved to the unified top toolbar
        // (user request 26.12.2026).

        let selected_idx = selected_key
            .as_ref()
            .and_then(|key| history.iter().position(|r| record_key(r) == *key));

        let mut picked_idx: Option<usize> = None;
        let mut ctx_hit: Option<(usize, String)> = None;
        let history_frame = egui::Frame::new().inner_margin(egui::Margin::same(6));
        let history_body = |ui: &mut Ui| {
            if history.is_empty() {
                ui.label(RichText::new(i18n::tr("No history yet.")).weak());
                return;
            }
            let (outcome, _kbd_region) = widgets::keyboard_region(ui, "bench_history_kbd", |ui| {
                widgets::table(
                    ui,
                    &mut self.history_table,
                    TableConfig::new("bench_history", &labels, &ui_rows)
                    .selected(selected_idx)
                    .sort(sort_col.map(|c| (c, sort_desc)))
                    .sortable(true)
                    // Original: ResizeToContents for cols 0-3, Folder
                    // (col 4) stretches; others are manually resizable and
                    // double-click auto-fits.
                    .stretch(Some(4))
                    .selectable(true)
                    .row_height(24.0)
                    .header_height(26.0)
                    .min_col(60.0)
                    .max_height(Some(ui.available_height().max(70.0)))
                    // The history table sits inside the tab pane: mask
                    // the rounded corners with the pane fill, not the
                    // page background.
                    .corner_bg(widgets::pane_fill(ui))
                    .context(&ctx_actions),
                )
            });
            // Keyboard navigation (user request 02.01.2027): arrows / Tab
            // page the selected run, scrolled into view.
            let (up, down, tab, shift_tab) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::ArrowUp),
                    i.key_pressed(egui::Key::ArrowDown),
                    i.key_pressed(egui::Key::Tab) && !i.modifiers.shift,
                    i.key_pressed(egui::Key::Tab) && i.modifiers.shift,
                )
            });
            let tab_gate = ui
                .input(|i| i.pointer.hover_pos())
                .and_then(|p| outcome.row_rects.iter().position(|r| r.contains(p)))
                .is_some();
            if ((up || down) || (tab_gate && (tab || shift_tab))) && !history.is_empty() {
                let cur = selected_idx.unwrap_or(usize::MAX);
                let next = if down || (tab_gate && tab) {
                    if cur == usize::MAX {
                        0
                    } else {
                        (cur + 1).min(history.len() - 1)
                    }
                } else if cur == usize::MAX {
                    history.len() - 1
                } else {
                    cur.saturating_sub(1)
                };
                if let Some(rec) = history.get(next) {
                    self.selected_history_key = Some(record_key(rec));
                }
                if let Some(rect) = outcome.row_rects.get(next) {
                    ui.scroll_to_rect(*rect, Some(egui::Align::Center));
                }
            }
            if let Some(col) = outcome.sort_click {
                actions.sort_click = Some(col);
            }
            if let Some(ri) = outcome.clicked_row {
                picked_idx = Some(ri);
            }
            ctx_hit = outcome.context_action;
        };
        if embedded {
            history_frame.show(ui, history_body);
        } else {
            egui::CentralPanel::default()
                .frame(history_frame)
                .show(ui, history_body);
        }
        if let Some(ri) = picked_idx {
            if let Some(rec) = history.get(ri).cloned() {
                actions.history_pick = Some(rec);
            }
        }
        if let Some((ri, id)) = ctx_hit {
            if let Some(rec) = history.get(ri).cloned() {
                match id.as_str() {
                    "export" => actions.ctx_export = Some(rec),
                    "delete" => actions.ctx_delete = Some(rec),
                    _ => {}
                }
            }
        }
    }
}

fn preset_mins_text(mins: (i64, i64)) -> String {
    let min = mins.0.to_string();
    let max = mins.1.to_string();
    i18n::tr_f("about {min}–{max} min", &[("min", &min), ("max", &max)])
}

fn bench_error_text(key: &str) -> String {
    match key {
        "bench_no_tool" => i18n::tr("basalt-bench not found next to the engine binary."),
        "bench_no_model" => i18n::tr("The model file is not available."),
        "bench_no_fixtures" => i18n::tr(
            "Benchmark fixtures are missing (data/bench: conv.ids, struct.ids, prose.ids).",
        ),
        "bench_submitter_bad" => {
            i18n::tr("The submitter must be one word up to 40 characters, no spaces.")
        }
        other => i18n::tr(other),
    }
}

fn record_key(rec: &BenchRecord) -> String {
    rec.run_dir
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{}|{}|{}", rec.preset, rec.when, rec.model))
}

fn render_result(ui: &mut Ui, outcome: &RunOutcome) {
    let red: Color32 = crate::ui::theme::current(ui).tokens.error.into();
    if let Some(err) = &outcome.err {
        ui.label(RichText::new(i18n::tr("Error")).strong().color(red));
        ui.add_space(4.0);
        ui.add(egui::Label::new(RichText::new(err).monospace()).wrap());
        return;
    }
    if outcome.cancelled {
        ui.label(RichText::new(i18n::tr("The benchmark was stopped.")).strong());
    } else if outcome.ok {
        let dur = bench::format_bench_elapsed(outcome.dur);
        let text = i18n::tr_f("Benchmark finished in {dur}.", &[("dur", &dur)]);
        ui.label(RichText::new(text).strong());
    } else {
        let text = i18n::tr_f(
            "The benchmark failed (exit code {code}).",
            &[("code", &outcome.code.to_string())],
        );
        ui.label(RichText::new(text).strong().color(red));
    }
    ui.add_space(4.0);

    let parsed = bench::parse_bench_result(&outcome.preset, &outcome.text);
    let head: Vec<(String, String)> = parsed
        .json
        .as_ref()
        .map(bench::bench_headline)
        .unwrap_or_default();
    if !head.is_empty() {
        egui::Grid::new("bench_result_facts")
            .num_columns(2)
            .spacing([18.0, 3.0])
            .show(ui, |ui| {
                for (k, v) in head {
                    ui.label(RichText::new(k).monospace());
                    ui.label(RichText::new(v).monospace().strong());
                    ui.end_row();
                }
            });
        ui.add_space(4.0);
    }
    if parsed.json.is_none() && !parsed.text.trim().is_empty() {
        let text = tail_chars(&parsed.text, 8000);
        ui.add(egui::Label::new(RichText::new(text).monospace()).wrap());
    } else if parsed.json.is_some() {
        if let Some(dir) = &outcome.run_dir {
            let body = i18n::tr_f(
                "Logs are kept in {dir}.",
                &[("dir", &dir.to_string_lossy())],
            );
            ui.label(body);
        }
    }
}

fn tail_chars(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let start = chars.len().saturating_sub(max_chars);
    chars[start..].iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_chars_keeps_the_last_suffix() {
        assert_eq!(tail_chars("abcdef", 3), "def");
        assert_eq!(tail_chars("abc", 10), "abc");
        assert_eq!(tail_chars("", 5), "");
    }

    #[test]
    fn error_texts_match_original_keys() {
        assert!(bench_error_text("bench_no_tool").contains("basalt-bench"));
        assert_eq!(bench_error_text("unknown-key"), "unknown-key");
        assert!(bench_error_text("bench_no_fixtures").contains("conv.ids"));
    }

    #[test]
    fn embedded_render_has_no_model_heading_and_ignores_escape() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let mut app = BenchApp {
            shared,
            model_name: "HiddenModel".to_string(),
            model_path: PathBuf::from("/tmp/HiddenModel.basalt"),
            tools: BenchTools::default(),
            presets: Vec::new(),
            preset_lang: i18n::current_lang(),
            selected: None,
            args_text: String::new(),
            submitter: String::new(),
            tab: BenchTab::Results,
            running: false,
            job: None,
            log_prefix: None,
            log_lines: Vec::new(),
            elapsed_secs: None,
            last_run: None,
            view_result: None,
            history: Vec::new(),
            history_table: TableState::default(),
            hist_sort_col: None,
            hist_sort_desc: false,
            selected_history_key: None,
            modal_rx: None,
            pending_modal_action: None,
            export_rx: None,
            export_text: None,
            cfg_gen: 0,
            should_close: false,
        };
        let ctx = egui::Context::default();
        let size = egui::vec2(900.0, 600.0);
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: Some(egui::Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }],
            ..Default::default()
        };
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| app.render_embedded(ui));
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        // The embedded body sits on the SAME page tone every other page uses
        // (user request 01.01.2027: «все должно быть унифицированно» — no
        // Benchmark-specific backdrop color); the inner tab row uses the
        // Overview execution: legacy chips, no strip band.
        let page_dark = egui::Color32::from_rgb(0x0F, 0x10, 0x12);
        let strip_dark = egui::Color32::from_rgb(0x14, 0x16, 0x1A);
        let legacy_chip_dark = egui::Color32::from_rgb(47, 50, 57);
        assert!(
            out.shapes.iter().any(|sh| matches!(
                &sh.shape,
                egui::epaint::Shape::Rect(r) if r.fill == page_dark && r.stroke.width == 0.0
            )),
            "flat bench backdrop missing"
        );
        assert!(
            !out.shapes.iter().any(|sh| matches!(
                &sh.shape,
                egui::epaint::Shape::Rect(r)
                    if r.fill == page_dark
                        && r.stroke.width == 0.0
                        && r.corner_radius == widgets::tab_pane_corner_radius()
            )),
            "the backdrop must stay a flat area, not a rounded card"
        );
        assert!(
            !out.shapes.iter().any(|sh| matches!(
                &sh.shape,
                egui::epaint::Shape::Rect(r) if r.fill == strip_dark && r.stroke.width == 0.0
            )),
            "no strip band on the Overview-style row"
        );
        assert!(
            out.shapes.iter().any(|sh| matches!(
                &sh.shape,
                egui::epaint::Shape::Rect(r) if r.fill == legacy_chip_dark
            )),
            "legacy chips (Overview style) missing"
        );
        // The bottom block spans the full width (standard Overview-like
        // margins, no wrapper padding): the tab_pane card edges coincide
        // with the backdrop edges.
        let pane_tone = egui::Color32::from_rgb(0x22, 0x26, 0x2A);
        let bg_rect = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) if r.fill == page_dark && r.stroke.width == 0.0 => {
                    Some(r.rect)
                }
                _ => None,
            })
            .next()
            .expect("backdrop rect");
        let pane_card = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r)
                    if r.fill == pane_tone
                        && r.corner_radius == widgets::tab_pane_corner_radius()
                        && r.rect.width() > 400.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .next()
            .expect("tab_pane card rect");
        assert!(
            (pane_card.left() - bg_rect.left()).abs() < 1.0
                && (pane_card.right() - bg_rect.right()).abs() < 1.0,
            "bottom block must keep standard full-width margins: {pane_card:?} vs {bg_rect:?}"
        );
        let joined = texts.join(" | ");
        assert!(
            !joined.contains("HiddenModel"),
            "embedded Benchmark must not repeat the model heading: {joined}"
        );
        assert!(joined.contains(&i18n::tr("Run mode")), "{joined}");
        assert!(joined.contains(&i18n::tr("Results")), "{joined}");
        assert!(joined.contains(&i18n::tr("History")), "{joined}");
        assert!(joined.contains(&i18n::tr("Log")), "{joined}");
        assert!(
            !app.should_close,
            "Escape belongs to the enclosing window in embedded mode"
        );
    }

    /// End-to-end dialog lifecycle against a fake `basalt-bench`: spawn, live
    /// log tail, parsed result, `result.txt`, history record and active-job
    /// release. Ignored by default because it writes through `HOME`; run with
    /// a temporary `HOME` (see the bench runtime command in the plan).
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "writes under HOME; run with a temporary HOME"]
    async fn execute_run_tracks_logs_and_records_history() {
        let home = crate::paths::home_dir();
        assert!(
            home.starts_with("/tmp") || home.starts_with("/private/tmp"),
            "run with HOME set to a temp directory, got {home:?}"
        );
        let cfg_dir = crate::paths::config_dir();
        let _ = std::fs::remove_dir_all(cfg_dir.join("bench"));
        let _ = std::fs::remove_file(crate::paths::bench_history_path());

        let bin_dir = home.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let script = bin_dir.join("basalt-bench");
        std::fs::write(
            &script,
            "#!/bin/sh\necho 'bench-start' >&2\nsleep 0.6\necho 'bench-second' >&2\nprintf '{\"tps\": 12.34}\\n'\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let fixtures = home.join("fixtures");
        std::fs::create_dir_all(&fixtures).unwrap();
        for name in ["conv.ids", "struct.ids", "prose.ids"] {
            std::fs::write(fixtures.join(name), b"x").unwrap();
        }
        let model = home.join("models").join("QwenFake.basalt");
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        std::fs::write(&model, b"fake").unwrap();

        let tools = BenchTools {
            bench: Some(script),
            fixtures,
            fixtures_ok: true,
        };
        let presets = bench::bench_presets(&tools);
        let cfg = crate::config::Config::default();
        let shared = crate::ui::new_context(
            cfg,
            crate::sudo::Sudo::new(""),
            tokio::runtime::Handle::current(),
        );
        let mut app = BenchApp {
            shared,
            model_name: "QwenFake".to_string(),
            model_path: model,
            tools,
            presets: presets.clone(),
            preset_lang: i18n::current_lang(),
            selected: Some(0),
            args_text: presets[0].args.join(" "),
            submitter: String::new(),
            tab: BenchTab::Results,
            running: false,
            job: None,
            log_prefix: None,
            log_lines: Vec::new(),
            elapsed_secs: None,
            last_run: None,
            view_result: None,
            history: Vec::new(),
            history_table: TableState::default().with_key("bench.history"),
            hist_sort_col: None,
            hist_sort_desc: false,
            selected_history_key: None,
            modal_rx: None,
            pending_modal_action: None,
            export_rx: None,
            export_text: None,
            cfg_gen: 0,
            should_close: false,
        };
        app.execute_run(false);
        assert!(app.running);
        assert!(active_job().is_some());

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut saw_start_log = false;
        while app.running && Instant::now() < deadline {
            app.poll();
            if app.log_lines.iter().any(|l| l.contains("bench-start")) {
                saw_start_log = true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!app.running, "run did not finish within 10s");
        assert!(saw_start_log, "live log tail never exposed bench-start");
        assert!(active_job().is_none());
        assert_eq!(app.tab, BenchTab::Results);
        let outcome = app.last_run.as_ref().expect("last_run set");
        assert!(outcome.ok, "outcome: {outcome:?}");
        assert!(outcome.text.contains("bench-second"), "{}", outcome.text);
        assert!(outcome.text.contains("\"tps\": 12.34"), "{}", outcome.text);
        let run_dir = outcome.run_dir.clone().expect("run_dir");
        assert!(run_dir.join("result.txt").is_file());
        assert_eq!(app.history.len(), 1);
        assert_eq!(app.history[0].preset, "quick");
        assert_eq!(app.history[0].model, "QwenFake");
        assert!(app.history[0].ok);
        assert!(crate::paths::bench_history_path().is_file());

        // A run stopped by the dialog closing mid-flight must kill the child
        // and still record a cancelled history entry.
        app.execute_run(false);
        assert!(app.running);
        assert!(cancel_active_bench_and_wait(Duration::from_secs(5)));
        app.poll();
        assert!(!app.running);
        assert_eq!(app.history.len(), 2);
        assert!(app.history[0].cancelled);
        assert!(!app.history[0].ok);
    }
}
