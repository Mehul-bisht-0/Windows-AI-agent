//! The hook-session store — `~/.cmuxterm/<agent>-hook-sessions.json`.
//!
//! `docs/agent-hooks.md`: *"Session hooks write `~/.cmuxterm/<agent>-hook-sessions.json`. Each entry
//! stores the agent session ID, cmux workspace ID, surface ID, cwd, process ID when available,
//! current lifecycle (`running`, `idle`, `needsInput`, or `unknown`), and a sanitized launch
//! command."*
//!
//! This is the file that makes three separate features possible, which is why it is the first thing
//! sprint 6 builds:
//!
//! - **Session restore.** On relaunch cmux rebuilds each workspace and runs the agent's native resume
//!   command with the saved id.
//! - **Hibernation.** Knowing which process belongs to which terminal is what lets cmux kill the right
//!   agent and bring back the right session.
//! - **`feed.jump`.** Resolving a workstream to the surface its agent runs on reads this store — which
//!   is why sprint 5 had to report `resolved_agent_surface: false`.
//!
//! # The pane-scoped active boundary
//!
//! The subtle part, and the reason this is not just a map. A hook that arrives late — after the user
//! started a *new* conversation in the same pane — must be recognised as stale, or it will report
//! state for a session that is no longer the one on screen.
//!
//! A single active slot per **workspace** cannot do this. cmux issue
//! [#5908](https://github.com/manaflow-ai/cmux/issues/5908) is exactly that bug: fork a conversation
//! into a split, and the workspace slot now points at the split's session, so a late hook from the
//! original pane can no longer be proved stale. So there are *two* indices — per workspace and per
//! **surface** — and staleness is judged against the surface.
//!
//! # Why a superseded record is kept
//!
//! Replacing a session does not delete the old record; it moves to
//! [`StoreFile::pending_superseded_cleanup`]. A hook retrying against the old session still needs its
//! record to exist so the retry can be answered, but the record must **not** appear as a live
//! claimant. [`StoreFile::live_sessions`] is the accessor that respects that boundary.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The on-disk schema version.
pub const VERSION: u32 = 1;

/// The directory under the user's home that holds the stores.
pub const STORE_DIRECTORY: &str = ".cmuxterm";

/// The filename suffix every agent's store shares.
pub const STORE_FILE_SUFFIX: &str = "-hook-sessions.json";

/// The store filename for one agent.
///
/// Returns `None` for an agent id that is not a safe path component — the id selects a filename, so
/// `..` or a separator must never reach a path join. Mirrors the rule in
/// `cmux_feed::workstream::is_safe_agent_component`.
pub fn store_file_name(agent_id: &str) -> Option<String> {
    if agent_id.is_empty()
        || agent_id == "."
        || agent_id == ".."
        || agent_id.contains(['/', '\\'])
        || agent_id.contains(['\n', '\r'])
    {
        return None;
    }
    Some(format!("{agent_id}{STORE_FILE_SUFFIX}"))
}

/// Recover the agent id from a store filename, if it is one.
pub fn agent_id_from_file_name(file_name: &str) -> Option<String> {
    let agent = file_name.strip_suffix(STORE_FILE_SUFFIX)?;
    store_file_name(agent).map(|_| agent.to_owned())
}

/// What the agent is currently doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Lifecycle {
    /// Working on a turn.
    Running,
    /// Finished a turn and waiting for the user. The only state routine hibernation will act on.
    Idle,
    /// Blocked on a prompt — a permission request, a question.
    NeedsInput,
    /// No hook has reported yet, or the report was not understood.
    ///
    /// The default, and deliberately *not* treated as idle: hibernating an agent whose state is
    /// unknown could kill one mid-turn.
    #[default]
    Unknown,
}

impl Lifecycle {
    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Lifecycle::Running => "running",
            Lifecycle::Idle => "idle",
            Lifecycle::NeedsInput => "needsInput",
            Lifecycle::Unknown => "unknown",
        }
    }

    /// Parse a reported lifecycle. An unrecognised value becomes [`Lifecycle::Unknown`] rather than an
    /// error: a newer agent reporting a state this build does not know must not break the store.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "running" => Lifecycle::Running,
            "idle" => Lifecycle::Idle,
            "needsInput" => Lifecycle::NeedsInput,
            _ => Lifecycle::Unknown,
        }
    }
}

