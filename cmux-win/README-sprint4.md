# Sprint 4 — shell integration & sidebar telemetry, as built

A shell spawned by cmux reports its cwd, git state and shell state to the sidebar on every prompt.

```
cargo build --bins
python tests_v2/test_trace5_shell_integration.py     # trace #5, 13 checks
```

## How the integration gets in

No file is written and no user file is touched. The bootstrap travels in an **environment variable**
and is run with `Invoke-Expression`:

```
powershell.exe -NoExit -Command "Invoke-Expression $env:CMUX_SHELL_BOOTSTRAP"
```

That shape is forced, not stylistic — on a **stock** Windows 11 client the effective execution policy
is `Restricted`, so no `.ps1` or `.psm1` runs at all, and Group Policy overrides
`-ExecutionPolicy Bypass`. `Restricted` still "permits individual commands", so inline text is the
only thing that always works. See [ADR 0006](../cmux-port/DECISIONS/0006-shell-integration.md).

`-NoProfile` is deliberately **not** passed: PowerShell's hook *is* `function prompt`, which replaces
rather than appends, and Starship/oh-my-posh replace it wholesale. The user's profile loads first and
the bootstrap wraps the result.

## How a shell reaches the socket

Through `cmux.exe`. The macOS integrations pipe to `nc -U` / `ncat` / `socat`; none of those exists on
Windows and none speaks named pipes. `cmux.exe` is a Job Object descendant, so `cmuxOnly` admits it.

```
cmux v1 report_pwd "C:\work\repo" --tab=<id> --panel=<id>
```

⚠️ **Values are quoted by the CLI, in Rust — never by the shell.** Quoting in PowerShell does not
survive the process boundary: an argument containing `"` is re-quoted per the C runtime rules and its
backslashes double. Values cross as separate argv elements.

## Crates

| Crate | Contents |
|---|---|
| `cmux-control-v1` | v1 tokenizer, option parser, framing, single-token rules |
| `cmux-sidebar` | Routing (`--tab`/`--panel`), per-workspace store, 30 telemetry handlers |
| `cmux-shell` | The bootstrap, launch args, spawn plan, CMD `PROMPT=` |
| `cmux-ports` | `GetExtendedTcpTable` enumeration + per-pane attribution |
| `cmux-git` | `git.exe` invocation and resolution, `ReadDirectoryChangesW` watch set |

## Parity gaps, recorded

| Gap | Why |
|---|---|
| CMD reports **cwd only** | `PROMPT` is text substitution with no execution hook. Clink would close it but uses DLL injection; deferred to sprint 14, after signing |
| Sidebar **chrome** | Sprint 8 — the telemetry and the `sidebar.get` read path are done, nothing draws it |
| Live `ports_kick` scanning | Enumeration and attribution are tested against the real kernel table, but registering a pane's shell PID needs sprint 1's PTY bound to a surface |
| `report_pr` **fetching** | The handlers land and compose in either order; nothing queries GitHub yet (sprint 6) |

## The v1 tokenizer hazard

`\n`, `\r` and `\t` are escapes inside a quoted v1 argument — and the initials of `\new`, `\repo`,
`\temp`, `\node_modules`. An unquoted path is **silently corrupted, and only sometimes**: `C:\src` and
`C:\work` come through fine. Reproduced faithfully (the macOS server tokenises identically); the fix
is at the writer, `cmux_control_v1::quote_argument`.
