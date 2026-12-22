//! The split controller — the surface `SessionSplitContainerLayoutCodec` actually drives.
//!
//! The Challenger's finding in [ADR 0003](../../../../cmux-port/DECISIONS/0003-split-tree.md), and
//! the larger half of sprint 2: **the frozen contract is not the JSON and not the tree**. The codec
//! never constructs a tree. It drives a live controller through ~13 methods, and restore rebuilds a
//! saved layout by *splitting an existing tree with placeholder tabs* — because a pane cannot be
//! empty — then deleting the placeholders.
//!
//! Two behaviours that are policy, not data structure, and are the reason this file exists:
//!
//! - **Restore is fail-closed.** `restoreExistingLayout` guards `liveTabIDs ⊆ desiredTabs` and
//!   returns `false` **without mutating anything** if a live tab is missing from the snapshot. It
//!   preserves the current topology rather than sweeping orphans into the root.
//! - **`isFullWidthTabMode` lives outside the tree**, in a side-table keyed by pane id, because the
//!   persisted leaf carries it but the tree node does not.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Direction, Node, Orientation, Pane, PaneId, PanelId, Rect, SplitId, directional_neighbor};

/// Why a controller operation refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SplitError {
    UnknownPane(PaneId),
    UnknownPanel(PanelId),
    UnknownSplit(SplitId),
    /// Refused because it would leave no panes and the policy forbids it.
    WouldCloseLastPane,
    /// Restore refused: a live tab is absent from the snapshot. Fail-closed by design.
    RestoreWouldOrphanTabs {
        missing: Vec<PanelId>,
    },
}

impl std::fmt::Display for SplitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownPane(id) => write!(f, "unknown pane {id:?}"),
            Self::UnknownPanel(id) => write!(f, "unknown panel {id:?}"),
            Self::UnknownSplit(id) => write!(f, "unknown split {id:?}"),
            Self::WouldCloseLastPane => write!(f, "refusing to close the last pane"),
            Self::RestoreWouldOrphanTabs { missing } => write!(
                f,
                "restore refused: {} live tab(s) absent from the snapshot",
                missing.len()
            ),
        }
    }
}

impl std::error::Error for SplitError {}

/// Policy flags the macOS app sets differently for a Workspace than for the Dock.
#[derive(Debug, Clone, Copy)]
pub struct SplitPolicy {
    /// Whether closing the final pane is permitted.
    pub allow_close_last_pane: bool,
    /// Whether a pane with no tabs closes itself.
    pub auto_close_empty_panes: bool,
}

impl Default for SplitPolicy {
    fn default() -> Self {
        // Workspace defaults: a workspace always keeps at least one pane, and an emptied pane closes.
        Self {
            allow_close_last_pane: false,
            auto_close_empty_panes: true,
        }
    }
}

/// Owns the tree, the focus, and the per-pane state that lives outside the tree.
#[derive(Debug)]
pub struct SplitController {
    root: Option<Node>,
    focused: Option<PaneId>,
    full_width_tab_mode: BTreeMap<PaneId, bool>,
    policy: SplitPolicy,
    next_pane: u64,
    next_split: u64,
    /// The pane filling the whole area, if any. Zoom is a *view* state: the tree is untouched, so
    /// un-zooming restores the previous geometry exactly and nothing is persisted.
    zoomed: Option<PaneId>,
}

impl SplitController {
    /// Create a controller seeded with one pane holding one panel.
    pub fn new(first_panel: PanelId, policy: SplitPolicy) -> Self {
        let pane_id = PaneId(1);
        Self {
            root: Some(Node::leaf(pane_id, first_panel)),
            focused: Some(pane_id),
            full_width_tab_mode: BTreeMap::new(),
            policy,
            next_pane: 2,
            next_split: 1,
            zoomed: None,
        }
    }

    /// An empty controller, for restore paths that build from nothing.
    pub fn empty(policy: SplitPolicy) -> Self {
        Self {
            root: None,
            focused: None,
            full_width_tab_mode: BTreeMap::new(),
            policy,
            next_pane: 1,
            next_split: 1,
            zoomed: None,
        }
    }

