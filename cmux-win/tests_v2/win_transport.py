#!/usr/bin/env python3
"""Windows named-pipe transport for ``cmux-src/tests_v2/cmux.py``.

Sprint 3's written exit check said the Python suite would connect "with only its transport layer
changed". That is **not achievable on any Windows transport**, and both debate advocates said so
against their own interest:

* CPython has never exposed ``socket.AF_UNIX`` on Windows — https://github.com/python/cpython/issues/77589
  is still open, so the AF_UNIX option could not have satisfied it either.
* ``select.select`` on Windows accepts **only** Winsock handles, so a named-pipe handle cannot be
  polled with it regardless.

So the check was amended (see ADR 0005): the *I/O primitive* is replaced and every domain method is
untouched. This module is that primitive. Everything above it in ``cmux.py`` — ``_call``, the JSON
framing, and all sixty-odd convenience methods — needs no change at all.

Usage, replacing ``cmux.py``'s ``connect`` / ``close`` / ``_recv_line`` / ``_send``::

    from win_transport import PipeTransport

    def connect(self):
        if self._socket is not None:
            return
        self._socket = PipeTransport.open(self.socket_path, timeout_s=10.0)

``PipeTransport`` deliberately exposes ``sendall`` / ``recv`` / ``close`` so it is shape-compatible
with the ``socket`` object it replaces; the only call site that cannot be kept is ``select.select``,
which is why ``recv`` takes a timeout directly.
"""

from __future__ import annotations

import os
import threading
import time

_PIPE_PREFIXES = ("\\\\.\\pipe\\", "\\\\?\\pipe\\")


class PipeError(Exception):
    """Raised for transport-level failures, mirroring ``cmuxError``'s role."""


def normalize_pipe_name(value: str) -> str:
    """Map whatever the suite was configured with onto a ``\\\\.\\pipe\\`` name.

    The suite's ``socket_path`` default is a macOS filesystem path. Rather than require every test to
    be re-parameterised, a path is reduced to its final component and used as the pipe stem — the
    same rule ``cmux_control_pipe::name::normalize_requested`` applies, so both ends agree.

    Also tolerates a prefix mangled by Git Bash/MSYS2, which collapse ``\\\\`` to ``\\`` even inside
    single quotes.
    """
    text = value.strip()
    if not text:
        raise PipeError("empty pipe name")
    lowered = text.lower().replace("/", "\\")
    for prefix in (
        "\\\\.\\pipe\\",
        "\\\\?\\pipe\\",
        "\\.\\pipe\\",
        "\\?\\pipe\\",
        ".\\pipe\\",
        "\\pipe\\",
        "pipe\\",
    ):
        if lowered.startswith(prefix):
            stem = text[len(prefix):]
            if not stem or "\\" in stem:
                raise PipeError(f"not a single pipe name: {value!r}")
            return _PIPE_PREFIXES[0] + stem
    leaf = text.replace("\\", "/").rsplit("/", 1)[-1]
    if leaf.endswith(".sock"):
        leaf = leaf[: -len(".sock")]
    if not leaf:
        raise PipeError(f"cannot derive a pipe name from {value!r}")
    return _PIPE_PREFIXES[0] + leaf


