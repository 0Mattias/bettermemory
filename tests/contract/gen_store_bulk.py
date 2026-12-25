"""Fixture: chunked runs, `batch`, `rename_scope` and `prune_tombstones`
(``store_bulk.jsonl``).

The native build ports `Store._in_chunks`, `Store.batch` and the two
chunked record writers (``native/``, `store::tx`, `store::bulk`) and is
held to this file. Each case starts from the store `Store.create` makes
under ``store_create.json``'s fixed values, opened as the owner, and runs
its steps: setting up records (`put_memory`, and `tombstone` with a given
removal time, every clock fixed: nothing here is compared but the state
they leave), raw SQL, or a call. Each call runs with every clock and mint
fixed (`_fixed.fixed`), the monotonic clock `Store._in_chunks` reads among
them: by default it starts at 100 and steps 1/32 of a second, so a chunk
closes after its fourth item (0.125 >= 0.1, where three items are
0.09375); a case may name its own schedule (``mono``, recorded with the
case), as the ``hold_*`` cases do to put readings at, just under and just
over the hold apart, still, backwards, or past it at once. The step
records, in the order made, every read of the log clock, the wall clock,
the mint and the monotonic clock, every pause between chunks (``sleep``)
and every ``BEGIN IMMEDIATE`` and ``COMMIT`` the store's connection ran
(``begin``, ``commit``: each chunk's boundaries); the stamps each clock
handed out; the returned value or the refusal's class and text; the rows
appended (their count, kinds and a digest, since a run writes many), the
state's digest, the head's text and the FTS5 index.

A pydantic ValidationError's text is recorded as its first line, in a
refusal and in `rename_scope`'s ``failed`` reasons alike: the rest of it
is pydantic's (its documentation URL names the pydantic version).

Gates, the same as ``store_tx.jsonl``'s and for its reasons: Unicode (the
index text is the tokenizer's), pydantic-core (a ValidationError's first
line; the models decide what a payload holds), POSIX only (the state reads
modes and the binding's resolved path). No text recorded is the
interpreter's own: the refusals are the product's (``TombstonedError``,
the apply's ``unknown provenance``), pydantic's first line, or
``Injected`` (the driver's); a UnicodeDecodeError's (a codec's) text is
recorded as None, its class compared. A blob in a stored text column is
read as the reference reads it (``blob_*``); where a blob would go on
into the payload as bytes the call is marked ``not_ported``. The
``lock_*`` cases have a second connection take a lock at the first pause
(``lock``, recorded with the case), so a later chunk's BEGIN or COMMIT
fails busy: sqlite3's OperationalError, its text None.

``store_bulk_prune.jsonl`` (`generate_prune`) holds the episode prune,
`prune_episode_sessions`, run the same way: its setup puts episodes
(``episodes``), and its call reads the wall clock twice where no ``now``
is given (the cutoff, then `prunable_episode_sessions`). Its cases: the
TTL's cut (a newest stamp equal to the cutoff kept), a kept session, the
wall clock, TTLs of 0 and -1 and none past it (no lock taken), three
chunks, a session that gains a recent episode at the pause before its
chunk (``at_pause``: SQL another connection runs there) and is kept, a
lock failing the second chunk's BEGIN (the first committed, no ids
returned), and stamps with UTC offsets compared as TEXT (Linear ENG-404:
a session active an hour ago pruned, one idle past the TTL kept), against
a cutoff in UTC and in +05:00. Same gates as ``store_bulk.jsonl``.

``store_forget.jsonl`` (`generate_forget`) holds `Store.forget`,
`Store.forget_pruned` and a prune of records others link to, run the same
way. Two more setups: ``mutate`` logs and applies the mutations it lists in
one transaction, and ``log`` appends rows to the log table as they are
given (their MACs are not signed: a forget reads what a row holds and
keeps its MAC, whatever it is). A forget's value is recorded as its ids,
the count of rows it replaced, the records it put again without a link and
whether the freed space was cleared. ``missing_ok`` is in the call where it
is asked, and a ``put``, ``batch_put`` or ``put_tombstone`` puts a copy of a
record back after its forget. Same gates as ``store_bulk.jsonl``.

The ``BEGIN IMMEDIATE`` and ``COMMIT`` statements `clear_residue` runs
after a forget or a prune (the digest built again) are not in ``reads``:
they are no chunk's boundary.
"""

from __future__ import annotations

import contextlib
import hashlib
import json
import sqlite3
import tempfile
from collections.abc import Callable, Iterator
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

from bettermemory import store_forget, store_records
from bettermemory.capture import body_hash
from bettermemory.log import canonical_payload
from bettermemory.models import Episode, Memory, TombstonedMemory
from bettermemory.store import Store
from bettermemory.store_forget import FORGET_BATCH

from ._fixed import Ticker, fixed, ulid_mint
from ._sandbox import world
from .gen_log import STORE_ID
from .gen_store_open import ENGINE, PRAGMAS, _engine, _made, state
from .gen_store_rows_written import Read
from .gen_store_tx import LOG0, LOG_STEP, WALL0, WALL_STEP
from .gen_store_write import _last_seq, _refusal, fts_view, log_rows, state_digest, ulid

#: The setup's one log-clock stamp.
SETUP = datetime(2001, 2, 3, 4, 0, 0, 500000, tzinfo=timezone.utc)
#: The monotonic clock of each call: its first reading and its step.
MONO0 = 100.0
MONO_STEP = 1 / 32


class Injected(Exception):
    """The failure a batch raises at a point it names."""


def record(n: int, scopes: list[str]) -> dict[str, Any]:
    return {
        "id": ulid(n),
        "created": "2001-02-03T04:05:06.000000Z",
        "updated": "2001-02-03T04:05:06.000000Z",
        "scopes": scopes,
        "confidence": "high",
        "source": "explicit-statement",
        "body": f"record {n} about sqlite",
    }


