//! The v1 text protocol — the wire shell integration speaks.
//!
//! Ports `SidebarMetadataArgumentParser.swift` (the tokenizer and option parser) and
//! `SocketCommandLine.swift` (the framing and single-token rules).
//!
//! A v1 request is one whitespace-delimited line:
//!
//! ```text
//! report_pwd "C:\work\my repo" --tab=<uuid> --panel=<uuid>
//! ports_kick --tab=<uuid> --panel=<uuid> --reason=prompt
//! ```
//!
//! and the reply is `OK` or `ERROR: <message>`. A capability-bearing line is wrapped by
//! [`cmux_control_auth::CapabilityCommand`] before any of this sees it.
//!
//! # Why this still matters on Windows
//!
//! It would be tempting to treat v1 as legacy and route shell integration through v2 JSON. It is
//! not optional: `report_pwd`, `report_git_branch`, `report_pr`, `report_tty`, `report_shell_state`
//! and `ports_kick` keep these exact spellings because the **bash, zsh, fish and nushell
//! integrations already in `cmux-src` are expected to keep working** under Git Bash, MSYS2 and WSL
//! panes. Those scripts emit v1 text, so the Windows server has to read it.
//!
//! ⚠️ **One thing does change, and it is structural.** The macOS integrations write to the socket
//! with `nc -U`, `ncat` or `socat` (`cmux-bash-integration.bash` lines 30–50). **None of those
//! exists on Windows, and none speaks named pipes.** So the Windows integration cannot write to the
//! transport directly — it has to go through `cmux.exe`, which is itself a Job Object descendant and
//! therefore admitted by `cmuxOnly`. The CLI *is* the `nc` replacement. See
//! [ADR 0006](../../../../cmux-port/DECISIONS/0006-shell-integration.md).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

/// The longest machine identifier that may be spliced in as one unquoted token.
pub const MAX_SINGLE_TOKEN_ARGUMENT_LENGTH: usize = 256;

/// A parsed v1 request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V1Request {
    /// The command token, lowercased — the dispatcher lowercases before routing.
    pub command: String,
    /// Positional arguments, in order.
    pub positional: Vec<String>,
    /// `--key` / `--key=value` options.
    pub options: BTreeMap<String, String>,
}

impl V1Request {
    /// An option's value.
    pub fn option(&self, key: &str) -> Option<&str> {
        self.options.get(key).map(String::as_str)
    }

    /// The first positional argument.
    pub fn first(&self) -> Option<&str> {
        self.positional.first().map(String::as_str)
    }

    /// The `--tab` option, which routes the report at a specific workspace.
    pub fn tab(&self) -> Option<&str> {
        self.option("tab").filter(|v| !v.is_empty())
    }

    /// The `--panel` option, which routes it at a specific surface.
    pub fn panel(&self) -> Option<&str> {
        self.option("panel").filter(|v| !v.is_empty())
    }
}

/// How a bare `--` is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionMode {
    /// `--` stops option parsing; everything after is positional.
    StopAtDoubleDash,
    /// `--` is dropped and option parsing continues.
    ///
    /// Used by commands whose *value text* may itself contain `--` — a log line or a PR title would
    /// otherwise silently swallow the rest of its own arguments.
    NoStop,
}

