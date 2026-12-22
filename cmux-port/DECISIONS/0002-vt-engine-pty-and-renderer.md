# ADR 0002 — What parses VT, what drives the PTY, and what rasterises glyphs?

- **Sprint:** 1 — Terminal core
- **Date:** 2026-12-15
- **Status:** accepted
- **Reversal cost:** **medium** — the VT engine sits behind a trait seam and is replaceable in days; the
  renderer architecture is the expensive part to undo.

## Binding constraints

- (a) **OSC 9, 777 and 99** must all reach a notification sink — cmux's blue ring depends on it.
  Spec: [`cmux-study/04-terminal-engine.md`](../../cmux-study/04-terminal-engine.md) Flow B.
- (b) Dozens of panes per window as DirectComposition visuals (per [ADR 0001](0001-host-language-and-ui-shell.md)).
- (c) Reflow on resize, scrollback, selection, 256-colour + truecolour.
- (d) IME / dead-key composition.

## Candidate slate

| | Option | Argued by |
|---|---|---|
| A | `ghostty-vt` (in-repo wrapper over libghostty-vt) + purpose-written D3D11 | Advocate A |
| B | `wezterm-term` + `portable-pty` + purpose-written D3D11 | Advocate B |
| C | `alacritty_terminal` + OSC tee + DirectWrite-direct shaping | Challenger |

---

## The debate's defining move

**Advocate A read the wrapper source and refuted its own headline argument.** Its case was "same engine
as the Mac app, so OSC 9/777/99 come free." On inspection:

```rust
// cmux-src/cmux-tui/crates/ghostty-vt/src/terminal.rs:360
pub struct Callbacks {
    pub on_pty_write: Option<PtyWriteFn>,
    pub on_title_changed: Option<NotifyFn>,   // OSC 0/2
    pub on_bell: Option<NotifyFn>,
}
```

Three hooks. **No notification callback.** The Mac app receives notifications via
`GHOSTTY_ACTION_DESKTOP_NOTIFICATION` on the **`ghostty_app_t`** layer — which `libghostty-vt` (VT
only, no app/surface layer) does not have. The Challenger independently confirmed this and went
further: `vt/osc.h` *does* enumerate `GHOSTTY_OSC_COMMAND_SHOW_DESKTOP_NOTIFICATION` and
`..._KITTY_DESKTOP_NOTIFICATION`, but as a **standalone parser object** (`ghostty_osc_new`/
`ghostty_osc_next`) that is not wired into `ghostty_terminal_vt_write`.

**Therefore the cmux fork's OSC 99 lives above the C ABI and is unreachable from Rust.** The reason to
check out the fork submodule evaporates — which also removes the empty-submodule blocker from the
critical path.

**Consequence: constraint (a) is struck as a discriminator.** Every option needs a hand-rolled OSC tee.
The Challenger is right that this makes it the cheapest constraint, not the deciding one.

## Orchestrator verification

