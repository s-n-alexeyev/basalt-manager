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

// ---------------------------------------------------------------------------
// Windows command lines: only double quotes, backslashes literal
// ---------------------------------------------------------------------------

/// Quote one argument for a Windows command line: always wrapped in double
/// quotes, with `\"` and trailing backslashes escaped per the MSVC rules.
/// Single quotes are plain characters on Windows and are never emitted as
/// quoting (user request 30.12.2026: Windows command lines must use double
/// quotes only).
pub fn windows_quote_arg(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for c in s.chars() {
        if c == '\\' {
            backslashes += 1;
            continue;
        }
        if c == '"' {
            // 2n+1 backslashes before a quote: n literal backslashes and a
            // literal quote inside the surrounding double quotes.
            for _ in 0..backslashes * 2 + 1 {
                out.push('\\');
            }
            backslashes = 0;
            out.push('"');
            continue;
        }
        for _ in 0..backslashes {
            out.push('\\');
        }
        backslashes = 0;
        out.push(c);
    }
    // Backslashes right before the closing quote must be doubled so the
    // closing quote is not mistaken for an escape.
    for _ in 0..backslashes * 2 {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Join arguments into a Windows command line (every argument double-quoted).
pub fn windows_command_line(args: &[String]) -> String {
    args.iter()
        .map(|a| windows_quote_arg(a))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Split a Windows command line. Backslashes are literal unless they directly
/// precede a double quote (`2n` backslashes + quote → n backslashes and a
/// delimiter quote; `2n+1` → n backslashes and a literal quote). Single quotes
/// are ordinary characters.
pub fn windows_split_command_line(input: &str) -> Vec<String> {
    let chars: Vec<char> = input.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let mut word = String::new();
        let mut in_word = false;
        let mut in_quotes = false;
        while i < chars.len() {
            let c = chars[i];
            if c == '\\' {
                let mut n = 0usize;
                while i < chars.len() && chars[i] == '\\' {
                    n += 1;
                    i += 1;
                }
                if i < chars.len() && chars[i] == '"' {
                    // 2n backslashes + quote: n literal backslashes, quote is
                    // a delimiter. Odd count: n literal backslashes and a
                    // literal quote character.
                    for _ in 0..n / 2 {
                        word.push('\\');
                    }
                    if n % 2 == 1 {
                        word.push('"');
                    } else {
                        in_quotes = !in_quotes;
                    }
                    in_word = true;
                    i += 1; // consume the quote
                    continue;
                }
                for _ in 0..n {
                    word.push('\\');
                }
                in_word = true;
                continue;
            }
            if c == '"' {
                in_quotes = !in_quotes;
                in_word = true;
                i += 1;
                continue;
            }
            if c.is_whitespace() && !in_quotes {
                break;
            }
            word.push(c);
            in_word = true;
            i += 1;
        }
        if in_word {
            out.push(word);
        }
        // Skip the whitespace that ended the word.
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
    }
    out
}

/// Platform command-line splitter: Windows uses the MSVC double-quote rules
/// (literal backslashes), Unix keeps POSIX `shlex_split`.
pub fn split_command_line(input: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        windows_split_command_line(input)
    }
    #[cfg(not(windows))]
    {
        shlex_split(input)
    }
}

/// Upgrade a legacy Windows launch command generated with single quotes
/// (pre-30.12.2026 builds) to the double-quoted Windows form. A command that
/// does not start with a single-quoted word is returned unchanged.
pub fn normalize_windows_launch_command(command: &str) -> String {
    let t = command.trim();
    if !t.starts_with('\'') {
        return command.to_string();
    }
    let argv = shlex_split(t);
    if argv.len() < 2 {
        return command.to_string();
    }
    windows_command_line(&argv)
}

/// Parts of the manager's Windows service `binPath`:
/// `"<manager>" --service-runner --name "<svc>" --log "<path>" <engine argv…>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceRunnerBinPath {
    pub service: String,
    pub log: String,
    pub engine_argv: Vec<String>,
}