    /// Install a rebuilt tree. Used by snapshot restore, which allocates its own ids.
    pub(crate) fn adopt(
        &mut self,
        root: Node,
        focused: Option<PaneId>,
        next_pane: u64,
        next_split: u64,
    ) {
        self.root = Some(root);
        self.focused = focused;
        self.next_pane = next_pane;
        self.next_split = next_split;
        self.full_width_tab_mode.clear();
    }

    fn alloc_pane(&mut self) -> PaneId {
        let id = PaneId(self.next_pane);
        self.next_pane += 1;
        id
    }

    fn alloc_split(&mut self) -> SplitId {
        let id = SplitId(self.next_split);
        self.next_split += 1;
        id
    }

    pub fn root(&self) -> Option<&Node> {
        self.root.as_ref()
    }

    pub fn policy(&self) -> SplitPolicy {
        self.policy
    }

    // ---- the codec's surface ----

    /// `allPaneIds`
    pub fn all_pane_ids(&self) -> Vec<PaneId> {
        self.root.as_ref().map(Node::pane_ids).unwrap_or_default()
    }

    /// `tabs(inPane:)`
    pub fn tabs(&self, pane: PaneId) -> Result<Vec<PanelId>, SplitError> {
        self.root
            .as_ref()
            .and_then(|r| r.find_pane(pane))
            .map(|p| p.panel_ids.clone())
            .ok_or(SplitError::UnknownPane(pane))
    }

    /// `selectedTab(inPane:)`
    pub fn selected_tab(&self, pane: PaneId) -> Result<Option<PanelId>, SplitError> {
        self.root
            .as_ref()
            .and_then(|r| r.find_pane(pane))
            .map(|p| p.selected)
            .ok_or(SplitError::UnknownPane(pane))
    }

    /// `createTab(title:kind:inPane:)` — appends a panel and selects it.
    pub fn create_tab(&mut self, pane: PaneId, panel: PanelId) -> Result<(), SplitError> {
        let target = self
            .root
            .as_mut()
            .and_then(|r| r.find_pane_mut(pane))
            .ok_or(SplitError::UnknownPane(pane))?;
        target.add_panel(panel);
        Ok(())
    }

    /// `selectTab(_:inPane:)`
    pub fn select_tab(&mut self, pane: PaneId, panel: PanelId) -> Result<(), SplitError> {
        let target = self
            .root
            .as_mut()
            .and_then(|r| r.find_pane_mut(pane))
            .ok_or(SplitError::UnknownPane(pane))?;
        if !target.panel_ids.contains(&panel) {
            return Err(SplitError::UnknownPanel(panel));
        }
        target.selected = Some(panel);
        Ok(())
    }

    /// `closeTab(_:inPane:)`, honouring `autoCloseEmptyPanes`.
    pub fn close_tab(&mut self, pane: PaneId, panel: PanelId) -> Result<(), SplitError> {
        let target = self
            .root
            .as_mut()
            .and_then(|r| r.find_pane_mut(pane))
            .ok_or(SplitError::UnknownPane(pane))?;
        if !target.remove_panel(panel) {
            return Err(SplitError::UnknownPanel(panel));
        }
        if target.is_empty() && self.policy.auto_close_empty_panes {
            self.close_pane(pane)?;
        }
        Ok(())
    }

    /// `moveTab(_:toPane:atIndex:)` — the cross-pane tab drag.
    pub fn move_tab(
        &mut self,
        panel: PanelId,
        from: PaneId,
        to: PaneId,
        index: Option<usize>,
    ) -> Result<(), SplitError> {
        if from == to {
            return Ok(());
        }
        {
            let source = self
                .root
                .as_mut()
                .and_then(|r| r.find_pane_mut(from))
                .ok_or(SplitError::UnknownPane(from))?;
            if !source.remove_panel(panel) {
                return Err(SplitError::UnknownPanel(panel));
            }
        }
        {
            let dest = self
                .root
                .as_mut()
                .and_then(|r| r.find_pane_mut(to))
                .ok_or(SplitError::UnknownPane(to))?;
            let at = index.unwrap_or(dest.panel_ids.len()).min(dest.panel_ids.len());
            dest.panel_ids.insert(at, panel);
            dest.selected = Some(panel);
        }
        // Emptying the source pane closes it, same as closing its last tab.
        let source_empty = self
            .root
            .as_ref()
            .and_then(|r| r.find_pane(from))
            .is_some_and(Pane::is_empty);
        if source_empty && self.policy.auto_close_empty_panes {
            self.close_pane(from)?;
        }
        Ok(())
    }

