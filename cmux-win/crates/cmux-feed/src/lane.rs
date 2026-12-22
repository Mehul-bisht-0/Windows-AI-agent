//! Bounded admission with per-key ordering — a port of `FeedIngressDeliveryLane.swift`.
//!
//! # Why this is a scheduler, not a thread pool
//!
//! The Swift lane fuses two things: a *policy* (who may be admitted, who runs next) and an
//! *execution mechanism* (a concurrent `DispatchQueue`). Only the policy is load-bearing for parity,
//! and only the policy can go subtly wrong — the bounds, the ordering guarantee and the
//! anti-starvation rule are all invisible to a test that just checks work eventually ran.
//!
//! So this port is the policy alone: [`Lane::admit`], [`Lane::take_next`], [`Lane::complete`]. No threads,
//! no queue, no clock. The caller owns execution. Every invariant below is therefore a unit test,
//! which is not true of the original.
//!
//! # The five rules
//!
//! 1. **Per-key FIFO, cross-key concurrency.** An entry may start only when no *active* delivery and
//!    no *earlier pending* entry shares any of its keys. Disjoint keys run together.
//! 2. **Two capacity classes.** At most [`MAX_PENDING_ZERO_WAIT`] zero-wait entries, of which at most
//!    [`MAX_PENDING_ORDINARY_ZERO_WAIT`] may be ordinary — so priority work always has
//!    `32 - 24 = 8` slots reserved and cannot be crowded out by a flood of ordinary events.
//! 3. **Session-critical overflow backpressures instead of dropping.** When the zero-wait class is
//!    full, ordinary and acknowledged work is rejected, but [`Importance::SessionCritical`] falls
//!    through to the synchronous class. Losing a `sessionEnd` would leak a pending card forever.
//! 4. **Priority jumps the queue, but only [`MAX_PRIORITY_BURST`] times in a row.** After 8
//!    consecutive priority selections the first eligible entry wins regardless, so ordinary work
//!    cannot starve.
//! 5. **Priority is inherited backwards along a key chain.** An ordinary entry counts as a priority
//!    *selection* if some later entry sharing one of its keys is priority — because rule 1 means the
//!    priority entry cannot run until this one has. Without this, a priority `sessionEnd` queued
//!    behind an ordinary `toolUse` on the same session would wait for the burst counter instead of
//!    overtaking.

use std::collections::BTreeSet;

/// At most this many zero-wait entries may be pending, across all importances.
pub const MAX_PENDING_ZERO_WAIT: usize = 32;
/// Of [`MAX_PENDING_ZERO_WAIT`], at most this many may be [`Importance::Ordinary`].
pub const MAX_PENDING_ORDINARY_ZERO_WAIT: usize = 24;
/// At most this many synchronous entries may be pending.
pub const MAX_PENDING_SYNCHRONOUS: usize = 32;
/// At most this many deliveries run at once.
pub const MAX_ACTIVE: usize = 4;
/// Consecutive priority selections before an ordinary entry is forced through.
pub const MAX_PRIORITY_BURST: usize = 8;
/// How long a session-critical entry may block when it overflows into the synchronous class.
pub const SESSION_CRITICAL_OVERFLOW_TIMEOUT_MS: u64 = 3_000;

/// How urgent an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Importance {
    /// Everyday telemetry. The only class with its own tighter bound.
    Ordinary,
    /// Lifecycle work whose loss corrupts state — `sessionStart`, `sessionEnd`.
    SessionCritical,
    /// Work already acknowledged to a caller, so it cannot be evicted.
    Acknowledged,
}

impl Importance {
    /// Everything except [`Importance::Ordinary`] is priority.
    pub fn is_priority(self) -> bool {
        !matches!(self, Importance::Ordinary)
    }
}

/// The ordering key: one agent session.
///
/// Two entries sharing a key are serialised; entries with disjoint keys may run concurrently. An
/// entry may carry several keys — a `sessionEnd` that retires requests across subagents touches all
/// of them, and must order against each.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key {
    pub source: String,
    pub session_id: String,
}

