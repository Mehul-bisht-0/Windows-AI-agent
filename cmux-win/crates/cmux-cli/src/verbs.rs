//! Mapping CLI verbs onto v2 methods, and rendering replies.
//!
//! The verb spellings are frozen by `docs/cli-contract.md`. The mapping is deliberately a table
//! rather than a transformation: `list-panes` → `pane.list` is not derivable from the verb, and a
//! clever rule would quietly invent verbs that upstream does not have.

use crate::args::{IdFormat, Invocation};
use cmux_control_wire::{Json, JsonMap};
use serde_json::json;

/// One CLI verb's socket call.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    /// The v2 method.
    pub method: String,
    /// The parameters.
    pub params: Json,
}

/// Why a verb could not be turned into a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerbError {
    /// The verb is not recognised.
    Unknown(String),
    /// The verb needs an argument it did not get.
    MissingArgument {
        /// The verb.
        verb: String,
        /// What it needed.
        needed: &'static str,
    },
}

impl std::fmt::Display for VerbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(verb) => write!(f, "Unknown command '{verb}'. Try 'cmux help'."),
            Self::MissingArgument { verb, needed } => {
                write!(f, "'{verb}' requires {needed}")
            }
        }
    }
}

/// Every verb this build supports, with the method it calls.
///
/// Kept as data so `cmux help` and the dispatcher's advertised list cannot drift apart.
pub const VERB_TABLE: &[(&str, &str)] = &[
    ("ping", "system.ping"),
    ("capabilities", "system.capabilities"),
    ("identify", "system.identify"),
    ("tree", "system.tree"),
    ("list-windows", "window.list"),
    ("current-window", "window.current"),
    ("focus-window", "window.focus"),
    ("list-workspaces", "workspace.list"),
    ("current-workspace", "workspace.current"),
    ("new-workspace", "workspace.create"),
    ("select-workspace", "workspace.select"),
    ("rename-workspace", "workspace.rename"),
    ("list-panes", "pane.list"),
    ("focus-pane", "pane.focus"),
    ("resize-pane", "pane.resize"),
    ("zoom-pane", "pane.zoom"),
    ("swap-pane", "pane.swap"),
    ("close-pane", "pane.close"),
    ("list-surfaces", "surface.list"),
    ("current-surface", "surface.current"),
    ("new-split", "surface.split"),
    ("new-pane", "surface.split"),
    ("focus-surface", "surface.focus"),
    ("focus-direction", "surface.focus_direction"),
    ("close-surface", "surface.close"),
    ("sidebar", "sidebar.get"),
    ("notify", "notification.create"),
    ("notifications", "notification.list"),
    ("clear-notifications", "notification.clear"),
    ("jump-to-unread", "notification.jump_to_unread"),
];

/// Look up a verb's method.
pub fn method_for(verb: &str) -> Option<&'static str> {
    VERB_TABLE
        .iter()
        .find(|(name, _)| *name == verb)
        .map(|(_, method)| *method)
}

/// The positional arguments of an invocation, with the verb's own flags removed.
///
/// Only the flags a verb actually recognises are stripped, not everything starting with `--`. That
/// matters for `notify`, whose title is arbitrary user text: `cmux notify "--dry-run was ignored"`
/// must notify, not silently lose its title to flag parsing.
fn positionals<'a>(invocation: &'a Invocation, flags: &[&str]) -> Vec<&'a String> {
    invocation
        .rest
        .iter()
        .filter(|arg| !flags.contains(&arg.as_str()))
        .collect()
}