    /// `splitPane(_:orientation:withTab:insertFirst:)`
    ///
    /// **The single code path** for both the socket's `surface.split` and the split shortcut — ADR
    /// 0003 constraint (b).
    pub fn split_pane(
        &mut self,
        target: PaneId,
        orientation: Orientation,
        panel: PanelId,
        insert_first: bool,
    ) -> Result<PaneId, SplitError> {
        let new_id = self.alloc_pane();
        let split_id = self.alloc_split();
        let new_pane = Pane::new(new_id, panel);

        let root = self.root.as_mut().ok_or(SplitError::UnknownPane(target))?;
        if !root.split_pane(target, split_id, orientation, new_pane, insert_first) {
            // Give the ids back so a failed split does not leave gaps.
            self.next_pane -= 1;
            self.next_split -= 1;
            return Err(SplitError::UnknownPane(target));
        }
        self.focused = Some(new_id);
        Ok(new_id)
    }

    /// `closePane(_:)`
    pub fn close_pane(&mut self, pane: PaneId) -> Result<(), SplitError> {
        let root = self.root.take().ok_or(SplitError::UnknownPane(pane))?;
        if !root.pane_ids().contains(&pane) {
            self.root = Some(root);
            return Err(SplitError::UnknownPane(pane));
        }
        match root.remove_pane(pane) {
            Some(next) => {
                if self.focused == Some(pane) {
                    self.focused = next.pane_ids().first().copied();
                }
                self.root = Some(next);
                self.full_width_tab_mode.remove(&pane);
                if self.zoomed == Some(pane) {
                    self.zoomed = None;
                }
                Ok(())
            }
            None => {
                if self.policy.allow_close_last_pane {
                    self.focused = None;
                    self.full_width_tab_mode.remove(&pane);
                    Ok(())
                } else {
                    // Restore the tree untouched — refusing must not destroy state.
                    self.root = Some(Node::leaf(pane, PanelId(0)));
                    Err(SplitError::WouldCloseLastPane)
                }
            }
        }
    }

    /// `focusPane(_:)`
    pub fn focus_pane(&mut self, pane: PaneId) -> Result<(), SplitError> {
        if !self.all_pane_ids().contains(&pane) {
            return Err(SplitError::UnknownPane(pane));
        }
        self.focused = Some(pane);
        Ok(())
    }

    pub fn focused_pane(&self) -> Option<PaneId> {
        self.focused
    }

    /// `adjacentPane(to:direction:)` then focus it.
    pub fn focus_direction(&mut self, area: Rect, direction: Direction) -> Option<PaneId> {
        let root = self.root.as_ref()?;
        let from = self.focused?;
        let layout = root.layout(area);
        let next = directional_neighbor(&layout, from, direction)?;
        self.focused = Some(next);
        Some(next)
    }

    /// `setDividerPosition(_:forSplit:fromExternal:)`
    pub fn set_divider_position(&mut self, split: SplitId, value: f64) -> Result<(), SplitError> {
        let root = self.root.as_mut().ok_or(SplitError::UnknownSplit(split))?;
        if root.set_divider(split, value) {
            Ok(())
        } else {
            Err(SplitError::UnknownSplit(split))
        }
    }

    /// Resize the split a pane sits in, by a fraction.
    pub fn resize_pane(&mut self, pane: PaneId, delta: f64) -> Result<(), SplitError> {
        let root = self.root.as_mut().ok_or(SplitError::UnknownPane(pane))?;
        let (split, is_first) = root
            .split_for_pane(pane)
            .ok_or(SplitError::UnknownPane(pane))?;
        let current = current_divider(root, split).unwrap_or(0.5);
        // Growing a pane on the `second` side means *shrinking* the divider.
        let next = if is_first { current + delta } else { current - delta };
        root.set_divider(split, next);
        Ok(())
    }