| # | Claim | Verdict |
|---|---|---|
| 1 | `Callbacks` has no notification hook | ✅ **Confirmed locally** — exactly 3 fields at `terminal.rs:360`. `MAX_COLOR_OSC_BYTES = 16 * 1024` at line 34 is real |
| 2 | A: "a fourth OSC tracker is in-tree practice" | ✅ **Confirmed and understated.** There are **five**: `PromptSemanticTracker`/`PromptTrackState` (540/582), `ColorOverrideTracker`/`ColorTrackState` (1204/1214), `CursorOverrideTracker`/`CursorTrackState` (1454/1460), `PaletteOverrideTracker`/`PaletteTrackState` (1569/1588), `VtBoundaryTracker` (891) — plus reusable `push_osc_byte`/`finish_osc` helpers and the `vt_write_with_normalized` pre-scan (2164). A notification tracker is the **sixth** instance of an established pattern |
| 3 | Challenger: MSVC cannot link the static lib | ✅ **Confirmed verbatim** — "The static library works with clang, mingw and Zig, but not with MSVC's link.exe, which rejects some of its symbols and sections. With MSVC, use the DLL." |
| 4 | Challenger: "A is void if it forces a windows-gnu switch" | ❌ **Overstated.** The same page: the gnu-ABI prebuilts are such that "MSVC, clang and mingw programs can all link them." MSVC consumes the **DLL** fine — no toolchain switch, and the `windows` 0.62 / AccessKit pin survives. Only the *static* path dies |
| 5 | Both: "stable C ABI from 1.0" | ⚠️ **Partially verified.** The installing page says only that the Zig version "is not part of our ABI promise" — implying a promise exists, but not stating its scope. Treat as likely, not established |
| 6 | Challenger: wrapper is ~5,900 lines | ❌ **Understated.** That is `terminal.rs` alone. The wrapper is **10,095 lines** across 8 modules (`terminal`, `kitty`, `render`, `mouse`, `terminal_screen_text`, `key`, `lib`, `screen_text`) plus **6 test suites** |
| 7 | B: `portable-pty` won't collide with the 0.62 pin | ✅ **Confirmed empirically.** Resolved `windows 0.62.2` + `accesskit_windows 0.35.3` + `portable-pty 0.9.0`: exactly **one** `windows-core 0.62.2`, `cargo tree -d` empty. It uses `winapi 0.3`, not `windows-sys` |
| 8 | Zig 0.17 exactly | ✅ Confirmed — "The build stops with an error on any other minor version." `build.rs:146` already maps `x86_64-pc-windows-msvc` |

## Adjudication

Constraint (a) struck per above. Criterion 3 remains a gate.

| Criterion | A | B | C | Reasoning |
|---|---|---|---|---|
| 1. Parity coverage | 5 | 4 | 4 | A shares grid semantics with the Mac app and ships `kitty.rs` (kitty graphics, needed later for agent screenshots). B/C would write that |
| 2. Native Windows feel | 4 | 4 | 4 | Renderer-determined, identical across options |
| 3. **GPL-3 compat (gate)** | 5 | 5 | 5 | MIT / MIT / Apache-2.0. All clean |
| 4. Maintenance health | 5 | **1** | 4 | libghostty-vt `vt-1.1.0` **2026-12-10**. wezterm: no stable release since **Feb 2024**, `wezterm-term` **unpublished on crates.io**, maintainer gap 2024–mid-2026, Solus dropped packaging 2026-12-06. `alacritty_terminal` 0.26.0 published, real cadence |
| 5. Performance headroom | 5 | 2 | 4 | Ghostty 1.4.0: ASCII parse 128 → **725 MB/s**. Third-party bench has wezterm-term far behind alacritty (TUI redraw 25.4 ms vs 3.7 ms); kitty's table 16.4 vs 43.1 MB/s |
| 6. Agent-testability | 5 | 4 | 4 | A's `RenderFrame`/`text_lines()`/`walk_rows` are plain owned data, already golden-file tested by `render_v7.rs` |
| 7. Runtime/bundle cost | 3 | 3 | 5 | A must **ship `ghostty-vt.dll`** (MSVC). B drags `winapi 0.3` (2021) + `image 0.25`. C links statically, nothing to ship |
| 8. Dead-end risk | 4 | 2 | 4 | B is an unpublished crate from a single-maintainer project; C has no notification hook and no kitty graphics |
| **Total** | **36** | **25** | **34** | |

## Decision

**Composite — each sub-decision goes to whichever position argued it best.** The slate conflated three
separable concerns, and adjudicating them jointly would discard good evidence.

| Sub-decision | Chosen | Source |
|---|---|---|
| **VT engine** | **`ghostty-vt` over upstream libghostty-vt `vt-1.1.0`** — *not* the `ef4f157` fork submodule, and **the DLL, not the static library** | Advocate A, with the Challenger's corrections |
| **PTY** | **`portable-pty` 0.9.0**, behind `cmux-pty`'s existing API shape | **Advocate B** — its one decisive point |
| **Renderer** | **One shared `ID3D11Device` + one process-wide glyph atlas**; per-pane composition swap chains carry only instance buffers | **Challenger** |
| **OSC 9/777/99** | Hand-rolled tee/tracker in front of the VT engine | All three converged |

