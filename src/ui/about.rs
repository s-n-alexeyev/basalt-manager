//! About dialog — parity with the Python original's `AboutDialog`:
//! 48-px icon + bold app name + version line, three wrapped paragraphs with
//! links (description / license + source / author — the same translated
//! catalog strings as the original, with their `<b>`/`<a>`/`<br>` markup
//! rendered as egui widgets), and the original's close behavior: window X,
//! Escape, Ctrl+Q, or **losing focus** (a click outside closes it). No Close
//! button — the original has none.

use egui::{RichText, Ui};

use crate::icon;
use crate::i18n;
use crate::paths;
use crate::ui::Shared;

pub struct AboutApp {
    shared: Shared,
    /// Set by Escape / Ctrl+Q / lost focus; the host closes the viewport.
    pub should_close: bool,
    /// Last observed `ViewportInfo::focused` (lost-focus close transitions).
    was_focused: bool,
}

/// One rendered chunk of the original's rich-text body.
struct Seg {
    text: String,
    strong: bool,
    link: Option<String>,
}

/// Minimal renderer of the catalog strings' markup (`<b>`, `<a href>`, `<br>`)
/// — enough for the original's three About paragraphs. Char-based (the
/// translated strings are multi-byte UTF-8).
fn parse_segs(html: &str) -> Vec<Seg> {
    let chars: Vec<char> = html.chars().collect();
    let mut segs: Vec<Seg> = Vec::new();
    let mut text = String::new();
    let mut strong = false;
    let mut link: Option<String> = None;
    let mut i = 0;
    // Length of `pat` if the char stream continues with it at `i`.
    let starts = |i: usize, pat: &str| -> Option<usize> {
        let sc: Vec<char> = pat.chars().collect();
        if chars.len() >= i + sc.len() && chars[i..i + sc.len()] == sc[..] {
            Some(sc.len())
        } else {
            None
        }
    };
    macro_rules! flush {
        () => {
            if !text.is_empty() {
                segs.push(Seg {
                    text: std::mem::take(&mut text),
                    strong,
                    link: link.take(),
                });
            }
        };
    }
    while i < chars.len() {
        if chars[i] == '<' {
            if let Some(n) = starts(i, "<b>") {
                flush!();
                strong = true;
                i += n;
            } else if let Some(n) = starts(i, "</b>") {
                flush!();
                strong = false;
                i += n;
            } else if let Some(n) = starts(i, "<br>") {
                flush!();
                segs.push(Seg {
                    text: "\n".into(),
                    strong: false,
                    link: None,
                });
                i += n;
            } else if let Some(n) = starts(i, "<a href=\"") {
                flush!();
                let after = i + n;
                let rest: String = chars[after..].iter().collect();
                match rest.find("\">") {
                    Some(end) => {
                        link = Some(rest[..end].to_string());
                        i = after + end + 2;
                    }
                    None => break,
                }
            } else if let Some(n) = starts(i, "</a>") {
                flush!();
                link = None;
                i += n;
            } else {
                // Unknown tag: skip it.
                match chars[i..].iter().position(|&c| c == '>') {
                    Some(p) => i += p + 1,
                    None => break,
                }
            }
        } else if chars[i] == '&' {
            // HTML entities that appear in the catalog strings.
            if let Some(n) = starts(i, "&amp;") {
                text.push('&');
                i += n;
            } else if let Some(n) = starts(i, "&lt;") {
                text.push('<');
                i += n;
            } else if let Some(n) = starts(i, "&gt;") {
                text.push('>');
                i += n;
            } else {
                text.push('&');
                i += 1;
            }
        } else {
            let start = i;
            while i < chars.len() && chars[i] != '<' && chars[i] != '&' {
                i += 1;
            }
            text.extend(chars[start..i].iter());
        }
    }
    flush!();
    segs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_segs_handles_multibyte_text() {
        // The translated About strings are multi-byte UTF-8; the parser must
        // not slice inside a char (regression: byte-index panic).
        let segs = parse_segs(
            "Утилита системного трея для <b>basalt</b> движка. <br>Исходный код: <a href=\"https://x.ru\">репо</a>.",
        );
        let plain: String = segs.iter().map(|s| s.text.as_str()).collect();
        assert!(plain.contains("Утилита"));
        assert!(plain.contains("репо"));
        assert!(segs.iter().any(|s| s.strong && s.text == "basalt"));
        assert!(segs
            .iter()
            .any(|s| s.link.as_deref() == Some("https://x.ru")));
        assert!(segs.iter().any(|s| s.text == "\n"));
    }
}