def active(*spec: tuple[int, list[str]]) -> dict[str, Any]:
    return {"edit": "active", "records": [record(n, s) for n, s in spec]}


def removed(*spec: tuple[int, list[str], str]) -> dict[str, Any]:
    """Records put, then removed at the given time."""
    return {
        "edit": "removed",
        "records": [[record(n, s), at] for n, s, at in spec],
    }


def sql(statement: str) -> dict[str, Any]:
    return {"edit": "sql", "sql": statement}


def linked(*spec: tuple[int, list[dict[str, Any]]]) -> dict[str, Any]:
    """Records put with links."""
    return {
        "edit": "active",
        "records": [{**record(n, ["global"]), "links": links} for n, links in spec],
    }


def link(target: int, kind: str = "extends", note: str | None = None) -> dict[str, Any]:
    return {"type": kind, "target_id": ulid(target), "note": note}


def mutate(*items: tuple[str, dict[str, Any]]) -> dict[str, Any]:
    return {"edit": "mutate", "items": [list(item) for item in items]}


def logged(*rows: tuple[str, Any]) -> dict[str, Any]:
    """Log rows appended unsigned, each ``(kind, payload)``."""
    return {
        "edit": "log",
        "rows": [
            [kind, payload if isinstance(payload, str) else canonical_payload(payload)]
            for kind, payload in rows
        ],
    }


def forget(*ns: int, s: str | None = "s1") -> dict[str, Any]:
    return {"call": "forget", "ids": [ulid(n) for n in ns], "session": s}


def forget_missing_ok(*ids: int | str, s: str | None = "s1") -> dict[str, Any]:
    """`Store.forget(..., missing_ok=True)`, a text asked as it stands."""
    asked = [i if isinstance(i, str) else ulid(i) for i in ids]
    return {"call": "forget", "ids": asked, "session": s, "missing_ok": True}


def put_back(n: int, how: str = "put", s: str | None = "s1") -> dict[str, Any]:
    """Record n put again from a copy: ``put``, ``put_tombstone``, or
    ``batch_put``, the put a chunked writer makes."""
    return {"call": how, "record": record(n, ["global"]), "session": s}


def forget_pruned(s: str | None = "s1") -> dict[str, Any]:
    return {"call": "forget_pruned", "session": s}


def both_ways(n: int) -> dict[str, Any]:
    """Record n active and removed at once: its put raises TombstonedError
    (a KeyError, which no chunked writer catches)."""
    i = ulid(n)
    return sql(
        "INSERT INTO tombstones(id, created, updated, confidence, source, body, "
        "scopes_json, removed, removed_reason, provenance) "
        f"SELECT id, created, updated, confidence, source, body, scopes_json, "
        f"'2001-01-01T00:00:00.000000Z', 'twice', provenance "
        f"FROM memories WHERE id = '{i}'"
    )


def rename(
    old: str,
    new: str,
    tomb: bool = True,
    s: str | None = "s1",
    native: str = "same",
) -> dict[str, Any]:
    """`native` is ``same`` or ``not_ported`` (the native build refuses the
    call as not ported, with nothing written)."""
    return {
        "call": "rename",
        "old": old,
        "new": new,
        "tomb": tomb,
        "session": s,
        "native": native,
    }


def prune(older_s: int, now: str | None = None, s: str | None = "s1") -> dict:
    return {"call": "prune", "older_s": older_s, "now": now, "session": s}


def episode(n: int, sid: str, created: str) -> dict[str, Any]:
    return {
        "id": ulid(n, "01E"),
        "session_id": sid,
        "created": created,
        "body": f"episode {n} of {sid}",
    }


def episodes(*spec: tuple[int, str, str]) -> dict[str, Any]:
    """Episodes put, each ``(n, session, created)``."""
    return {"edit": "episodes", "records": [episode(*e) for e in spec]}


def eprune(
    ttl: int,
    now: str | None = None,
    keep: str | None = None,
    s: str | None = "s1",
) -> dict[str, Any]:
    return {
        "call": "prune_episodes",
        "ttl": ttl,
        "now": now,
        "keep": keep,
        "session": s,
    }


def batch(*items: dict[str, Any]) -> dict[str, Any]:
    return {"call": "batch", "items": list(items), "session": "s1"}


def bput(n: int, scopes: list[str] | None = None) -> dict[str, Any]:
    return {"put": record(n, scopes or ["global"])}


def nested(*items: dict[str, Any], catch: bool = True) -> dict[str, Any]:
    return {"batch": list(items), "catch": catch}


FAIL: dict[str, Any] = {"fail": True}

A = "project:a"
B = "project:b"
OLD = "2001-01-10T00:00:00.000000Z"


def blob(table: str, column: str, hexed: str, n: int = 1) -> dict[str, Any]:
    """Record n's stored `column` set to the blob ``X'hexed'``."""
    return sql(f"UPDATE {table} SET {column} = X'{hexed}' WHERE id = '{ulid(n)}'")


def mono_at(schedule: dict[str, Any], k: int) -> float:
    """The k-th monotonic reading of a call: ``head`` in turn, then
    ``cycle`` round and round, or else ``step`` on from the head's last."""
    head = schedule["head"]
    if k < len(head):
        return float(head[k])
    if "cycle" in schedule:
        cycle = schedule["cycle"]
        return float(cycle[(k - len(head)) % len(cycle)])
    return float(head[-1] + schedule["step"] * (k - len(head) + 1))


#: The default schedule: 100, then 1/32 of a second a reading.
MONO = {"head": [MONO0], "step": MONO_STEP}


