//! The split tree, written to cmux's persisted shape.
//!
//! [ADR 0003](../../../cmux-port/DECISIONS/0003-split-tree.md): a purpose-built binary tree rather
//! than reusing `cmux-tui-core`'s `Node` (not extractable — `model.rs` depends on the resource router
//! and `Surface`) or "porting" bonsplit (whose model is 118 lines; the rest of the library is AppKit
//! tab-bar chrome this port replaced with Direct2D).
//!
//! ## The shape is not a free choice
//!
//! `SessionSplitContainerLayoutCodec` round-trips exactly this, and it is frozen:
//!
//! ```swift
//! SessionSplitLayoutSnapshot { orientation, dividerPosition: Double, first, second }  // no split id
//! SessionPaneLayoutSnapshot  { panelIds: [UUID], selectedPanelId: UUID?, isFullWidthTabMode: Bool? }
//! ```
//!
//! Two consequences that catch people out:
//!
//! - **A leaf holds tabs, not a pane.** `panelIds` is a list with a selection. A tree whose leaf is a
//!   single id cannot represent cmux.
//! - **Split ids are not persisted.** They are allocated at runtime and read off the live tree, so
//!   they must not be expected in a snapshot.
//!
//! `isFullWidthTabMode` is per-pane state that lives *outside* the tree, in a controller side-table —
//! mirrored here by [`SplitController::full_width_tab_mode`].

use std::collections::BTreeMap;

pub mod config;
pub mod controller;
pub mod snapshot;

/// A pane identity. Stable for the life of a pane; not persisted (the codec persists panel ids).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PaneId(pub u64);

/// A panel (surface/tab) identity. This *is* persisted, as a UUID on the macOS side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PanelId(pub u128);

/// A split node identity. Runtime-only — deliberately absent from the persisted shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SplitId(pub u64);

/// Which axis a split divides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    /// Children side by side; the divider is vertical. macOS "split right".
    Horizontal,
    /// Children stacked; the divider is horizontal. macOS "split down".
    Vertical,
}

/// A pixel rectangle.
///
/// `i32`, not the `u16` cell rect `cmux-tui-core` uses: at pixel scale on a wide multi-monitor
/// desktop a `u16` overflows, and its `contains` is written without saturation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        // Saturating so a degenerate rect cannot overflow.
        x >= self.x
            && x < self.x.saturating_add(self.width)
            && y >= self.y
            && y < self.y.saturating_add(self.height)
    }

    pub fn center(&self) -> (i32, i32) {
        (
            self.x.saturating_add(self.width / 2),
            self.y.saturating_add(self.height / 2),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }
}

/// A leaf: an ordered tab strip with a selection.
///
/// Mirrors `SessionPaneLayoutSnapshot`. A pane is never empty in cmux — the codec's restore path
/// relies on that, splitting with placeholder tabs because a split cannot produce an empty side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pane {
    pub id: PaneId,
    /// Panel identities in tab-strip order.
    pub panel_ids: Vec<PanelId>,
    /// The selected panel, or `None` only while a pane is mid-construction.
    pub selected: Option<PanelId>,
}

impl Pane {
    pub fn new(id: PaneId, panel: PanelId) -> Self {
        Self {
            id,
            panel_ids: vec![panel],
            selected: Some(panel),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.panel_ids.is_empty()
    }

    /// Append a panel and select it.
    pub fn add_panel(&mut self, panel: PanelId) {
        if !self.panel_ids.contains(&panel) {
            self.panel_ids.push(panel);
        }
        self.selected = Some(panel);
    }

    /// Remove a panel, moving the selection to a neighbour.
    ///
    /// Selects the panel that took the removed one's index, or the new last — matching a tab strip,
    /// where closing a tab focuses its neighbour rather than jumping to the end.
    pub fn remove_panel(&mut self, panel: PanelId) -> bool {
        let Some(index) = self.panel_ids.iter().position(|p| *p == panel) else {
            return false;
        };
        self.panel_ids.remove(index);
        if self.selected == Some(panel) {
            self.selected = self
                .panel_ids
                .get(index)
                .or_else(|| self.panel_ids.last())
                .copied();
        }
        true
    }
}

/// A node in the split tree.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Leaf(Pane),
    Split {
        /// Runtime-only; never serialized.
        id: SplitId,
        orientation: Orientation,
        /// Fraction of the parent given to `first`, in `0.0..1.0`.
        ///
        /// `f64` because the persisted field is `Double`. The tree is the source of truth: this is
        /// never re-derived from rounded pixel rects, which would drift a little on every restart.
        divider: f64,
        first: Box<Node>,
        second: Box<Node>,
    },
}

