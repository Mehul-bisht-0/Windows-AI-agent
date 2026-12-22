# 0008 — What delivers an OS notification banner on Windows

- **Status:** accepted
- **Sprint:** 5 — notifications, rings, Feed
- **Date:** 2026-12-23

## The decision

What delivers an OS notification banner on Windows, and does it force package identity?

## The binding constraint

From `TerminalNotificationStore+Mute.swift:28-45` and `TerminalNotificationLiveRetargetDelivery.swift`:
clicking a banner must focus **the exact surface that produced it** — and that surface may have moved
to a different workspace or window between the send and the click. `rebindSurfaceNotifications`
(`TerminalNotificationStore.swift:2400`) rewrites a stored notification's `tabId` in-memory when its
surface moves. So the banner's payload is a *claimed* address, never a resolved one.

## The slate

- **A** — Windows App SDK `Microsoft.Windows.AppNotifications.AppNotificationManager`
- **B** — WinRT `Windows.UI.Notifications.ToastNotification` with a registered AUMID, unpackaged
- **C** (tabled by the challenger) — `Shell_NotifyIcon` `NIIF_INFO` tray balloon, and/or
  `tauri-winrt-notification` as a maintained wrapper over B

## What the debate actually established

Three findings changed the shape of this decision, and none of them came from the option that
"won" being argued better than the other.

