//! When an agent may be hibernated, and which ones get picked.
//!
//! Ports the eligibility half of `Sources/App/AgentHibernationController*.swift`, whose user-facing
//! contract is written out in `docs/agent-hooks.md` §"Agent Hibernation".
//!
//! Deliberately **pure and transport-free**: no process handles, no signals, no clock of its own.
//! Hibernation kills a user's running agent, so the question "may this one be killed, right now?"
//! should be answerable without a Windows API in the room — and therefore exhaustively testable.
//! The *killing* lives elsewhere; see [ADR 0007](../../../../cmux-port/DECISIONS/0007-agent-process-lifecycle.md).

use std::time::Duration;

/// Tunables, with cmux's documented defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HibernationConfig {
    /// Whether *routine* hibernation runs at all.
    ///
    /// **Off by default**, and that is the headline of the feature's documentation: "Routine
    /// hibernation based on the live-terminal limit is opt-in and off by default." The
    /// memory-pressure path stays active regardless — see [`Trigger`].
    pub enabled: bool,
    /// Live restorable agent terminals allowed before routine hibernation considers anything.
    pub max_live_terminals: usize,
    /// How long a terminal must have been quiet to be a candidate.
    pub idle: Duration,
    /// How long output and the process fingerprint must stay unchanged after selection.
    pub confirmation: Duration,
}

impl Default for HibernationConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_live_terminals: 12,
            idle: Duration::from_secs(5),
            confirmation: Duration::from_secs(60),
        }
    }
}

/// Why hibernation is being considered.
///
/// The trigger changes **which gates apply**, not how the teardown works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// The live-terminal limit was exceeded. Honours `enabled` and the limit.
    Routine,
    /// Memory pressure. Runs "independently of the `enabled` setting and live-terminal limit", but
    /// every *other* check still applies — a visible or running agent is never killed to free RAM.
    MemoryPressure,
    /// `cmux agent hibernate <surface>`. "Skips the idle delay, the live-terminal limit and the
    /// confirmation window, and keeps every other check."
    Manual,
}

impl Trigger {
    /// Whether this trigger respects `config.enabled`.
    pub fn honours_enabled(self) -> bool {
        self == Self::Routine
    }

    /// Whether this trigger respects the live-terminal limit.
    pub fn honours_live_limit(self) -> bool {
        self == Self::Routine
    }

    /// Whether this trigger requires the idle window to have elapsed.
    pub fn honours_idle_window(self) -> bool {
        self != Self::Manual
    }

    /// Whether this trigger requires the confirmation window.
    pub fn requires_confirmation(self) -> bool {
        self != Self::Manual
    }
}

/// What the agent is doing, from its hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifecycle {
    /// Quiet. The only state that may be hibernated.
    Idle,
    /// Working.
    Running,
    /// Blocked on the user — a permission prompt or a question.
    NeedsInput,
    /// No hooks have reported, so cmux does not know.
    ///
    /// Distinct from `Idle` on purpose: an agent that never reported is **not** known to be idle,
    /// and killing it would be a guess.
    Unknown,
}

/// One candidate terminal, as the policy sees it.
#[derive(Debug, Clone)]
pub struct AgentTerminal {
    /// The surface this agent runs in.
    pub surface: String,
    /// Whether a restorable session was saved.
    pub has_restorable_session: bool,
    /// Whether the saved launch data can actually relaunch it the way it started.
    ///
    /// Separate from [`Self::has_restorable_session`] because the doc separates them: "a Claude
    /// session needs its captured launch arguments, so a `sr claude proxy` launch resumes through
    /// `sr`; a declared `agents.launchers` entry must still resolve". A session id without usable
    /// launch data cannot be resumed, so killing it loses the work.
    pub launch_data_resolves: bool,
    /// What the agent reports it is doing.
    pub lifecycle: Lifecycle,
    /// Whether the pane is on screen. **Visible terminals are never touched.**
    pub visible: bool,
    /// Time since the last output, input or lifecycle change.
    pub quiet_for: Duration,
    /// Whether a shell the agent started after launch is still alive.
    pub background_shell_alive: bool,
    /// Whether the transcript shows an unfinished `run_in_background`, Monitor, or async subagent.
    pub unfinished_background_work: bool,
    /// Whether cmux can snapshot and protect the transcript.
    ///
    /// The transcript guard exists so resume never loses work; an agent whose transcript cannot be
    /// protected is never selected.
    pub transcript_protectable: bool,
    /// Whether the user has typed something not yet sent.
    pub unsent_input: bool,
}

