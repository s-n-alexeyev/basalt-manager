//! Native OS file/folder picker helper.
//!
//! The old in-app picker was a stand-in, not an OS dialog. All call sites now
//! use `rfd`: XDG Desktop Portal on Linux, the native Windows dialog on
//! Windows, and the platform dialog elsewhere. `rfd`'s blocking API must not
//! run on the egui thread, so each request owns a tiny worker thread and
//! reports only successful selections through the caller's channel.

use std::path::Path;
use std::sync::mpsc::Sender;

/// Open a native file or folder picker asynchronously.
///
/// `dir` chooses a folder; otherwise the dialog picks a file. The starting
/// directory is used when it exists. A canceled dialog sends nothing, matching
/// the previous picker's behavior.
pub(crate) fn open(dir: bool, title: &str, initial: &str, tx: Sender<String>) {
    let title = title.to_string();
    let initial = initial.to_string();
    std::thread::spawn(move || {
        let mut dialog = rfd::FileDialog::new().set_title(title);
        if !initial.is_empty() {
            let start = Path::new(&initial);
            if start.is_dir() {
                dialog = dialog.set_directory(start);
            } else if let Some(parent) = start.parent().filter(|p| p.is_dir()) {
                dialog = dialog.set_directory(parent);
            }
        }

        let selected = if dir {
            dialog.pick_folder()
        } else {
            dialog.pick_file()
        };
        if let Some(path) = selected {
            // Cancellation and a broken UI channel are both harmless: the
            // caller simply keeps the old value.
            let _ = tx.send(path.to_string_lossy().into_owned());
        }
    });
}