impl AboutApp {
    pub(crate) fn new(shared: Shared) -> Self {
        Self {
            shared,
            should_close: false,
            was_focused: false,
        }
    }

    /// Render the dialog into `ui` (host viewport).
    pub fn render(&mut self, ui: &mut Ui) {
        // Close on Escape / Ctrl+Q (original's shortcuts).
        let keys = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Escape),
                i.key_pressed(egui::Key::Q) && i.modifiers.ctrl,
            )
        });
        if keys.0 || keys.1 {
            self.should_close = true;
            return;
        }
        // Close on losing focus (original: WindowDeactivate after activation).
        let focused = ui.input(|i| {
            i.raw
                .viewports
                .get(&i.raw.viewport_id)
                .and_then(|vi| vi.focused)
        });
        if let Some(f) = focused {
            if self.was_focused && !f {
                self.should_close = true;
                return;
            }
            self.was_focused = f;
        }

        egui::CentralPanel::default().show(ui, |ui| {
            ui.add_space(22.0);
            ui.horizontal(|ui| {
                // 48-px app icon (original's header).
                let theme = self.shared.with_config(|c| c.icon_theme.clone());
                let rgba = icon::make_logo_icon(48, false, &theme);
                let img = egui::ColorImage::from_rgba_unmultiplied([48, 48], &rgba);
                let tex = ui
                    .ctx()
                    .load_texture("about_icon", img, egui::TextureOptions::LINEAR);
                ui.add(
                    egui::Image::from_texture(&tex)
                        .max_size(egui::Vec2::splat(48.0)),
                );
                ui.add_space(14.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(paths::APP_NAME).strong().size(24.0));
                    ui.label(
                        RichText::new(i18n::tr_f(
                            "Version {version}",
                            &[("version", paths::APP_VERSION)],
                        ))
                        .weak()
                        .size(12.0),
                    );
                });
            });
            ui.add_space(14.0);

            // The original's three body paragraphs (translated catalog
            // strings with `<b>`/`<a>`/`<br>` markup).
            let paras = [
                i18n::tr("System tray controller and model manager for the <b>basalt</b> engine."),
                i18n::tr_f(
                    "Licensed under <a href=\"{license_url}\">{license_name}</a>. <br>Source code: <a href=\"{repo_url}\">{repo_url}</a>.",
                    &[
                        ("license_url", paths::LICENSE_URL),
                        ("license_name", paths::LICENSE_NAME),
                        ("repo_url", paths::REPO_URL),
                    ],
                ),
                i18n::tr_f(
                    "Author: {author} (<a href=\"mailto:{email}\">{email}</a>) · <a href=\"{docs_url}\">Documentation</a>",
                    &[
                        ("author", paths::AUTHOR_NAME),
                        ("email", paths::AUTHOR_EMAIL),
                        ("docs_url", paths::DOCS_URL),
                    ],
                ),
            ];
            for (n, para) in paras.iter().enumerate() {
                if n > 0 {
                    ui.add_space(10.0);
                }
                // Split on `<br>` (rendered as "\n" segments): each part is
                // its own wrapped row, like the original's line break.
                let mut rows: Vec<Vec<Seg>> = vec![Vec::new()];
                for seg in parse_segs(para) {
                    if seg.text == "\n" {
                        rows.push(Vec::new());
                    } else {
                        rows.last_mut().unwrap().push(seg);
                    }
                }
                for row in rows {
                    if row.is_empty() {
                        continue;
                    }
                    ui.horizontal_wrapped(|ui| {
                        for seg in row {
                            match &seg.link {
                                Some(url) => {
                                    ui.hyperlink_to(&seg.text, url);
                                }
                                None if seg.strong => {
                                    ui.label(RichText::new(&seg.text).strong());
                                }
                                None => {
                                    ui.label(RichText::new(&seg.text));
                                }
                            }
                        }
                    });
                }
            }
        });
    }
}