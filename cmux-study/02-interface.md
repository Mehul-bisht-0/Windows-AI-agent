# 02 — Interfaces (human + programmatic)

cmux has six ways in:

| # | Interface | Who uses it | Where it lives |
|---|---|---|---|
| 1 | **GUI** (windows, sidebar, panes, palette, shortcuts) | humans | `Sources/`, `Packages/macOS/*UI` |
| 2 | **`cmux` CLI** | humans, scripts, agents | `CLI/` |
| 3 | **Control socket** (Unix socket, v1 text / v2 JSON) | CLI, hooks, plugins, sidecars, tests | `Packages/macOS/CmuxControlSocket`, `Sources/TerminalController*.swift` |
| 4 | **Agent hooks / wrappers** | Claude Code, Codex, OpenCode, Gemini… | `Resources/bin/*-wrapper`, `CLI/CMUXCLI+AgentHook*` |
| 5 | **Config & extensions** (`cmux.json`, sidebars, packs) | power users | `~/.config/cmux/cmux.json`, `Examples/` |
| 6 | **AppleScript & URL deeplinks** | macOS automation | `Resources/cmux.sdef`, `cmux://…` |

---

## 1. GUI concepts

```
Window
└── Workspace         (one row in the vertical sidebar = a "tab"; shows branch, PR, cwd, ports, last notification)
    └── Pane          (split tree, horizontal/vertical, via vendor/bonsplit)
        └── Surface   (a tab inside a pane): terminal | browser | markdown | diff | agent-chat …
```

Plus: notification panel (⌘I), Feed (agent approval cards), command palette (⌘⇧P), right sidebar/dock, canvas layout, Chief, workspace groups.

### Most important shortcuts

| Action | Key | Action | Key |
|---|---|---|---|
| Command palette | ⌘⇧P | Go to workspace | ⌘P |
| New workspace | ⌘N | New surface (tab) | ⌘T |
| Split right / down | ⌘D / ⌘⇧D | Split browser right | ⌥⌘D |
| Focus pane | ⌥⌘ + arrows | Zoom pane | ⌘⇧↩ |
| Workspace 1–9 | ⌘1…9 | Surface 1–9 | ⌃1…9 |
| Toggle sidebar | ⌘B | Notifications | ⌘I |
| **Jump to latest unread** | ⌘⇧U | Jump to last prompt | ⌘⇧B |
| Open browser / address bar | ⌘⇧L / ⌘L | Reload config | ⌘⇧, |
| Close tab / workspace | ⌘W / ⌘⇧W | New cloud workspace | ⌘Y |

Shortcut registry: `Sources/KeyboardShortcutSettings.swift`; action IDs: `Packages/macOS/CmuxSettings/…/ShortcutAction.swift`; docs data: `web/data/cmux-shortcuts.ts`; overrides via `shortcuts.bindings.<actionId>` in cmux.json (chords like `["ctrl+b","c"]`).
Palette: `Packages/macOS/CmuxCommandPalette` + `Sources/CommandPalette/CommandPaletteOverlay.swift`; commands contributed by `ContentView.commandPaletteCommandContributions()` (~215 `palette.*` ids) and `cmux.json` actions with `palette: true`. Fuzzy matching via Rust `Native/CommandPaletteNucleoFFI`.

---

## 2. The `cmux` CLI

- Root: `CLI/Commands/CmuxCommand.swift` (Swift ArgumentParser) — mostly a **facade** for help/completion; real parsing is still in the legacy `CLI/cmux.swift` (46k lines, `struct CMUXCLI`, `class SocketClient`), split across ~250 `CLI/CMUXCLI+*.swift` extensions. Migration contract: `docs/cli-contract.md`. Full generated tree: `docs/cli-command-tree.txt`.
- Global options: `--json`, `--id-format refs|uuids|both` (default refs), hidden `--socket`, `--password`, `--window`.

