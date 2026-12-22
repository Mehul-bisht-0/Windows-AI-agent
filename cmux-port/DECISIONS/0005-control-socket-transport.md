# ADR 0005 — What transport carries the control socket, and how is `cmuxOnly` enforced?

- **Sprint:** 3 — Control socket + CLI
- **Date:** 2026-12-19
- **Status:** accepted
- **Reversal cost:** **low for the transport, high for the wire format.** See *Consequences*; the two
  turned out to be far more separable than [`SPRINTS.md`](../SPRINTS.md)'s coupling table implied.

## The decision

**Win32 named pipes** (`\\.\pipe\cmux-<variant>`), in **byte mode**, with `cmuxOnly` proven by
**Job Object membership** (`IsProcessInJob`) rather than by a parent-PID chain walk, and the existing
**capability token** retained as the second factor.

| | Named pipes + job membership | AF_UNIX on Windows |
|---|---:|---:|
| 1 Parity coverage | 4 | 2 |
| 2 Native Windows feel | 5 | 2 |
| 3 **GPL-3 compatibility (gate)** | 5 | 5 |
| 4 Maintenance health | 5 | 2 |
| 5 Performance headroom | 4 | 3 |
| 6 Agent-testability | 3 | 3 |
| 7 Runtime/bundle cost | 5 | 5 |
| 8 Dead-end risk | 4 | 3 |
| **Total** | **35** | **25** |

Both clear the licence gate: Win32 itself is an OS primitive, and every candidate crate
(`windows` 0.62.2, `uds_windows`, `interprocess`, `tokio`) is MIT or MIT-OR-Apache-2.0.

## The binding constraint, and why nobody fully satisfies it

cmux's default access mode is `cmuxOnly`, and
[`SocketClientAuthorization.swift`](../../cmux-src/Packages/macOS/CmuxControlSocket/Sources/CmuxControlSocket/Transport/SocketClientAuthorization.swift)
enforces it by proving the caller **descends from cmux's process tree**. It fails closed on a nil
peer PID, and it *deliberately discards* `peerHasSameUID` (the parameter is spelled `_`). That is not
an oversight: `automation` and `password` mode both accept same-UID as sufficient, so `cmuxOnly`
being the default is what stops **other same-user processes** from driving cmux.

### The decisive finding — it came from adjudication, not from any agent

The Challenger tabled Option C: keep named pipes but prove descent with **Job Object membership**
instead of a PID walk, arguing that job membership is kernel-assigned to the real creator and so is
*not* forgeable by `PROC_THREAD_ATTRIBUTE_PARENT_PROCESS` (PPID spoofing). Checked against
Microsoft's documentation for that very attribute, **the premise is false**:

> **`PROC_THREAD_ATTRIBUTE_PARENT_PROCESS`** — "Attributes inherited from the specified process
> include handles, the device map, processor affinity, priority, quotas, the process token, **and job
> object**."
> — [UpdateProcThreadAttribute](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute)

A process holding `PROCESS_CREATE_PROCESS` on `cmux-win.exe` can therefore spawn a child that
inherits cmux's job, and `IsProcessInJob` returns `TRUE` for it. **The single technique defeats the
PID walk and job membership identically.** Advocate A found the spoofing hole and proposed job-less
mitigations; the Challenger proposed job membership believing it closed the hole; neither was right
about what job membership buys.

### So `cmuxOnly` is weaker on Windows than on macOS, and this ADR says so

On Windows the security boundary is **the user account**. Against a same-user process with ordinary
access rights, nothing in this design is a boundary:

| Mechanism | Defeated by a same-user attacker? |
|---|---|
| PID-chain ancestry | Yes — PPID spoofing (`PROCESS_CREATE_PROCESS` on cmux) |
| Job Object membership | Yes — the same attribute inherits the job |
| Pipe DACL / socket-file DACL | Yes — it only ever proved same-user |
| Capability token in the child's environment | Yes — another process's environment block is readable with `PROCESS_VM_READ` |

**Recorded as a parity gap, not papered over.** `cmuxOnly` on Windows is an *accident-prevention and
defence-in-depth* mechanism — it keeps unrelated software from stumbling into cmux's socket — and it
is **not** the stronger-than-same-user tier it is on macOS. `PARITY.md` carries this as a
`substituted` row with the reason, and the Windows docs must not claim otherwise. Anyone who needs a
real boundary needs a separate user account.

### Why job membership still wins — on correctness, not security