/// Build the service `binPath` for the service runner wrapping the engine.
pub fn service_runner_bin_path(
    manager_exe: &str,
    service: &str,
    log: &str,
    engine_argv: &[String],
) -> String {
    let mut args: Vec<String> = vec![
        manager_exe.to_string(),
        "--service-runner".to_string(),
        "--name".to_string(),
        service.to_string(),
        "--log".to_string(),
        log.to_string(),
    ];
    args.extend(engine_argv.iter().cloned());
    windows_command_line(&args)
}

/// Parse a service runner `binPath` back into the engine argv and wrapper
/// parameters. Returns `None` when the command line is not the manager's
/// service runner form.
pub fn parse_service_runner_bin_path(raw: &str) -> Option<ServiceRunnerBinPath> {
    let argv = windows_split_command_line(raw);
    let pos = argv.iter().position(|a| a == "--service-runner")?;
    let mut service = String::new();
    let mut log = String::new();
    let mut i = pos + 1;
    let mut engine_argv = Vec::new();
    while i < argv.len() {
        match argv[i].as_str() {
            "--name" => {
                if i + 1 < argv.len() {
                    service = argv[i + 1].clone();
                    i += 2;
                } else {
                    i += 1;
                }
            }
            "--log" => {
                if i + 1 < argv.len() {
                    log = argv[i + 1].clone();
                    i += 2;
                } else {
                    i += 1;
                }
            }
            _ => {
                engine_argv = argv[i..].to_vec();
                break;
            }
        }
    }
    if engine_argv.is_empty() {
        return None;
    }
    Some(ServiceRunnerBinPath {
        service,
        log,
        engine_argv,
    })
}

