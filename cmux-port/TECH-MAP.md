# TECH-MAP — Apple dependency → Windows candidate slates

Debate seeds for [`SPRINTS.md`](SPRINTS.md). Each row names what cmux uses on macOS, where that lives
in `cmux-src/`, and the candidates the sprint's three agents must argue over.

> **Status of this file:** a starting slate recorded **2026-12-15**. Versions, API names, licences and
> project-health claims here are *leads, not facts*. Every one must be re-verified from the live web
> during its sprint's debate per the evidence rule in [`DEBATE-PROTOCOL.md`](DEBATE-PROTOCOL.md).
> If verification contradicts a row, fix the row in the ADR and here.

---

## 0. The licence gate

`cmux-src/LICENSE` is **GPL-3.0-or-later** for app code. Every candidate must clear this before it is
scored on anything else.

| Verdict | Licences |
|---|---|
| ✅ Compatible | MIT, Apache-2.0 (as a GPL-3 inbound), BSD-2/3, MPL-2.0, ISC, Zlib, GPL-3, LGPL |
| ⚠️ Conditional | Qt (GPL-3 path only, not LGPL-dynamic shortcuts); anything with a CLA-plus-relicense clause |
| ❌ Blocked | Proprietary/source-available (BUSL, SSPL, Elastic), GPL-2-only, anything "free for non-commercial" |
| ➖ Not a link | True OS components: **WebView2 Evergreen** (`SystemComponent=1`, preinstalled on Win11), ConPTY, UIA, Direct2D/DirectWrite/DirectComposition — shipped with Windows, not statically linked |
| ⚠️ **Needs §7 permission** | **Windows App SDK / Windows App Runtime** — ⚠️ *corrected per [ADR 0001](DECISIONS/0001-host-language-and-ui-shell.md)*. The App SDK **source** is MIT, but the **shipped runtime framework package is under Microsoft Software License Terms**, and it is a separately versioned MSIX/NuGet redistributable that does **not** ship with Windows — so the GPL-3 §1 System Library "normal form of packaging a Major Component" prong does not cleanly apply. Tractable, not fatal: `cmux-src/CLA.md` §2 grants Manaflow an irrevocable right to **sublicense** contributions, so cmux can issue its own GPL-3 §7 additional permission. Treat as a legal action item for any option that depends on it |

Note the inverse case: the **server** directories in cmux (`web/`, `workers/{ci-artifacts,iroh-v2,presence}`,
`services/iroh-relay-minter`, `cmux-tui/relays/cloudflare-do`) are **BUSL-1.1**. Do not vendor BUSL
code into the GPL-3 Windows client. `cmux-tui/` itself is MIT apart from that relay.

---

## 1. Reuse inventory — what is *already* cross-platform

Check this before replacing anything. A large fraction of cmux is not Apple-bound, and reusing it is
usually the strongest argument available to an advocate.