def many(k: int, start: int = 1) -> dict[str, Any]:
    return active(*[(n, ["global", A]) for n in range(start, start + k)])


def cases() -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    # Runs shorter than a chunk, exactly one, one over, several, empty.
    for k in (0, 3, 4, 5, 12):
        out.append({"name": f"rename_{k}", "steps": [many(k), rename(A, B)]})
    out += [
        {
            "name": "rename_removed_too",
            "steps": [
                many(3),
                removed(
                    (20, [A], OLD),
                    (21, ["global", A, B], "2001-01-11T00:00:00.000000Z"),
                    (22, [B], OLD),
                ),
                rename(A, B),
                rename(B, A, tomb=False, s=None),
            ],
        },
        {
            # To a scope the records already hold: the list deduplicated.
            "name": "rename_onto_existing",
            "steps": [
                active((1, [A, B]), (2, [B, "global", A]), (3, [A])),
                rename(A, B),
            ],
        },
        {
            "name": "rename_same_and_none",
            "steps": [many(2), rename(A, A), rename("project:none", B)],
        },
        {
            # A scope that is a prefix of another is not the other.
            "name": "rename_prefix",
            "steps": [
                active(
                    (1, ["project:ab"]), (2, [A, "project:ab"]), (3, ["project:a-b"])
                ),
                rename(A, "project:c"),
                rename("project:a", "project:ab"),
            ],
        },
        {
            # A scope the model refuses: each active put fails into
            # `failed`; with tombstones the first removed one raises.
            "name": "invalid_scope",
            "steps": [
                many(5),
                removed((30, [A], OLD)),
                rename(A, "", tomb=False),
                rename(A, "bad scope", tomb=False),
                rename(A, "Project:A"),
            ],
        },
        {
            # An item that raises in the first, a middle and the last chunk
            # of three: the chunks before it stay committed.
            "name": "raise_first_chunk",
            "steps": [many(12), both_ways(2), rename(A, B)],
        },
        {
            "name": "raise_middle_chunk",
            "steps": [many(12), both_ways(6), rename(A, B), rename(A, B)],
        },
        {
            "name": "raise_last_chunk",
            "steps": [many(12), both_ways(12), rename(A, B)],
        },
        {
            "name": "prune",
            "steps": [
                removed(
                    *[
                        (n, ["global"], f"2001-01-{n:02d}T00:00:00.000000Z")
                        for n in range(1, 11)
                    ]
                ),
                prune(86400 * 400, now="2001-01-20T00:00:00+00:00"),
                prune(86400 * 15, now="2001-01-20T00:00:00+00:00"),
                prune(86400, now="2001-01-08T12:00:00+05:00"),
                prune(0),
                prune(0),
            ],
        },
        {
            # Everything: one batch, so one chunk (`store_forget.FORGET_BATCH`).
            "name": "prune_all",
            "steps": [
                removed(
                    *[
                        (n, ["global"], f"2001-01-{n:02d}T00:00:00.000000Z")
                        for n in range(1, 11)
                    ]
                ),
                prune(0, now="2002-01-01T00:00:00+00:00"),
            ],
        },
        {
            "name": "prune_ties",
            "steps": [
                removed(
                    (5, ["global"], OLD),
                    (3, ["global"], OLD),
                    (4, ["global"], "2001-01-09T00:00:00.000000Z"),
                ),
                prune(1, s=None),
            ],
        },
        {
            "name": "batch",
            "steps": [
                batch(bput(1)),
                batch(bput(2), bput(3, [A]), bput(2, [B])),
                batch(bput(4), nested(bput(5), nested(bput(6))), bput(7)),
                batch(bput(8), nested(bput(9), FAIL), bput(10)),
                batch(bput(11), FAIL),
                batch(),
                removed((40, ["global"], OLD)),
                batch(bput(12), nested(bput(40))),
                batch(bput(13), bput(40)),
            ],
        },
    ]
    # A blob in a stored text column: `str(bytes)` is the label (`b'a'`,
    # which the apply refuses as unknown: caught into `failed` for an
    # active record, raised for a removed one), a filename goes on into the
    # payload as bytes (not ported natively: its values carry no bytes),
    # `json.loads(bytes)` reads the links. Each with bytes no codec reads.
    one = active((1, ["global", A]), (2, ["global", A]))
    dead = removed((1, ["global", A], OLD))
    # A label's bytes no codec reads (X'ff') are spelled b'\\xff', whose
    # reason here holds four backslashes in a row: what the host-fact check
    # takes for a UNC path. The native tests hold that one
    # (`store_bulk_robustness.rs`); here a quote, which `repr` escapes.
    for hexed, tag in (("61", ""), ("27", "_quote")):
        out += [
            {
                "name": f"blob_memory_provenance{tag}",
                "steps": [one, blob("memories", "provenance", hexed), rename(A, B)],
            },
            {
                "name": f"blob_tombstone_provenance{tag}",
                "steps": [dead, blob("tombstones", "provenance", hexed), rename(A, B)],
            },
        ]
    for hexed, tag in (("61", ""), ("ff", "_undecodable")):
        out += [
            {
                "name": f"blob_memory_filename{tag}",
                "steps": [
                    active((1, ["global", A])),
                    blob("memories", "filename", hexed),
                    rename(A, B, native="not_ported"),
                ],
            },
            {
                "name": f"blob_tombstone_filename{tag}",
                "steps": [
                    dead,
                    blob("tombstones", "filename", hexed),
                    rename(A, B, native="not_ported"),
                ],
            },
        ]
    for hexed, tag in (
        ("5b5d", ""),
        ("ff", "_undecodable"),
        ("fffe5b005d00", "_utf16"),
        ("5b2278225d", "_listed"),
    ):
        out.append(
            {
                "name": f"blob_tombstone_links{tag}",
                "steps": [dead, blob("tombstones", "links_json", hexed), rename(A, B)],
            }
        )
    # The chunk-hold check (`>=`) at its edge, each schedule over five
    # items: readings exactly the hold apart, just under, just over, a
    # clock that does not advance, one that goes backwards, and one past
    # the hold at the first item's reading.
    for name, schedule in (
        ("exact", {"head": [], "cycle": [0.0, 0.1]}),
        ("under", {"head": [], "cycle": [0.0, 0.09999999999999999]}),
        ("over", {"head": [], "cycle": [0.0, 0.10000000000000002]}),
        ("still", {"head": [], "cycle": [0.0]}),
        ("backwards", {"head": [0.0], "step": -MONO_STEP}),
        ("jump", {"head": [0.0, 5.0], "step": MONO_STEP}),
    ):
        out.append(
            {"name": f"hold_{name}", "mono": schedule, "steps": [many(5), rename(A, B)]}
        )
    # Each chunk settles its own returned marks: a stored link the record's
    # own list lacks is dropped by its put, which names the target (back in
    # force, so marked), here once in chunk 1 and once in chunk 2.
    out.append(
        {
            "name": "returned_per_chunk",
            "steps": [
                many(8),
                active((50, ["global"]), (51, ["global"])),
                sql(
                    "INSERT INTO memory_links(source_id, type, target_id, note) "
                    f"VALUES ('{ulid(1)}', 'supersedes', '{ulid(50)}', NULL), "
                    f"('{ulid(6)}', 'supersedes', '{ulid(51)}', NULL)"
                ),
                rename(A, B),
            ],
        }
    )
    # Another connection takes a lock at the first pause, after chunk 1
    # committed, and keeps it to the call's end; the store waits for no
    # lock (busy_timeout 0). ``write``: it holds the write lock, so chunk
    # 2's BEGIN fails. ``read``: in the rollback journal it holds a read
    # lock, so chunk 2 writes and its COMMIT fails. The store is compared
    # by its state (every table, the schema, the files present, the head),
    # not its bytes: the header names the SQLite library that last wrote
    # it (offset 96), freed cells keep what they held, and a WAL's salts
    # are random.
    wait_none = sql("PRAGMA busy_timeout = 0")
    rollback_journal = sql("PRAGMA journal_mode = DELETE")
    out += [
        {
            "name": "lock_begin",
            "lock": "write",
            "steps": [many(12), wait_none, rename(A, B), rename(A, B)],
        },
        {
            "name": "lock_commit",
            "lock": "read",
            "steps": [
                many(12),
                rollback_journal,
                wait_none,
                rename(A, B),
                rename(A, B),
            ],
        },
        {
            "name": "lock_prune",
            "lock": "write",
            "steps": [
                removed(
                    *[
                        (n, ["global"], f"2001-01-{n:02d}T00:00:00.000000Z")
                        for n in range(1, 11)
                    ]
                ),
                wait_none,
                prune(0, now="2002-01-01T00:00:00+00:00"),
                prune(0, now="2002-01-01T00:00:00+00:00"),
            ],
        },
    ]
    return out


