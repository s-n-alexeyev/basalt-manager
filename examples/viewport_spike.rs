//! Phase-0 spike: validates the "single event loop + egui viewports" dialog
//! architecture on this machine before the refactor:
//!  - hidden root window (tray-mode style) whose `logic()` keeps ticking;
//!  - dialog viewports: open, concurrent, close, reopen — registered EVERY
//!    pass (egui drops child viewports that were not re-registered in a pass);
//!  - per-viewport geometry tracking (size always, position if reported);
//!  - a timed sequence that logs to stdout and exits by itself.
//!
//! Run: `cargo run --example viewport_spike [visible|hidden|paint-hidden]`
//! (~10 s, exits on its own.)

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, ViewportBuilder, ViewportCommand, ViewportId};

#[derive(Default)]
struct SpikeState {
    /// Viewport name -> geometry `[w, h]` or `[w, h, x, y]`.
    geo: HashMap<String, Vec<u32>>,
    /// Viewport name -> close_requested flag seen on the last logic tick.
    close_requested: HashMap<String, bool>,
    open_settings: bool,
    open_about: bool,
}

struct Host {
    st: Arc<Mutex<SpikeState>>,
    start: Instant,
    step: usize,
    ticks: u64,
    paint_hidden: bool,
}

/// The viewport callback: render a fake dialog + track its geometry.
fn dialog_cb(
    name: &'static str,
    st: Arc<Mutex<SpikeState>>,
) -> impl Fn(&mut egui::Ui, egui::ViewportClass) + Send + Sync + 'static {
    move |ui, _class| {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading(format!("{name} dialog (viewport spike)"));
            ui.label("If you can read this, the viewport window is real.");
            if ui.button(format!("Close {name}")).clicked() {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
        });
        // Geometry tracking (same shape as the current GeoApp).
        let size = ui.max_rect().size();
        let w = size.x as u32;
        let h = size.y as u32;
        let vid = ui.ctx().viewport_id();
        let pos = ui
            .ctx()
            .input(|i| i.raw.viewports.get(&vid).and_then(|vi| vi.inner_rect))
            .map(|r| (r.min.x, r.min.y));
        let next = match pos {
            Some((x, y)) => vec![w, h, x as u32, y as u32],
            None => vec![w, h],
        };
        if let Ok(mut s) = st.lock() {
            s.geo.insert(name.to_string(), next);
        }
    }
}

fn dialog_builder(name: &str, size: [f32; 2]) -> ViewportBuilder {
    ViewportBuilder::default()
        .with_title(format!("{name} (spike)"))
        .with_inner_size(size)
}

/// Observation helpers for the close-path diagnosis: which viewports the
/// integration still reports (raw input) and how many smithay-clipboard
/// threads exist (one per live window — drops when a window is destroyed).
fn observe_windows(ctx: &egui::Context) -> (Vec<String>, usize) {
    let keys: Vec<String> = ctx
        .input(|i| i.raw.viewports.keys().map(|k| format!("{k:?}")).collect());
    let smithay = std::fs::read_dir("/proc/self/task")
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| {
                    std::fs::read_to_string(e.path().join("comm"))
                        .map(|c| c.starts_with("smithay"))
                        .unwrap_or(false)
                })
                .count()
        })
        .unwrap_or(0);
    (keys, smithay)
}

impl eframe::App for Host {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.ticks += 1;
        let t = self.start.elapsed().as_secs_f32();

