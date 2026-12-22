# Sprint 5 — notifications, rings, the click path

Settled by [ADR 0008](../cmux-port/DECISIONS/0008-notification-banner.md).

**Exit check: 40/40.** `python tests_v2/test_trace_notifications.py` (needs `cargo build --bins`).
Workspace: **739 tests**, 0 failures.

## What landed

| Crate | Tests | What it owns |
|---|---|---|
| `cmux-notify` | 44 | The store. 2,000-entry bound, mute, machine-payload filter, unread index, ring cursor, `reconcile`. **No Windows API at all.** |
| `cmux-toast` | 14 | The banner seam and the claimed→live-owner resolver. |
| `cmux-feed` | 75 | The item model, the bounded ingress lane, and workstream identity. |
| `cmux-control-app` | 80 | **All 15 `notification.*` and all 7 `feed.*`** contract methods + 2 Windows substitutions + the 6 `notificationV1Commands`. |
| `cmux-cli` | 44 | `notify`, `notifications`, `clear-notifications`, `jump-to-unread`. |
| `cmux-pane` | — | `cmux-osc-probe`, so trace #2 is a real child in a real ConPTY. |

## The shape of the decision

The debate asked which OS API delivers a banner. The answer that mattered was that **the OS call is a
leaf**. Everything that can actually be wrong is on this side of the seam:

```
 OSC 9 / OSC 777     cmux notify     agent.hook.enqueue     feed.push (S6)
        │                 │                   │                   │
        └────────┬────────┴─────────┬─────────┴───────────────────┘
                 ▼                  ▼
          cmux_notify::Store  ──▶ unread index ──▶ ring cursor
                 │                                   (jump_to_unread)
                 ▼
        cmux_toast::Presenter          ← the seam. One method.
           ├── Recorder   (headless, always on — the audit trail)
           └── WinToast   (needs an interactive desktop session)
```

A click does **not** trust what the banner carries:

```
 banner click ──▶ Activation { notification, surface?, tab? }   ← a *claim*, fixed at send time
                       │
                       ▼
            cmux_toast::resolve(&store, &claim)
                       │
                       ├─ notification gone?      ──▶ Unknown   (focus nothing)
                       ├─ has a surface?          ──▶ store.delivery_workspace()  ← re-resolved live
                       └─ otherwise               ──▶ claimed tab
```

That re-resolution is the whole point. A surface can move between workspaces while its banner sits in
Action Center, and `TerminalNotificationStore.swift:2400`'s `rebindSurfaceNotifications` exists on
macOS for exactly this. `a_click_follows_a_surface_that_moved_workspaces` is that test.

## What is honestly not proven

- **No real banner was rendered and no real click was synthesized.** Rendering needs an interactive
  desktop session — on Session 0, `Show()` returns success and nothing appears. Synthesizing a click
  is not possible headlessly under *any* of the candidate APIs. The exit check asserts the banner
  through `Recorder` and the click through `notification.activate`.
- **Cold-start clicks are not wired.** `tauri-winrt-notification` has no `launch` support (checked in
  its source), so the claim is captured in a closure, which only works while the process lives. A
  click on a banner that aged into Action Center needs the `INotificationActivationCallback` COM
  registration. `Activation::encode`/`decode` are built and tested so that stays a wiring job.
- **No AUMID shortcut yet**, so toasts attribute to a default shell identity. Sprint 14 installer work.
- **Answering a card does not release a blocked agent yet.** `FeedWaiterRegistry.swift` coordinates
  several retrying hooks onto one reply; that needs the hook wrappers, so it is S6. Every reply
  reports `agent_released: false` rather than implying otherwise.
- ~~**`feed.jump` lands on the selected workspace, not the agent's own surface.**~~ **Resolved in
  sprint 6**: `feed.jump` now reads the real `~/.cmuxterm/<agent>-hook-sessions.json` and reports
  `resolved_agent_surface: true` when a store names the workstream, falling back to the selected
  workspace when none does.

## Two substituted socket methods

Both for the reason `sidebar.get` was substituted in sprint 4 — macOS does this in-process and a
headless `cmux-controld` cannot.

- `notification.ingest_osc` — the pane host hands across an already-parsed escape sequence. Note
  `title` is **optional** here and required on `notification.create`: OSC 9 carries only a body, so a
  titleless notification is normal and the surface's title is substituted.
- `notification.mute` — mute is a menu item on macOS with no socket method.

## Bugs this sprint found

1. **`--id-format refs` silently ate `notification_id`.** The filter assumed "the server always emits
   both `_id` and `_ref`", true for handle-managed objects but not for notifications, which have no
   ref (2,000 of them would flood a namespace meant for stable UI objects). `cmux notify` returned no
   usable id. Fixed by keeping a `_id` whose `_ref` sibling is absent. **Found by the exit check, not
   by a unit test** — every unit test fed the filter a response that had both forms.
2. **`cmux new-pane --focus` sent `direction: "--focus"`.** A pre-existing sprint-3 bug, surfaced by
   writing the same flag-handling for `notify`. Both now strip the verb's own flags before reading
   positionals — and only the verb's own flags, so `cmux notify "--dry-run was ignored"` still works.
3. **`sh` is not on the PATH ConPTY resolves against**, even when `which sh` succeeds in Git Bash.
   The probe resolves Git Bash's `sh.exe` absolutely.
4. **The machine-payload filter silently swallowed every Feed card.** `is_machine_payload` was applied
   to all four sources, but a Feed card's body is a tool-input payload that is *legitimately* JSON —
   so `feed.push` with `payload = {"tool":"Bash"}` raised no notification at all. On macOS the check is
   a method on `GhosttyDesktopNotificationRequest`: it guards the *desktop-notification request* path,
   where the text is written by whatever program is running in a pane. It is now scoped to the two
   free-text sources (`Osc`, `Cli`), leaving the structured, authenticated ones (`Feed`, `AgentHook`)
   unscreened. Found by the exit check; it would have suppressed exactly the notifications that matter
   most — an agent blocked on a permission request.
