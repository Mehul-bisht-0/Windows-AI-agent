//! The `feed.*` family and the 4 `notification.feed.*` methods.
//!
//! The Feed is the **fourth** notification ingress source, which is what makes it sprint 5's business
//! rather than purely sprint 6's: `feed.push` lands an agent work item *and*, when that item is
//! actionable, raises a notification so the ring lights. One call, both stores.
//!
//! What is deliberately **not** here: the blocking-reply machinery. `FeedWaiterRegistry.swift`
//! coordinates several retrying hooks onto one reply, with supersede/invalidate rules keyed on an
//! agent session. That needs the hook wrappers, so it lands with sprint 6. The three `*.reply` verbs
//! below record the user's decision on the card and report it; actually releasing the waiting hook
//! is the piece sprint 6 adds, and each reply says so in `agent_released`.

use crate::handlers::{identity, SharedApp};
use cmux_control_wire::{CallResult, ControlRequest, HandleKind, Json};
use cmux_feed::item::{Decision, ExitPlanMode, Item, Kind, PermissionMode, Source};
use cmux_feed::store::{Filter, PushRejection};
use serde_json::json;
use uuid::Uuid;

fn string_param<'a>(request: &'a ControlRequest, name: &str) -> Option<&'a str> {
    request.params.get(name).and_then(Json::as_str)
}

/// Wall-clock milliseconds.
///
/// The Feed stamps `resolved` and `expired` transitions so the panel can show "2 minutes ago", and so
/// a restart can tell a fresh card from stale history.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// Render one item.
fn item_json(item: &Item) -> Json {
    json!({
        "item_id": item.id.to_string(),
        "workstream_id": item.workstream_id,
        "source": item.source.map_or(Json::Null, |s| json!(s.as_str())),
        "source_id": item.source_id.clone().map_or(Json::Null, |s| json!(s)),
        "producer": item.producer_name(),
        "kind": item.kind.as_str(),
        "actionable": item.kind.is_actionable(),
        "status": item.status.as_str(),
        "awaiting_user": item.is_awaiting_user(),
        "created_at_ms": item.created_at_ms,
        "updated_at_ms": item.updated_at_ms,
        "cwd": item.cwd.clone().map_or(Json::Null, |c| json!(c)),
        "title": item.title.clone().map_or(Json::Null, |t| json!(t)),
        "payload": item.payload,
        "agent_pid": item.agent_pid.map_or(Json::Null, |p| json!(p)),
    })
}

/// Resolve a Feed workstream to the surface its agent actually runs on.
///
/// Reads the hook-session stores under `~/.cmuxterm/`. Returns `None` when no store names this
/// workstream — including the ordinary case where no agent hooks have ever run, which is why the
/// caller falls back to the selected workspace and reports `resolved_agent_surface: false`.
///
/// `home` is `App::home`, so a test can point at a temp tree without mutating process-wide state.
fn resolve_workstream(home: Option<&std::path::Path>, workstream_id: &str) -> Option<cmux_feed::Target> {
    let stores = cmux_agent::sessions::load_all(home?);
    if stores.is_empty() {
        return None;
    }
    // Reshape the per-agent stores into the (agent, session) -> target map the resolver wants. Only
    // sessions that name both a workspace and a surface can be jumped to.
    let mut sessions: std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, cmux_feed::Target>,
    > = std::collections::BTreeMap::new();
    for (agent, store) in &stores {
        let mut by_session = std::collections::BTreeMap::new();
        for (session_id, record) in store.live_sessions() {
            let (Some(workspace), Some(surface)) = (&record.workspace_id, &record.surface_id) else {
                continue;
            };
            by_session.insert(
                session_id.clone(),
                cmux_feed::Target {
                    workspace_id: workspace.clone(),
                    surface_id: surface.clone(),
                },
            );
        }
        if !by_session.is_empty() {
            sessions.insert(agent.clone(), by_session);
        }
    }
    let agent_ids: Vec<String> = sessions.keys().cloned().collect();
    cmux_feed::workstream::resolve(workstream_id, &agent_ids, &sessions)
}

