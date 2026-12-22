//! The v1 sidebar-telemetry handlers — the 30 `sidebarTelemetryV1Commands`.
//!
//! Every one is `socketWorker` lane and `main_thread_callable`, which is a **performance contract**:
//! `skills/cmux-socket-policy` requires these to stay off the UI thread because they fire on every
//! shell prompt. `cmux-control-wire`'s `ExecutionPolicy::for_v1_command` already classifies them from
//! the extracted table; this module is only the bodies.

use crate::routing::{optional_panel_id, tab_target, TabTarget};
use crate::store::{GitState, PrState, Progress, SidebarStore};
use cmux_control_v1::{OptionMode, V1Request, V1Response};
use uuid::Uuid;

/// Resolves a [`TabTarget`] to a concrete workspace.
///
/// Injected because resolution needs the live window/workspace topology, which lives in
/// `cmux-control-app`. Keeping it a closure is what lets every handler below be tested against a
/// fixed topology.
pub trait WorkspaceResolver {
    /// The workspace a target addresses, or `None` if it does not exist.
    fn resolve(&self, target: &TabTarget) -> Option<Uuid>;
}

/// A resolver over a fixed list, for tests and for a headless host.
#[derive(Debug, Clone, Default)]
pub struct StaticResolver {
    /// Workspaces in window order.
    pub workspaces: Vec<Uuid>,
    /// The selected index.
    pub selected: usize,
}

impl WorkspaceResolver for StaticResolver {
    fn resolve(&self, target: &TabTarget) -> Option<Uuid> {
        match target {
            TabTarget::Selected => self.workspaces.get(self.selected).copied(),
            TabTarget::Workspace(id) => self.workspaces.contains(id).then_some(*id),
            TabTarget::Index(index) => self.workspaces.get(*index).copied(),
        }
    }
}

/// Which option mode a command's arguments are parsed with.
///
/// Commands whose *value text* can itself contain `--` must not stop option parsing there, or a log
/// line or PR title would swallow the routing flags that follow it.
pub fn option_mode_for(command: &str) -> OptionMode {
    match command {
        "log" | "report_meta_block" | "report_pr" | "report_review" | "set_status" => {
            OptionMode::NoStop
        }
        _ => OptionMode::StopAtDoubleDash,
    }
}