| Component | Path | Reuse verdict |
|---|---|---|
| Mux resource model, PTY runtime, socket server, resource router, SQLite journal | `cmux-tui/crates/cmux-tui-core` | **Strong reuse.** Rust, already a complete multiplexer with workspaces/screens/panes/tabs/terminals. Study doc [07](../cmux-study/07-cmux-tui.md). |
| VT parser + grid | `cmux-tui/crates/ghostty-vt`, `ghostty-vt-sys` | **Strong reuse.** ✅ *Corrected 2026-12-15 — this row previously said the Windows build path "has not been exercised"; that is wrong.* `ghostty-vt-sys/build.rs` carries deliberate Windows handling: it passes `-Dtarget=` on windows-gnu hosts specifically to avoid zig's `WindowsSdkNotFound`, knows zig emits `ghostty-vt-static.lib` (distinct from the `ghostty-vt.lib` import lib), mirrors it to `libghostty-vt-static.a` for MinGW name search, and links `static=ghostty-vt-static` on Windows targets. The comments describe failure modes someone actually hit. VT only — no renderer. ⚠️ Requires **Zig** and a populated `ghostty` submodule (see below). |
| ↳ `ghostty` submodule | `ghostty/` → `manaflow-ai/ghostty` @ `ef4f157` | ⚠️ **Not checked out** in this clone (empty directory). `ghostty-vt-sys` cannot build until it is cloned, and the fork's **OSC 99** addition cannot be inspected before then. Clone with `git submodule update --init ghostty`, or evaluate upstream's published `libghostty-vt` instead. |
| PTY allocation + process spawn | `cmux-tui/crates/cmux-pty` | **Mostly reusable.** ⚠️ *Corrected 2026-12-15 — an earlier revision of this row said "there is no ConPTY implementation." That was wrong.* The crate already **depends on `portable-pty`** and re-exports its types, and `lib.rs` carries a complete `#[cfg(not(unix))] mod platform` that opens and spawns via `native_pty_system()` — which on Windows **is** ConPTY. `src/macos.rs` is the Unix *specialisation*, not the only implementation. What is genuinely missing: `PSEUDOCONSOLE_PASSTHROUGH_MODE`, `PSEUDOCONSOLE_RESIZE_QUIRK`, the bundled-`conpty.dll` decision, and Windows equivalents for the fd-based APIs (`try_clone_reader_descriptor`, `cwd_descriptor`), which are `#[cfg(unix)]`-gated. |
| Chrome DevTools Protocol client | `cmux-tui/crates/cmux-tui-cdp` | **Strong reuse.** Blocking CDP client — pairs directly with WebView2's CDP surface (§6). |
| Userspace WireGuard (boringtun + smoltcp) | `cmux-tui/crates/cmux-wg` | **Strong reuse.** No kernel driver, no admin, no TUN adapter — a userspace TCP stack behind a SOCKS5 socket. Sidesteps the whole Windows VPN-driver problem (§11). |
| Noise-encrypted remote sessions, transports, relay | `cmux-tui/crates/cmux-remote`, `cmux-relay`, `cmux-remote-protocol` | **Strong reuse.** Pure Rust networking. |
| Fuzzy matcher for the command palette | `Native/CommandPaletteNucleoFFI` | **Direct reuse.** Rust (nucleo), no platform surface. |
| Remote SSH daemon | `daemon/remote` (Go) | **No port needed** — it runs on the *remote* Linux/macOS host. Windows is the client. Keep the manifest/SHA-256 pinning contract from study doc [06](../cmux-study/06-remote-and-ssh.md). |
| Cloud backend, workers | `web/` (Next.js), `workers/*` | **No port needed.** Server-side. |
| Agent chat sidecar | `agent-chat/` (Bun + React) | **Direct reuse** — Bun runs on Windows; it renders inside a browser surface. |
| Agent traffic router | `coderouter/` (Rust) | **Direct reuse.** |
| Transcript vault | `vault/` (Go) | **Direct reuse** (cross-compiles to Windows). |
| Wire contracts | `schemas/`, `docs/cli-contract.md`, `docs/events.md`, `docs/cli-command-tree.txt`, `web/data/cmux.schema.json` | **Frozen contracts** — copy, never redesign. |
| Agent-facing skills | `skills/` (25 skills, markdown) | **Direct reuse**, with macOS-specific instructions amended. |
| Shell integration for bash/zsh/fish/nushell | `Resources/shell-integration/` | **Partial reuse** — still correct for Git Bash / MSYS2 / WSL terminals. PowerShell and CMD are new (§13). |

---

## 2. UI shell — AppKit + SwiftUI

`Sources/cmuxApp.swift`, `Sources/AppDelegate.swift` (21k lines), `Sources/ContentView.swift` (18.5k),
`Packages/macOS/*UI`. Study doc [03](../cmux-study/03-macos-app-modules.md).

The load-bearing requirement: cmux re-parents real terminal views into an **AppKit portal layer above
SwiftUI** (`TerminalWindowPortal.swift`, `BrowserWindowPortal.swift`) because GPU surfaces and
webviews cannot live inside a declarative view tree. Whatever shell is chosen must support hosting
native child surfaces (a swap-chain panel and a WebView2 control) inside its layout.

| Candidate | Language | Licence | For | Against |
|---|---|---|---|---|
| **Win32 + Direct2D/DirectWrite**, Rust via `windows-rs` | Rust | MIT/Apache-2.0 | Total control over swap chains and child HWNDs; no runtime dependency; matches the "primitive, not a solution" ethos | Every widget (sidebar, palette, settings) is hand-built; large surface area |
| **WinUI 3 / Windows App SDK** | C#/C++ | MIT | The actual Microsoft-native look; `SwapChainPanel` and `WebView2` are first-class; Windows Terminal itself is built on it | Packaging/identity friction for unpackaged apps; C# interop with the Rust core adds a boundary |
| **Tauri 2** (WebView2 shell) | Rust + web | MIT/Apache-2.0 | Rust core with zero FFI seam; reuses cmux's existing web UIs (`webviews/`, `agent-chat/`) directly | A webview chrome around a GPU terminal is the exact "web app in a window" the anti-patterns forbid unless it wins on the rubric; nested WebView2 for browser panes is awkward |
| **Avalonia** | C# | MIT | Cross-platform, Skia-rendered, mature control set | Same C#↔Rust seam as WinUI without the native-feel payoff |
| **egui / iced** | Rust | MIT | Pure Rust, GPU-native, trivial to embed a terminal grid | Immediate-mode/young toolkits; hosting a WebView2 HWND is off the happy path; accessibility is weak |

