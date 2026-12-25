"""Fixtures: doctor's store, key, restore and index checks
(`doctor_store.check_store`, `check_restore`, `check_index`, and through
them `_open_remedy`, `_head_finding`, `_bundle_check`,
`_missing_store_checks` and `_key_check`), into ``doctor_store.jsonl``,
``doctor_store_posix.jsonl``, ``doctor_store_sqlite.jsonl`` and
``doctor_store_plain.jsonl``.

The native build ports them (``native/``, `doctor_store`) and is held to
these files.

A ``store`` row runs `check_store` on a scratch store directory holding
an empty ``memory.sqlite``, with the effects past the path replaced by
stand-ins: `backup.bundle_manifest_beside` answers the row's ``bundle``
(a manifest beside the file, or None), and `Store.open` raises what the
row's ``open`` names or opens a stub store whose `status()`,
`store_orphans()`, key ring, key state, head, log tail and
`store_index.index_report` answer the row's ``opened``. ``open`` is one
of:

- ``{"restore": true}``: `RestoreRunningError`;
- ``{"admit": sql}``: what `store_admission.admit_store` raises on a
  connection in memory made by ``sql`` (a refusal, or a `LaterStoreError`
  with `bettermemory.__version__` the header's ``version``);
- ``{"refused": why, "timed_out": t, "cause": [class, code, text]}``: a
  `StoreRefusedError` whose cause, when there is one, is an sqlite3 error
  carrying that code;
- ``{"operational": text}``: the plain `sqlite3.OperationalError` the
  reference raises where its schema read raises past the refusal;
- ``{"version": [message, key, needed]}``: a `StoreVersionError`;
- ``{"sqlite": [class, code, message]}``: an sqlite3 error (``MemoryError``
  for code 7);
- ``{"os": [errno, text]}``: an `OSError` (with the errno's
  `os.strerror` and the store path when ``errno`` is set);
- ``{"value": text}``: a `ValueError`;
- ``{"py": class}``: a bare exception of that builtin class, or with
  ``"message"`` one carrying that text;
- ``{"changed": true}``: the real `Store.open` on a real WAL-mode store
  whose every private copy changed while it was taken (`_snapshot`
  answers None), so `connect_read_only` gives up;
- ``{"vanished": true}``: the real `Store.open` on the store file removed
  after the check saw it;
- ``{"not_utf8": hex}``: the OperationalError sqlite3 raises fetching a
  meta value whose bytes (``hex``) are not UTF-8;
- ``{"unfinished": true}``: no open; `store_unfinished.unfinished_at` answers
  true (it answers false for every other row);
- ``{"opened": ...}``: the stub store. Its ``key`` is a real
  `store_keys.KeyState` (present, missing, foreign) over a key ring in
  ``<T>/keys``; the row records the key's ``present``, ``summary``,
  ``remedy`` and ``details`` (pairs) as the port's input. ``head`` and
  ``tail`` are ``[seq, mac]`` or null (the head's seq as its decimal
  text); ``head_seq`` is `status()`'s own, as text;
  ``read_raises`` makes `status()` raise that sqlite3 class.

``r`` is the checks' `to_dict()` list (each check's ``details`` as
pairs, keeping their order), or ``{"raises": class}`` for what
escapes; ``index`` is ``ctx.index``'s memories afterwards (null when
unset). A ``restore`` row runs `check_restore` with
`restore_lock.state_finding` answering the row's finding or raising; an
``index`` row runs `check_index` with ``ctx.index`` the row's report.
Every path is spelled from the scratch root as ``<T>``.

``doctor_store_posix.jsonl`` holds the missing-store branches over real
folders (nothing there, a folder at the store path, a dangling link,
each kind of bettermemory 8 file, a directory that is not there), read
through the reference's own `Path.is_file`, `Path.exists` and
`holds_v8_files`. ``doctor_store_sqlite.jsonl`` holds the two stores
whose schema SQLite cannot read (SQLITE_NOTADB, SQLITE_CORRUPT), opened
and admitted for real: the summary holds SQLite's words.

``doctor_store_plain.jsonl`` holds refused opens of a schema SQLite
cannot read, made on a connection in memory, as the summary and remedy
for a path every system spells the same; it holds the unit's stated
difference (D1, `_d1_lossy_schema_message`).

Gates: the first three POSIX only (the paths, ``keys_dir`` and
``key_path`` are the host's spelling); ``doctor_store_sqlite.jsonl`` also
on the SQLite release. ``doctor_store_plain.jsonl`` has none: SQLite
words a schema row it cannot parse as "malformed database schema
(<name>) - near ...: syntax error" (`corruptSchema` and the parser's
own error) in every release CI's Pythons and the port bundle (read the
same under 3.50.4, 3.53.1, 3.54.0 and 3.54.1), and the codec's words
the reference answers with follow those bytes alone.
"""