/// Dispatch one v1 telemetry command.
///
/// Returns `None` when `command` is not a sidebar-telemetry verb, so the caller can fall through to
/// another family rather than reporting a spurious error.
pub fn handle(
    request: &V1Request,
    store: &mut SidebarStore,
    resolver: &dyn WorkspaceResolver,
) -> Option<V1Response> {
    // Routing first: a command addressed at a workspace that does not exist must not mutate the
    // selected one as a side effect.
    let tab = tab_target(request);
    if let Some(error) = tab.error {
        return Some(V1Response::Error(error.trim_start_matches("ERROR: ").to_owned()));
    }
    let target = tab.target?;
    let panel = optional_panel_id(request, usage_for(&request.command));
    if let Some(error) = panel.error {
        return Some(V1Response::Error(error.trim_start_matches("ERROR: ").to_owned()));
    }

    let Some(workspace) = resolver.resolve(&target) else {
        return Some(V1Response::Error("Tab not found".to_owned()));
    };

    let first = request.first().map(str::to_owned);
    let telemetry = store.entry(workspace);

    let response = match request.command.as_str() {
        // ---- shell integration ------------------------------------------------------------
        "report_pwd" => {
            telemetry.cwd = first;
            V1Response::Ok(None)
        }
        "report_tty" => {
            telemetry.tty = first;
            V1Response::Ok(None)
        }
        "report_shell_state" => {
            telemetry.shell_state = first;
            V1Response::Ok(None)
        }

        // ---- git --------------------------------------------------------------------------
        "report_git_branch" => {
            let Some(branch) = first else {
                return Some(V1Response::Error("Missing branch".to_owned()));
            };
            telemetry.git = Some(GitState {
                branch,
                // `--dirty` is a bare flag, so its value is the empty string when present. Testing
                // for presence rather than truthiness is what makes `--dirty` work at all.
                dirty: request.option("dirty").is_some(),
            });
            V1Response::Ok(None)
        }
        "clear_git_branch" => {
            telemetry.git = None;
            V1Response::Ok(None)
        }

        // ---- pull request -------------------------------------------------------------------
        "report_pr" => {
            let Some(number) = first else {
                return Some(V1Response::Error("Missing PR number".to_owned()));
            };
            let existing = telemetry.pr.clone().unwrap_or_default();
            telemetry.pr = Some(PrState {
                number,
                state: request.option("state").unwrap_or("open").to_owned(),
                title: request.option("title").map(str::to_owned).or(existing.title),
                // A `report_pr` must not wipe a review decision that `report_review` set — they are
                // separate commands precisely so they can arrive in either order.
                review: existing.review,
                action: existing.action,
            });
            V1Response::Ok(None)
        }
        "report_review" => {
            let Some(review) = first else {
                return Some(V1Response::Error("Missing review state".to_owned()));
            };
            telemetry.pr.get_or_insert_with(PrState::default).review = Some(review);
            V1Response::Ok(None)
        }
        "report_pr_action" => {
            let Some(action) = first else {
                return Some(V1Response::Error("Missing action".to_owned()));
            };
            telemetry.pr.get_or_insert_with(PrState::default).action = Some(action);
            V1Response::Ok(None)
        }
        "clear_pr" => {
            telemetry.pr = None;
            V1Response::Ok(None)
        }

        // ---- ports ---------------------------------------------------------------------------
        "report_ports" => {
            // Every positional is a port. A non-numeric one is skipped rather than failing the
            // batch: a partially-readable report is more useful than none.
            telemetry.ports = request
                .positional
                .iter()
                .filter_map(|p| p.parse::<u16>().ok())
                .collect();
            telemetry.ports.sort_unstable();
            telemetry.ports.dedup();
            V1Response::Ok(None)
        }
        "clear_ports" => {
            telemetry.ports.clear();
            V1Response::Ok(None)
        }
        "ports_kick" => {
            // A request to re-scan, not a report. The scan itself is `cmux-ports`' job; this only
            // acknowledges, so the shell hook never blocks on a socket-table walk.
            V1Response::Ok(None)
        }

        // ---- status / meta ---------------------------------------------------------------------
        "set_status" => {
            let Some(text) = first else {
                return Some(V1Response::Error("Missing status".to_owned()));
            };
            telemetry
                .status
                .insert(request.option("key").unwrap_or("default").to_owned(), text);
            V1Response::Ok(None)
        }
        "clear_status" => {
            match request.option("key") {
                Some(key) if !key.is_empty() => {
                    telemetry.status.remove(key);
                }
                _ => telemetry.status.clear(),
            }
            V1Response::Ok(None)
        }
        "list_status" => V1Response::Ok(Some(render_pairs(&telemetry.status))),
        "report_meta" => {
            let (Some(key), Some(value)) = (request.option("key"), first) else {
                return Some(V1Response::Error("Missing key or value".to_owned()));
            };
            telemetry.meta.insert(key.to_owned(), value);
            V1Response::Ok(None)
        }
        "clear_meta" => {
            match request.option("key") {
                Some(key) if !key.is_empty() => {
                    telemetry.meta.remove(key);
                }
                _ => telemetry.meta.clear(),
            }
            V1Response::Ok(None)
        }
        "list_meta" => V1Response::Ok(Some(render_pairs(&telemetry.meta))),
        "report_meta_block" => {
            let (Some(key), Some(body)) = (request.option("key"), first) else {
                return Some(V1Response::Error("Missing key or body".to_owned()));
            };
            telemetry.set_meta_block(key, body);
            V1Response::Ok(None)
        }
        "clear_meta_block" => {
            match request.option("key") {
                Some(key) if !key.is_empty() => {
                    telemetry.meta_blocks.remove(key);
                }
                _ => telemetry.meta_blocks.clear(),
            }
            V1Response::Ok(None)
        }
        "list_meta_blocks" => V1Response::Ok(Some(
            telemetry.meta_blocks.keys().cloned().collect::<Vec<_>>().join("\n"),
        )),

        // ---- log -------------------------------------------------------------------------------
        "log" => {
            let Some(line) = first else {
                return Some(V1Response::Error("Missing log line".to_owned()));
            };
            telemetry.push_log(line);
            V1Response::Ok(None)
        }
        "clear_log" => {
            telemetry.log.clear();
            V1Response::Ok(None)
        }
        "list_log" => V1Response::Ok(Some(telemetry.log.join("\n"))),

        // ---- progress --------------------------------------------------------------------------
        "set_progress" => {
            let Some(current) = first.as_deref().and_then(|v| v.parse::<f64>().ok()) else {
                return Some(V1Response::Error("Missing or invalid progress".to_owned()));
            };
            let total = request
                .positional
                .get(1)
                .and_then(|v| v.parse::<f64>().ok())
                .or_else(|| request.option("total").and_then(|v| v.parse::<f64>().ok()))
                .unwrap_or(0.0);
            telemetry.progress = Some(Progress { current, total });
            V1Response::Ok(None)
        }
        "clear_progress" => {
            telemetry.progress = None;
            V1Response::Ok(None)
        }

        // ---- agents ------------------------------------------------------------------------------
        "set_agent_pid" => {
            let (Some(key), Some(pid)) = (
                request.option("key").map(str::to_owned).or_else(|| first.clone()),
                request
                    .positional
                    .iter()
                    .find_map(|p| p.parse::<u32>().ok()),
            ) else {
                return Some(V1Response::Error("Missing key or pid".to_owned()));
            };
            telemetry.agent_pids.insert(key, pid);
            V1Response::Ok(None)
        }
        "clear_agent_pid" => {
            match request.option("key").map(str::to_owned).or(first) {
                Some(key) if !key.is_empty() => {
                    telemetry.agent_pids.remove(&key);
                }
                _ => telemetry.agent_pids.clear(),
            }
            V1Response::Ok(None)
        }
        "set_agent_lifecycle" => {
            telemetry.agent_lifecycle = first;
            V1Response::Ok(None)
        }
        "agent_hibernation" => {
            // The value is the new state; absent means "hibernated", matching the wrapper scripts
            // that call it with no argument when putting an agent to sleep.
            telemetry.hibernated = first.as_deref().is_none_or(|v| v != "0" && v != "false");
            V1Response::Ok(None)
        }

        _ => return None,
    };
    // `panel` is parsed and validated for every command above so a malformed value is rejected
    // consistently, but per-surface storage lands with sprint 8's surface tabs — today a report
    // addresses its workspace.
    let _ = panel.panel_id;
    Some(response)
}

