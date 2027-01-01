//! Generic prompt dialogs (original `ask_question`, `_ask_engine_install_mode`,
//! `warn_box`, `info_box`, `_exec_message_box` and `QInputDialog.getInt`).
//!
//! They run either as in-process egui viewports (host/dialog child) or as
//! child processes spawned by the tray-daemon controller; in the child case
//! the answer travels back over IPC (`Msg::PromptAnswer`) to the waiting
//! controller thread.
//!
//! Visual standard (user request 22.12.2026, reference screenshot): a big
//! accent-coloured question circle (level-coloured for message boxes), the
//! body text laid out without justification, and the buttons right-aligned
//! with Breeze-style glyphs (`✓` affirmative, `⊘` negative) — the focused /
//! default button carries an accent stroke ring.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use egui::{Color32, FontId, Stroke, Ui};
use serde::{Deserialize, Serialize};

use crate::i18n;
use crate::ui::{Shared, password};

/// Answer produced by a prompt dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptAnswer {
    Bool(bool),
    Choice(Option<usize>),
    Int(Option<i32>),
    Text(Option<String>),
    /// Confirm-with-checkbox dialog: `Some(checked)` on the affirmative
    /// button, `None` on cancel (qBittorrent-style delete dialog).
    Confirm(Option<bool>),
}

impl PromptAnswer {
    /// Cancel/reject value for a question or message.
    pub fn cancel_bool() -> Self {
        PromptAnswer::Bool(false)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageLevel {
    Info,
    Warning,
    Critical,
}

/// State of one engine-check line in a [`PromptSpec::Checks`] dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptCheckState {
    Ok,
    Warn,
    Fail,
}

/// One non-interactive check result row: a status checkbox plus its text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptCheckLine {
    pub state: PromptCheckState,
    pub text: String,
}

/// Prompt specification shared by the in-process viewport and the child
/// process (`SpawnKind::Prompt`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptSpec {
    Question {
        title: String,
        text: String,
        default_yes: bool,
    },
    Message {
        title: String,
        text: String,
        level: MessageLevel,
    },
    Choice {
        title: String,
        text: String,
        options: Vec<String>,
        cancel_label: Option<String>,
    },
    /// Engine checks: one checkbox line per result and two action buttons
    /// side by side (no Close button; X / Escape still cancel).
    Checks {
        title: String,
        lines: Vec<PromptCheckLine>,
        /// Left action (index 0), e.g. open the log.
        secondary: String,
        /// Right action (index 1), e.g. check again.
        primary: String,
        /// Optional leftmost action (index 2), e.g. install the missing
        /// engine dependencies (user request 31.12.2026).
        tertiary: Option<String>,
    },
    InputInt {
        title: String,
        text: String,
        default: i32,
        min: i32,
        max: i32,
    },
    /// Free-text input dialog (export path etc.): `None` = cancelled.
    Text {
        title: String,
        text: String,
        default: String,
    },
    /// Confirmation with an optional checkbox (qBittorrent-style delete
    /// dialog, user request 29.12.2026): the answer is
    /// [`PromptAnswer::Confirm`]` (Some(checkbox))` on the affirmative button
    /// and `Confirm (None)` on cancel.
    Confirm {
        title: String,
        text: String,
        checkbox: Option<String>,
        affirmative: String,
        negative: String,
    },
    /// Sudo password prompt (unified modal family, user request 22.12.2026):
    /// the answer is `Bool(true)` on success. Rendered by
    /// [`crate::ui::password::PasswordState`]; the window keeps the fixed
    /// polkit-style geometry.
    Password { title: String },
}

impl PromptSpec {
    pub fn title(&self) -> &str {
        match self {
            PromptSpec::Question { title, .. }
            | PromptSpec::Message { title, .. }
            | PromptSpec::Choice { title, .. }
            | PromptSpec::Checks { title, .. }
            | PromptSpec::InputInt { title, .. }
            | PromptSpec::Text { title, .. }
            | PromptSpec::Confirm { title, .. }
            | PromptSpec::Password { title } => title,
        }
    }

    pub fn body_text(&self) -> &str {
        match self {
            PromptSpec::Question { text, .. }
            | PromptSpec::Message { text, .. }
            | PromptSpec::Choice { text, .. }
            | PromptSpec::InputInt { text, .. }
            | PromptSpec::Text { text, .. }
            | PromptSpec::Confirm { text, .. } => text,
            // These variants render their own structured body.
            PromptSpec::Checks { .. } | PromptSpec::Password { .. } => "",
        }
    }

    pub fn cancel_answer(&self) -> PromptAnswer {
        match self {
            PromptSpec::Question { .. }
            | PromptSpec::Message { .. }
            | PromptSpec::Password { .. } => PromptAnswer::Bool(false),
            PromptSpec::Confirm { .. } => PromptAnswer::Confirm(None),
            PromptSpec::Choice { .. } | PromptSpec::Checks { .. } => PromptAnswer::Choice(None),
            PromptSpec::InputInt { .. } => PromptAnswer::Int(None),
            PromptSpec::Text { .. } => PromptAnswer::Text(None),
        }
    }

    /// Content-fit window size [w, h]. The height is NOT estimated from a
    /// character count any more (user request 29.12.2026: the old 64-chars-per
    /// -line heuristic left a large dead strip at the bottom in every language
    /// whose glyphs are wider/narrower than Latin): the real body layout is
    /// rendered headlessly through [`measure_prompt_size`], so the window is
    /// exactly icon/text row + controls + buttons + one uniform outer margin
    /// on all four sides, in any locale.
    pub fn desired_size(&self) -> [f32; 2] {
        match self {
            // Polkit-style geometry, content-fit height measured headlessly
            // (user report 23.12.2026: the button bar was clipped at 160).
            PromptSpec::Password { .. } => password::password_content_size(),
            _ => measure_prompt_size(self),
        }
    }
}

/// Uniform outer margin for every modal dialog (user request 29.12.2026:
/// «поля были равномерными со всех сторон»). The password prompt already
/// used 14 px; the whole modal family shares it now.
pub const MODAL_MARGIN: f32 = 14.0;
/// Standard modal window width (logical px).
pub const MODAL_W: f32 = 560.0;

