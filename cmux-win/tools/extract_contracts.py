#!/usr/bin/env python3
"""Extract cmux's frozen behavioural contracts from the read-only macOS source.

Sprint 0 artifact generator. Produces cmux-win/contracts/ from ../cmux-src/.
Re-runnable: if cmux-src is ever updated, re-run and diff to detect contract drift.

Usage:  python tools/extract_contracts.py [--src ../cmux-src] [--out contracts]
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import sys
from collections import Counter, defaultdict

# --- socket method discovery -------------------------------------------------

# Dispatch in the coordinator and TerminalController is `case "ns.method":`.
METHOD_CASE = re.compile(r'case\s+"([a-z][A-Za-z0-9]*(?:\.[a-z_][a-z_0-9]*)+)"')

# ...but not all of it. `surface.read_selection` is dispatched by an early-return
# `if request.method == "surface.read_selection"` in TerminalController.swift and
# TerminalController+ControlSocketAsync.swift, so a `case`-only scan missed it entirely and the
# catalogue was short. Any `method == "ns.verb"` comparison names a real method too.
METHOD_EQUALITY = re.compile(
    r'method(?:\.lowercased\(\))?\s*==\s*"([a-z][A-Za-z0-9]*(?:\.[a-z_][a-z_0-9]*)+)"'
)

# The execution-policy and read-plane sets are themselves authoritative: a name cannot be assigned a
# lane or a rate-limit bucket unless it is a method. This is the cross-check that caught the gap.
POLICY_SET_NAMES = (
    "socketWorkerMethods",
    "mainThreadCallableSocketWorkerMethods",
    "pollingMethods",
    "readSnapshotMethods",
)

# `system.capabilities` advertises the supported method list, so it is the published contract and the
# single best oracle for "must exist". It is a subset: unadvertised probes (`debug.*`) are dispatched
# without appearing here.
CAPABILITIES_FILE = os.path.join("Sources", "TerminalController+Capabilities.swift")
DOTTED_NAME = re.compile(r'"([a-z][A-Za-z0-9]*(?:\.[a-z_][a-z_0-9]*)+)"')


def advertised_methods(src: str) -> set[str]:
    """The methods `system.capabilities` publishes."""
    path = os.path.join(src, CAPABILITIES_FILE)
    if not os.path.isfile(path):
        sys.exit(f"missing expected capabilities source: {path}")
    with open(path, encoding="utf-8", errors="ignore") as fh:
        return set(DOTTED_NAME.findall(fh.read()))


def event_topics(src: str) -> set[str]:
    """The canonical event topics from `docs/events.md`.

    Events share the dotted shape and several share a namespace with a method (`pane.created` the
    event vs `pane.create` the method), so they are excluded explicitly rather than by pattern.
    A name that is *both* — `feed.push` is a fire-and-forget method and an event topic — stays a
    method, because the capabilities list and the policy sets take precedence.
    """
    path = os.path.join(src, "docs", "events.md")
    if not os.path.isfile(path):
        return set()
    with open(path, encoding="utf-8", errors="ignore") as fh:
        return set(re.findall(r"`([a-z][A-Za-z0-9]*(?:\.[a-z_][a-z_0-9]*)+)`", fh.read()))

# Namespaces that look like methods but are not: bundle identifiers, event
# names and wire-version tags all share the dotted shape.
NOT_METHOD_NAMESPACES = {"com", "dev"}
NOT_METHOD_EXACT = {"cmux.cloudvm", "cmux.mobileconnect", "error.v1"}


def discover_methods(src: str) -> set[str]:
    # Scanning all of `Sources/` was wrong: the device-link and mobile EVENT routers
    # (`Sources/Devices/DeviceLinkTerminalEvents.swift`, `Sources/Mobile/MobileHostService.swift`)
    # dispatch event *topics* with the same `case "ns.verb":` shape, so `terminal.bytes` and
    # `terminal.updated` — which are topics, not methods — were being catalogued as methods.
    #
    # Restrict to the actual control-socket dispatchers: the whole CmuxControlSocket package, plus
    # TerminalController and its extensions. `mobile.*` methods live in the package's
    # `Coordinator/MobileHost/`, so nothing real is lost.
    found: set[str] = set()
    package_root = os.path.join(src, "Packages", "macOS", "CmuxControlSocket")
    if not os.path.isdir(package_root):
        sys.exit(f"missing expected source root: {package_root}")
    paths = []
    for dirpath, _dirnames, filenames in os.walk(package_root):
        paths += [os.path.join(dirpath, fn) for fn in filenames if fn.endswith(".swift")]
    sources = os.path.join(src, "Sources")
    if not os.path.isdir(sources):
        sys.exit(f"missing expected source root: {sources}")
    paths += [
        os.path.join(sources, fn)
        for fn in os.listdir(sources)
        if fn.startswith("TerminalController") and fn.endswith(".swift")
    ]
    for path in paths:
        with open(path, encoding="utf-8", errors="ignore") as fh:
            text = fh.read()
        found.update(METHOD_CASE.findall(text))
        found.update(METHOD_EQUALITY.findall(text))
    return {
        m
        for m in found
        if m.split(".")[0] not in NOT_METHOD_NAMESPACES
        and m not in NOT_METHOD_EXACT
        and not m.endswith(".v1")  # account.changed.v1 etc. are event names
    }


# --- execution-policy lanes --------------------------------------------------

SET_DECL = re.compile(r"static\s+(?:private\s+)?let\s+(\w+)\s*:\s*Set<String>\s*=")


def extract_sets(path: str) -> dict[str, list[str]]:
    """Pull every `static let X: Set<String> = [...]` body by bracket matching."""
    with open(path, encoding="utf-8") as fh:
        lines = fh.read().split("\n")
    out: dict[str, list[str]] = {}
    for idx, line in enumerate(lines):
        m = SET_DECL.search(line)
        if not m:
            continue
        depth, started, buf = 0, False, []
        for cur in lines[idx:]:
            buf.append(cur)
            depth += cur.count("[") - cur.count("]")
            if "[" in cur:
                started = True
            if started and depth <= 0:
                break
        out[m.group(1)] = re.findall(r'"([^"]+)"', "\n".join(buf))
    return out


# --- agent integrations -------------------------------------------------------

# `docs/agent-hooks.md` §"Environment overrides" is a markdown table:
#   | Agent | Config directory override | Disable cmux hooks for one process |
# The third column names the per-agent opt-out variable. That spelling is wire contract: a user sets
# it and every integration has to honour the same name.
AGENT_DISABLE_VAR = re.compile(r"`(CMUX_[A-Z0-9]+_HOOKS_DISABLED)")


def extract_agents(src: str) -> list[tuple[str, str, str]]:
    """Agents from the environment-overrides table: (agent, config_override, disable_var)."""
    path = os.path.join(src, "docs", "agent-hooks.md")
    if not os.path.isfile(path):
        sys.exit(f"missing expected doc: {path}")
    with open(path, encoding="utf-8") as fh:
        lines = fh.read().split(chr(10))
    rows: list[tuple[str, str, str]] = []
    in_table = False
    for line in lines:
        if line.startswith("| Agent | Config directory override |"):
            in_table = True
            continue
        if not in_table:
            continue
        if not line.startswith("|"):
            break
        cells = [c.strip() for c in line.strip().strip("|").split("|")]
        if len(cells) < 3 or set(cells[0]) <= set("- "):
            continue
        disable = AGENT_DISABLE_VAR.search(cells[2])
        if not disable:
            continue
        override = cells[1] if cells[1].lower() != "none" else ""
        rows.append((cells[0], override, disable.group(1)))
    return rows


def extract_wrappers(src: str) -> list[tuple[str, str]]:
    """Launch wrappers in `Resources/bin/`: (name, interpreter).

    The count matters. `SPRINTS.md` §6 says "`cmux-claude-wrapper` and the other ~19 wrappers"; that
    is wrong. There are far fewer wrappers than integrations, because most agents are integrated by
    writing a hook *configuration file* via `cmux hooks <agent> install`, not by shadowing the binary.
    """
    path = os.path.join(src, "Resources", "bin")
    if not os.path.isdir(path):
        return []
    # A wrapper either ends in `-wrapper`, or is a bare agent name that shadows the real binary on
    # PATH (`grok`, `muse`, `agy`).
    shims = {"grok", "muse", "agy"}
    out = []
    for name in sorted(os.listdir(path)):
        full = os.path.join(path, name)
        if not os.path.isfile(full):
            continue
        if not (name.endswith("-wrapper") or name in shims):
            continue
        with open(full, encoding="utf-8", errors="ignore") as fh:
            first = fh.readline().strip()
        interpreter = first[2:].strip() if first.startswith("#!") else ""
        out.append((name, interpreter))
    return out


# --- keyboard shortcuts ------------------------------------------------------

SHORTCUT_ENTRY = re.compile(r'id:\s*"([A-Za-z0-9_]+)"\s*,\s*combos:\s*(\[\[.*?\]\])', re.S)

# macOS has THREE chord modifiers; Windows has TWO. This is the core conflict.
MOD_MAP = {"⌘": "Ctrl", "⌥": "Alt", "⇧": "Shift", "⌃": "Ctrl"}
MOD_NAMES = {"⌘": "Cmd", "⌥": "Option", "⇧": "Shift", "⌃": "Control"}

# Chords the OS or shell claims first; an app binding here is unreliable.
WINDOWS_RESERVED = {
    "Ctrl+Shift+Esc",   # Task Manager
    "Ctrl+Alt+Delete",  # secure attention sequence
    "Alt+Tab",
    "Alt+F4",
    "Ctrl+Alt+Tab",
    "Ctrl+Shift+N",     # claimed by Explorer (new folder) when it has focus
}


def extract_shortcuts(src: str) -> list[dict]:
    path = os.path.join(src, "web", "data", "cmux-shortcuts.ts")
    with open(path, encoding="utf-8") as fh:
        text = fh.read()
    out = []
    for sid, combos_raw in SHORTCUT_ENTRY.findall(text):
        combos = re.findall(r'\[((?:\s*"[^"]*"\s*,?)+)\]', combos_raw)
        for combo in combos:
            keys = re.findall(r'"([^"]*)"', combo)
            if not keys:
                continue
            mods = [k for k in keys if k in MOD_MAP]
            base = [k for k in keys if k not in MOD_MAP]
            win = sorted({MOD_MAP[m] for m in mods}, key=["Ctrl", "Alt", "Shift"].index)
            out.append(
                {
                    "id": sid,
                    "mac": "".join(keys),
                    "mac_mods": [MOD_NAMES[m] for m in mods],
                    "key": "".join(base),
                    "windows": "+".join(win + base) if base else "+".join(win),
                }
            )
    return out


def shortcut_collisions(shortcuts: list[dict]) -> list[tuple[str, list[dict]]]:
    by_win: dict[str, list[dict]] = defaultdict(list)
    for s in shortcuts:
        if s["key"]:
            by_win[s["windows"]].append(s)
    return [
        (combo, entries)
        for combo, entries in sorted(by_win.items())
        if len({e["id"] for e in entries}) > 1
    ]


def classify_collision(entries: list[dict]) -> str:
    """Port-induced vs pre-existing.

    If the macOS combos differ, the clash is created by squeezing three Mac
    modifiers into Windows' two and MUST be resolved. If they are identical,
    the actions already shared a chord on macOS and are disambiguated by
    context (focused pane type), so they port unchanged.
    """
    return "port-induced" if len({e["mac"] for e in entries}) > 1 else "pre-existing-context-scoped"


# --- CLI command tree --------------------------------------------------------


def extract_cli(src: str) -> tuple[list[str], list[str]]:
    path = os.path.join(src, "docs", "cli-command-tree.txt")
    public, internal = [], []
    with open(path, encoding="utf-8") as fh:
        for line in fh:
            if not line.startswith("command "):
                continue
            name = line[len("command ") :].split("  aliases")[0].strip()
            (internal if name.startswith("__") else public).append(name)
    return public, internal


# --- main --------------------------------------------------------------------


def main() -> None:
    ap = argparse.ArgumentParser()
    here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    ap.add_argument("--src", default=os.path.join(os.path.dirname(here), "cmux-src"))
    ap.add_argument("--out", default=os.path.join(here, "contracts"))
    args = ap.parse_args()
    src, out = args.src, args.out
    os.makedirs(out, exist_ok=True)

    methods = discover_methods(src)
    policy_path = os.path.join(
        src,
        "Packages/macOS/CmuxControlSocket/Sources/CmuxControlSocket/Wire",
        "ControlCommandExecutionPolicy.swift",
    )
    sets = extract_sets(policy_path)
    read_plane_path = os.path.join(
        src,
        "Packages/macOS/CmuxControlSocket/Sources/CmuxControlSocket/Wire",
        "ControlCommandExecutionPolicy+ReadPlane.swift",
    )
    sets.update(extract_sets(read_plane_path))
    worker = set(sets.get("socketWorkerMethods", []))
    callable_ = set(sets.get("mainThreadCallableSocketWorkerMethods", []))
    worker_prefixes = ("vm.", "remotes.", "aiAccounts.", "coderouter.")

    # Cross-check: a name cannot carry a lane or a rate-limit bucket unless it is a method, so every
    # dotted entry in those sets must already have been discovered. This is what caught
    # `surface.read_selection` missing — it is dispatched by `if method ==` rather than `case`, so
    # the dispatch scan alone never saw it. Union rather than assert: the sets are the better oracle.
    from_policy_sets = {
        name
        for set_name in POLICY_SET_NAMES
        for name in sets.get(set_name, [])
        if "." in name
    }
    advertised = advertised_methods(src)
    topics = event_topics(src)

    # Authoritative by construction; a name here is a method whatever the dispatch scan saw.
    #
    # `events.stream` is deliberately added: `docs/events.md` calls it "the v2 method
# `events.stream`", but it is dispatched by `CmuxEventStream.swift` (outside the coordinator) and
    # it is not advertised in capabilities, so neither oracle sees it. It is also the one method that
    # takes over its connection — "no commands on that connection after `events.stream`".
    #
    # `socket.v2` is NOT a method: events.md lists it as a `source` label alongside
    # `notification.store`. Same for the other topic-only names, which the exclusion below drops.
    authoritative = (advertised | from_policy_sets | {"events.stream"}) - {"socket.v2"}
    undiscovered = sorted(authoritative - methods)
    if undiscovered:
        print(f"note: {len(undiscovered)} method(s) the dispatch scan missed: {undiscovered}")

    # Dispatch-scan names that are documented event topics and are not independently vouched for are
    # topics, not methods.
    misread = sorted((methods & topics) - authoritative)
    if misread:
        print(f"note: {len(misread)} event topic(s) excluded from the method set: {misread}")

    methods = (methods | authoritative) - set(misread)
    unadvertised = sorted(m for m in methods if m not in advertised)

    def lane(m: str) -> tuple[str, bool]:
        if m.startswith(worker_prefixes) or m in worker:
            return "socketWorker", m in callable_
        return "mainActor", False

    # socket-methods.tsv
    rows = []
    for m in sorted(methods):
        ln, mtc = lane(m)
        rows.append((m, m.split(".")[0], ln, "yes" if mtc else "no", "yes" if m in advertised else "no"))
    with open(os.path.join(out, "socket-methods.tsv"), "w", encoding="utf-8", newline="\n") as fh:
        fh.write("method\tnamespace\tlane\tmain_thread_callable\n")
        for r in rows:
            fh.write("\t".join(r) + "\n")

    ns_counts = Counter(r[1] for r in rows)
    worker_count = sum(1 for r in rows if r[2] == "socketWorker")

    # v1 commands.
    #
    # `socketWorkerV1Commands` is not a literal set in the Swift — it is the union of eight group
    # sets plus the literal `["ping", "screenshot"]`, so `extract_sets` cannot see it and the two
    # literals must be added here by hand. `screenshot` belongs to no group and was missing from the
    # catalogue entirely until this was fixed.
    #
    # `mainThreadCallableSocketWorkerV1Commands` is a SUBSET of the worker set, not a sibling group.
    # Emitting it as a ninth group produced a row per (command, set) pair: 46 commands appeared
    # twice, the file reported 97 rows for 51 distinct commands, and `summary.json` reported that
    # 97 as a command count. One row per command with an explicit lane column instead.
    v1_group_names = [
        "sidebarTelemetryV1Commands",
        "notificationV1Commands",
        "agentJournalV1Commands",
        "terminalReadV1Commands",
        "diagnosticReadV1Commands",
        "resolutionReadV1Commands",
        "terminalSendV1Commands",
        "configurationMutationV1Commands",
    ]
    V1_LITERAL_WORKER = ["ping", "screenshot"]

    v1_group_of: dict[str, str] = {}
    for name in v1_group_names:
        for cmd in sets.get(name, []):
            v1_group_of.setdefault(cmd, name)
    for cmd in V1_LITERAL_WORKER:
        v1_group_of.setdefault(cmd, "literal")

    v1_callable = set(sets.get("mainThreadCallableSocketWorkerV1Commands", []))
    # The Swift documents this as an invariant; assert it rather than trusting it.
    orphans = sorted(v1_callable - set(v1_group_of))
    assert not orphans, f"mainThreadCallable v1 commands outside the worker set: {orphans}"

    v1_rows = [
        (cmd, v1_group_of[cmd], "socketWorker", "yes" if cmd in v1_callable else "no")
        for cmd in sorted(v1_group_of)
    ]
    with open(os.path.join(out, "v1-commands.tsv"), "w", encoding="utf-8", newline="\n") as fh:
        fh.write("command\tgroup\tlane\tmain_thread_callable\n")
        for row in v1_rows:
            fh.write("\t".join(row) + "\n")

    # CLI
    public, internal = extract_cli(src)
    with open(os.path.join(out, "cli-commands.txt"), "w", encoding="utf-8", newline="\n") as fh:
        fh.write("\n".join(public) + "\n")

    # shortcuts
    shortcuts = extract_shortcuts(src)
    collisions = shortcut_collisions(shortcuts)
    with open(os.path.join(out, "shortcuts.tsv"), "w", encoding="utf-8", newline="\n") as fh:
        fh.write("action_id\tmac_combo\tmac_modifiers\tkey\tnaive_windows\n")
        for s in shortcuts:
            fh.write(
                f"{s['id']}\t{s['mac']}\t{'+'.join(s['mac_mods'])}\t{s['key']}\t{s['windows']}\n"
            )

    # agent integrations
    agents = extract_agents(src)
    with open(os.path.join(out, "agents.tsv"), "w", encoding="utf-8", newline=chr(10)) as fh:
        fh.write(chr(9).join(["agent", "config_override", "disable_var"]) + chr(10))
        for row in agents:
            fh.write(chr(9).join(row) + chr(10))

    wrappers = extract_wrappers(src)
    with open(os.path.join(out, "agent-wrappers.tsv"), "w", encoding="utf-8", newline=chr(10)) as fh:
        fh.write(chr(9).join(["wrapper", "interpreter"]) + chr(10))
        for row in wrappers:
            fh.write(chr(9).join(row) + chr(10))

    # config schema, copied verbatim
    shutil.copyfile(
        os.path.join(src, "web", "data", "cmux.schema.json"),
        os.path.join(out, "cmux.schema.json"),
    )

    summary = {
        "socket_methods": len(rows),
        "socket_namespaces": len(ns_counts),
        "socket_worker_lane": worker_count,
        "socket_main_actor_lane": len(rows) - worker_count,
        "main_thread_callable": len(callable_),
        # Distinct commands. This used to sum the set lengths, but
        # `mainThreadCallableSocketWorkerV1Commands` is a subset of the others, so the sum
        # double-counted 46 of them and reported 97 where there are 52.
        "v1_commands": len(v1_rows),
        "v1_main_thread_callable": sum(1 for r in v1_rows if r[3] == "yes"),
        "cli_public_commands": len(public),
        "cli_internal_commands": len(internal),
        "agent_integrations": len(agents),
        "agent_wrappers": len(wrappers),
        "shortcut_bindings": len(shortcuts),
        "shortcut_collisions": len(collisions),
        "shortcut_collisions_port_induced": sum(
            1 for _c, es in collisions if classify_collision(es) == "port-induced"
        ),
        "windows_reserved_hits": sorted(
            {s["windows"] for s in shortcuts if s["windows"] in WINDOWS_RESERVED}
        ),
        "namespace_counts": dict(sorted(ns_counts.items(), key=lambda kv: -kv[1])),
        "collisions": [
            {"windows": c, "kind": classify_collision(es),
             "actions": sorted({e["id"] for e in es}),
             "mac": sorted({e["mac"] for e in es})}
            for c, es in collisions
        ],
    }
    with open(os.path.join(out, "summary.json"), "w", encoding="utf-8", newline="\n") as fh:
        json.dump(summary, fh, indent=2)
        fh.write("\n")

    print(f"socket methods      : {summary['socket_methods']} in {summary['socket_namespaces']} namespaces")
    print(f"  worker lane       : {worker_count}")
    print(f"  main-actor lane   : {len(rows) - worker_count}")
    print(f"v1 commands         : {summary['v1_commands']}")
    print(f"CLI public commands : {summary['cli_public_commands']} (+{summary['cli_internal_commands']} internal)")
    print(f"shortcut bindings   : {summary['shortcut_bindings']}")
    print(
        f"shortcut collisions : {summary['shortcut_collisions']} "
        f"({summary['shortcut_collisions_port_induced']} port-induced, must resolve)"
    )
    for c in summary["collisions"]:
        if c["kind"] != "port-induced":
            continue
        print(f"  {c['windows']:22s} <- {', '.join(c['mac'])}  [{', '.join(c['actions'])}]")
    if summary["windows_reserved_hits"]:
        print(f"reserved-chord hits : {', '.join(summary['windows_reserved_hits'])}")


if __name__ == "__main__":
    # Mac modifier glyphs are outside cp1252; force UTF-8 on the Windows console.
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    main()