/// Build the socket call for an invocation.
pub fn call_for(invocation: &Invocation) -> Result<Call, VerbError> {
    let verb = invocation
        .command
        .as_deref()
        .ok_or_else(|| VerbError::Unknown(String::new()))?;

    // `v1 <command> [value...] [--opt=v]` sends a v1 text line. Shell integration's path to the
    // socket.
    //
    // ⚠️ **Values are quoted here, in Rust, not by the caller.** Quoting in PowerShell and passing a
    // pre-quoted line as one argument does not survive the process boundary: PowerShell re-quotes an
    // argument containing `"` per the C runtime rules, doubling the backslashes that precede them, so
    // `C:\WINDOWS` arrived as `C:\WINDOWS`. argv is already un-quoted by the time this runs, so
    // re-quoting from argv is exact.
    if verb == "v1" {
        let mut parts = invocation.rest.iter();
        let Some(command) = parts.next() else {
            return Err(VerbError::MissingArgument {
                verb: verb.to_owned(),
                needed: "a v1 command name",
            });
        };
        let mut line = command.clone();
        for value in parts {
            line.push(' ');
            // Options pass through untouched; a quoted `--tab=x` would be read as a positional.
            if value.starts_with("--") {
                line.push_str(value);
            } else if needs_quoting(value) {
                line.push_str(&cmux_control_v1::quote_argument(value));
            } else {
                line.push_str(value);
            }
        }
        return Ok(Call {
            // A sentinel, not a method: `main` branches on it before building a JSON request.
            method: "__v1__".to_owned(),
            params: json!({ "line": line }),
        });
    }

    // `rpc <method> [json]` is the escape hatch: it reaches any method, including ones with no verb.
    if verb == "rpc" {
        let method = invocation
            .rest
            .first()
            .ok_or_else(|| VerbError::MissingArgument {
                verb: verb.to_owned(),
                needed: "a method name",
            })?
            .clone();
        let params = invocation
            .rest
            .get(1)
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| json!({}));
        return Ok(Call { method, params });
    }

    let method = method_for(verb)
        .ok_or_else(|| VerbError::Unknown(verb.to_owned()))?
        .to_owned();

    let mut params = JsonMap::new();
    if let Some(window) = &invocation.window {
        params.insert("window_id".into(), json!(window));
    }

    // Per-verb positional arguments.
    match verb {
        "new-split" | "new-pane" => {
            // `--focus` must not be read as the direction, so flags come out first.
            if let Some(direction) = positionals(invocation, &["--focus"]).first() {
                params.insert("direction".into(), json!(direction));
            }
            // `--focus` is opt-in on the socket; the CLI mirrors that rather than inventing a
            // friendlier default, so a script and an agent see the same behaviour.
            if invocation.rest.iter().any(|a| a == "--focus") {
                params.insert("focus".into(), json!(true));
            }
        }
        "focus-window" => {
            let target = positional(invocation, verb, "a window ref or id")?;
            params.insert("window_id".into(), json!(target));
        }
        "select-workspace" => {
            let target = positional(invocation, verb, "a workspace ref or id")?;
            params.insert("workspace_id".into(), json!(target));
        }
        "new-workspace" => {
            if let Some(name) = invocation.rest.first() {
                params.insert("name".into(), json!(name));
            }
        }
        "rename-workspace" => {
            let name = positional(invocation, verb, "a new name")?;
            params.insert("name".into(), json!(name));
        }
        "focus-pane" | "zoom-pane" | "close-pane" => {
            let target = positional(invocation, verb, "a pane ref")?;
            params.insert("pane_id".into(), json!(target));
        }
        "resize-pane" => {
            let target = positional(invocation, verb, "a pane ref and a delta")?;
            params.insert("pane_id".into(), json!(target));
            let delta = invocation
                .rest
                .get(1)
                .and_then(|d| d.parse::<f64>().ok())
                .ok_or_else(|| VerbError::MissingArgument {
                    verb: verb.to_owned(),
                    needed: "a numeric delta",
                })?;
            params.insert("delta".into(), json!(delta));
        }
        "swap-pane" => {
            let a = positional(invocation, verb, "two pane refs")?;
            let b = invocation
                .rest
                .get(1)
                .ok_or_else(|| VerbError::MissingArgument {
                    verb: verb.to_owned(),
                    needed: "two pane refs",
                })?;
            params.insert("a".into(), json!(a));
            params.insert("b".into(), json!(b));
        }
        "focus-surface" | "close-surface" => {
            let target = positional(invocation, verb, "a surface ref or id")?;
            params.insert("surface_id".into(), json!(target));
        }
        "focus-direction" => {
            let direction = positional(invocation, verb, "left|right|up|down")?;
            params.insert("direction".into(), json!(direction));
        }
        "notify" => {
            // `cmux notify <title> [body]` — title required, body optional. A notification with no
            // title has nothing to render, which is why the socket rejects one too.
            let args = positionals(invocation, &["--agent-attention"]);
            let Some(title) = args.first() else {
                return Err(VerbError::MissingArgument {
                    verb: verb.to_owned(),
                    needed: "a notification title",
                });
            };
            params.insert("title".into(), json!(title));
            if let Some(body) = args.get(1) {
                params.insert("body".into(), json!(body));
            }
            if invocation.rest.iter().any(|a| a == "--agent-attention") {
                params.insert("agent_attention".into(), json!(true));
            }
        }
        _ => {}
    }

    Ok(Call {
        method,
        params: Json::Object(params),
    })
}

