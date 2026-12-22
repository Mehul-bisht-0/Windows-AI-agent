# ADR 0007 — How is an agent's process tree gracefully stopped and force-killed on Windows?

- **Sprint:** 6 — Agents: hooks, teams, hibernation
- **Date:** 2026-12-21
- **Status:** accepted
- **Reversal cost:** **low.** The signal step is deliberately *not* load-bearing — see the decision.

## The decision — the Challenger's Option C

**Force-kill via `TerminateJobObject` on a nested per-agent Job Object. Treat every graceful signal as
best-effort and never as a safety mechanism. The safety mechanism is the transcript guard's
snapshot-then-arm-then-validate sequencing, which is already what protects the data on macOS.**

And, decisively: **do not set `CREATE_NEW_PROCESS_GROUP` on an interactive agent pane.**

| | A: `CTRL_BREAK` + new process group | B: `\x03` into the ConPTY | **C: nested job + best-effort signal** |
|---|---:|---:|---:|
| 1 Parity coverage | 2 | 2 | 4 |
| 2 Native Windows feel | 1 | 5 | 5 |
| 3 **GPL-3 compatibility (gate)** | 5 | 5 | 5 |
| 4 Maintenance health | 5 | 4 | 5 |
| 5 Performance headroom | 3 | 4 | 4 |
| 6 Agent-testability | 3 | 4 | 4 |
| 7 Runtime/bundle cost | 5 | 5 | 5 |
| 8 Dead-end risk | 3 | 4 | 5 |
| **Total** | **27** | **33** | **37** |

This is the **second time a challenger's tabled option has won outright** (ADR 0003 was the first).

## The decisive finding — A's own precondition breaks the product

Advocate B surfaced the sentence; adjudication supplied what it means when combined with A's
requirement. From Microsoft's own `CreateProcess` page:

> "When a process is created with **CREATE_NEW_PROCESS_GROUP** specified, an implicit call to
> `SetConsoleCtrlHandler(NULL,TRUE)` is made on behalf of the new process; this means that **the new
> process has CTRL+C disabled**. This lets shells handle CTRL+C themselves, and selectively pass that
> signal on to sub-processes. CTRL+BREAK is not disabled, and may be used to interrupt the
> process/process group."
> — [CreateProcessW](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-createprocessw)

Option A **requires** that flag: `CTRL_C_EVENT` cannot be scoped to a process group, so only
`CTRL_BREAK_EVENT` can be targeted, and a targetable group only exists if the child was created with
`CREATE_NEW_PROCESS_GROUP`.

So A's price is: **the user's own Ctrl+C stops working in that pane.** cmux is a *terminal emulator*.
Ctrl+C is the single most common thing anyone does in a terminal. Paying for a hibernation signal —
a feature that is **off by default** — with the interactive interrupt key is not a trade worth making,
and no amount of grace-window tuning recovers it.

Neither advocate framed this as disqualifying. A treated the flag as setup; B cited the sentence as
one point among several. It is the decision.

## Why B does not win either

Two independent reasons, both from the Challenger:

- **The verb is wrong.** `\x03` is indistinguishable from the user pressing Ctrl+C, and for Claude
  Code the first press clears a draft or cancels a turn; only a *second* press on an *empty, idle*
  prompt exits. "Cancel the current turn" is not "stop the process", so B cannot by itself terminate
  anything.
- **The delivery is unproven under cmux's own ConPTY configuration.** Whether a raw `0x03` escalates
  to `CTRL_C_EVENT` is gated by `ENABLE_PROCESSED_INPUT` on the client's console mode — and
  `cmux-pty`'s own module docs already record that `portable-pty` 0.9.0 sets `WIN32_INPUT_MODE`
  unconditionally, which changes input *encoding*. Whether a legacy control byte still takes the
  legacy escalation path with win32-input-mode negotiated is not settled by the ConPTY spec. A live
  report against another ConPTY shell describes exactly this failing in practice, with
  `WriteConsoleInputW` key records working where the raw byte does not.

B is retained as the **best-effort graceful tier**, because it is what a terminal naturally does and
it costs nothing. It is simply not allowed to be load-bearing.

## The reframing that makes this safe — and it was always true on macOS

> "Windows genuinely has no third channel."

