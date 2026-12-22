//! The agent catalogue, and what form each integration takes on Windows.
//!
//! Read from `contracts/agents.tsv` and `contracts/agent-wrappers.tsv`, which
//! `tools/extract_contracts.py` generates from `docs/agent-hooks.md` and `Resources/bin/`. A
//! hand-copied list of 18 integrations would drift the first time upstream added one.
//!
//! ## Correction to the sprint spec
//!
//! `SPRINTS.md` §6 says "`cmux-claude-wrapper` and the other **~19 wrappers**". That is wrong, and
//! the difference matters for scoping: there are **9** wrapper scripts against **18** integrations.
//! Most agents are integrated by writing a hook *configuration file* (`cmux hooks <agent> install`),
//! not by shadowing the binary on `PATH`. Only agents whose launch must be intercepted get a wrapper.

/// One agent integration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Agent {
    /// Display name, as `docs/agent-hooks.md` spells it.
    pub name: &'static str,
    /// The variable that disables cmux's hooks for one launch.
    ///
    /// Wire contract: a user sets it and every integration must honour the same spelling.
    pub disable_var: &'static str,
    /// Whether the integration is a launch wrapper rather than a config file.
    pub has_wrapper: bool,
}

/// `contracts/agents.tsv` — the environment-overrides table.
const AGENTS_TSV: &str = include_str!("../../../contracts/agents.tsv");
/// `contracts/agent-wrappers.tsv` — the scripts in `Resources/bin/`.
const WRAPPERS_TSV: &str = include_str!("../../../contracts/agent-wrappers.tsv");

/// Every agent integration, with its opt-out variable.
pub fn agents() -> Vec<Agent> {
    AGENTS_TSV
        .lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let name = fields.next()?;
            let _override = fields.next()?;
            let disable_var = fields.next()?;
            Some(Agent {
                name,
                disable_var,
                has_wrapper: wrapper_for(name).is_some(),
            })
        })
        .collect()
}

/// Every wrapper script name.
pub fn wrappers() -> Vec<&'static str> {
    WRAPPERS_TSV
        .lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .filter_map(|line| line.split('\t').next())
        .collect()
}

/// The wrapper script for an agent, if it has one.
fn wrapper_for(agent: &str) -> Option<&'static str> {
    let lowered = agent.to_lowercase();
    let stem = lowered.split_whitespace().next().unwrap_or(&lowered);
    wrappers().into_iter().find(|w| {
        *w == stem || *w == format!("cmux-{stem}-wrapper")
    })
}

/// Agent names, for diagnostics.
pub const AGENTS: &str = AGENTS_TSV;
/// Wrapper names, for diagnostics.
pub const WRAPPERS: &str = WRAPPERS_TSV;

/// What a wrapper must become on Windows.
///
/// The macOS wrappers are **bash scripts** — all nine, confirmed by extraction. A shebang means
/// nothing to Windows: `CreateProcess` does not read it, and `PATH` lookup needs an extension from
/// `PATHEXT`.
///
/// ⚠️ **Corrected by [ADR 0007](../../../../cmux-port/DECISIONS/0007-agent-process-lifecycle.md): a
/// `.cmd` shim cannot carry these.** `cmux-claude-wrapper` is **2,483 lines of bash** doing session-id
/// injection, settings-file generation, re-exec-loop detection and `CLAUDE_CONFIG_DIR` healing. Batch
/// has no functions, no associative structures, and no safe quoting story for the argv sanitisation
/// that wrapper performs. An earlier sketch here proposed `.cmd`; that was wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrapperForm {
    /// A real executable cmux ships, reusing `cmux-control-v1`'s tested quoting.
    ///
    /// The only form that can carry the logic, and the only one `PATHEXT` resolves from PowerShell.
    Executable,
    /// The original bash script, kept for Git Bash / MSYS2 / WSL panes where a shebang works.
    ///
    /// Retained rather than replaced: the script is upstream's and stays correct there, so porting it
    /// twice would mean maintaining two implementations of 2,483 lines.
    BashScript,
}

impl WrapperForm {
    /// The file name an agent's wrapper takes in this form.
    pub fn file_name(self, agent_binary: &str) -> String {
        match self {
            // No extension: Git Bash resolves `claude` to the extensionless script.
            Self::BashScript => agent_binary.to_owned(),
            Self::Executable => format!("{agent_binary}.exe"),
        }
    }

    /// Both forms. A wrapper needs each: PowerShell will not run a shebang, and Git Bash prefers the
    /// extensionless script.
    pub const BOTH: [WrapperForm; 2] = [Self::Executable, Self::BashScript];
}

