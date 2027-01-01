//! basalt-manager — Rust port of the single-file PyQt6 tray application that
//! manages the **basalt** inference engine.
//!
//! Layout mirrors the Python original's logical sections: paths/constants,
//! config, sudo/privileged I/O, single-instance lock, i18n, then the service /
//! engine / model / transfer / torrent subsystems and the egui UI shell.

pub mod bench;
pub mod buildinfo;
pub mod config;
pub mod config_translate;
pub mod engine;
pub mod engine_activity;
pub mod engine_dashboard;
pub mod engine_deps;
pub mod engine_diag;
pub mod engine_update;
pub mod gguf;
pub mod i18n;
pub mod icon;
pub mod ipc;
pub mod lock;
pub mod model_config;
pub mod model_plan;
pub mod models;
pub mod notify;
pub mod paths;
#[cfg(target_os = "linux")]
pub mod plasma_keep_above;
pub mod platform;
pub mod service;
pub mod startfail;
pub mod sudo;
pub mod theme;
pub mod torrent;
pub mod transfer;
pub mod transfer_worker;
pub mod ui;
pub mod util;
#[cfg(target_os = "linux")]
pub mod wayland_icon;
pub mod webui_proxy;

// Windows-only helpers (UAC elevation + Service Control Manager control).
#[cfg(windows)]
pub mod uac;
#[cfg(windows)]
pub mod win_process;
#[cfg(windows)]
pub mod win_service_runner;
#[cfg(windows)]
pub mod win_services;
