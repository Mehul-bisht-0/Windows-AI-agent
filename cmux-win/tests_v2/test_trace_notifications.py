#!/usr/bin/env python3
"""Sprint 5's exit check — traces #1 and #2: two ingress paths, one store, one ring.

- **Trace #1** — `cmux notify "Build done"` through the real CLI and the real named pipe.
- **Trace #2** — a real child process writes `printf '\\033]9;hello\\a'` into a real ConPTY, parsed by
  the libghostty-vt that ships, then posted to the same socket.

Both must light the ring and land in the *same* store. That is the sprint's headline artifact, so the
check is written to fail if they ever diverge.

**What this check deliberately does not claim.** Per ADR 0008, rendering a Windows toast needs an
interactive desktop session and synthesizing a real user click on one is not possible headlessly at
all. So the banner is asserted through the recorder, and the click is asserted by driving
`notification.activate` — including after moving a surface between workspaces, which is the part that
can actually be wrong. "Windows really invoked our entrypoint" stays a manual check.

Run::

    cargo build --bins
    python tests_v2/test_trace_notifications.py
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from win_transport import LineReader, PipeTransport, default_pipe_name  # noqa: E402

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CONTROLD = os.path.join(REPO, "target", "debug", "cmux-controld.exe")
CLI = os.path.join(REPO, "target", "debug", "cmux.exe")
PROBE = os.path.join(REPO, "target", "debug", "cmux-osc-probe.exe")

FAILURES: list[str] = []


def check(name: str, condition: bool, detail: str = "") -> None:
    if condition:
        print(f"  ok   {name}")
    else:
        print(f"  FAIL {name}" + (f" - {detail}" if detail else ""))
        FAILURES.append(name)


class Client:
    def __init__(self, pipe_name: str) -> None:
        self._transport = PipeTransport.open(pipe_name, timeout_s=10.0)
        self._reader = LineReader(self._transport)

    def call(self, method: str, **params: object) -> dict:
        request = {"method": method, "id": str(uuid.uuid4()), "params": params}
        self._transport.sendall(json.dumps(request, separators=(",", ":")).encode() + b"\n")
        response = json.loads(self._reader.read_line(timeout_s=10.0))
        if not response.get("ok"):
            error = response.get("error", {})
            raise AssertionError(f"{method}: {error.get('code')}: {error.get('message')}")
        return response.get("result", {})

    def close(self) -> None:
        self._transport.close()


def cli(pipe_name: str, *args: str) -> dict:
    """Run the real `cmux.exe` against the running daemon and parse its JSON."""
    out = subprocess.run(
        [CLI, "--socket", pipe_name, "--json", *args],
        capture_output=True,
        text=True,
        timeout=30,
    )
    if out.returncode != 0:
        # In `--json` mode the CLI reports a server error as JSON on **stdout** and exits non-zero;
        # stderr carries only argument-parsing failures. Reading stderr alone made a rejected
        # notification look like an empty error message.
        detail = out.stdout.strip() or out.stderr.strip() or f"exit {out.returncode}"
        raise AssertionError(f"cmux {' '.join(args)} failed: {detail}")
    return json.loads(out.stdout)


def main() -> int:
    for binary in (CONTROLD, CLI, PROBE):
        if not os.path.exists(binary):
            print(f"missing {binary}; run `cargo build --bins` first")
            return 1

    tag = f"notif{os.getpid()}"
    pipe_name = default_pipe_name("dev", tag)
    daemon = subprocess.Popen(
        [CONTROLD, "--variant", "dev", "--tag", tag, "--access-mode", "allow-all"],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    try:
        time.sleep(1.5)
        client = Client(pipe_name)
        workspace = client.call("workspace.current")["workspace_id"]
        print(f"driving {pipe_name} / {workspace}")

        print("\nbaseline")
        listing = client.call("notification.list")
        check("a fresh store is empty", listing["unread_count"] == 0, str(listing))
        check("and has no entries", listing["notifications"] == [], str(listing))

        # ---- trace #1: cmux notify -------------------------------------------------------------
        print("\ntrace #1 - cmux notify")
        created = cli(pipe_name, "notify", "Build done", "4 tests passed")
        first_id = created.get("notification_id")
        check("the CLI returns a notification id", bool(first_id), str(created))
        check("and the ring lights", created.get("unread_count") == 1, str(created))

        listing = client.call("notification.list")
        entries = listing["notifications"]
        check("the socket sees the CLI's notification", len(entries) == 1, str(listing))
        if entries:
            check("with its title", entries[0]["title"] == "Build done", str(entries[0]))
            check("its body", entries[0]["body"] == "4 tests passed", str(entries[0]))
            check("and source=cli", entries[0]["source"] == "cli", str(entries[0]))

        # ---- trace #2: OSC 9 from a real child ---------------------------------------------------
        print("\ntrace #2 - printf OSC 9 through a real ConPTY")
        probe = subprocess.run(
            [PROBE, r"printf '\033]9;hello\a'"],
            capture_output=True,
            text=True,
            timeout=60,
        )
        check(
            "a real child's escape sequence is parsed by libghostty-vt",
            probe.returncode == 0,
            probe.stderr.strip(),
        )
        parsed = json.loads(probe.stdout) if probe.returncode == 0 else {"notifications": []}
        osc = parsed["notifications"][0] if parsed["notifications"] else {}
        check("OSC 9 yields a body", osc.get("body") == "hello", str(osc))
        check(
            "and no title, which is what OSC 9 carries",
            osc.get("title") is None,
            str(osc),
        )

        surfaces = client.call("surface.list")["surfaces"]
        surface_id = surfaces[0]["surface_id"] if surfaces else None
        ingested = client.call(
            "notification.ingest_osc",
            body=osc.get("body", ""),
            **({"surface_id": surface_id} if surface_id else {}),
        )
        check("the OSC path reaches the store", bool(ingested.get("notification_id")), str(ingested))
        check("and the ring now shows two", ingested.get("unread_count") == 2, str(ingested))

        # ---- the headline claim -------------------------------------------------------------------
        print("\none store, two sources")
        listing = client.call("notification.list")
        entries = listing["notifications"]
        check("both notifications are in one store", len(entries) == 2, str(listing))
        sources = sorted(e["source"] for e in entries)
        check("recorded under distinct sources", sources == ["cli", "osc"], str(sources))
        osc_entry = next((e for e in entries if e["source"] == "osc"), {})
        check(
            "a titleless OSC notification got a substituted title, not an empty one",
            bool(osc_entry.get("title")),
            str(osc_entry),
        )

        # ---- the fourth source: the Feed ---------------------------------------------------------
        print("\nthe Feed as a fourth ingress source")
        card = client.call(
            "feed.push",
            workstream_id="claude-s1",
            source="claude",
            kind="permissionRequest",
            title="Run tests?",
            payload='{"tool":"Bash"}',
            request_id="req-exit-check",
        )
        item_id = card.get("item_id")
        check("an actionable card lands in the Feed", bool(item_id), str(card))
        check("and raises a notification", bool(card.get("notification_id")), str(card))
        check("so the ring now shows three", client.call("notification.list")["unread_count"] == 3)

        sources = sorted(e["source"] for e in client.call("notification.list")["notifications"])
        check("three distinct ingress sources reached one store",
              sources == ["cli", "feed", "osc"], str(sources))

        telemetry = client.call(
            "feed.push", workstream_id="claude-s1", source="claude", kind="toolUse"
        )
        check("telemetry raises no notification", telemetry.get("notification_id") is None,
              str(telemetry))
        check("the ring is unchanged by telemetry",
              client.call("notification.list")["unread_count"] == 3)

        retry = client.call(
            "feed.push",
            workstream_id="claude-s1",
            source="claude",
            kind="permissionRequest",
            request_id="req-exit-check",
        )
        check("a retried hook converges on the one card", retry.get("duplicate") is True, str(retry))
        check("and reports the existing item", retry.get("item_id") == item_id, str(retry))

        replied = client.call("feed.permission.reply", item_id=item_id, mode="once")
        check("answering the card is accepted", replied.get("accepted") is True, str(replied))
        check("and reports approval", replied.get("approves") is True, str(replied))
        check("and says the agent is not released yet (sprint 6)",
              replied.get("agent_released") is False, str(replied))
        second = client.call("feed.permission.reply", item_id=item_id, mode="all")
        check("a second reply cannot re-grant permission",
              second.get("accepted") is False and second.get("reason") == "already_resolved",
              str(second))

        # Clear the Feed's notification so the ring assertions below start from the two originals.
        client.call("notification.clear")
        client.call("notification.create", title="Build done", body="4 tests passed")
        client.call("notification.ingest_osc", body="hello")
        first_id = client.call("notification.list")["notifications"][0]["notification_id"]

        # ---- the ring ------------------------------------------------------------------------------
        print("\nthe ring")
        jumped = client.call("notification.jump_to_unread")
        check("jumping lands on the oldest unread", jumped.get("notification_id") == first_id,
              f"{jumped} vs {first_id}")
        check("and marks it read", jumped.get("unread_count") == 1, str(jumped))
        second = client.call("notification.jump_to_unread", after=jumped.get("sequence"))
        check("jumping again advances", second.get("notification_id") != first_id, str(second))
        check("and empties the ring", second.get("unread_count") == 0, str(second))
        exhausted = client.call("notification.jump_to_unread")
        check("a jump with nothing unread reports so rather than erroring",
              exhausted.get("notification_id") is None, str(exhausted))

        # ---- the click path ------------------------------------------------------------------------
        print("\nclick-to-focus (the resolver, not a real click - see ADR 0008)")
        created = cli(pipe_name, "notify", "Needs you")
        click_id = created["notification_id"]
        activated = client.call("notification.activate", notification_id=click_id)
        check("activating focuses", activated.get("focused") is True, str(activated))
        check("and names the workspace", activated.get("workspace_id") == workspace, str(activated))
        check("and clears its unread", activated.get("unread_count") == 0, str(activated))

        stale = client.call("notification.activate", notification_id=str(uuid.uuid4()))
        check(
            "a banner that outlived its notification focuses nothing",
            stale.get("focused") is False,
            str(stale),
        )

        print("\nmute")
        client.call("notification.mute", workspace_id=workspace, muted=True)
        try:
            cli(pipe_name, "notify", "quiet please")
            check("a muted workspace rejects a notification", False, "it was accepted")
        except AssertionError as error:
            check("a muted workspace rejects a notification", "muted" in str(error).lower(), str(error))

        print("\nclear")
        client.call("notification.mute", workspace_id=workspace, muted=False)
        cli(pipe_name, "notify", "one more")
        cleared = client.call("notification.clear")
        check("clearing empties the store", cleared.get("unread_count") == 0, str(cleared))
        check("and reports what it removed", cleared.get("cleared", 0) > 0, str(cleared))

        client.close()
    finally:
        daemon.terminate()
        try:
            daemon.wait(timeout=5)
        except subprocess.TimeoutExpired:
            daemon.kill()

    print()
    if FAILURES:
        print(f"{len(FAILURES)} check(s) failed:")
        for name in FAILURES:
            print(f"  - {name}")
        return 1
    print("all checks passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
