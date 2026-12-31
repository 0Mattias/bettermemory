"""A command that the machine refuses says so in one line, not in a traceback."""

from __future__ import annotations

import errno
import os
import sqlite3
import sys
from pathlib import Path

import pytest

from bettermemory import _entry, cli
from bettermemory.store import STORE_FILENAME, Store


@pytest.mark.skipif(
    sys.platform == "win32" or os.geteuid() == 0,
    reason="needs a folder closed to writing",
)
@pytest.mark.parametrize("command", ["review standing", "membership migrate"])
def test_a_store_in_a_folder_closed_to_writing(
    command: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    folder = tmp_path / "store"
    folder.mkdir()
    path = folder / STORE_FILENAME
    Store.open_or_create(path).close()
    monkeypatch.setenv("BETTERMEMORY_DIR", str(folder))
    monkeypatch.setattr(sys, "argv", ["bettermemory", *command.split()])
    path.chmod(0o400)
    folder.chmod(0o500)
    try:
        with pytest.raises(SystemExit) as ended:
            _entry.main()
    finally:
        folder.chmod(0o700)
        path.chmod(0o600)
    line = ended.value.code
    assert isinstance(line, str) and line.startswith("bettermemory: ")
    assert "readonly" in line and "\n" not in line


def test_a_full_disk_is_said_and_a_fault_of_ours_is_raised(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    raised: list[Exception] = [OSError(errno.ENOSPC, "No space left on device", "/s")]

    def failing() -> None:
        raise raised[0]

    monkeypatch.setattr(cli, "main", failing)
    monkeypatch.setattr(sys, "argv", ["bettermemory", "project", "list"])
    with pytest.raises(SystemExit) as ended:
        _entry.main()
    assert "No space left on device: '/s'" in str(ended.value.code)
    for fault in (OSError(errno.EBADF, "x"), sqlite3.OperationalError("no such table")):
        raised[0] = fault
        with pytest.raises(type(fault)):
            _entry.main()
