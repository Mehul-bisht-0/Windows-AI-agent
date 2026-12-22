//! The notification store: one store fed by all four sources, with the unread indexes the ring,
//! the sidebar badges and jump-to-unread all read.
//!
//! Ports `TerminalNotificationStore.swift` (3,099 lines) and its `+Mute`, `+FocusState` and
//! `+MemoryPressure` extensions.

use crate::payload::{is_machine_payload, Origin};
use std::collections::BTreeMap;
use uuid::Uuid;

/// How many entries the store retains before evicting the oldest.
///
/// `+MemoryPressure` exists because notifications accumulate for the life of the app and OSC 9 can
/// fire once per command in a build loop. Bounded here rather than only under pressure, so the
/// steady state is bounded too.
pub const CAPACITY: usize = 2_000;

/// Which of the four ingress paths produced a notification.
///
/// Study [04] Flow B: "one notification store fed by all four sources". Keeping the source on the
/// entry is what lets the exit check assert that a `cmux notify` and an OSC 9 reach the *same* store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// OSC 9, OSC 777 or OSC 99 from a PTY.
    ///
    /// OSC 99 is a **cmux fork addition** to ghostty, so a non-ghostty engine must implement it.
    Osc,
    /// `cmux notify` over the socket.
    Cli,
    /// `agent.hook.enqueue` — an agent hook reporting.
    AgentHook,
    /// `feed.push` — a Feed card.
    Feed,
}

impl Source {
    /// Whether this source's text is screened by [`crate::is_machine_payload`].
    ///
    /// ⚠️ **The filter is scoped, and scoping it is the faithful behaviour.** On macOS
    /// `isMachinePayload` is a method on `GhosttyDesktopNotificationRequest` — it guards the
    /// *desktop-notification request* path, where title and body are free text written by whatever
    /// program happens to be running in a pane. Its job is to stop an agent's JSON blob becoming a
    /// banner.
    ///
    /// A [`Source::Feed`] notification is not that. Its body is a tool-input payload that is
    /// *legitimately* JSON, and the Feed renders a structured card from typed fields rather than
    /// pasting the text into a banner. Screening it would reject exactly the notifications that
    /// matter most — an agent blocked on a permission request.
    ///
    /// Caught by sprint 5's exit check: `feed.push` with `payload = {"tool":"Bash"}` raised no
    /// notification at all, because an unconditional filter classified a real card as machine noise.
    pub fn is_free_text(self) -> bool {
        match self {
            // Program-controlled free text. Screened.
            Source::Osc | Source::Cli => true,
            // Structured and authenticated. Not screened.
            Source::AgentHook | Source::Feed => false,
        }
    }

    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Osc => "osc",
            Self::Cli => "cli",
            Self::AgentHook => "agent_hook",
            Self::Feed => "feed",
        }
    }
}

/// A notification as submitted.
#[derive(Debug, Clone)]
pub struct Notification {
    /// The workspace it is attributed to.
    pub workspace: Uuid,
    /// The surface, when one is known.
    ///
    /// Optional because a workspace-level notification has no surface — and because a surface-scoped
    /// one must still be delivered if its surface has since moved workspaces.
    pub surface: Option<Uuid>,
    /// Title.
    pub title: String,
    /// Body.
    pub body: String,
    /// Host-owned text, e.g. a machine name. The terminal protocol carries no subtitle.
    pub subtitle: String,
    /// Which ingress produced it.
    pub source: Source,
    /// Where it came from.
    pub origin: Origin,
    /// Whether it is an agent asking for attention, which the ring and the Feed treat specially.
    pub agent_attention: bool,
}

impl Notification {
    /// A local CLI notification, for tests and for `cmux notify`.
    pub fn local(workspace: Uuid, title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            workspace,
            surface: None,
            title: title.into(),
            body: body.into(),
            subtitle: String::new(),
            source: Source::Cli,
            origin: Origin::Local,
            agent_attention: false,
        }
    }
}

