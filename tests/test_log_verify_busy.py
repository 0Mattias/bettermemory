"""`log verify` beside a store that is in use.

It reads the log, the tables and the head checkpoint of a store other
processes write to. Whatever they do meanwhile, a store nobody tampered
with must never read ``tampered``; and a change somebody made by hand must
read so on a busy store as on a quiet one.
"""

from __future__ import annotations

import json
import os
import sqlite3
import subprocess
import sys
import time
import tracemalloc
from collections.abc import Iterator
from contextlib import contextmanager
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import key_lifecycle, store_fold
from bettermemory import log as chain
from bettermemory._fsutil import read_bytes_retrying
from bettermemory.key_lifecycle import rotate_key
from bettermemory.models import Confidence, Memory, Source, generate_ulid
from bettermemory.store import STORE_FILENAME, Store

ROOT = Path(__file__).resolve().parents[1]

#: Another process at the store until its stdin closes, one round at a time:
#: saves and removals, or key rotations with a save after each.
_OTHER = """
import sys, threading
from datetime import datetime, timezone
from pathlib import Path
from bettermemory.key_lifecycle import rotate_key
from bettermemory.models import Confidence, Memory, Source, generate_ulid
from bettermemory.store import Store

what, path, keys, state = sys.argv[1], *map(Path, sys.argv[2:])
stop = threading.Event()
threading.Thread(target=lambda: (sys.stdin.read(), stop.set()), daemon=True).start()
now = datetime.now(timezone.utc)

def memory():
    return Memory(id=generate_ulid(), created=now, updated=now, scopes=["tools"],
                  confidence=Confidence.MEDIUM, source=Source.EXPLICIT, body="busy\\n")

rounds = 0
if what == "write":
    with Store.open(path, keys_dir=keys, allow_rekey=True) as store:
        while not stop.is_set():
            kept = store.put_memory(memory())
            if rounds % 3 == 0:
                store.tombstone(kept.id, reason="busy")
            rounds += 1
            if rounds == 1:
                print("going", flush=True)
else:
    while not stop.is_set():
        report = rotate_key(path, apply=True, keys_dir=keys, state_dir=state)
        assert report["status"] == "done", report
        with Store.open(path, keys_dir=keys) as store:
            store.put_memory(memory())
        rounds += 1
        if rounds == 1:
            print("going", flush=True)
print(rounds, flush=True)
"""


def _memory(body: str) -> Memory:
    now = datetime.now(timezone.utc)
    return Memory(
        id=generate_ulid(),
        created=now,
        updated=now,
        scopes=["tools"],
        confidence=Confidence.MEDIUM,
        source=Source.EXPLICIT,
        body=body + "\n",
    )


@pytest.fixture
def keys(tmp_path: Path) -> Path:
    return tmp_path / "keys"


@pytest.fixture
def path(tmp_path: Path, keys: Path) -> Path:
    path = tmp_path / "store" / STORE_FILENAME
    with Store.create(path, keys_dir=keys) as store:
        with store.batch():
            for n in range(400):
                store.put_memory(_memory(f"number {n}"))
    return path


