# Build a Windows-native cmux

> Hand this file to the agent that will do the work. It is written to be read cold, with no prior
> conversation context.

## Mission

**cmux** is a native macOS terminal for orchestrating many AI coding agents in parallel — workspaces,
split panes, notification rings, an embedded browser with a ~100-verb automation API, a `cmux` CLI
over a control socket, agent hooks and hibernation, SSH workspaces, Cloud VMs, and an iOS companion.
It is Swift + AppKit/SwiftUI around libghostty, and it runs on nothing but macOS.

**Build `cmux-win/`: the same product, native to Windows, at full feature parity.**

Not a port of the Swift source — a reimplementation of the *product* against cmux's frozen behavioural
contracts, using Windows and cross-platform technology chosen by evidence.

## Where things are

Paths are relative to the folder containing this file (`cmux-port/`).

| Path | What | Access |
|---|---|---|
| `../cmux-src/` | Full clone of `manaflow-ai/cmux` @ `41af701` (~23,400 files) | **READ-ONLY.** Never edit. Never try to build it — it needs macOS 14+ and Xcode 26 |
| `../cmux-study/` | 12 analysis docs (`00-overview.md` … `11-reading-order.md`) | **READ-ONLY.** This is the spec |
| `../cmux-win/` | What you are building | Yours. Create it |
| `./SPRINTS.md` | The 16-sprint ladder; status table at the top | You update it |
| `./PARITY.md` | Feature matrix — the scoreboard | You update it |
| `./TECH-MAP.md` | Apple API → Windows candidate slates; **reuse inventory in §1** | You correct it when a debate disproves a row |
| `./DEBATE-PROTOCOL.md` | How each sprint's decision gets made | Follow it |
| `./DECISIONS/` | One ADR per decision | You write them |

## Ground truth, in order

1. **`../cmux-study/*.md`** — the architecture spec. Start here for *what* a subsystem does.
2. **`../cmux-src/<path>`** — for the exact contract: method names, param spellings, event shapes,
   sequencing. The study docs cite file:line; go read the real thing before implementing against it.
3. **The live web** — for everything about Windows technology. Your training data predates the
   present; **library versions, API names, licences and project health must be fetched, not recalled.**
   An unsourced version claim is not evidence (see [`DEBATE-PROTOCOL.md`](DEBATE-PROTOCOL.md)).

Where the study docs and the source disagree, **the source wins** — and fix the study doc's claim in
your ADR. One such error is already known and corrected in [`TECH-MAP.md`](TECH-MAP.md) §1: the docs
imply `cmux-tui/crates/cmux-pty` has Windows support, but it ships only `src/macos.rs`. There is no
ConPTY path. Expect more of these.

## Hard constraints

### Licence

`../cmux-src/LICENSE` is **GPL-3.0-or-later** for app code. Every dependency must clear that gate
before it is scored on anything else — see [`TECH-MAP.md`](TECH-MAP.md) §0. Separately: the server
directories (`web/`, `workers/{ci-artifacts,iroh-v2,presence}`, `services/iroh-relay-minter`,
`cmux-tui/relays/cloudflare-do`) are **BUSL-1.1** — do not vendor that code into a GPL-3 client.

### Platform floor

**Windows 10 22H2** minimum, Windows 11 target. That floor is chosen because ConPTY (1809), AF_UNIX
(1803), `Windows.Graphics.Capture` (1803) and the Windows App SDK (1809) are all present below it.
If a decision needs a higher floor, raise it in that ADR with the justification.

### Frozen contracts

These are the compatibility surface that agents, scripts, hooks and the iOS app depend on. They are
**ported, not redesigned.** An option that "wins" by proposing a contract change is disqualified.

- **Socket method names and namespaces** — study [02](../cmux-study/02-interface.md) §3.
- **Parameter casing: `snake_case`.** camelCase aliases are *rejected*, not accepted-and-normalised.
- **Ref format** — `window:N`, `workspace:N`, `pane:N`, `surface:N`, plus the UUID mode and
  `--id-format refs|uuids|both`.
