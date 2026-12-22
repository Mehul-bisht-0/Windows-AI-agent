# Decision log

One ADR per sprint-level technology decision, produced by
[`../DEBATE-PROTOCOL.md`](../DEBATE-PROTOCOL.md). Append a row when an ADR lands.

Numbering: `NNNN-<slug>.md`, starting at `0001`. `0000-template.md` is the skeleton — never edit it
in place for a real decision; copy it.

| ADR | Sprint | Decision | Chosen | Status |
|---|---|---|---|---|
| [0008](0008-notification-banner.md) | 5 | OS notification banner, and package identity | **WinRT `ToastNotification`, unpackaged**, via `tauri-winrt-notification` on the pinned `windows` 0.62 line + a hand-written COM activator for cold-start clicks — 29 pts vs App SDK 24, tray balloon 20. Identity turned out **not** to be required by either candidate | accepted |
| [0007](0007-agent-process-lifecycle.md) | 6 | Agent graceful-stop & force-kill | **Nested Job Object force-kill**; every signal best-effort; `CREATE_NEW_PROCESS_GROUP` **never** set — 37 pts vs CTRL_BREAK 27, PTY-byte 33 | accepted |
| [0006](0006-shell-integration.md) | 4 | Shell-integration injection | **Bootstrap in an environment variable, `Invoke-Expression`'d** — no file, no `-NoProfile`, prompt wrapped not replaced; CMD gets cwd via `PROMPT=` only — 37 pts vs A 34, B 28 | accepted (sprint closed; see *Implementation findings*) |
| [0005](0005-control-socket-transport.md) | 3 | Control-socket transport & `cmuxOnly` | **Named pipes, byte mode**, `cmuxOnly` via **Job Object membership** + capability token — 35 pts vs AF_UNIX 25 | accepted (sprint closed; see *Implementation findings*) |
| [0004](0004-automation-surfaces.md) | 13 | Scripting surface & §16 substitutions | **PowerShell module over the CLI** (not COM); per-user `cmux://` registration; all four §16 features resolved | accepted (partial — S3 has landed; module not yet written) |
| [0003](0003-split-tree.md) | 2 | Split tree model & persistence | **Purpose-built ~300-line binary tree** behind a controller-shaped trait — 38 pts vs bonsplit-port 33, cmux-tui-core 24 | accepted |
| [0002](0002-vt-engine-pty-and-renderer.md) | 1 | VT engine, PTY, renderer | **Composite:** `ghostty-vt` (upstream vt-1.1.0, DLL) for VT · `portable-pty` for ConPTY · shared device + shared atlas for rendering — 36 / 25 / 34 | accepted |
| [0001](0001-host-language-and-ui-shell.md) | 0 | Host language & UI shell | **Rust + Win32 (`windows-rs`), DComp visual hosting** — 34 pts vs WinUI 3 26, Option C 32 | accepted (Amendment 1) |
| [0000](0000-template.md) | — | *(template)* | — | — |

### Notes on 0008

- **The question itself was wrong, and all three agents said so.** The brief asked whether a banner
  forces package identity. It does not — for *either* candidate. Advocate A and the Challenger
  independently found that `AppNotificationManager.Register()` auto-registers an unpackaged process as
  its own COM server, and TECH-MAP §8's claim to the contrary was quoting an older packaged-app
  quickstart. The decision turned entirely on facts the brief never asked about.
