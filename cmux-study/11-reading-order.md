# 11 — Reading order and trace exercises

All paths are relative to `../cmux-src`. Budget roughly 1–2 hours per stage.

## Stage 0 — product mental model (no code)
1. `README.md`, the "Why cmux?" and "Zen of cmux" sections.
2. The demo video linked from the README, plus `web/app/[locale]/(landing)/docs/` (getting-started, notifications, browser-automation, ssh).
3. These notes: [00](00-overview.md) → [02](02-interface.md).

## Stage 1 — how the project is organised
1. `CLAUDE.md`, `CONTRIBUTING.md`, `docs/start-here.md`
2. `skills/README.md` → `skills/cmux-architecture/SKILL.md` (the five layers and package rules)
3. `cmux.xcworkspace/contents.xcworkspacedata`: package groups
4. Pick 3 `Package.swift` files (`CmuxCore`, `CmuxSettings`, `CmuxSettingsUI`) and draw their edges

## Stage 2 — the app skeleton
1. `Sources/CmuxMain.swift` → `Sources/cmuxApp.swift` (composition root)
2. `Sources/AppDelegate.swift`: search `createMainWindow`, `MainWindowContext`
3. `Sources/TabManager.swift` → `Sources/Workspace.swift` (line ~2793) → `Sources/Panels/Panel.swift`
4. `Sources/WorkspaceContentView.swift`: how `BonsplitView` renders panels

## Stage 3 — the terminal ([04](04-terminal-engine.md))
1. `Sources/GhosttyTerminalView.swift`: `GhosttyApp` (231), `GhosttyNSView` (3840), `keyDown` (~7382), `sendGhosttyKey` (~7863)
2. `Packages/macOS/CmuxTerminal/.../Surface/TerminalSurface.swift`
3. `docs/ghostty-fork.md`

## Stage 4 — the interfaces ([02](02-interface.md))
1. `CLI/Commands/CmuxCommand.swift`, `CLI/CLISocketPathResolver.swift`, `CLI/SocketClient+V2.swift`
2. `Packages/macOS/CmuxControlSocket/Sources/CmuxControlSocket/` (Server → Wire → Coordinator)
3. `Sources/TerminalController.swift` + `TerminalController+Capabilities.swift` (the method list)
4. `docs/cli-contract.md`, `docs/events.md`, `skills/cmux-socket-policy/SKILL.md`

## Stage 5 — agents ([05](05-agent-integration.md))
1. `docs/agent-hooks.md`, `Resources/bin/cmux-claude-wrapper`
2. `CLI/CMUXCLI+ClaudeHookSettings.swift`, `CLI/CMUXCLI+AgentHookSpoolForwarder.swift`
3. `Sources/AgentHookDeliveryQueue.swift`
4. `Sources/App/AgentHibernationController.swift` (skim, then read `AgentHibernationPlanner`)
5. `agent-chat/README.md` → `agent-chat/server.ts` → `agent-chat/adapters/claude.ts`

## Stage 6 — browser
1. `Sources/Panels/BrowserPanel.swift`, `Packages/macOS/CmuxBrowser/Sources/CmuxBrowser/WebView/CmuxWebView.swift`
2. `TerminalController.swift`: `v2BrowserSnapshot`, `v2BrowserClick`, `v2BrowserFill`
3. `skills/cmux-browser/SKILL.md`

## Stage 7 — remote, cloud and mobile ([06](06-remote-and-ssh.md), [08](08-cloud-backend.md), [09](09-ios-app.md))
1. `daemon/remote/README.md` → `daemon/remote/cmd/cmuxd-remote/main.go`
2. `Packages/macOS/CmuxRemoteSession/.../RemoteSessionCoordinator+Bootstrap.swift`
3. `web/README.md`, `web/services/vms/README.md`, `web/db/schema.ts` (skim the table names)
4. `docs/iroh-app-transport-architecture.md`, `ios/README.md`

## Stage 8 — cmux-tui ([07](07-cmux-tui.md))
1. `cmux-tui/README.md`, `docs/concepts.md`, `spec/resource-api-v2.md`
2. `crates/cmux-tui-core/src/server.rs`, `crates/cmux-tui/src/cli/command/actions.rs`
3. Hands-on (WSL): `cargo run -p cmux-tui`

---

## Trace exercises

Do each one by hand-searching the code (`grep -rn`), and write down each hop with its file:line.

| # | Trace | Start → end |
|---|---|---|
| 1 | **`cmux notify --title Hi`** | `CLI/Commands/NotificationCommands.swift` → `CLI/cmux.swift` notify handler → socket `notification.create*` → `TerminalController` → `TerminalNotificationStore.addNotification` → ring in `GhosttySurfaceScrollView` |
| 2 | **`printf '\e]9;hello\a'`** in a terminal | libghostty → `GHOSTTY_ACTION_DESKTOP_NOTIFICATION` (`GhosttyTerminalView.swift:3573`) → `GhosttyDesktopNotificationIngress` → same store |
| 3 | **⌘D split right** | `KeyboardShortcutSettings` → AppDelegate shortcut monitor → `Workspace.newTerminalSplitLocal` → `bonsplitController.splitPane` |
| 4 | **`cmux new-split right`** from a script | Same end point as #3, through `surface.split` on the socket. Compare the two paths (see `skills/cmux-shared-behavior`) |
| 5 | **`cd ~/proj` updates the sidebar** | shell integration `report_pwd` → `ControlCommandCoordinator+SidebarV1` → `TabManager.updatePanelDirectory` → `SidebarGitMetadataService` → branch shown |
| 6 | **Claude asks permission** | `PermissionRequest` hook → `cmux hooks feed` → `agent.hook.barrier` → `FeedCoordinator` → user clicks Allow → reply back to Claude |
| 7 | **`cmux browser snapshot` then `click @e3`** | `BrowserCommands.swift` → `browser.snapshot` → `v2BrowserSnapshot` JS → refs → `v2BrowserResolveSelector` → `v2BrowserClick` |
| 8 | **`cmux ssh me@box`** | `CLI/cmux.swift runSSH` → `workspace.remote.configure` → `RemoteSessionCoordinator` bootstrap → `hello` → persistent slot → `ssh-pty-attach` |
| 9 | **iPhone sends a chat message** | `CmuxMobileRPC` → Iroh lane → `MobileHostService` → `mobile.chat.send` → bracketed paste into the terminal |
| 10 | **`cmux vm new`** | `CLI/Commands/VMCommands.swift` → `vm.*` socket (worker lane) → HTTPS `web/app/api/vm/route.ts` → `services/vms/workflows.ts` → Freestyle driver |

## Glossary

| Term | Meaning |
|---|---|
| Workspace | A sidebar row ("vertical tab") holding a split tree |
| Pane | One region of the split tree |
| Surface / Panel | A tab inside a pane (terminal, browser, markdown…). "Surface" is the socket/CLI name, "Panel" the Swift type |
| Ref | A short stable ID like `surface:3` used by the CLI |
| Ring | The blue border on a pane that needs attention |
| Feed | Approval/question cards from agents |
| Hibernation | Killing idle agents and resuming them on demand |
| Slot | A persistent remote daemon instance per SSH workspace |
| Iroh / IRX | P2P QUIC transport between Mac and phone |
| Bonsplit | The vendored split-pane library (`vendor/bonsplit`) |
| Chief | cmux's built-in coordinating AI conversation |