impl AgentTerminal {
    /// A terminal that passes every gate, for tests to perturb one field at a time.
    pub fn eligible(surface: impl Into<String>) -> Self {
        Self {
            surface: surface.into(),
            has_restorable_session: true,
            launch_data_resolves: true,
            lifecycle: Lifecycle::Idle,
            visible: false,
            quiet_for: Duration::from_secs(600),
            background_shell_alive: false,
            unfinished_background_work: false,
            transcript_protectable: true,
            unsent_input: false,
        }
    }
}

/// Why a terminal was refused.
///
/// `cmux agent hibernate` "exits non-zero and says why", so every refusal needs a reason a user can
/// read and act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Routine hibernation is switched off.
    Disabled,
    /// Under the live-terminal limit, so nothing is hibernated however idle it is.
    UnderLiveLimit,
    /// No saved session to resume from.
    NotRestorable,
    /// A session exists but its launch data cannot relaunch it.
    LaunchDataUnresolvable,
    /// Not idle.
    NotIdle,
    /// On screen.
    Visible,
    /// Has not been quiet long enough.
    NotQuietYet,
    /// Background work is still running.
    BackgroundWork,
    /// The transcript cannot be protected, so resume could lose work.
    TranscriptUnprotectable,
    /// The user has typed something that has not been sent.
    UnsentInput,
}

impl Refusal {
    /// A one-line explanation for the CLI.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Disabled => "routine hibernation is disabled",
            Self::UnderLiveLimit => "under the live-terminal limit",
            Self::NotRestorable => "no saved session to resume from",
            Self::LaunchDataUnresolvable => "the saved launch command no longer resolves",
            Self::NotIdle => "the agent is not idle",
            Self::Visible => "the terminal is on screen",
            Self::NotQuietYet => "the terminal has not been idle long enough",
            Self::BackgroundWork => "the agent still has background work running",
            Self::TranscriptUnprotectable => "the transcript cannot be protected",
            Self::UnsentInput => "the terminal has unsent input",
        }
    }
}

/// Whether one terminal may be hibernated under `trigger`.
///
/// Gates are checked **cheapest-and-most-global first** so the reason a user sees is the most
/// explanatory one: being told "routine hibernation is disabled" beats "not idle" when both hold.
pub fn may_hibernate(
    terminal: &AgentTerminal,
    config: &HibernationConfig,
    trigger: Trigger,
    live_restorable_count: usize,
) -> Result<(), Refusal> {
    if trigger.honours_enabled() && !config.enabled {
        return Err(Refusal::Disabled);
    }
    if trigger.honours_live_limit() && live_restorable_count <= config.max_live_terminals {
        // "The live-terminal limit is the first gate. Under the limit, nothing hibernates no matter
        // how long it sits idle."
        return Err(Refusal::UnderLiveLimit);
    }
    // Everything below is a per-terminal safety check and applies to **every** trigger, including
    // manual and memory pressure.
    if !terminal.has_restorable_session {
        return Err(Refusal::NotRestorable);
    }
    if !terminal.launch_data_resolves {
        return Err(Refusal::LaunchDataUnresolvable);
    }
    if terminal.visible {
        return Err(Refusal::Visible);
    }
    if terminal.lifecycle != Lifecycle::Idle {
        return Err(Refusal::NotIdle);
    }
    if terminal.unsent_input {
        return Err(Refusal::UnsentInput);
    }
    if terminal.background_shell_alive || terminal.unfinished_background_work {
        return Err(Refusal::BackgroundWork);
    }
    if !terminal.transcript_protectable {
        return Err(Refusal::TranscriptUnprotectable);
    }
    if trigger.honours_idle_window() && terminal.quiet_for < config.idle {
        return Err(Refusal::NotQuietYet);
    }
    Ok(())
}

