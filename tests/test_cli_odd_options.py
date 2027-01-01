"""What the command line answers to an option out of range, a name it does
not know, a group without a command and a reader that leaves early."""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

import pytest

from bettermemory.server import main
from bettermemory.store import STORE_FILENAME, Store

from .conftest import shielded_child_env


@pytest.fixture
def store(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Store:
    monkeypatch.setenv("BETTERMEMORY_DIR", str(tmp_path / "store"))
    (tmp_path / "store").mkdir()
    return Store.create(tmp_path / "store" / STORE_FILENAME)


def _refused(argv: list[str], monkeypatch: pytest.MonkeyPatch) -> object:
    monkeypatch.setattr(sys, "argv", ["bettermemory", *argv])
    with pytest.raises(SystemExit) as exc:
        main()
    return exc.value.code


@pytest.mark.parametrize("limit", ["0", "-3", "x"])
def test_the_conflicts_limit_is_refused_by_its_own_name(
    store: Store,
    limit: str,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    code = _refused(["review", "conflicts", f"--limit={limit}"], monkeypatch)
    err = capsys.readouterr().err
    assert code == 2
    assert "--limit" in err
    assert "max_results" not in err


@pytest.mark.parametrize("ruling", ["--verdict=compatible", "--note=same fact"])
def test_a_ruling_that_names_no_pair_is_refused(
    store: Store,
    ruling: str,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    assert _refused(["review", "conflicts", ruling], monkeypatch) == 2
    said = capsys.readouterr()
    assert "name it with --resolve" in said.err and said.out == ""


def test_a_kind_nothing_writes_is_no_empty_export(
    store: Store, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """A misspelt kind exported nothing and exited 0, which a scheduled job
    reads as nothing new."""
    code = _refused(["log", "export", "--kinds", "memory_putt"], monkeypatch)
    said = capsys.readouterr()
    assert (code, said.out) == (2, "")
    assert "did you mean memory_put?" in said.err


def test_a_kind_only_the_log_knows_is_exported(
    store: Store, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """A later build's kinds are known by their rows."""
    store.record_event("from_a_later_build", session_id="s1")
    code = _refused(["log", "export", "--kinds", "from_a_later_build"], monkeypatch)
    assert code == 0
    assert "from_a_later_build" in capsys.readouterr().out


def test_a_removal_window_past_the_calendar_is_refused(
    store: Store, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    code = _refused(["tombstones", "prune", "--older-than=99999999999"], monkeypatch)
    assert code == 2
    assert "--older-than is at most" in capsys.readouterr().err


@pytest.mark.parametrize(
    "group",
    [
        "backup",
        "capture",
        "config",
        "episodes",
        "index",
        "key",
        "log",
        "membership",
        "memory",
        "migrate",
        "outside",
        "project",
        "review",
        "security",
        "tombstones",
    ],
)
def test_a_group_without_a_command_prints_its_help_and_exits_2(
    store: Store,
    group: str,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    assert _refused([group], monkeypatch) == 2
    assert f"usage: bettermemory {group}" in capsys.readouterr().out


@pytest.mark.parametrize(
    ("argv", "said"),
    [
        (["memory", "history", "ID"], "ID: memory, active"),
        (["memory", "verify", "ID"], "Checked ID"),
        (["memory", "move", "ID", "--project", "global"], "ID is already in"),
        (["project", "why", "ID"], "ID: no home recorded"),
        (["review", "standing", "--answer", "ID=0.1"], "Answered: 1"),
        (["tombstones", "restore", "ID"], "Restored ID"),
    ],
)
def test_an_id_in_lower_case_names_its_record(
    store: Store,
    argv: list[str],
    said: str,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """As the file names of a mirror spell it."""
    memory = store.write(content="The build runs on Tuesdays.", scopes=["tools"])
    if argv[0] == "tombstones":
        store.tombstone(memory.id, reason="asked to", session="s1")
    typed = [part.replace("ID", memory.id.lower()) for part in argv]
    monkeypatch.setattr(sys, "argv", ["bettermemory", *typed])
    try:
        main()
    except SystemExit as exc:
        assert exc.code in (None, 0)
    assert said.replace("ID", memory.id) in capsys.readouterr().out


@pytest.mark.skipif(
    sys.platform == "win32", reason="Windows signals a closed pipe differently"
)
def test_a_reader_that_leaves_early_meets_no_traceback(
    store: Store, tmp_path: Path
) -> None:
    for number in range(400):
        store.write(content=f"Fact {number}: " + "words " * 60, scopes=["tools"])
    store.close()
    child = subprocess.Popen(
        [sys.executable, "-m", "bettermemory", "export"],
        env={**shielded_child_env(), "BETTERMEMORY_DIR": str(tmp_path / "store")},
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    assert child.stdout is not None and child.stderr is not None
    child.stdout.read(20)
    child.stdout.close()
    said = child.stderr.read().decode()
    child.stderr.close()
    assert child.wait(timeout=60) == 1
    assert "Traceback" not in said
    assert "BrokenPipe" not in said
