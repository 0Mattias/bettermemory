"""Fixture: the index re-spelled at the owner's writing open, and the
digest's method on the writing store (``store_respell.jsonl``).

The native build re-spells a store's index (``native/``,
`store::respell`: `rebuild_index`, `settle_tokenizer` at the owner's
open, `cannot_write`, `_tell_drift` with `drift_named`) and keeps the
digest's method on the writing store (`store::digest_mark`:
`digest_mark` with ``build``, `digest_sync`, `_may_write`); it is held
to this file.

Each case starts from a base of ``store_bases.json`` bound to its file
(``intact``: two memories; ``fts``: eighteen), then a recipe of edits
(`gen_store_open.setup`'s ops): an older tokenizer planted as an
``index_rebuilt`` row the reference's own `log.append_row` signs under
the store's key, with the head moved to it and meta's copy set
(`_planted`), memory rows whose index text an older tokenizer spelled,
or scopes and bodies only an editor of the file writes. Then the
owner's writing open (``Store.open(..., allow_rekey=True)``), once or
more (``times``), every clock fixed (`_fixed.fixed`: the log's stamps
read are recorded in ``log_clock`` for a replay to hand out in order),
optionally with another connection taking the write lock just before
the re-spelling (``hold``: ``respell``), then the case's steps on the
owner's store (``then``): reopens (under `drift_named` when a subject is
given), `rebuild_index` with a reason, SQL on another connection, a
pragma on the owner's connection, `digest_mark`, `digest_sync` and
`_may_write`.

Recorded per open: whether it opened, the re-spelling (`IndexRebuild`
without its seconds), and the warnings `settle_tokenizer` logged; per
step its answer and warnings. A warning is its format string and its
arguments as ``str()`` (the scratch directory as ``<scratch>``), an
exception argument as its class alone (``<exc:Class>``: its text is
SQLite's or the interpreter's wording), and a digest warning's exception
argument the same. Then the store's state after
(`gen_store_open.state`: every table as one hash, ``log`` and the
digest's tables on their own, meta and ``digest_state`` row by row, the
key ring's texts, the modes), the memories' index columns, meta's
tokenizer, the log rows from the first planted one on, and the rebuilt
index as query outcomes: for every ASCII token of the index columns, the
rowids a ``MATCH`` on it finds, as a count and the sha256 of the lines
``token<TAB>rowids``, never the shadow tables' bytes (SQLite's). The
``cannot_write`` rows hold the three reasons in the reference's order
and None, each with the inputs the answer read.

Gates, ``store_open.jsonl``'s and for its reasons. Unicode: the index
text and the tokenizer's fingerprint are the tokenizer's. POSIX only:
modes, a resolved binding, POSIX locks. Not on the Python or SQLite
version: every text compared is the product's own; exception texts are
reduced to their class.
"""

from __future__ import annotations

import hashlib
import json
import logging
import sqlite3
import tempfile
from collections.abc import Iterator
from contextlib import ExitStack, contextmanager
from pathlib import Path
from typing import Any
from unittest.mock import patch

from bettermemory import log as blog
from bettermemory import store_index
from bettermemory.search_lexicon import tokenizer_fingerprint
from bettermemory.store import Store

from ._common import jsonl
from ._fixed import Ticker, fixed
from .gen_log import STORE_ID
from .gen_store_files import load_bases, rebuild
from .gen_store_open import ENGINE, PRAGMAS, _engine, _made, _scrub, setup, state
from .gen_store_open_upkeep import BIND, LOG0, LOG_STEP, WALL0, WALL_STEP

