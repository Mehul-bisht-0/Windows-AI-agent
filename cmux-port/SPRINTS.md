# SPRINTS — the ladder to a Windows-native cmux

Sixteen sprints. Each has **one** headline decision ([`DEBATE-PROTOCOL.md`](DEBATE-PROTOCOL.md)), a
concrete artifact, and a **runnable** exit check. Smaller choices bundle into the sprint's ADR.

**Rule:** a sprint is not done until its exit check runs green *and* [`PARITY.md`](PARITY.md) rows are
updated. Do not start the next sprint with a red exit check — fix or explicitly defer with a reason.

Status legend: `⬜ not started` · `🟨 in progress` · `✅ done` · `⏸️ deferred`

| # | Sprint | Status | ADR |
|---|---|---|---|
| 0 | Recon & contract extraction | ✅ | [0001](DECISIONS/0001-host-language-and-ui-shell.md) — exit check green 2026-12-15 |
| 1 | Terminal core | ✅ | [0002](DECISIONS/0002-vt-engine-pty-and-renderer.md) — exit check green; 24-pane gate passed |
| 2 | Shell: windows, workspaces, splits | ✅ | [0003](DECISIONS/0003-split-tree.md) — exit check green; sidebar/tabs deferred to S4/S8 |
| 3 | Control socket + CLI | ✅ | [0005](DECISIONS/0005-control-socket-transport.md) — 26/26 Python assertions. ~~Model convergence open~~ → **closed**: `Workspace::new` seeds the *shared* `App` controller and every access goes through `with_controller`/`with_controller_mut`, so the socket and the GUI drive one tree |
| 4 | Shell integration & sidebar telemetry | ✅ | [0006](DECISIONS/0006-shell-integration.md) — trace #5 green in PowerShell *and* Git Bash |
| 5 | Notifications, rings, Feed | ✅ | [0008](DECISIONS/0008-notification-banner.md) — 40/40 exit check; all four ingress sources into one store; **every** `notification.*` and `feed.*` contract method implemented |
| 6 | Agents: hooks, teams, hibernation | 🟨 | [0007](DECISIONS/0007-agent-process-lifecycle.md) — lifecycle, hibernation, **launch sanitizer** and **hook-session store** done (106 tests); `feed.jump` now resolves a real agent surface. Remaining: hook wrappers for 20 agents, spool/forwarder, `agent.hook.barrier`, releasing a blocked agent, `cmux claude-teams` |
| 7 | Browser panes & automation API | ⬜ | — |
| 8 | Palette, settings, config, extensibility | ⬜ | — |
| 9 | SSH remote workspaces | ⬜ | — |
| 10 | Cloud VMs, tunnel, auth | ⬜ | — |
| 11 | Mobile host & P2P transport | ⬜ | — |
| 12 | Computer use, Chief, vault, search, canvas | ⬜ | — |
| 13 | Automation surfaces & substitutions | ✅ | [0004](DECISIONS/0004-automation-surfaces.md) — 18-cmdlet PS module; exit check green |
| 14 | Packaging, signing, update, CI | ⬜ | — |
| 15 | Parity sweep & finalize | ⬜ | — |

---

## Sprint 0 — Recon & contract extraction

**No product code this sprint.** Extract the frozen contracts from `cmux-src` into machine-checkable
form, so every later sprint has an oracle to diff against.

- **Inputs:** all of `cmux-study/`; `cmux-src/docs/cli-contract.md`, `docs/cli-command-tree.txt`,
  `docs/events.md`, `schemas/`, `web/data/cmux.schema.json`, `web/data/cmux-shortcuts.ts`,
  `Packages/macOS/CmuxSettings/.../ShortcutAction.swift`, `tests_v2/cmux.py`
- **Headline decision:** *What language and UI shell hosts the Windows app?*
  Slate: Win32+Direct2D (Rust/`windows-rs`) · WinUI 3 / Windows App SDK · Tauri 2 · Avalonia · egui.
  Binding constraint: must host both a GPU swap-chain surface and a WebView2 control as native child
  surfaces inside its layout — cmux re-parents terminals and webviews into an AppKit portal layer
  above SwiftUI (`Sources/TerminalWindowPortal.swift`, `BrowserWindowPortal.swift`,
  study [03](../cmux-study/03-macos-app-modules.md) §2). See [`TECH-MAP.md`](TECH-MAP.md) §2.
- **Artifact:** `cmux-win/contracts/` — the socket method catalogue (name, params, main-actor vs
  worker classification, from study [02](../cmux-study/02-interface.md) §3), the CLI verb tree, the
  shortcut registry with ⌘→Ctrl / ⌥→Alt mappings and flagged Windows-reserved collisions, the
  `cmux.json` schema, the event NDJSON shape, the ref-format rules (`surface:N`, snake_case params).
  Plus `cmux-win/README.md` and the chosen skeleton that builds and shows an empty window.
- **Exit check:** `cmux-win` builds from a clean clone on a stock Windows 11 machine and opens a
  window. `contracts/` lists every namespace in study [02](../cmux-study/02-interface.md) §3 with no
  `TODO` placeholders.

## Sprint 1 — Terminal core