from __future__ import annotations

import builtins
import os
import sqlite3
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import patch

import bettermemory
from bettermemory import doctor_store, store_schema
from bettermemory.doctor_model import Check, _Context
from bettermemory.log import Head, KeyRing, fingerprint
from bettermemory.restore_lock import RestoreRunningError
from bettermemory.search import tokenizer_fingerprint
from bettermemory.store import STORE_FILENAME, Store, StoreRefusedError
from bettermemory.store_admission import admit_store
from bettermemory.store_index import IndexReport
from bettermemory.store_keys import KEY_FOREIGN, KEY_MISSING, KEY_PRESENT, KeyState
from bettermemory.store_schema import StoreVersionError

from ._common import jsonl
from .gen_daemon import VERSION

STORE_ID = "0123456789abcdef0123456789abcdef"
KEY = bytes(range(32))
OTHER_KEY = bytes(range(32, 64))
MAC = "ab" * 32
UNREADABLE = (
    "it is not a store this build wrote, or it is damaged: its schema cannot be read ("
)
META = "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);"
VIEW = "CREATE VIEW v AS SELECT 1;"
#: `Store.open` itself, which the rows that open for real call.
_REAL_OPEN = Store.open


@contextmanager
def _root() -> Iterator[Path]:
    with tempfile.TemporaryDirectory(prefix="bm-doctor-store-") as name:
        yield Path(name).resolve()


def _spelled(value: Any, root: Path) -> Any:
    if isinstance(value, str):
        return value.replace(str(root), "<T>")
    if isinstance(value, list | tuple):
        return [_spelled(v, root) for v in value]
    if isinstance(value, dict):
        return {k: _spelled(v, root) for k, v in value.items()}
    return value


def _check(check: Check) -> dict[str, Any]:
    """`check.to_dict()` with its details as pairs, so the file keeps
    their order."""
    out = check.to_dict()
    out["details"] = [[k, v] for k, v in check.details.items()]
    return out


def _sqlite_error(cls: str, code: int, text: str) -> BaseException:
    if cls == "MemoryError":
        return MemoryError(text)
    exc = getattr(sqlite3, cls)(text)
    exc.sqlite_errorcode = code
    return exc


def _raised(spec: dict[str, Any], path: Path) -> BaseException:
    """The exception the row's ``open`` names."""
    if "restore" in spec:
        return RestoreRunningError(path)
    if "admit" in spec:
        conn = sqlite3.connect(":memory:")
        conn.executescript(spec["admit"])
        try:
            admit_store(conn, path)
        except Exception as exc:  # noqa: BLE001 - the refusal is the case
            return exc
        finally:
            conn.close()
        raise AssertionError(f"admitted: {spec}")
    if "refused" in spec:
        refusal = StoreRefusedError(path, spec["refused"], timed_out=spec["timed_out"])
        if spec["cause"] is not None:
            refusal.__cause__ = _sqlite_error(*spec["cause"])
        return refusal
    if "operational" in spec:
        return sqlite3.OperationalError(spec["operational"])
    if "version" in spec:
        message, key, needed = spec["version"]
        return StoreVersionError(message, key=key, needed=needed)
    if "sqlite" in spec:
        return _sqlite_error(*spec["sqlite"])
    if "os" in spec:
        errno, text = spec["os"]
        if errno is None:
            return OSError(text)
        return OSError(errno, os.strerror(errno), str(path))
    if "value" in spec:
        return ValueError(spec["value"])
    if "changed" in spec:
        return _changed(path)
    if "vanished" in spec:
        path.unlink()
        return _open_raises(path)
    if "not_utf8" in spec:
        return _not_utf8(bytes.fromhex(spec["not_utf8"]))
    if "message" in spec:
        return getattr(builtins, spec["py"])(spec["message"])
    return getattr(builtins, spec["py"])()