/// Install the Feed families onto a dispatcher.
pub fn register(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    register_push(dispatcher, app);
    register_read(dispatcher, app);
    register_replies(dispatcher, app);
    register_notification_feed(dispatcher, app);
}

fn register_push(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    let shared = app.clone();
    dispatcher.register("feed.push", move |request| {
        let Some(workstream_id) = string_param(request, "workstream_id") else {
            return CallResult::err("invalid_params", "Missing required parameter 'workstream_id'");
        };
        let Some(kind_name) = string_param(request, "kind") else {
            return CallResult::err("invalid_params", "Missing required parameter 'kind'");
        };
        let Some(kind) = Kind::from_wire(kind_name) else {
            return CallResult::err("invalid_params", format!("Unknown kind: {kind_name}"));
        };
        // An unrecognised source is **not** an error: it is kept verbatim as `source_id` so a newly
        // registered agent round-trips instead of being dropped. See `cmux_feed::item::Source`.
        let source_name = string_param(request, "source");
        let source = source_name.and_then(Source::from_wire);
        let source_id = match (source, source_name) {
            (None, Some(raw)) => Some(raw.to_owned()),
            _ => None,
        };

        let mut item = Item::new(
            workstream_id,
            source,
            source_id,
            kind,
            now_ms(),
            string_param(request, "payload").unwrap_or("{}"),
        );
        item.title = string_param(request, "title").map(str::to_owned);
        item.cwd = string_param(request, "cwd").map(str::to_owned);
        item.agent_pid = request
            .params
            .get("agent_pid")
            .and_then(Json::as_u64)
            .and_then(|p| u32::try_from(p).ok());

        let request_id = string_param(request, "request_id").map(str::to_owned);
        let is_actionable = kind.is_actionable();
        let title = item.title.clone().unwrap_or_else(|| item.producer_name().to_owned());
        let body = item.payload.clone();

        let mut app = shared.lock().expect("app lock");
        match app.feed.push(item, request_id) {
            Ok(id) => {
                // The fourth ingress source: an actionable card claims attention, telemetry does
                // not. A `toolUse` row firing a banner per tool call would make the Feed unusable.
                let notification_id =
                    if is_actionable { raise_notification(&mut app, title, body) } else { None };
                CallResult::Ok(json!({
                    "item_id": id.to_string(),
                    "duplicate": false,
                    "pending_count": app.feed.pending_count(),
                    "feed_unread_count": app.feed.unread_count(),
                    "notification_id": notification_id
                        .map_or(Json::Null, |n: Uuid| json!(n.to_string())),
                }))
            }
            // A retried hook is normal and converges on the existing card. Reporting it as an error
            // would make every wrapper retry look like a failure; the caller needs the *existing* id
            // so it can reply from the decision already recorded there.
            Err((existing, rejection)) => CallResult::Ok(json!({
                "item_id": existing.to_string(),
                "duplicate": true,
                "reason": match rejection {
                    PushRejection::AlreadyPending => "already_pending",
                    PushRejection::AlreadyResolved => "already_resolved",
                },
                "pending_count": app.feed.pending_count(),
                "feed_unread_count": app.feed.unread_count(),
            })),
        }
    });
}

/// Raise a notification for an actionable Feed card, so the ring lights for it.
///
/// `agent_attention` is set here and **only** here among the paths a program can reach: an escape
/// sequence cannot claim an agent is blocked (see `notification.ingest_osc`), because any process
/// writing into a pane could then fake it. A Feed card is different — it arrives through an
/// authenticated hook and genuinely means an agent is waiting.
fn raise_notification(app: &mut crate::model::App, title: String, body: String) -> Option<Uuid> {
    let workspace = app.window().and_then(|w| w.current()).map(|ws| ws.id)?;
    let notification = cmux_notify::Notification {
        workspace,
        surface: None,
        title,
        body,
        subtitle: String::new(),
        source: cmux_notify::Source::Feed,
        origin: cmux_notify::Origin::Local,
        agent_attention: true,
    };
    app.notifications.submit(notification).ok()
}

