//! Shell-integration injection. Implements [ADR 0006](../../../../cmux-port/DECISIONS/0006-shell-integration.md).
//!
//! The bootstrap travels in an **environment variable** and is executed with `Invoke-Expression`.
//! Not as a file, not on the command line. Three facts force that shape, each verified in the ADR:
//!
//! 1. On a **stock** Windows 11 client the effective execution policy is `Restricted`, which
//!    "prevents running of all script files, including ... module script files (`.psm1`), and
//!    PowerShell profiles (`.ps1`)". A file-based integration does not run at all by default.
//! 2. `Restricted` still "permits individual commands", and Group Policy — which overrides every
//!    other scope — gates *files* too. **Inline command text is never gated.**
//! 3. A command line caps at 32,767 UTF-16 characters and the integration is too big to inline
//!    there; a single environment variable accepts the same 32,767 and leaves the command line at
//!    ~60 characters.
//!
//! This is the direct analogue of what macOS already does: cmux exports
//! `cmux-bash-bootstrap.bash`'s *text* as `PROMPT_COMMAND` rather than shipping a path.

#![forbid(unsafe_code)]

pub mod spawn;

pub use spawn::{plan, shell_from_name, SpawnPlan, DEFAULT_SHELL};

/// The environment variable carrying the bootstrap text.
pub const BOOTSTRAP_VAR: &str = "CMUX_SHELL_BOOTSTRAP";

/// Opt-out, matching the macOS integrations' `CMUX_SHELL_INTEGRATION=0`.
pub const DISABLE_VAR: &str = "CMUX_SHELL_INTEGRATION";

/// The socket the integration reports to.
pub const SOCKET_VAR: &str = "CMUX_SOCKET_PATH";

/// Routing context cmux injects per pane.
pub const TAB_VAR: &str = "CMUX_TAB_ID";
/// Routing context cmux injects per pane.
pub const PANEL_VAR: &str = "CMUX_SURFACE_ID";

/// The ceiling a single environment variable may occupy.
///
/// `SetEnvironmentVariable` documents 32,767 characters including the terminator. Exceeding it fails
/// **silently** — the variable simply does not arrive in the child — so this is asserted at build
/// time rather than discovered in the field.
pub const MAX_ENV_VALUE_CHARS: usize = 32_767;

/// `cmd.exe` discards inherited environment variables longer than its own command-line limit.
///
/// Load-bearing: a PowerShell reached *through* `cmd.exe` would receive no bootstrap at all and
/// silently lose integration. cmux must spawn PowerShell directly via `CreateProcess`.
pub const CMD_INHERITED_ENV_LIMIT: usize = 8_191;

/// Which shell a pane is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    /// Windows PowerShell 5.1 — preinstalled on every Windows 11 machine.
    WindowsPowerShell,
    /// PowerShell 7+ (`pwsh`) — a separate install.
    PowerShellCore,
    /// `cmd.exe`.
    Cmd,
    /// Bash under Git Bash, MSYS2 or WSL — the existing macOS integration applies.
    Bash,
}

impl Shell {
    /// The executable to spawn.
    pub fn executable(self) -> &'static str {
        match self {
            Self::WindowsPowerShell => "powershell.exe",
            Self::PowerShellCore => "pwsh.exe",
            Self::Cmd => "cmd.exe",
            Self::Bash => "bash.exe",
        }
    }

    /// Whether this shell takes the PowerShell bootstrap.
    pub fn is_powershell(self) -> bool {
        matches!(self, Self::WindowsPowerShell | Self::PowerShellCore)
    }
}

