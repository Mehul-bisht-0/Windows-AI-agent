//! The `notification.*` v2 family and the 6 `notificationV1Commands`.
//!
//! Both protocols write into the **same** [`cmux_notify::Store`], which is the sprint's headline
//! artifact: "one notification store fed by all four sources". The exit check turns on exactly that —
//! trace #1 (`cmux notify`) and trace #2 (`printf '\033]9;hello\a'`) must reach the same place.

use crate::handlers::{identity, SharedApp};
use crate::model::App;
use cmux_control_wire::{CallResult, ControlRequest, HandleKind, Json};
use cmux_notify::{Notification, Origin, Rejection, Source};
use serde_json::json;
use uuid::Uuid;

fn string_param<'a>(request: &'a ControlRequest, name: &str) -> Option<&'a str> {
    request.params.get(name).and_then(Json::as_str)
}

/// Turn a rejection into the wire error a caller can act on.
///
/// Each gets its own code rather than a generic failure: a script that sent a JSON body needs to know
/// that, and a user whose workspace is muted needs to know *that* instead of thinking cmux is broken.
fn rejection_error(rejection: Rejection) -> CallResult {
    match rejection {
        Rejection::MachinePayload => CallResult::err(
            "invalid_params",
            "The title or body looks like machine output, not a message for a person",
        ),
        Rejection::Muted => CallResult::err(
            "unsupported",
            "Notifications are muted for this workspace",
        ),
        Rejection::ForeignWorkspace => CallResult::err(
            "unauthorized",
            "A relay may only notify the workspace that owns it",
        ),
    }
}

/// Register the notification families.
pub fn register(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    register_create(dispatcher, app);
    register_read(dispatcher, app);
    register_activate(dispatcher, app);
    register_osc(dispatcher, app);
    register_mute(dispatcher, app);
    register_lifecycle(dispatcher, app);
}

fn register_create(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    // The four create verbs differ only in how they resolve a target, so they share one body.
    for method in [
        "notification.create",
        "notification.create_for_caller",
        "notification.create_for_surface",
        "notification.create_for_target",
    ] {
        let shared = app.clone();
        dispatcher.register(method, move |request| {
            let Some(title) = string_param(request, "title") else {
                return CallResult::err("invalid_params", "Missing required parameter 'title'");
            };
            let body = string_param(request, "body").unwrap_or_default().to_owned();
            let title = title.to_owned();
            let subtitle = string_param(request, "subtitle").unwrap_or_default().to_owned();

            let mut app = shared.lock().expect("app lock");
            let surface = string_param(request, "surface_id").and_then(|v| app.resolve(v));
            let workspace = match string_param(request, "workspace_id").and_then(|v| app.resolve(v)) {
                Some(id) => id,
                None => match surface.and_then(|s| app.locate_surface(s).map(|(ws, _)| ws.id)) {
                    Some(id) => id,
                    None => match app.window().and_then(|w| w.current()).map(|ws| ws.id) {
                        Some(id) => id,
                        None => return CallResult::err("not_found", "No workspace"),
                    },
                },
            };

            let notification = Notification {
                workspace,
                surface,
                title,
                body,
                subtitle,
                // Over the socket this is the CLI path. OSC arrives through the pane's tee, and a
                // hook through `agent.hook.enqueue`; keeping the source distinct is what lets the
                // exit check prove all four land in one store.
                source: Source::Cli,
                origin: Origin::Local,
                agent_attention: request
                    .params
                    .get("agent_attention")
                    .and_then(Json::as_bool)
                    .unwrap_or(false),
            };
            match app.notifications.submit(notification) {
                Ok(id) => {
                    let unread = app.notifications.unread_count();
                    let shown = present(&app, id);
                    CallResult::Ok(json!({
                        // `cmux notify` returns ids so a script can clear what it created.
                        "notification_id": id.to_string(),
                        "unread_count": unread,
                        // Whether the OS banner call succeeded. Never fatal: a rejected banner is a
                        // cosmetic loss, and the notification is already unread in the store.
                        "banner_shown": shown,
                    }))
                }
                Err(rejection) => rejection_error(rejection),
            }
        });
    }
}

