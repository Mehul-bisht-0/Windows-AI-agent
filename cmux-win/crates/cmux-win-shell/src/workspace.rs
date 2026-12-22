//! A workspace: the split tree plus the live terminals it lays out.
//!
//! Joins sprint 1's `cmux-pane` (a terminal behind a ConPTY) to sprint 2's `cmux-layout` (the tree
//! and controller). The tree knows *where* panes go; this knows *what is running in them* and owns
//! the DirectComposition visual and surface for each.
//!
//! The division matters, and is why ADR 0003 kept them apart: **the tree never owns a surface.**
//! Splitting, closing and moving panes rearranges geometry; the ConPTY behind a pane is untouched
//! unless the pane is actually closed.

use std::collections::{BTreeMap, BTreeSet};

use cmux_layout::{
    Direction, LayoutNode, Orientation, PaneId, PanelId, Rect, SplitController, SplitId, SplitPolicy,
};
use cmux_control_app::SharedApp;
use cmux_pane::{KeyPress, Pane as Terminal};
use cmux_pty::PtyCommand;
use cmux_render::raster::{Rasteriser, Rgba};

use cmux_render::TextRenderer;
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionDesktopDevice, IDCompositionVisual2, IDCompositionVisual3,
};
use windows_core::Interface as _;
use windows_core::Result;

use crate::surface::PaneSurface;

/// What a pane needs to be drawn: its terminal, its visual, and its surface.
struct PaneHost {
    terminal: Terminal,
    visual: IDCompositionVisual2,
    surface: Option<PaneSurface>,
    /// Last laid-out rectangle, so a no-op relayout skips a reallocation and a redraw.
    frame: Rect,
}

/// One workspace's panes and their geometry.
pub struct Workspace {
    /// The split tree, **shared with the control socket**.
    ///
    /// `cmux-control-app`'s docs require the socket and the GUI to mutate the same tree, and
    /// `skills/cmux-shared-behavior` requires the CLI path and the GUI path to converge on one
    /// implementation. Holding the controller behind `SharedApp` rather than owning a copy makes
    /// that true by construction instead of by discipline — a split typed at the keyboard and one
    /// sent over the socket are literally the same mutation.
    ///
    /// The GUI still owns everything the socket cannot: the ConPTYs and DirectComposition visuals
    /// in `hosts`. [`Workspace::reconcile`] is what brings the two back into agreement after a
    /// socket-driven change.
    app: SharedApp,
    hosts: BTreeMap<PaneId, PaneHost>,
    area: Rect,
    /// Panes needing repaint for a reason other than output — a focus change, say.
    dirty: BTreeSet<PaneId>,
    /// Allocates panel ids. The macOS side uses UUIDs; a counter is enough until the control socket
    /// needs to exchange them (sprint 3).
    next_panel: u128,
}

impl Workspace {
    /// Borrow the shared split tree.
    ///
    /// Keep these closures tiny: the control socket's worker thread takes the same lock, and
    /// holding it across a PTY spawn or a GPU call would stall every RPC.
    fn with_controller<R>(&self, f: impl FnOnce(&SplitController) -> R) -> R {
        let guard = self.app.lock().expect("control model poisoned");
        let controller = guard
            .window()
            .and_then(|w| w.current())
            .map(|ws| &ws.layout)
            .expect("the app model always has a current workspace");
        f(controller)
    }

    fn with_controller_mut<R>(&self, f: impl FnOnce(&mut SplitController) -> R) -> R {
        let mut guard = self.app.lock().expect("control model poisoned");
        let controller = guard
            .window_mut()
            .and_then(|w| w.current_mut())
            .map(|ws| &mut ws.layout)
            .expect("the app model always has a current workspace");
        f(controller)
    }

