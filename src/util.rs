//! Small shared helpers: POSIX shell word splitting, `~` expansion, log-name
//! sanitisation. These mirror the Python `shlex.split`, `os.path.expanduser`
//! and `_log_component` behaviour used across the app.

use std::path::PathBuf;

/// Write a diagnostic to stderr, ignoring write failures: a GUI-subsystem
/// process launched without a console (e.g. double-clicked in Explorer) has
/// no valid stderr handle, where `eprintln!` would panic.
pub fn warn(msg: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{msg}");
}

/// Split a command line into words the way `shlex.split` does (quotes,
/// escapes). Falls back to whitespace splitting when quoting is unbalanced.
pub fn shlex_split(input: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;
    let mut balanced = true;

    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if escape {
            cur.push(c);
            in_word = true;
            escape = false;
            continue;
        }
        if in_single {
            if c == '\'' {
                in_single = false;
            } else {
                cur.push(c);
            }
            in_word = true;
            continue;
        }
        if in_double {
            match c {
                '"' => {
                    in_double = false;
                    in_word = true;
                }
                '\\' => {
                    // Inside double quotes, backslash escapes a few chars.
                    match chars.peek() {
                        Some(&n) if matches!(n, '"' | '\\' | '$' | '`') => {
                            chars.next();
                            cur.push(n);
                            in_word = true;
                        }
                        _ => {
                            cur.push('\\');
                            in_word = true;
                        }
                    }
                }
                _ => {
                    cur.push(c);
                    in_word = true;
                }
            }
            continue;
        }
        // Not inside any quote.
        match c {
            '\\' => {
                escape = true;
                in_word = true;
            }
            '\'' => {
                in_single = true;
                in_word = true;
            }
            '"' => {
                in_double = true;
                in_word = true;
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            _ => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    if in_single || in_double {
        // Unbalanced quotes: bail to naive splitting.
        balanced = false;
    }
    if !balanced {
        return input.split_whitespace().map(|s| s.to_string()).collect();
    }
    words
}

/// Expand a leading `~` to the home directory.
pub fn expanduser(raw: &str) -> PathBuf {
    let raw = raw.trim();
    if raw == "~" {
        return crate::paths::home_dir();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return crate::paths::home_dir().join(rest);
    }
    PathBuf::from(raw)
}

/// Sanitise a name for use in a log filename (`[^A-Za-z0-9_.-]+` -> `_`).
pub fn log_component(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches(|c| c == '.' || c == '_' || c == '-');
    if trimmed.is_empty() {
        "command".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Get the value of `--name value` or `--name=value` from an argv list.
pub fn argv_option(argv: &[String], name: &str) -> String {
    for (i, arg) in argv.iter().enumerate() {
        if arg == name && i + 1 < argv.len() {
            return argv[i + 1].clone();
        }
        let prefix = format!("{name}=");
        if let Some(rest) = arg.strip_prefix(&prefix) {
            return rest.to_string();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shlex_basic() {
        assert_eq!(shlex_split("echo hello"), vec!["echo", "hello"]);
        assert_eq!(shlex_split("cmd --arg 'with space'"), vec!["cmd", "--arg", "with space"]);
    }

    #[test]
    fn shlex_double_quotes() {
        assert_eq!(shlex_split(r#"cmd --x="a b""#), vec!["cmd", "--x=a b"]);
        assert_eq!(shlex_split(r#"serve --config "/path/c f.json""#), vec!["serve", "--config", "/path/c f.json"]);
    }

    #[test]
    fn shlex_unbalanced_falls_back() {
        // Unbalanced quote -> naive whitespace split.
        assert_eq!(shlex_split("a 'b c"), vec!["a", "'b", "c"]);
    }

    #[test]
    fn argv_option_forms() {
        let argv = vec!["basalt".to_string(), "serve".to_string(), "--config".to_string(), "/p".to_string()];
        assert_eq!(argv_option(&argv, "--config"), "/p");
        let argv2 = vec!["--port=8080".to_string()];
        assert_eq!(argv_option(&argv2, "--port"), "8080");
        assert_eq!(argv_option(&argv2, "--missing"), "");
    }

    #[test]
    fn log_component_sanitises() {
        assert_eq!(log_component("my/service"), "my_service");
        assert_eq!(log_component("  "), "command");
        assert_eq!(log_component("ok-name_1.2"), "ok-name_1.2");
    }
}