/// Whether a v1 value must be quoted to survive the server's tokenizer as one argument.
///
/// Whitespace and quotes would split or terminate the token. A **backslash** forces quoting too:
/// the tokenizer treats `\n`, `\r` and `\t` as escapes *inside* quotes, and
/// `quote_argument` escapes the backslash so a Windows path survives. Quoting unconditionally for
/// any backslash makes the behaviour uniform instead of depending on whether the path happens to
/// contain a space.
fn needs_quoting(value: &str) -> bool {
    value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '\'' || c == '\\')
}

fn positional(invocation: &Invocation, verb: &str, needed: &'static str) -> Result<String, VerbError> {
    invocation
        .rest
        .iter()
        .find(|a| !a.starts_with("--"))
        .cloned()
        .ok_or_else(|| VerbError::MissingArgument {
            verb: verb.to_owned(),
            needed,
        })
}

/// Strip identity keys the caller did not ask for.
///
/// `--id-format` decides whether `<thing>_id` or `<thing>_ref` survives into output. Filtering here
/// rather than server-side keeps one response shape on the wire, so an `rpc` caller always sees
/// everything.
///
/// ⚠️ **A `_id` with no `_ref` sibling is always kept.** This filter was written on the assumption
/// that "the server always emits both", which holds for handle-managed objects — windows, workspaces,
/// panes, surfaces — but not for every identity. `notification_id` has no `notification:N` ref,
/// because notifications are high-volume and bounded at `cmux_notify::CAPACITY`; minting 2,000
/// handles would flood a namespace meant for stable UI objects. Without this exemption the default
/// `--id-format refs` silently dropped the id from `cmux notify`, leaving a script no way to clear
/// what it had just created. Caught by sprint 5's exit check, not by a unit test.
pub fn apply_id_format(value: &Json, format: IdFormat) -> Json {
    match value {
        Json::Object(map) => {
            let mut out = JsonMap::new();
            for (key, child) in map {
                let is_ref = key.ends_with("_ref");
                let is_uuid = key.ends_with("_id");
                // Only drop a uuid when the caller can read the same identity off a sibling ref.
                let has_sibling_ref = is_uuid
                    && map.contains_key(&format!("{}_ref", &key[..key.len() - "_id".len()]));
                let keep = if is_ref {
                    format.keeps_refs()
                } else if is_uuid {
                    format.keeps_uuids() || !has_sibling_ref
                } else {
                    true
                };
                if keep {
                    out.insert(key.clone(), apply_id_format(child, format));
                }
            }
            Json::Object(out)
        }
        Json::Array(items) => {
            Json::Array(items.iter().map(|i| apply_id_format(i, format)).collect())
        }
        other => other.clone(),
    }
}

/// Render a successful result as text.
///
/// Deliberately simple and line-oriented: the contract's text output is for humans, and anything a
/// script needs is behind `--json`.
pub fn render_text(method: &str, result: &Json) -> String {
    let collection = match method {
        "window.list" => Some("windows"),
        "workspace.list" => Some("workspaces"),
        "pane.list" => Some("panes"),
        "surface.list" => Some("surfaces"),
        _ => None,
    };
    if let Some(key) = collection
        && let Some(items) = result.get(key).and_then(Json::as_array)
    {
        if items.is_empty() {
            return format!("No {key}.");
        }
        return items
            .iter()
            .map(render_row)
            .collect::<Vec<_>>()
            .join("\n");
    }
    match result {
        Json::Object(map) if map.is_empty() => "OK".to_owned(),
        Json::Object(_) => render_row(result),
        other => other.to_string(),
    }
}

