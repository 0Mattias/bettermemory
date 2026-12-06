"""Fixture: `bettermemory index rebuild` (``cli/index_cmd.py``), run as
the reference's ``main`` runs it (``cli_index_cmd*.jsonl``).

The native build reproduces the command in `cli::index_cmd` and is held
to these files. Every row runs `bettermemory.cli.main` with ``sys.argv``
set, ``COLUMNS=80``, both streams captured, and the owner's open
(`_common.cli_context`) replaced by one that records the call, checks
``migrate=False`` and hands over the case's store. Each row records the
exit status, both streams and the calls the command made, in order.

``cli_index_cmd.jsonl`` (not gated) replaces the store by a stand-in
(its ``path`` a plain text, `close` counted) and `store_index`'s
`cannot_write` and `rebuild_index` by scripted answers: every report the
command writes, text and ``--json`` (fingerprints cut, ``none`` for no
or an empty old fingerprint, seconds rounded and formatted, the path
escaped), each refusal, each exception class the ``except`` clause takes
with its text, the open's own exit, and stated difference D1: an
exception the ``except`` clause does not take (`cannot_write`'s, a
rebuild's of another class, `close`'s), where the reference ends in a
traceback and this build in one line.

``cli_index_cmd_posix.jsonl`` (POSIX only, as ``store_respell.jsonl``)
runs the command over real stores rebuilt from ``store_bases.json``'s
``intact`` with a recipe of `gen_store_open.setup`'s ops: as it is, with
an older tokenizer planted (`gen_store_respell._stale`), with index text
an older tokenizer spelled, opened read-only, opened without its key,
held to reading (``query_only``), busy (another connection holds the
write lock, the owner's busy timeout 0), with an invalid
``min_writer_revision`` another connection wrote after the open (the
writer check's StoreVersionError, a ValueError), and with scopes that are
not text or not JSON. The log's and the monotonic clocks are fixed and recorded for a
replay; the store path is written ``<store>``, this build's tokenizer
fingerprint ``<live>`` (whole) and ``<live16>`` (its first 16 code
points), and an exception's text inside a refusal is reduced to its
class (``<exc:Class>``): the row keeps everything else the command
writes. The log's last seq after the command shows whether it wrote.

``cli_index_cmd_python.jsonl`` (gated on the Python release, written
under 3.13.13 alone, a declined header elsewhere) holds the parser's
exits and the bare ``index`` help: their texts are `argparse`'s.
"""

from __future__ import annotations

import contextlib
import io
import logging
import os
import sqlite3
import sys
import tempfile
import types
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any
from unittest.mock import patch

from bettermemory import cli, store_index
from bettermemory.cli import _common
from bettermemory.search_lexicon import tokenizer_fingerprint
from bettermemory.store import Store

from ._common import captured_by, jsonl, text_field
from ._fixed import Ticker, fixed
from .gen_log import STORE_ID
from .gen_store_files import load_bases
from .gen_store_open import _engine, _made, setup
from .gen_store_open_upkeep import BIND, LOG0, LOG_STEP, WALL0, WALL_STEP
from .gen_store_respell import _held_rebuild, _memory, _stale

REPRODUCES = "3.13.13"
#: The stand-in store's fingerprints.
NEW = "0123456789abcdef" * 4
OLD = "5" * 64
#: The monotonic clock `rebuild_index` reads, as the stand-in stores' runs
#: fix it: its start and each later reading's step.
MONO0 = 1000.0
MONO_STEP = 0.0123456789
#: The classes the reference's ``except`` clause takes, by the base it
#: names (`sqlite3.Error`, `TypeError`, `ValueError`).
CAUGHT = (sqlite3.Error, TypeError, ValueError)


class _Mono:
    """`time` as `store_index` reads it, its ``monotonic`` a ticker."""

    def __init__(self) -> None:
        self.read: list[float] = []

    def monotonic(self) -> float:
        value = MONO0 + MONO_STEP * len(self.read)
        self.read.append(value)
        return value

    def __getattr__(self, name: str) -> Any:
        import time

        return getattr(time, name)