# ---------------------------------------------------------------------------


def _digest(value: Any) -> str:
    text = json.dumps(value, sort_keys=True, ensure_ascii=True, separators=(",", ":"))
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


#: A log row appended as given, after the last one.
LOG_ROW = (
    "INSERT INTO log(seq, ts, session, kind, payload, prev_mac, mac) "
    "SELECT seq + 1, '2001-02-03T04:05:06.000000Z', 'raw', ?, ?, mac, "
    "printf('%064d', seq + 1) FROM log ORDER BY seq DESC LIMIT 1"
)


def _setup(step: dict[str, Any], store: Store) -> None:
    log = Ticker(SETUP, timedelta(0))
    wall = Ticker(SETUP, timedelta(0))
    with fixed(log=log, wall=wall):
        if step["edit"] == "active":
            for r in step["records"]:
                store.put_memory(Memory.model_validate(r), session="setup")
        elif step["edit"] == "removed":
            for r, at in step["records"]:
                store.put_memory(Memory.model_validate(r), session="setup")
                store.tombstone(
                    r["id"], "old", session="setup", now=datetime.fromisoformat(at)
                )
        elif step["edit"] == "episodes":
            for e in step["records"]:
                store.put_episode(Episode.model_validate(e), session="setup")
        elif step["edit"] == "mutate":
            with store._transaction() as tx:
                for kind, payload in step["items"]:
                    store._mutate(tx, kind, payload, session="setup")
        elif step["edit"] == "log":
            for kind, payload in step["rows"]:
                store.conn.execute(LOG_ROW, (kind, payload))
            store.conn.commit()
        elif step["edit"] == "sql":
            store.conn.execute(step["sql"])
            store.conn.commit()
        else:
            raise AssertionError(step["edit"])


def _batch_items(store: Store, items: list[dict[str, Any]], session: Any) -> None:
    for item in items:
        if "put" in item:
            store.put_memory(Memory.model_validate(item["put"]), session=session)
        elif "fail" in item:
            raise Injected("here")
        else:
            try:
                with store.batch():
                    _batch_items(store, item["batch"], session)
            except Exception:
                if not item["catch"]:
                    raise


