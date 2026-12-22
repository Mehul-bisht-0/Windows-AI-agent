//! The handler families: `system.*`, `window.*`, `workspace.*`, `pane.*`, `surface.*`, `terminal.*`.
//!
//! Two rules run through all of them, both from the frozen contract:
//!
//! 1. **Commands never steal focus** unless they are explicit focus commands. `focus` defaults to
//!    `false` on the socket, and a pane opened unfocused is marked unread.
//! 2. **Every object identity is emitted in both forms** — `<thing>_id` (UUID) and `<thing>_ref`
//!    (`kind:N`) — so a caller can use either regardless of `--id-format`.

use crate::model::{App, Surface};
use cmux_control_wire::{CallResult, ControlRequest, HandleKind, Json};
use cmux_layout::{Direction, Orientation, PaneId, Rect};
use serde_json::json;
use uuid::Uuid;

/// The area used when a command needs a geometry but the window has not reported one.
///
/// Only affects direction-based focus movement, which compares pane rectangles.
const DEFAULT_AREA: Rect = Rect {
    x: 0,
    y: 0,
    width: 1920,
    height: 1080,
};

/// `not_found`, with the ref the caller supplied echoed back.
fn not_found(kind: &str, value: &str) -> CallResult {
    CallResult::err("not_found", format!("No such {kind}: {value}"))
}

/// `invalid_params`, naming the missing parameter.
fn missing(param: &str) -> CallResult {
    CallResult::err("invalid_params", format!("Missing required parameter '{param}'"))
}

/// Read a string parameter.
fn string_param<'a>(request: &'a ControlRequest, name: &str) -> Option<&'a str> {
    request.params.get(name).and_then(Json::as_str)
}

/// Read a boolean parameter, defaulting to `false`.
///
/// The default matters: `focus` defaults to `false` on every socket method, so an agent opening a
/// pane does not yank the user's attention.
fn bool_param(request: &ControlRequest, name: &str) -> bool {
    request
        .params
        .get(name)
        .and_then(Json::as_bool)
        .unwrap_or(false)
}

/// Resolve any of the surface routing selectors to a surface identity.
///
/// Accepts `surface_id`, `terminal_id` and `tab_id` — the contract's own aliases for the same thing
/// in surface-facing APIs. With none supplied, falls back to the focused surface, which is the
/// documented no-target behaviour.
fn resolve_surface(app: &App, request: &ControlRequest) -> Option<Uuid> {
    for key in ["surface_id", "terminal_id", "tab_id"] {
        if let Some(value) = string_param(request, key) {
            return app.resolve(value);
        }
    }
    focused_surface(app)
}

/// The surface in the focused pane of the focused window's selected workspace.
fn focused_surface(app: &App) -> Option<Uuid> {
    let workspace = app.window()?.current()?;
    let pane = workspace.layout.focused_pane()?;
    let panel = workspace.layout.selected_tab(pane).ok()??;
    workspace.surface_for_panel(panel).map(|s| s.id)
}

/// Resolve `workspace_id`, falling back to the selected workspace.
fn resolve_workspace(app: &App, request: &ControlRequest) -> Option<Uuid> {
    match string_param(request, "workspace_id") {
        Some(value) => app.resolve(value),
        None => app.window()?.current().map(|w| w.id),
    }
}

/// Both identity forms for one object.
pub(crate) fn identity(app: &App, kind: HandleKind, id: Uuid) -> (Json, Json) {
    let reference = app
        .handles
        .existing_ref(kind, id)
        .map_or(Json::Null, |r| json!(r));
    (json!(id.to_string()), reference)
}

/// Describe one surface.
fn surface_json(app: &App, workspace_id: Uuid, surface: &Surface) -> Json {
    let (surface_id, surface_ref) = identity(app, HandleKind::Surface, surface.id);
    let (ws_id, ws_ref) = identity(app, HandleKind::Workspace, workspace_id);
    json!({
        "surface_id": surface_id,
        "surface_ref": surface_ref,
        "workspace_id": ws_id,
        "workspace_ref": ws_ref,
        "kind": surface.kind.as_str(),
        "title": surface.title,
        "cwd": surface.cwd.clone().map_or(Json::Null, |c| json!(c)),
        "unread": surface.unread,
    })
}

/// Register every family onto a dispatcher, backed by `app`.
///
/// `app` is shared because a handler is `Fn`, not `FnMut`: the dispatcher may be driven from more
/// than one connection, and the model is the thing they contend over.
pub type SharedApp = std::sync::Arc<std::sync::Mutex<App>>;

/// Install the handler families.
pub fn register_all(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    register_system(dispatcher, app);
    register_window(dispatcher, app);
    register_workspace(dispatcher, app);
    register_pane(dispatcher, app);
    register_surface(dispatcher, app);
    register_sidebar(dispatcher, app);
    crate::notifications::register(dispatcher, app);
    crate::feed::register(dispatcher, app);
    register_v1(dispatcher, app);
}