class PipeTransport:
    """A connected named pipe, shaped like the ``socket`` object it replaces.

    ⚠️ **Reads are synchronous, deliberately.** The obvious design — a background thread blocking in
    ``read()`` and feeding a queue, standing in for ``select.select`` — *deadlocks*. A named-pipe
    handle opened without ``FILE_FLAG_OVERLAPPED`` is a **synchronous** handle, and Windows serialises
    I/O on one: a pending blocking ``ReadFile`` blocks a ``WriteFile`` on the same handle, so the
    first ``sendall`` never returns. Python's ``open()`` cannot request an overlapped handle, and a
    pipe *client* only gets one handle, so neither escape is available.

    The v2 protocol is strictly request→response, so a read is only ever issued while no write is
    pending, and a synchronous read is safe. Timeouts come from a watchdog that closes the handle on
    the deadline, which makes the blocked read fail — the only way to interrupt synchronous I/O
    without an overlapped handle. ADR 0005's "a refusal is a reply" is what makes this sound: the
    server always answers, so the watchdog is a backstop rather than the normal path.
    """

    def __init__(self, handle, name: str) -> None:
        self._handle = handle
        self._name = name
        self._closed = False

    @classmethod
    def open(cls, path: str, timeout_s: float = 10.0) -> "PipeTransport":
        """Connect, retrying while the pipe is absent or every instance is busy.

        ``ERROR_PIPE_BUSY`` means the server exists but has no free instance — a retry, not a
        failure. The server creates a replacement instance immediately, so a short sleep suffices.
        """
        name = normalize_pipe_name(path)
        deadline = time.time() + timeout_s
        last: BaseException | None = None
        while True:
            try:
                # Unbuffered binary read/write. The pipe is in byte mode (ADR 0005), so this is an
                # ordinary stream with no message framing to work around.
                handle = open(name, "r+b", buffering=0)
                return cls(handle, name)
            except OSError as error:
                last = error
                if time.time() >= deadline:
                    break
                time.sleep(0.1)
        raise PipeError(f"Failed to connect to {name}. Is cmux running? ({last})")

    def sendall(self, payload: bytes) -> None:
        """Write every byte."""
        if self._closed:
            raise PipeError("Not connected")
        try:
            self._handle.write(payload)
            self._handle.flush()
        except OSError as error:
            raise PipeError(f"writing to {self._name}: {error}") from error

    def recv(self, size: int = 8192, timeout_s: float = 20.0) -> bytes:
        """Return the next chunk, or ``b""`` at end of stream.

        The watchdog closes the handle if the server does not answer within ``timeout_s``; the
        blocked read then raises, which is reported as a timeout rather than as a broken pipe.
        """
        if self._closed:
            raise PipeError("Not connected")
        timed_out = threading.Event()

        def trip() -> None:
            timed_out.set()
            try:
                self._handle.close()
            except OSError:
                pass

        watchdog = threading.Timer(timeout_s, trip)
        watchdog.daemon = True
        watchdog.start()
        try:
            chunk = self._handle.read(size)
        except (OSError, ValueError) as error:
            if timed_out.is_set():
                raise PipeError("Timed out waiting for response") from None
            raise PipeError(f"reading from {self._name}: {error}") from error
        finally:
            watchdog.cancel()
        if timed_out.is_set():
            raise PipeError("Timed out waiting for response")
        return chunk or b""

    def close(self) -> None:
        self._closed = True
        try:
            self._handle.close()
        except OSError:
            pass

    def __enter__(self) -> "PipeTransport":
        return self

    def __exit__(self, *_exc) -> bool:
        self.close()
        return False


class LineReader:
    """Line framing over a :class:`PipeTransport`.

    A drop-in replacement for ``cmux.py``'s ``_recv_line``, including its leftover-buffer behaviour:
    a pipelined second response already in the buffer is returned without another read.
    """

    def __init__(self, transport: PipeTransport) -> None:
        self._transport = transport
        self._buffer = ""

    def read_line(self, timeout_s: float = 20.0) -> str:
        if "\n" in self._buffer:
            line, self._buffer = self._buffer.split("\n", 1)
            return line
        deadline = time.time() + timeout_s
        while True:
            remaining = deadline - time.time()
            if remaining <= 0:
                raise PipeError("Timed out waiting for response")
            chunk = self._transport.recv(8192, timeout_s=remaining)
            if chunk == b"":
                raise PipeError("Socket closed")
            self._buffer += chunk.decode("utf-8", errors="replace")
            if "\n" in self._buffer:
                line, self._buffer = self._buffer.split("\n", 1)
                return line

    def read_line_forgiving(self, timeout_s: float = 20.0) -> str:
        """``read_line`` but treating a transport timeout as "keep waiting".

        ``recv`` is called with a short slice of the deadline so the loop stays responsive; a slice
        expiring is not the overall deadline expiring.
        """
        deadline = time.time() + timeout_s
        while time.time() < deadline:
            try:
                return self.read_line(timeout_s=min(0.2, deadline - time.time()))
            except PipeError as error:
                if "Timed out" not in str(error):
                    raise
        raise PipeError("Timed out waiting for response")


def default_pipe_name(variant: str = "stable", tag: str | None = None) -> str:
    """The pipe a given build variant listens on.

    Mirrors ``cmux_control_pipe::Variant::pipe_name`` so the suite does not hard-code names.
    """
    stems = {
        "stable": "cmux",
        "nightly": "cmux-nightly",
        "rc": "cmux-rc",
        "staging": "cmux-staging",
        "dev": "cmux-dev",
    }
    if variant not in stems:
        raise PipeError(f"unknown variant {variant!r}")
    stem = stems[variant]
    if tag and variant != "stable":
        safe = "".join(c for c in tag if c.isalnum() or c in "-_")
        if safe:
            stem = f"{stem}-{safe}"
    return _PIPE_PREFIXES[0] + stem


def socket_path_from_environment() -> str:
    """Honour ``CMUX_SOCKET_PATH``, failing loudly if the deprecated alias disagrees.

    Matches the CLI: picking one silently would route the suite at whichever app the other named.
    """
    canonical = os.environ.get("CMUX_SOCKET_PATH")
    deprecated = os.environ.get("CMUX_SOCKET")
    if canonical and deprecated and canonical != deprecated:
        raise PipeError(
            f"CMUX_SOCKET_PATH ({canonical}) and the deprecated CMUX_SOCKET ({deprecated}) "
            "disagree. Unset CMUX_SOCKET."
        )
    return canonical or deprecated or default_pipe_name()