#: The older tokenizer a planted row names.
STALE = "5" * 64
#: What `drift_named` names.
SUBJECT = "the bundle's snapshot"
#: The stamp a planted row carries.
PLANTED_TS = "2001-02-03T04:05:06.000000Z"
#: The parts of `gen_store_open.state` a case records after (with the
#: head file's text): what a re-spelling or the digest writes; meta is in
#: ``tables``, its tokenizer in ``index``.
AFTER = ("tables", "digest_state", "log", "digest_records", "digest_tokens")
#: The memory rows a recipe edits, recorded in full; the rest as a digest.
EDITED = frozenset({1, 2, 3, 5, 9})
#: The warnings this fixture records, by format.
FORMATS = frozenset(
    {
        "store %s: its search index is spelled by tokenizer %s and this build's "
        "is %s; this open does not re-spell it (%s), so a search may miss "
        "memories until the owner's next writing open does (the daemon's start, "
        "any writing command, or `bettermemory index rebuild`)",
        "%s: its search index is spelled by tokenizer %s and this build's is %s; "
        "it is read as it stands, and a store restored from it is re-spelled at "
        "that store's first writing open by its owner",
        "store %s: its search index is spelled by tokenizer %s and this build's "
        "is %s, and re-spelling it failed (%s); a search may miss memories until "
        "a later writing open re-spells it, or `bettermemory index rebuild` does",
        "store %s: the digest could not be brought current (%s)",
    }
)


def _literal(value: Any) -> str:
    if value is None:
        return "NULL"
    if isinstance(value, int):
        return str(value)
    return "'" + str(value).replace("'", "''") + "'"


def _planted(
    bases: dict[str, Any], base: str, payload: dict[str, Any], kind: str
) -> list[dict[str, Any]]:
    """A log row of `kind` with `payload`, as `log.append_row` signs it
    under the base's key after its last row, the head moved to it: the
    ops that lay it into a rebuilt base."""
    with tempfile.TemporaryDirectory() as raw:
        case = Path(raw) / "c"
        rebuild(bases[base], case)
        key = (case / "keys" / f"{STORE_ID}.key").read_bytes()
        conn = sqlite3.connect(case / "memory.sqlite", isolation_level=None)
        try:
            conn.execute("BEGIN IMMEDIATE")
            row = blog.append_row(
                conn, key=key, kind=kind, payload=payload, session=None, ts=PLANTED_TS
            )
            conn.execute("ROLLBACK")
        finally:
            conn.close()
    values = ", ".join(
        _literal(v)
        for v in (
            row.seq,
            row.ts,
            row.session,
            row.kind,
            row.payload,
            row.prev_mac,
            row.mac,
        )
    )
    head = json.dumps({"seq": row.seq, "mac": row.mac, "ts": PLANTED_TS})
    return [
        {
            "sql": "INSERT INTO log(seq, ts, session, kind, payload, prev_mac, mac) "
            f"VALUES ({values});"
        },
        {"write": ".head", "hex": head.encode("utf-8").hex()},
    ]


def _stale(bases: dict[str, Any], base: str) -> list[dict[str, Any]]:
    """The index named as spelled by `STALE`: an ``index_rebuilt`` row and
    meta's copy."""
    payload = {
        "reason": "tokenizer",
        "old_fingerprint": None,
        "new_fingerprint": STALE,
        "memories": 0,
        "respelled": 0,
    }
    return [
        *_planted(bases, base, payload, "index_rebuilt"),
        {
            "sql": f"UPDATE meta SET value = '{STALE}' WHERE key = 'tokenizer_fingerprint';"
        },
    ]


def _memory(rowid: int, assignments: str) -> dict[str, Any]:
    return {"sql": f"UPDATE memories SET {assignments} WHERE rowid = {rowid};"}


#: A build that failed leaves its name in the digest's state, drawn by
#: `secrets.token_hex` (and by the native build from its process): the
#: step that removes it, so the tables after the case are the same each
#: time they are made.
UNNAMED = {"sql": "DELETE FROM digest_state WHERE key = 'build';"}


