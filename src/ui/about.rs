//! About dialog: app identity, version, author, repo and license.

use egui::{RichText, Ui};

use crate::paths;
use crate::ui::Shared;

pub struct AboutApp {
    _shared: Shared,
    /// Set by the Close button; the host closes the viewport (the legacy
    /// `eframe::App` wrapper translates it into a close command).
    pub should_close: bool,
}

impl AboutApp {
    pub(crate) fn new(shared: Shared) -> Self {
        Self {
            _shared: shared,
            should_close: false,
        }
    }

    /// Render the dialog into `ui` (host viewport or legacy window).
    pub fn render(&mut self, ui: &mut Ui) {
        let mut close = false;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(12.0);
                ui.heading(paths::APP_NAME);
                ui.label(format!("v{}", paths::APP_VERSION));
                ui.add_space(8.0);
                ui.label(RichText::new("Rust port of the basalt-manager tray app").italics());
                ui.add_space(12.0);
                ui.group(|ui| {
                    ui.label(format!("Author: {}", paths::AUTHOR_NAME));
                    ui.label(format!("Email: {}", paths::AUTHOR_EMAIL));
                    ui.hyperlink_to(paths::REPO_URL, paths::REPO_URL);
                    ui.hyperlink_to(paths::DOCS_URL, paths::DOCS_URL);
                    ui.label(paths::LICENSE_NAME);
                });
                ui.add_space(12.0);
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        });
        if close {
            self.should_close = true;
        }
    }
}

