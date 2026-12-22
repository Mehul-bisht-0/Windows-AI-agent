# Sprint 6 — agents: hooks, teams, hibernation

Settled by [ADR 0007](../cmux-port/DECISIONS/0007-agent-process-lifecycle.md) (nested Job Object
force-kill; every signal best-effort; `CREATE_NEW_PROCESS_GROUP` **never** set).

**Status: 🟨 in progress.** Workspace: **799 tests**, 0 failures.

## Done

| Piece | Where | Tests |
|---|---|---|
| Agent registry (18 agents, 9 wrapper forms) | `cmux-agent/registry.rs` | — |
| Graceful-stop → force-kill, nested Job Objects | `cmux-agent/lifecycle.rs` | |
| Hibernation eligibility + wake | `cmux-agent/hibernation.rs` | 106 total |
| **Launch-argument sanitizer** | `cmux-agent/sanitize.rs` | |
| **Hook-session store** | `cmux-agent/sessions.rs` | |
| Feed store, item model, ingress lane, workstream identity | `cmux-feed` (S5) | 75 |
| All 7 `feed.*` + 4 `notification.feed.*` methods | `cmux-control-app/feed.rs` (S5) | 82 |

### The launch sanitizer

The security-relevant piece. `docs/agent-hooks.md` states the rule: *preserves model, sandbox, config
and cwd flags; drops prompts, credentials, old session selectors and noninteractive commands*. Three
failure modes it exists to prevent, each with its own test:

1. **Leaking a secret** — `--api-key sk-…` must not reach a store file on disk or a PTY on resume.
2. **Re-running a task** — a replayed prompt makes the agent redo the work instead of continuing.
3. **Resuming the wrong session** — a stale `--resume <old-id>` would override the id cmux restores.

The hard part is deciding whether the token after an option is *that option's value* or *the user's
prompt*. The Swift engine's two bounded heuristics are ported exactly:

```
 --sandbox strict --model     ← "strict" is bounded by a following option  → a value
 --sandbox a,b                ← a comma list                               → a value
 --sandbox please do the thing← unbounded trailing words                   → a PROMPT, dropped
```

Unknown flags are **kept**, one token wide. Dropping them would silently discard settings the user
chose; keeping them cannot leak a prompt because the following token is never absorbed.

### The hook-session store

`~/.cmuxterm/<agent>-hook-sessions.json`. Two things in it are subtler than they look:

**Staleness is judged per *surface*, not per workspace.** cmux issue
[#5908](https://github.com/manaflow-ai/cmux/issues/5908): fork a conversation into a split and the
single workspace slot now points at the split's session, so a late hook from the original pane can no
longer be proved stale. Hence two indices, and `is_stale` consults the surface one.

**A superseded record stays on disk but stops being a live claimant.** A hook retrying against a
replaced session still needs its record to exist so the retry can be answered — but it must not look
like a second live session for the same pane. `live_sessions()` respects that boundary; `record()`
deliberately does not.

Also: the index keys on `stable_surface_id`, **not** `surface_id`. Runtime surface ids are re-minted
when a session is restored, so an index on the runtime id would miss every record after a relaunch.

### What this unblocked

`feed.jump` now resolves a workstream to the surface its agent actually runs on, reading a real store
file — the one caveat sprint 5 had to record as `resolved_agent_surface: false`. Legacy
`<agent>-<session>` ids resolve too, and **fail closed** when ambiguous: given `hermes-agent-abc`,
both `hermes` + `agent-abc` and `hermes-agent` + `abc` are readings, and if they name *different*
surfaces the answer is nothing. Jumping to the wrong agent's pane is worse than not jumping.

## Not done

- **Hook wrappers for the 20 agents.** `cmux hooks setup [<agent>]` and the per-agent config writers
  (`~/.codex/hooks.json`, `~/.gemini/settings.json`, …). The registry and the 9 wrapper forms exist;
  the writers do not.
- **Spool and ordered forwarder.** `cmux_feed::lane` is the admission policy they need and is done
  (bounded classes, per-key FIFO, the 8-selection priority burst cap); the spool file and the
  forwarder loop around it are not written.
- **`agent.hook.barrier`** — the synchronous 125 s PermissionRequest wait.
- **Releasing a blocked agent.** `FeedWaiterRegistry.swift` coordinates several retrying hooks onto
  one reply, with supersede and invalidate rules keyed on an agent session. Until it exists, every
  `feed.*.reply` honestly reports `agent_released: false`.
- **`cmux claude-teams`** spawning teammates as native splits, and its sanitizer policy — the only
  policy that needs the post-prompt-boundary *recovery* scan, which is not ported (the port ends the
  scan instead, which is strictly more conservative).
- **Per-agent sanitizer policies.** The engine is done and the conservative default is wired; the
  ~2,000 lines of per-agent policy data in `AgentLaunchSanitizer*.swift` are not transcribed.

## Exit check

Trace **#6** (Claude asks permission → Feed card → Allow → reply reaches Claude) is **not** achievable
yet and is not claimed: it needs a real `claude` session and the hook wrappers. The Feed half is
proven in sprint 5's exit check — a card lands, raises a notification, converges on retries, and a
second reply cannot re-grant permission.