/// Hand a just-submitted notification to the presenter.
///
/// Returns whether the OS accepted it. A failure is deliberately not propagated as a `CallResult`
/// error: ADR 0008 records that the very first send on an unpackaged AUMID can fail with
/// `ERROR_NOT_FOUND` until Windows creates the per-app notification profile, and the mitigation is to
/// send anyway rather than gate on `ToastNotifier::Setting`. Failing the whole `notification.create`
/// over that would make the first notification of every fresh install an error.
fn present(app: &App, id: Uuid) -> bool {
    let Some(entry) = app.notifications.get(id) else {
        return false;
    };
    let notification = &entry.notification;
    // Surface-scoped notifications carry the surface; workspace-scoped ones carry the workspace as a
    // claimed tab. Which one is recorded decides what a click can aim at — see `cmux_toast::resolve`.
    let activation = match notification.surface {
        Some(surface) => cmux_toast::Activation::for_surface(id, surface),
        None => cmux_toast::Activation::for_tab(id, notification.workspace),
    };
    let banner = cmux_toast::Banner {
        title: notification.title.clone(),
        // The subtitle is folded into the body because a Windows toast has two text slots to macOS's
        // three. Dropping it instead would lose the agent name on an attention notification.
        body: if notification.subtitle.is_empty() {
            notification.body.clone()
        } else {
            format!("{}
{}", notification.subtitle, notification.body)
        },
        activation,
    };
    use cmux_toast::Presenter as _;
    let recorded = app.banners.present(&banner).is_ok();
    match &app.desktop {
        Some(desktop) => desktop.present(&banner).is_ok(),
        None => recorded,
    }
}

/// `notification.activate` — what a banner click does, driven over the socket.
///
/// This verb exists because of a limit ADR 0008 states plainly: synthesizing a real user click on a
/// real Windows toast **cannot be done headlessly**. So the resolver is exposed directly, and the
/// exit check asserts on it. That is a weaker claim than "a real click works" and is recorded as
/// such — but it is the part that can actually be wrong, because it is the part that has to follow a
/// surface across a workspace move.
fn register_activate(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    let shared = app.clone();
    dispatcher.register("notification.activate", move |request| {
        // Either form: the raw launch string Windows would hand back, or a plain notification id.
        let claim = match string_param(request, "activation") {
            Some(raw) => match cmux_toast::Activation::decode(raw) {
                Some(claim) => claim,
                None => {
                    return CallResult::err("invalid_params", "Malformed 'activation' string")
                }
            },
            None => {
                let Some(raw) = string_param(request, "notification_id") else {
                    return CallResult::err(
                        "invalid_params",
                        "Missing required parameter 'activation' or 'notification_id'",
                    );
                };
                let Ok(id) = Uuid::parse_str(raw) else {
                    return CallResult::err("invalid_params", "Malformed 'notification_id'");
                };
                // No surface claimed: `resolve` will take the one the store recorded, which is the
                // authoritative answer anyway.
                cmux_toast::Activation { notification: id, surface: None, tab: None }
            }
        };

        let mut app = shared.lock().expect("app lock");
        open_resolved(&mut app, &claim)
    });
}

/// `notification.ingest_osc` — the OSC 9 / OSC 777 ingress, as a socket method.
///
/// **A Windows substitution, not a contract method.** On macOS the escape sequence is handled
/// in-process: libghostty hands `GhosttyDesktopNotificationIngress.swift` a request straight from the
/// VT parser, so no socket method exists or is needed. `cmux-controld` is headless and owns no panes,
/// so the pane host has to hand the parsed notification across. Recorded in PARITY alongside
/// `sidebar.get`, which is substituted for the same reason.
///
/// This is why the exit check can be genuinely end-to-end: it spawns a real child that writes real
/// escape bytes, lets `cmux-pane` parse them with libghostty-vt, then posts the result here. The VT
/// parse and the store are both under test, with only the in-process function call substituted.
fn register_osc(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    let shared = app.clone();
    dispatcher.register("notification.ingest_osc", move |request| {
        // ⚠️ `title` is **optional here and required on `notification.create`**, and the asymmetry is
        // faithful: `cmux_vt::Notification::title` is an `Option` because **OSC 9 carries only a
        // body**. A titleless sequence is the normal case, not a malformed one, and the macOS app
        // substitutes the surface's own title rather than dropping the notification.
        let title = string_param(request, "title").map(str::to_owned);
        let body = string_param(request, "body").unwrap_or_default().to_owned();

        let mut app = shared.lock().expect("app lock");
        // An escape sequence is written *by* a surface, so the surface is the authoritative target —
        // unlike `notification.create`, where the caller may address any workspace. A sequence
        // arriving with no resolvable surface falls back to the selected workspace rather than being
        // dropped: losing a notification is worse than aiming it coarsely.
        let surface = string_param(request, "surface_id").and_then(|v| app.resolve(v));
        let workspace = match surface.and_then(|s| app.locate_surface(s).map(|(ws, _)| ws.id)) {
            Some(id) => id,
            None => match app.window().and_then(|w| w.current()).map(|ws| ws.id) {
                Some(id) => id,
                None => return CallResult::err("not_found", "No workspace"),
            },
        };

        let title = title.unwrap_or_else(|| {
            // Surface title first, then the workspace name, then a constant. Never empty: an empty
            // title renders as a blank banner, and the ring row would have nothing to show.
            surface
                .and_then(|s| app.locate_surface(s).map(|(_, surface)| surface.title.clone()))
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "cmux".to_owned())
        });

        let notification = Notification {
            workspace,
            surface,
            title,
            body,
            subtitle: String::new(),
            source: Source::Osc,
            origin: Origin::Local,
            // An escape sequence cannot claim an agent needs attention. Only the hook family can,
            // because only it is authenticated — otherwise any program writing to a pane could make
            // cmux claim an agent is blocked.
            agent_attention: false,
        };
        match app.notifications.submit(notification) {
            Ok(id) => {
                let unread = app.notifications.unread_count();
                let shown = present(&app, id);
                CallResult::Ok(json!({
                    "notification_id": id.to_string(),
                    "unread_count": unread,
                    "banner_shown": shown,
                }))
            }
            Err(rejection) => rejection_error(rejection),
        }
    });
}