With the security argument neutral between them, the deciding property is *reliability for legitimate
callers*:

> "After a process is associated with a job, **the association cannot be broken**."
> — [Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects)

A parent-chain walk, by contrast, **breaks in ordinary operation on Windows**. Windows does not
reparent orphans to PID 1: when an intermediate shell exits, the chain from a surviving grandchild to
cmux is severed, and `th32ParentProcessID` points at a dead — possibly recycled — PID. A shell hook
firing `cmux set-status` from a script whose launching shell has already exited would be refused.
`GetProcessTimes` creation-time comparison fixes PID *reuse*; it cannot reconstitute a broken chain.
Job membership is immune to both. This is why Option C's mechanism is adopted even though its stated
rationale was wrong.

Two documented leaks to close by construction:
- Set **neither** `JOB_OBJECT_LIMIT_BREAKAWAY_OK` nor `JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK`, so
  `CREATE_BREAKAWAY_FROM_JOB` has no effect.
- Children created via **`Win32_Process.Create` (WMI) are not associated with the job** — a real
  false-negative path, and the capability token is what covers it.

## Why not AF_UNIX

Advocate B refuted [`TECH-MAP.md`](../TECH-MAP.md) §7's central claim and deserves the credit:
**`SIO_AF_UNIX_GETPEERPID` exists** and does return the peer PID over AF_UNIX on Windows. §7's "no
`SO_PEERCRED` equivalent → no peer PID" was wrong as written.

It still loses, on the quality of that dependency rather than its existence: the ioctl is
**undocumented** — absent from MS Learn and from the 2017 announcement, unwarranted for eight years —
and it sits under the *security* decision of the whole programmable surface. Paired with
`uds_windows`' single maintainer and an OS feature frozen since announcement (no `SOCK_DGRAM`, no
`socketpair`, no `SCM_RIGHTS`), that is the wrong place to take undocumented-API risk. Named pipes
reach the same information through `GetNamedPipeClientProcessId`, documented since Vista.

B's second refutation stands and is worth recording because it was the brief's own predicted kill
shot: **Windows does enforce the socket file's DACL at `connect()`** — connecting requires write
permission on the file, failing with `WSAEACCES`. B's filesystem-permission story was real, not
cosmetic. It simply proves same-user, which `cmuxOnly` already treats as insufficient.

## Corrections to TECH-MAP §7

| §7 claim | Verdict |
|---|---|
| "No `SO_PEERCRED` equivalent → no peer PID" for AF_UNIX | **Refuted** — `SIO_AF_UNIX_GETPEERPID` works, but is undocumented |
| "Message mode fits the one-JSON-object-per-line framing" | **Wrong, and backwards.** `PIPE_TYPE_MESSAGE` boundaries are *write-call* boundaries, not `\n` boundaries, and a short buffer yields `ERROR_MORE_DATA`. The wire format is a `\n`-delimited byte stream, so **byte mode** is correct and the existing line reader needs no change |
| "AF_UNIX keeps the CLI resolver logic unchanged" (implied advantage) | **Overstated.** ~95% of `CLISocketPathResolver.swift`'s 548 lines decide *which name to try*; only three leaf seams — `inspectSocketPathEntry`, `socketAcceptsConnections`, `canConnect` — touch the filesystem. Both options keep nearly all of it |
| "S3 transport constrains S9/S10/S11" ([`SPRINTS.md`](../SPRINTS.md) coupling table) | **Narrowed.** What those sprints share is the v2 JSON-line *format*, method names and `RemoteRelayCommandPolicy` scoping — all of which arrive over SSH/WireGuard-routed network sockets regardless of the local IPC primitive. The local transport does not constrain them |

## Bundled minor choices

