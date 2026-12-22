//! Native Wayland toplevel icons through the staging `xdg-toplevel-icon-v1`
//! protocol.
//!
//! winit implements `Window::set_window_icon` as a no-op on Wayland, so
//! `egui::ViewportBuilder::with_icon` (and the title-bar/icon data it carries)
//! is ignored by the compositor. This module attaches the app's generated logo
//! (or the blue question-mark icon for password prompts) directly to the
//! window's existing `xdg_toplevel` using `wl_shm` ARGB8888 buffers.
//!
//! The protocol objects belong to winit's Wayland connection. We therefore
//! create a guest [`Connection`] from the same `wl_display` pointer
//! (`Backend::from_foreign_display`) and wrap winit's `xdg_toplevel` pointer
//! (`Winit`'s `WindowExtWayland::xdg_toplevel`) with
//! [`ObjectId::from_ptr`] — no ownership of eframe/winit objects is taken, and
//! the display is never closed.
//!
//! Compositor support is optional (the protocol is staging): when the global
//! is missing or the buffer allocation fails, [`WindowIcon::attach`] returns
//! `None` and the window opens without a native icon (like a desktop-entry
//! miss). No failure is fatal.

#![cfg(target_os = "linux")]

use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd;

use eframe::Frame;
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{
    wl_buffer::WlBuffer, wl_registry::WlRegistry, wl_shm::WlShm, wl_shm_pool::WlShmPool,
};
use wayland_client::{Connection, Dispatch, Proxy as _, QueueHandle};
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;
use wayland_protocols::xdg::toplevel_icon::v1::client::{
    xdg_toplevel_icon_manager_v1::{self, XdgToplevelIconManagerV1},
    xdg_toplevel_icon_v1::XdgToplevelIconV1,
};
use winit::platform::wayland::WindowExtWayland as _;
use winit::raw_window_handle::{HasDisplayHandle as _, RawDisplayHandle};

/// Which image to place on the toplevel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IconKind {
    /// App logo in the given palette/active state.
    Logo { active: bool, theme: String },
    /// Blue rounded square with a white `?` (password prompts).
    Question,
}

impl IconKind {
    fn rgba(&self, size: u32) -> Vec<u8> {
        match self {
            IconKind::Logo { active, theme } => crate::icon::make_logo_icon(size, *active, theme),
            IconKind::Question => {
                // Accent-coloured question circle — the dialog reference
                // standard (user request 22.12.2026), accent read from the
                // system like the rest of the visuals.
                let light = crate::config::detect_system_theme_cached() == "light";
                let accent = crate::ui::resolve_accent(
                    crate::config::detect_accent_color_cached(),
                    light,
                );
                crate::icon::make_question_circle_icon(
                    size,
                    (accent.r(), accent.g(), accent.b()),
                )
            }
        }
    }
}

/// Convert straight-alpha RGBA pixels to premultiplied `wl_shm` ARGB8888
/// pixels in native byte order (the protocol's pixel format).
pub fn to_argb8888_premultiplied(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for px in rgba.chunks_exact(4) {
        let (r, g, b, a) = (px[0], px[1], px[2], px[3]);
        let premul = |c: u8| -> u8 { ((c as u32 * a as u32 + 127) / 255) as u8 };
        let (r, g, b) = (premul(r), premul(g), premul(b));
        #[cfg(target_endian = "little")]
        out.extend_from_slice(&[b, g, r, a]);
        #[cfg(target_endian = "big")]
        out.extend_from_slice(&[a, r, g, b]);
    }
    out
}