class _Stand:
    """The store `cli_context` hands over: a path and a counted close."""

    def __init__(self, path: str, calls: list[str], close_raises: Any = None) -> None:
        self.path = path
        self.calls = calls
        self.close_raises = close_raises

    def close(self) -> None:
        self.calls.append("close")
        if self.close_raises is not None:
            raise self.close_raises


def _run(argv: list[str], patches: list[Any]) -> dict[str, Any]:
    """`cli.main` over `argv`: its exit, its streams, or the exception it
    let through (its class)."""
    out, err = io.StringIO(), io.StringIO()
    with contextlib.ExitStack() as stack:
        for p in patches:
            stack.enter_context(p)
        stack.enter_context(patch.dict(os.environ, {"COLUMNS": "80", "LINES": "24"}))
        stack.enter_context(patch.object(sys, "argv", ["bettermemory", *argv]))
        stack.enter_context(contextlib.redirect_stdout(out))
        stack.enter_context(contextlib.redirect_stderr(err))
        try:
            cli.main()
        except SystemExit as exc:
            return {"code": exc.code, "out": out.getvalue(), "err": err.getvalue()}
        except Exception as exc:  # noqa: BLE001 - the traceback is the record
            return {
                "raised": type(exc).__name__,
                "out": out.getvalue(),
                "err": err.getvalue(),
            }
    return {"returned": True, "out": out.getvalue(), "err": err.getvalue()}


def _opener(calls: list[str], hand: Callable[[], Any]) -> Callable[..., Any]:
    def cli_context(*, migrate: bool = True) -> Any:
        assert migrate is False, "index rebuild opens without the migration"
        calls.append("open")
        return types.SimpleNamespace(store=hand())

    return cli_context


# ---------------------------------------------------------------------------
# The stand-in store
# ---------------------------------------------------------------------------


def d1_one_line(answer: dict[str, Any]) -> dict[str, Any]:
    """Stated difference D1: where an exception the ``except`` clause does
    not take leaves the command, the reference prints a traceback after
    what it wrote and exits 1; this build closes the store and writes,
    after what the command wrote, one line naming the exception's class,
    status 1."""
    line = f"bettermemory index rebuild: stopped: {answer['raised']}\n"
    return {"code": 1, "out": answer["out"], "err": answer["err"] + line}


def _reference(answer: dict[str, Any]) -> dict[str, Any]:
    """The reference's answer where it lets an exception through: status
    1 as the interpreter ends, what it wrote, and the traceback as its
    class (its text is the interpreter's)."""
    err = answer["err"] + f"<traceback:{answer['raised']}>"
    return {"code": 1, "out": answer["out"], "err": err}


def _stand_row(case: dict[str, Any]) -> dict[str, Any]:
    calls: list[str] = []
    path = case.get("path", "/s/memory.sqlite")
    why = case.get("why")
    raises_check = case.get("check_raises")
    rebuilt = case.get("rebuilt")
    raises = case.get("raises")
    close_raises = case.get("close_raises")

    def cannot_write(store: Any) -> str | None:
        calls.append("cannot_write")
        if raises_check is not None:
            raise _exception(raises_check)
        return why

    def rebuild_index(store: Any, *, reason: str) -> Any:
        calls.append(f"rebuild:{reason}")
        if raises is not None:
            raise _exception(raises)
        return store_index.IndexRebuild(**rebuilt) if rebuilt is not None else None

    def hand() -> Any:
        return _Stand(
            path, calls, _exception(close_raises) if close_raises is not None else None
        )

    if case.get("exits") is not None:

        def cli_context(*, migrate: bool = True) -> Any:
            assert migrate is False
            calls.append("open")
            sys.stderr.write(case["exits"]["err"])
            raise SystemExit(case["exits"]["code"])

        opener = cli_context
    else:
        opener = _opener(calls, hand)
    answer = _run(
        case["argv"],
        [
            patch.object(_common, "cli_context", opener),
            patch.object(store_index, "cannot_write", cannot_write),
            patch.object(store_index, "rebuild_index", rebuild_index),
        ],
    )
    row: dict[str, Any] = {k: v for k, v in case.items() if k != "path"}
    row.update(text_field("path", path))
    row["calls"] = calls
    if "raised" in answer:
        row["reference"] = _reference(answer)
        row.update(d1_one_line(answer))
        row["difference"] = "D1"
    else:
        for k in ("code", "out", "err"):
            row.update(text_field(k, answer[k]) if k != "code" else {k: answer[k]})
    return row


