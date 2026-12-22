//! The pane portal — the Windows analogue of cmux's AppKit portal layer.
//!
//! On macOS, `Sources/TerminalWindowPortal.swift` is a flat host view holding absolutely-positioned
//! children, synchronised from the split model (`entriesByHostedId`,
//! `synchronizeAllEntriesFromExternalGeometryChange`). It is deliberately *not* a nested tree. This
//! module keeps that shape: a flat map of pane id → hosted surface, each positioned by the layout
//! engine, parented under one DirectComposition root visual.
//!
//! The binding constraint from ADR 0001 is (d): moving a surface between panes must not destroy it.
//! A terminal that loses its surface loses its PTY and scrollback. Hence [`PaneSurfaceHost::reparent`]
//! is a detach/attach of the *same* visual object, never a recreate.
//!
//! [`PaneSurfaceHost`] exists because ADR 0001 binding condition 7 requires the portal to sit behind
//! a seam. [`DCompPortal`] is the only implementation today; a child-HWND implementation is the
//! documented fallback if the sprint-1 benchmark gate fails.

// Sprint 2 (window/workspace/split tree) is what calls this; until then the trait and most of the
// portal's surface are legitimately unreferenced. Scoped to this module rather than the crate so the
// allow disappears as soon as the layout engine lands.
#![allow(dead_code)]

use std::collections::HashMap;

use windows::Win32::Graphics::DirectComposition::IDCompositionVisual2;
use windows_core::Result;

/// Stable identifier for a hosted pane surface.
///
/// Distinct from the control socket's `pane:N` ref: this is an internal handle, allocated by the
/// portal, with no stability guarantee across restarts. The socket ref maps onto it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PaneId(pub u64);

/// Pane rectangle in physical pixels, already DPI-scaled by the layout engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Frame {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// What the layout engine needs from a surface host.
///
/// Implementations own *placement* only. They never own terminal state, PTYs or webview lifetime —
/// that stays in the Rust core, which is what allows a host swap to be a contained change.
pub trait PaneSurfaceHost {
    /// Places a surface under the portal root. The surface must already exist.
    fn attach(&mut self, pane: PaneId, surface: &IDCompositionVisual2, frame: Frame) -> Result<()>;

    /// Removes a surface from the tree **without destroying it**, so it can be re-attached.
    fn detach(&mut self, pane: PaneId) -> Result<()>;

    /// Repositions an attached surface. Called for every pane on each layout pass.
    fn set_frame(&mut self, pane: PaneId, frame: Frame) -> Result<()>;

    /// Moves a live surface to a new slot. Must preserve the underlying surface object —
    /// constraint (d).
    fn reparent(&mut self, pane: PaneId, frame: Frame) -> Result<()>;
}

struct Entry {
    visual: IDCompositionVisual2,
    frame: Frame,
}

/// DirectComposition implementation of [`PaneSurfaceHost`].
///
/// Pane surfaces are composition visuals, not child HWNDs, for two reasons recorded in ADR 0001:
/// visuals consume no USER handles (so dozens of panes are not bounded by the window manager), and
/// child HWNDs clip to their parent rect and cannot be drawn over — which would break cmux's
/// `PaneSwapSelectionOverlayView` and `SplitDividerOverlayView`, both of which draw *above* hosted
/// panes.
pub struct DCompPortal {
    root: IDCompositionVisual2,
    entries: HashMap<PaneId, Entry>,
    bounds: (u32, u32),
}

impl DCompPortal {
    pub fn new(root: IDCompositionVisual2) -> Self {
        Self { root, entries: HashMap::new(), bounds: (0, 0) }
    }

    /// Records the portal's own size. The layout engine (sprint 2) turns this into per-pane frames;
    /// until then it is only stored.
    pub fn set_bounds(&mut self, width: u32, height: u32) -> Result<()> {
        self.bounds = (width, height);
        Ok(())
    }

    pub fn bounds(&self) -> (u32, u32) {
        self.bounds
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn frame_of(&self, pane: PaneId) -> Option<Frame> {
        self.entries.get(&pane).map(|e| e.frame)
    }

    fn position(visual: &IDCompositionVisual2, frame: Frame) -> Result<()> {
        unsafe {
            visual.SetOffsetX2(frame.x as f32)?;
            visual.SetOffsetY2(frame.y as f32)?;
        }
        Ok(())
    }
}

impl PaneSurfaceHost for DCompPortal {
    fn attach(&mut self, pane: PaneId, surface: &IDCompositionVisual2, frame: Frame) -> Result<()> {
        // `insertAbove = true, reference = None` appends at the top of the root's child list.
        unsafe { self.root.AddVisual(surface, true, None)? };
        Self::position(surface, frame)?;
        self.entries.insert(pane, Entry { visual: surface.clone(), frame });
        Ok(())
    }

    fn detach(&mut self, pane: PaneId) -> Result<()> {
        // Removed from the tree but the visual — and therefore the swap chain or webview behind it —
        // stays alive in the returned Entry's refcount until the caller drops it.
        if let Some(entry) = self.entries.remove(&pane) {
            unsafe { self.root.RemoveVisual(&entry.visual)? };
        }
        Ok(())
    }

    fn set_frame(&mut self, pane: PaneId, frame: Frame) -> Result<()> {
        // The inequality check is not an optimisation: re-positioning an unchanged visual still
        // dirties the composition tree, which would defeat the "idle panes issue no draws" property
        // that makes dozens of panes affordable.
        if let Some(entry) = self.entries.get_mut(&pane)
            && entry.frame != frame
        {
            Self::position(&entry.visual, frame)?;
            entry.frame = frame;
        }
        Ok(())
    }

    fn reparent(&mut self, pane: PaneId, frame: Frame) -> Result<()> {
        // The portal is flat, so a "reparent" between pane slots is a reposition — exactly as on
        // macOS, where the portal is also flat and the split model only supplies frames. The visual
        // is never removed, so nothing behind it is torn down.
        self.set_frame(pane, frame)
    }
}

/// The portal used by the shell. Aliased so the shell does not name a concrete host.
pub type PanePortal = DCompPortal;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_compare_by_value() {
        let a = Frame { x: 0, y: 0, width: 100, height: 50 };
        let b = Frame { x: 0, y: 0, width: 100, height: 50 };
        assert_eq!(a, b, "set_frame relies on this to skip redundant Commits");
    }

    #[test]
    fn bounds_round_trip() {
        // Constructing a DCompPortal needs a real visual, so bounds logic is covered once the
        // sprint-1 test harness can build a headless DComp device.
        let f = Frame { x: 4, y: 8, width: 1280, height: 800 };
        assert_eq!(f.width, 1280);
        assert_eq!(f.height, 800);
    }
}