impl Key {
    pub fn new(source: impl Into<String>, session_id: impl Into<String>) -> Self {
        Self { source: source.into(), session_id: session_id.into() }
    }
}

/// Which bounded class an entry was admitted into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Admitted without blocking the caller.
    ZeroWait,
    /// The caller waits for this to run, up to its own deadline.
    Synchronous,
}

/// Why admission was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// The zero-wait class is full and this entry is not session-critical.
    ZeroWaitFull,
    /// The ordinary sub-bound is reached, though the overall class has room reserved for priority.
    OrdinaryQuotaFull,
    /// The synchronous class is full. Even session-critical work is refused here — there is nowhere
    /// left to put it, and blocking a socket worker behind a full queue is worse than reporting
    /// overload.
    SynchronousFull,
}

/// What [`Lane::admit`] decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// Queued. `class` says whether the caller must wait.
    Admitted { class: Class },
    /// Queued into the synchronous class after overflowing zero-wait, per rule 3. The caller should
    /// wait up to [`SESSION_CRITICAL_OVERFLOW_TIMEOUT_MS`].
    Backpressured { timeout_ms: u64 },
    Rejected(Rejected),
}

/// One queued entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The caller's handle for whatever work this represents.
    pub id: u64,
    pub keys: BTreeSet<Key>,
    pub importance: Importance,
    pub class: Class,
}

/// The admission and ordering scheduler.
#[derive(Debug, Default)]
pub struct Lane {
    pending: Vec<Entry>,
    active_keys: BTreeSet<Key>,
    active_count: usize,
    consecutive_priority: usize,
}

impl Lane {
    pub fn new() -> Self {
        Self::default()
    }

    fn pending_zero_wait(&self) -> usize {
        self.pending.iter().filter(|e| e.class == Class::ZeroWait).count()
    }

    fn pending_ordinary_zero_wait(&self) -> usize {
        self.pending
            .iter()
            .filter(|e| e.class == Class::ZeroWait && e.importance == Importance::Ordinary)
            .count()
    }

    fn pending_synchronous(&self) -> usize {
        self.pending.iter().filter(|e| e.class == Class::Synchronous).count()
    }

    /// Offer zero-wait work. See rules 2 and 3.
    pub fn admit_zero_wait(
        &mut self,
        id: u64,
        keys: BTreeSet<Key>,
        importance: Importance,
    ) -> Admission {
        assert!(!keys.is_empty(), "a Feed ingress delivery requires at least one ordering key");

        if self.pending_zero_wait() >= MAX_PENDING_ZERO_WAIT {
            // Rule 3: critical lifecycle work backpressures rather than vanishing. Acknowledged work
            // is *also* non-evictable, but it has already been reported as accepted, so there is no
            // caller left to block — it is refused, exactly as the Swift lane does.
            if importance == Importance::SessionCritical {
                return self.admit_synchronous_inner(
                    id,
                    keys,
                    importance,
                    Admission::Backpressured { timeout_ms: SESSION_CRITICAL_OVERFLOW_TIMEOUT_MS },
                );
            }
            return Admission::Rejected(Rejected::ZeroWaitFull);
        }

        if importance == Importance::Ordinary
            && self.pending_ordinary_zero_wait() >= MAX_PENDING_ORDINARY_ZERO_WAIT
        {
            return Admission::Rejected(Rejected::OrdinaryQuotaFull);
        }

        self.pending.push(Entry { id, keys, importance, class: Class::ZeroWait });
        Admission::Admitted { class: Class::ZeroWait }
    }

    /// Offer synchronous work — the caller will wait for it.
    pub fn admit_synchronous(
        &mut self,
        id: u64,
        keys: BTreeSet<Key>,
        importance: Importance,
    ) -> Admission {
        assert!(!keys.is_empty(), "a Feed ingress delivery requires at least one ordering key");
        self.admit_synchronous_inner(
            id,
            keys,
            importance,
            Admission::Admitted { class: Class::Synchronous },
        )
    }