def _exception(spec: list[str]) -> BaseException:
    cls, text = spec
    found = getattr(sqlite3, cls, None) or __builtins__[cls]  # type: ignore[index]
    return found(text)


def _rebuilt(**kw: Any) -> dict[str, Any]:
    base = {
        "reason": "repair",
        "old_fingerprint": None,
        "new_fingerprint": NEW,
        "memories": 2,
        "respelled": 0,
        "seq": 7,
        "seconds": 0.0123456789,
    }
    return base | kw


def _stand_cases() -> list[dict[str, Any]]:
    reports = [
        _rebuilt(),
        _rebuilt(old_fingerprint="", respelled=2, seconds=1.0000005),
        _rebuilt(old_fingerprint=OLD, memories=0, seconds=0.0005),
        _rebuilt(old_fingerprint="ü" * 20, seconds=0.0015, seq=9007199254740993),
        _rebuilt(old_fingerprint="abc", new_fingerprint="xyz", seconds=123456.7894445),
        _rebuilt(new_fingerprint="é" * 20, seconds=2.5e-7),
        _rebuilt(seconds=-0.0),
        _rebuilt(seconds=-0.0004),
        _rebuilt(seconds=1e-7),
        _rebuilt(seconds=float("nan")),
        _rebuilt(seconds=float("inf")),
        _rebuilt(seconds=float("-inf")),
        _rebuilt(seconds=1e300, memories=10**6, respelled=999999),
        _rebuilt(reason="tokenizer"),
    ]
    out: list[dict[str, Any]] = []
    for r in reports:
        for argv in (["index", "rebuild"], ["index", "rebuild", "--json"]):
            out.append({"argv": argv, "rebuilt": r})
    for path in ('/s/ü "q"\'x.sqlite', "rel/m.sqlite", "/s/\udcff.sqlite", ""):
        for argv in (["index", "rebuild"], ["index", "rebuild", "--json"]):
            out.append({"argv": argv, "rebuilt": _rebuilt(), "path": path})
    for why in (
        "it was opened read-only",
        "it was opened without the store's key",
        "this build may only read the store",
        "",
    ):
        out.append({"argv": ["index", "rebuild", "--json"], "why": why})
    out.append({"argv": ["index", "rebuild"], "why": "x", "path": "/s/\udcff"})
    for cls, text in (
        ("OperationalError", "database is locked"),
        ("DatabaseError", "database disk image is malformed"),
        ("IntegrityError", ""),
        ("TypeError", "sequence item 0: expected str instance, int found"),
        ("ValueError", "the scopes do not read as JSON (JSONDecodeError)"),
    ):
        for argv in (["index", "rebuild"], ["index", "rebuild", "--json"]):
            out.append({"argv": argv, "raises": [cls, text]})
    out.append({"argv": ["index", "rebuild"], "exits": {"code": 1, "err": "bundle\n"}})
    out.append(
        {"argv": ["index", "rebuild", "--json"], "exits": {"code": 2, "err": ""}}
    )
    # D1: what the ``except`` clause does not take.
    out.append(
        {"argv": ["index", "rebuild"], "check_raises": ["DatabaseError", "malformed"]}
    )
    out.append({"argv": ["index", "rebuild"], "raises": ["OverflowError", "too big"]})
    out.append({"argv": ["index", "rebuild"], "raises": ["KeyError", "k"]})
    out.append(
        {
            "argv": ["index", "rebuild", "--json"],
            "rebuilt": _rebuilt(),
            "close_raises": ["OperationalError", "unable to close"],
        }
    )
    out.append(
        {
            "argv": ["index", "rebuild"],
            "why": "it was opened read-only",
            "close_raises": ["ProgrammingError", "closed"],
        }
    )
    return out


def _json_safe(case: dict[str, Any]) -> dict[str, Any]:
    """A case's scripted rebuild with its float spelled for JSON: a
    non-finite second as its `repr` text."""
    r = case.get("rebuilt")
    if r is None:
        return case
    s = r["seconds"]
    if s != s or s in (float("inf"), float("-inf")):
        return case | {"rebuilt": r | {"seconds": repr(s)}}
    return case