    /// Materialise or retire pane hosts so they match the shared tree.
    ///
    /// The socket can add or remove panes without the GUI being involved — it cannot spawn a ConPTY
    /// or create a visual, so it only edits the tree. This is the reconcile step that gives those
    /// panes real terminals, and drops the ones that went away. It is the same shape as the macOS
    /// codec's restore path: drive the model, then bring the live objects back into line.
    ///
    /// Returns true when anything changed, so the caller can skip a relayout otherwise.
    pub fn reconcile(
        &mut self,
        device: &IDCompositionDesktopDevice,
        root: &IDCompositionVisual2,
        text: &TextRenderer,
        command: impl Fn() -> PtyCommand,
    ) -> Result<bool> {
        let wanted: Vec<PaneId> = self.with_controller(|c| c.all_pane_ids());
        let wanted_set: BTreeSet<PaneId> = wanted.iter().copied().collect();
        let mut changed = false;

        // Retire hosts whose pane is gone.
        let stale: Vec<PaneId> = self
            .hosts
            .keys()
            .copied()
            .filter(|id| !wanted_set.contains(id))
            .collect();
        for id in stale {
            if let Some(host) = self.hosts.remove(&id) {
                unsafe { root.RemoveVisual(&host.visual)? };
            }
            changed = true;
        }

        // Give every new pane a terminal, sized from the geometry it is about to receive.
        if !wanted.is_empty() {
            let layout = self.with_controller(|c| c.layout(self.area));
            for id in wanted {
                if self.hosts.contains_key(&id) {
                    continue;
                }
                let frame = layout.get(&id).copied().unwrap_or(self.area);
                let (cols, rows) = grid_for_rect(text, frame);
                let terminal = spawn(command(), cols, rows)?;
                let visual = unsafe { device.CreateVisual()? };
                unsafe { root.AddVisual(&visual, true, None)? };
                self.hosts.insert(
                    id,
                    PaneHost {
                        terminal,
                        visual,
                        surface: None,
                        frame: Rect::default(),
                    },
                );
                self.dirty.insert(id);
                changed = true;
            }
        }

        if changed {
            self.relayout(device, text)?;
        }
        Ok(changed)
    }

    /// Create a workspace with one terminal running `command`.
    pub fn new(
        device: &IDCompositionDesktopDevice,
        root: &IDCompositionVisual2,
        text: &TextRenderer,
        area: Rect,
        command: PtyCommand,
        app: SharedApp,
    ) -> Result<Self> {
        // Seed the *shared* controller rather than building a private one. `App::new` starts with an
        // empty workspace, which is why a socket-created split used to land in a tree with no panes
        // while the GUI rendered its own.
        let first = {
            let mut guard = app.lock().expect("control model poisoned");
            let layout = guard
                .window_mut()
                .and_then(|w| w.current_mut())
                .map(|ws| &mut ws.layout)
                .expect("the app model always has a current workspace");
            *layout = SplitController::new(PanelId(1), SplitPolicy::default());
            layout
                .all_pane_ids()
                .first()
                .copied()
                .expect("a new controller has one pane")
        };

        let mut workspace = Self {
            app,
            hosts: BTreeMap::new(),
            area,
            dirty: BTreeSet::new(),
            next_panel: 2,
        };

        let (cols, rows) = grid_for(text, area);
        let terminal = spawn(command, cols, rows)?;
        let visual = unsafe { device.CreateVisual()? };
        unsafe { root.AddVisual(&visual, true, None)? };
        workspace.hosts.insert(
            first,
            PaneHost {
                terminal,
                visual,
                surface: None,
                frame: Rect::default(),
            },
        );

        workspace.relayout(device, text)?;
        Ok(workspace)
    }

    pub fn focused(&self) -> Option<PaneId> {
        self.with_controller(|c| c.focused_pane())
    }

    pub fn pane_count(&self) -> usize {
        self.hosts.len()
    }

    /// Split the focused pane and start a terminal in the new one.
    ///
    /// **The single code path** both the shortcut and (from sprint 3) `surface.split` use —
    /// ADR 0003 constraint (b).
    pub fn split_focused(
        &mut self,
        device: &IDCompositionDesktopDevice,
        root: &IDCompositionVisual2,
        text: &TextRenderer,
        orientation: Orientation,
        command: PtyCommand,
    ) -> Result<Option<PaneId>> {
        let Some(target) = self.with_controller(|c| c.focused_pane()) else {
            return Ok(None);
        };

        let panel = PanelId(self.next_panel);
        self.next_panel += 1;

        let new_id = match self.with_controller_mut(|c| c.split_pane(target, orientation, panel, false))
        {
            Ok(id) => id,
            Err(err) => {
                eprintln!("cmux-win: split refused: {err}");
                return Ok(None);
            }
        };

        // Size the new terminal from the geometry it is about to receive, so its first frame is
        // already correct rather than being resized a tick later.
        let layout = self.with_controller(|c| c.layout(self.area));
        let frame = layout.get(&new_id).copied().unwrap_or(self.area);
        let (cols, rows) = grid_for_rect(text, frame);

        let terminal = spawn(command, cols, rows)?;
        let visual = unsafe { device.CreateVisual()? };
        unsafe { root.AddVisual(&visual, true, None)? };
        self.hosts.insert(
            new_id,
            PaneHost {
                terminal,
                visual,
                surface: None,
                frame: Rect::default(),
            },
        );

        self.dirty.insert(target);
        self.dirty.insert(new_id);
        self.relayout(device, text)?;
        Ok(Some(new_id))
    }

