//! basalt-manager — Rust port of the single-file PyQt6 tray application that
//! manages the **basalt** inference engine.
//!
//! Layout mirrors the Python original's logical sections: paths/constants,
//! config, sudo/privileged I/O, single-instance lock, i18n, then the service /
//! engine / model / transfer / torrent subsystems and the egui UI shell.

pub mod config;
pub mod i18n;
pub mod lock;
pub mod paths;
pub mod sudo;
pub mod transfer;