>
> ## ✅ Complete — 2026-12-15
>
> `cmux-win.exe` is a working terminal: typing `echo posted-keys` executes it and renders the output.
> **70 tests green, clippy clean.**
>
> | Piece | Crate |
> |---|---|
> | VT engine behind the `VtEngine` seam | `cmux-vt`, `cmux-vt-ghostty` (libghostty-vt 1.1.0 DLL) |
> | ConPTY | `cmux-pty` (`portable-pty`) |
> | OSC 99 tee (engine handles 9/777 natively) | `cmux-vt` |
> | Composed pane + PTY write-back loop | `cmux-pane` |
> | DirectWrite metrics + Direct2D rasterisation | `cmux-render` |
> | Window, DComp portal, surface binding, keyboard | `cmux-win-shell` |
>
> **24-pane gate passed** (ADR 0001 reversal trigger 3): 107 MB working set vs a 3.0 GB budget,
> 1.6 ms resize p95 vs 100 ms, ~0 ms input p95 vs 8.3 ms. ADR 0001 is **not** reopened, and the
> shared glyph atlas is therefore a performance optimisation rather than a prerequisite.
>
> **Carried into later sprints, deliberately:**
> - **TSF inline IME composition.** `WM_CHAR` already delivers dead-key and IME-*committed* text, so
>   typing in any layout works; what is missing is drawing the in-progress composition inline. Needs a
>   TSF `ITextStoreACP` and a cursor position to anchor the candidate window — both of which want the
>   split tree, so this lands with sprint 2's focus model.
> - **Shared glyph atlas** — see the gate result above.
> - **ConPTY `PASSTHROUGH_MODE`** — `portable-pty` never passes it; `RESIZE_QUIRK`, the flag that
>   matters for reflow, *is* set. Tracked as `cmux_pty::PASSTHROUGH_STATUS`.

A real terminal: VT state machine, ConPTY, GPU text rendering, scrollback, selection, IME.

- **Inputs:** study [04](../cmux-study/04-terminal-engine.md) in full;
  `cmux-src/Sources/GhosttyTerminalView.swift` (`GhosttyApp` :231, `GhosttyNSView` :3840, `keyDown`
  ~:7382, `sendGhosttyKey` ~:7863), `Packages/macOS/CmuxTerminal/.../Surface/TerminalSurface.swift`,
  `cmux-tui/crates/{ghostty-vt,cmux-pty}`, `Resources/ghostty/`, `Resources/terminfo-overlay/`
- **Headline decision:** *What parses VT and what rasterises glyphs?*
  Slate: `ghostty-vt` + own D3D11 renderer · `alacritty_terminal` · `wezterm-term` · Windows Terminal
  `TerminalCore`; renderer sub-slate D3D11 / D3D12 / `wgpu` / Direct2D+DirectWrite.
  Bundled minors: PTY layer (ConPTY direct vs `portable-pty`), font fallback, ligature shaping.
  Binding constraint: **OSC 9, OSC 777 and OSC 99** must all reach a notification sink — OSC 99
  (kitty) is a *cmux fork addition* to ghostty (study [04](../cmux-study/04-terminal-engine.md)), so a
  non-ghostty VT engine must implement it. See [`TECH-MAP.md`](TECH-MAP.md) §3–4.
- **Artifact:** `cmux-win` opens a pane running PowerShell; keystrokes reach the shell; output renders;
  scrollback, mouse selection, clipboard, resize and IME/dead-key composition work.
- **Exit check:** interactive — `vim`, `htop`-equivalent, and a 256-colour + truecolour test script
  render correctly; `printf '\033]9;hello\a'` is observed arriving at the (stub) notification sink;
  resizing the window reflows without corruption; IME/dead-key composition works (budget a **TSF text
  store** — `WM_IME_*` handling alone will not pass this, per [ADR 0001](DECISIONS/0001-host-language-and-ui-shell.md)).
- ⚠️ **Benchmark gate, moved here from sprint 15 by [ADR 0001](DECISIONS/0001-host-language-and-ui-shell.md):**
  24 panes in one window — 16 terminal swap chains + 8 WebView2 on distinct origins. **Reopen ADR 0001**
  if steady-state private working set > **3.0 GB**, pane reparent+resize p95 > **100 ms**, or
  focused-terminal input latency exceeds one frame at 120 Hz under that load. No published figure
  exists for this; measuring it late is the main way this port fails expensively.

## Sprint 2 — Shell: windows, workspaces, splits

> ## ✅ Complete — 2026-12-16
>
> **Exit check green:** a 4-pane layout round-trips **byte-identical** across restart.
> **144 tests, clippy clean.**
>
> Splits in both orientations, focus (keyboard + click), zoom, divider dragging with a resize cursor,
> and layout persistence in the macOS wire format. Verified on screen: three panes tiled, zoom
> filling the window, and a restored 3-pane topology.
>
> | Piece | Crate |
> |---|---|
> | 23 shortcut collisions resolved; `Ctrl+D` stays EOF | `cmux-keymap` |
> | Binary tree, 13-method controller, snapshot, n-ary desugaring | `cmux-layout` |
> | Tree ↔ live terminals ↔ DComp visuals, mouse, zoom | `cmux-win-shell` |
>
> **Deviation from the written exit check, recorded deliberately:** trace exercise #3 is
> "⌘D split right". On Windows that cannot be `Ctrl+D` — it is EOF. The trace is satisfied by
> **`Alt+Shift+=`**, per [`cmux-keymap`](../cmux-win/crates/cmux-keymap/src/lib.rs). Every later
> reference to trace #3 means the Windows chord.
>
> **Deferred with reasons, not dropped:**
> - **Workspace sidebar** → sprint 4, which is "Shell integration & **sidebar telemetry**". The
>   sidebar's content (cwd, git branch, PR, ports) is that sprint's subject; building the chrome
>   twice would be wasted.
> - **Per-pane tab strips** → sprint 8 (palette/settings/surfaces). The *model* carries tabs and
>   round-trips them (`panelIds` + selection), and `moveTab` works; only the chrome is missing,
>   and nothing yet creates a second surface in a pane.
> - **Multiple workspaces** → sprint 3, where `workspace.*` socket methods define the semantics.

The object model from study [03](../cmux-study/03-macos-app-modules.md) §2: Window → TabManager →
Workspace → Pane → Surface.