fn register_read(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    let shared = app.clone();
    dispatcher.register("feed.list", move |request| {
        let filter = match string_param(request, "filter") {
            Some(name) => match Filter::from_wire(name) {
                Some(filter) => filter,
                None => {
                    return CallResult::err("invalid_params", format!("Unknown filter: {name}"))
                }
            },
            None => Filter::default(),
        };
        let app = shared.lock().expect("app lock");
        let items: Vec<Json> = match string_param(request, "workstream_id") {
            Some(workstream) => app
                .feed
                .workstream(workstream)
                .into_iter()
                .filter(|i| match filter {
                    Filter::All => true,
                    Filter::Actionable => i.kind.is_actionable(),
                    Filter::Pending => i.is_awaiting_user(),
                })
                .map(item_json)
                .collect(),
            None => app.feed.list(filter).into_iter().map(item_json).collect(),
        };
        CallResult::Ok(json!({
            "filter": filter.as_str(),
            "items": items,
            "pending_count": app.feed.pending_count(),
            "feed_unread_count": app.feed.unread_count(),
        }))
    });

    let shared = app.clone();
    dispatcher.register("feed.jump", move |_request| {
        let app = shared.lock().expect("app lock");
        let Some(item) = app.feed.jump_target() else {
            return CallResult::Ok(json!({ "found": false }));
        };
        // The agent's own surface, read from the hook-session store, when a hook has recorded one.
        // Falling back to the selected workspace keeps `feed.jump` useful before any agent has run,
        // and `resolved_agent_surface` reports which of the two the caller got.
        match resolve_workstream(app.home.as_deref(), &item.workstream_id) {
            Some(target) => CallResult::Ok(json!({
                "found": true,
                "item": item_json(item),
                "workspace_id": target.workspace_id,
                "surface_id": target.surface_id,
                "resolved_agent_surface": true,
            })),
            None => {
                let workspace = app.window().and_then(|w| w.current()).map(|ws| ws.id);
                let (ws_id, ws_ref) = match workspace {
                    Some(id) => identity(&app, HandleKind::Workspace, id),
                    None => (Json::Null, Json::Null),
                };
                CallResult::Ok(json!({
                    "found": true,
                    "item": item_json(item),
                    "workspace_id": ws_id,
                    "workspace_ref": ws_ref,
                    "surface_id": Json::Null,
                    "resolved_agent_surface": false,
                }))
            }
        }
    });

    let shared = app.clone();
    dispatcher.register("feed.text", move |request| {
        // A free-text reply attached to one completed event, from mobile or another remote surface.
        let Some(raw) = string_param(request, "item_id") else {
            return CallResult::err("invalid_params", "Missing required parameter 'item_id'");
        };
        let Ok(id) = Uuid::parse_str(raw) else {
            return CallResult::err("invalid_params", "Malformed 'item_id'");
        };
        let Some(text) = string_param(request, "text") else {
            return CallResult::err("invalid_params", "Missing required parameter 'text'");
        };
        let text = text.to_owned();
        let at_ms = now_ms();
        let mut app = shared.lock().expect("app lock");
        let Some(item) = app.feed.get_mut(id) else {
            return CallResult::err("not_found", format!("No such feed item: {raw}"));
        };
        item.reply = Some(cmux_feed::item::Reply { text, created_at_ms: at_ms });
        item.updated_at_ms = at_ms;
        CallResult::Ok(json!({ "item_id": id.to_string(), "replied": true }))
    });
}

