# 00 — cmux at a glance

> Source studied: `manaflow-ai/cmux` @ `41af701` (main, 2026-12-14), local copy in `../cmux-src`.

## What it is

**cmux** is a native **macOS terminal** (Swift + AppKit/SwiftUI, *not* Electron) that embeds
**libghostty** for GPU-accelerated terminal rendering and adds an orchestration layer for running many
AI coding agents (Claude Code, Codex, OpenCode, Gemini…) in parallel.

Its philosophy ("The Zen of cmux"): *a primitive, not a solution* — terminal + browser + notifications +
workspaces + splits + a CLI to drive it all; users compose their own agent workflows on top.

### Headline features
| Feature | What it does |
|---|---|
| Vertical + horizontal tabs | Sidebar of *workspaces* showing git branch, linked PR, cwd, listening ports, latest notification |
| Notification rings | Pane gets a blue ring / tab lights up when an agent needs attention (OSC 9/99/777 or `cmux notify`) |
| In-app browser | WKWebView pane with a scriptable automation API (snapshot a11y tree, refs, click, fill, eval) ported from *agent-browser* |
| SSH workspaces | `cmux ssh user@host` — remote workspace backed by a Go daemon; browser panes proxy through the remote network |
| Claude Code Teams | `cmux claude-teams` — teammates spawn as native splits |
| Programmability | `cmux` CLI + Unix control socket (v2 JSON) to create workspaces, split, send keys, drive the browser |
| Custom commands | Project `cmux.json` actions in the command palette |
| Ghostty compatible | Reads `~/.config/ghostty/config` (themes, fonts, colors) |
| Cloud VMs | Rent/attach cloud machines as workspaces (backend in `web/`) |
| iOS companion | iPhone app that pairs with the Mac to view terminals, chat with agents, stream browser/simulator |
| Rust TUI (`cmux-tui`) | A separate cross-platform terminal multiplexer (tmux-like) with SDKs in 8 languages |

## Scale

- ~23,400 checked-out files; languages by bytes: Swift 115 MB ≫ Python 24 MB ≈ Rust 21 MB ≈ TypeScript 21 MB > Shell, HTML, JS, CSS, Java, C++, Go, Zig.
- Swift Packages: **64 macOS-only**, **27 iOS-only**, **22 shared** (`Packages/{macOS,iOS,Shared}`), plus ~1,575 Swift files directly in `Sources/` (still being migrated into packages).
- 259 GitHub Actions workflows.
- Licensing: apps = **GPL-3.0-or-later**; server dirs (`web/`, `workers/ci-artifacts`, `workers/iroh-v2`, `workers/presence`, `services/iroh-relay-minter`, `cmux-tui/relays/cloudflare-do`) = **BUSL-1.1**.

## System diagram

```mermaid
flowchart LR
  subgraph Mac["macOS host"]
    App["cmux.app<br/>Swift/AppKit<br/>Sources/ + Packages/macOS"]
    Ghostty["libghostty<br/>(Zig, ghostty submodule)"]
    Sock[("Control socket<br/>Unix, JSON v2")]
    CLI["cmux CLI<br/>CLI/"]
    Agents["Claude Code / Codex /<br/>OpenCode in PTYs"]
    Chat["agent-chat sidecar<br/>(Bun)"]
    App --- Ghostty
    App --- Sock
    CLI -->|requests| Sock
    Agents -->|hooks call cmux CLI| CLI
    Chat -->|cmux rpc| Sock
  end
  subgraph Remote["SSH host / Cloud VM"]
    Daemon["cmuxd-remote (Go)<br/>daemon/remote"]
  end
  subgraph Cloud["cmux Cloud"]
    Web["web/ Next.js on Vercel<br/>Postgres, Stripe, Stack Auth"]
    Workers["Cloudflare workers<br/>iroh relay, presence"]
  end
  Phone["iOS app<br/>ios/ + Packages/iOS"]
  App <-->|ssh stdio RPC| Daemon
  App <-->|HTTPS API| Web
  Phone <-->|iroh P2P / relay| App
  Phone <-->|API, APNs| Web
  App <--> Workers
  TUI["cmux-tui (Rust)<br/>cross-platform multiplexer"] -. separate product, shares ghostty-vt .- Ghostty
```

## Classification of every top-level folder