def cases(bases: dict[str, Any]) -> list[dict[str, Any]]:
    """Each case: name, base, recipe, how many opens (``times``), hold,
    then."""

    def case(name: str, base: str, recipe: list[Any], **kw: Any) -> dict[str, Any]:
        return {"case": name, "base": base, "recipe": [BIND, *recipe], **kw}

    stale_i = [{"planted": "stale"}]
    stale_f = [{"planted": "stale"}]
    old_spelling = [
        _memory(1, "body_fts = 'use docker compose for the staging'"),
        _memory(5, "scopes_fts = 'style'"),
        _memory(9, "body_fts = 'kontoret i zürich'"),
    ]
    scopes = lambda text: _memory(2, f"scopes_json = '{text}'")  # noqa: E731
    return [
        # The base as it is: nothing to re-spell.
        case("current", "intact", []),
        case("respelled", "fts", [*stale_f, *old_spelling]),
        # Every row spelled as this build spells it: none written, the
        # index rebuilt and the row appended all the same.
        case("respelled_none_changed", "intact", stale_i),
        # Only meta's copy names another tokenizer: the log names this
        # build's, so the open leaves it.
        case(
            "meta_only",
            "intact",
            [
                {
                    "sql": f"UPDATE meta SET value = '{STALE}' WHERE key = 'tokenizer_fingerprint';"
                }
            ],
        ),
        # The `store_created` row names another tokenizer.
        case(
            "created_row_names",
            "intact",
            [
                {
                    "sql": "UPDATE log SET payload = json_set(payload, "
                    f"'$.tokenizer_fingerprint', '{STALE}') WHERE seq = 1;"
                }
            ],
        ),
        # Neither the log nor meta names one: re-spelled from none.
        case(
            "none_named",
            "intact",
            [
                {
                    "sql": "UPDATE log SET payload = json_remove(payload, "
                    "'$.tokenizer_fingerprint') WHERE kind = 'store_created'; "
                    "DELETE FROM meta WHERE key = 'tokenizer_fingerprint';"
                }
            ],
        ),
        # meta's copy is empty text, and the log names none.
        case(
            "empty_named",
            "intact",
            [
                {
                    "sql": "UPDATE log SET payload = json_remove(payload, "
                    "'$.tokenizer_fingerprint') WHERE kind = 'store_created'; "
                    "UPDATE meta SET value = '' WHERE key = 'tokenizer_fingerprint';"
                }
            ],
        ),
        # A body stored as bytes is spelled as `str(bytes)`.
        case(
            "blob_body",
            "fts",
            [*stale_f, _memory(3, "body = X'446f636b657227732022636f6d706f736522' ")],
        ),
        case(
            "scopes_object",
            "fts",
            [*stale_f, scopes('{"zeta-one": 1, "alpha": 2, "zeta-one": 3}')],
        ),
        case("scopes_string", "fts", [*stale_f, scopes('"ab-cd"')]),
        case("scopes_empty_list", "fts", [*stale_f, scopes("[]")]),
        case("scopes_empty_text", "fts", [*stale_f, scopes('""')]),
        # What `" ".join` refuses: the re-spelling fails, is rolled back
        # and said once a process; the open goes on.
        case("scopes_number", "fts", [*stale_f, scopes("5")], times=2),
        case("scopes_null_item", "fts", [*stale_f, scopes('["a", null]')]),
        case("scopes_nested_list", "fts", [*stale_f, scopes('[["a"]]')]),
        case("scopes_not_json", "fts", [*stale_f, scopes("nope")]),
        case(
            "scopes_blob", "fts", [*stale_f, _memory(2, "scopes_json = X'5b2262225d'")]
        ),
        # Another connection holds the write lock when the re-spelling
        # begins: busy, rolled back, said, the open goes on.
        case("busy", "intact", stale_i, hold="respell"),
        # A reader's reopen of a store whose re-spelling failed: told once.
        case(
            "reopened",
            "fts",
            [*stale_f, scopes("5")],
            then=[{"reopen": 2}],
        ),
        # A reopen under `drift_named`: the subject and its own text, once.
        case(
            "reopened_named",
            "fts",
            [*stale_f, scopes("5")],
            then=[{"reopen": 2, "subject": SUBJECT}],
        ),
        # Another case under the same subject: the told set is emptied
        # between cases, so it is said again.
        case(
            "reopened_named_again",
            "fts",
            [*stale_f, scopes("nope")],
            then=[{"reopen": 1, "subject": SUBJECT}],
        ),
        # meta's copy is empty text and the re-spelling fails: every
        # warning names the stored tokenizer "none".
        case(
            "empty_named_failed",
            "fts",
            [
                {
                    "sql": "UPDATE log SET payload = json_remove(payload, "
                    "'$.tokenizer_fingerprint') WHERE kind = 'store_created'; "
                    "UPDATE meta SET value = '' WHERE key = 'tokenizer_fingerprint';"
                },
                scopes("5"),
            ],
            then=[{"reopen": 1}, {"reopen": 1, "subject": SUBJECT}],
        ),
        # `bettermemory index rebuild`: re-spelled whatever the log names.
        case(
            "repair",
            "fts",
            old_spelling,
            then=[{"rebuild": "repair"}, {"rebuild": "repair"}],
        ),
        # A store another opener re-spelled while this one waited: the
        # tokenizer read again under the lock is this build's.
        case("tokenizer_settled", "intact", [], then=[{"rebuild": "tokenizer"}]),
        case(
            "repair_fails",
            "fts",
            [],
            then=[
                {"sql": "UPDATE memories SET scopes_json = '5' WHERE rowid = 4;"},
                {"rebuild": "repair"},
            ],
        ),
        # The digest's method.
        case(
            "digest_current",
            "intact",
            [],
            then=[{"mark": True}, {"mark": False}, {"sync": True}, {"may_write": True}],
        ),
        case(
            "digest_dropped",
            "fts",
            [],
            then=[
                {"sql": "DELETE FROM digest_state;"},
                {"mark": False},
                {"mark": True},
                {"mark": False},
            ],
        ),
        case(
            "digest_behind",
            "fts",
            [],
            then=[
                {"sql": "UPDATE digest_state SET value = '10' WHERE key = 'seq';"},
                {"mark": False},
                {"sql": "UPDATE digest_state SET value = '10' WHERE key = 'seq';"},
                {"mark": True},
                {"sync": True},
            ],
        ),
        case(
            "digest_query_only",
            "fts",
            [],
            then=[
                {"sql": "DELETE FROM digest_state;"},
                {"pragma": "query_only = ON"},
                {"may_write": True},
                {"mark": True},
                {"sync": True},
                {"sql": "UPDATE digest_state SET value = '10' WHERE key = 'seq';"},
                {"mark": False},
            ],
        ),
        case(
            "digest_busy",
            "fts",
            [],
            then=[
                {"sql": "UPDATE digest_state SET value = '10' WHERE key = 'seq';"},
                {"pragma": "busy_timeout = 0"},
                {"hold": True},
                {"mark": True},
                {"mark": False},
                {"release": True},
                {"mark": False},
            ],
        ),
        # A record the build cannot read: the warning names the class the
        # record's load raised.
        case(
            "digest_record_unreadable",
            "fts",
            [],
            then=[
                {
                    "sql": "UPDATE memories SET scopes_json = 'nope' WHERE rowid = 2; "
                    "DELETE FROM digest_state;"
                },
                {"mark": True},
                {"sql": "UPDATE memories SET scopes_json = '5' WHERE rowid = 2;"},
                {"mark": True},
                {
                    "sql": "UPDATE memories SET scopes_json = '\"ab-cd\"' WHERE rowid = 2;"
                },
                {"sync": True},
                {"sql": "UPDATE memories SET scopes_json = X'ff' WHERE rowid = 2;"},
                {"mark": True},
                {"mark": False},
                UNNAMED,
            ],
        ),
        # A record column the build reads is not there: sqlite3.Row's
        # IndexError leaves the method.
        case(
            "digest_record_column",
            "fts",
            [],
            then=[
                {
                    "sql": "ALTER TABLE memories DROP COLUMN actor_model; "
                    "DELETE FROM digest_state;"
                },
                {"mark": True},
                {"mark": False},
                UNNAMED,
            ],
        ),
        # A seq past an SQLite INTEGER is no digest: it is built again.
        case(
            "digest_overflow",
            "intact",
            [],
            then=[
                {
                    "sql": "UPDATE digest_state SET value = '9223372036854775808' WHERE key = 'seq';"
                },
                {"mark": True},
                {"mark": False},
            ],
        ),
    ]


