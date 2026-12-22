# 06 — Remote, SSH & networking

Three remote mechanisms coexist:

| Mechanism | Used for | Code |
|---|---|---|
| **`cmux ssh`** + Go `cmuxd-remote` | Remote workspaces on any SSH host | `daemon/remote`, `Packages/macOS/CmuxRemote{Daemon,Session,Workspace}` |
| **Iroh P2P** | Mac ↔ iPhone (and cmux-tui clients) | `Packages/Shared/CmuxIrohTransport`, `CmuxIrxTransport`, `workers/iroh-v2`, `services/iroh-relay-minter` |
| **WireGuard** | Mac/iPhone ↔ Cloud VMs on a private network | `TunnelExtension/`, `vendor/WireGuardKit`, `cmux-tui/crates/cmux-wg`, `Packages/macOS/CmuxCloudTunnelCore` |

## 1. Go remote daemon — `daemon/remote` (`cmuxd-remote`)

Go 1.22, single package `cmd/cmuxd-remote/` (~32k lines incl. tests). Deps: `creack/pty`, `x/sys`, `nhooyr.io/websocket`.

| File | Role |
|---|---|
| `main.go` | command dispatch, NDJSON RPC server, persistent slot daemon |
| `ws_pty.go` | WebSocket server (`/terminal`, `/rpc`, `/healthz`) — Cloud VM images only |
| `cli.go`, `commands.go` | `cmux` CLI relay back to the Mac (busybox-style: invoked as `cmux` → `cli`) |
| `tmux_compat.go` | tmux compatibility shim |
| `claude_hook*.go`, `agent_launch*.go` | Claude Code hooks; `claude-teams` launchers on the remote side |
| `persistent_*.go` | bridge leases, lifecycle, PTY exec |

**Commands:** `version`, `serve --stdio [--persistent --slot S]`, `serve --persistent-stop --slot S`, `serve --ws …`, `cli <cmd>`.

**RPC methods (newline-delimited JSON over stdio):**
`hello`, `ping` · `proxy.open|close|write|stream.subscribe` (+ pushed `proxy.stream.data|eof|error`) · `session.open|close|attach|resize|detach|status` · `pty.attach|write|resize|detach|close|list`.
`hello` advertises capabilities like `proxy.socks5`, `pty.session.persistent_daemon`, `cli.bridge`.

**Persistent PTY slots:** one per SSH workspace. The stdio process only proxies to a per-slot daemon listening on `/tmp/cmuxd-remote-<uid>/cmuxd-<hash>.sock`, with state in `~/.cmux/daemon/<ver>/<slot>/` (`auth.token` 0600, `daemon.lock`, `daemon.log`). PTYs + scrollback **survive** local close, reconnect and app relaunch; idle PTYs are reaped by TTL. Newest authenticated bridge takes over the slot.

## 2. `cmux ssh user@host` end-to-end

```mermaid
sequenceDiagram
  participant CLI as cmux CLI (CLI/cmux.swift runSSH)
  participant App as cmux.app
  participant RSC as RemoteSessionCoordinator
  participant SSH as /usr/bin/ssh
  participant D as cmuxd-remote (remote)
  CLI->>App: workspace.create + workspace.remote.configure (relay port/id/token, slot)
  App->>RSC: Workspace+RemoteSessionLifecycle creates coordinator
  RSC->>SSH: probe uname, look for ~/.cmux/bin/cmuxd-remote/<ver>/<os-arch>
  alt missing
    RSC->>SSH: upload manifest-verified (SHA-256 pinned) binary
  end
  RSC->>D: {"method":"hello"} → DaemonHello capabilities
  RSC->>SSH: ssh -N -R relayPort → Mac RemoteCLIRelayServer (reverse CLI relay)
  RSC->>D: serve --stdio --persistent --slot S (RemoteDaemonRPCClient)
  Note over App,D: each terminal runs `cmux ssh-pty-attach` → RemotePTYBridgeServer (loopback+token) → pty.attach/write/resize
  App->>D: proxy.open / stream.subscribe (RemoteProxyBroker → SOCKS5/CONNECT for browser panes)
```

