//! The launch-argument sanitizer — ports `AgentLaunchSanitizer` and `AgentLaunchPositionalScanning`.
//!
//! # What this is for, and why it is security-relevant
//!
//! When cmux hibernates an agent or restores a workspace it replays the agent's original launch
//! command. The captured `argv` cannot be replayed verbatim: `docs/agent-hooks.md` states the rule as
//! *"preserves model, sandbox, config, and cwd-related flags; drops prompts, credentials, old session
//! selectors, and noninteractive commands so relaunch resumes the session instead of starting a new
//! task or leaking secrets."*
//!
//! Three distinct failure modes, all of which this code exists to prevent:
//!
//! 1. **Leaking a secret.** An `--api-key sk-…` in captured argv must not be written into a
//!    session-store file on disk, nor echoed into a PTY on resume.
//! 2. **Re-running a task.** A prompt positional replayed on resume makes the agent redo the work
//!    instead of continuing the conversation.
//! 3. **Resuming the wrong session.** A stale `--resume <old-id>` would override the id cmux means to
//!    restore.
//!
//! # The scanning rules
//!
//! The hard part is deciding whether the token after an option is *that option's value* or *the
//! user's prompt*. Guessing wrong in one direction replays a prompt; in the other, it silently drops
//! a flag the user set. The Swift engine resolves this with explicit width tables plus two bounded
//! heuristics, both ported exactly:
//!
//! - [`looks_like_optional_value`] — a bare word is only a value when it is bounded: it is the last
//!   token, or contains a comma (a list), or is followed by another option.
//! - [`Policy::boolean_options`] — flags *known* to take no value, so the unknown-option heuristic can
//!   never promote a following prompt to a value.
//!
//! The deliberate trade-off, stated in the Swift source and inherited here: a single-word prompt
//! sandwiched between an unknown boolean flag and another flag can be mistaken for that flag's value.

/// Options whose value names a working directory, in split (`--cwd dir`) or `=` form.
pub const WORKING_DIRECTORY_VALUE_OPTIONS: [&str; 6] =
    ["--cd", "-C", "--cwd", "--work-dir", "--workspace", "-w"];

/// Runtime/interpreter flags that may appear in captured argv but are not portable session options.
///
/// Mapped to their token width, including the option token itself.
pub const RUNTIME_ONLY_OPTIONS: [(&str, usize); 1] = [("--use-system-ca", 1)];