class _Said(logging.Handler):
    def __init__(self) -> None:
        super().__init__(logging.DEBUG)
        self.records: list[logging.LogRecord] = []

    def emit(self, record: logging.LogRecord) -> None:
        if record.msg in FORMATS:
            self.records.append(record)


@contextmanager
def _said() -> Iterator[_Said]:
    handler = _Said()
    logger = logging.getLogger("bettermemory")
    logger.addHandler(handler)
    propagate, logger.propagate = logger.propagate, False
    try:
        yield handler
    finally:
        logger.propagate = propagate
        logger.removeHandler(handler)


def _arg(value: Any, root: Path) -> str:
    if isinstance(value, BaseException):
        return f"<exc:{type(value).__name__}>"
    return _scrub(str(value), root)


def _warnings(said: _Said, root: Path) -> list[dict[str, Any]]:
    out = [
        {"msg": r.msg, "args": [_arg(a, root) for a in (r.args or ())]}
        for r in said.records
    ]
    said.records.clear()
    return out


def _rebuild(rebuilt: store_index.IndexRebuild | None) -> dict[str, Any] | None:
    if rebuilt is None:
        return None
    return {
        "reason": rebuilt.reason,
        "old_fingerprint": rebuilt.old_fingerprint,
        "new_fingerprint": rebuilt.new_fingerprint,
        "memories": rebuilt.memories,
        "respelled": rebuilt.respelled,
        "seq": rebuilt.seq,
    }