fn render_row(item: &Json) -> String {
    let Json::Object(map) = item else {
        return item.to_string();
    };
    let mut parts = Vec::new();
    // Lead with the MOST SPECIFIC identity present, so the first column is the thing you would
    // paste into the next command. Window-first ordering made every `list-workspaces` row lead with
    // `window:1`, which is the same for every row and therefore useless as a key.
    for key in [
        "surface_ref", "pane_ref", "workspace_ref", "window_ref", "surface_id", "pane_id",
        "workspace_id", "window_id",
    ] {
        if let Some(value) = map.get(key).and_then(Json::as_str) {
            parts.push(value.to_owned());
            break;
        }
    }
    for (key, value) in map {
        if key.ends_with("_ref") || key.ends_with("_id") || value.is_array() || value.is_object() {
            continue;
        }
        match value {
            Json::String(s) => parts.push(format!("{key}={s}")),
            Json::Null => {}
            other => parts.push(format!("{key}={other}")),
        }
    }
    parts.join("  ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args;

    fn invoke(list: &[&str]) -> Invocation {
        args::parse(list.iter().map(|s| (*s).to_owned())).unwrap()
    }

    #[test]
    fn the_frozen_verb_spellings_map_to_their_methods() {
        assert_eq!(method_for("list-panes"), Some("pane.list"));
        assert_eq!(method_for("new-split"), Some("surface.split"));
        assert_eq!(method_for("capabilities"), Some("system.capabilities"));
        assert_eq!(method_for("nope"), None);
    }

    #[test]
    fn new_pane_is_an_alias_for_new_split() {
        // Both exist upstream and both reach the same method — the CLI and GUI paths converging on
        // one implementation is a policy invariant, not a convenience.
        assert_eq!(method_for("new-pane"), method_for("new-split"));
    }

    #[test]
    fn no_two_verbs_collide() {
        let mut seen = std::collections::BTreeSet::new();
        for (verb, _) in VERB_TABLE {
            assert!(seen.insert(*verb), "duplicate verb {verb}");
        }
    }

    #[test]
    fn new_split_passes_its_direction_through() {
        let call = call_for(&invoke(&["new-split", "right"])).unwrap();
        assert_eq!(call.method, "surface.split");
        assert_eq!(call.params["direction"], json!("right"));
        // And focus stays opt-in, matching the socket default.
        assert!(call.params.get("focus").is_none());

        let focused = call_for(&invoke(&["new-split", "down", "--focus"])).unwrap();
        assert_eq!(focused.params["focus"], json!(true));
    }

    #[test]
    fn a_verb_missing_its_argument_says_what_it_needed() {
        let error = call_for(&invoke(&["focus-pane"])).unwrap_err();
        assert_eq!(
            error,
            VerbError::MissingArgument {
                verb: "focus-pane".into(),
                needed: "a pane ref",
            }
        );
        assert!(error.to_string().contains("a pane ref"));
    }

    #[test]
    fn an_unknown_verb_points_at_help() {
        let error = call_for(&invoke(&["frobnicate"])).unwrap_err();
        assert_eq!(error, VerbError::Unknown("frobnicate".into()));
        assert!(error.to_string().contains("cmux help"));
    }

    #[test]
    fn resize_pane_requires_a_numeric_delta() {
        assert!(call_for(&invoke(&["resize-pane", "pane:1", "0.1"])).is_ok());
        let error = call_for(&invoke(&["resize-pane", "pane:1", "sideways"])).unwrap_err();
        assert!(matches!(error, VerbError::MissingArgument { .. }));
    }

    #[test]
    fn rpc_reaches_any_method_including_unverbed_ones() {
        let call = call_for(&invoke(&["rpc", "surface.read_selection", r#"{"surface_id":"surface:2"}"#]))
            .unwrap();
        assert_eq!(call.method, "surface.read_selection");
        assert_eq!(call.params["surface_id"], json!("surface:2"));
    }

    #[test]
    fn rpc_without_params_sends_an_empty_object() {
        let call = call_for(&invoke(&["rpc", "system.ping"])).unwrap();
        assert_eq!(call.params, json!({}));
    }

    #[test]
    fn the_window_option_becomes_a_routing_selector() {
        let call = call_for(&invoke(&["--window", "window:2", "list-panes"])).unwrap();
        assert_eq!(call.params["window_id"], json!("window:2"));
    }

    #[test]
    fn id_format_refs_strips_uuids_and_vice_versa() {
        let payload = json!({
            "surfaces": [
                { "surface_id": "uuid-a", "surface_ref": "surface:1", "title": "zsh" }
            ]
        });
        let refs = apply_id_format(&payload, IdFormat::Refs);
        assert!(refs["surfaces"][0].get("surface_id").is_none());
        assert_eq!(refs["surfaces"][0]["surface_ref"], json!("surface:1"));
        // Non-identity keys always survive.
        assert_eq!(refs["surfaces"][0]["title"], json!("zsh"));

        let uuids = apply_id_format(&payload, IdFormat::Uuids);
        assert!(uuids["surfaces"][0].get("surface_ref").is_none());
        assert_eq!(uuids["surfaces"][0]["surface_id"], json!("uuid-a"));

        let both = apply_id_format(&payload, IdFormat::Both);
        assert!(both["surfaces"][0].get("surface_ref").is_some());
        assert!(both["surfaces"][0].get("surface_id").is_some());
    }

    #[test]
    fn id_format_applies_through_nesting() {
        let payload = json!({
            "windows": [{ "window_ref": "window:1", "workspaces": [
                { "workspace_ref": "workspace:1", "workspace_id": "uuid-w" }
            ]}]
        });
        let refs = apply_id_format(&payload, IdFormat::Refs);
        assert!(refs["windows"][0]["workspaces"][0].get("workspace_id").is_none());
        assert_eq!(
            refs["windows"][0]["workspaces"][0]["workspace_ref"],
            json!("workspace:1")
        );
    }

    #[test]
    fn a_row_leads_with_its_most_specific_identity() {
        // A workspace row carries both `window_ref` and `workspace_ref`; leading with the window
        // would print the same value on every row and bury the one you need.
        let text = render_text(
            "workspace.list",
            &json!({ "workspaces": [
                { "window_ref": "window:1", "workspace_ref": "workspace:2", "name": "second" }
            ]}),
        );
        assert!(text.starts_with("workspace:2"), "got {text}");
    }

    #[test]
    fn an_empty_collection_renders_as_prose_not_as_nothing() {
        // A bare empty string would read as a failed command.
        assert_eq!(render_text("pane.list", &json!({ "panes": [] })), "No panes.");
    }

    #[test]
    fn a_collection_renders_one_row_per_item_led_by_its_ref() {
        let text = render_text(
            "surface.list",
            &json!({ "surfaces": [
                { "surface_ref": "surface:1", "title": "zsh", "unread": false },
                { "surface_ref": "surface:2", "title": "vim", "unread": true }
            ]}),
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("surface:1"));
        assert!(lines[0].contains("title=zsh"));
        assert!(lines[1].starts_with("surface:2"));
        assert!(lines[1].contains("unread=true"));
    }

    #[test]
    fn an_empty_result_object_renders_as_ok() {
        assert_eq!(render_text("window.focus", &json!({})), "OK");
    }

    #[test]
    fn every_verb_builds_a_call_when_given_its_arguments() {
        // Guards against a table entry whose argument handling was never written.
        let sample: &[(&str, &[&str])] = &[
            ("ping", &[]),
            ("capabilities", &[]),
            ("identify", &[]),
            ("tree", &[]),
            ("list-windows", &[]),
            ("current-window", &[]),
            ("focus-window", &["window:1"]),
            ("list-workspaces", &[]),
            ("current-workspace", &[]),
            ("new-workspace", &["name"]),
            ("select-workspace", &["workspace:1"]),
            ("rename-workspace", &["newname"]),
            ("list-panes", &[]),
            ("focus-pane", &["pane:1"]),
            ("resize-pane", &["pane:1", "0.1"]),
            ("zoom-pane", &["pane:1"]),
            ("swap-pane", &["pane:1", "pane:2"]),
            ("close-pane", &["pane:1"]),
            ("list-surfaces", &[]),
            ("current-surface", &[]),
            ("new-split", &["right"]),
            ("new-pane", &["right"]),
            ("focus-surface", &["surface:1"]),
            ("focus-direction", &["left"]),
            ("close-surface", &["surface:1"]),
            ("sidebar", &[]),
            ("notify", &["Build done"]),
            ("notifications", &[]),
            ("clear-notifications", &[]),
            ("jump-to-unread", &[]),
        ];
        assert_eq!(sample.len(), VERB_TABLE.len(), "a verb has no sample invocation");
        for (verb, extra) in sample {
            let mut argv = vec![*verb];
            argv.extend_from_slice(extra);
            assert!(call_for(&invoke(&argv)).is_ok(), "{verb} failed to build");
        }
    }

    #[test]
    fn an_id_with_no_ref_sibling_survives_the_refs_filter() {
        // `cmux notify` would otherwise return nothing a script could use.
        let response = json!({ "notification_id": "abc", "unread_count": 1 });
        let filtered = apply_id_format(&response, IdFormat::Refs);
        assert_eq!(filtered["notification_id"], json!("abc"));
    }

    #[test]
    fn an_id_with_a_ref_sibling_is_still_stripped() {
        // The original behaviour must survive: a handle-managed object has both forms, so `refs`
        // keeps the ref and drops the uuid.
        let response = json!({ "workspace_id": "uuid", "workspace_ref": "workspace:1" });
        let filtered = apply_id_format(&response, IdFormat::Refs);
        assert!(filtered.get("workspace_id").is_none(), "{filtered}");
        assert_eq!(filtered["workspace_ref"], json!("workspace:1"));
    }

    #[test]
    fn the_sibling_exemption_is_per_object_not_global() {
        // A nested object with no ref keeps its id even though an outer one has a sibling.
        let response = json!({
            "workspace_id": "uuid",
            "workspace_ref": "workspace:1",
            "inner": { "notification_id": "abc" },
        });
        let filtered = apply_id_format(&response, IdFormat::Refs);
        assert!(filtered.get("workspace_id").is_none(), "{filtered}");
        assert_eq!(filtered["inner"]["notification_id"], json!("abc"));
    }

    #[test]
    fn notify_takes_a_title_and_an_optional_body() {
        let call = call_for(&invoke(&["notify", "Build done", "4 tests passed"])).unwrap();
        assert_eq!(call.method, "notification.create");
        assert_eq!(call.params["title"], json!("Build done"));
        assert_eq!(call.params["body"], json!("4 tests passed"));
    }

    #[test]
    fn notify_without_a_title_is_a_missing_argument() {
        // Not a silent empty notification: there would be nothing to render.
        assert!(matches!(
            call_for(&invoke(&["notify"])),
            Err(VerbError::MissingArgument { .. })
        ));
    }

    #[test]
    fn a_title_that_looks_like_a_flag_is_still_a_title() {
        // Only the verb's own flags are stripped, so arbitrary user text survives.
        let call = call_for(&invoke(&["notify", "--dry-run was ignored"])).unwrap();
        assert_eq!(call.params["title"], json!("--dry-run was ignored"));
    }

    #[test]
    fn new_pane_does_not_read_its_flag_as_a_direction() {
        let call = call_for(&invoke(&["new-pane", "--focus"])).unwrap();
        assert_eq!(call.params["focus"], json!(true));
        assert!(call.params.get("direction").is_none(), "{:?}", call.params);
    }

    #[test]
    fn notify_passes_the_agent_attention_flag_through() {
        let call = call_for(&invoke(&["notify", "Needs you", "--agent-attention"])).unwrap();
        assert_eq!(call.params["agent_attention"], json!(true));
        // The flag must not be mistaken for the body positional.
        assert!(call.params.get("body").is_none(), "{:?}", call.params);
    }
}