| Family | Examples |
|---|---|
| Meta | `version`, `capabilities`, `ping`, `docs`, `settings`, `shortcuts`, `reload-config`, `themes`, `feedback` |
| Window | `list-windows`, `new-window`, `focus-window`, `window displays` |
| Workspace | `new-workspace`, `list-workspaces`, `select-workspace`, `workspace create/env/status`, `workspace-group …` |
| Surface / pane | `new-split`, `new-pane`, `new-surface`, `focus-pane`, `list-panes`, `move-surface`, `surface size-policy` |
| Terminal I/O | `send`, `send-key`, `paste`, `read-screen --scrollback`, `capture-pane`, `pipe-pane` |
| tmux compat | `capture-pane`, `resize-pane`, `swap-pane`, `join-pane`, `send-keys`, `wait-for`, `popup`, `ssh-tmux`, `local-zellij` |
| Browser (~60 verbs) | `browser open/goto/snapshot/click/fill/type/press/eval/find/cookies/storage/console/network/devtools/import` |
| Notifications & sidebar | `notify --title --body`, `list-notifications`, `jump-to-unread`, `set-status`, `set-progress`, `log`, `feed` |
| Agents | `hooks setup [agent]`, `claude-teams`, `codex-teams`, `agent hibernate|wake`, `chief …`, `coderouter`/`cr` |
| Sessions | `sessions`, `restore`, `fork`, `recover`, `vault …` |
| Remote | `ssh`, `mosh`, `ssh-session-list|attach|cleanup`, `remotes add|list` |
| Cloud | `vm ls|new|open|shell|exec|ssh|snapshot|fork|pause|resume|rm|ports`, `vpn up|down` |
| Auth | `auth login|logout|status|team …`, `billing checkout` |
| System | `open <path>`, `diff`, `markdown`, `tree`, `top`, `shot`, `record`, `rpc <method> '<json>'`, `simulator`, `automation …` |
| Completion | `completion bash|zsh|fish` |

### How the CLI finds the app (`CLI/CLISocketPathResolver.swift`)