- **Inputs:** `Sources/TabManager.swift`, `Sources/Workspace.swift` (`final class Workspace` :2793,
  `newTerminalSplitLocal`), `Sources/WorkspaceContentView.swift`, `Sources/Panels/Panel.swift`,
  `Sources/Surfaces/`, `Sources/Sidebar/`, `vendor/bonsplit`,
  `Packages/macOS/CmuxPanes` (`SessionSplitContainerLayoutCodec`), `CmuxWorkspaces`, `CmuxWindowing`
- **Headline decision:** *How is the split tree implemented and persisted?*
  Slate: port `bonsplit`'s model · own binary split tree · a general constraint layout · the
  `cmux-tui-core` pane model (already Rust, already a split tree).
  Bundled minors: shortcut conflict resolution against Windows-reserved chords (Ctrl+Shift+Esc,
  Win+*, Alt+Tab, Ctrl+Alt+Del), single-instance via named mutex, window restore.
  Binding constraint: `SessionSplitContainerLayoutCodec` snapshot/restore round-trips, and the
  five-step split sequence in study [03](../cmux-study/03-macos-app-modules.md) §2 is preserved so
  `surface.split` and the ⌘D shortcut path converge on one implementation
  (`skills/cmux-shared-behavior`).
- **Artifact:** vertical workspace sidebar, horizontal surface tabs, splits in both orientations, pane
  focus/zoom/resize, layout persistence across restart, keyboard shortcuts wired to the registry.
- **Exit check:** trace exercise **#3** (`Ctrl+D` split right) works end-to-end. Build a 4-pane layout,
  restart, layout returns identical.

## Sprint 3 — Control socket + CLI

> ## ✅ Complete — 2026-12-20
>
> **Amended exit check green: 26/26 assertions** from `cmux-win/tests_v2/test_exit_check.py`, driven
> from Python over a real named pipe against a real `cmux-controld`. **368 tests, clippy clean.**
>
> | Piece | Crate |
> |---|---|
> | Wire format: parse, encode, errors, handle refs, lane classification | `cmux-control-wire` (58 tests) |
> | Access modes + the `cmuxOnly` admission decision | `cmux-control-auth` (15) |
> | Named-pipe transport, per-user ACL, peer identity, Job Object descent | `cmux-control-pipe` (33) |
> | Overload + `timeout` families, polling bucket, dispatch ordering | `cmux-control-server` (39) |
> | Window → Workspace → Pane → Surface, 25 handlers, accept loop | `cmux-control-app` (30) |
> | `cmux.exe` — 25 verbs, `rpc`, `--json`, `--id-format` | `cmux-cli` (36) |
> | `cmux-controld.exe` — headless host, `--access-mode` | `cmux-control-app` |
>
> **The written exit check was unachievable and was amended** — see
> [ADR 0005](DECISIONS/0005-control-socket-transport.md). Both debate advocates volunteered the
> reason against their own interest: CPython has never exposed `socket.AF_UNIX` on Windows, and
> `select()` accepts only Winsock handles. The I/O primitive is replaced
> (`cmux-win/tests_v2/win_transport.py`); every domain method above it is untouched.
>
> **Four bugs found by the exit check itself, each a contract violation:**
> - Routability gated on `"method"` appearing *at all*, so every **short malformed request closed the
>   connection without a reply** — the exact #13369 symptom the "a refusal is a reply" rule exists to
>   prevent. Now only lines past the 4 KiB cap are unroutable.
> - The first split on an empty workspace **rebuilt the `Workspace`, minting a new UUID** and
>   orphaning the `workspace:1` ref already handed out.
> - A background reader thread **deadlocked the writer**: a synchronous pipe handle serialises I/O, so
>   a pending `ReadFile` blocks `WriteFile` on the same handle. Reads are now synchronous with a
>   watchdog.
> - `selected_surface` lacked an `_id`/`_ref` suffix, so it **leaked a UUID under `--id-format refs`**.
>
> **Also fixed:** Git Bash collapses `\` to `\` even inside single quotes, so the documented
> `--socket '\.\pipe\cmux'` arrived mangled. The normaliser now accepts the mangled forms.
>
> **Carried forward, deliberately:** 25 of 499 advertised methods are implemented.
> `system.capabilities` advertises **only** what is implemented, so an agent can tell "not here yet"
> from "wrong arguments" — the rest arrive with their own sprints (`browser.*` S7, `mobile.*` S11,
> `vm.*` S10). The `terminal.*` family needs sprint 1's PTY wired to a surface; `v1` text protocol
> lands with S4's shell integration.

The programmable surface. Everything after this sprint is testable headlessly — which is why it comes
before the feature sprints.

- **Inputs:** study [02](../cmux-study/02-interface.md) §§2–3;
  `Packages/macOS/CmuxControlSocket/{Server,Transport,Wire,Coordinator}`,
  `Sources/TerminalController.swift` + `TerminalController+Capabilities.swift`,
  `CLI/Commands/CmuxCommand.swift`, `CLI/CLISocketPathResolver.swift`, `CLI/SocketClient+V2.swift`,
  `docs/cli-contract.md`, `skills/cmux-socket-policy/SKILL.md`, `tests_v2/cmux.py`
- **Headline decision:** *What transport carries the control socket, and how is `cmuxOnly` enforced?*
  Slate: named pipes · AF_UNIX on Windows · TCP loopback + token. Binding constraint: the default
  `cmuxOnly` access mode requires proving the caller descends from cmux's process tree — on Windows
  only named pipes expose the peer PID (`GetNamedPipeClientProcessId`); AF_UNIX has no `SO_PEERCRED`
  equivalent. See [`TECH-MAP.md`](TECH-MAP.md) §7 — this asymmetry *is* the decision.
  Bundled minors: socket path/name resolution order and the Windows meaning of
  `CMUX_SOCKET_PATH`; capability secret storage (Credential Manager vs DPAPI); worker-pool and
  rate-limiter shape; the 10 s main-thread deadline and `overloaded` responses.
- **Artifact:** v2 JSON-line server with the `.mainActor`/`.socketWorker` classification preserved,
  the ref registry (`window:N`/`workspace:N`/`pane:N`/`surface:N`), `cmux.exe` with `system.*`,
  `window.*`, `workspace.*`, `pane.*`, `surface.*`, `terminal.*`, plus `--json` and `--id-format`.
- **Exit check:** `cmux capabilities`, `cmux list-panes --json`, `cmux new-split right`,
  `cmux send-key`, `cmux read-screen` all behave as `docs/cli-contract.md` specifies. Trace **#4**
  works and lands on the same code path as trace #3. ~~`tests_v2/cmux.py` connects and drives the app
  with only its transport layer changed.~~ → **amended by [ADR 0005](DECISIONS/0005-control-socket-transport.md):
  `tests_v2/cmux.py` connects and drives the app with its I/O primitive replaced and every domain
  method untouched.** The original wording is unachievable on *any* Windows transport — CPython has
  never exposed `socket.AF_UNIX` on Windows ([cpython#77589](https://github.com/python/cpython/issues/77589)),
  and `select()` on Windows accepts only Winsock handles. camelCase routing selectors are rejected.

## Sprint 4 — Shell integration & sidebar telemetry

> ## ✅ Complete — 2026-12-21
>
> **Exit check green: trace #5 passes 13/13 in PowerShell and Git Bash** —
> `cmux-win/tests_v2/test_trace5_shell_integration.py` spawns a real shell carrying the shipping
> bootstrap, changes directory, and asserts the cwd reached the sidebar over the pipe.
> **500 tests, clippy clean.**
>
> | Piece | Crate |
> |---|---|
> | v1 tokenizer, option parser, framing and single-token rules | `cmux-control-v1` (20) |
> | Routing, per-workspace store, all 30 telemetry handlers | `cmux-sidebar` (47) |
> | Bootstrap, launch args, spawn plan, CMD `PROMPT=` | `cmux-shell` (26) |
> | `GetExtendedTcpTable` enumeration + per-pane attribution | `cmux-ports` (16) |
> | `git.exe` invocation, resolution, `ReadDirectoryChangesW` watch set | `cmux-git` (23) |
> | v1 routed on the same connection as v2; `sidebar.get` read path | `cmux-control-server`, `cmux-control-app` |
>
> **Four bugs the exit check found, three of which had already shipped into the bootstrap:**
> - **The server served one connection at a time.** A long-lived client — the test harness, and on
>   macOS any `events.stream` subscriber — occupied the only serving thread, so every shell hook
>   connected, wrote, and then blocked forever waiting for a reply. Now one thread per connection,
>   which is also what makes the per-connection rate limiter mean anything.
> - **PowerShell `-replace` inserts its replacement string literally**, so `'\','\\'` turned one
>   backslash into four and the tokenizer decoded two.
> - **Quoting in PowerShell cannot survive the process boundary.** Even with the escaping fixed,
>   passing a pre-quoted *line* as one argument let PowerShell re-quote it per the C runtime rules and
>   double the backslashes again — with no PowerShell-side mistake at all. Values now cross as
>   **separate argv elements** and `cmux.exe` quotes them in Rust.
> - **`Start-Process -NoNewWindow` leaks the parent's stdio handles**, so the children held a
>   redirected pipe open after PowerShell exited and any reader hung. Synchronous invocation is also
>   the faithful choice: macOS's `_cmux_send` waits "so ordered batches stay ordered".
>
> **Deferred with reasons:**
> - **Sidebar chrome** → sprint 8. The telemetry, the store and the `sidebar.get` read path are done;
>   nothing draws it yet, and the window has no sidebar region until S8's layout work.
> - **Live port scanning on `ports_kick`** → the enumeration and attribution are tested against the
>   real kernel table, but nothing yet registers a pane's shell PID, which needs S1's PTY bound to a
>   surface.
> - **Clink for CMD** → sprint 14, after signing. CMD has cwd only; see
>   [ADR 0006](DECISIONS/0006-shell-integration.md).