- **CLI verb spellings** — `../cmux-src/docs/cli-contract.md`, `docs/cli-command-tree.txt`.
- **`cmux.json` schema** — `../cmux-src/web/data/cmux.schema.json`.
- **Event stream shape** — NDJSON with `seq`/`boot_id`, `../cmux-src/docs/events.md`.
- **v1 text protocol** for sidebar telemetry (`set_status`, `report_pwd`, …).
- **Wire schemas** — `../cmux-src/schemas/` (control-plane, deeplinks, terminal-sizing fixtures).

### Keyboard mapping

⌘→Ctrl, ⌥→Alt, as a default. Resolve collisions with Windows-reserved chords (Win+*, Alt+Tab,
Ctrl+Shift+Esc, Ctrl+Alt+Del) **once, in the sprint-2 ADR**, not ad hoc per shortcut. Source of truth
for the action set: `../cmux-src/Packages/macOS/CmuxSettings/.../ShortcutAction.swift` and
`web/data/cmux-shortcuts.ts`.

### Behaviour policies carried over

- Socket commands **never steal focus** unless they are explicit focus commands
  (`../cmux-src/skills/cmux-socket-policy/SKILL.md`).
- The CLI path and the GUI path for the same action **converge on one implementation** — e.g.
  `surface.split` and the split-right shortcut (`skills/cmux-shared-behavior`).
- Remote relay is **default-deny** (`RemoteRelayCommandPolicy`).
- High-frequency telemetry runs **off the UI thread**; main-thread work has a 10 s deadline and
  replies `overloaded` past it.
- Tests: **commit the failing regression test first, then the fix**
  (`skills/cmux-testing/SKILL.md`).

## Technology substitution mandate

Replace every Apple framework with Windows-native or cross-platform technology chosen through the
debate protocol. **Do not pick based on what is vendored in `cmux-src`** — research what is actually
best on Windows today.

With one important exception: a large part of cmux **is already cross-platform**, and reusing it is
often the strongest argument available. Before replacing anything, check the reuse inventory in
[`TECH-MAP.md`](TECH-MAP.md) §1 — the Rust `cmux-tui` crates (mux model, CDP client, userspace
WireGuard, Noise transports, VT engine), the Go remote daemon (which runs on the *remote* host and
needs no port at all), `agent-chat`, `coderouter`, `vault`, the nucleo fuzzy matcher, and every wire
contract and agent skill. "Reuse the Rust crate that already does this" is a legitimate — frequently
winning — position.

## How decisions get made

Per sprint, **one** debate: two advocates for competing options, one challenger arguing the downside
of both and free to table a third. All three spawned in parallel in a single message. Full procedure,
including copy-ready prompts for each role and the eight-criterion adjudication rubric, is in
[`DEBATE-PROTOCOL.md`](DEBATE-PROTOCOL.md).

Three rules that matter most:

1. **Evidence or silence.** Every claim about a library's version, API, licence or health needs a
   fetched URL. Unsourced claims are struck before scoring.
2. **The best argument wins, not the majority.** If the challenger's Option C scores highest, Option C
   is what you build. Never write "two of three agents preferred X" as a justification.
3. **No stack-defining code before the ADR is committed.** Throwaway prototypes *as debate evidence*
   are encouraged.

Smaller choices — logging, JSON, test runner — get one line in the sprint's ADR under *Bundled minor
choices*. Do not debate them.

## The sprint loop

Work in small sprints. [`SPRINTS.md`](SPRINTS.md) defines sixteen, each with inputs, a headline
decision, an artifact and a **runnable** exit check. Check its status table to find where you are.

For each sprint, in order:

1. **Frame** — read the sprint's inputs (study doc sections *and* the `cmux-src` paths). Write the
   decision as a question, the candidate slate, the binding constraint with its path, and the
   reversal cost.