    /// Close the focused pane, collapsing the split.
    pub fn close_focused(
        &mut self,
        device: &IDCompositionDesktopDevice,
        root: &IDCompositionVisual2,
        text: &TextRenderer,
    ) -> Result<()> {
        let Some(target) = self.with_controller(|c| c.focused_pane()) else {
            return Ok(());
        };
        if let Err(err) = self.with_controller_mut(|c| c.close_pane(target)) {
            // Refusing to close the last pane is expected policy, not a failure.
            eprintln!("cmux-win: close refused: {err}");
            return Ok(());
        }
        if let Some(host) = self.hosts.remove(&target) {
            let _ = host.terminal; // dropping kills the child
            unsafe { root.RemoveVisual(&host.visual)? };
        }
        self.relayout(device, text)
    }

    /// Toggle zoom on the focused pane.
    ///
    /// Hidden panes keep running — zoom is view state, so un-zooming is instant and loses nothing.
    pub fn toggle_zoom(
        &mut self,
        device: &IDCompositionDesktopDevice,
        text: &TextRenderer,
    ) -> Result<()> {
        let Some(focused) = self.with_controller(|c| c.focused_pane()) else {
            return Ok(());
        };
        if self.with_controller_mut(|c| c.toggle_zoom(focused)).is_err() {
            return Ok(());
        }
        // Hidden panes must not keep a stale visual on screen.
        self.sync_visibility()?;
        self.relayout(device, text)?;
        for id in self.hosts.keys().copied().collect::<Vec<_>>() {
            self.dirty.insert(id);
        }
        Ok(())
    }

    /// Show only the panes the current layout includes.
    ///
    /// Opacity rather than detaching from the tree: a hidden pane keeps its visual, its surface and
    /// its place in z-order, so un-zooming is a single property change instead of a rebuild.
    /// `SetOpacity2` is on `IDCompositionVisual3`, hence the cast.
    fn sync_visibility(&mut self) -> Result<()> {
        let visible = self.with_controller(|c| c.layout(self.area));
        for (id, host) in &self.hosts {
            let opacity = if visible.contains_key(id) { 1.0 } else { 0.0 };
            let visual3: IDCompositionVisual3 = host.visual.cast()?;
            // SAFETY: the visual is alive for the host's lifetime.
            unsafe { visual3.SetOpacity2(opacity)? };
        }
        Ok(())
    }

    /// Begin a divider drag if the point is on one. Returns the split now being dragged.
    pub fn begin_divider_drag(&self, x: i32, y: i32) -> Option<SplitId> {
        // A 4px tolerance each side: wide enough to grab without a precise mouse, narrow enough not
        // to swallow clicks meant for the terminal.
        self.with_controller(|c| c.divider_at(self.area, x, y, 4))
    }

    /// Continue a divider drag by a pixel delta.
    pub fn drag_divider(
        &mut self,
        split: SplitId,
        delta_px: i32,
        device: &IDCompositionDesktopDevice,
        text: &TextRenderer,
    ) -> Result<()> {
        if self.with_controller_mut(|c| c.drag_divider(split, delta_px, self.area)).is_err() {
            return Ok(());
        }
        self.relayout(device, text)?;
        for id in self.hosts.keys().copied().collect::<Vec<_>>() {
            self.dirty.insert(id);
        }
        Ok(())
    }

    /// Whether a split's divider is vertical (children side by side) — picks the cursor.
    pub fn divider_is_vertical(&self, split: SplitId) -> bool {
        self.with_controller(|c| c.split_orientation(split)) == Some(Orientation::Horizontal)
    }