- **Inputs:** study [04](../cmux-study/04-terminal-engine.md) §Shell integration,
  [03](../cmux-study/03-macos-app-modules.md) §4; `Resources/shell-integration/`,
  `Sources/PortScanner*.swift`, `Packages/macOS/{CmuxSidebarGit,CmuxGit}`,
  `Packages/macOS/CmuxControlSocket/.../ControlCommandCoordinator+SidebarV1.swift`
- **Headline decision:** *How does cmux inject shell integration into PowerShell and CMD without
  corrupting the user's profile?*
  Slate: `$PROFILE` import of a cmux-owned module · env-var-gated profile hook · launch-time
  `-NoProfile` + wrapper · Clink for CMD. Bundled minors: git metadata source (parse `.git` directly
  like `CmuxGit` vs `gix`/`libgit2`), watcher API (`ReadDirectoryChangesW` / `notify`), port
  enumeration (`GetExtendedTcpTable` with `TCP_TABLE_OWNER_PID_LISTENER`).
  Binding constraint: `report_pwd`, `report_git_branch`, `report_pr`, `report_tty`,
  `report_shell_state` and `ports_kick` keep their v1 text-protocol spellings.
- **Artifact:** PowerShell + CMD integration (and the existing bash/zsh/fish scripts working for Git
  Bash/MSYS2/WSL panes); sidebar showing cwd, branch, dirty state, PR, listening ports; `cmux
  set-status`/`set-progress`/`log` working.
- **Exit check:** trace **#5** (`cd` updates the sidebar) works in PowerShell *and* Git Bash — ✅
  green. ~~Start a dev server in a pane; its port appears in the sidebar within the 200 ms coalesce
  window.~~ → **deferred to the pane work**: `cmux-ports` enumerates and attributes against the live
  kernel table, but registering a pane's shell PID needs sprint 1's PTY bound to a surface.

