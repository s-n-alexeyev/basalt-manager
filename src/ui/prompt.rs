//! Generic prompt dialogs (original `ask_question`, `_ask_engine_install_mode`,
//! `warn_box`, `info_box`, `_exec_message_box` and `QInputDialog.getInt`).
//!
//! They run either as in-process egui viewports (host/dialog child) or as
//! child processes spawned by the tray-daemon controller; in the child case
//! the answer travels back over IPC (`Msg::PromptAnswer`) to the waiting
//! controller thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use egui::{Color32, FontId, Rect, Stroke, Ui};
use serde::{Deserialize, Serialize};

use crate::i18n;

/// Answer produced by a prompt dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptAnswer {
    Bool(bool),
    Choice(Option<usize>),
    Int(Option<i32>),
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
    InputInt {
        title: String,
        text: String,
        default: i32,
        min: i32,
        max: i32,
    },
}

impl PromptSpec {
    pub fn title(&self) -> &str {
        match self {
            PromptSpec::Question { title, .. }
            | PromptSpec::Message { title, .. }
            | PromptSpec::Choice { title, .. }
            | PromptSpec::InputInt { title, .. } => title,
        }
    }

    pub fn body_text(&self) -> &str {
        match self {
            PromptSpec::Question { text, .. }
            | PromptSpec::Message { text, .. }
            | PromptSpec::Choice { text, .. }
            | PromptSpec::InputInt { text, .. } => text,
        }
    }

    /// Window uses the blue question-mark icon (original `ask_question` and
    /// `_ask_engine_install_mode` set `make_question_icon()`; message boxes
    /// and `QInputDialog.getInt` keep the standard app icon).
    pub fn uses_question_icon(&self) -> bool {
        matches!(self, PromptSpec::Question { .. } | PromptSpec::Choice { .. })
    }

    pub fn cancel_answer(&self) -> PromptAnswer {
        match self {
            PromptSpec::Question { .. } | PromptSpec::Message { .. } => PromptAnswer::Bool(false),
            PromptSpec::Choice { .. } => PromptAnswer::Choice(None),
            PromptSpec::InputInt { .. } => PromptAnswer::Int(None),
        }
    }

    /// Content-fit window size [w, h] (original QMessageBox/QInputDialog auto
    /// sizing). Width is fixed at 420 logical px; height grows with the number
    /// of wrapped text lines and buttons.
    pub fn desired_size(&self) -> [f32; 2] {
        let lines = estimate_lines(self.body_text(), 38);
        let base = 40.0 + lines as f32 * 20.0;
        let extra = match self {
            PromptSpec::Question { .. } | PromptSpec::Message { .. } => 44.0,
            PromptSpec::Choice { options, cancel_label, .. } => {
                20.0 + options.len() as f32 * 34.0
                    + if cancel_label.is_some() { 34.0 } else { 0.0 }
            }
            PromptSpec::InputInt { .. } => 74.0,
        };
        [420.0, (base + extra).max(150.0)]
    }
}

fn estimate_lines(text: &str, width_chars: usize) -> usize {
    let mut total = 0usize;
    for para in text.split('\n') {
        let chars = para.chars().count();
        total += ((chars.max(1) + width_chars - 1) / width_chars).max(1);
    }
    total.max(1)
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

pub struct PromptApp {
    spec: PromptSpec,
    tx: Option<Sender<PromptAnswer>>,
    /// Child-process prompt id (None for in-process dialogs).
    prompt_id: Option<u64>,
    input_value: i32,
    answered: bool,
    pub should_close: bool,
}

impl PromptApp {
    pub fn new(spec: PromptSpec, tx: Option<Sender<PromptAnswer>>, prompt_id: Option<u64>) -> Self {
        let input_value = match &spec {
            PromptSpec::InputInt { default, .. } => *default,
            _ => 0,
        };
        Self {
            spec,
            tx,
            prompt_id,
            input_value,
            answered: false,
            should_close: false,
        }
    }

    /// Window title supplied by `DialogKind::Prompt`.
    pub fn title(&self) -> &str {
        self.spec.title()
    }

    pub fn is_question_icon(&self) -> bool {
        self.spec.uses_question_icon()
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
        if let Some(tx) = &self.tx {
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
        if super::esc_pressed(ui) {
            self.abort();
            return;
        }
        let spec = self.spec.clone();
        let mut finish: Option<PromptAnswer> = None;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.add_space(12.0);
            let content = |ui: &mut Ui, show_icon: Option<MessageLevel>, question: bool, body: &str| {
                ui.horizontal_top(|ui| {
                    if question {
                        paint_question_glyph(ui);
                    } else if let Some(level) = show_icon {
                        paint_icon(ui, level);
                    }
                    ui.add_sized(
                        [330.0, 0.0],
                        egui::Label::new(body.to_string()).wrap(),
                    );
                });
            };
            match spec.clone() {
                PromptSpec::Message { text, level, .. } => {
                    content(ui, Some(level), false, &text);
                    ui.add_space(8.0);
                    super::widgets::right_in_row(ui, |ui| {
                        if ui
                            .add(egui::Button::new(i18n::tr("OK")).min_size(egui::vec2(80.0, 28.0)))
                            .clicked()
                            || ui.input(|i| i.key_pressed(egui::Key::Enter))
                        {
                            finish = Some(PromptAnswer::Bool(true));
                        }
                    });
                }
                PromptSpec::Question { text, default_yes, .. } => {
                    content(ui, None, true, &text);
                    ui.add_space(8.0);
                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    super::widgets::right_in_row(ui, |ui| {
                        let yes = ui
                            .add(egui::Button::new(i18n::tr("Yes")).min_size(egui::vec2(76.0, 28.0)))
                            .clicked();
                        let no = ui
                            .add(egui::Button::new(i18n::tr("No")).min_size(egui::vec2(76.0, 28.0)))
                            .clicked();
                        if yes || (enter && default_yes) {
                            finish = Some(PromptAnswer::Bool(true));
                        } else if no || (enter && !default_yes) {
                            finish = Some(PromptAnswer::Bool(false));
                        }
                    });
                }
                PromptSpec::Choice { text, options, cancel_label, .. } => {
                    content(ui, None, true, &text);
                    ui.add_space(8.0);
                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.vertical(|ui| {
                        for (idx, opt) in options.iter().enumerate() {
                            let resp = ui
                                .add_enabled(
                                    finish.is_none(),
                                    egui::Button::new(opt.as_str()).min_size(egui::vec2(340.0, 28.0)),
                                )
                                .clicked();
                            if resp || (enter && idx == 0 && finish.is_none()) {
                                finish = Some(PromptAnswer::Choice(Some(idx)));
                            }
                        }
                        if let Some(label) = cancel_label.as_ref() {
                            if ui
                                .add_enabled(
                                    finish.is_none(),
                                    egui::Button::new(label.as_str()).min_size(egui::vec2(340.0, 28.0)),
                                )
                                .clicked()
                            {
                                finish = Some(PromptAnswer::Choice(None));
                            }
                        }
                    });
                }
                PromptSpec::InputInt { text, min, max, .. } => {
                    content(ui, None, false, &text);
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::DragValue::new(&mut self.input_value)
                                .range(min..=max)
                                .speed(1),
                        );
                    });
                    ui.add_space(6.0);
                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    super::widgets::right_in_row(ui, |ui| {
                        let ok = ui
                            .add(egui::Button::new(i18n::tr("OK")).min_size(egui::vec2(80.0, 28.0)))
                            .clicked();
                        let cancel = ui
                            .add(egui::Button::new(i18n::tr("Cancel")).min_size(egui::vec2(80.0, 28.0)))
                            .clicked();
                        if ok || enter {
                            finish = Some(PromptAnswer::Int(Some(self.input_value)));
                        } else if cancel {
                            finish = Some(PromptAnswer::Int(None));
                        }
                    });
                }
            }
        });
        if let Some(answer) = finish {
            self.answer(answer);
        }
    }
}

