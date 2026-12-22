# Sprint 6 — agent lifecycle, as built (partial)

```
cargo test -p cmux-agent     # 48 tests, incl. real Job Object teardown of a live subtree
```

## The headline decision, in one paragraph

**There is no SIGTERM on Windows, and no substitute.** `CTRL_C_EVENT` *is* the user's interrupt and
cannot be scoped to a process group. `CTRL_BREAK_EVENT` can be scoped — but only if the child was
spawned with `CREATE_NEW_PROCESS_GROUP`, which Microsoft documents as making an implicit
`SetConsoleCtrlHandler(NULL,TRUE)` so **the new process has CTRL+C disabled**. cmux is a terminal
emulator; that flag is never set.

So: best-effort `\x03` into the PTY, ~1 s of grace, then `TerminateJobObject` on a nested per-agent
job. **The signal is not the safety mechanism** — the transcript guard's
snapshot → arm → revalidate → signal ordering is, exactly as on macOS.

See [ADR 0007](../cmux-port/DECISIONS/0007-agent-process-lifecycle.md).

## What is in `cmux-agent`

| Module | Contents |
|---|---|
| `hibernation` | The eligibility policy — pure, clock-free, transport-free. Every gate from `docs/agent-hooks.md`: routine off by default, `maxLiveTerminals` 12, `idleSeconds` 5, `confirmationSeconds` 60, memory-pressure path, manual override, oldest-idle selection capped at the excess |
| `lifecycle` | The teardown ladder and the nested `AgentJob` (`KILL_ON_JOB_CLOSE`, no breakaway) |
| `registry` | 18 integrations and 9 wrappers, read from `contracts/` |

## Two spec corrections

- **9 wrappers, not ~19.** `SPRINTS.md` §6 overcounted. There are 18 *integrations*; most are hook
  **config files** written by `cmux hooks <agent> install`, not binaries shadowed on `PATH`.
- **The Windows wrapper is a real executable, not a `.cmd` shim.** `cmux-claude-wrapper` is 2,483
  lines of bash doing session-id injection, settings generation, re-exec-loop detection and
  `CLAUDE_CONFIG_DIR` healing. Batch has no functions and no safe quoting story. The extensionless
  bash script stays for Git Bash / MSYS2 / WSL panes.

## One thing stronger than macOS

macOS re-validates process identity, process group and TTY device at the last synchronous boundary
before `kill`, because POSIX cannot hold a PID still. **Windows can**: a held `HANDLE` keeps the
kernel process object alive and the PID cannot be reused. cmux holds that handle anyway to wait on
exit, so the whole reused-PID branch has no analogue to port.

## A Win32 requirement that fails opaquely

`AssignProcessToJobObject` needs **`PROCESS_SET_QUOTA` as well as `PROCESS_TERMINATE`**. Omitting the
first gives `Access is denied`, which reads like a privilege problem rather than a missing right.
Pinned by a test.

## Not done

| Piece | Why |
|---|---|
| Hook wrappers, spool, ordered forwarder, `agent.hook.barrier` | Needs the notification store and **Feed**, which are **sprint 5** — taken out of order |
| Feed approve/deny, trace #6 | Same |
| `cmux claude-teams` | Needs the tmux shim and multi-pane spawn |
| Auto-resume on retryable errors | Orthogonal: `AgentAutoResumeCoordinator` screen-scrapes **running** surfaces and types `continue`; it never touches signalling |

⚠️ **The sprint's exit check is not achievable here** — it requires a real `claude` session, and the
Windows binary's signal handling is closed-source. The ADR names the substitute (a synthetic Node
stand-in toggling `SIGINT`/`SIGBREAK`, plus an adversarial one that ignores every control event) and
does not claim the written check was met.
