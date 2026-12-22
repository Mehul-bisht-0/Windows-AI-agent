# 04 — Terminal engine: Ghostty integration

cmux doesn't implement a terminal emulator. It embeds **libghostty**, built from the `ghostty` submodule (fork `manaflow-ai/ghostty`, changes documented in `docs/ghostty-fork.md`), as `GhosttyKit.xcframework`.

## Build and link

| Piece | Location |
|---|---|
| C API | `ghostty.h` → `#include "ghostty/include/ghostty.h"` |
| Swift bridge | `cmux-Bridging-Header.h` → `@import GhosttyKit;` |
| xcframework | `zig build -Demit-xcframework=true -Doptimize=ReleaseFast` in `ghostty/`; normally a checksum-pinned prebuilt is downloaded (`scripts/download-prebuilt-ghosttykit.sh`) |
| SwiftPM wrapper | `Packages/Shared/CmuxGhosttyKit` (so macOS and iOS share it) |
| Rust users | `cmux-tui/crates/ghostty-vt-sys` builds only **libghostty-vt** (the VT parser, without the renderer) |
| Resources | `Resources/ghostty/` (themes, shaders), `Resources/terminfo-overlay/`, `Resources/shell-integration/` |
| Guide | `skills/cmux-ghostty/SKILL.md` |

## Key Swift types (`Sources/GhosttyTerminalView.swift`)

| Type | Line | Role |
|---|---|---|
| `class GhosttyApp` | 231 | Singleton that owns `ghostty_app_t` and config; `action_cb` dispatcher |
| `class GhosttyNSView: NSView` | 3840 | The terminal view: keyboard, IME, mouse, drag-drop |
| `GhosttySurfaceScrollView` | ~10744 | Scroll host; draws the **notification ring** layer |
| `struct GhosttyTerminalView: NSViewRepresentable` | 15070 | SwiftUI wrapper |
| `TerminalSurface` | `Packages/macOS/CmuxTerminal/.../Surface/TerminalSurface.swift` | Owns `ghostty_surface_t`; `createNativeRuntimeSurface` calls `ghostty_surface_config_new()` + `ghostty_surface_new(app, &cfg)` |

## Startup and config load

`ghostty_config_new()` → load config → `ghostty_app_new()` with `wakeup_cb` / `action_cb`. If that fails, it retries with a fallback config.

`GhosttyApp.loadDefaultConfigFilesWithLegacyFallback` loads, in order:
1. The optional cmux default theme.
2. `ghostty_config_load_default_files`, which covers **`~/.config/ghostty/config`**. This is why cmux "reads your Ghostty config".
3. The legacy `~/Library/Application Support/com.mitchellh.ghostty/config`.
4. cmux's own app-support Ghostty config.
5. Recursive includes, then a theme override.
6. **Forced overrides**: `macos-background-from-layer = true`, `macos-titlebar-proxy-icon = hidden`, `shell-integration = none` (cmux injects its own), cmux keybinds.
7. `ghostty_config_finalize`.

## Flow A — a keystroke reaching the shell

```mermaid
sequenceDiagram
  participant K as macOS keyboard
  participant AD as AppDelegate local NSEvent monitor
  participant V as GhosttyNSView
  participant G as libghostty (ghostty_surface_key)
  participant P as PTY → shell / agent
  K->>AD: NSEvent keyDown
  AD->>AD: matches a cmux shortcut? (KeyboardShortcutSettings) → handle & swallow
  AD->>V: otherwise deliver: performKeyEquivalent → keyDown(with:) (~line 7382)
  V->>V: surface ready? copy mode? Ctrl fast-path, option-as-alt,<br/>interpretKeyEvents (IME / dead keys → insertText), syncPreedit
  V->>V: build ghostty_input_key_s (action, keycode, mods, text)
  V->>G: sendGhosttyKey() → ghostty_surface_key(surface, keyEvent) (line 7911)
  G->>P: encoded bytes written to PTY
  P-->>G: output bytes
  G-->>V: GPU (Metal) render; wakeup_cb / action_cb for side effects
```

## Flow B — an agent notification lights the blue ring

```mermaid
sequenceDiagram
  participant Ag as Agent / script in terminal
  participant G as libghostty
  participant GA as GhosttyApp action_cb (~line 3573)
  participant I as GhosttyDesktopNotificationIngress
  participant S as TerminalNotificationStore
  participant UI as Pane ring + sidebar badge + macOS banner
  Ag->>G: prints OSC 9 / 777 / 99 escape sequence
  G->>GA: GHOSTTY_ACTION_DESKTOP_NOTIFICATION (title, body, surface)
  GA->>I: submit(GhosttyDesktopNotificationRequest) (bounded AsyncStream)
  I->>S: addDesktopNotificationResolvingHooks → addNotification (line 1156)
  S->>S: mute/cooldown/policy (cmux.json hooks) → recordNotification (unread index, feed history)
  S->>UI: UNUserNotificationCenter banner, sound, phone push
  UI->>UI: WorkspaceContentView: hasVisibleNotificationIndicator → TerminalPanelView<br/>showsUnreadNotificationRing → GhosttySurfaceScrollView.notificationRingLayer (accent blue)
  UI->>UI: Sidebar TabItemView unread badge; ⌘⇧U jumps to latest unread
```

Notes:
- OSC 9 and 777 are parsed by upstream Ghostty. **OSC 99 (kitty)** is a cmux fork addition.
- `cmux notify` (CLI) and agent hooks arrive through the socket (`notification.create*` / `agent.hook.enqueue`) and reach the **same store**.
- Other `action_cb` cases: `SET_TITLE` (tab title), `PWD` (OSC 7, which feeds the sidebar cwd), `RING_BELL`, `COLOR_CHANGE`, `RELOAD_CONFIG`.

## Shell integration (cmux's own, since Ghostty's is disabled)

`Resources/shell-integration/` provides `cmux-zsh-integration.zsh`, `cmux-bash-*.bash`, `fish/config.fish` and `nushell/*.nu`. They are injected automatically into cmux terminals. Each shell reports `report_pwd`, `report_git_branch`, `report_pr`, `report_tty`, `report_shell_state` and `ports_kick` to `$CMUX_SOCKET_PATH`, using `_via_relay` variants over SSH. These reports drive the sidebar.