/// Standard question-mark icon drawn next to question/choice bodies.
fn paint_question_glyph(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
    let painter = ui.painter();
    let circle = rect.center();
    painter.circle_filled(circle, 15.0, Color32::from_rgb(0x3B, 0x82, 0xF6));
    painter.circle_stroke(circle, 15.0, Stroke::new(1.0, Color32::from_black_alpha(40)));
    painter.text(
        circle,
        egui::Align2::CENTER_CENTER,
        "?",
        FontId::proportional(22.0),
        Color32::WHITE,
    );
}

fn paint_icon(ui: &mut Ui, level: MessageLevel) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
    let painter = ui.painter();
    let (color, glyph) = match level {
        MessageLevel::Info => (Color32::from_rgb(0x3B, 0x82, 0xF6), "i"),
        MessageLevel::Warning => (Color32::from_rgb(0xF5, 0x9E, 0x0B), "!"),
        MessageLevel::Critical => (Color32::from_rgb(0xEF, 0x44, 0x44), "✕"),
    };
    let circle = rect.center();
    painter.circle_filled(circle, 15.0, color);
    painter.circle_stroke(circle, 15.0, Stroke::new(1.0, Color32::from_black_alpha(40)));
    painter.text(
        circle,
        egui::Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(20.0),
        Color32::WHITE,
    );
    let _: Rect = rect;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_specs_describe_sizes_titles_and_icons() {
        let q = PromptSpec::Question {
            title: "Update Engine".into(),
            text: "New engine version available: b (current: a). Update now?".into(),
            default_yes: true,
        };
        assert_eq!(q.title(), "Update Engine");
        assert!(q.uses_question_icon());
        assert_eq!(q.cancel_answer(), PromptAnswer::Bool(false));
        let sz = q.desired_size();
        assert!(sz[0] >= 420.0 && sz[1] >= 150.0);

        let msg = PromptSpec::Message {
            title: "Error".into(),
            text: "Failed".into(),
            level: MessageLevel::Critical,
        };
        assert!(!msg.uses_question_icon());
        let ch = PromptSpec::Choice {
            title: "Install Engine".into(),
            text: "The engine is not installed.".into(),
            options: vec!["System service (systemd)".into(), "Launch command (run by the app)".into()],
            cancel_label: Some("Cancel".into()),
        };
        assert!(ch.uses_question_icon());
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
        let mut app = PromptApp::new(spec.clone(), Some(tx), None);
        app.answer(PromptAnswer::Bool(true));
        assert!(app.should_close);
        assert_eq!(rx.recv().unwrap(), PromptAnswer::Bool(true));
        // Second answer is ignored.
        app.answer(PromptAnswer::Bool(false));
        assert!(rx.try_recv().is_err());
        assert!(prompt_was_answered());

        reset_prompt_answered();
        let mut aborted = PromptApp::new(spec, Some(std::sync::mpsc::channel().0), None);
        aborted.abort();
        assert!(aborted.should_close);
        assert!(prompt_was_answered());
    }
}
