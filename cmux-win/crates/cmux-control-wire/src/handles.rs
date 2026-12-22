//! Handle refs — the `kind:N` strings the protocol hands to callers.
//!
//! Ports `ControlHandleKind.swift` and `ControlHandleRegistry.swift`.

use std::collections::HashMap;
use uuid::Uuid;

/// The kinds of stable handle ref the v2 protocol mints for app objects.
///
/// Refs render as `<kind>:<ordinal>` — `workspace:3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HandleKind {
    /// A main window.
    Window,
    /// A workspace (tab).
    Workspace,
    /// A workspace group.
    WorkspaceGroup,
    /// A split pane.
    Pane,
    /// A terminal or browser surface.
    Surface,
}

impl HandleKind {
    /// Every kind, in the declaration order the Swift `CaseIterable` produces.
    ///
    /// The order is observable: [`HandleRegistry::uuid_for_ref`] scans kinds in this order.
    pub const ALL: [HandleKind; 5] = [
        HandleKind::Window,
        HandleKind::Workspace,
        HandleKind::WorkspaceGroup,
        HandleKind::Pane,
        HandleKind::Surface,
    ];

    /// The wire spelling. Note `workspace_group` — the one kind whose raw value is not simply the
    /// lowercased case name.
    pub fn as_str(self) -> &'static str {
        match self {
            HandleKind::Window => "window",
            HandleKind::Workspace => "workspace",
            HandleKind::WorkspaceGroup => "workspace_group",
            HandleKind::Pane => "pane",
            HandleKind::Surface => "surface",
        }
    }
}

/// Mints and resolves `kind:N` handle refs.
///
/// Refs are stable for the registry's lifetime. The owner may supply starting ordinals and observe
/// advancement, so a ref minted by an earlier app process cannot be rebound to a *different* object
/// after a restart.
#[derive(Debug, Default)]
pub struct HandleRegistry {
    next_ordinal: HashMap<HandleKind, u64>,
    ref_by_uuid: HashMap<(HandleKind, Uuid), String>,
    uuid_by_ref: HashMap<(HandleKind, String), Uuid>,
    topology_refresh_needed: bool,
    /// Ordinals observed since construction, for the owner to persist.
    advanced: Vec<(HandleKind, u64)>,
}

impl HandleRegistry {
    /// An empty registry with every kind starting at ordinal 1.
    pub fn new() -> Self {
        Self::with_starting_ordinals(&[])
    }

    /// A registry with per-kind starting ordinals, for restoring persisted state.
    ///
    /// Values below 1 are clamped to 1, preserving the Swift's `max(1, …)`.
    pub fn with_starting_ordinals(starting: &[(HandleKind, u64)]) -> Self {
        let mut next_ordinal = HashMap::new();
        for kind in HandleKind::ALL {
            let start = starting
                .iter()
                .find(|(k, _)| *k == kind)
                .map_or(1, |(_, v)| *v)
                .max(1);
            next_ordinal.insert(kind, start);
        }
        Self {
            next_ordinal,
            ref_by_uuid: HashMap::new(),
            uuid_by_ref: HashMap::new(),
            // Starts true: nothing has been swept yet.
            topology_refresh_needed: true,
            advanced: Vec::new(),
        }
    }

    /// The ref for an object, minting the next `kind:ordinal` on first sight.
    pub fn ensure_ref(&mut self, kind: HandleKind, uuid: Uuid) -> String {
        if let Some(existing) = self.ref_by_uuid.get(&(kind, uuid)) {
            return existing.clone();
        }
        let next = self.next_ordinal.get(&kind).copied().unwrap_or(1);
        let handle = format!("{}:{}", kind.as_str(), next);
        self.ref_by_uuid.insert((kind, uuid), handle.clone());
        self.uuid_by_ref.insert((kind, handle.clone()), uuid);
        let advanced = next + 1;
        self.next_ordinal.insert(kind, advanced);
        self.advanced.push((kind, advanced));
        handle
    }

    /// The ref already minted for an object, without minting one.
    pub fn existing_ref(&self, kind: HandleKind, uuid: Uuid) -> Option<&str> {
        self.ref_by_uuid.get(&(kind, uuid)).map(String::as_str)
    }