def _open_raises(path: Path) -> BaseException:
    try:
        _REAL_OPEN(path, read_only=True)
    except Exception as exc:  # noqa: BLE001 - the raise is the case
        return exc
    raise AssertionError(f"opened: {path}")


def _changed(path: Path) -> BaseException:
    """A WAL-mode store (its header says so; the ``-wal`` went with the
    last close) opened while every copy of it changes as it is taken."""
    conn = sqlite3.connect(path)
    conn.execute("PRAGMA journal_mode=WAL")
    conn.execute("CREATE TABLE t(x)")
    conn.commit()
    conn.close()
    with patch.object(store_schema, "_snapshot", lambda p: None):
        return _open_raises(path)


def _not_utf8(raw: bytes) -> BaseException:
    conn = sqlite3.connect(":memory:")
    try:
        conn.execute(META)
        conn.execute("INSERT INTO meta VALUES('store_id', CAST(? AS TEXT))", (raw,))
        conn.execute("SELECT key, value FROM meta").fetchall()
    except sqlite3.OperationalError as exc:
        return exc
    finally:
        conn.close()
    raise AssertionError("decoded")


def _key_state(kind: str, ring: KeyRing, path: Path) -> KeyState:
    expected = fingerprint(KEY)
    key = {KEY_PRESENT: KEY, KEY_MISSING: None, KEY_FOREIGN: OTHER_KEY}[kind]
    return KeyState(
        state=kind, keyring=ring, store_file=path, expected=expected, key=key
    )


class _Store:
    """`Store.open`'s answer: the reads `check_store` makes on it."""

    def __init__(self, spec: dict[str, Any], path: Path, root: Path) -> None:
        self.spec = spec
        ring = KeyRing(root / "keys", STORE_ID)
        head = spec["head"]
        self.keyring = SimpleNamespace(
            keys_dir=ring.keys_dir,
            head_path=ring.head_path,
            read_head=lambda: None if head is None else Head(head[0], head[1], ""),
        )
        self.key_state = _key_state(spec["key"], ring, path)
        tail = spec["tail"]
        self.conn = SimpleNamespace(
            execute=lambda *a: SimpleNamespace(
                fetchone=lambda: None if tail is None else tuple(tail)
            )
        )
        self.orphans = [path.with_name(name) for name in spec["orphans"]]

    def __enter__(self) -> _Store:
        return self

    def __exit__(self, *exc: object) -> None:
        return None

    def status(self) -> dict[str, Any]:
        if self.spec.get("read_raises"):
            raise _sqlite_error(self.spec["read_raises"], 1, "status raised")
        status = dict(self.spec["status"])
        status["head_seq"] = self.spec["head_seq"]
        return status

    def store_orphans(self) -> list[Path]:
        return self.orphans


def _status(schema: int = 1, memories: int = 3, log_rows: int = 7) -> dict[str, Any]:
    return {
        "store_id": STORE_ID,
        "schema_version": schema,
        "memories": memories,
        "tombstones": 1,
        "episodes": 2,
        "log_rows": log_rows,
        "size_bytes": 40960,
    }


def _opened(**over: Any) -> dict[str, Any]:
    spec: dict[str, Any] = {
        "status": _status(),
        "head_seq": 7,
        "orphans": [],
        "key": KEY_PRESENT,
        "head": [7, MAC],
        "tail": [7, MAC],
        "memories_index": 3,
    }
    spec.update(over)
    return {"opened": spec}


ORPHAN = "memory.sqlite.lost-20260101T000000Z"