## Sprint 5 — Notifications, rings, Feed

- **Inputs:** study [04](../cmux-study/04-terminal-engine.md) Flow B;
  `Sources/TerminalNotificationStore*.swift` (`addNotification` :1156),
  `GhosttyDesktopNotificationIngress`, `GhosttySurfaceScrollView` ring layer,
  `Packages/macOS/CmuxNotifications`, `Sources/Feed/` (`FeedCoordinator`),
  `CLI/Commands/NotificationCommands.swift`
- **Headline decision:** *What delivers OS notifications, and does it force package identity?*
  Slate: Windows App SDK `AppNotificationManager` · WinRT `ToastNotification` with a registered AUMID ·
  a Rust toast crate · in-app only. Binding constraint: clicking a banner must focus the exact
  originating surface, so activation payloads must round-trip. Note this decision **constrains sprint
  14** — if it needs MSIX identity, packaging is no longer free. See [`TECH-MAP.md`](TECH-MAP.md) §8.
  Bundled minors: mute/cooldown policy, unread index, sound.
- **Artifact:** one notification store fed by all four sources (OSC 9/777/99, `cmux notify`,
  `agent.hook.enqueue`, `feed.push`); blue ring on panes; sidebar unread badges; notification panel;
  jump-to-latest-unread.
- **Exit check:** traces **#1** (`cmux notify`) and **#2** (`printf '\033]9;hello\a'`) both light the
  ring and reach the same store. Click a toast while the window is unfocused → the right surface
  focuses. Jump-to-unread cycles correctly.
- **Status: ✅ the exit check passes 40/40** — `cmux-win/tests_v2/test_trace_notifications.py`.
  Trace #2 is genuinely end-to-end: `cmux-osc-probe` spawns a real child in a real ConPTY whose
  `printf` is parsed by the shipping libghostty-vt.
  - ⚠️ **"Click a toast while the window is unfocused" is asserted through the resolver, not a real
    click.** [ADR 0008](DECISIONS/0008-notification-banner.md) establishes that rendering a Windows
    banner needs an interactive desktop session, and that synthesizing a real click on one is not
    possible headlessly under *any* of the candidate APIs. The substitute is `notification.activate`,
    which drives the same claimed→live-owner resolution a real click would, including the
    surface-moved-workspaces case that is the actual binding constraint. Whether Windows truly
    invokes the registered entrypoint stays a manual check.
  - ⚠️ **The headline question had a null answer.** Package identity is **not** required by either
    candidate; ADR 0008 struck TECH-MAP §8's claim that it was. So this decision does **not**
    constrain sprint 14 toward MSIX, which the bullet above anticipated it might. What sprint 14 does
    inherit is one Start-menu shortcut carrying an AUMID and a `ToastActivatorCLSID`.
  - **The Feed landed here, not in S6.** `feed.push` is the fourth ingress source: an *actionable*
    card raises a notification so the ring lights, telemetry does not. All 7 `feed.*` and all 15
    `notification.*` contract methods are implemented — **full coverage of both namespaces**.
  - **Still open, carried to S6:** releasing a *blocked* agent when its card is answered (needs the
    hook wrappers — every reply honestly reports `agent_released: false`). ~~Resolving a workstream to
    its agent's own surface~~ — **done in S6**: `feed.jump` reads the real hook-session store and
    reports `resolved_agent_surface: true` when one names the workstream. The sidebar unread *badge*
    chrome stays S8 with the rest of the sidebar rendering.
  - New crates: `cmux-notify` (44 tests, OS-free), `cmux-toast` (14, the banner seam), `cmux-feed`
    (75, the item model + the bounded ingress lane + workstream identity).
  - Two substituted socket methods, for the same reason `sidebar.get` was: `notification.ingest_osc`
    and `notification.mute` exist because a headless `cmux-controld` owns no panes and no menu, where
    macOS handles both in-process.

## Sprint 6 — Agents: hooks, teams, hibernation

cmux's reason to exist (study [05](../cmux-study/05-agent-integration.md)).

- **Inputs:** `docs/agent-hooks.md`, `Resources/bin/cmux-claude-wrapper` and the other ~19 wrappers,
  `Resources/opencode-plugin.js`, `CLI/CMUXCLI+ClaudeHookSettings.swift`,
  `CLI/CMUXCLI+AgentHookSpoolForwarder.swift`, `Sources/AgentHookDeliveryQueue.swift`,
  `Packages/macOS/CMUXAgentLaunch`, `CmuxAgentJournal`, `Sources/App/AgentHibernationController*.swift`,
  `Sources/AgentAutoResumeCoordinator.swift`
- **Headline decision:** *How is an agent's process tree suspended and killed, given Windows has no
  SIGTERM and no POSIX process groups?*
  Slate: Job Object + `CTRL_BREAK_EVENT` to a `CREATE_NEW_PROCESS_GROUP` child, then
  `TerminateProcess` after a grace deadline · Job Object kill-on-close only · WM_CLOSE/IPC-based
  cooperative shutdown. Binding constraint: `AgentHibernationTranscriptGuard+*` exists specifically to
  guarantee the transcript is flushed *before* the kill so resume never loses work — the chosen
  mechanism must preserve that ordering. See [`TECH-MAP.md`](TECH-MAP.md) §5.
  Bundled minors: wrapper shims as `.cmd`/`.ps1`/`.exe` on PATH, PATH precedence, the tmux shim for
  `claude-teams`, per-agent `CMUX_<AGENT>_HOOKS_DISABLED`.