2. **Debate** — three agents in one message, per [`DEBATE-PROTOCOL.md`](DEBATE-PROTOCOL.md).
3. **Adjudicate and record** — score the rubric, write `DECISIONS/NNNN-<slug>.md` from the template,
   append to `DECISIONS/README.md`, correct any `TECH-MAP.md` row the debate disproved.
4. **Implement** — build the sprint's artifact. Failing test first, then the code.
5. **Verify and close** — run the exit check. Update the `PARITY.md` rows and the `SPRINTS.md` status.
   **A sprint with a red exit check is not done**: fix it, or mark it `⏸️ deferred` with a written
   reason and the sprint that will pick it up.

Report at each sprint boundary: what was decided and on what evidence, what was built, what the exit
check actually printed, what is now unblocked, and anything deferred. State failures plainly — a red
check reported honestly is worth more than a green one that was never run.

## Definition of done

The product ships when all of these hold:

1. **All ten acceptance traces pass** on a clean Windows machine. They are the end-to-end definition of
   the product, listed in [`cmux-study/11-reading-order.md`](../cmux-study/11-reading-order.md) and
   tracked in [`PARITY.md`](PARITY.md) §10 — from `cmux notify` lighting a ring, through Claude asking
   permission and getting an answer from the Feed, to `cmux vm new` and the phone sending a chat
   message.
2. **`PARITY.md` has no `todo` or `unknown` rows.** Every `substituted` and `non-goal` row carries a
   written reason.
3. **The Python socket suite runs green** — `../cmux-src/tests_v2/` with only its transport layer
   changed. If an assertion needs editing, you have drifted from a frozen contract; fix the code, not
   the test.
4. **Every CLI family in study [02](../cmux-study/02-interface.md) §2 responds**, and no socket
   namespace returns "unimplemented" without a `PARITY.md` row explaining why.
5. **It installs and updates** on a clean Windows 11 VM without SmartScreen blocking, across the
   stable/nightly/RC channels.

## Anti-patterns

| Don't | Why |
|---|---|
| Ship a web app in a window | cmux is explicitly *not* Electron. A webview-chrome shell needs to win the rubric on its merits, not arrive by default |
| Mark a feature `done` with a stub behind it | `PARITY.md` is the scoreboard; a false row corrupts every later decision that reads it |
| Normalise camelCase params "to be helpful" | The contract says rejected. Agents depend on the strictness |
| Redesign a contract because the Windows idiom differs | Disqualifying. Absorb the difference in the implementation |
| Let a debate drift into the next sprint's decision | Cut it, record the drifted question as an open item in the ADR for its own sprint |
| Decide from memory because a search felt slow | Your knowledge of the Windows ecosystem has a cutoff. Fetch |
| Edit `cmux-src/` or `cmux-study/` | They are the oracle. A modified oracle is no oracle |
| Build sprint N+1 because N's exit check is "nearly" green | Nearly-green checks compound into an unshippable tree |

## Start here

1. Read [`cmux-study/00-overview.md`](../cmux-study/00-overview.md) and
   [`02-interface.md`](../cmux-study/02-interface.md) end to end. They are the product.
2. Read [`SPRINTS.md`](SPRINTS.md), [`TECH-MAP.md`](TECH-MAP.md) §§0–2, and
   [`DEBATE-PROTOCOL.md`](DEBATE-PROTOCOL.md).
3. Begin **Sprint 0 — Recon & contract extraction**. Its headline decision is the host language and UI
   shell; its binding constraint is that the shell must host both a GPU swap-chain surface and a
   WebView2 control as native child surfaces, because cmux re-parents terminals and webviews into a
   portal layer above its declarative view tree.

Sprint 0 writes no product code beyond a skeleton that opens a window. Extract the contracts first —
every sprint after it needs an oracle to diff against.