    fn admit_synchronous_inner(
        &mut self,
        id: u64,
        keys: BTreeSet<Key>,
        importance: Importance,
        success: Admission,
    ) -> Admission {
        if self.pending_synchronous() >= MAX_PENDING_SYNCHRONOUS {
            return Admission::Rejected(Rejected::SynchronousFull);
        }
        self.pending.push(Entry { id, keys, importance, class: Class::Synchronous });
        success
    }

    /// Withdraw a pending entry whose caller gave up waiting.
    ///
    /// Returns whether it was still pending. An entry already handed out by [`Lane::take_next`] cannot be
    /// cancelled — it is running, and only [`Lane::complete`] ends it.
    pub fn cancel(&mut self, id: u64) -> bool {
        let before = self.pending.len();
        self.pending.retain(|e| e.id != id);
        before != self.pending.len()
    }

    /// Take the next entry to run, marking it active. `None` when nothing is eligible.
    ///
    /// Named `take_next` rather than `next` so it is never mistaken for `Iterator::next`. Call repeatedly to fill the active slots; stop at the first `None`.
    pub fn take_next(&mut self) -> Option<Entry> {
        if self.active_count >= MAX_ACTIVE {
            return None;
        }
        let (index, counts_as_priority) = self.select()?;
        let entry = self.pending.remove(index);
        self.consecutive_priority = if counts_as_priority { self.consecutive_priority + 1 } else { 0 };
        self.active_count += 1;
        self.active_keys.extend(entry.keys.iter().cloned());
        Some(entry)
    }

    /// Mark a delivery finished, freeing its keys.
    pub fn complete(&mut self, entry: &Entry) {
        debug_assert!(self.active_count > 0, "completing with nothing active");
        debug_assert!(
            entry.keys.is_subset(&self.active_keys),
            "completing an entry whose keys are not active"
        );
        self.active_count = self.active_count.saturating_sub(1);
        for key in &entry.keys {
            self.active_keys.remove(key);
        }
        // A fully drained lane forgets its burst history: the next priority entry should not be
        // penalised by a run that finished long ago.
        if self.pending.is_empty() && self.active_count == 0 {
            self.consecutive_priority = 0;
        }
    }

    /// Rules 1, 4 and 5 together: which pending index runs next, and whether it counts as priority.
    fn select(&self) -> Option<(usize, bool)> {
        let mut first_eligible = None;
        let mut first_priority = None;
        for index in 0..self.pending.len() {
            if !self.is_eligible(index) {
                continue;
            }
            if first_eligible.is_none() {
                first_eligible = Some(index);
            }
            if self.is_priority_selection(index) {
                first_priority = Some(index);
                break;
            }
        }
        let first_eligible = first_eligible?;
        // Rule 4: the burst cap is what stops priority work starving everything else.
        if self.consecutive_priority < MAX_PRIORITY_BURST
            && let Some(index) = first_priority {
                return Some((index, true));
            }
        Some((first_eligible, false))
    }

    /// Rule 1: eligible only after every earlier entry sharing any key.
    fn is_eligible(&self, index: usize) -> bool {
        let keys = &self.pending[index].keys;
        self.active_keys.is_disjoint(keys)
            && self.pending[..index].iter().all(|e| e.keys.is_disjoint(keys))
    }

    /// Rule 5: priority is inherited backwards along a shared-key chain.
    fn is_priority_selection(&self, index: usize) -> bool {
        let entry = &self.pending[index];
        if entry.importance.is_priority() {
            return true;
        }
        self.pending[index + 1..]
            .iter()
            .any(|later| later.importance.is_priority() && !later.keys.is_disjoint(&entry.keys))
    }