✅ **Decided in sprint 0 — [ADR 0001](DECISIONS/0001-host-language-and-ui-shell.md): Rust + Win32 via `windows-rs`, DirectComposition visual hosting.**

⚠️ **Accessibility is the differentiator this table originally missed.** Hand-built chrome means
hand-built **UI Automation**: a WebView2 under your own child HWND has no UIA provider on the
container, and because content runs in a separate `msedgewebview2.exe` there is no documented
server-side API to make a child HWND an `IRawElementProviderFragment` — leaving the subtree orphaned
from screen readers *and* from cmux's own computer-use feature (sprint 12). Mitigation:
[`accesskit_windows`](https://lib.rs/crates/accesskit_windows) (MIT/Apache-2.0), adopted day one.

⚠️ **Version-line trap.** `accesskit_windows` 0.35.3 (2026-12-06) requires `windows ^0.62` **and
`windows-core ^0.62`**, which does **not** semver-match `windows` 0.101.0 (2026-11-30). Mixing them
puts two incompatible copies of `windows-core` — which defines the COM `Interface`/`IUnknown` traits —
in one binary, so COM pointers cannot cross the boundary without transmutes. **Pin the 0.62 line**
(`windows` 0.62.2 + `webview2-com` 0.39.1 + `accesskit_windows` 0.35.3) until AccessKit publishes
against 0.101. Note `windows` had no release at all between 0.62.2 (2025-10-06) and 0.101.0.

⚠️ **Child HWNDs clip; overlays don't survive.** A child HWND is composited above and clipped to its
parent rect and cannot be drawn over "not even adorners" — but `TerminalWindowPortal.swift` draws
`PaneSwapSelectionOverlayView` and `SplitDividerOverlayView` *above* hosted panes. Prefer DComp
visuals for panes and keep overlays as visuals in the same tree.

## 3. Terminal emulation + rendering — libghostty (Zig + Metal)

`Sources/GhosttyTerminalView.swift` (15k lines), `Packages/Shared/CmuxGhosttyKit`,
`ghostty/` submodule, `Resources/ghostty/`. Study doc [04](../cmux-study/04-terminal-engine.md).

Split the decision in two — **VT state machine** and **glyph rasteriser** — they need not come from
the same project.

| Candidate | Licence | For | Against |
|---|---|---|---|
| **`ghostty-vt` + own D3D11/D3D12 renderer** | MIT | Same VT semantics as the Mac app → highest behavioural parity, including the fork's **OSC 99** addition; already wrapped for Rust in-tree | Must write the renderer; Zig build step on Windows unproven |
| **`alacritty_terminal`** | Apache-2.0 | Battle-tested VT crate, widely embedded, clean API | Loses ghostty-specific semantics; OSC 99 would need adding |
| **`wezterm-term`** | MIT | Rich feature set (images, hyperlinks), Windows-first heritage, ConPTY already solved upstream in `portable-pty` | Heavier dependency; couples to wezterm's internal model |
| **Windows Terminal `TerminalCore`** | MIT | The most Windows-native option; DirectWrite text pipeline included (`AtlasEngine`) | C++/WinRT consumption from Rust is painful; not packaged for external embedding |

Renderer sub-slate: **D3D11** (simplest mature path) · **D3D12** · **`wgpu`** (Rust, portable, MIT/Apache-2.0)
· **Direct2D + DirectWrite** (easiest correct text shaping, ligatures, font fallback — but CPU-bound
at the fill rates cmux targets).

✅ **Decided in sprint 1 — [ADR 0002](DECISIONS/0002-vt-engine-pty-and-renderer.md): `ghostty-vt` over
upstream libghostty-vt `vt-1.1.0`, shipped as a DLL; shared device + shared glyph atlas.**

⚠️ **Three corrections to the rows above, established by that debate:**

1. **The fork buys nothing, and the submodule is off the critical path** — but ⚠️ *only OSC 99 needs a
   tee*. An earlier revision of this row (and ADR 0002's original text) claimed libghostty-vt exposes
   **no** notification callback, based on the three-field `Callbacks` struct in `cmux-src`'s Rust
   wrapper and upstream's main-branch header. **Reading the pinned 1.1.0 release header disproves
   that:** `vt/terminal.h` exports `GhosttyTerminalDesktopNotificationFn`, selected by
   `GHOSTTY_TERMINAL_OPT_DESKTOP_NOTIFICATION`, "called synchronously when the terminal receives OSC 9
   or OSC 777" — plus `GHOSTTY_TERMINAL_OPT_PROGRESS_REPORT` (OSC 9;4) and
   `GHOSTTY_TERMINAL_OPT_WRITE_PTY`. **OSC 99 is genuinely absent** (parsed-but-unimplemented upstream;
   no kitty-notification option in the enum), so the tee is scoped to 99 only — `OscTee::kitty_only()`
   — or OSC 9 would notify twice. The fork's OSC 99 does still sit above the C ABI, so use
   **upstream**, not `ef4f157`.
2. ⚠️ **MSVC cannot link the static library.** Upstream, verbatim: *"The static library works with
   clang, mingw and Zig, but not with MSVC's link.exe, which rejects some of its symbols and sections.
   With MSVC, use the DLL."* The gnu-ABI prebuilts *are* MSVC-linkable **as a DLL** — so no toolchain
   switch is needed and the `windows` 0.62 pin survives, but `ghostty-vt.dll` must be redistributed.
   Zig **0.17 exactly** for the from-source path.
3. **The renderer, not the parser, is the work.** Windows Terminal's AtlasEngine author measured
   `IDWriteFontFallback::MapCharacters` as the **largest CPU cost in the renderer**, source-commented
   "very slow." No VT crate supplies shaping, fallback, grapheme clustering, emoji or atlas residency.
   Per-pane swap chains are fine (Windows Terminal does this) but **per-pane atlases are the trap** —
   24 panes × 3 buffers × a private grow-only atlas is where the 3.0 GB gate dies. Use one shared
   `ID3D11Device` + one process-wide atlas keyed on **characters, not glyph indices**.

Forced-override parity note: the Mac app injects `macos-background-from-layer`,
`macos-titlebar-proxy-icon = hidden` and crucially `shell-integration = none` (cmux supplies its own).
The Windows config loader must keep the *third* override and drop the first two.

## 4. PTY — `forkpty`, process spawn

`Packages/macOS/CmuxTerminal/.../Surface/`, `cmux-tui/crates/cmux-pty/src/macos.rs`.

| Candidate | For | Against |
|---|---|---|
| **ConPTY via `windows-rs`** (`CreatePseudoConsole`, `ResizePseudoConsole`, `ClosePseudoConsole`; Win10 1809+) | The supported OS primitive; no third-party layer | Known quirks: synthesised resize repaints, VT translation on the conhost side, and no direct child-PID handle from the pty object |
| **`portable-pty`** (wezterm) | ConPTY already wrapped and hardened across many Windows versions, with a winpty fallback | Pulls in wezterm's abstraction; another dependency to track |
| **`conpty` / `windows-pty` crates** | Thin, focused | Smaller maintenance base — verify health before betting on it |
| **winpty** | Works pre-1809 | Legacy; the floor is 22H2 anyway |

✅ **Decided in sprint 1 — [ADR 0002](DECISIONS/0002-vt-engine-pty-and-renderer.md): `portable-pty` 0.9.0**,
behind `cmux-pty`'s existing API shape. Verified empirically to resolve against the `windows` 0.62 pin
with a single `windows-core` (it uses `winapi 0.3`, not `windows-sys`). It also already prefers a
`conpty.dll` beside the executable over the in-box ConPTY — the exact mechanism passthrough mode needs.

⚠️ **ConPTY is not a byte pipe, and this determines whether `vim`/`htop` pass sprint 1's exit check.**
conhost runs its own emulator and re-serialises output: a blanked line arrives as `CSI nX` rather than
spaces, widths are recomputed with conhost's tables (composed emoji shift), and private modes the host
does not know — **2026 synchronized output, 2027 grapheme clustering** — are silently dropped. Set
**`PSEUDOCONSOLE_PASSTHROUGH_MODE`** (0x8, Win11 22H2+) **and `PSEUDOCONSOLE_RESIZE_QUIRK`** (cmux
reflows its own buffer; ConPTY must not repaint). Multiple 2026 reports indicate the in-box host
**ignores** the passthrough flag and only the bundled `Microsoft.Windows.Console.ConPTY` runtime
honours it (MIT, ~2.2 MiB, `conpty.dll` + a version-matched `OpenConsole.exe`). Evaluate in week 1.

## 5. Process lifecycle — the hibernation problem

`Sources/App/AgentHibernationController*.swift` (~40 files), `AgentHibernationTranscriptGuard+*`.
Study doc [05](../cmux-study/05-agent-integration.md) §3.

⚠️ **This is the sharpest semantic gap in the port.** cmux hibernates an idle agent by sending
**SIGTERM to the process group**, after flushing the transcript, then resumes it later with the
agent's native resume command and the saved session ID. Windows has **no SIGTERM and no process
groups** in the POSIX sense.

Slate for the sprint-6 debate:

- **Job Objects** (`CreateJobObject` + `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) for the *containment*
  half — guarantees no orphaned agent subprocesses, which is what the process group bought.
- **`GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pgid)`** against a child started with
  `CREATE_NEW_PROCESS_GROUP` for the *graceful* half — the closest thing to SIGTERM, and the only way
  an agent gets a chance to flush.
- **`TerminateProcess`** as the forced fallback after a grace deadline — with the explicit consequence
  that the transcript guard must have already completed, or resume loses work.
- Combination is likely: ctrl-break → wait → terminate job. The ADR must state the grace window and
  what happens if an agent ignores the break.

## 6. Browser panes — WKWebView

`Sources/Panels/BrowserPanel.swift`, `Packages/macOS/CmuxBrowser/` (`CmuxWebView`,
`BrowserControlService`), ~100 `browser.*` socket methods, ~60 CLI verbs.
Study docs [02](../cmux-study/02-interface.md) §3, [05](../cmux-study/05-agent-integration.md) §7.

| Candidate | Licence | For | Against |
|---|---|---|---|
| **WebView2** | Runtime redistributable | Chromium; ships in Windows 11; `ExecuteScript`, `AddScriptToExecuteOnDocumentCreated`, `CallDevToolsProtocolMethod` (full CDP) cover snapshot/click/fill/eval/network/console in one API; profiles, cookies, downloads, WebAuthn all supported | Evergreen runtime is a deployment prerequisite on Win10; CDP-over-WebView2 has per-version gaps to verify |

⚠️ **Three WebView2 facts established by [ADR 0001](DECISIONS/0001-host-language-and-ui-shell.md) — read before sprint 7:**

1. **No headless mode.** WebView2 requires a window and a UI thread with a message loop. Microsoft's
   position on service/session-0 use is that it is "a WebView2 limitation with no workaround"
   ([WebView2Feedback#3458](https://github.com/MicrosoftEdge/WebView2Feedback/issues/3458));
   controller creation can return `S_OK` with a **NULL controller** on a non-visible window station.
   Sprint 7's exit check therefore needs a CI runner with an **interactive, auto-logon window
   station** — not a service. This is a CI-topology requirement, not a shell requirement.
2. **Process model.** One browser process per user data folder with shared network/GPU, but **a
   renderer per WebView2** (more under site isolation), and base processes do **not** exit when all
   webviews close. Use **profiles inside a single user data folder**, never one UDF per pane.
3. **Re-parenting is supported.** `put_ParentWindow` + `NotifyParentWindowPositionChanged` re-parent
   the WebView without recreating it; `put_RootVisualTarget` accepts an `IDCompositionVisual` and
   accepts `nullptr` to detach. Either path satisfies live pane moves. The visual path costs you
   **all input routing** — `SendMouseInput` (incl. explicit `LEAVE`), `SendPointerInput`,
   `SetCapture`/`ReleaseCapture`, cursor via `CursorChanged`.
| **CEF** | BSD-3 | Complete embedder control, off-screen rendering, identical across machines | ~150 MB bundle; you own Chromium updates and their CVE cadence |
| **Servo** | MPL-2.0 | Rust-native, embeddable | Not production-ready for an agent automation surface |
| **External Chrome/Edge over CDP** | — | Reuses `cmux-tui-cdp` verbatim; trivially headless-testable | Not an *embedded* pane — breaks the in-app browser feature as specified |

Import parity: `CmuxBrowser` imports from Chromium/Firefox/Safari profiles. On Windows that becomes
Edge/Chrome/Firefox — Safari drops out, Edge is new.

## 7. IPC — Unix domain control socket

`Packages/macOS/CmuxControlSocket/` (Server/Transport/Wire/Coordinator), `CLI/CLISocketPathResolver.swift`,
`Sources/TerminalController.swift`. Study doc [02](../cmux-study/02-interface.md) §3.

⚠️ **The access-control mode drives this decision, not the transport.** cmux's default `cmuxOnly` mode
requires proving *the caller descends from cmux's process tree*. On Unix that comes from peer
credentials. This asymmetry is the whole argument:

✅ **Decided in [ADR 0005](DECISIONS/0005-control-socket-transport.md): named pipes in byte mode, with
`cmuxOnly` proven by Job Object membership.** Three claims below were wrong and are struck; they are
left visible because this file is a record of leads, and the corrections are the useful part.

| Candidate | For | Against |
|---|---|---|
| ✅ **Named pipes** (`\\.\pipe\cmux-…`) | **`GetNamedPipeClientProcessId`** gives the caller's PID directly — documented since Vista. Security descriptors give real per-user ACLs. ~~Message mode fits the one-JSON-object-per-line framing~~ → **wrong, and backwards: `PIPE_TYPE_MESSAGE` boundaries are *write-call* boundaries, not `\n` boundaries. Byte mode is correct** | Path semantics differ from the documented socket paths; `--socket`/`CMUX_SOCKET_PATH` resolution order needs a Windows mapping. ~~And a parent-chain walk replaces the macOS ancestry check~~ → **a PID walk breaks in ordinary use: Windows does not reparent orphans, so the chain severs when an intermediate shell exits. Job Object membership instead** |
| ❌ **AF_UNIX on Windows** (Win10 1803+, real support) | Keeps the socket *path* contract (`~/.local/state/cmux/cmux.sock`). ~~and most of the CLI resolver logic unchanged~~ → **overstated: ~95% of the 548-line resolver decides *which name to try* and is transport-independent; only three leaf seams touch the filesystem, so both options keep nearly all of it.** Windows *does* enforce the socket file's DACL at `connect()` (`WSAEACCES`) | ~~**No `SO_PEERCRED` equivalent** → no peer PID~~ → **refuted: `SIO_AF_UNIX_GETPEERPID` returns the peer PID. But it is undocumented — absent from MS Learn for eight years — and this is the security decision for the whole programmable surface.** Plus `uds_windows` has a single maintainer and the OS feature is frozen (no `SOCK_DGRAM`, `socketpair`, `SCM_RIGHTS`) |
| ❌ **TCP loopback + capability token** | Trivial, and what the remote PTY bridge already does | Any local process can connect; relies entirely on the token; port management and firewall prompts |

⚠️ **The real finding, from ADR 0005's adjudication:** on Windows **no** ancestry proof is a security
boundary. `PROC_THREAD_ATTRIBUTE_PARENT_PROCESS` inherits the job object as well as the reported
parent, so one technique defeats the PID walk and `IsProcessInJob` identically. `cmuxOnly` on Windows
is accident-prevention and defence-in-depth, **not** the stronger-than-same-user tier it is on macOS.
Recorded as a parity gap in [`PARITY.md`](PARITY.md) rather than papered over.

Secondary: the capability secret lives in the macOS Keychain today → see §10.

## 8. Notifications + the blue ring

`Sources/TerminalNotificationStore*.swift`, `GhosttySurfaceScrollView` ring layer,
`GhosttyDesktopNotificationIngress`. Study doc [04](../cmux-study/04-terminal-engine.md) Flow B.

The ring itself is just rendering — it ports with the shell. The *OS banner* is the decision:

| Candidate | For | Against |
|---|---|---|
| **Windows App SDK `AppNotificationManager`** | Current supported API; XML payloads; activation callbacks route clicks back to the right surface | ~~Needs **package identity**~~ — **struck, ADR 0008**: `Register()` auto-registers an unpackaged process as its own COM server; identity is not required for showing. The real blocker is that `windows` has **no binding** for this namespace ([windows-rs#5550](https://github.com/microsoft/windows-rs/issues/5550)), and the only Rust path pins `windows` 0.101 against cmux-win's 0.62 |
| **WinRT `ToastNotification`** (`Windows.UI.Notifications`) — **chosen, ADR 0008** | Long-standing, well documented, usable unpackaged with a registered AUMID; in-box OS component, nothing redistributed; present in `windows` 0.62 as `UI_Notifications` + `Win32_UI_Notifications` | Older surface, maintenance-only for new non-UWP work; activation plumbing is manual |
| **`winrt-notification` / `tauri-winrt-notification` crate** | Pure Rust, quick. **Verified (ADR 0008)**: 0.8.1 resolves on the existing `windows v0.62.2` — one `windows-core` workspace-wide | Thin wrapper — ~~verify it exposes activation payloads~~ **it does not**: its own docs admit no `launch`, `activationType`, `Tag` or `Group`, and `on_activated` only covers an on-screen toast while the process lives. Cold-start clicks need a hand-written `INotificationActivationCallback` |
| Custom in-app toast only | No identity requirements at all | Loses Action Center integration and notifications while unfocused — a parity regression on the headline feature |

## 9. Sidebar telemetry sources

Study doc [03](../cmux-study/03-macos-app-modules.md) §4.

| Signal | macOS mechanism | Windows replacement |
|---|---|---|
| **Listening ports** | `PortScanner*.swift` reads kernel socket tables directly (no `lsof`) | **`GetExtendedTcpTable` / `GetExtendedUdpTable`** (iphlpapi) with `TCP_TABLE_OWNER_PID_LISTENER` — a direct equivalent, same no-subprocess property |
| **git branch / dirty** | ~~`CmuxGit.GitMetadataService` parses `.git` directly~~ → **wrong: it executes the `git` binary.** `SystemGitExecutableResolver` picks it from a candidate list and `SystemWorkspaceChangesGitRunner` runs it under `boundedCommandWallTimeLimit` (30 s). The parse-don't-shell property is `PortScanner`'s and was attached to the wrong component | ✅ **Decided ([ADR 0006](DECISIONS/0006-shell-integration.md)): invoke `git.exe`**, resolved from `PATH` then `%ProgramFiles%\Git\cmd`, with `CREATE_NO_WINDOW` and the same 30 s bound. `libgit2`/`gix` is unnecessary — `git.exe` already handles worktrees, submodules, sparse checkouts and `safe.directory`. Watchers via **`ReadDirectoryChangesW`** (`notify`) stand |
| **cwd** | OSC 7 / shell `report_pwd` | Unchanged — comes over the wire |
| **PR status** | GitHub REST, token from `GH_TOKEN` / `gh auth token` | Unchanged (`gh` runs on Windows) |

## 10. Secrets — Keychain

`Packages/Shared/CmuxAuthRuntime`, control-socket capability secret, Stack Auth tokens.

**Windows Credential Manager** (`CredWrite`/`CredRead`, `wincred.h`; Rust `keyring` crate) is the
like-for-like answer. **DPAPI** (`CryptProtectData`) is the alternative for blob-at-rest. The debate
point is per-item ACL granularity and what happens on roaming profiles.

## 11. VPN tunnel to Cloud VMs — NetworkExtension + WireGuardKit

`TunnelExtension/PacketTunnelProvider.swift`, `vendor/WireGuardKit`,
`Packages/macOS/CmuxCloudTunnelCore`. Study doc [06](../cmux-study/06-remote-and-ssh.md) §4.

| Candidate | For | Against |
|---|---|---|
| **`cmux-wg`** (in-repo, boringtun + smoltcp) | **No driver, no admin, no UAC, no adapter** — userspace TCP stack exposed via an owner-only SOCKS5 socket. Already written and MIT. `cmux wg hub` shares one peer | Not a system-wide VPN: only traffic routed through the SOCKS proxy is tunnelled, so anything outside cmux's own panes won't see the private network |
| **WireGuard NT** (`wireguard-nt` + `wintun`) | Real system-wide tunnel, kernel-speed | Driver install needs admin; signed-driver distribution burden; UAC prompt at setup |
| **`wireguard-windows` service model** | Upstream-maintained service + tooling | Installs a Windows service; heavier footprint than a terminal app should carry |

## 12. Packaging, signing, update

`release.yml`, Sparkle (`CmuxUpdater`), DMG, notarization, Homebrew cask.
Study doc [10](../cmux-study/10-testing-and-ci.md).

| Concern | Candidates |
|---|---|
| Installer | **MSIX** (identity for §8, App Installer auto-update, Store-ready) · **MSI/WiX** · **NSIS** · plain portable zip |
| Updater | **WinSparkle** — ⚠️ *reads the same `appcast.xml` format as Sparkle*, so `scripts/sparkle_generate_appcast.sh` and the existing stable/nightly/RC feed split may carry over nearly unchanged · **Velopack** · **Squirrel.Windows** · **MSIX + App Installer** |
| Distribution | **winget** · **Scoop** · **Chocolatey** · direct download (replaces the Homebrew cask) |
| Signing | Authenticode (EV or OV + SmartScreen reputation build-up). Replaces codesign/notarize/staple/`syspolicy_check` |
| CI | `windows-latest` GitHub runners replace the macOS lanes in `.github/workflows/ci-macos.yml`, `release.yml` |

## 13. Shell integration

`Resources/shell-integration/` (zsh, bash, fish, nushell) reporting `report_pwd`, `report_git_branch`,
`report_pr`, `report_tty`, `report_shell_state`, `ports_kick`.
Study doc [04](../cmux-study/04-terminal-engine.md) §Shell integration.

✅ **Decided in [ADR 0006](DECISIONS/0006-shell-integration.md): the bootstrap travels in an
environment variable and is executed with `Invoke-Expression`.** Two claims below were wrong.

~~New work: **PowerShell** (`$PROFILE` injection, …)~~ → **`$PROFILE` injection is not buildable.**
`$PROFILE` is computed inside the engine from `$PSHOME` and the per-host Documents path; **no
environment variable or launch argument redirects it**, so there is no `ZDOTDIR` analogue. A
"cmux-owned profile that loads automatically" can only exist by occupying one of the four hardcoded
paths — i.e. by editing the user's own file, which the constraint forbids.

~~or accept degraded telemetry~~ for CMD → **sharpened**: cwd is *free* on CMD via a per-child
`PROMPT=` carrying `OSC 9;9` around `$P$G`, because CMD recomputes `$P` on every redraw. Everything
else (branch, PR, live `ports_kick`) needs a per-command hook CMD does not have at all. Those are a
recorded parity gap, not a quality setting.

⚠️ **The decisive fact, and it kills every file-based design**: on a **stock** Windows 11 client the
effective execution policy is `Restricted`, which "prevents running of all script files, including …
module script files (`.psm1`), and PowerShell profiles (`.ps1`)". Group Policy overrides every scope,
including `-ExecutionPolicy Bypass`. But `Restricted` still "permits individual commands" — **inline
command text is never gated**. Hence the environment variable, which carries 32,767 characters where
a command line cannot.

Also corrected: `-NoProfile` must **not** be used. PowerShell's hook *is* `function prompt`, which
*replaces* rather than appends, and Starship/oh-my-posh replace it wholesale — so the user's profile
must load **first** and the bootstrap must capture and wrap the result. This is upstream issue #5164
(startup files appending to `PROMPT_COMMAND` after cmux's bootstrap) in Windows clothing.

**Clink is deferred, not rejected** — the maintained fork is GPL-3.0 (compatible; the unmaintained
`mridgers` original was MIT), but `clink inject --pid` uses remote-thread DLL injection, which
endpoint-security products flag. Revisit after sprint 14's signing.

Existing bash/zsh/fish scripts keep working for Git Bash, MSYS2 and WSL terminals — **with one
structural change**: they pipe to `nc -U`/`ncat`/`socat`, none of which exists on Windows or speaks
named pipes. They must go through `cmux.exe`, which is a Job Object descendant and therefore admitted
by `cmuxOnly`.

## 14. Automation surfaces

| Surface | macOS | Windows candidates |
|---|---|---|
| Scripting suite | AppleScript `Resources/cmux.sdef` | **COM automation object** (IDispatch — the real analogue, scriptable from PowerShell/VBScript/Python) · **PowerShell module** wrapping the CLI · **UIA provider** |
| URL deeplinks | `cmux://…`, `ssh://`, `http(s)://` via `AppDelegate.application(_:open:)` | Registry: `HKCU\Software\Classes\cmux` with a `URL Protocol` value + `shell\open\command`. Same scheme strings from `schemas/deeplinks/agent-link.json` |
| Computer use | Accessibility API + screen capture (`CmuxComputerUse`, `cmux-cua`) | **UI Automation (UIA)** + **`SendInput`** + **`Windows.Graphics.Capture`** (WinRT) or `BitBlt` fallback |
| Single instance | — | Named mutex (`CmuxWindowing` equivalent) |
| Autostart | launchd | **Task Scheduler** — `cmux-tui/crates/chatmux-relay/src/autostart.rs` already implements this path |

## 15. SSH client

`Packages/macOS/CmuxRemoteSession` — `NativeSSHConnectionBroker` uses **ControlMaster/ControlPath**
multiplexing over `/usr/bin/ssh`, plus `ssh -N -R` reverse forwards for the CLI relay.
Study doc [06](../cmux-study/06-remote-and-ssh.md) §2.

⚠️ **Win32 OpenSSH does not support ControlMaster.** Verify current status during the sprint-9
debate, but plan for its absence — connection reuse is load-bearing for cmux's SSH workspaces (one
`hello`, one persistent slot, many PTY attaches).

| Candidate | For | Against |
|---|---|---|
| **`russh`** (Rust) | In-process multiplexed channels — *better* than ControlMaster, no subprocess at all; reverse forwards are first-class | Must implement known-hosts, agent auth, config parsing to match users' `~/.ssh/config` expectations |
| **Win32 OpenSSH subprocess** | Users' existing keys, agent, and `~/.ssh/config` work untouched | No ControlMaster → either one process per attach, or build multiplexing above it |
| **libssh2 / ssh2-rs** | Mature C core | Fewer modern algorithms; async story is awkward |
| **WSL `ssh`** | Full OpenSSH including ControlMaster | Requires WSL; path/credential translation; unacceptable as a hard dependency for a native app |

## 16. No-Windows-equivalent set

Handle per the substitution rule in [`PROMPT.md`](PROMPT.md); record the outcome in
[`PARITY.md`](PARITY.md) with a reason. Do not silently drop.

| Feature | `cmux-src` | Why it cannot port | Required disposition |
|---|---|---|---|
| iOS Simulator pane | `Sources/Panels/` Simulator panels, `CmuxSimulator`, `S/CmuxSimulatorStreamKit` | `simctl` and the iOS runtimes are macOS-only | **Substitute**: keep the pane + `simulator.*` socket surface, retarget to Android emulator (adb) *or* a remote-Mac simulator stream. The streaming codec in `CmuxSimulatorStreamKit` is reusable |
| AppleScript suite | `Resources/cmux.sdef` | No AppleScript on Windows | **Substitute**: COM automation object + PowerShell module (§14) covering the same verbs |
| Notarization / Gatekeeper / `syspolicy_check` | `release.yml` | Apple-only trust system | **Substitute**: Authenticode + SmartScreen reputation (§12) |
| APNs phone push | `CmuxPhonePush` | Apple push service | **Keep as-is** — the Windows host talks to the same backend, which still pushes to *iOS* companions. Only a Windows-phone client would be a non-goal, and there is none |