/// Headless content measurement for the prompt family: renders the SAME body
/// layout the real dialog uses (via [`prompt_body`]) inside the SAME uniform
/// frame, in a tall probe window, and returns `[width, content_bottom +
/// MODAL_MARGIN]`. Because measurement and render share one code path, the
/// size is correct for every language/font without any per-variant guesses.
fn measure_prompt_size(spec: &PromptSpec) -> [f32; 2] {
    let ctx = super::measure_context();
    let _guard = super::measure_guard();
    let probe = egui::vec2(MODAL_W, 4000.0);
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
        modal_frame(ui, |ui| {
            let mut input_value = match spec {
                PromptSpec::InputInt { default, .. } => *default,
                _ => 0,
            };
            let mut input_text = match spec {
                PromptSpec::Text { default, .. } => default.clone(),
                _ => String::new(),
            };
            let mut finish = None;
            prompt_body(ui, spec, &mut input_value, &mut input_text, &mut finish);
            bottom = ui.cursor().min.y;
        });
    });
    out.textures_delta.clear();
    [MODAL_W, bottom + MODAL_MARGIN]
}

/// The uniform modal frame: a central panel whose inner margin is the shared
/// [`MODAL_MARGIN`] on ALL sides (no extra top space, no default 8 px panel
/// margin mixed with hand-tuned gaps). Every modal dialog renders through it,
/// so left/right/top/bottom padding is identical by construction.
pub(crate) fn modal_frame(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::CentralPanel::default()
        .frame(
            egui::Frame::central_panel(ui.style())
                .inner_margin(egui::Margin::same(MODAL_MARGIN as i8)),
        )
        .show(ui, add);
}

/// Split a body text into sentence paragraphs: a new line after every
/// sentence-end punctuation (`? ! .` followed by whitespace). User request
/// 22.12.2026: the question sentence stays on its own lines and the
/// following sentence starts on a new line; explicit newlines are kept as
/// paragraph separators by `split_whitespace`.
fn split_sentences(text: &str) -> String {
    let mut out = String::new();
    let mut need_break = false;
    for token in text.split_whitespace() {
        if need_break {
            out.push('\n');
            need_break = false;
        } else if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(token);
        if token
            .chars()
            .last()
            .map(|c| matches!(c, '?' | '!' | '.'))
            .unwrap_or(false)
        {
            need_break = true;
        }
    }
    out
}

/// Process-wide flag: a prompt child answered itself (so the closing window X
/// path in `run_dialog_child` knows not to send a cancel answer afterwards).
static PROMPT_ANSWERED: AtomicBool = AtomicBool::new(false);

pub fn mark_prompt_answered() {
    PROMPT_ANSWERED.store(true, Ordering::SeqCst);
}

pub fn prompt_was_answered() -> bool {
    PROMPT_ANSWERED.load(Ordering::SeqCst)
}

/// Reset the process flag before running a fresh dialog child (each dialog
/// child process hosts one root dialog).
pub fn reset_prompt_answered() {
    PROMPT_ANSWERED.store(false, Ordering::SeqCst);
}

/// Generate a unique prompt id for the IPC waiter map.
pub fn next_prompt_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let pid = (std::process::id() as u64) << 32;
    NEXT.fetch_add(1, Ordering::SeqCst) ^ t.wrapping_add(pid)
}

/// Reply file for a prompt spawned by a dialog child process. The daemon's
/// prompt-waiter map is per-process and a dialog child never receives IPC
/// answers, so a child-requested prompt writes its answer here for the
/// waiting worker thread to pick up. Path carries uid + requester pid + id:
/// unique per request, no collisions between processes.
pub fn reply_file_path(id: u64) -> PathBuf {
    let uid = crate::platform::user_token();
    std::env::temp_dir().join(format!(
        "basalt-manager-prompt-{uid}-{}-{id}.json",
        std::process::id()
    ))
}