@contextmanager
def _other_process(what: str, path: Path, keys: Path) -> Iterator[list[int]]:
    """The rounds it did are in the list once the block ended."""
    done: list[int] = []
    state = path.parent.parent / "state"
    env = {
        **os.environ,
        "PYTHONPATH": str(ROOT / "src"),
        "BETTERMEMORY_STATE_DIR": str(state),
    }
    process = subprocess.Popen(
        [sys.executable, "-c", _OTHER, what, str(path), str(keys), str(state)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
        env=env,
    )
    assert process.stdin is not None and process.stdout is not None
    try:
        assert process.stdout.readline().strip() == "going"
        yield done
        process.stdin.close()
        done.append(int(process.stdout.readline()))
        assert process.wait(30) == 0
    finally:
        process.kill()
        process.wait()
        process.stdout.close()


def _verify(path: Path, keys: Path) -> dict[str, Any]:
    with Store.open(path, keys_dir=keys, read_only=True) as store:
        return store.log_verify()


def _short(report: dict[str, Any]) -> tuple[Any, ...]:
    return report["status"], report["head"]["status"], report["problems"]


def _edit(path: Path, sql: str, *params: Any) -> None:
    conn = sqlite3.connect(str(path), timeout=30, isolation_level=None)
    try:
        assert conn.execute(sql, params).rowcount == 1
    finally:
        conn.close()


@pytest.mark.parametrize("what", ["write", "rotate"])
def test_a_busy_store_never_reads_tampered(what: str, path: Path, keys: Path) -> None:
    with _other_process(what, path, keys) as done:
        reports = [_verify(path, keys) for _ in range(15)]
    assert done[0] > 1
    assert [_short(r) for r in reports if r["status"] != "ok"] == []
    assert len({r["rows"] for r in reports}) > 1
    assert _verify(path, keys)["status"] == "ok"


def test_a_change_by_hand_is_noticed_on_a_busy_store(path: Path, keys: Path) -> None:
    with Store.open(path, keys_dir=keys) as store:
        ids = store.memory_ids()
        edited, planted, row = ids[3], ids[4], store.log_rows()[9].seq
    with _other_process("write", path, keys):
        assert _verify(path, keys)["status"] == "ok"
        _edit(path, "UPDATE memories SET body = 'other' WHERE id = ?", edited)
        report = _verify(path, keys)
        assert report["status"] == "tampered"
        assert report["unaccounted_ids"] == [edited]
        _edit(path, "DELETE FROM memories WHERE id = ?", planted)
        assert _verify(path, keys)["fold"]["tables"]["memories"]["missing"] == [planted]
        _edit(path, "UPDATE log SET payload = '{}' WHERE seq = ?", row)
        problems = _verify(path, keys)["problems"]
    assert {(p["seq"], p["problem"]) for p in problems} == {
        (row, "mac_mismatch"),
        (row, "payload_invalid"),
    }


def _commit_when(
    monkeypatch: pytest.MonkeyPatch, owner: Any, name: str, commit: Any, *, after: bool
) -> list[int]:
    """Commit once, just before or just after the first call of `name`."""
    real = getattr(owner, name)
    calls: list[int] = []

    def wrapped(*args: Any, **kwargs: Any) -> Any:
        first = not calls
        calls.append(1)
        if first and not after:
            commit()
        out = real(*args, **kwargs)
        if first and after:
            commit()
        return out

    monkeypatch.setattr(owner, name, wrapped)
    return calls


@pytest.mark.parametrize(
    ("owner", "name", "after"),
    [
        (chain.KeyRing, "read_head", True),
        (store_fold, "ChainWalk", True),
        (store_fold, "tokenizer_drift", False),
        (chain.ChainWalk, "finish", False),
    ],
)
def test_a_save_at_any_step_of_the_check_is_no_tampering(
    owner: Any,
    name: str,
    after: bool,
    path: Path,
    keys: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    with (
        Store.open(path, keys_dir=keys) as writer,
        Store.open(path, keys_dir=keys, read_only=True) as reader,
    ):
        rows = len(writer.log_rows())
        calls = _commit_when(
            monkeypatch,
            owner,
            name,
            lambda: writer.put_memory(_memory("meanwhile")),
            after=after,
        )
        report = reader.log_verify()
    assert calls
    assert report["status"] == "ok", report
    # One moment: with the save, or without it.
    assert report["rows"] == rows + (owner is chain.KeyRing)
    assert report["fold"]["tables"]["memories"]["rows"] == 400 + (
        owner is chain.KeyRing
    )


def _refused_at_first(
    monkeypatch: pytest.MonkeyPatch, suffix: str, times: int
) -> list[int]:
    """This system as Windows, where the first `times` reads of the key ring
    file with `suffix` meet a writer that is putting a new one in its place."""
    real = Path.read_bytes
    reads: list[int] = []

    def read_bytes(self: Path) -> bytes:
        if self.suffix == suffix:
            reads.append(1)
            if len(reads) <= times:
                raise PermissionError(13, "Permission denied", str(self))
        return real(self)

    monkeypatch.setattr(Path, "read_bytes", read_bytes)
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(time, "sleep", lambda _: None)
    return reads


@pytest.mark.parametrize("suffix", [".head", ".key", ".origin"])
def test_a_ring_file_being_replaced_is_read_again(
    suffix: str, path: Path, keys: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    with Store.open(path, keys_dir=keys, read_only=True) as store:
        ring = store.keyring
        read: Any = {
            ".head": ring.read_head,
            ".key": ring.load_current,
            ".origin": ring.read_origin,
        }[suffix]
        found = read()
        assert found is not None
        with monkeypatch.context() as patched:
            reads = _refused_at_first(patched, suffix, 4)
            assert read() == found
        assert len(reads) == 5


def test_a_file_that_stays_refused_is_reported_as_such(
    path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    with monkeypatch.context() as patched:
        reads = _refused_at_first(patched, path.suffix, 99)
        with pytest.raises(PermissionError):
            read_bytes_retrying(path)
        assert len(reads) == 5
        patched.setattr(sys, "platform", "linux")
        with pytest.raises(PermissionError):
            read_bytes_retrying(path)
        assert len(reads) == 6


def test_a_head_not_read_at_first_beside_a_save_is_not_absent(
    path: Path, keys: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The head read again at the end names the row saved meanwhile, which
    is past the rows checked: the check starts anew."""
    real = chain.KeyRing.read_head
    with (
        Store.open(path, keys_dir=keys) as writer,
        Store.open(path, keys_dir=keys, read_only=True) as reader,
    ):
        firsts: list[int] = []

        def read_head(self: chain.KeyRing) -> chain.Head | None:
            if self is not reader.keyring or firsts:
                return real(self)
            firsts.append(1)
            return None

        monkeypatch.setattr(chain.KeyRing, "read_head", read_head)
        _commit_when(
            monkeypatch,
            chain.ChainWalk,
            "finish",
            lambda: writer.put_memory(_memory("meanwhile")),
            after=False,
        )
        assert _short(reader.log_verify()) == ("ok", "ok", [])
        writer.keyring.head_path().unlink()
        assert _short(reader.log_verify()) == ("unverifiable", "absent", [])


def test_a_rotation_between_its_commit_and_its_rename_is_no_tampering(
    path: Path, keys: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The log names the new key once the rotation committed, and until its
    last step the key is still in its pending file."""
    monkeypatch.setattr(key_lifecycle, "finish_rotation", lambda *_: None)
    with (
        Store.open(path, keys_dir=keys),
        Store.open(path, keys_dir=keys, read_only=True) as reader,
    ):
        rotate_key(path, apply=True, keys_dir=keys, state_dir=tmp_path / "state")
        (pending,) = keys.glob("*.key.pending")
        found = reader.log_verify()
        assert _short(found) == ("ok", "ok", [])
        assert [s["status"] for s in found["segments"]] == ["ok", "ok"]
        # A key that is nowhere is another matter.
        pending.unlink()
        assert reader.log_verify()["status"] == "tampered"


def _copied(path: Path, keys: Path) -> Store:
    """A reader of a store nobody has open: it reads a private copy."""
    assert not path.with_name(path.name + "-wal").exists()
    return Store.open(path, keys_dir=keys, read_only=True)


def _save(path: Path, keys: Path, body: str) -> None:
    with Store.open(path, keys_dir=keys) as writer:
        writer.put_memory(_memory(body))


def test_a_save_after_the_copy_was_taken_is_no_deleted_tail(
    path: Path, keys: Path
) -> None:
    with _copied(path, keys) as reader:
        _save(path, keys, "after the copy")
        report = reader.log_verify()
    assert _short(report) == ("ok", "ok", [])
    assert report["fold"]["tables"]["memories"]["rows"] == 401


def test_a_deleted_tail_is_noticed_in_a_copy(path: Path, keys: Path) -> None:
    conn = sqlite3.connect(str(path))
    conn.execute("DELETE FROM log WHERE seq = (SELECT max(seq) FROM log)")
    conn.commit()
    conn.close()
    with _copied(path, keys) as reader:
        assert reader.log_verify()["head"]["status"] == "tail_deleted"


def test_a_store_that_outruns_every_copy_is_not_called_tampered(
    path: Path,
    keys: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    from bettermemory.cli import main

    real = store_fold._check

    def outrun(*args: Any) -> Any:
        _save(path, keys, "again")
        return real(*args)

    monkeypatch.setattr(store_fold, "_check", outrun)
    monkeypatch.setenv("BETTERMEMORY_DIR", str(path.parent))
    monkeypatch.setenv("BETTERMEMORY_KEYS_DIR", str(keys))
    monkeypatch.setattr(sys, "argv", ["bettermemory", "log", "verify"])
    with pytest.raises(SystemExit) as ended:
        main()
    assert ended.value.code == 3
    said = capsys.readouterr().err
    assert "kept changing while it was checked, and nothing was found wrong" in said
    assert "damaged" not in said


@pytest.mark.parametrize("column", ["ts", "session", "kind", "prev_mac", "payload"])
def test_a_row_that_is_not_text_is_reported_like_any_changed_row(
    column: str, path: Path, keys: Path
) -> None:
    _edit(path, f"UPDATE log SET {column} = CAST(x'61ff62' AS TEXT) WHERE seq = 7")
    report = _verify(path, keys)
    assert report["status"] == "tampered"
    assert (7, "mac_mismatch") in {(p["seq"], p["problem"]) for p in report["problems"]}
    assert report["rows"] == 401


def test_a_payload_nested_too_deep_to_read_is_reported(path: Path, keys: Path) -> None:
    deep = "[" * 100_000 + "]" * 100_000
    _edit(path, "UPDATE log SET payload = ? WHERE seq = 7", deep)
    problems = {(p["seq"], p["problem"]) for p in _verify(path, keys)["problems"]}
    assert problems == {(7, "mac_mismatch"), (7, "payload_invalid")}


def test_a_column_an_earlier_build_lacks_is_missed_only_with_what_it_held(
    path: Path, keys: Path
) -> None:
    """A store from before a nullable column was added has rows whose value
    there is null, which is no difference; a value the log holds is one."""
    for unresolved in (None, {"why": "gone"}):
        with Store.open(path, keys_dir=keys) as store:
            row: dict[str, Any] = {
                name: None if not required else 0 if kind == "INTEGER" else "x"
                for _, name, kind, required, _, _ in store.conn.execute(
                    "PRAGMA table_info(checkouts)"
                )
            }
            row.update(id=generate_ulid(), unresolved_json=unresolved)
            store.put_membership("checkout", row)
        conn = sqlite3.connect(str(path))
        conn.execute("ALTER TABLE checkouts DROP COLUMN unresolved_json")
        conn.commit()
        conn.close()
        report = _verify(path, keys)
        assert report["status"] == ("ok" if unresolved is None else "tampered")


def test_the_check_does_not_hold_the_log_in_memory(path: Path, keys: Path) -> None:
    with Store.open(path, keys_dir=keys) as store:
        with store.batch():
            for n in range(3000):
                store.record_event("probe", note="x" * 4000, n=n)
        size = store.conn.execute("SELECT sum(length(payload)) FROM log").fetchone()[0]
        store.log_verify()
        tracemalloc.start()
        try:
            assert store.log_verify()["status"] == "ok"
            peak = tracemalloc.get_traced_memory()[1]
        finally:
            tracemalloc.stop()
    assert size > 12_000_000
    assert peak < size / 4, json.dumps({"payloads": size, "peak": peak})
