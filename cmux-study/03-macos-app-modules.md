# 03 — macOS app: `Sources/` + Swift packages

Layer labels follow the five-layer model (Core → Service → Domain → UI → Executable). Most packages predate that policy, so treat the labels as a best fit, not an official classification. `S/` marks packages in `Packages/Shared`.

## 1. App target entry points (`Sources/`)

`Sources/` still contains about 1,575 top-level Swift files. Several "god files" are being split up gradually:

| File | ~Lines | Role |
|---|---|---|
| `Sources/CmuxMain.swift` | small | `@main enum CmuxMain`: startup hardening, routes worker modes (paste/simulator/render/interpreter workers), then `cmuxApp.main()` |
| `Sources/cmuxApp.swift` | 5.2k | `struct cmuxApp: App`, the composition root: `SettingsRuntime`, `MacAuthComposition`, `AutomationEngine`, `TabManager`, `TerminalNotificationStore`, `SidebarState`; `WindowGroup { MainWindowBootstrapView() }` |
| `Sources/AppDelegate.swift` (+~100 extensions) | 21k | App hub: `MainWindowContext` per window, `createMainWindow`, `installShortcutMonitor`, URL handling, Sparkle, notifications delegate |
| `Sources/TabManager.swift` | 7.6k | `class TabManager`, one per window: `WorkspacesModel<Workspace>`, groups, selection, git/PR services |
| `Sources/Workspace.swift` | 15.8k | `final class Workspace` (line 2793), one sidebar tab owning a `BonsplitController` |
| `Sources/ContentView.swift` | 18.5k | Main SwiftUI view, `VerticalTabsSidebar`, `TabItemView` (sidebar row), palette contributions |
| `Sources/GhosttyTerminalView.swift` | 15k | `GhosttyApp`, `GhosttyNSView`, `GhosttyTerminalView` (see [04](04-terminal-engine.md)) |
| `Sources/TerminalController.swift` (+~137 extensions) | 17k | Control-socket command executor (v1 + v2) |
| `Sources/TerminalNotificationStore*.swift` | — | Notification store: unread state, policies, side effects |
| `Sources/PortScanner*.swift` | — | Listening-port detection read straight from the kernel |
| `Sources/CmuxConfig*.swift` | — | Loads and executes `cmux.json` |
| `Sources/KeyboardShortcutSettings*.swift` | 2.7k | Shortcut registry |
| `Sources/TerminalWindowPortal.swift`, `BrowserWindowPortal.swift` | — | Terminals and webviews live in an AppKit portal layer above SwiftUI |
| `Sources/DockSplitStore*` | — | Right-sidebar "Dock", a second split tree |

### `Sources/` folders

| Folder | Owns |
|---|---|
| `App/` | Window controllers (`MainWindowController`, `CmuxMainWindow`), menu bar extra, About, agent-hibernation controller, memory-pressure responders, CLI path installer |
| `Panels/` (250 files) | `Panel` protocol and `PanelType`; Terminal, Browser, Markdown, FilePreview, AgentSession, Project, Simulator, CustomSidebar, Notifications, Chief panels; browser automation, import and design mode |
| `Surfaces/` | `SurfaceCatalog`, `SurfaceProvider` (local vs `CmuxTuiSurfaceProvider` for cloud/tui), pane factory, layout sync |
| `Sidebar/` | Row subviews, `SidebarState`, unread badges, NSTableView-backed list (`AppKitList/`) |
| `Cloud/` | Cloud machines tree, team picker, network policy, coderouter, port-forward, tunnel |
| `Mobile/` | `MobileHostService`, Iroh/Irx runtime for the iPhone, browser streaming, agent-chat registry |
| `Devices/` | Device directory and device-backed surfaces |
| `Auth/` | Account sign-in, `MacAuthComposition`, browser-app session handoff |
| `Chief/`, `Feed/`, `AgentInbox/`, `AgentHibernation/` | Agent coordination UI: Chief home, approval feed (`FeedCoordinator`), inbox, hibernation state |
| `RemoteTui/` | SSH-TUI and cloud-VM workspace binding |
| `Search/` | Global search (SQLite `SearchIndex`) |
| `Update/` | Titlebar update accessory, `UpdateLogStore` |
| `Canvas/` | Free-form canvas layout mode (alternative to splits) |
| `Find/`, `WindowHints/`, `CommandPalette/`, `Settings/`, `Windowing/`, `Hive/`, `Debug/` | Find overlays, click-by-hint, palette overlay, Ghostty config page, window chrome, device pairing, test probes |

