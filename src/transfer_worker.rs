//! Standalone model-download worker process.
//!
//! Model transfers must survive closing the Models Manager window: a transfer
//! used to run inside that dialog's tokio runtime, so closing the window
//! exited the process and silently killed every download (the `.part` on disk
//! still looked "in progress"). This module moves downloads into a dedicated
//! `basalt-manager --transfer-worker` process shared by all downloads, with
//! file-based IPC so it is independent of any window and works on Windows too.
//!
//! Protocol (in the per-user temp directory):
//!   queue/*.json  requests written by UI processes (Start{name,spec} /
//!                 Cancel{name}); the worker deletes each file after reading it.
//!   state.json    latest snapshot written atomically by the worker; UI and the
//!                 tray host read it. Persists after the worker exits so the
//!                 final Done/Failed/Cancelled states are never lost.
//!   worker.pid    live worker PID; absence/FN dead insertion triggers spawn.
//!   lock          single-instance worker lock (`flock` / Windows mutex).
//!
//! The worker exits once all jobs are terminal and no request is pending: its
//! only task is to finish downloads, then the process disappears. Multiple
//! downloads share the same worker process.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::transfer::{self, TransferPhase, TransferSpec, TransferState};
use crate::ui::Shared;

const STATE_FILE: &str = "state.json";
const PID_FILE: &str = "worker.pid";
#[cfg(unix)]
const LOCK_FILE: &str = "worker.lock";
const QUEUE_DIR: &str = "queue";

/// One worker IPC request (queue file).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WorkerRequest {
    Start { name: String, spec: TransferSpec },
    Cancel { name: String },
}

/// One job in the published worker snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerJob {
    pub name: String,
    pub state: TransferState,
}

/// Snapshot of every job started by this worker process (active + terminal
/// until the worker exits).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WorkerSnapshot {
    pub pid: u32,
    pub epoch: u64,
    pub updated_ms: u128,
    pub jobs: Vec<WorkerJob>,
}

/// Whether the worker process that wrote `snap` is still alive.
pub fn snapshot_alive(snap: &WorkerSnapshot) -> bool {
    pid_alive(snap.pid)
}

/// Phase helper: a transfer is still in progress.
pub fn phase_active(p: TransferPhase) -> bool {
    matches!(
        p,
        TransferPhase::Pending | TransferPhase::Running | TransferPhase::Reconnecting
    )
}

/// Directory holding the worker's queue/state files.
pub fn worker_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("BASALT_MANAGER_TRANSFER_DIR") {
        return PathBuf::from(dir);
    }
    crate::platform::temp_dir().join(format!(
        "basalt-manager-transfer-{}",
        crate::platform::user_token()
    ))
}