/// Write the answer atomically (temp file + rename): the waiting side may
/// poll the path and must never observe a half-written JSON.
pub fn write_reply_file(path: &Path, answer: &PromptAnswer) -> std::io::Result<()> {
    let json = serde_json::to_string(answer)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_file_name(format!(
        "{}.tmp-{}",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)
}

/// Read and remove the reply file (`None` when absent/unreadable).
pub fn take_reply_file(path: &Path) -> Option<PromptAnswer> {
    let json = std::fs::read_to_string(path).ok()?;
    let _ = std::fs::remove_file(path);
    serde_json::from_str(&json).ok()
}

/// Poll the reply file until the answer lands or `timeout` passes (cancel).
pub fn wait_reply_file(path: &Path, timeout: Duration) -> Option<PromptAnswer> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Some(answer) = take_reply_file(path) {
            return Some(answer);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::fs::remove_file(path);
    None
}

pub struct PromptApp {
    spec: PromptSpec,
    tx: Option<Sender<PromptAnswer>>,
    /// Child-process prompt id (None for in-process dialogs).
    prompt_id: Option<u64>,
    /// Reply file for prompts spawned by a dialog child: the answer is
    /// written here instead of IPC (the daemon's waiter map is per-process
    /// and a dialog child never receives it).
    reply: Option<PathBuf>,
    /// Password-dialog state (only `Some` for [`PromptSpec::Password`]).
    pwd: Option<password::PasswordState>,
    input_value: i32,
    input_text: String,
    /// Content-fit size computed once (the spec never changes within a
    /// dialog; recomputing per frame re-split the body text needlessly).
    want: [f32; 2],
    answered: bool,
    pub should_close: bool,
}

impl PromptApp {
    pub fn new(
        shared: Shared,
        spec: PromptSpec,
        tx: Option<Sender<PromptAnswer>>,
        prompt_id: Option<u64>,
        reply: Option<PathBuf>,
    ) -> Self {
        let input_value = match &spec {
            PromptSpec::InputInt { default, .. } => *default,
            _ => 0,
        };
        let input_text = match &spec {
            PromptSpec::Text { default, .. } => default.clone(),
            _ => String::new(),
        };
        let pwd = matches!(spec, PromptSpec::Password { .. })
            .then(|| password::PasswordState::new(shared.clone()));
        let want = spec.desired_size();
        Self {
            spec,
            tx,
            prompt_id,
            reply,
            pwd,
            input_value,
            input_text,
            want,
            answered: false,
            should_close: false,
        }
    }

    /// Window title supplied by `DialogKind::Prompt`.
    pub fn title(&self) -> &str {
        self.spec.title()
    }

    pub fn desired_size(&self) -> [f32; 2] {
        self.spec.desired_size()
    }

    fn answer(&mut self, answer: PromptAnswer) {
        if self.answered {
            return;
        }
        self.answered = true;
        mark_prompt_answered();
        if let Some(path) = &self.reply {
            let _ = write_reply_file(path, &answer);
        } else if let Some(tx) = &self.tx {
            let _ = tx.send(answer);
        } else if let Some(id) = self.prompt_id {
            crate::ipc::send(&crate::ipc::Msg::PromptAnswer { id, answer });
        }
        self.should_close = true;
    }

    /// Viewport was closed by the window X: treat as Cancel so a waiting
    /// controller never hangs.
    pub fn abort(&mut self) {
        if self.answered {
            return;
        }
        let cancel = self.spec.cancel_answer();
        self.answer(cancel);
    }

    pub fn render(&mut self, ui: &mut Ui) {
        // Refit guard: the compositor/winit may resize the window right after
        // mapping (observed: 560x112 → 420x150); re-send the content-fit size
        // until it matches (same trick as the Settings/Wizard guard). The
        // size is computed once in `new` (the spec never changes).
        let want = self.want;
        let got = ui.max_rect().size();
        if (got.x - want[0]).abs() > 1.0 || (got.y - want[1]).abs() > 1.0 {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                    want[0], want[1],
                )));
        }
        if super::esc_pressed(ui) {
            self.abort();
            return;
        }
        let mut finish: Option<PromptAnswer> = None;
        let mut pwd_success: Option<String> = None;
        let mut content_bottom = 0.0f32;
        // The password body owns its framed panel (14 px margins); every
        // other spec renders inside the prompt panel.
        if let Some(st) = self.pwd.as_mut() {
            match st.render(ui) {
                password::PasswordOutcome::Continue => {}
                password::PasswordOutcome::Cancel => {
                    finish = Some(PromptAnswer::Bool(false));
                }
                password::PasswordOutcome::Success(pw) => {
                    pwd_success = Some(pw);
                    finish = Some(PromptAnswer::Bool(true));
                }
            }
        } else {
            // Disjoint field borrows: the spec is read-only, the two input
            // buffers are mutable; the body layout lives in `prompt_body` so
            // the headless measurement renders the exact same widgets.
            let spec = &self.spec;
            let input_value = &mut self.input_value;
            let input_text = &mut self.input_text;
            modal_frame(ui, |ui| {
                prompt_body(ui, spec, input_value, input_text, &mut finish);
                content_bottom = ui.cursor().min.y;
            });
        }
        // Windows miscalculated the modal height (user report 31.12.2026:
        // the checks dialog's last lines sat under the buttons): once the
        // width matches, grow the refit height to the REAL content height.
        if content_bottom > 0.0 {
            let need = content_bottom + MODAL_MARGIN;
            let width_ok = (got.x - want[0]).abs() <= 1.0;
            if width_ok && need > got.y + 0.5 {
                self.want[1] = need;
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(want[0], need)));
            }
        }
        if let Some(pw) = pwd_success {
            // Dialog child (no in-process channel): hand the password to the
            // parent daemon so it can retry its pending engine action. The
            // hash is one-way, so the password itself travels (socket 0600).
            if self.tx.is_none() {
                crate::ipc::send(&crate::ipc::Msg::SudoSet(pw));
            }
        }
        if let Some(answer) = finish {
            self.answer(answer);
        }
    }
}

