"""Fixtures: the orphan store's save and the hand-off to a successor
(``daemon_orphan.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/daemon_orphan.rs``. This pins it to
`daemon`'s `save_orphan` and `_tell_successor`, and through them
`_utc_stamp` and `_orphan_path`.

Each case runs in a fresh scratch folder ``R``, resolved first (``@`` in
every path written). The daemon's store is a plain SQLite connection
(autocommit) on ``R/<path>`` (default ``d/memory.sqlite``) holding
``src``'s statements, its ``store_id`` ``id``; `save_orphan` reads only
the store's ``conn``, ``path`` and ``store_id``. Every folder the case
makes is 0755. Then ``pre``'s steps run, each:

- ``["rm", rel]``, ``["rmtree", rel]``, ``["mkdir", rel]``;
- ``["w", rel, text]`` (a file of the text's UTF-8);
- ``["ln", rel, target]`` (a symbolic link);
- ``["db", rel, sql]`` (a SQLite file the statements make, closed);
- ``["mv", from, to]`` (`os.replace`).

``own`` maps each suffix of `own_files` to the file whose
``(st_dev, st_ino)`` it carries, stated after ``pre`` (null: ``(0, 0)``).
``do`` is ``"save"`` (`save_orphan(store, now=now, into=into,
successor_after=after, own_files=own)`) or ``"tell"``
(`_tell_successor(store path, orphan, store_id=sid, created_after=after,
own_files=own)`); ``now`` and ``after`` are `datetime.fromisoformat`
texts.

Each case answers ``r`` (the orphan's path, null, or ``{"raised":
class}``), ``logs`` (each record on ``bettermemory.daemon``: level and
message, each exception's text written ``<exc>``: its class is in the
message), ``tree`` (everything under ``R``, sorted: path, ``d``, ``f`` or
``l``, and the mode of a folder and of an orphan), ``digest`` (the
SHA-256 of the orphan's bytes, the SQLite version number at offset 96 of
its header zeroed: the library writes its own there) and, where ``meta``
is set, the meta rows of the store file at the path afterwards (a BLOB
as ``{"hex": ...}``).

The file is POSIX only (`generate.POSIX_ONLY`): its modes, links and
inodes are POSIX's. The Windows gap is recorded in
``daemon_orphan_not_posix.rs``.
"""

from __future__ import annotations

import hashlib
import logging
import os
import shutil
import sqlite3
import stat
import tempfile
from collections.abc import Iterator
from datetime import datetime
from pathlib import Path
from types import SimpleNamespace
from typing import Any

from bettermemory import daemon

from ._common import captured_by, jsonl

PATH = "d/memory.sqlite"
NOW = "2026-10-12T05:39:00+00:00"
META = "CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL)"
SRC = [
    "PRAGMA page_size = 512",
    META,
    "INSERT INTO meta VALUES ('store_id', 'orphan-id')",
    "CREATE TABLE notes(n INTEGER PRIMARY KEY, body TEXT)",
    "INSERT INTO notes(body) VALUES ('a'), ('b')",
]
WAL = [SRC[0], "PRAGMA journal_mode = WAL", *SRC[1:]]
ORPH = "memory.sqlite.orphaned-"
SAVED = f"d/{ORPH}20261012T053900Z.sqlite"


def _successor(*rows: str) -> list[str]:
    return [
        "PRAGMA page_size = 512",
        META,
        *(f"INSERT INTO meta VALUES {r}" for r in rows),
    ]


def _replaced(*rows: str) -> list[list[Any]]:
    """The path replaced by a successor store holding `rows`."""
    return [["db", "new.sqlite", _successor(*rows)], ["mv", "new.sqlite", PATH]]


LATER = "('created', '2026-10-12T06:00:00Z')"
SUCC = "('store_id', 'successor-id')"
AFTER = "2026-10-12T05:00:00+00:00"


def _named(value: str) -> list[list[Any]]:
    return _replaced(SUCC, LATER, f"('created_after_orphans', {value})")