#: (name, bundle manifest name or None, open spec).
STORE_CASES: list[tuple[str, str | None, dict[str, Any]]] = [
    ("clean", None, _opened()),
    (
        "empty_store",
        None,
        _opened(
            status=_status(memories=0, log_rows=0),
            head_seq=None,
            head=None,
            tail=None,
            memories_index=0,
        ),
    ),
    ("schema_zero", None, _opened(status=_status(schema=0))),
    ("schema_negative", None, _opened(status=_status(schema=-12))),
    ("one_orphan", None, _opened(orphans=[ORPHAN])),
    ("two_orphans", None, _opened(orphans=[ORPHAN, ORPHAN + ".2"])),
    ("schema_and_orphan", None, _opened(status=_status(schema=0), orphans=[ORPHAN])),
    ("key_missing", None, _opened(key=KEY_MISSING)),
    ("key_foreign", None, _opened(key=KEY_FOREIGN)),
    ("key_missing_no_head", None, _opened(key=KEY_MISSING, head=None, head_seq=None)),
    ("no_head", None, _opened(head=None, head_seq=None)),
    ("head_past_tail", None, _opened(head=[9, MAC], head_seq=9)),
    ("head_and_no_rows", None, _opened(head=[3, MAC], tail=None)),
    ("head_other_mac", None, _opened(head=[7, "cd" * 32])),
    ("head_behind", None, _opened(head=[5, "cd" * 32], head_seq=5)),
    ("head_zero_no_rows", None, _opened(head=[0, MAC], tail=None)),
    ("status_head_differs", None, _opened(head_seq=4)),
    ("status_head_none", None, _opened(head_seq=None)),
    ("head_past_int64", None, _opened(head=[10**30, MAC], head_seq=10**30)),
    ("head_below_int64", None, _opened(head=[-(10**30), MAC], head_seq=-(10**30))),
    ("head_negative", None, _opened(head=[-1, MAC])),
    ("key_missing_and_orphan", None, _opened(key=KEY_MISSING, orphans=[ORPHAN])),
    ("bundle", "manifest.json", _opened()),
    ("bundle_refused_open", "manifest.json", {"py": "TypeError"}),
    ("restore_running", None, {"restore": True}),
    (
        "later_revision",
        None,
        {"admit": META + "INSERT INTO meta VALUES('schema_revision','9');" + VIEW},
    ),
    (
        "later_min_reader",
        None,
        {
            "admit": META + "INSERT INTO meta VALUES('schema_revision','9'),"
            "('min_reader_revision','9'),('engine_version','9.9.9');" + VIEW
        },
    ),
    ("refused_foreign", None, {"admit": VIEW}),
    ("refused_foreign_meta", None, {"admit": META + VIEW}),
    # A name the file chose holding the unreadable schema's words.
    (
        "refused_named_unreadable",
        None,
        {"admit": 'CREATE VIEW "schema cannot be read (" AS SELECT 1;'},
    ),
    (
        "refused_named_like_unreadable",
        None,
        {"admit": 'CREATE VIEW "x schema cannot be read (y" AS SELECT 1;'},
    ),
    (
        "refused_named_like_unreadable_reads_up_to",
        None,
        {
            "admit": META
            + 'CREATE VIEW "x schema cannot be read (this build reads up to" AS SELECT 1;'
        },
    ),
    (
        "refused_timed_out",
        None,
        {
            "refused": "reading its schema ran past the 2 s a store file is given before it is admitted",
            "timed_out": True,
            "cause": ["OperationalError", 9, "interrupted"],
        },
    ),
    (
        "refused_too_big",
        None,
        {
            "refused": "it is not a store this build wrote (string or blob too big in its schema)",
            "timed_out": False,
            "cause": ["DataError", 18, "string or blob too big"],
        },
    ),
    (
        "unreadable_notadb",
        None,
        {
            "refused": UNREADABLE + "file is not a database)",
            "timed_out": False,
            "cause": ["DatabaseError", 26, "file is not a database"],
        },
    ),
    (
        "unreadable_corrupt",
        None,
        {
            "refused": UNREADABLE + "database disk image is malformed)",
            "timed_out": False,
            "cause": ["DatabaseError", 11, "database disk image is malformed"],
        },
    ),
    (
        "unreadable_says_reads_up_to",
        None,
        {
            "refused": UNREADABLE + "this build reads up to 1)",
            "timed_out": False,
            "cause": ["DatabaseError", 11, "this build reads up to 1"],
        },
    ),
    (
        "raised_past_refusal",
        None,
        {"operational": "Could not decode to UTF-8 column 'name' with text 'x'"},
    ),
    ("raised_with_refusal_words", None, {"operational": UNREADABLE + "x)"}),
    ("sqlite_busy", None, {"sqlite": ["OperationalError", 5, "database is locked"]}),
    (
        "sqlite_corrupt",
        None,
        {"sqlite": ["DatabaseError", 11, "database disk image is malformed"]},
    ),
    (
        "sqlite_notadb",
        None,
        {"sqlite": ["DatabaseError", 26, "file is not a database"]},
    ),
    ("sqlite_integrity", None, {"sqlite": ["IntegrityError", 19, "constraint failed"]}),
    (
        "sqlite_says_reads_up_to",
        None,
        {"sqlite": ["OperationalError", 1, "this build reads up to 1"]},
    ),
    ("sqlite_memory", None, {"sqlite": ["MemoryError", 7, ""]}),
    (
        "version_needed",
        None,
        {"version": ["the store needs revision 9", "min_reader_revision", 9]},
    ),
    (
        "version_key",
        None,
        {
            "version": [
                "meta's schema_revision is not a whole number",
                "schema_revision",
                None,
            ]
        },
    ),
    ("version_bare", None, {"version": ["a version error", None, None]}),
    (
        "version_key_says_reads_up_to",
        None,
        {"version": ["this build reads up to 6", "schema_revision", None]},
    ),
    (
        "value_schema_newer",
        None,
        {"value": "<path> is schema 2; this build reads up to 1"},
    ),
    (
        "value_no_store_id",
        None,
        {"value": "<path> carries no store id or key fingerprint"},
    ),
    ("value_bare", None, {"py": "ValueError"}),
    (
        "value_raised",
        None,
        {"py": "ValueError", "message": "invalid literal for int() with base 10: 'x'"},
    ),
    ("unfinished", None, {"unfinished": True}),
    ("changed", None, {"changed": True}),
    ("vanished", None, {"vanished": True}),
    ("not_utf8", None, {"not_utf8": "78ff"}),
    ("os_errno", None, {"os": [13, None]}),
    ("os_bare", None, {"os": [None, "o"]}),
    ("escape_type", None, {"py": "TypeError"}),
    ("escape_overflow", None, {"py": "OverflowError"}),
    ("read_raises", None, _opened(read_raises="OperationalError")),
    ("read_raises_database", None, _opened(read_raises="DatabaseError")),
]


