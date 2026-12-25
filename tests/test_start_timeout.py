"""How long each client waits for a daemon it started (ENG-352).

A hook waits `START_TIMEOUT_SECONDS`, inside its harness timeout. `up` and
the shim are bounded by no hook, and wait `SERVER_START_TIMEOUT_SECONDS`: a
healthy daemon on a starved machine answers past the hooks' bound, and
`up` exited 1 beside a daemon that served a moment later.
"""

from __future__ import annotations

import logging
import os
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


@pytest.fixture
def slow_stop(
    slow_start: list[float], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> dict[str, Any]:
    """An older daemon, busy: it proves itself, takes the shutdown, and gives
    the store back `stops` seconds later. A start after that is answered at
    once. What it was sent, and whether its state file is still there."""
    store = tmp_path / "store" / "memory.sqlite"
    state = dict.fromkeys(_daemon_client._STATE_KEYS, "x") | {
        "pid": 4,
        "port": 4,
        "store": str(store),
    }
    _daemon_client.write_state(tmp_path / "state", state)
    seen: dict[str, Any] = {"stops": 28.0, "posts": 0, "signals": 0}

    def post(*_args: object, **_kwargs: object) -> dict[str, Any]:
        seen["posts"] += 1
        return {}

    def signalled(_pid: int, sig: int) -> None:
        seen["signals"] += sig != 0

    def answering(*_args: object) -> dict[str, Any] | None:
        if slow_start[0] < seen["stops"]:
            return None
        return {"pid": 7, "port": 7, "version": "9.0.0", "store": "s", "token": "t"}

    monkeypatch.setattr(
        _daemon_client,
        "identify",
        lambda *_a, **_k: _daemon_client.Identified({"version": "8.0.0"}, True),
    )
    monkeypatch.setattr(_daemon_client, "post", post)
    monkeypatch.setattr(os, "kill", signalled)
    monkeypatch.setattr(
        _daemon_client, "_stopped", lambda *_a, **_k: slow_start[0] >= seen["stops"]
    )
    monkeypatch.setattr(_daemon_client, "_answering", answering)
    monkeypatch.setattr(_daemon_client, "package_version", lambda: "9.0.0")
    seen["file"] = _daemon_client.state_file_for(tmp_path / "state", store)
    seen["store"] = store
    return seen


def test_the_shim_answers_in_time_beside_an_older_daemon_still_stopping(
    slow_start: list[float],
    slow_stop: dict[str, Any],
    monkeypatch: pytest.MonkeyPatch,
    caplog: pytest.LogCaptureFixture,
) -> None:
    """The stop alone may take 30 s, before the start's 20: past the 30 s
    Claude Code gives a server to connect. The shim serves in process
    instead, and leaves the older daemon to finish what it was asked."""
    from bettermemory import shim
    from bettermemory.cli import serve

    served: list[float] = []
    monkeypatch.setattr(serve, "open_for_serve", lambda: None)
    monkeypatch.setattr(serve, "run_serve", lambda _o: served.append(slow_start[0]))
    monkeypatch.setattr(logging, "basicConfig", lambda **_kwargs: None)
    shim.run_shim()
    assert served == [pytest.approx(SERVER_START_TIMEOUT_SECONDS, abs=0.1)]
    assert (slow_stop["posts"], slow_stop["signals"]) == (1, 0)
    assert slow_stop["file"].exists()
    assert "is still finishing its work" in caplog.text


def test_a_hook_spends_its_own_bound_on_an_older_daemon_still_stopping(
    slow_start: list[float], slow_stop: dict[str, Any], tmp_path: Path
) -> None:
    found = _daemon_client.ensure_daemon(
        tmp_path / "state", slow_stop["store"], version="9.0.0"
    )
    assert found is None
    assert slow_start[0] == pytest.approx(START_TIMEOUT_SECONDS, abs=0.1)
    assert slow_stop["signals"] == 0


def test_a_slow_proof_and_post_are_inside_the_bound(
    slow_start: list[float],
    slow_stop: dict[str, Any],
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The older daemon's proof and the shutdown post take all the time they
    are given: the prompt hook still ends inside its 10 s."""

    def identify(_state: object, *, timeout: float) -> _daemon_client.Identified:
        slow_start[0] += timeout
        return _daemon_client.Identified({"version": "8.0.0"}, True)

    def post(*_args: object, timeout: float, **_kwargs: object) -> dict[str, Any]:
        slow_start[0] += timeout
        return {}

    monkeypatch.setattr(_daemon_client, "identify", identify)
    monkeypatch.setattr(_daemon_client, "post", post)
    found = _daemon_client.ensure_daemon(
        tmp_path / "state", slow_stop["store"], version="9.0.0"
    )
    assert found is None
    assert slow_start[0] == pytest.approx(START_TIMEOUT_SECONDS, abs=0.1)


def test_the_stop_and_the_start_share_one_bound(
    slow_start: list[float], slow_stop: dict[str, Any], tmp_path: Path
) -> None:
    """An older daemon that stops within the bound is replaced in it."""
    slow_stop["stops"] = START_TIMEOUT_SECONDS - 1
    found = _daemon_client.ensure_daemon(
        tmp_path / "state", slow_stop["store"], version="9.0.0"
    )
    assert found is not None and found["pid"] == 7
    assert slow_start[0] <= START_TIMEOUT_SECONDS
    assert not slow_stop["file"].exists()


def test_up_waits_an_older_daemons_stop_out(
    slow_start: list[float],
    slow_stop: dict[str, Any],
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    monkeypatch.setattr(sys, "argv", ["bettermemory", "up"])
    cli_main()
    assert "running: pid 7" in capsys.readouterr().out
    assert slow_start[0] == pytest.approx(slow_stop["stops"], abs=0.1)


def test_each_wait_fits_what_bounds_its_client() -> None:
    assert START_TIMEOUT_SECONDS < min(HOOK_HARNESS_TIMEOUT_SECONDS.values())
    # A daemon has been seen to need as long again as the shim's fallback
    # is left after a wait that ran out.
    assert START_TIMEOUT_SECONDS < SERVER_START_TIMEOUT_SECONDS < _CONNECT_SECONDS
