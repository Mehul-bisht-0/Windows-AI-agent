//! Turning a [`Shell`] into a ConPTY command carrying the bootstrap.
//!
//! The piece that makes [ADR 0006](../../../../cmux-port/DECISIONS/0006-shell-integration.md) real:
//! `cmux-pty` opens the ConPTY, this decides what to run in it and what environment it inherits.

use crate::{environment, launch_args, Shell};

/// Everything a pane needs to spawn its shell.
#[derive(Debug, Clone)]
pub struct SpawnPlan {
    /// The executable.
    pub program: String,
    /// Arguments, in order.
    pub args: Vec<String>,
    /// Environment additions. **Additions**, not a replacement — see [`plan`].
    pub env: Vec<(String, String)>,
}

/// Build the spawn plan for a pane.
///
/// `cli` must be the absolute path to `cmux.exe`. The integration shells out to it rather than
/// opening the pipe itself, because the macOS integrations' `nc -U` / `ncat` / `socat` have no
/// Windows equivalent and none speaks named pipes.
///
/// ⚠️ The environment is **added to** the parent's, never cleared. `cmux-pty::PtyCommand::env_clear`
/// exists for hibernation, where a known environment is the point; a *user's* shell must inherit
/// `PATH`, `USERPROFILE`, proxy settings and everything else they have configured. Clearing it would
/// produce a shell that looks subtly broken in ways nobody would connect back to cmux.
pub fn plan(shell: Shell, socket: &str, cli: &str, tab: &str, panel: &str) -> SpawnPlan {
    SpawnPlan {
        program: shell.executable().to_owned(),
        args: launch_args(shell),
        env: environment(shell, socket, cli, tab, panel),
    }
}

/// Which shell to use when the user has expressed no preference.
///
/// Windows PowerShell 5.1, because it is the only one guaranteed to be present: `pwsh` is a separate
/// install. Preferring `pwsh` would leave a stock machine with a shell that does not exist.
pub const DEFAULT_SHELL: Shell = Shell::WindowsPowerShell;

/// Pick a shell from a user-supplied name.
///
/// Returns `None` for an unrecognised name rather than silently falling back, so a typo in
/// `cmux.json` is reported instead of quietly giving the user a different shell than they asked for.
pub fn shell_from_name(name: &str) -> Option<Shell> {
    // Lowercase **before** stripping the extension: `CMD.EXE` would otherwise keep its `.EXE`,
    // because `trim_end_matches` is case-sensitive. Windows paths arrive in every casing.
    let stem = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_lowercase()
        .trim_end_matches(".exe")
        .to_owned();
    match stem.as_str() {
        "powershell" | "windowspowershell" => Some(Shell::WindowsPowerShell),
        "pwsh" | "powershellcore" => Some(Shell::PowerShellCore),
        "cmd" => Some(Shell::Cmd),
        "bash" | "sh" | "zsh" => Some(Shell::Bash),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BOOTSTRAP_VAR;

    #[test]
    fn the_default_shell_is_the_one_that_is_always_installed() {
        // `pwsh` is a separate install. Defaulting to it would leave a stock Windows 11 machine
        // trying to spawn an executable that is not there.
        assert_eq!(DEFAULT_SHELL, Shell::WindowsPowerShell);
        assert_eq!(DEFAULT_SHELL.executable(), "powershell.exe");
    }

    #[test]
    fn a_powershell_plan_carries_the_bootstrap_and_a_short_command_line() {
        let plan = plan(
            Shell::WindowsPowerShell,
            r"\\.\pipe\cmux",
            r"C:\cmux\cmux.exe",
            "T",
            "P",
        );
        assert_eq!(plan.program, "powershell.exe");
        assert!(plan.env.iter().any(|(k, _)| k == BOOTSTRAP_VAR));
        assert!(plan.args.join(" ").len() < 120);
    }

    #[test]
    fn a_cmd_plan_carries_a_prompt_but_no_bootstrap() {
        let plan = plan(Shell::Cmd, r"\\.\pipe\cmux", "cmux.exe", "T", "P");
        assert_eq!(plan.program, "cmd.exe");
        assert!(plan.env.iter().any(|(k, _)| k == "CMUX_PROMPT"));
        assert!(!plan.env.iter().any(|(k, _)| k == BOOTSTRAP_VAR));
    }

    #[test]
    fn every_plan_names_the_cli_so_the_shell_can_reach_the_socket() {
        for shell in [
            Shell::WindowsPowerShell,
            Shell::PowerShellCore,
            Shell::Cmd,
            Shell::Bash,
        ] {
            let plan = plan(shell, "pipe", r"C:\cmux\cmux.exe", "T", "P");
            assert!(
                plan.env
                    .iter()
                    .any(|(k, v)| k == "CMUX_CLI_PATH" && v == r"C:\cmux\cmux.exe"),
                "{shell:?} must know where cmux.exe is"
            );
        }
    }

    #[test]
    fn a_shell_name_is_recognised_from_a_bare_name_or_a_full_path() {
        assert_eq!(shell_from_name("powershell"), Some(Shell::WindowsPowerShell));
        assert_eq!(
            shell_from_name(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            Some(Shell::PowerShellCore)
        );
        assert_eq!(shell_from_name("CMD.EXE"), Some(Shell::Cmd));
        assert_eq!(shell_from_name("/usr/bin/bash"), Some(Shell::Bash));
    }

    #[test]
    fn an_unrecognised_shell_name_is_refused_rather_than_defaulted() {
        // A typo in `cmux.json` must be reported. Silently substituting PowerShell would give the
        // user a different shell than they asked for, with no indication why.
        assert_eq!(shell_from_name("fish"), None);
        assert_eq!(shell_from_name("nu"), None);
        assert_eq!(shell_from_name(""), None);
    }
}