Key Swift types (`Packages/macOS/`):

| Package | Types |
|---|---|
| `CmuxRemoteDaemon` | `RemoteDaemonRPCClient` (transports: SSH exec, baked VM socket, WebSocket), `RemoteDaemonCapability`, `RemotePTYBridgeRPCClient` |
| `CmuxRemoteSession` | `RemoteSessionCoordinator` (+Bootstrap, +DaemonUpload, +ReverseRelay, +PTYBridge, +Reconnect, +PortScan, +RelayProvisioning), `NativeSSHConnectionBroker` (ControlMaster), `RemoteReconnectPolicy`, `RemoteTmux/*` (mirror remote tmux layout) |
| `CmuxRemoteWorkspace` | `RemoteProxyBroker`, `RemoteDaemonProxyTunnel`, `RemotePTYBridgeServer`, `RemoteCLIRelayServer`, **`RemoteRelayCommandPolicy`** (default-deny allowlist for commands coming from the remote), `RemoteDaemonManifestRepository` |

**Security:** the remote `cmux` CLI reaches the Mac only through the reverse-forwarded port with mutual HMAC-SHA256 challenge (`~/.cmux/relay/<port>.auth`); `RemoteRelayCommandPolicy` denies `browser.*`, workspace creation, terminal spawn, etc. Browser proxy tunnels carry per-tunnel credentials only the embedded browser receives.

User-visible commands: `cmux ssh user@host [--command '…']`, `cmux ssh-session-list`, `ssh-session-attach`, `ssh-session-cleanup`. Dropping an image into a remote terminal uploads via scp.

## 3. Iroh (Mac ↔ phone)

- One Iroh endpoint per process; **EndpointID = peer identity**. QUIC streams start with a lane header: `control`, `serverEvents`, `terminal`, `terminalInput`, `artifact`, `simulatorStream`.
- Reachability: managed relays (`config/iroh/managed-relay-catalog.json`: `usc1, usw1, use4, euw4, apne1, apse1, ape1` at `<id>.relay.cmux.dev`), Ed25519-signed relay policy (`config/IrohRelayPolicyProduction.xcconfig`), LAN Bonjour.
- Admission: backend-signed pair grant + live EndpointID check; NAT traversal then direct path.
- `CmuxIrxTransport` ("IRX") is the newer default runtime; Mac side in `Sources/Mobile/MobileHostIrxRuntime*.swift`.
- Backend: `workers/iroh-v2` (Cloudflare Worker, DO per team), `services/iroh-relay-minter` (mints 24 h relay tokens), `web/services/iroh`.
- `workers/presence` — which Macs are online, Cloud VM list deltas.
- Design docs: `docs/iroh-v2/` (IMPLEMENTATION, ACCEPTANCE, SECURITY-AUDIT).

## 4. WireGuard (Cloud VMs)

- Cloud VMs have no public ports; each user gets a private network. `/api/vm/tunnel` returns a WireGuard config.
- macOS: `TunnelExtension/PacketTunnelProvider.swift` (NetworkExtension) + `vendor/WireGuardKit` (wireguard-apple + wireguard-go).
- iOS: `CloudVPN` extension (shares `CmuxCloudTunnelCore`).
- Unprivileged alternative: `cmux-tui/crates/cmux-wg` (boringtun + smoltcp, no root); `cmux wg hub` shares one peer via an owner-only SOCKS5 socket.

## 5. Related helper services

| Component | Lang | Purpose |
|---|---|---|
| `coderouter/` | Rust | Routes Codex / Claude Code / OpenCode traffic across multiple subscriptions & API keys (`coderouter`, `cr` bins) |
| `vault/` | Go 1.24 | `cmux-vault`: finds local Claude Code/Codex transcripts and syncs them to cmux Vault (`login`, `scan`, `sync`, `resume`) |
| `chatgpt-plugin/cmux-cloud` | JSON | ChatGPT/Codex plugin pointing at the cmux Cloud MCP server |