def _call(store: Store, call: dict[str, Any]) -> Any:
    what = call["call"]
    session = call["session"]
    if what == "rename":
        return store.rename_scope(
            call["old"], call["new"], include_tombstones=call["tomb"], session=session
        )
    if what == "prune":
        now = call["now"]
        return store.prune_tombstones(
            timedelta(seconds=call["older_s"]),
            now=None if now is None else datetime.fromisoformat(now),
            session=session,
        )
    if what == "forget":
        done = store.forget(
            call["ids"], session=session, missing_ok=call.get("missing_ok", False)
        )
        return {
            "ids": list(done.ids),
            "rows": done.rows,
            "unlinked": list(done.unlinked),
            "cleared": done.cleared,
        }
    if what in ("put", "batch_put"):
        store.put_memory(Memory.model_validate(call["record"]), session=session)
        return None
    if what == "put_tombstone":
        dead = {**call["record"], "removed": OLD, "removed_reason": "old"}
        store.put_tombstone(TombstonedMemory.model_validate(dead), session=session)
        return None
    if what == "forget_pruned":
        return store.forget_pruned(session=session)
    if what == "batch":
        with store.batch():
            _batch_items(store, call["items"], session)
        return None
    if what == "prune_episodes":
        now = call["now"]
        return store.prune_episode_sessions(
            ttl_days=call["ttl"],
            keep_session_id=call["keep"],
            now=None if now is None else datetime.fromisoformat(now),
            session=session,
        )
    raise AssertionError(what)


def _value(got: Any) -> Any:
    """`rename_scope`'s dict with each failed reason cut to its first line."""
    if isinstance(got, dict) and "failed" in got:
        got = {
            **got,
            "failed": [
                {**f, "reason": f["reason"].splitlines()[0]} for f in got["failed"]
            ],
        }
    return got


def _take(file: Path, lock: str) -> sqlite3.Connection:
    """A second connection holding the write lock (``write``) or a read
    lock (``read``)."""
    other = sqlite3.connect(file, isolation_level=None)
    if lock == "write":
        other.execute("BEGIN IMMEDIATE")
    else:
        other.execute("BEGIN")
        other.execute("SELECT count(*) FROM log").fetchall()
    return other


def _bulk_refusal(exc: BaseException) -> dict[str, Any]:
    """`_refusal`, with a codec's wording left out: a UnicodeDecodeError's
    text is the interpreter's; its class is compared."""
    if isinstance(exc, UnicodeDecodeError):
        return {"class": type(exc).__name__, "text": None}
    return _refusal(exc)


@contextlib.contextmanager
def _residue_untraced(store: Store, trace: Callable[[str], None]) -> Iterator[None]:
    """`clear_residue` without the statement trace (the module docstring)."""
    real = store_forget.clear_residue

    def untraced(self: Store) -> bool:
        store.conn.set_trace_callback(None)
        try:
            return real(self)
        finally:
            store.conn.set_trace_callback(trace)

    named: Any = (store_forget, store_records)
    for module in named:
        module.clear_residue = untraced
    try:
        yield
    finally:
        for module in named:
            module.clear_residue = real


def run_case(case_def: dict[str, Any]) -> dict[str, Any]:
    steps_out: list[dict[str, Any]] = []
    with tempfile.TemporaryDirectory() as raw:
        root = Path(raw)
        case = root / "c"
        _made("created", {}, case)
        file = case / "memory.sqlite"
        with _engine():
            store = Store.open(file, keys_dir=case / "keys", allow_rekey=True)
        lock = case_def.get("lock")
        at_pause = case_def.get("at_pause")
        first_call = next(i for i, s in enumerate(case_def["steps"]) if "call" in s)
        try:
            opened = state(case, root)
            for i, step in enumerate(case_def["steps"]):
                if "edit" in step:
                    _setup(step, store)
                    steps_out.append({"edit": step})
                    continue
                reads: list[str] = []
                log = Read(LOG0 + timedelta(minutes=i), LOG_STEP, "log", reads)
                wall = Read(WALL0 + timedelta(hours=i), WALL_STEP, "wall", reads)
                mono: list[str] = []
                minted: list[str] = []
                inner = ulid_mint(1000 * i)

                def mint(
                    inner: Any = inner, minted: list[str] = minted, reads: Any = reads
                ) -> str:
                    reads.append("mint")
                    minted.append(inner())
                    return minted[-1]

                schedule = case_def.get("mono", MONO)

                def monotonic(
                    mono: list[str] = mono, reads: Any = reads, schedule: Any = schedule
                ) -> float:
                    reads.append("mono")
                    value = mono_at(schedule, len(mono))
                    mono.append(repr(value))
                    return value

                held: list[sqlite3.Connection] = []

                ran: list[str] = []

                def sleep(
                    seconds: float, reads: Any = reads, held: Any = held, ran: Any = ran
                ) -> None:
                    reads.append(f"sleep {seconds!r}")
                    if lock is not None and not held and i == first_call:
                        held.append(_take(file, lock))
                    if at_pause is not None and not ran and i == first_call:
                        other = sqlite3.connect(file, isolation_level=None)
                        try:
                            other.execute(at_pause)
                        finally:
                            other.close()
                        ran.append(at_pause)

                def trace(statement: str, reads: Any = reads) -> None:
                    if statement == "BEGIN IMMEDIATE":
                        reads.append("begin")
                    elif statement == "COMMIT":
                        reads.append("commit")

                before = _last_seq(file)
                store.conn.set_trace_callback(trace)
                with (
                    fixed(
                        log=log, wall=wall, mint=mint, monotonic=monotonic, sleep=sleep
                    ),
                    _residue_untraced(store, trace),
                ):
                    try:
                        outcome: dict[str, Any] = {
                            "written": True,
                            "returned": _value(_call(store, step)),
                        }
                    except Exception as exc:  # noqa: BLE001 - the refusal is the record
                        outcome = {"written": False, "refusal": _bulk_refusal(exc)}
                store.conn.set_trace_callback(None)
                for other in held:
                    other.rollback()
                    other.close()
                rows = log_rows(file, before)
                steps_out.append(
                    {
                        "step": i,
                        "call": step,
                        "log_clock": log.stamps(),
                        "wall_clock": wall.stamps(),
                        "minted": minted,
                        "monotonic": mono,
                        "reads": reads,
                        "outcome": outcome,
                        "rows": {
                            "count": len(rows),
                            "kinds": [r[3] for r in rows],
                            "sha256": _digest(rows),
                        },
                        "state": state_digest(state(case, root)),
                        "fts": fts_view(file),
                    }
                )
            folded = store.refold()
            refold = {
                "status": folded["status"],
                "problems": sorted(
                    [p["seq"], p["kind"], p["detail"]] for p in folded["problems"]
                ),
            }
        finally:
            store.close()
    out = {
        "case": case_def["name"],
        "mono": case_def.get("mono", MONO),
        "lock": case_def.get("lock"),
        "opened": opened,
        "refold": refold,
        "steps": steps_out,
    }
    if "at_pause" in case_def:
        out["at_pause"] = case_def["at_pause"]
    return out