SIGTERM on macOS is a channel *distinct* from the user's Ctrl+C. That separation is exactly what makes
it safe for cmux to send unilaterally without it looking like a keystroke. Windows' two console events
are **both already the user's gesture**: `CTRL_C_EVENT` is the interactive interrupt, and
`CTRL_BREAK_EVENT` normalises to Node's `SIGBREAK` — a Windows-only signal that cross-platform CLIs
rarely register, so an unhandled event falls through to the OS default, which is abrupt termination.
A's "graceful" tier would most likely *be* the hard kill, wearing the soft one's label.

The way out is to notice that **the signal was never the safety mechanism, even on macOS**.
`commitConfirmedTeardown` snapshots the transcript, re-validates `liveFileVersionStillMatches`, and
arms `armPostTeardownRestoreMonitor` — all *before* the signal is sent, with the comment:

> "Protection must already be active when SIGTERM **or PTY closure** can trigger an interrupted-exit
> transcript rewrite."
> — `AgentHibernationController+ProcessTermination.swift`

The macOS code already treats PTY closure as an equivalent teardown trigger, and already assumes the
process may die ungracefully. So the Windows port does not need a faithful SIGTERM analogue. It needs
to preserve the **sequencing**: snapshot → arm monitor → re-validate → signal → wait → restore if
clobbered. The primitive at the signal step is interchangeable.

## The identity recheck has a *stronger* Windows answer

The macOS re-validation — process identity, process group, TTY device, and group-leader-PID reuse, all
at the last synchronous boundary before `kill` — exists because POSIX gives no way to hold a PID still.

On Windows, **a held `HANDLE` keeps the kernel process object alive and the PID cannot be reused while
it is open.** cmux holds that handle from `CreateProcess` anyway, because it needs it to
`WaitForSingleObject` on exit. So:

| macOS check | Windows |
|---|---|
| process identity unchanged | **Structurally impossible to violate** — the handle pins the object; there is no re-acquire-by-PID step to race |
| process group ID unchanged | Not applicable — no group is created (see the decision) |
| group leader PID not reused | Not applicable — a Windows console group is a DWORD tag assigned at creation, not a live leader process |
| TTY device unchanged | The `HPCON` is an owned object held since spawn, not an identifier read back from the kernel |

Both advocates under-claimed this; the Challenger got it right. The whole reused-PID branch of that
Swift file **has no Windows analogue to port**. It is solved by not closing a handle.

## Containment: a nested job, which sprint 3 already reserved

Sprint 3 created a Job Object containing cmux and every descendant, with **no** breakaway limit and
**no** `KILL_ON_JOB_CLOSE`. `cmux-control-pipe/src/job.rs` says so in a comment that forward-references
this sprint: *"Sprint 6 opts into that flag for the agent job, which is a different, nested job with a
different lifetime."*

Nested jobs are supported from Windows 8 — far below cmux-win's floor — and `TerminateJobObject` on a
nested job "terminates all processes currently associated with the job and all of its child jobs in
the hierarchy… it does not affect or terminate any parent job object". So one agent's subtree can be
reaped without touching cmux or a sibling pane, and no PID walking is needed.

**Spawn ordering is load-bearing:** `CREATE_SUSPENDED` → `AssignProcessToJobObject` → `ResumeThread`.
Create-then-assign leaves a window in which the child can spawn a grandchild that escapes the job.

## Bundled minor choices

| Choice | Decision | Reason |
|---|---|---|
| Grace window | ~1 s, not macOS's 5 s | The graceful tier is best-effort and most likely a no-op for Node agents. Waiting 5 s for a signal nothing listens for is 5 s of the user waiting |
| `CREATE_NEW_PROCESS_GROUP` | **Never** on an interactive pane | It disables the user's Ctrl+C. See the decisive finding |
| Graceful tier | `\x03` into the PTY, once | Costs nothing, sometimes works, never relied upon |
| Identity revalidation | Hold the `HANDLE` | Stronger than the macOS recheck, and free |
| Wrapper form | ⚠️ **A real executable, not a `.cmd` shim** | Corrected below |
| `PATH` precedence | cmux's wrapper directory **prepended** | A wrapper behind the real `claude.exe` never runs, and fails *silently* — the agent still works, only cmux's integration is missing |
| Auto-resume | Out of scope for this ADR | `AgentAutoResumeCoordinator` screen-scrapes for retryable upstream errors on **running, non-hibernated** surfaces and types `continue`. It never touches process signalling |

