"""Fixture: the membership model over a real store
(``store_membership_model.jsonl``, unit store_membership-3).

The reference `Membership` runs over a `Store` opened as
``store_membership.jsonl``'s cases open theirs (the store
``store_create.json`` pins, every clock and mint fixed per step), so each
model call reaches the store's own `batch`, `in_batch`, membership writes
and reads, `membership_log` and `declared_scopes`. The native build binds
its model to its writing store (`store::membership_binding`) and is held
to this file.

A step is one op; an op is one of:

- ``call``: its ops inside one ``with model._call():``;
- ``batch``: its ops inside one ``with store.batch():``;
- ``try``: its one op, a raise recorded as its class and passed over;
- ``put``, ``delete``, ``event``: `_put`, `_delete`, `_event`, answered
  by the sequence number written;
- ``mint``: `_mint_project(name, reason=)`, answered by the id;
- ``raise``: `Scripted`, a ValueError;
- ``rows``, ``next_id``, ``next_number``, ``in_batch``, ``scopes``: the
  store's `membership_rows`, `next_membership_id`,
  `next_membership_number`, `in_batch` and `declared_scopes` (its items
  sorted by id; ``many`` asks ``count`` ids ``<prefix><i:04d>``, twice
  over);
- ``project``, ``projects``, ``homes``, ``why``, ``retired_into``,
  ``folded``, ``joined_silently``: the model's reads (`homes` as
  ``[id, project, checkout, sorted named]``, `why` as its text and the
  sequence numbers of its rows, `retired_into` and `_folded` of the
  checkout named, `_joined_silently_by_token` of the checkout named);
- ``sql``: statements run and committed on the store's connection (the
  memories and episodes `declared_scopes` reads, a log row's column made
  undecodable and put back).

A row, key, payload or ``where`` an op passes is spelled as
`gen_store_write.decode` reads it (``{"$int": digits}`` an int past 64
bits, which a JSON reader without arbitrary precision would read as a
float).

Each step records its answer (``encoded_json`` text; a list of more than
40 items as its count and SHA-256) or the class of what it raised, the
clocks and mints it read, the log rows it committed (every column, read
from another connection) and the membership tables after it (every row
SQLite holds, by rowid; past eight rows a table's count and SHA-256).

Gates, as ``store_membership.jsonl``'s: the state the open is checked
against holds the index (Unicode), a project row passes the store's
checks that pydantic shares, and the store is a POSIX file. No text an
interpreter words is recorded: a raise is its class.
"""

from __future__ import annotations

import hashlib
import json
import sqlite3
import tempfile
from contextlib import ExitStack
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

from bettermemory import membership_shared
from bettermemory._fsutil import sqlite_file_uri
from bettermemory.membership import Membership
from bettermemory.native_text import encoded_json
from bettermemory.store import Store
from bettermemory.time_utils import isoformat_utc

from ._fixed import fixed, ulid_mint
from ._sandbox import world
from .gen_log import STORE_ID
from .gen_membership_rows import _CHECKOUT
from .gen_store_open import ENGINE, PRAGMAS, _engine, _made, state
from .gen_store_rows_written import Read
from .gen_store_tx import LOG0, LOG_STEP, WALL0, WALL_STEP
from .gen_store_write import _last_seq, decode, log_rows

#: The model's `now`: every stamp it writes.
NOW = datetime(2005, 6, 7, 8, 9, 10, 111000, tzinfo=timezone.utc)
MACHINE = "M1"
SESSION = "s1"
LONG = 40
TABLE_ROWS = 8
#: The membership tables recorded after each step, in this order.
TABLES = (
    "machines",
    "projects",
    "project_witnesses",
    "project_blobs",
    "project_remotes",
    "project_files",
    "declared_remotes",
    "checkouts",
    "checkout_views",
    "homes",
    "proposals",
    "native_membership_rows",
)


class Scripted(ValueError):
    """The ``raise`` op's error."""


def answer(value: Any) -> Any:
    if isinstance(value, list) and len(value) > LONG:
        text = encoded_json(value)
        return {
            "count": len(value),
            "sha256": hashlib.sha256(text.encode()).hexdigest(),
        }
    return encoded_json(value)


