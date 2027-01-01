//! Startup engine-update scheduler (parity with original
//! `_start_update_checks`, `_apply_update_timer`, `_run_update_check`,
//! `_on_update_check_done`, `_offer_update`, `_flush_pending_update_checks`,
//! `_warm_engine_version` and the wizard close hook).
//!
//! Driven by the tray loop (daemon or in-process host) at its 50 ms tick. It
//! never blocks the UI thread: checks/warm/offers run in background workers,
//! and interactive prompts happen in a controller thread (`ui::install`).

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crate::engine_update;
use crate::paths;
use crate::ui::{Shared, install};

#[derive(Debug, Default)]
pub struct UpdateScheduler {
    initialized: bool,
    /// Configured interval (hours; 0 = disabled).
    interval_h: i64,
    /// First check 4000 ms after startup / wizard close.
    first_check_at: Option<Instant>,
    /// Recurring check timer (`hours * 3600 s`).
    next_recurring_at: Option<Instant>,
    /// Warm local version 1200 ms after startup.
    warm_at: Option<Instant>,
    warm_started: bool,
    warm_rx: Option<Receiver<String>>,
    /// One in-flight version check worker.
    in_flight: bool,
    check_rx: Option<Receiver<CheckResult>>,
    /// A check requested while the wizard/transfers were busy.
    pending_check: bool,
    /// Delayed check replay after wizard close / transfers settle (1500 ms).
    delayed_check_at: Option<Instant>,
    settle_at: Option<Instant>,
    pending_offer: Option<(String, String, String)>,
    /// Last offered remote version (`_update_prompted_version`).
    prompted_version: String,
    /// Wizard was open at the previous tick (close edge handling).
    wizard_was_open: bool,
}

#[derive(Debug, Clone)]
struct CheckResult {
    ok: bool,
    local: String,
    remote: String,
    url: String,
    #[allow(dead_code)]
    err: String,
}

impl UpdateScheduler {
    pub fn prompted_version(&self) -> &str {
        &self.prompted_version
    }
}

/// Pure version-check decision shared with tests: updated local version and
/// optional deferred offer (remote, url, local), honoring dedup.
#[derive(Debug, PartialEq, Eq)]
pub struct CheckDecision {
    pub new_local: Option<String>,
    pub offered: Option<(String, String, String)>,
    pub prompted: Option<String>,
}

pub fn update_check_decision(
    ok: bool,
    local: &str,
    remote: &str,
    url: &str,
    current: &str,
    prompted: &str,
) -> CheckDecision {
    let new_local = if ok && !local.is_empty() && local != current {
        Some(local.to_string())
    } else {
        None
    };
    if !ok || !engine_update::is_newer_version(remote, local) {
        return CheckDecision {
            new_local,
            offered: None,
            prompted: None,
        };
    }
    if remote == prompted {
        return CheckDecision {
            new_local,
            offered: None,
            prompted: None,
        };
    }
    CheckDecision {
        new_local,
        offered: Some((remote.to_string(), url.to_string(), local.to_string())),
        prompted: Some(remote.to_string()),
    }
}

/// Original `_apply_update_timer` under the scheduler lock. Applying an
/// interval only resets the recurring timer; it never schedules the startup
/// 4000 ms check.
fn apply_timer(st: &mut UpdateScheduler, hours: i64, now: Instant) {
    st.interval_h = hours.max(0);
    if st.interval_h > 0 {
        st.next_recurring_at = Some(now + Duration::from_secs((st.interval_h as u64) * 3600));
    } else {
        st.next_recurring_at = None;
    }
}

/// Original `_start_update_checks`: apply timer + schedule first check 4000 ms
/// when checks are enabled.
fn start_update_checks(st: &mut UpdateScheduler, hours: i64, now: Instant) {
    apply_timer(st, hours, now);
    st.first_check_at = if st.interval_h > 0 {
        Some(now + Duration::from_millis(4000))
    } else {
        None
    };
}

/// Called once at startup (host/daemon). `wizard_open_at_start` selects the
/// original branch: setup needed → wizard first and no update timer yet; warm
/// local version still scheduled at 1200 ms either way.
pub fn init(shared: &Shared, wizard_open_at_start: bool) {
    let hours = shared.with_config(|c| c.update_check_interval_h.max(0));
    let now = Instant::now();
    let mut st = shared.update.lock().unwrap();
    if st.initialized {
        return;
    }
    st.initialized = true;
    st.wizard_was_open = wizard_open_at_start;
    st.warm_at = Some(now + Duration::from_millis(1200));
    if wizard_open_at_start {
        st.interval_h = hours;
    } else {
        start_update_checks(&mut st, hours, now);
    }
}