/// A stored notification.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Stable identity, returned by `cmux notify` so a script can clear it later.
    pub id: Uuid,
    /// What was submitted.
    pub notification: Notification,
    /// Whether it has been seen.
    pub read: bool,
    /// Monotonic arrival order, so jump-to-unread is deterministic.
    pub sequence: u64,
}

/// Whether a workspace suppresses delivery.
///
/// Workspace-scoped, and checked at **one** seam. `+Mute`'s doc says why: "Keeping the gate here
/// prevents a context menu from accidentally muting only one delivery path."
#[derive(Debug, Default)]
pub struct MuteState {
    muted: std::collections::BTreeSet<Uuid>,
}

impl MuteState {
    /// Mute or unmute a workspace.
    pub fn set(&mut self, workspace: Uuid, muted: bool) {
        if muted {
            self.muted.insert(workspace);
        } else {
            self.muted.remove(&workspace);
        }
    }

    /// Whether a workspace is muted.
    ///
    /// A workspace that is not known is **unmuted**: "Missing workspaces are treated as unmuted so a
    /// stale menu action cannot hide notifications for a newly-created workspace."
    pub fn is_muted(&self, workspace: Uuid) -> bool {
        self.muted.contains(&workspace)
    }
}

/// Why a submission did not become an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    /// The text looked like machine output.
    MachinePayload,
    /// The owning workspace is muted.
    Muted,
    /// A remote origin tried to address a workspace it does not own.
    ///
    /// `Origin::SshRelay` is documented as "confined to the workspace that owns the relay". Without
    /// this check a remote host could raise notifications against any workspace.
    ForeignWorkspace,
}

/// One store for every source.
#[derive(Debug, Default)]
pub struct Store {
    entries: Vec<Entry>,
    mute: MuteState,
    next_sequence: u64,
    /// Surfaces that have moved, mapped to their current workspace.
    ///
    /// A surface-scoped notification "follows a moved surface, so the check must use its current
    /// owner before policy hooks run".
    surface_owner: BTreeMap<Uuid, Uuid>,
}

impl Store {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Mute state, for the one gate every producer passes through.
    pub fn mute_mut(&mut self) -> &mut MuteState {
        &mut self.mute
    }

    /// Record that a surface now lives in `workspace`.
    pub fn set_surface_owner(&mut self, surface: Uuid, workspace: Uuid) {
        self.surface_owner.insert(surface, workspace);
    }

    /// The workspace a notification should actually be delivered to.
    ///
    /// Resolves a moved surface to its live owner, matching
    /// `notificationMuteAdmissionTabID(claimedTabId:surfaceId:retargetsToLiveSurfaceOwner:)` — and
    /// critically, this happens **before** the mute check, so a surface moved into a muted workspace
    /// is suppressed and one moved out of it is not.
    pub fn delivery_workspace(&self, notification: &Notification) -> Uuid {
        notification
            .surface
            .and_then(|surface| self.surface_owner.get(&surface).copied())
            .unwrap_or(notification.workspace)
    }

    /// Submit a notification.
    ///
    /// Returns the new entry's id, or why it was rejected.
    pub fn submit(&mut self, notification: Notification) -> Result<Uuid, Rejection> {
        if notification.source.is_free_text()
            && is_machine_payload(&notification.title, &notification.body)
        {
            return Err(Rejection::MachinePayload);
        }
        // A relay may only address the workspace that owns it.
        if let Origin::SshRelay { owner_workspace } = &notification.origin {
            let claimed = self.delivery_workspace(&notification).to_string();
            if !owner_workspace.eq_ignore_ascii_case(&claimed) {
                return Err(Rejection::ForeignWorkspace);
            }
        }
        let target = self.delivery_workspace(&notification);
        if self.mute.is_muted(target) {
            return Err(Rejection::Muted);
        }

        let id = Uuid::new_v4();
        self.next_sequence += 1;
        self.entries.push(Entry {
            id,
            notification,
            read: false,
            sequence: self.next_sequence,
        });
        if self.entries.len() > CAPACITY {
            // Oldest first. Dropping the newest would hide the thing that just happened.
            let excess = self.entries.len() - CAPACITY;
            self.entries.drain(..excess);
        }
        Ok(id)
    }