def _key_record(store: _Store) -> dict[str, Any]:
    state = store.key_state
    return {
        "present": state.state == KEY_PRESENT,
        "summary": state.summary,
        "remedy": state.remedy,
        "details": [[k, v] for k, v in state.details().items()],
    }


def _store_row(
    root: Path, name: str, bundle: str | None, spec: dict[str, Any]
) -> dict[str, Any]:
    directory = root / name
    directory.mkdir()
    path = directory / STORE_FILENAME
    path.write_bytes(b"")
    spec = _spelled(spec, root)
    if "value" in spec:
        spec = {"value": spec["value"].replace("<path>", str(path))}
    ctx = _Context(cwd=None, config=None, directory=directory)
    row: dict[str, Any] = {"k": "store", "case": name, "dir": name, "bundle": bundle}
    stub = None
    if "opened" in spec:
        stub = _Store(spec["opened"], path, root)

    def opened(*args: Any, **kwargs: Any) -> Any:
        if stub is not None:
            return stub
        raise _raised(spec, path)

    def report(store: Any) -> IndexReport:
        return IndexReport((), None, None, store.spec["memories_index"], 0.0)

    manifest = None if bundle is None else directory / bundle
    with (
        patch.object(bettermemory, "__version__", VERSION),
        patch("bettermemory.backup.bundle_manifest_beside", lambda p: manifest),
        patch(
            "bettermemory.store_unfinished.unfinished_at",
            lambda p: "unfinished" in spec,
        ),
        patch.object(Store, "open", opened),
        patch("bettermemory.store_index.index_report", report),
        # The `upgrade` check's facts, which no row of this fixture reads.
        patch("bettermemory.doctor_upgrade.read_upgrade", lambda store: None),
    ):
        try:
            checks = doctor_store.check_store(ctx)
        except Exception as exc:  # noqa: BLE001 - what escapes is the answer
            result: Any = {"raises": type(exc).__name__}
        else:
            result = [_check(c) for c in checks]
    open_spec = dict(spec)
    if stub is not None:
        open_spec["opened"] = dict(spec["opened"], key=_key_record(stub))
        open_spec["opened"]["keys_dir"] = str(stub.keyring.keys_dir)
        open_spec["opened"]["head_path"] = str(stub.keyring.head_path())
        # Seqs as decimal texts: a Python int past 64 bits reads whole.
        head, seq = spec["opened"]["head"], spec["opened"]["head_seq"]
        open_spec["opened"]["head"] = None if head is None else [str(head[0]), head[1]]
        open_spec["opened"]["head_seq"] = None if seq is None else str(seq)
    row["open"] = _spelled(open_spec, root)
    row["r"] = _spelled(result, root)
    row["index"] = None if ctx.index is None else ctx.index.memories
    return row


