//! `cmux` — the control-socket CLI.
//!
//! Resolves a pipe, sends one v2 request, prints the reply. Exit codes follow the contract: `0` on
//! success, `1` on a socket error, `2` on a usage error, `3` on a command error from the app.

mod args;
mod verbs;

use args::{ArgError, Invocation};
use cmux_control_wire::{encode_request_line, Json, JsonMap};
use std::io::{BufRead, BufReader, Write};
use std::process::ExitCode;

/// Exit codes. Distinct so a script can tell "cmux is not running" from "that pane does not exist".
const EXIT_SOCKET_ERROR: u8 = 1;
const EXIT_USAGE_ERROR: u8 = 2;
const EXIT_COMMAND_ERROR: u8 = 3;

/// How long to wait for a busy pipe instance.
const CONNECT_TIMEOUT_MS: u32 = 5_000;

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let invocation = match args::parse(argv) {
        Ok(invocation) => invocation,
        Err(error) => {
            eprintln!("cmux: {error}");
            return ExitCode::from(EXIT_USAGE_ERROR);
        }
    };

    // These three answer without a socket, which the contract requires — `cmux --help` must work
    // when cmux is not running.
    if invocation.version {
        println!("cmux {} (windows)", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if invocation.help || invocation.command.is_none() {
        print!("{}", help_text());
        return ExitCode::SUCCESS;
    }
    if invocation.command.as_deref() == Some("help") {
        print!("{}", help_text());
        return ExitCode::SUCCESS;
    }

    match run(&invocation) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("cmux: {message}");
            ExitCode::from(EXIT_SOCKET_ERROR)
        }
    }
}

fn run(invocation: &Invocation) -> Result<ExitCode, String> {
    let call = match verbs::call_for(invocation) {
        Ok(call) => call,
        Err(error) => {
            eprintln!("cmux: {error}");
            return Ok(ExitCode::from(EXIT_USAGE_ERROR));
        }
    };

    let (requested, source) = args::socket_source(invocation, |key| std::env::var(key).ok())
        .map_err(|e: ArgError| e.to_string())?;

    // Prefer the pipe this build's own app serves, then fall back across the other variants —
    // the macOS resolver does the same (`CLISocketPathResolver`: variant default → stable →
    // markers → legacy). Without this a debug CLI never finds a debug app, because the dev build
    // deliberately serves `cmux-dev` so it cannot collide with an installed cmux.
    let variant = if cfg!(debug_assertions) {
        cmux_control_pipe::Variant::Dev(std::env::var("CMUX_TAG").ok())
    } else {
        cmux_control_pipe::Variant::Stable
    };
    let requested = requested.unwrap_or_else(|| variant.pipe_name());
    // `all_default_names` is the cross-variant fallback set. Passing it as markers makes discovery
    // try every well-known pipe rather than only the one this build prefers.
    let fallbacks = cmux_control_pipe::name::all_default_names();
    let resolution = cmux_control_pipe::name::resolve(
        &requested,
        source,
        &variant,
        &fallbacks,
        cmux_control_pipe::accepts_connections,
    );
    if !resolution.has_live_socket() {
        return Err(resolution.failure_message());
    }
    if let Some(notice) = resolution.reroute_notice() {
        eprintln!("{notice}");
    }
    let target = resolution
        .selected
        .clone()
        .unwrap_or_else(|| requested.clone());

    let mut client = cmux_control_pipe::connect(&target, CONNECT_TIMEOUT_MS)
        .map_err(|e| format!("{e}"))?;

    // `cmux v1 <line>` sends the raw text line. This is what shell integration calls: the macOS
    // integrations pipe to `nc -U`/`socat`, neither of which exists on Windows nor speaks named
    // pipes, so the CLI is the only writer. See ADR 0006.
    if call.method == "__v1__" {
        let line = call.params["line"].as_str().unwrap_or_default();
        client
            .write_all(line.as_bytes())
            .and_then(|()| client.write_all(b"
"))
            .map_err(|e| format!("writing to {target}: {e}"))?;
        let mut reply = String::new();
        BufReader::new(&mut client)
            .read_line(&mut reply)
            .map_err(|e| format!("reading from {target}: {e}"))?;
        let reply = reply.trim();
        if let Some(message) = reply.strip_prefix("ERROR: ") {
            eprintln!("cmux: {message}");
            return Ok(ExitCode::from(EXIT_COMMAND_ERROR));
        }
        // `OK` alone is the common case and prints nothing: this runs on every shell prompt, so
        // chatter would scroll the user's terminal.
        if let Some(payload) = reply.strip_prefix("OK ").filter(|p| !p.is_empty()) {
            println!("{payload}");
        }
        return Ok(ExitCode::SUCCESS);
    }

    let mut request = JsonMap::new();
    request.insert("method".into(), Json::String(call.method.clone()));
    request.insert("id".into(), Json::String(format!("cli-{}", std::process::id())));
    request.insert("params".into(), call.params.clone());
    let line = encode_request_line(&request).ok_or("could not encode the request")?;

    client
        .write_all(line.as_bytes())
        .and_then(|()| client.write_all(b"\n"))
        .map_err(|e| format!("writing to {target}: {e}"))?;

    let mut response = String::new();
    BufReader::new(&mut client)
        .read_line(&mut response)
        .map_err(|e| format!("reading from {target}: {e}"))?;
    if response.trim().is_empty() {
        return Err(format!("{target} closed the connection without replying"));
    }

    let parsed: Json = serde_json::from_str(response.trim())
        .map_err(|e| format!("malformed reply: {e}: {}", response.trim()))?;

    Ok(print_reply(&parsed, &call.method, invocation))
}

fn print_reply(parsed: &Json, method: &str, invocation: &Invocation) -> ExitCode {
    if parsed.get("ok").and_then(Json::as_bool) == Some(true) {
        let result = parsed.get("result").cloned().unwrap_or(Json::Null);
        let shaped = verbs::apply_id_format(&result, invocation.id_format);
        if invocation.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&shaped).unwrap_or_else(|_| shaped.to_string())
            );
        } else {
            println!("{}", verbs::render_text(method, &shaped));
        }
        return ExitCode::SUCCESS;
    }

    // A command error is the app saying no, which is different from the socket being unreachable —
    // hence a distinct exit code, so `cmux focus-pane pane:9 || fallback` behaves sensibly.
    let error = parsed.get("error");
    let code = error
        .and_then(|e| e.get("code"))
        .and_then(Json::as_str)
        .unwrap_or("error");
    let message = error
        .and_then(|e| e.get("message"))
        .and_then(Json::as_str)
        .unwrap_or("unknown error");
    if invocation.json {
        println!(
            "{}",
            serde_json::to_string_pretty(parsed).unwrap_or_else(|_| parsed.to_string())
        );
    } else {
        eprintln!("cmux: {code}: {message}");
        if let Some(retry) = error
            .and_then(|e| e.get("data"))
            .and_then(|d| d.get("retry_after_ms"))
            .and_then(Json::as_u64)
        {
            eprintln!("cmux: retry after {retry} ms");
        }
    }
    ExitCode::from(EXIT_COMMAND_ERROR)
}

