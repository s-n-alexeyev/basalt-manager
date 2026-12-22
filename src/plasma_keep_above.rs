//! KWin `org_kde_plasma_window_management` keep-above for modal dialogs.
//!
//! Wayland has no client-side "keep above" in xdg-shell, and KWin's
//! xdg_activation never grants a token for a surface that is not already the
//! active window (`not-granted-666`), so a modal dialog that loses focus
//! stays covered. KWin does implement the Plasma-internal
//! `org_kde_plasma_window_management` protocol whose window objects accept
//! `set_state(keep_above)` — the server honours it (`keepAboveRequested`).
//! The protocol is a desktop-environment implementation detail: we bind it
//! only when the global is announced, match our own modal windows by title
//! (KWin sends the current title with the initial state of a fresh window
//! object), and stay a silent no-op everywhere else (other DEs, bind
//! failures). User request 22.12.2026: modal dialogs must not be covered by
//! other windows.

#![cfg(target_os = "linux")]

use std::collections::{HashMap, HashSet};

use wayland_client::EventQueue;
use wayland_client::backend::Backend;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::{Connection, Dispatch, Proxy as _, QueueHandle};
use wayland_protocols_plasma::plasma_window_management::client::{
    org_kde_plasma_window::{Event as WindowEvent, OrgKdePlasmaWindow},
    org_kde_plasma_window_management::{Event as MgmtEvent, OrgKdePlasmaWindowManagement},
};
use winit::raw_window_handle::{HasDisplayHandle as _, RawDisplayHandle};

/// `org_kde_plasma_window_management.state` keep_above bit.
pub const KEEP_ABOVE: u32 = 0x10;
/// `org_kde_plasma_window_management.state` active bit: KWin honours
/// `set_state(active)` by raising and focusing the window — the only
/// client-side way to switch to an already-open window on Wayland/KWin
/// (xdg_activation refuses inactive surfaces), user request 23.12.2026.
pub const ACTIVE: u32 = 0x1;

/// One window object observed through the Plasma window management protocol.
struct Entry {
    proxy: OrgKdePlasmaWindow,
    title: Option<String>,
    done: bool,
}

pub struct PlasmaKeepAbove {
    // Kept alive for as long as the guest connection (and its proxies) live.
    _conn: Connection,
    _manager: OrgKdePlasmaWindowManagement,
    qh: QueueHandle<PlasmaKeepAbove>,
    /// Event queue; taken out during `tick` so the dispatch target (`self`)
    /// and the queue do not alias.
    queue: Option<EventQueue<PlasmaKeepAbove>>,
    /// KWin internal window id → observed window object.
    by_internal: HashMap<u32, Entry>,
}

impl PlasmaKeepAbove {
    /// Attach to `frame`'s Wayland display. `None` when not on Wayland, the
    /// compositor does not announce the Plasma window management global, or
    /// the guest connection cannot be created (graceful no-op elsewhere).
    pub fn attach(frame: &eframe::Frame) -> Option<Self> {
        let display = frame.display_handle().ok()?;
        let display_ptr = match display.as_raw() {
            RawDisplayHandle::Wayland(h) => h.display.as_ptr(),
            _ => return None,
        };
        // Safety: the wl_display stays alive while eframe/winit holds the
        // window; the guest backend never closes it on drop (same pattern as
        // `wayland_icon.rs`).
        let backend = unsafe { Backend::from_foreign_display(display_ptr.cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, queue) = registry_queue_init::<PlasmaKeepAbove>(&conn).ok()?;
        let qh = queue.handle();
        let manager: OrgKdePlasmaWindowManagement = globals.bind(&qh, 1..=18, ()).ok()?;
        Some(Self {
            _conn: conn,
            _manager: manager,
            qh,
            queue: Some(queue),
            by_internal: HashMap::new(),
        })
    }

    /// Drain protocol events and apply keep-above to every observed window
    /// whose title is in `modal_titles`. Called from the host tick.
    pub fn tick(&mut self, modal_titles: &HashSet<String>) {
        let mut queue = self.queue.take().unwrap();
        // Dispatches window/unmapped/title events (and issues get_window for
        // freshly mapped windows).
        let _ = queue.roundtrip(self);
        self.queue = Some(queue);
        let targets: Vec<u32> = self
            .by_internal
            .iter()
            .filter(|(_, e)| !e.done && e.title.as_deref().is_some_and(|t| modal_titles.contains(t)))
            .map(|(id, _)| *id)
            .collect();
        for id in targets {
            if let Some(entry) = self.by_internal.get_mut(&id) {
                entry.proxy.set_state(KEEP_ABOVE, KEEP_ABOVE);
                entry.done = true;
            }
        }
    }

    /// Raise + focus the observed window whose current title equals `title`
    /// (KWin honours `set_state(active)`). Used when an already-open dialog
    /// is requested again: the user expects a switch to that window, not a
    /// second one and not a taskbar blink alone (user request 23.12.2026).
    /// Returns false when the window is not observed (non-KWin DE, bind
    /// failure): callers keep their xdg-activation fallback.
    pub fn activate_title(&mut self, title: &str) -> bool {
        let mut queue = self.queue.take().unwrap();
        // Refresh titles/state before matching.
        let _ = queue.roundtrip(self);
        self.queue = Some(queue);
        let mut hit = false;
        for entry in self.by_internal.values_mut() {
            if entry.title.as_deref() == Some(title) {
                entry.proxy.set_state(ACTIVE, ACTIVE);
                hit = true;
            }
        }
        hit
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for PlasmaKeepAbove {
    fn event(
        _state: &mut Self,
        _proxy: &WlRegistry,
        _event: wayland_client::protocol::wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<OrgKdePlasmaWindowManagement, ()> for PlasmaKeepAbove {
    fn event(
        state: &mut Self,
        proxy: &OrgKdePlasmaWindowManagement,
        event: MgmtEvent,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        // A window mapped: create its window object (KWin sends the current
        // title/state with the initial state of a fresh object). Lookup goes
        // through the uuid: the deprecated internal id does not resolve on
        // current KWin (the not-found path answers with a temp window and an
        // immediate unmapped event).
        let (id, uuid) = match event {
            MgmtEvent::Window { id } => (id, None),
            MgmtEvent::WindowWithUuid { id, uuid } => (id, Some(uuid)),
            _ => return,
        };
        if state.by_internal.contains_key(&id) {
            return;
        }
        let win = match &uuid {
            Some(uuid) => proxy.get_window_by_uuid(uuid.clone(), &state.qh, ()),
            None => proxy.get_window(id, &state.qh, ()),
        };
        state
            .by_internal
            .insert(id, Entry { proxy: win, title: None, done: false });
    }
}

impl Dispatch<OrgKdePlasmaWindow, ()> for PlasmaKeepAbove {
    fn event(
        state: &mut Self,
        proxy: &OrgKdePlasmaWindow,
        event: WindowEvent,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            WindowEvent::TitleChanged { title } => {
                // Few window objects; match by proxy identity.
                if let Some(entry) = state
                    .by_internal
                    .values_mut()
                    .find(|e| e.proxy.id() == proxy.id())
                {
                    entry.title = Some(title);
                }
            }
            WindowEvent::Unmapped => {
                state
                    .by_internal
                    .retain(|_, e| e.proxy.id() != proxy.id());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_above_flag_matches_protocol() {
        assert_eq!(KEEP_ABOVE, 0x10);
        // `org_kde_plasma_window_management.state` active bit (raise+focus).
        assert_eq!(ACTIVE, 0x1);
    }
}