fn queue_dir() -> PathBuf {
    worker_dir().join(QUEUE_DIR)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> bool {
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    if std::fs::write(&tmp, bytes).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}

fn write_snapshot(dir: &Path, snap: &WorkerSnapshot) -> bool {
    let Ok(bytes) = serde_json::to_vec(snap) else {
        return false;
    };
    write_atomic(&dir.join(STATE_FILE), &bytes)
}

/// Read the latest worker snapshot (`None` when absent/unreadable).
pub fn read_snapshot() -> Option<WorkerSnapshot> {
    read_snapshot_at(&worker_dir())
}

fn read_snapshot_at(dir: &Path) -> Option<WorkerSnapshot> {
    let text = std::fs::read(dir.join(STATE_FILE)).ok()?;
    serde_json::from_slice::<WorkerSnapshot>(&text).ok()
}

static REQ_COUNTER: AtomicU64 = AtomicU64::new(0);

fn enqueue(req: &WorkerRequest) -> bool {
    let dir = queue_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let Ok(bytes) = serde_json::to_vec(req) else {
        return false;
    };
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let n = REQ_COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = format!(
        "{:020}-{:010}-{:04}.json",
        nanos,
        std::process::id() as u64 % 1_000_000_000,
        n
    );
    let path = dir.join(name);
    write_atomic(&path, &bytes)
}

fn read_pid_file(dir: &Path) -> Option<u32> {
    std::fs::read_to_string(dir.join(PID_FILE))
        .ok()
        .and_then(|t| t.trim().parse::<u32>().ok())
}

/// Whether a process with `pid` is alive (cross-platform local helper).
fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        crate::platform::process::alive(pid)
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        if pid == 0 {
            return false;
        }
        unsafe {
            let handle = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(h) => h,
                Err(_) => return false,
            };
            let mut code = 0u32;
            let alive =
                GetExitCodeProcess(handle, &mut code).is_ok() && code == STILL_ACTIVE.0 as u32;
            let _ = CloseHandle(handle);
            alive
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

fn terminate_pid(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // Guard against a recycled PID: only terminate our own worker process.
        let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).ok();
        if let Some(raw) = cmd {
            let joined = String::from_utf8_lossy(&raw).replace('\0', " ");
            if !joined.contains("--transfer-worker") {
                return false;
            }
        }
        crate::platform::process::terminate(pid)
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
        unsafe {
            let handle = match OpenProcess(PROCESS_TERMINATE, false, pid) {
                Ok(h) => h,
                Err(_) => return false,
            };
            let ok = TerminateProcess(handle, 1).is_ok();
            let _ = CloseHandle(handle);
            ok
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

fn worker_alive() -> bool {
    read_pid_file(&worker_dir()).is_some_and(pid_alive)
}

fn ensure_worker() -> bool {
    let dir = worker_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Some(pid) = read_pid_file(&dir) {
        if pid_alive(pid) {
            return true;
        }
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let mut cmd = crate::platform::hidden_command(exe);
    cmd.arg("--transfer-worker")
        .env_remove("BASALT_MANAGER_CHILD")
        .env_remove("BASALT_MANAGER_PARENT_PID")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Own process group: closing the Models window (or Ctrl-C in a test
        // shell) must never take the shared download worker down.
        cmd.process_group(0);
    }
    match cmd.spawn() {
        Ok(_) => true,
        Err(e) => {
            crate::util::warn(&format!("transfer worker spawn: {e}"));
            false
        }
    }
}

/// Submit a download job. `name` is the unique transfer key (model/part name).
/// Starts the worker process lazily if none is alive.
pub fn submit(name: &str, spec: TransferSpec) -> bool {
    if !enqueue(&WorkerRequest::Start {
        name: name.to_string(),
        spec,
    }) {
        return false;
    }
    ensure_worker()
}

/// Ask the worker to cancel a running job by name.
pub fn cancel(name: &str) -> bool {
    if !worker_alive() {
        return false;
    }
    enqueue(&WorkerRequest::Cancel {
        name: name.to_string(),
    })
}

/// Stop the worker process (manager quit); partial files stay resumable.
pub fn stop_worker() {
    let dir = worker_dir();
    let Some(pid) = read_pid_file(&dir) else {
        return;
    };
    if pid_alive(pid) {
        let _ = terminate_pid(pid);
    }
    let _ = std::fs::remove_file(dir.join(PID_FILE));
}

/// Host/tray side poll: publish the worker snapshot's active transfers into
/// the shared tray tooltip counters/details. The tray host calls this from its
/// loop, so activity survives closing the Models window (and stale snapshots
/// from a crashed worker never keep the tray spinning).
pub fn poll_host(shared: &Shared) {
    let dir = worker_dir();
    poll_host_at(shared, &dir);
}

fn poll_host_at(shared: &Shared, dir: &Path) {
    let Some(snap) = read_snapshot_at(dir) else {
        shared.transfers.store(0, Ordering::SeqCst);
        if let Ok(mut cur) = shared.transfer_details.lock() {
            cur.clear();
        }
        return;
    };
    let alive = pid_alive(snap.pid);
    let mut active = 0usize;
    let mut jobs: Vec<(String, String)> = Vec::new();
    if alive {
        for job in &snap.jobs {
            if !phase_active(job.state.phase) {
                continue;
            }
            active += 1;
            let detail = if !job.state.status.trim().is_empty() {
                job.state.status.trim().to_string()
            } else if job.state.pct > 0.0 {
                format!("{}%", job.state.pct.round() as u32)
            } else {
                String::new()
            };
            jobs.push((job.name.clone(), detail));
        }
    }
    shared.transfers.store(active, Ordering::SeqCst);
    if let Ok(mut cur) = shared.transfer_details.lock() {
        *cur = jobs;
    }
}

// ---------------------------------------------------------------------------
// Worker process side (`--transfer-worker`).
// ---------------------------------------------------------------------------

/// Single-instance lock held for the worker's lifetime. Unix `flock`; Windows
/// named mutex per user token. Retries briefly to close the race where the
/// previous worker is just exiting while a fresh Start request was appended.
enum WorkerLock {
    #[cfg(unix)]
    #[allow(dead_code)]
    File(std::fs::File),
    #[cfg(windows)]
    Mutex(windows::Win32::Foundation::HANDLE),
}

impl Drop for WorkerLock {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            let WorkerLock::Mutex(h) = self;
            use windows::Win32::Foundation::CloseHandle;
            unsafe {
                let _ = CloseHandle(*h);
            };
        }
    }
}

fn acquire_worker_lock(dir: &Path) -> Option<WorkerLock> {
    if std::fs::create_dir_all(dir).is_err() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let path = dir.join(LOCK_FILE);
        // 40 × 50 ms ≈ 2 s: covers `submit` racing an exiting worker.
        for _ in 0..40 {
            let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .open(&path)
            else {
                return None;
            };
            unsafe {
                use std::io::Write as _;
                let rc = libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB);
                if rc == 0 {
                    let _ = file.set_len(0);
                    let _ = file.write_all(std::process::id().to_string().as_bytes());
                    let _ = file.flush();
                    return Some(WorkerLock::File(file));
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS};
        use windows::Win32::System::Threading::CreateMutexW;
        use windows::core::HSTRING;
        let name = HSTRING::from(format!(
            "basalt-manager-transfer-{}",
            crate::platform::user_token()
        ));
        for _ in 0..20 {
            let handle = unsafe { CreateMutexW(None, false, &name) };
            match handle {
                Ok(h) => {
                    let err = unsafe { windows::Win32::Foundation::GetLastError() };
                    if err == ERROR_ALREADY_EXISTS {
                        unsafe {
                            let _ = CloseHandle(h);
                        };
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    }
                    return Some(WorkerLock::Mutex(h));
                }
                Err(_) => return None,
            }
        }
        None
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = dir;
        None
    }
}

struct JobRuntime {
    name: String,
    state: Arc<Mutex<TransferState>>,
    cancel: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
}

fn queue_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().map(|e| e == "json").unwrap_or(false))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

