# DEBATE-PROTOCOL — how each sprint's technology decision is made

Three subagents per sprint: **two advocates, one challenger**. Argument quality decides, not the
2:1 count. One debate per sprint, covering that sprint's headline decision with its smaller choices
bundled in.

---

## When to run it

| Trigger | Action |
|---|---|
| Start of a sprint with a headline decision in [`SPRINTS.md`](SPRINTS.md) | **Run the debate.** No stack-defining code until the ADR is committed |
| A smaller choice inside the sprint (logging crate, JSON library, test runner) | No debate. One line in the sprint's ADR under *Bundled minor choices*, with the reason |
| A committed decision is contradicted by implementation reality | **Re-run** for that decision only. Supersede the old ADR; never silently edit it |
| Sprint 15 (hardening) | No debate — nothing new is being chosen |

---

## Step 1 — frame the question

Before spawning anything, write down four things (they become the ADR header):

1. **The decision**, as a question with a verb. *"What renders terminal glyphs?"* — not *"rendering"*.
2. **The candidate slate** — pull from the sprint's row in [`SPRINTS.md`](SPRINTS.md) and the matching
   section of [`TECH-MAP.md`](TECH-MAP.md). Assign A and B; the challenger may table C.
3. **The binding constraint** — the specific cmux behaviour that must survive, named with its
   `cmux-src` path and the `cmux-study` section that documents it. This is what makes positions
   comparable instead of rhetorical.
4. **The reversal cost** — what it would take to undo this later. Cheap decisions get short debates.

## Step 2 — spawn all three in one message

All three `Agent` calls go in a **single assistant message** so they run in parallel. Use
`subagent_type: "general-purpose"`.

### Advocate A / Advocate B prompt

```
You are Advocate <A|B> in a structured technology debate for the Windows-native port of cmux
(a macOS terminal for orchestrating AI coding agents). Your job is to make the STRONGEST
HONEST case for exactly one option. You are not a neutral evaluator — the challenger agent
covers that — but you must not misrepresent facts, and a fabricated claim loses the debate
outright.

DECISION: <the question from Step 1>
YOUR OPTION: <candidate A or B>
THE OTHER ADVOCATE IS ARGUING: <the other candidate>

BINDING CONSTRAINT — the cmux behaviour that must survive this choice:
<constraint, with cmux-src path(s) and cmux-study section>

CONTEXT YOU MUST READ FIRST (read-only, never edit):
- ../cmux-study/<relevant docs>.md   — the architecture spec
- ../cmux-src/<relevant paths>       — the exact contract being ported
- ./TECH-MAP.md §<n>                 — the slate (its claims are UNVERIFIED leads)

EVIDENCE RULE — this is strict:
Use WebSearch and WebFetch for every claim about your option's current state. Do not rely on
training knowledge for version numbers, API names, licences, or project health; the knowledge
cutoff predates the present. Any version, API, licence, or maintenance claim without a fetched
URL is STRUCK from adjudication. "I recall that..." is worth nothing here.

DELIVER exactly these eight sections, in this order:

1. ONE-LINE POSITION — your option, and the single best reason, in one sentence.
2. INTEGRATION SKETCH — concretely how your option satisfies the BINDING CONSTRAINT. Name the
   specific APIs/types/crates and the cmux-src file each one replaces. Pseudocode welcome.
   Vague architecture talk is the main way advocates lose.
3. WINDOWS FLOOR — minimum Windows version and build, and what is required on the user's
   machine (runtimes, drivers, admin rights, package identity). Cite the docs.
4. LICENCE — exact licence, with URL, and whether it is GPL-3.0-or-later compatible. cmux app
   code is GPL-3-or-later; an incompatible licence is disqualifying, so say so if it is.
5. MAINTENANCE SIGNAL — latest release and its date, commit activity, open-issue trend,
   who funds or maintains it. URLs required.
6. PERFORMANCE CLAIM — one quantified claim relevant to the constraint (throughput, latency,
   memory, startup), with its source. If no credible number exists, say "no published figure"
   rather than inventing one.
7. AGENT-TESTABILITY — how the cmux control socket drives your option headlessly, so the
   Python suite in ../cmux-src/tests_v2/ can assert against it. A choice agents cannot drive
   is a dead end for this product.
8. WORST FAILURE MODE — the single most likely way your own option fails in production, stated
   plainly, plus the mitigation. Omitting this is an automatic loss; the challenger will find
   it anyway and you will have hidden it.

Be concise and specific. Tables over prose. Your whole response should read as evidence, not
persuasion.
```

### Challenger prompt