/// The launch arguments for `shell`.
///
/// ⚠️ **`-NoProfile` is deliberately absent.** PowerShell has no `PROMPT_COMMAND`; the hook *is*
/// `function prompt`, and defining it **replaces** whatever was there — which is exactly what
/// Starship and oh-my-posh do. Suppressing the user's profile would mean cmux installs its hook and
/// then either never loads the user's prompt or is clobbered by it.
///
/// That is upstream issue **#5164** — startup files appending to `PROMPT_COMMAND` *after* cmux's
/// bootstrap — whose fix is the "COMPOSE, don't clobber" marker-strip in `cmux-bash-bootstrap.bash`.
/// So the profiles load **first**, normally, and the bootstrap wraps the result.
pub fn launch_args(shell: Shell) -> Vec<String> {
    match shell {
        Shell::WindowsPowerShell | Shell::PowerShellCore => vec![
            "-NoExit".to_owned(),
            "-Command".to_owned(),
            // Short by construction: the payload is in the environment, not here.
            format!("Invoke-Expression $env:{BOOTSTRAP_VAR}"),
        ],
        // CMD has no code-execution hook at all; `PROMPT=` is set in the environment instead.
        Shell::Cmd => vec!["/K".to_owned(), "set PROMPT=%CMUX_PROMPT%".to_owned()],
        Shell::Bash => Vec::new(),
    }
}

/// The PowerShell bootstrap.
///
/// Composes rather than clobbers, reports the telemetry the sidebar needs, and degrades to silence
/// rather than to errors — a shell that cannot reach cmux must still be a usable shell.
pub fn powershell_bootstrap() -> String {
    // Written as one string rather than assembled from a file: a file would be gated by execution
    // policy, which is the whole point of ADR 0006.
    let body = r#"
if ($env:CMUX_SHELL_INTEGRATION -eq '0') { return }
$global:CmuxTab = $env:CMUX_TAB_ID
$global:CmuxPanel = $env:CMUX_SURFACE_ID
$global:CmuxCli = $env:CMUX_CLI_PATH
function global:_CmuxSend([string[]]$cmuxArgs) {
  if (-not $global:CmuxCli) { return }
  try {
    & $global:CmuxCli 'v1' @cmuxArgs 2>$null | Out-Null
  } catch { }
}
function global:_CmuxReport {
  $tab = "--tab=$($global:CmuxTab)"
  $panel = "--panel=$($global:CmuxPanel)"
  _CmuxSend @('report_pwd', $PWD.ProviderPath, $tab, $panel)
  _CmuxSend @('report_shell_state', $(if ($?) { 'ok' } else { 'error' }), $tab, $panel)
  Write-Host -NoNewline ([char]27 + ']7;file://' + $env:COMPUTERNAME + '/' + ($PWD.ProviderPath -replace '\\','/') + [char]7)
}
$global:CmuxInnerPrompt = $function:prompt
function global:prompt {
  try { _CmuxReport } catch { }
  if ($global:CmuxInnerPrompt) { & $global:CmuxInnerPrompt } else { "PS $($executionContext.SessionState.Path.CurrentLocation)$('>' * ($nestedPromptLevel + 1)) " }
}
_CmuxSend @('report_tty', "$PID", "--tab=$($env:CMUX_TAB_ID)", "--panel=$($env:CMUX_SURFACE_ID)")
"#;
    body.trim().to_owned()
}

/// The `PROMPT` value for a CMD pane.
///
/// CMD recomputes `$P` on every redraw using its own loop, so wrapping it in `OSC 9;9` yields live
/// cwd with **zero files and zero registry writes**. `$E` is CMD's escape character.
///
/// This is all CMD can do: `PROMPT` is text substitution with no execution hook — Microsoft states
/// that "CMD.exe doesn't have a way to get the return code of the previous command in the prompt" —
/// so branch, PR and shell state are a recorded parity gap, not an oversight.
pub fn cmd_prompt_value() -> String {
    format!("{}]9;9;$P{}$P$G", "$E", "$E\\")
}