def _cases() -> Iterator[dict[str, Any]]:
    yield {}
    yield {"src": WAL}
    yield {"src": WAL, "pre": [["rm", PATH]]}
    yield {"now": "2026-10-12T07:39:00.999999+02:00"}
    yield {"now": "0001-01-01T00:30:00+01:00"}
    yield {"now": "9999-12-31T23:59:59-01:00"}
    # The same second taken: by files, a folder, a dangling link.
    yield {"pre": [["w", SAVED, "x"]]}
    yield {"pre": [["w", SAVED, "x"], ["w", f"d/{ORPH}20261012T053900Z-2.sqlite", "y"]]}
    yield {"pre": [["mkdir", SAVED]]}
    yield {"pre": [["ln", SAVED, "@/nowhere"]]}
    yield {"pre": [["ln", SAVED, SAVED]]}
    # The folder removed, with its parents; made again owner-only.
    yield {"pre": [["rmtree", "d"]]}
    yield {"path": "a/b/memory.sqlite", "pre": [["rmtree", "a"]]}
    yield {"src": WAL, "pre": [["rmtree", "d"]]}
    # The folder a file: nothing saved.
    yield {"pre": [["rmtree", "d"], ["w", "d", "x"]]}
    yield {"path": "f/d/memory.sqlite", "pre": [["rmtree", "f"], ["w", "f", "x"]]}
    # into: an earlier orphan written over; a folder; a missing folder.
    old = f"d/{ORPH}20261011T000000Z.sqlite"
    yield {"pre": [["w", old, "old"]], "into": old}
    yield {"pre": [["mkdir", old], ["w", old + "/x", "x"]], "into": old}
    yield {"into": "gone/x.sqlite"}
    yield {"into": "d/other-name.sqlite"}
    # The successor: told, or left alone.
    yield {"pre": _replaced(SUCC, LATER), "after": AFTER, "meta": True}
    yield {"pre": _replaced(SUCC, LATER), "after": AFTER, "meta": True, "src": WAL}
    for created in (
        "'2026-10-12T05:00:00Z'",
        "'2026-10-12T04:59:59.999999Z'",
        "'2026-10-12T05:00:00.000001Z'",
        "'2026-10-12T07:00:00+02:00'",
        "'2026-10-12T07:00:01+02:00'",
        "'2026-10-12T06:00:00'",
        "'yesterday'",
        "X'323032362d31302d31325430363a30303a30305a'",
        "''",
    ):
        yield {
            "pre": _replaced(SUCC, f"('created', {created})"),
            "after": AFTER,
            "meta": True,
        }
    yield {"pre": _replaced(LATER), "after": AFTER, "meta": True}
    yield {
        "pre": _replaced("('store_id', 'orphan-id')", LATER),
        "after": AFTER,
        "meta": True,
    }
    yield {"pre": _replaced(SUCC), "after": AFTER, "meta": True}
    for value in (
        f'\'["{ORPH}20261012T053900Z-10.sqlite", 5, "", "a/b", ".", '
        f'"{ORPH}20261012T053900Z-2.sqlite", "{ORPH}20261011T000000Z.sqlite", '
        '"x\\u00e9", null, "z"]\'',
        f"'[\"{ORPH}20261012T053900Z.sqlite\"]'",
        "'not json'",
        "'{\"a\": 1}'",
        "'[[[[1]]]]'",
        "'[\"memory.sqlite\"]'",
        f'\'["{ORPH}20261012T053900Z-0010.sqlite", "{ORPH}20261012T053900Z-9.sqlite"]\'',
        f'\'["{ORPH}20261012T053900Z-\u0663.sqlite", "{ORPH}20261012T053900Z-2.sqlite"]\'',
        f'\'["{ORPH}2.x.sqlite", "{ORPH}a-b-3.sqlite", "{ORPH}20261012T053900Z-.sqlite"]\'',
        "'" + "[" * 5000 + "'",
        # UTF-16 bytes of a JSON list, and a BLOB that is no UTF-8.
        "X'" + '["x"]'.encode("utf-16").hex() + "'",
        "X'ff'",
    ):
        yield {"pre": _named(value), "after": AFTER, "meta": True}
    # A counter past `int`'s 4300 digits: ValueError escapes.
    yield {
        "pre": _named(f"'[\"{ORPH}T-{'1' * 4301}.sqlite\"]'"),
        "after": AFTER,
        "meta": True,
    }
    # A naive `created_after`: TypeError escapes.
    yield {"pre": _replaced(SUCC, LATER), "after": "2026-10-12T05:00:00", "meta": True}
    yield {"pre": _replaced(SUCC), "after": "2026-10-12T05:00:00", "meta": True}
    # Siblings: unknown, the daemon's own, another's.
    wal = PATH + "-wal"
    shm = PATH + "-shm"
    yield {
        "pre": [*_replaced(SUCC, LATER), ["w", wal, ""]],
        "after": AFTER,
        "meta": True,
    }
    yield {
        "pre": [*_replaced(SUCC, LATER), ["w", wal, ""]],
        "after": AFTER,
        "own": {"-wal": wal},
        "meta": True,
    }
    yield {
        "pre": [*_replaced(SUCC, LATER), ["w", shm, ""]],
        "after": AFTER,
        "own": {"-wal": None, "-shm": None},
        "meta": True,
    }
    yield {
        "src": WAL,
        "pre": _replaced(SUCC, LATER),
        "after": AFTER,
        "own": {"-wal": wal, "-shm": shm},
        "meta": True,
    }
    yield {"after": AFTER, "own": {"": PATH}, "meta": True}
    yield {"after": AFTER, "meta": True}
    # No file at the path; a folder; no database; a view; a bad text.
    yield {"pre": [["rm", PATH]], "after": AFTER}
    yield {"pre": [["rm", PATH], ["mkdir", PATH]], "after": AFTER}
    yield {
        "pre": [["rm", PATH], ["w", PATH, "not a database, but a text file " * 40]],
        "after": AFTER,
    }
    yield {
        "pre": [
            [
                "db",
                "new.sqlite",
                ["CREATE VIEW meta AS SELECT 'created' AS key, 'x' AS value"],
            ],
            ["mv", "new.sqlite", PATH],
        ],
        "after": AFTER,
    }
    yield {
        "pre": _replaced(SUCC, "('created', CAST(X'ff' AS TEXT))"),
        "after": AFTER,
        "meta": True,
    }
    yield {"pre": _replaced(SUCC, LATER, "(CAST(X'ff' AS TEXT), 'x')"), "after": AFTER}
    # `_tell_successor` alone: an orphan named by a path elsewhere.
    yield {
        "do": "tell",
        "pre": _replaced(SUCC, LATER),
        "orphan": "elsewhere/memory.sqlite.orphaned-x.sqlite",
        "after": AFTER,
        "meta": True,
    }
    yield {
        "do": "tell",
        "pre": _replaced(SUCC, LATER),
        "orphan": "elsewhere/plain",
        "sid": "successor-id",
        "after": AFTER,
        "meta": True,
    }


