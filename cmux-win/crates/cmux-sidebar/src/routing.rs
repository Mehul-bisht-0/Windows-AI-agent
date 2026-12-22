//! Which workspace and surface a v1 telemetry command addresses.
//!
//! Ports `SidebarMutationTabTarget.swift` and `SidebarMetadataArgumentParser`'s
//! `parseMutationTabTarget` / `parseOptionalPanelId`.
//!
//! The error strings here are **verbatim** from the Swift, down to the em dash. They are what the
//! bash, zsh, fish and nushell integrations already in `cmux-src` see on the wire, and at least one
//! of those scripts branches on the text.

use cmux_control_v1::V1Request;
use uuid::Uuid;

/// Which workspace a mutation addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabTarget {
    /// No `--tab`: the currently selected workspace.
    Selected,
    /// `--tab=<uuid>`: this workspace, searching **every window** — not just the local one, because
    /// a report can arrive from a shell in a different window than the one currently focused.
    Workspace(Uuid),
    /// `--tab=<n>`: the workspace at this **zero-based** index in the local window.
    Index(usize),
}

/// A parsed `--tab`, or the verbatim error to return.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabResolution {
    /// The target, or `None` when `error` is set.
    pub target: Option<TabTarget>,
    /// The verbatim legacy error string.
    pub error: Option<String>,
}

/// Parse `--tab`.
///
/// Note the asymmetry with [`optional_panel_id`]: a malformed `--tab` is `Tab not found`, not
/// `Invalid tab id`. The Swift makes no such distinction here and neither does this.
pub fn tab_target(request: &V1Request) -> TabResolution {
    let Some(raw) = request.option("tab") else {
        return TabResolution {
            target: Some(TabTarget::Selected),
            error: None,
        };
    };
    let value = raw.trim();
    if value.is_empty() {
        return TabResolution {
            target: None,
            error: Some("ERROR: Tab not found".to_owned()),
        };
    }
    if let Ok(uuid) = Uuid::parse_str(value) {
        return TabResolution {
            target: Some(TabTarget::Workspace(uuid)),
            error: None,
        };
    }
    // A non-negative integer is an index. `-1` is neither a UUID nor a valid index, so it falls
    // through to the not-found error rather than silently addressing the selected workspace.
    if let Ok(index) = value.parse::<usize>() {
        return TabResolution {
            target: Some(TabTarget::Index(index)),
            error: None,
        };
    }
    TabResolution {
        target: None,
        error: Some("ERROR: Tab not found".to_owned()),
    }
}

/// A parsed `--panel` / `--surface`, or the verbatim error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelResolution {
    /// The surface id. `None` with no error means the option was absent, which is legal — the
    /// command then addresses the workspace rather than one surface.
    pub panel_id: Option<Uuid>,
    /// The verbatim legacy error string.
    pub error: Option<String>,
}