def prune_cases() -> list[dict[str, Any]]:
    """The episode prune's cases (module docstring)."""
    utc = "2001-03-10T00:00:00+00:00"
    old = [
        (1, "sA", "2001-01-01T00:00:00+00:00"),
        (2, "sA", "2001-01-02T00:00:00+00:00"),
    ]
    cut = [
        *old,
        (3, "sB", "2001-01-05T00:00:00+00:00"),
        (4, "sC", "2001-03-01T00:00:00+00:00"),
        # Equal to the cutoff's text: not before it.
        (5, "sD", "2001-02-08T00:00:00+00:00"),
    ]
    many = [(n, f"s{n:02d}", f"2001-01-{n:02d}T00:00:00+00:00") for n in range(1, 10)]
    wait_none = sql("PRAGMA busy_timeout = 0")
    return [
        {
            "name": "episodes_ttl",
            "steps": [episodes(*cut), eprune(30, utc), eprune(30, utc)],
        },
        {
            "name": "episodes_keep",
            "steps": [episodes(*cut), eprune(30, utc, keep="sB", s=None)],
        },
        {"name": "episodes_wall_clock", "steps": [episodes(*cut), eprune(30)]},
        {
            "name": "episodes_no_ttl",
            "steps": [
                episodes(*cut),
                eprune(0),
                eprune(-1),
                eprune(30, "2001-01-03T00:00:00+00:00"),
            ],
        },
        {"name": "episodes_chunks", "steps": [episodes(*many), eprune(1, utc)]},
        {
            # s06 is in the second chunk; at the pause before it, another
            # connection makes one of its episodes recent.
            "name": "episodes_gained",
            "at_pause": "UPDATE episodes SET created = '2001-03-09T00:00:00+00:00' "
            f"WHERE id = '{ulid(6, '01E')}'",
            "steps": [episodes(*many), eprune(1, utc)],
        },
        {
            "name": "episodes_lock",
            "lock": "write",
            "steps": [episodes(*many), wait_none, eprune(1, utc), eprune(1, utc)],
        },
        {
            # ENG-404: by instant, sM1 was active an hour after the cutoff
            # and sM2 an hour before it; as TEXT the other way round.
            "name": "episodes_offsets",
            "steps": [
                episodes(
                    (1, "sM1", "2001-02-07T23:00:00-02:00"),
                    (2, "sM2", "2001-02-08T01:00:00+02:00"),
                    (3, "sU", "2001-02-07T23:00:00+00:00"),
                ),
                eprune(30, utc),
            ],
        },
        {
            "name": "episodes_offset_cutoff",
            "steps": [
                episodes(
                    (1, "sU1", "2001-02-08T01:00:00+00:00"),
                    (2, "sU2", "2001-02-07T23:00:00+00:00"),
                ),
                eprune(30, "2001-03-10T05:00:00+05:00"),
            ],
        },
    ]


