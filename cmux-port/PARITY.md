# PARITY — every cmux capability → Windows status

The scoreboard. A sprint is not done until its rows are updated here.
Source of truth for the capability list: [`cmux-study/00-overview.md`](../cmux-study/00-overview.md)
(headline features), [`02-interface.md`](../cmux-study/02-interface.md) (all six interfaces, every CLI
family, every socket namespace), [`05`](../cmux-study/05-agent-integration.md) and
[`06`](../cmux-study/06-remote-and-ssh.md).

| Status | Meaning |
|---|---|
| `todo` | Not started |
| `wip` | In progress this sprint |
| `done` | Implemented, exit check green, evidence linked |
| `substituted` | Different technology, same user-visible capability — **reason required** |
| `non-goal` | Deliberately not shipped — **reason required** |
| `unknown` | ⚠️ Must not survive sprint 15 |

**Rule:** `substituted` and `non-goal` rows require a written reason in the Notes column. An empty
reason is treated as `unknown`.

---

## 1. Headline features

| Capability | cmux reference | Windows approach | Sprint | Status | Notes |
|---|---|---|---|---|---|
| GPU-accelerated terminal | `Sources/GhosttyTerminalView.swift`, libghostty | `ghostty-vt` 1.1.0 (DLL) + Direct2D→atlas renderer ([ADR 0002](DECISIONS/0002-vt-engine-pty-and-renderer.md)) | 1 | `wip` | VT, ConPTY and the composed pane are green; glyph rasterisation outstanding |
| Terminal: child process → grid | `TerminalSurface.swift` | `cmux-pane` (ConPTY + engine + tee) | 1 | `done` | Verified end-to-end past ConPTY's DSR-CPR handshake |
| Terminal: input → child | `GhosttyNSView.keyDown` | `Pane::send_input` | 1 | `wip` | Byte round-trip works; key encoding and IME/TSF outstanding |
| Terminal: reflow on resize | `Terminal::resize` | `Pane::resize` (engine then ConPTY, `RESIZE_QUIRK` set) | 1 | `done` | |
| Vertical workspace tabs (sidebar) | `Sources/Sidebar/`, `ContentView.swift` | — | 4 | `todo` | Deferred to S4, whose subject is sidebar telemetry — building the chrome before its content would duplicate work |
| Horizontal surface tabs | `Sources/Surfaces/` | `cmux-layout::Pane` | 2,8 | `wip` | Model carries `panelIds` + selection and round-trips them; `moveTab` works. Chrome deferred to S8 — nothing creates a second surface per pane yet |
| Split panes (h/v), zoom, focus nav | `vendor/bonsplit`, `CmuxPanes` | `cmux-layout` ([ADR 0003](DECISIONS/0003-split-tree.md)) | 2 | `done` | Binary tree in the persisted shape; focus by edge-overlap and by click; zoom; divider drag with resize cursor |
| Notification rings | `GhosttySurfaceScrollView` ring layer | Own renderer overlay | 5 | `partial` | Unread index, per-surface ring state and jump-to-unread cycling all done and driven over the socket; the renderer overlay itself lands with S8's chrome |
| In-app browser + automation | `CmuxBrowser`, `BrowserPanel.swift` | ADR S7 | 7 | `todo` | |
| SSH workspaces | `CmuxRemoteSession`, `daemon/remote` | ADR S9 | 9 | `todo` | Remote daemon unchanged |
| Claude Code Teams | `cmux claude-teams`, tmux shim | Shim as `.cmd`/`.exe` on PATH | 6 | `todo` | |
| CLI + control socket | `CLI/`, `CmuxControlSocket` | Named pipes + job membership ([ADR 0005](DECISIONS/0005-control-socket-transport.md)) | 3 | `done` | Exit check 26/26. 25 of 499 advertised methods implemented; `system.capabilities` advertises **only** those, so an agent can tell "not here yet" from "wrong arguments". The rest arrive with their own sprints |
| Custom commands (`cmux.json`) | `Sources/CmuxConfig*.swift` | — | 8 | `todo` | |
| Ghostty config compatibility | `~/.config/ghostty/config` | Same path under `%USERPROFILE%` | 8 | `todo` | |
| Cloud VMs | `Sources/Cloud/`, `CmuxCloud` | ADR S10 | 10 | `todo` | |
| iOS companion pairing | `Sources/Mobile/`, Iroh/IRX | ADR S11 | 11 | `todo` | Windows is the *host*; the phone app is unmodified |
| Agent hibernation | `AgentHibernationController*` | **Nested Job Object**, signal best-effort ([ADR 0007](DECISIONS/0007-agent-process-lifecycle.md)) | 6 | 🟨 | Eligibility policy and teardown ladder done (48 tests). ⚠️ See the parity gap below — there is **no SIGTERM analogue**, and `CREATE_NEW_PROCESS_GROUP` is rejected because it disables the user's own Ctrl+C |
| Rust TUI (`cmux-tui`) | `cmux-tui/` | Separate product | — | `non-goal` | Not part of the desktop app. Its *crates* are reused — see [`TECH-MAP.md`](TECH-MAP.md) §1 |