1. Explicit: `--socket` or `CMUX_SOCKET_PATH` (deprecated `CMUX_SOCKET`) — used as-is.
2. Implicit: try in order, first one that accepts `connect()` wins:
   variant default (stable `~/.local/state/cmux/cmux.sock`; dev/nightly/rc use `/tmp/cmux-{debug,nightly,rc,staging}.sock`) → stable socket → "last socket path" marker files → legacy `/tmp/cmux.sock`, `/tmp/cmux-<uid>.sock`.
   (Uses `~/.local/state` rather than Application Support to avoid macOS Sequoia's "access data from other apps" prompt.)
3. Inside cmux terminals, env vars give context: `CMUX_WORKSPACE_ID`, `CMUX_SURFACE_ID`, `CMUX_TAB_ID`, `CMUX_SOCKET_CAPABILITY`.

---

## 3. Control socket protocol

**v2 (JSON, one object per line)** — `CLI/SocketClient+V2.swift`:
```json
→ {"id":"<uuid>","method":"surface.send_text","params":{"surface_id":"surface:2","text":"ls\n"}}
← {"id":"<uuid>","ok":true,"result":{…}}
← {"id":"<uuid>","ok":false,"error":{"code":"overloaded","message":"…","data":{"retry_after_ms":200}}}
```
**v1 (text line)**: `set_status <key> <value> --icon=… --color=… --tab=<ws>` → `OK` / `ERROR: …` (mainly sidebar telemetry from shell integration).

**IDs:** stable refs `window:N`, `workspace:N`, `pane:N`, `surface:N` (`Wire/ControlHandleRegistry.swift`) or UUIDs; canonical param names `workspace_id`, `surface_id`, `pane_id`… (camelCase aliases rejected).

**Server package** `Packages/macOS/CmuxControlSocket/`:

| Folder | Contents |
|---|---|
| `Server/` | `SocketControlServer` (listener), `ControlClientWorkerPool`, `ControlClientRateLimiter`, overload responder |
| `Transport/` | bind/IO/peer, socket permissions, `SocketClientAuthorization`, capability secret (Keychain) |
| `Wire/` | `ControlRequestParser`, `ControlResponseEncoder`, `ControlCommandExecutionPolicy`, `ControlHandleRegistry`, `SocketCommandLine` |
| `Coordinator/` | `ControlCommandCoordinator` + per-domain handlers (Browser, Workspace, Surface, Pane, Notification, Feed, Sidebar, MobileHost, Simulator, Canvas…) |

App-side dispatcher still in `Sources/TerminalController.swift` (17k lines + ~137 extensions).

**Threading:** each method is classified `.mainActor` or `.socketWorker`. High-frequency telemetry (`set_status`, `report_pwd`, `notify`, `send`, `read_screen`, `vm.*`, `agent.hook.enqueue`…) runs off-main. Main-actor work has a 10 s deadline; overload replies `overloaded` with reasons (`pool_saturated`, `pending_expired`…).

**Access modes** (Settings / cmux.json): `off`, `cmuxOnly` (default-ish: caller must descend from cmux's process tree or present the capability token), `automation`, `password`, `allowAll` (unsafe). `cmux socket-status` shows the mode.

**Policy rules** (`skills/cmux-socket-policy/SKILL.md`): commands never steal focus unless they are explicit focus commands; never `DispatchQueue.main.sync`; remote relay is default-deny (`RemoteRelayCommandPolicy`).

### Method namespaces

| Namespace | Examples |
|---|---|
| `system.*` | ping, capabilities, identify, tree, top |
| `window.*` | list, focus, create, screenshot, record.* |
| `workspace.*` (~66) | list, create, select, rename, reorder, env, status.*, group.*, todo.*, remote.configure, ssh.open |
| `surface.*` (~38) | split, create, focus, send_text, send_key, read_text, wait_text_change, respawn, resume.*, report_pwd/git_branch |
| `pane.*` | list, focus, resize, swap, break, join |
| `terminal.*` | create, input, paste_image, viewport, scroll, size_policy.set |
| `browser.*` (~100) | navigate, snapshot, click, fill, eval, wait, `find.role/text/label/testid`, frame/dialog/download/cookies/storage, tab.*, repl.eval |
| `notification.*`, `feed.*` | create, list, jump_to_unread; feed.push, permission.reply, question.reply |
| `agent.*` | hook.enqueue/barrier, hibernate, wake, message.send/poll |
| `mobile.*` (~38) | attach_ticket.create, chat.send, chat.interrupt, browser.stream.*, events.subscribe |
| Other | `session.*`, `layout.*`, `canvas.*`, `vm.*` (~70), `auth.*`, `coderouter.*`, `chief.*`, `automation.*`, `vault.*`, `events.stream`, `markdown.open`, `simulator.*`, `debug.*` |

`events.stream` keeps the connection open and emits NDJSON events with `seq`/`boot_id` (also mirrored to `~/.cmuxterm/events.jsonl`; see `docs/events.md`).

### `schemas/` (not the local socket)

| Schema | Defines |
|---|---|
| `schemas/control-plane/*.schema.json` | Account control-plane WebSocket (`/v1/control/socket`, `workers/presence`) used for Iroh connectivity: `hello`, `directory`, `relay_passes`, `publish_hint`… |
| `schemas/deeplinks/agent-link.json` | `cmux://agent/<harness>/<session>?host=&message=` + web fallback |
| `schemas/terminal-sizing/fixtures.json` | Conformance corpus for shared terminal sizing when Mac + phone attach to the same terminal |

---

## 4. Agent hooks (summary — details in [05](05-agent-integration.md))

Agents report lifecycle events (start, stop, needs-input, permission request) by calling the `cmux` CLI from their hook config → socket `agent.hook.enqueue` → sidebar status, blue ring, notification, Feed card.

## 5. Configuration & extensions

- **`cmux.json`**: global `~/.config/cmux/cmux.json` or per-project `.cmux/cmux.json`. Schema `web/data/cmux.schema.json`. Keys: `actions`, `commands`, `ui`, `packs`, `shortcuts`, `terminal`, `sidebar`, `notifications`, `automation`, `agents`, `browser`, `customSidebars`, `extensions`, `workspaceGroups`, …
  - `actions` (types: builtin, command, agent, workspaceCommand, workspace, setting, text) appear in the palette, shortcuts, tab-bar buttons.
  - `commands[]` define whole workspaces with split layouts:
    ```json
    { "commands": [{ "name": "Dev", "workspace": { "layout": { "direction": "horizontal",
        "children": [ { "pane": { "surfaces": [{ "type": "terminal", "command": "bun dev" }] } },
                      { "pane": { "surfaces": [{ "type": "browser", "url": "http://localhost:3000" }] } } ] } } }] }
    ```
    *(shape matches `skills/cmux-customization/references/examples.md`; nested `{direction, split, children}` nodes allowed; workspace also takes `cwd`, `color`, `env`, `setup`)*
- Ghostty config `~/.config/ghostty/config` for themes/fonts/colors.
- **Custom sidebars**: interpreted `.swift`/`.js` in `~/.config/cmux/sidebars/` (`Examples/CustomSidebars/`, hot reload) or compiled ExtensionKit appex (`Examples/SampleSidebarExtensionApp/`, `Packages/macOS/CmuxExtensionKit`, `CmuxSidebarProviderKit`).
- **Packs** (`Examples/cmux-pack-template/cmux.pack.json`), **automations** (`~/.cmuxterm/automations.json`), **dock** (`.cmux/dock.json`).
- **Agent skills** (`skills/`): 25 skills teaching agents to use cmux (`cmux`, `cmux-browser`, `cmux-workspace`, `cmux-markdown`, `cmux-cloud-vm`, `cmux-customization`…) and to develop it (`cmux-architecture`, `cmux-testing`, `cmux-socket-policy`…).

## 6. AppleScript & URLs

- `Resources/cmux.sdef` "cmux Suite": classes window, tab (= workspace), terminal; commands new window/tab, split, focus, close, input text, perform action.
- URL schemes: `cmux://ssh?host=&user=`, `cmux://workspace/<ws>/surface/<id>`, `cmux://agent/<harness>/<session>`, `cmux://search?q=`, `cmux://apps/install?repo=`; also handles `ssh://` and `http(s)://`. Entry: `AppDelegate.application(_:open:)` → `handleCmuxExternalURLs` (`AppDelegate+CmuxSSHURL.swift`).