    /// `setFullWidthTabMode(_:inPane:)` — side-table state, outside the tree.
    pub fn set_full_width_tab_mode(&mut self, pane: PaneId, on: bool) -> Result<(), SplitError> {
        if !self.all_pane_ids().contains(&pane) {
            return Err(SplitError::UnknownPane(pane));
        }
        self.full_width_tab_mode.insert(pane, on);
        Ok(())
    }

    /// `isFullWidthTabMode(inPane:)`
    pub fn full_width_tab_mode(&self, pane: PaneId) -> bool {
        self.full_width_tab_mode.get(&pane).copied().unwrap_or(false)
    }

    /// `treeSnapshot()` — every pane's rectangle for the current area.
    ///
    /// When a pane is zoomed it is the only entry, filling the area. Hidden panes keep running; they
    /// are simply not laid out, which is what lets un-zoom be instant and lossless.
    pub fn layout(&self, area: Rect) -> BTreeMap<PaneId, Rect> {
        if let Some(zoomed) = self.zoomed
            && self.all_pane_ids().contains(&zoomed)
        {
            return BTreeMap::from([(zoomed, area)]);
        }
        self.root
            .as_ref()
            .map(|r| r.layout(area))
            .unwrap_or_default()
    }

    /// `togglePaneZoom(inPane:)`. Returns the pane now zoomed, or `None` if un-zoomed.
    pub fn toggle_zoom(&mut self, pane: PaneId) -> Result<Option<PaneId>, SplitError> {
        if !self.all_pane_ids().contains(&pane) {
            return Err(SplitError::UnknownPane(pane));
        }
        self.zoomed = if self.zoomed == Some(pane) {
            None
        } else {
            // Zooming also focuses: a hidden pane must never hold focus.
            self.focused = Some(pane);
            Some(pane)
        };
        Ok(self.zoomed)
    }

    /// A split's orientation, for cursor selection and hit-testing.
    pub fn split_orientation(&self, split: SplitId) -> Option<Orientation> {
        fn walk(node: &Node, target: SplitId) -> Option<Orientation> {
            let Node::Split {
                id,
                orientation,
                first,
                second,
                ..
            } = node
            else {
                return None;
            };
            if *id == target {
                return Some(*orientation);
            }
            walk(first, target).or_else(|| walk(second, target))
        }
        walk(self.root.as_ref()?, split)
    }

    /// `zoomedPaneId`
    pub fn zoomed_pane(&self) -> Option<PaneId> {
        self.zoomed
    }

    /// Drag a divider by a pixel delta.
    ///
    /// Converts pixels to a fraction using the split's own extent, so a drag feels the same in a
    /// narrow pane as a wide one. `resize_pane` takes a fraction; this is what a mouse produces.
    pub fn drag_divider(
        &mut self,
        split: SplitId,
        delta_px: i32,
        area: Rect,
    ) -> Result<(), SplitError> {
        let extent = self.split_extent(split, area).ok_or(SplitError::UnknownSplit(split))?;
        if extent <= 0 {
            return Ok(());
        }
        let current = self
            .root
            .as_ref()
            .and_then(|r| current_divider(r, split))
            .unwrap_or(0.5);
        self.set_divider_position(split, current + delta_px as f64 / extent as f64)
    }

    /// The pixel extent a split divides, along its own axis.
    fn split_extent(&self, split: SplitId, area: Rect) -> Option<i32> {
        fn walk(node: &Node, area: Rect, target: SplitId) -> Option<i32> {
            let Node::Split {
                id,
                orientation,
                divider,
                first,
                second,
            } = node
            else {
                return None;
            };
            if *id == target {
                return Some(match orientation {
                    Orientation::Horizontal => area.width,
                    Orientation::Vertical => area.height,
                });
            }
            let (a, b) = crate::split_rect_for(area, *orientation, *divider);
            walk(first, a, target).or_else(|| walk(second, b, target))
        }
        walk(self.root.as_ref()?, area, split)
    }