/// Reset the wizard-close edge when the wizard closed: original
/// `_on_setup_wizard_closed` replays a pending check after 1500 ms, otherwise
/// re-runs `_start_update_checks`.
pub fn on_wizard_closed(shared: &Shared) {
    let hours = shared.with_config(|c| c.update_check_interval_h.max(0));
    let now = Instant::now();
    let mut st = shared.update.lock().unwrap();
    st.wizard_was_open = false;
    if st.pending_check {
        st.pending_check = false;
        st.delayed_check_at = Some(now + Duration::from_millis(1500));
    } else {
        start_update_checks(&mut st, hours, now);
    }
}

fn spawn_warm(shared: &Shared) -> Receiver<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let service = {
        let s = shared.with_config(|c| c.service.trim().to_string());
        if s.is_empty() {
            paths::DEFAULT_SERVICE.to_string()
        } else {
            s
        }
    };
    let sh = shared.clone();
    let rt = shared.rt.clone();
    rt.spawn(async move {
        let local = tokio::task::spawn_blocking(move || {
            engine_update::detect_local_engine_version(&service, &sh.sudo)
        })
        .await
        .ok()
        .unwrap_or_default();
        let _ = tx.send(local);
    });
    rx
}

fn spawn_check(shared: &Shared) -> Receiver<CheckResult> {
    let (tx, rx) = std::sync::mpsc::channel();
    let service = {
        let s = shared.with_config(|c| c.service.trim().to_string());
        if s.is_empty() {
            paths::DEFAULT_SERVICE.to_string()
        } else {
            s
        }
    };
    let sh = shared.clone();
    let rt = shared.rt.clone();
    rt.spawn(async move {
        let local = tokio::task::spawn_blocking({
            let sh = sh.clone();
            let service = service.clone();
            move || engine_update::detect_local_engine_version(&service, &sh.sudo)
        })
        .await
        .ok()
        .unwrap_or_default();
        let fetched = engine_update::fetch_remote_engine_info(paths::ENGINE_REPO_URL).await;
        let res = match fetched {
            Ok((remote, url)) => CheckResult {
                ok: true,
                local,
                remote,
                url: url.unwrap_or_default(),
                err: String::new(),
            },
            Err(err) => CheckResult {
                ok: false,
                local: String::new(),
                remote: String::new(),
                url: String::new(),
                err,
            },
        };
        let _ = tx.send(res);
    });
    rx
}

