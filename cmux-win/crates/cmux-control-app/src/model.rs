//! The object model the socket drives: Window → Workspace → Pane → Surface.
//!
//! From study [03] §2. Each workspace owns one [`SplitController`], so the split tree sprint 2 built
//! *is* what `pane.*` and `surface.*` mutate — the CLI path and the GUI path converge on one
//! implementation, which `skills/cmux-shared-behavior` requires.

use cmux_control_wire::{HandleKind, HandleRegistry};
use cmux_layout::{PanelId, SplitController, SplitPolicy};
use std::collections::BTreeMap;
use uuid::Uuid;

/// What a surface shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceKind {
    /// A terminal.
    Terminal,
    /// A browser pane (sprint 7).
    Browser,
    /// A rendered Markdown document (sprint 8).
    Markdown,
    /// A diff viewer (sprint 8).
    Diff,
}

impl SurfaceKind {
    /// The wire spelling, as `surface.list` reports it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Browser => "browser",
            Self::Markdown => "markdown",
            Self::Diff => "diff",
        }
    }
}

/// One surface — a tab within a pane.
#[derive(Debug, Clone)]
pub struct Surface {
    /// Stable identity.
    pub id: Uuid,
    /// What it shows.
    pub kind: SurfaceKind,
    /// Display title.
    pub title: String,
    /// Working directory, as last reported by shell integration.
    pub cwd: Option<String>,
    /// Whether it has unseen output.
    pub unread: bool,
}

impl Surface {
    /// A new terminal surface.
    pub fn terminal(title: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            kind: SurfaceKind::Terminal,
            title: title.into(),
            cwd: None,
            unread: false,
        }
    }

    /// The `PanelId` the split tree knows this surface by.
    ///
    /// `cmux-layout` keys tabs by `PanelId(u128)`, and a `Uuid` is exactly 128 bits, so the identity
    /// is shared rather than mapped through a side table that could drift.
    pub fn panel_id(&self) -> PanelId {
        PanelId(self.id.as_u128())
    }
}

/// One workspace — a tab in the sidebar, owning a split tree.
#[derive(Debug)]
pub struct Workspace {
    /// Stable identity.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// The split tree. Empty until the first surface is created.
    pub layout: SplitController,
    /// Surfaces by identity.
    pub surfaces: BTreeMap<Uuid, Surface>,
}

impl Workspace {
    /// An empty workspace.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: name.into(),
            layout: SplitController::empty(SplitPolicy::default()),
            surfaces: BTreeMap::new(),
        }
    }

    /// Resolve a `PanelId` back to a surface.
    pub fn surface_for_panel(&self, panel: PanelId) -> Option<&Surface> {
        self.surfaces.values().find(|s| s.panel_id() == panel)
    }
}

/// One window.
#[derive(Debug)]
pub struct Window {
    /// Stable identity.
    pub id: Uuid,
    /// Workspaces in sidebar order.
    pub workspaces: Vec<Workspace>,
    /// Index into [`Self::workspaces`].
    pub selected: usize,
}

impl Window {
    /// A window with one empty workspace.
    pub fn new() -> Self {
        Self {
            id: Uuid::new_v4(),
            workspaces: vec![Workspace::new("workspace 1")],
            selected: 0,
        }
    }

    /// The selected workspace.
    pub fn current(&self) -> Option<&Workspace> {
        self.workspaces.get(self.selected)
    }

    /// The selected workspace, mutably.
    pub fn current_mut(&mut self) -> Option<&mut Workspace> {
        self.workspaces.get_mut(self.selected)
    }
}

impl Default for Window {
    fn default() -> Self {
        Self::new()
    }
}

/// The whole app, as the socket sees it.
#[derive(Debug)]
pub struct App {
    /// Windows in creation order.
    pub windows: Vec<Window>,
    /// Index into [`Self::windows`].
    pub focused_window: usize,
    /// Mints and resolves `kind:N` refs.
    pub handles: HandleRegistry,
    /// Per-workspace sidebar telemetry, written by the v1 command family.
    pub sidebar: cmux_sidebar::SidebarStore,
    /// One notification store, fed by all four ingress sources.
    ///
    /// Four separate stores would mean the ring, the sidebar badge and the panel could disagree about
    /// what is unread — which is the whole point of sprint 5's "one store" artifact.
    pub notifications: cmux_notify::Store,
    /// Every banner that reached the presenter, as an audit trail the socket can read.
    ///
    /// Always present, even with no desktop: `cmux-controld` is expected to run headless, and in that
    /// configuration this plus the unread index *is* the notification system. ADR 0008 makes the ring
    /// and unread index the correctness oracle precisely because the banner may be silently
    /// suppressed by Focus Assist.
    pub banners: std::sync::Arc<cmux_toast::Recorder>,
    /// The real OS presenter, when a desktop session exists to show one.
    ///
    /// `None` headless. Separate from `banners` rather than replacing it so the audit trail does not
    /// disappear the moment a real presenter is attached.
    pub desktop: Option<std::sync::Arc<dyn cmux_toast::Presenter + Send + Sync>>,
    /// Agent work items — the Feed, and the fourth notification ingress source.
    pub feed: cmux_feed::FeedStore,
    /// Where the hook-session stores live — the directory holding `.cmuxterm/`.
    ///
    /// An explicit field rather than a process-wide environment lookup, so a test can point one `App`
    /// at a temp tree without mutating global state that every other test shares.
    pub home: Option<std::path::PathBuf>,
}