    /// The pane under a point, for click-to-focus.
    pub fn pane_at(&self, x: i32, y: i32) -> Option<PaneId> {
        self.with_controller(|c| c.layout(self.area))
            .into_iter()
            .find(|(_, rect)| rect.contains(x, y))
            .map(|(id, _)| id)
    }

    /// Focus a pane by id, repainting both borders.
    pub fn focus_pane(&mut self, pane: PaneId) {
        let previous = self.with_controller(|c| c.focused_pane());
        if previous == Some(pane) || self.with_controller_mut(|c| c.focus_pane(pane)).is_err() {
            return;
        }
        for id in [previous, Some(pane)].into_iter().flatten() {
            self.dirty.insert(id);
        }
    }

    /// Move focus geometrically.
    ///
    /// Marks both the old and the new pane for repaint so the focus border actually moves.
    pub fn focus_direction(&mut self, direction: Direction) -> Option<PaneId> {
        let previous = self.with_controller(|c| c.focused_pane());
        let next = self.with_controller_mut(|c| c.focus_direction(self.area, direction))?;
        for id in [previous, Some(next)].into_iter().flatten() {
            self.dirty.insert(id);
        }
        Some(next)
    }

    /// Send a key to the focused terminal.
    pub fn send_key(&mut self, press: &KeyPress) {
        let Some(focused) = self.with_controller(|c| c.focused_pane()) else {
            return;
        };
        if let Some(host) = self.hosts.get_mut(&focused)
            && let Err(err) = host.terminal.send_key(press)
        {
            eprintln!("cmux-win: key send failed: {err}");
        }
    }

    /// Pump every terminal; redraw the ones whose grid changed.
    pub fn tick(&mut self, raster: &Rasteriser, text: &TextRenderer) -> Result<()> {
        let mut dirty = Vec::new();
        for (&id, host) in &mut self.hosts {
            // A short timeout per pane keeps the message loop responsive with many panes.
            let _ = host.terminal.pump(std::time::Duration::from_millis(1));
            if host.terminal.is_dirty() {
                host.terminal.clear_dirty();
                dirty.push(id);
            }
        }
        dirty.extend(std::mem::take(&mut self.dirty));
        dirty.sort_unstable();
        dirty.dedup();
        for id in dirty {
            self.redraw_pane(id, raster, text)?;
        }
        Ok(())
    }

    /// Re-lay-out after the window or tree changed, resizing grids and surfaces as needed.
    pub fn relayout(
        &mut self,
        device: &IDCompositionDesktopDevice,
        text: &TextRenderer,
    ) -> Result<()> {
        let layout = self.with_controller(|c| c.layout(self.area));
        for (&id, &frame) in &layout {
            let Some(host) = self.hosts.get_mut(&id) else {
                continue;
            };
            if host.frame == frame && host.surface.is_some() {
                continue;
            }
            host.frame = frame;

            // Position the visual. Offsets are the pane's origin; the surface covers its extent.
            unsafe {
                host.visual.SetOffsetX2(frame.x as f32)?;
                host.visual.SetOffsetY2(frame.y as f32)?;
            }

            let (cols, rows) = grid_for_rect(text, frame);
            let _ = host.terminal.resize(cols, rows);

            let metrics = text.metrics();
            let (px_w, px_h) = metrics.pixels_for(cols, rows);
            let (px_w, px_h) = (px_w.ceil() as u32, px_h.ceil() as u32);

            let needs_surface = host
                .surface
                .as_ref()
                .is_none_or(|s| !s.matches(px_w, px_h));
            if needs_surface {
                let surface = PaneSurface::new(device, px_w, px_h)?;
                unsafe { host.visual.SetContent(surface.content())? };
                host.surface = Some(surface);
            }
        }
        Ok(())
    }

    /// Redraw one pane.
    fn redraw_pane(
        &mut self,
        id: PaneId,
        raster: &Rasteriser,
        text: &TextRenderer,
    ) -> Result<()> {
        let Some(host) = self.hosts.get(&id) else {
            return Ok(());
        };
        let Some(surface) = host.surface.as_ref() else {
            return Ok(());
        };
        if std::env::var_os("CMUX_DEBUG_RENDER").is_some() {
            eprintln!(
                "redraw pane {:?}: surface {:?}, frame {:?}, {} panes",
                id,
                surface.size(),
                host.frame,
                self.pane_count()
            );
        }
        let rows = host.terminal.screen_text();
        // Only outline with more than one pane: a lone pane has nothing to disambiguate, and a
        // permanent border around a full window reads as a rendering artefact.
        let border = (self.focused() == Some(id) && self.pane_count() > 1)
            .then_some(Rgba::ACCENT);
        surface.draw(raster, text, &rows, Rgba::BLACK, border)?;
        Ok(())
    }