/// Parse `--panel`, falling back to `--surface`.
///
/// `usage` is interpolated into the missing-id error exactly as the Swift does.
pub fn optional_panel_id(request: &V1Request, usage: &str) -> PanelResolution {
    // `--panel` wins when both are present; `--surface` is the alias, not the primary.
    let Some(raw) = request.option("panel").or_else(|| request.option("surface")) else {
        return PanelResolution {
            panel_id: None,
            error: None,
        };
    };
    let value = raw.trim();
    if value.is_empty() {
        return PanelResolution {
            panel_id: None,
            // The em dash is verbatim from the Swift. Do not "normalise" it to a hyphen.
            error: Some(format!("ERROR: Missing panel id — usage: {usage}")),
        };
    }
    match Uuid::parse_str(value) {
        Ok(uuid) => PanelResolution {
            panel_id: Some(uuid),
            error: None,
        },
        Err(_) => PanelResolution {
            panel_id: None,
            error: Some(format!("ERROR: Invalid panel id '{value}'")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cmux_control_v1::{parse, OptionMode};

    fn request(line: &str) -> V1Request {
        parse(line, OptionMode::StopAtDoubleDash).unwrap()
    }

    #[test]
    fn no_tab_option_addresses_the_selected_workspace() {
        // Shell integration fires most reports with no `--tab` at all.
        let resolution = tab_target(&request("report_pwd /x"));
        assert_eq!(resolution.target, Some(TabTarget::Selected));
        assert!(resolution.error.is_none());
    }

    #[test]
    fn a_uuid_tab_addresses_that_workspace_across_every_window() {
        let id = Uuid::new_v4();
        let resolution = tab_target(&request(&format!("report_pwd /x --tab={id}")));
        assert_eq!(resolution.target, Some(TabTarget::Workspace(id)));
    }

    #[test]
    fn a_non_negative_integer_tab_is_a_zero_based_index() {
        assert_eq!(
            tab_target(&request("report_pwd /x --tab=0")).target,
            Some(TabTarget::Index(0))
        );
        assert_eq!(
            tab_target(&request("report_pwd /x --tab=3")).target,
            Some(TabTarget::Index(3))
        );
    }

    #[test]
    fn a_negative_or_garbage_tab_is_not_found_rather_than_selected() {
        // The dangerous alternative would be falling back to the selected workspace, which would
        // apply a report meant for one workspace to whichever is focused.
        for value in ["-1", "abc", "1.5", "0x2", " "] {
            let resolution = tab_target(&request(&format!("report_pwd /x --tab={value}")));
            assert_eq!(resolution.target, None, "{value:?}");
            assert_eq!(resolution.error.as_deref(), Some("ERROR: Tab not found"), "{value:?}");
        }
    }

    #[test]
    fn an_empty_tab_value_is_not_found() {
        // `--tab=` with nothing after it: the integration produced an empty variable, which must not
        // silently become "the selected workspace".
        let resolution = tab_target(&request("report_pwd /x --tab="));
        assert_eq!(resolution.error.as_deref(), Some("ERROR: Tab not found"));
    }

    #[test]
    fn a_tab_value_is_trimmed_before_parsing() {
        let id = Uuid::new_v4();
        let resolution = tab_target(&request(&format!(r#"report_pwd /x --tab=" {id} ""#)));
        assert_eq!(resolution.target, Some(TabTarget::Workspace(id)));
    }

    #[test]
    fn an_absent_panel_is_legal_and_not_an_error() {
        // The command then addresses the workspace rather than one surface.
        let resolution = optional_panel_id(&request("set_status busy"), "set_status <text>");
        assert_eq!(resolution.panel_id, None);
        assert!(resolution.error.is_none());
    }

    #[test]
    fn surface_is_an_alias_for_panel_and_panel_wins() {
        let panel = Uuid::new_v4();
        let surface = Uuid::new_v4();
        assert_eq!(
            optional_panel_id(&request(&format!("x --surface={surface}")), "u").panel_id,
            Some(surface)
        );
        assert_eq!(
            optional_panel_id(
                &request(&format!("x --panel={panel} --surface={surface}")),
                "u"
            )
            .panel_id,
            Some(panel),
            "--panel is the primary spelling"
        );
    }

    #[test]
    fn an_empty_panel_reports_the_usage_verbatim() {
        // Including the em dash. A script that greps for this string would break on a hyphen.
        let resolution = optional_panel_id(&request("set_status busy --panel="), "set_status <text>");
        assert_eq!(
            resolution.error.as_deref(),
            Some("ERROR: Missing panel id — usage: set_status <text>")
        );
        assert!(resolution.error.unwrap().contains('\u{2014}'), "em dash, not hyphen");
    }

    #[test]
    fn a_non_uuid_panel_echoes_the_value_it_rejected() {
        let resolution = optional_panel_id(&request("x --panel=not-a-uuid"), "u");
        assert_eq!(
            resolution.error.as_deref(),
            Some("ERROR: Invalid panel id 'not-a-uuid'")
        );
        assert_eq!(resolution.panel_id, None);
    }

    #[test]
    fn a_malformed_panel_and_a_malformed_tab_report_differently() {
        // Deliberate asymmetry in the Swift: a bad tab is "not found", a bad panel is "invalid". A
        // script can tell "that workspace is gone" from "you sent me nonsense".
        let bad_tab = tab_target(&request("x --tab=zzz"));
        let bad_panel = optional_panel_id(&request("x --panel=zzz"), "u");
        assert_eq!(bad_tab.error.as_deref(), Some("ERROR: Tab not found"));
        assert_eq!(
            bad_panel.error.as_deref(),
            Some("ERROR: Invalid panel id 'zzz'")
        );
    }
}