impl App {
    /// An app with one window holding one empty workspace.
    pub fn new() -> Self {
        let mut app = Self {
            windows: vec![Window::new()],
            focused_window: 0,
            handles: HandleRegistry::new(),
            sidebar: cmux_sidebar::SidebarStore::new(),
            notifications: cmux_notify::Store::new(),
            banners: std::sync::Arc::new(cmux_toast::Recorder::new()),
            desktop: None,
            feed: cmux_feed::FeedStore::new(),
            // `USERPROFILE` is the documented answer on Windows; `HOME` is what Git Bash sets.
            home: std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(std::path::PathBuf::from),
        };
        // Mint refs eagerly so `window:1` and `workspace:1` exist before the first command — a
        // script that opens with `cmux list-panes --json` must see stable refs, not refs that
        // appear only once something has been created.
        let window_id = app.windows[0].id;
        app.handles.ensure_ref(HandleKind::Window, window_id);
        let workspace_id = app.windows[0].workspaces[0].id;
        app.handles.ensure_ref(HandleKind::Workspace, workspace_id);
        app
    }

    /// The focused window.
    pub fn window(&self) -> Option<&Window> {
        self.windows.get(self.focused_window)
    }

    /// The focused window, mutably.
    pub fn window_mut(&mut self) -> Option<&mut Window> {
        self.windows.get_mut(self.focused_window)
    }

    /// Find a workspace by identity across every window.
    pub fn workspace(&self, id: Uuid) -> Option<&Workspace> {
        self.windows
            .iter()
            .flat_map(|w| w.workspaces.iter())
            .find(|ws| ws.id == id)
    }

    /// Find a workspace by identity, mutably.
    pub fn workspace_mut(&mut self, id: Uuid) -> Option<&mut Workspace> {
        self.windows
            .iter_mut()
            .flat_map(|w| w.workspaces.iter_mut())
            .find(|ws| ws.id == id)
    }

    /// Find the surface with this identity, and the workspace holding it.
    pub fn locate_surface(&self, id: Uuid) -> Option<(&Workspace, &Surface)> {
        self.windows
            .iter()
            .flat_map(|w| w.workspaces.iter())
            .find_map(|ws| ws.surfaces.get(&id).map(|s| (ws, s)))
    }

    /// Every workspace in window order, for v1 `--tab=<index>` resolution.
    ///
    /// Index is within the **focused window**, matching `SidebarMutationTabTarget.index`'s
    /// "zero-based index in the local tab manager".
    pub fn workspace_order(&self) -> Vec<Uuid> {
        self.window()
            .map(|w| w.workspaces.iter().map(|ws| ws.id).collect())
            .unwrap_or_default()
    }

    /// The index of the selected workspace in [`Self::workspace_order`].
    pub fn selected_workspace_index(&self) -> usize {
        self.window().map_or(0, |w| w.selected)
    }

    /// Resolve a ref or a raw UUID string to an identity.
    ///
    /// Accepts both forms everywhere, because `--id-format both` emits both and a script may feed
    /// either back. A ref that was minted and then removed resolves to `None`, never to whatever
    /// object now holds that ordinal.
    pub fn resolve(&self, value: &str) -> Option<Uuid> {
        if let Some(id) = self.handles.uuid_for_ref(value) {
            return Some(id);
        }
        Uuid::parse_str(value).ok()
    }
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_app_has_one_window_and_one_workspace_with_refs_minted() {
        // A script's first command must see stable refs. Minting lazily would mean `window:1` did
        // not exist until something happened to touch it.
        let app = App::new();
        assert_eq!(app.windows.len(), 1);
        assert_eq!(app.windows[0].workspaces.len(), 1);
        assert_eq!(
            app.handles
                .existing_ref(HandleKind::Window, app.windows[0].id),
            Some("window:1")
        );
        assert_eq!(
            app.handles
                .existing_ref(HandleKind::Workspace, app.windows[0].workspaces[0].id),
            Some("workspace:1")
        );
    }

    #[test]
    fn a_surface_and_its_panel_share_one_identity() {
        // 128-bit UUID into a 128-bit PanelId. A side table mapping the two could drift; this
        // cannot.
        let surface = Surface::terminal("zsh");
        assert_eq!(surface.panel_id().0, surface.id.as_u128());
    }

    #[test]
    fn refs_and_uuids_both_resolve() {
        let app = App::new();
        let id = app.windows[0].id;
        assert_eq!(app.resolve("window:1"), Some(id));
        assert_eq!(app.resolve(&id.to_string()), Some(id));
        assert_eq!(app.resolve("window:99"), None);
        assert_eq!(app.resolve("nonsense"), None);
    }

    #[test]
    fn a_workspace_starts_with_an_empty_layout() {
        // Not one pane: a workspace with no surfaces has no tree, and `pane.list` must report none
        // rather than inventing a placeholder.
        let workspace = Workspace::new("w");
        assert!(workspace.layout.root().is_none());
        assert!(workspace.layout.all_pane_ids().is_empty());
    }

    #[test]
    fn surface_kinds_use_their_wire_spellings() {
        assert_eq!(SurfaceKind::Terminal.as_str(), "terminal");
        assert_eq!(SurfaceKind::Browser.as_str(), "browser");
    }

    #[test]
    fn a_surface_is_findable_from_its_panel_id() {
        let mut workspace = Workspace::new("w");
        let surface = Surface::terminal("zsh");
        let panel = surface.panel_id();
        workspace.surfaces.insert(surface.id, surface);
        assert!(workspace.surface_for_panel(panel).is_some());
        assert!(workspace.surface_for_panel(PanelId(12345)).is_none());
    }
}