fn take_queue(dir: &Path) -> Vec<WorkerRequest> {
    let mut out = Vec::new();
    for path in queue_files(dir) {
        let parsed = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<WorkerRequest>(&b).ok());
        let _ = std::fs::remove_file(&path);
        if let Some(req) = parsed {
            out.push(req);
        }
    }
    out
}

/// Entry point for `--transfer-worker`: runs until every job is terminal and
/// the queue is empty, then exits (leaving the final snapshot on disk).
pub fn run_worker() -> ! {
    let cfg = crate::config::Config::load();
    crate::i18n::load_languages(Some(&cfg));
    crate::i18n::set_language(&cfg.lang, Some(&cfg));

    let dir = worker_dir();
    let Some(_lock) = acquire_worker_lock(&dir) else {
        // Another worker holds the lock; this duplicate just exits.
        std::process::exit(0);
    };
    let pid = std::process::id();
    let _ = std::fs::write(dir.join(PID_FILE), pid.to_string());
    let qdir = dir.join(QUEUE_DIR);
    let _ = std::fs::create_dir_all(&qdir);

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(_) => std::process::exit(1),
    };

    let epoch: u64 = {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        ((pid as u64) << 32) ^ nanos
    };
    let mut jobs: Vec<JobRuntime> = Vec::new();
    let mut last_publish = Instant::now() - Duration::from_millis(200);

    loop {
        // 1. Read and execute queued requests in timestamp order.
        let requests = take_queue(&qdir);
        if !requests.is_empty() {
            for req in requests {
                match req {
                    WorkerRequest::Start { name, spec } => {
                        // Replace only a terminal job of the same name; a live
                        // duplicate start is ignored (the UI already sees it).
                        if jobs
                            .iter()
                            .any(|j| j.name == name && !j.finished.load(Ordering::SeqCst))
                        {
                            continue;
                        }
                        jobs.retain(|j| !(j.name == name && j.finished.load(Ordering::SeqCst)));
                        let state = Arc::new(Mutex::new(TransferState::default()));
                        let cancel = Arc::new(AtomicBool::new(false));
                        let finished = Arc::new(AtomicBool::new(false));
                        let st = state.clone();
                        let ca = cancel.clone();
                        let fin = finished.clone();
                        rt.spawn(async move {
                            let _ = transfer::run_transfer(spec, st, ca).await;
                            fin.store(true, Ordering::SeqCst);
                        });
                        jobs.push(JobRuntime {
                            name,
                            state,
                            cancel,
                            finished,
                        });
                    }
                    WorkerRequest::Cancel { name } => {
                        if let Some(j) = jobs.iter().find(|j| j.name == name) {
                            if !j.finished.load(Ordering::SeqCst) {
                                j.cancel.store(true, Ordering::SeqCst);
                            }
                        }
                    }
                }
            }
            last_publish = Instant::now() - Duration::from_millis(200);
        }

        let active = jobs
            .iter()
            .filter(|j| !j.finished.load(Ordering::SeqCst))
            .count();

        // 2. Publish a snapshot every ~100 ms while jobs run; on the final
        //    terminal state publish immediately so UI/tray see the result even
        //    if the worker exits right after.
        if last_publish.elapsed() >= Duration::from_millis(100) || active == 0 {
            if !jobs.is_empty() {
                let mut sjobs = Vec::with_capacity(jobs.len());
                for j in &jobs {
                    let state = j.state.lock().map(|s| s.clone()).unwrap_or_default();
                    sjobs.push(WorkerJob {
                        name: j.name.clone(),
                        state,
                    });
                }
                let snap = WorkerSnapshot {
                    pid,
                    epoch,
                    updated_ms: SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0),
                    jobs: sjobs,
                };
                let _ = write_snapshot(&dir, &snap);
            }
            last_publish = Instant::now();
        }

        // 3. All downloads done: exit as soon as nothing is queued. Remove the
        //    pid file first, then re-check the queue, so a Start submitted in
        //    the tiny gap spawns a fresh worker instead of landing on a dead one.
        if active == 0 {
            let _ = std::fs::remove_file(dir.join(PID_FILE));
            if queue_files(&qdir).is_empty() {
                break;
            }
            let _ = std::fs::write(dir.join(PID_FILE), pid.to_string());
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    let _ = std::fs::remove_file(dir.join(PID_FILE));
    let _ = _lock; // keep lock alive until final cleanup
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    static TEST_DIR_SEQ: AtomicU32 = AtomicU32::new(0);

    fn probe_dir() -> PathBuf {
        let n = TEST_DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "bm-transfer-worker-test-{}-{}",
            std::process::id(),
            n
        ))
    }

    #[test]
    fn request_and_snapshot_roundtrip() {
        let dir = probe_dir();
        let qdir = dir.join("queue");
        let _ = std::fs::create_dir_all(&qdir);
        let spec = TransferSpec {
            url: "https://example.invalid/model.basalt".into(),
            dest: PathBuf::from("/tmp/model.basalt"),
            expected_oid: "abc".into(),
            expected_size: 123,
            resume: true,
            keep_prev: 2,
        };
        let req = WorkerRequest::Start {
            name: "m".into(),
            spec: spec.clone(),
        };
        let bytes = serde_json::to_vec(&req).unwrap();
        std::fs::write(qdir.join("0001.json"), bytes).unwrap();
        // A corrupt queue file must be dropped without breaking the batch.
        std::fs::write(qdir.join("0002.json"), b"{not json").unwrap();
        let got = take_queue(&qdir);
        assert_eq!(got.len(), 1);
        match &got[0] {
            WorkerRequest::Start { name, spec: s } => {
                assert_eq!(name, "m");
                assert_eq!(s.dest, spec.dest);
            }
            _ => panic!("wrong request variant"),
        }
        assert!(queue_files(&qdir).is_empty());

        let mut st = TransferState::default();
        st.phase = TransferPhase::Running;
        st.downloaded = 10;
        st.total = 20;
        st.pct = 50.0;
        st.status = "10 / 20".into();
        let snap = WorkerSnapshot {
            pid: 42,
            epoch: 7,
            updated_ms: 9,
            jobs: vec![WorkerJob {
                name: "m".into(),
                state: st.clone(),
            }],
        };
        write_snapshot(&dir, &snap);
        let back = read_snapshot_at(&dir).unwrap();
        assert_eq!(back.pid, 42);
        assert_eq!(back.epoch, 7);
        assert_eq!(back.jobs.len(), 1);
        assert_eq!(back.jobs[0].name, "m");
        assert_eq!(back.jobs[0].state.phase, TransferPhase::Running);
        assert_eq!(back.jobs[0].state.downloaded, 10);
        assert_eq!(back.jobs[0].state.pct, 50.0);
        assert_eq!(back.jobs[0].state.status, "10 / 20");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase_active_classification() {
        assert!(phase_active(TransferPhase::Pending));
        assert!(phase_active(TransferPhase::Running));
        assert!(phase_active(TransferPhase::Reconnecting));
        assert!(!phase_active(TransferPhase::Done));
        assert!(!phase_active(TransferPhase::Cancelled));
        assert!(!phase_active(TransferPhase::Failed));
    }

    #[test]
    fn cancel_request_serializes_name_only() {
        let req = WorkerRequest::Cancel {
            name: "part-1".into(),
        };
        let txt = serde_json::to_string(&req).unwrap();
        assert!(txt.contains("part-1"));
        let back: WorkerRequest = serde_json::from_str(&txt).unwrap();
        assert!(matches!(back, WorkerRequest::Cancel { name } if name == "part-1"));
    }

    #[test]
    fn host_poll_reads_active_jobs_and_ignores_dead_worker() {
        // Tray host consumes the worker snapshot directly, so tooltip/animation
        // keep running after the Models window closes.
        let dir = probe_dir();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let cfg = crate::config::Config::default();
        let shared = crate::ui::new_context(cfg, crate::sudo::Sudo::new(""), rt.handle().clone());
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut running = TransferState::default();
        running.phase = TransferPhase::Running;
        running.status = "42%".into();
        let snap = WorkerSnapshot {
            pid: std::process::id(),
            epoch: 3,
            updated_ms: 1,
            jobs: vec![
                WorkerJob {
                    name: "A.basalt".into(),
                    state: running.clone(),
                },
                WorkerJob {
                    name: "B.basalt".into(),
                    state: {
                        let mut s = TransferState::default();
                        s.phase = TransferPhase::Done;
                        s.status = "100%".into();
                        s
                    },
                },
            ],
        };
        write_snapshot(&dir, &snap);
        poll_host_at(&shared, &dir);
        assert_eq!(shared.transfers.load(Ordering::SeqCst), 1);
        let details = shared.transfer_details.lock().unwrap().clone();
        assert_eq!(details, vec![("A.basalt".to_string(), "42%".to_string())]);

        // Dead worker PID: a stale active snapshot must not keep the tray busy.
        let dead = WorkerSnapshot {
            pid: u32::MAX - 7,
            ..snap
        };
        write_snapshot(&dir, &dead);
        poll_host_at(&shared, &dir);
        assert_eq!(shared.transfers.load(Ordering::SeqCst), 0);
        assert!(shared.transfer_details.lock().unwrap().is_empty());

        // Missing snapshot clears everything too.
        let _ = std::fs::remove_dir_all(&dir);
        poll_host_at(&shared, &dir);
        assert_eq!(shared.transfers.load(Ordering::SeqCst), 0);
        assert!(shared.transfer_details.lock().unwrap().is_empty());
    }
}