/// Pick which terminals to hibernate, oldest-idle first.
///
/// Routine hibernation frees "only the oldest-idle background terminals, just enough to get back
/// under the limit" — so this returns **at most** `live - limit` surfaces, never everything eligible.
/// Memory pressure considers every eligible agent, with no such cap.
pub fn select(
    terminals: &[AgentTerminal],
    config: &HibernationConfig,
    trigger: Trigger,
) -> Vec<String> {
    let live = terminals
        .iter()
        .filter(|t| t.has_restorable_session)
        .count();
    let mut eligible: Vec<&AgentTerminal> = terminals
        .iter()
        .filter(|t| may_hibernate(t, config, trigger, live).is_ok())
        .collect();
    // Oldest idle first; ties broken by surface so the choice is deterministic rather than
    // dependent on iteration order.
    eligible.sort_by(|a, b| {
        b.quiet_for
            .cmp(&a.quiet_for)
            .then_with(|| a.surface.cmp(&b.surface))
    });
    if trigger.honours_live_limit() {
        let excess = live.saturating_sub(config.max_live_terminals);
        eligible.truncate(excess);
    }
    eligible.into_iter().map(|t| t.surface.clone()).collect()
}

/// A fingerprint sampled before the confirmation window and compared after it.
///
/// "It samples the last lines of output and a fingerprint of the process, and waits a short
/// confirmation window during which the output and process must stay unchanged. Any new output,
/// input, lifecycle change, or PID change cancels the pending hibernation."
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    /// The tail of the terminal's output.
    pub output_tail: String,
    /// The agent's process id.
    pub pid: Option<u32>,
    /// The reported lifecycle.
    pub lifecycle: Lifecycle,
    /// A monotonically increasing count of input the user has sent.
    pub input_sequence: u64,
}

/// Whether a pending hibernation survives its confirmation window.
///
/// Any difference cancels. This is why a small `idleSeconds` is safe: "a freshly idle agent that
/// resumes work on its own is never killed mid-task."
pub fn confirmation_holds(before: &Fingerprint, after: &Fingerprint) -> bool {
    before == after
}

/// How long a woken agent has to report in before cmux declares the resume failed.
///
/// "If the resume command exits before either happens, or neither happens within 90 seconds, the
/// terminal shows a banner saying the agent didn't resume."
pub const WAKE_DEADLINE: Duration = Duration::from_secs(90);

/// What counts as a successful wake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeOutcome {
    /// The agent's own hooks reported in for that terminal.
    HooksReported,
    /// A live process of that agent was found running in it — covers agents without hooks.
    ProcessObserved,
    /// The resume command exited before either happened.
    ResumeExited,
    /// Neither happened within [`WAKE_DEADLINE`].
    TimedOut,
}

