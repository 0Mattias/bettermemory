"""A config.toml that does not load ends a command in one line that names the
file and the fault, never in a traceback, and does not take the shim from a
daemon that is running."""

from __future__ import annotations

import os
import sys
from pathlib import Path
from typing import Any

import pytest

from bettermemory import _daemon_client, _entry, config, shim

_COMMANDS = (
    "review conflicts",
    "project list",
    "tombstones list",
    "index rebuild",
    "membership migrate",
    "episodes list",
    "capture review",
    "rename-scope old new",
    "export",
    "rollback --by-actor client --since 2026-01-01",
    "serve",
    "up --foreground",
    "status",
    "",
)


def _run(
    command: str, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> str:
    """The line `command` ends with. One that only reads ends as with a wrong
    argument: exit 2, and its usage first."""
    monkeypatch.setattr(sys, "argv", ["bettermemory", *command.split()])
    with pytest.raises(SystemExit) as ended:
        _entry.main()
    if ended.value.code != 2:
        assert isinstance(ended.value.code, str)
        return ended.value.code
    usage, _, line = capsys.readouterr().err.rpartition(": error: ")
    assert usage.startswith("usage: ") and "Traceback" not in usage
    return "bettermemory: " + line.removesuffix("\n")


@pytest.mark.parametrize("command", _COMMANDS)
def test_a_bad_line_ends_a_command_in_one_line(
    command: str, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    monkeypatch.delenv("BETTERMEMORY_DIR", raising=False)
    path = config.default_config_path()
    path.write_text("[daemon]\nport = = 3\n", encoding="utf-8")
    line = _run(command, monkeypatch, capsys)
    assert "\n" not in line
    assert line.startswith(
        f"bettermemory: the config does not load: malformed config in {path}: "
    )
    assert "line 2" in line


def test_a_bad_value_names_its_key(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    path = config.default_config_path()
    path.write_text('[daemon]\nport = "seven"\n', encoding="utf-8")
    assert _run("project list", monkeypatch, capsys) == (
        f"bettermemory: the config does not load: malformed config in {path}: "
        '[daemon] port = "seven" must be an integer'
    )


def test_a_config_that_cannot_be_read_ends_a_command_in_one_line(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    path = config.default_config_path()
    path.unlink()
    path.mkdir()
    line = _run("project list", monkeypatch, capsys)
    assert line.startswith("bettermemory: the config does not load: [Errno ")
    assert path.name in line


def test_an_error_of_another_file_keeps_its_traceback(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    def failing() -> None:
        raise PermissionError(13, "Permission denied", "another.toml")

    monkeypatch.setattr("bettermemory.cli.main", failing)
    monkeypatch.setattr(sys, "argv", ["bettermemory", "project", "list"])
    with pytest.raises(PermissionError):
        _entry.main()


@pytest.fixture
def store_named(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    monkeypatch.setenv("BETTERMEMORY_DIR", str(tmp_path / "store"))
    path = config.default_config_path()
    path.write_text('[daemon]\nport = "seven"\n', encoding="utf-8")
    return path


def test_the_shim_serves_a_running_daemon_whatever_the_config_says(
    store_named: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The store is named without the config, as for the hooks, and the daemon
    reads the port itself."""
    served: list[object] = []

    async def serve(state: dict[str, Any], *_args: object) -> None:
        served.append(state["pid"])

    monkeypatch.setattr(
        _daemon_client, "ensure_daemon", lambda *_a, **_k: {"port": 1, "pid": 7}
    )
    monkeypatch.setattr(shim, "_serve_through_daemon", serve)
    shim.run_shim()
    assert served == [7]


def test_the_shim_with_no_daemon_says_only_what_is_wrong(
    store_named: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    caplog: pytest.LogCaptureFixture,
) -> None:
    def exited(store_path: Path, *_args: object, **_kwargs: object) -> None:
        raise _daemon_client.DaemonExited(store_path, 1, "its line", tmp_path / "log")

    monkeypatch.setattr(_daemon_client, "ensure_daemon", exited)
    line = _run("", monkeypatch, capsys)
    assert isinstance(line, str) and f"in {store_named}: [daemon] port" in line
    assert "in-process" not in caplog.text
    assert not os.path.exists(tmp_path / "store")
