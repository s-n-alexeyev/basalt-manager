//! File/folder picker dialog — the port's stand-in for the original's
//! `QFileDialog` rows (models directory / engine config file / translations
//! folder). Lists one directory at a time (folders first), navigates into
//! folders, picks a file (file mode) or the current folder (folder mode) and
//! returns it through the channel.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use egui::Ui;

use crate::i18n;
use crate::ui::Shared;

pub struct FilePickerApp {
    _shared: Shared,
    dir_mode: bool,
    title: String,
    /// Directory currently browsed.
    path: PathBuf,
    /// Selected file (file mode).
    selected: Option<PathBuf>,
    /// Sends the chosen path to the opener on Select.
    tx: Sender<String>,
    pub should_close: bool,
}

impl FilePickerApp {
    pub(crate) fn new(
        shared: Shared,
        dir: bool,
        title: String,
        initial: String,
        tx: Sender<String>,
    ) -> Self {
        // Browse the initial path: a directory itself, or its parent (with the
        // file pre-selected when it exists).
        let init = Path::new(&initial);
        let (path, selected) = if init.is_dir() {
            (init.to_path_buf(), None)
        } else if let Some(parent) = init.parent() {
            if parent.is_dir() {
                (parent.to_path_buf(), Some(init.to_path_buf()))
            } else {
                (PathBuf::from("/"), None)
            }
        } else {
            (PathBuf::from("/"), None)
        };
        Self {
            _shared: shared,
            dir_mode: dir,
            title,
            path,
            selected,
            tx,
            should_close: false,
        }
    }

    /// Render the dialog into `ui` (host viewport).
    pub fn render(&mut self, ui: &mut Ui) {
        // Escape closes the dialog (Qt QDialog reject parity).
        if super::esc_pressed(ui) {
            self.should_close = true;
            return;
        }

        let mut cd: Option<PathBuf> = None;
        let mut pick: Option<PathBuf> = None;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button(i18n::tr("..")).clicked() {
                    if let Some(p) = self.path.parent() {
                        self.path = p.to_path_buf();
                    }
                    self.selected = None;
                }
                ui.label(
                    egui::RichText::new(self.path.to_string_lossy().as_ref())
                        .monospace()
                        .weak(),
                );
            });
            ui.label(egui::RichText::new(&self.title).strong());
            egui::ScrollArea::vertical().show(ui, |ui| {
                let entries = read_dir_sorted(&self.path);
                for (name, is_dir) in entries {
                    let full = self.path.join(&name);
                    if is_dir {
                        if ui
                            .add(egui::Button::new(egui::RichText::new(format!("{name}/"))))
                            .clicked()
                        {
                            cd = Some(full);
                        }
                    } else if !self.dir_mode {
                        let sel = self
                            .selected
                            .as_ref()
                            .is_some_and(|s| s == &full);
                        if ui
                            .selectable_label(sel, egui::RichText::new(&name))
                            .clicked()
                        {
                            pick = Some(full);
                        }
                    }
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let chosen_label = if self.dir_mode {
                    i18n::tr("Select this folder")
                } else {
                    i18n::tr("Select")
                };
                let enabled = self.dir_mode || self.selected.is_some();
                if ui.add_enabled(enabled, egui::Button::new(chosen_label)).clicked() {
                    let out = if self.dir_mode {
                        self.path.clone()
                    } else {
                        self.selected.clone().unwrap_or_default()
                    };
                    let _ = self.tx.send(out.to_string_lossy().into_owned());
                    self.should_close = true;
                }
                if ui.button(i18n::tr("Cancel")).clicked() {
                    self.should_close = true;
                }
            });
        });
        if let Some(d) = cd {
            self.path = d;
            self.selected = None;
        }
        if let Some(p) = pick {
            self.selected = Some(p);
        }
    }
}

/// Directory entries, folders first (case-insensitive), then files.
fn read_dir_sorted(path: &Path) -> Vec<(String, bool)> {    let mut out: Vec<(String, bool)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(path) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let is_dir = e.path().is_dir();
            out.push((name, is_dir));
        }
    }
    out.sort_by(|a, b| {
        b.1
            .cmp(&a.1)
            .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
    });
    out
}