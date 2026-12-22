//! Desugaring `cmux.json`'s n-ary layouts into the binary tree.
//!
//! ADR 0003 binding condition 6. `cmux.json` lets a workspace declare a layout as a list of children:
//!
//! ```json
//! { "direction": "horizontal", "children": [ {...}, {...}, {...} ] }
//! ```
//!
//! but the persisted tree — and the macOS app — are strictly **binary**. The two are reconciled by a
//! right fold: `[a, b, c]` becomes `split(a, split(b, c))`.
//!
//! ## The lossy part, stated plainly
//!
//! A right fold cannot give three children equal thirds with a single ratio per node. It gives
//! `1/3` at the outer split and `1/2` at the inner one, which *renders* as three equal columns — but
//! dragging the first divider then resizes child 1 against **children 2 and 3 together**, which is
//! not what someone who wrote three equal children expects.
//!
//! That is inherent to binary splits, not a bug in this code, and the macOS app has the same
//! property. It is documented here and pinned by [`tests::three_children_render_equal_but_resize_as_nested`]
//! so nobody later "fixes" the ratios and breaks the rendering.

use serde::{Deserialize, Serialize};

use crate::{Node, Orientation, Pane, PaneId, PanelId, SplitId};

/// A node in a `cmux.json` layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ConfigLayout {
    /// An interior node with two or more children.
    Split {
        direction: ConfigDirection,
        children: Vec<ConfigLayout>,
    },
    /// A leaf: one pane, described by whatever surfaces it should hold.
    Pane {
        /// Surfaces the pane opens with. Only the count matters to layout.
        #[serde(default)]
        surfaces: Vec<ConfigSurface>,
    },
}

/// `horizontal` places children left-to-right; `vertical` stacks them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConfigDirection {
    Horizontal,
    Vertical,
}

impl From<ConfigDirection> for Orientation {
    fn from(value: ConfigDirection) -> Self {
        match value {
            ConfigDirection::Horizontal => Orientation::Horizontal,
            ConfigDirection::Vertical => Orientation::Vertical,
        }
    }
}

/// A surface declaration. Layout only needs to know one exists.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigSurface {
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

/// What a desugared layout asks the caller to create.
#[derive(Debug, Clone, PartialEq)]
pub struct DesugaredLayout {
    pub root: Node,
    /// Per pane, in spatial order, the surfaces it should open with.
    pub surfaces: Vec<(PaneId, Vec<ConfigSurface>)>,
}