- **Artifact:** hook wrappers for Claude Code + the agent set from study
  [05](../cmux-study/05-agent-integration.md) §1; spool + ordered forwarder; synchronous
  `agent.hook.barrier` for PermissionRequest (125 s); Feed approve/deny; hibernation (routine +
  memory-pressure) and wake-with-resume; auto-resume on retryable upstream errors;
  `cmux claude-teams` spawning teammates as native splits.
- **Exit check:** trace **#6** (Claude asks permission → Feed card → Allow → reply reaches Claude)
  works end-to-end with a real `claude` session. Hibernate an idle agent and wake it: the transcript is
  intact and the session resumes with its original ID. `cmux claude-teams` produces real splits.

## Sprint 7 — Browser panes & automation API

- **Inputs:** `Sources/Panels/BrowserPanel.swift`, `Packages/macOS/CmuxBrowser/`,
  `TerminalController.swift` (`v2BrowserSnapshot`, `v2BrowserClick`, `v2BrowserFill`,
  `v2BrowserResolveSelector`), `cmux-browser/`, `skills/cmux-browser/SKILL.md`,
  `tests_v2/test_browser_api_*.py`, `tests/browser-parity/`
- **Headline decision:** *What is the embedded browser engine?*
  Slate: WebView2 · CEF · Servo · external Chrome over CDP. Binding constraint: all ~100 `browser.*`
  socket methods and ~60 CLI verbs — accessibility-tree snapshot with stable `@eN` refs, click/fill/
  type/press, eval, find by role/text/label/testid, frames, dialogs, downloads, cookies, storage,
  console, network, devtools, profile import, REPL. See [`TECH-MAP.md`](TECH-MAP.md) §6.
  Bundled minors: profile import sources (Edge/Chrome/Firefox replace Safari), screenshot path,
  WebAuthn, design mode. Reuse check: `cmux-tui/crates/cmux-tui-cdp` already speaks CDP.
- **Artifact:** browser surfaces with address bar, tabs, history, profiles; the full automation API;
  `agent-chat` rendering inside a browser surface.
- **Exit check:** trace **#7** (`cmux browser snapshot` → `click @e3`) works. The `tests_v2`
  browser-API suite passes with only transport changes. `cmux-chat` opens and talks to a live agent.
- ⚠️ **CI topology prerequisite** ([ADR 0001](DECISIONS/0001-host-language-and-ui-shell.md)): WebView2
  has **no headless mode** — it needs a window and a UI thread with a message loop, and Microsoft
  states there is no workaround for service/session-0 use. This exit check requires a runner with an
  **interactive, auto-logon window station**. Confirm that is obtainable *before* sprint 7 starts; if
  not, fall back to [`TECH-MAP.md`](TECH-MAP.md) §6's external-Chrome-over-CDP row — which reduces the
  shell's job to GPU surfaces only and **materially reopens ADR 0001**.

## Sprint 8 — Palette, settings, config, extensibility

- **Inputs:** `Packages/macOS/{CmuxCommandPalette,CmuxSettings,CmuxSettingsUI}`,
  `Sources/CommandPalette/CommandPaletteOverlay.swift`,
  `ContentView.commandPaletteCommandContributions()` (~215 `palette.*` ids), `Sources/CmuxConfig*.swift`,
  `web/data/cmux.schema.json`, `Examples/`, `Packages/macOS/{CmuxSwiftRender,CmuxExtensionKit,
  CmuxSidebarProviderKit,CmuxSidebarInterpreterService}`, `Native/CommandPaletteNucleoFFI`
- **Headline decision:** *What replaces the interpreted Swift-subset DSL for custom sidebars?*
  Slate: a JS/TS runtime (QuickJS, Deno core, or the existing `.js` sidebar path) · WASM components ·
  out-of-process native plugins over the existing `CmuxExtensionKit` ABI · declarative JSON-only
  sidebars. Binding constraint: `Examples/CustomSidebars/` semantics plus hot reload, and the
  out-of-process isolation `CmuxSidebarInterpreterService` provides. Note cmux already supports `.js`
  sidebars, which makes the JS path a reuse argument rather than a new dependency.
  Bundled minors: settings store (registry vs JSON vs both, mirroring
  `UserDefaultsSettingsStore` + `JSONConfigStore`), theme loading from
  `~/.config/ghostty/config`, JSONC parsing, hot-reload watcher.
- **Artifact:** command palette with fuzzy match (reusing the nucleo FFI) and the `palette.*` id set;
  settings window; `cmux.json` global + project load, hot reload, `actions`/`commands`/`packs`/
  `shortcuts`/`workspaceGroups`; custom sidebars; Ghostty-config theme compatibility.
- **Exit check:** a `cmux.json` `commands[]` entry builds a two-pane workspace (terminal + browser)
  exactly as in study [02](../cmux-study/02-interface.md) §5. Editing `cmux.json` hot-reloads without
  restart. A sample custom sidebar renders and live-reloads.

## Sprint 9 — SSH remote workspaces

- **Inputs:** study [06](../cmux-study/06-remote-and-ssh.md) §§1–2; `daemon/remote/` (unchanged —
  runs on the remote host), `Packages/macOS/{CmuxRemoteDaemon,CmuxRemoteSession,CmuxRemoteWorkspace}`,
  `RemoteSessionCoordinator+Bootstrap.swift`, `RemoteRelayCommandPolicy`, `CLI/cmux.swift runSSH`
- **Headline decision:** *What SSH client drives remote workspaces, given Win32 OpenSSH has no
  ControlMaster?*
  Slate: `russh` in-process · Win32 OpenSSH subprocess + own multiplexing · libssh2/ssh2-rs · WSL ssh.
  Binding constraint: one authenticated session must carry the `hello` handshake, a persistent PTY
  slot, many PTY attaches, a reverse CLI relay (`ssh -N -R`) and the proxy broker — connection reuse
  is structural, not an optimisation. Users' `~/.ssh/config`, agent and known-hosts must keep working.
  See [`TECH-MAP.md`](TECH-MAP.md) §15.
  Bundled minors: manifest-verified SHA-256-pinned daemon upload, HMAC-SHA256 relay challenge,
  `scp` image upload, remote tmux mirroring.
