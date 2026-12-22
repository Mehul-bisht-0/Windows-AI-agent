//! What the sidebar shows for each workspace, and the mutations v1 telemetry applies to it.
//!
//! Study [03](../../../../cmux-study/03-macos-app-modules.md) §4. One [`WorkspaceTelemetry`] per
//! workspace; most fields are set by a `report_*` command and cleared by its `clear_*` twin.

use std::collections::BTreeMap;
use uuid::Uuid;

/// How many log lines a workspace retains.
///
/// Bounded because `log` is called from shell hooks and agent wrappers with no rate limit of their
/// own — an agent in a retry loop would otherwise grow this without end for the lifetime of the app.
pub const LOG_CAPACITY: usize = 500;

/// How many metadata blocks a workspace retains.
pub const META_BLOCK_CAPACITY: usize = 64;

/// Git state for one workspace.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitState {
    /// Branch name, or a short commit when detached.
    pub branch: String,
    /// Whether the working tree has uncommitted changes.
    pub dirty: bool,
}

/// Pull-request state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PrState {
    /// The PR number as text — it is displayed, never arithmetic.
    pub number: String,
    /// `open`, `merged`, `closed`, `draft`.
    pub state: String,
    /// Title, when the integration supplied one.
    pub title: Option<String>,
    /// Review decision from `report_review`.
    pub review: Option<String>,
    /// The last `report_pr_action` value — what CI or a reviewer is waiting on.
    pub action: Option<String>,
}

/// A progress indicator.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Progress {
    /// Completed units.
    pub current: f64,
    /// Total units. Zero means indeterminate, which is a legitimate state — an agent that knows it
    /// is working but not how much is left.
    pub total: f64,
}

impl Progress {
    /// The fraction complete, or `None` when indeterminate.
    pub fn fraction(self) -> Option<f64> {
        (self.total > 0.0).then(|| (self.current / self.total).clamp(0.0, 1.0))
    }
}

/// One workspace's sidebar state.
#[derive(Debug, Clone, Default)]
pub struct WorkspaceTelemetry {
    /// Working directory, from `report_pwd`.
    pub cwd: Option<String>,
    /// Controlling terminal / shell PID, from `report_tty`.
    pub tty: Option<String>,
    /// `idle`, `running`, …, from `report_shell_state`.
    pub shell_state: Option<String>,
    /// Git branch and dirty flag.
    pub git: Option<GitState>,
    /// Pull-request state.
    pub pr: Option<PrState>,
    /// Listening ports, as reported or scanned.
    pub ports: Vec<u16>,
    /// Free-text status by key, from `set_status`.
    pub status: BTreeMap<String, String>,
    /// Arbitrary metadata by key, from `report_meta`.
    pub meta: BTreeMap<String, String>,
    /// Named multi-line blocks, from `report_meta_block`.
    pub meta_blocks: BTreeMap<String, String>,
    /// Log lines, newest last, capped at [`LOG_CAPACITY`].
    pub log: Vec<String>,
    /// Progress indicator.
    pub progress: Option<Progress>,
    /// Agent PIDs by key, from `set_agent_pid`.
    pub agent_pids: BTreeMap<String, u32>,
    /// Agent lifecycle state, from `set_agent_lifecycle`.
    pub agent_lifecycle: Option<String>,
    /// Whether the agent is hibernated.
    pub hibernated: bool,
}

impl WorkspaceTelemetry {
    /// Append a log line, evicting the oldest past [`LOG_CAPACITY`].
    pub fn push_log(&mut self, line: impl Into<String>) {
        self.log.push(line.into());
        if self.log.len() > LOG_CAPACITY {
            // Drain from the front rather than clearing: losing the newest lines would be worse than
            // losing the oldest, and clearing entirely would discard the context an agent just wrote.
            let excess = self.log.len() - LOG_CAPACITY;
            self.log.drain(..excess);
        }
    }

    /// Set a metadata block, evicting the lexically-first past [`META_BLOCK_CAPACITY`].
    pub fn set_meta_block(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        self.meta_blocks.insert(key.clone(), value.into());
        while self.meta_blocks.len() > META_BLOCK_CAPACITY {
            // `BTreeMap` has no insertion order, so eviction is by key. Deterministic, which matters
            // more here than recency: an unbounded map is the actual bug being prevented.
            let Some(first) = self.meta_blocks.keys().next().cloned() else {
                break;
            };
            if first == key {
                // Never evict the key just written — that would make the write a silent no-op.
                let Some(second) = self.meta_blocks.keys().nth(1).cloned() else {
                    break;
                };
                self.meta_blocks.remove(&second);
            } else {
                self.meta_blocks.remove(&first);
            }
        }
    }

    /// Whether anything at all has been reported.
    pub fn is_empty(&self) -> bool {
        self.cwd.is_none()
            && self.tty.is_none()
            && self.shell_state.is_none()
            && self.git.is_none()
            && self.pr.is_none()
            && self.ports.is_empty()
            && self.status.is_empty()
            && self.meta.is_empty()
            && self.meta_blocks.is_empty()
            && self.log.is_empty()
            && self.progress.is_none()
            && self.agent_pids.is_empty()
            && self.agent_lifecycle.is_none()
            && !self.hibernated
    }
}