        // Timed sequence (steps flip the open-flags; registration happens
        // every pass below).
        while self.step < 11 {
            let at = [0.3, 0.8, 2.0, 2.5, 4.0, 4.6, 5.0, 6.5, 7.0, 8.0, 9.0][self.step];
            if t < at {
                break;
            }
            self.step += 1;
            match self.step {
                1 => {
                    println!(
                        "[{t:.1}s] step1: logic ALIVE while root hidden (ticks={})",
                        self.ticks
                    );
                }
                2 => {
                    println!("[{t:.1}s] step2: OPEN settings viewport");
                    self.st.lock().unwrap().open_settings = true;
                }
                3 => {
                    let g = self.st.lock().unwrap().geo.get("settings").cloned();
                    println!("[{t:.1}s] step3: settings geometry = {g:?}");
                }
                4 => {
                    println!("[{t:.1}s] step4: OPEN about viewport (concurrent)");
                    self.st.lock().unwrap().open_about = true;
                    let (keys, sm) = observe_windows(ctx);
                    println!("[{t:.1}s] step4b: after opens: raw viewports={keys:?} smithay={sm}");
                }
                5 => {
                    println!("[{t:.1}s] step5: CLOSE settings (drop registration)");
                    self.st.lock().unwrap().open_settings = false;
                }
                6 => {
                    let (keys, sm) = observe_windows(ctx);
                    println!("[{t:.1}s] step6: AFTER CLOSE settings: raw viewports={keys:?} smithay={sm}");
                }
                7 => {
                    println!("[{t:.1}s] step7: REOPEN settings");
                    self.st.lock().unwrap().open_settings = true;
                }
                8 => {
                    let g = self.st.lock().unwrap().geo.get("settings").cloned();
                    let cr = self.st.lock().unwrap().close_requested.clone();
                    println!(
                        "[{t:.1}s] step8: settings geo (reopened) = {g:?}; close_requested = {cr:?}"
                    );
                }
                9 => {
                    println!("[{t:.1}s] step9: CLOSE about");
                    self.st.lock().unwrap().open_about = false;
                }
                10 => {
                    let g = self.st.lock().unwrap().geo.clone();
                    println!("[{t:.1}s] step10: final geometries = {g:?}; ticks={}", self.ticks);
                }
                _ => {
                    println!("[{t:.1}s] step11: EXIT OK");
                    std::process::exit(0);
                }
            }
        }

        // User-initiated closes (X button): ViewportInfo::close_requested().
        let ids = [
            ViewportId::from_hash_of("settings"),
            ViewportId::from_hash_of("about"),
        ];
        let names = ["settings", "about"];
        let requested: Vec<(String, bool)> = ctx
            .input(|i| {
                names
                    .iter()
                    .zip(ids.iter())
                    .map(|(n, id)| {
                        (
                            n.to_string(),
                            i.raw.viewports.get(id).map(|vi| vi.close_requested()).unwrap_or(false),
                        )
                    })
                    .collect()
            });
        {
            let mut s = self.st.lock().unwrap();
            for (n, r) in &requested {
                if *r {
                    // Honour the X button: drop the dialog.
                    if n == "settings" {
                        s.open_settings = false;
                    } else if n == "about" {
                        s.open_about = false;
                    }
                }
                s.close_requested.insert(n.clone(), *r);
            }
        }

        // Register every open dialog EVERY pass — egui drops child viewports
        // that were not re-registered in a pass.
        let (open_settings, open_about) = {
            let s = self.st.lock().unwrap();
            (s.open_settings, s.open_about)
        };
        if open_settings {
            ctx.show_viewport_deferred(
                ViewportId::from_hash_of("settings"),
                dialog_builder("settings", [560.0, 420.0]),
                dialog_cb("settings", self.st.clone()),
            );
        }
        if open_about {
            ctx.show_viewport_deferred(
                ViewportId::from_hash_of("about"),
                dialog_builder("about", [420.0, 320.0]),
                dialog_cb("about", self.st.clone()),
            );
        }

        // Diagnostics: which viewports are registered, and are they visible?
        if self.ticks % 40 == 0 {
            let info: Vec<(String, Option<bool>, Option<bool>)> = ctx.input(|i| {
                names
                    .iter()
                    .zip(ids.iter())
                    .map(|(n, id)| {
                        let vi = i.raw.viewports.get(id);
                        (
                            n.to_string(),
                            vi.and_then(|v| v.visible()),
                            vi.and_then(|v| v.focused),
                        )
                    })
                    .collect()
            });
            println!("[{t:.1}s] viewports (name, visible, focused): {info:?}");
        }
        if self.paint_hidden {
            ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
        }
        ctx.request_repaint_after(Duration::from_millis(50));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Root window content — should never be seen in tray mode (hidden).
        ui.label("spike root window (should be hidden)");
    }
}

fn main() -> eframe::Result {
    // Mode: "visible" (root window shown), "hidden" (default, root hidden),
    // "paint-hidden" (root hidden + RequestPaintWhileHidden every tick).
    let mode = std::env::args().nth(1).unwrap_or_else(|| "hidden".to_string());
    println!("[spike] mode={mode}");
    let st = Arc::new(Mutex::new(SpikeState::default()));
    let mut viewport = ViewportBuilder::default().with_title("basalt-manager spike root");
    if mode != "visible" {
        viewport = viewport.with_visible(false);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let paint_hidden = mode == "paint-hidden";
    eframe::run_native(
        "viewport-spike",
        options,
        Box::new(move |_| {
            Ok(Box::new(Host {
                st: st.clone(),
                start: Instant::now(),
                step: 0,
                ticks: 0,
                paint_hidden,
            }))
        }),
    )
}