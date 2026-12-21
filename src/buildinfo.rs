//! Build stamp (commit hash + UTC build date) embedded by `build.rs` into
//! `OUT_DIR/build_info.rs`: every binary self-identifies in the About dialog
//! and `--self-test`, so a stale running instance is instantly visible.

include!(concat!(env!("OUT_DIR"), "/build_info.rs"));
