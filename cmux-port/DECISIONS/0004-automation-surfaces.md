# ADR 0004 — What replaces the AppleScript suite, and how are the no-equivalent features resolved?

- **Sprint:** 13 — Automation surfaces & substitutions
- **Date:** 2026-12-16
- **Status:** accepted (partial — see Dependencies)
- **Reversal cost:** **low** — the scripting surface is a thin shell over the control socket.

⚠️ **Process note:** the three-agent debate was **skipped at the user's explicit instruction** to
minimise redundant process. This ADR records a single-reviewer decision. That is a real reduction in
rigour compared with [ADR 0001](0001-host-language-and-ui-shell.md)–[0003](0003-split-tree.md), where
the challenger changed the outcome twice. The decision below is correspondingly conservative: it
picks the option that is reversible and that the frozen contracts already point at, rather than the
most interesting one.

## Dependencies — why this sprint cannot fully close

Sprint 13's exit check is *"a PowerShell one-liner creates a workspace and splits it"*. That requires
the **control socket (sprint 3)**, which does not exist yet. Sprint 13 was taken out of order, so:

| Deliverable | State |
|---|---|
| `cmux://` deeplink parsing | ✅ done — 16/16 native conformance vectors |
| Windows URL-scheme registration | ✅ done |
| §16 substitution dispositions | ✅ resolved below |
| Scripting surface (the PowerShell module) | ⏸️ **blocked on sprint 3** — nothing to drive yet |
| Autostart | ⏸️ deferred to sprint 14 (packaging registers it) |

## Decision 1 — the scripting surface is a **PowerShell module over the CLI**, not a COM object

[`TECH-MAP.md`](../TECH-MAP.md) §14 slated COM automation (IDispatch) · a PowerShell module · a UIA
provider.

**Chosen: a PowerShell module wrapping the `cmux` CLI.**

The reasoning is that cmux's own architecture already answers this. On macOS the `cmux.sdef`
AppleScript suite is *not* the primary automation surface — the control socket is, with ~646 methods
against the sdef's dozen. `skills/cmux-socket-policy` governs the socket; nothing governs the sdef.
AppleScript exists on macOS because it is the platform's lingua franca for inter-app scripting, and
the sdef is a thin adapter onto the same actions the socket exposes.

Windows' equivalent lingua franca is PowerShell. So the faithful port of "a thin scripting adapter
over the real automation surface" is a PowerShell module over the CLI — not a COM object, which would
be a *more* faithful transliteration of the mechanism and a *less* faithful one of the intent.

| Criterion | PowerShell module | COM (IDispatch) | UIA provider |
|---|---|---|---|
| Matches cmux's "socket is primary" architecture | ✅ thin adapter | ✅ thin adapter | ❌ a different surface entirely |
| Discoverable by the platform's scripting users | ✅ `Get-Command -Module cmux` | ⚠️ needs the ProgID | ❌ |
| Registration cost | none (a `.psd1` on `PSModulePath`) | registry ProgID + typelib, per-user or admin | n/a |
| Works before the socket exists | ❌ | ❌ | ❌ |
| Reversible | ✅ it is a wrapper | ⚠️ ProgIDs are a published contract | — |

