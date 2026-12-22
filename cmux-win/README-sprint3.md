# Sprint 3 — the control socket, as built

`cmux-controld.exe` serves the v2 protocol over a named pipe; `cmux.exe` drives it.

```
cargo build --bins
target/debug/cmux-controld.exe --variant dev --tag demo --access-mode allow-all
target/debug/cmux.exe --socket '\.\pipe\cmux-dev-demo' new-split right --focus
target/debug/cmux.exe --socket '\.\pipe\cmux-dev-demo' list-panes
```

Exit check (26 assertions, spawns its own daemon):

```
python tests_v2/test_exit_check.py
```

## Why `--access-mode allow-all` for a shell

The default is `cmuxOnly`, which admits only processes that **descend from cmux** — proven by Job
Object membership. A `cmux.exe` launched from your own shell is not a descendant, so it is correctly
refused. That matches macOS: `cmux` is meant to run from inside a cmux pane, where it *is* a
descendant. `allow-all` exists for headless testing.

⚠️ `cmuxOnly` is **not a security boundary on Windows** — see
[ADR 0005](../cmux-port/DECISIONS/0005-control-socket-transport.md) and `PARITY.md`. The boundary is
the user account.

## Crates

| Crate | Contents |
|---|---|
| `cmux-control-wire` | Request/response format, handle refs, execution-lane classification |
| `cmux-control-auth` | Access modes, the `cmuxOnly` decision, the capability envelope |
| `cmux-control-pipe` | Named-pipe transport, per-user ACL, peer identity, `JobTree` |
| `cmux-control-server` | Overload + `timeout` replies, polling bucket, dispatch ordering |
| `cmux-control-app` | Window → Workspace → Pane → Surface, 25 handlers, accept loop, daemon |
| `cmux-cli` | `cmux.exe` — 25 verbs, `rpc`, `--json`, `--id-format` |

## Coverage

25 of the 499 methods `system.capabilities` advertises upstream. `system.capabilities` here
advertises **only what is implemented**, so an agent can tell "not here yet" from "wrong arguments".
`contracts/socket-methods.tsv` carries an `advertised` column for measuring the gap.

Not yet implemented, and why:

| Family | Blocked on |
|---|---|
| `surface.send_text` / `read_text` / `read_selection` | Sprint 1's PTY bound to a surface |
| v1 text protocol (`set_status`, `report_pwd`, …) | Sprint 4's shell integration |
| `browser.*` (104) | Sprint 7 |
| `vm.*` (73) | Sprint 10 |
| `mobile.*` (85) | Sprint 11 |
| `simulator.*` (29) | Non-goal — returns `unsupported` ([ADR 0004](../cmux-port/DECISIONS/0004-automation-surfaces.md)) |