    /// How many entries are waiting.
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// How many deliveries are running.
    pub fn active_len(&self) -> usize {
        self.active_count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(session: &str) -> BTreeSet<Key> {
        [Key::new("claude", session)].into_iter().collect()
    }

    fn drain_ids(lane: &mut Lane) -> Vec<u64> {
        let mut order = Vec::new();
        while let Some(entry) = lane.take_next() {
            order.push(entry.id);
            lane.complete(&entry);
        }
        order
    }

    #[test]
    fn the_capacity_constants_match_the_swift_lane() {
        // Transcribed from FeedIngressDeliveryLane.swift; a drift here is a silent parity break.
        assert_eq!(MAX_PENDING_ZERO_WAIT, 32);
        assert_eq!(MAX_PENDING_ORDINARY_ZERO_WAIT, 24);
        assert_eq!(MAX_PENDING_SYNCHRONOUS, 32);
        assert_eq!(MAX_ACTIVE, 4);
        assert_eq!(MAX_PRIORITY_BURST, 8);
        assert_eq!(SESSION_CRITICAL_OVERFLOW_TIMEOUT_MS, 3_000);
        // The reserved priority headroom this arithmetic exists to create.
        assert_eq!(MAX_PENDING_ZERO_WAIT - MAX_PENDING_ORDINARY_ZERO_WAIT, 8);
    }

    #[test]
    fn same_key_work_runs_in_order() {
        let mut lane = Lane::new();
        for id in 0..3 {
            lane.admit_zero_wait(id, keys("s1"), Importance::Ordinary);
        }
        assert_eq!(drain_ids(&mut lane), vec![0, 1, 2]);
    }

    #[test]
    fn same_key_work_does_not_run_concurrently() {
        let mut lane = Lane::new();
        lane.admit_zero_wait(0, keys("s1"), Importance::Ordinary);
        lane.admit_zero_wait(1, keys("s1"), Importance::Ordinary);
        let first = lane.take_next().expect("one starts");
        assert!(lane.take_next().is_none(), "the second shares a key and must wait");
        lane.complete(&first);
        assert_eq!(lane.take_next().map(|e| e.id), Some(1));
    }

    #[test]
    fn disjoint_keys_run_concurrently_up_to_the_active_bound() {
        let mut lane = Lane::new();
        for id in 0..6 {
            lane.admit_zero_wait(id, keys(&format!("s{id}")), Importance::Ordinary);
        }
        let mut started = Vec::new();
        while let Some(entry) = lane.take_next() {
            started.push(entry);
        }
        assert_eq!(started.len(), MAX_ACTIVE, "the active bound caps concurrency");
        assert_eq!(lane.active_len(), MAX_ACTIVE);
    }

    #[test]
    fn an_entry_spanning_several_keys_orders_against_each() {
        let mut lane = Lane::new();
        let both: BTreeSet<Key> =
            [Key::new("claude", "s1"), Key::new("claude", "s2")].into_iter().collect();
        lane.admit_zero_wait(0, both, Importance::Ordinary);
        lane.admit_zero_wait(1, keys("s2"), Importance::Ordinary);
        let first = lane.take_next().expect("the multi-key entry starts");
        assert_eq!(first.id, 0);
        assert!(lane.take_next().is_none(), "s2 is held by the multi-key entry");
        lane.complete(&first);
        assert_eq!(lane.take_next().map(|e| e.id), Some(1));
    }

    #[test]
    fn priority_overtakes_ordinary_work() {
        let mut lane = Lane::new();
        lane.admit_zero_wait(0, keys("s1"), Importance::Ordinary);
        lane.admit_zero_wait(1, keys("s2"), Importance::SessionCritical);
        assert_eq!(lane.take_next().map(|e| e.id), Some(1), "the critical entry goes first");
    }

    #[test]
    fn the_ordinary_quota_reserves_headroom_for_priority() {
        let mut lane = Lane::new();
        for id in 0..MAX_PENDING_ORDINARY_ZERO_WAIT as u64 {
            let admitted = lane.admit_zero_wait(id, keys(&format!("s{id}")), Importance::Ordinary);
            assert_eq!(admitted, Admission::Admitted { class: Class::ZeroWait });
        }
        // The 25th ordinary entry is refused even though the overall class has 8 slots left.
        assert_eq!(
            lane.admit_zero_wait(999, keys("s999"), Importance::Ordinary),
            Admission::Rejected(Rejected::OrdinaryQuotaFull)
        );
        // And those 8 slots are exactly what priority work can still use.
        for id in 100..108 {
            assert_eq!(
                lane.admit_zero_wait(id, keys(&format!("p{id}")), Importance::SessionCritical),
                Admission::Admitted { class: Class::ZeroWait },
                "priority entry {id}"
            );
        }
        assert_eq!(lane.pending_len(), MAX_PENDING_ZERO_WAIT);
    }

    #[test]
    fn session_critical_overflow_backpressures_instead_of_dropping() {
        let mut lane = Lane::new();
        for id in 0..MAX_PENDING_ZERO_WAIT as u64 {
            lane.admit_zero_wait(id, keys(&format!("s{id}")), Importance::SessionCritical);
        }
        // Ordinary work is simply refused...
        assert_eq!(
            lane.admit_zero_wait(900, keys("x"), Importance::Ordinary),
            Admission::Rejected(Rejected::ZeroWaitFull)
        );
        // ...but losing a sessionEnd would leak a pending card forever, so it waits instead.
        assert_eq!(
            lane.admit_zero_wait(901, keys("y"), Importance::SessionCritical),
            Admission::Backpressured { timeout_ms: SESSION_CRITICAL_OVERFLOW_TIMEOUT_MS }
        );
    }

    #[test]
    fn acknowledged_work_is_refused_rather_than_backpressured_when_full() {
        // It has already been reported as accepted, so there is no caller left to block.
        let mut lane = Lane::new();
        for id in 0..MAX_PENDING_ZERO_WAIT as u64 {
            lane.admit_zero_wait(id, keys(&format!("s{id}")), Importance::SessionCritical);
        }
        assert_eq!(
            lane.admit_zero_wait(900, keys("x"), Importance::Acknowledged),
            Admission::Rejected(Rejected::ZeroWaitFull)
        );
    }

    #[test]
    fn the_synchronous_class_has_its_own_bound() {
        let mut lane = Lane::new();
        for id in 0..MAX_PENDING_SYNCHRONOUS as u64 {
            assert_eq!(
                lane.admit_synchronous(id, keys(&format!("s{id}")), Importance::Ordinary),
                Admission::Admitted { class: Class::Synchronous }
            );
        }
        assert_eq!(
            lane.admit_synchronous(900, keys("x"), Importance::SessionCritical),
            Admission::Rejected(Rejected::SynchronousFull),
            "even critical work is refused when there is nowhere to put it"
        );
    }

    #[test]
    fn priority_is_inherited_backwards_along_a_key_chain() {
        // Rule 5. The ordinary entry must be *selected as priority*, because the critical entry
        // behind it on the same key cannot run until it does.
        let mut lane = Lane::new();
        lane.admit_zero_wait(0, keys("other"), Importance::Ordinary);
        lane.admit_zero_wait(1, keys("s1"), Importance::Ordinary);
        lane.admit_zero_wait(2, keys("s1"), Importance::SessionCritical);

        let first = lane.take_next().expect("something starts");
        assert_eq!(
            first.id, 1,
            "the blocker of a critical entry overtakes unrelated ordinary work"
        );
    }

    #[test]
    fn an_unrelated_ordinary_entry_does_not_inherit_priority() {
        // The mirror of the test above: inheritance is only along *shared* keys.
        let mut lane = Lane::new();
        lane.admit_zero_wait(0, keys("other"), Importance::Ordinary);
        lane.admit_zero_wait(1, keys("s1"), Importance::SessionCritical);
        assert_eq!(lane.take_next().map(|e| e.id), Some(1));
    }

    #[test]
    fn a_priority_burst_eventually_yields_to_ordinary_work() {
        let mut lane = Lane::new();
        // One ordinary entry at the head, then a long run of priority work on other keys.
        lane.admit_zero_wait(0, keys("ordinary"), Importance::Ordinary);
        for id in 1..=(MAX_PRIORITY_BURST as u64 + 2) {
            lane.admit_zero_wait(id, keys(&format!("p{id}")), Importance::SessionCritical);
        }

        let mut order = Vec::new();
        while let Some(entry) = lane.take_next() {
            order.push(entry.id);
            lane.complete(&entry);
        }
        let ordinary_at = order.iter().position(|&id| id == 0).expect("it must run");
        assert_eq!(
            ordinary_at, MAX_PRIORITY_BURST,
            "ordinary work is forced through after exactly {MAX_PRIORITY_BURST} priority selections, got {order:?}"
        );
    }

    #[test]
    fn a_drained_lane_forgets_its_burst_history() {
        let mut lane = Lane::new();
        for id in 0..MAX_PRIORITY_BURST as u64 {
            lane.admit_zero_wait(id, keys(&format!("p{id}")), Importance::SessionCritical);
        }
        drain_ids(&mut lane);
        // Having fully drained, a fresh priority entry must not be penalised by the earlier run.
        lane.admit_zero_wait(100, keys("ordinary"), Importance::Ordinary);
        lane.admit_zero_wait(101, keys("critical"), Importance::SessionCritical);
        assert_eq!(lane.take_next().map(|e| e.id), Some(101));
    }

    #[test]
    fn cancelling_removes_a_pending_entry_but_not_a_running_one() {
        let mut lane = Lane::new();
        lane.admit_zero_wait(0, keys("s1"), Importance::Ordinary);
        lane.admit_zero_wait(1, keys("s2"), Importance::Ordinary);
        assert!(lane.cancel(1));
        assert!(!lane.cancel(1), "cancelling twice reports nothing was there");

        let running = lane.take_next().expect("the other starts");
        assert!(!lane.cancel(running.id), "a running delivery cannot be cancelled");
        lane.complete(&running);
    }

    #[test]
    fn cancelling_frees_the_ordinary_quota() {
        let mut lane = Lane::new();
        for id in 0..MAX_PENDING_ORDINARY_ZERO_WAIT as u64 {
            lane.admit_zero_wait(id, keys(&format!("s{id}")), Importance::Ordinary);
        }
        assert_eq!(
            lane.admit_zero_wait(900, keys("x"), Importance::Ordinary),
            Admission::Rejected(Rejected::OrdinaryQuotaFull)
        );
        lane.cancel(0);
        assert_eq!(
            lane.admit_zero_wait(900, keys("x"), Importance::Ordinary),
            Admission::Admitted { class: Class::ZeroWait }
        );
    }

    #[test]
    #[should_panic(expected = "at least one ordering key")]
    fn an_entry_with_no_key_is_a_programming_error() {
        // Matches the Swift `precondition` in FeedIngressDeliveryMetadata: with no key there is
        // nothing to order against, so the entry would silently escape rule 1.
        Lane::new().admit_zero_wait(0, BTreeSet::new(), Importance::Ordinary);
    }

    #[test]
    fn completing_frees_the_key_for_the_next_entry() {
        let mut lane = Lane::new();
        lane.admit_zero_wait(0, keys("s1"), Importance::Ordinary);
        lane.admit_zero_wait(1, keys("s1"), Importance::Ordinary);
        let first = lane.take_next().unwrap();
        assert_eq!(lane.active_len(), 1);
        lane.complete(&first);
        assert_eq!(lane.active_len(), 0);
        assert_eq!(lane.take_next().map(|e| e.id), Some(1));
    }
}