    /// Forget the ref minted for an object — e.g. when a surface closes.
    ///
    /// Ordinals are **never reused**: a later [`Self::ensure_ref`] for the same identity mints a
    /// *fresh* ref. Reuse would let a script holding `surface:4` act on an unrelated surface that
    /// happened to inherit the number, which is the worst class of bug this protocol can have.
    pub fn remove_ref(&mut self, kind: HandleKind, uuid: Uuid) {
        if let Some(handle) = self.ref_by_uuid.remove(&(kind, uuid)) {
            self.uuid_by_ref.remove(&(kind, handle));
        }
    }

    /// Resolve a ref back to the identity it was minted for.
    ///
    /// `tab:N` is accepted as an alias for `surface:N` in tab-facing APIs, matching the Swift
    /// resolver — trimmed and lowercased before the alias check.
    pub fn uuid_for_ref(&self, handle: &str) -> Option<Uuid> {
        for kind in HandleKind::ALL {
            if let Some(id) = self.uuid_by_ref.get(&(kind, handle.to_owned())) {
                return Some(*id);
            }
        }
        let trimmed = handle.trim().to_lowercase();
        let ordinal = trimmed.strip_prefix("tab:")?;
        // Swift uses `Int(...)`, which rejects a non-numeric remainder.
        ordinal.parse::<u64>().ok()?;
        self.uuid_by_ref
            .get(&(HandleKind::Surface, format!("surface:{ordinal}")))
            .copied()
    }

    /// Whether a fallback topology sweep is currently needed.
    ///
    /// Minting a ref does **not** reopen the claim: the command that minted it already made it
    /// resolvable. Only an external membership change does, so a script repeatedly probing a stale
    /// ref cannot make the server rescan the whole app on every poll.
    pub fn needs_topology_refresh(&self) -> bool {
        self.topology_refresh_needed
    }

    /// Record that the live topology has been swept.
    pub fn mark_topology_refresh_completed(&mut self) {
        self.topology_refresh_needed = false;
    }

    /// Reopen the sweep claim after an external topology mutation.
    pub fn invalidate_topology_refresh(&mut self) {
        self.topology_refresh_needed = true;
    }