### Why VT goes to A

Not "same engine, OSC free" — that argument is dead. It wins on three verified facts: **10,095 lines of
written, tested Rust wrapper** sharing grid semantics with the macOS app (the single largest piece of
sprint-1 work already done); **vt-1.1.0 tagged five days ago** against a rival with no stable release
in nearly three years; and a **725 MB/s** parse figure against a rival measured at a fraction of
alacritty's. Zero new Rust dependencies — D3D11/DComp/DirectWrite all come from the `windows` 0.62
crate already pinned.

### Why PTY goes to B

`cmux-tui/crates/cmux-pty` has only `lib.rs` + `macos.rs` — **there is no ConPTY anywhere in the repo**,
under any option. `portable-pty` deletes that work, is MIT, is verified not to collide with the 0.62
pin, and — surfaced by the Challenger, not by B — **already prefers a `conpty.dll` sitting beside the
executable over the in-box ConPTY**, which is exactly the mechanism passthrough mode needs. Accepted
cost: a stale transitive tail (`winapi 0.3`, `winreg 0.10`, `bitflags 1.x`).

### Why the renderer goes to the Challenger

Both advocates independently concluded the renderer, not the parser, is the real risk — and the
Challenger quantified why: Windows Terminal's AtlasEngine author measured
`IDWriteFontFallback::MapCharacters` as the **largest CPU cost in the renderer**, source-commented
"very slow." Neither VT crate supplies *any* shaping, fallback, grapheme clustering, emoji or atlas
residency. **Both advocates were debating ~20% of sprint 1's work.**

Its architectural correction is adopted: per-pane swap chains are fine (Windows Terminal does exactly
this), but **per-pane atlases are the trap** — 24 panes × 3 buffers × a private grow-only atlas is
where the 3.0 GB gate dies.

### Rejected

| Option | Killing reason |
|---|---|
| B as a whole | Supply chain. `wezterm-term` is **unpublished on crates.io** and cannot be published by us (crates.io forbids git deps in published crates), leaving a git pin to a nightly workspace crate or a stranger's 18-month-old republished fork. No stable release since Feb 2024. Its PTY half is adopted |
| C | Strictly dominated by A on the assets that matter: no 10k-line tested wrapper, no `kitty.rs`, no shared grid semantics with the Mac app, no notification hook either. Kept as the **named fallback** if the wrapper proves coupled to fork-only symbols |

## Binding conditions

1. **Ship the DLL.** MSVC cannot link the static archive. Add `CMUX_GHOSTTY_VT_PREBUILT=<dir>` to
   `ghostty-vt-sys/build.rs` to consume the released zip and skip Zig entirely; the gnu-ABI prebuilt is
   MSVC-linkable as a DLL. Zig 0.17 **exactly** remains the from-source path.
2. **Shared device, shared atlas.** One `ID3D11Device` and one process-wide glyph atlas for all panes.
   Key the atlas on **characters, not glyph indices** — AtlasEngine had to, because glyph IDs are only
   meaningful paired with their font face.
3. **Precompute per-face cmap coverage** so `MapCharacters` stays off the hot path from day one.
4. **ConPTY passthrough is the exit check's real determinant.** conhost runs its own emulator and
   re-serialises output — a blanked line arrives as `CSI nX`, widths are recomputed with conhost's
   tables, and private modes the host doesn't know (2026 synchronized output, 2027 grapheme clustering)
   are dropped. Set `PSEUDOCONSOLE_PASSTHROUGH_MODE` (0x8, Win11 22H2+) **and**
   `PSEUDOCONSOLE_RESIZE_QUIRK` (cmux reflows its own buffer; ConPTY must not repaint). Multiple 2026
   reports say the in-box host ignores passthrough and only the bundled
   `Microsoft.Windows.Console.ConPTY` runtime honours it — MIT, ~2.2 MiB, `conpty.dll` + a
   version-matched `OpenConsole.exe`. **Evaluate in week 1, not at the exit check.**