    /// The innermost split whose divider lies within `tolerance` pixels of a point.
    ///
    /// What a mouse-down consults to decide whether a drag starts.
    pub fn divider_at(&self, area: Rect, x: i32, y: i32, tolerance: i32) -> Option<SplitId> {
        fn walk(
            node: &Node,
            area: Rect,
            x: i32,
            y: i32,
            tolerance: i32,
        ) -> Option<SplitId> {
            let Node::Split {
                id,
                orientation,
                divider,
                first,
                second,
            } = node
            else {
                return None;
            };
            let (a, b) = crate::split_rect_for(area, *orientation, *divider);
            // Children first: an inner divider sits on top of an outer one.
            if let Some(found) = walk(first, a, x, y, tolerance) {
                return Some(found);
            }
            if let Some(found) = walk(second, b, x, y, tolerance) {
                return Some(found);
            }
            let hit = match orientation {
                Orientation::Horizontal => {
                    (x - b.x).abs() <= tolerance && y >= area.y && y < area.y + area.height
                }
                Orientation::Vertical => {
                    (y - b.y).abs() <= tolerance && x >= area.x && x < area.x + area.width
                }
            };
            hit.then_some(*id)
        }
        walk(self.root.as_ref()?, area, x, y, tolerance)
    }

    /// Swap two panes' positions.
    pub fn swap_panes(&mut self, a: PaneId, b: PaneId) -> Result<(), SplitError> {
        let root = self.root.as_mut().ok_or(SplitError::UnknownPane(a))?;
        if root.swap_panes(a, b) {
            Ok(())
        } else {
            Err(SplitError::UnknownPane(b))
        }
    }

    /// The fail-closed guard from `restoreExistingLayout`.
    ///
    /// Returns the live panels that the snapshot does not account for. A non-empty result means
    /// restore **must refuse without mutating**, preserving the current topology rather than
    /// orphaning tabs into the root.
    pub fn restore_would_orphan(&self, desired: &BTreeSet<PanelId>) -> Vec<PanelId> {
        self.all_pane_ids()
            .into_iter()
            .filter_map(|p| self.tabs(p).ok())
            .flatten()
            .filter(|panel| !desired.contains(panel))
            .collect()
    }

    /// Check the guard and report, without mutating.
    pub fn check_restore(&self, desired: &BTreeSet<PanelId>) -> Result<(), SplitError> {
        let missing = self.restore_would_orphan(desired);
        if missing.is_empty() {
            Ok(())
        } else {
            Err(SplitError::RestoreWouldOrphanTabs { missing })
        }
    }
}