/// Read the sidebar telemetry a workspace has accumulated.
///
/// v1 has `list_status` / `list_meta` / `list_log` but **no reader for cwd, git or ports** — on
/// macOS those are read by the in-process sidebar view, not over the socket. A Windows headless host
/// and the `tests_v2` suite have no in-process view, so this v2 method is the read path.
fn register_sidebar(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    let shared = app.clone();
    dispatcher.register("sidebar.get", move |request| {
        let app = shared.lock().expect("app lock");
        let Some(id) = resolve_workspace(&app, request) else {
            return CallResult::err("not_found", "No workspace");
        };
        let (ws_id, ws_ref) = identity(&app, HandleKind::Workspace, id);
        let Some(telemetry) = app.sidebar.get(id) else {
            // An existing workspace with nothing reported yet is an empty row, not an error: a
            // sidebar asking before the first prompt must render blank rather than fail.
            return CallResult::Ok(json!({
                "workspace_id": ws_id,
                "workspace_ref": ws_ref,
                "reported": false,
            }));
        };
        CallResult::Ok(json!({
            "workspace_id": ws_id,
            "workspace_ref": ws_ref,
            "reported": true,
            "cwd": telemetry.cwd.clone().map_or(Json::Null, |v| json!(v)),
            "tty": telemetry.tty.clone().map_or(Json::Null, |v| json!(v)),
            "shell_state": telemetry.shell_state.clone().map_or(Json::Null, |v| json!(v)),
            "git": telemetry.git.as_ref().map_or(Json::Null, |g| json!({
                "branch": g.branch,
                "dirty": g.dirty,
            })),
            "pr": telemetry.pr.as_ref().map_or(Json::Null, |p| json!({
                "number": p.number,
                "state": p.state,
                "title": p.title,
                "review": p.review,
                "action": p.action,
            })),
            "ports": telemetry.ports,
            "status": telemetry.status,
            "meta": telemetry.meta,
            "log_lines": telemetry.log.len(),
            "progress": telemetry.progress.map_or(Json::Null, |p| json!({
                "current": p.current,
                "total": p.total,
                "fraction": p.fraction(),
            })),
            "hibernated": telemetry.hibernated,
        }))
    });
}

/// Install the v1 text-protocol family.
///
/// A `--tab=<index>` is resolved against the **focused window's** workspace order, which is what
/// `SidebarMutationTabTarget.index` means by "the local tab manager". Resolution happens inside the
/// lock so the topology cannot shift between resolving an index and writing to it.
fn register_v1(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    let shared = app.clone();
    dispatcher.register_v1(move |line| {
        let command = line.split_whitespace().next().unwrap_or_default().to_lowercase();
        let request = cmux_control_v1::parse(line, cmux_sidebar::option_mode_for(&command))?;
        let mut app = shared.lock().expect("app lock");
        let resolver = cmux_sidebar::StaticResolver {
            workspaces: app.workspace_order(),
            selected: app.selected_workspace_index(),
        };
        // Notifications first: `notify` and `list_notifications` are v1 commands too, and the
        // sidebar family would not recognise them.
        if let Some(response) = crate::notifications::handle_v1(&request, &mut app) {
            return Some(response.render());
        }
        // Split the borrow: the resolver is a snapshot, so the store can be borrowed mutably.
        let store = &mut app.sidebar;
        let response = cmux_sidebar::handle(&request, store, &resolver)?;
        Some(response.render())
    });
}

fn register_system(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    dispatcher.register("system.ping", |_| CallResult::Ok(json!({"ok": true})));

    dispatcher.register("system.capabilities", |_| {
        let scale = cmux_control_wire::scale();
        // The advertised list is the contract a client discovers. Publishing only what is actually
        // implemented — rather than the full macOS list — is what lets an agent tell "not here yet"
        // from "wrong arguments".
        CallResult::Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "platform": "windows",
            "protocol": "v2",
            "methods": implemented_methods(),
            "upstream_method_count": scale.methods,
            "upstream_advertised_count": scale.advertised,
        }))
    });

    let shared = app.clone();
    dispatcher.register("system.identify", move |_| {
        let app = shared.lock().expect("app lock");
        let Some(window) = app.window() else {
            return CallResult::err("not_found", "No window");
        };
        let (window_id, window_ref) = identity(&app, HandleKind::Window, window.id);
        let workspace = window.current();
        let (ws_id, ws_ref) = workspace
            .map(|w| identity(&app, HandleKind::Workspace, w.id))
            .unwrap_or((Json::Null, Json::Null));
        CallResult::Ok(json!({
            "window_id": window_id,
            "window_ref": window_ref,
            "workspace_id": ws_id,
            "workspace_ref": ws_ref,
            "pid": std::process::id(),
        }))
    });

    let shared = app.clone();
    dispatcher.register("system.tree", move |_| {
        let app = shared.lock().expect("app lock");
        let windows: Vec<Json> = app
            .windows
            .iter()
            .map(|window| {
                let (window_id, window_ref) = identity(&app, HandleKind::Window, window.id);
                let workspaces: Vec<Json> = window
                    .workspaces
                    .iter()
                    .map(|ws| {
                        let (ws_id, ws_ref) = identity(&app, HandleKind::Workspace, ws.id);
                        let panes: Vec<Json> = ws
                            .layout
                            .all_pane_ids()
                            .into_iter()
                            .map(|pane| pane_json(&app, ws, pane))
                            .collect();
                        json!({
                            "workspace_id": ws_id,
                            "workspace_ref": ws_ref,
                            "name": ws.name,
                            "panes": panes,
                        })
                    })
                    .collect();
                json!({
                    "window_id": window_id,
                    "window_ref": window_ref,
                    "workspaces": workspaces,
                })
            })
            .collect();
        CallResult::Ok(json!({ "windows": windows }))
    });
}

fn register_window(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    let shared = app.clone();
    dispatcher.register("window.list", move |_| {
        let app = shared.lock().expect("app lock");
        let windows: Vec<Json> = app
            .windows
            .iter()
            .enumerate()
            .map(|(index, window)| {
                let (window_id, window_ref) = identity(&app, HandleKind::Window, window.id);
                json!({
                    "window_id": window_id,
                    "window_ref": window_ref,
                    "index": index,
                    "focused": index == app.focused_window,
                    "workspace_count": window.workspaces.len(),
                })
            })
            .collect();
        CallResult::Ok(json!({ "windows": windows }))
    });

    let shared = app.clone();
    dispatcher.register("window.current", move |_| {
        let app = shared.lock().expect("app lock");
        let Some(window) = app.window() else {
            return CallResult::err("not_found", "No window");
        };
        let (window_id, window_ref) = identity(&app, HandleKind::Window, window.id);
        CallResult::Ok(json!({
            "window_id": window_id,
            "window_ref": window_ref,
            "index": app.focused_window,
        }))
    });

    let shared = app.clone();
    dispatcher.register("window.focus", move |request| {
        let Some(value) = string_param(request, "window_id") else {
            return missing("window_id");
        };
        let mut app = shared.lock().expect("app lock");
        let Some(id) = app.resolve(value) else {
            return not_found("window", value);
        };
        let Some(index) = app.windows.iter().position(|w| w.id == id) else {
            return not_found("window", value);
        };
        app.focused_window = index;
        CallResult::Ok(json!({ "focused": true }))
    });
}

