# 09 — iOS companion app (`ios/`, `Packages/iOS/`, `Packages/Shared/`)

**Min iOS 17.0.** Bundle IDs: `com.cmux.app` (App Store), `dev.cmux.app.beta`, `dev.cmux.app.classic` (TestFlight).

## What it does

A remote control for your paired Mac's cmux + a client for cmux Cloud:

- Stack Auth sign-in (Apple / Google / email code) → QR or manual pairing with a Mac
- Workspace list → **live terminal** (libghostty on iOS) with input bar + accessory keys
- **Agent chat & feed** (talk to Claude Code/Codex running on the Mac)
- Diff/changes viewer
- **Browser streaming** — pixel mirror of the Mac's browser pane with input forwarding
- **Simulator streaming** — low-latency video of an iOS Simulator running on the Mac
- SSH/SFTP to arbitrary hosts, SOCKS tunnel; Cloud machines (terminals + WireGuard VPN)
- Encrypted push notifications with reply; StoreKit 2 billing

## Targets (`ios/cmux-ios.xcodeproj`)

| Target | Role |
|---|---|
| `cmux` | SwiftUI app: `ios/cmux/cmuxApp.swift`, `AppCompositionRoot.swift` |
| `NotificationService` | Decrypts end-to-end-encrypted push payloads |
| `CloudVPN` | `NEPacketTunnelProvider` WireGuard VPN into Cloud VMs (shares `CmuxCloudTunnelCore` with macOS `TunnelExtension/`) |
| `cmuxUITests` | UI/snapshot tests |

`ios/cmuxPackage` (`cmuxFeature`) is the composition root (`CMUXMobileRuntime`, `CMUXMobileRootScene`) that wires all packages below.

## Packages by layer

| Layer | Packages |
|---|---|
| **Core / protocol** (Shared) | `CMUXMobileCore` (wire DTOs, attach tickets, frame codec), `CmuxTerminalSizing`, `CmuxAgentChat`, `CmuxAgentQuestion`, `CmuxWorkspacePresence`, `CMUXAuthCore`, `CmuxClientConfig` |
| **Transport / services** | `CmuxIrohTransport` + `CmuxIrxTransport` (Shared, P2P), `CmuxMobileTransport` (Network.framework, legacy Tailscale), `CmuxMobileRPC` (framed RPC client to the Mac), `CmuxMobileSSH` (SwiftNIO SSH/SFTP), `CmuxMobileTunnel` (SOCKS5/port-forward), `CmuxMobileCloud` (`/api/vm` client + WireGuard identity), `CmuxMobilePairedMac` (SQLite store of paired Macs), `CmuxMobileBilling`, `CmuxMobileAnalytics`, `CmuxMobileCrashReporting`, `CmuxMobileDiagnostics` |
| **Domain / state** | `CmuxMobileShell` (main store + coordinators for Mac connections), `CmuxMobileShellModel` (value types), `CmuxMobileWorkspace` (pure layout/gate policies), `CmuxMobileCloudBridge`, `CmuxMobileChanges`, `CmuxMobileTerminalKit` (key encoding, grid fit) |
| **UI** | `CmuxMobileShellUI` (root SwiftUI shell), `CmuxMobileTerminal` (Ghostty surface view), `CmuxAgentChatUI`, `CmuxConversation`, `CmuxMobileBrowser`, `CmuxMobileBrowserStream`, `CmuxMobileSimulatorStream`, `CmuxMobileCloudUI`, `CmuxMobileCamera` (QR scanner), `CmuxMobileToast`, `CmuxMobileSupport` |

## How the phone talks to the Mac

```mermaid
sequenceDiagram
  participant P as iPhone (CmuxMobileShell)
  participant B as web /api/devices/iroh
  participant R as Iroh relay (workers/iroh-v2)
  participant M as Mac (Packages/macOS/CmuxMobileHost)
  M->>B: register Iroh EndpointID (device registry)
  P->>M: scan QR → CmxAttachTicket with CmxAttachRoute list
  P->>B: request signed pair grant
  P->>R: connect via relay (signed catalog)
  R->>M: forward
  P->>M: admission: pair grant + natBarrier → admit → client-ready
  Note over P,M: hole-punch → migrate to direct path (LAN: authenticated Bonjour)
  P->>M: CmuxMobileRPC framed requests (attach terminal, agent feed, browser/simulator stream)
  M-->>P: events + state-sync deltas
```

- Peer identity = Iroh EndpointID; offline QR pairing uses backend-signed endpoint attestations.
- Legacy Tailscale TCP transport remains for older clients.
- Build pairing is strict: a DEV iOS build only pairs with the same-tag DEV Mac build.
- Relevant docs: `docs/iroh-app-transport-architecture.md`, `docs/ios-browser-streaming.md`, `docs/ios-simulator-streaming-v2.md`, `docs/mobile-state-sync-v2.md`, `docs/phone-push-e2e.md`.

## Release

fastlane (`ios/fastlane/`): `screenshots`, `frame`, `upload_screenshots` lanes; 14 locales of metadata.
Scripts: `ios/scripts/upload-testflight.sh`, `upload-app-store.sh`, `bump-ios-version.sh`. Workflows: `test-ios.yml`, `ios-e2e.yml`, `ios-appstore-upload.yml`.