/// `notification.mute` — read or set a workspace's mute state.
///
/// **A Windows substitution.** On macOS mute is a menu item and a per-workspace toggle in the UI, with
/// no socket method; `cmux-controld` is headless, so without this the state is unreachable from
/// outside the process and the exit check cannot prove that muting actually suppresses delivery.
///
/// Mute is checked against the **delivery** workspace, not the claimed one — `Store::submit` resolves
/// a moved surface to its current owner before testing the mute. So muting a workspace silences the
/// surfaces that live there *now*, which is what a user toggling it means.
fn register_mute(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    let shared = app.clone();
    dispatcher.register("notification.mute", move |request| {
        let mut app = shared.lock().expect("app lock");
        let workspace = match string_param(request, "workspace_id") {
            Some(value) => match app.resolve(value) {
                Some(id) => id,
                None => {
                    return CallResult::err(
                        "not_found",
                        format!("No such workspace: {value}"),
                    )
                }
            },
            None => match app.window().and_then(|w| w.current()).map(|ws| ws.id) {
                Some(id) => id,
                None => return CallResult::err("not_found", "No workspace"),
            },
        };
        // Omitting `muted` reads rather than writes, so a sidebar can render the toggle without
        // having to flip it first.
        if let Some(muted) = request.params.get("muted").and_then(Json::as_bool) {
            app.notifications.mute_mut().set(workspace, muted);
        }
        let (ws_id, ws_ref) = identity(&app, HandleKind::Workspace, workspace);
        CallResult::Ok(json!({
            "workspace_id": ws_id,
            "workspace_ref": ws_ref,
            "muted": app.notifications.mute_mut().is_muted(workspace),
        }))
    });
}

/// `notification.dismiss`, `notification.open` and `notification.reconcile`.
fn register_lifecycle(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    let shared = app.clone();
    dispatcher.register("notification.dismiss", move |request| {
        let Some(raw) = string_param(request, "notification_id") else {
            return CallResult::err("invalid_params", "Missing required parameter 'notification_id'");
        };
        let Ok(id) = Uuid::parse_str(raw) else {
            return CallResult::err("invalid_params", "Malformed 'notification_id'");
        };
        let mut app = shared.lock().expect("app lock");
        let dismissed = app.notifications.dismiss(id);
        CallResult::Ok(json!({
            "dismissed": dismissed,
            "unread_count": app.notifications.unread_count(),
        }))
    });

    let shared = app.clone();
    dispatcher.register("notification.open", move |request| {
        // The contract's click verb. `notification.activate` is the Windows-side substitution that
        // additionally accepts the raw launch string Windows hands back through the COM activator;
        // both run the same resolver, so a click and a scripted open cannot diverge.
        let Some(raw) = string_param(request, "notification_id") else {
            return CallResult::err("invalid_params", "Missing required parameter 'notification_id'");
        };
        let Ok(id) = Uuid::parse_str(raw) else {
            return CallResult::err("invalid_params", "Malformed 'notification_id'");
        };
        let mut app = shared.lock().expect("app lock");
        open_resolved(&mut app, &cmux_toast::Activation { notification: id, surface: None, tab: None })
    });

    let shared = app.clone();
    dispatcher.register("notification.reconcile", move |_request| {
        let mut app = shared.lock().expect("app lock");
        // Snapshot the live surfaces first: `reconcile` takes `&mut self`, so it cannot borrow the
        // topology while it runs.
        let live: std::collections::BTreeSet<Uuid> = app
            .windows
            .iter()
            .flat_map(|window| window.workspaces.iter())
            .flat_map(|workspace| workspace.surfaces.keys().copied())
            .collect();
        let (rebound, forgotten) = app.notifications.reconcile(|surface| live.contains(&surface));
        CallResult::Ok(json!({
            "rebound": rebound,
            "forgotten_surfaces": forgotten,
            "unread_count": app.notifications.unread_count(),
        }))
    });
}

