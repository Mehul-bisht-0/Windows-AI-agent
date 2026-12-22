# ADR 0003 — How is the split tree implemented and persisted?

- **Sprint:** 2 — Shell: windows, workspaces, splits
- **Date:** 2026-12-16
- **Status:** accepted
- **Reversal cost:** **low** — ~300 lines behind a trait; the persisted shape is the only thing that must not move.

## Binding constraints

- (a) `SessionSplitContainerLayoutCodec` round-trips, including snapshot-vs-live reconciliation.
- (b) Socket `surface.split` and the split shortcut converge on one code path.
- (c) The `pane.*` socket namespace.
- (d) Directional focus movement.

## Candidate slate

| | Option | Argued by |
|---|---|---|
| A | Reuse `cmux-tui-core`'s `Node` + `layout.rs` (1,638 lines) | Advocate A |
| B | Port `bonsplit`'s model (`manaflow-ai/bonsplit`, MIT) | Advocate B |
| C | Purpose-built ~300-line tree behind a controller-shaped trait | **Challenger** |

---

## What the debate established

### The frozen contract is not the JSON, and not the model — it is an imperative controller protocol

The Challenger's central finding, verified. `SessionSplitContainerLayoutCodec` **never constructs a
tree**. It drives a live controller through ~13 methods — `treeSnapshot`, `allPaneIds`, `tabs(inPane:)`,
`createTab`, `splitPane(_:orientation:withTab:insertFirst:)`, `moveTab`, `selectTab`, `focusPane`,
`closeTab`, `setDividerPosition(_:forSplit:fromExternal:)`, `setFullWidthTabMode`,
`isFullWidthTabMode`. Restore rebuilds a saved tree by splitting with **placeholder tabs**
(`Bonsplit.Tab(title: "", kind: "restoring")`) because *a pane cannot be empty*, then deletes them.

Two consequences neither advocate owned:

- `restoreExistingLayout` is **fail-closed**: `guard liveTabIDs.isSubset(of: desiredTabs) else { return false }`
  — it refuses to mutate at all rather than sweeping orphaned tabs into the root. That reconciliation
  policy, not the tree, is what constraint (a) actually protects.
- `isFullWidthTabMode` is **per-pane state outside the tree**, queried from the controller by pane id.
  Neither candidate model carries it.

**Both advocates were arguing about the data structure, which is the easy part.**

### The persisted shape, verified from source

```swift
SessionSplitLayoutSnapshot { orientation, dividerPosition: Double, first, second }   // no split id
SessionPaneLayoutSnapshot  { panelIds: [UUID], selectedPanelId: UUID?, isFullWidthTabMode: Bool? }
```

Binary, four fields per split. A leaf holds **an ordered list of panels with a selection** — tabs in a
pane — not a single pane id.

## Orchestrator verification

| # | Claim | Verdict |
|---|---|---|
| 1 | A: `layout.rs` imports only 5 crate items | ✅ True — `layout.rs:6` exactly. But see 2 |
| 2 | Challenger: `Node` is not extractable | ✅ **Confirmed, and decisive.** `Node` lives in `model.rs`, whose header imports `crate::resource::{ContentPublicId, PanePublicId, PublicSlotIndexes, ScreenPublicId, TabPublicId, TabResourceIdentity, TerminalPublicId, WorkspacePublicId}` **and `Surface`**. A measured the wrong file |
| 3 | Challenger: `Node::Stack` is wired beyond layout | ✅ Confirmed — 8 files incl. `server.rs`, `resource_api.rs`, `resource_topology.rs`, the journal paths |
| 4 | A: the codec never persists split ids | ✅ Confirmed — `SessionSplitLayoutSnapshot` has exactly 4 fields |
| 5 | A: `Rect` is `u16` with non-saturating `contains` | ✅ Confirmed (`layout.rs:13-25`) — A's self-disclosed pixel-overflow hazard is real |
| 6 | A: `mux.rs` is ~35k lines, verbs not in `model.rs` | ✅ Confirmed — 34,998 lines; `split_leaf`/`remove_leaf`/`set_split_ratio`/`swap_leaves` are `pub(crate)` |
| 7 | B + Challenger: bonsplit is public, MIT, `SplitNode.swift` ≈ 4,033 B ≈ 118 lines | ✅ Independently agreed to the byte by two agents |
| 8 | B: cmux issue #2289 is removing bonsplit | ✅ **Confirmed and it reframes the debate** — open, and explicitly *"keep today's split semantics, but replace Bonsplit and the portal-heavy split hosting path with a direct AppKit host"*; *"`Workspace` stays the source of truth for … split tree, and persistence"* |
| 9 | Orchestrator | `dividerPosition` is `Double`; `Node.ratio` is `f32`. Round-tripping through A's model loses precision |