- **An advocate handed over its own kill shot again.** Advocate A disclosed that `windows-rs` has no
  binding for `Microsoft.Windows.AppNotifications` at all (issue #5550, open) — the single fact that
  sank its own option. Second time this has happened; it is the protocol working.
- **Fourth challenger-changed outcome in seven debates**, and this one changed it twice over: it
  falsified the framing, then proposed a plan neither advocate had — a maintained wrapper for the 80%
  the crate covers plus a hand-written activator for the 20% the crate's own docs admit it cannot.
- **Adjudication verified the load-bearing claim by resolving it, not by reading docs.** The
  Challenger's refinement only works if `tauri-winrt-notification` sits on cmux-win's pinned `windows`
  line. `cargo tree` with the crate added shows exactly one `windows-core v0.62.2` workspace-wide. It
  holds — and reading the crate's source then settled something no agent had: it has no `launch`
  support at all, so the activation claim must be *captured in a closure* rather than serialised.
- Pattern across 0005, 0007 and 0008 worth naming: **verify the premise of the question, not just the
  premises of the answers.** 0005's Option C premise was false, 0007's was right for the wrong reason,
  and 0008's headline question had no answer at all.

### Notes on 0007

- **The Challenger's tabled option won outright — the second time in seven ADRs** (ADR 0003 was the
  first). Its §3 also corrected the brief on three counts both advocates missed.
- **The decisive fact came from combining the two advocates.** Advocate B quoted Microsoft's
  `CreateProcess` page: `CREATE_NEW_PROCESS_GROUP` makes an implicit `SetConsoleCtrlHandler(NULL,TRUE)`
  so "the new process has **CTRL+C disabled**". Advocate A required that flag, because `CTRL_C_EVENT`
  cannot be scoped to a group. Adjudication supplied the consequence neither drew: in a **terminal
  emulator**, A's mechanism costs the user's own interrupt key — to buy a signal for a feature that is
  off by default.
- **Both advocates argued honestly against their own interest.** A disclosed that `portable-pty` does
  not expose the flag and that the `AttachConsole`-to-pseudoconsole path is community-attested rather
  than documented; B conceded that `\x03` means "cancel the turn", not "stop the process".
- **Windows has no third channel.** SIGTERM on macOS is distinct from the user's Ctrl+C; both Windows
  console events *are* the user's gesture. The resolution is that the signal was never the safety
  mechanism — `commitConfirmedTeardown` snapshots and arms the restore monitor *before* signalling, and
  its own comment says protection must be active before "SIGTERM **or PTY closure**".
- **Holding a process `HANDLE` is stronger than the macOS identity recheck**: the PID cannot be reused
  while it is open, so the whole reused-PID branch has no analogue to port.
- Two spec corrections: **9 wrappers, not ~19** (18 integrations, mostly config-file based), and the
  Windows wrapper must be a **real executable, not a `.cmd` shim** — `cmux-claude-wrapper` is 2,483
  lines of bash and batch has no functions.
- ⚠️ **The sprint's exit check is not achievable** — it requires a real `claude` session. The ADR says
  so and names the substitute rather than claiming the check was met.

### Notes on 0006

- **Both advocates lost on the same fact, and the losing advocate is the one who surfaced it.**
  Advocate B disclosed the execution-policy hazard in its own "worst failure mode" section, knowing it
  cut against its file-based option. Verifying it showed the stock Windows 11 default is
  `Restricted` — not `RemoteSigned` as B assumed — so **no `.ps1` or `.psm1` runs at all** on a
  default machine. That is fatal to both A and B as written, since A's loader dot-sources a file too.
- **The winning option came from adjudication again** — third time in six ADRs. Execution policy
  gates script *files* and `Restricted` still "permits individual commands", so the bootstrap must be
  inline; a 32,767-character environment variable carries it where a command line cannot.
- **The Challenger predicted A and B would converge and said so**, rather than manufacturing a
  disagreement. `$PROFILE` has no `ZDOTDIR` analogue, so B's mechanism does not exist.
- The Challenger's sharpest original contribution was a distinction neither advocate drew: on CMD
  **cwd is free** (per-child `PROMPT=`), and everything else is **not obtainable at all**.
- Two TECH-MAP claims struck, including §9's "`CmuxGit` parses `.git` directly" — it shells out to
  `git` under a bounded wall time. The property belonged to `PortScanner`.
- **Four bugs surfaced only at the exit check**, three of them already in the shipped bootstrap, and
  three of those were escaping or handle-inheritance problems *at a process boundary* — the same
  shape as sprint 3's synchronous-pipe deadlock. See the ADR's *Implementation findings*.