impl WakeOutcome {
    /// Whether the agent came back.
    pub fn succeeded(self) -> bool {
        matches!(self, Self::HooksReported | Self::ProcessObserved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn over_limit() -> (HibernationConfig, usize) {
        (
            HibernationConfig {
                enabled: true,
                ..Default::default()
            },
            13,
        )
    }

    #[test]
    fn routine_hibernation_is_off_by_default() {
        // The headline of the feature's documentation. A port that defaulted this on would start
        // killing users' agents without being asked.
        let config = HibernationConfig::default();
        assert!(!config.enabled);
        assert_eq!(config.max_live_terminals, 12);
        assert_eq!(config.idle, Duration::from_secs(5));
        assert_eq!(config.confirmation, Duration::from_secs(60));
    }

    #[test]
    fn routine_hibernation_refuses_while_disabled() {
        let terminal = AgentTerminal::eligible("surface:1");
        assert_eq!(
            may_hibernate(&terminal, &HibernationConfig::default(), Trigger::Routine, 99),
            Err(Refusal::Disabled)
        );
    }

    #[test]
    fn memory_pressure_runs_even_when_routine_is_disabled() {
        // "A separate safety path remains active under memory pressure, even when routine
        // hibernation is off."
        let terminal = AgentTerminal::eligible("surface:1");
        assert_eq!(
            may_hibernate(
                &terminal,
                &HibernationConfig::default(),
                Trigger::MemoryPressure,
                1
            ),
            Ok(())
        );
    }

    #[test]
    fn the_live_limit_is_the_first_gate_for_routine() {
        // "Under the limit, nothing hibernates no matter how long it sits idle."
        let (config, _) = over_limit();
        let terminal = AgentTerminal::eligible("surface:1");
        assert_eq!(
            may_hibernate(&terminal, &config, Trigger::Routine, 12),
            Err(Refusal::UnderLiveLimit)
        );
        assert_eq!(may_hibernate(&terminal, &config, Trigger::Routine, 13), Ok(()));
    }

    #[test]
    fn memory_pressure_ignores_the_live_limit_but_nothing_else() {
        let config = HibernationConfig::default();
        assert_eq!(
            may_hibernate(&AgentTerminal::eligible("s"), &config, Trigger::MemoryPressure, 1),
            Ok(())
        );
        // Every other safety check still applies — a visible agent is never killed to free RAM.
        let visible = AgentTerminal {
            visible: true,
            ..AgentTerminal::eligible("s")
        };
        assert_eq!(
            may_hibernate(&visible, &config, Trigger::MemoryPressure, 1),
            Err(Refusal::Visible)
        );
    }

    #[test]
    fn a_visible_terminal_is_never_touched_by_any_trigger() {
        // The single most user-visible invariant: killing the agent someone is watching.
        let visible = AgentTerminal {
            visible: true,
            ..AgentTerminal::eligible("s")
        };
        let config = HibernationConfig {
            enabled: true,
            ..Default::default()
        };
        for trigger in [Trigger::Routine, Trigger::MemoryPressure, Trigger::Manual] {
            assert_eq!(
                may_hibernate(&visible, &config, trigger, 99),
                Err(Refusal::Visible),
                "{trigger:?}"
            );
        }
    }

    #[test]
    fn a_running_or_waiting_agent_is_never_hibernated() {
        let config = HibernationConfig {
            enabled: true,
            ..Default::default()
        };
        for lifecycle in [Lifecycle::Running, Lifecycle::NeedsInput, Lifecycle::Unknown] {
            let terminal = AgentTerminal {
                lifecycle,
                ..AgentTerminal::eligible("s")
            };
            assert_eq!(
                may_hibernate(&terminal, &config, Trigger::Routine, 99),
                Err(Refusal::NotIdle),
                "{lifecycle:?}"
            );
        }
    }

    #[test]
    fn unknown_lifecycle_is_not_treated_as_idle() {
        // An agent that never reported is not *known* to be idle. Treating `Unknown` as idle would
        // make every hookless agent a hibernation candidate on a timer.
        let terminal = AgentTerminal {
            lifecycle: Lifecycle::Unknown,
            ..AgentTerminal::eligible("s")
        };
        assert!(may_hibernate(
            &terminal,
            &HibernationConfig {
                enabled: true,
                ..Default::default()
            },
            Trigger::Manual,
            1
        )
        .is_err());
    }

    #[test]
    fn a_session_without_usable_launch_data_is_refused_distinctly() {
        // "A Claude session needs its captured launch arguments." A session id you cannot relaunch is
        // worse than no session: killing it silently loses the work.
        let terminal = AgentTerminal {
            launch_data_resolves: false,
            ..AgentTerminal::eligible("s")
        };
        assert_eq!(
            may_hibernate(&terminal, &HibernationConfig::default(), Trigger::Manual, 1),
            Err(Refusal::LaunchDataUnresolvable)
        );
        // And distinct from having no session at all, so the message is actionable.
        let none = AgentTerminal {
            has_restorable_session: false,
            ..AgentTerminal::eligible("s")
        };
        assert_eq!(
            may_hibernate(&none, &HibernationConfig::default(), Trigger::Manual, 1),
            Err(Refusal::NotRestorable)
        );
    }

    #[test]
    fn background_work_blocks_hibernation_from_either_source() {
        let config = HibernationConfig::default();
        let shell = AgentTerminal {
            background_shell_alive: true,
            ..AgentTerminal::eligible("s")
        };
        let transcript = AgentTerminal {
            unfinished_background_work: true,
            ..AgentTerminal::eligible("s")
        };
        assert_eq!(
            may_hibernate(&shell, &config, Trigger::Manual, 1),
            Err(Refusal::BackgroundWork)
        );
        assert_eq!(
            may_hibernate(&transcript, &config, Trigger::Manual, 1),
            Err(Refusal::BackgroundWork)
        );
    }

    #[test]
    fn an_unprotectable_transcript_blocks_hibernation() {
        // The transcript guard is why resume never loses work. Without it, hibernation is data loss.
        let terminal = AgentTerminal {
            transcript_protectable: false,
            ..AgentTerminal::eligible("s")
        };
        assert_eq!(
            may_hibernate(&terminal, &HibernationConfig::default(), Trigger::Manual, 1),
            Err(Refusal::TranscriptUnprotectable)
        );
    }

    #[test]
    fn unsent_input_blocks_hibernation() {
        let terminal = AgentTerminal {
            unsent_input: true,
            ..AgentTerminal::eligible("s")
        };
        assert_eq!(
            may_hibernate(&terminal, &HibernationConfig::default(), Trigger::Manual, 1),
            Err(Refusal::UnsentInput)
        );
    }

    #[test]
    fn manual_hibernation_skips_the_idle_window_but_keeps_every_other_check() {
        // "Skips the idle delay, the live-terminal limit and the confirmation window, and keeps
        // every other check."
        let fresh = AgentTerminal {
            quiet_for: Duration::ZERO,
            ..AgentTerminal::eligible("s")
        };
        let config = HibernationConfig::default();
        assert_eq!(may_hibernate(&fresh, &config, Trigger::Manual, 1), Ok(()));
        // Routine would refuse the same terminal.
        let routine = HibernationConfig {
            enabled: true,
            ..Default::default()
        };
        assert_eq!(
            may_hibernate(&fresh, &routine, Trigger::Routine, 99),
            Err(Refusal::NotQuietYet)
        );
        assert!(!Trigger::Manual.requires_confirmation());
    }

    #[test]
    fn routine_frees_only_enough_to_get_back_under_the_limit() {
        // "cmux frees only the oldest-idle background terminals, just enough to get back under the
        // limit." Hibernating everything eligible would kill far more than needed.
        let config = HibernationConfig {
            enabled: true,
            max_live_terminals: 2,
            ..Default::default()
        };
        let terminals: Vec<AgentTerminal> = (0..5)
            .map(|i| AgentTerminal {
                quiet_for: Duration::from_secs(100 + i * 10),
                ..AgentTerminal::eligible(format!("surface:{i}"))
            })
            .collect();
        let picked = select(&terminals, &config, Trigger::Routine);
        assert_eq!(picked.len(), 3, "5 live, limit 2 → free exactly 3");
    }

    #[test]
    fn routine_picks_the_oldest_idle_first() {
        let config = HibernationConfig {
            enabled: true,
            max_live_terminals: 2,
            ..Default::default()
        };
        let terminals = vec![
            AgentTerminal {
                quiet_for: Duration::from_secs(10),
                ..AgentTerminal::eligible("recent")
            },
            AgentTerminal {
                quiet_for: Duration::from_secs(900),
                ..AgentTerminal::eligible("oldest")
            },
            AgentTerminal {
                quiet_for: Duration::from_secs(100),
                ..AgentTerminal::eligible("middle")
            },
        ];
        assert_eq!(select(&terminals, &config, Trigger::Routine), vec!["oldest"]);
    }

    #[test]
    fn selection_is_deterministic_when_idle_times_tie() {
        // Otherwise which agent dies depends on map iteration order, and a bug report would be
        // impossible to reproduce.
        let config = HibernationConfig {
            enabled: true,
            max_live_terminals: 1,
            ..Default::default()
        };
        let terminals = vec![
            AgentTerminal::eligible("surface:9"),
            AgentTerminal::eligible("surface:2"),
            AgentTerminal::eligible("surface:5"),
        ];
        let first = select(&terminals, &config, Trigger::Routine);
        for _ in 0..5 {
            assert_eq!(select(&terminals, &config, Trigger::Routine), first);
        }
        // 3 live against a limit of 1 frees 2, and the two chosen are the lowest surfaces.
        assert_eq!(
            first,
            vec!["surface:2", "surface:5"],
            "lowest surfaces break the tie, in order"
        );
    }

    #[test]
    fn memory_pressure_considers_every_eligible_agent() {
        // "Each pass considers every eligible background agent; the live-terminal limit does not
        // apply."
        let terminals: Vec<AgentTerminal> = (0..5)
            .map(|i| AgentTerminal::eligible(format!("surface:{i}")))
            .collect();
        let picked = select(&terminals, &HibernationConfig::default(), Trigger::MemoryPressure);
        assert_eq!(picked.len(), 5);
    }

    #[test]
    fn ineligible_terminals_are_never_selected_even_under_pressure() {
        let terminals = vec![
            AgentTerminal {
                visible: true,
                ..AgentTerminal::eligible("visible")
            },
            AgentTerminal {
                lifecycle: Lifecycle::Running,
                ..AgentTerminal::eligible("running")
            },
            AgentTerminal::eligible("idle"),
        ];
        assert_eq!(
            select(&terminals, &HibernationConfig::default(), Trigger::MemoryPressure),
            vec!["idle"]
        );
    }

    #[test]
    fn any_change_cancels_the_confirmation_window() {
        // "Any new output, input, lifecycle change, or PID change cancels the pending hibernation."
        let before = Fingerprint {
            output_tail: "$ ".to_owned(),
            pid: Some(1234),
            lifecycle: Lifecycle::Idle,
            input_sequence: 7,
        };
        assert!(confirmation_holds(&before, &before.clone()));

        for after in [
            Fingerprint {
                output_tail: "$ new output".to_owned(),
                ..before.clone()
            },
            Fingerprint {
                pid: Some(5678),
                ..before.clone()
            },
            Fingerprint {
                lifecycle: Lifecycle::Running,
                ..before.clone()
            },
            Fingerprint {
                input_sequence: 8,
                ..before.clone()
            },
        ] {
            assert!(
                !confirmation_holds(&before, &after),
                "a change must cancel: {after:?}"
            );
        }
    }

    #[test]
    fn a_vanished_process_cancels_the_confirmation_window() {
        // The agent exiting on its own between selection and teardown is a PID change too.
        let before = Fingerprint {
            output_tail: String::new(),
            pid: Some(1234),
            lifecycle: Lifecycle::Idle,
            input_sequence: 0,
        };
        let after = Fingerprint {
            pid: None,
            ..before.clone()
        };
        assert!(!confirmation_holds(&before, &after));
    }

    #[test]
    fn the_wake_deadline_is_ninety_seconds() {
        assert_eq!(WAKE_DEADLINE, Duration::from_secs(90));
    }

    #[test]
    fn a_wake_succeeds_on_hooks_or_on_an_observed_process() {
        // The second path "covers agents without hooks" — cmux looks every few seconds. Requiring
        // hooks alone would mark every hookless agent as failed to resume.
        assert!(WakeOutcome::HooksReported.succeeded());
        assert!(WakeOutcome::ProcessObserved.succeeded());
        assert!(!WakeOutcome::ResumeExited.succeeded());
        assert!(!WakeOutcome::TimedOut.succeeded());
    }

    #[test]
    fn every_refusal_has_a_reason_a_user_can_act_on() {
        // `cmux agent hibernate` "exits non-zero and says why".
        for refusal in [
            Refusal::Disabled,
            Refusal::UnderLiveLimit,
            Refusal::NotRestorable,
            Refusal::LaunchDataUnresolvable,
            Refusal::NotIdle,
            Refusal::Visible,
            Refusal::NotQuietYet,
            Refusal::BackgroundWork,
            Refusal::TranscriptUnprotectable,
            Refusal::UnsentInput,
        ] {
            let reason = refusal.reason();
            assert!(!reason.is_empty() && reason.len() > 10, "{refusal:?}");
            assert!(
                reason.chars().next().is_some_and(char::is_lowercase),
                "{refusal:?} reads as a clause, not a sentence"
            );
        }
    }

    #[test]
    fn the_most_explanatory_refusal_wins_when_several_apply() {
        // A user told "not idle" when routine hibernation is switched off entirely would go looking
        // in the wrong place.
        let busy_and_visible = AgentTerminal {
            visible: true,
            lifecycle: Lifecycle::Running,
            ..AgentTerminal::eligible("s")
        };
        assert_eq!(
            may_hibernate(
                &busy_and_visible,
                &HibernationConfig::default(),
                Trigger::Routine,
                99
            ),
            Err(Refusal::Disabled)
        );
    }
}
