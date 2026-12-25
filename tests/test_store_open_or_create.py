"""``Store.open_or_create`` refuses to create an empty store beside an
un-migrated v8 directory: a server pointed at such a directory would
otherwise serve nothing and say nothing, which is what happened to the
developer's install on 2026-09-26. ``bettermemory migrate v8`` is the
answer, and the error names it."""

from __future__ import annotations

import contextlib
import shutil
import sqlite3
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

from bettermemory import restore_lock
from bettermemory import store as store_module
from bettermemory.log import KeyRing
from bettermemory.store import STORE_FILENAME, Store, UnmigratedV8DirectoryError
from bettermemory.store_schema import ADDITIVE_SCHEMA, MEMBERSHIP_SCHEMA, SCHEMA

from .conftest import shielded_child_env


def test_an_empty_directory_gets_a_new_store(tmp_path: Path) -> None:
    with Store.open_or_create(tmp_path / "fresh" / STORE_FILENAME) as store:
        assert store.count_memories() == 0
    assert (tmp_path / "fresh" / STORE_FILENAME).is_file()


@pytest.mark.parametrize(
    "marker",
    [
        "2026-05-07-a-memory-01KR8BXGMCK7YB3G9DW2Y5XC8C.md",
        ".events.jsonl",
        ".events.03.jsonl",
    ],
)
def test_a_v8_directory_without_a_store_is_refused(tmp_path: Path, marker: str) -> None:
    v8 = tmp_path / "v8"
    v8.mkdir()
    (v8 / marker).write_text("")
    with pytest.raises(UnmigratedV8DirectoryError) as caught:
        Store.open_or_create(v8 / STORE_FILENAME)
    assert "migrate v8" in str(caught.value)
    assert not (v8 / STORE_FILENAME).exists()


def test_a_migrated_directory_opens_its_store(tmp_path: Path) -> None:
    v8 = tmp_path / "v8"
    v8.mkdir()
    (v8 / ".events.jsonl").write_text("")
    Store.create(v8 / STORE_FILENAME).close()
    with Store.open_or_create(v8 / STORE_FILENAME) as store:
        assert store.count_memories() == 0


def test_an_unrelated_markdown_file_is_not_a_v8_marker(tmp_path: Path) -> None:
    d = tmp_path / "notes"
    d.mkdir()
    (d / "README.md").write_text("# notes")
    with Store.open_or_create(d / STORE_FILENAME) as store:
        assert store.count_memories() == 0