/// Why a config layout could not be desugared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// A split with fewer than two children has no meaning.
    SplitNeedsTwoChildren(usize),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SplitNeedsTwoChildren(n) => {
                write!(f, "a split needs at least two children, got {n}")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

impl ConfigLayout {
    /// Fold an n-ary config layout into the binary tree.
    pub fn desugar(&self) -> Result<DesugaredLayout, ConfigError> {
        let mut next_pane = 1u64;
        let mut next_split = 1u64;
        let mut surfaces = Vec::new();
        let root = fold(self, &mut next_pane, &mut next_split, &mut surfaces)?;
        Ok(DesugaredLayout { root, surfaces })
    }
}

fn fold(
    layout: &ConfigLayout,
    next_pane: &mut u64,
    next_split: &mut u64,
    surfaces: &mut Vec<(PaneId, Vec<ConfigSurface>)>,
) -> Result<Node, ConfigError> {
    match layout {
        ConfigLayout::Pane {
            surfaces: declared,
        } => {
            let id = PaneId(*next_pane);
            *next_pane += 1;
            // A pane is never empty, so a declaration with no surfaces still gets one panel.
            let panel = PanelId(u128::from(id.0));
            surfaces.push((id, declared.clone()));
            Ok(Node::Leaf(Pane::new(id, panel)))
        }
        ConfigLayout::Split {
            direction,
            children,
        } => {
            if children.len() < 2 {
                return Err(ConfigError::SplitNeedsTwoChildren(children.len()));
            }
            fold_children(
                *direction,
                children,
                next_pane,
                next_split,
                surfaces,
            )
        }
    }
}

/// Right fold: `[a, b, c]` → `split(a, split(b, c))`.
///
/// The ratio at each level is `1 / remaining`, which makes every child the same size on first
/// render — `1/3` then `1/2` for three children.
fn fold_children(
    direction: ConfigDirection,
    children: &[ConfigLayout],
    next_pane: &mut u64,
    next_split: &mut u64,
    surfaces: &mut Vec<(PaneId, Vec<ConfigSurface>)>,
) -> Result<Node, ConfigError> {
    let (head, tail) = children.split_first().expect("checked non-empty");
    let first = fold(head, next_pane, next_split, surfaces)?;
    if tail.is_empty() {
        return Ok(first);
    }

    let id = SplitId(*next_split);
    *next_split += 1;
    let second = fold_children(direction, tail, next_pane, next_split, surfaces)?;

    Ok(Node::Split {
        id,
        orientation: direction.into(),
        // `1 / n` gives the head its equal share of what remains.
        divider: 1.0 / children.len() as f64,
        first: Box::new(first),
        second: Box::new(second),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rect;

    fn pane() -> ConfigLayout {
        ConfigLayout::Pane {
            surfaces: Vec::new(),
        }
    }

    #[test]
    fn a_single_pane_desugars_to_a_leaf() {
        let result = pane().desugar().expect("desugar");
        assert!(matches!(result.root, Node::Leaf(_)));
        assert_eq!(result.surfaces.len(), 1);
    }

    #[test]
    fn two_children_become_one_split() {
        let layout = ConfigLayout::Split {
            direction: ConfigDirection::Horizontal,
            children: vec![pane(), pane()],
        };
        let result = layout.desugar().expect("desugar");
        match &result.root {
            Node::Split {
                orientation,
                divider,
                ..
            } => {
                assert_eq!(*orientation, Orientation::Horizontal);
                assert_eq!(*divider, 0.5);
            }
            other => panic!("expected a split, got {other:?}"),
        }
    }

    /// The documented trade-off: equal on screen, nested when resized.
    #[test]
    fn three_children_render_equal_but_resize_as_nested() {
        let layout = ConfigLayout::Split {
            direction: ConfigDirection::Horizontal,
            children: vec![pane(), pane(), pane()],
        };
        let result = layout.desugar().expect("desugar");

        // Equal thirds on screen.
        let widths: Vec<i32> = {
            let laid = result.root.layout(Rect::new(0, 0, 900, 300));
            let mut v: Vec<_> = laid.into_iter().collect();
            v.sort_by_key(|(id, _)| *id);
            v.into_iter().map(|(_, r)| r.width).collect()
        };
        assert_eq!(widths, vec![300, 300, 300], "three equal columns");

        // But the structure is nested, so divider 1 governs child 1 against children 2+3.
        match &result.root {
            Node::Split {
                divider, second, ..
            } => {
                assert!((*divider - 1.0 / 3.0).abs() < 1e-12);
                assert!(
                    matches!(**second, Node::Split { .. }),
                    "the tail must stay nested — this is the lossy part"
                );
            }
            other => panic!("expected a split, got {other:?}"),
        }
    }

    #[test]
    fn four_children_also_tile_equally() {
        let layout = ConfigLayout::Split {
            direction: ConfigDirection::Vertical,
            children: vec![pane(), pane(), pane(), pane()],
        };
        let result = layout.desugar().expect("desugar");
        let laid = result.root.layout(Rect::new(0, 0, 400, 800));
        let heights: Vec<i32> = laid.values().map(|r| r.height).collect();
        assert_eq!(heights, vec![200, 200, 200, 200]);
    }

    #[test]
    fn nested_directions_are_preserved() {
        let layout = ConfigLayout::Split {
            direction: ConfigDirection::Horizontal,
            children: vec![
                pane(),
                ConfigLayout::Split {
                    direction: ConfigDirection::Vertical,
                    children: vec![pane(), pane()],
                },
            ],
        };
        let result = layout.desugar().expect("desugar");
        let laid = result.root.layout(Rect::new(0, 0, 800, 600));
        assert_eq!(laid.len(), 3);
        // Left column full height; right column split in two.
        let left = laid[&PaneId(1)];
        assert_eq!(left.height, 600);
        assert_eq!(left.width, 400);
    }

    #[test]
    fn a_split_with_one_child_is_rejected() {
        let layout = ConfigLayout::Split {
            direction: ConfigDirection::Horizontal,
            children: vec![pane()],
        };
        assert_eq!(
            layout.desugar(),
            Err(ConfigError::SplitNeedsTwoChildren(1))
        );
    }

    #[test]
    fn surfaces_are_reported_per_pane_in_spatial_order() {
        let terminal = ConfigLayout::Pane {
            surfaces: vec![ConfigSurface {
                kind: Some("terminal".into()),
                command: Some("bun dev".into()),
                url: None,
            }],
        };
        let browser = ConfigLayout::Pane {
            surfaces: vec![ConfigSurface {
                kind: Some("browser".into()),
                command: None,
                url: Some("http://localhost:3000".into()),
            }],
        };
        let layout = ConfigLayout::Split {
            direction: ConfigDirection::Horizontal,
            children: vec![terminal, browser],
        };

        let result = layout.desugar().expect("desugar");
        assert_eq!(result.surfaces.len(), 2);
        assert_eq!(
            result.surfaces[0].1[0].command.as_deref(),
            Some("bun dev")
        );
        assert_eq!(
            result.surfaces[1].1[0].url.as_deref(),
            Some("http://localhost:3000")
        );
    }

    /// The example from study doc 02 §5, parsed verbatim.
    #[test]
    fn the_documented_cmux_json_example_parses_and_desugars() {
        let json = r#"{
          "direction": "horizontal",
          "children": [
            { "surfaces": [{ "type": "terminal", "command": "bun dev" }] },
            { "surfaces": [{ "type": "browser", "url": "http://localhost:3000" }] }
          ]
        }"#;
        let layout: ConfigLayout = serde_json::from_str(json).expect("parse");
        let result = layout.desugar().expect("desugar");
        assert_eq!(result.surfaces.len(), 2);

        let laid = result.root.layout(Rect::new(0, 0, 1000, 600));
        assert_eq!(laid.len(), 2);
        assert!(laid.values().all(|r| r.width == 500));
    }
}