/// The prompt body layout (icon + text row, per-variant controls, button
/// row) WITHOUT the outer frame: the caller wraps it in [`modal_frame`].
/// Shared by the real render and the headless [`measure_prompt_size`] pass so
/// the measured height is exactly what gets painted in any language.
fn prompt_body(
    ui: &mut Ui,
    spec: &PromptSpec,
    input_value: &mut i32,
    input_text: &mut String,
    finish: &mut Option<PromptAnswer>,
) {
    let content = |ui: &mut Ui, show_icon: Option<MessageLevel>, question: bool, body: &str| {
        // Icon left, body text right on the full remaining width
        // (user request 22.12.2026: text spans the width, each new
        // sentence on a new line; icon stays inline).
        ui.horizontal_top(|ui| {
            paint_dialog_icon(ui, show_icon, question);
            paint_body_text(ui, body);
        });
    };
    // Matched by reference: the spec is fixed for the dialog's lifetime.
    match spec {
        // Unreachable: the password spec renders through its own framed panel.
        PromptSpec::Password { .. } => {}
        PromptSpec::Message { text, level, .. } => {
            content(ui, Some(*level), false, text);
            ui.add_space(8.0);
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            super::widgets::right_in_row(ui, |ui| {
                if dialog_button(ui, "check", i18n::tr("OK"), true).clicked() || enter {
                    *finish = Some(PromptAnswer::Bool(true));
                }
            });
        }
        PromptSpec::Question {
            text, default_yes, ..
        } => {
            content(ui, None, true, text);
            ui.add_space(8.0);
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            // Reference order: affirmative left, negative right; the
            // default button carries the focus ring.
            super::widgets::right_in_row(ui, |ui| {
                let no = dialog_button(ui, "prohibit", i18n::tr("No"), !default_yes).clicked();
                let yes = dialog_button(ui, "check", i18n::tr("Yes"), *default_yes).clicked();
                if yes || (enter && *default_yes) {
                    *finish = Some(PromptAnswer::Bool(true));
                } else if no || (enter && !*default_yes) {
                    *finish = Some(PromptAnswer::Bool(false));
                }
            });
        }
        PromptSpec::Confirm {
            text,
            checkbox,
            affirmative,
            negative,
            ..
        } => {
            content(ui, None, true, text);
            // qBittorrent-style «also delete the content files» checkbox; the
            // state rides in `input_value` (0/1) so the headless measure path
            // and the real dialog share one layout.
            if let Some(cl) = checkbox {
                ui.add_space(6.0);
                let mut checked = *input_value != 0;
                ui.horizontal(|ui| {
                    if ui.checkbox(&mut checked, i18n::tr(cl.as_str())).changed() {
                        *input_value = i32::from(checked);
                    }
                });
            }
            ui.add_space(8.0);
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            // Reference order: affirmative left, negative right. The answer is
            // the checkbox state ONLY when a checkbox is present; without one
            // the affirmative button means plain «yes» (a 0-valued `input_value`
            // must not turn «Delete» into a refusal — that silently cancelled
            // every confirmation without a checkbox, e.g. theme deletion).
            let has_checkbox = checkbox.is_some();
            super::widgets::right_in_row(ui, |ui| {
                let cancel = dialog_button(ui, "prohibit", negative.clone(), false).clicked();
                let ok = dialog_button(ui, "check", affirmative.clone(), true).clicked();
                if ok || enter {
                    let checked = !has_checkbox || *input_value != 0;
                    *finish = Some(PromptAnswer::Confirm(Some(checked)));
                } else if cancel {
                    *finish = Some(PromptAnswer::Confirm(None));
                }
            });
        }
        PromptSpec::Choice {
            text,
            options,
            cancel_label,
            ..
        } => {
            content(ui, None, true, text);
            ui.add_space(8.0);
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.vertical(|ui| {
                // Full content width (uniform side margins), not a hard-coded
                // constant: the field/option widths follow the window width in
                // every locale.
                let opt_w = ui.available_width();
                for (idx, opt) in options.iter().enumerate() {
                    let resp = ui
                        .add_enabled(
                            finish.is_none(),
                            egui::Button::new(opt.as_str()).min_size(egui::vec2(opt_w, 28.0)),
                        )
                        .clicked();
                    if resp || (enter && idx == 0 && finish.is_none()) {
                        *finish = Some(PromptAnswer::Choice(Some(idx)));
                    }
                }
                if let Some(label) = cancel_label.as_ref() {
                    if ui
                        .add_enabled(
                            finish.is_none(),
                            egui::Button::new(label.as_str()).min_size(egui::vec2(opt_w, 28.0)),
                        )
                        .clicked()
                    {
                        *finish = Some(PromptAnswer::Choice(None));
                    }
                }
            });
        }
        PromptSpec::Checks {
            lines,
            secondary,
            primary,
            tertiary,
            ..
        } => {
            // Standard modal icon on the left; every check is a separate
            // checkbox-led row on the right (user request 31.12.2026).
            ui.horizontal_top(|ui| {
                paint_dialog_icon(ui, None, true);
                ui.vertical(|ui| {
                    for line in lines {
                        paint_check_line(ui, line.state, &line.text);
                    }
                });
            });
            ui.add_space(8.0);
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            // Two actions, not options-plus-cancel: side by side like the
            // Yes/No family. There is deliberately no Close button; X/Escape
            // still produce the cancel answer.
            super::widgets::right_in_row(ui, |ui| {
                // `right_to_left`: the first added button lands on the right.
                // Keep the primary action there, the log action in the middle
                // and the dependency repair on the left.
                let check_again = dialog_button(ui, "refresh", primary.clone(), true).clicked();
                let open_log = dialog_button(ui, "logs", secondary.clone(), false).clicked();
                let install = match tertiary {
                    Some(label) => dialog_button(ui, "download", label.clone(), true).clicked(),
                    None => false,
                };
                if check_again || enter {
                    *finish = Some(PromptAnswer::Choice(Some(1)));
                } else if install {
                    *finish = Some(PromptAnswer::Choice(Some(2)));
                } else if open_log {
                    *finish = Some(PromptAnswer::Choice(Some(0)));
                }
            });
        }
        PromptSpec::InputInt { text, min, max, .. } => {
            content(ui, None, false, text);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(input_value)
                        .range(*min..=*max)
                        .speed(1),
                );
            });
            ui.add_space(6.0);
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            super::widgets::right_in_row(ui, |ui| {
                let cancel = dialog_button(ui, "prohibit", i18n::tr("Cancel"), false).clicked();
                let ok = dialog_button(ui, "check", i18n::tr("OK"), true).clicked();
                if ok || enter {
                    *finish = Some(PromptAnswer::Int(Some(*input_value)));
                } else if cancel {
                    *finish = Some(PromptAnswer::Int(None));
                }
            });
        }
        PromptSpec::Text { text, .. } => {
            content(ui, None, false, text);
            ui.add_space(6.0);
            let field_w = ui.available_width();
            let resp = ui.add_sized(
                [field_w, 0.0],
                egui::TextEdit::singleline(input_text)
                    .align(egui::Align2::new(egui::Align::Min, egui::Align::Center)),
            );
            let _ = resp;
            ui.add_space(6.0);
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            super::widgets::right_in_row(ui, |ui| {
                let cancel = dialog_button(ui, "prohibit", i18n::tr("Cancel"), false).clicked();
                let ok = dialog_button(ui, "check", i18n::tr("OK"), true).clicked();
                if ok || enter {
                    *finish = Some(PromptAnswer::Text(Some(input_text.trim().to_string())));
                } else if cancel {
                    *finish = Some(PromptAnswer::Text(None));
                }
            });
        }
    }
}

/// Big reference-standard dialog icon: an accent-coloured question circle for
/// questions/choices, the level colour for message boxes.
fn paint_dialog_icon(ui: &mut Ui, show_icon: Option<MessageLevel>, question: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
    let painter = ui.painter();
    let center = rect.center();
    let t = &crate::ui::theme::current(ui).tokens;
    let (fill, glyph, size) = if question {
        (Color32::from(t.accent), "?", 24.0)
    } else {
        let (color, glyph): (Color32, &str) = match show_icon.unwrap_or(MessageLevel::Info) {
            MessageLevel::Info => (t.info.into(), "i"),
            MessageLevel::Warning => (t.warning.into(), "!"),
            MessageLevel::Critical => (t.error.into(), "✕"),
        };
        (color, glyph, 20.0)
    };
    painter.circle_filled(center, 20.0, fill);
    painter.circle_stroke(
        center,
        20.0,
        Stroke::new(1.0, Color32::from_black_alpha(40)),
    );
    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(size),
        t.on_accent.into(),
    );
}