| Choice | Decision | Reason |
|---|---|---|
| Pipe mode | `PIPE_TYPE_BYTE` / `PIPE_READMODE_BYTE`, `PIPE_REJECT_REMOTE_CLIENTS` | Above; remote clients are never wanted |
| Pipe name ↔ `--socket` / `CMUX_SOCKET_PATH` | Both still take a string; a value that is not a `\\.\pipe\` name is mapped to one | Keeps the documented flag and env var working |
| Variant names | `cmux`, `cmux-nightly`, `cmux-rc`, `cmux-staging`, `cmux-dev` | Mirrors the five `SocketPathVariant` cases |
| Marker files | **Unchanged**, still ordinary files under the state directory | `boundedMarkerContents` never inspects the *content's* syntax, only the file's size and ownership — it ports verbatim with a pipe name inside |
| Liveness probe | `CreateFileW(OPEN_EXISTING)` + `WaitNamedPipeW` short timeout | The role non-blocking `connect()` plays on macOS |
| Capability secret storage | Windows Credential Manager (`keyring`) | [`TECH-MAP.md`](../TECH-MAP.md) §10's own lead; DPAPI stays the fallback |
| Legacy `/tmp/cmux-<uid>.sock` aliases | **Dropped**, not mapped | No shared-tmp convention exists on Windows, and the pipe namespace is already per-session |

## Consequences

- **Enables:** a documented, first-party peer-identity path; no undocumented API under the security
  decision; reuse of the Job Object that sprint 6 needs anyway for agent process-tree kill.
- **Parity gap, recorded:** `cmuxOnly` is accident-prevention on Windows, not a security tier above
  same-user. See the table above.
- ⚠️ **The sprint 3 exit check needs amending.** It says `tests_v2/cmux.py` "connects and drives the
  app with only its transport layer changed." That is **not achievable on any Windows transport**:
  CPython has never exposed `socket.AF_UNIX` on Windows ([cpython#77589](https://github.com/python/cpython/issues/77589),
  still open), and `select()` on Windows works only on Winsock handles — not pipe handles. The
  harness needs its I/O model reworked either way. Under named pipes the rework is larger (every
  read/write, not just `connect`). Everything above the socket primitive — `_call`, the JSON
  framing, every domain method — is untouched.
- **Debt:** that harness rework is sprint 3 work that the exit check did not budget for.
- **Reversal triggers:**
  1. `IsProcessInJob` returns false negatives for a shell cmux must support unmodified (WMI-spawned
     processes are a known case). If the token stops being the rare multiplexer path and becomes the
     common one, AF_UNIX's simplicity starts winning on its own terms.
  2. Microsoft **documents** a peer-credential or ancestry primitive for AF_UNIX on Windows → B's
     remaining objection disappears and it should be re-scored.
  3. Measured round-trip latency for a short-lived CLI invocation exceeds **5 ms** p95 on a stock
     machine — shell hooks fire on every prompt, so this is the figure that matters, and no published
     cmux-scale number exists for either transport.

## Implementation findings (added 2026-12-20, after the sprint closed)

Recorded here rather than in a new ADR: none of these contradicts the decision, and all four were
found *by* the exit check this ADR's amendment made possible.

| Finding | Why it matters |
|---|---|
| **A synchronous pipe handle serialises I/O.** A background reader thread blocking in `ReadFile` deadlocks `WriteFile` on the same handle, so the Python client's first `sendall` never returned. `open()` cannot request `FILE_FLAG_OVERLAPPED` and a pipe *client* holds only one handle, so neither escape exists | The obvious "thread stands in for `select()`" design is wrong. Reads are synchronous with a watchdog that closes the handle on deadline. Sound only because "a refusal is a reply" guarantees the server always answers |
| **Routability must not be gated on `"method"` appearing at all.** Doing so closed the connection without a reply for every *short* malformed request | That is precisely the #13369 `Broken pipe` symptom. The 4 KiB cap exists to refuse an **unbounded** frame, not to pre-validate small ones |
| **Git Bash collapses `\` to `\` even inside single quotes** | The documented `--socket '\.\pipe\cmux'` arrives mangled for the shell a large share of Windows developers use. The normaliser accepts the mangled forms; rejecting them blamed the pipe for a shell behaviour |
| **An explicit `--socket` is normalised but still never rerouted** | "Never probed or rerouted" ≠ "never normalised". Normalising the *form* keeps a macOS-era `--socket ~/.local/state/cmux/cmux.sock` working; only discovery is suppressed |

A fifth is worth noting because it was a *mutation* bug wearing a ref bug's clothes: the first split
on an empty workspace rebuilt the `Workspace` struct, minting a fresh UUID and orphaning the
`workspace:1` ref already handed out. Every later command naming that ref failed `not_found`.

## Process notes

- **The Challenger's mechanism won while its rationale lost.** Job membership is the action; the
  reason is chain fragility, not spoof resistance. The protocol says to record challenger wins
  loudly — this one is a partial win and the distinction is the useful part.
- **Both advocates independently surfaced the same blind spot** (the CPython `AF_UNIX` gap), each
  against their own interest. That is the evidence rule working.
- Advocate A disclosed its own worst failure mode (PPID spoofing) in §8 rather than leaving it to the
  Challenger, which is what made the adjudication check possible.