- **Artifact:** `cmux ssh user@host` creating a remote workspace with persistent PTY slots surviving
  reconnect and app relaunch; browser panes proxying through the remote network; the reverse CLI
  relay with `RemoteRelayCommandPolicy` still default-deny.
- **Exit check:** trace **#8** works against a real Linux host. Close and relaunch cmux-win; the
  remote PTY and its scrollback survive. A browser pane in the remote workspace loads a host-only URL.
  A denied command from the remote side is still denied.

## Sprint 10 — Cloud VMs, tunnel, auth

- **Inputs:** study [06](../cmux-study/06-remote-and-ssh.md) §4, [08](../cmux-study/08-cloud-backend.md);
  `Sources/Cloud/`, `Packages/macOS/{CmuxCloud,CmuxCloudMachines,CmuxCloudTui,CmuxCloudTunnelCore}`,
  `TunnelExtension/`, `vendor/WireGuardKit`, `cmux-tui/crates/cmux-wg`,
  `Packages/Shared/{CmuxAPIClient,CMUXAuthCore,CmuxAuthRuntime}`, `CLI/Commands/VMCommands.swift`
- **Headline decision:** *How does the Windows client reach a Cloud VM's private network?*
  Slate: in-repo userspace `cmux-wg` (boringtun + smoltcp, SOCKS5, no admin) · WireGuard NT + wintun ·
  the `wireguard-windows` service. Binding constraint: `/api/vm/tunnel` returns a WireGuard config and
  VMs have no public ports; weigh "no UAC, no driver" against "only SOCKS-routed traffic is tunnelled".
  See [`TECH-MAP.md`](TECH-MAP.md) §11.
  Bundled minors: secret storage (Credential Manager vs DPAPI), Stack Auth flow and browser handoff,
  port-forward UI, billing/checkout links.
- **Artifact:** `cmux auth login`, the cloud machines tree, `cmux vm ls|new|open|shell|exec|ssh|
  snapshot|fork|pause|resume|rm|ports`, `cmux vpn up|down`, cloud workspaces as sidebar rows.
- **Exit check:** trace **#10** (`cmux vm new`) provisions a VM and attaches it as a workspace. A
  browser pane reaches a private-network service on it. Tokens survive restart and are not readable
  as plaintext on disk.

## Sprint 11 — Mobile host & P2P transport

- **Inputs:** study [06](../cmux-study/06-remote-and-ssh.md) §3, [09](../cmux-study/09-ios-app.md);
  `Sources/Mobile/` (`MobileHostService`, `MobileHostIrxRuntime*`),
  `Packages/macOS/{CmuxMobileHost,CmuxHive}`,
  `Packages/Shared/{CmuxIrohTransport,CmuxIrxTransport,CMUXMobileCore,CmuxSyncStore,CmuxWorkspacePresence}`,
  `Packages/macOS/CmuxPhonePush`, `config/iroh/managed-relay-catalog.json`, `schemas/control-plane/`,
  `schemas/terminal-sizing/fixtures.json`
- **Headline decision:** *How does the Windows host speak Iroh/IRX?*
  Slate: the `iroh` Rust crate directly (the Swift side wraps the same protocol) · reuse
  `cmux-tui/crates/cmux-remote` transports · a thin relay-only WebSocket fallback.
  Binding constraint: backend-signed pair grant + live EndpointID check, the QUIC lane headers
  (`control`, `serverEvents`, `terminal`, `terminalInput`, `artifact`, `simulatorStream`), and
  conformance against `schemas/terminal-sizing/fixtures.json` when host and phone share a terminal.
  Bundled minors: LAN discovery (mDNS replaces Bonjour), relay catalogue, presence worker.
- **Artifact:** device pairing in Settings → Devices; the existing **iOS** app pairs with the Windows
  host and can view terminals, chat with agents, and stream browser/simulator panes.
- **Exit check:** trace **#9** (iPhone sends a chat message → bracketed paste into the terminal)
  works against the unmodified iOS app. Terminal sizing matches the fixture corpus exactly.

## Sprint 12 — Computer use, Chief, vault, search, canvas

- **Inputs:** `Packages/macOS/{CmuxComputerUse,CmuxChief,CmuxSudoBroker,CmuxAgentSessionStore}`,
  `Sources/{Chief,AgentInbox,Search,Canvas}/`, `Packages/macOS/{CmuxCanvas,CmuxCanvasUI}`,
  `skills/cmux-cua/`, `vault/`, `coderouter/`
- **Headline decision:** *What is the Windows computer-use automation surface?*
  Slate: UI Automation + `SendInput` + `Windows.Graphics.Capture` · UIA + `BitBlt` · a WinAppDriver /
  external-driver approach. Binding constraint: opt-in consent gating equivalent to macOS
  Accessibility + Screen Recording permission — Windows grants these silently, so cmux must impose
  its own explicit opt-in and visible active-state indicator rather than inheriting an OS prompt.
  Bundled minors: sudo-broker equivalent (UAC elevation requests from agents), search index (SQLite,
  reusable), canvas layout, inbox.
- **Artifact:** computer-use runtime behind an explicit opt-in; Chief; agent inbox; sudo/UAC broker;
  global search; canvas layout mode; `cmux vault` and `coderouter` wired in (both reusable as-is).
- **Exit check:** `cmux chief dispatch/send/status` round-trips. Global search finds text across
  workspaces. Computer-use performs a scripted click and is refused when consent is off.

## Sprint 13 — Automation surfaces & substitutions

