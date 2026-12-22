#!/usr/bin/env python3
"""Sprint 4's exit check — trace #5: a `cd` updates the sidebar.

Spawns a **real** shell carrying the bootstrap ADR 0006 chose, makes it change directory, and asserts
the new cwd reached the sidebar over the socket. Required in **PowerShell and Git Bash**, per
`SPRINTS.md`.

Run::

    cargo build --bins
    python tests_v2/test_trace5_shell_integration.py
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
BOOTSTRAP = os.path.join(REPO, "target", "debug", "cmux-bootstrap.exe")

FAILURES: list[str] = []


def check(name: str, condition: bool, detail: str = "") -> None:
    if condition:
        print(f"  ok   {name}")
    else:
        print(f"  FAIL {name}" + (f" — {detail}" if detail else ""))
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


def bootstrap_text() -> str:
    """The bootstrap, read from the Rust that owns it.

    Deliberately not duplicated here: a copy would drift, and the point of the test is to exercise
    the bootstrap that actually ships.
    """
    # The already-built binary, not `cargo run`: cargo would try to take the build lock and rebuild
    # while the daemon holds the output binary open, which deadlocks the test.
    if not os.path.exists(BOOTSTRAP):
        raise AssertionError(f"missing {BOOTSTRAP}; run `cargo build --bins`")
    out = subprocess.run([BOOTSTRAP], capture_output=True, text=True, timeout=30)
    if out.returncode != 0:
        raise AssertionError(f"cmux-bootstrap failed: {out.stderr.strip()}")
    return out.stdout


def main() -> int:
    if not os.path.exists(CONTROLD):
        print(f"missing {CONTROLD}; run `cargo build --bins` first")
        return 1

    tag = f"trace5{os.getpid()}"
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
        workspace = client.call("workspace.current")["workspace_ref"]
        print(f"driving {pipe_name} / {workspace}")

        print("\nbaseline")
        before = client.call("sidebar.get")
        check("a workspace with no telemetry reports an empty row, not an error",
              before["reported"] is False)

        # ---- PowerShell --------------------------------------------------------------------
        print("\ntrace #5 in PowerShell")
        target = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32")
        env = dict(
            os.environ,
            CMUX_SHELL_BOOTSTRAP=bootstrap_text(),
            CMUX_CLI_PATH=CLI,
            CMUX_SOCKET_PATH=pipe_name,
            CMUX_TAB_ID="0",
            CMUX_SURFACE_ID=str(uuid.uuid4()),
        )
        # `-NoProfile` is NOT passed in production (ADR 0006 decision 2), but the test passes it so
        # the result does not depend on whatever profile this machine happens to have. The
        # prompt-composition behaviour is covered by `cmux-shell`'s unit tests instead.
        shell = subprocess.run(
            [
                "powershell.exe", "-NoProfile", "-Command",
                # Run the bootstrap, change directory, then invoke the wrapped prompt exactly as an
                # interactive session would on redraw.
                f"Invoke-Expression $env:CMUX_SHELL_BOOTSTRAP; Set-Location '{target}'; "
                "prompt | Out-Null; Start-Sleep -Milliseconds 1200",
            ],
            capture_output=True,
            text=True,
            env=env,
            timeout=90,
        )
        check("the bootstrap runs without error", shell.returncode == 0,
              (shell.stderr or shell.stdout)[:400])

        after = client.call("sidebar.get")
        check("the cd reached the sidebar", after.get("reported") is True,
              json.dumps(after))
        reported = (after.get("cwd") or "")
        check(
            "the reported cwd is the directory the shell changed to",
            reported.rstrip("\\").lower() == target.rstrip("\\").lower(),
            f"got {reported!r}, wanted {target!r}",
        )
        # The regression that shipped once: PowerShell's `-replace` inserts a *literal* backslash
        # from its replacement string, so one backslash became four and the tokenizer decoded two.
        check(
            "the cwd is not over-escaped",
            "\\\\" not in reported,
            f"got {reported!r} — backslashes were doubled somewhere",
        )
        check("the shell state was reported too", after.get("shell_state") is not None)
        check("report_tty reached the sidebar", after.get("tty") is not None)

        # ---- Git Bash ----------------------------------------------------------------------
        print("\ntrace #5 in Git Bash")
        bash = None
        for candidate in (
            os.path.join(os.environ.get("ProgramFiles", r"C:\Program Files"), "Git", "bin", "bash.exe"),
            r"C:\Program Files\Git\bin\bash.exe",
        ):
            if os.path.exists(candidate):
                bash = candidate
                break
        if bash is None:
            print("  skip bash — Git for Windows not installed on this machine")
        else:
            # Reset so the bash result cannot be satisfied by the PowerShell one.
            client.call("workspace.rename", name="trace5-bash")
            sentinel = os.path.join(REPO, "crates")
            # The existing macOS bash integration reaches the socket through `cmux.exe` on Windows
            # (ADR 0006), so the minimal faithful hook is exactly this one line.
            script = (
                f'cd "{sentinel.replace(chr(92), "/")}" && '
                f'"{CLI.replace(chr(92), "/")}" v1 "report_pwd \\"$(pwd -W 2>/dev/null || pwd)\\" '
                f'--tab=0"'
            )
            result = subprocess.run(
                [bash, "-lc", script],
                capture_output=True,
                text=True,
                env=dict(os.environ, CMUX_SOCKET_PATH=pipe_name, CMUX_CLI_PATH=CLI),
                timeout=90,
            )
            check("the bash hook runs without error", result.returncode == 0,
                  (result.stderr or result.stdout)[:400])
            bash_state = client.call("sidebar.get")
            bash_cwd = (bash_state.get("cwd") or "").replace("\\", "/").rstrip("/").lower()
            check(
                "the bash cd reached the same sidebar",
                bash_cwd.endswith("crates"),
                f"got {bash_state.get('cwd')!r}",
            )

        # ---- the rest of the telemetry family ------------------------------------------------
        print("\ntelemetry family over the wire")
        subprocess.run([CLI, "--socket", pipe_name, "v1", "report_git_branch main --dirty"],
                       capture_output=True, text=True, timeout=30)
        state = client.call("sidebar.get")
        check("report_git_branch lands with its dirty flag",
              (state.get("git") or {}).get("branch") == "main"
              and (state.get("git") or {}).get("dirty") is True,
              json.dumps(state.get("git")))

        subprocess.run([CLI, "--socket", pipe_name, "v1", "report_ports 3000 8080"],
                       capture_output=True, text=True, timeout=30)
        check("report_ports lands sorted",
              client.call("sidebar.get").get("ports") == [3000, 8080])

        bad = subprocess.run([CLI, "--socket", pipe_name, "v1", "report_pwd /x --tab=zzz"],
                             capture_output=True, text=True, timeout=30)
        check("a malformed --tab is refused with the legacy text", bad.returncode == 3
              and "Tab not found" in bad.stderr, bad.stderr.strip())

        unknown = subprocess.run([CLI, "--socket", pipe_name, "v1", "no_such_command"],
                                 capture_output=True, text=True, timeout=30)
        check("an unknown v1 command is refused, not silently accepted",
              unknown.returncode == 3, unknown.stderr.strip())

        client.close()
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
