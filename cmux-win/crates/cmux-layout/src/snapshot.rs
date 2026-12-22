//! The persisted layout format — byte-compatible with the macOS app.
//!
//! ADR 0003 binding condition 7. `SessionWorkspaceLayoutSnapshot` has a **hand-written** `Codable`
//! conformance, not Swift's synthesised one, so the wire shape is:
//!
//! ```json
//! {"type":"split","split":{"orientation":"horizontal","dividerPosition":0.5,"first":{…},"second":{…}}}
//! {"type":"pane","pane":{"panelIds":["…"],"selectedPanelId":"…","isFullWidthTabMode":false}}
//! ```
//!
//! A `type` discriminator **plus** a payload nested under a key named after the variant. Serde has no
//! built-in representation for that — `tag` inlines the payload, and `tag` + `content` requires a
//! single fixed content key. Hence the explicit [`LayoutNode`] wrapper with two optional payloads and
//! `skip_serializing_if`, which emits exactly one of them.
//!
//! Three details that are easy to get wrong and are pinned by tests here:
//!
//! - **`isFullWidthTabMode` is `Bool?`** — "nil for older snapshots". Omitting it must stay legal, so
//!   it is `Option<bool>` and is skipped when absent rather than written as `false`.
//! - **Split ids are not persisted.** They are reallocated on restore.
//! - **`dividerPosition` is a `Double`**, so the in-memory divider is `f64`. Narrowing to `f32` would
//!   lose precision on every save/restore cycle.

use serde::{Deserialize, Serialize};

use crate::controller::SplitPolicy;
use crate::{Node, Orientation, Pane, PaneId, PanelId, SplitController, SplitId};

/// `SessionSplitOrientation` — a lowercase string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SnapshotOrientation {
    /// Children arranged left to right.
    Horizontal,
    /// Children arranged top to bottom.
    Vertical,
}

impl From<Orientation> for SnapshotOrientation {
    fn from(value: Orientation) -> Self {
        match value {
            Orientation::Horizontal => Self::Horizontal,
            Orientation::Vertical => Self::Vertical,
        }
    }
}

impl From<SnapshotOrientation> for Orientation {
    fn from(value: SnapshotOrientation) -> Self {
        match value {
            SnapshotOrientation::Horizontal => Self::Horizontal,
            SnapshotOrientation::Vertical => Self::Vertical,
        }
    }
}

/// `SessionPaneLayoutSnapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneSnapshot {
    /// Panel identities in tab-strip order, as UUID strings.
    pub panel_ids: Vec<String>,
    /// The selected panel, or `None` for an empty pane.
    pub selected_panel_id: Option<String>,
    /// `nil` in snapshots written before the field existed — so it must stay omittable.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub is_full_width_tab_mode: Option<bool>,
}

/// `SessionSplitLayoutSnapshot`. Note the absence of a split id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitSnapshot {
    pub orientation: SnapshotOrientation,
    /// Fraction of the parent given to `first`. `Double` on the Swift side.
    pub divider_position: f64,
    pub first: Box<LayoutNode>,
    pub second: Box<LayoutNode>,
}

/// `SessionWorkspaceLayoutSnapshot` — the tagged node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutNode {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub pane: Option<PaneSnapshot>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub split: Option<SplitSnapshot>,
}

impl LayoutNode {
    pub fn pane(pane: PaneSnapshot) -> Self {
        Self {
            kind: "pane".into(),
            pane: Some(pane),
            split: None,
        }
    }

    pub fn split(split: SplitSnapshot) -> Self {
        Self {
            kind: "split".into(),
            pane: None,
            split: Some(split),
        }
    }
}

