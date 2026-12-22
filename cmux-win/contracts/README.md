# Frozen contracts

Extracted from the read-only macOS source by [`../tools/extract_contracts.py`](../tools/extract_contracts.py).
**Re-runnable** — if `cmux-src/` is ever updated, re-run and diff to detect contract drift.

```
python tools/extract_contracts.py
```

Source: `manaflow-ai/cmux` @ `41af701`. Extracted 2026-12-15.

| File | Contents |
|---|---|
| `socket-methods.tsv` | 647 v2 methods × {namespace, lane, main-thread-callable, advertised} |
| `v1-commands.tsv` | 52 v1 worker-lane commands × {group, lane, main-thread-callable} |
| `cli-commands.txt` | 469 public CLI commands (7 internal `__*` excluded) |
| `shortcuts.tsv` | 142 keyboard bindings, macOS combo → naive Windows combo |
| `cmux.schema.json` | `cmux.json` config schema, copied verbatim |
| `summary.json` | Counts, namespace breakdown, collision analysis |

These are the compatibility surface that agents, scripts, hooks, the Python test suites and the iOS
app depend on. **Implement against them; do not redesign them.**

---

## Scale

| Dimension | Count |
|---|---|
| v2 socket methods | **647** across **40** namespaces |
| — advertised by `system.capabilities` | 499 |
| — dispatched but unadvertised (`debug.*`, internal) | 148 |
| — main-actor lane | 338 |
| — socket-worker lane | 309 |
| — main-thread-callable (pure, non-blocking probes) | 27 |
| v1 worker-lane commands | **52** |
| — main-thread-callable | 47 |
| Public CLI commands | 469 |
| Keyboard bindings | 142 |

Largest namespaces: `browser` 104 · `mobile` 85 · `vm` 73 · `workspace` 66 · `debug` 53 ·
`surface` 38 · `simulator` 29 · `auth` 17.

These figures corroborate the study docs ([02](../../cmux-study/02-interface.md) §3 estimated
"~100 browser", "~66 workspace", "~70 vm", "~38 surface"). The one material divergence is `mobile.*`:
the docs say ~38, the source dispatches **85**.

**`advertised` is the column that matters for parity.** `system.capabilities` publishes 499 methods —
that is the contract an agent or script discovers at runtime and the set cmux-win must answer. The
other 148 are dispatched but unpublished (mostly `debug.*`); they are a lower tier of obligation.

## Wire rules

### Request / response

```jsonc
→ {"id":"<uuid>","method":"surface.send_text","params":{"surface_id":"surface:2","text":"ls\n"}}
← {"id":"<uuid>","ok":true,"result":{…}}
← {"id":"<uuid>","ok":false,"error":{"code":"overloaded","message":"…","data":{"retry_after_ms":200}}}
```

One JSON object per line. v1 is a space-delimited text line returning `OK` / `ERROR: …`.

### Parameter casing

**`snake_case` only.** camelCase aliases are *rejected*, not normalised. Do not "helpfully" accept
them — the strictness is the contract.

⚠️ **Corrected while implementing sprint 3:** the rejection is **narrower than this once implied**.
`ControlRequestParser.unsupportedTargetAlias` rejects exactly **seven** keys — `window_id`,
`group_id`, `workspace_id`, `surface_id`, `terminal_id`, `tab_id`, `pane_id` — matched by stripping
`_` and lowercasing, so `windowId`, `WINDOW_ID` and `windowid` all fail with
`invalid_params: Unsupported parameter 'X'; use 'Y'`. **Any other** camelCase parameter is simply
ignored, as unknown parameters always are.

The narrowness is the point, and it is a security property rather than a style rule: these seven
decide *which object* an RPC acts on. An ignored routing selector silently converts an explicitly
targeted request into the protocol's no-target **focused-surface fallback** — the call succeeds
against the wrong pane. Everything else can be ignored harmlessly.

Canonical names: `workspace_id`, `surface_id`, `pane_id`, `window_id`.

### Method naming

