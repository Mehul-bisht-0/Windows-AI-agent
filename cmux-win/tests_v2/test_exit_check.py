#!/usr/bin/env python3
"""Sprint 3's exit check, driven from Python over the real named pipe.

This is the amended check from [ADR 0005]: the suite's *I/O primitive* is replaced and every domain
method is untouched. It proves the v2 protocol — not just the Rust that implements it — is reachable
from the same shape of client ``cmux-src/tests_v2/cmux.py`` uses.

Run::

    cargo build --bins
    target/debug/cmux-controld.exe --variant dev --tag pytest --access-mode allow-all &
    python tests_v2/test_exit_check.py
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

FAILURES: list[str] = []


def check(name: str, condition: bool, detail: str = "") -> None:
    if condition:
        print(f"  ok   {name}")
    else:
        print(f"  FAIL {name}" + (f" — {detail}" if detail else ""))
        FAILURES.append(name)


class Client:
    """The minimum of ``cmux.py``'s shape needed to prove the protocol works."""

    def __init__(self, pipe_name: str) -> None:
        self._transport = PipeTransport.open(pipe_name, timeout_s=10.0)
        self._reader = LineReader(self._transport)

    def call(self, method: str, **params: object) -> dict:
        request = {"method": method, "id": str(uuid.uuid4()), "params": params}
        # `method` first: the server routes on the first 4 KiB of the line, so a hash-ordered
        # encoder could push `method` past the cap on a large request and the line would be dropped
        # without a reply.
        line = json.dumps(request, separators=(",", ":"))
        assert line.startswith('{"method"'), "method must lead the line"
        self._transport.sendall(line.encode("utf-8") + b"\n")
        response = json.loads(self._reader.read_line(timeout_s=10.0))
        if not response.get("ok"):
            error = response.get("error", {})
            raise AssertionError(f"{method}: {error.get('code')}: {error.get('message')}")
        return response.get("result", {})

    def raw(self, line: str) -> dict:
        self._transport.sendall(line.encode("utf-8") + b"\n")
        return json.loads(self._reader.read_line(timeout_s=10.0))

    def close(self) -> None:
        self._transport.close()