fn register_workspace(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    let shared = app.clone();
    dispatcher.register("workspace.list", move |_| {
        let app = shared.lock().expect("app lock");
        let mut out = Vec::new();
        for window in &app.windows {
            for (index, ws) in window.workspaces.iter().enumerate() {
                let (ws_id, ws_ref) = identity(&app, HandleKind::Workspace, ws.id);
                let (window_id, window_ref) = identity(&app, HandleKind::Window, window.id);
                out.push(json!({
                    "workspace_id": ws_id,
                    "workspace_ref": ws_ref,
                    "window_id": window_id,
                    "window_ref": window_ref,
                    "name": ws.name,
                    "index": index,
                    "selected": index == window.selected,
                    "surface_count": ws.surfaces.len(),
                }));
            }
        }
        CallResult::Ok(json!({ "workspaces": out }))
    });

    let shared = app.clone();
    dispatcher.register("workspace.current", move |_| {
        let app = shared.lock().expect("app lock");
        let Some(ws) = app.window().and_then(|w| w.current()) else {
            return CallResult::err("not_found", "No workspace");
        };
        let (ws_id, ws_ref) = identity(&app, HandleKind::Workspace, ws.id);
        CallResult::Ok(json!({
            "workspace_id": ws_id,
            "workspace_ref": ws_ref,
            "name": ws.name,
        }))
    });

    let shared = app.clone();
    dispatcher.register("workspace.create", move |request| {
        let name = string_param(request, "name").unwrap_or("workspace").to_owned();
        let focus = bool_param(request, "focus");
        let mut app = shared.lock().expect("app lock");
        let Some(window_index) = app.windows.iter().position(|_| true).map(|_| app.focused_window)
        else {
            return CallResult::err("not_found", "No window");
        };
        let workspace = crate::model::Workspace::new(name);
        let id = workspace.id;
        let reference = app.handles.ensure_ref(HandleKind::Workspace, id);
        let window = &mut app.windows[window_index];
        window.workspaces.push(workspace);
        if focus {
            window.selected = window.workspaces.len() - 1;
        }
        // Creating an object changes the topology, so a cached ref resolution could be stale.
        app.handles.invalidate_topology_refresh();
        CallResult::Ok(json!({
            "workspace_id": id.to_string(),
            "workspace_ref": reference,
            "focused": focus,
        }))
    });

    let shared = app.clone();
    dispatcher.register("workspace.select", move |request| {
        let Some(value) = string_param(request, "workspace_id") else {
            return missing("workspace_id");
        };
        let mut app = shared.lock().expect("app lock");
        let Some(id) = app.resolve(value) else {
            return not_found("workspace", value);
        };
        for window in &mut app.windows {
            if let Some(index) = window.workspaces.iter().position(|w| w.id == id) {
                window.selected = index;
                return CallResult::Ok(json!({ "selected": true }));
            }
        }
        not_found("workspace", value)
    });

    let shared = app.clone();
    dispatcher.register("workspace.rename", move |request| {
        let Some(name) = string_param(request, "name") else {
            return missing("name");
        };
        let name = name.to_owned();
        let mut app = shared.lock().expect("app lock");
        let Some(id) = resolve_workspace(&app, request) else {
            return CallResult::err("not_found", "No workspace");
        };
        let Some(workspace) = app.workspace_mut(id) else {
            return not_found("workspace", &id.to_string());
        };
        workspace.name = name.clone();
        CallResult::Ok(json!({ "name": name }))
    });
}

fn pane_json(app: &App, workspace: &crate::model::Workspace, pane: PaneId) -> Json {
    let tabs = workspace.layout.tabs(pane).unwrap_or_default();
    let selected = workspace.layout.selected_tab(pane).ok().flatten();
    let surfaces: Vec<Json> = tabs
        .iter()
        .filter_map(|panel| workspace.surface_for_panel(*panel))
        .map(|surface| surface_json(app, workspace.id, surface))
        .collect();
    json!({
        // Pane ordinals come from the split tree, not the handle registry: a pane has no UUID, and
        // `pane:N` here is the tree's own id rendered in ref form.
        "pane_ref": format!("pane:{}", pane.0),
        "pane_id": pane.0,
        "focused": workspace.layout.focused_pane() == Some(pane),
        "zoomed": workspace.layout.zoomed_pane() == Some(pane),
        "full_width_tab_mode": workspace.layout.full_width_tab_mode(pane),
        // Named `_id`/`_ref` so `--id-format` filters them like every other identity. A bare
        // `selected_surface` key slipped through the filter and leaked a UUID under `--id-format refs`.
        "selected_surface_id": selected
            .and_then(|p| workspace.surface_for_panel(p))
            .map_or(Json::Null, |s| json!(s.id.to_string())),
        "selected_surface_ref": selected
            .and_then(|p| workspace.surface_for_panel(p))
            .and_then(|s| app.handles.existing_ref(HandleKind::Surface, s.id))
            .map_or(Json::Null, |r| json!(r)),
        "surfaces": surfaces,
    })
}