/// Split a v1 argument string into tokens.
///
/// Single and double quotes both group, and the closing quote must match the opening one. Inside a
/// quote, `\n`, `\r`, `\t`, `\"`, `\'` and `\\` are escapes; **any other backslash sequence is
/// literal**, backslash included — which is what makes a Windows path like `C:\work\new` survive
/// instead of turning into `C:workNEWLINE`.
pub fn tokenize(args: &str) -> Vec<String> {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = trimmed.chars().peekable();

    while let Some(ch) = chars.next() {
        if let Some(active) = quote {
            if ch == active {
                quote = None;
                continue;
            }
            if ch == '\\'
                && let Some(&next) = chars.peek()
            {
                match next {
                    'n' => {
                        current.push('\n');
                        chars.next();
                        continue;
                    }
                    'r' => {
                        current.push('\r');
                        chars.next();
                        continue;
                    }
                    't' => {
                        current.push('\t');
                        chars.next();
                        continue;
                    }
                    '"' | '\'' | '\\' => {
                        current.push(next);
                        chars.next();
                        continue;
                    }
                    // Not a recognised escape: the backslash is literal. Load-bearing on Windows.
                    _ => {}
                }
            }
            current.push(ch);
            continue;
        }

        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            continue;
        }
        if ch.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Split tokens into positionals and options.
///
/// `--key=value` sets directly. A bare `--key` consumes the **next** token as its value unless that
/// token also starts with `--`, in which case the value is the empty string.
pub fn parse_options(args: &str, mode: OptionMode) -> (Vec<String>, BTreeMap<String, String>) {
    let tokens = tokenize(args);
    let mut positional = Vec::new();
    let mut options = BTreeMap::new();
    let mut stopped = false;
    let mut index = 0;

    while index < tokens.len() {
        let token = &tokens[index];
        if stopped {
            positional.push(token.clone());
        } else if token == "--" {
            match mode {
                OptionMode::StopAtDoubleDash => stopped = true,
                OptionMode::NoStop => {}
            }
        } else if let Some(body) = token.strip_prefix("--") {
            match body.split_once('=') {
                Some((key, value)) => {
                    options.insert(key.to_owned(), value.to_owned());
                }
                None => {
                    let takes_next = tokens
                        .get(index + 1)
                        .is_some_and(|next| !next.starts_with("--"));
                    if takes_next {
                        options.insert(body.to_owned(), tokens[index + 1].clone());
                        index += 1;
                    } else {
                        options.insert(body.to_owned(), String::new());
                    }
                }
            }
        } else {
            positional.push(token.clone());
        }
        index += 1;
    }
    (positional, options)
}

/// Parse one whole v1 line.
///
/// Returns `None` for an empty line. The command token is lowercased, matching the dispatcher.
pub fn parse(line: &str, mode: OptionMode) -> Option<V1Request> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (command, rest) = match trimmed.split_once(char::is_whitespace) {
        Some((command, rest)) => (command, rest),
        None => (trimmed, ""),
    };
    if command.is_empty() {
        return None;
    }
    let (positional, options) = parse_options(rest, mode);
    Some(V1Request {
        command: command.to_lowercase(),
        positional,
        options,
    })
}

/// Whether a byte sequence would terminate or corrupt a newline-framed message.
pub fn contains_framing_control_characters(text: &str) -> bool {
    text.bytes().any(|b| b == 0x0A || b == 0x0D || b == 0x00)
}

/// Whether `text` can be spliced in as exactly one unquoted token.
///
/// 1–256 bytes from `[A-Za-z0-9._:-]`. The allowlist excludes every framing byte **and every
/// tokenizer metacharacter** — whitespace, quotes, backslash, and `=`. A conforming value therefore
/// cannot change the shape of the surrounding command, which is the whole point: these values come
/// from agent hooks and session ids, i.e. from outside.
pub fn is_single_token_argument(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_SINGLE_TOKEN_ARGUMENT_LENGTH {
        return false;
    }
    bytes.iter().all(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-')
    })
}

/// Compose the per-session agent PID key `<status_key>.<session_id>`.
///
/// Returns `None` unless both parts are single-token, so a hook-supplied session id can never
/// smuggle framing or tokenizer metacharacters into a `set_agent_pid` / `clear_agent_pid` line.
pub fn agent_hook_pid_key(status_key: &str, session_id: &str) -> Option<String> {
    (is_single_token_argument(status_key) && is_single_token_argument(session_id))
        .then(|| format!("{status_key}.{session_id}"))
}

/// Terminate a composed command for the wire, or refuse it.
pub fn framed_line(command: &str) -> Option<String> {
    (!contains_framing_control_characters(command)).then(|| format!("{command}\n"))
}

/// Quote a value so it survives the tokenizer as one argument.
///
/// Double-quoted with `\` and `"` escaped. Newlines become `\n` escapes rather than being refused:
/// a legitimately multi-line value — a log line, a PR body — reaches the wire in escaped form, which
/// is exactly what [`framed_line`] is documented to accept unchanged.
pub fn quote_argument(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// A v1 reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum V1Response {
    /// `OK`, optionally with a payload on following lines.
    Ok(Option<String>),
    /// `ERROR: <message>`.
    Error(String),
}