## Adjudication

| Criterion | A | B | C | Reasoning |
|---|---|---|---|---|
| 1. Parity coverage | 2 | 5 | 5 | A's `Leaf(PaneId)` holds one id; the codec's leaf holds `panelIds[] + selection + fullWidthTabMode`. The `Pane` type that *does* have tabs sits in the resource-coupled region. `Stack` has no persisted representation at all |
| 2. Fidelity to cmux behaviour | 2 | 5 | 5 | `zellij_default_pane_layout` (>12 panes → stacked; 6–12 → 4-per-column) is Zellij's heuristic, not cmux's |
| 3. **GPL-3 (gate)** | 5 | 5 | 5 | MIT / MIT / ours. A wash — correctly, neither advocate leaned on it |
| 4. Maintenance health | 2 | 2 | 5 | A tracks a crate under active development *for a different product*. B ports a library upstream is deleting (#2289). C is the thing we already maintain |
| 5. Performance headroom | 5 | 5 | 5 | A tree. The 24-pane gate already passed with ~28× headroom |
| 6. Agent-testability | 3 | 4 | 5 | B gains bonsplit's 24 upstream test files as a corpus; C is pure with golden fixtures; A needs its dependency graph to test |
| 7. Runtime/bundle cost | 1 | 5 | 5 | A drags `ghostty-vt`, `cmux-pty`, `rusqlite`, `tungstenite`, `jsonschema`, `flate2`, `libc`, `uds_windows` into a sprint that needs a tree |
| 8. Dead-end risk | 2 | 3 | 4 | — |
| **Total** | **24** | **33** | **38** | |

## Decision

**Option C — a purpose-built binary split tree in the codec's shape, behind a controller-shaped trait.**

**The Challenger's option wins outright.** Per [`DEBATE-PROTOCOL.md`](../DEBATE-PROTOCOL.md), argument
quality decides, not the 2:1 advocate count — this is the second time that rule has mattered, and the
first time the challenger's own tabled option takes the decision.

The reasoning that carried it: **B is right about the shape, and wrong that it is a port.** bonsplit's
model is *118 lines*; ~56% of the library is `TabBarView`/`SplitContainerView`/`TabItemView` — AppKit
and SwiftUI chrome that cmux-win replaced with Direct2D and a DComp portal in sprint 1. "Porting
bonsplit" therefore means writing 118 lines of model in Rust with a reference implementation open.
That *is* Option C.

And upstream agrees. Issue #2289 is doing the same thing for the Mac app — keeping the semantics and
persistence, discarding the library and its portal-heavy hosting. Adopting bonsplit's *model* while
discarding its *view layer* is not a divergence from cmux; it is what cmux is itself doing.

A loses on a fact its own advocate missed: `Node` cannot be lifted out, because `model.rs` depends on
the resource router and `Surface`.

### Rejected

| Option | Killing reason |
|---|---|
| A — reuse `cmux-tui-core` | `Node` is not extractable: `model.rs` imports 8 `crate::resource` types plus `Surface`, so "two leaf files" is really a dependency on a crate that pulls a PTY, SQLite and a WebSocket stack. Independently, `Leaf(PaneId)` cannot represent the codec's leaf, and `Stack` cannot be persisted at all |
| B — port bonsplit | Not rejected on substance — **its model shape is adopted wholesale**. Rejected as a *framing*: there is no port to perform. Reimplementing 118 lines from a reference is Option C by another name, and calling it a port would have imported a 2–3 week estimate for a ~300 line job |
| Taffy / general layout crates | Flexbox/grid over float geometry: no divider-drag model, no ratio-preserving resize, no directional neighbour, no pane identity. Every cmux semantic would be built on top while carrying ~20k lines to compute `x + w*ratio` |

## Binding conditions

1. **Build the controller, not just the tree.** Reproduce the codec's ~13-method imperative surface,
   including the **placeholder-tab restore path** (a pane cannot be empty) and the **fail-closed**
   `liveTabIDs ⊆ desiredTabs` guard. This is the larger half of the work and the part constraint (a)
   actually protects.
2. **A leaf holds tabs.** `Pane { panel_ids: Vec<Uuid>, selected: Option<Uuid> }`, not a single id.
   `full_width_tab_mode` lives in a controller side-table keyed by pane id, mirroring the Mac app.
3. **`divider: f64`, not `f32`** — the persisted field is `Double`; the tree is the source of truth and
   ratios are never re-derived from rounded rects.
4. **Geometry in `i32`/`u32` pixels.** Do not inherit `layout.rs`'s `u16` cell `Rect`, whose `contains`
   is non-saturating and would overflow at pixel scale on a wide desktop.
5. **Lift `directional_neighbor`'s *algorithm*, not its types.** Overlap → distance → recency is the
   one piece worth borrowing from `layout.rs` (MIT, compatible) to keep focus movement feeling right.
6. **Desugar `cmux.json`'s n-ary layout explicitly.** `{direction, children[]}` right-folds into nested
   binary splits; three equal children become 0.333 / 0.5, so dragging divider 1 resizes child 1
   against children 2+3 together. Needs a documented rule and a test, not a different tree.
7. **Golden fixture from the real app.** Round-trip an actual macOS `.cmux` snapshot through the serde
   types in CI.
8. **Resolve the four split-action shortcut collisions first.** Constraint (b) cannot be built without
   deciding what `Ctrl+D` does: `splitRight` vs `diffViewerScrollHalfPageDown`; `Ctrl+Shift+D`
   `splitDown` vs `openDiffViewer`; `Ctrl+N` `newPaneAutoLayout` vs `newTab` vs `commandPaletteNext`;
   `Ctrl+Shift+]` `moveSurfaceToNextPane` vs `nextSurface`.

## Consequences

- **Scope correction:** the brief under-specified the socket surface. There are **9** `pane.*` methods
  (`break, create, focus, join, last, list, resize, surfaces, swap`) — `pane.last` and `pane.surfaces`
  were missed — and the genuinely hard ones are `surface.move`, `surface.reorder`, `surface.split_off`,
  `surface.drag_to_split`, which move a **live ConPTY** between panes. The tree never owns a surface;
  that is `PaneSurfaceHost` territory.
- **Debt:** we own the layout algorithm, so directional-focus feel is on us.
- **Reversal triggers:**
  1. A golden round-trip of a real `.cmux` snapshot fails in a way that is not a one-line fix —
     suspect fields the codec is silent about, e.g. `layoutMode: .canvas`.
  2. `pane.break`/`pane.join` turn out to need n-ary semantics *at runtime*, not just in config.
  3. `directional_neighbor_by_recency` needs >150 lines to match macOS — then vendoring `layout.rs`
     with `Stack` stripped becomes cheaper than owning it.
  4. A second consumer appears for the tree (cmux-win hosting cmux-tui sessions) — shared code then
     beats a private model and A becomes the cheap answer.
  5. bonsplit ships a non-Swift core — then B becomes a genuine port and wins on fidelity.