/// The three reply verbs. They differ only in how they parse a decision.
fn register_replies(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    for method in ["feed.permission.reply", "feed.exit_plan.reply", "feed.question.reply"] {
        let shared = app.clone();
        dispatcher.register(method, move |request| {
            let Some(raw) = string_param(request, "item_id") else {
                return CallResult::err("invalid_params", "Missing required parameter 'item_id'");
            };
            let Ok(id) = Uuid::parse_str(raw) else {
                return CallResult::err("invalid_params", "Malformed 'item_id'");
            };

            let decision = match method {
                "feed.permission.reply" => {
                    let Some(name) = string_param(request, "mode") else {
                        return CallResult::err(
                            "invalid_params",
                            "Missing required parameter 'mode'",
                        );
                    };
                    let Some(mode) = PermissionMode::from_wire(name) else {
                        return CallResult::err("invalid_params", format!("Unknown mode: {name}"));
                    };
                    Decision::Permission(mode)
                }
                "feed.exit_plan.reply" => {
                    let Some(name) = string_param(request, "mode") else {
                        return CallResult::err(
                            "invalid_params",
                            "Missing required parameter 'mode'",
                        );
                    };
                    let Some(mode) = ExitPlanMode::from_wire(name) else {
                        return CallResult::err("invalid_params", format!("Unknown mode: {name}"));
                    };
                    Decision::ExitPlan {
                        mode,
                        feedback: string_param(request, "feedback").map(str::to_owned),
                    }
                }
                _ => {
                    let selections = request
                        .params
                        .get("selections")
                        .and_then(Json::as_array)
                        .map(|values| {
                            values.iter().filter_map(Json::as_str).map(str::to_owned).collect()
                        })
                        .unwrap_or_else(Vec::new);
                    Decision::Question { selections }
                }
            };

            let expected = match method {
                "feed.permission.reply" => Kind::PermissionRequest,
                "feed.exit_plan.reply" => Kind::ExitPlan,
                _ => Kind::Question,
            };

            let mut app = shared.lock().expect("app lock");
            let Some(item) = app.feed.get(id) else {
                return CallResult::err("not_found", format!("No such feed item: {raw}"));
            };
            // Refuse a reply aimed at the wrong card kind, rather than silently recording a
            // permission decision onto a question.
            if item.kind != expected {
                return CallResult::err(
                    "invalid_params",
                    format!("Item {raw} is a {}, not a {}", item.kind.as_str(), expected.as_str()),
                );
            }
            if item.status.is_terminal() {
                // Not an error: a second click, or a retried reply, is ordinary. Report the recorded
                // decision instead of overwriting it — this is the rule that stops a retry
                // re-granting a permission the user already answered.
                return CallResult::Ok(json!({
                    "item_id": id.to_string(),
                    "accepted": false,
                    "reason": "already_resolved",
                    "status": item.status.as_str(),
                }));
            }

            let approves = decision.approves();
            let accepted = app.feed.resolve(id, decision, now_ms());
            CallResult::Ok(json!({
                "item_id": id.to_string(),
                "accepted": accepted,
                "approves": approves,
                "pending_count": app.feed.pending_count(),
                "feed_unread_count": app.feed.unread_count(),
                // ⚠️ Sprint 6 adds the hook-side half: the blocked agent is not released by this
                // call yet. See the module docs.
                "agent_released": false,
            }))
        });
    }
}