/// Resolve a claim and report where a click should land, marking it read.
///
/// Shared by `notification.open` and `notification.activate` so the contract verb and the Windows
/// substitution cannot drift apart.
fn open_resolved(app: &mut App, claim: &cmux_toast::Activation) -> CallResult {
    match cmux_toast::resolve(&app.notifications, claim) {
        cmux_toast::Resolution::Unknown => CallResult::Ok(json!({
            // Not an error. A banner that outlived its notification is ordinary — it sat in Action
            // Center while the user cleared the panel. Clicking it does nothing.
            "focused": false,
            "reason": "unknown_notification",
        })),
        cmux_toast::Resolution::Surface { workspace, surface } => {
            app.notifications.mark_read(claim.notification);
            CallResult::Ok(json!({
                "focused": true,
                "workspace_id": workspace.to_string(),
                "surface_id": surface.to_string(),
                "unread_count": app.notifications.unread_count(),
            }))
        }
        cmux_toast::Resolution::Workspace { workspace } => {
            app.notifications.mark_read(claim.notification);
            CallResult::Ok(json!({
                "focused": true,
                "workspace_id": workspace.to_string(),
                "surface_id": Json::Null,
                "unread_count": app.notifications.unread_count(),
            }))
        }
    }
}

fn register_read(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    let shared = app.clone();
    dispatcher.register("notification.list", move |request| {
        let app = shared.lock().expect("app lock");
        let only_unread = request
            .params
            .get("unread")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        let items: Vec<Json> = app
            .notifications
            .entries()
            .iter()
            .filter(|e| !only_unread || !e.read)
            .map(|entry| {
                let (ws_id, ws_ref) = {
                    let workspace = app.notifications.delivery_workspace(&entry.notification);
                    (
                        json!(workspace.to_string()),
                        app.handles
                            .existing_ref(HandleKind::Workspace, workspace)
                            .map_or(Json::Null, |r| json!(r)),
                    )
                };
                json!({
                    "notification_id": entry.id.to_string(),
                    "title": entry.notification.title,
                    "body": entry.notification.body,
                    "subtitle": entry.notification.subtitle,
                    "source": entry.notification.source.as_str(),
                    "origin": {
                        "kind": entry.notification.origin.kind(),
                        "value": entry.notification.origin.wire_value(),
                    },
                    "workspace_id": ws_id,
                    "workspace_ref": ws_ref,
                    "surface_id": entry
                        .notification
                        .surface
                        .map_or(Json::Null, |s| json!(s.to_string())),
                    "surface_ref": entry
                        .notification
                        .surface
                        .and_then(|s| app.handles.existing_ref(HandleKind::Surface, s))
                        .map_or(Json::Null, |r| json!(r)),
                    "read": entry.read,
                    "agent_attention": entry.notification.agent_attention,
                    "sequence": entry.sequence,
                })
            })
            .collect();
        CallResult::Ok(json!({
            "notifications": items,
            "unread_count": app.notifications.unread_count(),
        }))
    });

    let shared = app.clone();
    dispatcher.register("notification.mark_read", move |request| {
        let mut app = shared.lock().expect("app lock");
        // With no id, mark the whole surface read — which is what focusing a pane does.
        match string_param(request, "notification_id").and_then(|v| Uuid::parse_str(v).ok()) {
            Some(id) => {
                let changed = app.notifications.mark_read(id);
                CallResult::Ok(json!({ "changed": changed, "unread_count": app.notifications.unread_count() }))
            }
            None => match string_param(request, "surface_id").and_then(|v| app.resolve(v)) {
                Some(surface) => {
                    let count = app.notifications.mark_surface_read(surface);
                    CallResult::Ok(json!({ "marked": count, "unread_count": app.notifications.unread_count() }))
                }
                None => CallResult::err(
                    "invalid_params",
                    "Supply either 'notification_id' or 'surface_id'",
                ),
            },
        }
    });

    let shared = app.clone();
    dispatcher.register("notification.clear", move |request| {
        let mut app = shared.lock().expect("app lock");
        let cleared = match string_param(request, "workspace_id").and_then(|v| app.resolve(v)) {
            Some(workspace) => app.notifications.clear_workspace(workspace),
            None => app.notifications.clear_all(),
        };
        CallResult::Ok(json!({ "cleared": cleared, "unread_count": app.notifications.unread_count() }))
    });

    let shared = app.clone();
    dispatcher.register("notification.jump_to_unread", move |request| {
        let mut app = shared.lock().expect("app lock");
        // `after` lets repeated presses cycle rather than returning the same entry forever.
        let after = request.params.get("after").and_then(Json::as_u64);
        let found = match after {
            Some(sequence) => app.notifications.next_unread_after(sequence).cloned(),
            None => app.notifications.oldest_unread().cloned(),
        };
        let Some(entry) = found else {
            return CallResult::Ok(json!({ "found": false, "unread_count": 0 }));
        };
        // Jumping marks it read: the user has now seen it, and leaving it unread would make the next
        // press return the same entry.
        app.notifications.mark_read(entry.id);
        let workspace = app.notifications.delivery_workspace(&entry.notification);
        CallResult::Ok(json!({
            "found": true,
            "notification_id": entry.id.to_string(),
            "sequence": entry.sequence,
            "workspace_id": workspace.to_string(),
            "workspace_ref": app
                .handles
                .existing_ref(HandleKind::Workspace, workspace)
                .map_or(Json::Null, |r| json!(r)),
            "surface_id": entry
                .notification
                .surface
                .map_or(Json::Null, |s| json!(s.to_string())),
            "unread_count": app.notifications.unread_count(),
        }))
    });
}