# ---------------------------------------------------------------------------
# Real stores
# ---------------------------------------------------------------------------


def _scrubbed(text: str, store: Path) -> str:
    live = tokenizer_fingerprint()
    text = text.replace(str(store), "<store>")
    text = text.replace(live, "<live>").replace(live[:16], "<live16>")
    return text


def _store_cases(bases: dict[str, Any]) -> list[dict[str, Any]]:
    stale = _stale(bases, "intact")
    old = [_memory(2, "body_fts = 'stale spelling'"), _memory(3, "scopes_fts = 'x'")]
    cases: list[dict[str, Any]] = []
    for argv in (["index", "rebuild"], ["index", "rebuild", "--json"]):
        cases += [
            {"case": "current", "argv": argv, "recipe": [BIND]},
            # The owner's open could not re-spell it (another connection
            # held the write lock), so the command finds the drift.
            {
                "case": "drifted",
                "argv": argv,
                "recipe": [BIND, *stale],
                "open": "drift_left",
            },
            {"case": "old_spelling", "argv": argv, "recipe": [BIND, *old]},
        ]
    # "version_edited": another connection writes an invalid
    # min_writer_revision after the open, so the writer check inside the
    # rebuild's transaction raises StoreVersionError, a ValueError.
    for name in ("read_only", "without_key", "query_only", "busy", "version_edited"):
        cases.append(
            {"case": name, "argv": ["index", "rebuild"], "recipe": [BIND], "open": name}
        )
    cases.append(
        {
            "case": "scopes_not_text",
            "argv": ["index", "rebuild", "--json"],
            "recipe": [BIND, _memory(2, "scopes_json = '[1]'")],
        }
    )
    cases.append(
        {
            "case": "scopes_not_json",
            "argv": ["index", "rebuild"],
            "recipe": [BIND, _memory(2, "scopes_json = 'not json'")],
        }
    )
    return cases


def _max_seq(case: Path) -> int:
    conn = sqlite3.connect(case / "memory.sqlite")
    try:
        return int(conn.execute("SELECT COALESCE(MAX(seq), 0) FROM log").fetchone()[0])
    finally:
        conn.close()


@contextlib.contextmanager
def _opened(how: str | None, case: Path, held: list[Any]) -> Iterator[Store]:
    db, keys = case / "memory.sqlite", case / "keys"
    if how == "read_only":
        store = Store.open(db, keys_dir=keys, read_only=True)
    elif how == "without_key":
        (keys / f"{STORE_ID}.key").rename(keys / "moved")
        store = Store.open(db, keys_dir=keys)
    elif how == "drift_left":
        with _held_rebuild(case, held):
            store = Store.open(db, keys_dir=keys, allow_rekey=True)
        for holder in held:
            holder.execute("ROLLBACK")
            holder.close()
        held.clear()
    else:
        store = Store.open(db, keys_dir=keys, allow_rekey=True)
    if how == "query_only":
        store.conn.execute("PRAGMA query_only = ON")
    if how == "version_edited":
        editor = sqlite3.connect(db, isolation_level=None)
        try:
            editor.execute(
                "INSERT OR REPLACE INTO meta(key, value) "
                "VALUES ('min_writer_revision', 'x')"
            )
        finally:
            editor.close()
    if how == "busy":
        store.conn.execute("PRAGMA busy_timeout = 0")
        holder = sqlite3.connect(db, isolation_level=None)
        holder.execute("BEGIN IMMEDIATE")
        held.append(holder)
    yield store


