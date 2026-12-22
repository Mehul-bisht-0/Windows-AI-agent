# 07 — `cmux-tui` (Rust terminal multiplexer)

A separate product inside the repo: a tmux-like multiplexer backed by **libghostty-vt**, distributed via npm (`npx cmux`) and PyPI. It is also the **daemon running inside Cloud VMs**, the engine behind the iOS terminal client (via a C ABI) and behind `cmux-browser`. MIT-licensed (except `relays/cloudflare-do`, BUSL).

Toolchain: Rust **1.95.0** (`rust-toolchain.toml`), MSRV 1.91, edition 2024; Zig **0.16.0** for libghostty-vt.
Platforms: macOS + Linux (Windows/ConPTY paths exist in code but are "phase 2"; `machine-agent` is Unix-only).

## Crate graph (`cmux-tui/crates/`)

```mermaid
flowchart TD
  sys[ghostty-vt-sys<br/>FFI, Zig build] --> vt[ghostty-vt<br/>safe wrapper]
  pty[cmux-pty]
  cdp[cmux-tui-cdp<br/>Chrome DevTools]
  rp[cmux-remote-protocol]
  wg[cmux-wg<br/>userspace WireGuard]
  core[cmux-tui-core<br/>mux model, PTY runtime,<br/>socket, resource router, SQLite journal]
  relay[cmux-relay<br/>WS relay]
  remote[cmux-remote<br/>Noise sessions + transports]
  tc[cmux-terminal-client<br/>C ABI for iOS/macOS]
  bin[cmux-tui<br/>binary: TUI + CLI + server]
  vt --> core; pty --> core; cdp --> core; rp --> core
  rp --> relay
  core --> remote; relay --> remote; wg --> remote; pty --> remote; vt --> remote
  remote --> tc; core --> tc; wg --> tc
  core --> bin; remote --> bin; wg --> bin; cdp --> bin
  mp[cmux-tui-machine-protocol] --> bin
  map[cmux-tui-machine-agent-protocol] --> bin
```

| Crate | Purpose |
|---|---|
| `ghostty-vt-sys` | `build.rs` runs `zig build -Demit-lib-vt=true -Doptimize=ReleaseFast` on the `ghostty` submodule, then bindgen over `include/ghostty/vt.h` |
| `ghostty-vt` | Safe Rust API over the VT parser/grid |
| `cmux-pty` | PTY allocation & process spawn |
| `cmux-tui-cdp` | Blocking Chrome DevTools Protocol client (browser tabs) |
| `cmux-tui-core` | **The mux**: workspaces/screens/panes/tabs/terminals, PTY runtime, control socket server (`src/server.rs`), resource API router, SQLite journal |
| `cmux-remote-protocol` | Wire types for remote sessions, relay tickets |
| `cmux-remote` | Authenticated remote daemon: Noise encryption, transports (WebSocket, relay, Iroh, WireGuard) |
| `cmux-relay` | Self-hosted WS relay for encrypted circuits |
| `cmux-wg` | WireGuard in-process (boringtun + smoltcp) — no root, no VPN prompt |
| `cmux-terminal-client` | C ABI (`cmux_terminal_client.h`) embedded by iOS app / macOS demo |
| `cmux-tui-machine-protocol`, `…-machine-agent-protocol` | NDJSON protocols for machine catalogs / outbound agent tunnel |
| `chatmux-relay` | Machine relay with pairing (x25519 + SAS), trust levels, autostart via launchd/systemd/Task Scheduler |
| `cmux-cloud-cli` | `cmux cloud` / `cr` dispatcher |
| `cmux-tui` | The binary |

## Resource model

```
Machine
└── Session (default "main")
    ├── Terminal        ← owns the process + PTY; parsed once by libghostty-vt
    ├── Workspace → Screen → Pane (split tree or scrollable columns) → Tab → Terminal view | Browser (CDP)
    └── Client, Notification, Agent, Projection, SidebarView
```

- Closing a tab/pane only *detaches a view*; only `terminal.close` kills the process.
- Focus/scroll/selection are **per-frontend** (two clients don't fight over focus).
- IDs: typed prefix + 128-bit hex (`ws_…`, `pane_…`, `term_…`), never reused. Selectors: ID, `current`, or exact name (`name:` forces).

## Protocols

| Protocol | Used by | Shape |
|---|---|---|
| **`cmux.protocol/2`** (public resource API) | CLI, SDKs | One JSON object per line on a Unix socket (or per WS frame): `{"protocol":"cmux.protocol/2","type":"request","id","operation":"workspace.list","params":{…}}`. Mutations need `idempotency_key`. 125 operations catalogued in `spec/resource-operations-v2.json` (read / mutation / stream_open / connection_control / local) |
| Raw protocol v12 (private) | cmux frontends | JSON Lines: `identify`, `attach-surface`, `subscribe`; exposed as `raw` namespace in SDKs |

Socket: `$XDG_RUNTIME_DIR|$TMPDIR|/tmp` + `/cmux-tui-<uid>/<session>.sock` (override `--socket`, `CMUX_TUI_SOCKET`). Optional WebSocket with six-digit pairing.

## CLI (`spec/cli.md`) — noun-first

`cmux [GLOBAL] <resource> <action>` with resources: `server, machine, session, client, workspace, screen, pane, tab, terminal, browser, notification, agent, attention, sidebar, pairing, projection, provider, raw`.

```bash
cmux server start --session agents      # durable headless session
cmux attach --session agents            # attach TUI (detach: Ctrl-b d)
cmux workspace create --name api
cmux workspace current run -- cargo test
cmux terminal <id> screen read
cmux session current events --jsonl
cmux remote ssh user@host               # bootstrap + proxy to remote owner
```

tmux shorthands (`ls`, `neww`, `splitw -h`, `send-keys`, `capture-pane`) map to the same grammar. Action catalog: `crates/cmux-tui/src/cli/command/actions.rs`. Keys: prefix `Ctrl-b`; `Ctrl-b g` append column, `Ctrl-b +/-` resize, `Ctrl-b U` undo layout.

## Remote stack

provider link (WS / Rust relay / Cloudflare DO relay / Iroh QUIC / WireGuard) → **Noise** session (device keys, E2E, per-lane seq/ack, 120 s resume) → services (`mux-control`, `workspace-rpc`, `process-stream`, `tcp-tunnel`) → frontends. Lanes: interactive, control, bulk, tunnel.

## SDKs (`bindings/`)

Rust, Python, TypeScript, Go, Java, C++20, Zig (+ `rust-sidebar` for sidebar plugins).
Public API is **handwritten** per language; only the raw v12 layer is **generated** by `bindings/codegen/` (Python emitters from `spec/sdk-schema.json`). `bindings/conformance/runner.py` runs each language adapter against a fake JSONL server.

## Other folders

- `frontends/web` — Vite + React + xterm.js reference client over WebSocket
- `apps/macos/TerminalBytesDemo` — SwiftUI demo linking `libcmux_terminal_client.a`
- `relays/cloudflare-do` — relay v2 on Durable Objects (ciphertext-only forwarding, HMAC tickets)
- `docs/` (getting-started, concepts, keyboard, mouse, configuration, remote, agent-hooks), `spec/` (cli, resource-api-v2, remote-rpc, bindings)
