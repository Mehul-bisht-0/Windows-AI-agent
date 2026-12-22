# cmux-win

A Windows-native build of **cmux** — a terminal for orchestrating many AI coding agents in parallel.

Upstream cmux ([`manaflow-ai/cmux`](https://github.com/manaflow-ai/cmux)) is macOS-only: Swift +
AppKit/SwiftUI around libghostty. This is a reimplementation of the same product against cmux's
frozen behavioural contracts, using Windows-native technology.

> **Status: Sprint 0 (recon & contract extraction).** Not yet runnable.
> Progress board: [`../cmux-port/SPRINTS.md`](../cmux-port/SPRINTS.md).
> Feature scoreboard: [`../cmux-port/PARITY.md`](../cmux-port/PARITY.md).

## Why this is a reimplementation, not a port

The macOS app is ~115 MB of Swift across ~23,400 files and cannot be compiled off macOS. What
transfers is not the code but the **contracts**: the control-socket method set, the CLI verb tree, the
`cmux.json` schema, the event stream, and the keyboard action registry. Agents, hook scripts, the
Python test suites and the iOS companion all bind to those — so they are reproduced exactly, while the
implementation beneath them is free to be idiomatic Windows.

A large part of upstream cmux is also **already cross-platform** and is reused rather than rewritten:
the Rust `cmux-tui` crate family (mux resource model, CDP browser client, userspace WireGuard, Noise
transports, the `ghostty-vt` terminal parser), the Go remote daemon (which runs on the *remote* host,
not on Windows), `agent-chat`, `coderouter`, `vault`, and the `nucleo` fuzzy matcher. See
[`../cmux-port/TECH-MAP.md`](../cmux-port/TECH-MAP.md) §1.

## Layout

| Path | Contents |
|---|---|
| `crates/cmux-win-shell/` | The app shell — Win32 window, D3D11 + DirectComposition, pane portal |
| `crates/cmux-vt/` | `VtEngine` seam + the OSC 99 notification tee |
| `crates/cmux-vt-ghostty/` | libghostty-vt 1.1.0 backend (loaded at runtime from `vendor/`) |
| `crates/cmux-pty/` | ConPTY via `portable-pty` |
| `crates/cmux-pane/` | A pane: PTY + engine + tee, with the PTY write-back loop |
| `crates/cmux-render/` | DirectWrite font resolution and cell metrics |
| `contracts/` | Extracted frozen contracts — the oracle every sprint diffs against. See [`contracts/README.md`](contracts/README.md) |
| `tools/` | Build and extraction tooling |
| `vendor/libghostty-vt/` | Pinned prebuilt release (not in git; fetch per below) |

## Fetching the VT library

`cmux-vt-ghostty` needs the pinned libghostty-vt release. It is **not** committed:

```bash
mkdir -p vendor/libghostty-vt && cd vendor/libghostty-vt
curl -fsSLO https://release.files.ghostty.org/libghostty-vt/1.1.0/ghostty-vt-1.1.0-x86_64-windows-gnu.zip
curl -fsSLO https://release.files.ghostty.org/libghostty-vt/1.1.0/SHA256SUMS
sha256sum -c <(grep x86_64-windows-gnu.zip SHA256SUMS)
unzip ghostty-vt-1.1.0-x86_64-windows-gnu.zip
```

Or point `CMUX_GHOSTTY_VT_PREBUILT` at an unpacked release directory.

The **DLL** is used, not the static archive: MSVC's linker rejects the archive's symbols and sections.
The gnu-ABI prebuilt is nonetheless MSVC-consumable as a DLL, so no toolchain switch is needed. The
library is loaded with `LoadLibraryW` at runtime rather than statically imported — see the rationale
in `crates/cmux-vt-ghostty/src/ffi.rs`.

## Building

**Toolchain:** Rust ≥ 1.91 (MSVC host) + Visual Studio Build Tools with the C++ workload **and the
Windows SDK**.

```bash
winget install --id Rustlang.Rustup -e
winget install --id Microsoft.VisualStudio.2022.BuildTools -e \
  --override "--quiet --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
cargo build
```

`--includeRecommended` is not optional — it is what installs the Windows SDK. Without it you get a
compiler whose linker has no import libraries.

### Two gotchas, both hit during setup

1. **`winget install` appears to time out.** The rustup install reported a timeout and completed
   successfully anyway. Do not re-run on the timeout message; check `rustup show` instead. An
   interrupted `rustup-init` can leave the toolchain installed but with **no default set and a
   missing manifest** — `rustup default stable` then `rustup toolchain install stable --force` fixes
   it.
2. ⚠️ **Git Bash shadows the MSVC linker.** If MSVC is missing or later on `PATH`, rustc finds
   coreutils' `/usr/bin/link.exe` instead of MSVC's `link.exe`. The giveaway is a linker error
   reading `extra operand … Try 'link --help'`, which MSVC's linker never emits. Build from a
   Developer Command Prompt, or make sure MSVC precedes `/usr/bin`.

`cargo check` does **not** avoid this: proc-macro and build-script crates still have to be compiled
and linked, so a working linker is required even to type-check.

### Dependency pin — do not "upgrade" casually

[ADR 0001](../cmux-port/DECISIONS/0001-host-language-and-ui-shell.md) holds the whole graph on the
`windows` **0.62** line so that `accesskit_windows` (which requires `windows ^0.62` /
`windows-core ^0.62`) shares **one** `windows-core` with the app. Two copies would mean two
incompatible definitions of the COM `Interface`/`IUnknown` traits, so AccessKit's UI Automation
providers could not exchange COM pointers with ours.

**Verified 2026-12-15:** `accesskit_windows` 0.35.3 + `windows` 0.62.2 resolve to a single
`windows-core` 0.62.2 with `cargo tree -d` empty. Keep it that way:

```bash
cargo tree -d --target all   # must print nothing
```

Migrate to the 0.101 line only when `accesskit_windows` publishes against it — all crates together.

## Regenerating the contracts

`contracts/` is generated, not hand-written. If `../cmux-src/` is ever updated, re-run and diff to
detect contract drift:

```bash
python tools/extract_contracts.py
```

Requires Python 3.9+ and a checkout of `../cmux-src`. Writes `socket-methods.tsv`, `v1-commands.tsv`,
`cli-commands.txt`, `shortcuts.tsv`, `cmux.schema.json` and `summary.json`.

Current extraction: **646** socket methods across 44 namespaces, **97** v1 commands, **469** public CLI
commands, **142** keyboard bindings.

## Licence

GPL-3.0-or-later, matching upstream cmux app code. Every dependency must be GPL-3-compatible; see the
licence gate in [`../cmux-port/TECH-MAP.md`](../cmux-port/TECH-MAP.md) §0.

Note that upstream's server directories (`web/`, several `workers/*`, `services/iroh-relay-minter`,
`cmux-tui/relays/cloudflare-do`) are BUSL-1.1 and are **not** vendored here.

## How work proceeds

Sixteen sprints, each opening with a recorded technology decision (two advocates, one challenger,
adjudicated on a fixed rubric) and closing on a runnable exit check. The operating contract is
[`../cmux-port/PROMPT.md`](../cmux-port/PROMPT.md); decisions land in
[`../cmux-port/DECISIONS/`](../cmux-port/DECISIONS/).