5. **`cmux-vt` trait seam.** Both B and sprint 0's `IPaneSurfaceHost` argued the same pattern; it is
   what keeps criterion 8 at 4 and makes the Option-C fallback a days-long change.
6. **Correctness before speed.** Ship a Direct2D `IDWriteTextLayout`-per-dirty-row path behind a flag
   first — correct fallback, slower — then swap in the instanced atlas behind the same `RenderFrame`
   interface, pixel-diffing both in CI.

## Consequences

- **Enables:** sprint 1 starts from a 10k-line tested wrapper and a hardened ConPTY layer rather than
  from scratch.
- **Constrains:** `ghostty-vt.dll` must be packaged (sprint 14); the bundled ConPTY runtime may add
  ~2.2 MiB; the shared-atlas invariant binds sprint 2's pane layout work.
- **Debt:** `winapi 0.3`'s stale transitive tail; a DLL to redistribute; an OSC tee to maintain under
  any future VT swap.
- **Reversal triggers:**
  1. **24-pane gate** (per [ADR 0001](0001-host-language-and-ui-shell.md)): working set > 3.0 GB,
     reparent+resize p95 > 100 ms, or input latency > 8.3 ms at 120 Hz → collapse to shared
     device + shared atlas **before** reopening ADR 0001.
  2. **Wrapper coupling:** if the 10,095-line wrapper fails to compile against upstream 1.1.0 headers
     (fork-only symbols), VT falls back to **Option C**, not B.
  3. **`MapCharacters` profile:** if font fallback exceeds ~25% of frame CPU at 24 panes, reopen the
     shaping sub-decision toward `swash`/`cosmic-text`.
  4. **ConPTY:** if `Microsoft.Windows.Console.ConPTY` drops MIT terms or stops publishing
     version-matched `conpty.dll`/`OpenConsole.exe` pairs, the PTY sub-decision reopens.
  5. If upstream ships OSC 99 → desktop-notification *in libghostty-vt's Terminal callbacks*, delete
     the tee and A's margin widens.
  6. No `wezterm-term` crates.io publish by **2027-03-31** → B permanently off the slate.

## Implementation findings (2026-12-15)

Binding condition 4 said to evaluate ConPTY in week 1 rather than at the exit check. Doing so
immediately surfaced two things neither the debate nor the ADR anticipated.

### 1. ⚠️ ConPTY opens with DSR-CPR and deadlocks until answered

