# ADR 0001 — What language and UI shell hosts the Windows cmux application?

- **Sprint:** 0 — Recon & contract extraction
- **Date:** 2026-12-15
- **Status:** accepted
- **Reversal cost:** **high** — this is the app. Reversing means rewriting the shell, though the Rust
  core, control socket and contracts survive any shell change.

## Binding constraint

- **What:** cmux does not render terminals or webviews inside its declarative view tree. It re-parents
  real native views into a "portal" layer composited above SwiftUI. The Windows shell must (a) host a
  GPU swap-chain per terminal pane, (b) host a WebView2 per browser pane, (c) support dozens at once,
  (d) move a surface live between panes **without destroying it** (a terminal must not lose its PTY or
  scrollback), (e) stay drivable headlessly from the control socket.
- **Where:** `cmux-src/Sources/TerminalWindowPortal.swift`, `BrowserWindowPortal.swift`,
  `Sources/WorkspaceContentView.swift`
- **Spec:** [`cmux-study/03-macos-app-modules.md`](../../cmux-study/03-macos-app-modules.md) §2

## Candidate slate

| | Option | Argued by |
|---|---|---|
| A | Rust + Win32 via `windows-rs`, own compositor (Direct2D/DirectWrite + D3D11/wgpu), child HWNDs or DComp visuals | Advocate A |
| B | C# + WinUI 3 / Windows App SDK, `SwapChainPanel` + stock `WebView2` control | Advocate B — **did not return** |
| C | "One chrome webview, N native portals" — Rust core + Win32/DComp portal + WebView2-rendered chrome (`wry`) | Challenger |