def forget_cases() -> list[dict[str, Any]]:
    """`Store.forget`'s cases (module docstring)."""
    said = "record 1 about sqlite"
    return [
        {
            # An active record; then nothing to forget; then none asked.
            "name": "forget_active",
            "steps": [many(3), forget(1), forget(1), forget()],
        },
        {
            "name": "forget_removed",
            "steps": [removed((1, ["global"], OLD), (2, [A], OLD)), forget(1, s=None)],
        },
        {
            # An id asked twice is forgotten once.
            "name": "forget_several",
            "steps": [many(4), removed((9, ["global"], OLD)), forget(3, 9, 3, 1)],
        },
        {
            # One the store holds nothing of: none is forgotten.
            "name": "forget_all_or_none",
            "steps": [many(2), forget(1, 77), forget(1)],
        },
        {
            # Every other version keeps its body and loses its links to the
            # record: one put twice, one removed, one that links twice.
            "name": "forget_linked",
            "steps": [
                many(1),
                linked(
                    (2, [link(1, note="as record 1 says")]),
                    (3, [link(1, "contradicts"), link(2, note="kept")]),
                    (4, [link(1), link(1, "depends_on", "twice")]),
                    (5, [link(2)]),
                ),
                linked((2, [link(1, note="as record 1 said")])),
                removed_linked(6, [link(1, note="gone"), link(5)]),
                forget(1),
            ],
        },
        {
            # The superseded record is back in force, and marked returned.
            "name": "forget_superseding",
            "steps": [many(1), linked((2, [link(1, "supersedes")])), forget(2)],
        },
        {
            "name": "forget_both_ends",
            "steps": [many(1), linked((2, [link(1)]), (3, [link(2)])), forget(1, 2)],
        },
        {
            # A record the log does not account for is left as it stands.
            "name": "forget_linked_outside_the_log",
            "steps": [
                many(1),
                linked((2, [link(1, note="kept")])),
                sql(f"UPDATE memories SET log_mac = '' WHERE id = '{ulid(2)}'"),
                forget(1),
            ],
        },
        {
            # Every row about the record in the other tables. The second
            # path first brought in another record, so its import is
            # deleted on the log; the first path's is not named again.
            "name": "forget_other_tables",
            "steps": [
                many(3),
                mutate(*about_one()),
                forget(1),
            ],
        },
        {
            "name": "forget_events",
            "steps": [
                many(2),
                logged(
                    ("show", {"id": ulid(1), "found": True}),
                    ("show", {"id": ulid(2), "found": True}),
                    (
                        "prompt_recall",
                        {
                            "top_hits": [
                                {"id": ulid(1), "score": 0.5, "snippet": said},
                                {"id": ulid(2), "score": 0.25, "snippet": "x"},
                            ],
                            "query": {"sha256": "ab", "preview": "sq", "length": 6},
                        },
                    ),
                    ("use", {"applied": [ulid(1)], "claim_excerpts": {ulid(1): said}}),
                    ("search", {"returned": [ulid(1)], "count": 1}),
                    ("search", {"returned": [ulid(2)], "count": 1}),
                    ("search_miss", {"probe_query": f"what is {ulid(1)}", "count": 0}),
                    (
                        "capture_undo",
                        {
                            "batch": "b",
                            "removed": [ulid(1), ulid(2)],
                            "bodies": [body_hash(said), "kept"],
                        },
                    ),
                    ("capture_member", {"batch": "b", "memory_id": ulid(1)}),
                    ("import_homed", {"record": ulid(1), "project": "p"}),
                    ("migrate_v8", {"source": f"/v8/{ulid(1)}.md"}),
                    ("search", f"[{json.dumps(ulid(1))}]"),
                    ("search", f"{ulid(1)} is no JSON"),
                ),
                forget(1),
            ],
        },
        {
            # Rows that repeat what record 1 said and name no record. Every
            # record says "about" and "sqlite", and "record" but for 5.
            "name": "forget_told",
            "steps": [
                many(3),
                removed((5, ["old-team", "global"], OLD)),
                logged(*told_rows()),
                forget(5),
                forget(1),
            ],
        },
        {
            # What a prune left on the log before pruning erased anything.
            "name": "forget_pruned",
            "steps": [
                removed((1, ["global"], OLD), (2, ["global"], OLD)),
                many(2, start=5),
                mutate(
                    ("tombstone_delete", {"id": ulid(2)}),
                    ("tombstone_delete", {"id": ulid(1)}),
                ),
                forget_pruned(),
                forget_pruned(),
            ],
        },
        {
            "name": "forget_pruned_by_id",
            "steps": [
                removed((1, ["global"], OLD)),
                mutate(("tombstone_delete", {"id": ulid(1)})),
                forget(1),
                forget_pruned(),
            ],
        },
        {
            # One past a batch: two `erased` rows in one transaction.
            "name": "forget_batches",
            "steps": [
                many(FORGET_BATCH + 2),
                forget(*range(1, FORGET_BATCH + 2)),
            ],
        },
        {
            "name": "prune_linked",
            "steps": [
                removed((1, ["global"], OLD)),
                linked((2, [link(1, note="as record 1 says")])),
                prune(0, now="2002-01-01T00:00:00+00:00"),
            ],
        },
        {
            "name": "forget_rollback_journal",
            "steps": [many(2), sql("PRAGMA journal_mode = DELETE"), forget(1)],
        },
        {
            # A copy of a forgotten record is refused however it is put, and
            # one of a record nobody forgot is taken.
            "name": "forget_then_put_back",
            "steps": [
                many(2),
                forget(1),
                put_back(1),
                put_back(1, "batch_put"),
                put_back(1, "put_tombstone"),
                put_back(3),
                put_back(4, "put_tombstone"),
            ],
        },
        {
            # An id never held, which another record links to and an event
            # names; the record is refused when it arrives. The same forget
            # again writes nothing.
            "name": "forget_never_held",
            "steps": [
                linked((2, [link(1, note="as record 1 says")])),
                logged(("search_miss", {"ids": [ulid(1)], "probe_query": said})),
                forget_missing_ok(1),
                put_back(1),
                forget_missing_ok(1),
            ],
        },
        {
            # Never held, held, removed, pruned and forgotten before.
            "name": "forget_missing_ok_mixed",
            "steps": [
                many(3),
                removed((4, ["global"], OLD), (5, ["global"], OLD)),
                mutate(("tombstone_delete", {"id": ulid(5)})),
                forget(3),
                forget_missing_ok(77, 1, 4, 5, 3, 1),
            ],
        },
        {
            # A text that is no id: nothing is written, and none asked.
            "name": "forget_missing_ok_no_id",
            "steps": [
                many(1),
                forget_missing_ok(1, "x"),
                forget_missing_ok(ulid(1).lower()),
                forget_missing_ok(),
            ],
        },
        {
            # What sync signed of record 1 goes with it, the salt and the
            # commitment on the log included, and record 2's stays.
            "name": "forget_signed_versions",
            "steps": [
                many(2),
                mutate(signed_version(1, 11), signed_version(2, 11)),
                mutate(signed_version(1, 12, 11), signed_version(2, 12, 11)),
                forget(1),
                put_back(1),
            ],
        },
        {
            # Record 1 was forgotten on another device: it is refused by
            # the signed row alone, which a forget here leaves as it is.
            "name": "forget_signed_elsewhere",
            "steps": [
                many(1, start=2),
                mutate(signed_forget(1)),
                put_back(1),
                forget_missing_ok(1),
                put_back(1),
            ],
        },
    ]