/// How one agent's argv is scanned.
///
/// Defaults are the conservative choice everywhere: unknown options are one token wide, positionals
/// are dropped, and nothing is preserved that was not named.
#[derive(Debug, Clone, Default)]
pub struct Policy {
    /// Options that consume exactly one following value.
    pub value_options: Vec<&'static str>,
    /// Options that may or may not consume a value — resolved by heuristic.
    pub optional_value_options: Vec<&'static str>,
    /// For an optional-value option, the exact set of values it accepts. Anything else is not its
    /// value. More precise than the heuristic, so it is checked first.
    pub optional_value_choices: Vec<(&'static str, &'static [&'static str])>,
    /// Optional-value options that accept a path-shaped value even when it contains whitespace.
    pub greedy_optional_value_options: Vec<&'static str>,
    /// Flags known to never consume a value. Exactly one token wide.
    ///
    /// Load-bearing: without this, the unknown-option heuristic could promote a following prompt into
    /// the flag's "value" and replay it on resume.
    pub boolean_options: Vec<&'static str>,
    /// Options that consume every following non-option token.
    pub variadic_options: Vec<&'static str>,
    /// Subcommands that make the whole launch non-restorable — a non-interactive `exec`, for example.
    pub non_restorable_commands: Vec<&'static str>,
    /// Options to drop, with their values.
    pub dropped_options: Vec<&'static str>,
    /// Any option starting with one of these is dropped, one token wide.
    pub dropped_option_prefixes: Vec<&'static str>,
    /// Options whose presence makes the launch non-restorable rather than merely trimmed.
    pub reject_options: Vec<&'static str>,
    /// Options after which the remainder is a prompt payload, not options.
    ///
    /// ⚠️ Only `claude-teams` uses these, and its post-boundary *recovery* scan is not ported — see
    /// [`preserve_options`].
    pub prompt_boundary_options: Vec<&'static str>,
    /// A subcommand that is followed by a session id, both of which are dropped.
    pub resume_subcommand: Option<&'static str>,
    /// Keep the first positional (an agent that takes a file or target rather than a prompt).
    pub preserve_first_positional: bool,
    /// Keep every positional.
    pub preserve_positionals: bool,
    /// Keep scanning for options *after* positionals.
    ///
    /// Only direct Claude launches set this: the Claude CLI honours options that follow a prompt, so
    /// `claude "do x" --dangerously-skip-permissions` really does enable bypass mode.
    pub scans_options_past_positionals: bool,
}

impl Policy {
    fn optional_choices(&self, option: &str) -> Option<&'static [&'static str]> {
        self.optional_value_choices
            .iter()
            .find(|(name, _)| *name == option)
            .map(|(_, choices)| *choices)
    }
}

/// Whether a bare token is bounded enough to be an optional option's value.
///
/// Not empty, not option-shaped, no whitespace — and then bounded: the last token, a comma list, or
/// followed by another option. An unbounded trailing word stays a prompt.
pub fn looks_like_optional_value(value: &str, following: Option<&str>) -> bool {
    if value.is_empty() || value.starts_with('-') || value.contains(char::is_whitespace) {
        return false;
    }
    match following {
        None => true,
        Some(next) => value.contains(',') || next.starts_with('-'),
    }
}

/// The looser test used by greedy optional-value options.
///
/// Accepts any whitespace-free token, and additionally a path-shaped one *with* whitespace — a
/// directory called `My Projects` is a plausible value where a sentence is not.
pub fn looks_like_greedy_optional_value(value: &str) -> bool {
    if value.is_empty() || value.starts_with('-') {
        return false;
    }
    if !value.contains(char::is_whitespace) {
        return true;
    }
    value.starts_with('/')
        || value.starts_with("~/")
        || value.starts_with("./")
        || value.starts_with("../")
}

fn runtime_only_width(arg: &str) -> Option<usize> {
    RUNTIME_ONLY_OPTIONS
        .iter()
        .find(|(name, _)| *name == arg)
        .map(|(_, width)| *width)
}

/// Whether `arg` is in `dropped`, matching `--opt=value` against `--opt`.
pub fn should_drop_option(arg: &str, dropped: &[&str]) -> bool {
    if dropped.contains(&arg) {
        return true;
    }
    match arg.split_once('=') {
        Some((name, _)) => dropped.contains(&name),
        None => false,
    }
}

fn variadic_value_can_continue(value: &str, policy: &Policy) -> bool {
    if !policy.scans_options_past_positionals {
        return true;
    }
    looks_like_greedy_optional_value(value)
}

/// How many tokens, starting at `index`, belong to this option.
pub fn option_width(args: &[String], index: usize, policy: &Policy) -> usize {
    let arg = args[index].as_str();
    // `--opt=value` is self-contained.
    if arg.contains('=') {
        return 1;
    }
    if policy.boolean_options.contains(&arg) {
        return 1;
    }
    if policy.optional_value_options.contains(&arg) {
        let Some(value) = args.get(index + 1) else { return 1 };
        // An explicit choice list beats the heuristic.
        if let Some(choices) = policy.optional_choices(arg) {
            return if choices.contains(&value.as_str()) { 2 } else { 1 };
        }
        if policy.greedy_optional_value_options.contains(&arg)
            && looks_like_greedy_optional_value(value)
        {
            return 2;
        }
        let following = args.get(index + 2).map(String::as_str);
        if looks_like_optional_value(value, following) {
            return 2;
        }
        return 1;
    }
    if !policy.value_options.contains(&arg) {
        return unknown_option_width(args, index, policy);
    }
    if index + 1 >= args.len() {
        return 1;
    }
    if policy.variadic_options.contains(&arg) {
        let mut end = index + 1;
        while end < args.len()
            && !args[end].starts_with('-')
            && variadic_value_can_continue(&args[end], policy)
        {
            end += 1;
        }
        return (end - index).max(1);
    }
    2
}

/// How wide an option nobody declared should be assumed to be.
///
/// Defaults to 1 — assuming an unknown flag takes no value is the safe direction, because the cost of
/// being wrong is dropping a flag rather than replaying a prompt. Only direct Claude launches infer a
/// value, and only when it is bounded by a comma list or another option.
pub fn unknown_option_width(args: &[String], index: usize, policy: &Policy) -> usize {
    if !policy.scans_options_past_positionals || !policy.prompt_boundary_options.is_empty() {
        return 1;
    }
    let Some(value) = args.get(index + 1) else { return 1 };
    let following = args.get(index + 2).map(String::as_str);
    let bounded = value.contains(',') || following.is_some_and(|next| next.starts_with('-'));
    if value.is_empty()
        || value.starts_with('-')
        || value.contains(char::is_whitespace)
        || !bounded
    {
        return 1;
    }
    2
}

/// Mutable scan state carried across positionals.
#[derive(Default)]
struct PositionalScan {
    consumed_first: bool,
    saw_positional: bool,
    saw_option_before_positional: bool,
    skipping_resume_positionals: bool,
}

/// Handle one non-option token.
///
/// Returns `None` when the launch is not restorable at all. When it returns `Some` without advancing
/// `index`, the caller stops scanning — that is how "the rest is a prompt" is expressed.
fn consume_positional(
    arg: &str,
    policy: &Policy,
    index: &mut usize,
    result: &mut Vec<String>,
    scan: &mut PositionalScan,
) -> Option<()> {
    if policy.scans_options_past_positionals {
        // Claude Teams keeps the older boundary so a flag-shaped prompt payload is not promoted.
        if !policy.prompt_boundary_options.is_empty() && scan.saw_option_before_positional {
            return Some(());
        }
        if !scan.saw_positional && policy.non_restorable_commands.contains(&arg) {
            return None;
        }
        scan.saw_positional = true;
        *index += 1;
        return Some(());
    }
    if policy.preserve_positionals {
        result.push(arg.to_owned());
        *index += 1;
        return Some(());
    }
    if policy.resume_subcommand == Some(arg) {
        // Drop `resume` and, next iteration, the session id after it.
        scan.skipping_resume_positionals = true;
        *index += 1;
        return Some(());
    }
    if scan.skipping_resume_positionals {
        scan.skipping_resume_positionals = false;
        *index += 1;
        return Some(());
    }
    if policy.non_restorable_commands.contains(&arg) {
        return None;
    }
    if policy.preserve_first_positional && !scan.consumed_first {
        result.push(arg.to_owned());
        scan.consumed_first = true;
        *index += 1;
        return Some(());
    }
    Some(())
}

/// Scan `args` under `policy`, keeping the restorable options.
///
/// `None` means the launch form cannot be replayed at all and the caller must not try.
///
/// ⚠️ **Not ported: `claude-teams` post-boundary recovery.** When a policy declares
/// [`Policy::prompt_boundary_options`], the Swift engine scans *past* the prompt payload to recover
/// trailing options (`AgentLaunchPromptBoundaryOptions.swift`). Here, a prompt-boundary option ends
/// the scan instead. That is strictly more conservative — it drops options it could have kept, rather
/// than promoting prompt text to an option — and it only affects `claude-teams`, whose policy is not
/// yet encoded. Recorded in PARITY.
pub fn preserve_options(args: &[String], policy: &Policy) -> Option<Vec<String>> {
    let mut result = Vec::new();
    let mut index = 0;
    let mut scan = PositionalScan::default();

    while index < args.len() {
        let arg = args[index].clone();
        // Everything after `--` is the agent's own payload, never replayable options.
        if arg == "--" {
            break;
        }

        if !arg.starts_with('-') || arg == "-" {
            let before = index;
            consume_positional(&arg, policy, &mut index, &mut result, &mut scan)?;
            if index > before {
                continue;
            }
            break;
        }
        scan.saw_option_before_positional = true;

        // A rejected option poisons the whole launch — no partial replay.
        if should_drop_option(&arg, &policy.reject_options) {
            return None;
        }

        if policy.dropped_option_prefixes.iter().any(|p| arg.starts_with(p)) {
            index += 1;
            continue;
        }

        let runtime_width = runtime_only_width(&arg);
        let width = runtime_width.unwrap_or_else(|| option_width(args, index, policy));
        if runtime_width.is_some() || should_drop_option(&arg, &policy.dropped_options) {
            index += width;
            continue;
        }

        // A prompt-boundary option ends the scan. See the warning above.
        if policy.prompt_boundary_options.contains(&arg.as_str()) {
            break;
        }

        let end = (index + width).min(args.len());
        result.extend_from_slice(&args[index..end]);
        index += width;
    }

    Some(result)
}

/// The conservative policy used for an agent with no encoded policy of its own.
///
/// Drops every positional and assumes unknown options take no value. Unknown flags are **kept**, one
/// token wide: discarding them would silently lose settings the user chose, and keeping them cannot
/// leak a prompt because the following token is never absorbed as a value.
pub fn default_policy() -> Policy {
    Policy {
        value_options: WORKING_DIRECTORY_VALUE_OPTIONS.to_vec(),
        ..Policy::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    fn kept(args: &[&str], policy: &Policy) -> Option<Vec<String>> {
        preserve_options(&argv(args), policy)
    }

    // ---- the three failure modes this file exists to prevent ----------------------------------

    #[test]
    fn a_credential_option_is_dropped_with_its_value() {
        let policy = Policy {
            value_options: vec!["--model", "--api-key"],
            dropped_options: vec!["--api-key"],
            ..Policy::default()
        };
        assert_eq!(
            kept(&["--api-key", "sk-secret", "--model", "opus"], &policy),
            Some(argv(&["--model", "opus"])),
            "a secret must never reach the session store or the PTY"
        );
    }

    #[test]
    fn a_credential_in_equals_form_is_also_dropped() {
        let policy = Policy { dropped_options: vec!["--api-key"], ..Policy::default() };
        assert_eq!(kept(&["--api-key=sk-secret"], &policy), Some(vec![]));
    }

    #[test]
    fn a_prompt_positional_is_dropped_so_resume_does_not_redo_the_task() {
        let policy = Policy { value_options: vec!["--model"], ..Policy::default() };
        assert_eq!(
            kept(&["--model", "opus", "write me a web server"], &policy),
            Some(argv(&["--model", "opus"]))
        );
    }

    #[test]
    fn an_old_session_selector_is_dropped_with_its_id() {
        let policy = Policy {
            value_options: vec!["--resume", "--model"],
            dropped_options: vec!["--resume"],
            ..Policy::default()
        };
        assert_eq!(
            kept(&["--resume", "old-session-id", "--model", "opus"], &policy),
            Some(argv(&["--model", "opus"])),
            "cmux supplies the session id; a stale one would resume the wrong conversation"
        );
    }

    #[test]
    fn a_resume_subcommand_drops_both_itself_and_the_id_after_it() {
        let policy = Policy { resume_subcommand: Some("resume"), ..Policy::default() };
        assert_eq!(kept(&["resume", "old-id"], &policy), Some(vec![]));
    }

    #[test]
    fn a_noninteractive_command_makes_the_launch_unrestorable() {
        // Replaying `exec` would run a one-shot task rather than resume a session.
        let policy = Policy { non_restorable_commands: vec!["exec"], ..Policy::default() };
        assert_eq!(kept(&["exec", "--model", "opus"], &policy), None);
    }

    #[test]
    fn a_rejected_option_makes_the_launch_unrestorable() {
        let policy = Policy {
            value_options: vec!["--model"],
            reject_options: vec!["--print"],
            ..Policy::default()
        };
        assert_eq!(kept(&["--model", "opus", "--print"], &policy), None, "no partial replay");
    }

    #[test]
    fn a_rejected_option_after_a_positional_is_never_reached() {
        // An honest consequence of stopping at the first positional: `--print` here is part of the
        // prompt, not an option, so it cannot poison the launch. Matches the Swift loop, which also
        // breaks before seeing it.
        let policy = Policy { reject_options: vec!["--print"], ..Policy::default() };
        assert_eq!(kept(&["a prompt", "--print"], &policy), Some(vec![]));
    }

    // ---- the boundary rules -------------------------------------------------------------------

    #[test]
    fn a_double_dash_ends_the_scan() {
        let policy = Policy { value_options: vec!["--model"], ..Policy::default() };
        assert_eq!(
            kept(&["--model", "opus", "--", "--not-an-option"], &policy),
            Some(argv(&["--model", "opus"]))
        );
    }

    #[test]
    fn a_bare_dash_is_a_positional_not_an_option() {
        // `-` is stdin by convention, never a flag.
        let policy = Policy::default();
        assert_eq!(kept(&["-", "--model"], &policy), Some(vec![]));
    }

    #[test]
    fn scanning_stops_at_the_first_positional_by_default() {
        // Anything after a prompt is part of the prompt for every agent except direct Claude.
        let policy = Policy { value_options: vec!["--model"], ..Policy::default() };
        assert_eq!(
            kept(&["prompt text", "--model", "opus"], &policy),
            Some(vec![]),
            "an option after a prompt is part of the prompt"
        );
    }

    #[test]
    fn direct_claude_keeps_scanning_past_a_positional() {
        // `claude "do x" --dangerously-skip-permissions` really does enable bypass mode, so the
        // option must survive the capture.
        let policy = Policy {
            boolean_options: vec!["--dangerously-skip-permissions"],
            scans_options_past_positionals: true,
            ..Policy::default()
        };
        assert_eq!(
            kept(&["do x", "--dangerously-skip-permissions"], &policy),
            Some(argv(&["--dangerously-skip-permissions"]))
        );
    }

    #[test]
    fn a_positional_is_never_replayed_even_when_scanning_past_it() {
        let policy = Policy { scans_options_past_positionals: true, ..Policy::default() };
        assert_eq!(kept(&["write me a web server"], &policy), Some(vec![]));
    }

    // ---- option widths ------------------------------------------------------------------------

    #[test]
    fn an_equals_form_option_is_one_token_wide() {
        let policy = Policy { value_options: vec!["--model"], ..Policy::default() };
        assert_eq!(option_width(&argv(&["--model=opus", "next"]), 0, &policy), 1);
    }

    #[test]
    fn a_boolean_option_never_swallows_the_following_token() {
        // The whole point of the boolean table: without it, `prompt` becomes `--verbose`'s value.
        let policy = Policy {
            boolean_options: vec!["--verbose"],
            scans_options_past_positionals: true,
            ..Policy::default()
        };
        assert_eq!(
            kept(&["--verbose", "prompt,with,commas"], &policy),
            Some(argv(&["--verbose"])),
            "a declared boolean must not promote a prompt to a value"
        );
    }

    #[test]
    fn a_value_option_at_the_end_of_argv_is_one_token_wide() {
        let policy = Policy { value_options: vec!["--model"], ..Policy::default() };
        assert_eq!(option_width(&argv(&["--model"]), 0, &policy), 1);
    }

    #[test]
    fn an_unknown_option_is_assumed_to_take_no_value() {
        // Safe direction: dropping a flag beats replaying a prompt.
        let policy = Policy::default();
        assert_eq!(option_width(&argv(&["--mystery", "prompt"]), 0, &policy), 1);
    }

    #[test]
    fn an_unknown_claude_option_takes_a_value_only_when_bounded() {
        let policy = Policy { scans_options_past_positionals: true, ..Policy::default() };
        // Bounded by a following option.
        assert_eq!(option_width(&argv(&["--mystery", "value", "--next"]), 0, &policy), 2);
        // Bounded by being a comma list.
        assert_eq!(option_width(&argv(&["--mystery", "a,b"]), 0, &policy), 2);
        // Unbounded trailing word: a prompt.
        assert_eq!(option_width(&argv(&["--mystery", "prompt"]), 0, &policy), 1);
        // Whitespace is never a value here.
        assert_eq!(option_width(&argv(&["--mystery", "two words", "--x"]), 0, &policy), 1);
    }

    #[test]
    fn a_prompt_boundary_policy_disables_the_unknown_value_heuristic() {
        // Claude Teams must not infer values, because its prompt payload is flag-shaped.
        let policy = Policy {
            scans_options_past_positionals: true,
            prompt_boundary_options: vec!["--tmux"],
            ..Policy::default()
        };
        assert_eq!(option_width(&argv(&["--mystery", "value", "--next"]), 0, &policy), 1);
    }

    // ---- optional values ------------------------------------------------------------------------

    #[test]
    fn an_optional_value_option_takes_a_bounded_value() {
        let policy = Policy {
            optional_value_options: vec!["--sandbox"],
            ..Policy::default()
        };
        assert_eq!(
            kept(&["--sandbox", "strict", "--model"], &policy),
            Some(argv(&["--sandbox", "strict", "--model"]))
        );
    }

    #[test]
    fn an_optional_value_option_leaves_an_unbounded_word_alone() {
        let policy = Policy { optional_value_options: vec!["--sandbox"], ..Policy::default() };
        assert_eq!(
            kept(&["--sandbox", "a prompt here"], &policy),
            Some(argv(&["--sandbox"])),
            "the prompt is not the sandbox's value"
        );
    }

    #[test]
    fn a_choice_list_beats_the_heuristic_in_both_directions() {
        let policy = Policy {
            optional_value_options: vec!["--sandbox"],
            optional_value_choices: vec![("--sandbox", &["strict", "loose"])],
            ..Policy::default()
        };
        // In the list, so taken even though it is a bare trailing word.
        assert_eq!(option_width(&argv(&["--sandbox", "strict"]), 0, &policy), 2);
        // Not in the list, so not taken even though the heuristic would have accepted it.
        assert_eq!(option_width(&argv(&["--sandbox", "whatever"]), 0, &policy), 1);
    }

    #[test]
    fn a_greedy_optional_value_accepts_a_path_containing_spaces() {
        // A directory called "My Projects" is a plausible value; a sentence is not.
        let policy = Policy {
            optional_value_options: vec!["--cwd"],
            greedy_optional_value_options: vec!["--cwd"],
            ..Policy::default()
        };
        assert_eq!(option_width(&argv(&["--cwd", "/home/My Projects"]), 0, &policy), 2);
        assert_eq!(option_width(&argv(&["--cwd", "please do the thing"]), 0, &policy), 1);
    }

    #[test]
    fn the_greedy_heuristic_accepts_every_path_prefix_form() {
        for value in ["/abs path", "~/home path", "./rel path", "../up path"] {
            assert!(looks_like_greedy_optional_value(value), "{value}");
        }
        assert!(!looks_like_greedy_optional_value("a sentence here"));
        assert!(!looks_like_greedy_optional_value("--flag"));
        assert!(!looks_like_greedy_optional_value(""));
    }

    #[test]
    fn the_bounded_value_heuristic_matches_the_swift_rules() {
        assert!(looks_like_optional_value("value", None), "last token");
        assert!(looks_like_optional_value("a,b", Some("more")), "comma list");
        assert!(looks_like_optional_value("value", Some("--next")), "followed by an option");
        assert!(!looks_like_optional_value("value", Some("more")), "unbounded");
        assert!(!looks_like_optional_value("--flag", None), "option-shaped");
        assert!(!looks_like_optional_value("two words", None), "whitespace");
        assert!(!looks_like_optional_value("", None), "empty");
    }

    // ---- variadic, prefixes, runtime-only --------------------------------------------------------

    #[test]
    fn a_variadic_option_consumes_every_following_non_option() {
        let policy = Policy {
            value_options: vec!["--allow"],
            variadic_options: vec!["--allow"],
            ..Policy::default()
        };
        assert_eq!(
            kept(&["--allow", "read", "write", "--model"], &policy),
            Some(argv(&["--allow", "read", "write", "--model"]))
        );
    }

    #[test]
    fn a_variadic_option_stops_at_prompt_shaped_text_for_direct_claude() {
        let policy = Policy {
            value_options: vec!["--allow"],
            variadic_options: vec!["--allow"],
            scans_options_past_positionals: true,
            ..Policy::default()
        };
        assert_eq!(
            kept(&["--allow", "read", "now do the thing"], &policy),
            Some(argv(&["--allow", "read"])),
            "a multi-word token ends the variadic run"
        );
    }

    #[test]
    fn a_dropped_prefix_removes_exactly_one_token() {
        let policy = Policy {
            value_options: vec!["--model"],
            dropped_option_prefixes: vec!["--internal-"],
            ..Policy::default()
        };
        assert_eq!(
            kept(&["--internal-debug", "--model", "opus"], &policy),
            Some(argv(&["--model", "opus"]))
        );
    }

    #[test]
    fn a_runtime_only_option_is_dropped() {
        let policy = Policy { value_options: vec!["--model"], ..Policy::default() };
        assert_eq!(
            kept(&["--use-system-ca", "--model", "opus"], &policy),
            Some(argv(&["--model", "opus"]))
        );
    }

    #[test]
    fn the_default_policy_keeps_cwd_options_and_drops_the_prompt() {
        let policy = default_policy();
        assert_eq!(
            kept(&["--cwd", "/work", "--mystery", "a prompt"], &policy),
            Some(argv(&["--cwd", "/work", "--mystery"])),
            "an unknown flag is kept one token wide; only its would-be value is refused"
        );
    }

    #[test]
    fn an_unknown_option_is_kept_but_never_given_a_value() {
        // Keeping unknown flags is deliberate: dropping them would silently discard settings the user
        // chose. What is refused is *widening* them to swallow the following token.
        let policy = default_policy();
        assert_eq!(
            kept(&["--some-user-flag", "the prompt"], &policy),
            Some(argv(&["--some-user-flag"]))
        );
    }

    #[test]
    fn every_working_directory_option_is_recognised_by_the_default_policy() {
        for option in WORKING_DIRECTORY_VALUE_OPTIONS {
            let policy = default_policy();
            assert_eq!(
                kept(&[option, "/work"], &policy),
                Some(argv(&[option, "/work"])),
                "{option}"
            );
        }
    }

    #[test]
    fn preserve_first_positional_keeps_only_the_first() {
        let policy = Policy { preserve_first_positional: true, ..Policy::default() };
        assert_eq!(kept(&["target", "and then a prompt"], &policy), Some(argv(&["target"])));
    }

    #[test]
    fn preserve_positionals_keeps_all_of_them() {
        let policy = Policy { preserve_positionals: true, ..Policy::default() };
        assert_eq!(kept(&["a", "b", "c"], &policy), Some(argv(&["a", "b", "c"])));
    }

    #[test]
    fn empty_argv_yields_empty_output_rather_than_a_refusal() {
        assert_eq!(kept(&[], &default_policy()), Some(vec![]));
    }

    #[test]
    fn should_drop_option_matches_both_spellings() {
        assert!(should_drop_option("--resume", &["--resume"]));
        assert!(should_drop_option("--resume=abc", &["--resume"]));
        assert!(!should_drop_option("--resumes", &["--resume"]));
        assert!(!should_drop_option("--model", &["--resume"]));
    }
}