def _settled(record: list[Any]) -> Any:
    """`settle_tokenizer` as the open calls it, its answer kept."""
    real = store_index.settle_tokenizer

    def settle(store: Store, *, owner: bool) -> Any:
        out = real(store, owner=owner)
        record.append(out)
        return out

    return patch.object(store_index, "settle_tokenizer", settle)


def _held_rebuild(case: Path, holders: list[sqlite3.Connection]) -> Any:
    """`rebuild_index` with another connection holding the write lock
    first."""
    real = store_index.rebuild_index

    def rebuild_index(store: Store, *, reason: str) -> Any:
        holder = sqlite3.connect(case / "memory.sqlite", isolation_level=None)
        holder.execute("BEGIN IMMEDIATE")
        holders.append(holder)
        return real(store, reason=reason)

    return patch.object(store_index, "rebuild_index", rebuild_index)


def _outcome(call: Any) -> dict[str, Any]:
    try:
        return {"answer": call()}
    except Exception as exc:  # noqa: BLE001 - the raise is the record
        return {"raised": type(exc).__name__}


def _step(
    op: dict[str, Any],
    owner: Store,
    case: Path,
    root: Path,
    said: _Said,
    held: list[Any],
) -> dict[str, Any]:
    out: dict[str, Any] = {"op": op}
    if "reopen" in op:
        told = []
        for _ in range(int(op["reopen"])):
            with ExitStack() as stack:
                if op.get("subject") is not None:
                    stack.enter_context(store_index.drift_named(op["subject"]))
                other = owner.reopen()
                other.close()
            told.append(_warnings(said, root))
        out["told"] = told
        return out
    if "rebuild" in op:
        out.update(
            _outcome(
                lambda: _rebuild(store_index.rebuild_index(owner, reason=op["rebuild"]))
            )
        )
    elif "sql" in op:
        conn = sqlite3.connect(case / "memory.sqlite", isolation_level=None)
        try:
            conn.executescript(op["sql"])
        finally:
            conn.close()
    elif "pragma" in op:
        owner.conn.execute(f"PRAGMA {op['pragma']}")
    elif "hold" in op:
        holder = sqlite3.connect(case / "memory.sqlite", isolation_level=None)
        holder.execute("BEGIN IMMEDIATE")
        held.append(holder)
    elif "release" in op:
        for holder in held:
            holder.execute("ROLLBACK")
            holder.close()
        held.clear()
    elif "mark" in op:
        out.update(_outcome(lambda: owner.digest_mark(build=bool(op["mark"]))))
    elif "sync" in op:
        out.update(_outcome(owner.digest_sync))
    elif "may_write" in op:
        from bettermemory.store_digest import _may_write

        out["answer"] = _may_write(owner)
    out["warnings"] = _warnings(said, root)
    return out


