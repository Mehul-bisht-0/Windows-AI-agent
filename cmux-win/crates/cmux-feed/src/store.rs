//! The Feed's items, grouped by workstream, with read state and jump resolution.
//!
//! Ported from `FeedCoordinator.swift` and `FeedJumpResolver.swift`.
//!
//! The one rule worth stating up front, because it is the opposite of the notification store's:
//! **an actionable card is never evicted while it is pending.** `cmux_notify::Store` drops its
//! oldest entry past `CAPACITY` because a missed notification is a cosmetic loss. A dropped pending
//! permission request is not cosmetic — an agent is blocked on it, waiting for a reply that can now
//! never come. So eviction here skips pending cards and takes the oldest *terminal* item instead.

use crate::item::{Decision, Item};
use std::collections::BTreeMap;
use uuid::Uuid;

/// How many items the Feed keeps.
///
/// Smaller than `cmux_notify::CAPACITY` (2,000) because a Feed item carries a full tool-input payload
/// where a notification carries two short strings.
pub const CAPACITY: usize = 500;

/// Which items a reader wants.
///
/// Mirrors the Feed panel's own toggle: actionable cards show by default, telemetry is stored but
/// hidden behind "All".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    /// Actionable kinds only — the default view.
    #[default]
    Actionable,
    /// Actionable kinds still awaiting the user.
    Pending,
    /// Everything, including telemetry.
    All,
}

impl Filter {
    pub fn from_wire(name: &str) -> Option<Self> {
        match name {
            "actionable" => Some(Filter::Actionable),
            "pending" => Some(Filter::Pending),
            "all" => Some(Filter::All),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Filter::Actionable => "actionable",
            Filter::Pending => "pending",
            Filter::All => "all",
        }
    }

    fn admits(self, item: &Item) -> bool {
        match self {
            Filter::Actionable => item.kind.is_actionable(),
            Filter::Pending => item.is_awaiting_user(),
            Filter::All => true,
        }
    }
}

/// Why a push was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushRejection {
    /// An item with this request id already exists and is still pending.
    ///
    /// Not an error for the caller to retry on — the existing card is the answer. Hook retries are
    /// normal and must converge on one card, never spawn a second.
    AlreadyPending,
    /// An item with this request id exists and was already answered.
    ///
    /// ⚠️ Load-bearing: a retried hook must **never** re-grant a permission the user already
    /// decided. `FeedWaiterRegistry.accepted` calls this an "acknowledged" retry for the same
    /// reason — the reply is replayed from history, not asked again.
    AlreadyResolved,
}

/// The Feed.
#[derive(Debug, Default)]
pub struct FeedStore {
    items: Vec<Item>,
    /// Read state, by item id. Absent means unread.
    read: BTreeMap<Uuid, bool>,
    /// `request_id` → item id, for hook-retry convergence.
    by_request: BTreeMap<String, Uuid>,
}