/// `memfd_create` + `ftruncate` + data write: an anonymous shared-memory file
/// whose contents back a `wl_shm_pool`. No filesystem path appears under
/// `/dev/shm`.
fn memfd_with_bytes(data: &[u8], label: &str) -> Option<File> {
    use std::os::fd::FromRawFd as _;
    let name = std::ffi::CString::new(label).ok()?;
    let fd = unsafe {
        libc::memfd_create(
            name.as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if fd < 0 {
        return None;
    }
    if unsafe { libc::ftruncate(fd, data.len() as libc::off_t) } != 0 {
        unsafe { libc::close(fd) };
        return None;
    }
    let mut file = unsafe { File::from_raw_fd(fd) };
    if file.write_all(data).is_err() {
        return None;
    }
    let _ = file.flush();
    Some(file)
}

/// Event-queue state for the icon protocol objects we create.
#[derive(Default)]
struct IconState {
    preferred_sizes: Vec<i32>,
    done: bool,
}

impl Dispatch<WlRegistry, GlobalListContents> for IconState {
    fn event(
        _state: &mut Self,
        _proxy: &WlRegistry,
        _event: wayland_client::protocol::wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        // The registry events populate GlobalListContents through the helper's
        // own object data; nothing to do here.
    }
}

impl Dispatch<WlShm, ()> for IconState {
    fn event(
        _state: &mut Self,
        _proxy: &WlShm,
        _event: wayland_client::protocol::wl_shm::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        // `format` tells which shm formats exist; ARGB8888 is mandatory.
    }
}

impl Dispatch<XdgToplevelIconManagerV1, ()> for IconState {
    fn event(
        state: &mut Self,
        _proxy: &XdgToplevelIconManagerV1,
        event: xdg_toplevel_icon_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use xdg_toplevel_icon_manager_v1::Event;
        match event {
            Event::IconSize { size } => state.preferred_sizes.push(size),
            Event::Done => state.done = true,
            _ => {}
        }
    }
}

impl Dispatch<XdgToplevelIconV1, ()> for IconState {
    fn event(
        _state: &mut Self,
        _proxy: &XdgToplevelIconV1,
        _event: wayland_protocols::xdg::toplevel_icon::v1::client::xdg_toplevel_icon_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        // xdg_toplevel_icon_v1 sends no events.
    }
}

impl Dispatch<WlShmPool, ()> for IconState {
    fn event(
        _state: &mut Self,
        _proxy: &WlShmPool,
        _event: wayland_client::protocol::wl_shm_pool::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        // wl_shm_pool sends no events.
    }
}

impl Dispatch<WlBuffer, ()> for IconState {
    fn event(
        _state: &mut Self,
        _proxy: &WlBuffer,
        _event: wayland_client::protocol::wl_buffer::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        // wl_buffer.release is unused by toplevel icons.
    }
}

/// The icon objects applied to one toplevel. Kept alive for the lifetime of
/// the window (the icon and its shm buffers stay valid).
pub struct WindowIcon {
    conn: Connection,
    manager: XdgToplevelIconManagerV1,
    shm: WlShm,
    qh: QueueHandle<IconState>,
    toplevel: XdgToplevel,
    preferred: Vec<i32>,
    // Kept alive for the lifetime of the applied icons: the compositor reads
    // the pixel data from these shared-memory files until the next commit
    // consumes the double-buffered icon state. `_pool` only keeps the pool
    // proxy alive alongside its buffer.
    _resources: Vec<(WlBuffer, WlShmPool, File)>,
    _icons: Vec<XdgToplevelIconV1>,
}

impl WindowIcon {
    /// Attach an icon to the root window of `frame`'s winit toplevel. Returns
    /// `None` when not on Wayland, when the compositor does not advertise
    /// xdg-toplevel-icon-v1, or when buffer creation fails.
    pub fn attach(frame: &Frame, kind: &IconKind) -> Option<Self> {
        let display = frame.display_handle().ok()?;
        let display_ptr = match display.as_raw() {
            RawDisplayHandle::Wayland(h) => h.display.as_ptr(),
            _ => return None,
        };
        let window = frame.winit_window()?;
        let toplevel_ptr = window.xdg_toplevel()?;

        // Safety: the wl_display stays alive while eframe/winit holds the
        // window; the guest backend never closes it on drop.
        let backend = unsafe { Backend::from_foreign_display(display_ptr.cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, mut queue) = registry_queue_init::<IconState>(&conn).ok()?;
        let qh = queue.handle();
        let manager: XdgToplevelIconManagerV1 = globals.bind(&qh, 1..=1, ()).ok()?;
        let shm: WlShm = globals.bind(&qh, 1..=1, ()).ok()?;

        // Wrap winit's existing xdg_toplevel without taking ownership.
        // Safety: the pointer is winit's live toplevel proxy; we never call
        // destroy on it and hold it only while the window exists.
        let id = unsafe { ObjectId::from_ptr(XdgToplevel::interface(), toplevel_ptr.as_ptr().cast()) }.ok()?;
        let toplevel = XdgToplevel::from_id(&conn, id).ok()?;

        // Wait for the compositor's preferred icon sizes (ends with `done`).
        let mut state = IconState::default();
        let _ = queue.roundtrip(&mut state);
        let preferred = preferred_icon_sizes(&state.preferred_sizes);

        let mut icon = Self {
            conn,
            manager,
            shm,
            qh,
            toplevel,
            preferred: preferred.clone(),
            _resources: Vec::new(),
            _icons: Vec::new(),
        };
        icon.apply(kind, &preferred)?;
        Some(icon)
    }

    /// Apply the current icon at the compositor's requested sizes. Called at
    /// attach and again when the icon's state changes (active/busy/theme).
    pub fn set_kind(&mut self, kind: &IconKind) -> bool {
        let sizes = self.preferred.clone();
        self.apply(kind, &sizes).is_some()
    }

    fn apply(&mut self, kind: &IconKind, sizes: &[i32]) -> Option<()> {
        let icon = self.manager.create_icon(&self.qh, ());
        let mut resources = Vec::new();
        for &size in sizes {
            if size <= 0 || size > 512 {
                continue;
            }
            let rgba = kind.rgba(size as u32);
            let argb = to_argb8888_premultiplied(&rgba);
            let len = argb.len() as i32;
            let file = memfd_with_bytes(&argb, "basalt-manager-icon")?;
            let pool = self.shm.create_pool(file.as_fd(), len, &self.qh, ());
            let buffer = pool.create_buffer(
                0,
                size,
                size,
                size * 4,
                wayland_client::protocol::wl_shm::Format::Argb8888,
                &self.qh,
                (),
            );
            icon.add_buffer(&buffer, 1);
            resources.push((buffer, pool, file));
        }
        if resources.is_empty() {
            return None;
        }
        self.manager.set_icon(&self.toplevel, Some(&icon));
        let _ = self.conn.flush();
        self._icons.push(icon);
        self._resources.extend(resources);
        Some(())
    }

    /// Drop resources from previous icon applications (after a compositor
    /// commit consumed them) to bound memory during animation updates.
    pub fn prune_old_icons(&mut self, keep_last: usize) {
        // The newest icon + its buffers must stay alive; older ones are only
        // retained while the double-buffered state may still reference them.
        // Keeping the last application is always safe; nothing is pruned until
        // more than `keep_last` applications have been buffered.
        let icons = self._icons.len();
        let bufs = self._resources.len();
        if icons > keep_last || bufs > keep_last.saturating_mul(self.preferred.len()) {
            // Destroy via protocol so the compositor notifies the buffers may
            // be released; proxies dropped afterwards release client memory.
            for icon in self._icons.drain(..icons.saturating_sub(keep_last)) {
                icon.destroy();
            }
            let drop_n = bufs.saturating_sub(keep_last.saturating_mul(self.preferred.len()));
            for (buffer, pool, _file) in self._resources.drain(..drop_n) {
                buffer.destroy();
                pool.destroy();
            }
            let _ = self.conn.flush();
        }
    }
}

fn preferred_icon_sizes(announced: &[i32]) -> Vec<i32> {
    let mut sizes: Vec<i32> = Vec::new();
    for &s in announced {
        if s > 0 && s <= 512 && !sizes.contains(&s) {
            sizes.push(s);
        }
    }
    if sizes.is_empty() {
        // Fallbacks when the compositor expresses no preference: the classic
        // desktop icon ladder.
        sizes = vec![16, 24, 32, 48, 64, 128];
    }
    sizes.sort_unstable();
    sizes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argb_premultiplication_rounds_and_orders_channels() {
        // Two pixels: opaque red, 50%-alpha white.
        let rgba = [255, 0, 0, 255, 255, 255, 255, 128];
        let out = to_argb8888_premultiplied(&rgba);
        #[cfg(target_endian = "little")]
        {
            assert_eq!(&out[0..4], &[0, 0, 255, 255]);
            // 255 * 128 / 255 = 128 (rounded), alpha stays 128.
            assert_eq!(&out[4..8], &[128, 128, 128, 128]);
        }
        #[cfg(target_endian = "big")]
        {
            assert_eq!(&out[0..4], &[255, 255, 0, 0]);
            assert_eq!(&out[4..8], &[128, 128, 128, 128]);
        }
    }

    #[test]
    fn preferred_sizes_dedup_sorted_and_defaulted() {
        assert_eq!(preferred_icon_sizes(&[64, 16, 64, -1, 32]), vec![16, 32, 64]);
        assert_eq!(preferred_icon_sizes(&[]), vec![16, 24, 32, 48, 64, 128]);
        // Absurd sizes are filtered; fallback applies.
        assert_eq!(preferred_icon_sizes(&[0, 4096]), vec![16, 24, 32, 48, 64, 128]);
    }
}