fn current_divider(node: &Node, target: SplitId) -> Option<f64> {
    match node {
        Node::Leaf(_) => None,
        Node::Split {
            id,
            divider,
            first,
            second,
            ..
        } => {
            if *id == target {
                Some(*divider)
            } else {
                current_divider(first, target).or_else(|| current_divider(second, target))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn controller() -> SplitController {
        SplitController::new(PanelId(1), SplitPolicy::default())
    }

    #[test]
    fn split_is_one_path_for_both_entry_points() {
        // Constraint (b): the socket and the shortcut call this same method.
        let mut c = controller();
        let from_socket = c.split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false);
        assert!(from_socket.is_ok());
        let from_shortcut = c.split_pane(PaneId(1), Orientation::Vertical, PanelId(3), false);
        assert!(from_shortcut.is_ok());
        assert_eq!(c.all_pane_ids().len(), 3);
    }

    #[test]
    fn split_focuses_the_new_pane() {
        let mut c = controller();
        let new = c
            .split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        assert_eq!(c.focused_pane(), Some(new));
    }

    #[test]
    fn a_failed_split_does_not_consume_ids() {
        let mut c = controller();
        let before = (c.next_pane, c.next_split);
        assert!(c.split_pane(PaneId(99), Orientation::Horizontal, PanelId(2), false).is_err());
        assert_eq!((c.next_pane, c.next_split), before);
    }

    #[test]
    fn closing_the_last_pane_is_refused_and_leaves_the_tree_intact() {
        let mut c = controller();
        assert_eq!(c.close_pane(PaneId(1)), Err(SplitError::WouldCloseLastPane));
        assert_eq!(c.all_pane_ids().len(), 1, "tree must survive a refused close");
    }

    #[test]
    fn dock_policy_permits_closing_the_last_pane() {
        // The Mac app configures Workspace and Dock differently; the policy flag is why.
        let mut c = SplitController::new(
            PanelId(1),
            SplitPolicy {
                allow_close_last_pane: true,
                auto_close_empty_panes: true,
            },
        );
        assert!(c.close_pane(PaneId(1)).is_ok());
    }

    #[test]
    fn closing_a_pane_collapses_and_moves_focus() {
        let mut c = controller();
        let new = c
            .split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        assert_eq!(c.focused_pane(), Some(new));
        c.close_pane(new).unwrap();
        assert_eq!(c.all_pane_ids(), vec![PaneId(1)]);
        assert_eq!(c.focused_pane(), Some(PaneId(1)), "focus must not dangle");
    }

    #[test]
    fn closing_the_last_tab_closes_the_pane() {
        let mut c = controller();
        c.split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        c.close_tab(PaneId(2), PanelId(2)).unwrap();
        assert_eq!(c.all_pane_ids(), vec![PaneId(1)]);
    }

    #[test]
    fn moving_the_last_tab_out_closes_the_source_pane() {
        let mut c = controller();
        let second = c
            .split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        c.move_tab(PanelId(2), second, PaneId(1), None).unwrap();
        assert_eq!(c.all_pane_ids(), vec![PaneId(1)]);
        assert_eq!(c.tabs(PaneId(1)).unwrap(), vec![PanelId(1), PanelId(2)]);
    }

    #[test]
    fn full_width_tab_mode_is_side_table_state() {
        // It is persisted per leaf but lives outside the tree node.
        let mut c = controller();
        assert!(!c.full_width_tab_mode(PaneId(1)));
        c.set_full_width_tab_mode(PaneId(1), true).unwrap();
        assert!(c.full_width_tab_mode(PaneId(1)));
        assert!(c.set_full_width_tab_mode(PaneId(99), true).is_err());
    }

    #[test]
    fn full_width_mode_is_dropped_when_its_pane_closes() {
        let mut c = controller();
        let new = c
            .split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        c.set_full_width_tab_mode(new, true).unwrap();
        c.close_pane(new).unwrap();
        assert!(!c.full_width_tab_mode(new), "stale side-table entry");
    }

    #[test]
    fn restore_is_fail_closed_when_a_live_tab_is_missing() {
        // The shipped reconciliation policy constraint (a) protects.
        let mut c = controller();
        c.create_tab(PaneId(1), PanelId(42)).unwrap();

        let desired: BTreeSet<PanelId> = [PanelId(1)].into_iter().collect();
        match c.check_restore(&desired) {
            Err(SplitError::RestoreWouldOrphanTabs { missing }) => {
                assert_eq!(missing, vec![PanelId(42)]);
            }
            other => panic!("expected a fail-closed refusal, got {other:?}"),
        }
        assert_eq!(c.tabs(PaneId(1)).unwrap().len(), 2, "must not mutate");
    }

    #[test]
    fn restore_proceeds_when_the_snapshot_covers_every_live_tab() {
        let c = controller();
        let desired: BTreeSet<PanelId> = [PanelId(1), PanelId(7)].into_iter().collect();
        assert!(c.check_restore(&desired).is_ok());
    }

    #[test]
    fn resize_moves_the_divider_in_the_right_direction() {
        let mut c = controller();
        let second = c
            .split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        let area = Rect::new(0, 0, 1000, 400);

        let before = c.layout(area)[&PaneId(1)].width;
        // Growing the second pane should shrink the first.
        c.resize_pane(second, 0.1).unwrap();
        let after = c.layout(area)[&PaneId(1)].width;
        assert!(after < before, "first pane should shrink: {before} -> {after}");
    }

    #[test]
    fn directional_focus_walks_the_tree() {
        let mut c = controller();
        c.split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        let area = Rect::new(0, 0, 1000, 400);
        c.focus_pane(PaneId(1)).unwrap();
        assert_eq!(c.focus_direction(area, Direction::Right), Some(PaneId(2)));
        assert_eq!(c.focus_direction(area, Direction::Left), Some(PaneId(1)));
        assert_eq!(c.focus_direction(area, Direction::Up), None);
    }

    #[test]
    fn zoom_fills_the_area_and_hides_siblings() {
        let mut c = controller();
        let second = c
            .split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        let area = Rect::new(0, 0, 1000, 600);
        assert_eq!(c.layout(area).len(), 2);

        assert_eq!(c.toggle_zoom(second).unwrap(), Some(second));
        let zoomed = c.layout(area);
        assert_eq!(zoomed.len(), 1, "only the zoomed pane is laid out");
        assert_eq!(zoomed[&second], area, "it fills the window");
    }

    #[test]
    fn unzoom_restores_the_previous_geometry_exactly() {
        let mut c = controller();
        let second = c
            .split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        c.set_divider_position(SplitId(1), 0.37).unwrap();
        let area = Rect::new(0, 0, 1000, 600);
        let before = c.layout(area);

        c.toggle_zoom(second).unwrap();
        assert_eq!(c.toggle_zoom(second).unwrap(), None, "toggles off");
        assert_eq!(c.layout(area), before, "zoom must not disturb the tree");
    }

    #[test]
    fn zooming_focuses_the_pane_so_focus_is_never_hidden() {
        let mut c = controller();
        let second = c
            .split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        c.focus_pane(PaneId(1)).unwrap();
        c.toggle_zoom(second).unwrap();
        assert_eq!(c.focused_pane(), Some(second));
    }

    #[test]
    fn closing_the_zoomed_pane_clears_zoom() {
        let mut c = controller();
        let second = c
            .split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        c.toggle_zoom(second).unwrap();
        c.close_pane(second).unwrap();
        assert_eq!(c.zoomed_pane(), None, "a closed pane cannot stay zoomed");
        assert_eq!(c.layout(Rect::new(0, 0, 800, 600)).len(), 1);
    }

    #[test]
    fn dragging_a_divider_moves_it_by_pixels() {
        let mut c = controller();
        c.split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        let area = Rect::new(0, 0, 1000, 600);
        assert_eq!(c.layout(area)[&PaneId(1)].width, 500);

        c.drag_divider(SplitId(1), 100, area).unwrap();
        assert_eq!(
            c.layout(area)[&PaneId(1)].width,
            600,
            "a 100px drag moves the divider 100px"
        );
    }

    #[test]
    fn a_drag_is_clamped_so_a_pane_never_vanishes() {
        let mut c = controller();
        c.split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        let area = Rect::new(0, 0, 1000, 600);
        c.drag_divider(SplitId(1), 10_000, area).unwrap();
        let layout = c.layout(area);
        assert!(layout.values().all(|r| r.width > 0), "no pane collapses");
    }

    #[test]
    fn divider_hit_testing_finds_the_split_under_the_cursor() {
        let mut c = controller();
        c.split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        let area = Rect::new(0, 0, 1000, 600);

        // The divider sits at x = 500.
        assert_eq!(c.divider_at(area, 500, 300, 4), Some(SplitId(1)));
        assert_eq!(c.divider_at(area, 502, 300, 4), Some(SplitId(1)));
        assert_eq!(c.divider_at(area, 400, 300, 4), None, "nowhere near it");
    }

    #[test]
    fn hit_testing_prefers_the_inner_divider() {
        let mut c = controller();
        let second = c
            .split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        c.split_pane(second, Orientation::Vertical, PanelId(3), false)
            .unwrap();
        let area = Rect::new(0, 0, 1000, 600);
        // The inner horizontal divider crosses the right half at y = 300.
        assert_eq!(c.divider_at(area, 750, 300, 4), Some(SplitId(2)));
    }

    #[test]
    fn unknown_ids_are_reported_not_panicked() {
        let mut c = controller();
        assert!(matches!(c.tabs(PaneId(9)), Err(SplitError::UnknownPane(_))));
        assert!(matches!(
            c.select_tab(PaneId(1), PanelId(9)),
            Err(SplitError::UnknownPanel(_))
        ));
        assert!(matches!(
            c.set_divider_position(SplitId(9), 0.5),
            Err(SplitError::UnknownSplit(_))
        ));
        assert!(matches!(c.focus_pane(PaneId(9)), Err(SplitError::UnknownPane(_))));
    }
}