/// One agent session, as the hooks reported it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    /// The cmux workspace this session belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// The runtime surface id. Re-minted on restore, so never the staleness key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<String>,
    /// The restart-stable panel identity.
    ///
    /// ⚠️ This, not [`Record::surface_id`], is what survives a restart: runtime surface ids are
    /// re-minted when a session is restored, so an index keyed on the runtime id would miss every
    /// record after a relaunch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stable_surface_id: Option<String>,
    /// The directory the agent was launched in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The agent process id, when a hook could determine it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// What the agent last reported it was doing.
    #[serde(default)]
    pub lifecycle: Lifecycle,
    /// The launch command, **already sanitized** by [`crate::sanitize`].
    ///
    /// Storing raw argv here would persist credentials and prompts to disk; the sanitizer runs before
    /// the record is built, not when it is replayed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub launch_command: Vec<String>,
    /// When the record was last written, in epoch milliseconds.
    #[serde(default)]
    pub updated_at_ms: u64,
}

/// Which session currently owns a workspace or surface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveSession {
    /// The agent session that owns this slot.
    pub session_id: String,
    /// When it took the slot, in epoch milliseconds.
    #[serde(default)]
    pub promoted_at_ms: u64,
}

/// What was dropped while reading a store, and why.
///
/// A malformed entry is skipped rather than failing the whole read: one bad record must not cost the
/// user every other restorable session. The paths are reported so the loss is visible instead of
/// silent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DecodeDiagnostics {
    /// `<map>.<key>` for each entry that did not parse.
    pub dropped_paths: Vec<String>,
}

impl DecodeDiagnostics {
    /// How many entries were skipped.
    pub fn dropped_count(&self) -> usize {
        self.dropped_paths.len()
    }
}

/// The store file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreFile {
    /// The on-disk schema version. See [`VERSION`].
    pub version: u32,
    /// Live sessions, keyed by agent session id.
    #[serde(default)]
    pub sessions: BTreeMap<String, Record>,
    /// Superseded records, durable for retry but **not** live claimants.
    #[serde(default)]
    pub pending_superseded_cleanup: BTreeMap<String, Record>,
    /// One active session per workspace. Cannot alone decide staleness — see the module docs.
    #[serde(default)]
    pub active_sessions_by_workspace: BTreeMap<String, ActiveSession>,
    /// One active session per surface, keyed by **stable** surface id. The real staleness boundary.
    #[serde(default)]
    pub active_sessions_by_surface: BTreeMap<String, ActiveSession>,
    /// What the last read skipped. Never serialised.
    #[serde(skip)]
    pub decode_diagnostics: DecodeDiagnostics,
}

impl Default for StoreFile {
    fn default() -> Self {
        Self {
            version: VERSION,
            sessions: BTreeMap::new(),
            pending_superseded_cleanup: BTreeMap::new(),
            active_sessions_by_workspace: BTreeMap::new(),
            active_sessions_by_surface: BTreeMap::new(),
            decode_diagnostics: DecodeDiagnostics::default(),
        }
    }
}

impl StoreFile {
    /// An empty store at the current version.
    pub fn new() -> Self {
        Self::default()
    }

    /// Read a store, dropping entries that do not parse.
    ///
    /// Returns an error only when the top level is not an object at all. Individual bad records land
    /// in [`StoreFile::decode_diagnostics`].
    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        let raw: serde_json::Value = serde_json::from_str(text)?;
        let mut store = StoreFile::new();
        if let Some(version) = raw.get("version").and_then(serde_json::Value::as_u64) {
            store.version = version as u32;
        }

        let mut decode_map = |key: &str, target: &mut BTreeMap<String, Record>| {
            let Some(object) = raw.get(key).and_then(serde_json::Value::as_object) else {
                return;
            };
            for (id, value) in object {
                match serde_json::from_value::<Record>(value.clone()) {
                    Ok(record) => {
                        target.insert(id.clone(), record);
                    }
                    Err(_) => store.decode_diagnostics.dropped_paths.push(format!("{key}.{id}")),
                }
            }
        };
        let mut sessions = BTreeMap::new();
        decode_map("sessions", &mut sessions);
        let mut superseded = BTreeMap::new();
        decode_map("pendingSupersededSessionCleanup", &mut superseded);
        store.sessions = sessions;
        store.pending_superseded_cleanup = superseded;

