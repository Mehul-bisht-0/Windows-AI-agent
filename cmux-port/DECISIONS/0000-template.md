# ADR NNNN — <decision as a question with a verb>

- **Sprint:** <n> — <sprint name>
- **Date:** <YYYY-MM-DD>
- **Status:** proposed | accepted | superseded by ADR `<NNNN>`
- **Reversal cost:** low | medium | high — <one line on what undoing this would take>

## Binding constraint

The cmux behaviour that must survive this choice.

- **What:** <the behaviour>
- **Where:** `cmux-src/<path>` — <the type/function that implements it>
- **Spec:** [`cmux-study/<doc>.md`](../../cmux-study/<doc>.md) §<section>

## Candidate slate

| | Option | Argued by |
|---|---|---|
| A | <option> | Advocate A |
| B | <option> | Advocate B |
| C | <option, if the challenger tabled one> | Challenger |

---

## Positions

### Advocate A — <option>

| | |
|---|---|
| **Position** | <one line> |
| **Integration** | <how it satisfies the binding constraint; the APIs and the cmux-src files they replace> |
| **Windows floor** | <min version/build; runtimes, drivers, admin, package identity> |
| **Licence** | <licence> — GPL-3 compatible: yes/no — <url> |
| **Maintenance** | <latest release + date, activity> — <url> |
| **Performance** | <quantified claim> — <source, or "no published figure"> |
| **Agent-testability** | <how the control socket drives it headlessly> |
| **Worst failure** | <failure mode> → <mitigation> |
| **Struck claims** | <any claim discarded for lacking a source, or "none"> |

### Advocate B — <option>

<same table>

### Challenger

| | |
|---|---|
| **Kill shot on A** | <concrete failure against the binding constraint, with evidence> |
| **Kill shot on B** | <same> |
| **Shared blind spot** | <what both understated> |
| **Option C** | <tabled option with its own integration / floor / licence / maintenance / failure mode, or "none tabled"> |
| **If forced to ship Monday** | <the pick and why> |
| **Reversal trigger** | <the observable evidence that should reopen this> |
| **Struck claims** | <...> |

---

## Adjudication

Criterion 3 is a **gate**: an option scoring 1 is eliminated before the rest is tallied.

| Criterion | A | B | C | Reasoning |
|---|---|---|---|---|
| 1. Parity coverage | | | | |
| 2. Native Windows feel | | | | |
| 3. GPL-3 compatibility *(gate)* | | | | |
| 4. Maintenance health | | | | |
| 5. Performance headroom | | | | |
| 6. Agent-testability | | | | |
| 7. Runtime/bundle cost | | | | |
| 8. Dead-end risk | | | | |
| **Total** | | | | |

## Decision

**<chosen option>.**

<Two or three sentences on why this option's argument was strongest — on the evidence, not on how many
agents backed it. If the challenger's Option C won, say so plainly.>

### Rejected

| Option | Killing reason |
|---|---|
| <option> | <the specific reason, not "scored lower"> |

### Bundled minor choices

Decided without debate, per [`DEBATE-PROTOCOL.md`](../DEBATE-PROTOCOL.md).

| Choice | Picked | Why |
|---|---|---|
| | | |

## Consequences

- **Enables:** <what this unblocks>
- **Constrains:** <which later sprints are now limited, cross-referenced in [`SPRINTS.md`](../SPRINTS.md) §Cross-sprint couplings>
- **Debt taken on:** <what we knowingly accepted>
- **Reversal trigger:** <restate the challenger's trigger, or a better one>

## Corrections to TECH-MAP

Rows this debate disproved, and the fix applied to [`TECH-MAP.md`](../TECH-MAP.md).

| Row | Was | Actually |
|---|---|---|
| | | |