Methods are `namespace.method`. The namespace segment is **lowerCamelCase where it is multi-word** —
`aiAccounts.*` is a real namespace, so do not lowercase or snake_case method names. Only *parameters*
are snake_case. Method leaf segments are snake_case (`send_text`, `report_pwd`, `wait_text_change`).

### Handle refs

Five kinds, from `ControlHandleKind.swift`:

| Kind | Ref prefix |
|---|---|
| window | `window:N` |
| workspace | `workspace:N` |
| workspaceGroup | `workspace_group:N` |
| pane | `pane:N` |
| surface | `surface:N` |

Selectable via `--id-format refs|uuids|both` (default `refs`). Refs are stable and allocated by
`ControlHandleRegistry`.

### Error codes

Observed in the dispatcher, by frequency: `invalid_params` (426 sites), `not_found` (242),
`internal_error` (91), `js_error` (22), `remote_pty_error` (10), `vm_error`, `submit_error`,
`unsupported`, `unauthorized`, `request_error`, `parse_error`, and the overload family
`overloaded` / `pool_saturated` / `pending_expired`.

### Threading

Each method carries an execution policy (`ControlCommandExecutionPolicy`):

- **`mainActor`** — UI/window/workspace state. Subject to a **10 s deadline**; past it the server
  replies `overloaded` with a reason (`pool_saturated`, `pending_expired`).
- **`socketWorker(mainThreadCallable:)`** — blocking or long-running work kept off the UI thread.
  Classified by prefix (`vm.`, `remotes.`, `aiAccounts.`, `coderouter.`) **or** explicit membership in
  the 220-entry worker set. The 27 `mainThreadCallable` methods are pure non-blocking probes
  (`system.ping`, `system.capabilities`, `surface.report_pwd`, `notification.create`, …) that may also
  be invoked synchronously from the main thread.

The lane column in `socket-methods.tsv` reproduces this classification. High-frequency telemetry
**must** stay off the UI thread — this is a performance contract, not an implementation detail.

### Policy invariants

- Commands **never steal focus** unless they are explicit focus commands.
- The CLI path and the GUI path for the same action **converge on one implementation**.
- Remote relay is **default-deny**.
- Access modes: `off` · `cmuxOnly` (default) · `automation` · `password` · `allowAll`.

---

## Finding: the keyboard modifier squeeze

⚠️ **This needs an explicit decision in the Sprint 2 ADR.**

macOS has **three** chord modifiers that cmux uses independently — ⌘ (Command), ⌃ (Control),
⌥ (Option). Windows has **two** — Ctrl and Alt. Mapping ⌘→Ctrl and ⌃→Ctrl collapses two distinct
macOS modifiers onto one.

Naive mapping over the 142 bindings produces **27 collisions**, of which:

- **23 are port-induced** — the macOS combos differ, so the clash is created by the squeeze and
  **must be resolved**.
- **4 are pre-existing** — `⌘⇧A`, `⌘⇧G`, `⌘⇧H`, `⌘⇧R` already shared a chord on macOS and are
  disambiguated by focused-surface context (e.g. `simulatorToggleAppearance` only binds when a
  simulator pane has focus). These port unchanged; keep the context scoping.

Worst cases, all port-induced:

| Windows chord | macOS originals | Colliding actions |
|---|---|---|
| `Ctrl+1…9` | `⌃1…9`, `⌘1…9` | `selectSurfaceByNumber` vs `selectWorkspaceByNumber` |
| `Ctrl+N` | `⌃N`, `⌃⌘N`, `⌘N` | `commandPaletteNext`, `diffViewerScrollDownEmacs`, `newPaneAutoLayout`, `newTab` |
| `Ctrl+D` | `⌃D`, `⌘D` | `diffViewerScrollHalfPageDown` vs `splitRight` |
| `Ctrl+P` | `⌃P`, `⌘P` | `commandPalettePrevious`, `diffViewerScrollUpEmacs` vs `goToWorkspace` |
| `Ctrl+0` | `⌃⌘0`, `⌘0` | 4 zoom/reset actions |