/// Why a snapshot could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotError {
    /// `type` was neither `pane` nor `split`.
    UnknownNodeType(String),
    /// The `type` discriminator did not match the payload present.
    MissingPayload(String),
    /// A panel id was not a parseable UUID.
    BadPanelId(String),
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownNodeType(t) => write!(f, "unsupported layout node type: {t}"),
            Self::MissingPayload(t) => write!(f, "node declared type {t} but carries no payload"),
            Self::BadPanelId(id) => write!(f, "panel id is not a UUID: {id}"),
        }
    }
}

impl std::error::Error for SnapshotError {}

/// Format a panel id as a hyphenated lowercase UUID, which is what Swift's `UUID` encodes to.
fn panel_to_uuid(panel: PanelId) -> String {
    let b = panel.0.to_be_bytes();
    let hex: String = b.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Parse a hyphenated UUID back to a panel id.
fn uuid_to_panel(text: &str) -> Result<PanelId, SnapshotError> {
    let hex: String = text.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 {
        return Err(SnapshotError::BadPanelId(text.to_string()));
    }
    u128::from_str_radix(&hex, 16)
        .map(PanelId)
        .map_err(|_| SnapshotError::BadPanelId(text.to_string()))
}

impl SplitController {
    /// Capture the tree in the persisted format.
    pub fn snapshot(&self) -> Option<LayoutNode> {
        self.root().map(|root| self.node_to_snapshot(root))
    }

    fn node_to_snapshot(&self, node: &Node) -> LayoutNode {
        match node {
            Node::Leaf(pane) => LayoutNode::pane(PaneSnapshot {
                panel_ids: pane.panel_ids.iter().copied().map(panel_to_uuid).collect(),
                selected_panel_id: pane.selected.map(panel_to_uuid),
                // Only written when set, mirroring the macOS app: an absent value means "default",
                // not "false".
                is_full_width_tab_mode: self
                    .full_width_tab_mode(pane.id)
                    .then_some(true),
            }),
            Node::Split {
                orientation,
                divider,
                first,
                second,
                ..
            } => LayoutNode::split(SplitSnapshot {
                orientation: (*orientation).into(),
                divider_position: *divider,
                first: Box::new(self.node_to_snapshot(first)),
                second: Box::new(self.node_to_snapshot(second)),
            }),
        }
    }

    /// Rebuild a controller from a snapshot.
    ///
    /// Pane and split ids are **reallocated** — the snapshot does not carry them, by design.
    pub fn restore(snapshot: &LayoutNode, policy: SplitPolicy) -> Result<Self, SnapshotError> {
        let mut next_pane = 1u64;
        let mut next_split = 1u64;
        let mut full_width = Vec::new();
        let root = build(snapshot, &mut next_pane, &mut next_split, &mut full_width)?;
        let focused = root.pane_ids().first().copied();

        let mut controller = Self::empty(policy);
        controller.adopt(root, focused, next_pane, next_split);
        for pane in full_width {
            let _ = controller.set_full_width_tab_mode(pane, true);
        }
        Ok(controller)
    }
}

fn build(
    node: &LayoutNode,
    next_pane: &mut u64,
    next_split: &mut u64,
    full_width: &mut Vec<PaneId>,
) -> Result<Node, SnapshotError> {
    match node.kind.as_str() {
        "pane" => {
            let snapshot = node
                .pane
                .as_ref()
                .ok_or_else(|| SnapshotError::MissingPayload("pane".into()))?;
            let id = PaneId(*next_pane);
            *next_pane += 1;

            let panel_ids = snapshot
                .panel_ids
                .iter()
                .map(|s| uuid_to_panel(s))
                .collect::<Result<Vec<_>, _>>()?;
            let selected = snapshot
                .selected_panel_id
                .as_ref()
                .map(|s| uuid_to_panel(s))
                .transpose()?;

            if snapshot.is_full_width_tab_mode == Some(true) {
                full_width.push(id);
            }
            Ok(Node::Leaf(Pane {
                id,
                panel_ids,
                selected,
            }))
        }
        "split" => {
            let snapshot = node
                .split
                .as_ref()
                .ok_or_else(|| SnapshotError::MissingPayload("split".into()))?;
            let id = SplitId(*next_split);
            *next_split += 1;
            // Children before the parent so ids ascend in spatial order, matching a fresh tree.
            let first = build(&snapshot.first, next_pane, next_split, full_width)?;
            let second = build(&snapshot.second, next_pane, next_split, full_width)?;
            Ok(Node::Split {
                id,
                orientation: snapshot.orientation.into(),
                divider: snapshot.divider_position,
                first: Box::new(first),
                second: Box::new(second),
            })
        }
        other => Err(SnapshotError::UnknownNodeType(other.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn controller() -> SplitController {
        SplitController::new(PanelId(1), SplitPolicy::default())
    }

    /// The exact wire shape, written by hand from the Swift `encode(to:)`.
    ///
    /// This is the golden fixture ADR 0003 binding condition 7 asks for: if our serde types drift
    /// from the macOS format, this fails.
    const GOLDEN: &str = r#"{
      "type": "split",
      "split": {
        "orientation": "horizontal",
        "dividerPosition": 0.5,
        "first": {
          "type": "pane",
          "pane": {
            "panelIds": ["00000000-0000-0000-0000-000000000001"],
            "selectedPanelId": "00000000-0000-0000-0000-000000000001"
          }
        },
        "second": {
          "type": "pane",
          "pane": {
            "panelIds": ["00000000-0000-0000-0000-000000000002"],
            "selectedPanelId": "00000000-0000-0000-0000-000000000002",
            "isFullWidthTabMode": true
          }
        }
      }
    }"#;

    #[test]
    fn the_macos_wire_format_parses() {
        let node: LayoutNode = serde_json::from_str(GOLDEN).expect("golden fixture must parse");
        assert_eq!(node.kind, "split");
        let split = node.split.as_ref().expect("split payload");
        assert_eq!(split.orientation, SnapshotOrientation::Horizontal);
        assert_eq!(split.divider_position, 0.5);
        assert_eq!(split.first.kind, "pane");
        assert_eq!(
            split.second.pane.as_ref().unwrap().is_full_width_tab_mode,
            Some(true)
        );
    }

    #[test]
    fn golden_fixture_round_trips_through_a_controller() {
        let node: LayoutNode = serde_json::from_str(GOLDEN).expect("parse");
        let controller = SplitController::restore(&node, SplitPolicy::default()).expect("restore");

        assert_eq!(controller.all_pane_ids().len(), 2);
        let again = controller.snapshot().expect("snapshot");
        assert_eq!(again, node, "round-trip must be lossless");
    }

    #[test]
    fn serialisation_emits_exactly_one_payload_key() {
        // Swift reads `type` then the matching key; emitting both (or a null) would be wrong shape.
        let controller = controller();
        let node = controller.snapshot().expect("snapshot");
        let json = serde_json::to_value(&node).expect("serialize");
        let object = json.as_object().expect("object");
        assert_eq!(object.get("type").unwrap(), "pane");
        assert!(object.contains_key("pane"));
        assert!(
            !object.contains_key("split"),
            "absent payload must be skipped, not null: {json}"
        );
    }

    #[test]
    fn full_width_tab_mode_is_omitted_when_unset() {
        // "nil for older snapshots" — writing `false` would change the meaning.
        let controller = controller();
        let node = controller.snapshot().expect("snapshot");
        let json = serde_json::to_value(&node).expect("serialize");
        let pane = json.get("pane").unwrap().as_object().unwrap();
        assert!(
            !pane.contains_key("isFullWidthTabMode"),
            "unset flag must be omitted: {json}"
        );
    }

    #[test]
    fn full_width_tab_mode_survives_a_round_trip() {
        let mut controller = controller();
        controller.set_full_width_tab_mode(PaneId(1), true).unwrap();
        let node = controller.snapshot().expect("snapshot");

        let restored = SplitController::restore(&node, SplitPolicy::default()).expect("restore");
        let pane = restored.all_pane_ids()[0];
        assert!(restored.full_width_tab_mode(pane));
    }

    #[test]
    fn a_deep_tree_round_trips() {
        let mut c = controller();
        let second = c
            .split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        c.split_pane(second, Orientation::Vertical, PanelId(3), false)
            .unwrap();
        c.set_divider_position(SplitId(1), 0.33).unwrap();

        let node = c.snapshot().expect("snapshot");
        let json = serde_json::to_string(&node).expect("serialize");
        let parsed: LayoutNode = serde_json::from_str(&json).expect("parse");
        let restored = SplitController::restore(&parsed, SplitPolicy::default()).expect("restore");

        assert_eq!(restored.all_pane_ids().len(), 3);
        assert_eq!(restored.snapshot().expect("re-snapshot"), node);
    }

    #[test]
    fn divider_precision_survives_as_f64() {
        // The persisted field is a Double; narrowing to f32 loses this on every save.
        let mut c = controller();
        c.split_pane(PaneId(1), Orientation::Horizontal, PanelId(2), false)
            .unwrap();
        let precise = 0.123_456_789_012_345_67_f64;
        c.set_divider_position(SplitId(1), precise).unwrap();

        let json = serde_json::to_string(&c.snapshot().unwrap()).unwrap();
        let parsed: LayoutNode = serde_json::from_str(&json).unwrap();
        let divider = parsed.split.unwrap().divider_position;
        assert_eq!(divider, precise, "f64 precision must survive JSON");
    }

    #[test]
    fn tab_order_and_selection_survive() {
        let mut c = controller();
        c.create_tab(PaneId(1), PanelId(7)).unwrap();
        c.create_tab(PaneId(1), PanelId(9)).unwrap();
        c.select_tab(PaneId(1), PanelId(7)).unwrap();

        let node = c.snapshot().unwrap();
        let restored = SplitController::restore(&node, SplitPolicy::default()).unwrap();
        let pane = restored.all_pane_ids()[0];
        assert_eq!(
            restored.tabs(pane).unwrap(),
            vec![PanelId(1), PanelId(7), PanelId(9)],
            "tab-strip order is persisted"
        );
        assert_eq!(restored.selected_tab(pane).unwrap(), Some(PanelId(7)));
    }

    #[test]
    fn uuid_formatting_matches_swift() {
        assert_eq!(
            panel_to_uuid(PanelId(1)),
            "00000000-0000-0000-0000-000000000001"
        );
        assert_eq!(
            uuid_to_panel("00000000-0000-0000-0000-000000000001").unwrap(),
            PanelId(1)
        );
        // Swift writes uppercase UUIDs; parsing must accept either.
        assert_eq!(
            uuid_to_panel("0000000A-0000-0000-0000-00000000000F").unwrap(),
            PanelId(0x0000_000A_0000_0000_0000_0000_0000_000F)
        );
    }

    #[test]
    fn malformed_snapshots_are_rejected_not_panicked() {
        let unknown = LayoutNode {
            kind: "canvas".into(),
            pane: None,
            split: None,
        };
        assert!(matches!(
            SplitController::restore(&unknown, SplitPolicy::default()),
            Err(SnapshotError::UnknownNodeType(_))
        ));

        let mismatched = LayoutNode {
            kind: "split".into(),
            pane: None,
            split: None,
        };
        assert!(matches!(
            SplitController::restore(&mismatched, SplitPolicy::default()),
            Err(SnapshotError::MissingPayload(_))
        ));

        let bad_uuid = LayoutNode::pane(PaneSnapshot {
            panel_ids: vec!["not-a-uuid".into()],
            selected_panel_id: None,
            is_full_width_tab_mode: None,
        });
        assert!(matches!(
            SplitController::restore(&bad_uuid, SplitPolicy::default()),
            Err(SnapshotError::BadPanelId(_))
        ));
    }
}