/// Body text laid out through an explicit `LayoutJob`: no justification,
/// left aligned, wrapped at the width actually available in the row (the
/// plain `Label::wrap` path rendered stretched/spacey for the user).
fn paint_body_text(ui: &mut Ui, body: &str) {
    // Available width of the row after the icon: the galley wraps at it, so
    // the text can never overflow a narrow window.
    let width = ui.available_width().max(240.0);
    // Sentence paragraphs: the question sentence stays on its own lines and
    // the following sentence starts on a new line (user request).
    let body = split_sentences(body);
    let mut job = egui::text::LayoutJob::default();
    job.text = body.to_string();
    job.sections.push(egui::text::LayoutSection {
        leading_space: 0.0,
        wrap_indent: 0.0,
        byte_range: egui::text::ByteIndex::from(0)..egui::text::ByteIndex::from(job.text.len()),
        format: egui::TextFormat::default(),
    });
    job.wrap = egui::text::TextWrapping {
        max_width: width,
        ..Default::default()
    };
    job.justify = false;
    job.halign = egui::Align::Min;
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let (rect, _) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
    ui.painter()
        .galley(rect.min, galley, ui.visuals().text_color());
}

/// One non-interactive engine-check row: a square status checkbox and text
/// that wraps inside the remaining modal width. Each call is laid out as its
/// own horizontal block, so every check starts on a new line.
fn paint_check_line(ui: &mut Ui, state: PromptCheckState, text: &str) {
    let visuals = ui.visuals().clone();
    let (color, icon) = match state {
        PromptCheckState::Ok => (
            crate::ui::main_window::success_color(ui),
            crate::ui::vector_icons::VectorIcon::Check,
        ),
        PromptCheckState::Warn => (
            visuals.warn_fg_color,
            crate::ui::vector_icons::VectorIcon::Warning,
        ),
        PromptCheckState::Fail => (
            visuals.error_fg_color,
            crate::ui::vector_icons::VectorIcon::Close,
        ),
    };
    ui.horizontal_top(|ui| {
        let (box_rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
        ui.painter().rect(
            box_rect,
            egui::CornerRadius::same(3),
            Color32::TRANSPARENT,
            Stroke::new(1.0, visuals.weak_text_color()),
            egui::StrokeKind::Inside,
        );
        let icon_rect = egui::Rect::from_center_size(box_rect.center(), egui::vec2(11.0, 11.0));
        crate::ui::vector_icons::paint_icon_on(ui.painter(), icon_rect, icon, color);
        ui.add_space(6.0);
        ui.add(egui::Label::new(egui::RichText::new(text)).wrap_mode(egui::TextWrapMode::Wrap));
        ui.add_space(2.0);
    });
}

/// Right-aligned dialog button with a Breeze-style glyph; `focused` paints
/// the accent focus ring of the default button. Shared by the prompt family
/// and the password dialog (reference standard, user request 22.12.2026).
pub(crate) fn dialog_button(
    ui: &mut Ui,
    glyph: &str,
    text: impl Into<String>,
    focused: bool,
) -> egui::Response {
    let dark = ui.visuals().dark_mode;
    // Cached rasterisation + cached GPU texture (see `glyph_button`): the
    // glyph image depends only on (glyph, theme lightness).
    let rgba = crate::icon::cached_mono_menu_icon(glyph, 16, dark);
    let img = egui::ColorImage::from_rgba_unmultiplied([16, 16], &rgba);
    let tex = ui.ctx().load_texture_cached(
        format!("dlg_glyph_{glyph}"),
        egui::Id::unique(("dlg_glyph", glyph, dark)),
        img,
        egui::TextureOptions::LINEAR,
    );
    let mut btn = egui::Button::image_and_text(
        egui::Image::from_texture(&tex).max_size(egui::vec2(16.0, 16.0)),
        text.into(),
    );
    btn = btn.min_size(egui::vec2(76.0, 28.0));
    if focused {
        let accent: egui::Color32 = crate::ui::theme::current(ui).tokens.accent.into();
        btn = btn.stroke(Stroke::new(1.5, accent));
    }
    ui.add(btn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{measure_context, measure_guard};

    /// Test `Shared` (the password state and the unified transport need one).
    fn test_shared() -> Shared {
        let rt = tokio::runtime::Runtime::new().unwrap();
        crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        )
    }

    /// qBittorrent-style Confirm dialog: checkbox + custom button labels are
    /// rendered (user request 29.12.2026: delete dialog with content query).
    #[test]
    fn confirm_dialog_renders_checkbox_and_custom_buttons() {
        let spec = PromptSpec::Confirm {
            title: "Remove torrents".into(),
            text: "Sure?".into(),
            checkbox: Some("Also delete the content files".into()),
            affirmative: "Remove torrent".into(),
            negative: "Cancel".into(),
        };
        let ctx = measure_context();
        let _guard = measure_guard();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(560.0, 400.0),
        ));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(560.0, 400.0),
                )),
                ..Default::default()
            },
        ))
        .collect();
        let mut finish: Option<PromptAnswer> = None;
        let mut iv = 0i32;
        let mut it = String::new();
        let mut out = ctx.run_ui(input, |ui| {
            modal_frame(ui, |ui| {
                prompt_body(ui, &spec, &mut iv, &mut it, &mut finish);
            });
        });
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        let joined = texts.join("|");
        assert!(
            joined.contains("Also delete the content files"),
            "checkbox missing: {joined}"
        );
        assert!(joined.contains("Remove torrent"), "affirmative: {joined}");
        assert!(joined.contains("Cancel"), "negative: {joined}");
    }

    /// A Confirm WITHOUT a checkbox answers `Some(true)` on the affirmative
    /// button. Regression for user report 01.01.2027 («удаление созданной темы
    /// не работает»): the 0-valued input buffer used to turn «Delete» into
    /// `Some(false)`, so every confirmation without a checkbox (theme delete,
    /// the uv install offer) was silently treated as a refusal. With a checkbox
    /// present the answer is still the checkbox state (untouched = `false`).
    #[test]
    fn confirm_affirmative_follows_checkbox_only_when_present() {
        let ctx = measure_context();
        let _guard = measure_guard();
        let input = |ev: Vec<egui::Event>| {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(560.0, 400.0),
            ));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(560.0, 400.0),
                    )),
                    ..Default::default()
                },
            ))
            .collect();
            i.events = ev;
            i
        };
        // --- no checkbox: affirmative = Some(true) ---
        let spec = PromptSpec::Confirm {
            title: "Delete theme".into(),
            text: "Delete the theme?".into(),
            checkbox: None,
            affirmative: "Delete".into(),
            negative: "Cancel".into(),
        };
        let mut finish: Option<PromptAnswer> = None;
        let mut iv = 0i32;
        let mut it = String::new();
        let mut out = ctx.run_ui(input(vec![]), |ui| {
            modal_frame(ui, |ui| {
                prompt_body(ui, &spec, &mut iv, &mut it, &mut finish);
            });
        });
        out.textures_delta.clear();
        let rect = out
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == "Delete" => {
                    Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                }
                _ => None,
            })
            .expect("Delete button rendered");
        for ev in [
            vec![egui::Event::PointerMoved(rect.center())],
            vec![egui::Event::PointerButton {
                pos: rect.center(),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }],
            vec![egui::Event::PointerButton {
                pos: rect.center(),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
        ] {
            let _out = ctx.run_ui(input(ev), |ui| {
                modal_frame(ui, |ui| {
                    prompt_body(ui, &spec, &mut iv, &mut it, &mut finish);
                });
            });
        }
        assert_eq!(
            finish,
            Some(PromptAnswer::Confirm(Some(true))),
            "affirmative without a checkbox must be a plain «yes»"
        );

        // --- with a checkbox, untouched: affirmative = Some(false) ---
        let spec_cb = PromptSpec::Confirm {
            title: "Remove".into(),
            text: "Sure?".into(),
            checkbox: Some("Also delete files".into()),
            affirmative: "Remove".into(),
            negative: "Cancel".into(),
        };
        let mut finish_cb: Option<PromptAnswer> = None;
        let mut iv2 = 0i32;
        let mut it2 = String::new();
        let mut out2 = ctx.run_ui(input(vec![]), |ui| {
            modal_frame(ui, |ui| {
                prompt_body(ui, &spec_cb, &mut iv2, &mut it2, &mut finish_cb);
            });
        });
        out2.textures_delta.clear();
        let rect2 = out2
            .shapes
            .iter()
            .find_map(|sh| match &sh.shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == "Remove" => {
                    Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                }
                _ => None,
            })
            .expect("Remove button rendered");
        for ev in [
            vec![egui::Event::PointerMoved(rect2.center())],
            vec![egui::Event::PointerButton {
                pos: rect2.center(),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }],
            vec![egui::Event::PointerButton {
                pos: rect2.center(),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
        ] {
            let _out = ctx.run_ui(input(ev), |ui| {
                modal_frame(ui, |ui| {
                    prompt_body(ui, &spec_cb, &mut iv2, &mut it2, &mut finish_cb);
                });
            });
        }
        assert_eq!(
            finish_cb,
            Some(PromptAnswer::Confirm(Some(false))),
            "with an unchecked checkbox the affirmative carries the checkbox state"
        );
    }

    /// When the window is shorter than the real content (Windows
    /// miscalculates the modal height, user report 31.12.2026), the render
    /// grows the refit height to the actual content.
    #[test]
    fn modal_grows_when_content_overflows_window() {
        // No outer measure_guard here: PromptApp::new runs the headless
        // measurement itself (which takes the guard) — holding it again
        // deadlocks the shared non-reentrant lock.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let shared = crate::ui::new_context(
            crate::config::Config::default(),
            crate::sudo::Sudo::new(""),
            rt.handle().clone(),
        );
        let long = "cuBLAS 13 did not load (cublasLt64_13.dll is not beside the executable): download a CUDA 13 libcublas zip from the NVIDIA redist and copy the DLLs beside basalt.exe";
        let spec = PromptSpec::Checks {
            title: "Engine checks".into(),
            lines: (0..5)
                .map(|i| PromptCheckLine {
                    state: PromptCheckState::Fail,
                    text: format!("{long} #{i}"),
                })
                .collect(),
            secondary: "Open log".into(),
            primary: "Check again".into(),
            tertiary: None,
        };
        let want_before = spec.desired_size()[1];
        let mut app = PromptApp::new(shared, spec, None, None, None);
        // Simulate the too-short Windows window.
        app.want[1] = want_before - 90.0;
        let ctx = egui::Context::default();
        let size = egui::vec2(MODAL_W, app.want[1]);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            },
        ))
        .collect();
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        out.textures_delta.clear();
        assert!(
            app.want[1] >= want_before - 2.0,
            "render must grow to the content height: want {} vs measured {want_before}",
            app.want[1]
        );
    }

    #[test]
    fn checks_dialog_renders_lines_and_side_by_side_actions() {
        let spec = PromptSpec::Checks {
            title: "Engine checks".into(),
            lines: vec![
                PromptCheckLine {
                    state: PromptCheckState::Ok,
                    text: "Config check passed".into(),
                },
                PromptCheckLine {
                    state: PromptCheckState::Fail,
                    text: "No GPU".into(),
                },
            ],
            secondary: "Open log".into(),
            primary: "Check again".into(),
            tertiary: Some("Install missing".into()),
        };
        let ctx = measure_context();
        let _guard = measure_guard();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(560.0, 400.0),
        ));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(560.0, 400.0),
                )),
                ..Default::default()
            },
        ))
        .collect();
        let mut finish: Option<PromptAnswer> = None;
        let mut iv = 0i32;
        let mut it = String::new();
        let mut out = ctx.run_ui(input, |ui| {
            modal_frame(ui, |ui| {
                prompt_body(ui, &spec, &mut iv, &mut it, &mut finish);
            });
        });
        out.textures_delta.clear();
        let mut placed: Vec<(String, egui::Rect)> = Vec::new();
        for sh in &out.shapes {
            if let egui::epaint::Shape::Text(t) = &sh.shape {
                placed.push((
                    t.galley.text().to_string(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                ));
            }
        }
        let find = |needle: &str| {
            placed
                .iter()
                .find(|(text, _)| text == needle)
                .map(|(_, r)| *r)
                .unwrap_or_else(|| panic!("{needle:?} missing: {placed:?}"))
        };
        assert!(find("Config check passed").top() < find("No GPU").top());
        let open_log = find("Open log");
        let check_again = find("Check again");
        assert!(
            (open_log.center().y - check_again.center().y).abs() < 1.0,
            "actions must be on one row: {open_log:?} {check_again:?}"
        );
        assert!(open_log.right() < check_again.left());
        assert!(
            !placed.iter().any(|(text, _)| text == "Close"),
            "the checks dialog has no Close button: {placed:?}"
        );
        let checkboxes = out
            .shapes
            .iter()
            .filter(|sh| match &sh.shape {
                egui::epaint::Shape::Rect(r) => {
                    r.stroke.width > 0.0
                        && r.rect.width() >= 15.0
                        && r.rect.width() <= 17.0
                        && r.rect.height() >= 15.0
                        && r.rect.height() <= 17.0
                }
                _ => false,
            })
            .count();
        assert_eq!(checkboxes, 2, "one checkbox per check line");
        // The dependency-repair action (user request 31.12.2026) sits on the
        // same row, left of the log action.
        let install = find("Install missing");
        assert!(
            install.right() < open_log.left(),
            "repair action left of the log action: {install:?} {open_log:?}"
        );
        assert!(
            (install.center().y - check_again.center().y).abs() < 1.0,
            "repair action shares the row: {install:?}"
        );
        // Clicking it answers Choice(Some(2)).
        let mut finish2: Option<PromptAnswer> = None;
        let mut iv2 = 0i32;
        let mut it2 = String::new();
        let click_input = |ev: Vec<egui::Event>| {
            let mut i = egui::RawInput::default();
            i.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(560.0, 400.0),
            ));
            i.viewports = std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    inner_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(560.0, 400.0),
                    )),
                    ..Default::default()
                },
            ))
            .collect();
            i.events = ev;
            i
        };
        for ev in [
            vec![egui::Event::PointerMoved(install.center())],
            vec![egui::Event::PointerButton {
                pos: install.center(),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }],
            vec![egui::Event::PointerButton {
                pos: install.center(),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
        ] {
            let _out = ctx.run_ui(click_input(ev), |ui| {
                modal_frame(ui, |ui| {
                    prompt_body(ui, &spec, &mut iv2, &mut it2, &mut finish2);
                });
            });
        }
        assert_eq!(
            finish2,
            Some(PromptAnswer::Choice(Some(2))),
            "the repair action answers index 2"
        );
    }

    #[test]
    fn sentences_split_into_paragraphs() {
        // The question sentence stays on its own lines; the next sentence
        // starts on a new line (user request 22.12.2026).
        let split = split_sentences(
            "Удалить недокачанный файл «X.basalt» (4.76 ГБ)? Закачку придётся начать заново.",
        );
        let paras: Vec<&str> = split.split('\n').collect();
        assert_eq!(paras.len(), 2);
        assert!(paras[0].ends_with('?'));
        assert!(paras[1].starts_with("Закачку"));
        // Decimals and dots inside tokens do not split.
        assert_eq!(split_sentences("Value 4.76 ok."), "Value 4.76 ok.");
        // Explicit newlines survive as paragraph separators.
        assert_eq!(split_sentences("A.\nB."), "A.\nB.");
    }

    #[test]
    fn reply_file_roundtrip_and_timeout_cancel() {
        let path = reply_file_path(12345);
        let _ = std::fs::remove_file(&path);
        // Atomic write + read-remove roundtrip for every answer variant.
        for answer in [
            PromptAnswer::Bool(true),
            PromptAnswer::Choice(Some(2)),
            PromptAnswer::Int(None),
            PromptAnswer::Text(Some("p".into())),
        ] {
            write_reply_file(&path, &answer).unwrap();
            assert_eq!(take_reply_file(&path), Some(answer));
            assert!(take_reply_file(&path).is_none()); // consumed
        }
        // A late writer (prompt child answered just after polling started)
        // is picked up by the polling loop.
        let p2 = reply_file_path(12346);
        let _ = std::fs::remove_file(&p2);
        let writer = {
            let p2 = p2.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(250));
                write_reply_file(&p2, &PromptAnswer::Bool(false)).unwrap();
            })
        };
        assert_eq!(
            wait_reply_file(&p2, Duration::from_secs(5)),
            Some(PromptAnswer::Bool(false))
        );
        writer.join().unwrap();
        // Nothing written → cancel after the timeout, file cleaned up.
        let p3 = reply_file_path(12347);
        let _ = std::fs::remove_file(&p3);
        assert_eq!(wait_reply_file(&p3, Duration::from_millis(300)), None);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&p2);
    }

    #[test]
    fn prompt_specs_describe_sizes_titles_and_icons() {
        let q = PromptSpec::Question {
            title: "Update Engine".into(),
            text: "New engine version available: b (current: a). Update now?".into(),
            default_yes: true,
        };
        assert_eq!(q.title(), "Update Engine");
        assert_eq!(q.cancel_answer(), PromptAnswer::Bool(false));
        // Width is the fixed modal standard; the height comes from the
        // headless measurement of the REAL body layout (no char-count guess).
        let qs = q.desired_size();
        assert_eq!(qs[0], MODAL_W);
        assert!(qs[1] > 0.0);
        assert_eq!(
            qs,
            measure_prompt_size(&q),
            "size must match the measured body"
        );

        let msg = PromptSpec::Message {
            title: "Error".into(),
            text: "Failed".into(),
            level: MessageLevel::Critical,
        };
        assert_eq!(msg.title(), "Error");
        assert_eq!(msg.cancel_answer(), PromptAnswer::Bool(false));
        assert!(msg.desired_size()[1] > 0.0);
        let ch = PromptSpec::Choice {
            title: "Install Engine".into(),
            text: "The engine is not installed.".into(),
            options: vec![
                "System service (systemd)".into(),
                "Launch command (run by the app)".into(),
            ],
            cancel_label: Some("Cancel".into()),
        };
        assert!(ch.desired_size()[1] > 150.0);
        assert_eq!(ch.cancel_answer(), PromptAnswer::Choice(None));
        let int = PromptSpec::InputInt {
            title: "Install Engine".into(),
            text: "Engine port:".into(),
            default: 8080,
            min: 1,
            max: 65535,
        };
        assert_eq!(int.cancel_answer(), PromptAnswer::Int(None));
        let txt = PromptSpec::Text {
            title: "Export".into(),
            text: "Path:".into(),
            default: "/tmp/x.txt".into(),
        };
        assert_eq!(txt.title(), "Export");
        assert_eq!(txt.body_text(), "Path:");
        assert_eq!(txt.cancel_answer(), PromptAnswer::Text(None));
        assert_eq!(
            PromptApp::new(test_shared(), txt, None, None, None).input_text,
            "/tmp/x.txt"
        );
        // The password spec is part of the unified modal family: fixed
        // polkit-style geometry, Bool answer, cancel = false.
        let pwd = PromptSpec::Password {
            title: "Authentication required".into(),
        };
        assert_eq!(pwd.title(), "Authentication required");
        assert_eq!(pwd.body_text(), "");
        assert_eq!(pwd.cancel_answer(), PromptAnswer::Bool(false));
        // Content-fit: width fixed, height measured (buttons must fit).
        let size = pwd.desired_size();
        assert_eq!(size[0], 576.0);
        assert_eq!(size[1], password::password_content_size()[1]);
        assert!(size[1] > 160.0, "password height must fit the button bar");
        let app = PromptApp::new(test_shared(), pwd, None, None, None);
        assert!(app.pwd.is_some(), "password spec builds the password state");
    }

    /// The shared modal frame puts the SAME [`MODAL_MARGIN`] on all four
    /// sides (user request 29.12.2026: «поля были равномерными со всех
    /// сторон»): the content origin sits exactly at the margin and the inner
    /// width is the window width minus two margins.
    #[test]
    fn modal_frame_has_uniform_margins() {
        let _guard = crate::ui::measure_guard();
        let ctx = egui::Context::default();
        let probe = egui::vec2(MODAL_W, 400.0);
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
        let mut origin = None;
        let mut inner_w = 0.0;
        let mut out = ctx.run_ui(input, |ui| {
            modal_frame(ui, |ui| {
                origin = Some(ui.cursor().min);
                inner_w = ui.available_width();
                ui.label("x");
            });
        });
        out.textures_delta.clear();
        let origin = origin.expect("frame ran");
        assert!(
            (origin.x - MODAL_MARGIN).abs() < 0.5 && (origin.y - MODAL_MARGIN).abs() < 0.5,
            "content must start at the margin on all sides: {origin:?}"
        );
        assert!(
            (inner_w - (MODAL_W - 2.0 * MODAL_MARGIN)).abs() < 0.5,
            "inner width must leave one margin per side: {inner_w}"
        );
    }

    /// The measured size follows the REAL glyph layout in every locale (no
    /// char-count guess): a longer body never produces a smaller window, and
    /// repeated measurement is stable. Guards the user request 29.12.2026
    /// («универсальный способ рендера … для любого языка»).
    #[test]
    fn prompt_size_is_measured_per_language_not_guessed() {
        let _guard = crate::ui::lang_test_guard();
        let old = i18n::current_lang();
        i18n::load_languages(None);
        let short = "Done.".to_string();
        let long = "First sentence here. Second sentence is much longer. Third sentence follows."
            .to_string();
        for lang in ["en", "ru", "de", "tr", "zh", "ar", "ja", "ko"] {
            i18n::set_language(lang, None);
            let mk = |text: String| PromptSpec::Question {
                title: "T".into(),
                text,
                default_yes: true,
            };
            let s_short = mk(short.clone()).desired_size();
            let s_long = mk(long.clone()).desired_size();
            assert_eq!(s_short[0], MODAL_W);
            assert_eq!(s_long[0], MODAL_W);
            assert!(s_short[1] > 0.0 && s_long[1] > 0.0);
            assert!(
                s_long[1] >= s_short[1],
                "longer text must not shrink the window in {lang}: {s_short:?} vs {s_long:?}"
            );
            assert_eq!(
                s_long,
                mk(long.clone()).desired_size(),
                "measurement must be stable"
            );
        }
        i18n::set_language(&old, None);
    }

    #[test]
    fn password_prompt_renders_headless_and_answers_via_channel() {
        // The unified modal family: the sudo password is a Prompt spec. A
        // headless pass must render the polkit-style body without finishing,
        // and the window-X abort must deliver `Bool(false)` over the single
        // prompt transport (channel here).
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        let size = egui::vec2(
            password::password_content_size()[0],
            password::password_content_size()[1],
        );
        input.screen_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), size));
        input.viewports = std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                inner_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), size)),
                ..Default::default()
            },
        ))
        .collect();
        let (tx, rx) = std::sync::mpsc::channel();
        reset_prompt_answered();
        let mut app = PromptApp::new(
            test_shared(),
            PromptSpec::Password {
                title: "Authentication required".into(),
            },
            Some(tx),
            None,
            None,
        );
        let mut out = ctx.run_ui(input, |ui| app.render(ui));
        out.textures_delta.clear();
        assert!(!app.should_close, "rendering alone must not finish");
        app.abort();
        assert!(app.should_close);
        assert_eq!(rx.recv().unwrap(), PromptAnswer::Bool(false));
    }

    #[test]
    fn prompt_app_answers_once_via_channel_or_ipc_and_aborts_cancel() {
        let spec = PromptSpec::Question {
            title: "T".into(),
            text: "Q?".into(),
            default_yes: true,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        reset_prompt_answered();
        let mut app = PromptApp::new(test_shared(), spec.clone(), Some(tx), None, None);
        app.answer(PromptAnswer::Bool(true));
        assert!(app.should_close);
        assert_eq!(rx.recv().unwrap(), PromptAnswer::Bool(true));
        // Second answer is ignored.
        app.answer(PromptAnswer::Bool(false));
        assert!(rx.try_recv().is_err());
        assert!(prompt_was_answered());

        reset_prompt_answered();
        let mut aborted = PromptApp::new(
            test_shared(),
            spec,
            Some(std::sync::mpsc::channel().0),
            None,
            None,
        );
        aborted.abort();
        assert!(aborted.should_close);
        assert!(prompt_was_answered());
    }
}