    /// Total unread across every workspace — the count an app badge shows.
    pub fn unread_count(&self) -> usize {
        self.entries.iter().filter(|e| !e.read).count()
    }

    /// Unread count for one workspace — a sidebar badge.
    pub fn unread_for_workspace(&self, workspace: Uuid) -> usize {
        self.entries
            .iter()
            .filter(|e| !e.read && self.delivery_workspace(&e.notification) == workspace)
            .count()
    }

    /// Whether a surface has anything unread — what lights the blue ring.
    pub fn surface_has_unread(&self, surface: Uuid) -> bool {
        self.entries
            .iter()
            .any(|e| !e.read && e.notification.surface == Some(surface))
    }

    /// Mark one entry read.
    pub fn mark_read(&mut self, id: Uuid) -> bool {
        match self.entries.iter_mut().find(|e| e.id == id) {
            Some(entry) => {
                let changed = !entry.read;
                entry.read = true;
                changed
            }
            None => false,
        }
    }

    /// Mark every entry for a surface read — what focusing a pane does.
    pub fn mark_surface_read(&mut self, surface: Uuid) -> usize {
        let mut count = 0;
        for entry in &mut self.entries {
            if !entry.read && entry.notification.surface == Some(surface) {
                entry.read = true;
                count += 1;
            }
        }
        count
    }

    /// The oldest unread entry — where jump-to-unread goes first.
    ///
    /// Oldest, not newest: the point is to work *through* a backlog, and jumping to the newest would
    /// make repeated presses revisit the same one.
    pub fn oldest_unread(&self) -> Option<&Entry> {
        self.entries.iter().filter(|e| !e.read).min_by_key(|e| e.sequence)
    }

    /// The next unread entry after `sequence`, wrapping — what repeated jump-to-unread cycles.
    pub fn next_unread_after(&self, sequence: u64) -> Option<&Entry> {
        self.entries
            .iter()
            .filter(|e| !e.read && e.sequence > sequence)
            .min_by_key(|e| e.sequence)
            .or_else(|| self.oldest_unread())
    }

    /// Every entry, oldest first.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// One entry by id.
    pub fn get(&self, id: Uuid) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// Drop every entry for a workspace.
    pub fn clear_workspace(&mut self, workspace: Uuid) -> usize {
        let before = self.entries.len();
        let owner: Vec<Uuid> = self
            .entries
            .iter()
            .map(|e| self.delivery_workspace(&e.notification))
            .collect();
        let mut index = 0;
        self.entries.retain(|_| {
            let keep = owner[index] != workspace;
            index += 1;
            keep
        });
        before - self.entries.len()
    }

    /// Drop every entry.
    pub fn clear_all(&mut self) -> usize {
        let count = self.entries.len();
        self.entries.clear();
        count
    }