/// Minimum pixels a pane may be squeezed to before the divider stops moving.
pub const MIN_PANE_EXTENT: i32 = 24;

impl Node {
    pub fn leaf(id: PaneId, panel: PanelId) -> Self {
        Node::Leaf(Pane::new(id, panel))
    }

    /// Panes in spatial (depth-first, first-then-second) order.
    pub fn pane_ids(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        self.collect_pane_ids(&mut out);
        out
    }

    fn collect_pane_ids(&self, out: &mut Vec<PaneId>) {
        match self {
            Node::Leaf(pane) => out.push(pane.id),
            Node::Split { first, second, .. } => {
                first.collect_pane_ids(out);
                second.collect_pane_ids(out);
            }
        }
    }

    pub fn find_pane(&self, id: PaneId) -> Option<&Pane> {
        match self {
            Node::Leaf(pane) if pane.id == id => Some(pane),
            Node::Leaf(_) => None,
            Node::Split { first, second, .. } => {
                first.find_pane(id).or_else(|| second.find_pane(id))
            }
        }
    }

    pub fn find_pane_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        match self {
            Node::Leaf(pane) if pane.id == id => Some(pane),
            Node::Leaf(_) => None,
            Node::Split { first, second, .. } => first
                .find_pane_mut(id)
                .or_else(|| second.find_pane_mut(id)),
        }
    }

    /// Split `target`, putting `new_pane` on the `second` side (or `first` if `insert_first`).
    ///
    /// Returns false when `target` is not in this tree.
    pub fn split_pane(
        &mut self,
        target: PaneId,
        split_id: SplitId,
        orientation: Orientation,
        new_pane: Pane,
        insert_first: bool,
    ) -> bool {
        match self {
            Node::Leaf(pane) if pane.id == target => {
                let existing = Node::Leaf(pane.clone());
                let fresh = Node::Leaf(new_pane);
                let (first, second) = if insert_first {
                    (fresh, existing)
                } else {
                    (existing, fresh)
                };
                *self = Node::Split {
                    id: split_id,
                    orientation,
                    divider: 0.5,
                    first: Box::new(first),
                    second: Box::new(second),
                };
                true
            }
            Node::Leaf(_) => false,
            Node::Split { first, second, .. } => {
                first.split_pane(target, split_id, orientation, new_pane.clone(), insert_first)
                    || second.split_pane(target, split_id, orientation, new_pane, insert_first)
            }
        }
    }

    /// Remove a pane, collapsing its parent split into the surviving sibling.
    ///
    /// Returns `None` when the removed pane was the whole tree — the caller decides whether that is
    /// allowed (macOS gates it behind `allowCloseLastPane`, which differs for Workspace vs Dock).
    pub fn remove_pane(self, target: PaneId) -> Option<Node> {
        match self {
            Node::Leaf(pane) if pane.id == target => None,
            leaf @ Node::Leaf(_) => Some(leaf),
            Node::Split {
                id,
                orientation,
                divider,
                first,
                second,
            } => {
                let first = first.remove_pane(target);
                let second = second.remove_pane(target);
                match (first, second) {
                    (Some(f), Some(s)) => Some(Node::Split {
                        id,
                        orientation,
                        divider,
                        first: Box::new(f),
                        second: Box::new(s),
                    }),
                    // Collapse: the surviving child replaces the split, preserving its own subtree
                    // and divider — the same rule as the codec's `pruned(_:keeping:)`.
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }

    /// Exchange the positions of two panes.
    pub fn swap_panes(&mut self, a: PaneId, b: PaneId) -> bool {
        if a == b {
            return false;
        }
        let ids = self.pane_ids();
        if !ids.contains(&a) || !ids.contains(&b) {
            return false;
        }
        let (Some(pane_a), Some(pane_b)) = (
            self.find_pane(a).cloned(),
            self.find_pane(b).cloned(),
        ) else {
            return false;
        };
        // Must be a single pass. Writing `pane_b` into slot `a` first would leave two panes with
        // id `b` in the tree, and the next lookup would find the one just written — swapping a pane
        // with itself and silently doing nothing.
        self.replace_panes(a, &pane_b, b, &pane_a);
        true
    }

    /// Overwrite the leaf holding `a` with `with_a`, and the leaf holding `b` with `with_b`, in one
    /// traversal.
    fn replace_panes(&mut self, a: PaneId, with_a: &Pane, b: PaneId, with_b: &Pane) {
        match self {
            Node::Leaf(pane) => {
                if pane.id == a {
                    *pane = with_a.clone();
                } else if pane.id == b {
                    *pane = with_b.clone();
                }
            }
            Node::Split { first, second, .. } => {
                first.replace_panes(a, with_a, b, with_b);
                second.replace_panes(a, with_a, b, with_b);
            }
        }
    }

    /// Set a split's divider, clamped so neither side collapses.
    pub fn set_divider(&mut self, target: SplitId, value: f64) -> bool {
        match self {
            Node::Leaf(_) => false,
            Node::Split {
                id,
                divider,
                first,
                second,
                ..
            } => {
                if *id == target {
                    *divider = value.clamp(0.05, 0.95);
                    true
                } else {
                    first.set_divider(target, value) || second.set_divider(target, value)
                }
            }
        }
    }

    /// The innermost split containing `pane`, with the side it sits on.
    pub fn split_for_pane(&self, pane: PaneId) -> Option<(SplitId, bool)> {
        match self {
            Node::Leaf(_) => None,
            Node::Split {
                id, first, second, ..
            } => {
                if let Some(found) = first.split_for_pane(pane) {
                    return Some(found);
                }
                if let Some(found) = second.split_for_pane(pane) {
                    return Some(found);
                }
                if first.pane_ids().contains(&pane) {
                    Some((*id, true))
                } else if second.pane_ids().contains(&pane) {
                    Some((*id, false))
                } else {
                    None
                }
            }
        }
    }

    /// Compute every pane's rectangle.
    pub fn layout(&self, area: Rect) -> BTreeMap<PaneId, Rect> {
        let mut out = BTreeMap::new();
        self.layout_into(area, &mut out);
        out
    }

    fn layout_into(&self, area: Rect, out: &mut BTreeMap<PaneId, Rect>) {
        match self {
            Node::Leaf(pane) => {
                out.insert(pane.id, area);
            }
            Node::Split {
                orientation,
                divider,
                first,
                second,
                ..
            } => {
                let (a, b) = split_rect(area, *orientation, *divider);
                first.layout_into(a, out);
                second.layout_into(b, out);
            }
        }
    }
}

/// Divide a rectangle, keeping both sides at least [`MIN_PANE_EXTENT`] where the area allows.
fn split_rect(area: Rect, orientation: Orientation, divider: f64) -> (Rect, Rect) {
    match orientation {
        Orientation::Horizontal => {
            let first_w = apportion(area.width, divider);
            (
                Rect::new(area.x, area.y, first_w, area.height),
                Rect::new(
                    area.x.saturating_add(first_w),
                    area.y,
                    area.width - first_w,
                    area.height,
                ),
            )
        }
        Orientation::Vertical => {
            let first_h = apportion(area.height, divider);
            (
                Rect::new(area.x, area.y, area.width, first_h),
                Rect::new(
                    area.x,
                    area.y.saturating_add(first_h),
                    area.width,
                    area.height - first_h,
                ),
            )
        }
    }
}

/// Give `divider` of `extent` to the first side, without starving either.
fn apportion(extent: i32, divider: f64) -> i32 {
    if extent <= 0 {
        return 0;
    }
    let raw = (extent as f64 * divider).round() as i32;
    if extent >= MIN_PANE_EXTENT * 2 {
        raw.clamp(MIN_PANE_EXTENT, extent - MIN_PANE_EXTENT)
    } else {
        // Too small to honour the minimum; split as evenly as possible rather than erroring.
        raw.clamp(0, extent)
    }
}

/// A direction for focus movement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// The pane adjacent to `from` in `direction`.
///
/// Ranks candidates by **edge overlap first, then centre distance** — the algorithm `cmux-tui-core`
/// uses, lifted deliberately (ADR 0003 binding condition 5) because a purely nearest-centre rule
/// picks visibly wrong panes when one side of a split is divided several times.
pub fn directional_neighbor(
    layout: &BTreeMap<PaneId, Rect>,
    from: PaneId,
    direction: Direction,
) -> Option<PaneId> {
    let origin = *layout.get(&from)?;
    let mut best: Option<(i32, i32, PaneId)> = None;

    for (&id, &rect) in layout {
        if id == from || rect.is_empty() {
            continue;
        }
        let beyond = match direction {
            Direction::Left => rect.x + rect.width <= origin.x,
            Direction::Right => rect.x >= origin.x + origin.width,
            Direction::Up => rect.y + rect.height <= origin.y,
            Direction::Down => rect.y >= origin.y + origin.height,
        };
        if !beyond {
            continue;
        }

        // Overlap along the perpendicular axis.
        let overlap = match direction {
            Direction::Left | Direction::Right => {
                (origin.y + origin.height).min(rect.y + rect.height) - origin.y.max(rect.y)
            }
            Direction::Up | Direction::Down => {
                (origin.x + origin.width).min(rect.x + rect.width) - origin.x.max(rect.x)
            }
        };
        if overlap <= 0 {
            continue;
        }

        let distance = match direction {
            Direction::Left => origin.x - (rect.x + rect.width),
            Direction::Right => rect.x - (origin.x + origin.width),
            Direction::Up => origin.y - (rect.y + rect.height),
            Direction::Down => rect.y - (origin.y + origin.height),
        };

        // More overlap wins; ties break on the nearer pane, then on id for determinism.
        let candidate = (-overlap, distance, id);
        if best.is_none_or(|current| candidate < current) {
            best = Some(candidate);
        }
    }

    best.map(|(_, _, id)| id)
}

pub use controller::{SplitController, SplitError, SplitPolicy};
pub use config::{ConfigDirection, ConfigError, ConfigLayout, ConfigSurface, DesugaredLayout};
pub use snapshot::{LayoutNode, PaneSnapshot, SnapshotError, SnapshotOrientation, SplitSnapshot};

/// Divide a rectangle — exposed for the controller's divider hit-testing and extent maths.
pub(crate) fn split_rect_for(
    area: Rect,
    orientation: Orientation,
    divider: f64,
) -> (Rect, Rect) {
    split_rect(area, orientation, divider)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(n: u64) -> Pane {
        Pane::new(PaneId(n), PanelId(n as u128 * 100))
    }

    fn tree() -> Node {
        Node::Leaf(pane(1))
    }

    #[test]
    fn a_leaf_holds_tabs_not_a_single_pane() {
        // The shape mismatch that eliminated the cmux-tui-core model.
        let mut p = pane(1);
        p.add_panel(PanelId(2));
        p.add_panel(PanelId(3));
        assert_eq!(p.panel_ids.len(), 3);
        assert_eq!(p.selected, Some(PanelId(3)));
    }

    #[test]
    fn closing_a_tab_selects_its_neighbour_not_the_last() {
        let mut p = pane(1);
        p.add_panel(PanelId(2));
        p.add_panel(PanelId(3));
        p.selected = Some(PanelId(2));
        p.remove_panel(PanelId(2));
        assert_eq!(p.selected, Some(PanelId(3)), "should take the next tab's slot");
    }

    #[test]
    fn closing_the_last_tab_falls_back_to_the_previous() {
        let mut p = pane(1);
        p.add_panel(PanelId(2));
        p.selected = Some(PanelId(2));
        p.remove_panel(PanelId(2));
        assert_eq!(p.selected, Some(PanelId(100)));
    }

    #[test]
    fn split_creates_a_binary_node_at_half() {
        let mut t = tree();
        assert!(t.split_pane(PaneId(1), SplitId(1), Orientation::Horizontal, pane(2), false));
        match &t {
            Node::Split {
                orientation,
                divider,
                ..
            } => {
                assert_eq!(*orientation, Orientation::Horizontal);
                assert_eq!(*divider, 0.5);
            }
            _ => panic!("expected a split"),
        }
        assert_eq!(t.pane_ids(), vec![PaneId(1), PaneId(2)]);
    }

    #[test]
    fn insert_first_controls_which_side_is_new() {
        let mut t = tree();
        t.split_pane(PaneId(1), SplitId(1), Orientation::Horizontal, pane(2), true);
        assert_eq!(t.pane_ids(), vec![PaneId(2), PaneId(1)]);
    }

    #[test]
    fn splitting_a_missing_pane_is_a_no_op() {
        let mut t = tree();
        assert!(!t.split_pane(PaneId(99), SplitId(1), Orientation::Vertical, pane(2), false));
        assert_eq!(t.pane_ids(), vec![PaneId(1)]);
    }

    #[test]
    fn removing_a_pane_collapses_the_parent_into_the_sibling() {
        // The codec's `pruned(_:keeping:)` rule.
        let mut t = tree();
        t.split_pane(PaneId(1), SplitId(1), Orientation::Horizontal, pane(2), false);
        let t = t.remove_pane(PaneId(2)).expect("tree survives");
        assert!(matches!(t, Node::Leaf(_)), "split should collapse to a leaf");
        assert_eq!(t.pane_ids(), vec![PaneId(1)]);
    }

    #[test]
    fn collapse_preserves_a_deeper_subtree() {
        let mut t = tree();
        t.split_pane(PaneId(1), SplitId(1), Orientation::Horizontal, pane(2), false);
        t.split_pane(PaneId(2), SplitId(2), Orientation::Vertical, pane(3), false);
        // Removing pane 1 collapses the outer split onto the inner one.
        let t = t.remove_pane(PaneId(1)).expect("survives");
        assert_eq!(t.pane_ids(), vec![PaneId(2), PaneId(3)]);
        assert!(matches!(t, Node::Split { id: SplitId(2), .. }));
    }

    #[test]
    fn removing_the_only_pane_yields_nothing() {
        assert!(tree().remove_pane(PaneId(1)).is_none());
    }

    #[test]
    fn layout_tiles_exactly_with_no_gaps_or_overlap() {
        let mut t = tree();
        t.split_pane(PaneId(1), SplitId(1), Orientation::Horizontal, pane(2), false);
        t.split_pane(PaneId(2), SplitId(2), Orientation::Vertical, pane(3), false);

        let area = Rect::new(0, 0, 1000, 600);
        let layout = t.layout(area);
        assert_eq!(layout.len(), 3);

        let covered: i64 = layout.values().map(|r| r.width as i64 * r.height as i64).sum();
        assert_eq!(
            covered,
            area.width as i64 * area.height as i64,
            "panes must tile the area exactly: {layout:?}"
        );
    }

    #[test]
    fn divider_is_clamped_so_neither_side_vanishes() {
        let mut t = tree();
        t.split_pane(PaneId(1), SplitId(1), Orientation::Horizontal, pane(2), false);
        assert!(t.set_divider(SplitId(1), 5.0));
        let layout = t.layout(Rect::new(0, 0, 1000, 600));
        for (id, rect) in &layout {
            assert!(rect.width > 0, "pane {id:?} collapsed: {rect:?}");
        }
    }

    #[test]
    fn divider_survives_a_layout_round_trip_without_drift() {
        // The reason `divider` is the source of truth and is never re-derived from pixels.
        let mut t = tree();
        t.split_pane(PaneId(1), SplitId(1), Orientation::Horizontal, pane(2), false);
        t.set_divider(SplitId(1), 0.37);
        for _ in 0..50 {
            let _ = t.layout(Rect::new(0, 0, 997, 601));
        }
        match &t {
            Node::Split { divider, .. } => assert!((*divider - 0.37).abs() < 1e-12),
            _ => panic!("expected split"),
        }
    }

    #[test]
    fn swap_exchanges_two_panes() {
        let mut t = tree();
        t.split_pane(PaneId(1), SplitId(1), Orientation::Horizontal, pane(2), false);
        assert!(t.swap_panes(PaneId(1), PaneId(2)));
        assert_eq!(t.pane_ids(), vec![PaneId(2), PaneId(1)]);
        assert!(!t.swap_panes(PaneId(1), PaneId(1)), "self-swap is a no-op");
        assert!(!t.swap_panes(PaneId(1), PaneId(99)), "unknown pane is a no-op");
    }

    #[test]
    fn directional_focus_prefers_the_pane_sharing_the_most_edge() {
        //  +--------+-----+
        //  |        |  2  |
        //  |   1    +-----+
        //  |        |  3  |
        //  +--------+-----+
        let mut t = tree();
        t.split_pane(PaneId(1), SplitId(1), Orientation::Horizontal, pane(2), false);
        t.split_pane(PaneId(2), SplitId(2), Orientation::Vertical, pane(3), false);
        let layout = t.layout(Rect::new(0, 0, 1000, 600));

        // From 1, moving right: both 2 and 3 are beyond; 2 wins on id order after equal overlap.
        let right = directional_neighbor(&layout, PaneId(1), Direction::Right);
        assert!(matches!(right, Some(PaneId(2)) | Some(PaneId(3))));
        // From 2, moving down reaches 3; moving left reaches 1.
        assert_eq!(
            directional_neighbor(&layout, PaneId(2), Direction::Down),
            Some(PaneId(3))
        );
        assert_eq!(
            directional_neighbor(&layout, PaneId(2), Direction::Left),
            Some(PaneId(1))
        );
    }

    #[test]
    fn directional_focus_returns_none_at_an_edge() {
        let mut t = tree();
        t.split_pane(PaneId(1), SplitId(1), Orientation::Horizontal, pane(2), false);
        let layout = t.layout(Rect::new(0, 0, 1000, 600));
        assert_eq!(directional_neighbor(&layout, PaneId(1), Direction::Left), None);
        assert_eq!(directional_neighbor(&layout, PaneId(1), Direction::Up), None);
    }

    #[test]
    fn split_for_pane_finds_the_innermost_split_and_side() {
        let mut t = tree();
        t.split_pane(PaneId(1), SplitId(1), Orientation::Horizontal, pane(2), false);
        t.split_pane(PaneId(2), SplitId(2), Orientation::Vertical, pane(3), false);
        assert_eq!(t.split_for_pane(PaneId(3)), Some((SplitId(2), false)));
        assert_eq!(t.split_for_pane(PaneId(1)), Some((SplitId(1), true)));
    }

    #[test]
    fn degenerate_areas_do_not_panic_or_overflow() {
        let mut t = tree();
        t.split_pane(PaneId(1), SplitId(1), Orientation::Horizontal, pane(2), false);
        for area in [
            Rect::new(0, 0, 0, 0),
            Rect::new(0, 0, 1, 1),
            Rect::new(i32::MAX - 10, i32::MAX - 10, 10, 10),
        ] {
            let layout = t.layout(area);
            assert_eq!(layout.len(), 2);
            for rect in layout.values() {
                let _ = rect.contains(0, 0); // must not overflow
            }
        }
    }
}
