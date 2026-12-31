"""The read-only commands write nothing to a store file or beside it (ENG-104).

`log verify`, `log export`, `log anchor`, `security scan --store`,
`doctor`, `stats` and `memory history` opened the store through the
writing opener with ``allow_rekey=False``: no rekey, but the open still
switched a rollback-journal file to WAL (its header's bytes), made the
file owner-only, added the membership tables an older build's store
lacks, and created the ``-wal`` and ``-shm`` it then removed. They now
open with ``read_only=True`` (`store_schema.connect_read_only`): SQLite's
``mode=ro`` in place where that creates nothing, a private copy for a
closed WAL-mode store.

Each command runs in process against three stores: a current one (closed,
WAL, as this build leaves it), an older one (an earlier build's store
without the membership tables, saved in rollback-journal mode at 0640, as
a bundle's snapshot copied out is), and a live one (another connection
holds it open, so its ``-wal`` and ``-shm`` are there). After each, the
file's bytes, mode and modification time, the names beside it and its
directory's modification time (which an entry created and removed again
moves) are what they were, and no private copy is left. A live store's
``-shm`` is the one file a reader writes, as every reader of it does; its
name and mode are checked, not its bytes. Names this change adds are read
through their modules where they are used, so the file collects on a
build without them and each test fails there on its own.
"""

from __future__ import annotations

import contextlib
import gc
import os
import sqlite3
import stat
import subprocess
import sys
import tempfile
from collections.abc import Iterator
from datetime import datetime, timezone
from pathlib import Path

import pytest

from bettermemory import (
    _daemon_client,
    claude_paths,
    config,
    sandbox_settings,
    store_schema,
)
from bettermemory import store as store_module
from bettermemory.models import Confidence, Memory, Source, generate_ulid
from bettermemory.server import main as cli_main
from bettermemory.store import STORE_FILENAME, Store
from bettermemory.store_schema import MEMBERSHIP_TABLES

from .conftest import set_git_discovery_ceiling, shielded_child_env

COMMANDS: dict[str, list[str]] = {
    "log verify": ["log", "verify"],
    "log export": ["log", "export"],
    "log anchor": ["log", "anchor"],
    "security scan --store": ["security", "scan", "--store", "{store}"],
    "doctor": ["doctor"],
    "stats": ["stats"],
    "memory history": ["memory", "history", "{record}"],
    "key show": ["key", "show"],
    "tombstones list": ["tombstones", "list"],
    "tombstones prune --dry-run": [
        *("tombstones", "prune", "--older-than", "5", "--dry-run")
    ],
    "rollback": ["rollback", "--by-actor", "x"],
    "rollback --apply": ["rollback", "--by-actor", "x", "--apply"],
    "outside list": ["outside", "list"],
    "episodes list": ["episodes", "list"],
    "episodes prune --dry-run": ["episodes", "prune", "--dry-run"],
    "capture review": ["capture", "review"],
    "capture undo": ["capture", "undo", "a-batch"],
    "project list": ["project", "list"],
    "project show": ["project", "show", "P001"],
    "project why": ["project", "why", "{record}"],
    "project pending": ["project", "pending"],
    "project folder": ["project", "folder", "Q001"],
    "review conflicts": ["review", "conflicts"],
    "export": ["export"],
    "export --mirror": ["export", "--mirror", "{mirror}"],
    "membership export": ["membership", "export"],
}
SHAPES = ("current", "older", "live")


def _memory(body: str) -> Memory:
    now = datetime.now(timezone.utc)
    return Memory(
        id=generate_ulid(),
        created=now,
        updated=now,
        scopes=["tools"],
        confidence=Confidence.MEDIUM,
        source=Source.EXPLICIT,
        body=body.strip() + "\n",
    )


@pytest.fixture
def quiet_home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Doctor reads Claude Code's settings and the daemon's state: a fake
    home, the managed settings path and the state directory under the
    test's directory."""
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    monkeypatch.delenv(claude_paths.CLAUDE_CONFIG_DIR_ENV, raising=False)
    managed = tmp_path / "managed" / "managed-settings.json"
    monkeypatch.setattr(
        sandbox_settings, "claude_managed_settings_path", lambda platform=None: managed
    )
    monkeypatch.setenv(_daemon_client.STATE_DIR_ENV, str(tmp_path / "state"))
    set_git_discovery_ceiling(tmp_path, monkeypatch)