def told_rows() -> list[tuple[str, dict[str, Any]]]:
    """Events that name no record: a prompt's start that shares two words
    with record 1, one, its last word cut, or all it has; a query still in
    full; a refused write, a rename and a rule's change."""

    def start(text: str) -> dict[str, Any]:
        return {"hash": "ab", "len": 99, "preview": text[:32]}

    return [
        ("turn_audited", {"probe_query": start("is the sqlite record 1 right")}),
        ("recall_held", {"probe_query": start("sqlite now or postgres later")}),
        ("recall_held", {"probe_query": start("what do we say in it about sqlite 3")}),
        ("recall_held", {"probe_query": start("sqlite")}),
        ("recall_held", {"probe_query": None, "cause": "no_signal"}),
        ("search", {"returned": [], "query": start("SQLite: record one")}),
        ("search", {"returned": [], "query": "the record about sqlite"}),
        (
            "write",
            {
                "status": "user_claim_warning",
                "claim_phrases": ["record 1 about"],
                "review_answers": {"said": "say record 1", "standing": 0.9},
                "scopes": ["old-team", "global"],
            },
        ),
        ("rename_scope", {"old": "old-team", "new": "global", "active_count": 0}),
        (
            "standing_guard",
            {
                "door": "memory_write",
                "said": "record 1 about it",
                "standing": [ulid(2)],
            },
        ),
        (
            "standing_guard",
            {"door": "memory_remove", "said": "record 1", "standing": [ulid(2)]},
        ),
    ]


def signed_version(n: int, version: int, *parents: int) -> tuple[str, dict[str, Any]]:
    """The row of a version of record `n` as sync signs it."""
    row = {
        "memory_id": ulid(n),
        "id": ulid(version),
        "parents_json": [ulid(p) for p in parents],
        "split_from_json": [],
        "device": "1" * 64,
        "commitment": f"{version:064x}",
        "salt": f"{version + 256 * n:064x}",
        "signature": "5" * 128,
    }
    return "version_put", {"version": row}


def signed_forget(n: int) -> tuple[str, dict[str, Any]]:
    """The row of record `n` as the device that forgot it signed it."""
    row = {
        "memory_id": ulid(n),
        "at": "2001-02-03T04:05:06Z",
        "device": "1" * 64,
        "signature": "5" * 128,
    }
    return "forget_put", {"forget": row}


def removed_linked(n: int, links: list[dict[str, Any]]) -> dict[str, Any]:
    return {
        "edit": "removed",
        "records": [[{**record(n, ["global"]), "links": links}, OLD]],
    }


def about_one() -> list[tuple[str, dict[str, Any]]]:
    """Mutations that put a row about record 1 in each other table that
    keeps one, and rows about records 2 and 3 beside them."""
    stamp = "2001-02-03T04:05:06.000000Z"
    out: list[tuple[str, dict[str, Any]]] = []
    for n in (1, 2):
        for machine in (None, "01MACHINE"):
            out.append(
                (
                    "verification_put",
                    {
                        "memory_id": ulid(n),
                        "machine_id": machine,
                        "verified_at": stamp,
                        "verified_head": None,
                        "note": f"checked record {n}",
                    },
                )
            )
        out.append(
            (
                "home_put",
                {
                    "home": {
                        "record_id": ulid(n),
                        "kind": "memory",
                        "project": "user",
                        "checkout": None,
                        "rule": "asked",
                        "decided": stamp,
                    }
                },
            )
        )
        out.append(
            (
                "standing_put",
                {
                    "standing": {
                        "record_id": ulid(n),
                        "probability": 0.9,
                        "body_sha256": "ab",
                        "source": "asked",
                        "answered_by": "user",
                        "answered": stamp,
                    }
                },
            )
        )
    for a, b in ((1, 2), (2, 3), (3, 1)):
        out.append(
            (
                "conflict_put",
                {
                    "conflict": {
                        "id": f"cf-{a}{b}",
                        "a_id": ulid(a),
                        "b_id": ulid(b),
                        "summary_a": f"record {a}",
                        "summary_b": f"record {b}",
                        "similarity": 0.5,
                        "method": "test",
                        "detector": "test",
                        "created": stamp,
                        "status": "pending",
                        "note": f"record {a} against {b}",
                    }
                },
            )
        )
    for source, n in (("/v8/one.md", 1), ("/v8/two.md", 2), ("/v8/two.md", 1)):
        out.append(
            (
                "import_put",
                {
                    "source": source,
                    "content_hash": f"hash {n}",
                    "imported_at": stamp,
                    "memory_id": ulid(n),
                },
            )
        )
    return out


def generate() -> dict[str, bytes]:
    return _generate("store_bulk", cases())


def generate_forget() -> dict[str, bytes]:
    return _generate("store_forget", forget_cases())


def generate_prune() -> dict[str, bytes]:
    return _generate("store_bulk_prune", prune_cases())


def _generate(fixture: str, case_defs: list[dict[str, Any]]) -> dict[str, bytes]:
    lines: list[dict[str, Any]] = [
        {
            "fixture": fixture,
            "engine_version": ENGINE,
            "store_id": STORE_ID,
            "pragmas": list(PRAGMAS),
            "setup_ts": SETUP.isoformat(),
        }
    ]
    with world():
        runs = [run_case(c) for c in case_defs]
    opened = runs[0]["opened"]
    for run in runs:
        if run.pop("opened") != opened:
            raise AssertionError(f"{run['case']} opened another state")
    lines[0]["opened"] = opened
    lines += runs
    text = "".join(
        json.dumps(line, sort_keys=True, ensure_ascii=True, separators=(",", ":"))
        + "\n"
        for line in lines
    )
    return {f"{fixture}.jsonl": text.encode("ascii")}