fn help_text() -> String {
    let mut out = String::from(
        "cmux — control a running cmux from the command line\n\n\
         USAGE\n  cmux [global-options] <command> [options]\n\n\
         GLOBAL OPTIONS\n\
         \x20 --socket <name>            Pipe name or socket path to use\n\
         \x20 --json                     Machine-readable output\n\
         \x20 --id-format <refs|uuids|both>  Handle format (default: refs)\n\
         \x20 --window <id|ref>          Route through a specific window\n\
         \x20 -h, --help                 This help\n\
         \x20 -v, --version              Version\n\n\
         COMMANDS\n",
    );
    for (verb, method) in verbs::VERB_TABLE {
        out.push_str(&format!("  {verb:<20} {method}\n"));
    }
    out.push_str("  rpc <method> [json]  Call any method directly\n\n");
    out.push_str(
        "ENVIRONMENT\n\
         \x20 CMUX_SOCKET_PATH   Socket override (CMUX_SOCKET is a deprecated alias)\n",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_lists_every_verb_in_the_table() {
        // Help and the verb table cannot drift: both read the same data.
        let text = help_text();
        for (verb, _) in verbs::VERB_TABLE {
            assert!(text.contains(verb), "{verb} missing from help");
        }
        assert!(text.contains("rpc"));
    }

    #[test]
    fn help_documents_the_deprecated_environment_alias() {
        assert!(help_text().contains("CMUX_SOCKET is a deprecated alias"));
    }

    #[test]
    fn the_exit_codes_are_distinct() {
        // A script must be able to tell "cmux is not running" from "that pane does not exist".
        let codes = [EXIT_SOCKET_ERROR, EXIT_USAGE_ERROR, EXIT_COMMAND_ERROR];
        let unique: std::collections::BTreeSet<_> = codes.iter().collect();
        assert_eq!(unique.len(), codes.len());
        assert!(!codes.contains(&0), "none may collide with success");
    }

    #[test]
    fn a_successful_reply_prints_the_result_and_exits_zero() {
        let invocation = Invocation {
            command: Some("ping".into()),
            ..Default::default()
        };
        let reply = serde_json::json!({ "id": "cli-1", "ok": true, "result": { "ok": true } });
        assert_eq!(
            print_reply(&reply, "system.ping", &invocation),
            ExitCode::SUCCESS
        );
    }

    #[test]
    fn an_app_error_exits_with_the_command_error_code() {
        let invocation = Invocation {
            command: Some("focus-pane".into()),
            ..Default::default()
        };
        let reply = serde_json::json!({
            "id": "cli-1", "ok": false,
            "error": { "code": "not_found", "message": "No such pane: pane:9" }
        });
        assert_eq!(
            print_reply(&reply, "pane.focus", &invocation),
            ExitCode::from(EXIT_COMMAND_ERROR)
        );
    }

    #[test]
    fn json_output_is_shaped_by_id_format() {
        let result = serde_json::json!({ "surface_id": "u", "surface_ref": "surface:1" });
        let refs = verbs::apply_id_format(&result, args::IdFormat::Refs);
        assert!(refs.get("surface_id").is_none());
        let uuids = verbs::apply_id_format(&result, args::IdFormat::Uuids);
        assert!(uuids.get("surface_ref").is_none());
    }
}
