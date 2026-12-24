"""``Store.open_or_create`` refuses to create an empty store beside an
un-migrated v8 directory: a server pointed at such a directory would
otherwise serve nothing and say nothing, which is what happened to the
developer's install on 2026-09-26. ``bettermemory migrate v8`` is the
answer, and the error names it."""

from __future__ import annotations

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