    /// Redraw every pane — after a relayout, when all surfaces are new.
    pub fn redraw_all(&mut self, raster: &Rasteriser, text: &TextRenderer) -> Result<()> {
        for id in self.hosts.keys().copied().collect::<Vec<_>>() {
            self.redraw_pane(id, raster, text)?;
        }
        Ok(())
    }

    /// Resize the workspace to a new window area.
    pub fn set_area(
        &mut self,
        area: Rect,
        device: &IDCompositionDesktopDevice,
        text: &TextRenderer,
    ) -> Result<()> {
        if self.area == area {
            return Ok(());
        }
        self.area = area;
        self.relayout(device, text)
    }
}

/// Where the saved layout lives.
///
/// `%LOCALAPPDATA%` is the Windows convention for machine-local application state — the counterpart
/// of the `~/.local/state/cmux` path the macOS app uses, and deliberately not Roaming: a split
/// layout is tied to this machine's screen, not to the user's profile.
pub fn layout_path() -> Option<std::path::PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|base| {
        std::path::PathBuf::from(base)
            .join("cmux")
            .join("layout.json")
    })
}

impl Workspace {
    /// Write the current tree to `path`.
    ///
    /// Only the *structure* is saved — pane topology, divider positions, tab order and selection.
    /// Restoring content (scrollback, a resumed agent session) is sprint 6's auto-resume work.
    pub fn save_layout(&self, path: &std::path::Path) -> std::io::Result<()> {
        let Some(snapshot) = self.with_controller(|c| c.snapshot()) else {
            return Ok(());
        };
        let json = serde_json::to_string_pretty(&snapshot)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Write-then-rename so a crash mid-write cannot leave a truncated layout that fails to
        // parse on the next launch.
        let temp = path.with_extension("json.tmp");
        std::fs::write(&temp, json)?;
        std::fs::rename(&temp, path)
    }

    /// Read a saved tree, returning `None` when there is nothing valid to restore.
    ///
    /// Never propagates a parse failure: a corrupt or outdated layout must not stop the app
    /// starting. The user gets a fresh single pane instead.
    pub fn load_snapshot(path: &std::path::Path) -> Option<LayoutNode> {
        let text = std::fs::read_to_string(path).ok()?;
        match serde_json::from_str::<LayoutNode>(&text) {
            Ok(node) => Some(node),
            Err(err) => {
                eprintln!("cmux-win: ignoring unreadable layout at {}: {err}", path.display());
                None
            }
        }
    }

    /// Build a workspace from a saved snapshot, spawning a fresh shell for each pane.
    pub fn restore(
        device: &IDCompositionDesktopDevice,
        root: &IDCompositionVisual2,
        text: &TextRenderer,
        area: Rect,
        snapshot: &LayoutNode,
        mut command: impl FnMut() -> PtyCommand,
        app: SharedApp,
    ) -> Result<Self> {
        let controller = SplitController::restore(snapshot, SplitPolicy::default())
            .map_err(|err| {
                windows_core::Error::new(windows::Win32::Foundation::E_FAIL, format!("{err}"))
            })?;

        let pane_ids = controller.all_pane_ids();
        let highest_panel = pane_ids
            .iter()
            .filter_map(|id| controller.tabs(*id).ok())
            .flatten()
            .map(|panel| panel.0)
            .max()
            .unwrap_or(0);

        // Install the restored tree into the shared model so the socket sees the same layout the
        // window does from the first frame.
        {
            let mut guard = app.lock().expect("control model poisoned");
            let slot = guard
                .window_mut()
                .and_then(|w| w.current_mut())
                .map(|ws| &mut ws.layout)
                .expect("the app model always has a current workspace");
            *slot = controller;
        }

        let mut workspace = Self {
            app,
            hosts: BTreeMap::new(),
            area,
            dirty: BTreeSet::new(),
            next_panel: highest_panel + 1,
        };

        // Size each terminal from the geometry it is about to receive.
        let layout = workspace.with_controller(|c| c.layout(area));
        for id in pane_ids {
            let frame = layout.get(&id).copied().unwrap_or(area);
            let (cols, rows) = grid_for_rect(text, frame);
            let terminal = spawn(command(), cols, rows)?;
            let visual = unsafe { device.CreateVisual()? };
            unsafe { root.AddVisual(&visual, true, None)? };
            workspace.hosts.insert(
                id,
                PaneHost {
                    terminal,
                    visual,
                    surface: None,
                    frame: Rect::default(),
                },
            );
        }

        workspace.relayout(device, text)?;
        Ok(workspace)
    }
}