def _index(case: Path) -> dict[str, Any]:
    """The memories' index columns, meta's tokenizer, and the index as
    query outcomes."""
    conn = sqlite3.connect(f"file:{case / 'memory.sqlite'}?mode=ro", uri=True)
    try:
        rows = conn.execute(
            "SELECT rowid, body_fts, scopes_fts FROM memories ORDER BY rowid"
        ).fetchall()
        meta = conn.execute(
            "SELECT value FROM meta WHERE key = 'tokenizer_fingerprint'"
        ).fetchone()
        tokens = sorted(
            {
                t
                for _r, body, scopes in rows
                for t in f"{body} {scopes}".split()
                if t.isascii() and t.replace("-", "").replace(".", "").isalnum()
            }
        )
        lines = []
        for token in tokens:
            found = conn.execute(
                "SELECT rowid FROM memories_fts WHERE memories_fts MATCH ? ORDER BY rowid",
                ('"' + token.replace('"', '""') + '"',),
            ).fetchall()
            lines.append(f"{token}\t{','.join(str(r[0]) for r in found)}\n")
        stale = conn.execute(
            "SELECT rowid FROM memories_fts WHERE memories_fts MATCH '\"staging\"' "
            "ORDER BY rowid"
        ).fetchall()
    finally:
        conn.close()
    edited = [list(r) for r in rows if r[0] in EDITED]
    return {
        "memories": {
            "count": len(rows),
            "sha256": hashlib.sha256(
                json.dumps([list(r) for r in rows], ensure_ascii=True).encode("ascii")
            ).hexdigest(),
            "edited": edited,
        },
        "tokenizer": None if meta is None else meta[0],
        "matched": {
            "tokens": len(tokens),
            "sha256": hashlib.sha256("".join(lines).encode("utf-8")).hexdigest(),
            "staging": [r[0] for r in stale],
        },
    }


def _log_from(case: Path, seq: int) -> list[list[Any]]:
    conn = sqlite3.connect(f"file:{case / 'memory.sqlite'}?mode=ro", uri=True)
    try:
        return [
            list(r)
            for r in conn.execute(
                "SELECT seq, ts, session, kind, payload, prev_mac, mac FROM log "
                "WHERE seq > ? ORDER BY seq",
                (seq,),
            )
        ]
    finally:
        conn.close()


def _max_seq(case: Path) -> int:
    conn = sqlite3.connect(f"file:{case / 'memory.sqlite'}?mode=ro", uri=True)
    try:
        return int(conn.execute("SELECT max(seq) FROM log").fetchone()[0])
    finally:
        conn.close()


def _expanded(recipe: list[Any], base: str, bases: dict[str, Any]) -> list[Any]:
    """A recipe with ``planted`` spelled out (`_stale`, the header's
    ``planted`` for the base)."""
    out: list[Any] = []
    for op in recipe:
        out += _stale(bases, base) if "planted" in op else [op]
    return out