### Correction: the wrappers are not `.cmd` shims, and there are not ~19 of them

`SPRINTS.md` §6 says "`cmux-claude-wrapper` and the other **~19 wrappers**". Extraction says
`Resources/bin/` holds **15 entries, 9 of them agent wrappers**, against **18** integrations — most
agents are integrated by a hook *configuration file* written by `cmux hooks <agent> install`, not by
shadowing the binary.

And the form matters more than the count. `cmux-claude-wrapper` is **2,483 lines of bash** doing
session-id injection, settings-file generation, re-exec-loop detection and `CLAUDE_CONFIG_DIR` healing.
Batch has no functions, no associative structures and no safe quoting story for the argv sanitisation
that wrapper performs — so a `.cmd` shim cannot carry it. The honest Windows form is a **real
executable** (Rust, reusing `cmux-control-v1`'s tested quoting), with the extensionless bash script
retained for Git Bash / MSYS2 / WSL panes where the shebang still works.

This supersedes the `WrapperForm::CmdShim` sketch written before the debate concluded.

## ⚠️ The exit check is not achievable as written, and this ADR says so

Sprint 6's exit check requires trace #6 "with a real `claude` session". That is not obtainable here —
no API-metered session, and the Windows binary's signal handling is closed-source. Worse, Anthropic's
own tracker (issue **#88097**) reports the double-Ctrl+C contract *currently wedging* on native
Windows: the first press prints "Press Ctrl-C again to exit", the second is ignored, and the terminal
is left reverted to line-buffered echo.

The honest substitute, and the one cmux-win's own tests already use elsewhere (`cmux-pty` stands in
`cmd.exe` plus a hand-written DSR-CPR responder for the real VT engine):

1. A **synthetic Node stand-in** that toggles `process.on('SIGINT')` / `process.on('SIGBREAK')` on and
   off, spawned under the real Job Object harness — giving a falsifiable measurement of what each
   mechanism actually delivers.
2. An **adversarial stand-in** that ignores every console control event, asserting `TerminateJobObject`
   still reaps the subtree — proving the escalation path does not depend on agent cooperation.

The ADR does not claim the written exit check was met.

## Consequences

- **Enables:** containment and teardown using primitives sprint 3 already built and tested, with no new
  dependency and no new OS floor.
- **Preserves:** the user's Ctrl+C, which Option A would have taken.
- **Parity gap, recorded:** there is no graceful-stop channel on Windows equivalent to SIGTERM. An
  agent gets ~1 s and a best-effort interrupt, then is terminated. `PARITY.md` carries this.
- **Reversal triggers:**
  1. A signal-surface probe shows Claude Code's real Windows binary **does** handle `SIGBREAK` → the
     graceful tier becomes worth promoting, and A's flag cost would need re-weighing against it.
  2. Anthropic fixes **#88097** and documents Windows console-control handling → re-test both A and B
     against the real binary.
  3. `portable-pty` stops setting `WIN32_INPUT_MODE`, or cmux replaces it for the `PASSTHROUGH_MODE`
     gap TECH-MAP §4 already flags → re-test whether raw `\x03` reliably produces `CTRL_C_EVENT`.
  4. Telemetry shows idle agents routinely still hold live background work at teardown — that would
     contradict the idle gate this decision leans on and make a real graceful channel load-bearing
     again.

## Process notes

- **The Challenger's tabled option won outright**, for the second time in seven ADRs. Its §3 also
  corrected the brief on three counts the advocates missed: the held-`HANDLE` identity guarantee, that
  the transcript guard rather than the signal is the safety mechanism, and the wrapper form.
- **Advocate B supplied the sentence that decided the ADR** against Advocate A, and Advocate A had
  independently disclosed in its own §8 that `portable-pty` does not expose the flag and that the
  `AttachConsole`-to-pseudoconsole path is community-attested rather than documented. Both advocates
  argued honestly against their own interest.
- **Adjudication's contribution** was combining B's quoted sentence with A's stated requirement and
  noticing the product consequence: in a *terminal emulator*, disabling Ctrl+C to gain a hibernation
  signal is not a trade. Neither agent drew that conclusion.
- The Challenger also stated plainly that the sprint's exit check is unachievable here and proposed
  the substitute. That is recorded above rather than quietly glossed.