## 2. Interface 1 — GUI

| Capability | cmux reference | Sprint | Status | Notes |
|---|---|---|---|---|
| Window chrome, multi-window | `App/MainWindowController`, `CmuxWindowing` | 2 | `todo` | |
| Workspace create/select/rename/reorder/groups | `TabManager.swift`, `CmuxWorkspaces` | 2 | `wip` | One workspace with a live split tree; multiple workspaces + sidebar outstanding |
| Surface types: terminal, browser, markdown, diff, file preview, agent-chat, project, notifications, Chief | `Sources/Panels/` (250 files) | 2,7,8,12 | `todo` | |
| Keyboard shortcut registry + chords | `KeyboardShortcutSettings.swift`, `ShortcutAction.swift` | 0,2 | `wip` | `cmux-keymap` resolves all 23 port-induced collisions under one rule: **bare `Ctrl+<key>` belongs to the shell**. Splits use Windows Terminal's `Alt+Shift+…`. Full 142-binding registry outstanding |
| Command palette (~215 `palette.*`) | `CmuxCommandPalette`, nucleo FFI | 8 | `todo` | Fuzzy matcher reused as-is |
| Notification panel | `TerminalNotificationStore*` | 5 | `partial` | The store is done (`cmux-notify`, 2,000-entry bound, mute, machine-payload filter); `notification.list` is its read path. The panel *surface* is S8 chrome |
| Feed (approval cards) | `Sources/Feed/FeedCoordinator` | 5,6 | `partial` | Store, item model, bounded ingress lane, workstream identity and all 7 `feed.*` methods done in S5 (`cmux-feed`, 75 tests). The card *chrome* is S8; **releasing a blocked agent** needs S6's hook wrappers and is reported as `agent_released: false` |
| Right sidebar / Dock | `DockSplitStore*`, `.cmux/dock.json` | 8 | `todo` | |
| Canvas layout mode | `Sources/Canvas/`, `CmuxCanvas` | 12 | `todo` | |
| Find overlay, window hints | `Sources/Find/`, `WindowHints/` | 8 | `todo` | |
| Menu bar extra | `Sources/App/` | 2 | `substituted` | Windows has no menu bar extra → **system tray icon** with the same actions |
| Settings window | `CmuxSettingsUI` | 8 | `todo` | |

## 3. Interface 2 — the `cmux` CLI

One row per family from [`02-interface.md`](../cmux-study/02-interface.md) §2. Verb spellings are frozen.