The declared-substitution sprint — everything from [`TECH-MAP.md`](TECH-MAP.md) §16.

- **Inputs:** `Resources/cmux.sdef`, `schemas/deeplinks/agent-link.json`,
  `Sources/AppDelegate+CmuxSSHURL.swift`, `Packages/macOS/CmuxSimulator`,
  `Packages/Shared/CmuxSimulatorStreamKit`, `Sources/Panels/` simulator panels
- **Headline decision:** *What replaces the AppleScript suite?*
  Slate: a COM automation object (IDispatch) · a PowerShell module over the CLI · a UIA provider.
  Binding constraint: the `cmux.sdef` verb set — new window/tab, split, focus, close, input text,
  perform action — must be reachable from an ordinary Windows scripting host.
  Bundled minors: URL scheme registration (`HKCU\Software\Classes\cmux` + `URL Protocol`) for
  `cmux://`, `ssh://`, `http(s)://`; simulator-pane substitution target (Android emulator via adb, or
  a remote-Mac simulator stream reusing `CmuxSimulatorStreamKit`'s codec); Task Scheduler autostart.
- **Artifact:** scripting surface, deeplink handling, the simulator substitution, autostart.
- **Exit check:** a PowerShell one-liner creates a workspace and splits it. `cmux://workspace/<ws>/
  surface/<id>` opens from `Win+R`. Every §16 row is resolved in [`PARITY.md`](PARITY.md) as
  `substituted` or `non-goal` with a written reason — none left `todo`.

## Sprint 14 — Packaging, signing, update, CI

- **Inputs:** study [10](../cmux-study/10-testing-and-ci.md); `release.yml`, `nightly.yml`,
  `scripts/sparkle_generate_appcast.sh`, `Packages/macOS/{CmuxUpdater,CmuxUpdaterUI}`,
  `scripts/{setup.sh,reload.sh,verify-local.py}`
- **Headline decision:** *What is the installer + auto-update channel?*
  Slate: MSIX + App Installer · MSI/WiX + WinSparkle · NSIS + Velopack · portable zip + WinSparkle.
  Binding constraint: three channels (stable / nightly / RC) matching `UpdateFeedResolver`, a
  monotonic build number, and in-app update UI. ⚠️ Two couplings: sprint 5 may *require* package
  identity for notifications, and **WinSparkle reads Sparkle's own `appcast.xml` format** — so the
  existing appcast generator and feed split may carry over nearly unchanged. See
  [`TECH-MAP.md`](TECH-MAP.md) §12.
  Bundled minors: Authenticode signing, winget/Scoop manifests, crash reporting (Sentry, already
  cross-platform via `CmuxSentryTelemetry`), `verify-local.py` equivalent.
- **Artifact:** signed installer, working in-app update across all three channels, `windows-latest` CI
  running build + unit + socket suites, a tagged dev-build workflow equivalent to `reload.sh --tag`.
- **Exit check:** install from the artifact on a clean Windows 11 VM; the app runs without SmartScreen
  blocking; an update from version N→N+1 applies in-app and relaunches. CI is green on a PR.

## Sprint 15 — Parity sweep & finalize

No new technology. Close the gap between "built" and "done".

- **Inputs:** [`PARITY.md`](PARITY.md); all ten traces in
  [`cmux-study/11-reading-order.md`](../cmux-study/11-reading-order.md); `tests_v2/`, `tests/`,
  `cmuxCLITests/`, `skills/cmux-testing/SKILL.md`
- **Headline decision:** none.
- **Artifact:** `PARITY.md` with zero `todo`/`unknown` rows; the ported `tests_v2` suite green;
  `cmux-win/README.md`, `CONTRIBUTING`, and an amended copy of `skills/` with macOS-specific
  instructions corrected for Windows; a `THIRD_PARTY_LICENSES` regenerated for the Windows dependency
  set; a release.
- **Exit check:** all ten traces pass on a clean machine. Every `cmux` CLI family in study
  [02](../cmux-study/02-interface.md) §2 responds. No socket namespace returns "unimplemented" without
  a `PARITY.md` row explaining why. Performance: terminal throughput and input latency measured and
  recorded against the targets set in sprint 1's ADR.

---

## Cross-sprint couplings

Decisions that constrain each other. Note them in the earlier ADR so the later sprint is not surprised.

| Earlier | Constrains | How |
|---|---|---|
| S0 UI shell ✅ | S1, S7 | **Decided: Rust + Win32 + DComp** ([ADR 0001](DECISIONS/0001-host-language-and-ui-shell.md)). S1 gets `ghostty-vt`/`cmux-pty` as path deps with no FFI; S7 inherits DComp input-forwarding ownership and the profiles-in-one-UDF rule |
| S0 version pin ✅ | S2, S12 | `windows` **0.62.2** line (not 0.101) so `accesskit_windows` shares one `windows-core`. S2 adds AccessKit; S12's computer-use depends on it having been done |
| S0 accessibility ✅ | S12 | UIA is not optional — without it cmux-win's computer-use is blind to cmux-win's own UI |
| S1 benchmark gate ✅ | S0 | 24-pane memory/latency gate can reopen ADR 0001 |
| S1 VT engine | S5 | A non-ghostty engine must implement **OSC 99** itself — it is a cmux fork addition |
| S3 transport | S9, S10, S11 | The remote CLI relay, VM lane and mobile lane all ride the same wire format |
| S5 notifications | S14 | `AppNotificationManager` needs package identity → forces MSIX or a sparse package |
| S6 process lifecycle | S9 | Remote agents hibernate too; the Go daemon already has POSIX semantics on its side |
| S10 tunnel | S7 | Browser panes must route through whatever the tunnel exposes (SOCKS5 vs system route) |
| S14 packaging | S5, S13 | Identity, URL-scheme registration and autostart all register at install time |
