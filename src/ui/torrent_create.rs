//! Modal progress dialog for model torrent creation (original
//! `QProgressDialog` "Creating torrent: X / Y pieces" with a Cancel button,
//! `basalt-manager.py` `_start_make_torrent`).
//!
//! The worker thread (Models dialog process) and this dialog may live in
//! different processes (tray mode spawns the dialog as its own child so the
//! root window carries the blank modal icon), so progress travels through an
//! NDJSON queue file and cancellation through a cancel flag file — the same
//! reply-file pattern the prompt family uses.

use std::path::PathBuf;

use egui::Ui;

use crate::i18n;

/// Shared handle between the creation worker and the dialog (file-backed so
/// both sides can live in different processes).
#[derive(Debug, Clone)]
pub struct CreateHandle {
    pub queue: PathBuf,
    pub cancel: PathBuf,
}

impl CreateHandle {
    pub fn new(tag: &str) -> Self {
        let uid = crate::platform::user_token();
        let base = std::env::temp_dir().join(format!(
            "basalt-manager-torrent-create-{uid}-{}-{tag}",
            std::process::id()
        ));
        Self {
            queue: base.with_extension("ndjson"),
            cancel: base.with_extension("cancel"),
        }
    }

    fn append(&self, line: &str) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.queue)
        {
            let _ = writeln!(f, "{line}");
        }
    }

    /// Worker: report hashed pieces. Returns `false` when the user cancelled.
    pub fn send_progress(&self, done: usize, total: usize) -> bool {
        if self.cancelled() {
            return false;
        }
        self.append(&format!(r#"{{"done":{done},"total":{total}}}"#));
        true
    }

    /// Worker: the build finished (or was cancelled); the dialog closes.
    pub fn send_done(&self, ok: bool) {
        self.append(&format!(r#"{{"done_ok":{ok}}}"#));
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.exists()
    }

    pub fn request_cancel(&self) {
        let _ = std::fs::write(&self.cancel, b"1");
    }

    /// Worker exit: drop the cancel flag (the dialog cleans the queue).
    pub fn clear_cancel(&self) {
        let _ = std::fs::remove_file(&self.cancel);
    }

    /// Dialog close: drop both files.
    pub fn cleanup(&self) {
        let _ = std::fs::remove_file(&self.queue);
        let _ = std::fs::remove_file(&self.cancel);
    }
}

pub struct TorrentCreateApp {
    handle: CreateHandle,
    /// Lines of the queue file already consumed.
    seen: usize,
    done: usize,
    total: usize,
    finished: bool,
    pub should_close: bool,
}

impl TorrentCreateApp {
    pub fn new(handle: CreateHandle) -> Self {
        Self {
            handle,
            seen: 0,
            done: 0,
            total: 0,
            finished: false,
            should_close: false,
        }
    }

    /// X-close / Esc: stop the worker.
    pub fn cancel_worker(&mut self) {
        self.handle.request_cancel();
    }

    fn drain(&mut self) {
        let Ok(text) = std::fs::read_to_string(&self.handle.queue) else {
            return;
        };
        let lines: Vec<&str> = text.lines().skip(self.seen).collect();
        self.seen += lines.len();
        for line in lines {
            let v: serde_json::Value = match serde_json::from_str(line) {
                Ok(v) => v,
                Err(_) => continue,
            };
            if let Some(ok) = v.get("done_ok").and_then(|v| v.as_bool()) {
                self.finished = true;
                self.should_close = true;
                let _ = ok;
            } else if let Some(done) = v.get("done").and_then(|v| v.as_u64()) {
                self.done = done as usize;
                self.total = v.get("total").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            }
        }
        if self.should_close {
            self.handle.cleanup();
        }
    }

    pub fn render(&mut self, ui: &mut Ui) {
        self.drain();
        if super::esc_pressed(ui) {
            self.cancel_worker();
            self.should_close = true;
            self.handle.cleanup();
            return;
        }
        let (done, total) = (self.done, self.total);
        let mut cancelled = false;
        // Uniform modal frame (same margin on all four sides) + the body
        // layout shared with the headless measurement.
        super::prompt::modal_frame(ui, |ui| {
            torrent_body(ui, done, total, &mut cancelled);
        });
        if cancelled {
            self.cancel_worker();
            self.should_close = true;
            self.handle.cleanup();
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(150));
    }
}

/// Content-fit window size [w, h]: the body is rendered headlessly through
/// the SAME uniform frame and body layout as the real dialog, so the height
/// fits in every locale without a hard-coded guess (user request
/// 29.12.2026: universal modal rendering, even padding on all sides).
pub fn desired_size() -> [f32; 2] {
    const W: f32 = 460.0;
    let ctx = super::measure_context();
    let _guard = super::measure_guard();
    let probe = egui::vec2(W, 800.0);
    let mut input = egui::RawInput::default();
    input.screen_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), probe));
    input.viewports = std::iter::once((
        egui::ViewportId::ROOT,
        egui::ViewportInfo {
            inner_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), probe)),
            ..Default::default()
        },
    ))
    .collect();
    let mut bottom = 0.0;
    let mut out = ctx.run_ui(input, |ui| {
        super::prompt::modal_frame(ui, |ui| {
            // A representative four-digit progress line so the label wrap is
            // measured with realistic digits.
            let mut cancelled = false;
            torrent_body(ui, 1024, 1024, &mut cancelled);
            bottom = ui.cursor().min.y;
        });
    });
    out.textures_delta.clear();
    [W, bottom + super::prompt::MODAL_MARGIN]
}

/// The progress-dialog body (label + bar + Cancel row) without the outer
/// frame; shared by the real render and [`desired_size`].
fn torrent_body(ui: &mut Ui, done: usize, total: usize, cancelled: &mut bool) {
    let label = if total == 0 {
        i18n::tr("Creating torrent…")
    } else {
        i18n::tr_f(
            "Creating torrent: {done} / {total} pieces",
            &[
                ("done", &done.to_string()),
                ("total", &total.to_string()),
            ],
        )
    };
    ui.label(egui::RichText::new(label).strong());
    ui.add_space(8.0);
    let frac = if total == 0 {
        0.0
    } else {
        (done as f32 / total as f32).clamp(0.0, 1.0)
    };
    // Explicit sized add: `desired_width(INFINITY)` leaks an infinite
    // frame into the following horizontal scope (egui NaN panic).
    let bar_w = ui.available_width().max(80.0);
    ui.add_sized(egui::vec2(bar_w, 18.0), egui::ProgressBar::new(frac));
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if super::prompt::dialog_button(ui, "prohibit", i18n::tr("Cancel"), false).clicked() {
                *cancelled = true;
            }
        });
    });
}