| Family | Examples | Sprint | Status |
|---|---|---|---|
| Meta | `version`, `capabilities`, `ping`, `docs`, `settings`, `shortcuts`, `reload-config`, `themes`, `feedback` | 3 | `todo` |
| Window | `list-windows`, `new-window`, `focus-window`, `window displays` | 3 | `todo` |
| Workspace | `new-workspace`, `list-workspaces`, `select-workspace`, `workspace create/env/status`, `workspace-group` | 3 | `todo` |
| Surface / pane | `new-split`, `new-pane`, `new-surface`, `focus-pane`, `list-panes`, `move-surface`, `surface size-policy` | 3 | `todo` |
| Terminal I/O | `send`, `send-key`, `paste`, `read-screen --scrollback`, `capture-pane`, `pipe-pane` | 3 | `todo` |
| tmux compat | `capture-pane`, `resize-pane`, `swap-pane`, `join-pane`, `send-keys`, `wait-for`, `popup`, `ssh-tmux`, `local-zellij` | 3 | `todo` |
| Browser (~60 verbs) | `open/goto/snapshot/click/fill/type/press/eval/find/cookies/storage/console/network/devtools/import` | 7 | `todo` |
| Notifications & sidebar | `notify`, `list-notifications`, `jump-to-unread`, `set-status`, `set-progress`, `log`, `feed` | 4,5 | `partial` | All but `feed` done. `cmux notify`/`notifications`/`clear-notifications`/`jump-to-unread` ship in `cmux-cli`; the 6 `notificationV1Commands` share the same store |
| Agents | `hooks setup`, `claude-teams`, `codex-teams`, `agent hibernate|wake`, `chief`, `coderouter`/`cr` | 6,12 | `todo` |
| Sessions | `sessions`, `restore`, `fork`, `recover`, `vault` | 6,12 | `todo` |
| Remote | `ssh`, `mosh`, `ssh-session-list|attach|cleanup`, `remotes add|list` | 9 | `todo` |
| Cloud | `vm ls|new|open|shell|exec|ssh|snapshot|fork|pause|resume|rm|ports`, `vpn up|down` | 10 | `todo` |
| Auth | `auth login|logout|status|team`, `billing checkout` | 10 | `todo` |
| System | `open`, `diff`, `markdown`, `tree`, `top`, `shot`, `record`, `rpc`, `simulator`, `automation` | 3,12,13 | `todo` |
| Completion | `completion bash|zsh|fish` | 3 | `substituted` | Add **PowerShell** (`Register-ArgumentCompleter`); keep bash/zsh/fish for Git Bash/WSL |

## 4. Interface 3 — control socket namespaces

| Namespace | ~Count | Sprint | Status | Notes |
|---|---|---|---|---|
| `system.*` | 6 | 3 | `done` | ping, capabilities, identify, tree. `top`/`memory` need process telemetry (S4) |
| `window.*` | 13 | 3 | 🟨 | list/current/focus done; screenshot and record need the renderer (S12) |
| `workspace.*` | **66** | 3,9 | 🟨 | list/current/create/select/rename done; `remote.configure` and `ssh.open` are S9 |
| `surface.*` | **38** | 3 | 🟨 | list/current/split/focus/focus_direction/report_pwd/close done. Text I/O (`send_text`, `read_text`, `read_selection`) needs sprint 1's PTY bound to a surface |
| `pane.*` | 9 | 3 | `done` | list/focus/resize/zoom/swap/close, all over sprint 2's split tree |
| `terminal.*` | **14** | 1,3 | `todo` | incl. `paste_image`, `size_policy.set`. ⚠️ This namespace was **absent** from the first extraction — `SPRINTS.md` §3 names it as required, and nothing would have caught that |
| `browser.*` | **104** | 7 | `todo` | |
| `notification.*`, `feed.*` | — | 5 | `done` | **All 15 `notification.*` and all 7 `feed.*` implemented.** Plus 2 Windows substitutions — `notification.ingest_osc` and `notification.mute` — because a headless `cmux-controld` owns no panes and no menu, where macOS handles both in-process |
| `agent.*` | — | 6 | `todo` | incl. synchronous `hook.barrier`. The bounded admission policy it needs is done in `cmux_feed::lane` |
| `mobile.*` | **85** | 11 | `todo` | The study docs say ~38; the source dispatches 85 |
| `session.*`, `layout.*` | — | 2,6 | `todo` | |
| `canvas.*` | — | 12 | `todo` | |
| `vm.*` | ~70 | 10 | `todo` | |
| `auth.*`, `coderouter.*`, `chief.*`, `vault.*` | — | 10,12 | `todo` | |
| `automation.*` | — | 13 | `todo` | |
| `markdown.open` | — | 8 | `todo` | Markdown surface; `cmux markdown` CLI verb |
| `simulator.*` | — | 13 | `substituted` | See §9 |
| `debug.*` | — | 15 | `todo` | Test probes |
| `events.stream` | — | 3 | `todo` | NDJSON with `seq`/`boot_id`, mirrored to `~/.cmuxterm/events.jsonl` |