#: (name, state or None for no directory, raises).
RESTORE_CASES: list[tuple[str, str | None, bool]] = [
    ("no_directory", None, False),
    ("clear", "clear", False),
    ("running", "running", False),
    ("unfinished", "unfinished", False),
    ("raises", "clear", True),
]


def _restore_row(
    root: Path, name: str, state: str | None, raises: bool
) -> dict[str, Any]:
    directory = None if state is None else root / f"restore_{name}"
    finding = None
    if state is not None:
        summary = f"the restore lock says {state}"
        remedy = None if state == "clear" else f"see to the {state} restore"
        details: dict[str, object] = {
            "state": state,
            "record": f"{root}/restore_{name}/memory.sqlite.restore",
        }
        if state == "unfinished":
            details["restore"] = {"bundle": f"{root}/b", "pid": 12}
        finding = (state, summary, remedy, details)
    asked: list[str] = []

    def state_finding(store_file: Path) -> Any:
        asked.append(str(store_file))
        if raises:
            raise OSError(13, os.strerror(13), str(store_file))
        return finding

    ctx = _Context(cwd=None, config=None, directory=directory)
    with patch("bettermemory.restore_lock.state_finding", state_finding):
        try:
            result: Any = _check(doctor_store.check_restore(ctx))
        except OSError as exc:
            result = {"raises": type(exc).__name__}
    given = None
    if finding is not None:
        given = [
            finding[0],
            finding[1],
            finding[2],
            [[k, v] for k, v in finding[3].items()],
        ]
    return _spelled(
        {
            "k": "restore",
            "case": name,
            "dir": None if directory is None else directory.name,
            "finding": given,
            "raises": raises,
            "asked": asked,
            "r": result,
        },
        root,
    )


#: (name, what is at the store path, the report's memories or None).
INDEX_CASES: list[tuple[str, str | None, int | None]] = [
    ("no_directory", None, None),
    ("absent", "absent", None),
    ("not_a_file", "dir", None),
    ("reported", "file", 5),
    ("reported_empty", "file", 0),
]


def _index_row(
    root: Path, name: str, at: str | None, memories: int | None
) -> dict[str, Any]:
    directory = None if at is None else root / f"index_{name}"
    if directory is not None:
        directory.mkdir()
        if at == "file":
            (directory / STORE_FILENAME).write_bytes(b"")
        elif at == "dir":
            (directory / STORE_FILENAME).mkdir()
    ctx = _Context(cwd=None, config=None, directory=directory)
    if memories is not None:
        ctx.index = IndexReport((), None, None, memories, 0.0)
    check = doctor_store.check_index(ctx)
    return _spelled(
        {
            "k": "index",
            "case": name,
            "dir": None if directory is None else directory.name,
            "at": at,
            "memories": memories,
            "r": _check(check),
        },
        root,
    )


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = []
    with _root() as root:
        for name, bundle, spec in STORE_CASES:
            rows.append(_store_row(root, name, bundle, spec))
        for name, state, raises in RESTORE_CASES:
            rows.append(_restore_row(root, name, state, raises))
        for name, at, memories in INDEX_CASES:
            rows.append(_index_row(root, name, at, memories))
    header = {
        "k": "header",
        "cases": len(rows),
        "version": VERSION,
        "live": tokenizer_fingerprint(),
        "store_id": STORE_ID,
    }
    return {"doctor_store.jsonl": jsonl([header, *rows])}


#: What a daemon names a store it saved after it was lost, less ``.sqlite``.
SAVED = f"{STORE_FILENAME}.orphaned-20260101T000000Z"