/// Every variable cmux sets for a child shell.
///
/// `socket` is the pipe name, `cli` the path to `cmux.exe` — the integration reaches the socket
/// *through the CLI*, because the macOS integrations' `nc -U` / `ncat` / `socat` have no Windows
/// equivalent and none speaks named pipes.
pub fn environment(
    shell: Shell,
    socket: &str,
    cli: &str,
    tab: &str,
    panel: &str,
) -> Vec<(String, String)> {
    let mut env = vec![
        (SOCKET_VAR.to_owned(), socket.to_owned()),
        ("CMUX_CLI_PATH".to_owned(), cli.to_owned()),
        (TAB_VAR.to_owned(), tab.to_owned()),
        (PANEL_VAR.to_owned(), panel.to_owned()),
    ];
    match shell {
        Shell::WindowsPowerShell | Shell::PowerShellCore => {
            env.push((BOOTSTRAP_VAR.to_owned(), powershell_bootstrap()));
        }
        Shell::Cmd => {
            env.push(("CMUX_PROMPT".to_owned(), cmd_prompt_value()));
        }
        // Git Bash / MSYS2 / WSL use the integration already in cmux-src, which reads
        // CMUX_SHELL_INTEGRATION_DIR.
        Shell::Bash => {}
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bootstrap_fits_in_one_environment_variable() {
        // The failure mode this guards is *silent*: exceed 32,767 characters and the variable simply
        // does not arrive in the child, so integration vanishes with no error anywhere.
        let bootstrap = powershell_bootstrap();
        assert!(
            bootstrap.chars().count() < MAX_ENV_VALUE_CHARS,
            "bootstrap is {} chars, limit {MAX_ENV_VALUE_CHARS}",
            bootstrap.chars().count()
        );
    }

    #[test]
    fn the_bootstrap_also_fits_cmd_s_narrower_inherited_limit() {
        // Not required — cmux spawns PowerShell directly — but staying under 8,191 keeps the design
        // robust if a pane is ever launched through `cmd.exe`, which silently drops longer variables.
        let bootstrap = powershell_bootstrap();
        assert!(
            bootstrap.chars().count() < CMD_INHERITED_ENV_LIMIT,
            "bootstrap is {} chars; cmd.exe drops variables over {CMD_INHERITED_ENV_LIMIT}",
            bootstrap.chars().count()
        );
    }

    #[test]
    fn the_command_line_stays_short_because_the_payload_is_elsewhere() {
        // The whole reason for the environment variable. A command line carrying the bootstrap would
        // be near the 32,767 ceiling; this is ~45 characters.
        let args = launch_args(Shell::WindowsPowerShell);
        let joined = args.join(" ");
        assert!(joined.len() < 120, "command line is {} chars: {joined}", joined.len());
        assert!(joined.contains("Invoke-Expression"));
        assert!(joined.contains(BOOTSTRAP_VAR));
    }

    #[test]
    fn no_profile_is_never_passed() {
        // Upstream #5164's lesson. `-NoProfile` throws away the user's `prompt` — the very thing the
        // bootstrap needs to capture and wrap — so Starship and oh-my-posh would stop rendering.
        for shell in [Shell::WindowsPowerShell, Shell::PowerShellCore] {
            let args = launch_args(shell);
            assert!(
                !args.iter().any(|a| a.eq_ignore_ascii_case("-NoProfile")),
                "{shell:?} must let the user's profile load first"
            );
        }
    }

    #[test]
    fn no_execution_policy_flag_is_needed() {
        // Because nothing is a script file. `-ExecutionPolicy Bypass` would be ineffective under
        // Group Policy anyway, so a design that needs it is a design that breaks on managed machines.
        for shell in [Shell::WindowsPowerShell, Shell::PowerShellCore] {
            let args = launch_args(shell);
            assert!(
                !args.iter().any(|a| a.eq_ignore_ascii_case("-ExecutionPolicy")),
                "{shell:?} must not depend on an execution-policy override"
            );
        }
    }

    #[test]
    fn the_bootstrap_wraps_the_existing_prompt_rather_than_replacing_it() {
        let bootstrap = powershell_bootstrap();
        assert!(
            bootstrap.contains("$global:CmuxInnerPrompt = $function:prompt"),
            "must capture the existing prompt"
        );
        assert!(
            bootstrap.contains("& $global:CmuxInnerPrompt"),
            "must call through to it"
        );
    }

    #[test]
    fn the_bootstrap_has_a_fallback_prompt_for_a_shell_with_none() {
        // A bare `powershell.exe -NoExit` with no profile has no `prompt` to capture. Without a
        // fallback the pane would render an empty prompt, which looks like a hang.
        assert!(powershell_bootstrap().contains("PS $($executionContext.SessionState.Path.CurrentLocation)"));
    }

    #[test]
    fn the_bootstrap_honours_the_opt_out() {
        // `CMUX_SHELL_INTEGRATION=0`, same spelling the bash and zsh integrations use.
        let bootstrap = powershell_bootstrap();
        assert!(bootstrap.contains("if ($env:CMUX_SHELL_INTEGRATION -eq '0') { return }"));
        assert_eq!(DISABLE_VAR, "CMUX_SHELL_INTEGRATION");
    }

    #[test]
    fn every_reporting_call_is_wrapped_so_a_broken_socket_cannot_break_the_shell() {
        // A shell that cannot reach cmux must still be a usable shell. An unhandled error in `prompt`
        // makes PowerShell print a stack trace before every command.
        let bootstrap = powershell_bootstrap();
        assert!(bootstrap.contains("try { _CmuxReport } catch { }"));
        assert!(bootstrap.contains("2>$null"), "stderr from the CLI must not reach the user");
    }

    #[test]
    fn the_cli_is_invoked_synchronously_not_with_start_process() {
        // ⚠️ A second bug that shipped. `Start-Process -NoNewWindow` children **inherit the parent's
        // stdout and stderr handles**, so they keep the write end of a redirected pipe open after
        // PowerShell itself exits — any caller reading that pipe to EOF hangs until the last child
        // dies. It also loses ordering.
        //
        // Synchronous invocation is the faithful choice regardless: the macOS `_cmux_send` uses
        // `nc -w 1` and **waits** for cmux's response "so ordered batches stay ordered", with
        // `_cmux_send_bg` as the explicitly-backgrounded variant.
        let bootstrap = powershell_bootstrap();
        assert!(
            !bootstrap.contains("Start-Process"),
            "Start-Process leaks the parent's stdio handles to the child"
        );
        assert!(bootstrap.contains("& $global:CmuxCli 'v1' @cmuxArgs"));
    }

    #[test]
    fn the_bootstrap_reaches_the_socket_through_the_cli() {
        // The structural Windows change: `nc -U`/`ncat`/`socat` do not exist here and none speaks
        // named pipes, so `cmux.exe` is the only writer. It is a Job Object descendant, so `cmuxOnly`
        // admits it.
        let bootstrap = powershell_bootstrap();
        assert!(bootstrap.contains("$env:CMUX_CLI_PATH"));
        assert!(
            !bootstrap.contains("nc ") && !bootstrap.contains("socat"),
            "no Unix socket tool may appear"
        );
    }

    #[test]
    fn the_bootstrap_emits_osc_7_for_cwd() {
        // OSC 7 is what a terminal consumes to track the directory without parsing the prompt.
        assert!(powershell_bootstrap().contains("]7;file://"));
    }

    #[test]
    fn v1_values_are_quoted_by_the_cli_not_by_powershell() {
        // ⚠️ Two bugs shipped here before this landed, both from quoting in PowerShell:
        //
        // 1. `-replace '\','\\'` inserts a **literal** replacement string, so one backslash
        //    became four and the v1 tokenizer decoded two.
        // 2. Even with the quoting fixed, passing a pre-quoted *line* as one argument does not
        //    survive the process boundary: PowerShell re-quotes an argument containing `"` per the C
        //    runtime rules, doubling the backslashes that precede them. `C:\WINDOWS` arrived as
        //    `C:\WINDOWS` with no PowerShell-side mistake at all.
        //
        // The fix is to not quote in PowerShell: raw values go across as **separate argv elements**
        // and `cmux.exe` quotes them with `cmux_control_v1::quote_argument`, which is tested.
        let bootstrap = powershell_bootstrap();
        assert!(
            !bootstrap.contains("_CmuxQuote"),
            "quoting must not happen on the PowerShell side"
        );
        assert!(
            bootstrap.contains("_CmuxSend @('report_pwd', $PWD.ProviderPath"),
            "the raw path must be its own argv element"
        );
        assert!(
            bootstrap.contains("@cmuxArgs"),
            "arguments must splat into argv, not concatenate into a line"
        );
    }

    #[test]
    fn the_bootstrap_passes_routing_options_unquoted() {
        // `--tab=…` must reach the server as an option. Quoting it would make it a positional.
        let bootstrap = powershell_bootstrap();
        assert!(bootstrap.contains(r#"$tab = "--tab=$($global:CmuxTab)""#));
        assert!(bootstrap.contains(r#"$panel = "--panel=$($global:CmuxPanel)""#));
    }

    #[test]
    fn the_bootstrap_uses_the_frozen_v1_command_spellings() {
        let bootstrap = powershell_bootstrap();
        for command in ["report_pwd", "report_shell_state", "report_tty"] {
            assert!(bootstrap.contains(command), "{command} missing");
        }
        // And the routing flags the server parses.
        assert!(bootstrap.contains("--tab=") && bootstrap.contains("--panel="));
    }

    #[test]
    fn cmd_gets_a_prompt_that_carries_cwd_and_nothing_else() {
        let prompt = cmd_prompt_value();
        assert!(prompt.contains("]9;9;"), "OSC 9;9 carries the cwd");
        assert!(prompt.contains("$P$G"), "the visible prompt is preserved");
        assert!(prompt.starts_with("$E"), "CMD's escape character");
    }

    #[test]
    fn cmd_never_touches_autorun() {
        // Per-user *global*: AutoRun fires for every cmd.exe the user ever opens, including outside
        // cmux. A per-session failure is always preferable to a persistent machine-wide side effect.
        let args = launch_args(Shell::Cmd);
        assert!(args.contains(&"/K".to_owned()), "scoped to this instance only");
        let all = format!("{}{}", args.join(" "), cmd_prompt_value());
        assert!(!all.to_lowercase().contains("autorun"));
        assert!(!all.to_lowercase().contains("command processor"));
    }

    #[test]
    fn the_environment_carries_the_bootstrap_only_for_powershell() {
        let ps = environment(Shell::WindowsPowerShell, r"\\.\pipe\cmux", "cmux.exe", "T", "P");
        assert!(ps.iter().any(|(k, _)| k == BOOTSTRAP_VAR));
        assert!(ps.iter().any(|(k, v)| k == SOCKET_VAR && v == r"\\.\pipe\cmux"));

        let cmd = environment(Shell::Cmd, r"\\.\pipe\cmux", "cmux.exe", "T", "P");
        assert!(!cmd.iter().any(|(k, _)| k == BOOTSTRAP_VAR));
        assert!(cmd.iter().any(|(k, _)| k == "CMUX_PROMPT"));

        // Bash uses the integration already in cmux-src, so it needs neither.
        let bash = environment(Shell::Bash, r"\\.\pipe\cmux", "cmux.exe", "T", "P");
        assert!(!bash.iter().any(|(k, _)| k == BOOTSTRAP_VAR || k == "CMUX_PROMPT"));
        assert!(bash.iter().any(|(k, _)| k == SOCKET_VAR));
    }

    #[test]
    fn every_shell_gets_its_routing_context() {
        // Without `--tab`/`--panel` a report lands on the focused surface instead of the one that
        // sent it — the focused-surface fallback acting on the wrong pane.
        for shell in [Shell::WindowsPowerShell, Shell::PowerShellCore, Shell::Cmd, Shell::Bash] {
            let env = environment(shell, "s", "c", "T", "P");
            assert!(env.iter().any(|(k, v)| k == TAB_VAR && v == "T"), "{shell:?}");
            assert!(env.iter().any(|(k, v)| k == PANEL_VAR && v == "P"), "{shell:?}");
        }
    }

    #[test]
    fn windows_powershell_is_the_preinstalled_executable() {
        // 5.1 ships on every Windows 11 machine; `pwsh` is a separate install. The default must be
        // the one that is present.
        assert_eq!(Shell::WindowsPowerShell.executable(), "powershell.exe");
        assert_eq!(Shell::PowerShellCore.executable(), "pwsh.exe");
        assert!(Shell::WindowsPowerShell.is_powershell());
        assert!(!Shell::Cmd.is_powershell());
    }
}