/// Parse a `pane:N` ref or a bare ordinal into a [`PaneId`].
fn parse_pane(value: &str) -> Option<PaneId> {
    let trimmed = value.trim().to_lowercase();
    let digits = trimmed.strip_prefix("pane:").unwrap_or(&trimmed);
    digits.parse::<u64>().ok().map(PaneId)
}

fn register_pane(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    let shared = app.clone();
    dispatcher.register("pane.list", move |request| {
        let app = shared.lock().expect("app lock");
        let Some(id) = resolve_workspace(&app, request) else {
            return CallResult::err("not_found", "No workspace");
        };
        let Some(workspace) = app.workspace(id) else {
            return not_found("workspace", &id.to_string());
        };
        let panes: Vec<Json> = workspace
            .layout
            .all_pane_ids()
            .into_iter()
            .map(|pane| pane_json(&app, workspace, pane))
            .collect();
        CallResult::Ok(json!({ "panes": panes }))
    });

    let shared = app.clone();
    dispatcher.register("pane.focus", move |request| {
        let Some(value) = string_param(request, "pane_id") else {
            return missing("pane_id");
        };
        let Some(pane) = parse_pane(value) else {
            return not_found("pane", value);
        };
        let mut app = shared.lock().expect("app lock");
        let Some(id) = resolve_workspace(&app, request) else {
            return CallResult::err("not_found", "No workspace");
        };
        let Some(workspace) = app.workspace_mut(id) else {
            return not_found("workspace", &id.to_string());
        };
        match workspace.layout.focus_pane(pane) {
            Ok(()) => CallResult::Ok(json!({ "focused": true })),
            Err(_) => not_found("pane", value),
        }
    });

    let shared = app.clone();
    dispatcher.register("pane.resize", move |request| {
        let Some(value) = string_param(request, "pane_id") else {
            return missing("pane_id");
        };
        let Some(pane) = parse_pane(value) else {
            return not_found("pane", value);
        };
        let Some(delta) = request.params.get("delta").and_then(Json::as_f64) else {
            return missing("delta");
        };
        let mut app = shared.lock().expect("app lock");
        let Some(id) = resolve_workspace(&app, request) else {
            return CallResult::err("not_found", "No workspace");
        };
        let Some(workspace) = app.workspace_mut(id) else {
            return not_found("workspace", &id.to_string());
        };
        match workspace.layout.resize_pane(pane, delta) {
            Ok(()) => CallResult::Ok(json!({ "resized": true })),
            Err(e) => CallResult::err("invalid_params", e.to_string()),
        }
    });

    let shared = app.clone();
    dispatcher.register("pane.zoom", move |request| {
        let Some(value) = string_param(request, "pane_id") else {
            return missing("pane_id");
        };
        let Some(pane) = parse_pane(value) else {
            return not_found("pane", value);
        };
        let mut app = shared.lock().expect("app lock");
        let Some(id) = resolve_workspace(&app, request) else {
            return CallResult::err("not_found", "No workspace");
        };
        let Some(workspace) = app.workspace_mut(id) else {
            return not_found("workspace", &id.to_string());
        };
        match workspace.layout.toggle_zoom(pane) {
            Ok(zoomed) => CallResult::Ok(json!({ "zoomed": zoomed.is_some() })),
            Err(_) => not_found("pane", value),
        }
    });

    let shared = app.clone();
    dispatcher.register("pane.swap", move |request| {
        let (Some(a), Some(b)) = (string_param(request, "a"), string_param(request, "b")) else {
            return missing("a and b");
        };
        let (Some(a), Some(b)) = (parse_pane(a), parse_pane(b)) else {
            return CallResult::err("invalid_params", "Both a and b must be pane refs");
        };
        let mut app = shared.lock().expect("app lock");
        let Some(id) = resolve_workspace(&app, request) else {
            return CallResult::err("not_found", "No workspace");
        };
        let Some(workspace) = app.workspace_mut(id) else {
            return not_found("workspace", &id.to_string());
        };
        match workspace.layout.swap_panes(a, b) {
            Ok(()) => CallResult::Ok(json!({ "swapped": true })),
            Err(e) => CallResult::err("invalid_params", e.to_string()),
        }
    });

    let shared = app.clone();
    dispatcher.register("pane.close", move |request| {
        let Some(value) = string_param(request, "pane_id") else {
            return missing("pane_id");
        };
        let Some(pane) = parse_pane(value) else {
            return not_found("pane", value);
        };
        let mut app = shared.lock().expect("app lock");
        let Some(id) = resolve_workspace(&app, request) else {
            return CallResult::err("not_found", "No workspace");
        };
        // Collect the panels first: closing the pane drops them from the tree, and their surfaces
        // must be forgotten too or `surface.list` would keep reporting dead tabs.
        let Some(workspace) = app.workspace_mut(id) else {
            return not_found("workspace", &id.to_string());
        };
        let panels = workspace.layout.tabs(pane).unwrap_or_default();
        if workspace.layout.close_pane(pane).is_err() {
            return not_found("pane", value);
        }
        let mut removed = Vec::new();
        for panel in panels {
            if let Some(surface) = workspace.surface_for_panel(panel).map(|s| s.id) {
                workspace.surfaces.remove(&surface);
                removed.push(surface);
            }
        }
        for surface in &removed {
            // Ordinals are never reused, so a script holding the old `surface:N` gets `not_found`
            // rather than a different surface.
            app.handles.remove_ref(HandleKind::Surface, *surface);
        }
        app.handles.invalidate_topology_refresh();
        CallResult::Ok(json!({
            "closed": true,
            "closed_surfaces": removed.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        }))
    });
}