#: (name, what the directory holds: [kind, name] each; "missing" for a
#: directory that is not there).
MISSING_CASES: list[tuple[str, list[list[str]] | str]] = [
    ("nothing", []),
    ("folder_at_path", [["dir", STORE_FILENAME]]),
    ("dangling_link", [["link", STORE_FILENAME]]),
    ("link_to_folder", [["dir", "elsewhere"], ["link_dir", STORE_FILENAME]]),
    ("v8_events", [["file", ".events.jsonl"]]),
    ("v8_shard", [["file", ".events.3.jsonl"]]),
    ("v8_tombstones", [["dir", ".tombstones"]]),
    ("v8_memory", [["file", "a-note-01ARZ3NDEKTSV4RRFFQ69G5FAV.md"]]),
    (
        "not_v8_memory",
        [["file", "a-note-01ARZ3NDEKTSV4RRFFQ69G5FAI.md"], ["file", ".events"]],
    ),
    ("folder_and_v8", [["dir", STORE_FILENAME], ["file", ".events.jsonl"]]),
    ("missing_directory", "missing"),
    # The store was lost and a daemon saved what it had open: named ahead
    # of a first run and of the 8.x files an import left, the newest named.
    ("saved_orphan", [["file", f"{SAVED}.sqlite"]]),
    (
        "saved_orphans_and_v8",
        [
            ["file", f"{SAVED}-10.sqlite"],
            ["file", f"{SAVED}-2.sqlite"],
            ["file", f"{SAVED}.sqlite"],
            ["file", ".events.jsonl"],
        ],
    ),
    ("orphan_folder", [["dir", f"{SAVED}.sqlite"]]),
]


def _missing_row(root: Path, name: str, holds: list[list[str]] | str) -> dict[str, Any]:
    directory = root / name
    if not isinstance(holds, str):
        directory.mkdir()
        for kind, child in holds:
            target = directory / child
            if kind == "dir":
                target.mkdir()
            elif kind == "file":
                target.write_bytes(b"")
            elif kind == "link":
                target.symlink_to(directory / "nowhere")
            else:
                target.symlink_to(directory / "elsewhere")
    ctx = _Context(cwd=None, config=None, directory=directory)
    checks = doctor_store.check_store(ctx)
    return _spelled(
        {
            "k": "missing",
            "case": name,
            "holds": holds,
            "r": [_check(c) for c in checks],
        },
        root,
    )


def generate_posix() -> dict[str, bytes]:
    with _root() as root:
        rows = [_missing_row(root, name, holds) for name, holds in MISSING_CASES]
    header = {"k": "header", "cases": len(rows)}
    return {"doctor_store_posix.jsonl": jsonl([header, *rows])}


def _not_a_database(path: Path) -> None:
    path.write_bytes(b"x" * 4096)


def _corrupt_first_page(path: Path) -> None:
    conn = sqlite3.connect(path)
    conn.execute("CREATE TABLE t(x)")
    conn.commit()
    conn.close()
    data = bytearray(path.read_bytes())
    data[100] = 0x99
    path.write_bytes(bytes(data))


SQLITE_CASES = [
    ("not_a_database", "junk"),
    ("first_page_corrupt", "page1"),
]


def _sqlite_row(root: Path, name: str, how: str) -> dict[str, Any]:
    directory = root / name
    directory.mkdir()
    path = directory / STORE_FILENAME
    (_not_a_database if how == "junk" else _corrupt_first_page)(path)

    def opened(store_file: Path, *args: Any, **kwargs: Any) -> Any:
        conn = sqlite3.connect(store_file)
        try:
            admit_store(conn, store_file)
        finally:
            conn.close()
        raise AssertionError("admitted")

    ctx = _Context(cwd=None, config=None, directory=directory)
    with (
        patch("bettermemory.backup.bundle_manifest_beside", lambda p: None),
        patch.object(Store, "open", opened),
    ):
        checks = doctor_store.check_store(ctx)
    return _spelled(
        {"k": "sqlite", "case": name, "how": how, "r": [_check(c) for c in checks]},
        root,
    )


def generate_sqlite() -> dict[str, bytes]:
    with _root() as root:
        rows = [_sqlite_row(root, name, how) for name, how in SQLITE_CASES]
    header = {"k": "header", "cases": len(rows), "sqlite": sqlite3.sqlite_version}
    return {"doctor_store_sqlite.jsonl": jsonl([header, *rows])}