/// Handle the 6 v1 notification commands.
///
/// Returns `None` when the command is not one of them, so the caller falls through to the sidebar
/// family rather than reporting a spurious error.
pub fn handle_v1(
    request: &cmux_control_v1::V1Request,
    app: &mut crate::model::App,
) -> Option<cmux_control_v1::V1Response> {
    use cmux_control_v1::V1Response;

    let workspace = app.window().and_then(|w| w.current()).map(|ws| ws.id)?;
    match request.command.as_str() {
        "notify" | "notify_surface" | "notify_target" | "notify_target_async" => {
            let Some(title) = request.first().map(str::to_owned) else {
                return Some(V1Response::Error("Missing title".to_owned()));
            };
            let body = request.positional.get(1).cloned().unwrap_or_default();
            // `--panel` addresses one surface; v1 spells it that way and `--surface` is the alias.
            let surface = request
                .option("panel")
                .or_else(|| request.option("surface"))
                .and_then(|v| app.resolve(v));
            let notification = Notification {
                workspace,
                surface,
                title,
                body,
                subtitle: String::new(),
                source: Source::Cli,
                origin: Origin::Local,
                agent_attention: false,
            };
            match app.notifications.submit(notification) {
                // v1 returns the id as the payload so a shell hook can clear it.
                Ok(id) => Some(V1Response::Ok(Some(id.to_string()))),
                Err(Rejection::MachinePayload) => {
                    Some(V1Response::Error("Notification text looks like machine output".to_owned()))
                }
                Err(Rejection::Muted) => {
                    Some(V1Response::Error("Notifications are muted".to_owned()))
                }
                Err(Rejection::ForeignWorkspace) => {
                    Some(V1Response::Error("Not permitted for this workspace".to_owned()))
                }
            }
        }
        "list_notifications" => {
            let lines: Vec<String> = app
                .notifications
                .entries()
                .iter()
                .map(|e| {
                    format!(
                        "{} {} {}",
                        if e.read { "read" } else { "unread" },
                        e.id,
                        e.notification.title
                    )
                })
                .collect();
            Some(V1Response::Ok(Some(lines.join("\n"))))
        }
        "clear_notifications" => {
            let cleared = app.notifications.clear_all();
            Some(V1Response::Ok(Some(cleared.to_string())))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::App;
    use cmux_control_auth::{AccessMode, Peer};
    use cmux_control_server::{Dispatcher, RateLimiter};
    use std::sync::{Arc, Mutex};

    fn harness() -> (Dispatcher, SharedApp) {
        let app: SharedApp = Arc::new(Mutex::new(App::new()));
        let mut dispatcher = Dispatcher::new().with_access_mode(AccessMode::AllowAll);
        crate::handlers::register_all(&mut dispatcher, &app);
        (dispatcher, app)
    }

    fn call(dispatcher: &Dispatcher, method: &str, params: Json) -> Json {
        let line =
            serde_json::to_string(&json!({ "id": "t", "method": method, "params": params })).unwrap();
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

    fn ok(dispatcher: &Dispatcher, method: &str, params: Json) -> Json {
        let response = call(dispatcher, method, params);
        assert_eq!(response["ok"], json!(true), "{method}: {response}");
        response["result"].clone()
    }

    #[test]
    fn creating_a_notification_returns_an_id_and_the_unread_count() {
        let (d, _) = harness();
        let result = ok(&d, "notification.create", json!({ "title": "Build done" }));
        assert!(result["notification_id"].as_str().is_some());
        assert_eq!(result["unread_count"], json!(1));
    }

    #[test]
    fn all_four_create_verbs_write_into_the_same_store() {
        // The sprint's headline artifact. Four separate stores would mean the ring, the badge and the
        // panel disagreed about what is unread.
        let (d, _) = harness();
        for method in [
            "notification.create",
            "notification.create_for_caller",
            "notification.create_for_surface",
            "notification.create_for_target",
        ] {
            ok(&d, method, json!({ "title": "t" }));
        }
        assert_eq!(ok(&d, "notification.list", json!({}))["unread_count"], json!(4));
    }

    #[test]
    fn a_machine_payload_is_refused_with_a_reason_a_script_can_act_on() {
        // A generic failure would leave a build tool retrying forever.
        let (d, _) = harness();
        let response = call(
            &d,
            "notification.create",
            json!({ "title": "ok", "body": r#"{"event":"x""# }),
        );
        assert_eq!(response["ok"], json!(false));
        assert_eq!(response["error"]["code"], json!("invalid_params"));
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("machine output"));
    }

    #[test]
    fn a_missing_title_is_refused() {
        let (d, _) = harness();
        let response = call(&d, "notification.create", json!({ "body": "b" }));
        assert_eq!(response["error"]["code"], json!("invalid_params"));
    }

    #[test]
    fn listing_reports_the_source_and_origin_of_each_entry() {
        // The exit check asserts that a CLI notification and an OSC one reach the same store, which
        // is only checkable if the entry remembers which it was.
        let (d, _) = harness();
        ok(&d, "notification.create", json!({ "title": "t" }));
        let listed = ok(&d, "notification.list", json!({}));
        let first = &listed["notifications"][0];
        assert_eq!(first["source"], json!("cli"));
        assert_eq!(first["origin"]["kind"], json!("local"));
        assert_eq!(first["origin"]["value"], json!("local"));
        assert_eq!(first["read"], json!(false));
    }

    #[test]
    fn unread_filtering_works() {
        let (d, _) = harness();
        let id = ok(&d, "notification.create", json!({ "title": "a" }))["notification_id"]
            .as_str()
            .unwrap()
            .to_owned();
        ok(&d, "notification.create", json!({ "title": "b" }));
        ok(&d, "notification.mark_read", json!({ "notification_id": id }));
        let unread = ok(&d, "notification.list", json!({ "unread": true }));
        assert_eq!(unread["notifications"].as_array().unwrap().len(), 1);
        assert_eq!(unread["unread_count"], json!(1));
    }

    #[test]
    fn mark_read_needs_an_id_or_a_surface() {
        let (d, _) = harness();
        let response = call(&d, "notification.mark_read", json!({}));
        assert_eq!(response["error"]["code"], json!("invalid_params"));
    }

    #[test]
    fn jump_to_unread_returns_the_oldest_then_cycles() {
        // Repeated presses must work through the backlog rather than returning the same entry.
        let (d, _) = harness();
        for title in ["a", "b", "c"] {
            ok(&d, "notification.create", json!({ "title": title }));
        }
        let first = ok(&d, "notification.jump_to_unread", json!({}));
        assert_eq!(first["found"], json!(true));
        assert_eq!(first["unread_count"], json!(2), "jumping marks it read");

        let second = ok(
            &d,
            "notification.jump_to_unread",
            json!({ "after": first["sequence"] }),
        );
        assert_eq!(second["found"], json!(true));
        assert_ne!(second["notification_id"], first["notification_id"]);
    }

    #[test]
    fn jump_to_unread_reports_not_found_on_an_empty_store() {
        // Rather than erroring: "nothing unread" is a normal state, not a failure.
        let (d, _) = harness();
        let result = ok(&d, "notification.jump_to_unread", json!({}));
        assert_eq!(result["found"], json!(false));
    }

    #[test]
    fn clearing_removes_entries_and_reports_how_many() {
        let (d, _) = harness();
        ok(&d, "notification.create", json!({ "title": "a" }));
        ok(&d, "notification.create", json!({ "title": "b" }));
        let cleared = ok(&d, "notification.clear", json!({}));
        assert_eq!(cleared["cleared"], json!(2));
        assert_eq!(cleared["unread_count"], json!(0));
    }

    #[test]
    fn v1_notify_reaches_the_same_store_as_the_v2_create() {
        // Trace #1 goes through v1 from a shell hook; the panel reads v2. One store or the badge lies.
        let (d, _) = harness();
        ok(&d, "notification.create", json!({ "title": "from v2" }));

        let peer = Peer {
            process_id: Some(1),
            has_same_user: Some(true),
        };
        let mut limiter = RateLimiter::new(Default::default(), 0);
        let reply = d
            .handle_line(
                "notify \"from v1\" \"body\"",
                &peer,
                &mut limiter,
                0,
                |_| true,
                |_| true,
            )
            .expect("a reply");
        assert!(reply.starts_with("OK "), "v1 returns the id: {reply}");

        let listed = ok(&d, "notification.list", json!({}));
        assert_eq!(listed["unread_count"], json!(2));
        let titles: Vec<String> = listed["notifications"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["title"].as_str().unwrap_or_default().to_owned())
            .collect();
        assert!(titles.contains(&"from v2".to_owned()));
        assert!(titles.contains(&"from v1".to_owned()));
    }

    #[test]
    fn v1_list_and_clear_see_what_v2_created() {
        let (d, _) = harness();
        ok(&d, "notification.create", json!({ "title": "visible to v1" }));
        let peer = Peer {
            process_id: Some(1),
            has_same_user: Some(true),
        };
        let mut limiter = RateLimiter::new(Default::default(), 0);
        let listed = d
            .handle_line("list_notifications", &peer, &mut limiter, 0, |_| true, |_| true)
            .expect("a reply");
        assert!(listed.contains("visible to v1"), "{listed}");

        let cleared = d
            .handle_line("clear_notifications", &peer, &mut limiter, 0, |_| true, |_| true)
            .expect("a reply");
        assert_eq!(cleared.trim(), "OK 1");
        assert_eq!(ok(&d, "notification.list", json!({}))["unread_count"], json!(0));
    }

    #[test]
    fn v1_notify_refuses_a_machine_payload_in_the_text_form() {
        let (d, _) = harness();
        let peer = Peer {
            process_id: Some(1),
            has_same_user: Some(true),
        };
        let mut limiter = RateLimiter::new(Default::default(), 0);
        let reply = d
            .handle_line(
                "notify \"ok\" \"{\\\"a\\\":1\"",
                &peer,
                &mut limiter,
                0,
                |_| true,
                |_| true,
            )
            .expect("a reply");
        assert!(reply.starts_with("ERROR:"), "{reply}");
    }

    #[test]
    fn creating_a_notification_presents_a_banner() {
        let (d, app) = harness();
        ok(&d, "notification.create", json!({ "title": "Build done", "body": "4 tests" }));
        let shown = app.lock().unwrap().banners.shown();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].title, "Build done");
        assert_eq!(shown[0].body, "4 tests");
    }

    #[test]
    fn a_subtitle_is_folded_into_the_banner_body() {
        // A Windows toast has two text slots where macOS has three. Dropping the subtitle would lose
        // the agent name on an attention notification, so it is prefixed rather than discarded.
        let (d, app) = harness();
        ok(
            &d,
            "notification.create",
            json!({ "title": "Needs you", "subtitle": "claude", "body": "approve?" }),
        );
        assert_eq!(app.lock().unwrap().banners.shown()[0].body, "claude\napprove?");
    }

    #[test]
    fn a_muted_notification_presents_no_banner() {
        let (d, app) = harness();
        let workspace = app.lock().unwrap().window().unwrap().current().unwrap().id;
        app.lock().unwrap().notifications.mute_mut().set(workspace, true);
        let response = call(&d, "notification.create", json!({ "title": "quiet" }));
        assert_eq!(response["ok"], json!(false), "muted: {response}");
        assert!(
            app.lock().unwrap().banners.shown().is_empty(),
            "a muted workspace must not reach the screen either"
        );
    }

    #[test]
    fn activating_a_notification_marks_it_read_and_names_its_workspace() {
        let (d, app) = harness();
        let id = ok(&d, "notification.create", json!({ "title": "done" }))["notification_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(app.lock().unwrap().notifications.unread_count(), 1);
        let result = ok(&d, "notification.activate", json!({ "notification_id": id }));
        assert_eq!(result["focused"], json!(true));
        assert!(result["workspace_id"].as_str().is_some());
        assert_eq!(result["unread_count"], json!(0));
    }

    #[test]
    fn activating_accepts_the_launch_string_a_banner_carries() {
        // This is the form Windows hands back through the COM activator, so it must parse.
        let (d, app) = harness();
        ok(&d, "notification.create", json!({ "title": "done" }));
        let activation = app.lock().unwrap().banners.shown()[0].activation.encode();
        let result = ok(&d, "notification.activate", json!({ "activation": activation }));
        assert_eq!(result["focused"], json!(true));
    }

    #[test]
    fn activating_a_cleared_notification_focuses_nothing() {
        // A banner can outlive its notification by sitting in Action Center. Clicking it must not
        // yank focus to an arbitrary pane.
        let (d, _) = harness();
        let id = ok(&d, "notification.create", json!({ "title": "done" }))["notification_id"]
            .as_str()
            .unwrap()
            .to_owned();
        ok(&d, "notification.clear", json!({}));
        let result = ok(&d, "notification.activate", json!({ "notification_id": id }));
        assert_eq!(result["focused"], json!(false));
        assert_eq!(result["reason"], json!("unknown_notification"));
    }

    #[test]
    fn activating_without_a_target_is_invalid_params() {
        let (d, _) = harness();
        let response = call(&d, "notification.activate", json!({}));
        assert_eq!(response["ok"], json!(false));
        assert_eq!(response["error"]["code"], json!("invalid_params"));
    }

    #[test]
    fn activating_a_malformed_launch_string_is_invalid_params() {
        let (d, _) = harness();
        let response = call(&d, "notification.activate", json!({ "activation": "notification" }));
        assert_eq!(response["ok"], json!(false));
        assert_eq!(response["error"]["code"], json!("invalid_params"));
    }


    #[test]
    fn dismissing_removes_a_notification_from_the_panel() {
        let (d, _) = harness();
        let id = ok(&d, "notification.create", json!({ "title": "done" }))["notification_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let result = ok(&d, "notification.dismiss", json!({ "notification_id": id }));
        assert_eq!(result["dismissed"], json!(true));
        assert_eq!(result["unread_count"], json!(0));
        assert_eq!(
            ok(&d, "notification.list", json!({}))["notifications"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
    }

    #[test]
    fn open_and_activate_resolve_identically() {
        // The contract verb and the Windows substitution share one resolver; this is the guard that
        // they cannot drift apart.
        let (d, app) = harness();
        let first = ok(&d, "notification.create", json!({ "title": "one" }))["notification_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let opened = ok(&d, "notification.open", json!({ "notification_id": first }));

        let second = ok(&d, "notification.create", json!({ "title": "two" }))["notification_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let _ = app;
        let activated = ok(&d, "notification.activate", json!({ "notification_id": second }));

        assert_eq!(opened["focused"], activated["focused"]);
        assert_eq!(opened["workspace_id"], activated["workspace_id"]);
        assert_eq!(opened["surface_id"], activated["surface_id"]);
    }

    #[test]
    fn opening_an_unknown_notification_focuses_nothing() {
        let (d, _) = harness();
        let result = ok(
            &d,
            "notification.open",
            json!({ "notification_id": Uuid::new_v4().to_string() }),
        );
        assert_eq!(result["focused"], json!(false));
    }

    #[test]
    fn reconcile_leaves_live_surfaces_alone() {
        let (d, app) = harness();
        let surface = app.lock().unwrap().window().unwrap().current().unwrap()
            .surfaces.keys().copied().next();
        let params = match surface {
            Some(id) => json!({ "surface_id": id.to_string() }),
            None => json!({}),
        };
        ok(&d, "notification.create", {
            let mut p = params.as_object().unwrap().clone();
            p.insert("title".into(), json!("done"));
            Json::Object(p)
        });
        let result = ok(&d, "notification.reconcile", json!({}));
        assert_eq!(result["rebound"], json!(0), "{result}");
    }

    #[test]
    fn reconcile_rebinds_a_notification_whose_surface_is_gone() {
        let (d, app) = harness();
        // A surface id the topology has never heard of stands in for a closed pane.
        let ghost = Uuid::new_v4();
        {
            let mut app = app.lock().unwrap();
            let workspace = app.window().unwrap().current().unwrap().id;
            app.notifications.set_surface_owner(ghost, workspace);
            let mut notification = cmux_notify::Notification::local(workspace, "build", "failed");
            notification.surface = Some(ghost);
            app.notifications.submit(notification).expect("accepted");
        }
        let result = ok(&d, "notification.reconcile", json!({}));
        assert_eq!(result["rebound"], json!(1), "{result}");
        // The row survives: closing a pane must not delete the notification about it.
        assert_eq!(result["unread_count"], json!(1), "{result}");
    }

}
