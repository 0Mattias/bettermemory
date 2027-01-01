"""How a forget clears a large store's file without rewriting it.

A file from `store_residue.LOOK_FIRST` bytes on is read, and only the part
with text outside its rows is written again. Here every store counts as a
large one. The probe is a made-up word, as in `test_forget`: the store's files
are searched for its bytes when the forget has answered.
"""

from __future__ import annotations

import json
import os
import random
import sqlite3
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any

import pytest

from bettermemory import erasure_told, store_residue, store_unused
from bettermemory.erasure_told import Told, walk
from bettermemory.log import ERASED
from bettermemory.models import Memory
from bettermemory.store import Store
from bettermemory.store_unused import trees_with_text

from .conftest import shielded_child_env
from .test_forget import WORD, _bytes_with

WORDS = (
    "deploy staging vault region build cache worker queue schema index token "
    "header limit budget owner review"
).split()


@pytest.fixture(autouse=True)
def _every_store_is_large(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(store_residue, "LOOK_FIRST", 0)


@pytest.fixture
def rewrites(monkeypatch: pytest.MonkeyPatch) -> list[Path]:
    """The stores whose whole file was rewritten."""
    out: list[Path] = []
    real = store_residue._rewrite

    def counted(self: Store) -> None:
        out.append(self.path)
        real(self)

    monkeypatch.setattr(store_residue, "_rewrite", counted)
    return out


def _roots(store: Store) -> list[tuple[str, int]]:
    return [
        (str(name), int(root))
        for name, root in store.conn.execute(
            "SELECT name, rootpage FROM sqlite_schema WHERE rootpage > 0"
        )
    ]


def _found(store: Store, *, thorough: bool = False) -> set[str] | None:
    store.conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    return trees_with_text(store.path, _roots(store), thorough=thorough)


def _edit(store: Store, memory: Memory, body: str) -> Memory:
    return store.update(store.show(memory.id).model_copy(update={"body": body}))


def test_no_word_is_left_and_the_file_is_seldom_rewritten(
    tmp_path: Path, rewrites: list[Path]
) -> None:
    """The writes of `test_hunt_forget`, which leave copies of rows in the
    search index and the digest between most forgets."""
    draw = random.Random(1)
    held: dict[int, str] = {}
    store = Store(tmp_path / "s")
    mended = 0

    def body(n: int) -> str:
        text = [draw.choice(WORDS) for _ in range(draw.randrange(8, 90))]
        text.insert(draw.randrange(len(text)), f"gnu{n}x")
        return " ".join(text)

    for n in range(100):
        held[n] = store.write(content=body(n), scopes=["x"]).id
        for _ in range(1 if n < 60 else 5):
            again = draw.choice(sorted(held))
            _edit(store, store.show(held[again]), body(again))
            store.digest_mark()
        if n < 60:
            continue
        gone = draw.choice(sorted(held))
        mended += bool(_found(store))
        assert store.forget([held.pop(gone)]).cleared
        assert _bytes_with(tmp_path, f"gnu{gone}x") == {}, n
    # The SQLite that Windows gets leaves none of them behind.
    assert mended or sqlite3.sqlite_version_info >= (3, 55)
    # The first can find what the store's making left; hardly any after it.
    assert len(rewrites) < 5
    assert store.log_verify()["status"] == "ok"
    assert store.conn.execute("PRAGMA integrity_check").fetchone()[0] == "ok"
    store.close()


def _freed_unclean(store: Store) -> Memory:
    """A memory with old versions of it in pages that a build without
    ``secure_delete`` freed, and in the last page of a long row."""
    memory = store.write(content=f"{WORD} " + "filler " * 400, scopes=["x"])
    store.conn.execute("PRAGMA secure_delete = OFF")
    for n in range(20):
        _edit(store, memory, f"{WORD}{n} " * 900)
    store.tombstone(memory.id, reason="x")
    store.conn.execute("PRAGMA secure_delete = ON")
    return memory


def test_what_an_earlier_build_freed_is_found(
    tmp_path: Path, rewrites: list[Path]
) -> None:
    store = Store(tmp_path / "s")
    memory = _freed_unclean(store)
    assert _found(store, thorough=True)
    assert store.forget([memory.id]).cleared
    assert _bytes_with(tmp_path) == {}
    assert len(rewrites) == 1
    assert _found(store, thorough=True) == set()
    store.close()


def test_the_end_of_a_long_row_is_looked_behind(tmp_path: Path) -> None:
    """SQLite hands a page freed in the same transaction out again as it is.
    The first forget looks for that, where the last page of a row holds what
    was in it before."""
    store = Store(tmp_path / "s")
    store.conn.execute("CREATE TABLE long(rowid INTEGER PRIMARY KEY, body TEXT)")
    store.conn.execute("PRAGMA secure_delete = OFF")
    store.conn.execute("INSERT INTO long VALUES (1, ?)", (f"{WORD} " * 4000,))
    store.conn.execute("BEGIN")
    store.conn.execute("DELETE FROM long")
    store.conn.execute("INSERT INTO long VALUES (2, ?)", ("a" * 9000,))
    store.conn.execute("COMMIT")
    assert _bytes_with(tmp_path)
    assert "long" in (_found(store, thorough=True) or ())
    store.close()


def test_a_file_that_is_no_store_is_not_judged(tmp_path: Path) -> None:
    other = tmp_path / "other.sqlite"
    other.write_bytes(b"not a database" * 100)
    assert trees_with_text(other, []) is None
    conn = sqlite3.connect(tmp_path / "wide.sqlite")
    conn.execute("PRAGMA page_size = 65536")
    conn.execute("CREATE TABLE t(a)")
    conn.commit()
    conn.close()
    assert trees_with_text(tmp_path / "wide.sqlite", [("t", 2)]) is None


#: Forgets the memory named, and dies at the step whose number is given.
_DIES = """
import os, sys
from pathlib import Path
from bettermemory import store_residue
from bettermemory.store import Store

store_residue.LOOK_FIRST = 0
left = [int(sys.argv[3])]
def dies_at(name):
    real = getattr(store_residue, name)
    def step(*args, **kwargs):
        left[0] -= 1
        if left[0] == 0:
            os._exit(9)
        out = real(*args, **kwargs)
        left[0] -= 1
        if left[0] == 0:
            os._exit(9)
        return out
    setattr(store_residue, name, step)
for name in ("_cut_log", "_look", "_say_rewritten", "_put_seq"):
    dies_at(name)
store = Store(Path(sys.argv[1]))
store.forget([sys.argv[2]])
"""


def test_a_forget_ended_anywhere_is_finished_at_the_next_start(tmp_path: Path) -> None:
    """The memory is forgotten once the transaction is through. What an ended
    command left of its words goes when the store is opened again."""
    store = Store(tmp_path / "s")
    for n in range(60):
        store.write(content=" ".join(WORDS[n % 9 :]) + f" n{n}", scopes=["x"])
    path = store.path
    ended = 0
    for step in range(1, 30):
        memory = store.write(content=f"The {WORD}{step} key is here.", scopes=["x"])
        store.digest_mark()
        store.close()
        done = subprocess.run(
            [sys.executable, "-c", _DIES, str(path), memory.id, str(step)],
            env=shielded_child_env(),
            capture_output=True,
            text=True,
            timeout=120,
        )
        assert done.returncode in (0, 9), done.stderr
        store = Store.open(path, allow_rekey=True)
        assert not store.has_memory(memory.id)
        assert _bytes_with(tmp_path, f"{WORD}{step}") == {}, step
        if done.returncode == 0:
            break
        ended += 1
    assert ended >= 6
    store.close()


@pytest.mark.skipif(os.name == "nt", reason="POSIX's rule on closing a file")
def test_the_read_takes_no_lock_from_the_stores_connections(tmp_path: Path) -> None:
    """A process that closes a file loses every lock it has on it. Another
    that opens the store and leaves would take itself for the last one then,
    and delete the write-ahead log."""
    store = Store(tmp_path / "s")
    memory = store.write(content=f"{WORD} one", scopes=["x"])
    assert store.forget([memory.id]).cleared
    store.write(content="The vault opens at nine.", scopes=["x"])
    wal = Path(f"{store.path}-wal")
    assert wal.stat().st_size
    code = (
        "import sqlite3, sys; c = sqlite3.connect(sys.argv[1]); "
        "c.execute('SELECT count(*) FROM log').fetchone(); c.close()"
    )
    subprocess.run([sys.executable, "-c", code, str(store.path)], check=True)
    assert wal.exists() and wal.stat().st_size
    store.close()


def test_a_checkpoint_of_another_connection_is_waited_for(tmp_path: Path) -> None:
    """SQLite does not wait for one, and answers at once that nothing was
    cut. Every connection makes one after a longer write."""
    store = Store(tmp_path / "s")
    memory = store.write(content=f"{WORD} one", scopes=["x"])
    writer = sqlite3.connect(
        store.path, isolation_level=None, check_same_thread=False, timeout=20
    )

    def checkpoints() -> None:
        # Busy at its checkpoint for as long as it waits for the writer.
        other = sqlite3.connect(store.path, isolation_level=None, timeout=20)
        other.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        other.close()

    real = store_residue.clear_residue
    store.forget([memory.id], clear=False)
    writer.execute("BEGIN IMMEDIATE")
    at_it = threading.Thread(target=checkpoints)
    at_it.start()
    time.sleep(0.3)
    let_go = threading.Timer(0.5, writer.execute, ("ROLLBACK",))
    let_go.start()
    assert real(store) == ""
    at_it.join()
    let_go.join()
    assert _bytes_with(tmp_path) == {}
    writer.close()
    store.close()


def test_others_write_while_the_file_is_read(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    store = Store(tmp_path / "s")
    other = Store(tmp_path / "s")
    memory = store.write(content=f"{WORD} one", scopes=["x"])
    real = store_unused.trees_with_text
    wrote: list[str] = []

    def beside(*args: Any, **kwargs: Any) -> Any:
        found = real(*args, **kwargs)
        wrote.append(other.write(content=f"n{len(wrote)}", scopes=["x"]).id)
        assert real(*args, **kwargs) == found
        return found

    monkeypatch.setattr(store_residue, "trees_with_text", beside)
    assert store.forget([memory.id]).cleared
    assert wrote and all(store.has_memory(memory_id) for memory_id in wrote)
    assert _bytes_with(tmp_path) == {}
    other.close()
    store.close()


# -- the walk over the log ----------------------------------------------------


def test_the_walk_finds_what_parsing_every_row_finds(tmp_path: Path) -> None:
    """Most rows are passed over by their bytes. Whatever a row holds, the
    ones it hands on are those that parsing all of them would change."""
    draw = random.Random(3)
    store = Store(tmp_path / "s")
    memory = store.write(
        content=f'The {WORD} "rack" key of Zoë is in C++ under depot-7.',
        scopes=["only-here", "x"],
    )
    store.write(content="The vault opens at nine.", scopes=["x"])
    texts = [
        f"{WORD} is where",
        "the rack key",
        "the vault",
        'a "rack" of',
        "zoë has it",
        "c++ it is",
        "DEPOT_7",
        "",
        "a key",
    ]

    def stand_in() -> Any:
        text = draw.choice(texts)
        return draw.choice(
            [
                {"hash": "aa", "len": len(text), "preview": text},
                {"hash": "aa", "len": len(text)},
                text,
                None,
            ]
        )

    fields = {
        "probe_query": stand_in,
        "query": stand_in,
        "claim_phrases": lambda: [draw.choice(texts)],
        "scopes": lambda: draw.choice([["only-here"], ["x"], ["only-here", "x"]]),
        "key": lambda: draw.choice(["only-here", "x"]),
        "review_answers": lambda: {"said": draw.choice(texts)},
        "note": lambda: draw.choice(texts),
        "top_hits": lambda: [{"id": "else", "scopes": ["only-here"]}],
    }
    kinds = ["search", "prompt_recall", "turn_audited", "write", "standing_guard"]
    hooks = ("prompt_recall", "turn_audited")
    with store._transaction() as tx:
        for _ in range(600):
            kind = draw.choice(kinds)
            names = [n for n in fields if draw.random() < 0.3]
            if kind in hooks:
                names = [n for n in names if n in ("probe_query", "query", "top_hits")]
            payload = {name: fields[name]() for name in names}
            store._append(tx, kind, payload, session=None)

    named = [row for row in store.log_rows() if memory.id in row.payload]
    told = Told(store.conn, named, frozenset([memory.id]), ())
    walked = walk(store.conn, [memory.id])
    assert list(walked.naming) == [row.seq for row in named]
    by_walk = dict((row.seq, left) for row, left in told.rows(walked))
    by_all = {
        row.seq: left
        for row in store.log_rows()
        if row.kind in kinds and (left := told.payload(row)) is not None
    }
    marks = ("query", "scopes", "claim_phrases")
    for seq in by_all.keys() - by_walk.keys():
        # A row with a `key` or a `said` alone is none that a build writes.
        left_out = next(row.payload for row in store.log_rows() if row.seq == seq)
        assert not any(mark in json.loads(left_out) for mark in marks), left_out
    assert by_walk.items() <= by_all.items()
    assert len(by_walk) > 100
    assert walked.previews and walked.other
    store.close()


def test_a_forget_in_a_long_log_parses_few_rows(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    store = Store(tmp_path / "s")
    memory = store.write(content=f"{WORD} opens the rack.", scopes=["x"])
    for n in range(200):
        store.record_event("turn_audited", probe_query=f"where is the vault {n}")
    store.record_event("turn_audited", probe_query=f"where is {WORD}")
    read: list[int] = []
    real = Told.payload

    def counted(self: Told, row: Any) -> str | None:
        read.append(row.seq)
        return real(self, row)

    monkeypatch.setattr(erasure_told.Told, "payload", counted)
    store.forget([memory.id])
    assert 0 < len(read) < 5
    assert _bytes_with(tmp_path) == {}
    assert [row.kind for row in store.log_rows()].count(ERASED) == 1
    store.close()
