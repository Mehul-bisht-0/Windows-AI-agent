//! Spawn a real child in a real ConPTY, let it write an escape sequence, print what was parsed.
//!
//! Exists so sprint 5's exit check for **trace #2** (`printf '\033]9;hello\a'`) is genuinely
//! end-to-end rather than a unit test wearing a trace's clothes. The Python harness drives the
//! control socket and cannot host a pane; this binary hosts one and reports in JSON, so the escape
//! bytes are produced by a separate process and parsed by the same libghostty-vt that ships.
//!
//! ```text
//! cmux-osc-probe "printf '\033]9;hello\a'"
//! {"notifications":[{"title":"hello","body":""}],"screen":["..."]}
//! ```
//!
//! Exits non-zero with a JSON `error` field if the child never produced one, so a harness can tell
//! "the sequence was not recognised" apart from "the probe itself broke".

use std::time::Duration;

fn main() -> std::process::ExitCode {
    let Some(script) = std::env::args().nth(1) else {
        eprintln!(r#"{{"error":"usage: cmux-osc-probe <shell command>"}}"#);
        return std::process::ExitCode::FAILURE;
    };

    // A shell is used rather than writing the bytes directly, because that is what the trace
    // specifies: a user types `printf` at a prompt. `sh -c` is reached through Git Bash, which
    // sprint 4 already requires on the machine.
    let shell = std::env::var("CMUX_PROBE_SHELL").unwrap_or_else(|_| default_shell());
    let mut command = cmux_pty::PtyCommand::new(shell);
    command.args(["-c", &script]);

    let mut pane = match cmux_pane::Pane::spawn(command, 80, 24) {
        Ok(pane) => pane,
        Err(error) => {
            eprintln!(r#"{{"error":"spawn failed: {error}"}}"#);
            return std::process::ExitCode::FAILURE;
        }
    };

    // Pump until the child exits *and* then once more: the sequence can be in the pipe buffer after
    // the process has gone, and reading only until exit would race it away.
    let mut collected = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        let _ = pane.pump(Duration::from_millis(100));
        collected.extend(pane.take_notifications());
        if pane.is_finished() {
            let _ = pane.pump(Duration::from_millis(200));
            collected.extend(pane.take_notifications());
            break;
        }
    }

    if collected.is_empty() {
        let screen = pane.screen_text().join("\\n");
        eprintln!(r#"{{"error":"no notification parsed","screen":"{screen}"}}"#);
        return std::process::ExitCode::FAILURE;
    }

    let items: Vec<String> = collected
        .iter()
        .map(|n| {
            format!(
                r#"{{"title":{},"body":{}}}"#,
                // OSC 9 carries no title at all, so `null` here is the normal case, not a defect —
                // the app substitutes the surface's own title, as the macOS app does.
                n.title.as_deref().map_or("null".to_owned(), json_string),
                json_string(&n.body)
            )
        })
        .collect();
    println!(r#"{{"notifications":[{}]}}"#, items.join(","));
    std::process::ExitCode::SUCCESS
}

/// Where to find a POSIX shell.
///
/// Bare `sh` is **not** on a stock Windows `PATH` — Git Bash puts its own `/usr/bin` on `PATH` only
/// inside a Git Bash session, and this binary may be launched from PowerShell or by a test harness.
/// ConPTY resolves the program against the real process `PATH`, not the calling shell's, so the
/// absolute path has to be found rather than assumed. Verified by this probe failing with
/// `failed to spawn \`sh\` in a PTY` when launched from Git Bash, where `which sh` succeeds.
fn default_shell() -> String {
    for candidate in [
        r"C:\Program Files\Git\usr\bin\sh.exe",
        r"C:\Program Files\Git\bin\sh.exe",
        r"C:\Program Files (x86)\Git\usr\bin\sh.exe",
    ] {
        if std::path::Path::new(candidate).exists() {
            return candidate.to_owned();
        }
    }
    // Last resort: let PATH try, so the failure is reported honestly rather than silently skipped.
    "sh".to_owned()
}

/// Minimal JSON string escaping.
///
/// Hand-rolled rather than pulling `serde_json` into `cmux-pane` for one binary — the crate is on the
/// hot path and its dependency list is deliberately short.
fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
