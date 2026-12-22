//! Workstream identity and jump resolution — ports `FeedWorkstreamIdentifier.swift` and the pure
//! half of `FeedJumpResolver.swift`.
//!
//! # Why base64 and not a separator
//!
//! A workstream id names one agent session. The obvious encoding — `<agent>-<session>` — is
//! ambiguous, because **both halves may contain hyphens**: `hermes-agent` is a registered agent id,
//! and session ids are opaque strings the agent chooses. Given `hermes-agent-abc`, a reader cannot
//! tell whether the agent is `hermes` or `hermes-agent`.
//!
//! So the v1 format base64-encodes each component and joins them with `:`, a character outside the
//! base64 alphabet:
//!
//! ```text
//! cmux-feed-v1:<base64(agent)>:<base64(session)>
//! ```
//!
//! Older builds wrote the ambiguous `<agent>-<session>` form, which still has to be readable. That is
//! what [`legacy_candidates`] and [`resolve_legacy`] are for, and why they **fail closed**: a legacy
//! id that could name two different live sessions resolves to nothing rather than guessing.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;

const PREFIX: &str = "cmux-feed-v1:";

/// Where a workstream's agent is running.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Target {
    pub workspace_id: String,
    pub surface_id: String,
}

/// A versioned, lossless identity for one agent Feed workstream.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkstreamId {
    pub agent_id: String,
    pub session_id: String,
    raw: String,
}

/// Whether a string is safe to use as the agent half.
///
/// The agent component selects a hook-session **filename**, so it is a path component and is
/// validated as one: non-empty, not `.` or `..`, and free of `/`, `\` and newlines.
///
/// 📌 Rejecting `\` is inherited from the macOS rule and happens to matter more on Windows, where it
/// is *the* path separator. A relative-path escape in an agent id would otherwise point the session
/// lookup outside `.cmuxterm`.
pub fn is_safe_agent_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.contains(['/', '\\'])
        && !value.contains(['\n', '\r'])
}

fn encode(value: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(value.as_bytes())
}

fn decode(value: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(value).ok()?;
    String::from_utf8(bytes).ok()
}

impl WorkstreamId {
    /// Build a versioned id. `None` when the agent component is unsafe or either half is empty.
    pub fn new(agent_id: &str, session_id: &str) -> Option<Self> {
        if !is_safe_agent_component(agent_id) || session_id.is_empty() {
            return None;
        }
        Some(Self {
            agent_id: agent_id.to_owned(),
            session_id: session_id.to_owned(),
            raw: format!("{PREFIX}{}:{}", encode(agent_id), encode(session_id)),
        })
    }

    /// Decode a versioned wire id. `None` on a bad prefix, bad base64, or a failed safety rule.
    pub fn parse(raw: &str) -> Option<Self> {
        let payload = raw.strip_prefix(PREFIX)?;
        // `splitn(2, ':')` matches Swift's `maxSplits: 1` — a session whose base64 somehow contained
        // a colon would otherwise be truncated rather than rejected.
        let (agent_b64, session_b64) = payload.split_once(':')?;
        let agent_id = decode(agent_b64)?;
        let session_id = decode(session_b64)?;
        if !is_safe_agent_component(&agent_id) || session_id.is_empty() {
            return None;
        }
        Some(Self { agent_id, session_id, raw: raw.to_owned() })
    }

    /// The versioned wire representation.
    pub fn as_str(&self) -> &str {
        &self.raw
    }
}

/// Return the canonical v1 value for either a legacy or versioned id.
///
/// The agent prefix is removed **exactly once**, because the session half is opaque and may itself
/// start with something that looks like the agent name. Values that are already versioned, unrelated
/// to `agent_id`, or malformed come back unchanged so a caller can preserve unknown history rather
/// than destroying it.
pub fn canonicalized(agent_id: &str, raw: &str) -> String {
    if let Some(versioned) = WorkstreamId::parse(raw)
        && versioned.agent_id == agent_id
    {
        return versioned.raw;
    }
    let Some(session_id) = raw.strip_prefix(&format!("{agent_id}-")) else {
        return raw.to_owned();
    };
    match WorkstreamId::new(agent_id, session_id) {
        Some(versioned) => versioned.raw,
        None => raw.to_owned(),
    }
}

/// Every possible legacy `<agent>-<session>` split of an id.
///
/// Pure, so the compatibility behaviour is testable without touching disk. Splits at each hyphen
/// that is not the first character and not the last, keeping only those whose agent half is a safe
/// path component.
pub fn legacy_candidates(workstream_id: &str) -> Vec<(String, String)> {
    if workstream_id.is_empty() {
        return Vec::new();
    }
    workstream_id
        .char_indices()
        .filter(|(index, ch)| *ch == '-' && *index > 0)
        .filter_map(|(index, _)| {
            let agent = &workstream_id[..index];
            let session = &workstream_id[index + 1..];
            if session.is_empty() || !is_safe_agent_component(agent) {
                return None;
            }
            Some((agent.to_owned(), session.to_owned()))
        })
        .collect()
}