/// One 50 ms scheduler tick. `wizard_open` defers checks while the wizard is
/// open; `transfer_busy` defers checks and offers while downloads run.
pub fn tick(shared: &Shared, wizard_open: bool, transfer_busy: bool) {
    let now = Instant::now();
    let hours = shared.with_config(|c| c.update_check_interval_h.max(0));
    let mut actions: Vec<CheckAction> = Vec::new();
    let mut local_update: Option<String> = None;
    let mut warm_rx: Option<Receiver<String>> = None;
    {
        let mut st = shared.update.lock().unwrap();
        if !st.initialized {
            drop(st);
            init(shared, wizard_open);
            st = shared.update.lock().unwrap();
        }
        st.wizard_was_open = wizard_open;

        // Config-driven timer change (Settings saved): original `_apply_update_timer`.
        if st.interval_h != hours {
            apply_timer(&mut st, hours, now);
        }

        // 1. Warm local version at startup + 1200 ms (`_warm_engine_version`).
        if !st.warm_started && st.warm_at.map(|t| now >= t).unwrap_or(false) {
            st.warm_started = true;
            st.warm_at = None;
            warm_rx = Some(spawn_warm(shared));
        }
        if let Some(rx) = st.warm_rx.as_ref() {
            match rx.try_recv() {
                Ok(v) => {
                    if !v.trim().is_empty() {
                        local_update = Some(v.trim().to_string());
                    }
                    st.warm_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    st.warm_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = warm_rx {
            st.warm_rx = Some(rx);
        }

        // 2. In-flight update check finished.
        let current = shared
            .engine_version
            .lock()
            .map(|v| v.clone())
            .unwrap_or_default();
        if let Some(rx) = st.check_rx.as_ref() {
            if let Ok(res) = rx.try_recv() {
                st.check_rx = None;
                st.in_flight = false;
                let decision = update_check_decision(
                    res.ok,
                    &res.local,
                    &res.remote,
                    &res.url,
                    &current,
                    &st.prompted_version,
                );
                if let Some(v) = decision.new_local {
                    local_update = Some(v);
                }
                if let Some(p) = decision.prompted {
                    st.prompted_version = p;
                }
                if let Some((remote, url, local)) = decision.offered {
                    if transfer_busy
                        || shared.transfers.load(std::sync::atomic::Ordering::SeqCst) > 0
                    {
                        st.pending_offer = Some((remote, url, local));
                    } else {
                        actions.push(CheckAction::Offer(remote, url, local));
                    }
                }
            }
        }

        // 3. Flush deferred checks/offers 1500 ms after transfers settle.
        let busy = transfer_busy || shared.transfers.load(std::sync::atomic::Ordering::SeqCst) > 0;
        if !busy && (st.pending_offer.is_some() || st.pending_check) && st.settle_at.is_none() {
            st.settle_at = Some(now + Duration::from_millis(1500));
        }
        if st.settle_at.map(|t| now >= t).unwrap_or(false) {
            st.settle_at = None;
            if let Some((remote, url, local)) = st.pending_offer.take() {
                actions.push(CheckAction::Offer(remote, url, local));
            }
            if st.pending_check {
                st.pending_check = false;
                actions.push(CheckAction::Check);
            }
        }
        if st.delayed_check_at.map(|t| now >= t).unwrap_or(false) {
            st.delayed_check_at = None;
            actions.push(CheckAction::Check);
        }

        // 4. Startup first check (4000 ms) and recurring timer (hours * 3600 s).
        if st.first_check_at.map(|t| now >= t).unwrap_or(false) {
            st.first_check_at = None;
            actions.push(CheckAction::Check);
        }
        if let Some(due) = st.next_recurring_at {
            if now >= due {
                st.next_recurring_at =
                    Some(now + Duration::from_secs((st.interval_h.max(1) as u64) * 3600));
                actions.push(CheckAction::Check);
            }
        }

        // 5. Execute check actions (deferral rules of `_run_update_check`).
        for action in actions.clone() {
            if action == CheckAction::Check {
                if wizard_open || transfer_busy {
                    st.pending_check = true;
                    continue;
                }
                if st.in_flight {
                    continue;
                }
                st.in_flight = true;
                st.check_rx = Some(spawn_check(shared));
            }
        }
    }
    if let Some(v) = local_update {
        if let Ok(mut cur) = shared.engine_version.lock() {
            if cur.as_str() != v.as_str() {
                *cur = v;
            }
        }
    }
    for action in actions {
        if let CheckAction::Offer(remote, url, local) = action {
            install::request_update_offer(shared, remote, url, local);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CheckAction {
    Check,
    Offer(String, String, String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_check_updates_local_and_dedups_prompted_remote() {
        // Newer remote: offer once; prompted version suppresses repeats.
        let d = update_check_decision(true, "1.0", "1.1", "u", "1.0", "");
        assert_eq!(d.new_local, None);
        assert_eq!(d.offered, Some(("1.1".into(), "u".into(), "1.0".into())));
        assert_eq!(d.prompted.as_deref(), Some("1.1"));
        let dup = update_check_decision(true, "1.0", "1.1", "u", "1.0", "1.1");
        assert_eq!(dup.offered, None);
        assert_eq!(dup.prompted, None);
        // Local version arrived and differs → menu update.
        let loc = update_check_decision(true, "1.0", "0.9", "u", "", "");
        assert_eq!(loc.new_local.as_deref(), Some("1.0"));
        assert_eq!(loc.offered, None);
        // Failed check or non-newer remote → nothing.
        assert_eq!(
            update_check_decision(false, "1.0", "9.9", "u", "", "").offered,
            None
        );
        assert_eq!(
            update_check_decision(true, "1.2", "1.1", "u", "", "").offered,
            None
        );
        assert_eq!(
            update_check_decision(true, "1.1", "1.1", "u", "", "").offered,
            None
        );
    }

    #[test]
    fn scheduler_first_check_4000_recurring_hours_and_disable() {
        let mut st = UpdateScheduler::default();
        let now = Instant::now();
        st.initialized = true;
        start_update_checks(&mut st, 24, now);
        let first = st.first_check_at.unwrap();
        assert!((first - now).as_millis() >= 3990);
        let rec = st.next_recurring_at.unwrap();
        assert_eq!((rec - now).as_secs(), 24 * 3600);
        assert_eq!(st.interval_h, 24);
        // Binding saves only recurring timer; 0 disables both.
        apply_timer(&mut st, 0, now);
        assert!(st.next_recurring_at.is_none());
        assert_eq!(st.interval_h, 0);
        apply_timer(&mut st, 6, now);
        assert_eq!((st.next_recurring_at.unwrap() - now).as_secs(), 6 * 3600);
    }

    #[test]
    fn disabled_checks_never_start_first_check() {
        let mut st = UpdateScheduler::default();
        st.initialized = true;
        start_update_checks(&mut st, 0, Instant::now());
        assert!(st.first_check_at.is_none());
        assert!(st.next_recurring_at.is_none());
    }

    fn test_shared() -> (tokio::runtime::Runtime, Shared) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        (rt, shared)
    }

    #[test]
    fn wizard_start_defers_first_check_until_close_then_schedules_4000() {
        let (_rt, shared) = test_shared();
        init(&shared, true);
        {
            let st = shared.update.lock().unwrap();
            assert!(st.first_check_at.is_none());
            assert!(st.next_recurring_at.is_none());
            assert!(st.warm_at.is_some());
            assert_eq!(st.interval_h, 24);
        }
        // Close edge without a pending check: `_start_update_checks`.
        on_wizard_closed(&shared);
        let st = shared.update.lock().unwrap();
        let delay = (st.first_check_at.unwrap() - Instant::now()).as_millis() as i64;
        assert!((delay >= 3900 && delay <= 4100), "delay {delay}");
        assert!(st.next_recurring_at.is_some());
    }

    #[test]
    fn wizard_close_with_pending_check_replays_after_1500_and_not_4000() {
        let (_rt, shared) = test_shared();
        init(&shared, true);
        shared.update.lock().unwrap().pending_check = true;
        on_wizard_closed(&shared);
        let st = shared.update.lock().unwrap();
        assert!(st.pending_check == false);
        assert!(st.first_check_at.is_none());
        let delay = (st.delayed_check_at.unwrap() - Instant::now()).as_millis() as i64;
        assert!((delay >= 1400 && delay <= 1600), "delay {delay}");
    }

    #[test]
    fn startup_without_wizard_starts_first_check_4000_and_warm_1200() {
        let (_rt, shared) = test_shared();
        init(&shared, false);
        let st = shared.update.lock().unwrap();
        let first = (st.first_check_at.unwrap() - Instant::now()).as_millis() as i64;
        let warm = (st.warm_at.unwrap() - Instant::now()).as_millis() as i64;
        assert!((first >= 3900 && first <= 4100), "first {first}");
        assert!((warm >= 1100 && warm <= 1300), "warm {warm}");
    }

    #[test]
    fn settings_interval_change_only_resets_recurring_timer() {
        let (_rt, shared) = test_shared();
        {
            let mut st = shared.update.lock().unwrap();
            st.initialized = true;
            st.warm_started = true;
            st.warm_at = None;
            st.interval_h = 24;
            st.next_recurring_at = Some(Instant::now() + Duration::from_secs(24 * 3600));
            st.first_check_at = None;
        }
        shared.cfg.lock().unwrap().update_check_interval_h = 6;
        tick(&shared, false, false);
        {
            let st = shared.update.lock().unwrap();
            assert_eq!(st.interval_h, 6);
            assert!(st.first_check_at.is_none());
            let rec = st.next_recurring_at.unwrap() - Instant::now();
            assert!(rec.as_secs() >= 6 * 3600 - 5 && rec.as_secs() <= 6 * 3600);
        }
        // 0 disables the recurring timer, not a first check.
        shared.cfg.lock().unwrap().update_check_interval_h = 0;
        tick(&shared, false, false);
        let st = shared.update.lock().unwrap();
        assert_eq!(st.interval_h, 0);
        assert!(st.next_recurring_at.is_none());
        assert!(st.first_check_at.is_none());
    }
}