**1. The identity question — the one the sprint brief asked — is a non-issue for both options.**
The challenger checked A's current docs and found that `AppNotificationManager.Register()`
auto-registers an *unpackaged* process as its own COM server and derives the AUMID from the shell;
package identity is **not** required for showing a local notification
([MS Q&A](https://learn.microsoft.com/en-us/answers/questions/6006815/is-windows-app-sdk-appnotificationmanager-supporte),
[`Register`](https://learn.microsoft.com/en-us/windows/windows-app-sdk/api/winrt/microsoft.windows.appnotifications.appnotificationmanager.register?view=windows-app-sdk-2.0)).
Advocate A independently confirmed the same. ADR 0001's pre-loaded assumption to the contrary was
quoting an older *packaged-app* quickstart, and is corrected in TECH-MAP §0 below. B does not need
identity either. **The headline question of this debate had a null answer, and the decision turned
entirely on things the brief did not ask about.**

**2. A is not reachable from cmux-win's pinned dependency line.** `Microsoft.Windows.AppNotifications`
is Windows App SDK, not the Windows SDK — the `windows` crate has **no binding for it at all**
([windows-rs#5550](https://github.com/microsoft/windows-rs/issues/5550), open and unresolved). Both
Advocate A and the challenger found this, and A disclosed it against its own option. The only Rust
path in is the community `rnkit-windows-sdk`, pinned to `windows` **0.101** — which reopens the exact
two-`windows-core`-copies problem ADR 0001 spent a sprint pinning 0.62 to avoid, because
`accesskit_windows` 0.35.3 requires `windows-core ^0.62` and two copies mean two incompatible COM
`Interface` traits. The alternative is hand-rolled `windows-bindgen` or a C++/C# shim — reintroducing
the second-language seam ADR 0001 chose to avoid. The challenger added a second, independent kill
shot: [WindowsAppSDK#6774](https://github.com/microsoft/WindowsAppSDK/issues/6774), currently open,
where `Register()` throws `COMException 0x8007007E` specifically in **self-contained, unpackaged**
builds — which is precisely ADR 0001's stated deployment shape.

**Verified here, not taken on trust.** The challenger's counter-proposal rests on
`tauri-winrt-notification` sitting on the *same* `windows` line. Resolving it for real:

```
$ cargo tree --workspace -e normal | grep -oE "windows-core v[0-9.]+" | sort -u
windows-core v0.62.2            # one copy, workspace-wide, with the crate added
```

`tauri-winrt-notification` 0.8.1 pulls `thiserror` and `windows-version` and nothing else — it reuses
the already-present `windows v0.62.2`. The claim holds.

**3. The OS API is not the hard part, and both advocates understated the same thing.** Neither A's
XML `launch` string nor B's `ToastNotification` data dictionary is live: both are static strings
fixed at send time. Whichever API wins, cmux-win must parse `surfaceId`/`notificationId` out of the
activation argument and then **re-resolve the current owner against live state**, exactly as
`agentNotificationDeliveryTarget` already does for the in-app ring. That resolver is pure Rust and
OS-API-independent. So is the ring, and so is memory-pressure eviction
(`TerminalNotificationStore+MemoryPressure.swift`). The OS call is a leaf.

This is the rare case where criterion 8 genuinely dominates — not as abstraction hedging (which
§"Failure modes" of the protocol forbids), but because the debate produced *evidence* that the
swappable part is small and the non-swappable part is already written in `cmux-notify`.

## Scores

Criterion 3 is a gate. Both options pass it, but not equally: B touches no redistributable at all,
while A's runtime ships under Microsoft Software License Terms and needs the `CLA.md` §2 sublicense
grant to issue a GPL-3 §7 permission — tractable, as Amendment 1 to ADR 0001 recorded, but an action
item that must land in `LICENSE` before any release that bundles it.

| # | Criterion | A (App SDK) | B (WinRT toast) | C (tray balloon) |
|---|---|---|---|---|
| 1 | Parity coverage | 4 | 4 | 2 |
| 2 | Native Windows feel | 5 | 5 | 2 |
| 3 | GPL-3 compatibility | **gate: pass**, with a §7 action item | **gate: pass**, clean | **gate: pass**, clean |
| 4 | Maintenance health | 4 | 3 | 4 |
| 5 | Performance headroom | 4 | 4 | 2 |
| 6 | Agent-testability | 3 | 4 | 2 |
| 7 | Runtime/bundle cost | 2 | 5 | 5 |
| 8 | Dead-end risk | 2 | 4 | 3 |
| | **Total (ex-gate)** | **24** | **29** | **20** |

Where the scores come from, for the rows that are not obvious:

- **1 — both 4, not 5.** Neither API delivers click-to-focus on its own; both need the resolver of
  finding 3. C scores 2 because `Shell_NotifyIcon` shows **one balloon at a time** with no structured
  per-notification payload — a second call pre-empts the first — so it cannot do concurrent
  click-to-focus across panes, which *is* the binding constraint.
- **4 — B scores 3, conceded plainly.** Microsoft steers new non-UWP development to
  `AppNotificationManager`; `ToastNotificationManager` is maintenance-only for new work. Advocate B
  conceded this rather than arguing it away, and offered the mitigating structural fact: at the OS
  level these are two API surfaces over *one* platform, and A's API calls into B's underneath for
  non-UWP apps. A scores 4, not 5, because of the two live open bugs above.
- **6 — B scores 4 against A's 3.** B's COM activator is a registered `LocalServer32` CLSID, so a
  test can `CoCreateInstance` it and call `Activate(aumid, args, data, count)` directly — proving
  click-to-focus resolution with no window, no click, no Action Center. That is *better* test surface
  than a rendered banner, and it is a consequence of the plumbing B needs anyway. Neither option gets
  5: actually rendering a banner needs an interactive desktop session, which all three agents
  independently confirmed.
- **7 — A scores 2.** A ~120 MB runtime install, or self-contained bundling that makes cmux the
  distributor combining GPL-3 with MS-licensed code. B adds nothing to a stock machine.
- **8 — A scores 2.** Escaping A means escaping either a second `windows-core` or a second language.

## Decision

**Option B** — WinRT `Windows.UI.Notifications.ToastNotification` with a registered AUMID, from the
unpackaged binary, on the already-pinned `windows` 0.62 line.

Refined as the challenger argued, because the refinement is cheaper than either advocate's plan:

- **Display and while-running clicks** via `tauri-winrt-notification` 0.8.1 (MIT OR Apache-2.0,
  verified above to resolve on `windows` 0.62.2).
- **Cold-start and Action-Center-history clicks** via a hand-written `INotificationActivationCallback`
  COM registration — `HKCU\Software\Classes\CLSID\{guid}\LocalServer32` plus
  `HKCU\Software\Classes\AppUserModelId\<aumid>\CustomActivator`, registered with
  `CoRegisterClassObject(CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE)`. Per-user, no admin. This is not a
  new category of system-touching code for cmux-win: ADR 0004 already writes
  `HKCU\Software\Classes\cmux` for the `cmux://` scheme.
- **The tray icon flips to an unread badge** in parallel, at zero marginal cost, on the tray icon
  PARITY row 60/245 already commits to. Not a banner substitute — a free always-on signal that
  survives Focus Assist.

**And the sprint's pass/fail oracle is the in-app ring and the unread index, not the banner.** The
challenger's argument for this is the one the scores cannot show: Focus Assist routes banners
silently to Action Center with no popup, and the documented detection path
(`UserNotificationListener.GetNotificationSettingAsync() → DisabledForFocusAssist`) requires a
manifest capability and a user consent prompt — a packaging-shaped requirement that would reopen the
identity question from a direction nobody raised. A mechanism that the OS may silently suppress
cannot be a correctness gate. The ring can.

## Consequences

- `cmux-notify` stays OS-free and keeps its 36 tests. The banner lives behind a one-method seam in a
  new `cmux-toast` crate.
- Two things are now known to be untestable in CI and are recorded as such rather than planned around:
  rendering a banner needs an interactive desktop session, and synthesizing a real user click on one
  is not possible headlessly. The substitute is to `CoCreateInstance` the activator directly and
  assert the resolver picks the live owner — including after a simulated surface move.
- The AUMID shortcut is **sprint 14 installer work**, not sprint 5. Until it exists, toasts attribute
  to a default shell identity. Showing still works; this is a cosmetic gap, recorded in PARITY.
- First send must not gate on `ToastNotifier::Setting` — on an unpackaged AUMID that can return
  `ERROR_NOT_FOUND` until Windows has created the per-app notification profile
  ([tauri-plugin-notifications#355](https://github.com/Choochmeque/tauri-plugin-notifications/issues/355)).
  Send unconditionally first, then read `Setting`.
- Mixing protocol activation and COM activation produces **documented duplicate delivery** — the
  in-process `Activated` handler and the out-of-proc activator both fire for one click
  ([tauri-plugin-notifications#351](https://github.com/Choochmeque/tauri-plugin-notifications/issues/351)).
  Pick one path per notification and de-dup on `notificationId`.

## Reversal trigger

Reopen A only if **both** land together: `windows-rs` ships `Microsoft.Windows.AppNotifications`
bindings on cmux-win's pinned `windows-core` line, **and** WindowsAppSDK#6774 closes so `Register()`
works in a self-contained unpackaged build. Together those remove both kill shots at once, and A's
richer in-place progress/update API would then genuinely beat B for long-running agent tasks.

## Scoreboard note

Seventh debate, and the fourth time the challenger changed the outcome. Here it did so twice over: it
falsified the brief's own framing (identity is not the issue), and its refinement of B — a maintained
wrapper on the correct `windows` line plus a hand-written activator for the 20% the wrapper admits it
cannot reach — is a plan neither advocate proposed. Advocate A's disclosure of windows-rs#5550 against
its own option is the second time an advocate has handed over its own kill shot; that is working as
designed.

Pattern now worth naming across 0005, 0007 and 0008: **verify the premise of the question, not just
the premises of the answers.** ADR 0005's Option C premise was false, ADR 0007's was right for the
wrong reason, and this sprint's headline question had no answer at all.