⚠️ **Process note:** Advocate B's agent returned **after** initial adjudication was written (a prior
Advocate A run stalled entirely and was relaunched). The first pass therefore scored B on the
Challenger's hostile summary plus orchestrator verification. B's own case was then reconciled in full
— see [Amendment 1](#amendment-1--advocate-b-reconciliation). It moved two scores and refuted one
Challenger claim, but **did not change the outcome**. Recorded rather than hidden.

---

## Positions

### Advocate A — Rust + Win32

| | |
|---|---|
| **Position** | The only option where cmux's existing Rust core needs **zero FFI**, and where the portal layer *is* the native thing rather than being emulated inside a declarative tree. |
| **Integration** | DirectComposition visual tree the app owns: `IDXGIFactory2::CreateSwapChainForComposition` → `IDCompositionVisual2::SetContent` for terminals; `CreateCoreWebView2CompositionController` → `put_RootVisualTarget` for browser panes. Live move = `RemoveVisual`/`AddVisual` + `SetOffsetX/Y` + one `Commit`, leaving swap chain, webview and PTY untouched. Chrome in Direct2D + DirectWrite. |
| **Windows floor** | Win10 1803 practical; WebView2 Evergreen only (already present); **no package identity, no admin**; single static binary |
| **Licence** | `windows`/`windows-webview`/`wgpu` MIT OR Apache-2.0; `nucleo` MPL-2.0; libghostty-vt MIT. All ✅ GPL-3 |
| **Maintenance** | `windows` 0.101.0 (2026-11-30), Microsoft first-party (Kenny Kerr); 0.100 wave added `windows-webview`/`windows-composition`/`windows-canvas` |
| **Performance** | Default per-process USER object quota is 10,000; dozens of child-HWND panes is ~0.3% of it, and **zero** on the DComp visual path. No published figure for max concurrent composition swap chains — needs a spike |
| **Agent-testability** | Control socket is an in-process Rust task on a named pipe, mutating the same structs the renderer reads. Headless via a message-only window with no `IDCompositionTarget` |
| **Worst failure** | "The chrome, not the panes" — IME/TSF, per-monitor DPI v2, focus order, theming and above all **UI Automation** are free in WinUI and hand-written here. Mitigation: control socket as the primary automation contract, small v1 widget set, UIA as tracked follow-up |
| **Struck claims** | MSVC/SDK install size "~2–4 GB" (self-marked approximate); WARP/headless-DComp CI behaviour (self-marked unverified) |

### Advocate B — C# + WinUI 3

**Returned late, after initial adjudication.** Reconciled in [Amendment 1](#amendment-1--advocate-b-reconciliation); the
scores below are post-reconciliation.

| | |
|---|---|
| **Position** | The only option where a per-pane GPU swap-chain, a per-pane Chromium webview with full CDP, and OS notifications with click-to-focus are all first-party shipped controls rather than things we build — while the already-Rust core stays Rust behind one narrow C ABI. |
| **Integration** | Key insight: the macOS portal `WindowTerminalHostView` is a **flat host view with absolutely-positioned children** (`entriesByHostedId`, `synchronizeAllEntriesFromExternalGeometryChange`), never a nested tree. Windows analogue = a flat XAML `Canvas` above the chrome, `Panel.ZIndex` ordered. Terminals: `SwapChainPanel` + `ISwapChainPanelNative::SetSwapChain`, swap chain created in Rust via `CreateSwapChainForComposition`. **(d) is satisfied by never unparenting** — split/move/zoom is `Canvas.SetLeft/Top` + `Width/Height`, so no `Unloaded` fires and PTY/scrollback/swap-chain binding survive. Cross-window drag re-calls `SetSwapChain` with the same `IDXGISwapChain1` — **self-flagged as needing a day-one spike, no doc states it explicitly**. |
| **Windows floor** | Win10 1809/17763; Windows App Runtime required (framework-dependent or self-contained); .NET 10 LTS (to 2028-11-14); **no MSIX or admin required** |
| **Licence** | Honest two-layer answer: App SDK *source* is MIT, but the **shipped runtime framework package is Microsoft Software License Terms, not MIT** — "not a GPL-compatible licence". Argues GPL-3 §1 covers it (window system / object-code interpreter), and that since cmux is GPL-3-**or-later** with Manaflow holding copyright, cmux can grant its own §7 additional permission. Cites precedent `world-time-flyout#5` |
| **Maintenance** | WASDK 2.7.2 (2026-12-08), monthly cadence; 2.0 line serviced to 2027-04-29. But `microsoft-ui-xaml` has **~2.2k open issues / 365 open PRs**, external code contributions not yet accepted, Microsoft "acknowledged resourcing constraints" ([#10700](https://github.com/microsoft/microsoft-ui-xaml/discussions/10700)) |
| **Performance** | WinUI cold launch 308 ms on Win11 x64 vs WPF 524 ms ([mrlacey/WinAppLaunchCompare](https://github.com/mrlacey/WinAppLaunchCompare)); cites counter-evidence (23.6 MB WinUI vs 16.6 MB WPF tray shell). States plainly: **no published figure for 30+ simultaneous SwapChainPanels/WebView2s — must be a spike** |
| **Agent-testability** | The control socket is reused Rust serving from the native layer with **no XAML dependency** — the process answers `read_screen`/`browser.*` before any window exists. Concedes UIA needs an interactive desktop session, and that DirectX surfaces appear to UIA as opaque rectangles so terminal *content* assertions must go through `read_screen` — which is how cmux already tests |
| **Worst failure** | ⚠️ **Self-disclosed and decisive:** Microsoft's own Terminal team **refuses to adopt WinUI 3 for exactly this workload** — "each pane is a swapchainpanel with a transparent background… undocked swapchains can't have transparent backgrounds" (Griese, 2024-04-25), plus warnings on "disk footprint, commit charge and startup time" (Howett) ([terminal#17127](https://github.com/microsoft/terminal/discussions/17127)). Parity cost: cmux's `background-blur`/opacity settings degrade to in-swap-chain alpha with no acrylic sampling. The composition escape hatch is closed — lifted `Microsoft.UI.Composition` exposes no documented `ICompositorInterop` equivalent |
| **Mitigation offered** | Pin and self-contain the framework package; keep 100% of rendering in Rust behind the swap chain so a XAML regression costs chrome not pane content; record the blur gap in `PARITY.md`; **keep the portal behind an `IPaneSurfaceHost` interface whose second implementation is raw `DCompositionCreateDevice2` + child HWNDs** |
| **Struck claims** | `AppNotificationManager` "does not require package identity" — **refuted**, see Amendment 1. Cross-window swap-chain rebind (self-marked unverified) |

### Challenger

| | |
|---|---|
| **Kill shot on A** | You are not writing a compositor, you are writing an **accessibility stack**. A WebView2 under your own child HWND has no UIA provider on the container, and because content lives in a separate `msedgewebview2.exe` there is no documented server-side API to make a child HWND an `IRawElementProviderFragment` — the subtree is orphaned from NVDA *and* from cmux-win's own computer-use feature (sprint 12). The real mitigation is AccessKit, which A failed to name. Plus hand-rolled TSF/IMM32 text store for sprint 1's IME exit check. |
| **Kill shot on B** | Two **unfixed Microsoft defects** land on exactly the features sprints 7 and 12 must ship: [microsoft-ui-xaml#12242](https://github.com/microsoft/microsoft-ui-xaml/issues/12242) (recursive UIA tree `InputSiteWindowClass`↔`WebView2`; Microsoft's own `winapp ui search` hung indefinitely, [winappCli#1083](https://github.com/microsoft/winappCli/issues/1083), fixed only client-side) and [#10826](https://github.com/microsoft/microsoft-ui-xaml/issues/10826) (a `CoreWebView2Controller` parented to a WinUI 3 HWND is completely non-interactive on Win11 24H2 / WASDK 1.8.1). You cannot substitute your own composition host: QI'ing a `Microsoft.UI.Composition` visual for `IDCompositionTarget` returns `E_NOINTERFACE` ([#7767](https://github.com/microsoft/microsoft-ui-xaml/issues/7767)). On (d), moving a `WebView2` between XAML parents fires `Unloaded`/`Loaded` with `E_NER_INVALID_OPERATION`, `Source` reset and layout collapse. **Licence:** the Windows App SDK framework package is a separately versioned redistributable that does *not* ship with Windows, so the GPL-3 §1 System Library exemption's "normal form of packaging a Major Component" prong fails. |
| **Shared blind spot** | **(e) is unachievable as specified, for both options.** WebView2 has no headless mode — it needs a window and a UI thread with a message loop; Microsoft's position on service/session-0 use is "a WebView2 limitation with no workaround" ([WebView2Feedback#3458](https://github.com/MicrosoftEdge/WebView2Feedback/issues/3458)); `go-webview2#87` reports controller creation returning `S_OK` with a **NULL controller** on a non-visible window station. Also: **(d) is not free at the HWND level** — child HWNDs clip to the parent rect and cannot be drawn over "not even adorners", yet `TerminalWindowPortal.swift` draws `PaneSwapSelectionOverlayView` and `SplitDividerOverlayView` *above* hosted panes. And: a renderer process per WebView2, with base processes that do not exit when webviews close — mitigated by **profiles inside one user data folder**, not multiple UDFs. |
| **Option C** | One chrome WebView2 (`wry` `build_as_child`) rendering cmux's existing `webviews/` assets, plus N sibling native portal HWNDs owned by a Rust layout engine. Buys the chrome's entire UIA tree free from Chromium's own provider — deleting A's largest cost. `wry` 0.58.2 (2026-11-26) MIT/Apache. Worst failure: the chrome webview becomes load-bearing for an empty window, and [tauri#15624](https://github.com/tauri-apps/tauri/issues/15624) / [wry#1932](https://github.com/tauri-apps/wry/issues/1932) suggest that path is thinly maintained. **Explicitly offered as a sprint-8 refinement of A, not a rival** — A's skeleton is C's skeleton. |
| **If forced to ship Monday** | **Option A** — the licence gate is clean without a lawyer; (d) is a documented one-line API in a raw-HWND host versus a fight with `Unloaded`/`Loaded` in XAML; the core is already Rust so nothing marshals inside the control socket's 10 s main-actor deadline; and B's two disqualifying defects are third-party and unscheduled. But adopt AccessKit **day one**, not "later", and budget a TSF text store for sprint 1. |
| **Most load-bearing fact** | `put_ParentWindow` + `NotifyParentWindowPositionChanged` — WebView2 re-parenting **is** supported in raw-HWND hosting, making (d) one `SetWindowPos`. No PTY, scrollback or DOM lost. This favours a raw-HWND host over a XAML tree. |

---

## Orchestrator verification

Four disputed or missing facts were checked directly, because they were load-bearing and the agents
disagreed.

| # | Claim | Verdict |
|---|---|---|
| 1 | A: `put_RootVisualTarget` accepts a DComp visual and supports live detach | ✅ **Confirmed.** Microsoft docs, verbatim: "The RootVisualTarget property can be an IDCompositionVisual or a Windows::UI::Composition::ContainerVisual… supports being set to nullptr to disconnect the WebView from the app's visual tree." **But** the same page's sample shows visual hosting requires the app to hand-relay all input — `SendMouseInput` incl. explicit `LEAVE`, `SendPointerInput`, `SetCapture`/`ReleaseCapture`, cursor via `CursorChanged`. A understated this; the Challenger caught it. |
| 2 | A: `windows` 0.101.0 is current (2026-11-30) vs Challenger: stuck at 0.62.2 since Oct 2025 | ✅ **Both partly right.** `windows` 0.101.0 published **2026-11-30**; the previous release really was **0.62.2 (2025-10-06)**. The 14-month umbrella gap was real and **closed two weeks ago**. The Challenger's "unlanded for 14 months" is now stale; A's "current" is true but *two weeks* old. |
| 3 | Challenger: `accesskit_windows` risks going stale | ❌ **Wrong on staleness** — 0.35.3 published **2026-12-06**, nine days ago. |
| 4 | **Neither agent checked:** does AccessKit compose with `windows` 0.101? | ⚠️ **No.** `accesskit_windows` 0.35.3 requires `windows ^0.62.0` **and `windows-core ^0.62.0`**. Under Cargo 0.x semver, `^0.62.0` does **not** match 0.101.0. Using both pulls in two incompatible copies of `windows-core`, which defines the COM `Interface`/`IUnknown` traits — so AccessKit's `IRawElementProviderSimple` implementations are **not interchangeable** with the app's own COM types without raw-pointer transmutes. |

Finding 4 is the decisive one and emerged from adjudication, not from either agent: **the Challenger's
prescribed fix for A's single biggest weakness does not compose with the dependency version A
proposed.** It forces an explicit version-line choice (below).

Also verified: `windows-webview` 0.101.0 (2026-11-30) has only **three** published versions ever
(`0.0.0` placeholder → 0.100.0 → 0.101.0), so it is a two-release-old crate — a maturity risk A
presented as a settled first-party option. `webview2-com` 0.39.1 (2026-03-11) is the mature
alternative.

---

## Adjudication

Criterion 3 is a gate: an option scoring 1 is eliminated before the rest is tallied.

Scores are post-reconciliation with Advocate B's late submission (Amendment 1); ↑ marks a score B's
own case earned above the first pass.

| Criterion | A | B | C | Reasoning |
|---|---|---|---|---|
| 1. Parity coverage | 5 | 3 ↑ | 5 | A/C satisfy (a)–(d) with documented APIs. B's flat-`Canvas` design genuinely solves in-window (d) by never unparenting — but cross-window drag is unverified, [#10826](https://github.com/microsoft/microsoft-ui-xaml/issues/10826) breaks HWND-parented browser panes on 24H2, and transparent swap-chain backgrounds (cmux's background-blur) are documented-unsupported |
| 2. Native Windows feel | 3 | 5 | 3 | B's genuine win — Fluent, theming, DPI, focus order free. A/C hand-build chrome |
| 3. **GPL-3 compat (gate)** | 5 | **3** ↑ | 5 | A/C: MIT/Apache throughout; WebView2 is `SystemComponent=1`, preinstalled on Win11 — a clean System Library argument. B's shipped App SDK runtime is under Microsoft terms, not MIT, so it needs a §7 additional permission — but **`CLA.md` §2 makes that unilaterally grantable** (Amendment 1). A real legal action item, **not a gate** |
| 4. Maintenance health | 3 | 3 | 3 | A's `windows` line resolved a 14-month gap only 2 weeks ago; `windows-webview` is 2 releases old; AccessKit is active but on a different line. B ships monthly but carries ~2.2k open issues, no external code contributions, acknowledged resourcing constraints, and two unfixed defects on cmux's critical path |
| 5. Performance headroom | 5 | 3 | 4 | Zero-FFI Rust core vs P/Invoke on the VT-grid hot path and inside the 10 s main-actor deadline. Neither has a figure for 30+ surfaces |
| 6. Agent-testability | 4 | 4 ↑ | 4 | B is right that the socket is reused Rust with no XAML dependency, so it tests the same way. The recursive-UIA hang ([#12242](https://github.com/microsoft/microsoft-ui-xaml/issues/12242)) costs it GUI-level assertions. *All* options capped by the WebView2 headless limit |
| 7. Runtime/bundle cost | 5 | 3 | 4 | A: single unpackaged exe, WebView2 only. B: App SDK framework package + .NET runtime + bootstrap DLL |
| 8. Dead-end risk | 4 | 2 | 4 | A's shell is replaceable behind the socket + Rust core; B's defects are third-party and unscheduled, and its own advocate proposes escaping to A's architecture via `IPaneSurfaceHost` |
| **Total** | **34** | **26** | **32** | |

## Decision

**Option A — Rust + Win32 via `windows-rs`, with DirectComposition visual hosting.**

The argument that carried it is not "Rust is nice" but the licence gate plus constraint (d): A and C
clear GPL-3 without a legal action item, while B requires a §7 additional permission that becomes a
real blocker the moment GPL-3 code is lifted out of `cmux-src` rather than written fresh. On (d),
WebView2 re-parenting is a documented one-line API in a raw-HWND/DComp host and an undocumented fight
with XAML lifecycle events in B. And because cmux's core is already Rust, nothing marshals across a
P/Invoke boundary inside the control socket's 10 s main-actor deadline.

The Challenger agreed with A on the outcome while landing the sharpest critique of it — the
accessibility gap — and that critique is adopted as a binding condition, not a footnote.

**Option C is not rejected; it is deferred.** The Challenger itself framed it as a sprint-8 refinement
whose skeleton is identical to A's. Revisit when chrome widget count makes hand-built UI the dominant
cost.

### Rejected

| Option | Killing reason |
|---|---|
| B — C# + WinUI 3 | **Not the licence** — Amendment 1 establishes that is tractable. B loses on the workload itself: Microsoft's own Terminal team declines WinUI 3 for precisely this use case because **undocked swap chains cannot have transparent backgrounds** ([terminal#17127](https://github.com/microsoft/terminal/discussions/17127)), which costs cmux's background-blur/opacity outright, and the lifted-`Microsoft.UI.Composition` escape hatch is closed (no documented `ICompositorInterop` equivalent). Compounded by two unfixed third-party defects on the critical path — [#10826](https://github.com/microsoft/microsoft-ui-xaml/issues/10826) (HWND-parented `CoreWebView2Controller` non-interactive on 24H2) and [#12242](https://github.com/microsoft/microsoft-ui-xaml/issues/12242) (recursive UIA tree that hung Microsoft's own automation CLI) — landing on sprints 7 and 12. **B's own advocate proposes `IPaneSurfaceHost` with a raw-DComp second implementation as the mitigation, i.e. an escape route to Option A.** When the fallback for the chosen option is the rejected option, pick the fallback |

### Binding conditions

Adopted from the Challenger. These are requirements on sprints 1–2, not aspirations.

1. **AccessKit on day one.** `accesskit_windows` is a sprint-2 dependency, not a follow-up. The
   control socket is the *primary* automation contract, but UIA is not optional — cmux-win's own
   computer-use feature (sprint 12) would otherwise be blind to cmux-win's own UI.
2. **Pin the `windows` 0.62 line initially.** Per verification finding 4, `accesskit_windows` 0.35.3
   requires `windows ^0.62` / `windows-core ^0.62`. Use `windows 0.62.2` + `webview2-com` 0.39.1
   (which is of that era) so the app, the WebView2 binding and the accessibility provider share one
   `windows-core`. Forgo `windows-webview` 0.101 for now — it is two releases old and on the wrong
   line. **Migrate the whole set to the 0.101 line when `accesskit_windows` publishes against it.**
3. **Budget a TSF text store** for sprint 1's IME/dead-key exit check. Do not assume `WM_IME_*`
   handling suffices.
4. **DComp visual hosting means owning input routing.** Per verification finding 1, implement
   `SendMouseInput` (incl. explicit `LEAVE`), `SendPointerInput`, `SetCapture`/`ReleaseCapture` and
   `CursorChanged` for every browser pane. Track
   [WebView2Feedback#5712](https://github.com/MicrosoftEdge/WebView2Feedback/issues/5712) (DComp
   WebView stops responding after a drag outside the host while `SendMouseInput` still returns S_OK).
5. **Overlays must not be clipped.** Child HWNDs clip to the parent rect and cannot be drawn over.
   cmux draws `PaneSwapSelectionOverlayView` and `SplitDividerOverlayView` above hosted panes, so
   prefer DComp visuals for panes over child HWNDs, and keep overlays as visuals in the same tree.
6. **Browser panes use profiles inside one user data folder**, not one UDF per pane.
7. **Put the portal behind an `IPaneSurfaceHost` seam.** Adopted from Advocate B's own mitigation
   list — it is good engineering regardless of which shell won, and it is what keeps criterion 8
   (dead-end risk) at 4 rather than 2. One implementation now (DComp visuals); the seam makes a
   future child-HWND or Option-C chrome swap a contained change.
8. **Preserve `background-blur` / background-opacity.** `cmux-src` exposes these
   (`GhosttyBackgroundBlur`); the DComp path can sample behind a pane, and this is a capability
   Option B provably could not deliver. Treat it as a parity requirement, not a nicety.

### Bundled minor choices

| Choice | Picked | Why |
|---|---|---|
| Language | Rust (edition 2024) | Zero-FFI reuse of the `cmux-tui` crate family and `nucleo` |
| Win32 bindings | `windows` 0.62.2 (not 0.101) | Binding condition 2 — AccessKit semver |
| WebView2 binding | `webview2-com` 0.39.1 | Same `windows` line as AccessKit; mature |
| Terminal GPU API | Deferred to sprint 1 | Renderer slate is sprint 1's headline decision |
| Chrome text | Direct2D + DirectWrite | OS components, correct shaping/fallback for free |
| IPC | Named pipe (provisional) | Sprint 3 decides formally; `GetNamedPipeClientProcessId` is the reason |
| Accessibility | `accesskit_windows` 0.35.3 | Binding condition 1 |

## Consequences

- **Enables:** sprint 1 can build the terminal core directly against `ghostty-vt`/`cmux-pty` as path
  dependencies with no FFI layer; sprint 3's socket is an in-process Rust task.
- **Constrains:**
  - Sprint 7 inherits DComp input-forwarding ownership and the profiles-in-one-UDF rule.
  - Sprint 12's computer-use feature depends on binding condition 1 having been honoured.
  - Sprint 14 is *freed*: no package identity is required by this decision (though sprint 5's
    notification choice may still force it).
- **Debt taken on:** hand-built chrome widgets; a TSF text store; deliberately starting on a
  `windows` line that is 14 months behind the newest, to keep one `windows-core` in the binary.
- **Reversal triggers:** adopted from the Challenger's §6 —
  1. `accesskit_windows` 9 months past 0.35.3 with no release → reopen (its staleness is now the
     binding risk, since we pinned to its line).
  2. WASDK stable fixes **both** #12242 and #10826 before sprint 7 ships → re-score B.
  3. **Benchmark gate, to run in sprint 1 rather than sprint 15:** 24 panes in one window — 16
     terminal swap chains + 8 WebView2 on distinct origins. Reopen if steady-state private working
     set > **3.0 GB**, pane reparent+resize p95 > **100 ms**, or focused-terminal input latency
     exceeds one frame at 120 Hz under that load.
  4. If a `windows-latest` runner cannot be given an interactive window station, sprint 7's exit
     check is unachievable under *any* shell → fall back to [`TECH-MAP.md`](../TECH-MAP.md) §6's
     external-Chrome-over-CDP row, which reduces the shell's job to GPU surfaces only and materially
     reopens this decision.
  5. Reopen before the first lift of GPL-3 code out of `cmux-src/Sources` into the Windows client.

## Corrections to TECH-MAP

| Row | Was | Actually |
|---|---|---|
| §0 licence gate, "➖ Not a link" | Listed **Windows App SDK** alongside WebView2 as an OS-redistributable system component | **Wrong.** The App SDK framework package is a separately versioned NuGet/MSIX redistributable that does not ship with Windows; the GPL-3 §1 "normal form of packaging a Major Component" prong fails. WebView2 is genuinely different — `SystemComponent=1`, preinstalled on Win11. Row split and corrected |
| §2 UI shell | No mention of accessibility as a differentiator | Added: hand-built chrome means hand-built UIA; AccessKit named, with its `windows ^0.62` pin |
| §6 browser | No note on headless | Added: WebView2 has **no headless mode**; needs an interactive window station. Affects sprint 7's exit check |
| §6 browser | No note on process model | Added: renderer per WebView2; use profiles in one user data folder |
| §8 notifications | "Needs package identity — MSIX, sparse package, or a registered COM activator for unpackaged apps" | **Confirmed correct**, sharpened. Advocate B's rebuttal was struck: *showing* a toast works unpackaged, but **activation** requires a `ToastActivatorCLSID` + COM server registration, which the quickstart ties to the package manifest. Since cmux needs click-to-focus-the-originating-surface, cmux needs the activator |

---

## Post-decision verification (2026-12-15)

The decision was validated by building it, not only by arguing it. Sprint 0's exit check ran green on
Windows 11 with Rust 1.100.1, MSVC 14.44.35207 and Windows SDK 10.0.26100:

| Claim | Result |
|---|---|
| Binding condition 2 — AccessKit shares one `windows-core` | ✅ **Verified.** `accesskit_windows` 0.35.3 + `windows` 0.62.2 resolve to a single `windows-core` 0.62.2; `cargo tree -d --target all` prints nothing. The pin works as designed |
| DComp hosting path is real on hardware | ✅ **Verified.** D3D11 device → `IDXGIDevice` cast → `DCompositionCreateDevice2` → `CreateTargetForHwnd(topmost: true)` → `CreateVisual` → `SetRoot` → `Commit` all succeed; the window opens with a valid HWND and the process is stable |
| Rust toolchain floor | Raised 1.85 → **1.91** to match cmux-tui's MSRV (whose crates sprint 1 takes as path deps) and clear accesskit's 1.87 floor |

Two API details in the skeleton were wrong until the compiler said so — `.cast()` needs
`windows_core::Interface` in scope, and `Error::from_win32` does not exist in windows-core 0.62 (it is
`Error::from_thread`). Both are the expected failure mode of writing COM code without a compiler, and
they are the reason the exit check requires a build rather than a review.

### Toolchain finding worth carrying forward

⚠️ **Git Bash shadows the MSVC linker.** With MSVC absent or later on `PATH`, rustc resolves
coreutils' `/usr/bin/link.exe` instead of MSVC's. The signature is a linker error reading
`extra operand … Try 'link --help'`, which MSVC's linker never emits. `cargo check` does not dodge
this — proc-macro and build-script crates still link. Recorded in
[`cmux-win/README.md`](../../cmux-win/README.md).

Also: `--includeRecommended` on the VS Build Tools C++ workload installed MSVC **without** the Windows
SDK headers and import libraries; the SDK had to be added explicitly as
`Microsoft.VisualStudio.Component.Windows11SDK.26100`. Sprint 14's CI setup must pin that component
by ID rather than relying on the workload's recommended set.

---

## Amendment 1 — Advocate B reconciliation

**Date:** 2026-12-15 (same day). **Outcome: unchanged — Option A stands.** Recorded because the
protocol forbids silently absorbing a late position.

Advocate B's agent returned after the first adjudication was written. Its case was read in full and
two of its claims were verified independently, because both bore on the **gate** criterion.

### What B overturned

**The licence gate was scored too harshly.** B argued that because cmux is GPL-3.0-**or-later** and
Manaflow holds copyright, cmux can grant its own GPL-3 §7 additional permission to combine with the
Windows App SDK — a one-paragraph `LICENSE` addendum rather than a blocked dependency.

Verified against `cmux-src/CLA.md` §2, which grants Manaflow "a perpetual, worldwide, non-exclusive,
no-charge, royalty-free, **irrevocable** copyright license to reproduce, prepare derivative works of,
publicly display, publicly perform, **sublicense**, and distribute Your Contributions and such
derivative works."

**B is right.** The sublicense grant means Manaflow can issue the §7 permission unilaterally, covering
contributed code as well as its own. Consequences:

- Criterion 3 for B: **2 → 3**. A real legal action item, not a gate.
- **The Challenger's reversal trigger #5 is refuted** — it asserted the permission "starts needing
  every affected contributor's consent" once GPL-3 code is lifted out of `cmux-src`. `CLA.md` §2
  already supplies that consent. Trigger #5 is withdrawn below.

B also earned criterion 1: 2 → 3 (the flat-`Canvas`, never-unparent design genuinely avoids the
`Unloaded`/`Loaded` hazard the Challenger attacked) and criterion 6: 2 → 4 (the control socket is
reused Rust with no XAML dependency, so it tests identically).

### What was struck

**B's claim that `AppNotificationManager` "does not require package identity" — refuted.** Microsoft's
quickstart states: "To enable your app to be launched when a user interacts with an app notification,
you must update your app package manifest file so that your app is registered with the system as a
target for app notification activation," via `ToastActivatorCLSID` plus a `windows.comServer`
registration. Showing a toast unpackaged is possible; **activation** requires the COM activator either
way. Since cmux's requirement is click-the-banner-focuses-the-originating-surface, cmux needs it. This
removes B's claimed advantage over the Win32 route and leaves `TECH-MAP` §8 standing as written.

### What B contributed to the winning option

Two items adopted as binding conditions 7 and 8:

1. **`IPaneSurfaceHost` seam** — B proposed it as its own escape hatch, with "raw
   `DCompositionCreateDevice2` + child HWNDs" as the second implementation. That second
   implementation *is* Option A. An advocate whose mitigation for its own worst failure mode is to
   adopt the rival architecture has made the rival's case; the seam itself is kept because it is
   genuinely good design.
2. **`background-blur` as a parity requirement** — B's self-disclosure that transparent undocked
   swap chains are unsupported surfaced a parity dimension nobody else raised. It is now tracked
   explicitly rather than discovered in sprint 15.

### Reversal trigger changes

- **#5 withdrawn** — refuted by `CLA.md` §2 (above).
- **New #6 added:** if the DComp path cannot sample acrylic/blur behind a pane and
  `background-blur` cannot be honoured, re-score — that capability was a material reason to prefer A
  over B, and losing it weakens the decision rather than merely costing a feature.