impl FeedStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append an item. `request_id` deduplicates retries of the same hook.
    ///
    /// Returns the existing item's id on a duplicate so the caller can reply from it rather than
    /// asking the user twice.
    pub fn push(
        &mut self,
        item: Item,
        request_id: Option<String>,
    ) -> Result<Uuid, (Uuid, PushRejection)> {
        if let Some(request) = &request_id
            && let Some(&existing) = self.by_request.get(request) {
                if let Some(found) = self.items.iter().find(|i| i.id == existing) {
                    return Err((
                        existing,
                        if found.status.is_terminal() {
                            PushRejection::AlreadyResolved
                        } else {
                            PushRejection::AlreadyPending
                        },
                    ));
                }
                // The item was evicted but the index still points at it; fall through and re-admit.
                self.by_request.remove(request);
            }

        let id = item.id;
        self.items.push(item);
        if let Some(request) = request_id {
            self.by_request.insert(request, id);
        }
        self.evict();
        Ok(id)
    }

    /// Drop oldest terminal items until within [`CAPACITY`].
    ///
    /// **Pending actionable cards are never evicted**, whatever their age — an agent is blocked on
    /// each one. If every item is pending the store is allowed to exceed `CAPACITY`: holding 501
    /// cards is strictly better than silently stranding an agent, and 500 simultaneously blocked
    /// agents is a pathology to report rather than paper over.
    fn evict(&mut self) {
        while self.items.len() > CAPACITY {
            let Some(index) = self.items.iter().position(|i| !i.is_awaiting_user()) else {
                break;
            };
            let removed = self.items.remove(index);
            self.read.remove(&removed.id);
            self.by_request.retain(|_, id| *id != removed.id);
        }
    }

    /// Every item matching `filter`, oldest first.
    pub fn list(&self, filter: Filter) -> Vec<&Item> {
        self.items.iter().filter(|i| filter.admits(i)).collect()
    }

    /// Items for one workstream, oldest first.
    pub fn workstream(&self, workstream_id: &str) -> Vec<&Item> {
        self.items.iter().filter(|i| i.workstream_id == workstream_id).collect()
    }

    pub fn get(&self, id: Uuid) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn get_mut(&mut self, id: Uuid) -> Option<&mut Item> {
        self.items.iter_mut().find(|i| i.id == id)
    }

    /// The item a `request_id` converged on, if any.
    pub fn by_request(&self, request_id: &str) -> Option<&Item> {
        self.by_request.get(request_id).and_then(|id| self.get(*id))
    }

    /// Answer an actionable card.
    ///
    /// Returns `false` when the item is missing, not actionable, or already terminal — never
    /// overwriting a decision the user already made.
    pub fn resolve(&mut self, id: Uuid, decision: Decision, at_ms: u64) -> bool {
        let Some(item) = self.get_mut(id) else { return false };
        if !item.resolve(decision, at_ms) {
            return false;
        }
        // Answering a card is reading it. Otherwise the badge would keep claiming attention for
        // something the user just dealt with.
        self.read.insert(id, true);
        true
    }

    /// Expire a pending card.
    pub fn expire(&mut self, id: Uuid, at_ms: u64) -> bool {
        self.get_mut(id).is_some_and(|item| item.expire(at_ms))
    }

    /// Expire every pending card whose agent process is gone.
    ///
    /// `is_alive` answers "is this agent still running?". A crashed `claude` would otherwise leave
    /// actionable cards waiting forever. Items with no recorded pid are left alone: absence of a pid
    /// is absence of evidence, not evidence of death.
    ///
    /// Returns the ids expired.
    pub fn expire_dead_agents(&mut self, at_ms: u64, is_alive: impl Fn(u32) -> bool) -> Vec<Uuid> {
        let doomed: Vec<Uuid> = self
            .items
            .iter()
            .filter(|i| i.is_awaiting_user())
            .filter_map(|i| i.agent_pid.map(|pid| (i.id, pid)))
            .filter(|(_, pid)| !is_alive(*pid))
            .map(|(id, _)| id)
            .collect();
        for id in &doomed {
            self.expire(*id, at_ms);
        }
        doomed
    }

    /// How many actionable cards are still awaiting the user.
    pub fn pending_count(&self) -> usize {
        self.items.iter().filter(|i| i.is_awaiting_user()).count()
    }

    /// How many items are unread.
    ///
    /// Telemetry does not count: it is hidden by default, so counting it would make the badge
    /// permanently nonzero and therefore useless.
    pub fn unread_count(&self) -> usize {
        self.items
            .iter()
            .filter(|i| i.kind.is_actionable())
            .filter(|i| !self.is_read(i.id))
            .count()
    }

    pub fn is_read(&self, id: Uuid) -> bool {
        self.read.get(&id).copied().unwrap_or(false)
    }

    /// Returns whether the state changed.
    pub fn mark_read(&mut self, id: Uuid, read: bool) -> bool {
        if self.get(id).is_none() || self.is_read(id) == read {
            return false;
        }
        self.read.insert(id, read);
        true
    }

    /// Mark every actionable item read. Returns how many changed.
    pub fn mark_all_read(&mut self) -> usize {
        let ids: Vec<Uuid> = self
            .items
            .iter()
            .filter(|i| i.kind.is_actionable())
            .map(|i| i.id)
            .collect();
        ids.into_iter().filter(|id| self.mark_read(*id, true)).count()
    }

    /// Where `feed.jump` should go: the oldest pending card, else the oldest unread actionable one.
    ///
    /// Pending beats merely-unread because a pending card has an agent blocked behind it, where an
    /// unread resolved one is only history the user has not looked at.
    pub fn jump_target(&self) -> Option<&Item> {
        self.items
            .iter()
            .find(|i| i.is_awaiting_user())
            .or_else(|| {
                self.items
                    .iter()
                    .find(|i| i.kind.is_actionable() && !self.is_read(i.id))
            })
    }

    /// Drop every item belonging to one workstream. Returns how many went.
    pub fn clear_workstream(&mut self, workstream_id: &str) -> usize {
        let before = self.items.len();
        let gone: Vec<Uuid> = self
            .items
            .iter()
            .filter(|i| i.workstream_id == workstream_id)
            .map(|i| i.id)
            .collect();
        self.items.retain(|i| i.workstream_id != workstream_id);
        for id in gone {
            self.read.remove(&id);
            self.by_request.retain(|_, v| *v != id);
        }
        before - self.items.len()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::{Kind, PermissionMode, Source, Status};

    fn card(kind: Kind, at_ms: u64) -> Item {
        Item::new("claude-s1", Some(Source::Claude), None, kind, at_ms, "{}")
    }

    fn permission() -> Item {
        card(Kind::PermissionRequest, 1_000)
    }

    #[test]
    fn a_retried_hook_converges_on_one_card() {
        let mut store = FeedStore::new();
        let first = store.push(permission(), Some("req-1".into())).expect("accepted");
        let again = store.push(permission(), Some("req-1".into()));
        assert_eq!(again, Err((first, PushRejection::AlreadyPending)));
        assert_eq!(store.len(), 1, "a retry must never create a second card");
    }

    #[test]
    fn a_retry_after_the_user_answered_reports_resolved_not_pending() {
        // This is the distinction that stops a retried hook re-granting permission.
        let mut store = FeedStore::new();
        let id = store.push(permission(), Some("req-1".into())).expect("accepted");
        store.resolve(id, Decision::Permission(PermissionMode::Once), 2_000);
        assert_eq!(
            store.push(permission(), Some("req-1".into())),
            Err((id, PushRejection::AlreadyResolved))
        );
    }

    #[test]
    fn pushes_without_a_request_id_are_never_deduplicated() {
        // Telemetry has no request identity; two identical tool-use rows are two real events.
        let mut store = FeedStore::new();
        store.push(card(Kind::ToolUse, 1), None).expect("accepted");
        store.push(card(Kind::ToolUse, 2), None).expect("accepted");
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn resolving_marks_the_card_read() {
        let mut store = FeedStore::new();
        let id = store.push(permission(), None).expect("accepted");
        assert_eq!(store.unread_count(), 1);
        store.resolve(id, Decision::Permission(PermissionMode::Once), 2_000);
        assert_eq!(store.unread_count(), 0, "answering a card is reading it");
    }

    #[test]
    fn resolving_twice_is_refused_at_the_store_level_too() {
        let mut store = FeedStore::new();
        let id = store.push(permission(), None).expect("accepted");
        assert!(store.resolve(id, Decision::Permission(PermissionMode::Once), 2_000));
        assert!(!store.resolve(id, Decision::Permission(PermissionMode::All), 3_000));
    }

    #[test]
    fn telemetry_never_counts_as_unread() {
        // Otherwise the badge would be permanently nonzero and therefore ignored.
        let mut store = FeedStore::new();
        for _ in 0..5 {
            store.push(card(Kind::ToolUse, 1), None).expect("accepted");
        }
        assert_eq!(store.unread_count(), 0);
        assert_eq!(store.list(Filter::All).len(), 5);
        assert_eq!(store.list(Filter::Actionable).len(), 0);
    }

    #[test]
    fn the_filters_select_what_they_say() {
        let mut store = FeedStore::new();
        store.push(card(Kind::ToolUse, 1), None).unwrap();
        let answered = store.push(card(Kind::Question, 2), None).unwrap();
        store.push(card(Kind::PermissionRequest, 3), None).unwrap();
        store.resolve(answered, Decision::Question { selections: vec!["a".into()] }, 4);

        assert_eq!(store.list(Filter::All).len(), 3);
        assert_eq!(store.list(Filter::Actionable).len(), 2);
        assert_eq!(store.list(Filter::Pending).len(), 1);
    }

    #[test]
    fn every_filter_round_trips_on_the_wire() {
        for filter in [Filter::Actionable, Filter::Pending, Filter::All] {
            assert_eq!(Filter::from_wire(filter.as_str()), Some(filter));
        }
        assert_eq!(Filter::from_wire("nonsense"), None);
    }

    #[test]
    fn a_pending_card_is_never_evicted() {
        let mut store = FeedStore::new();
        let blocked = store.push(permission(), None).expect("accepted");
        for i in 0..CAPACITY as u64 + 50 {
            store.push(card(Kind::ToolUse, i), None).expect("accepted");
        }
        assert!(
            store.get(blocked).is_some(),
            "an agent is blocked on this card; dropping it strands them forever"
        );
        assert_eq!(store.len(), CAPACITY);
    }

    #[test]
    fn eviction_takes_the_oldest_terminal_item() {
        let mut store = FeedStore::new();
        let oldest = store.push(card(Kind::ToolUse, 0), None).expect("accepted");
        for i in 1..=CAPACITY as u64 {
            store.push(card(Kind::ToolUse, i), None).expect("accepted");
        }
        assert_eq!(store.len(), CAPACITY);
        assert!(store.get(oldest).is_none(), "the oldest went first");
    }

    #[test]
    fn a_store_full_of_pending_cards_exceeds_capacity_rather_than_stranding_an_agent() {
        let mut store = FeedStore::new();
        for _ in 0..CAPACITY + 3 {
            store.push(permission(), None).expect("accepted");
        }
        assert_eq!(store.len(), CAPACITY + 3);
        assert_eq!(store.pending_count(), CAPACITY + 3);
    }

    #[test]
    fn jump_prefers_a_pending_card_over_an_older_unread_one() {
        let mut store = FeedStore::new();
        let unread_resolved = store.push(card(Kind::Question, 1), None).unwrap();
        store.resolve(unread_resolved, Decision::Question { selections: vec![] }, 2);
        store.mark_read(unread_resolved, false);
        let blocked = store.push(card(Kind::PermissionRequest, 3), None).unwrap();

        assert_eq!(
            store.jump_target().map(|i| i.id),
            Some(blocked),
            "a blocked agent outranks unread history"
        );
    }

    #[test]
    fn jump_falls_back_to_the_oldest_unread_actionable_item() {
        let mut store = FeedStore::new();
        let first = store.push(card(Kind::Question, 1), None).unwrap();
        let second = store.push(card(Kind::Question, 2), None).unwrap();
        store.resolve(first, Decision::Question { selections: vec![] }, 3);
        store.resolve(second, Decision::Question { selections: vec![] }, 4);
        store.mark_read(second, false);
        assert_eq!(store.jump_target().map(|i| i.id), Some(second));
    }

    #[test]
    fn jump_reports_nothing_when_everything_is_read() {
        let mut store = FeedStore::new();
        let id = store.push(permission(), None).unwrap();
        store.resolve(id, Decision::Permission(PermissionMode::Once), 2);
        assert!(store.jump_target().is_none());
    }

    #[test]
    fn mark_all_read_counts_only_what_changed() {
        let mut store = FeedStore::new();
        store.push(card(Kind::Question, 1), None).unwrap();
        store.push(card(Kind::Question, 2), None).unwrap();
        store.push(card(Kind::ToolUse, 3), None).unwrap();
        assert_eq!(store.mark_all_read(), 2, "telemetry is not marked");
        assert_eq!(store.mark_all_read(), 0, "nothing left to change");
    }

    #[test]
    fn a_dead_agent_expires_its_pending_cards() {
        let mut store = FeedStore::new();
        let mut blocked = permission();
        blocked.agent_pid = Some(4242);
        let id = store.push(blocked, None).expect("accepted");

        let expired = store.expire_dead_agents(9_000, |_| false);
        assert_eq!(expired, vec![id]);
        assert_eq!(store.get(id).unwrap().status, Status::Expired { at_ms: 9_000 });
    }

    #[test]
    fn a_live_agent_keeps_its_pending_cards() {
        let mut store = FeedStore::new();
        let mut blocked = permission();
        blocked.agent_pid = Some(4242);
        let id = store.push(blocked, None).expect("accepted");
        assert!(store.expire_dead_agents(9_000, |_| true).is_empty());
        assert!(store.get(id).unwrap().status.is_pending());
    }

    #[test]
    fn a_card_with_no_recorded_pid_is_left_alone() {
        // Absence of a pid is absence of evidence, not evidence of death.
        let mut store = FeedStore::new();
        let id = store.push(permission(), None).expect("accepted");
        assert!(store.expire_dead_agents(9_000, |_| false).is_empty());
        assert!(store.get(id).unwrap().status.is_pending());
    }

    #[test]
    fn clearing_a_workstream_takes_its_items_and_its_request_index() {
        let mut store = FeedStore::new();
        store.push(permission(), Some("req-1".into())).expect("accepted");
        let other = Item::new("claude-s2", Some(Source::Claude), None, Kind::ToolUse, 1, "{}");
        store.push(other, None).expect("accepted");

        assert_eq!(store.clear_workstream("claude-s1"), 1);
        assert_eq!(store.len(), 1);
        assert!(store.by_request("req-1").is_none());
        // And the freed request id can be used again.
        assert!(store.push(permission(), Some("req-1".into())).is_ok());
    }

    #[test]
    fn workstream_lists_only_its_own_items() {
        let mut store = FeedStore::new();
        store.push(permission(), None).unwrap();
        store
            .push(Item::new("claude-s2", Some(Source::Claude), None, Kind::ToolUse, 1, "{}"), None)
            .unwrap();
        assert_eq!(store.workstream("claude-s1").len(), 1);
        assert_eq!(store.workstream("claude-s2").len(), 1);
        assert_eq!(store.workstream("nope").len(), 0);
    }

    #[test]
    fn marking_an_unknown_item_changes_nothing() {
        let mut store = FeedStore::new();
        assert!(!store.mark_read(Uuid::new_v4(), true));
    }
}