@pytest.fixture
def scratch(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """Where `tempfile` puts a private copy, so a copy left behind shows."""
    directory = tmp_path / "scratch"
    directory.mkdir()
    monkeypatch.setattr(tempfile, "tempdir", str(directory))
    return directory


def _sql(path: Path, *statements: str) -> None:
    conn = sqlite3.connect(str(path), isolation_level=None)
    try:
        for statement in statements:
            conn.execute(statement)
    finally:
        conn.close()


def _store(tmp_path: Path, shape: str) -> tuple[Path, str, sqlite3.Connection | None]:
    """A store of `shape`, the id of a memory in it, and the connection
    that holds a live one open."""
    path = (tmp_path / "stores" / shape / STORE_FILENAME).resolve()
    with Store.create(path) as created:
        memory = _memory("the staging database listens on 5432")
        created.put_memory(memory)
    if shape == "older":
        _sql(
            path,
            *(f"DROP TABLE {table}" for table in MEMBERSHIP_TABLES),
            "DROP INDEX log_corroborations",
            "PRAGMA journal_mode = DELETE",
        )
        path.chmod(0o640)
    holder = None
    if shape == "live":
        holder = sqlite3.connect(str(path), isolation_level=None)
        holder.execute("SELECT COUNT(*) FROM log").fetchone()
    return path, memory.id, holder


def _state(path: Path) -> dict[str, object]:
    """The file's bytes, mode and mtime, every name beside it with its
    mode, and its directory's mtime. A live store's ``-shm`` is written by
    every reader of it, so its bytes are not part of this."""
    status = path.stat()
    return {
        "bytes": path.read_bytes(),
        "mode": stat.S_IMODE(status.st_mode),
        "mtime": status.st_mtime_ns,
        "beside": sorted(
            (p.name, stat.S_IMODE(p.stat().st_mode)) for p in path.parent.iterdir()
        ),
        "directory_mtime": path.parent.stat().st_mtime_ns,
    }


def _argv(command: str, store: Path, record: str) -> list[str]:
    mirror = store.parents[2] / "mirror"
    return [
        part.format(store=store, record=record, mirror=mirror)
        for part in COMMANDS[command]
    ]


def _run(
    argv: list[str],
    *,
    store: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> tuple[int, str, str]:
    monkeypatch.setattr(sys, "argv", ["bettermemory", *argv])
    monkeypatch.setenv("BETTERMEMORY_DIR", str(store.parent))
    code = 0
    try:
        cli_main()
    except SystemExit as exc:
        code = exc.code if isinstance(exc.code, int) else 1
    out, err = capsys.readouterr()
    return code, out, err


@pytest.fixture
def stores(tmp_path: Path) -> Iterator[dict[str, tuple[Path, str]]]:
    made: dict[str, tuple[Path, str]] = {}
    holders: list[sqlite3.Connection] = []
    for shape in SHAPES:
        path, record, holder = _store(tmp_path, shape)
        made[shape] = (path, record)
        if holder is not None:
            holders.append(holder)
    yield made
    for holder in holders:
        holder.close()


@pytest.mark.parametrize("shape", SHAPES)
@pytest.mark.parametrize("command", list(COMMANDS))
def test_the_command_leaves_the_store_as_it_was(
    command: str,
    shape: str,
    stores: dict[str, tuple[Path, str]],
    scratch: Path,
    quiet_home: None,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    path, record = stores[shape]
    argv = _argv(command, path, record)
    before = _state(path)
    code, out, err = _run(argv, store=path, monkeypatch=monkeypatch, capsys=capsys)
    after = _state(path)
    assert "cannot read the store" not in err, err
    assert "is not opened" not in err, err
    assert code in (0, 1, 2, 3), (code, err)
    assert out or err
    for part in ("bytes", "mode", "mtime", "beside", "directory_mtime"):
        assert after[part] == before[part], part
    # Windows keeps the copy until its store closes, which the end of the
    # command's own process does. Here the run's fixture still holds the store.
    for each in gc.get_objects():
        if type(each) is Store:
            each.close()
    assert list(scratch.iterdir()) == []


@pytest.mark.parametrize("command", [c for c in COMMANDS if c != "doctor"])
def test_the_command_makes_no_store(
    command: str,
    tmp_path: Path,
    quiet_home: None,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """A mistyped directory is said to hold no store, and still holds none."""
    path = tmp_path / "stores" / "mistyped" / STORE_FILENAME
    before = sorted(tmp_path.rglob("*"))
    argv = _argv(command, path, generate_ulid())
    code, out, err = _run(argv, store=path, monkeypatch=monkeypatch, capsys=capsys)
    assert (code, out) == (2, ""), err
    assert "no bettermemory 9 store at" in err
    assert sorted(tmp_path.rglob("*")) == before


def test_a_reading_command_names_the_import_a_version_8_folder_needs(
    tmp_path: Path,
    quiet_home: None,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    path = tmp_path / "v8" / STORE_FILENAME
    (path.parent / ".tombstones").mkdir(parents=True)
    argv = ["tombstones", "list"]
    code, out, err = _run(argv, store=path, monkeypatch=monkeypatch, capsys=capsys)
    assert (code, out) == (2, "")
    assert "run `bettermemory migrate v8` to import it" in err
    assert not path.exists()


@pytest.mark.parametrize("command", list(COMMANDS))
def test_the_command_writes_no_key_for_one_that_is_away(
    command: str,
    tmp_path: Path,
    quiet_home: None,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """A key directory on a volume that is not mounted right now: the store
    is read, and neither a key nor a rekey row is written."""
    path, record, _ = _store(tmp_path, "current")
    away = tmp_path / "away"
    away.mkdir()
    monkeypatch.setenv(config.KEYS_DIR_ENV, str(away))
    before = _state(path)
    argv = _argv(command, path, record)
    code, out, err = _run(argv, store=path, monkeypatch=monkeypatch, capsys=capsys)
    assert code in (0, 1, 2, 3), (code, err)
    assert out or err
    assert list(away.iterdir()) == []
    assert _state(path) == before


def test_the_memories_that_wait_for_an_answer_are_listed_without_a_new_key(
    tmp_path: Path,
    quiet_home: None,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """`review standing` finds the caller's project, which writes its folder's
    row; it makes no store, no key and no row of its own all the same."""
    argv = ["review", "standing"]
    nowhere = tmp_path / "stores" / "mistyped" / STORE_FILENAME
    code, out, err = _run(argv, store=nowhere, monkeypatch=monkeypatch, capsys=capsys)
    assert (code, out) == (2, "") and "no bettermemory 9 store at" in err
    assert not nowhere.parent.exists()
    path, _, _ = _store(tmp_path, "current")
    with monkeypatch.context() as patch:
        code, out, err = _run(argv, store=path, monkeypatch=patch, capsys=capsys)
    assert code == 0 and "waiting for an answer: " in out, err
    with contextlib.closing(sqlite3.connect(path)) as conn:
        kinds = {kind for (kind,) in conn.execute("SELECT kind FROM log")}
    assert "answer_standing" not in kinds
    away = tmp_path / "away"
    away.mkdir()
    monkeypatch.setenv(config.KEYS_DIR_ENV, str(away))
    before = _state(path)["bytes"]
    code, out, err = _run(argv, store=path, monkeypatch=monkeypatch, capsys=capsys)
    assert code == 0 and "waiting for an answer: " in out, err
    assert list(away.iterdir()) == [] and _state(path)["bytes"] == before


def test_a_dry_run_of_the_migration_writes_no_key(
    tmp_path: Path,
    quiet_home: None,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """It writes to roll back, which takes the key: one line says it is away."""
    path, _, _ = _store(tmp_path, "current")
    away = tmp_path / "away"
    away.mkdir()
    monkeypatch.setenv(config.KEYS_DIR_ENV, str(away))
    argv = ["membership", "migrate", "--dry-run"]
    code, out, err = _run(argv, store=path, monkeypatch=monkeypatch, capsys=capsys)
    assert (code, out) == (2, "")
    assert err.splitlines()[-1].startswith("bettermemory: store ")
    assert "no key for this store" in err
    assert list(away.iterdir()) == []


@pytest.mark.skipif(
    sys.platform == "win32" or os.geteuid() == 0, reason="needs a directory mode"
)
@pytest.mark.parametrize("command", list(COMMANDS))
def test_the_command_reads_a_store_whose_directory_cannot_be_written(
    command: str,
    tmp_path: Path,
    quiet_home: None,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    path, record, _ = _store(tmp_path, "current")
    argv = _argv(command, path, record)
    path.parent.chmod(0o500)
    try:
        code, out, err = _run(argv, store=path, monkeypatch=monkeypatch, capsys=capsys)
    finally:
        path.parent.chmod(0o700)
    assert code in (0, 1, 2), (code, err)
    assert out or err


def test_a_closed_wal_store_is_read_from_a_private_copy(
    tmp_path: Path, scratch: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The copy keeps its name here, as it does on Windows."""
    monkeypatch.setattr(store_schema, "_unnamed", lambda conn, copy: copy)
    path, record, _ = _store(tmp_path, "current")
    before = _state(path)
    store = Store.open(path, read_only=True)
    try:
        copies = [p for p in scratch.rglob(STORE_FILENAME)]
        assert len(copies) == 1
        if sys.platform != "win32":  # no mode bits there; the user's own temp
            assert stat.S_IMODE(copies[0].stat().st_mode) == 0o600
            assert stat.S_IMODE(copies[0].parent.stat().st_mode) == 0o700
        assert store.path == path
        assert store.get_memory(record) is not None
        with pytest.raises(sqlite3.OperationalError, match="readonly"):
            store.put_memory(_memory("written through a read-only open"))
    finally:
        store.close()
    assert list(scratch.iterdir()) == []
    assert _state(path) == before


@pytest.mark.parametrize("shape", ["older", "live"])
def test_a_store_that_creates_nothing_is_read_in_place(
    shape: str, tmp_path: Path, scratch: Path
) -> None:
    path, record, holder = _store(tmp_path, shape)
    try:
        with Store.open(path, read_only=True) as store:
            assert list(scratch.iterdir()) == []
            assert store.get_memory(record) is not None
            assert store.status()["path"] == str(path)
    finally:
        if holder is not None:
            holder.close()


def test_the_read_only_open_refuses_what_every_opener_refuses(
    tmp_path: Path, scratch: Path
) -> None:
    """One refusal path: a store whose meta is a view is refused by the
    read-only open with the writing opener's error, and no copy is left."""
    path, _, _ = _store(tmp_path, "current")
    _sql(
        path,
        "ALTER TABLE meta RENAME TO meta_kept",
        "CREATE VIEW meta AS SELECT key, value FROM meta_kept",
    )
    before = _state(path)
    with pytest.raises(store_module.StoreRefusedError) as refused:
        Store.open(path, read_only=True)
    assert "not a store this build wrote" in str(refused.value)
    assert list(scratch.iterdir()) == []
    assert _state(path) == before


def test_a_copy_left_open_goes_with_the_store_and_at_exit(
    tmp_path: Path, scratch: Path
) -> None:
    """The review's L2: a read-only open that was never closed left its
    copy, the whole store, in the temporary directory after the process
    exited. In a child (this suite's `close_opened_stores` holds every
    store a test opens until it ends): a store dropped unclosed takes its
    copy with it when it is collected, its connection closed first
    (Windows refuses to remove a file a handle is open on, so the copy
    outlived the process there), and one still open at exit too. Where an
    open file can lose its name the copy is gone before all this, so the
    child keeps it."""
    path, _, _ = _store(tmp_path, "current")
    env = shielded_child_env()
    env.update(TMPDIR=str(scratch), TMP=str(scratch), TEMP=str(scratch))
    child = (
        "import gc, sqlite3, sys\n"
        "from pathlib import Path\n"
        "from bettermemory import store_schema\n"
        "from bettermemory.store import Store\n"
        "store_schema._unnamed = lambda conn, copy: copy\n"
        "store, scratch = Path(sys.argv[1]), Path(sys.argv[2])\n"
        "def count(): return len(list(scratch.iterdir()))\n"
        "dropped = Store.open(store, read_only=True)\n"
        "conn = dropped._conn\n"
        "seen = [count()]\n"
        "del dropped\n"
        "gc.collect()\n"
        "seen.append(count())\n"
        "try:\n"
        "    conn.execute('SELECT 1')\n"
        "except sqlite3.ProgrammingError:\n"
        "    seen.append('closed')\n"
        "else:\n"
        "    seen.append('open')\n"
        "kept = Store.open(store, read_only=True)\n"
        "seen.append(count())\n"
        "print(*seen)\n"
    )
    done = subprocess.run(
        [sys.executable, "-c", child, str(path), str(scratch)],
        env=env,
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    assert done.returncode == 0, done.stderr
    assert done.stdout.split() == ["1", "0", "closed", "1"]
    assert list(scratch.iterdir()) == []


def test_a_read_only_open_never_rekeys(tmp_path: Path) -> None:
    path, _, _ = _store(tmp_path, "current")
    with pytest.raises(ValueError, match="never rekeys"):
        Store.open(path, read_only=True, allow_rekey=True)