def _open_at_once(path: Path, openers: int) -> list[str]:
    """What each of `openers` threads' `Store.open_or_create` of `path` gave:
    the store's id, or the error."""
    gate = threading.Barrier(openers)
    got: list[str] = []

    def run() -> None:
        gate.wait()
        try:
            with Store.open_or_create(path) as store:
                got.append(store._store_id)
        except Exception as exc:
            got.append(repr(exc))

    threads = [threading.Thread(target=run) for _ in range(openers)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    return got


def test_owners_that_open_a_fresh_store_at_once_open_one_store(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """ENG-352: the store is made in place and its meta rows commit after its
    key is written, so an owner that found the file in between refused it as
    carrying no store id. The creator is held there past the wait of a
    writing open (`restore_lock.OPEN_WAIT_SECONDS`), and nothing of the lock
    stays beside the store. Windows locks the record file itself and removes
    no open file, so one an owner still waited on may stay there, empty,
    which no open reads as a restore (`RestoreLock.release`)."""
    monkeypatch.setattr(restore_lock, "OPEN_WAIT_SECONDS", 0.1)
    create_key = KeyRing.create_key
    drawn: list[KeyRing] = []

    def slow(ring: KeyRing) -> bytes:
        drawn.append(ring)
        time.sleep(0.5)
        return create_key(ring)

    monkeypatch.setattr(KeyRing, "create_key", slow)
    path = tmp_path / "fresh" / STORE_FILENAME
    got = _open_at_once(path, 4)
    assert got == [drawn[0].store_id] * 4
    assert len(drawn) == 1
    lock = restore_lock.lock_path(path)
    if sys.platform == "win32" and lock.exists():
        assert lock.read_bytes() == b""
        lock.unlink()
    # Connections that close at the same moment each leave the write-ahead log
    # to the other: SQLite removes it when one closes alone.
    Store.open_or_create(path).close()
    assert [p.name for p in path.parent.iterdir()] == [STORE_FILENAME]


def test_a_create_that_never_ends_is_waited_for_so_long(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The wait is bounded: past `store.CREATE_WAIT_SECONDS` the open is
    refused, with no store made."""
    monkeypatch.setattr(restore_lock, "OPEN_WAIT_SECONDS", 0.05)
    monkeypatch.setattr(store_module, "CREATE_WAIT_SECONDS", 0.2)
    path = tmp_path / STORE_FILENAME
    held = restore_lock.acquire(path)
    assert held is not None
    try:
        got = _open_at_once(path, 1)
        assert "RestoreLockedError" in got[0]
        assert not path.exists()
    finally:
        held.release(clear=True)
    with Store.open_or_create(path) as store:
        assert store.count_memories() == 0


_OWNER = """
import sys
from bettermemory.store import Store
sys.stdin.read(1)
with Store.open_or_create(sys.argv[1]) as store:
    print(store._store_id)
"""


def test_owner_processes_open_one_fresh_store(tmp_path: Path) -> None:
    """The same race between real processes, as a daemon still starting and
    the shim's in-process fallback run it."""
    path = tmp_path / "fresh" / STORE_FILENAME
    owners = [
        subprocess.Popen(
            [sys.executable, "-c", _OWNER, str(path)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=shielded_child_env(),
        )
        for _ in range(4)
    ]
    for owner in owners:
        assert owner.stdin is not None
        owner.stdin.write("g")
        owner.stdin.flush()
    done = [owner.communicate(timeout=60) for owner in owners]
    assert [owner.returncode for owner in owners] == [0] * 4, done
    assert len({out for out, _err in done}) == 1


def _left_half_made(path: Path, *, rows: bool = False) -> None:
    """What a first start leaves that is killed, or out of room, before its
    first commit: tables, and nothing in them."""
    path.parent.mkdir(parents=True)
    conn = sqlite3.connect(path)
    conn.executescript(SCHEMA)
    if rows:
        conn.execute("INSERT INTO meta(key, value) VALUES ('engine_version', '9')")
        conn.commit()
    conn.close()
    path.with_name(f"{path.name}-wal").write_bytes(b"")


def test_a_first_start_that_was_stopped_is_made_again(tmp_path: Path) -> None:
    """Every later start met "no such table: meta", or a store with no id,
    for ever, with room on the disk again."""
    path = tmp_path / "half" / STORE_FILENAME
    _left_half_made(path)
    with Store.open_or_create(path) as store:
        assert store.count_memories() == 0
        first = store.store_id
    with Store.open_or_create(path) as store:
        assert store.store_id == first
    empty = tmp_path / "empty" / STORE_FILENAME
    empty.parent.mkdir()
    empty.touch()
    Store.open_or_create(empty).close()


def test_a_first_start_that_runs_out_of_room_is_made_again(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    def full(*_args: object, **_kwargs: object) -> None:
        raise sqlite3.OperationalError("database or disk is full")

    path = tmp_path / "full" / STORE_FILENAME
    with monkeypatch.context() as patched:
        patched.setattr(Store, "_append", full)
        with pytest.raises(sqlite3.OperationalError, match="full"):
            Store.open_or_create(path)
        assert path.is_file()
        # Still full: it says that, and does not go round for ever.
        with pytest.raises(sqlite3.OperationalError, match="full"):
            Store.open_or_create(path)
    Store.open_or_create(path).close()


def test_a_file_with_a_row_in_any_table_is_left(tmp_path: Path) -> None:
    path = tmp_path / "s" / STORE_FILENAME
    path.parent.mkdir()
    with contextlib.closing(sqlite3.connect(path)) as conn:
        for script in (SCHEMA, MEMBERSHIP_SCHEMA, ADDITIVE_SCHEMA):
            conn.executescript(script)
        conn.execute("INSERT INTO forgets VALUES ('01J', 't', 'd', 's')")
        conn.commit()
    with pytest.raises((ValueError, sqlite3.DatabaseError)):
        Store.open_or_create(path)
    assert not path.with_name(f"{path.name}.half-made").exists()


def test_a_file_that_holds_a_row_or_is_no_store_is_left(tmp_path: Path) -> None:
    kept = tmp_path / "kept" / STORE_FILENAME
    _left_half_made(kept, rows=True)
    with pytest.raises((ValueError, sqlite3.DatabaseError)):
        Store.open_or_create(kept)
    with contextlib.closing(sqlite3.connect(kept)) as conn:
        assert conn.execute("SELECT value FROM meta").fetchall() == [("9",)]
    other = tmp_path / "other" / STORE_FILENAME
    other.parent.mkdir()
    page = b"not a database, and long enough to be read as one" * 40
    other.write_bytes(page)
    with pytest.raises((ValueError, sqlite3.DatabaseError)):
        Store.open_or_create(other)
    assert other.read_bytes() == page


def test_without_the_lock_a_half_made_store_is_left(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Another owner may be making it just now."""
    path = tmp_path / "half" / STORE_FILENAME
    _left_half_made(path)

    def none(*_args: object, **_kwargs: object) -> None:
        raise OSError("no locks here")

    monkeypatch.setattr(restore_lock, "acquire", none)
    with pytest.raises((ValueError, sqlite3.DatabaseError)):
        Store.open_or_create(path)
    assert path.is_file()


def test_a_store_that_was_emptied_is_said_to_be_lost(tmp_path: Path) -> None:
    """Its key ring still names the file. The start works, as it does for one
    who deleted a store and was stopped making the next."""
    path = tmp_path / "s" / STORE_FILENAME
    for _ in range(2):
        Store.open_or_create(path).close()
        path.write_bytes(b"")
    with Store.open_or_create(path) as store:
        assert len(store.store_orphans()) == 1
        assert store.count_memories() == 0


def test_one_half_made_store_is_kept_with_what_it_held(tmp_path: Path) -> None:
    path = tmp_path / "s" / STORE_FILENAME
    kept = path.with_name(f"{path.name}.half-made")
    for n in range(2):
        shutil.rmtree(path.parent, ignore_errors=True)
        _left_half_made(path)
        whole = path.read_bytes()
        Store.open_or_create(path, keys_dir=tmp_path / f"keys{n}").close()
        assert kept.read_bytes()[100:] == whole[100:]
    names = {p.name for p in path.parent.iterdir()}
    assert names - {f"{path.name}.restore-lock"} <= {
        path.name,
        kept.name,
        f"{kept.name}-wal",
    }


def test_a_store_that_is_being_made_is_left(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """By a release candidate that takes no lock for it."""
    monkeypatch.setattr(store_module, "CREATE_WAIT_SECONDS", 1.0)
    path = tmp_path / "s" / STORE_FILENAME
    _left_half_made(path)
    maker = sqlite3.connect(path)
    try:
        maker.execute("PRAGMA journal_mode = WAL")
        maker.execute("SELECT * FROM meta").fetchall()
        with pytest.raises((ValueError, sqlite3.DatabaseError)):
            Store.open_or_create(path)
        maker.execute("INSERT INTO meta(key, value) VALUES ('mine', '1')")
        maker.commit()
        assert maker.execute("SELECT value FROM meta").fetchall() == [("1",)]
    finally:
        maker.close()


def test_a_half_made_store_behind_a_link_is_made_where_it_leads(tmp_path: Path) -> None:
    real = tmp_path / "volume" / STORE_FILENAME
    _left_half_made(real)
    link = tmp_path / "here" / STORE_FILENAME
    link.parent.mkdir()
    try:
        link.symlink_to(real)
    except OSError:
        pytest.skip("no symbolic links here")
    Store.open_or_create(link).close()
    assert link.is_symlink()
    with Store.open(real) as store:
        assert store.count_memories() == 0


@pytest.mark.skipif(sys.platform == "win32", reason="the record file is the lock")
def test_where_nothing_can_be_locked_a_half_made_store_is_left(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    def refuse(*_args: object, **_kwargs: object) -> bool:
        raise restore_lock._Unlockable(OSError(95, "not supported"))

    path = tmp_path / "s" / STORE_FILENAME
    _left_half_made(path)
    monkeypatch.setattr(restore_lock, "_lock_within", refuse)
    monkeypatch.setattr(restore_lock, "_RECORD_MODE_DIRS", set())
    with pytest.raises((ValueError, sqlite3.DatabaseError)):
        Store.open_or_create(path)
    assert path.is_file()
