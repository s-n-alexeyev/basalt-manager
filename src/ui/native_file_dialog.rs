//! Native OS file/folder picker helper.
//!
//! The old in-app picker was a stand-in, not an OS dialog. All call sites now
//! use a native dialog: KDE uses `kdialog` so its titlebar can carry our
//! application icon rendered for the configured icon theme (`icon_theme`:
//! color/dark/light — user request 31.12.2026), other Linux desktops use
//! `rfd` (XDG Desktop Portal), Windows uses the native Windows dialog (its
//! titlebar shows the standard coloured PE resource icon), and other
//! platforms use the platform dialog. Blocking APIs must not run on the egui
//! thread, so each request owns a tiny worker thread and reports only
//! successful selections through the caller's channel.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

/// Directory passed to the picker: the path itself when it is a directory,
/// otherwise its existing parent.
fn starting_directory(initial: &str) -> Option<PathBuf> {
    if initial.is_empty() {
        return None;
    }
    let start = Path::new(initial);
    if start.is_dir() {
        Some(start.to_path_buf())
    } else {
        start.parent().filter(|p| p.is_dir()).map(Path::to_path_buf)
    }
}

#[cfg(target_os = "linux")]
fn kde_session() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .map(|v| v.contains("KDE"))
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn kdialog_args(dir: bool, title: &str, initial: &str, icon: &Path) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = vec![
        "--icon".into(),
        icon.as_os_str().to_owned(),
        "--title".into(),
        title.into(),
    ];
    args.push(if dir {
        "--getexistingdirectory".into()
    } else {
        "--getopenfilename".into()
    });
    if let Some(start) = starting_directory(initial) {
        args.push(start.into_os_string());
    }
    args
}

#[cfg(target_os = "linux")]
fn open_kdialog(dir: bool, title: &str, initial: &str, theme: &str) -> Option<Option<PathBuf>> {
    // The dialog icon follows the configured icon theme (color/dark/light)
    // through the canonical app-logo entry — never a fixed-colour PNG
    // (user request 31.12.2026).
    let icon = crate::icon::ensure_app_icon_entry(theme)?;
    let mut cmd = crate::platform::hidden_command("kdialog");
    cmd.args(kdialog_args(dir, title, initial, &icon));
    let out = cmd.output().ok()?;
    if !out.status.success() {
        // KDialog uses a non-zero status for cancel; do not fall back to
        // another dialog after the user has already dismissed it.
        return Some(None);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let path = text.trim();
    Some(if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    })
}

/// Open a native file or folder picker asynchronously.
///
/// `dir` chooses a folder; otherwise the dialog picks a file. The starting
/// directory is used when it exists. A canceled dialog sends nothing, matching
/// the previous picker's behavior.
pub(crate) fn open(dir: bool, title: &str, initial: &str, tx: Sender<String>) {
    let title = title.to_string();
    let initial = initial.to_string();
    std::thread::spawn(move || {
        #[cfg(target_os = "linux")]
        if kde_session() {
            // The KDE dialog icon follows the configured icon theme.
            let theme = crate::config::Config::load().icon_theme;
            match open_kdialog(dir, &title, &initial, &theme) {
                Some(selected) => {
                    if let Some(path) = selected {
                        let _ = tx.send(path.to_string_lossy().into_owned());
                    }
                    return;
                }
                // Missing `kdialog`, missing icon entry or a spawn failure:
                // keep the requested native XDG dialog rather than showing
                // nothing.
                None => {}
            }
        }

        let mut dialog = rfd::FileDialog::new().set_title(title);
        if let Some(start) = starting_directory(&initial) {
            dialog = dialog.set_directory(start);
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn starting_directory_uses_file_parent_and_directory_itself() {
        let dir = std::env::temp_dir().join(format!(
            "bm-native-dialog-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            starting_directory(&dir.to_string_lossy()),
            Some(dir.clone())
        );
        let file = dir.join("model.torrent");
        assert_eq!(
            starting_directory(&file.to_string_lossy()),
            Some(dir.clone())
        );
        assert_eq!(starting_directory(""), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn kdialog_uses_our_icon_title_and_native_file_mode() {
        // The icon argument is the themed canonical app-logo entry (see
        // `kdialog_icon_follows_configured_theme`); the args test pins the
        // exact kdialog wiring.
        let icon = Path::new("/tmp/xdg/basalt-manager/app-icon.png");
        let dir = std::env::temp_dir();
        let initial = dir.join("model.torrent");
        assert_eq!(
            kdialog_args(false, "Open .torrent…", &initial.to_string_lossy(), icon),
            vec![
                std::ffi::OsString::from("--icon"),
                icon.as_os_str().to_owned(),
                std::ffi::OsString::from("--title"),
                std::ffi::OsString::from("Open .torrent…"),
                std::ffi::OsString::from("--getopenfilename"),
                dir.as_os_str().to_owned(),
            ]
        );
        assert!(
            kdialog_args(true, "Choose download folder", "", icon)
                .contains(&std::ffi::OsString::from("--getexistingdirectory"))
        );
    }

    /// The KDE dialog icon must follow the configured icon theme
    /// (user request 31.12.2026): it resolves through `ensure_app_icon_entry`
    /// — the canonical app-logo PNG rewritten per theme — and never through
    /// a fixed-colour file; the resolved path is what `kdialog --icon` gets.
    #[test]
    fn kdialog_icon_follows_configured_theme() {
        let base = std::env::temp_dir().join(format!(
            "bm-dialog-icon-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let dark = crate::icon::ensure_app_icon_entry_at("dark", &base).expect("themed icon");
        assert!(dark.ends_with("basalt-manager/app-icon.png"));
        assert!(
            !dark.to_string_lossy().contains("app-icon-color"),
            "the fixed-colour PNG must not feed the dialog"
        );
        // The picker passes exactly this themed path to kdialog --icon.
        let args = kdialog_args(true, "Choose download folder", "", &dark);
        assert_eq!(args[0], std::ffi::OsString::from("--icon"));
        assert_eq!(args[1], dark.as_os_str());
        // A theme change rewrites the same canonical entry (the desktop
        // marker follows the theme), so the next dialog shows the new theme.
        crate::icon::ensure_app_icon_entry_at("light", &base).expect("light icon");
        let desktop =
            std::fs::read_to_string(base.join("applications/basalt-manager.desktop")).unwrap();
        assert!(desktop.contains("# theme=light"));
        assert!(desktop.contains(&format!("Icon={}", dark.display())));
        let _ = std::fs::remove_dir_all(&base);
    }
}
