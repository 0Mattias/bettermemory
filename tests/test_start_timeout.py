"""How long each client waits for a daemon it started (ENG-352).

A hook waits `START_TIMEOUT_SECONDS`, inside its harness timeout. `up` and
the shim are bounded by no hook, and wait `SERVER_START_TIMEOUT_SECONDS`: a
healthy daemon on a starved machine answers past the hooks' bound, and
`up` exited 1 beside a daemon that served a moment later.
"""

from __future__ import annotations

import logging
import sys
import time
from pathlib import Path
from typing import Any

import pytest

from bettermemory import _daemon_client
from bettermemory._daemon_client import (
    HOOK_HARNESS_TIMEOUT_SECONDS,
    SERVER_START_TIMEOUT_SECONDS,
    START_TIMEOUT_SECONDS,
)
from bettermemory.cli import main as cli_main

#: What Claude Code gives an MCP server to connect, by default.
_CONNECT_SECONDS = 30.0


@pytest.fixture
def slow_start(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> list[float]:
    """A store with no daemon, whose started daemon answers one second after
    the hooks' wait would have ended, on a clock only the waits move. The
    clock's reading, as a list of one."""
    monkeypatch.setenv("BETTERMEMORY_STATE_DIR", str(tmp_path / "state"))
    monkeypatch.setenv("BETTERMEMORY_DIR", str(tmp_path / "store"))
    clock = [0.0]

    class Child:
        returncode = None

        def poll(self) -> None:
            return None

    started = _daemon_client.Started(Child(), tmp_path / "log", 0)  # type: ignore[arg-type]

    def answering(*_args: object) -> dict[str, Any] | None:
        if clock[0] <= START_TIMEOUT_SECONDS + 1:
            return None
        return {"pid": 7, "port": 7, "version": "9", "store": "s", "token": "t"}

    monkeypatch.setattr(_daemon_client, "_spawn", lambda *_a, **_k: started)
    monkeypatch.setattr(_daemon_client, "_answering", answering)
    monkeypatch.setattr(time, "monotonic", lambda: clock[0])
    monkeypatch.setattr(time, "sleep", lambda s: clock.__setitem__(0, clock[0] + s))
    return clock


def test_up_waits_for_a_daemon_slower_than_a_hooks_bound(
    slow_start: list[float],
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    monkeypatch.setattr(sys, "argv", ["bettermemory", "up"])
    cli_main()
    out = capsys.readouterr()
    assert "running: pid 7" in out.out
    assert out.err == ""
    # It ends when the daemon answers, not when the bound does.
    assert slow_start[0] < START_TIMEOUT_SECONDS + 2


def test_the_shim_fronts_a_daemon_slower_than_a_hooks_bound(
    slow_start: list[float], monkeypatch: pytest.MonkeyPatch
) -> None:
    from bettermemory import shim

    fronted: list[int] = []

    async def serve(state: dict[str, Any], version: str, find: Any) -> None:
        fronted.append(state["pid"])

    monkeypatch.setattr(shim, "_serve_through_daemon", serve)
    monkeypatch.setattr(logging, "basicConfig", lambda **_kwargs: None)
    shim.run_shim()
    assert fronted == [7]


def test_a_hooks_wait_ends_at_its_own_bound(
    slow_start: list[float], tmp_path: Path
) -> None:
    """The default of `ensure_daemon`, which the hooks take."""
    found = _daemon_client.ensure_daemon(
        tmp_path / "state", tmp_path / "store" / "memory.sqlite", version="9"
    )
    assert found is None
    assert slow_start[0] == pytest.approx(START_TIMEOUT_SECONDS, abs=0.1)


def test_each_wait_fits_what_bounds_its_client() -> None:
    assert START_TIMEOUT_SECONDS < min(HOOK_HARNESS_TIMEOUT_SECONDS.values())
    # A daemon has been seen to need as long again as the shim's fallback
    # is left after a wait that ran out.
    assert START_TIMEOUT_SECONDS < SERVER_START_TIMEOUT_SECONDS < _CONNECT_SECONDS