COM is not rejected on merit — it remains the better answer if a caller ever needs **in-process**
automation from another app (Excel, a C# tool). That is the reversal trigger.

## Decision 2 — scheme registration is per-user and opt-in beyond `cmux://`

macOS declares URL schemes in `Info.plist` and Launch Services *asks the user* before reassigning a
handler. Windows has no bundle and no prompt: a registry write silently takes the association.

- `cmux://` registers to `HKCU\Software\Classes\cmux` — per-user, unelevated, consistent with
  ADR 0001's no-admin stack.
- `ssh://` is **opt-in**, never automatic.
- `http`/`https` are **not offered at all**. The macOS app can claim them because the OS mediates;
  silently becoming the default browser on Windows would be hostile.

Two implementation details that are load-bearing and pinned by tests: the `URL Protocol` value must
**exist and be empty** (its presence is the marker — omit it and `cmux://…` silently does nothing),
and `%1` must be **quoted** in the open command or a URL containing a space splits across argv.

## Finding: the deeplink schema has two orders, not one

`schemas/deeplinks/agent-link.json` carries 20 conformance vectors and states the web page and the
macOS parser both run them *"so neither can drift from this file."* cmux-win now runs them too
(16 native-link vectors; 4 are web-query-only and do not apply).

Getting this right required noticing that the schema defines **two different orders**:

| Order | Value | Governs |
|---|---|---|
| `queryParams` | host, name, message, machine | How a link is **written**, so the same chat is always the same string |
| `ignoredOrder` → the `params` map | **machine**, host, name, message | What a reader **reports** as disregarded |

Using one for the other silently swaps machine and host in the ignored report. Both are now pinned.

Also corrected during implementation: a vector's `link` field is the **canonical emitted link**,
while `fields`/`ignored` describe the **web query form**. Several vectors deliberately carry junk in
the native link (`?cwd=…`, `?name=two%20words`) to prove the session still opens — so `link` is *not*
always canonical, and asserting round-trip equality on it is wrong.

## §16 dispositions — every no-Windows-equivalent feature resolved

[`TECH-MAP.md`](../TECH-MAP.md) §16 listed four features with no direct Windows equivalent. Sprint 13
owns their resolution; none may remain `todo` past here.

| Feature | Disposition | Reason |
|---|---|---|
| **AppleScript suite** (`Resources/cmux.sdef`) | **substituted** → PowerShell module over the CLI | Decision 1. The sdef is a thin adapter over the socket; PowerShell is the platform-equivalent adapter |
| **iOS Simulator pane** (`CmuxSimulator`, `simulator.*`, 29 methods) | **non-goal on this platform**, with the surface retained | `simctl` and the iOS runtimes are macOS-only and cannot be emulated. The `simulator.*` socket methods return `unsupported` rather than being removed, so an agent or script that probes them gets a clear answer instead of a missing method. ⚠️ Revised from TECH-MAP's "retarget to Android": Android is a *different product capability*, not a substitution, and shipping it under the simulator name would mislead |
| **Notarization / Gatekeeper / `syspolicy_check`** | **substituted** → Authenticode + SmartScreen | Apple-only trust system. Sprint 14 owns the implementation |
| **APNs phone push** (`CmuxPhonePush`) | **not applicable** | Unchanged: the backend still pushes to *iOS* companions. The Windows host is only the peer, so there is nothing to port |

## Consequences

- **Enables:** `cmux://` links open the app; the deeplink parser is contract-pinned.
- **Blocked:** the PowerShell module and the exit check wait on sprint 3's socket.
- **Debt:** sprint 13 cannot be marked complete until sprint 3 lands. Recorded as `🟨` rather than
  claimed as done.
- **Reversal triggers:**
  1. A caller needs **in-process** automation from another app → add a COM object alongside the
     module; the two can coexist.
  2. The deeplink schema gains vectors or parameters → re-export `contracts/deeplink-agent.json` and
     re-run; the test asserts the vector count so a silent addition fails loudly.
  3. If Windows ever mediates protocol-handler changes with a user prompt, revisit whether `ssh://`
     can be claimed by default.


---

## Implementation findings (2026-12-16)

The PowerShell module landed, and the exit check — *a PowerShell one-liner creates a workspace and
splits it* — passes against the real app.

`powershell/Cmux/` exports **18 cmdlets** covering the `cmux.sdef` verb set: `New-CmuxWorkspace`,
`New-CmuxSplit`, `Set-CmuxFocus`, `Close-CmuxPane`/`Close-CmuxSurface`, `Send-CmuxText` (sdef *input
text*) and `Invoke-CmuxRpc` (sdef *perform action*, and the escape hatch to the rest of the advertised
surface).

### 1. Targets Windows PowerShell 5.1, not 7

`pwsh` 7 is not installed on a stock Windows and must be fetched. On macOS the AppleScript suite this
replaces is **always present**, so an automation surface that first requires a runtime install would
not be an equivalent substitution. The module therefore avoids PS7-only syntax — the ternary operator
and `ConvertFrom-Json -Depth` — and declares `PowerShellVersion = '5.1'`.

### 2. ⚠️ The control socket was never hosted by the GUI

Sprint 3 built the server and proved it against the headless `cmux-controld` harness, and its own doc
comment said *"the real app hosts the same `Server` on its own thread"* — but `cmux-win-shell` had no
dependency on it. With the app running, `cmux` still reported **"No live cmux socket found"**. Fixed:
the shell now binds and serves on a background thread, failing soft (another instance may legitimately
own the pipe; a terminal that refuses to start because its automation port is taken would be worse).

Two related defects fixed with it:

- **The CLI only ever tried `\.\pipe\cmux`.** It hardcoded `Variant::Stable` while
  `all_default_names()` — the cross-variant fallback list — sat unused. A debug CLI could therefore
  never find a debug app, because the dev build deliberately serves `cmux-dev` to avoid colliding
  with an installed cmux. Now it prefers its own build's variant and falls back across the rest,
  matching `CLISocketPathResolver` on macOS.
- **`CMUX_ACCESS_MODE`** was added so scripting from an arbitrary shell is possible. The default
  stays `cmuxOnly`, which correctly refuses a CLI that is not a descendant of the app — the same
  posture as macOS, where `cmux` is meant to run from inside a cmux pane.

### 3. ⚠️ Open: the socket and the GUI are still separate models

`cmux-control-app`'s own docs state the intent — *"the socket and the GUI mutate the **same** tree …
`skills/cmux-shared-behavior` requires the CLI path and the GUI path to converge on one
implementation"*. They do not yet. The shell hands the server a fresh `App::new()`, so:

- a socket-created workspace starts with **zero** panes while the GUI shows its own;
- `New-CmuxSplit` splits the socket's tree, not the one on screen.

This is visible in the exit check: two splits yield two panes, because the socket's workspace began
empty rather than with the GUI's pane.

**Why it was not fixed here.** The GUI's `Workspace` (718 lines) owns the `SplitController`
*alongside* live ConPTYs and DirectComposition visuals keyed by `PaneId`. The socket cannot own that
tree, because it cannot create a GPU surface or a PTY. Convergence therefore means rewiring the
handler layer to delegate into the GUI's workspace — a real piece of work, not a patch, and properly
the completion of **sprint 3's** constraint rather than sprint 13's.

**Tracked as the next task.** Until it lands, the scripting surface is real and the wire format is
right, but it drives a model that is not the one being rendered.