| Class | Folders |
|---|---|
| **Core desktop app (system)** | `Sources/`, `Packages/macOS/`, `cmux.xcodeproj`, `cmux.xcworkspace`, `Assets.xcassets`, `AppIcon.icon`, `Resources/` (app bundle resources), `*.entitlements`, `cmux-Bridging-Header.h` |
| **Terminal engine (low-level / OS)** | `ghostty/` (submodule), `ghostty.h`, `Resources/ghostty`, `Resources/shell-integration`, `Resources/terminfo-overlay` |
| **Shared Swift libraries** | `Packages/Shared/` |
| **Mobile (iOS)** | `ios/`, `Packages/iOS/` |
| **CLI interface** | `CLI/`, `cmuxCLITestSupport/` |
| **Programmatic interface contracts** | `schemas/` (control-plane, deeplinks, terminal-sizing) |
| **Rust TUI multiplexer** | `cmux-tui/` |
| **Remote daemon** | `daemon/` |
| **Cloud backend** | `web/`, `services/`, `workers/`, `vault/`, `config/` (iroh relay config) |
| **AI/model routing** | `coderouter/`, `chatgpt-plugin/` |
| **Embedded web UIs** | `agent-chat/`, `webviews/`, `cmux-browser/` |
| **Native helpers / OS extensions** | `Native/` (DiffSidecar, CommandPaletteNucleoFFI), `TunnelExtension/` (WireGuard NetworkExtension), `vendor/` (WireGuardKit, bonsplit, Stack Auth SDK) |
| **Extensibility & agent skills** | `Examples/`, `skills/`, `skills.sh`, `.agents/`, `.claude/`, `.cursor/`, `.cmux/` |
| **Build / release / CI** | `scripts/`, `.github/`, `homebrew-cmux/` (submodule), `package.json`, `bun.lock`, `biome.json`, `.xcode-version`, `.asc/`, `glaeda.apple.json`, `.coderabbit.yaml`, `.greptile/` |
| **Tests** | `cmuxTests/`, `cmuxUITests/`, `cmuxCLITests/`, `tests/`, `tests_v2/` |
| **Experiments / labs** | `KeyboardPinningLab/`, `Prototypes/`, `experiments/`, `dogfood/`, `artifacts/` |
| **Docs / process** | `docs/`, `design/`, `plans/`, `README*.md` (21 languages), `CLAUDE.md`, `AGENTS.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `STYLE.md`, `REVIEW.md`, `PROJECTS.md`, `TODO.md`, `CHANGELOG.md`, `SECURITY.md`, `CLA.md`, `LICENSE`, `THIRD_PARTY_LICENSES.md`, `IMPLEMENTATION_NOTES.md`, one-off reports (`PR-10599-AUDIT.md`, `cx-ci-failfast.report.md`, `reports.md`) |
| **Repo config** | `.gitmodules` (submodules), `.gitattributes`, `.gitignore`, `.gitkeep`, `.vercelignore` |

## Architecture rule-of-thumb (from `skills/cmux-architecture/SKILL.md`)

Five layers; dependencies only point downward; packages form a DAG:

1. **Core** — pure `Sendable` values/IDs/DTOs/protocol seams (`CmuxCore`). No AppKit, no I/O.
2. **Services** — `actor`s doing I/O (PTY, filesystem, sockets, web API, auth).
3. **Domain/state** — `@MainActor @Observable` models + Coordinators, one package per feature (`CmuxSettings`).
4. **UI** — SwiftUI/AppKit views, one per domain package (`CmuxSettingsUI`).
5. **Executable** — `cmuxApp`/`AppDelegate`, a thin composition shim.

Packages are grouped physically: `Packages/Shared/<pkg>` (both apps), `Packages/iOS/<pkg>`, `Packages/macOS/<pkg>`.

## Notes index

| File | Topic |
|---|---|
| [01-requirements-and-build.md](01-requirements-and-build.md) | Toolchains, OS requirements, what runs on Windows/WSL |
| [02-interface.md](02-interface.md) | UI concepts, CLI, control socket, hooks, extensibility |
| [03-macos-app-modules.md](03-macos-app-modules.md) | `Sources/` + every macOS/shared package |
| [04-terminal-engine.md](04-terminal-engine.md) | Ghostty integration, keystroke + notification flows |
| [05-agent-integration.md](05-agent-integration.md) | Agent hooks, hibernation, Claude Teams, agent-chat |
| [06-remote-and-ssh.md](06-remote-and-ssh.md) | `cmux ssh`, Go daemon, proxying, iroh, WireGuard |
| [07-cmux-tui.md](07-cmux-tui.md) | Rust TUI crates, protocol, SDKs |
| [08-cloud-backend.md](08-cloud-backend.md) | `web/`, services, DB, workers |
| [09-ios-app.md](09-ios-app.md) | iOS app + packages |
| [10-testing-and-ci.md](10-testing-and-ci.md) | Test layers, CI, release |
| [11-reading-order.md](11-reading-order.md) | Learning path + trace exercises |