def _step(root: Path, step: list[Any]) -> None:
    op, rel = step[0], root / step[1]
    if op == "rm":
        os.unlink(rel)
    elif op == "rmtree":
        shutil.rmtree(rel)
    elif op == "mkdir":
        rel.mkdir()
        rel.chmod(0o755)
    elif op == "w":
        rel.write_bytes(step[2].encode())
    elif op == "ln":
        os.symlink(step[2].replace("@", str(root)), rel)
    elif op == "db":
        conn = sqlite3.connect(rel, isolation_level=None)
        for sql in step[2]:
            conn.execute(sql)
        conn.close()
    elif op == "mv":
        os.replace(rel, root / step[2])
    else:
        raise ValueError(op)


def _tree(root: Path) -> list[list[Any]]:
    out: list[list[Any]] = []
    for here, dirs, files in os.walk(root):
        for name in [*dirs, *files]:
            p = Path(here) / name
            rel = str(p.relative_to(root))
            st = os.lstat(p)
            if stat.S_ISLNK(st.st_mode):
                out.append([rel, "l"])
            elif stat.S_ISDIR(st.st_mode):
                out.append([rel, "d", oct(st.st_mode & 0o777)[2:]])
            elif ".orphaned-" in name:
                out.append([rel, "f", oct(st.st_mode & 0o777)[2:]])
            else:
                out.append([rel, "f"])
    return sorted(out)