fn register_notification_feed(dispatcher: &mut cmux_control_server::Dispatcher, app: &SharedApp) {
    let shared = app.clone();
    dispatcher.register("notification.feed.list", move |request| {
        // The Feed as the notification panel sees it: the same items, plus read state.
        let app = shared.lock().expect("app lock");
        let filter = string_param(request, "filter")
            .and_then(Filter::from_wire)
            .unwrap_or_default();
        let items: Vec<Json> = app
            .feed
            .list(filter)
            .into_iter()
            .map(|item| {
                let mut value = item_json(item);
                if let Some(object) = value.as_object_mut() {
                    object.insert("read".into(), json!(app.feed.is_read(item.id)));
                }
                value
            })
            .collect();
        CallResult::Ok(json!({
            "items": items,
            "unread_count": app.feed.unread_count(),
        }))
    });

    for method in ["notification.feed.mark_read", "notification.feed.mark_unread"] {
        let shared = app.clone();
        let read = method.ends_with("mark_read");
        dispatcher.register(method, move |request| {
            let Some(raw) = string_param(request, "item_id") else {
                return CallResult::err("invalid_params", "Missing required parameter 'item_id'");
            };
            let Ok(id) = Uuid::parse_str(raw) else {
                return CallResult::err("invalid_params", "Malformed 'item_id'");
            };
            let mut app = shared.lock().expect("app lock");
            if app.feed.get(id).is_none() {
                return CallResult::err("not_found", format!("No such feed item: {raw}"));
            }
            let changed = app.feed.mark_read(id, read);
            CallResult::Ok(json!({
                "item_id": id.to_string(),
                "changed": changed,
                "read": read,
                "unread_count": app.feed.unread_count(),
            }))
        });
    }

    let shared = app.clone();
    dispatcher.register("notification.feed.mark_all_read", move |_request| {
        let mut app = shared.lock().expect("app lock");
        let changed = app.feed.mark_all_read();
        CallResult::Ok(json!({
            "changed": changed,
            "unread_count": app.feed.unread_count(),
        }))
    });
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
        let line = serde_json::to_string(&json!({ "id": "t", "method": method, "params": params }))
            .unwrap();
        let peer = Peer { process_id: Some(1), has_same_user: Some(true) };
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

    fn push_permission(d: &Dispatcher, request_id: Option<&str>) -> String {
        let mut params = json!({
            "workstream_id": "claude-s1",
            "source": "claude",
            "kind": "permissionRequest",
            "payload": "{\"tool\":\"Bash\"}",
            "title": "Run tests?",
        });
        if let Some(request) = request_id {
            params["request_id"] = json!(request);
        }
        ok(d, "feed.push", params)["item_id"].as_str().unwrap().to_owned()
    }

    #[test]
    fn pushing_an_actionable_card_also_raises_a_notification() {
        // The headline claim: the Feed is the fourth ingress source into one notification store.
        let (d, app) = harness();
        let result = ok(
            &d,
            "feed.push",
            json!({
                "workstream_id": "claude-s1",
                "source": "claude",
                "kind": "permissionRequest",
                "title": "Run tests?",
            }),
        );
        assert!(result["notification_id"].as_str().is_some(), "{result}");
        let app = app.lock().unwrap();
        assert_eq!(app.notifications.unread_count(), 1);
        let entry = &app.notifications.entries()[0];
        assert_eq!(entry.notification.source, cmux_notify::Source::Feed);
        assert!(
            entry.notification.agent_attention,
            "a Feed card is the one program-reachable path that may claim agent attention"
        );
    }

    #[test]
    fn pushing_telemetry_raises_no_notification() {
        // A banner per tool call would make the Feed unusable.
        let (d, app) = harness();
        let result = ok(
            &d,
            "feed.push",
            json!({ "workstream_id": "claude-s1", "source": "claude", "kind": "toolUse" }),
        );
        assert_eq!(result["notification_id"], Json::Null);
        assert_eq!(app.lock().unwrap().notifications.unread_count(), 0);
    }

    #[test]
    fn a_retried_hook_converges_on_one_card_without_erroring() {
        let (d, _) = harness();
        let first = push_permission(&d, Some("req-1"));
        let again = ok(
            &d,
            "feed.push",
            json!({
                "workstream_id": "claude-s1",
                "source": "claude",
                "kind": "permissionRequest",
                "request_id": "req-1",
            }),
        );
        assert_eq!(again["duplicate"], json!(true));
        assert_eq!(again["item_id"].as_str().unwrap(), first);
        assert_eq!(again["reason"], json!("already_pending"));
        assert_eq!(ok(&d, "feed.list", json!({}))["items"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_retry_after_the_user_answered_says_already_resolved() {
        let (d, _) = harness();
        let id = push_permission(&d, Some("req-1"));
        ok(&d, "feed.permission.reply", json!({ "item_id": id, "mode": "once" }));
        let again = ok(
            &d,
            "feed.push",
            json!({
                "workstream_id": "claude-s1",
                "source": "claude",
                "kind": "permissionRequest",
                "request_id": "req-1",
            }),
        );
        assert_eq!(again["reason"], json!("already_resolved"), "{again}");
    }

    #[test]
    fn an_unknown_source_is_kept_verbatim_rather_than_dropped() {
        let (d, _) = harness();
        ok(
            &d,
            "feed.push",
            json!({ "workstream_id": "x-1", "source": "brand-new-agent", "kind": "toolUse" }),
        );
        let items = ok(&d, "feed.list", json!({ "filter": "all" }));
        let first = &items["items"][0];
        assert_eq!(first["source"], Json::Null);
        assert_eq!(first["source_id"], json!("brand-new-agent"));
        assert_eq!(first["producer"], json!("brand-new-agent"));
    }

    #[test]
    fn an_unknown_kind_is_rejected() {
        // Unlike an unknown source, a kind drives behaviour — guessing would be worse than failing.
        let (d, _) = harness();
        let response = call(
            &d,
            "feed.push",
            json!({ "workstream_id": "x-1", "source": "claude", "kind": "notAKind" }),
        );
        assert_eq!(response["ok"], json!(false));
        assert_eq!(response["error"]["code"], json!("invalid_params"));
    }

    #[test]
    fn replying_to_the_wrong_card_kind_is_refused() {
        let (d, _) = harness();
        let id = push_permission(&d, None);
        let response = call(&d, "feed.question.reply", json!({ "item_id": id, "selections": [] }));
        assert_eq!(response["ok"], json!(false), "{response}");
        assert_eq!(response["error"]["code"], json!("invalid_params"));
    }

    #[test]
    fn a_second_reply_reports_the_recorded_decision_instead_of_overwriting_it() {
        let (d, _) = harness();
        let id = push_permission(&d, None);
        let first = ok(&d, "feed.permission.reply", json!({ "item_id": id, "mode": "once" }));
        assert_eq!(first["accepted"], json!(true));
        assert_eq!(first["approves"], json!(true));

        let second = ok(&d, "feed.permission.reply", json!({ "item_id": id, "mode": "all" }));
        assert_eq!(second["accepted"], json!(false));
        assert_eq!(second["reason"], json!("already_resolved"));
    }

    #[test]
    fn deny_is_reported_as_not_approving() {
        let (d, _) = harness();
        let id = push_permission(&d, None);
        let result = ok(&d, "feed.permission.reply", json!({ "item_id": id, "mode": "deny" }));
        assert_eq!(result["approves"], json!(false));
        assert_eq!(result["accepted"], json!(true), "a denial is still a decision");
    }

    #[test]
    fn exit_plan_feedback_is_reported_as_not_approving() {
        // "Tell Claude what to change" becomes a block on the wire.
        let (d, _) = harness();
        let id = ok(
            &d,
            "feed.push",
            json!({ "workstream_id": "claude-s1", "source": "claude", "kind": "exitPlan" }),
        )["item_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let result = ok(
            &d,
            "feed.exit_plan.reply",
            json!({ "item_id": id, "mode": "autoAccept", "feedback": "use async" }),
        );
        assert_eq!(result["approves"], json!(false), "{result}");
    }

    #[test]
    fn every_reply_reports_that_the_agent_is_not_released_yet() {
        // Honest until sprint 6 wires the hook side.
        let (d, _) = harness();
        let id = push_permission(&d, None);
        let result = ok(&d, "feed.permission.reply", json!({ "item_id": id, "mode": "once" }));
        assert_eq!(result["agent_released"], json!(false));
    }

    #[test]
    fn the_filters_select_what_they_say() {
        let (d, _) = harness();
        ok(
            &d,
            "feed.push",
            json!({ "workstream_id": "claude-s1", "source": "claude", "kind": "toolUse" }),
        );
        let answered = push_permission(&d, None);
        push_permission(&d, None);
        ok(&d, "feed.permission.reply", json!({ "item_id": answered, "mode": "once" }));

        let count = |filter: &str| {
            ok(&d, "feed.list", json!({ "filter": filter }))["items"]
                .as_array()
                .unwrap()
                .len()
        };
        assert_eq!(count("all"), 3);
        assert_eq!(count("actionable"), 2);
        assert_eq!(count("pending"), 1);
    }

    #[test]
    fn an_unknown_filter_is_rejected_on_feed_list() {
        let (d, _) = harness();
        let response = call(&d, "feed.list", json!({ "filter": "nonsense" }));
        assert_eq!(response["ok"], json!(false));
    }

    #[test]
    fn listing_one_workstream_excludes_the_others() {
        let (d, _) = harness();
        push_permission(&d, None);
        ok(
            &d,
            "feed.push",
            json!({ "workstream_id": "claude-s2", "source": "claude", "kind": "permissionRequest" }),
        );
        let mine = ok(&d, "feed.list", json!({ "workstream_id": "claude-s1" }));
        assert_eq!(mine["items"].as_array().unwrap().len(), 1);
        assert_eq!(mine["items"][0]["workstream_id"], json!("claude-s1"));
    }

    #[test]
    fn jump_finds_a_pending_card_and_admits_it_cannot_resolve_the_agent_surface() {
        let (d, _) = harness();
        let id = push_permission(&d, None);
        let result = ok(&d, "feed.jump", json!({}));
        assert_eq!(result["found"], json!(true));
        assert_eq!(result["item"]["item_id"].as_str().unwrap(), id);
        assert_eq!(
            result["resolved_agent_surface"],
            json!(false),
            "the hook-session store is sprint 6; saying so beats implying a real jump"
        );
    }

    #[test]
    fn jump_reports_nothing_on_an_empty_feed() {
        let (d, _) = harness();
        assert_eq!(ok(&d, "feed.jump", json!({}))["found"], json!(false));
    }

    #[test]
    fn feed_text_attaches_a_reply_to_an_item() {
        let (d, app) = harness();
        let id = push_permission(&d, None);
        ok(&d, "feed.text", json!({ "item_id": id, "text": "looks good" }));
        let app = app.lock().unwrap();
        let item = app.feed.get(Uuid::parse_str(&id).unwrap()).unwrap();
        assert_eq!(item.reply.as_ref().map(|r| r.text.as_str()), Some("looks good"));
    }

    #[test]
    fn feed_text_on_an_unknown_item_is_not_found() {
        let (d, _) = harness();
        let response = call(
            &d,
            "feed.text",
            json!({ "item_id": Uuid::new_v4().to_string(), "text": "x" }),
        );
        assert_eq!(response["ok"], json!(false));
        assert_eq!(response["error"]["code"], json!("not_found"));
    }

    #[test]
    fn marking_feed_items_read_and_unread_moves_the_count() {
        let (d, _) = harness();
        let id = push_permission(&d, None);
        assert_eq!(ok(&d, "notification.feed.list", json!({}))["unread_count"], json!(1));

        let marked = ok(&d, "notification.feed.mark_read", json!({ "item_id": id }));
        assert_eq!(marked["changed"], json!(true));
        assert_eq!(marked["unread_count"], json!(0));

        let again = ok(&d, "notification.feed.mark_read", json!({ "item_id": id }));
        assert_eq!(again["changed"], json!(false), "already read");

        let back = ok(&d, "notification.feed.mark_unread", json!({ "item_id": id }));
        assert_eq!(back["changed"], json!(true));
        assert_eq!(back["unread_count"], json!(1));
    }

    #[test]
    fn mark_all_read_counts_only_actionable_items() {
        let (d, _) = harness();
        push_permission(&d, None);
        push_permission(&d, None);
        ok(
            &d,
            "feed.push",
            json!({ "workstream_id": "claude-s1", "source": "claude", "kind": "toolUse" }),
        );
        let result = ok(&d, "notification.feed.mark_all_read", json!({}));
        assert_eq!(result["changed"], json!(2), "telemetry is not marked");
        assert_eq!(result["unread_count"], json!(0));
    }

    #[test]
    fn notification_feed_list_carries_read_state() {
        let (d, _) = harness();
        let id = push_permission(&d, None);
        let before = ok(&d, "notification.feed.list", json!({}));
        assert_eq!(before["items"][0]["read"], json!(false));
        ok(&d, "notification.feed.mark_read", json!({ "item_id": id }));
        let after = ok(&d, "notification.feed.list", json!({}));
        assert_eq!(after["items"][0]["read"], json!(true));
    }

    #[test]
    fn answering_a_card_also_marks_it_read() {
        let (d, _) = harness();
        let id = push_permission(&d, None);
        ok(&d, "feed.permission.reply", json!({ "item_id": id, "mode": "once" }));
        assert_eq!(ok(&d, "notification.feed.list", json!({}))["unread_count"], json!(0));
    }

    #[test]
    fn marking_an_unknown_item_is_not_found() {
        let (d, _) = harness();
        let response = call(
            &d,
            "notification.feed.mark_read",
            json!({ "item_id": Uuid::new_v4().to_string() }),
        );
        assert_eq!(response["ok"], json!(false));
        assert_eq!(response["error"]["code"], json!("not_found"));
    }

    #[test]
    fn an_agent_pid_round_trips_so_a_dead_agent_can_be_detected() {
        let (d, app) = harness();
        ok(
            &d,
            "feed.push",
            json!({
                "workstream_id": "claude-s1",
                "source": "claude",
                "kind": "permissionRequest",
                "agent_pid": 4242,
            }),
        );
        let items = ok(&d, "feed.list", json!({}));
        assert_eq!(items["items"][0]["agent_pid"], json!(4242));
        // And the store can act on it.
        let mut app = app.lock().unwrap();
        assert_eq!(app.feed.expire_dead_agents(1, |_| false).len(), 1);
    }

    /// Write a real hook-session store under a temp home and point `CMUX_HOME` at it.
    ///
    /// Returns the directory guard; dropping it removes the tree.
    fn with_session_store(agent: &str, session_id: &str, target: (&str, &str)) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("cmux-feed-jump-{}", Uuid::new_v4()));
        let directory = root.join(cmux_agent::sessions::STORE_DIRECTORY);
        std::fs::create_dir_all(&directory).expect("temp home");

        let mut store = cmux_agent::sessions::StoreFile::new();
        store.upsert(
            session_id,
            cmux_agent::sessions::Record {
                workspace_id: Some(target.0.to_owned()),
                surface_id: Some(target.1.to_owned()),
                stable_surface_id: Some("stable".to_owned()),
                lifecycle: cmux_agent::sessions::Lifecycle::NeedsInput,
                launch_command: vec!["claude".into()],
                ..Default::default()
            },
            1_000,
        );
        let name = cmux_agent::sessions::store_file_name(agent).expect("safe agent id");
        std::fs::write(directory.join(name), store.to_json()).expect("write store");
        root
    }

    #[test]
    fn feed_jump_resolves_the_agents_own_surface_from_the_hook_session_store() {
        // Sprint 5 had to report `resolved_agent_surface: false` because this file did not exist yet.
        let workstream =
            cmux_feed::WorkstreamId::new("claude", "sess-9").expect("valid").as_str().to_owned();
        let home = with_session_store("claude", "sess-9", ("ws-agent", "sf-agent"));
        let (d, app) = harness();
        app.lock().unwrap().home = Some(home.clone());
        ok(
            &d,
            "feed.push",
            json!({
                "workstream_id": workstream,
                "source": "claude",
                "kind": "permissionRequest",
                "title": "Run tests?",
            }),
        );
        let result = ok(&d, "feed.jump", json!({}));
        let _ = std::fs::remove_dir_all(&home);

        assert_eq!(result["resolved_agent_surface"], json!(true), "{result}");
        assert_eq!(result["workspace_id"], json!("ws-agent"), "{result}");
        assert_eq!(result["surface_id"], json!("sf-agent"), "{result}");
    }

    #[test]
    fn feed_jump_falls_back_when_no_store_names_the_workstream() {
        let home = with_session_store("claude", "some-other-session", ("ws-x", "sf-x"));
        let (d, app) = harness();
        app.lock().unwrap().home = Some(home.clone());
        push_permission(&d, None);
        let result = ok(&d, "feed.jump", json!({}));
        let _ = std::fs::remove_dir_all(&home);

        assert_eq!(result["resolved_agent_surface"], json!(false), "{result}");
        assert_eq!(result["surface_id"], Json::Null);
    }

}