## 2. UI object model

```
NSWindow (CmuxMainWindow via MainWindowController)
└─ AppDelegate.MainWindowContext (windowId, TabManager, SidebarState, Dock…)
   └─ TabManager (per window)
      └─ Workspace (= sidebar row: title, cwd, git/PR, ports, remote/cloud binding)
         ├─ bonsplitController: BonsplitController   ← split tree (vendor/bonsplit)
         ├─ panels: [UUID: any Panel] + surfaceIdToPanelId (bonsplit tab ↔ panel)
         ├─ sidebarMetadata: WorkspaceSidebarMetadataModel
         ├─ layoutMode (.splits | canvas)
         └─ Panel (Panels/Panel.swift; PanelType enum)
             ├─ TerminalPanel → TerminalSurface (CmuxTerminal) → ghostty_surface_t
             ├─ BrowserPanel  → CmuxWebView (WKWebView subclass)
             ├─ MarkdownPanel, FilePreviewPanel, AgentSessionPanel, ProjectPanel,
             └─ SimulatorPanel, CustomSidebarPanel, NotificationsPanel, ChiefPanel …
```

Rendering chain: `WorkspaceContentView` → `BonsplitView(controller:)` → `PanelContentView` → `TerminalPanelView` → `GhosttyTerminalView` (NSViewRepresentable). The real NSView is re-parented into `WindowTerminalPortal`.

How a split is created (`Workspace.newTerminalSplitLocal`):
1. Find the source `PaneID`.
2. Create `TerminalPanel`.
3. Pre-create a `Bonsplit.Tab` and bind it to the panel.
4. Call `bonsplitController.splitPane(paneId, orientation:, withTab:)`.
5. Publish an event.

`CmuxPanes.SessionSplitContainerLayoutCodec` snapshots and restores the tree.

## 3. Package catalogue (64 macOS + 22 Shared)

### Foundation / infra

| Package | Purpose | Layer |
|---|---|---|
| CmuxFoundation | Lowest-level primitives, no deps | Core |
| CmuxCore | Pure values (layout nodes, remote config, ports); lift target | Core |
| CMUXDebugLog | Debug event log | Support |
| CmuxMemoryPressure | Darwin memory-pressure sampling | Service |
| CmuxProductAnalytics | PostHog event catalog | Service |
| CmuxFeedback | Feedback composer | Domain+UI |
| CmuxWindowing | Window geometry/routing, single-instance | Domain |
| CmuxAppKitSupportUI | Shared AppKit/SwiftUI pieces | UI |
| CMUXProjectModel | `.pbxproj` model for the Project panel | Domain |
| CmuxTestSupport | UI-test capture sinks | Support |
| S/CmuxLinuxCompat | Shims so packages build and test on Linux | Support |
| S/CmuxSentryTelemetry | Sentry + PII scrubbing | Service |
| S/CmuxClientConfig | Remote config flags | Service |
| S/CmuxAPIClient | OpenAPI-generated backend client | Service |

### Terminal

