//! A headless control socket, for driving cmux-win's command surface without a window.
//!
//! This is what makes everything after sprint 3 testable without a GUI — the reason the control
//! socket comes before the feature sprints. The real app hosts the same [`Server`] on its own thread.
//!
//! ```text
//! cmux-controld --variant dev --tag mytag
//! ```

use cmux_control_app::{App, Server, SharedApp};
use cmux_control_auth::AccessMode;
use cmux_control_pipe::Variant;
use std::sync::{Arc, Mutex};

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut variant_name = "stable".to_owned();
    let mut tag: Option<String> = None;
    let mut mode = AccessMode::CmuxOnly;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--variant" => variant_name = iter.next().cloned().unwrap_or_default(),
            "--tag" => tag = iter.next().cloned(),
            "--access-mode" => {
                // Headless test hosts need `allow-all`: a CLI launched from an arbitrary shell is
                // not a descendant of this process, so `cmuxOnly` correctly refuses it. That is the
                // same on macOS — `cmux` is meant to run from inside a cmux pane.
                mode = match iter.next().map(String::as_str) {
                    Some("off") => AccessMode::Off,
                    Some("cmux-only") => AccessMode::CmuxOnly,
                    Some("automation") => AccessMode::Automation,
                    Some("password") => AccessMode::Password,
                    Some("allow-all") => AccessMode::AllowAll,
                    other => {
                        eprintln!("cmux-controld: unknown access mode {other:?}");
                        return std::process::ExitCode::from(2);
                    }
                };
            }
            "--help" | "-h" => {
                println!(
                    "cmux-controld [--variant stable|nightly|rc|staging|dev] [--tag <slug>]
                                   [--access-mode off|cmux-only|automation|password|allow-all]"
                );
                return std::process::ExitCode::SUCCESS;
            }
            other => {
                eprintln!("cmux-controld: unknown option {other}");
                return std::process::ExitCode::from(2);
            }
        }
    }

    let variant = match variant_name.as_str() {
        "stable" => Variant::Stable,
        "nightly" => Variant::Nightly(tag),
        "rc" => Variant::Rc(tag),
        "staging" => Variant::Staging(tag),
        "dev" => Variant::Dev(tag),
        other => {
            eprintln!("cmux-controld: unknown variant '{other}'");
            return std::process::ExitCode::from(2);
        }
    };

    let app: SharedApp = Arc::new(Mutex::new(App::new()));
    let server = match Server::bind_with_mode(&variant, app, mode) {
        Ok(server) => server,
        Err(error) => {
            eprintln!("cmux-controld: {error}");
            return std::process::ExitCode::from(1);
        }
    };
    println!("listening on {} ({mode:?})", server.name());
    if let Err(error) = server.serve_forever() {
        eprintln!("cmux-controld: {error}");
        return std::process::ExitCode::from(1);
    }
    std::process::ExitCode::SUCCESS
}