    /// Ordinal advancements since construction, for the owner to persist.
    pub fn advancements(&self) -> &[(HandleKind, u64)] {
        &self.advanced
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_workspace_group_spelling_is_snake_case() {
        // The one kind whose wire form is not the lowercased case name. Getting this wrong produces
        // `workspacegroup:1`, which no client would resolve.
        assert_eq!(HandleKind::WorkspaceGroup.as_str(), "workspace_group");
        assert_eq!(HandleKind::ALL.len(), 5);
    }

    #[test]
    fn refs_start_at_one_and_count_up_per_kind() {
        let mut registry = HandleRegistry::new();
        assert_eq!(registry.ensure_ref(HandleKind::Pane, Uuid::new_v4()), "pane:1");
        assert_eq!(registry.ensure_ref(HandleKind::Pane, Uuid::new_v4()), "pane:2");
        // Kinds have independent counters.
        assert_eq!(
            registry.ensure_ref(HandleKind::Surface, Uuid::new_v4()),
            "surface:1"
        );
    }

    #[test]
    fn ensure_ref_is_idempotent_for_the_same_identity() {
        let mut registry = HandleRegistry::new();
        let id = Uuid::new_v4();
        let first = registry.ensure_ref(HandleKind::Window, id);
        let second = registry.ensure_ref(HandleKind::Window, id);
        assert_eq!(first, second);
        // And an idempotent lookup must not burn an ordinal.
        assert_eq!(registry.ensure_ref(HandleKind::Window, Uuid::new_v4()), "window:2");
    }

    #[test]
    fn ordinals_are_never_reused_after_removal() {
        // The load-bearing one. If `surface:1` were reissued to a different surface, a script
        // holding the old ref would silently act on the wrong object.
        let mut registry = HandleRegistry::new();
        let first = Uuid::new_v4();
        assert_eq!(registry.ensure_ref(HandleKind::Surface, first), "surface:1");
        registry.remove_ref(HandleKind::Surface, first);
        assert_eq!(registry.existing_ref(HandleKind::Surface, first), None);
        assert_eq!(registry.uuid_for_ref("surface:1"), None);

        let second = Uuid::new_v4();
        assert_eq!(registry.ensure_ref(HandleKind::Surface, second), "surface:2");
        // Even the *same* identity returning gets a fresh ref, not its old one.
        assert_eq!(registry.ensure_ref(HandleKind::Surface, first), "surface:3");
    }

    #[test]
    fn removing_an_unknown_identity_is_a_no_op() {
        let mut registry = HandleRegistry::new();
        registry.remove_ref(HandleKind::Pane, Uuid::new_v4());
        assert_eq!(registry.ensure_ref(HandleKind::Pane, Uuid::new_v4()), "pane:1");
    }

    #[test]
    fn a_ref_resolves_back_to_its_identity() {
        let mut registry = HandleRegistry::new();
        let id = Uuid::new_v4();
        let handle = registry.ensure_ref(HandleKind::Workspace, id);
        assert_eq!(registry.uuid_for_ref(&handle), Some(id));
        assert_eq!(registry.uuid_for_ref("workspace:99"), None);
        assert_eq!(registry.uuid_for_ref("nonsense"), None);
    }

    #[test]
    fn tab_refs_alias_surface_refs() {
        let mut registry = HandleRegistry::new();
        let id = Uuid::new_v4();
        registry.ensure_ref(HandleKind::Surface, id);
        for spelling in ["tab:1", "TAB:1", "  tab:1  ", "Tab:1"] {
            assert_eq!(registry.uuid_for_ref(spelling), Some(id), "{spelling}");
        }
        assert_eq!(registry.uuid_for_ref("tab:2"), None);
        assert_eq!(registry.uuid_for_ref("tab:abc"), None);
        assert_eq!(registry.uuid_for_ref("tab:"), None);
    }

    #[test]
    fn the_tab_alias_does_not_work_in_reverse() {
        // `surface:N` aliases `tab:N`, not the other way round: there is no `tab` handle kind, so a
        // pane or window ref must never be reachable through the alias path.
        let mut registry = HandleRegistry::new();
        let id = Uuid::new_v4();
        registry.ensure_ref(HandleKind::Pane, id);
        assert_eq!(registry.uuid_for_ref("tab:1"), None);
    }

    #[test]
    fn starting_ordinals_restore_persisted_state() {
        // After a restart, refs must not be rebound: resuming at the persisted ordinal is what
        // stops `surface:1` from naming a different surface than it did before.
        let mut registry = HandleRegistry::with_starting_ordinals(&[
            (HandleKind::Surface, 7),
            (HandleKind::Pane, 0), // clamped to 1
        ]);
        assert_eq!(
            registry.ensure_ref(HandleKind::Surface, Uuid::new_v4()),
            "surface:7"
        );
        assert_eq!(registry.ensure_ref(HandleKind::Pane, Uuid::new_v4()), "pane:1");
        assert_eq!(
            registry.ensure_ref(HandleKind::Window, Uuid::new_v4()),
            "window:1"
        );
    }

    #[test]
    fn advancement_is_reported_for_persistence_but_not_for_idempotent_lookups() {
        let mut registry = HandleRegistry::new();
        let id = Uuid::new_v4();
        registry.ensure_ref(HandleKind::Pane, id);
        assert_eq!(registry.advancements(), &[(HandleKind::Pane, 2)]);
        registry.ensure_ref(HandleKind::Pane, id);
        assert_eq!(
            registry.advancements().len(),
            1,
            "an idempotent lookup must not report an advancement"
        );
    }

    #[test]
    fn a_fresh_registry_wants_a_topology_sweep() {
        let mut registry = HandleRegistry::new();
        assert!(registry.needs_topology_refresh());
        registry.mark_topology_refresh_completed();
        assert!(!registry.needs_topology_refresh());
        registry.invalidate_topology_refresh();
        assert!(registry.needs_topology_refresh());
    }

    #[test]
    fn minting_a_ref_does_not_reopen_the_sweep_claim() {
        // Otherwise a client polling a stale ref would force a full app rescan on every call.
        let mut registry = HandleRegistry::new();
        registry.mark_topology_refresh_completed();
        registry.ensure_ref(HandleKind::Surface, Uuid::new_v4());
        assert!(!registry.needs_topology_refresh());
    }
}