fn render_pairs(map: &std::collections::BTreeMap<String, String>) -> String {
    map.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The usage string interpolated into a missing-panel-id error.
fn usage_for(command: &str) -> &'static str {
    match command {
        "set_status" => "set_status <text> [--key=<key>] [--tab=<id>] [--panel=<id>]",
        "log" => "log <line> [--tab=<id>] [--panel=<id>]",
        "report_pwd" => "report_pwd <path> [--tab=<id>] [--panel=<id>]",
        "report_git_branch" => "report_git_branch <branch> [--dirty] [--tab=<id>] [--panel=<id>]",
        _ => "<command> [--tab=<id>] [--panel=<id>]",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cmux_control_v1::parse;

    fn harness() -> (SidebarStore, StaticResolver, Uuid) {
        let id = Uuid::new_v4();
        let resolver = StaticResolver {
            workspaces: vec![id],
            selected: 0,
        };
        (SidebarStore::new(), resolver, id)
    }

    fn run(
        store: &mut SidebarStore,
        resolver: &StaticResolver,
        line: &str,
    ) -> V1Response {
        let command = line.split_whitespace().next().unwrap_or_default();
        let request = parse(line, option_mode_for(command)).expect("parse");
        handle(&request, store, resolver).unwrap_or_else(|| panic!("unhandled: {line}"))
    }

    #[test]
    fn report_pwd_lands_on_the_selected_workspace() {
        let (mut store, resolver, id) = harness();
        assert_eq!(run(&mut store, &resolver, r#"report_pwd "C:\work""#), V1Response::Ok(None));
        assert_eq!(store.get(id).unwrap().cwd.as_deref(), Some(r"C:\work"));
    }

    #[test]
    fn a_report_for_a_missing_workspace_does_not_mutate_the_selected_one() {
        // The important isolation property: `--tab=<stale uuid>` must be an error, not a write to
        // whichever workspace happens to be focused.
        let (mut store, resolver, id) = harness();
        let stranger = Uuid::new_v4();
        let response = run(
            &mut store,
            &resolver,
            &format!("report_pwd /elsewhere --tab={stranger}"),
        );
        assert_eq!(response, V1Response::Error("Tab not found".to_owned()));
        assert!(store.get(id).is_none(), "the selected workspace must be untouched");
    }

    #[test]
    fn a_malformed_tab_is_rejected_before_any_write() {
        let (mut store, resolver, _) = harness();
        assert_eq!(
            run(&mut store, &resolver, "report_pwd /x --tab=zzz"),
            V1Response::Error("Tab not found".to_owned())
        );
        assert!(store.is_empty());
    }

    #[test]
    fn a_malformed_panel_is_rejected_before_any_write() {
        let (mut store, resolver, _) = harness();
        let response = run(&mut store, &resolver, "report_pwd /x --panel=zzz");
        assert_eq!(
            response,
            V1Response::Error("Invalid panel id 'zzz'".to_owned())
        );
        assert!(store.is_empty(), "validation must precede mutation");
    }

    #[test]
    fn git_branch_dirty_is_a_bare_flag() {
        // `--dirty` carries no value, so its parsed value is the empty string. Testing truthiness
        // instead of presence would make `--dirty` never register.
        let (mut store, resolver, id) = harness();
        run(&mut store, &resolver, "report_git_branch main --dirty");
        let git = store.get(id).unwrap().git.clone().unwrap();
        assert_eq!(git.branch, "main");
        assert!(git.dirty);

        run(&mut store, &resolver, "report_git_branch main");
        assert!(!store.get(id).unwrap().git.clone().unwrap().dirty);
    }

    #[test]
    fn clearing_git_removes_the_row_not_the_workspace() {
        let (mut store, resolver, id) = harness();
        run(&mut store, &resolver, "report_git_branch main --dirty");
        run(&mut store, &resolver, "clear_git_branch");
        assert!(store.get(id).unwrap().git.is_none());
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn report_pr_does_not_wipe_a_review_that_arrived_first() {
        // The two are separate commands precisely so they can arrive in either order. A `report_pr`
        // that reset the review would lose it whenever CI reported after the reviewer.
        let (mut store, resolver, id) = harness();
        run(&mut store, &resolver, "report_review approved");
        run(&mut store, &resolver, "report_pr 42 --state=open");
        let pr = store.get(id).unwrap().pr.clone().unwrap();
        assert_eq!(pr.number, "42");
        assert_eq!(pr.review.as_deref(), Some("approved"));
    }

    #[test]
    fn a_review_before_any_pr_creates_the_pr_row() {
        let (mut store, resolver, id) = harness();
        run(&mut store, &resolver, "report_review changes_requested");
        let pr = store.get(id).unwrap().pr.clone().unwrap();
        assert_eq!(pr.review.as_deref(), Some("changes_requested"));
        assert_eq!(pr.number, "", "number is unknown, not invented");
    }

    #[test]
    fn pr_state_defaults_to_open() {
        let (mut store, resolver, id) = harness();
        run(&mut store, &resolver, "report_pr 7");
        assert_eq!(store.get(id).unwrap().pr.clone().unwrap().state, "open");
    }

    #[test]
    fn ports_are_sorted_deduped_and_tolerant_of_junk() {
        // A partially-readable report beats none: the sidebar shows the ports it could parse.
        let (mut store, resolver, id) = harness();
        run(&mut store, &resolver, "report_ports 8080 3000 8080 notaport 80");
        assert_eq!(store.get(id).unwrap().ports, vec![80, 3000, 8080]);
    }

    #[test]
    fn a_port_outside_u16_is_skipped_rather_than_wrapping() {
        // 70000 as a u16 would wrap to 4464 — a plausible-looking port that is simply wrong.
        let (mut store, resolver, id) = harness();
        run(&mut store, &resolver, "report_ports 70000 3000");
        assert_eq!(store.get(id).unwrap().ports, vec![3000]);
    }

    #[test]
    fn ports_kick_acknowledges_without_scanning() {
        // The shell hook must not block on a socket-table walk; the scan is the app's job.
        let (mut store, resolver, _) = harness();
        assert_eq!(
            run(&mut store, &resolver, "ports_kick --reason=prompt"),
            V1Response::Ok(None)
        );
    }

    #[test]
    fn status_is_keyed_and_defaults_to_one_slot() {
        let (mut store, resolver, id) = harness();
        run(&mut store, &resolver, r#"set_status "building""#);
        run(&mut store, &resolver, r#"set_status "testing" --key=ci"#);
        let status = store.get(id).unwrap().status.clone();
        assert_eq!(status.get("default").map(String::as_str), Some("building"));
        assert_eq!(status.get("ci").map(String::as_str), Some("testing"));
    }

    #[test]
    fn clear_status_with_a_key_clears_only_that_key() {
        let (mut store, resolver, id) = harness();
        run(&mut store, &resolver, r#"set_status "a" --key=one"#);
        run(&mut store, &resolver, r#"set_status "b" --key=two"#);
        run(&mut store, &resolver, "clear_status --key=one");
        let status = store.get(id).unwrap().status.clone();
        assert!(!status.contains_key("one"));
        assert!(status.contains_key("two"));
    }

    #[test]
    fn clear_status_without_a_key_clears_everything() {
        let (mut store, resolver, id) = harness();
        run(&mut store, &resolver, r#"set_status "a" --key=one"#);
        run(&mut store, &resolver, r#"set_status "b" --key=two"#);
        run(&mut store, &resolver, "clear_status");
        assert!(store.get(id).unwrap().status.is_empty());
    }

    #[test]
    fn a_log_line_containing_a_double_dash_keeps_its_routing_options() {
        // `log` parses in NoStop mode. In StopAtDoubleDash a line like "built -- see log" would
        // swallow `--tab=` and the entry would land on the wrong workspace.
        let (mut store, resolver, id) = harness();
        run(&mut store, &resolver, r#"log "built -- see log" --tab=0"#);
        assert_eq!(store.get(id).unwrap().log, vec!["built -- see log".to_owned()]);
    }

    #[test]
    fn the_no_stop_commands_are_exactly_those_whose_text_can_contain_dashes() {
        for command in ["log", "report_meta_block", "report_pr", "report_review", "set_status"] {
            assert_eq!(option_mode_for(command), OptionMode::NoStop, "{command}");
        }
        for command in ["report_pwd", "ports_kick", "clear_log"] {
            assert_eq!(
                option_mode_for(command),
                OptionMode::StopAtDoubleDash,
                "{command}"
            );
        }
    }

    #[test]
    fn progress_accepts_both_positional_and_option_totals() {
        let (mut store, resolver, id) = harness();
        run(&mut store, &resolver, "set_progress 1 4");
        assert_eq!(store.get(id).unwrap().progress.unwrap().fraction(), Some(0.25));
        run(&mut store, &resolver, "set_progress 3 --total=4");
        assert_eq!(store.get(id).unwrap().progress.unwrap().fraction(), Some(0.75));
    }

    #[test]
    fn progress_without_a_total_is_indeterminate_not_zero_percent() {
        let (mut store, resolver, id) = harness();
        run(&mut store, &resolver, "set_progress 5");
        assert_eq!(store.get(id).unwrap().progress.unwrap().fraction(), None);
    }

    #[test]
    fn invalid_progress_is_an_error_not_a_silent_zero() {
        let (mut store, resolver, _) = harness();
        assert_eq!(
            run(&mut store, &resolver, "set_progress notanumber"),
            V1Response::Error("Missing or invalid progress".to_owned())
        );
    }

    #[test]
    fn agent_hibernation_defaults_to_hibernated_when_given_no_value() {
        // The wrapper scripts call it bare when putting an agent to sleep.
        let (mut store, resolver, id) = harness();
        run(&mut store, &resolver, "agent_hibernation");
        assert!(store.get(id).unwrap().hibernated);
        run(&mut store, &resolver, "agent_hibernation 0");
        assert!(!store.get(id).unwrap().hibernated);
    }

    #[test]
    fn agent_pids_are_keyed_so_several_agents_coexist() {
        let (mut store, resolver, id) = harness();
        run(&mut store, &resolver, "set_agent_pid --key=claude 1234");
        run(&mut store, &resolver, "set_agent_pid --key=codex 5678");
        let pids = store.get(id).unwrap().agent_pids.clone();
        assert_eq!(pids.get("claude"), Some(&1234));
        assert_eq!(pids.get("codex"), Some(&5678));
        run(&mut store, &resolver, "clear_agent_pid --key=claude");
        assert!(!store.get(id).unwrap().agent_pids.contains_key("claude"));
        assert!(store.get(id).unwrap().agent_pids.contains_key("codex"));
    }

    #[test]
    fn list_commands_render_their_contents() {
        let (mut store, resolver, _) = harness();
        run(&mut store, &resolver, r#"set_status "a" --key=one"#);
        assert_eq!(
            run(&mut store, &resolver, "list_status"),
            V1Response::Ok(Some("one=a".to_owned()))
        );
        run(&mut store, &resolver, r#"log "first""#);
        run(&mut store, &resolver, r#"log "second""#);
        assert_eq!(
            run(&mut store, &resolver, "list_log"),
            V1Response::Ok(Some("first\nsecond".to_owned()))
        );
    }

    #[test]
    fn an_unrelated_command_falls_through_rather_than_erroring() {
        // So the caller can try another family. Reporting an error here would make every non-sidebar
        // v1 command look like a sidebar failure.
        let (mut store, resolver, _) = harness();
        let request = parse("read_screen", OptionMode::StopAtDoubleDash).unwrap();
        assert!(handle(&request, &mut store, &resolver).is_none());
    }

    #[test]
    fn an_index_tab_addresses_the_right_workspace() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let resolver = StaticResolver {
            workspaces: vec![a, b],
            selected: 0,
        };
        let mut store = SidebarStore::new();
        run(&mut store, &resolver, "report_pwd /second --tab=1");
        assert_eq!(store.get(b).unwrap().cwd.as_deref(), Some("/second"));
        assert!(store.get(a).is_none());
    }

    #[test]
    fn an_out_of_range_index_is_not_found() {
        let (mut store, resolver, _) = harness();
        assert_eq!(
            run(&mut store, &resolver, "report_pwd /x --tab=9"),
            V1Response::Error("Tab not found".to_owned())
        );
    }

    #[test]
    fn every_sidebar_telemetry_command_is_handled() {
        // Reads the extracted contract rather than a hand-written list, so a command added upstream
        // shows up here as a failure instead of silently falling through to "unhandled".
        let catalogue = include_str!("../../../contracts/v1-commands.tsv");
        let mut unhandled = Vec::new();
        for line in catalogue.lines().skip(1) {
            let mut fields = line.split('\t');
            let (Some(command), Some(group)) = (fields.next(), fields.next()) else {
                continue;
            };
            if group != "sidebarTelemetryV1Commands" {
                continue;
            }
            let (mut store, resolver, _) = harness();
            let request = parse(
                &format!("{command} placeholder --key=k"),
                option_mode_for(command),
            )
            .expect("parse");
            if handle(&request, &mut store, &resolver).is_none() {
                unhandled.push(command.to_owned());
            }
        }
        assert!(unhandled.is_empty(), "unhandled telemetry commands: {unhandled:?}");
    }
}