```
You are the Challenger in a structured technology debate for the Windows-native port of cmux
(a macOS terminal for orchestrating AI coding agents). Two advocates are each arguing for one
option. Your job is to find what BOTH of them are getting wrong, and — if a better option
exists — to table it.

DECISION: <the question from Step 1>
OPTION A: <candidate A>
OPTION B: <candidate B>

BINDING CONSTRAINT — the cmux behaviour that must survive this choice:
<constraint, with cmux-src path(s) and cmux-study section>

CONTEXT YOU MUST READ FIRST (read-only, never edit):
- ../cmux-study/<relevant docs>.md   — the architecture spec
- ../cmux-src/<relevant paths>       — the exact contract being ported
- ./TECH-MAP.md §<n>                 — the slate (its claims are UNVERIFIED leads)

EVIDENCE RULE — same as the advocates:
WebSearch/WebFetch every factual claim. No fetched URL, no credit. Do not rely on training
knowledge for versions, APIs, licences, or project health.

DELIVER exactly these six sections:

1. KILL SHOT ON A — the strongest concrete reason A fails this specific constraint. Not
   generic criticism: name the API gap, licence conflict, platform limit, or unmaintained
   dependency, with evidence.
2. KILL SHOT ON B — the same for B.
3. WHAT BOTH ADVOCATES WILL UNDERSTATE — the shared blind spot. Usually: a Windows version
   floor, a UAC/admin requirement, a package-identity requirement, a missing peer-credential
   or signal primitive, a GPL-3 incompatibility, or an unexercised build path.
4. OPTION C (optional) — a third option neither advocate raised. If you table one, you owe it
   the same integration sketch, Windows floor, licence, maintenance signal, and worst failure
   mode that the advocates owe theirs. A bare suggestion scores nothing.
5. IF FORCED TO SHIP MONDAY — which option you would actually pick and why. You must answer
   this. "Neither" is not available.
6. REVERSAL TRIGGER — the specific, observable evidence that should make the team reopen this
   decision after it is made. Be concrete: a benchmark threshold, an API deprecation, a
   release going stale past a named date.

You win by being right, not by being negative. If an advocate's option is genuinely correct,
say so in section 5 and spend your effort on the blind spot in section 3 — a debate where the
challenger confirms the choice and names the real risk is a successful debate.
```

## Step 3 — adjudicate

Score every surviving option 1–5 on each criterion. Struck claims (no URL) do not count. Write the
table into the ADR; a decision without a scored table is not a decision.

| # | Criterion | 1 | 5 |
|---|---|---|---|
| 1 | **Parity coverage** — can it satisfy the binding constraint at all | Needs the contract changed | Satisfies it as specified |
| 2 | **Native Windows feel** | Visibly foreign | Indistinguishable from a first-party app |
| 3 | **GPL-3 compatibility** | Blocked | Clean, verified |
| 4 | **Maintenance health** | Stale or single-maintainer | Active, funded, multiple maintainers |
| 5 | **Performance headroom** | At the limit already | Large margin over requirement |
| 6 | **Agent-testability** | Cannot be driven headlessly | Fully drivable from the control socket |
| 7 | **Runtime/bundle cost** | Heavy install, admin rights, big download | Nothing extra on a stock machine |
| 8 | **Dead-end risk** | Rewrite to escape | Swappable behind a seam |

**Criterion 3 is a gate, not a score.** Any option scoring 1 on GPL-3 compatibility is eliminated
before the rest is tallied.

### The decision rule

> **The best-argued option wins. Not the one with two advocates.**

- If the challenger's Option C scores highest, **Option C is the action.**
- If the challenger's analysis shows both A and B fail the binding constraint, the decision is
  **reframed** and the debate re-run with a corrected slate — not forced to a conclusion.
- A 2:1 split of *agents* is not a 2:1 split of *evidence*. Record the scores and the reasoning; never
  write "two of three agents preferred X" as a justification.
- Ties break toward **lower dead-end risk** (criterion 8), then toward **reuse of already-portable
  cmux code** (see the reuse inventory in [`TECH-MAP.md`](TECH-MAP.md) §1).

## Step 4 — write the ADR, then build

Copy [`DECISIONS/0000-template.md`](DECISIONS/0000-template.md) to `DECISIONS/NNNN-<slug>.md`, fill
it, append a row to [`DECISIONS/README.md`](DECISIONS/README.md). Correct any
[`TECH-MAP.md`](TECH-MAP.md) rows the debate disproved. Only then write stack-defining code.

---

## Failure modes to watch for

Read this before adjudicating — these are how the protocol degrades into theatre.

| Failure | What it looks like | Fix |
|---|---|---|
| **Rubber-stamping** | All three agents agree immediately; no kill shot lands | The slate was wrong. Re-frame with genuinely competitive candidates, or note that the choice was never contested and skip to a one-line record |
| **Unsourced confidence** | Specific version numbers, no URLs | Strike the claims. If a position collapses without them, it had no position |
| **Abstraction hedging** | "Put it behind a trait and decide later" | Only acceptable when criterion 8 is genuinely the dominant concern. Otherwise it is a deferred decision wearing a decision's clothes — the next sprint will pay for it |
| **Vote counting** | "A wins 2–1" | Not a valid outcome. Re-adjudicate on the rubric |
| **Scope bleed** | The debate drifts into the next sprint's decision | Cut it. Record the drifted question as an open item in the ADR for its own sprint |
| **Constraint drift** | An option "wins" by proposing the cmux contract change | Disqualified on criterion 1. Contracts are frozen (see [`PROMPT.md`](PROMPT.md)) |