| Package | Purpose | Layer |
|---|---|---|
| S/CmuxGhosttyKit | Wraps `GhosttyKit.xcframework` for macOS and iOS | Support |
| CmuxTerminalCore | Pure terminal logic lifted out of `GhosttyTerminalView` | Core |
| CmuxTerminal | `TerminalSurface` (owns the ghostty surface), registry, spawn/env, paste, prediction overlay | Domain |
| S/CmuxTerminalPrediction | Local-echo prediction | Core |
| S/CmuxTerminalSizing, CmuxTerminalSharing | Grid sizing when several clients share one terminal | Core / Domain |
| CmuxTerminalImport | Import settings from other terminals | Service |
| S/CmuxTerminalClient | Swift face of the Rust `cmux-terminal-client` | Service |
| CmuxSSHClipboardTrust, CmuxTextActions | Clipboard grants, text snippets | Domain / Core |

### Workspaces, panes, palette, canvas

| Package | Purpose | Layer |
|---|---|---|
| CmuxWorkspaces | `WorkspacesModel`, surface lists, reorder, session | Domain |
| CmuxPanes | Pane navigation, split geometry, layout codec | Domain |
| CmuxSurfaceCatalogModel | Surface catalog values, cmux-tui snapshot parser | Core |
| CmuxCommandPalette | Palette state/search/policy | Domain |
| CmuxCanvas / CmuxCanvasUI | Free-form canvas geometry / view + minimap | Core / UI |
| CmuxFilePreviewCore, CmuxDiffComments, S/CmuxSyntaxHighlighting | Preview, diff comments, highlighting | Core |

### Sidebar

| Package | Purpose | Layer |
|---|---|---|
| CmuxSidebar | `WorkspaceSidebarMetadataModel`, status/log/progress, drag, extension host | Domain |
| CmuxSidebarGit | `SidebarGitMetadataService` (watchers), `PullRequestPollService` | Domain/Service |
| CmuxGit | `GitMetadataService` (parses `.git` directly, no subprocess), `PullRequestProbeService` (GitHub REST) | Service |
| CmuxExtensionKit | Public, dependency-free SDK for sidebar extensions | Core |
| CmuxSidebarProviderKit | In-process sidebar providers | Domain |
| CmuxSwiftRender / CmuxSwiftRenderUI | Interpreter for a Swift-subset DSL (swift-syntax) used by custom sidebars / its renderer | Service / UI |
| CmuxSidebarInterpreterService | Out-of-process interpreter worker | Service |
| CmuxLiveEval | Experimental live views | Support |

### Browser

| Package | Purpose | Layer |
|---|---|---|
| CmuxBrowser | `CmuxWebView`, `BrowserControlService` (automation), REPL, Import (Chromium/Firefox/Safari), profiles, history, screenshots, design mode, WebAuthn, downloads | Domain |

### Notifications, settings, updates

| Package | Purpose | Layer |
|---|---|---|
| CmuxNotifications | Notification click routing / focus target (the store itself is still in `Sources/`) | Domain |
| CmuxSettings | Typed settings catalog; `UserDefaultsSettingsStore` + `JSONConfigStore` (cmux.json); MDM | Domain (exemplar) |
| CmuxSettingsUI | Settings window | UI (exemplar) |
| CmuxUpdater / CmuxUpdaterUI | Sparkle: `UpdateController`, `UpdateDriver`, `UpdateFeedResolver` (stable/nightly/RC) / update pill + popover | Service / UI |

### Control socket and remote

| Package | Purpose | Layer |
|---|---|---|
| CmuxControlSocket | Socket listener, wire format, execution policy, coordinators | Service/Domain |
| CmuxRemoteDaemon | `cmuxd-remote` RPC client | Service |
| CmuxRemoteSession | SSH bootstrap, reconnect, remote tmux mirroring | Domain |
| CmuxRemoteWorkspace | Proxy broker, PTY bridge, CLI relay + `RemoteRelayCommandPolicy` | Domain/Service |

### Agents