fn register_surface(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    let shared = app.clone();
    dispatcher.register("surface.list", move |request| {
        let app = shared.lock().expect("app lock");
        let Some(id) = resolve_workspace(&app, request) else {
            return CallResult::err("not_found", "No workspace");
        };
        let Some(workspace) = app.workspace(id) else {
            return not_found("workspace", &id.to_string());
        };
        let surfaces: Vec<Json> = workspace
            .surfaces
            .values()
            .map(|s| surface_json(&app, workspace.id, s))
            .collect();
        CallResult::Ok(json!({ "surfaces": surfaces }))
    });

    let shared = app.clone();
    dispatcher.register("surface.current", move |_| {
        let app = shared.lock().expect("app lock");
        let Some(id) = focused_surface(&app) else {
            return CallResult::err("not_found", "No focused surface");
        };
        let Some((workspace, surface)) = app.locate_surface(id) else {
            return not_found("surface", &id.to_string());
        };
        CallResult::Ok(surface_json(&app, workspace.id, surface))
    });

    let shared = app.clone();
    dispatcher.register("surface.split", move |request| {
        // `direction` names where the NEW pane goes, matching `cmux new-split right`.
        let direction = string_param(request, "direction").unwrap_or("right");
        let (orientation, after) = match direction {
            "right" => (Orientation::Horizontal, true),
            "left" => (Orientation::Horizontal, false),
            "down" | "bottom" => (Orientation::Vertical, true),
            "up" | "top" => (Orientation::Vertical, false),
            other => {
                return CallResult::err(
                    "invalid_params",
                    format!("Unknown direction '{other}'; use right|left|down|up"),
                );
            }
        };
        let focus = bool_param(request, "focus");
        let title = string_param(request, "title").unwrap_or("terminal").to_owned();

        let mut app = shared.lock().expect("app lock");
        let Some(workspace_id) = resolve_workspace(&app, request) else {
            return CallResult::err("not_found", "No workspace");
        };
        let surface = Surface {
            unread: !focus,
            ..Surface::terminal(title)
        };
        let surface_id = surface.id;
        let panel = surface.panel_id();
        let reference = app.handles.ensure_ref(HandleKind::Surface, surface_id);

        let Some(workspace) = app.workspace_mut(workspace_id) else {
            return not_found("workspace", &workspace_id.to_string());
        };
        let target = match string_param(request, "pane_id").and_then(parse_pane) {
            Some(pane) => Some(pane),
            None => workspace.layout.focused_pane(),
        };
        let new_pane = match target {
            Some(pane) => match workspace.layout.split_pane(pane, orientation, panel, after) {
                Ok(pane) => pane,
                Err(e) => return CallResult::err("invalid_params", e.to_string()),
            },
            None => {
                // An empty workspace: the first surface creates the root pane rather than failing.
                //
                // Replace only `layout`. Rebuilding the whole `Workspace` would mint a fresh `id`,
                // silently orphaning the `workspace:N` ref already handed to the caller and breaking
                // every subsequent command that names it.
                workspace.layout = cmux_layout::SplitController::new(
                    panel,
                    cmux_layout::SplitPolicy::default(),
                );
                workspace
                    .layout
                    .all_pane_ids()
                    .first()
                    .copied()
                    .unwrap_or(PaneId(0))
            }
        };
        workspace.surfaces.insert(surface_id, surface);
        if focus {
            let _ = workspace.layout.focus_pane(new_pane);
        }
        app.handles.invalidate_topology_refresh();
        CallResult::Ok(json!({
            "surface_id": surface_id.to_string(),
            "surface_ref": reference,
            "pane_ref": format!("pane:{}", new_pane.0),
            "focused": focus,
            // A pane opened without focus is marked unread, per the CLI contract.
            "unread": !focus,
        }))
    });

    let shared = app.clone();
    dispatcher.register("surface.focus", move |request| {
        let Some(value) = string_param(request, "surface_id") else {
            return missing("surface_id");
        };
        let mut app = shared.lock().expect("app lock");
        let Some(id) = app.resolve(value) else {
            return not_found("surface", value);
        };
        let Some((workspace_id, panel)) = app
            .locate_surface(id)
            .map(|(ws, s)| (ws.id, s.panel_id()))
        else {
            return not_found("surface", value);
        };
        let Some(workspace) = app.workspace_mut(workspace_id) else {
            return not_found("workspace", &workspace_id.to_string());
        };
        let Some(pane) = workspace
            .layout
            .all_pane_ids()
            .into_iter()
            .find(|p| workspace.layout.tabs(*p).unwrap_or_default().contains(&panel))
        else {
            return not_found("surface", value);
        };
        let _ = workspace.layout.select_tab(pane, panel);
        let _ = workspace.layout.focus_pane(pane);
        // Focusing is what clears unread — and this is an explicit focus command, so it is allowed
        // to move focus.
        if let Some(surface) = workspace.surfaces.get_mut(&id) {
            surface.unread = false;
        }
        CallResult::Ok(json!({ "focused": true, "pane_ref": format!("pane:{}", pane.0) }))
    });

    let shared = app.clone();
    dispatcher.register("surface.focus_direction", move |request| {
        let Some(value) = string_param(request, "direction") else {
            return missing("direction");
        };
        let direction = match value {
            "left" => Direction::Left,
            "right" => Direction::Right,
            "up" => Direction::Up,
            "down" => Direction::Down,
            other => {
                return CallResult::err(
                    "invalid_params",
                    format!("Unknown direction '{other}'; use left|right|up|down"),
                );
            }
        };
        let mut app = shared.lock().expect("app lock");
        let Some(id) = resolve_workspace(&app, request) else {
            return CallResult::err("not_found", "No workspace");
        };
        let Some(workspace) = app.workspace_mut(id) else {
            return not_found("workspace", &id.to_string());
        };
        match workspace.layout.focus_direction(DEFAULT_AREA, direction) {
            Some(pane) => {
                CallResult::Ok(json!({ "focused": true, "pane_ref": format!("pane:{}", pane.0) }))
            }
            None => CallResult::Ok(json!({ "focused": false })),
        }
    });

    let shared = app.clone();
    dispatcher.register("surface.report_pwd", move |request| {
        let Some(cwd) = string_param(request, "cwd") else {
            return missing("cwd");
        };
        let cwd = cwd.to_owned();
        let mut app = shared.lock().expect("app lock");
        let Some(id) = resolve_surface(&app, request) else {
            return CallResult::err("not_found", "No surface");
        };
        let Some(workspace_id) = app.locate_surface(id).map(|(ws, _)| ws.id) else {
            return not_found("surface", &id.to_string());
        };
        let Some(workspace) = app.workspace_mut(workspace_id) else {
            return not_found("workspace", &workspace_id.to_string());
        };
        let Some(surface) = workspace.surfaces.get_mut(&id) else {
            return not_found("surface", &id.to_string());
        };
        surface.cwd = Some(cwd.clone());
        CallResult::Ok(json!({ "cwd": cwd }))
    });

    let shared = app.clone();
    dispatcher.register("surface.close", move |request| {
        let Some(value) = string_param(request, "surface_id") else {
            return missing("surface_id");
        };
        let mut app = shared.lock().expect("app lock");
        let Some(id) = app.resolve(value) else {
            return not_found("surface", value);
        };
        let Some((workspace_id, panel)) = app
            .locate_surface(id)
            .map(|(ws, s)| (ws.id, s.panel_id()))
        else {
            return not_found("surface", value);
        };
        let Some(workspace) = app.workspace_mut(workspace_id) else {
            return not_found("workspace", &workspace_id.to_string());
        };
        let pane = workspace
            .layout
            .all_pane_ids()
            .into_iter()
            .find(|p| workspace.layout.tabs(*p).unwrap_or_default().contains(&panel));
        if let Some(pane) = pane {
            let _ = workspace.layout.close_tab(pane, panel);
        }
        workspace.surfaces.remove(&id);
        app.handles.remove_ref(HandleKind::Surface, id);
        app.handles.invalidate_topology_refresh();
        CallResult::Ok(json!({ "closed": true }))
    });
}