def _store_row(c: dict[str, Any], bases: dict[str, Any]) -> dict[str, Any]:
    store_index._clear_drift_told()
    calls: list[str] = []
    mono = _Mono()
    with tempfile.TemporaryDirectory() as raw:
        case = Path(raw) / "c"
        _made("intact", bases, case)
        setup(c["recipe"], case)
        log = Ticker(LOG0, LOG_STEP)
        wall = Ticker(WALL0, WALL_STEP)
        held: list[Any] = []
        real_rebuild = store_index.rebuild_index
        reduced: list[str] = []

        def rebuild_index(store: Any, *, reason: str) -> Any:
            calls.append(f"rebuild:{reason}")
            try:
                return real_rebuild(store, reason=reason)
            except CAUGHT as exc:
                reduced.append(str(exc))
                reduced.append(type(exc).__name__)
                raise

        quiet = captured_by(logging.getLogger("bettermemory"), logging.NullHandler())
        with fixed(log=log, wall=wall), _engine():
            with quiet, _opened(c.get("open"), case, held) as store:
                opened_at = len(log.read)
                answer = _run(
                    c["argv"],
                    [
                        patch.object(
                            _common, "cli_context", _opener(calls, lambda: store)
                        ),
                        patch.object(store_index, "time", mono),
                        patch.object(store_index, "rebuild_index", rebuild_index),
                    ],
                )
                for holder in held:
                    holder.execute("ROLLBACK")
                    holder.close()
                store.close()
        db = case / "memory.sqlite"
        err = answer["err"]
        if reduced:
            text, cls = reduced
            err = err.replace(
                f"({text}); nothing changed", f"(<exc:{cls}>); nothing changed"
            )
        row = {
            **c,
            "log_clock": log.stamps()[opened_at:],
            "open_clock": log.stamps()[:opened_at],
            "wall_clock": wall.stamps(),
            "monotonic": mono.read,
            "calls": calls,
            "code": answer.get("code"),
            "out": _scrubbed(answer["out"], db),
            "err": _scrubbed(err, db),
            "seq_after": _max_seq(case),
        }
    return row


# ---------------------------------------------------------------------------
# The parser's exits (Python-gated)
# ---------------------------------------------------------------------------

PARSER_ARGVS = (
    ["index"],
    ["index", "--help"],
    ["index", "-h", "rebuild"],
    ["index", "rebuild", "--help"],
    ["index", "rebuild", "--json", "-h"],
    ["index", "rebuild", "--bogus"],
    ["index", "rebuild", "extra"],
    ["index", "rebuild", "--json=1"],
    ["index", "nosuch"],
    ["index", "--json"],
    ["index", "rebuil"],
)


def _parser_rows() -> list[dict[str, Any]]:
    rows = []
    for argv in PARSER_ARGVS:
        calls: list[str] = []

        def never(*, migrate: bool = True) -> Any:
            calls.append("open")
            raise AssertionError("the parser's exit opens no store")

        answer = _run(argv, [patch.object(_common, "cli_context", never)])
        rows.append({"argv": argv, **answer, "calls": calls})
    return rows


def generate() -> dict[str, bytes]:
    rows = [_json_safe(_stand_row(c)) for c in _stand_cases()]
    header = {
        "fixture": "cli_index_cmd",
        "w": 78,
        "cases": len(rows),
        "stated_differences": {
            "D1": "an exception the except clause does not take ends in one line "
            "naming its class, status 1, where the reference prints a traceback",
        },
    }
    return {"cli_index_cmd.jsonl": jsonl([header, *rows])}


def generate_posix() -> dict[str, bytes]:
    bases = load_bases()
    rows = [_store_row(c, bases) for c in _store_cases(bases)]
    header = {
        "fixture": "cli_index_cmd_posix",
        "store_id": STORE_ID,
        "mono0": MONO0,
        "mono_step": MONO_STEP,
        "cases": len(rows),
    }
    return {"cli_index_cmd_posix.jsonl": jsonl([header, *rows])}


def generate_python() -> dict[str, bytes]:
    v = sys.version_info
    running = f"{v.major}.{v.minor}.{v.micro}"
    header: dict[str, Any] = {
        "fixture": "cli_index_cmd_python",
        "python": REPRODUCES,
        "w": 78,
    }
    if running != REPRODUCES:
        # Declined: the rows are 3.13.13's alone.
        header["declined"] = running
        return {"cli_index_cmd_python.jsonl": jsonl([header])}
    rows = _parser_rows()
    header["cases"] = len(rows)
    return {"cli_index_cmd_python.jsonl": jsonl([header, *rows])}


__all__ = ["generate", "generate_posix", "generate_python"]
