# ADR 0006 — How is shell integration injected into PowerShell and CMD without touching a user's files?

- **Sprint:** 4 — Shell integration & sidebar telemetry
- **Date:** 2026-12-20
- **Status:** accepted
- **Reversal cost:** **low.** The injection mechanism is ~20 lines; the integration body it loads is
  unaffected by which mechanism carries it.

## The decision

**The bootstrap travels in an environment variable and is executed with `Invoke-Expression`.** Not on
the command line, not as a script file. The user's own profiles load first, normally, and cmux
**wraps** the resulting `prompt` rather than replacing it. CMD gets cwd from a per-child `PROMPT=`
value and nothing else by default.

| | A: `-Command` → cmux file | B: cmux profile + module | **D: env-var bootstrap** |
|---|---:|---:|---:|
| 1 Parity coverage | 4 | 2 | 4 |
| 2 Native Windows feel | 4 | 3 | 5 |
| 3 **GPL-3 compatibility (gate)** | 5 | 5 | 5 |
| 4 Maintenance health | 5 | 5 | 5 |
| 5 Performance headroom | 4 | 4 | 4 |
| 6 Agent-testability | 4 | 5 | 4 |
| 7 Runtime/bundle cost | 4 | 2 | 5 |
| 8 Dead-end risk | 4 | 2 | 5 |
| **Total** | **34** | **28** | **37** |

Option D is **not** a challenger option — the Challenger's Option C was the corrected splice of A and
B, and it still routes through a dot-sourced file. D came out of adjudication.

## The binding constraint

cmux on macOS **never edits a file the user owns.** It injects by exporting
`cmux-bash-bootstrap.bash`'s *text* as `PROMPT_COMMAND`, and by redirecting `ZDOTDIR` at a cmux-owned
directory and then restoring the user's real one. Both advocates read this correctly.

## Why A and B both collapse, and what survives

The Challenger's central finding is right and decisive: **A and B converge the moment each is forced
to actually work.**