impl V1Response {
    /// Render for the wire.
    pub fn render(&self) -> String {
        match self {
            Self::Ok(None) => "OK".to_owned(),
            Self::Ok(Some(payload)) => format!("OK {payload}"),
            Self::Error(message) => format!("ERROR: {message}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(line: &str) -> V1Request {
        parse(line, OptionMode::StopAtDoubleDash).unwrap()
    }

    #[test]
    fn a_telemetry_line_parses_into_command_value_and_routing() {
        let request = opts(&format!(
            "report_pwd {} --tab=abc --panel=def",
            quote_argument(r"C:\work\repo")
        ));
        assert_eq!(request.command, "report_pwd");
        assert_eq!(request.first(), Some(r"C:\work\repo"));
        assert_eq!(request.tab(), Some("abc"));
        assert_eq!(request.panel(), Some("def"));
    }

    #[test]
    fn an_unescaped_windows_path_is_mangled_and_that_is_faithful() {
        // ⚠️ **The sharpest Windows-specific hazard in the v1 protocol.** The tokenizer treats `\n`,
        // `\r` and `\t` as escapes inside quotes — and those are the initials of extremely common
        // Windows directory names: `\repo`, `\new`, `\node_modules`, `\temp`, `\test`, `\release`.
        //
        // A naively quoted path is therefore *silently corrupted*, not rejected:
        assert_eq!(tokenize(r#""C:\work\repo""#), vec!["C:\\work\repo"]); // \r -> CR
        assert_eq!(tokenize(r#""C:\new""#), vec!["C:\new"]); // \n -> LF
        assert_eq!(tokenize(r#""C:\temp""#), vec!["C:\temp"]); // \t -> TAB
        // Non-escape letters keep the backslash, which is what makes the corruption *selective* and
        // therefore easy to miss in testing — `C:\src` and `C:\work` come through fine.
        assert_eq!(tokenize(r#""C:\src""#), vec![r"C:\src"]);

        // This is reproduced rather than fixed: the macOS server tokenises identically, so
        // "improving" it here would make the two platforms disagree about the same bytes. The fix
        // belongs at the *writer*, and `quote_argument` is it.
        for path in [r"C:\work\repo", r"C:\new", r"C:\temp", r"C:\node_modules\x"] {
            assert_eq!(tokenize(&quote_argument(path)), vec![path.to_owned()], "{path}");
        }
    }

    #[test]
    fn quoting_round_trips_every_hazardous_character() {
        for value in [
            r"C:\new\temp\risky",
            "with \"quotes\"",
            "with 'single'",
            "with\ttab",
            "with\nnewline",
            r"trailing\\",
            "C:/forward/slashes",
        ] {
            let quoted = quote_argument(value);
            assert_eq!(tokenize(&quoted), vec![value.to_owned()], "{value:?}");
        }
    }

    #[test]
    fn single_and_double_quotes_both_group() {
        assert_eq!(tokenize(r#"'two words'"#), vec!["two words"]);
        assert_eq!(tokenize(r#""two words""#), vec!["two words"]);
        // A quote of the other kind inside is literal.
        assert_eq!(tokenize(r#""it's""#), vec!["it's"]);
    }

    #[test]
    fn an_unterminated_quote_yields_what_it_has() {
        // Matching the Swift: no error, the accumulated token is emitted. A stricter reading would
        // reject the line, but that would change behaviour for callers that already work.
        assert_eq!(tokenize(r#""unterminated"#), vec!["unterminated"]);
    }

    #[test]
    fn option_forms_both_parse() {
        let equals = opts("ports_kick --reason=prompt");
        assert_eq!(equals.option("reason"), Some("prompt"));
        let spaced = opts("ports_kick --reason prompt");
        assert_eq!(spaced.option("reason"), Some("prompt"));
    }

    #[test]
    fn a_bare_option_followed_by_another_option_gets_an_empty_value() {
        let request = opts("report_pr --dirty --tab=abc");
        assert_eq!(request.option("dirty"), Some(""));
        assert_eq!(request.tab(), Some("abc"));
    }

    #[test]
    fn a_trailing_bare_option_gets_an_empty_value() {
        assert_eq!(opts("clear_status --all").option("all"), Some(""));
    }

    #[test]
    fn double_dash_stops_option_parsing_in_stop_mode() {
        let request = opts("log -- --not-an-option");
        assert_eq!(request.positional, vec!["--not-an-option".to_owned()]);
        assert!(request.options.is_empty());
    }

    #[test]
    fn double_dash_is_dropped_in_no_stop_mode() {
        // For commands whose value text may contain `--`: a PR title or a log line would otherwise
        // swallow the routing options that follow it.
        let request = parse("log -- --tab=abc", OptionMode::NoStop).unwrap();
        assert_eq!(request.option("tab"), Some("abc"));
        assert!(request.positional.is_empty());
    }

    #[test]
    fn the_command_is_lowercased() {
        assert_eq!(opts("REPORT_PWD /x").command, "report_pwd");
        assert_eq!(opts("Report_Pwd /x").command, "report_pwd");
    }

    #[test]
    fn a_command_with_no_arguments_parses() {
        let request = opts("ping");
        assert_eq!(request.command, "ping");
        assert!(request.positional.is_empty());
        assert!(request.options.is_empty());
    }

    #[test]
    fn an_empty_line_is_not_a_request() {
        assert_eq!(parse("", OptionMode::StopAtDoubleDash), None);
        assert_eq!(parse("   ", OptionMode::StopAtDoubleDash), None);
        assert_eq!(parse("\t\n", OptionMode::StopAtDoubleDash), None);
    }

    #[test]
    fn single_token_arguments_exclude_every_metacharacter() {
        // The security contract. `=` is excluded along with whitespace, quotes and backslash,
        // because a value containing `=` could turn a positional into an option.
        assert!(is_single_token_argument("claude.session-1_2:3"));
        for hostile in [
            "has space",
            "has\"quote",
            "has'quote",
            r"has\backslash",
            "has=equals",
            "has\nnewline",
            "has\ttab",
            "",
        ] {
            assert!(!is_single_token_argument(hostile), "{hostile:?}");
        }
    }

    #[test]
    fn single_token_arguments_are_length_bounded() {
        assert!(is_single_token_argument(&"a".repeat(256)));
        assert!(!is_single_token_argument(&"a".repeat(257)));
    }

    #[test]
    fn an_agent_pid_key_refuses_a_hostile_session_id() {
        // These come from agent hooks — i.e. from outside. A session id carrying `--tab=` would
        // otherwise retarget the report at another workspace.
        assert_eq!(
            agent_hook_pid_key("claude", "abc-123").as_deref(),
            Some("claude.abc-123")
        );
        assert_eq!(agent_hook_pid_key("claude", "a b"), None);
        assert_eq!(agent_hook_pid_key("claude", "--tab=x"), None);
        assert_eq!(agent_hook_pid_key("has space", "abc"), None);
    }

    #[test]
    fn framing_refuses_a_line_that_would_split_itself() {
        assert_eq!(framed_line("report_pwd /x").as_deref(), Some("report_pwd /x\n"));
        assert_eq!(framed_line("report_pwd /x\ninjected"), None);
        assert_eq!(framed_line("report_pwd /x\rinjected"), None);
        assert_eq!(framed_line("report_pwd /x\0"), None);
    }

    #[test]
    fn a_quoted_newline_survives_framing() {
        // Documented in the Swift: "Values that legitimately carry line breaks reach the wire only in
        // their escaped, quoted form, which this guard accepts unchanged."
        let line = format!("log {}", quote_argument("line one\nline two"));
        assert!(framed_line(&line).is_some());
        let request = parse(&line, OptionMode::NoStop).unwrap();
        assert_eq!(request.first(), Some("line one\nline two"));
    }

    #[test]
    fn responses_render_in_the_v1_shapes() {
        assert_eq!(V1Response::Ok(None).render(), "OK");
        assert_eq!(V1Response::Ok(Some("3".into())).render(), "OK 3");
        assert_eq!(
            V1Response::Error("no such tab".into()).render(),
            "ERROR: no such tab"
        );
    }

    #[test]
    fn the_telemetry_command_set_parses_as_the_integrations_emit_it() {
        // Lines taken from `cmux-bash-integration.bash`. If these stop parsing, the bash/zsh/fish
        // integrations already in cmux-src break under Git Bash and WSL panes.
        for line in [
            "report_git_branch main --dirty --tab=T --panel=P",
            "clear_git_branch --tab=T --panel=P",
            "ports_kick --tab=T --panel=P --reason=prompt",
            "clear_pr --tab=T --panel=P",
            r#"report_pwd "/home/me/work" --tab=T --panel=P"#,
            "report_tty /dev/ttys001 --tab=T --panel=P",
            "report_shell_state idle --tab=T --panel=P",
        ] {
            let request = opts(line);
            assert!(!request.command.is_empty(), "{line}");
            assert_eq!(request.tab(), Some("T"), "{line}");
            assert_eq!(request.panel(), Some("P"), "{line}");
        }
    }
}