### Notes on 0005

- **The Challenger's mechanism was adopted and its rationale rejected.** Option C proposed Job Object
  membership *because* it resists PPID spoofing; Microsoft's own docs for
  `PROC_THREAD_ATTRIBUTE_PARENT_PROCESS` say the attribute inherits the **job object** too, so it
  does not. Job membership won anyway, for a different reason: a PID-chain walk breaks in normal
  operation because Windows never reparents orphans. Mechanism right, reason wrong.
- The decisive fact again came from **adjudication, not from any agent** — the second time in five
  ADRs. Verify the challenger's premise, not just the advocates'.
- **Both advocates volunteered the same blind spot against their own interest** (CPython has no
  `AF_UNIX` on Windows, so the test harness needs rework either way). That invalidated part of the
  sprint's written exit check, which is recorded in the ADR rather than quietly dropped.
- Advocate B **refuted TECH-MAP §7's central claim** (`SIO_AF_UNIX_GETPEERPID` exists) and still lost
  — on the *quality* of that dependency, not its existence.
- Three TECH-MAP §7 claims were struck, including one of mine that was backwards (message mode).

### Notes on 0004

- ⚠️ **The debate was skipped at the user's request** to save tokens. Single-reviewer decision, and
  the ADR says so. The choice was made conservative to compensate.
- Sprint 13 was taken **out of order**, so its exit check (a PowerShell one-liner driving the app)
  was blocked on sprint 3's control socket. **S3 has since landed**, so `cmux.exe` now exists for the
  module to wrap; the module itself is still unwritten, so 13 stays `🟨`.
- The deeplink schema turned out to define **two** orders — `queryParams` for writing a link,
  `params` order for reporting ignored names. They differ (machine/host swap) and both are pinned.

### Notes on 0003

- **The Challenger's own tabled option won outright** — the first time that has happened. Argument
  quality decided, not the 2:1 advocate count.
- The decisive catch was a file nobody else read: Advocate A measured `layout.rs`'s imports (5 clean
  items) but `Node` lives in `model.rs`, which imports 8 `crate::resource` types plus `Surface`.
- Advocate B was **right about the shape and wrong about the work item**: bonsplit's model is 118
  lines; ~56% of the library is AppKit tab-bar chrome. Its shape was adopted wholesale.
- Both advocates argued the data structure; the Challenger showed the frozen contract is a **13-method
  imperative controller protocol** with a placeholder-tab restore path and a fail-closed reconcile
  guard. That is the larger half of sprint 2.

### Notes on 0001

- Challenger **agreed with Advocate A on the outcome** while landing the sharpest critique of it
  (hand-built chrome = hand-built UIA). That critique became binding condition 1, not a footnote.
- The decisive fact came from **adjudication, not from any agent**: AccessKit — the Challenger's own
  prescribed fix for A's biggest weakness — pins `windows ^0.62` and does not compose with the
  `windows` 0.101 line that Advocate A proposed.
- Advocate B returned late and **overturned the licence gate scoring** (`CLA.md` §2 lets Manaflow
  grant its own GPL-3 §7 permission), refuting one Challenger reversal trigger. Outcome unchanged.
- Two agent runs stalled on the watchdog and were relaunched; one position arrived post-adjudication.
  Budget research tightly and expect to reconcile.

## Rules

- **No stack-defining code before the sprint's ADR is committed.** Prototypes used *as debate
  evidence* are fine and should be thrown away afterwards.
- **Never silently edit an accepted ADR.** If reality contradicts it, write a new one and mark the old
  `superseded by`. The record of what was believed, and why, is the point.
- **A decision without a scored rubric table is not a decision.** Fill the adjudication table even
  when the outcome felt obvious — the scores are what a future reader uses to judge whether the
  reasoning still holds.
- **Record challenger wins loudly.** If Option C beat both advocates, that is the single most useful
  signal in this log about whether the protocol is working or just producing theatre.
