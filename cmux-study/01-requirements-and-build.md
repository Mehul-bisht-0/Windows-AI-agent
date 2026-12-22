# 01 — Requirements, toolchains & build

## Per-subsystem requirements

| Subsystem | OS it runs on | Toolchain (pinned where noted) | Build entry |
|---|---|---|---|
| **macOS app** (`Sources/`, `Packages/macOS`, `CLI/`) | macOS **14.0+** (`MACOSX_DEPLOYMENT_TARGET = 14.0`) | Xcode **26** (`.xcode-version`; CI pins 26.3 / 27.2 in `scripts/ci/xcode-pins.txt`), Xcode Metal Toolchain (separate download), Swift tools 6.0 (app code must stay **Swift 6.0 compatible**), Zig (for GhosttyKit), Rust (bundled `cmux-cua` engine), Go (tunnel ext + SSH daemon in release) | `./scripts/setup.sh` → `CMUX_DEV_BACKEND_MODE=local ./scripts/reload.sh --tag <name> [--launch]` |
| **Terminal engine** (`ghostty` submodule) | macOS / iOS | Zig **0.15.2** (most lanes; read from `ghostty/build.zig.zon`) — usually a checksum-pinned prebuilt `GhosttyKit.xcframework` is downloaded instead | `scripts/download-prebuilt-ghosttykit.sh`, `scripts/ensure-ghosttykit.sh`; force source build with `CMUX_GHOSTTYKIT_NO_PREBUILT=1` |
| **iOS app** (`ios/`, `Packages/iOS`) | iOS **17.0+** | Xcode 26, fastlane | `ios/scripts/reload.sh`; scheme `cmux-ios` |
| **cmux-tui** (Rust) | Linux, macOS (machine-agent Unix-only) | Rust **1.95.0** (`cmux-tui/rust-toolchain.toml`), MSRV 1.91, edition 2024; Zig **0.16.0** for `ghostty-vt-sys` | `cd cmux-tui && cargo build -p cmux-tui` |
| **Remote daemon** (`daemon/remote`) | Linux/macOS remote hosts | Go 1.22 (`go.mod`; CI uses 1.26.x); deps `creack/pty`, `x/sys`, `nhooyr.io/websocket` | `go build ./cmd/...` |
| **Cloud backend** (`web/`) | Vercel (region `pdx1`) | Bun **≥ 1.3.14**, Next.js 16.4.2, React 19, Docker (local Postgres), Drizzle | `cd web && bun install && bun dev` (port `CMUX_PORT`/`PORT`/3777) |
| **agent-chat** sidecar | Inside the Mac app | Bun | `bun server.ts` (default `127.0.0.1:7739`) |
| **Workers** (`workers/*`) | Cloudflare | Wrangler / TS | per-worker package |
| **Root JS tooling** | any | Biome 2.5.0, esbuild, Tailwind 4 | `bun install` at root |

Git submodules: `ghostty` (manaflow-ai fork), `vendor/bonsplit`, `homebrew-cmux`. Clone with `--recursive` to build.
Vendored (in-tree): `vendor/WireGuardKit`, `vendor/stack-auth-swift-sdk-prerelease`.

## OS-level capabilities the Mac app uses (entitlements / system frameworks)

- **AppKit + SwiftUI** UI, **Metal** (libghostty GPU renderer), **WKWebView** (browser panes, embedded web UIs)
- **PTY / process spawning** for shells and agents; Unix-domain **control socket**
- **UserNotifications** (native macOS notifications), menu-bar extra
- **NetworkExtension** (`TunnelExtension/` — WireGuard packet tunnel to Cloud VMs)
- **Accessibility / screen capture** for the `cmux-cua` computer-use helper
- **Sparkle** auto-updater (stable + nightly appcasts)
- **Keychain** for auth tokens (Stack Auth)
- Entitlement files per channel: `cmux.entitlements`, `cmux.{release,rc,nightly,next-dev}.entitlements`, `cmux-helper.entitlements`

## What you can do on *this* Windows 11 machine

| Goal | Possible? | How |
|---|---|---|
| Read & trace all code | ✅ | Local clone `../cmux-src` |
| Build/run the macOS app | ❌ | Needs a Mac (macOS 14+, Xcode 26) |
| Build/run the iOS app | ❌ | Needs a Mac |
| Run **cmux-tui** | ⚠️ via WSL2 | Install Rust 1.95 + Zig 0.16 in WSL, init `ghostty` submodule, `cargo run -p cmux-tui` |
| Build the Go daemon | ✅ (cross-compile) / WSL to run | `cd daemon/remote && go build ./...` |
| Run `web/` locally | ⚠️ WSL + Docker | needs secrets (`~/.secrets/*.env`) for most features; marketing/docs pages render without them |
| Run `agent-chat` | ⚠️ | Bun on Windows/WSL; useful only together with the Mac app |
| Run Python static checks | ✅ | `python3 scripts/verify-local.py --list` (it executes repo code — only in a trusted checkout) |

## Install (end users)

- DMG: `https://github.com/manaflow-ai/cmux/releases/latest/download/cmux-macos.dmg`, then Sparkle auto-updates
- Homebrew: `brew tap manaflow-ai/cmux && brew install --cask cmux`
- Shell completion: `eval "$(cmux completion zsh|bash)"`, `cmux completion fish | source`

## Developer workflow rules (from `CLAUDE.md` / `CONTRIBUTING.md`)

- Always build **tagged** dev apps (`reload.sh --tag`), never bare `xcodebuild`; never touch the user's running `/Applications/cmux.app`.
- Run `python3 scripts/verify-local.py` before committing (localization, pbxproj wiring, package groups, feature flags, Swift parse).
- After adding/renaming a `cmuxTests/` file run `scripts/sync-test-wiring`.
- New packages must be wired into both `cmux` and `cmuxTests` targets; `scripts/check-workspace-package-groups.py` enforces the Shared/iOS/macOS grouping.
- Feature flags = remote **PostHog** flags via `CmuxFeatureFlags`.
- DB migrations in `web/` must be expand-only.