def _ids(op: dict[str, Any]) -> list[str]:
    if "many" in op:
        prefix, count = op["many"]
        ids = [f"{prefix}{i:04d}" for i in range(count)]
        return ids + ids
    return list(op["records"])


def _do(model: Membership, store: Store, op: dict[str, Any]) -> Any:
    what = op["op"]
    if what == "call":
        out: list[Any] = []
        with model._call():
            for inner in op["do"]:
                out.append(_do(model, store, inner))
        return out
    if what == "batch":
        out = []
        with ExitStack() as stack:
            stack.enter_context(store.batch())
            for inner in op["do"]:
                out.append(_do(model, store, inner))
        return out
    if what == "try":
        try:
            return {"returned": _do(model, store, op["do"])}
        except Exception as exc:  # noqa: BLE001 - the class is the record
            return {"raised": type(exc).__name__}
    if what == "put":
        model._put(op["kind"], decode(op["row"]))
        return model._rows[-1]
    if what == "delete":
        model._delete(op["kind"], decode(op["key"]))
        return model._rows[-1]
    if what == "event":
        model._event(op["kind"], **decode(op["payload"]))
        return model._rows[-1]
    if what == "mint":
        return model._mint_project(op["name"], reason=op["reason"]).id
    if what == "raise":
        raise Scripted("scripted")
    if what == "rows":
        column_in = op.get("column_in")
        return store.membership_rows(
            op["table"],
            where=decode(op.get("where")),
            column_in=None
            if column_in is None
            else (column_in[0], decode(column_in[1])),
            order_by=op.get("order_by", ()),
        )
    if what == "next_id":
        return store.next_membership_id(op["table"], op["prefix"])
    if what == "next_number":
        return store.next_membership_number(op["table"], op["column"])
    if what == "in_batch":
        return store.in_batch
    if what == "scopes":
        return sorted([k, v] for k, v in store.declared_scopes(_ids(op)).items())
    if what == "project":
        p = model.project(op["id"])
        return [p.id, p.name]
    if what == "projects":
        return [p.id for p in model.projects()]
    if what == "homes":
        return [
            [k, h.project, h.checkout, sorted(h.named)]
            for k, h in model.homes(op["records"]).items()
        ]
    if what == "why":
        w = model.why(op["record"])
        return [w.text, [row.seq for row in w.rows]]
    if what == "retired_into":
        return membership_shared.retired_into(model, model.checkout(op["checkout"]))
    if what == "folded":
        return sorted(membership_shared._folded(model, op["checkout"]))
    if what == "joined_silently":
        return membership_shared._joined_silently_by_token(model, op["checkout"])
    if what == "sql":
        for statement, params in op["statements"]:
            store._conn.execute(statement, params)
        store._conn.commit()
        return None
    raise AssertionError(what)


def _tables(file: Path) -> dict[str, Any]:
    conn = sqlite3.connect(sqlite_file_uri(file) + "?mode=ro", uri=True)
    try:
        out: dict[str, Any] = {}
        for table in TABLES:
            rows = [
                list(r) for r in conn.execute(f"SELECT * FROM {table} ORDER BY rowid")
            ]
            if not rows:
                continue
            text = encoded_json(rows)
            out[table] = (
                {
                    "count": len(rows),
                    "sha256": hashlib.sha256(text.encode()).hexdigest(),
                }
                if len(rows) > TABLE_ROWS
                else text
            )
        return out
    finally:
        conn.close()