def run_case(c: dict[str, Any], bases: dict[str, Any]) -> dict[str, Any]:
    store_index._clear_drift_told()
    with tempfile.TemporaryDirectory() as raw:
        root = Path(raw)
        case = root / "c"
        _made(c["base"], bases, case)
        setup(_expanded(c["recipe"], c["base"], bases), case)
        before = state(case, root)
        first = _max_seq(case)
        log = Ticker(LOG0, LOG_STEP)
        wall = Ticker(WALL0, WALL_STEP)
        opens: list[dict[str, Any]] = []
        steps: list[dict[str, Any]] = []
        holders: list[sqlite3.Connection] = []
        owner: Store | None = None
        with fixed(log=log, wall=wall), _engine(), _said() as said:
            for _ in range(int(c.get("times", 1))):
                settled: list[Any] = []
                with ExitStack() as stack:
                    stack.enter_context(_settled(settled))
                    if c.get("hold") == "respell":
                        stack.enter_context(_held_rebuild(case, holders))
                    try:
                        store = Store.open(
                            case / "memory.sqlite",
                            keys_dir=case / "keys",
                            allow_rekey=True,
                        )
                    except Exception as exc:  # noqa: BLE001 - the refusal is the record
                        opens.append({"opened": False, "class": type(exc).__name__})
                        break
                for holder in holders:
                    holder.execute("ROLLBACK")
                    holder.close()
                holders.clear()
                opens.append(
                    {
                        "opened": True,
                        "rebuilt": _rebuild(settled[0]),
                        "warnings": _warnings(said, root),
                    }
                )
                if owner is not None:
                    owner.close()
                owner = store
            held: list[Any] = []
            try:
                for op in c.get("then", []):
                    assert owner is not None
                    steps.append(_step(op, owner, case, root, said, held))
            finally:
                for holder in held:
                    holder.execute("ROLLBACK")
                    holder.close()
                if owner is not None:
                    owner.close()
        after = state(case, root)
        index = _index(case)
        logged = _log_from(case, first)
    record = {
        **c,
        "before": {k: before.get(k) for k in ("master", "tables")},
        "opens": opens,
        "log_clock": log.stamps(),
        "wall_clock": wall.stamps(),
        "after": {k: after.get(k) for k in AFTER}
        | {"head": next(k["text"] for k in after["keys"] if k["name"] == "<id>.head")},
        "index": index,
        "log": logged,
    }
    if steps:
        record["steps"] = steps
    return record


def _cannot_write_rows(bases: dict[str, Any]) -> list[dict[str, Any]]:
    """`cannot_write` on the owner's store, a reader without the key, a
    read-only open and the owner's held to reading, with the inputs it
    read."""
    rows = []
    with tempfile.TemporaryDirectory() as raw:
        root = Path(raw)
        case = root / "c"
        _made("intact", bases, case)
        setup([BIND], case)
        with _engine():
            owner = Store.open(
                case / "memory.sqlite", keys_dir=case / "keys", allow_rekey=True
            )
            read_only = Store.open(
                case / "memory.sqlite", keys_dir=case / "keys", read_only=True
            )
            (case / "keys" / f"{STORE_ID}.key").rename(case / "keys" / "moved")
            keyless = Store.open(case / "memory.sqlite", keys_dir=case / "keys")
        try:
            for name, store, pragma in (
                ("owner", owner, None),
                ("read_only", read_only, None),
                ("without_key", keyless, None),
                ("query_only", owner, "query_only = ON"),
            ):
                if pragma is not None:
                    store.conn.execute(f"PRAGMA {pragma}")
                rows.append(
                    {
                        "cannot_write": name,
                        "read_only": store._read_only,
                        "has_key": store.has_key,
                        "query_only": store.conn.execute(
                            "PRAGMA query_only"
                        ).fetchone()[0],
                        "answer": store_index.cannot_write(store),
                    }
                )
        finally:
            for store in (owner, read_only, keyless):
                store.close()
    return rows


def generate() -> dict[str, bytes]:
    bases = load_bases()
    header = {
        "fixture": "store_respell",
        "engine_version": ENGINE,
        "store_id": STORE_ID,
        "pragmas": list(PRAGMAS),
        "live": tokenizer_fingerprint(),
        "stale": STALE,
        "formats": sorted(FORMATS),
        "planted": {b: _stale(bases, b) for b in ("intact", "fts")},
    }
    lines: list[Any] = [header]
    lines += [run_case(c, bases) for c in cases(bases)]
    lines += _cannot_write_rows(bases)
    return {"store_respell.jsonl": jsonl(lines)}


__all__ = ["cases", "generate"]
