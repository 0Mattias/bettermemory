"""An owner's open that rekeys a store (`store_open._open_rekeyed`) loses no
key and leaves the key ring as it was when it fails (ENG-416): the new key
waits in the pending key file until the row naming it commits, the decision
is read again under the write lock, and the origin anchor is written before
the commit."""

from __future__ import annotations

import sqlite3
import threading
import time
from pathlib import Path
from typing import Any

import pytest

from bettermemory import log as log_module
from bettermemory import store as store_module
from bettermemory import store_keys, store_open
from bettermemory._fsutil import atomic_write_bytes
from bettermemory.cli._common import open_owner_store
from bettermemory.log import REKEY, KeyRing, fingerprint
from bettermemory.store import STORE_FILENAME, Store
from bettermemory.store_admission import StoreRefusedError


def _store(tmp_path: Path) -> tuple[Path, KeyRing]:
    path = tmp_path / "store" / STORE_FILENAME
    with Store.create(path) as store:
        return path, store._keyring


def _named(path: Path) -> str:
    conn = sqlite3.connect(path)
    try:
        row = conn.execute(
            "SELECT value FROM meta WHERE key = 'key_fingerprint'"
        ).fetchone()
        return str(row[0])
    finally:
        conn.close()


def _rekeys(path: Path) -> int:
    conn = sqlite3.connect(path)
    try:
        return int(
            conn.execute(
                "SELECT COUNT(*) FROM log WHERE kind = ?", (REKEY,)
            ).fetchone()[0]
        )
    finally:
        conn.close()


def _files(ring: KeyRing) -> dict[str, bytes]:
    """Every key file, by name."""
    return {p.name: p.read_bytes() for p in ring.keys_dir.glob("*.key*") if p.is_file()}


def _current(ring: KeyRing) -> str:
    key = ring.load_current()
    assert key is not None
    return fingerprint(key)


def test_a_rekey_that_cannot_commit_changes_no_key(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Each failed open used to retire the key in hand and write another."""
    path, ring = _store(tmp_path)
    ring.current_path().write_bytes(b"\xee" * 32)
    before = _files(ring)
    named = _named(path)
    monkeypatch.setattr(store_module, "CLI_BUSY_TIMEOUT_SECONDS", 0.05)
    holder = sqlite3.connect(path, isolation_level=None)
    try:
        holder.execute("BEGIN IMMEDIATE")
        for _ in range(3):
            with pytest.raises(sqlite3.OperationalError):
                Store.open_or_create(path)
    finally:
        holder.close()
    assert _files(ring) == before
    assert _named(path) == named
    Store.open_or_create(path).close()
    assert _named(path) == _current(ring)
    assert _rekeys(path) == 1


def test_owners_that_rekey_at_once_write_one_key(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The later owner used to write its key over the first one's, whose
    fingerprint meta could then name with no file holding it. Each key file
    is written slowly, so every owner has read the key missing by then."""
    path, ring = _store(tmp_path)
    ring.current_path().unlink()

    def slow(target: Path, data: bytes, **kwargs: Any) -> None:
        if target.name.startswith(ring.store_id) and ".key" in target.name:
            time.sleep(0.2)
        atomic_write_bytes(target, data, **kwargs)

    monkeypatch.setattr(log_module, "atomic_write_bytes", slow)
    gate = threading.Barrier(4)
    failed: list[BaseException] = []

    def run() -> None:
        gate.wait()
        try:
            Store.open_or_create(path).close()
        except BaseException as exc:
            failed.append(exc)

    owners = [threading.Thread(target=run) for _ in range(4)]
    for owner in owners:
        owner.start()
    for owner in owners:
        owner.join()
    assert failed == []
    assert _rekeys(path) == 1
    assert _named(path) == _current(ring)


class _Killed(BaseException):
    pass


def test_a_kill_after_the_commit_leaves_the_history_anchored_at_the_rekey(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The next open used to anchor this machine's history at seq 1, under
    the key the rekey replaced."""
    path, ring = _store(tmp_path)
    ring.current_path().write_bytes(b"\xee" * 32)
    ring.origin_path().unlink()

    def killed(*_args: object) -> None:
        raise _Killed

    with monkeypatch.context() as patched:
        patched.setattr(store_open, "finish_rotation", killed)
        with pytest.raises(_Killed):
            Store.open_or_create(path)
    Store.open_or_create(path).close()
    origin = ring.read_origin()
    assert origin is not None and origin.key_fingerprint == _named(path)
    assert _named(path) == _current(ring)
    assert not store_keys.pending_key_path(ring).exists()
    assert _rekeys(path) == 1


def test_a_taken_retired_name_refuses_the_rekey_and_keeps_the_key(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    """The key in hand used to be deleted, whatever the file at its retired
    name held. A command ends in one line naming that file."""
    path, ring = _store(tmp_path)
    key = b"\xee" * 32
    ring.current_path().write_bytes(key)
    taken = ring.retired_path(fingerprint(key))
    taken.write_bytes(b"\xdd" * 32)
    before = _files(ring)
    with pytest.raises(StoreRefusedError, match="holds another key"):
        Store.open_or_create(path)
    assert _files(ring) == before
    with pytest.raises(SystemExit) as ended:
        open_owner_store(path)
    assert ended.value.code == 1
    said = capsys.readouterr().err
    assert str(taken) in said and said.count("\n") == 1
    taken.unlink()
    Store.open_or_create(path).close()
    assert _files(ring)[taken.name] == key


def test_retiring_a_key_keeps_it_when_its_name_is_taken(tmp_path: Path) -> None:
    _path, ring = _store(tmp_path)
    key = ring.load_current()
    assert key is not None
    ring.retired_path(fingerprint(key)).write_bytes(b"\xdd" * 32)
    with pytest.raises(FileExistsError):
        ring.retire_current()
    assert ring.load_current() == key