def run_case(case: dict[str, Any]) -> dict[str, Any]:
    steps_out: list[dict[str, Any]] = []
    with tempfile.TemporaryDirectory() as raw:
        root = Path(raw)
        c = root / "c"
        _made("created", {}, c)
        file = c / "memory.sqlite"
        with _engine():
            store = Store.open(file, keys_dir=c / "keys", allow_rekey=True)
        try:
            opened = state(c, root)
            model = Membership(
                store,
                MACHINE,
                liveness=lambda k, v: "missing",
                now=lambda: NOW,
                session=SESSION,
            )
            for i, op in enumerate(case["steps"]):
                # Every mapping in the order the native test reads it in.
                op = json.loads(json.dumps(op, sort_keys=True))
                reads: list[str] = []
                log = Read(LOG0 + timedelta(minutes=i), LOG_STEP, "log", reads)
                wall = Read(WALL0 + timedelta(hours=i), WALL_STEP, "wall", reads)
                minted: list[str] = []
                inner = ulid_mint(1000 * i)

                def mint(
                    inner: Any = inner,
                    minted: list[str] = minted,
                    reads: list[str] = reads,
                ) -> str:
                    reads.append("mint")
                    minted.append(inner())
                    return minted[-1]

                before = _last_seq(file)
                with fixed(log=log, wall=wall, mint=mint):
                    try:
                        outcome: dict[str, Any] = {
                            "answer": answer(_do(model, store, op))
                        }
                    except Exception as exc:  # noqa: BLE001 - the class is the record
                        outcome = {"raised": type(exc).__name__}
                steps_out.append(
                    {
                        "step": i,
                        "op": op,
                        "log_clock": log.stamps(),
                        "wall_clock": wall.stamps(),
                        "minted": minted,
                        "reads": reads,
                        "outcome": outcome,
                        "rows": log_rows(file, before),
                        "tables": _tables(file),
                    }
                )
        finally:
            store.close()
    return {"case": case["name"], "opened": opened, "steps": steps_out}


# -- the ops ----------------------------------------------------------------------------------


def call(*ops: dict[str, Any]) -> dict[str, Any]:
    return {"op": "call", "do": list(ops)}


def batch(*ops: dict[str, Any]) -> dict[str, Any]:
    return {"op": "batch", "do": list(ops)}


def attempt(op: dict[str, Any]) -> dict[str, Any]:
    return {"op": "try", "do": op}


def op(what: str, **kw: Any) -> dict[str, Any]:
    return {"op": what, **kw}


def mint(name: str) -> dict[str, Any]:
    return op("mint", name=name, reason="scripted")


def checkout(kid: str, project: str, **kw: Any) -> dict[str, Any]:
    return op(
        "put", kind="checkout", row={**_CHECKOUT, "id": kid, "project": project, **kw}
    )


def home(record: str, project: str, kid: str | None) -> dict[str, Any]:
    row = {
        "record_id": record,
        "kind": "memory",
        "project": project,
        "checkout": kid,
        "rule": "file",
        "decided": "t",
    }
    return op("put", kind="home", row=row)


def event(kind: str, **payload: Any) -> dict[str, Any]:
    return op("event", kind=kind, payload=payload)


def sql(*statements: tuple[str, list[Any]]) -> dict[str, Any]:
    return op("sql", statements=[list(s) for s in statements])


#: An int past 64 bits, as the fixture spells one (`gen_store_write.decode`):
#: a JSON reader without arbitrary precision would read 10**20 as a float.
BIG = {"$int": str(10**20)}

RAISE = op("raise")
IN_BATCH = op("in_batch")
PROJECTS = op("projects")
NEXT_ID = op("next_id", table="projects", prefix="P")
NEXT_NUMBER = op("next_number", table="checkout_views", column="seen_order")


def memory(record: str, scopes: str) -> tuple[str, list[Any]]:
    return (
        "INSERT INTO memories(id, created, updated, confidence, body, scopes_text, "
        "scopes_json, provenance, source) VALUES (?, 't', 't', 'high', 'b', 's', ?, 'p', 's')",
        [record, scopes],
    )


def episode(record: str, scopes: str) -> tuple[str, list[Any]]:
    return (
        "INSERT INTO episodes(id, session_id, created, body, scopes_json) "
        "VALUES (?, 's', 't', 'b', ?)",
        [record, scopes],
    )


#: The last log row, and the first ``checkout_retired`` row.
LAST = "(SELECT MAX(seq) FROM log)"
FIRST_RETIRED = "(SELECT MIN(seq) FROM log WHERE kind = 'checkout_retired')"


def spoil(which: str) -> dict[str, Any]:
    """The ``ts`` of the row `which` selects made undecodable."""
    return sql(
        (
            f"UPDATE log SET ts = CAST(CAST(ts AS BLOB) || X'ff' AS TEXT) WHERE seq = {which}",
            [],
        )
    )


