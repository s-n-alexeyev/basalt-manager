//! About dialog: app identity, version, author, repo and license.

use egui::{RichText, Ui};

use crate::paths;
use crate::ui::Shared;

pub struct AboutApp {
    _shared: Shared,
}

impl AboutApp {
    fn new(shared: Shared) -> Self {
        Self { _shared: shared }
    }
}

impl eframe::App for AboutApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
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
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        });
    }
}

pub fn about_factory(shared: Shared) -> Box<dyn eframe::App> {
    Box::new(AboutApp::new(shared))
}