Cross-cutting socket requirements:

| Requirement | Sprint | Status | Notes |
|---|---|---|---|
| v2 JSON-line framing, `{id, method, params}` → `{id, ok, result/error}` | 3 | `done` | `cmux-control-wire`; `method` key emitted **first** so the 4 KiB routing prefix always contains it |
| v1 text protocol (`set_status` etc.) | 4 | `done` | Tokenizer, option parser and framing in `cmux-control-v1`. See the Windows hazard below |
`/`
`/`	` are tokenizer escapes *and* common Windows directory initials (`
epo`, `
ew`, `	emp`), so an unquoted path is silently corrupted. Writers must use `quote_argument` |
| Ref IDs `window:N`/`workspace:N`/`pane:N`/`surface:N` + UUID mode | 3 | `done` | Ordinals never reused; `tab:N` aliases `surface:N`; `--id-format refs\|uuids\|both` filters client-side so `rpc` always sees both |
| snake_case params enforced, camelCase rejected | 3 | `done` | Narrower than it sounds: **only the 7 routing selectors** are rejected, because a silently-ignored selector retargets the call at the focused surface |
| `.mainActor` vs `.socketWorker` classification | 3 | `done` | All 646 pinned against `contracts/socket-methods.tsv`; 360/286, 27 callable |
| 10 s main-thread deadline, `overloaded` error with reasons | 3 | `done` | All 5 reasons; **a refusal is a reply** — upstream #13369 showed a bare close reads as a crash. Dual-protocol: v1 gets `ERROR: …`, v2 gets JSON echoing its `id` |
| Access modes `off`/`cmuxOnly`/`automation`/`password`/`allowAll` | 3 | `substituted` | ⚠️ **See the parity gap below.** Modes and admission logic ported in `cmux-control-auth`; `cmuxOnly`'s *strength* cannot be |
| Capability token in OS secret store | 3,10 | 🟨 | Envelope + admission done and tested; **Credential Manager storage deferred to S10**, which owns secret storage. Until then only the Job-Object descent path admits callers |
| Commands never steal focus unless they are focus commands | 3 | `todo` | `skills/cmux-socket-policy` |
| Per-connection polling backpressure (token bucket) | 3 | `done` | Burst 9 / 100 ms, polling names only; mutations never limited. v1 and v2 spellings share one bucket |
| 4 KiB routing prefix; unroutable lines closed without reply | 3 | `done` | The one case that gets no reply, by design — which is why `method` is emitted first |

> ### ⚠️ Parity gap — there is no graceful-stop channel for an agent on Windows
>
> macOS hibernates an agent with `SIGTERM` to its process group — a channel **distinct** from the
> user's own Ctrl+C, which is what makes it safe to send unilaterally. Windows has no third channel:
> `CTRL_C_EVENT` *is* the user's interrupt and cannot be scoped to a group, and `CTRL_BREAK_EVENT` can
> only be scoped if the child was spawned with `CREATE_NEW_PROCESS_GROUP` — which Microsoft documents
> as making an implicit `SetConsoleCtrlHandler(NULL,TRUE)`, **disabling the user's Ctrl+C** in that
> pane. In a terminal emulator that is not a trade worth making.
>
> **What ships:** a best-effort `\x03` into the PTY, ~1 s of grace, then `TerminateJobObject` on a
> nested per-agent job. The *safety* mechanism is not the signal — it is the transcript guard's
> snapshot-then-arm-then-revalidate ordering, which is what protects the data on macOS too
> ("Protection must already be active when SIGTERM **or PTY closure** can trigger an interrupted-exit
> transcript rewrite"). Full reasoning: [ADR 0007](DECISIONS/0007-agent-process-lifecycle.md).
>
> One thing is **stronger** than macOS: holding the process `HANDLE` makes PID reuse impossible, so the
> entire reused-PID revalidation branch has no analogue to port.

> ### ⚠️ The v1 tokenizer mangles unescaped Windows paths
>
> `\n`, `\r` and `\t` are escapes inside a quoted v1 argument — and they are also the initials of
> extremely common Windows directory names: `\repo`, `\new`, `\node_modules`, `\temp`, `\test`,
> `\release`. So a naively quoted path is **silently corrupted**, not rejected — and only for *some*
> paths: `C:\src` and `C:\work` come through fine, which is what makes it easy to miss.
>
> Reproduced rather than fixed: the macOS server tokenises identically, so "improving" it here would
> make the two platforms disagree about the same bytes. The fix belongs at the **writer** —
> `cmux_control_v1::quote_argument`, which escapes the backslash first. Pinned by
> `an_unescaped_windows_path_is_mangled_and_that_is_faithful`.

> ### ⚠️ Parity gap — `cmuxOnly` is not a security boundary on Windows
>
> On macOS, `cmuxOnly` is a tier **above** same-user: it discards `peerHasSameUID` and demands proof
> that the caller descends from cmux's process tree. That tier does not exist on Windows.
> `PROC_THREAD_ATTRIBUTE_PARENT_PROCESS` is documented as inheriting "handles, the device map,
> processor affinity, priority, quotas, the process token, **and job object**", so one technique
> defeats a parent-PID walk and `IsProcessInJob` identically — and a same-user process can read
> another's environment block, so the capability token does not close it either.
>
> **What ships:** Job Object membership plus the capability token, as *accident prevention and
> defence in depth* — it keeps unrelated software from stumbling into cmux's socket. The Windows
> documentation must not describe it as more. Anyone needing a real boundary needs a separate user
> account. Full reasoning and the scored rubric: [ADR 0005](DECISIONS/0005-control-socket-transport.md).
>
> Job membership was still chosen over a PID walk, on **correctness**: Windows never reparents
> orphans, so a parent chain severs when an intermediate shell exits and would refuse a legitimate
> shell hook. "After a process is associated with a job, the association cannot be broken."

## 5. Interface 4 — agent hooks

| Capability | cmux reference | Sprint | Status | Notes |
|---|---|---|---|---|
| Claude Code wrapper + injected settings | `Resources/bin/cmux-claude-wrapper`, `CMUXCLI+ClaudeHookSettings.swift` | 6 | `todo` | |
| Claude event map (SessionStart…SessionEnd) | study [05](../cmux-study/05-agent-integration.md) §1 | 6 | `todo` | |
| Synchronous PermissionRequest (125 s) | `agent.hook.barrier` | 6 | `todo` | |
| `hooks setup` for the ~19 other agents | `Resources/bin/*-wrapper`, `opencode-plugin.js` | 6 | `todo` | Wrappers become `.cmd`/`.ps1`/`.exe` |
| Spool + ordered forwarder | `CMUXAgentLaunch AgentHookSpool`, `AgentHookDeliveryQueue` | 6 | `partial` | The **admission and ordering policy** is ported as a pure scheduler (`cmux_feed::lane`): the exact capacity classes (32 zero-wait / 24 ordinary / 32 synchronous / 4 active), per-key FIFO with cross-key concurrency, session-critical backpressure at 3 s, and the 8-selection priority-burst cap with backwards key-chain inheritance. The spool **file** and the forwarder loop are not written |
| Session state persistence | `~/.cmuxterm/<agent>-hook-sessions.json` | 6 | `done` | `cmux-agent/sessions.rs`. Staleness is judged **per surface**, not per workspace ([cmux#5908](https://github.com/manaflow-ai/cmux/issues/5908)); superseded records stay durable for retry without being live claimants; the index keys on `stable_surface_id` because runtime surface ids are re-minted on restore |
| Hibernation: routine + memory-pressure | `AgentHibernationPlanner`, `CmuxMemoryPressure` | 6 | `todo` | Darwin pressure API → Windows memory APIs |
| Transcript guard before kill | `AgentHibernationTranscriptGuard+*` | 6 | `todo` | ⚠️ Ordering is load-bearing |
| Auto-resume on retryable errors | `AgentAutoResumeCoordinator.swift` | 6 | `todo` | |
| Agent launch sanitiser / resume argv | `AgentLaunchSanitizer*`, `AgentResumeArgv` | 6 | `partial` | The scanning **engine** is ported exactly (`cmux-agent/sanitize.rs`) — widths, both bounded value heuristics, prompt/credential/session-selector dropping — with the conservative default policy wired. The ~2,000 lines of **per-agent policy data** are not transcribed, and `claude-teams`' post-boundary *recovery* scan is not ported (the port ends the scan instead, which is strictly more conservative) |
| `agent-chat` sidecar + adapters | `agent-chat/` (Bun) | 7 | `todo` | Reused as-is |
| Terminal-as-chat | `agent-chat/terminal/<surface-id>` | 7 | `todo` | |

## 6. Interface 5 — config & extensions

| Capability | cmux reference | Sprint | Status | Notes |
|---|---|---|---|---|
| `cmux.json` global + project, JSONC, hot reload | `CmuxConfig*.swift`, `web/data/cmux.schema.json` | 8 | `todo` | Schema frozen |
| `actions` (7 types) in palette/shortcuts/tab bar | study [02](../cmux-study/02-interface.md) §5 | 8 | `todo` | |
| `commands[]` workspace layouts | — | 8 | `todo` | |
| Ghostty config/themes/fonts | `Resources/ghostty/` | 8 | `todo` | Legacy macOS app-support path drops out |
| Custom sidebars (`.swift`/`.js`, hot reload) | `CmuxSwiftRender`, `Examples/CustomSidebars/` | 8 | `substituted` | Interpreted-Swift DSL has no Windows host → ADR S8 picks the replacement runtime; `.js` sidebars already exist upstream |
| Compiled sidebar extensions | `CmuxExtensionKit`, ExtensionKit appex | 8 | `substituted` | ExtensionKit is Apple-only → out-of-process plugin over the same dependency-free ABI |
| Packs | `Examples/cmux-pack-template/` | 8 | `todo` | |
| Automations | `~/.cmuxterm/automations.json` | 13 | `todo` | |
| Agent skills (25) | `skills/` | 15 | `todo` | Reused; macOS-specific text amended |
| Settings store + MDM | `UserDefaultsSettingsStore`, `JSONConfigStore` | 8 | `todo` | MDM → Group Policy / registry |
| Feature flags | `CmuxFeatureFlags` (PostHog) | 8 | `todo` | Cross-platform already |

## 7. Interface 6 — scripting & deeplinks

| Capability | cmux reference | Sprint | Status | Notes |
|---|---|---|---|---|
| AppleScript suite | `Resources/cmux.sdef` | 13 | `substituted` | **PowerShell module over the CLI** ([ADR 0004](DECISIONS/0004-automation-surfaces.md)). The sdef is a thin adapter over the socket, not the primary surface; PowerShell is Windows' equivalent adapter. Blocked on S3's socket |
| `cmux://` deeplinks | `schemas/deeplinks/agent-link.json`, `AppDelegate+CmuxSSHURL.swift` | 13 | `done` | `cmux-deeplink`: **16/16 native conformance vectors** from the schema's own oracle. Per-user `HKCU` registration |
| `ssh://` and `http(s)://` handling | same | 13 | `substituted` | `ssh://` is **opt-in**; `http(s)` **not offered**. Windows reassigns handlers silently with no user prompt, so claiming the default browser would be hostile |
| Autostart | launchd | 13 | `substituted` | **Task Scheduler** — pattern already in `cmux-tui/crates/chatmux-relay/src/autostart.rs` |

## 8. Sidebar telemetry

| Signal | macOS source | Windows source | Sprint | Status |
|---|---|---|---|---|
| cwd | OSC 7 / `report_pwd` | unchanged | 4 | `done` | Both paths live: OSC 7 is emitted and `report_pwd` reaches the sidebar. Verified in PowerShell and Git Bash |
| git branch + dirty | `CmuxGit` + FSEvents | **invoke `git.exe`** (30 s bound, `CREATE_NO_WINDOW`) + `ReadDirectoryChangesW` | 4 | `done` | ⚠️ TECH-MAP §9 said `CmuxGit` parses `.git` directly — it does not, it shells out. Watch set ported (`HEAD`, `index`, `refs`, `packed-refs`, `config`); gitlink `.git` files resolved; `*.lock` churn filtered |
| PR status | GitHub REST via `GH_TOKEN`/`gh` | unchanged | 4 | 🟨 | `report_pr`/`report_review`/`report_pr_action` land and compose in either order; nothing yet *fetches* from GitHub — that is the agent-hook side, sprint 6 |
| Listening ports | kernel socket tables, no `lsof` | `GetExtendedTcpTable`/`GetExtendedUdpTable` (`..._OWNER_PID_LISTENER`) | 4 | `done` | `cmux-ports`, verified against the live kernel table. Attribution walks the parent chain from the pane's shell PID — no TTY on Windows |
| status/progress/log | v1 socket from hooks | unchanged, but routed **through `cmux.exe`** | 4 | `done` | All 30 telemetry handlers; trace #5 green. ⚠️ The macOS integrations pipe to `nc -U`/`socat` — neither exists on Windows nor speaks named pipes, so the CLI is the only writer |
| Latest notification | `TerminalNotificationStore` | — | 5 | `done` |

## 9. Platform substitutions (consolidated)

Every row here needs a reason. Cross-check against [`TECH-MAP.md`](TECH-MAP.md) §16 at sprint 15.

| macOS capability | Windows disposition | Sprint | Status | Reason |
|---|---|---|---|---|
| Keychain | Credential Manager / DPAPI | 3,10 | `substituted` | Direct equivalent for per-user secret storage |
| UserNotifications | WinRT `ToastNotification` ([ADR 0008](DECISIONS/0008-notification-banner.md)) | 5 | `substituted` | ~~may require package identity~~ **struck**: neither candidate requires it. Seam built (`cmux-toast`); the AUMID shortcut is S14 installer work |
| Sparkle | WinSparkle or equivalent | 14 | `substituted` | **Same `appcast.xml` format** — feed generator likely carries over |
| NetworkExtension + WireGuardKit | userspace `cmux-wg` or WireGuard NT | 10 | `substituted` | No NetworkExtension on Windows; in-repo userspace stack avoids a driver install |
| Metal | D3D11/D3D12/wgpu | 1 | `substituted` | |
| Accessibility + Screen Recording permissions | UIA + Graphics.Capture, **cmux-imposed opt-in** | 12 | `substituted` | Windows grants these silently, so consent must be enforced in-app with a visible active indicator |
| codesign / notarize / staple | Authenticode + SmartScreen | 14 | `substituted` | Apple-only trust system |
| Homebrew cask / DMG | winget / Scoop / MSIX | 14 | `substituted` | |
| launchd | Task Scheduler | 13 | `substituted` | |
| Menu bar extra | System tray | 2 | `substituted` | |
| iOS Simulator pane | `simulator.*` returns `unsupported` | 13 | `non-goal` | ⚠️ **Revised** from "retarget to Android" ([ADR 0004](DECISIONS/0004-automation-surfaces.md)): Android is a different capability, not a substitution, and shipping it under the simulator name would mislead. The 29 `simulator.*` methods stay present and answer `unsupported`, so probes get a clear answer |
| APNs phone push | unchanged | 11 | `done-by-default` | The backend still pushes to *iOS* companions; the Windows host is only the peer |
| Darwin memory-pressure sampling | Windows memory APIs | 6 | `substituted` | Needed for memory-pressure hibernation |
| Xcode / xcodebuild / `verify-local.py` | ADR S0 toolchain + CI equivalent | 0,14 | `substituted` | |

## 10. Acceptance traces

The ten trace exercises from [`11-reading-order.md`](../cmux-study/11-reading-order.md) are the
end-to-end definition of done. Each must have a working Windows equivalent.

| # | Trace | Sprint | Status |
|---|---|---|---|
| 1 | `cmux notify --title Hi` → ring | 5 | `done` — real CLI, real named pipe, ring lights |
| 2 | `printf '\033]9;hello\a'` → same store | 5 | `done` — `cmux-osc-probe` spawns a real child in a real ConPTY; the parse, the store and the ring are all asserted. The **banner** is asserted through the recorder, not the screen: rendering one needs an interactive desktop session ([ADR 0008](DECISIONS/0008-notification-banner.md)) |
| 3 | Split-right shortcut | 2 | `done` | ⚠️ Windows chord is **`Alt+Shift+=`**, not `Ctrl+D` — that is EOF. See `cmux-keymap` |
| 4 | `cmux new-split right` → same endpoint as #3 | 3 | `todo` |
| 5 | `cd` updates the sidebar | 4 | `todo` |
| 6 | Claude asks permission → Feed → Allow → reply | 6 | `wip` — the Feed half is done and asserted in S5's exit check: a card lands, raises a notification, converges on retries, and a second reply cannot re-grant permission. Remaining: a real `claude` hook producing the card, and the reply **releasing** the blocked agent |
| 7 | `cmux browser snapshot` then `click @e3` | 7 | `todo` |
| 8 | `cmux ssh me@box` | 9 | `todo` |
| 9 | Phone sends a chat message | 11 | `todo` |
| 10 | `cmux vm new` | 10 | `todo` |

## 11. Test suites

| Suite | cmux reference | Windows plan | Sprint | Status |
|---|---|---|---|---|
| Socket API v2 (Python, 146 files) | `tests_v2/` | **Replace the I/O primitive** (`win_transport.py`); every domain method unchanged | 3 | 🟨 | The primitive and a 26-assertion exit check exist; porting the 146 test files follows the methods they exercise |
| Socket API v1 / e2e | `tests/`, `tests/browser-parity/` | Same | 7 | `todo` |
| CLI behaviour | `cmuxCLITests/` | Reimplement in the host language | 3 | `todo` |
| Unit / integration | `cmuxTests/` (~1,330) | Reimplement per module as sprints land | all | `todo` |
| UI tests | `cmuxUITests/` (XCUITest) | `substituted` → UIA-driven or socket-driven | 15 | `todo` |
| Static preflight | `scripts/verify-local.py` | Equivalent lint/wiring checks | 14 | `todo` |

Policy carried over from `skills/cmux-testing/SKILL.md`: **commit the failing regression test first,
then the fix**; record red→green of the same command, with an explicit "Observed / Not run" section.