| Package | Purpose | Layer |
|---|---|---|
| CMUXAgentLaunch | Agent launch/restore/env policy, hook spool | Service |
| CmuxAgentSessionStore | Agent session-history repository | Service |
| CmuxAgentJournal | Append-only agent lifecycle journal, auto-resume policy | Service |
| CmuxAgentDeliveryCore, CmuxHerdrResume | Delivery target values | Core |
| CmuxChief | "Chief" AI conversation owner | Domain |
| CmuxComputerUse | Computer-use runtime | Service |
| CmuxSudoBroker / CmuxSudoBrokerUI | sudo approval requests from agents | Service / UI |
| S/CmuxAgentChat | Transcript parsing/streaming, wire format | Domain |
| S/CmuxAgentQuestion | Question/permission card values | Core |
| S/CmuxHomeCore, S/CmuxHomeRender, S/CmuxMessagesLab | Home conversations + transcript renderer | Domain / UI |

### Cloud

| Package | Purpose | Layer |
|---|---|---|
| CmuxCloud | Accounts, billing, machines, network, port-forward, banners (big aggregator) | Domain |
| CmuxCloudMachines, CmuxCloudTui | Target resolution; cmux-tui transport for cloud terminals | Domain / Service |
| CmuxCloudTunnelCore | NetworkExtension tunnel core (shared with iOS CloudVPN) | Service |
| CmuxCloudBannerCore, CmuxCloudResizeCore, CmuxCloudImagePaste | Small value packages | Core |
| CmuxPhonePush | Encrypted phone push payloads | Service |

### Mobile host and transport

| Package | Purpose | Layer |
|---|---|---|
| CmuxMobileHost | Mac side of the iPhone app: pairing, terminal grid publishing, browser streaming, chat | Domain |
| CmuxHive | Device pairing for Settings › Devices | Domain |
| CmuxSimulator, S/CmuxSimulatorStreamKit | iOS Simulator pane + video codec | Domain+UI / Service |
| S/CMUXMobileCore | Protocol seams shared by iOS and macOS | Core |
| S/CmuxIrohTransport, S/CmuxIrxTransport | P2P transport (see [06](06-remote-and-ssh.md)) | Service |
| S/CmuxSyncStore, S/CmuxWorkspacePresence | Local-first sync DB, presence | Service / Domain |
| S/CMUXAuthCore, S/CmuxAuthRuntime | Auth models, Stack Auth orchestration | Core / Service |

## 4. Sidebar metadata: where each field comes from

| Field | Source → path |
|---|---|
| **cwd** | OSC 7 (`GHOSTTY_ACTION_PWD`) or shell integration `report_pwd` over the socket → `TabManager.updatePanelDirectory` → `Workspace.updatePanelDirectory` |
| **git branch / dirty** | `SidebarGitMetadataService`: probes per panel directory, then filesystem watchers → `CmuxGit.GitMetadataService` parses HEAD/index/config directly |
| **PR status** | `PullRequestPollService` → GitHub REST (token from `GH_TOKEN` / `gh auth token`, fails closed); also shell `report_pr` |
| **listening ports** | Shell `report_tty` + `ports_kick` → `PortScanner` (200 ms coalesce, 6-scan burst, reads kernel socket tables without `lsof`); each workspace gets a `CMUX_PORT` range |
| **status / progress / log** | `cmux set-status`, `set-progress`, `log` (v1 socket) from hooks and scripts |
| **latest notification** | `TerminalNotificationStore` |

## 5. Configuration and storage locations

| What | Where |
|---|---|
| cmux settings + actions | `~/.config/cmux/cmux.json` (JSONC, hot-reloaded); project `.cmux/cmux.json` |
| Ghostty look and feel | `~/.config/ghostty/config` (+ legacy `~/Library/Application Support/com.mitchellh.ghostty/config`) |
| Custom sidebars | `~/.config/cmux/sidebars/` |
| Socket (stable) | `~/.local/state/cmux/cmux.sock` |
| Agent session state, events | `~/.cmuxterm/*-hook-sessions.json`, `~/.cmuxterm/events.jsonl`, `~/.cmuxterm/automations.json` |
| Updates | Sparkle feed `…/releases/latest/download/appcast.xml`, daily check |