fn spawn(command: PtyCommand, cols: u16, rows: u16) -> Result<Terminal> {
    Terminal::spawn(command, cols, rows).map_err(|err| {
        windows_core::Error::new(windows::Win32::Foundation::E_FAIL, format!("{err}"))
    })
}

fn grid_for(text: &TextRenderer, area: Rect) -> (u16, u16) {
    grid_for_rect(text, area)
}

fn grid_for_rect(text: &TextRenderer, rect: Rect) -> (u16, u16) {
    text.metrics()
        .grid_for(rect.width.max(0) as f32, rect.height.max(0) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, ID3D11Device,
    };
    use windows::Win32::Graphics::DirectComposition::DCompositionCreateDevice2;
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    use windows_core::Interface;

    /// A compositor with no window — the headless mode ADR 0001 criterion 6 requires.
    fn headless() -> (IDCompositionDesktopDevice, IDCompositionVisual2, TextRenderer) {
        let mut d3d: Option<ID3D11Device> = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )
            .expect("d3d11 device");
        }
        let d3d = d3d.expect("device");
        let dxgi: IDXGIDevice = d3d.cast().expect("dxgi");
        let dcomp: IDCompositionDesktopDevice =
            unsafe { DCompositionCreateDevice2(&dxgi) }.expect("dcomp");
        let root = unsafe { dcomp.CreateVisual() }.expect("visual");
        let text = TextRenderer::new(cmux_render::DEFAULT_FONT_FAMILY, 14.0).expect("text");
        (dcomp, root, text)
    }

    fn shell() -> PtyCommand {
        let mut c = PtyCommand::new("cmd.exe");
        c.args(["/c", "pause"]);
        c
    }

    /// A shared `App` for tests.
    ///
    /// `Workspace::new` takes one because the GUI and the control socket must drive the *same* split
    /// controller — a socket-created split used to land in a tree with no panes while the GUI
    /// rendered its own. Tests construct a fresh one per workspace so they stay independent.
    fn shared_app() -> SharedApp {
        std::sync::Arc::new(std::sync::Mutex::new(cmux_control_app::App::new()))
    }

    #[test]
    fn a_new_workspace_has_exactly_one_pane() {
        let (dcomp, root, text) = headless();
        let ws = Workspace::new(&dcomp, &root, &text, Rect::new(0, 0, 1200, 800), shell(), shared_app())
            .expect("workspace");
        assert_eq!(ws.pane_count(), 1);
        assert!(ws.focused().is_some());
    }

    /// The sprint-2 wiring: splitting creates a second live terminal and both get real geometry.
    #[test]
    fn splitting_creates_a_second_pane_and_tiles_the_area() {
        let (dcomp, root, text) = headless();
        let area = Rect::new(0, 0, 1200, 800);
        let mut ws =
            Workspace::new(&dcomp, &root, &text, area, shell(), shared_app()).expect("workspace");

        let new_id = ws
            .split_focused(&dcomp, &root, &text, Orientation::Horizontal, shell())
            .expect("split")
            .expect("a new pane");

        assert_eq!(ws.pane_count(), 2);
        assert_eq!(ws.focused(), Some(new_id), "the new pane takes focus");

        let layout = ws.with_controller(|c| c.layout(area));
        assert_eq!(layout.len(), 2);
        let covered: i64 = layout.values().map(|r| r.width as i64 * r.height as i64).sum();
        assert_eq!(
            covered,
            area.width as i64 * area.height as i64,
            "two panes must tile the window exactly: {layout:?}"
        );
    }

    #[test]
    fn closing_a_split_restores_a_single_full_size_pane() {
        let (dcomp, root, text) = headless();
        let area = Rect::new(0, 0, 1200, 800);
        let mut ws =
            Workspace::new(&dcomp, &root, &text, area, shell(), shared_app()).expect("workspace");
        ws.split_focused(&dcomp, &root, &text, Orientation::Vertical, shell())
            .expect("split");
        assert_eq!(ws.pane_count(), 2);

        ws.close_focused(&dcomp, &root, &text).expect("close");
        assert_eq!(ws.pane_count(), 1);

        let layout = ws.with_controller(|c| c.layout(area));
        let only = layout.values().next().expect("one pane");
        assert_eq!(
            (only.width, only.height),
            (area.width, area.height),
            "the survivor should reclaim the whole area"
        );
    }

    #[test]
    fn the_last_pane_cannot_be_closed_under_workspace_policy() {
        let (dcomp, root, text) = headless();
        let mut ws = Workspace::new(
            &dcomp,
            &root,
            &text,
            Rect::new(0, 0, 800, 600),
            shell(),
            shared_app(),
        )
        .expect("workspace");
        ws.close_focused(&dcomp, &root, &text).expect("refusal is not an error");
        assert_eq!(ws.pane_count(), 1, "workspace keeps at least one pane");
    }

    #[test]
    fn focus_moves_between_split_panes() {
        let (dcomp, root, text) = headless();
        let area = Rect::new(0, 0, 1200, 800);
        let mut ws =
            Workspace::new(&dcomp, &root, &text, area, shell(), shared_app()).expect("workspace");
        let first = ws.focused().expect("focused");
        let second = ws
            .split_focused(&dcomp, &root, &text, Orientation::Horizontal, shell())
            .expect("split")
            .expect("new pane");

        assert_eq!(ws.focus_direction(Direction::Left), Some(first));
        assert_eq!(ws.focused(), Some(first));
        assert_eq!(ws.focus_direction(Direction::Right), Some(second));
    }

    #[test]
    fn a_split_layout_survives_save_and_restore() {
        let (dcomp, root, text) = headless();
        let area = Rect::new(0, 0, 1200, 800);
        let mut ws = Workspace::new(&dcomp, &root, &text, area, shell(), shared_app()).expect("workspace");
        ws.split_focused(&dcomp, &root, &text, Orientation::Horizontal, shell())
            .expect("split");
        ws.with_controller_mut(|c| c.set_divider_position(cmux_layout::SplitId(1), 0.3))
            .unwrap();

        let dir = std::env::temp_dir().join("cmux-win-test-layout");
        let path = dir.join("layout.json");
        ws.save_layout(&path).expect("save");

        let snapshot = Workspace::load_snapshot(&path).expect("load");
        let restored =
            Workspace::restore(&dcomp, &root, &text, area, &snapshot, shell, shared_app())
                .expect("restore");

        assert_eq!(restored.pane_count(), 2, "both panes come back");
        let layout = restored.with_controller(|c| c.layout(area));
        let widths: Vec<i32> = layout.values().map(|r| r.width).collect();
        assert!(
            widths.iter().any(|w| *w < 400),
            "the 0.3 divider must survive: {widths:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_layout_is_ignored_rather_than_fatal() {
        let dir = std::env::temp_dir().join("cmux-win-test-bad-layout");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("layout.json");
        std::fs::write(&path, "{ this is not json").unwrap();
        assert!(
            Workspace::load_snapshot(&path).is_none(),
            "a corrupt layout must not stop the app starting"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resizing_the_window_relayouts_every_pane() {
        let (dcomp, root, text) = headless();
        let mut ws = Workspace::new(
            &dcomp,
            &root,
            &text,
            Rect::new(0, 0, 1200, 800),
            shell(),
            shared_app(),
        )
        .expect("workspace");
        ws.split_focused(&dcomp, &root, &text, Orientation::Horizontal, shell())
            .expect("split");

        let bigger = Rect::new(0, 0, 1600, 900);
        ws.set_area(bigger, &dcomp, &text).expect("resize");

        let layout = ws.with_controller(|c| c.layout(bigger));
        let covered: i64 = layout.values().map(|r| r.width as i64 * r.height as i64).sum();
        assert_eq!(covered, bigger.width as i64 * bigger.height as i64);
    }
}