        let mut decode_active = |key: &str, target: &mut BTreeMap<String, ActiveSession>| {
            let Some(object) = raw.get(key).and_then(serde_json::Value::as_object) else {
                return;
            };
            for (id, value) in object {
                match serde_json::from_value::<ActiveSession>(value.clone()) {
                    Ok(active) => {
                        target.insert(id.clone(), active);
                    }
                    Err(_) => store.decode_diagnostics.dropped_paths.push(format!("{key}.{id}")),
                }
            }
        };
        let mut by_workspace = BTreeMap::new();
        decode_active("activeSessionsByWorkspace", &mut by_workspace);
        let mut by_surface = BTreeMap::new();
        decode_active("activeSessionsBySurface", &mut by_surface);
        store.active_sessions_by_workspace = by_workspace;
        store.active_sessions_by_surface = by_surface;

        Ok(store)
    }

    /// Serialise for writing.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_owned())
    }

    /// Record a session and promote it to active for its workspace and surface.
    ///
    /// Any session this one displaces on the **same surface** moves to
    /// [`StoreFile::pending_superseded_cleanup`] so a retry can still find it.
    pub fn upsert(&mut self, session_id: &str, record: Record, at_ms: u64) {
        if let Some(stable) = record.stable_surface_id.clone() {
            if let Some(previous) = self.active_sessions_by_surface.get(&stable)
                && previous.session_id != session_id
                    && let Some(old) = self.sessions.remove(&previous.session_id) {
                        self.pending_superseded_cleanup.insert(previous.session_id.clone(), old);
                    }
            self.active_sessions_by_surface.insert(
                stable,
                ActiveSession { session_id: session_id.to_owned(), promoted_at_ms: at_ms },
            );
        }
        if let Some(workspace) = record.workspace_id.clone() {
            self.active_sessions_by_workspace.insert(
                workspace,
                ActiveSession { session_id: session_id.to_owned(), promoted_at_ms: at_ms },
            );
        }
        self.sessions.insert(session_id.to_owned(), record);
    }

    /// The sessions a consumer may treat as live claimants.
    ///
    /// Superseded records are excluded even though they are still on disk.
    pub fn live_sessions(&self) -> impl Iterator<Item = (&String, &Record)> {
        self.sessions.iter()
    }

    /// Look up any record, live or superseded.
    ///
    /// A retrying hook needs its own record even after being superseded, which is the whole reason
    /// superseded records stay durable.
    pub fn record(&self, session_id: &str) -> Option<&Record> {
        self.sessions
            .get(session_id)
            .or_else(|| self.pending_superseded_cleanup.get(session_id))
    }

    /// Whether a hook reporting for `session_id` on `stable_surface_id` is stale.
    ///
    /// ⚠️ Judged against the **surface**, not the workspace. The workspace slot remembers only one
    /// session, so once a forked conversation in a split promotes, the workspace can no longer prove
    /// a late hook from the original pane is stale — cmux issue #5908.
    ///
    /// A surface with no active session yet is *not* stale: the first hook for a pane has nothing to
    /// contradict it.
    pub fn is_stale(&self, session_id: &str, stable_surface_id: &str) -> bool {
        match self.active_sessions_by_surface.get(stable_surface_id) {
            Some(active) => active.session_id != session_id,
            None => false,
        }
    }

    /// Drop a session entirely, from both the live and superseded maps and every index.
    pub fn forget(&mut self, session_id: &str) -> bool {
        let had = self.sessions.remove(session_id).is_some()
            | self.pending_superseded_cleanup.remove(session_id).is_some();
        self.active_sessions_by_surface.retain(|_, a| a.session_id != session_id);
        self.active_sessions_by_workspace.retain(|_, a| a.session_id != session_id);
        had
    }

    /// Clear the superseded backlog, returning how many went.
    pub fn drain_superseded(&mut self) -> usize {
        let count = self.pending_superseded_cleanup.len();
        self.pending_superseded_cleanup.clear();
        count
    }

    /// The live session currently owning a surface.
    pub fn session_for_surface(&self, stable_surface_id: &str) -> Option<(&String, &Record)> {
        let active = self.active_sessions_by_surface.get(stable_surface_id)?;
        let record = self.sessions.get(&active.session_id)?;
        Some((&active.session_id, record))
    }

    /// Whether a session can be relaunched the way it was started.
    ///
    /// A record with no sanitized launch command is not restorable: the sanitizer returned `None`, or
    /// the launch form was never captured. Hibernating such a terminal would lose the session, so
    /// `cmux_agent::hibernation` must treat it as ineligible.
    pub fn is_restorable(&self, session_id: &str) -> bool {
        self.sessions
            .get(session_id)
            .is_some_and(|record| !record.launch_command.is_empty())
    }
}