#: The path the plain cases spell: no separator, so every system's
#: `Path` spells it the same.
PLAIN_PATH = "<p>"

STATED_DIFFERENCES = {
    "D1": (
        "an unreadable schema whose SQLite message is not UTF-8 is a refusal "
        "quoting that message with U+FFFD and the copy remedy, not a "
        "UnicodeDecodeError; a refusal whose message holds U+FFFD takes the "
        "copy remedy"
    ),
}


def _plain_script(name: bytes) -> str:
    """A database whose `sqlite_master` holds a malformed table named
    ``name``: SQLite cannot read the schema, and its message quotes the
    name."""
    return (
        "CREATE TABLE t(x); PRAGMA writable_schema = ON; "
        f"INSERT INTO sqlite_master VALUES('table', CAST(X'{name.hex().upper()}' AS TEXT), "
        f"CAST(X'{name.hex().upper()}' AS TEXT), 0, 'CREATE TABLE junk junk'); "
        "PRAGMA writable_schema = RESET;"
    )


#: (name, the malformed table's name).
PLAIN_CASES: list[tuple[str, bytes]] = [
    ("not_utf8_phrase", b"this build reads up to\xff"),
    ("not_utf8", b"plain\xff"),
    ("replacement_phrase", "this build reads up to\ufffd".encode()),
    ("phrase", b"this build reads up to"),
    ("plain", b"plain"),
]


def _refused(script: str, path: Path) -> Exception:
    conn = sqlite3.connect(":memory:")
    conn.executescript(script)
    try:
        admit_store(conn, path)
    except (ValueError, sqlite3.Error, OSError) as exc:
        return exc
    finally:
        conn.close()
    raise AssertionError(f"admitted: {script}")


def _answer(path: Path, exc: Exception) -> dict[str, str]:
    """`check_store`'s summary and remedy for a store whose open raised
    ``exc``."""
    return {
        "summary": f"{path} does not open: {exc}",
        "remedy": doctor_store._open_remedy(path, exc),
    }


def _d1_lossy_schema_message(path: Path, exc: Exception) -> dict[str, str]:
    """This build's answer (D1). `sqlite3` decodes SQLite's message
    strictly, so an unreadable schema worded in bytes that are not UTF-8
    raises UnicodeDecodeError; this build reads the message with U+FFFD,
    keeps the refusal, and gives a refusal whose message holds U+FFFD the
    copy remedy, the reference's for the UnicodeDecodeError."""
    copy = doctor_store._open_remedy(path, sqlite3.DatabaseError())
    if isinstance(exc, UnicodeDecodeError):
        message = exc.object.decode("utf-8", "replace")
        refusal = StoreRefusedError(path, f"{UNREADABLE}{message})")
        return {"summary": f"{path} does not open: {refusal}", "remedy": copy}
    cause = exc.__cause__
    if (
        isinstance(exc, StoreRefusedError)
        and isinstance(cause, sqlite3.DatabaseError)
        and getattr(cause, "sqlite_errorcode", 0) & 0xFF in (11, 26)
        and "\ufffd" in str(cause)
    ):
        return {"summary": f"{path} does not open: {exc}", "remedy": copy}
    return _answer(path, exc)


def _plain_row(case: str, name: bytes) -> dict[str, Any]:
    path = Path(PLAIN_PATH)
    script = _plain_script(name)
    exc = _refused(script, path)
    theirs = _answer(path, exc)
    ours = _d1_lossy_schema_message(path, exc)
    row: dict[str, Any] = {"k": "plain", "case": case, "sql": script, **ours}
    if ours != theirs:
        row["reference"] = theirs
        row["difference"] = "D1"
    return row


def generate_plain() -> dict[str, bytes]:
    """``doctor_store_plain.jsonl``: no gate. Each case is a refused open
    on a connection in memory; its path has no separator and its texts
    hold no path of the host's."""
    with patch.object(bettermemory, "__version__", VERSION):
        rows = [_plain_row(case, name) for case, name in PLAIN_CASES]
    header = {
        "k": "header",
        "cases": len(rows),
        "path": PLAIN_PATH,
        "stated_differences": STATED_DIFFERENCES,
    }
    return {"doctor_store_plain.jsonl": jsonl([header, *rows])}