def mend(which: str) -> dict[str, Any]:
    """`spoil` undone: the byte taken off again."""
    return sql(
        (
            "UPDATE log SET ts = CAST(SUBSTR(CAST(ts AS BLOB), 1, "
            f"LENGTH(CAST(ts AS BLOB)) - 1) AS TEXT) WHERE seq = {which}",
            [],
        )
    )


def cases() -> list[dict[str, Any]]:
    return [
        {
            "name": "calls",
            "steps": [
                IN_BATCH,
                call(
                    IN_BATCH,
                    mint("alpha"),
                    mint("beta"),
                    checkout("K1", "P001"),
                    op("rows", table="checkouts", where={"id": "K1"}),
                    NEXT_ID,
                    NEXT_NUMBER,
                ),
                PROJECTS,
                call(mint("gamma"), checkout("K2", "P003"), RAISE),
                op("project", id="P003"),
                PROJECTS,
                call(PROJECTS),
                call(NEXT_ID),
                attempt(op("project", id="P003")),
                checkout("K3", "P001"),
                event("checkout_registered", checkout="K3", rule="join:T"),
                IN_BATCH,
                call(mint("delta"), op("put", kind="nope", row={})),
                call(mint("epsilon"), op("put", kind="checkout", row={"id": "K4"})),
                call(mint("zeta"), op("delete", kind="checkout", key={"id": "K3"})),
                call(op("rows", table="checkouts", order_by=["-id"])),
                call(attempt(call(mint("eta"), RAISE)), PROJECTS),
                call(event("checkout_registered", checkout="K3", rule="join:T", x=BIG)),
                op("rows", table="checkouts", where={"id": BIG}),
            ],
        },
        {
            "name": "batches",
            "steps": [
                batch(IN_BATCH, call(mint("alpha"), IN_BATCH), call(mint("beta"))),
                batch(
                    call(mint("gamma")),
                    attempt(call(mint("delta"), RAISE)),
                    call(PROJECTS),
                ),
                batch(
                    call(mint("eta")),
                    attempt(batch(call(mint("theta")), IN_BATCH, RAISE)),
                    call(mint("iota")),
                    call(PROJECTS),
                ),
                batch(call(mint("kappa")), RAISE),
                batch(NEXT_ID, call(mint("lambda")), NEXT_ID, NEXT_NUMBER, RAISE),
                NEXT_ID,
                batch(
                    call(checkout("K9", "P001")),
                    op("rows", table="checkouts", where={"id": "K9"}),
                    attempt(
                        batch(
                            call(op("delete", kind="checkout", key={"id": "K9"})), RAISE
                        )
                    ),
                    op("rows", table="checkouts", where={"id": "K9"}),
                ),
                batch(batch(batch(call(mint("mu")), IN_BATCH))),
                batch(attempt(batch(attempt(batch(call(mint("nu")), RAISE)), RAISE))),
                PROJECTS,
                call(PROJECTS),
            ],
        },
        {
            "name": "log",
            "steps": [
                call(
                    mint("alpha"),
                    checkout("K1", "P001", retired=1),
                    checkout("K2", "P001"),
                    checkout("K3", "P001", retired=1),
                    event("checkout_retired", checkout="K1", into="K2"),
                    event("checkout_retired", checkout="K3", into="K1"),
                    event("checkout_registered", checkout="K2", rule="join:T+O"),
                    home("R1", "P001", "K2"),
                ),
                op("retired_into", checkout="K1"),
                op("retired_into", checkout="K3"),
                op("folded", checkout="K2"),
                op("why", record="R1"),
                op("joined_silently", checkout="K2"),
                call(event("checkout_retired", checkout="K1", into=None)),
                op("retired_into", checkout="K1"),
                # A row that raises in `_decides`, then a row that cannot be
                # read: the reference raises TypeError first.
                call(event("checkout_moved", checkout="KX", proposal=["Q1"])),
                call(event("checkout_registered", checkout="K2", rule="join:O")),
                spoil(LAST),
                op("why", record="R1"),
                op("joined_silently", checkout="K2"),
                op("folded", checkout="K2"),
                mend(LAST),
                op("joined_silently", checkout="K2"),
                # A declaration's row, then a row that cannot be read: the
                # reference stops at the declaration.
                call(event("resolution_joined", checkout="K2", principal="p")),
                call(event("checkout_registered", checkout="K2", rule="join:T")),
                spoil(LAST),
                op("joined_silently", checkout="K2"),
                op("why", record="R1"),
                mend(LAST),
                op("why", record="R1"),
                # A row that cannot be read before the one that raises.
                spoil(FIRST_RETIRED),
                op("why", record="R1"),
                op("retired_into", checkout="K1"),
                mend(FIRST_RETIRED),
                op("retired_into", checkout="K1"),
            ],
        },
        {
            "name": "scopes",
            "steps": [
                call(
                    mint("alpha"),
                    mint("beta"),
                    home("R1", "global", None),
                    home("R2", "global", None),
                    home("R3", "P001", None),
                    home("R4", "global", None),
                ),
                sql(
                    memory(
                        "R1", '["projects:alpha", 5, true, null, 1.5, [1], {"a": 1}]'
                    ),
                    memory("R3", '["projects:beta"]'),
                    episode("R4", '["projects:beta", "projects:alpha"]'),
                    memory("D1", '["m"]'),
                    episode("D1", '["e"]'),
                    memory("D2", '["m"]'),
                    episode("D2", '{"e": 1}'),
                    memory("D3", '"projects:alpha"'),
                    memory("D4", "[]"),
                    memory("D5", '[1e16, -0.0, 12345678901234567890, "\\u00e9"]'),
                ),
                op(
                    "scopes",
                    records=["R1", "R2", "R3", "R4", "R1", "D1", "D2", "D3", "D4"],
                ),
                op("scopes", records=["D5", "X"]),
                op("scopes", records=[]),
                op("homes", records=["R1", "R2", "R3", "R4", "R9"]),
                call(op("homes", records=["R4", "R1"])),
                sql(
                    (
                        "UPDATE memories SET scopes_json = CAST(scopes_json AS BLOB) WHERE id = ?",
                        ["D1"],
                    )
                ),
                op("scopes", records=["D1", "D2"]),
                sql(
                    (
                        "UPDATE episodes SET scopes_json = CAST(scopes_json AS BLOB) WHERE id = ?",
                        ["D1"],
                    )
                ),
                op("scopes", records=["D1"]),
                sql(("DELETE FROM memories WHERE id = ?", ["R1"])),
                op("homes", records=["R1"]),
                sql(
                    (
                        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n "
                        "WHERE i < 1199) INSERT INTO memories(id, created, updated, "
                        "confidence, body, scopes_text, scopes_json, provenance, source) "
                        "SELECT printf('B%04d', i), 't', 't', 'high', 'b', 's', "
                        "json_array('s' || (i % 7)), 'p', 's' FROM n",
                        [],
                    ),
                    (
                        "WITH RECURSIVE n(i) AS (SELECT 600 UNION ALL SELECT i + 1 FROM n "
                        "WHERE i < 1299) INSERT INTO episodes(id, session_id, created, body, "
                        "scopes_json) SELECT printf('B%04d', i), 's', 't', 'b', "
                        "json_array('e' || (i % 5)) FROM n",
                        [],
                    ),
                ),
                op("scopes", many=["B", 1400]),
                sql(memory("D6", "not json")),
                op("scopes", records=["D4", "D6"]),
                op("scopes", records=["D4"]),
                sql(
                    ("UPDATE memories SET scopes_json = 'null' WHERE id = ?", ["D6"]),
                    (
                        "UPDATE episodes SET scopes_json = CAST(X'5b22ff225d' AS TEXT) "
                        "WHERE id = ?",
                        ["D2"],
                    ),
                ),
                op("scopes", records=["D6"]),
                op("scopes", records=["D2"]),
            ],
        },
    ]


def generate() -> dict[str, bytes]:
    lines: list[dict[str, Any]] = [
        {
            "fixture": "store_membership_model",
            "engine_version": ENGINE,
            "store_id": STORE_ID,
            "pragmas": list(PRAGMAS),
            "machine": MACHINE,
            "session": SESSION,
            "now": isoformat_utc(NOW),
        }
    ]
    with world():
        runs = [run_case(c) for c in cases()]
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
    return {"store_membership_model.jsonl": text.encode("ascii")}