/// Inferred working directory for an engine argv: the parent of the engine
/// exe, or the grandparent when the exe sits in `bin/`.
pub fn engine_argv_work_dir(engine_argv: &[String]) -> Option<PathBuf> {
    let first = engine_argv.first()?;
    let exe = PathBuf::from(first);
    let parent = exe.parent()?;
    if parent.file_name().map(|n| n == "bin").unwrap_or(false) {
        parent.parent().map(|p| p.to_path_buf())
    } else {
        Some(parent.to_path_buf())
    }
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

    #[test]
    fn windows_quote_roundtrips_paths_and_odd_characters() {
        let args = vec![
            r"C:\Users\user\basalt\Engine\bin\basalt.exe".to_string(),
            "serve".to_string(),
            "--config".to_string(),
            r"C:\Users\user\my configs\basalt_config.json".to_string(),
            r"C:\dir with trailing slash\".to_string(),
            r#"He said "hi" and left"#.to_string(),
            r"C:\Users\Олег\ёлка".to_string(),
            "".to_string(),
        ];
        let line = windows_command_line(&args);
        assert!(line.starts_with('"'), "every arg double-quoted: {line}");
        assert!(!line.contains('\''), "no single-quote quoting in {line}");
        assert_eq!(windows_split_command_line(&line), args);
    }

    #[test]
    fn windows_split_keeps_backslashes_and_single_quotes_literal() {
        // Windows path with spaces generated by engine_launch_command.
        let line = r#""C:\Users\user\basalt\Engine\bin\basalt.exe" serve --config "C:\Users\user\my cfg\basalt_config.json" --lazy"#;
        assert_eq!(
            windows_split_command_line(line),
            vec![
                r"C:\Users\user\basalt\Engine\bin\basalt.exe",
                "serve",
                "--config",
                r"C:\Users\user\my cfg\basalt_config.json",
                "--lazy",
            ]
        );
        // POSIX-style escapes are not applied: backslashes stay literal.
        assert_eq!(
            windows_split_command_line(r"C:\dir\file.json --x=1"),
            vec![r"C:\dir\file.json", "--x=1"]
        );
        // Single quotes are ordinary filename characters on Windows.
        assert_eq!(
            windows_split_command_line(r"C:\Users\O'Brien\basalt.exe serve"),
            vec![r"C:\Users\O'Brien\basalt.exe", "serve"]
        );
        // 2n backslashes before a quote -> n backslashes and a delimiter;
        // 2n+1 -> n backslashes and a literal quote.
        assert_eq!(
            windows_split_command_line(r#""a\\\\" b"#),
            vec![r"a\\", "b"]
        );
        assert_eq!(
            windows_split_command_line(r#"a\"b"#),
            vec![r#"a"b"#]
        );
        // Trailing backslash inside a quoted arg is preserved.
        assert_eq!(
            windows_split_command_line(r#""C:\dir with space\\" next"#),
            vec![r"C:\dir with space\", "next"]
        );
    }

    #[test]
    fn windows_launch_command_legacy_single_quotes_is_normalized() {
        let legacy = r"'C:\Users\user\basalt\Engine\bin\basalt.exe' serve --config 'C:\Users\user\basalt\Engine\config\basalt_config.json'";
        let fixed = normalize_windows_launch_command(legacy);
        assert!(!fixed.contains("'"), "legacy single quotes removed: {fixed}");
        assert!(fixed.starts_with('"'), "double-quoted Windows form: {fixed}");
        assert_eq!(
            windows_split_command_line(&fixed),
            vec![
                r"C:\Users\user\basalt\Engine\bin\basalt.exe".to_string(),
                "serve".to_string(),
                "--config".to_string(),
                r"C:\Users\user\basalt\Engine\config\basalt_config.json".to_string(),
            ]
        );
        // Already-Windows commands are returned verbatim.
        let win = r#""C:\eng\bin\basalt.exe" serve --config "C:\eng\basalt_config.json""#;
        assert_eq!(normalize_windows_launch_command(win), win);
    }

    #[test]
    fn service_runner_bin_path_roundtrips() {
        let engine = vec![
            r"C:\Program Files\basalt\bin\basalt.exe".to_string(),
            "serve".to_string(),
            "--config".to_string(),
            r"C:\Users\user\basalt\Engine\config\basalt_config.json".to_string(),
            "--lazy".to_string(),
        ];
        let bin = service_runner_bin_path(
            r"C:\Tools\basalt-manager.exe",
            "basalt",
            r"C:\Users\user\AppData\Local\Temp\command.log",
            &engine,
        );
        assert!(!bin.contains('\''), "service binPath has no single quotes: {bin}");
        let back = parse_service_runner_bin_path(&bin).expect("runner binPath parses");
        assert_eq!(back.service, "basalt");
        assert_eq!(back.log, r"C:\Users\user\AppData\Local\Temp\command.log");
        assert_eq!(back.engine_argv, engine);
        assert!(parse_service_runner_bin_path(r#""C:\eng\bin\basalt.exe" serve"#).is_none());
    }

    #[test]
    fn service_engine_work_dir_uses_bin_parent() {
        let argv = vec!["/opt/basalt/bin/basalt".to_string(), "serve".to_string()];
        assert_eq!(engine_argv_work_dir(&argv), Some(PathBuf::from("/opt/basalt")));
        let flat = vec!["/tmp/basalt".to_string()];
        assert_eq!(engine_argv_work_dir(&flat), Some(PathBuf::from("/tmp")));
    }

    #[cfg(windows)]
    #[test]
    fn service_engine_work_dir_windows_paths() {
        let argv = vec![r"C:\Users\user\basalt\Engine\bin\basalt.exe".to_string(), "serve".to_string()];
        assert_eq!(
            engine_argv_work_dir(&argv),
            Some(PathBuf::from(r"C:\Users\user\basalt\Engine"))
        );
        let flat = vec![r"C:\Tools\basalt.exe".to_string()];
        assert_eq!(engine_argv_work_dir(&flat), Some(PathBuf::from(r"C:\Tools")));
    }
}