/// Read every agent's hook-session store under `home`.
///
/// Missing directory, missing files and unreadable files are all **not** errors: the stores are
/// written by agent hooks that may never have run. A workspace with no agents is the common case on a
/// fresh install, and failing the read would break `feed.jump` for everyone else.
///
/// Returns a map of agent id to its store, skipping filenames that are not stores and agent ids that
/// are not safe path components.
pub fn load_all(home: &std::path::Path) -> BTreeMap<String, StoreFile> {
    let directory = home.join(STORE_DIRECTORY);
    let Ok(entries) = std::fs::read_dir(&directory) else {
        return BTreeMap::new();
    };
    let mut stores = BTreeMap::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(agent) = agent_id_from_file_name(name) else { continue };
        let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
        // A store whose top level is unparseable is skipped; one with a few bad records is kept,
        // with the losses recorded in its own diagnostics.
        if let Ok(store) = StoreFile::from_json(&text) {
            stores.insert(agent, store);
        }
    }
    stores
}

/// The agent ids that have a store under `home`.
pub fn available_agent_ids(home: &std::path::Path) -> Vec<String> {
    load_all(home).into_keys().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(workspace: &str, stable_surface: &str) -> Record {
        Record {
            workspace_id: Some(workspace.to_owned()),
            surface_id: Some("runtime-surface".to_owned()),
            stable_surface_id: Some(stable_surface.to_owned()),
            cwd: Some("C:\\work".to_owned()),
            pid: Some(4242),
            lifecycle: Lifecycle::Idle,
            launch_command: vec!["claude".into(), "--model".into(), "opus".into()],
            updated_at_ms: 1_000,
        }
    }

    #[test]
    fn a_store_file_name_round_trips() {
        assert_eq!(store_file_name("claude").as_deref(), Some("claude-hook-sessions.json"));
        assert_eq!(agent_id_from_file_name("claude-hook-sessions.json").as_deref(), Some("claude"));
        assert_eq!(agent_id_from_file_name("something-else.json"), None);
    }

    #[test]
    fn a_hyphenated_agent_name_round_trips() {
        let name = store_file_name("hermes-agent").expect("safe");
        assert_eq!(agent_id_from_file_name(&name).as_deref(), Some("hermes-agent"));
    }

    #[test]
    fn an_unsafe_agent_id_cannot_become_a_filename() {
        // The id selects a path component; a traversal must never reach a join.
        for bad in ["", ".", "..", "a/b", r"a\b", "a\nb", r"..\..\windows"] {
            assert_eq!(store_file_name(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn an_unknown_lifecycle_becomes_unknown_rather_than_failing() {
        // A newer agent reporting a state this build does not know must not break the store.
        assert_eq!(Lifecycle::from_wire("thinking"), Lifecycle::Unknown);
        for known in [Lifecycle::Running, Lifecycle::Idle, Lifecycle::NeedsInput, Lifecycle::Unknown]
        {
            assert_eq!(Lifecycle::from_wire(known.as_str()), known);
        }
    }

    #[test]
    fn the_default_lifecycle_is_unknown_not_idle() {
        // Hibernating an agent whose state is unknown could kill one mid-turn.
        assert_eq!(Lifecycle::default(), Lifecycle::Unknown);
        assert_eq!(Record::default().lifecycle, Lifecycle::Unknown);
    }

    #[test]
    fn a_store_round_trips_through_json() {
        let mut store = StoreFile::new();
        store.upsert("s1", record("ws1", "stable-1"), 1_000);
        let text = store.to_json();
        let back = StoreFile::from_json(&text).expect("parses");
        assert_eq!(back.version, VERSION);
        assert_eq!(back.sessions, store.sessions);
        assert_eq!(back.active_sessions_by_surface, store.active_sessions_by_surface);
    }

    #[test]
    fn a_malformed_record_is_dropped_rather_than_failing_the_whole_read() {
        // One bad record must not cost the user every other restorable session.
        let text = r#"{
            "version": 1,
            "sessions": {
                "good": { "workspaceId": "ws1", "lifecycle": "idle" },
                "bad": { "pid": "not-a-number" }
            }
        }"#;
        let store = StoreFile::from_json(text).expect("the file still reads");
        assert_eq!(store.sessions.len(), 1);
        assert!(store.sessions.contains_key("good"));
        assert_eq!(store.decode_diagnostics.dropped_count(), 1);
        assert_eq!(store.decode_diagnostics.dropped_paths, vec!["sessions.bad"]);
    }

    #[test]
    fn a_non_object_top_level_is_an_error() {
        assert!(StoreFile::from_json("not json").is_err());
    }

    #[test]
    fn an_empty_object_reads_as_an_empty_store() {
        let store = StoreFile::from_json("{}").expect("parses");
        assert!(store.sessions.is_empty());
        assert_eq!(store.decode_diagnostics.dropped_count(), 0);
    }

    #[test]
    fn promoting_a_new_session_on_the_same_surface_supersedes_the_old_one() {
        let mut store = StoreFile::new();
        store.upsert("s1", record("ws1", "stable-1"), 1_000);
        store.upsert("s2", record("ws1", "stable-1"), 2_000);

        assert!(!store.sessions.contains_key("s1"), "the old session is no longer live");
        assert!(
            store.pending_superseded_cleanup.contains_key("s1"),
            "but stays durable so a retry can still be answered"
        );
        assert!(store.sessions.contains_key("s2"));
    }

    #[test]
    fn a_superseded_record_is_still_findable_but_not_live() {
        let mut store = StoreFile::new();
        store.upsert("s1", record("ws1", "stable-1"), 1_000);
        store.upsert("s2", record("ws1", "stable-1"), 2_000);

        assert!(store.record("s1").is_some(), "a retrying hook needs its record");
        let live: Vec<&String> = store.live_sessions().map(|(id, _)| id).collect();
        assert_eq!(live, vec!["s2"], "but it is not a live claimant");
    }

    #[test]
    fn staleness_is_judged_per_surface_not_per_workspace() {
        // cmux#5908: fork a conversation into a split, and the workspace slot points at the split.
        // A late hook from the original pane must still be recognised as live for *its* surface.
        let mut store = StoreFile::new();
        store.upsert("original", record("ws1", "pane-a"), 1_000);
        store.upsert("forked", record("ws1", "pane-b"), 2_000);

        // The workspace slot now names the fork...
        assert_eq!(
            store.active_sessions_by_workspace.get("ws1").map(|a| a.session_id.as_str()),
            Some("forked")
        );
        // ...but the original is still the owner of its own pane, so its hooks are not stale.
        assert!(!store.is_stale("original", "pane-a"));
        assert!(!store.is_stale("forked", "pane-b"));
        // And a hook from a session that really was replaced in a pane *is* stale.
        assert!(store.is_stale("original", "pane-b"));
    }

    #[test]
    fn a_late_hook_from_a_replaced_session_in_the_same_pane_is_stale() {
        let mut store = StoreFile::new();
        store.upsert("s1", record("ws1", "pane-a"), 1_000);
        store.upsert("s2", record("ws1", "pane-a"), 2_000);
        assert!(store.is_stale("s1", "pane-a"));
        assert!(!store.is_stale("s2", "pane-a"));
    }

    #[test]
    fn the_first_hook_for_a_pane_is_not_stale() {
        // Nothing to contradict it.
        let store = StoreFile::new();
        assert!(!store.is_stale("s1", "pane-a"));
    }

    #[test]
    fn a_surface_resolves_to_its_live_session() {
        let mut store = StoreFile::new();
        store.upsert("s1", record("ws1", "pane-a"), 1_000);
        let (id, found) = store.session_for_surface("pane-a").expect("resolves");
        assert_eq!(id, "s1");
        assert_eq!(found.workspace_id.as_deref(), Some("ws1"));
        assert_eq!(store.session_for_surface("pane-z"), None);
    }

    #[test]
    fn a_superseded_surface_lookup_follows_the_new_session() {
        let mut store = StoreFile::new();
        store.upsert("s1", record("ws1", "pane-a"), 1_000);
        store.upsert("s2", record("ws1", "pane-a"), 2_000);
        assert_eq!(store.session_for_surface("pane-a").map(|(id, _)| id.as_str()), Some("s2"));
    }

    #[test]
    fn a_session_with_no_launch_command_is_not_restorable() {
        // The sanitizer refused the launch form, so hibernating it would lose the session.
        let mut store = StoreFile::new();
        let mut unrestorable = record("ws1", "pane-a");
        unrestorable.launch_command.clear();
        store.upsert("s1", unrestorable, 1_000);
        assert!(!store.is_restorable("s1"));

        store.upsert("s2", record("ws1", "pane-b"), 1_000);
        assert!(store.is_restorable("s2"));
    }

    #[test]
    fn forgetting_a_session_clears_it_from_every_index() {
        let mut store = StoreFile::new();
        store.upsert("s1", record("ws1", "pane-a"), 1_000);
        assert!(store.forget("s1"));
        assert!(store.sessions.is_empty());
        assert!(store.active_sessions_by_surface.is_empty());
        assert!(store.active_sessions_by_workspace.is_empty());
        assert!(!store.forget("s1"), "forgetting twice reports nothing was there");
    }

    #[test]
    fn forgetting_also_reaches_a_superseded_record() {
        let mut store = StoreFile::new();
        store.upsert("s1", record("ws1", "pane-a"), 1_000);
        store.upsert("s2", record("ws1", "pane-a"), 2_000);
        assert!(store.forget("s1"));
        assert!(store.record("s1").is_none());
    }

    #[test]
    fn draining_superseded_records_reports_how_many_went() {
        let mut store = StoreFile::new();
        store.upsert("s1", record("ws1", "pane-a"), 1_000);
        store.upsert("s2", record("ws1", "pane-a"), 2_000);
        assert_eq!(store.drain_superseded(), 1);
        assert_eq!(store.drain_superseded(), 0);
        assert!(store.sessions.contains_key("s2"), "the live session is untouched");
    }

    #[test]
    fn a_launch_command_is_stored_already_sanitized() {
        // Storing raw argv would persist credentials to disk; this test documents the contract by
        // showing the sanitizer running first.
        let captured = ["claude", "--api-key", "sk-secret", "--model", "opus", "a prompt"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>();
        let policy = crate::sanitize::Policy {
            value_options: vec!["--model", "--api-key"],
            dropped_options: vec!["--api-key"],
            ..crate::sanitize::Policy::default()
        };
        let safe = crate::sanitize::preserve_options(&captured[1..], &policy).expect("restorable");

        let mut stored = record("ws1", "pane-a");
        stored.launch_command = safe;
        assert_eq!(stored.launch_command, vec!["--model", "opus"]);
        assert!(
            !stored.launch_command.iter().any(|a| a.contains("sk-secret")),
            "no credential reaches the store"
        );
    }

    #[test]
    fn a_record_omits_absent_fields_from_its_json() {
        // Keeps the file readable and avoids writing nulls a Swift decoder would have to tolerate.
        let text = StoreFile {
            sessions: [("s1".to_owned(), Record::default())].into_iter().collect(),
            ..StoreFile::new()
        }
        .to_json();
        assert!(!text.contains("null"), "{text}");
        assert!(text.contains("\"lifecycle\": \"unknown\""), "{text}");
    }
}