A first PTY integration test read **only** `\x1b[6n` — DSR cursor-position report — and then blocked
for the full 20 s budget. ConPTY issues that query at startup and **withholds child output until
something replies**. This is the startup deadlock reported against other ConPTY embedders
(wezterm#6783), reproduced here on first contact.

Answering with `\x1b[1;1R` dropped the same test from a 20.2 s timeout to **0.13 s**.

**Structural consequence: a ConPTY cannot be read without a VT engine answering its queries.** The
engine's pty-write callback is not an optional refinement to wire up later — `ghostty_vt::Callbacks::
on_pty_write` is documented as existing for exactly this ("query responses, device status reports"),
and it **must** be connected back to the PTY writer before any pane will produce output. Sprint 1's
`vim`/`htop` exit check would otherwise have failed with a blank pane and no obvious cause.

A second hazard found alongside it: the blocking `read` must run off-thread. ConPTY keeps the master
pipe open after the child exits, so `read` never returns 0 and an in-line deadline check is never
reached — the first version of the test wedged the whole suite for 60 s+.

### 2. `portable-pty` does not set `PASSTHROUGH_MODE`

Read directly from `portable-pty-0.9.0/src/win/psuedocon.rs`:

| Flag | Status |
|---|---|
| `PSEUDOCONSOLE_RESIZE_QUIRK` (0x2) | ✅ **set** — what cmux needs; it reflows its own buffer, so ConPTY must not repaint |
| `PSUEDOCONSOLE_INHERIT_CURSOR` (0x1) | set |
| `PSEUDOCONSOLE_WIN32_INPUT_MODE` | set — ⚠️ **not anticipated by this ADR**; it changes input encoding, so sprint 1's key path must account for it |
| `PSEUDOCONSOLE_PASSTHROUGH_MODE` (0x8) | ❌ **defined at line 31 but never passed** |

So binding condition 4 is only half-satisfied out of the box. Obtaining passthrough requires either
patching `portable-pty` (MIT) or writing a ConPTY layer directly against the `windows` crate already
pinned. **Deferred, not dropped:** `RESIZE_QUIRK` is the flag that matters for reflow correctness, and
wezterm ships these same flags while rendering `vim` correctly, so the exit check is not blocked.
Tracked as `cmux_pty::PASSTHROUGH_STATUS`, with a unit test asserting the claim stays accurate across
dependency bumps.

It **does** already prefer a sideloaded `conpty.dll` over the in-box host (`psuedocon.rs:52-57`) —
the delivery mechanism a passthrough-capable runtime would need.

### 3. ⚠️ Amendment — the premise above is partly wrong: libghostty-vt **does** deliver OSC 9 and 777

Reading the **1.1.0 release headers** (rather than the Rust wrapper or upstream's main branch) shows
`include/ghostty/vt/terminal.h` exports:

```c
/** Called synchronously when the terminal receives OSC 9 or OSC 777. */
typedef void (*GhosttyTerminalDesktopNotificationFn)(
    GhosttyTerminal terminal, void* userdata,
    const GhosttyTerminalDesktopNotification* notification);
```

selected via **`GHOSTTY_TERMINAL_OPT_DESKTOP_NOTIFICATION`**, alongside
`GHOSTTY_TERMINAL_OPT_PROGRESS_REPORT` (OSC 9;4) and **`GHOSTTY_TERMINAL_OPT_WRITE_PTY`** (the DSR
write-back from finding 1).

**Advocate A, the Challenger and the orchestrator all got this wrong in the same way:** they read the
three-field `Callbacks` struct in `cmux-src`'s Rust wrapper — which wraps an older libghostty — and
upstream's main-branch `terminal.h`, not the pinned release's header. "The debate's defining move"
above therefore overstates its case. Three agreeing sources were all looking at the wrong artefact;
only building against the real one settled it.

**What survives:** OSC **99** is still absent — upstream lists it parsed-but-unimplemented and there
is no kitty-notification member in the option enum. So the tee is still required, but **only for OSC
99**, and the fork is still worthless here (its OSC 99 remains above the C ABI).

**What changes:**

| Sequence | Handler |
|---|---|
| OSC 9, OSC 777 | `GHOSTTY_TERMINAL_OPT_DESKTOP_NOTIFICATION` — native, synchronous |
| OSC 9;4 progress | `GHOSTTY_TERMINAL_OPT_PROGRESS_REPORT` — native |
| OSC 99 (kitty) | `cmux_vt::OscTee` in `Scope::KittyOnly` |
| DSR-CPR write-back | `GHOSTTY_TERMINAL_OPT_WRITE_PTY` → PTY master |

Implemented as `OscTee::kitty_only()`. Without that scoping every OSC 9 would notify **twice** — once
from the engine, once from the tee — so this correction prevented a user-visible duplicate-ring bug,
not just a documentation error.

### 5. Renderer landed — and one trap worth naming

`cmux-win.exe` now shows a live PowerShell prompt drawn by our own DirectWrite/Direct2D path into a
DirectComposition surface. Confirmed by screenshot, not just by tests.

⚠️ **`D2D1_BITMAP_OPTIONS_CANNOT_DRAW` does not mean "cannot be drawn into".** It means the bitmap
cannot be used as a drawing *source*. `TARGET | CANNOT_DRAW` is the correct, documented combination
for a bitmap wrapping a DirectComposition `BeginDraw` surface. Removing `CANNOT_DRAW` — on the
reasonable-sounding theory that it was blocking the draw — made `CreateBitmapFromDxgiSurface` fail
with `E_INVALIDARG` and the pane render transparent with no visible error.

The diagnosis only worked because the render path logs per-call under `CMUX_DEBUG_RENDER=1`; that
flag is kept. It was also what proved the terminal core was fine all along — the log showed
`first=Some("PS C:\\Users\\Mehul Bisht>")` while the window was still blank, isolating the fault to
presentation rather than to the VT or PTY layers.

### 6. ✅ The 24-pane gate passes — ADR 0001's architecture is validated

ADR 0001 reversal trigger 3, run in sprint 1 as this ADR required. `cargo run --release --bin
cmux-bench`, 24 live panes each with its own grid, ConPTY and render target — deliberately the
*expensive* shape, so the gate measures the architecture rather than an optimised one.

| Metric | Threshold | Measured | Headroom |
|---|---|---|---|
| Steady working set | < 3.0 GB | **107 MB** (2.4 MB/pane over a 49 MB baseline) | ~28× |
| Reparent + resize p95 | < 100 ms | **1.6 ms** | ~62× |
| Focused input encode+send p95 | < 8.3 ms | **~0.0 ms** | — |

**Consequence: ADR 0001 is not reopened.** Per-pane DirectComposition visuals with per-pane render
targets are comfortably affordable at the target pane count, which also means the shared-glyph-atlas
work is a *performance* optimisation rather than a correctness prerequisite. It stays on the plan
(the Direct2D path redraws whole rows), but it no longer gates anything.

The gate is a committed binary, not a one-off measurement, so a regression is detectable:
`cargo run --release --bin cmux-bench [--panes N]` exits non-zero on breach.

### 7. Keyboard input — delegated to the engine's own encoder

Key encoding is not hand-rolled. `ghostty_key_encoder_*` with `set_from_terminal` keeps cmux-win
byte-identical to the macOS app and tracks terminal state automatically. A regression test proves why
that matters: with DECCKM off, `ArrowUp` encodes `ESC [ A`; after the terminal enables
application-cursor mode, the *same* key encodes `ESC O A`. Hand-rolled encoders get that wrong and
every full-screen program misbehaves.

`WM_CHAR` carries the text (layout-resolved, dead-key- and IME-composed), `WM_KEYDOWN` carries
navigation and function keys; printable characters deliberately do **not** go through virtual-key
translation, which would break non-US layouts.

Note `portable-pty` creates the ConPTY with `PSEUDOCONSOLE_WIN32_INPUT_MODE` and the encoder has a
matching `GHOSTTY_KEY_ENCODER_OPT_WIN32_INPUT`. cmux-win currently leaves it **off**: conhost accepts
ordinary VT input and the programs behind it expect VT. Flagged as a pair so the two halves are never
changed independently.

### Delivered and verified

**50 tests green across the workspace**, clippy clean.

### 4. ⚠️ `ghostty_terminal_set` takes callbacks **by value**, not by address

Wiring the real callbacks produced a `STATUS_ACCESS_VIOLATION` that passed every test in isolation and
crashed the suite. Cause: the setter was passing `&value`, so libghostty retained the **address of a
stack temporary** and dereferenced it on the next callback. The header's own example is explicit and
was the authoritative source all along:

```c
ghostty_terminal_set(terminal, GHOSTTY_TERMINAL_OPT_USERDATA, records);
ghostty_terminal_set(terminal, GHOSTTY_TERMINAL_OPT_WRITE_PTY, (const void*)on_write_pty);
```

Minimal reproduction — build an engine, format, drop it, build another, fire a callback — is kept as
`callbacks_survive_an_earlier_engine_being_dropped`. The lesson generalises: for this C API, read the
`@code` block before writing the binding, not just the parameter docs.

| Component | State |
|---|---|
| `cmux-vt` — `VtEngine` seam + `OscTee` | **21 tests.** OSC 9 / 777 / 99 incl. kitty `d=0` chunking, base64 `e=1`, UTF-8, byte-at-a-time equivalence, split-across-write-boundary reassembly, 16 KiB overflow dropped-not-truncated, recovery after overflow, `OSC 9;4` progress correctly **not** reported as a notification, and `Scope::KittyOnly` deferring 9/777 to the engine |
| `cmux-pty` — ConPTY via `portable-pty` | **4 tests**, including a real `cmd.exe` spawn whose output is read back through the PTY |
| `cmux-vt-ghostty` — libghostty-vt 1.1.0 backend | **10 tests.** ✅ **The MSVC-links-a-gnu-ABI-DLL smoke test passes** — the prebuilt strategy is sound: no Zig, no submodule, no static archive. Plus grid writes, CSI interpreted not echoed, split-sequence equivalence, resize, reset, dirty-flag gating, `Send` |
| `cmux-pane` — PTY + engine + tee composed | **5 tests.** ✅ **The sprint-1 vertical slice**: a real child process through ConPTY, past the DSR handshake, into the VT grid and out as text. Plus bidirectional input round-trip, an **OSC 9 notification emitted by a real child process**, two independent panes, and resize applied to both grid and PTY |
| `cmux-render` — DirectWrite font + cell metrics | **5 tests.** Font resolution with fallback (verified: `CreateTextFormat` *succeeds* for a nonexistent family because DirectWrite resolves lazily, so the fallback has to wrap measurement, not just creation), metrics derived from **design metrics** rather than a measured glyph run (a monospace cell must not widen for one wide glyph), size scaling, pixel↔grid round-trip, and a 1×1 floor for the zero-size panes that occur mid-split |
| `cmux-win-shell` | 2 tests (portal geometry) |

**Native callbacks wired:** `OPT_USERDATA` → a heap `Shared` reached only by raw pointer,
`OPT_WRITE_PTY` → the DSR/DA1 reply buffer the pane flushes back to the PTY, `OPT_DESKTOP_NOTIFICATION`
→ OSC 9/777, `OPT_PROGRESS_REPORT` → OSC 9;4. Verified: DSR-CPR produces a well-formed
`ESC [ row ; col R`, DA1 produces a reply, OSC 9;4 reports as progress rather than a notification, and
**OSC 99 is confirmed unhandled by the engine** — a test that will start failing if upstream ever
implements it, which is reversal trigger 5.

**Prebuilt provenance:** `ghostty-vt-1.1.0-x86_64-windows-gnu.zip` from
`release.files.ghostty.org`, SHA256 verified against the published `SHA256SUMS`
(`60682358…55a2d7c`). Ships `bin/ghostty-vt.dll` (2.6 MB) + `lib/ghostty-vt.lib` (57 KB import lib);
the 13 MB `ghostty-vt-static.lib` is unusable under MSVC as documented.

**Loading strategy — changed during implementation.** A static import of the DLL requires
`ghostty-vt.dll` beside *every* consuming binary, and Cargo places unit-test executables in a
build-script-relative directory whose name the build script cannot predict (`build/<pkg>/<hash>/out`,
with a different hash than the script's own `OUT_DIR`). Every test failed with `STATUS_DLL_NOT_FOUND`
and no copy strategy could reach the directory, because it does not exist when the script runs.
Resolved by loading with `LoadLibraryW`/`GetProcAddress` — which also removes DLL placement from the
packaging problem entirely, and is the same pattern `portable-pty` already uses for `conpty.dll`.

---

## Corrections to TECH-MAP

| Row | Was | Actually |
|---|---|---|
| §3 terminal, ghostty-vt | Implied the fork's OSC 99 is reachable, and that static linking works | **Both wrong.** OSC handling is above the C ABI — the fork buys nothing. MSVC cannot link the static archive; use the DLL |
| §3 renderer sub-slate | Listed D3D11/D3D12/wgpu/Direct2D as the choice | Incomplete. The real decision is **atlas architecture** (shared vs per-pane) and **font fallback**, which dominates renderer CPU |
| §4 PTY | "ConPTY via `windows-rs`" vs `portable-pty` as peers | Add: ConPTY needs `PASSTHROUGH_MODE` + `RESIZE_QUIRK`, and the in-box host may ignore passthrough — the bundled MIT ConPTY runtime may be mandatory |