Note two structural sub-patterns the ADR should address as classes, not case-by-case:

1. **Emacs-style readline chords** (`⌃N`, `⌃P`, `⌃U`, `⌃D` in the diff viewer and command palette)
   are *text-navigation* bindings that conflict with cmux's own `⌘`-based commands. On Windows these
   are also what a terminal user expects to pass through to the shell.
2. **Zoom families** (`⌃⌘±0` browser/markdown/canvas vs `⌘±0` terminal font size) collide because the
   macOS design used ⌃⌘ to mean "the embedded content" and ⌘ to mean "the terminal".

One binding also lands on a Windows-reserved chord: **`Ctrl+Shift+N`** (claimed by Explorer when
focused). Low severity — it only conflicts outside the app — but record the decision.

Full data: `shortcuts.tsv` (every binding) and `summary.json` → `collisions[]` (with `kind`).

---

## Extraction fixes

Recorded because the whole value of this directory is being a trustworthy oracle.

| Fixed | Was |
|---|---|
| `v1-commands.tsv` emits **one row per command** with explicit `lane` and `main_thread_callable` columns | One row per *(command, set)* pair. `mainThreadCallableSocketWorkerV1Commands` is a **subset** of the worker set, not a ninth group, so 46 commands appeared twice and `summary.json` reported **97** where there are **52** |
| `screenshot` is present | Missing entirely. It reaches the worker set through the Swift's literal `.union(["ping", "screenshot"])` rather than through a named group, so the set-body scraper never saw it. It waits on an async compositor — on the main lane it would freeze the UI for the length of a capture |
| The subset invariant is **asserted**, not assumed | The Swift documents it; nothing checked it |
| Methods dispatched by `if method == "ns.verb"` are found | Only `case "ns.verb":` was scanned, so `surface.read_selection` (a real, shipped method — PR #10022, CLI verb `cmux read-selection`) was absent. Caught by a Rust test cross-checking the polling set against the catalogue |
| `system.capabilities`' published list is a source, and `advertised` is a column | Not consulted at all. It is the contract a client *discovers*, and it vouches for 111 methods the dispatch scan alone never saw — including every `vm.*` verb and the whole 14-method `terminal.*` namespace, which `SPRINTS.md` §3 names as a required CLI surface |
| The dispatch scan is restricted to the control-socket dispatchers | Scanning all of `Sources/` caught event *topics* with the same `case "ns.verb":` shape. `terminal.bytes` and `terminal.updated` are device-link topics, and `device.*`, `sync.*`, `message.*`, `media.*`, `provider.*`, `viewedFiles.*`, `viewerPrefs.*` were WKWebView JS-bridge message names and shortcut keys — **eight namespaces that were never socket methods** |
| `docs/events.md` topics are excluded, except where independently vouched for | Nothing distinguished an event from a method. `feed.push` is legitimately both; `socket.v2` and `notification.store` are `source` labels, not methods |
| `events.stream` is included explicitly | Missed by both oracles — dispatched in `CmuxEventStream.swift`, outside the coordinator, and not advertised. `docs/events.md` calls it "the v2 method `events.stream`". It is also the only method that takes over its connection |

Net effect: **646 → 647** methods, but the two sets differ by far more than one. The old figure was
inflated by event topics and JS-bridge names and deflated by undiscovered real methods; the namespace
count fell from 44 to 40 because eight spurious namespaces left and four real ones arrived.

## Open questions for later sprints

| Question | Sprint |
|---|---|
| Do the 53 `debug.*` methods ship, or are they test-probe-only? | 15 |
| `mobile.*` dispatches 87 methods vs the docs' ~38 — enumerate before Sprint 11 | 11 |
| Which of the 469 CLI commands are aliases vs distinct verbs | 3 |
| ~~Simulator namespace (29 methods) retarget surface~~ → **resolved**: `non-goal`, surface retained, returns `unsupported` ([ADR 0004](../../cmux-port/DECISIONS/0004-automation-surfaces.md)) | 13 |