/// Telemetry for every workspace.
#[derive(Debug, Default)]
pub struct SidebarStore {
    workspaces: BTreeMap<Uuid, WorkspaceTelemetry>,
}

impl SidebarStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// A workspace's telemetry, creating it on first write.
    pub fn entry(&mut self, workspace: Uuid) -> &mut WorkspaceTelemetry {
        self.workspaces.entry(workspace).or_default()
    }

    /// A workspace's telemetry, without creating it.
    ///
    /// Reads must not create: `list_status` on an unknown workspace should report nothing, not
    /// silently allocate a row that then appears in the sidebar.
    pub fn get(&self, workspace: Uuid) -> Option<&WorkspaceTelemetry> {
        self.workspaces.get(&workspace)
    }

    /// Drop a workspace's telemetry entirely, e.g. when it closes.
    pub fn remove(&mut self, workspace: Uuid) {
        self.workspaces.remove(&workspace);
    }

    /// How many workspaces have telemetry.
    pub fn len(&self) -> usize {
        self.workspaces.len()
    }

    /// Whether any workspace has telemetry.
    pub fn is_empty(&self) -> bool {
        self.workspaces.is_empty()
    }

    /// Every workspace with telemetry.
    pub fn workspaces(&self) -> impl Iterator<Item = (&Uuid, &WorkspaceTelemetry)> {
        self.workspaces.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_does_not_create_a_workspace_row() {
        // Otherwise `list_status --tab=<stale uuid>` would conjure an empty sidebar row for a
        // workspace that no longer exists.
        let store = SidebarStore::new();
        assert!(store.get(Uuid::new_v4()).is_none());
        assert!(store.is_empty());
    }

    #[test]
    fn a_write_creates_the_row() {
        let mut store = SidebarStore::new();
        let id = Uuid::new_v4();
        store.entry(id).cwd = Some("C:\\work".into());
        assert_eq!(store.get(id).unwrap().cwd.as_deref(), Some("C:\\work"));
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn the_log_is_bounded_and_keeps_the_newest_lines() {
        // `log` is called by shell hooks and agent wrappers with no rate limit of their own. An agent
        // in a retry loop would grow this forever.
        let mut telemetry = WorkspaceTelemetry::default();
        for i in 0..(LOG_CAPACITY + 50) {
            telemetry.push_log(format!("line {i}"));
        }
        assert_eq!(telemetry.log.len(), LOG_CAPACITY);
        assert_eq!(
            telemetry.log.last().unwrap(),
            &format!("line {}", LOG_CAPACITY + 49),
            "the newest line must survive"
        );
        assert_eq!(
            telemetry.log.first().unwrap(),
            "line 50",
            "the oldest lines are the ones evicted"
        );
    }

    #[test]
    fn meta_blocks_are_bounded() {
        let mut telemetry = WorkspaceTelemetry::default();
        for i in 0..(META_BLOCK_CAPACITY + 10) {
            telemetry.set_meta_block(format!("key{i:03}"), "body");
        }
        assert_eq!(telemetry.meta_blocks.len(), META_BLOCK_CAPACITY);
    }

    #[test]
    fn eviction_never_drops_the_block_just_written() {
        // The subtle one: evicting by lexical order could remove the key being inserted, turning the
        // write into a silent no-op that a caller cannot detect.
        let mut telemetry = WorkspaceTelemetry::default();
        for i in 1..=META_BLOCK_CAPACITY {
            telemetry.set_meta_block(format!("key{i:03}"), "body");
        }
        // "aaa" sorts before every existing key, so a naive "evict the first" would evict it.
        telemetry.set_meta_block("aaa", "just written");
        assert_eq!(
            telemetry.meta_blocks.get("aaa").map(String::as_str),
            Some("just written")
        );
        assert_eq!(telemetry.meta_blocks.len(), META_BLOCK_CAPACITY);
    }

    #[test]
    fn progress_reports_a_fraction_only_when_determinate() {
        // Total zero is a legitimate state — an agent that knows it is working but not how much is
        // left. Treating it as 0% complete would show a stalled bar.
        assert_eq!(
            Progress {
                current: 1.0,
                total: 4.0
            }
            .fraction(),
            Some(0.25)
        );
        assert_eq!(
            Progress {
                current: 3.0,
                total: 0.0
            }
            .fraction(),
            None
        );
    }

    #[test]
    fn progress_is_clamped_rather_than_overflowing_the_bar() {
        assert_eq!(
            Progress {
                current: 9.0,
                total: 4.0
            }
            .fraction(),
            Some(1.0)
        );
        assert_eq!(
            Progress {
                current: -1.0,
                total: 4.0
            }
            .fraction(),
            Some(0.0)
        );
    }

    #[test]
    fn a_fresh_workspace_reports_itself_empty() {
        assert!(WorkspaceTelemetry::default().is_empty());
        let telemetry = WorkspaceTelemetry {
            hibernated: true,
            ..Default::default()
        };
        assert!(!telemetry.is_empty(), "hibernation alone is state worth showing");
    }

    #[test]
    fn removing_a_workspace_drops_its_telemetry() {
        let mut store = SidebarStore::new();
        let id = Uuid::new_v4();
        store.entry(id).cwd = Some("C:\\work".into());
        store.remove(id);
        assert!(store.get(id).is_none());
        assert!(store.is_empty());
    }
}