def main() -> int:
    tag = f"pytest{os.getpid()}"
    pipe_name = default_pipe_name("dev", tag)
    if not os.path.exists(CONTROLD):
        print(f"missing {CONTROLD}; run `cargo build --bins` first")
        return 1

    daemon = subprocess.Popen(
        [CONTROLD, "--variant", "dev", "--tag", tag, "--access-mode", "allow-all"],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    try:
        time.sleep(1.5)
        print(f"driving {pipe_name}")
        client = Client(pipe_name)

        print("\nprotocol")
        check("system.ping answers", client.call("system.ping").get("ok") is True)
        identity = client.call("system.identify")
        check("refs are minted before any mutation", identity["window_ref"] == "window:1")
        caps = client.call("system.capabilities")
        check("capabilities advertises a method list", len(caps["methods"]) > 0)
        check(
            "capabilities reports the upstream surface size",
            caps["upstream_advertised_count"] == 499,
            str(caps.get("upstream_advertised_count")),
        )

        print("\ntrace #4 — the CLI path builds the same tree as the keyboard path")
        first = client.call("surface.split", direction="right", focus=True)
        second = client.call("surface.split", direction="down", focus=True)
        check("two splits mint two surface refs", first["surface_ref"] == "surface:1"
              and second["surface_ref"] == "surface:2")
        panes = client.call("pane.list")["panes"]
        check("the tree holds two panes", len(panes) == 2, str(len(panes)))

        print("\nfocus policy")
        unfocused = client.call("surface.split")
        check("a split does not steal focus by default", unfocused["focused"] is False)
        check("an unfocused pane is marked unread", unfocused["unread"] is True)

        print("\nidentity")
        surfaces = client.call("surface.list")["surfaces"]
        check(
            "every surface carries both identity forms",
            all("surface_id" in s and "surface_ref" in s for s in surfaces),
        )
        by_ref = client.call("surface.focus", surface_id="surface:1")
        check("a ref resolves", by_ref["focused"] is True)
        raw_uuid = surfaces[0]["surface_id"]
        check("a uuid resolves", client.call("surface.focus", surface_id=raw_uuid)["focused"] is True)

        print("\nrejections")
        aliased = client.raw(json.dumps({"method": "pane.list", "id": "a",
                                         "params": {"windowId": "window:1"}}))
        check(
            "a camelCase routing selector is rejected",
            aliased["ok"] is False and aliased["error"]["code"] == "invalid_params",
            json.dumps(aliased),
        )
        check(
            "the rejection names the canonical spelling",
            "window_id" in aliased["error"]["message"],
        )
        unimplemented = client.raw(json.dumps({"method": "simulator.boot", "id": "b", "params": {}}))
        check(
            "an unimplemented method reports unsupported",
            unimplemented["error"]["code"] == "unsupported",
            json.dumps(unimplemented),
        )
        missing = client.raw(json.dumps({"method": "pane.focus", "id": "c",
                                         "params": {"pane_id": "pane:999"}}))
        check(
            "an unknown pane reports not_found",
            missing["error"]["code"] == "not_found",
            json.dumps(missing),
        )
        parse_error = client.raw("{not json")
        check(
            "a malformed line reports parse_error",
            parse_error["error"]["code"] == "parse_error",
            json.dumps(parse_error),
        )
        check("a pre-id defect omits the id key", "id" not in parse_error)

        print("\nref stability")
        client.call("surface.close", surface_id="surface:1")
        closed = client.raw(json.dumps({"method": "surface.focus", "id": "d",
                                        "params": {"surface_id": "surface:1"}}))
        check(
            "a closed ref is not reissued to another surface",
            closed["error"]["code"] == "not_found",
            json.dumps(closed),
        )
        fresh = client.call("surface.split")
        check(
            "a new surface gets a fresh ordinal",
            fresh["surface_ref"] not in ("surface:1",),
            fresh["surface_ref"],
        )

        print("\npipelining")
        # Two requests in one write. The server buffers across reads, so the second must not be lost.
        a = json.dumps({"method": "system.ping", "id": "p1", "params": {}})
        b = json.dumps({"method": "system.ping", "id": "p2", "params": {}})
        client._transport.sendall((a + "\n" + b + "\n").encode("utf-8"))
        first_reply = json.loads(client._reader.read_line(timeout_s=10.0))
        second_reply = json.loads(client._reader.read_line(timeout_s=10.0))
        check(
            "a pipelined pair both get replies",
            {first_reply["id"], second_reply["id"]} == {"p1", "p2"},
            f"{first_reply['id']},{second_reply['id']}",
        )

        client.close()

        print("\nCLI")
        env = dict(os.environ, CMUX_SOCKET_PATH=pipe_name)
        listed = subprocess.run([CLI, "list-panes", "--json"], capture_output=True, text=True, env=env)
        check("cmux list-panes --json succeeds", listed.returncode == 0, listed.stderr.strip())
        if listed.returncode == 0:
            payload = json.loads(listed.stdout)
            check("its output parses as JSON", "panes" in payload)
            check(
                "--id-format refs (the default) emits no uuids",
                "surface_id" not in listed.stdout,
            )
        helped = subprocess.run([CLI, "--help"], capture_output=True, text=True)
        check("cmux --help works without a socket", helped.returncode == 0)
        bad = subprocess.run([CLI, "focus-pane"], capture_output=True, text=True, env=env)
        check("a usage error exits 2", bad.returncode == 2, str(bad.returncode))
        refused = subprocess.run([CLI, "focus-pane", "pane:999"], capture_output=True,
                                 text=True, env=env)
        check("an app error exits 3", refused.returncode == 3, str(refused.returncode))
    finally:
        daemon.terminate()
        try:
            daemon.wait(timeout=5)
        except subprocess.TimeoutExpired:
            daemon.kill()

    print()
    if FAILURES:
        print(f"{len(FAILURES)} check(s) failed: {', '.join(FAILURES)}")
        return 1
    print("all checks passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