/// Resolve a legacy id against a known agent list and session store.
///
/// ⚠️ **Fails closed on ambiguity.** If two candidate splits both resolve, and to *different*
/// targets, the answer is `None`. Jumping to the wrong agent's pane is worse than not jumping: the
/// user would act on a card believing it belongs to whatever surface just took focus.
///
/// Candidate splits that resolve to the *same* target are not ambiguous — they agree.
pub fn resolve_legacy(
    workstream_id: &str,
    agent_ids: &[String],
    sessions: &BTreeMap<String, BTreeMap<String, Target>>,
) -> Option<Target> {
    let matches: BTreeSet<Target> = agent_ids
        .iter()
        .filter(|agent| is_safe_agent_component(agent))
        .filter_map(|agent| {
            let session = workstream_id.strip_prefix(&format!("{agent}-"))?;
            if session.is_empty() {
                return None;
            }
            sessions.get(agent)?.get(session).cloned()
        })
        .collect();
    match matches.len() {
        1 => matches.into_iter().next(),
        _ => None,
    }
}

/// Resolve either form of workstream id to the surface its agent runs on.
pub fn resolve(
    workstream_id: &str,
    agent_ids: &[String],
    sessions: &BTreeMap<String, BTreeMap<String, Target>>,
) -> Option<Target> {
    if let Some(versioned) = WorkstreamId::parse(workstream_id) {
        return sessions
            .get(&versioned.agent_id)
            .and_then(|by_session| by_session.get(&versioned.session_id))
            .cloned();
    }
    resolve_legacy(workstream_id, agent_ids, sessions)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(workspace: &str, surface: &str) -> Target {
        Target { workspace_id: workspace.into(), surface_id: surface.into() }
    }

    fn sessions(
        entries: &[(&str, &str, Target)],
    ) -> BTreeMap<String, BTreeMap<String, Target>> {
        let mut out: BTreeMap<String, BTreeMap<String, Target>> = BTreeMap::new();
        for (agent, session, found) in entries {
            out.entry((*agent).to_owned())
                .or_default()
                .insert((*session).to_owned(), found.clone());
        }
        out
    }

    #[test]
    fn a_versioned_id_round_trips() {
        let id = WorkstreamId::new("claude", "sess-1").expect("valid");
        assert_eq!(WorkstreamId::parse(id.as_str()), Some(id));
    }

    #[test]
    fn a_hyphenated_agent_survives_the_round_trip() {
        // The entire reason the format is base64: `hermes-agent-abc` is otherwise ambiguous.
        let id = WorkstreamId::new("hermes-agent", "abc").expect("valid");
        let parsed = WorkstreamId::parse(id.as_str()).expect("parses");
        assert_eq!(parsed.agent_id, "hermes-agent");
        assert_eq!(parsed.session_id, "abc");
    }

    #[test]
    fn a_session_containing_punctuation_survives() {
        let id = WorkstreamId::new("claude", "a:b-c/d\\e").expect("valid");
        let parsed = WorkstreamId::parse(id.as_str()).expect("parses");
        assert_eq!(parsed.session_id, "a:b-c/d\\e", "the session half is lossless");
    }

    #[test]
    fn an_unsafe_agent_component_is_refused() {
        for bad in ["", ".", "..", "a/b", "a\\b", "a\nb", "a\rb"] {
            assert_eq!(WorkstreamId::new(bad, "s"), None, "agent {bad:?}");
            assert!(!is_safe_agent_component(bad), "agent {bad:?}");
        }
    }

    #[test]
    fn a_backslash_in_an_agent_id_is_refused_which_matters_on_windows() {
        // The agent id selects a filename; `..\..\x` must never reach a path join.
        assert!(!is_safe_agent_component(r"..\..\x"));
        assert_eq!(WorkstreamId::new(r"..\..\x", "s"), None);
    }

    #[test]
    fn an_empty_session_is_refused() {
        assert_eq!(WorkstreamId::new("claude", ""), None);
    }

    #[test]
    fn a_malformed_versioned_id_is_refused() {
        assert_eq!(WorkstreamId::parse("claude-sess"), None, "no prefix");
        assert_eq!(WorkstreamId::parse("cmux-feed-v1:bad"), None, "no separator");
        assert_eq!(WorkstreamId::parse("cmux-feed-v1:!!!:!!!"), None, "bad base64");
        // Valid base64 that decodes to an unsafe agent component.
        let unsafe_agent = format!("{PREFIX}{}:{}", encode(".."), encode("s"));
        assert_eq!(WorkstreamId::parse(&unsafe_agent), None);
        // Valid base64 that decodes to an empty session.
        let empty_session = format!("{PREFIX}{}:{}", encode("claude"), encode(""));
        assert_eq!(WorkstreamId::parse(&empty_session), None);
    }

    #[test]
    fn canonicalizing_strips_the_agent_prefix_exactly_once() {
        // The session half starts with the agent name again; only the first prefix comes off.
        let canonical = canonicalized("claude", "claude-claude-1");
        let parsed = WorkstreamId::parse(&canonical).expect("versioned");
        assert_eq!(parsed.session_id, "claude-1");
    }

    #[test]
    fn canonicalizing_leaves_an_unrelated_id_alone() {
        // Preserving unknown history beats mangling it.
        assert_eq!(canonicalized("claude", "codex-7"), "codex-7");
        assert_eq!(canonicalized("claude", "nonsense"), "nonsense");
    }

    #[test]
    fn canonicalizing_an_already_versioned_id_is_idempotent() {
        let id = WorkstreamId::new("claude", "s1").expect("valid");
        let once = canonicalized("claude", id.as_str());
        assert_eq!(once, id.as_str());
        assert_eq!(canonicalized("claude", &once), once);
    }

    #[test]
    fn canonicalizing_a_versioned_id_belonging_to_another_agent_leaves_it_alone() {
        let id = WorkstreamId::new("codex", "s1").expect("valid");
        assert_eq!(canonicalized("claude", id.as_str()), id.as_str());
    }

    #[test]
    fn legacy_candidates_offers_every_hyphen_split() {
        let candidates = legacy_candidates("hermes-agent-abc");
        assert_eq!(
            candidates,
            vec![
                ("hermes".to_owned(), "agent-abc".to_owned()),
                ("hermes-agent".to_owned(), "abc".to_owned()),
            ],
            "both readings are possible, which is the problem v1 solves"
        );
    }

    #[test]
    fn legacy_candidates_skips_leading_and_trailing_hyphens() {
        assert!(legacy_candidates("-abc").is_empty(), "empty agent half");
        assert!(legacy_candidates("abc-").is_empty(), "empty session half");
        assert!(legacy_candidates("").is_empty());
        assert!(legacy_candidates("nohyphen").is_empty());
    }

    #[test]
    fn a_legacy_id_resolves_when_exactly_one_candidate_matches() {
        let store = sessions(&[("hermes-agent", "abc", target("ws1", "sf1"))]);
        let agents = vec!["hermes".to_owned(), "hermes-agent".to_owned()];
        assert_eq!(
            resolve_legacy("hermes-agent-abc", &agents, &store),
            Some(target("ws1", "sf1"))
        );
    }

    #[test]
    fn an_ambiguous_legacy_id_fails_closed() {
        // Both readings resolve, to *different* surfaces. Jumping to the wrong agent's pane would
        // have the user act on a card they are not looking at.
        let store = sessions(&[
            ("hermes", "agent-abc", target("ws1", "sf1")),
            ("hermes-agent", "abc", target("ws2", "sf2")),
        ]);
        let agents = vec!["hermes".to_owned(), "hermes-agent".to_owned()];
        assert_eq!(resolve_legacy("hermes-agent-abc", &agents, &store), None);
    }

    #[test]
    fn candidates_agreeing_on_one_target_are_not_ambiguous() {
        let store = sessions(&[
            ("hermes", "agent-abc", target("ws1", "sf1")),
            ("hermes-agent", "abc", target("ws1", "sf1")),
        ]);
        let agents = vec!["hermes".to_owned(), "hermes-agent".to_owned()];
        assert_eq!(
            resolve_legacy("hermes-agent-abc", &agents, &store),
            Some(target("ws1", "sf1")),
            "two readings that agree are not a conflict"
        );
    }

    #[test]
    fn a_legacy_id_with_no_matching_session_resolves_to_nothing() {
        let store = sessions(&[("claude", "other", target("ws1", "sf1"))]);
        assert_eq!(resolve_legacy("claude-abc", &["claude".to_owned()], &store), None);
    }

    #[test]
    fn resolve_prefers_the_versioned_path() {
        let store = sessions(&[("claude", "s1", target("ws1", "sf1"))]);
        let id = WorkstreamId::new("claude", "s1").expect("valid");
        assert_eq!(resolve(id.as_str(), &[], &store), Some(target("ws1", "sf1")));
    }

    #[test]
    fn resolve_falls_back_to_legacy_for_an_unversioned_id() {
        let store = sessions(&[("claude", "s1", target("ws1", "sf1"))]);
        assert_eq!(
            resolve("claude-s1", &["claude".to_owned()], &store),
            Some(target("ws1", "sf1"))
        );
    }

    #[test]
    fn an_unsafe_agent_in_the_agent_list_is_skipped() {
        let store = sessions(&[("..", "s1", target("ws1", "sf1"))]);
        assert_eq!(resolve_legacy("..-s1", &["..".to_owned()], &store), None);
    }
}