- **B's mechanism does not exist.** `$PROFILE` is computed inside the engine from `$PSHOME` and the
  per-host Documents path; **no environment variable or launch argument redirects it**
  ([creating-profiles](https://learn.microsoft.com/en-us/powershell/scripting/learn/shell/creating-profiles)).
  There is no `ZDOTDIR` analogue. A "cmux-owned profile that loads automatically" can only exist by
  *occupying one of the four hardcoded paths* — which is editing the user's file, the one thing the
  constraint forbids.
- **A cannot carry the payload inline** and, once it points at a file, is subject to the same gate B
  is: execution policy gates **dot-sourced files too**, not just profiles.

### The decisive fact, verified during adjudication

Advocate B disclosed the execution-policy hazard against its own interest. Checked against
Microsoft's own page, it is **worse than B stated**, and in a way that flips the conclusion:

> `Restricted` — "Permits individual commands, but doesn't allow scripts. Prevents running of all
> script files, including formatting and configuration files (`.ps1xml`), module script files
> (`.psm1`), and PowerShell profiles (`.ps1`)."
>
> `Undefined` — "If the execution policy in all scopes is **Undefined**, the effective execution
> policy is **Restricted** for Windows clients."
>
> — [about_Execution_Policies](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_execution_policies)

So on a **stock** Windows 11 client with nothing configured, the effective policy is `Restricted` and
**no `.ps1` or `.psm1` runs at all.** This is not the managed-corporate edge case B framed it as — it
is the default. `-ExecutionPolicy Bypass` (Process scope) fixes it, *except* under Group Policy,
which "overrides the execution policies set in PowerShell in all scopes."

And the sentence that decides the ADR: execution policy gates **script files**, and
`Restricted` explicitly still "permits individual commands". **Inline command text is never gated —
not by the default, not by Group Policy.**

### So the bootstrap must not be a file, and need not be on the command line

The remaining objection to inlining was size: the bash integration is 1727 lines, zsh 2490, and
`CreateProcess` caps `lpCommandLine` at 32,767 UTF-16 characters
([Old New Thing](https://devblogs.microsoft.com/oldnewthing/20031210-00/?p=41553)).

An **environment variable** dissolves it. `SetEnvironmentVariable` accepts **32,767 characters per
variable**, and since Vista the environment *block* has no technical size limit
([SetEnvironmentVariable](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-setenvironmentvariable),
[Environment Variables](https://learn.microsoft.com/en-us/windows/win32/procthread/environment-variables),
[Old New Thing](https://devblogs.microsoft.com/oldnewthing/20100203-00/?p=15083)). The command line
stays ~60 characters:

```text
powershell.exe -NoExit -Command "Invoke-Expression $env:CMUX_SHELL_BOOTSTRAP"
```

This is the **exact** analogue of what macOS already does — cmux exports the bootstrap's *text* as
`PROMPT_COMMAND` rather than shipping a path. The Windows port is the same idea with
`Invoke-Expression` standing in for bash's implicit evaluation of `PROMPT_COMMAND`.

⚠️ **One gotcha, pinned by a test:** `cmd.exe` **discards inherited environment variables longer than
its own 8,191-character limit**. cmux spawns PowerShell directly via `CreateProcess`, so the 32,767
limit applies — but a PowerShell reached *through* `cmd.exe` would silently receive no bootstrap at
all. Never route the spawn through `cmd.exe`.

## Decision 2 — no `-NoProfile`; wrap the prompt, do not replace it

Both advocates reached for `-NoProfile`. The Challenger caught why that is wrong, and it is the same
bug upstream already fixed once.

PowerShell has no `PROMPT_COMMAND`; the hook *is* `function prompt`, and defining it **replaces**
whatever was there. Starship and oh-my-posh both replace `prompt` wholesale. `-NoProfile` suppresses
the user's profile, so cmux would install its hook and then either (a) never load the user's prompt at
all, or (b) load it later and be clobbered.

That is precisely upstream issue **#5164** — a user's startup files appending to `PROMPT_COMMAND`
*after* cmux's bootstrap — whose fix is the "COMPOSE, don't clobber" marker-strip in
`cmux-bash-bootstrap.bash`. So: **let the profiles load first**, then capture and wrap:

```powershell
$cmuxInner = $function:prompt
function prompt {
    _cmux_report          # OSC 133/7 + the v1 telemetry
    & $cmuxInner          # the user's prompt still renders
}
```

## Decision 3 — CMD gets cwd for free and nothing else by default

The Challenger's most useful distinction, which neither advocate drew: **cwd on CMD is free; the rest
is not obtainable at all.**

`PROMPT` is a `$`-code text-substitution variable with no execution hook — Microsoft states plainly
that "CMD.exe doesn't have a way to get the return code of the previous command in the prompt"
([shell-integration](https://learn.microsoft.com/en-us/windows/terminal/tutorials/shell-integration)).
But CMD recomputes `$P` on every redraw using its own loop, so a per-child `PROMPT=` carrying
`OSC 9;9` around `$P$G` yields live cwd with **zero files and zero registry writes**.

| CMD signal | Status |
|---|---|
| `report_pwd` | ✅ via per-child `PROMPT=` |
| `report_tty`, `report_shell_state` (initial) | ✅ one-shot at launch |
| `report_git_branch`, `report_pr`, live `ports_kick` | ❌ **parity gap** — needs a per-command hook CMD does not have |

**`HKCU\Software\Microsoft\Command Processor\AutoRun` is rejected outright.** It is per-user *global*:
it fires for every `cmd.exe` the user ever opens, including outside cmux. Trading a per-session
failure for a persistent machine-wide side effect is exactly the class of harm this ADR exists to
avoid.

**Clink is deferred, not rejected.** It would close the gap, and the maintained fork
([chrisant996/clink](https://github.com/chrisant996/clink)) is **GPL-3.0** — compatible, and *not* MIT
as one might assume from the unmaintained `mridgers` original. It is deferred because
`clink inject --pid` works by remote-thread DLL injection, which is the single most common heuristic
signature endpoint-security products flag. Both Advocate A and the Challenger independently named
this as the worst failure mode. Sprint 14 owns signing; revisit then.

## Bundled minor choices

| Choice | Decision | Reason |
|---|---|---|
| How the shell reaches the socket | **through `cmux.exe`** | ⚠️ The macOS integrations pipe to `nc -U` / `ncat` / `socat` (`cmux-bash-integration.bash` lines 30–50). **None exists on Windows and none speaks named pipes.** `cmux.exe` is a Job Object descendant, so `cmuxOnly` admits it — the CLI *is* the `nc` replacement |
| Git metadata | **invoke `git.exe`**, bounded at 30 s | ⚠️ Corrects [`TECH-MAP.md`](../TECH-MAP.md) §9: `CmuxGit` does **not** parse `.git` directly — `SystemGitExecutableResolver` + `SystemWorkspaceChangesGitRunner` run the binary under `boundedCommandWallTimeLimit`. The "parse, don't shell" property is `PortScanner`'s, and §9 attached it to the wrong component. Shelling out is both faithful and cheaper: `git.exe` already handles worktrees, submodules, sparse checkouts and `safe.directory` |
| Port enumeration | `GetExtendedTcpTable` / `GetExtendedUdpTable` with `TCP_TABLE_OWNER_PID_LISTENER` | A true equivalent — kernel socket table, no subprocess. §9 was right here |
| Port → pane attribution | parent-chain walk from the pane's shell PID | No TTY on Windows. A broken chain costs a stale sidebar row that the next `ports_kick` fixes — acceptable where it was not for `cmuxOnly` |
| File watching | `ReadDirectoryChangesW` via `notify` | Deferred to the second half of this sprint |
| Console window suppression | `CREATE_NO_WINDOW` on every `git` invocation | Git state refreshes per prompt; without it a console flashes on screen each time |

## Consequences

- **Enables:** integration that works on a **stock** Windows 11 client *and* under a Group-Policy
  `Restricted` machine, where every file-based design is dead.
- **Parity gap, recorded:** CMD gets cwd only. `PARITY.md` carries it.
- **Debt:** the bootstrap must stay under ~32,000 characters. A test asserts this, because exceeding
  it fails *silently* — the variable simply does not arrive.
- **Reversal triggers:**
  1. Microsoft ships a documented `$PROFILE`-root redirection → Option B becomes real and should be
     re-scored.
  2. CMD git-branch parity becomes a hard requirement → take the Clink path, with its AV-flagging
     risk and GPL-3 bundling review resolved first.
  3. **Windows 11 makes `pwsh` 7 the default with 5.1 as a Feature-on-Demand** — the Challenger flags
     this as announced for after 26H2. Re-verify the execution-policy default and the `$PROFILE` path
     set; every finding here is pinned to the current state.
  4. Per-prompt round-trip p95 exceeds **5 ms** (ADR 0005's own figure) → move `report_pwd` to an
     OS-side cwd read (`NtQueryInformationProcess` → PEB), which the Challenger tabled as a
     cross-check. Undocumented and race-prone, so not the default.

## Implementation findings (added 2026-12-21, after the sprint closed)

None of these contradicts the decision; all four were found *by* the exit check, and three had
already shipped into the bootstrap this ADR specifies.

| Finding | Why it matters |
|---|---|
| **The control server served one connection at a time.** A client that holds its connection open — the `tests_v2` harness, and on macOS any `events.stream` subscriber — occupied the single serving thread. Shell hooks then connected successfully (a pending pipe instance exists), wrote, and blocked forever in `read` | The symptom is a *hang with no error anywhere*, which is why it survived unit tests. One thread per connection now, which is also what makes `ControlClientRateLimiter` being documented as **per-connection** mean anything |
| **PowerShell's `-replace` inserts its replacement string literally.** `-replace '\\','\\\\'` matches one backslash and inserts **four** | `C:\WINDOWS` reached the socket as four backslashes and the v1 tokenizer decoded two. `.Replace()` is the plain string method with no regex and no substitution |
| **Quoting on the PowerShell side cannot survive the process boundary at all.** With the escaping fixed, passing a pre-quoted *line* as one argument still doubled the backslashes: PowerShell re-quotes an argument containing `"` per the C runtime rules | This one had **no PowerShell-side mistake**, which is what makes it instructive. Values now cross as **separate argv elements** and `cmux.exe` quotes them with the tested `cmux_control_v1::quote_argument` |
| **`Start-Process -NoNewWindow` leaks the parent's stdio handles** to the child, so children held a redirected pipe open after PowerShell exited and any reader hung | Synchronous invocation is also the *faithful* choice: macOS's `_cmux_send` uses `nc -w 1` and **waits** for cmux's reply "so ordered batches stay ordered", with `_cmux_send_bg` as the explicit background variant |

The through-line: **three of the four were escaping or handle-inheritance problems at a process
boundary**, and none was visible to a unit test. Sprint 3's lesson was the same shape — a synchronous
pipe handle serialising I/O. Boundaries are where this port's bugs live.

## Process notes

- **Both advocates lost on the same fact, and B is the one who surfaced it.** B disclosed the
  execution-policy hazard in its own §8 knowing it cut against a file-based option. Verifying it
  showed the default is `Restricted`, not `RemoteSigned` — worse than B claimed, and fatal to both
  positions as written.
- **The Challenger correctly predicted the convergence** of A and B and said so in §5 rather than
  manufacturing a disagreement. Its Option C was the honest splice; D goes one step further by
  removing the file entirely.
- **Two TECH-MAP claims struck**: §9's "parses `.git` directly", and §13's `$PROFILE`-import
  candidate, which cannot be built without editing a user file.
- The Challenger's §3 is probably right that the **52 v1 telemetry commands are the real sprint**,
  not the injection mechanism. The v1 protocol crate was built before this ADR landed for that
  reason — it is decision-independent.