def _digest(path: Path) -> str | None:
    if not path.is_file():
        return None
    data = bytearray(path.read_bytes())
    data[96:100] = bytes(4)
    return hashlib.sha256(data).hexdigest()


def _meta(path: Path) -> Any:
    if not path.is_file():
        return None
    conn = sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True)
    conn.text_factory = bytes
    try:
        rows = conn.execute("SELECT key, value FROM meta ORDER BY rowid").fetchall()
    except sqlite3.Error as exc:
        return {"raised": exc.__class__.__name__}
    finally:
        conn.close()
    return [
        [k.decode(errors="replace"), {"hex": v.hex()} if not _utf8(v) else v.decode()]
        for k, v in rows
    ]


def _utf8(v: bytes) -> bool:
    try:
        v.decode()
    except UnicodeDecodeError:
        return False
    return True


class _Records(logging.Handler):
    def __init__(self) -> None:
        super().__init__()
        self.lines: list[list[str]] = []

    def emit(self, record: logging.LogRecord) -> None:
        args = tuple(
            "<exc>" if isinstance(a, BaseException) else a for a in (record.args or ())
        )
        self.lines.append([record.levelname, record.msg % args])


def _run(case: dict[str, Any]) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as raw:
        root = Path(os.path.realpath(raw))
        rel = case.get("path", PATH)
        store_path = root / rel
        for parent in reversed(store_path.relative_to(root).parents):
            if parent != Path("."):
                (root / parent).mkdir(exist_ok=True)
                (root / parent).chmod(0o755)
        conn = sqlite3.connect(store_path, isolation_level=None)
        try:
            for sql in case.get("src", SRC):
                conn.execute(sql)
            for step in case.get("pre", []):
                _step(root, step)
            own = {}
            for suffix, at in case.get("own", {}).items():
                st = os.stat(root / at) if at is not None else None
                own[suffix] = (st.st_dev, st.st_ino) if st else (0, 0)
            after = case.get("after")
            after_dt = datetime.fromisoformat(after) if after else None
            records = _Records()
            result: Any
            with captured_by(logging.getLogger("bettermemory.daemon"), records):
                try:
                    if case.get("do", "save") == "save":
                        into = case.get("into")
                        held = SimpleNamespace(
                            path=store_path,
                            conn=conn,
                            store_id=case.get("id", "orphan-id"),
                        )
                        got = daemon.save_orphan(
                            held,  # type: ignore[arg-type]
                            now=datetime.fromisoformat(case.get("now", NOW)),
                            into=root / into if into else None,
                            successor_after=after_dt,
                            own_files=own,
                        )
                    else:
                        got = root / case["orphan"]
                        assert after_dt is not None
                        daemon._tell_successor(
                            store_path,
                            got,
                            store_id=case.get("sid", "orphan-id"),
                            created_after=after_dt,
                            own_files=own,
                        )
                    result = str(got).replace(str(root), "@") if got else None
                except Exception as exc:  # noqa: BLE001 - the class is the answer
                    got = None
                    result = {"raised": exc.__class__.__name__}
            row: dict[str, Any] = {
                **case,
                "r": result,
                "logs": [[lv, m.replace(str(root), "@")] for lv, m in records.lines],
                "tree": _tree(root),
            }
            if case.get("do", "save") == "save" and isinstance(result, str):
                row["digest"] = _digest(Path(str(got)))
            if case.get("meta"):
                row["meta"] = _meta(store_path)
            return row
        finally:
            conn.close()


def generate() -> dict[str, bytes]:
    rows = [_run(case) for case in _cases()]
    header = {"count": len(rows), "path": PATH, "now": NOW, "src": SRC}
    return {"daemon_orphan.jsonl": jsonl([header, *rows])}