/// The methods this build actually implements.
///
/// Deliberately **not** the upstream list. `system.capabilities` is how an agent discovers what it
/// can call; advertising 499 methods and failing 450 of them would be worse than advertising 20 and
/// honouring them all.
pub fn implemented_methods() -> Vec<&'static str> {
    vec![
        "system.ping",
        "system.capabilities",
        "system.identify",
        "system.tree",
        "window.list",
        "window.current",
        "window.focus",
        "workspace.list",
        "workspace.current",
        "workspace.create",
        "workspace.select",
        "workspace.rename",
        "pane.list",
        "pane.focus",
        "pane.resize",
        "pane.zoom",
        "pane.swap",
        "pane.close",
        "surface.list",
        "surface.current",
        "surface.split",
        "surface.focus",
        "surface.focus_direction",
        "surface.report_pwd",
        "surface.close",
        "sidebar.get",
        "notification.create",
        "notification.create_for_caller",
        "notification.create_for_surface",
        "notification.create_for_target",
        "notification.list",
        "notification.mark_read",
        "notification.clear",
        "notification.jump_to_unread",
        "notification.activate",
        "notification.ingest_osc",
        "notification.mute",
        "notification.dismiss",
        "notification.open",
        "notification.reconcile",
        "notification.feed.list",
        "notification.feed.mark_read",
        "notification.feed.mark_unread",
        "notification.feed.mark_all_read",
        "feed.push",
        "feed.list",
        "feed.jump",
        "feed.text",
        "feed.permission.reply",
        "feed.exit_plan.reply",
        "feed.question.reply",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use cmux_control_auth::{AccessMode, Peer};
    use cmux_control_server::{Dispatcher, RateLimiter};
    use std::sync::{Arc, Mutex};

    fn harness() -> (Dispatcher, SharedApp) {
        let app: SharedApp = Arc::new(Mutex::new(App::new()));
        let mut dispatcher = Dispatcher::new().with_access_mode(AccessMode::AllowAll);
        register_all(&mut dispatcher, &app);
        (dispatcher, app)
    }

    fn call(dispatcher: &Dispatcher, method: &str, params: Json) -> Json {
        let line = serde_json::to_string(&json!({
            "id": "t", "method": method, "params": params
        }))
        .unwrap();
        let peer = Peer {
            process_id: Some(1),
            has_same_user: Some(true),
        };
        let mut limiter = RateLimiter::new(Default::default(), 0);
        let response = dispatcher
            .handle_line(&line, &peer, &mut limiter, 0, |_| true, |_| true)
            .expect("a reply");
        serde_json::from_str(&response).expect("valid JSON")
    }

    fn ok_result(dispatcher: &Dispatcher, method: &str, params: Json) -> Json {
        let response = call(dispatcher, method, params);
        assert_eq!(response["ok"], json!(true), "{method} failed: {response}");
        response["result"].clone()
    }

    #[test]
    fn ping_and_identify_answer() {
        let (d, _) = harness();
        assert_eq!(ok_result(&d, "system.ping", json!({}))["ok"], json!(true));
        let identity = ok_result(&d, "system.identify", json!({}));
        assert_eq!(identity["window_ref"], json!("window:1"));
        assert_eq!(identity["workspace_ref"], json!("workspace:1"));
    }

    #[test]
    fn capabilities_advertises_only_what_is_implemented() {
        // Advertising the upstream 499 and failing most of them would be worse than advertising a
        // smaller honest set — an agent uses this list to decide what to attempt.
        let (d, _) = harness();
        let caps = ok_result(&d, "system.capabilities", json!({}));
        let methods: Vec<String> = serde_json::from_value(caps["methods"].clone()).unwrap();
        assert_eq!(methods.len(), implemented_methods().len());
        for method in &methods {
            assert!(d.handles(method), "{method} advertised but not registered");
        }
        // And the upstream totals are reported separately, so parity is measurable.
        assert_eq!(caps["upstream_advertised_count"], json!(499));
    }

    #[test]
    fn every_advertised_method_is_registered_and_vice_versa() {
        let (d, _) = harness();
        assert_eq!(d.handler_count(), implemented_methods().len());
        for method in implemented_methods() {
            assert!(d.handles(method), "{method} missing");
        }
    }

    #[test]
    fn splitting_an_empty_workspace_creates_the_first_pane() {
        let (d, app) = harness();
        let result = ok_result(&d, "surface.split", json!({ "direction": "right" }));
        assert_eq!(result["surface_ref"], json!("surface:1"));
        assert_eq!(app.lock().unwrap().window().unwrap().current().unwrap().surfaces.len(), 1);
    }

    #[test]
    fn a_split_does_not_steal_focus_by_default_and_marks_the_pane_unread() {
        // The policy invariant: commands never steal focus unless they are explicit focus commands.
        // `focus` defaults to false on every socket method.
        let (d, _) = harness();
        let result = ok_result(&d, "surface.split", json!({}));
        assert_eq!(result["focused"], json!(false));
        assert_eq!(result["unread"], json!(true));

        let focused = ok_result(&d, "surface.split", json!({ "focus": true }));
        assert_eq!(focused["focused"], json!(true));
        assert_eq!(focused["unread"], json!(false));
    }

    #[test]
    fn focusing_a_surface_clears_its_unread_flag() {
        let (d, _) = harness();
        let created = ok_result(&d, "surface.split", json!({}));
        let reference = created["surface_ref"].as_str().unwrap().to_owned();
        let surfaces = ok_result(&d, "surface.list", json!({}));
        assert_eq!(surfaces["surfaces"][0]["unread"], json!(true));

        ok_result(&d, "surface.focus", json!({ "surface_id": reference }));
        let surfaces = ok_result(&d, "surface.list", json!({}));
        assert_eq!(surfaces["surfaces"][0]["unread"], json!(false));
    }

    #[test]
    fn the_first_split_preserves_the_workspace_identity() {
        // Regression: the empty-workspace path used to rebuild the whole `Workspace`, which minted a
        // fresh UUID and orphaned the `workspace:1` ref already handed out. Every later command
        // naming that ref then failed `not_found` — and the failure looked like a ref bug rather
        // than a mutation bug.
        let (d, app) = harness();
        let before = app.lock().unwrap().window().unwrap().current().unwrap().id;
        ok_result(&d, "surface.split", json!({}));
        let after = app.lock().unwrap().window().unwrap().current().unwrap().id;
        assert_eq!(before, after, "the first split must not re-identify the workspace");
        assert_eq!(
            ok_result(&d, "workspace.current", json!({}))["workspace_ref"],
            json!("workspace:1")
        );
    }

    #[test]
    fn two_splits_produce_two_panes() {
        let (d, _) = harness();
        ok_result(&d, "surface.split", json!({ "focus": true }));
        ok_result(&d, "surface.split", json!({ "direction": "right", "focus": true }));
        let panes = ok_result(&d, "pane.list", json!({}));
        assert_eq!(panes["panes"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn every_object_is_reported_with_both_identity_forms() {
        // A caller must be able to feed either back regardless of `--id-format`.
        let (d, _) = harness();
        ok_result(&d, "surface.split", json!({ "focus": true }));
        let surfaces = ok_result(&d, "surface.list", json!({}));
        let surface = &surfaces["surfaces"][0];
        assert!(surface["surface_id"].as_str().unwrap().contains('-'), "uuid form");
        assert_eq!(surface["surface_ref"], json!("surface:1"));
        assert!(surface["workspace_id"].as_str().unwrap().contains('-'));
        assert_eq!(surface["workspace_ref"], json!("workspace:1"));
    }

    #[test]
    fn a_ref_and_a_uuid_both_resolve_in_requests() {
        let (d, app) = harness();
        ok_result(&d, "surface.split", json!({ "focus": true }));
        let uuid = app
            .lock()
            .unwrap()
            .window()
            .unwrap()
            .current()
            .unwrap()
            .surfaces
            .keys()
            .next()
            .copied()
            .unwrap()
            .to_string();
        assert_eq!(
            ok_result(&d, "surface.focus", json!({ "surface_id": "surface:1" }))["focused"],
            json!(true)
        );
        assert_eq!(
            ok_result(&d, "surface.focus", json!({ "surface_id": uuid }))["focused"],
            json!(true)
        );
    }

    #[test]
    fn a_closed_surface_ref_reports_not_found_rather_than_another_surface() {
        // Ordinals are never reused. If `surface:1` came back pointing at a different surface, a
        // script holding the old ref would silently act on the wrong object.
        let (d, _) = harness();
        ok_result(&d, "surface.split", json!({ "focus": true }));
        ok_result(&d, "surface.close", json!({ "surface_id": "surface:1" }));
        let response = call(&d, "surface.focus", json!({ "surface_id": "surface:1" }));
        assert_eq!(response["ok"], json!(false));
        assert_eq!(response["error"]["code"], json!("not_found"));

        // A new surface gets a fresh ordinal.
        let created = ok_result(&d, "surface.split", json!({}));
        assert_eq!(created["surface_ref"], json!("surface:2"));
    }

    #[test]
    fn closing_a_pane_forgets_its_surfaces() {
        // Otherwise `surface.list` keeps reporting tabs whose pane is gone.
        let (d, _) = harness();
        ok_result(&d, "surface.split", json!({ "focus": true }));
        ok_result(&d, "surface.split", json!({ "direction": "right", "focus": true }));
        let panes = ok_result(&d, "pane.list", json!({}));
        let target = panes["panes"][1]["pane_ref"].as_str().unwrap().to_owned();

        let closed = ok_result(&d, "pane.close", json!({ "pane_id": target }));
        assert_eq!(closed["closed_surfaces"].as_array().unwrap().len(), 1);
        let surfaces = ok_result(&d, "surface.list", json!({}));
        assert_eq!(surfaces["surfaces"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn workspaces_can_be_created_selected_and_renamed() {
        let (d, _) = harness();
        let created = ok_result(&d, "workspace.create", json!({ "name": "second" }));
        assert_eq!(created["workspace_ref"], json!("workspace:2"));
        // Creating does not select, by default.
        assert_eq!(created["focused"], json!(false));
        assert_eq!(
            ok_result(&d, "workspace.current", json!({}))["workspace_ref"],
            json!("workspace:1")
        );

        ok_result(&d, "workspace.select", json!({ "workspace_id": "workspace:2" }));
        assert_eq!(
            ok_result(&d, "workspace.current", json!({}))["workspace_ref"],
            json!("workspace:2")
        );
        ok_result(&d, "workspace.rename", json!({ "name": "renamed" }));
        assert_eq!(
            ok_result(&d, "workspace.current", json!({}))["name"],
            json!("renamed")
        );
    }

    #[test]
    fn surfaces_are_scoped_to_their_workspace() {
        let (d, _) = harness();
        ok_result(&d, "surface.split", json!({ "focus": true }));
        ok_result(&d, "workspace.create", json!({ "name": "second", "focus": true }));
        // The new workspace is empty; the first one still has its surface.
        assert_eq!(
            ok_result(&d, "surface.list", json!({}))["surfaces"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            ok_result(&d, "surface.list", json!({ "workspace_id": "workspace:1" }))["surfaces"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn an_unknown_direction_is_invalid_params_not_a_silent_default() {
        let (d, _) = harness();
        let response = call(&d, "surface.split", json!({ "direction": "sideways" }));
        assert_eq!(response["ok"], json!(false));
        assert_eq!(response["error"]["code"], json!("invalid_params"));
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("right|left|down|up"));
    }

    #[test]
    fn a_missing_required_parameter_names_itself() {
        let (d, _) = harness();
        let response = call(&d, "surface.focus", json!({}));
        assert_eq!(response["error"]["code"], json!("invalid_params"));
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("surface_id"));
    }

    #[test]
    fn surface_routing_accepts_every_documented_alias() {
        // `surface_id`, `terminal_id` and `tab_id` are the contract's own aliases in surface-facing
        // APIs. Accepting only the first would break scripts written against the others.
        let (d, _) = harness();
        ok_result(&d, "surface.split", json!({ "focus": true }));
        for key in ["surface_id", "terminal_id", "tab_id"] {
            let result = ok_result(
                &d,
                "surface.report_pwd",
                json!({ key: "surface:1", "cwd": "C:\\work" }),
            );
            assert_eq!(result["cwd"], json!("C:\\work"), "alias {key}");
        }
    }

    #[test]
    fn report_pwd_falls_back_to_the_focused_surface() {
        // Shell integration fires this with no selector; the no-target fallback is the focused
        // surface, which is the documented behaviour.
        let (d, _) = harness();
        ok_result(&d, "surface.split", json!({ "focus": true }));
        ok_result(&d, "surface.report_pwd", json!({ "cwd": "C:\\repo" }));
        let surfaces = ok_result(&d, "surface.list", json!({}));
        assert_eq!(surfaces["surfaces"][0]["cwd"], json!("C:\\repo"));
    }

    #[test]
    fn the_tree_reports_the_whole_topology() {
        let (d, _) = harness();
        ok_result(&d, "surface.split", json!({ "focus": true }));
        ok_result(&d, "surface.split", json!({ "direction": "down", "focus": true }));
        let tree = ok_result(&d, "system.tree", json!({}));
        let panes = &tree["windows"][0]["workspaces"][0]["panes"];
        assert_eq!(panes.as_array().unwrap().len(), 2);
        assert!(panes[0]["pane_ref"].as_str().unwrap().starts_with("pane:"));
    }

    #[test]
    fn zoom_toggles() {
        let (d, _) = harness();
        ok_result(&d, "surface.split", json!({ "focus": true }));
        ok_result(&d, "surface.split", json!({ "direction": "right", "focus": true }));
        let panes = ok_result(&d, "pane.list", json!({}));
        let target = panes["panes"][0]["pane_ref"].as_str().unwrap().to_owned();
        assert_eq!(
            ok_result(&d, "pane.zoom", json!({ "pane_id": target.clone() }))["zoomed"],
            json!(true)
        );
        assert_eq!(
            ok_result(&d, "pane.zoom", json!({ "pane_id": target }))["zoomed"],
            json!(false)
        );
    }

    #[test]
    fn an_unknown_pane_ref_is_not_found() {
        let (d, _) = harness();
        let response = call(&d, "pane.focus", json!({ "pane_id": "pane:999" }));
        assert_eq!(response["ok"], json!(false));
        assert_eq!(response["error"]["code"], json!("not_found"));
    }

    #[test]
    fn window_focus_moves_between_windows() {
        let (d, app) = harness();
        {
            let mut guard = app.lock().unwrap();
            let window = crate::model::Window::new();
            let id = window.id;
            guard.windows.push(window);
            guard.handles.ensure_ref(HandleKind::Window, id);
        }
        assert_eq!(
            ok_result(&d, "window.list", json!({}))["windows"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        ok_result(&d, "window.focus", json!({ "window_id": "window:2" }));
        assert_eq!(
            ok_result(&d, "window.current", json!({}))["window_ref"],
            json!("window:2")
        );
    }
}