    /// Drop one entry by id. Returns whether it was there.
    ///
    /// Distinct from [`Store::mark_read`]: dismissing removes the row from the panel entirely, where
    /// marking read only stops it counting toward the ring.
    pub fn dismiss(&mut self, id: Uuid) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        before != self.entries.len()
    }

    /// Re-sync surface-scoped entries against the live topology.
    ///
    /// `is_live` answers "does this surface still exist?". Two things happen:
    ///
    /// - An entry whose surface is gone is **rebound to the workspace it was delivered to** rather
    ///   than dropped. This mirrors `rebindSurfaceNotifications`
    ///   (`TerminalNotificationStore.swift:2400`): closing a pane must not silently delete the
    ///   notification that told you the build failed in it. It loses its click target, not its row.
    /// - The owner index is pruned of dead surfaces, so a recycled surface UUID cannot inherit a
    ///   stale workspace.
    ///
    /// Returns `(rebound, forgotten)`.
    pub fn reconcile(&mut self, is_live: impl Fn(Uuid) -> bool) -> (usize, usize) {
        let mut rebound = 0;
        for entry in &mut self.entries {
            if let Some(surface) = entry.notification.surface
                && !is_live(surface) {
                    // Resolve through the owner index *before* clearing the surface, so the entry
                    // keeps the workspace it would actually have been delivered to.
                    if let Some(owner) = self.surface_owner.get(&surface) {
                        entry.notification.workspace = *owner;
                    }
                    entry.notification.surface = None;
                    rebound += 1;
                }
        }
        let before = self.surface_owner.len();
        self.surface_owner.retain(|surface, _| is_live(*surface));
        (rebound, before - self.surface_owner.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> Uuid {
        Uuid::new_v4()
    }

    #[test]
    fn all_four_sources_reach_the_same_store() {
        // Study 04 Flow B: "one notification store fed by all four sources". The exit check turns on
        // this — traces #1 (`cmux notify`) and #2 (OSC 9) must land in the same place.
        let mut store = Store::new();
        let ws = workspace();
        for source in [Source::Osc, Source::Cli, Source::AgentHook, Source::Feed] {
            let notification = Notification {
                source,
                ..Notification::local(ws, "t", "b")
            };
            store.submit(notification).expect("accepted");
        }
        assert_eq!(store.entries().len(), 4);
        assert_eq!(store.unread_count(), 4);
        let sources: Vec<Source> = store.entries().iter().map(|e| e.notification.source).collect();
        assert_eq!(
            sources,
            vec![Source::Osc, Source::Cli, Source::AgentHook, Source::Feed]
        );
    }

    #[test]
    fn source_spellings_are_stable() {
        assert_eq!(Source::Osc.as_str(), "osc");
        assert_eq!(Source::Cli.as_str(), "cli");
        assert_eq!(Source::AgentHook.as_str(), "agent_hook");
        assert_eq!(Source::Feed.as_str(), "feed");
    }

    #[test]
    fn a_machine_payload_is_rejected_before_it_becomes_an_entry() {
        // The body becomes sidebar text and can run policy hooks.
        let mut store = Store::new();
        let notification = Notification::local(workspace(), "ok", r#"{"event":"x""#);
        assert_eq!(store.submit(notification), Err(Rejection::MachinePayload));
        assert!(store.entries().is_empty());
    }

    #[test]
    fn a_muted_workspace_suppresses_delivery_at_one_seam() {
        // "Keeping the gate here prevents a context menu from accidentally muting only one delivery
        // path" — so every source passes the same check.
        let mut store = Store::new();
        let ws = workspace();
        store.mute_mut().set(ws, true);
        for source in [Source::Osc, Source::Cli, Source::AgentHook, Source::Feed] {
            let notification = Notification {
                source,
                ..Notification::local(ws, "t", "b")
            };
            assert_eq!(store.submit(notification), Err(Rejection::Muted), "{source:?}");
        }
    }

    #[test]
    fn an_unknown_workspace_is_unmuted() {
        // "Missing workspaces are treated as unmuted so a stale menu action cannot hide notifications
        // for a newly-created workspace."
        let mute = MuteState::default();
        assert!(!mute.is_muted(workspace()));
    }

    #[test]
    fn unmuting_restores_delivery() {
        let mut store = Store::new();
        let ws = workspace();
        store.mute_mut().set(ws, true);
        assert!(store.submit(Notification::local(ws, "t", "b")).is_err());
        store.mute_mut().set(ws, false);
        assert!(store.submit(Notification::local(ws, "t", "b")).is_ok());
    }

    #[test]
    fn a_surface_scoped_notification_follows_a_moved_surface() {
        // "Surface-scoped local notifications follow a moved surface, so the check must use its
        // current owner before policy hooks run." Delivering to the claimed workspace would put the
        // notification on a pane the surface no longer lives in.
        let mut store = Store::new();
        let (old, new, surface) = (workspace(), workspace(), Uuid::new_v4());
        store.set_surface_owner(surface, new);
        let notification = Notification {
            surface: Some(surface),
            workspace: old,
            ..Notification::local(old, "t", "b")
        };
        store.submit(notification).expect("accepted");
        assert_eq!(store.unread_for_workspace(new), 1);
        assert_eq!(store.unread_for_workspace(old), 0);
    }

    #[test]
    fn the_mute_check_uses_the_live_owner_not_the_claimed_one() {
        // The ordering that matters: resolve the moved surface *first*, then check mute. Checking
        // mute against the claimed workspace would deliver into a muted one.
        let mut store = Store::new();
        let (old, new, surface) = (workspace(), workspace(), Uuid::new_v4());
        store.set_surface_owner(surface, new);
        store.mute_mut().set(new, true);
        let notification = Notification {
            surface: Some(surface),
            workspace: old,
            ..Notification::local(old, "t", "b")
        };
        assert_eq!(store.submit(notification), Err(Rejection::Muted));
    }

    #[test]
    fn an_ssh_relay_cannot_address_a_workspace_it_does_not_own() {
        // `Origin::SshRelay` is documented as "confined to the workspace that owns the relay".
        // Without this, a remote host could raise notifications against any workspace.
        let mut store = Store::new();
        let (owner, other) = (workspace(), workspace());
        let foreign = Notification {
            origin: Origin::SshRelay {
                owner_workspace: owner.to_string(),
            },
            ..Notification::local(other, "t", "b")
        };
        assert_eq!(store.submit(foreign), Err(Rejection::ForeignWorkspace));

        let legitimate = Notification {
            origin: Origin::SshRelay {
                owner_workspace: owner.to_string(),
            },
            ..Notification::local(owner, "t", "b")
        };
        assert!(store.submit(legitimate).is_ok());
    }

    #[test]
    fn the_ring_lights_for_a_surface_with_anything_unread() {
        let mut store = Store::new();
        let (ws, surface) = (workspace(), Uuid::new_v4());
        assert!(!store.surface_has_unread(surface));
        let notification = Notification {
            surface: Some(surface),
            ..Notification::local(ws, "t", "b")
        };
        store.submit(notification).expect("accepted");
        assert!(store.surface_has_unread(surface));
    }

    #[test]
    fn focusing_a_surface_clears_its_ring() {
        let mut store = Store::new();
        let (ws, surface) = (workspace(), Uuid::new_v4());
        for _ in 0..3 {
            let notification = Notification {
                surface: Some(surface),
                ..Notification::local(ws, "t", "b")
            };
            store.submit(notification).expect("accepted");
        }
        assert_eq!(store.mark_surface_read(surface), 3);
        assert!(!store.surface_has_unread(surface));
        assert_eq!(store.unread_count(), 0);
    }

    #[test]
    fn marking_read_twice_reports_no_second_change() {
        // So a caller can tell "I cleared something" from "it was already clear".
        let mut store = Store::new();
        let id = store.submit(Notification::local(workspace(), "t", "b")).unwrap();
        assert!(store.mark_read(id));
        assert!(!store.mark_read(id));
        assert!(!store.mark_read(Uuid::new_v4()), "unknown id is not a change");
    }

    #[test]
    fn jump_to_unread_starts_at_the_oldest() {
        // Oldest, not newest: the point is working through a backlog. Jumping to the newest would
        // make repeated presses revisit the same entry.
        let mut store = Store::new();
        let ws = workspace();
        let first = store.submit(Notification::local(ws, "first", "b")).unwrap();
        store.submit(Notification::local(ws, "second", "b")).unwrap();
        assert_eq!(store.oldest_unread().map(|e| e.id), Some(first));
    }

    #[test]
    fn jump_to_unread_cycles_and_wraps() {
        let mut store = Store::new();
        let ws = workspace();
        let a = store.submit(Notification::local(ws, "a", "b")).unwrap();
        let b = store.submit(Notification::local(ws, "b", "b")).unwrap();
        let c = store.submit(Notification::local(ws, "c", "b")).unwrap();

        let first = store.oldest_unread().expect("a").clone();
        assert_eq!(first.id, a);
        let second = store.next_unread_after(first.sequence).expect("b").clone();
        assert_eq!(second.id, b);
        let third = store.next_unread_after(second.sequence).expect("c").clone();
        assert_eq!(third.id, c);
        // Past the end it wraps to the oldest still-unread entry.
        assert_eq!(store.next_unread_after(third.sequence).map(|e| e.id), Some(a));
    }

    #[test]
    fn jump_to_unread_skips_entries_that_were_read() {
        let mut store = Store::new();
        let ws = workspace();
        let a = store.submit(Notification::local(ws, "a", "b")).unwrap();
        let b = store.submit(Notification::local(ws, "b", "b")).unwrap();
        store.mark_read(a);
        assert_eq!(store.oldest_unread().map(|e| e.id), Some(b));
    }

    #[test]
    fn jump_to_unread_is_none_when_everything_is_read() {
        let mut store = Store::new();
        let id = store.submit(Notification::local(workspace(), "t", "b")).unwrap();
        store.mark_read(id);
        assert!(store.oldest_unread().is_none());
        assert!(store.next_unread_after(0).is_none());
    }

    #[test]
    fn the_store_is_bounded_and_evicts_the_oldest() {
        // OSC 9 can fire once per command in a build loop, so an unbounded store grows for the life
        // of the app. Dropping the newest would hide the thing that just happened.
        let mut store = Store::new();
        let ws = workspace();
        for i in 0..(CAPACITY + 10) {
            store
                .submit(Notification::local(ws, format!("n{i}"), "b"))
                .expect("accepted");
        }
        assert_eq!(store.entries().len(), CAPACITY);
        assert_eq!(
            store.entries().last().map(|e| e.notification.title.clone()),
            Some(format!("n{}", CAPACITY + 9)),
            "the newest survives"
        );
        assert_eq!(
            store.entries().first().map(|e| e.notification.title.clone()),
            Some("n10".to_owned()),
            "the oldest are evicted"
        );
    }

    #[test]
    fn sequence_numbers_keep_increasing_across_eviction() {
        // Jump-to-unread orders by sequence, so reusing numbers after eviction would scramble it.
        let mut store = Store::new();
        let ws = workspace();
        for i in 0..(CAPACITY + 5) {
            store.submit(Notification::local(ws, format!("n{i}"), "b")).unwrap();
        }
        let sequences: Vec<u64> = store.entries().iter().map(|e| e.sequence).collect();
        assert!(sequences.windows(2).all(|w| w[0] < w[1]), "must stay ordered");
    }

    #[test]
    fn clearing_a_workspace_leaves_others_alone() {
        let mut store = Store::new();
        let (a, b) = (workspace(), workspace());
        store.submit(Notification::local(a, "a", "b")).unwrap();
        store.submit(Notification::local(a, "a2", "b")).unwrap();
        store.submit(Notification::local(b, "b", "b")).unwrap();
        assert_eq!(store.clear_workspace(a), 2);
        assert_eq!(store.entries().len(), 1);
        assert_eq!(store.unread_for_workspace(b), 1);
    }

    #[test]
    fn a_submitted_id_can_be_looked_up_and_cleared() {
        // `cmux notify` returns an id so a script can clear it later.
        let mut store = Store::new();
        let id = store.submit(Notification::local(workspace(), "t", "b")).unwrap();
        assert!(store.get(id).is_some());
        assert_eq!(store.clear_all(), 1);
        assert!(store.get(id).is_none());
    }

    #[test]
    fn a_workspace_level_notification_has_no_surface_and_lights_no_ring() {
        // Workspace-level notifications exist (`+WorkspaceNotifications`) and must not light a pane
        // ring, because there is no pane they belong to.
        let mut store = Store::new();
        let ws = workspace();
        store.submit(Notification::local(ws, "t", "b")).unwrap();
        assert_eq!(store.unread_for_workspace(ws), 1);
        assert!(!store.surface_has_unread(Uuid::new_v4()));
    }

    #[test]
    fn dismissing_removes_the_row_where_marking_read_only_silences_it() {
        let ws = workspace();
        let mut store = Store::new();
        let id = store.submit(Notification::local(ws, "a", "")).expect("accepted");
        assert!(store.mark_read(id));
        assert_eq!(store.entries().len(), 1, "marking read keeps the row");
        assert!(store.dismiss(id));
        assert_eq!(store.entries().len(), 0, "dismissing removes it");
        assert!(!store.dismiss(id), "dismissing twice reports nothing was there");
    }

    #[test]
    fn reconcile_rebinds_a_closed_surface_rather_than_dropping_its_notification() {
        // Closing a pane must not silently delete the notification that told you its build failed.
        let ws = workspace();
        let surface = Uuid::new_v4();
        let mut store = Store::new();
        store.set_surface_owner(surface, ws);
        let mut notification = Notification::local(Uuid::new_v4(), "build", "failed");
        notification.surface = Some(surface);
        let id = store.submit(notification).expect("accepted");

        let (rebound, forgotten) = store.reconcile(|_| false);
        assert_eq!((rebound, forgotten), (1, 1));
        let entry = store.get(id).expect("the notification survives");
        assert_eq!(entry.notification.surface, None, "it loses its click target");
        assert_eq!(
            entry.notification.workspace, ws,
            "and keeps the workspace it was delivered to, not the one it claimed"
        );
    }

    #[test]
    fn reconcile_leaves_a_live_surface_alone() {
        let ws = workspace();
        let surface = Uuid::new_v4();
        let mut store = Store::new();
        store.set_surface_owner(surface, ws);
        let mut notification = Notification::local(ws, "build", "ok");
        notification.surface = Some(surface);
        let id = store.submit(notification).expect("accepted");

        assert_eq!(store.reconcile(|_| true), (0, 0));
        assert_eq!(store.get(id).unwrap().notification.surface, Some(surface));
    }

    #[test]
    fn reconcile_prunes_the_owner_index_so_a_recycled_uuid_cannot_inherit_a_stale_workspace() {
        let surface = Uuid::new_v4();
        let mut store = Store::new();
        store.set_surface_owner(surface, workspace());
        store.reconcile(|_| false);

        // The same UUID appearing again must resolve to its own notification's workspace, not the
        // workspace the dead surface used to live in.
        let fresh = Uuid::new_v4();
        let mut notification = Notification::local(fresh, "new", "");
        notification.surface = Some(surface);
        assert_eq!(store.delivery_workspace(&notification), fresh);
    }


    #[test]
    fn a_machine_payload_is_screened_on_the_free_text_sources() {
        for source in [Source::Osc, Source::Cli] {
            let mut store = Store::new();
            let mut notification = Notification::local(workspace(), "build", r#"{"tool":"Bash"}"#);
            notification.source = source;
            assert_eq!(
                store.submit(notification),
                Err(Rejection::MachinePayload),
                "{}",
                source.as_str()
            );
        }
    }

    #[test]
    fn a_feed_card_carrying_json_is_not_screened() {
        // Its body is a tool-input payload that is legitimately JSON, and it is the notification that
        // matters most: an agent is blocked on it.
        let mut store = Store::new();
        let mut notification = Notification::local(workspace(), "Run tests?", r#"{"tool":"Bash"}"#);
        notification.source = Source::Feed;
        assert!(store.submit(notification).is_ok());
    }

    #[test]
    fn an_agent_hook_carrying_json_is_not_screened() {
        let mut store = Store::new();
        let mut notification = Notification::local(workspace(), "hook", r#"{"a":1}"#);
        notification.source = Source::AgentHook;
        assert!(store.submit(notification).is_ok());
    }

    #[test]
    fn exactly_the_program_controlled_sources_are_screened() {
        assert!(Source::Osc.is_free_text());
        assert!(Source::Cli.is_free_text());
        assert!(!Source::AgentHook.is_free_text());
        assert!(!Source::Feed.is_free_text());
    }

}