/// Whether cmux's wrapper directory must precede the real binary on `PATH`.
///
/// It must. A wrapper only intercepts a launch if it is found *first*; behind the real `claude` it
/// would never run, and the integration would silently do nothing — the worst failure shape, because
/// the agent still works and only the cmux features are missing.
pub const WRAPPER_DIR_PRECEDES_PATH: bool = true;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_matches_the_extracted_contract() {
        // Reads `contracts/agents.tsv`, so a new upstream integration appears here as a count
        // mismatch rather than a silent gap.
        let agents = agents();
        assert_eq!(agents.len(), 18, "agent integrations");
        assert_eq!(wrappers().len(), 9, "wrapper scripts");
    }

    #[test]
    fn the_sprint_spec_overcounted_wrappers() {
        // `SPRINTS.md` §6 says "~19 wrappers". There are 9 scripts against 18 integrations: most
        // agents are integrated by a hook *config file*, not by shadowing the binary.
        assert!(
            wrappers().len() < agents().len(),
            "wrappers must be fewer than integrations"
        );
        let wrapped = agents().iter().filter(|a| a.has_wrapper).count();
        assert!(wrapped < agents().len(), "not every agent has a wrapper");
    }

    #[test]
    fn every_agent_has_a_disable_variable_in_the_documented_shape() {
        // A user sets these, so the spelling is wire contract.
        for agent in agents() {
            assert!(
                agent.disable_var.starts_with("CMUX_")
                    && agent.disable_var.ends_with("_HOOKS_DISABLED"),
                "{}: {}",
                agent.name,
                agent.disable_var
            );
            assert_eq!(
                agent.disable_var.to_uppercase(),
                agent.disable_var,
                "{} must be upper-case",
                agent.name
            );
        }
    }

    #[test]
    fn disable_variables_are_unique() {
        // Two agents sharing one variable would mean disabling one silently disables the other.
        let mut seen = std::collections::BTreeSet::new();
        for agent in agents() {
            assert!(
                seen.insert(agent.disable_var),
                "duplicate disable variable: {}",
                agent.disable_var
            );
        }
    }

    #[test]
    fn the_well_known_agents_are_present() {
        let names: Vec<&str> = agents().iter().map(|a| a.name).collect();
        for expected in ["Codex", "Grok", "OpenCode", "Gemini", "Copilot"] {
            assert!(names.contains(&expected), "{expected} missing from {names:?}");
        }
    }

    #[test]
    fn every_wrapper_is_a_bash_script_upstream() {
        // All nine carry a bash shebang. That is the fact forcing the `.cmd` shim: Windows does not
        // read a shebang, and `PATH` lookup needs a `PATHEXT` extension.
        for line in WRAPPERS_TSV.lines().skip(1).filter(|l| !l.trim().is_empty()) {
            let interpreter = line.split('\t').nth(1).unwrap_or_default();
            assert!(
                interpreter.contains("bash"),
                "{line} is not a bash script; the shim story assumes it is"
            );
        }
    }

    #[test]
    fn a_wrapper_needs_both_forms_not_either() {
        // PowerShell will not run a shebang; Git Bash resolves the extensionless script. A user with
        // Git Bash installed launches agents from both shells.
        assert_eq!(WrapperForm::BOTH.len(), 2);
        assert_eq!(WrapperForm::Executable.file_name("claude"), "claude.exe");
        assert_eq!(WrapperForm::BashScript.file_name("claude"), "claude");
    }

    #[test]
    fn the_windows_wrapper_is_an_executable_not_a_batch_shim() {
        // ADR 0007. `cmux-claude-wrapper` is 2,483 lines of bash doing argv sanitisation and
        // settings-file generation; batch has no functions and no safe quoting story, so a `.cmd`
        // shim cannot carry it. An earlier sketch in this file proposed `.cmd` and was wrong.
        assert!(WrapperForm::BOTH.contains(&WrapperForm::Executable));
        assert!(
            !WrapperForm::Executable.file_name("claude").ends_with(".cmd"),
            "the shim form was retired"
        );
    }

    #[test]
    fn the_wrapper_directory_must_precede_the_real_binary() {
        // Behind the real `claude`, a wrapper never runs — and the failure is silent: the agent still
        // works, only the cmux integration is missing.
        const _: () = assert!(WRAPPER_DIR_PRECEDES_PATH);
    }

    #[test]
    fn claude_and_codex_resolve_to_their_wrappers() {
        assert_eq!(wrapper_for("Codex"), Some("cmux-codex-wrapper"));
        assert_eq!(wrapper_for("Grok"), Some("grok"));
        // An agent integrated by config file has no wrapper, and that is not an error.
        assert_eq!(wrapper_for("Gemini"), None);
    }
}
