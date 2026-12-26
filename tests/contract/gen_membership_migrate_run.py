"""Fixture: the migration run's state, its store reads, its homes and its
report (``membership_migrate_run.jsonl``, unit membership_migrate-2a).

A reference `_Run` runs over a `Store` opened as
``store_membership_model.jsonl``'s cases open theirs (the store
``store_create.json`` pins, every clock and mint fixed per step), at
machine ``M1`` with `now` pinned. Its model is the reference's with the
liveness every view answers ``missing`` (no step reads a view's path),
and the run's state otherwise as `_Run.__init__` builds it. The native
build is held to this file through `membership_migrate::run`.

A step is one op:

- ``sql``: statements run and committed on the store's connection (the
  records, the membership tables and log rows the reads meet); a
  parameter ``{"$blob": hex}`` is bytes, ``{"$float": repr}`` a float;
- ``put``, ``event``: `_put(kind, row)` and `_event(kind, **payload)`, the
  row and payload spelled as `gen_store_write.decode` reads them;
- ``home``: `_home` of a `_Record(id, kind, table, None, "", "")`;
- ``unhomed``, ``evidence`` (`_unhomed` then `_evidence` over its
  records), ``moves``, ``prior``, ``known_view``, ``remotes``, ``name``,
  ``canon``, ``count``, ``last_seq``: the reads, a record as ``[id,
  kind, table, origin, first, last, sorted strong, sorted weak]``, a
  checkout as ``[id, kind]``, a Counter or dict as its items in order, a
  set sorted;
- ``mark``: the three record tables' `_digest`, the five counts and
  `_last_seq` kept for later steps, answered by the counts and the seq;
  ``same``: each record table's `_digest` equal to the mark's or not;
  ``totals``: `_totals` over the mark (``counts`` or ``seq`` given in the
  op replace the mark's), as `to_dict`;
- ``decide``, ``tally``: a `_Decision` set in ``decided``, a count set in
  ``homed``, ``homes_by_rule`` or a root's ``per_root``; ``report``:
  `_root_report(root)` as `dataclasses.asdict`; ``state``: the three
  counters and how many rows the model's call collected (`_rows`).

Each step records its answer (``encoded_json`` text) or the class of what
it raised, the clocks and mints it read, the log rows it committed (every
column) and, after an op that writes (``put``, ``event``, ``home``), the
membership tables, as ``store_membership_model.jsonl`` records them.

No ``json_extract`` input here is one SQLite answers by its release: the
payloads are well-formed JSON, their numbers inside 64 bits and their
nesting shallow. A raise is recorded as its class only.

Gates, as ``store_membership.jsonl``'s: the open's state holds the index
(Unicode), a row passes the store's checks pydantic shares, and the store
is a POSIX file.
"""

from __future__ import annotations

import dataclasses
import json
import tempfile
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

from bettermemory.machine import MachineFacts, MachineIdentity
from bettermemory.membership import Membership
from bettermemory.membership_migrate import _Run
from bettermemory.membership_migrate_leaves import _Decision, _Live, _Record
from bettermemory.store import Store
from bettermemory.time_utils import isoformat_utc

from ._fixed import fixed, ulid_mint
from ._sandbox import world
from .gen_log import STORE_ID
from .gen_membership_rows import _CHECKOUT
from .gen_store_membership_model import _tables, answer
from .gen_store_open import ENGINE, PRAGMAS, _engine, _made, state
from .gen_store_rows_written import Read
from .gen_store_tx import LOG0, LOG_STEP, WALL0, WALL_STEP
from .gen_store_write import _last_seq, decode, log_rows

#: The run's `now`: its stamp and every stamp its model writes.
NOW = datetime(2005, 6, 7, 8, 9, 10, 111000, tzinfo=timezone.utc)
MACHINE = "M1"
RECORDS = ("memories", "tombstones", "episodes")
#: The ops that write membership rows: the tables are recorded after them.
WRITES = ("put", "event", "home")
COUNTED = ("projects", "checkouts", "checkout_views", "project_witnesses", "proposals")

FULL = "0123456789abcdef0123456789abcdef01234567"
OTHER = "fedcba9876543210fedcba9876543210fedcba98"


def _identity() -> MachineIdentity:
    return MachineIdentity(
        MACHINE, MachineFacts(None, None, None), None, False, False, False, None
    )


def _param(value: Any) -> Any:
    if isinstance(value, dict):
        ((tag, inner),) = value.items()
        return bytes.fromhex(inner) if tag == "$blob" else float(inner)
    return value


def _record(rec: _Record) -> list[Any]:
    return [
        rec.id,
        rec.kind,
        rec.table,
        rec.origin,
        rec.first,
        rec.last,
        sorted(rec.strong),
        sorted(rec.weak),
    ]


def _do(run: _Run, store: Store, op: dict[str, Any], marks: dict[str, Any]) -> Any:
    what = op["op"]
    if what == "sql":
        for statement, params in op["statements"]:
            store._conn.execute(statement, [_param(p) for p in params])
        store._conn.commit()
        return None
    if what == "put":
        return run._put(op["kind"], decode(op["row"]))
    if what == "event":
        return run._event(op["kind"], **decode(op["payload"]))
    if what == "home":
        rid, kind, table = op["record"]
        rec = _Record(rid, kind, table, None, "", "")
        return run._home(rec, op["project"], op["checkout"], op["rule"])
    if what == "unhomed":
        return [_record(r) for r in run._unhomed()]
    if what == "evidence":
        records = run._unhomed()
        run._evidence(records)
        return [_record(r) for r in records]
    if what == "moves":
        return [[list(k), n] for k, n in run._moves().items()]
    if what == "prior":
        return [[k, d] for k, d in run._prior().items()]
    if what == "known_view":
        k = run._known_view(op["path"])
        return None if k is None else [k.id, k.kind]
    if what == "remotes":
        return [[p, sorted(keys)] for p, keys in run._remotes().items()]
    if what == "name":
        return run._name(op["project"])
    if what == "canon":
        return run._canon(op["project"])
    if what == "count":
        return run._count(op["table"])
    if what == "last_seq":
        return run._last_seq()
    if what == "mark":
        marks["before"] = {t: run._digest(t) for t in RECORDS}
        marks["counts"] = {t: run._count(t) for t in COUNTED}
        marks["seq"] = run._last_seq()
        return [marks["counts"], marks["seq"]]
    if what == "same":
        return [run._digest(t) == marks["before"][t] for t in RECORDS]
    if what == "totals":
        counts = decode(op.get("counts", marks["counts"]))
        return run._totals(
            marks["before"], counts, op.get("seq", marks["seq"])
        ).to_dict()
    if what == "decide":
        d = _Decision(
            op["path"], op["state"], op["project"], op["checkout"], op["rule"]
        )
        d.recorded = op["recorded"]
        d.held = dict(op["held"])
        run.decided[op["path"]] = d
        return None
    if what == "tally":
        counter = getattr(run, op["counter"])
        if op["counter"] == "per_root":
            counter = counter[op["root"]]
        counter[op["key"]] = op["n"]
        return None
    if what == "report":
        return dataclasses.asdict(run._root_report(op["root"]))
    if what == "state":
        return [
            list(run.homes_by_rule.items()),
            list(run.homed.items()),
            [[r, list(c.items())] for r, c in run.per_root.items()],
            len(run.model._rows),
        ]
    raise AssertionError(what)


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
            run = _Run(
                store, _identity(), now=lambda: NOW, write_token=False, strict=False
            )
            run.model = Membership(
                store, MACHINE, liveness=lambda k, v: "missing", now=lambda: NOW
            )
            marks: dict[str, Any] = {}
            for i, op in enumerate(case["steps"]):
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
                            "answer": answer(_do(run, store, op, marks))
                        }
                    except Exception as exc:  # noqa: BLE001 - the class is the record
                        outcome = {"raised": type(exc).__name__}
                step = {
                    "step": i,
                    "op": op,
                    "log_clock": log.stamps(),
                    "wall_clock": wall.stamps(),
                    "minted": minted,
                    "reads": reads,
                    "outcome": outcome,
                    "rows": log_rows(file, before),
                }
                if op["op"] in WRITES:
                    step["tables"] = _tables(file)
                steps_out.append(step)
        finally:
            store.close()
    return {
        "case": case["name"],
        "opened": opened,
        "stamp": run.stamp,
        "steps": steps_out,
    }


# -- the ops ----------------------------------------------------------------------------------


def op(what: str, **kw: Any) -> dict[str, Any]:
    return {"op": what, **kw}


def sql(*statements: tuple[str, list[Any]]) -> dict[str, Any]:
    return op("sql", statements=[list(s) for s in statements])


def memory(
    record: Any, origin: Any = None, head: Any = None, commits: Any = "[]"
) -> tuple[str, list[Any]]:
    return (
        "INSERT INTO memories(id, created, updated, confidence, body, scopes_text, "
        "scopes_json, provenance, source, origin_json, verified_head, "
        "verified_commits_json) VALUES (?, 'c', 'u', 'high', 'b', 's', '[]', 'p', 's', "
        "?, ?, ?)",
        [record, origin, head, commits],
    )


def tombstone(
    record: str, origin: Any = None, head: Any = None
) -> tuple[str, list[Any]]:
    return (
        "INSERT INTO tombstones(id, created, updated, confidence, body, scopes_json, "
        "provenance, source, origin_json, verified_head, verified_commits_json, removed, "
        "removed_reason) VALUES (?, 'tc', 'tu', 'high', 'b', '[]', 'p', 's', ?, ?, "
        "'[\"ABCD\"]', 'r', 'why')",
        [record, origin, head],
    )


def episode(record: str, origin: Any = None) -> tuple[str, list[Any]]:
    return (
        "INSERT INTO episodes(id, session_id, created, body, origin_json) "
        "VALUES (?, 's', 'ec', 'b', ?)",
        [record, origin],
    )


def logged(kind: str, payload: Any) -> tuple[str, list[Any]]:
    """A log row appended by hand: the reads take its kind and payload."""
    text = payload if isinstance(payload, str) else json.dumps(payload)
    return (
        "INSERT INTO log(seq, ts, session, kind, payload, prev_mac, mac) "
        "SELECT COALESCE(MAX(seq), 0) + 1, 't', NULL, ?, ?, 'p', 'm' FROM log",
        [kind, text],
    )


def project(pid: str, name: str, merged: str | None = None) -> tuple[str, list[Any]]:
    return (
        "INSERT INTO projects(id, name, merged_into, folder, boundary, minted) "
        "VALUES (?, ?, ?, 0, 0, 'm')",
        [pid, name, merged],
    )


def view(kid: str, machine: str, path: str, seen: Any) -> tuple[str, list[Any]]:
    return (
        "INSERT INTO checkout_views(checkout, machine, path, first_seen, last_seen, "
        "seen_order) VALUES (?, ?, ?, 'f', 'l', ?)",
        [kid, machine, path, seen],
    )


def checkout(kid: str, project_id: str, **kw: Any) -> dict[str, Any]:
    return op(
        "put",
        kind="checkout",
        row={**_CHECKOUT, "id": kid, "project": project_id, **kw},
    )


def put(record: str, root: Any) -> dict[str, Any]:
    memory_row: dict[str, Any] = {"id": record}
    if root is not ...:
        memory_row["origin"] = {"worktree_root": root}
    return {"memory": memory_row}


def home(
    record: list[str], project_id: str, kid: str | None, rule: str
) -> dict[str, Any]:
    return op("home", record=record, project=project_id, checkout=kid, rule=rule)


I64 = 2**63


def cases() -> list[dict[str, Any]]:
    upper = " " + FULL.upper() + " "
    return [
        {
            "name": "records",
            "steps": [
                op("unhomed"),
                sql(
                    memory(
                        "M1", '{"repo": "github.com/a/b", "worktree_root": "/r"}', FULL
                    ),
                    memory(
                        "M2",
                        '["not", "a dict"]',
                        upper,
                        '["ABCDEF12", 5, null, " 1234abcd "]',
                    ),
                    memory("M3", "not json", "abc", '"[\\"beef\\"]"'),
                    memory("M4", "", "zzzz", "garbage"),
                    memory("None", None, None, '{"a": 1}'),
                    memory({"$blob": "4d58"}, {"$blob": "7b2261223a317d"}, FULL[:7]),
                    memory("7", {"$blob": "5b315d"}, {"$blob": "61626364"}),
                    memory("1.5", '{"cwd": "/c"}'),
                    tombstone("T1", '{"worktree_root": "/t/"}', OTHER),
                    tombstone("M1", None, FULL[:4]),
                    episode("E1", '{"worktree_root": "/e", "repo": null}'),
                    episode("E2", None),
                ),
                op("unhomed"),
                home(["M1", "memory", "memories"], "P1", "K1", "live"),
                home(["E1", "episode", "episodes"], "global", None, "global"),
                home(["T1", "memory", "tombstones"], "P1", None, "live"),
                op("state"),
                op("unhomed"),
                sql(
                    (
                        "INSERT INTO verifications(memory_id, verified_at, verified_head, "
                        "verified_commits_json) VALUES (?, 'v', ?, ?)",
                        ["M2", "ABCDEF0123", '["cafe", "CAFEBABE", 3]'],
                    ),
                    (
                        "INSERT INTO verifications(memory_id, machine_id, verified_at, "
                        "verified_head, verified_commits_json) VALUES (?, 'X', 'v', ?, ?)",
                        [{"$blob": "4d58"}, "dead", "[]"],
                    ),
                    (
                        "INSERT INTO verifications(memory_id, verified_at, verified_head, "
                        "verified_commits_json) VALUES (?, 'v', ?, ?)",
                        ["E2", FULL, '["beef"]'],
                    ),
                    logged(
                        "verify",
                        {
                            "id": "M3",
                            "verified_head": "ABCD1234",
                            "verified_commits": ["1111", "x"],
                        },
                    ),
                    logged(
                        "verify",
                        {"verified_head": "9999", "verified_commits": '["8888"]'},
                    ),
                    logged("verify", {"id": None, "verified_commits": {"a": 1}}),
                    logged(
                        "verify",
                        {"id": 7, "verified_head": 1234, "verified_commits": ["7777"]},
                    ),
                    logged(
                        "verify",
                        {"id": 1.5, "verified_head": "", "verified_commits": "nope"},
                    ),
                    logged(
                        "verify",
                        {
                            "id": "M4",
                            "verified_head": ["abcd"],
                            "verified_commits": None,
                        },
                    ),
                    logged("verify", {"id": "T9", "verified_head": FULL}),
                    logged("verify_other", {"id": "M4", "verified_head": FULL}),
                ),
                op("evidence"),
                sql(("DELETE FROM homes", [])),
                op("evidence"),
                op("count", table="projects"),
                op("count", table="nope"),
                op("last_seq"),
            ],
        },
        {
            "name": "moves",
            "steps": [
                op("moves"),
                sql(
                    logged("memory_put", put("A", "/a")),
                    logged("memory_put", put("B", "/a/")),
                    logged("memory_put", put("A", "/b/")),
                    logged("memory_put", put("B", "/a")),
                    logged("memory_put", put("A", "/a")),
                    logged("memory_put", put("C", "")),
                    logged("memory_put", put("C", "/c")),
                    logged("memory_put", put("C", None)),
                    logged("memory_put", put("C", "/d")),
                    logged("memory_put", put("D", "/c")),
                    logged("memory_put", put("D", "/d")),
                    logged("memory_put", put("D", ...)),
                    logged("memory_put", put("D", 5)),
                    logged("memory_put", put("D", "/c")),
                    logged(
                        "memory_put",
                        {"memory": {"id": 9, "origin": {"worktree_root": "/x"}}},
                    ),
                    logged(
                        "memory_put",
                        {"memory": {"id": 9, "origin": {"worktree_root": "/y"}}},
                    ),
                    logged(
                        "memory_put",
                        {"memory": {"id": ["L"], "origin": {"worktree_root": "/x"}}},
                    ),
                    logged(
                        "memory_put",
                        {"memory": {"id": ["L"], "origin": {"worktree_root": "/y"}}},
                    ),
                    logged(
                        "memory_put",
                        {"memory": {"id": "W", "origin": {"worktree_root": "C:/w/"}}},
                    ),
                    logged(
                        "memory_put",
                        {"memory": {"id": "W", "origin": {"worktree_root": "C:/"}}},
                    ),
                    logged(
                        "memory_put",
                        {"memory": {"id": "R", "origin": {"worktree_root": "/"}}},
                    ),
                    logged(
                        "memory_put",
                        {"memory": {"id": "R", "origin": {"worktree_root": "//"}}},
                    ),
                    logged(
                        "memory_put",
                        {"memory": {"id": "R", "origin": {"worktree_root": "/a"}}},
                    ),
                    logged("tombstone_put", put("A", "/z")),
                    logged("memory_put", {"other": 1}),
                ),
                op("moves"),
            ],
        },
        {
            "name": "prior",
            "steps": [
                op("prior"),
                sql(
                    logged(
                        "membership_migrated",
                        {
                            "machine": "M1",
                            "roots": [
                                {"path": "/r/", "state": "live", "n": 1},
                                {"path": 5},
                                "/s",
                                ["/t"],
                                {"state": "gone"},
                                {"path": "/q", "state": "gone"},
                            ],
                        },
                    ),
                    logged(
                        "membership_migrated",
                        {"machine": "M2", "roots": [{"path": "/o"}]},
                    ),
                    logged("membership_migrated", {"roots": [{"path": "/n"}]}),
                    logged(
                        "membership_migrated", {"machine": 1, "roots": [{"path": "/i"}]}
                    ),
                    logged("membership_migrated", "not json"),
                    logged("membership_migrated", '[{"machine": "M1"}]'),
                    logged("membership_migrated", {"machine": "M1", "roots": "/abc"}),
                    logged(
                        "membership_migrated",
                        {"machine": "M1", "roots": {"path": "/d"}},
                    ),
                    logged("membership_migrated", {"machine": "M1", "roots": 0}),
                    logged("membership_migrated", {"machine": "M1", "roots": 0.0}),
                    logged("membership_migrated", {"machine": "M1", "roots": None}),
                    logged("membership_migrated", {"machine": "M1", "roots": False}),
                    logged("membership_migrated", {"machine": "M1", "roots": []}),
                    logged(
                        "membership_migrated",
                        {
                            "machine": "M1",
                            "roots": [{"path": "/r", "state": "gone", "n": 2}],
                        },
                    ),
                    logged(
                        "membership_migrated",
                        '{"machine": "M0", "machine": "M1", "roots": [{"path": "/dup"}]}',
                    ),
                    logged(
                        "checkout_registered",
                        {"machine": "M1", "roots": [{"path": "/k"}]},
                    ),
                ),
                op("prior"),
                sql(logged("membership_migrated", {"machine": "M2", "roots": 5})),
                op("prior"),
                sql(logged("membership_migrated", {"machine": "M1", "roots": 5})),
                op("prior"),
                sql(
                    (
                        "UPDATE log SET payload = ? WHERE seq = (SELECT MAX(seq) FROM log)",
                        ['{"machine": "M1", "roots": true}'],
                    )
                ),
                op("prior"),
                sql(
                    (
                        "UPDATE log SET payload = ? WHERE seq = (SELECT MAX(seq) FROM log)",
                        ['{"machine": "M1", "roots": 1.5}'],
                    )
                ),
                op("prior"),
                sql(
                    (
                        "UPDATE log SET payload = ? WHERE seq = (SELECT MAX(seq) FROM log)",
                        ['{"machine": "M1", "roots": -1}'],
                    )
                ),
                op("prior"),
            ],
        },
        {
            "name": "views",
            "steps": [
                sql(
                    project("P1", "alpha"),
                    project("P2", "beta", "P1"),
                    project("P3", "gamma", ""),
                    project("P4", "delta", "P5"),
                    project("P5", "epsilon", "P4"),
                    project("P6", "zeta", "PX"),
                ),
                checkout("K1", "P1"),
                checkout("K2", "P2"),
                checkout("K3", "P1", kind="unresolved"),
                checkout("K4", "P1", kind="worktree"),
                sql(
                    view("K1", "M1", "/w", 3),
                    view("K2", "M1", "/w", 3),
                    view("K3", "M1", "/w", 9),
                    view("K4", "M2", "/w", 10),
                    view("K1", "M1", "/v", "5"),
                    view("K4", "M1", "/v", 4.5),
                    view("K2", "M1", "/v", -7),
                    view("K3", "M1", "/u", 2),
                    view("K4", "M1", "/bad", "x"),
                    view("K1", "M1", "/big", I64 - 1),
                    view("K2", "M1", "/big", -I64),
                    view("K9", "M1", "/missing", 1),
                    view("K1", "M1", "/w/", 99),
                    view("K1", "M1", "/n", -5),
                    view("K2", "M1", "/n", -7),
                    view("K2", "M1", "/f", {"$float": "2.5"}),
                    view("K1", "M1", "/f", 2),
                ),
                op("known_view", path="/w"),
                op("known_view", path="/w//"),
                op("known_view", path="/v"),
                op("known_view", path="/u"),
                op("known_view", path="/bad"),
                op("known_view", path="/big"),
                op("known_view", path="/missing"),
                op("known_view", path="/none"),
                op("known_view", path="/n"),
                op("known_view", path="/f"),
                sql(
                    (
                        "INSERT INTO project_remotes(project, remote_key) VALUES (?, ?)",
                        ["P2", "github.com/a/c"],
                    ),
                    (
                        "INSERT INTO project_remotes(project, remote_key) VALUES (?, ?)",
                        ["P1", "github.com/a/b"],
                    ),
                    (
                        "INSERT INTO project_remotes(project, remote_key) VALUES (?, ?)",
                        ["P3", "x"],
                    ),
                    (
                        "INSERT INTO project_remotes(project, remote_key) VALUES (?, ?)",
                        ["P4", "y"],
                    ),
                    (
                        "INSERT INTO project_remotes(project, remote_key) VALUES (?, ?)",
                        ["P1", "github.com/a/a"],
                    ),
                    (
                        "INSERT INTO project_remotes(project, remote_key) VALUES (?, ?)",
                        ["PX", "z"],
                    ),
                ),
                op("remotes"),
                *[
                    op("canon", project=p)
                    for p in ("P1", "P2", "P3", "P4", "P6", "PX", "global", "")
                ],
                *[
                    op("name", project=p)
                    for p in ("P1", "P2", "P3", "P4", "P6", "PX", "global", "")
                ],
                sql(project("global", "x")),
                op("name", project="global"),
                op("count", table="project_witnesses"),
                sql(
                    (
                        "INSERT INTO project_witnesses(project, commit_id, arrival, source) "
                        "VALUES (?, ?, ?, 's')",
                        ["P1", FULL, 1],
                    ),
                    (
                        "INSERT INTO project_witnesses(project, commit_id, arrival, source) "
                        "VALUES (?, ?, ?, 's')",
                        ["P1", "abcd", 2],
                    ),
                    (
                        "INSERT INTO project_witnesses(project, commit_id, arrival, source) "
                        "VALUES (?, ?, ?, 's')",
                        ["P2", OTHER.upper(), 3],
                    ),
                    (
                        "INSERT INTO project_witnesses(project, commit_id, arrival, source) "
                        "VALUES (?, ?, ?, 's')",
                        ["P9", FULL[:39], 4],
                    ),
                ),
                *[op("count", table=t) for t in COUNTED],
            ],
        },
        {
            "name": "writes",
            "steps": [
                checkout("K1", "P1"),
                sql(
                    memory("M1", None, None),
                    memory("M2", None, None),
                    tombstone("T1"),
                    episode("E1"),
                ),
                op("mark"),
                op("same"),
                op(
                    "event",
                    kind="checkout_registered",
                    payload={
                        "checkout": "K1",
                        "rule": "migration:x",
                        "pair": {"$tuple": ["a", 1]},
                        "keyed": {"$dict": [[2, "two"], ["b", None]]},
                    },
                ),
                op(
                    "event",
                    kind="checkout_registered",
                    payload={
                        "checkout": "K1",
                        "rule": "r",
                        "pair": {"$tuple": ["a", 1]},
                    },
                ),
                op(
                    "event",
                    kind="checkout_registered",
                    payload={
                        "checkout": "K1",
                        "rule": "r",
                        "keyed": {"$dict": [[10, "a"], [9, "b"]]},
                    },
                ),
                op("event", kind="nope", payload={"checkout": "K1"}),
                op(
                    "put",
                    kind="home",
                    row={
                        "record_id": "M9",
                        "kind": "memory",
                        "project": "P1",
                        "checkout": None,
                        "rule": "migration:x",
                        "decided": "d",
                    },
                ),
                op("put", kind="home", row={"record_id": "M8"}),
                home(["M1", "memory", "memories"], "P1", "K1", "live"),
                home(["M2", "memory", "memories"], "P1", "K1", "live"),
                home(["T1", "memory", "tombstones"], "global", None, "global"),
                home(["E1", "episode", "episodes"], "P1", None, "cwd"),
                home(["E1", "episode", "episodes"], "P1", None, "cwd"),
                op("state"),
                op("same"),
                op("totals"),
                sql(
                    ("UPDATE memories SET body = 'changed' WHERE id = 'M1'", []),
                    ("UPDATE memories SET body = body WHERE id = 'M2'", []),
                    ("UPDATE episodes SET body = ? WHERE id = 'E1'", [{"$blob": "62"}]),
                    logged("memory_put", {"memory": {"id": "M1"}}),
                    logged("memory_put", {"memory": {"id": "M2"}}),
                    logged("memory_delete", {"id": "M3"}),
                    logged("tombstone_put", {"tombstone": {"id": "T1"}}),
                    logged("episode_put", {"episode": {"id": "E1"}, "id": "E9"}),
                    logged("episode_delete", {"nothing": 1}),
                ),
                op("same"),
                op("totals"),
                sql(("UPDATE tombstones SET body = 'x' WHERE id = 'T1'", [])),
                op("totals", seq=10**6),
                op("totals", counts={"projects": 1}),
                op(
                    "totals",
                    counts={
                        "projects": 5,
                        "checkouts": -3,
                        "checkout_views": 0,
                        "project_witnesses": 2,
                        "proposals": 7,
                    },
                ),
                op(
                    "decide",
                    path="/r",
                    state="live",
                    project="P1",
                    checkout="K1",
                    rule="live",
                    recorded=4,
                    held=[["K2", 3], ["K1", 1]],
                ),
                op(
                    "decide",
                    path="/g",
                    state="gone",
                    project="global",
                    checkout=None,
                    rule="none",
                    recorded=0,
                    held=[],
                ),
                op("tally", counter="per_root", root="/r", key="memories", n=2),
                op("tally", counter="per_root", root="/r", key="episodes", n=I64 - 1),
                op("report", root="/r"),
                op("report", root="/g"),
                op("report", root="/x"),
                op("state"),
                op("tally", counter="homed", key="memories", n=I64 - 2),
                home(["M5", "memory", "memories"], "P1", None, "live"),
                op("state"),
                op("totals", counts={t: 0 for t in COUNTED}),
            ],
        },
    ]


def generate() -> dict[str, bytes]:
    lines: list[dict[str, Any]] = [
        {
            "fixture": "membership_migrate_run",
            "engine_version": ENGINE,
            "store_id": STORE_ID,
            "pragmas": list(PRAGMAS),
            "machine": MACHINE,
            "now": isoformat_utc(NOW),
        }
    ]
    with world():
        runs = [run_case(c) for c in cases()]
    opened = runs[0]["opened"]
    stamp = runs[0]["stamp"]
    for run in runs:
        if run.pop("opened") != opened or run.pop("stamp") != stamp:
            raise AssertionError(f"{run['case']} opened another state")
    lines[0]["opened"] = opened
    lines[0]["stamp"] = stamp
    lines += runs
    text = "".join(
        json.dumps(line, sort_keys=True, ensure_ascii=True, separators=(",", ":"))
        + "\n"
        for line in lines
    )
    return {"membership_migrate_run.jsonl": text.encode("ascii")}


# -- unit 2b: the probes, the prefetch, the resolutions, the live root ------------------------
#
# ``membership_migrate_probe.jsonl``. Its first rows are ``read_probe``
# cases: `_read_probe` over folders made per case in a scratch directory
# (a repository at its root and below it, a link to it, a folder
# project, a plain folder, a file, a missing path, a name too long, a
# path below a file, a NUL, a folder that may not be read), with
# `os.stat`, `location.capture` and `os.path.realpath` recorded as the
# reference called them, every path written relative to the scratch
# directory's real path as ``@``. A capture is recorded by the fields the
# unit reads: ``cwd``, ``s`` (state), ``kind``, ``root``, ``common``
# (common_dir), ``ev`` (evicted) and ``ts`` (token_status). The native
# test replays those reads through its machine, so neither git nor the
# file system is read there. No case meets a symbolic link loop.
#
# The other rows are runs: a reference `_Run` over a store made as
# ``membership_migrate_run.jsonl``'s are, its model's liveness read from
# the case's table, the machine replaced by fakes read from the case
# (``stat``: a path's error as [class, errno name], none where absent;
# ``capture``: a path's capture, or ``raise`` (RuntimeError), or ``hang``
# (a read held past `_PROBE_BUDGET`); ``realpath``: a path's real path,
# the path itself where absent), `location.RepositoryHistory` by a
# logging stub reading the case's ``histories`` (``expand``,
# ``fingerprint``, ``blobs``, ``raise``; ``holds`` and ``raise_holds``
# for the roots file's runs), and the ladder
# (`Membership.resolve`, `_liveness_plan`, `prefetch_declared`,
# `prefetch_liveness`) by logging stubs reading the case's ``ladder``. A
# step records its answer or the class it raised, the machine's reads
# (sorted: the probes read them side by side), the stubs' calls in
# order, the run's state after it (``probed`` sorted, ``live`` and
# ``decided`` in order, ``remint``, ``live_complete``), the clocks, the
# log rows it committed and, after ``live_root``, the membership tables.
#
# A probe that raises is the last of its batch: `ThreadPoolExecutor.map`
# cancels the jobs after it that no thread has taken yet, which the
# threads' timing decides, so a batch with a job after a raising one
# reads differently from run to run.

_ERRNO_CLASS = {
    "ENOENT": "FileNotFoundError",
    "ENOTDIR": "NotADirectoryError",
    "EACCES": "PermissionError",
    "ELOOP": "OSError",
    "ENAMETOOLONG": "OSError",
    "EIO": "OSError",
}


def _rel(base: str, value: Any) -> Any:
    if not isinstance(value, str):
        return value
    if value == base:
        return "@"
    if value.startswith(base + "/"):
        return "@" + value[len(base) :]
    if base in value:
        raise AssertionError(f"a scratch path inside {value!r}")
    return value


def _cap_spec(cap: Any, base: str = "") -> dict[str, Any]:
    def rel(v: Any) -> Any:
        return _rel(base, v) if base else v

    return {
        "cwd": rel(cap.cwd),
        "s": cap.state,
        "kind": cap.kind,
        "root": rel(cap.root),
        "common": rel(cap.common_dir),
        "ev": cap.evicted,
        "ts": cap.token_status,
    }


def _probe_spec(probe: Any, base: str = "") -> dict[str, Any]:
    cap = probe.capture
    return {
        "state": probe.state,
        "capture": None if cap is None else _cap_spec(cap, base),
    }


def _stat_error(exc: BaseException) -> list[Any]:
    import errno as errno_module

    if isinstance(exc, ValueError):
        return ["ValueError", None]
    assert isinstance(exc, OSError)
    return [type(exc).__name__, errno_module.errorcode.get(exc.errno or 0)]


def _fs_rows() -> list[dict[str, Any]]:
    """`_read_probe` over real folders, its reads recorded."""
    import os as real_os
    import types

    from bettermemory import location
    from bettermemory import membership_migrate as mm
    from bettermemory import project_file

    from .gen_store_path import _repo

    rows: list[dict[str, Any]] = []
    with tempfile.TemporaryDirectory() as raw:
        base = real_os.path.realpath(raw)
        top = Path(base)
        _repo(top / "repo", "https://example.invalid/fixture/probe.git", 2)
        (top / "repo" / "sub").mkdir()
        (top / "link").symlink_to(top / "repo")
        (top / "folder").mkdir()
        project_file.write(top / "folder", name="probe")
        (top / "folder" / "inner").mkdir()
        (top / "plain").mkdir()
        (top / "file.txt").write_bytes(b"x\n")
        (top / "locked").mkdir()
        cases = [
            ("@/repo", True),
            ("@/repo", False),
            ("@/repo/", True),
            ("@/repo/sub", True),
            ("@/repo/sub", False),
            ("@/link", True),
            ("@/link/sub", True),
            ("@/folder", True),
            ("@/folder/inner", True),
            ("@/folder/inner", False),
            ("@/plain", True),
            ("@/file.txt", True),
            ("@/missing", True),
            ("@/missing", False),
            ("@/" + "n" * 300, True),
            ("@/file.txt/below", True),
            ("@/nul\x00here", True),
            ("@/locked/inside", True),
        ]
        (top / "locked").chmod(0)
        try:
            for spelled, at_root in cases:
                path = base + spelled[1:]
                reads: list[list[Any]] = []

                def stat(p: str, reads: list[list[Any]] = reads) -> Any:
                    try:
                        got = real_os.stat(p)
                    except (OSError, ValueError) as exc:
                        reads.append(["stat", _rel(base, p), _stat_error(exc)])
                        raise
                    reads.append(["stat", _rel(base, p), None])
                    return got

                def realpath(p: str, reads: list[list[Any]] = reads) -> str:
                    got = real_os.path.realpath(p)
                    reads.append(["realpath", _rel(base, p), _rel(base, got)])
                    return got

                real_capture = location.capture

                def capture(p: str, reads: list[list[Any]] = reads, **kw: Any) -> Any:
                    cap = real_capture(p, **kw)
                    reads.append(["capture", _rel(base, p), _cap_spec(cap, base)])
                    return cap

                saved_os = getattr(mm, "os")
                setattr(
                    mm,
                    "os",
                    types.SimpleNamespace(
                        stat=stat, path=types.SimpleNamespace(realpath=realpath)
                    ),
                )
                setattr(location, "capture", capture)
                try:
                    got = _Run._read_probe(None, path, at_root=at_root)  # type: ignore[arg-type]
                    outcome: dict[str, Any] = {"answer": _probe_spec(got, base)}
                except Exception as exc:  # noqa: BLE001 - the class is the record
                    outcome = {"raised": type(exc).__name__}
                finally:
                    setattr(mm, "os", saved_os)
                    setattr(location, "capture", real_capture)
                rows.append(
                    {
                        "k": "read_probe",
                        "path": spelled,
                        "at_root": at_root,
                        "reads": reads,
                        **outcome,
                    }
                )
        finally:
            (top / "locked").chmod(0o755)
    return rows


class _Fakes:
    """The machine, the histories and the ladder of one probe case."""

    def __init__(self, case: dict[str, Any], model: Membership) -> None:
        self.case = case
        self.model = model
        self.reads: list[list[Any]] = []
        self.calls: list[list[Any]] = []
        self.release = __import__("threading").Event()
        self.lock = __import__("threading").Lock()

    def _read(self, entry: list[Any]) -> None:
        with self.lock:
            self.reads.append(entry)

    def stat(self, path: str) -> None:
        self._read(["stat", path])
        err = self.case.get("stat", {}).get(path)
        if err is None:
            return
        cls, name = err
        if cls == "ValueError":
            raise ValueError("embedded null byte")
        import errno as errno_module

        exc = OSError(getattr(errno_module, name), name)
        if type(exc).__name__ != cls:
            raise AssertionError(f"{name} makes {type(exc).__name__}, not {cls}")
        raise exc

    def realpath(self, path: str) -> str:
        self._read(["realpath", path])
        return str(self.case.get("realpath", {}).get(path, path))

    def capture(self, path: str, **kw: Any) -> Any:
        from bettermemory import location

        if kw != {
            "write_token": False,
            "use_cache": False,
            "budget": location.FETCH_BUDGET,
            "record_tree": False,
        }:
            raise AssertionError(kw)
        self._read(["capture", path])
        spec = self.case.get("capture", {}).get(path)
        if spec == "raise":
            raise RuntimeError("the capture failed")
        if spec == "hang":
            self.release.wait(10)
            spec = {"s": "outside"}
        spec = spec or {"s": "outside"}
        return location.Capture(
            cwd=spec.get("cwd", path),
            state=spec["s"],
            kind=spec.get("kind"),
            root=spec.get("root"),
            common_dir=spec.get("common"),
            head=spec.get("head"),
            remote_keys=tuple(spec.get("remotes", ())),
            other_keys=tuple(spec.get("others", ())),
            object_key=tuple(spec["key"]) if "key" in spec else None,
            common_object_key=tuple(spec["ckey"]) if "ckey" in spec else None,
            stamps=tuple(tuple(stamp) for stamp in spec.get("stamps", ())),
            shallow=spec.get("shallow", False),
            evicted=spec.get("ev", False),
            token_status=spec.get("ts", "n/a"),
        )

    def history(self, common: str) -> Any:
        self.calls.append(["history", common])
        spec = self.case.get("histories", {}).get(common, {})
        calls = self.calls

        class _History:
            def __init__(self) -> None:
                self.common = common

            def expand(self, ids: Any) -> dict[str, str]:
                calls.append(["expand", common, list(ids)])
                if spec.get("raise"):
                    raise RuntimeError("the history failed")
                table = spec.get("expand", {})
                return {i: table[i] for i in ids if i in table}

            def fingerprint(self, commit: str) -> str | None:
                calls.append(["fingerprint", common, commit])
                return spec.get("fingerprint", {}).get(commit)

            def blobs(self, commit: str) -> list[str]:
                calls.append(["blobs", common, commit])
                return list(spec.get("blobs", {}).get(commit, []))

            def holds(self, commits: Any) -> set[str]:
                calls.append(["holds", common, list(commits)])
                if spec.get("raise_holds"):
                    raise RuntimeError("the history failed")
                return {c for c in commits if c in spec.get("holds", [])}

        return _History()

    @staticmethod
    def loc(loc: Any) -> list[Any]:
        return [
            loc.cwd,
            loc.state,
            loc.kind,
            loc.root,
            loc.token_status,
            loc.history is not None,
        ]

    def resolve(self, loc: Any, *, strict: bool = False) -> Any:
        from bettermemory.membership_records import Resolution

        self.calls.append(["resolve", self.loc(loc), strict])
        spec = self.case.get("ladder", {}).get("resolve", {}).get(loc.cwd)
        if spec == "raise":
            raise LookupError("the ladder failed")
        if spec is None:
            return Resolution("indeterminate", None, None, "none")
        project, checkout, rule, remint = spec
        return Resolution("silent", project, checkout, rule, remint_token=remint)

    def liveness_plan(self, loc: Any) -> list[Any]:
        self.calls.append(["plan", self.loc(loc)])
        spec = self.case.get("ladder", {}).get("plan", {}).get(loc.cwd, [])
        if spec == "raise":
            raise LookupError("the plan failed")
        out = []
        for kid, path in spec:
            k = self.model.checkout(kid)
            out.append((k, next(v for v in k.views if v.path == path)))
        return out

    def prefetch_declared(self, found: Any, *, beside: Any) -> None:
        self.calls.append(["declared", [self.loc(f) for f in found]])
        beside()

    def prefetch_liveness(self, plan: Any) -> None:
        self.calls.append(["liveness", [[k.id, v.path] for k, v in plan]])


def _live_rows(run: _Run) -> list[Any]:
    return [
        [kid, live.checkout, live.path, getattr(live.history, "common", None)]
        for kid, live in run.live.items()
    ]


def _probed(run: _Run) -> list[Any]:
    return [
        [path, at_root, _probe_spec(p)]
        for (path, at_root), p in sorted(run.probed.items())
    ]


def _run_state(run: _Run, was: list[Any]) -> dict[str, Any]:
    """The run's state after a step, ``probed`` as the entries added or
    changed by it (sorted by key)."""
    return {
        "probed": [p for p in _probed(run) if p not in was],
        "live": _live_rows(run),
        "decided": [
            [r, d.path, d.state, d.project, d.checkout, d.rule, d.recorded]
            for r, d in run.decided.items()
        ],
        "remint": list(run.remint),
        "live_complete": run.live_complete,
    }


def _do_probe(
    run: _Run, store: Store, op: dict[str, Any], marks: dict[str, Any]
) -> Any:
    what = op["op"]
    if what == "probe":
        return _probe_spec(run._probe(op["path"], at_root=op["at_root"]))
    if what == "probe_all":
        run._probe_all([(p, a) for p, a in op["jobs"]])
        return None
    if what == "prefetch":
        run.prefetch()
        return None
    if what == "live_set":
        run._live_set()
        return _live_rows(run)
    if what == "set_live":
        run.live[op["checkout"]] = _Live(op["checkout"], op["path"], None)
        return None
    if what == "location":
        probe = run._probe(op["path"], at_root=True)
        assert probe.capture is not None
        return _Fakes.loc(run._location(probe.capture))
    if what == "resolve":
        probe = run._probe(op["path"], at_root=True)
        assert probe.capture is not None
        res = run._resolve(probe.capture)
        return None if res is None else [res.project, res.checkout, res.rule]
    if what == "live_project":
        return run._live_project(_Live(op["checkout"], "", None))
    if what == "live_root":
        recs = []
        for i, (strong, weak) in enumerate(op["records"]):
            rec = _Record(f"R{i}", "memory", "memories", None, "", "")
            rec.strong, rec.weak = set(strong), set(weak)
            recs.append(rec)
        probe = run._probe(op["root"], at_root=True)
        run._live_root(op["root"], recs, probe)
        return None
    return _do(run, store, op, marks)


def run_probe_case(
    case: dict[str, Any],
    do: Any = None,
    tables_after: tuple[str, ...] = ("live_root",),
) -> dict[str, Any]:
    from bettermemory import location
    from bettermemory import membership_migrate as mm

    import types

    steps_out: list[dict[str, Any]] = []
    with tempfile.TemporaryDirectory() as raw:
        root = Path(raw)
        c = root / "c"
        _made("created", {}, c)
        file = c / "memory.sqlite"
        with _engine():
            store = Store.open(file, keys_dir=c / "keys", allow_rekey=True)
        liveness = case.get("liveness", {})
        saved = (getattr(mm, "os"), location.capture, location.RepositoryHistory)
        try:
            run = _Run(
                store,
                _identity(),
                now=lambda: NOW,
                write_token=case.get("write_token", False),
                strict=case.get("strict", False),
            )
            run.model = Membership(
                store,
                MACHINE,
                liveness=lambda k, v: liveness.get(v.path, "missing"),
                now=lambda: NOW,
            )
            fakes = _Fakes(case, run.model)
            setattr(run.model, "resolve", fakes.resolve)
            setattr(run.model, "_liveness_plan", fakes.liveness_plan)
            setattr(run.model, "prefetch_declared", fakes.prefetch_declared)
            setattr(run.model, "prefetch_liveness", fakes.prefetch_liveness)
            setattr(
                mm,
                "os",
                types.SimpleNamespace(
                    stat=fakes.stat,
                    path=types.SimpleNamespace(
                        realpath=fakes.realpath, basename=saved[0].path.basename
                    ),
                ),
            )
            setattr(location, "capture", fakes.capture)
            setattr(location, "RepositoryHistory", fakes.history)
            marks: dict[str, Any] = {}
            for i, op in enumerate(case["steps"]):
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

                fakes.reads.clear()
                fakes.calls.clear()
                was = _probed(run)
                before = _last_seq(file)
                with fixed(log=log, wall=wall, mint=mint):
                    try:
                        outcome: dict[str, Any] = {
                            "answer": (do or _do_probe)(run, store, op, marks)
                        }
                    except Exception as exc:  # noqa: BLE001 - the class is the record
                        outcome = {"raised": type(exc).__name__}
                fakes.release.set()
                fakes.release = __import__("threading").Event()
                step = {
                    "step": i,
                    "op": op,
                    "log_clock": log.stamps(),
                    "wall_clock": wall.stamps(),
                    "minted": minted,
                    "reads": reads,
                    "outcome": outcome,
                    "machine": sorted(fakes.reads),
                    "calls": list(fakes.calls),
                    "state": _run_state(run, was),
                    "rows": log_rows(file, before),
                }
                if op["op"] in tables_after and (
                    op["op"] == "live_root" or step["rows"]
                ):
                    step["tables"] = _tables(file)
                steps_out.append(step)
        finally:
            for name, value in zip(("os", "capture", "RepositoryHistory"), saved):
                setattr(mm if name == "os" else location, name, value)
            store.close()
    return {
        "case": case["name"],
        **{k: case[k] for k in _CASE_KEYS if k in case},
        "steps": steps_out,
    }


_CASE_KEYS = (
    "write_token",
    "strict",
    "liveness",
    "stat",
    "capture",
    "realpath",
    "histories",
    "ladder",
)


def _repo_cap(root: str, **kw: Any) -> dict[str, Any]:
    return {
        "s": "repo",
        "kind": "primary",
        "root": root,
        "common": root + "/.git",
        "ts": "skipped:policy",
        **kw,
    }


def probe_cases() -> list[dict[str, Any]]:
    folder = {"s": "outside", "kind": "folder", "root": "/folder"}
    return [
        {
            "name": "probes",
            "stat": {
                "/gone": ["FileNotFoundError", "ENOENT"],
                "/eio": ["OSError", "EIO"],
                "/long": ["OSError", "ENAMETOOLONG"],
                "/loop": ["OSError", "ELOOP"],
                "/notdir": ["NotADirectoryError", "ENOTDIR"],
                "/denied": ["PermissionError", "EACCES"],
                "/nul": ["ValueError", None],
            },
            "capture": {
                "/r": _repo_cap("/r"),
                "/r/sub/": _repo_cap("/r"),
                "/r/sub": _repo_cap("/r"),
                "/ind": {"s": "indeterminate"},
                "/ev": _repo_cap("/ev", ev=True),
                "/noroot": {"s": "repo", "kind": "primary"},
                "/emptyroot": {"s": "repo", "kind": "primary", "root": ""},
                "/folder": folder,
                "/plain": {"s": "outside"},
                "/bare": {"s": "outside", "kind": "bare", "root": "/bare"},
                "/boom": "raise",
                "/hang": "hang",
            },
            "realpath": {"/r/sub/": "/r/sub", "/r/sub": "/r/sub"},
            "steps": [
                op("probe", path="/r", at_root=True),
                op("probe", path="/r/", at_root=True),
                op("probe", path="/r", at_root=False),
                op("probe", path="/r/sub/", at_root=True),
                op("probe", path="/r/sub/", at_root=False),
                op("probe", path="/gone", at_root=True),
                op("probe", path="/eio", at_root=True),
                op("probe", path="/long", at_root=True),
                op("probe", path="/loop", at_root=False),
                op("probe", path="/notdir", at_root=True),
                op("probe", path="/denied", at_root=True),
                op("probe", path="/nul", at_root=True),
                op("probe", path="/ind", at_root=True),
                op("probe", path="/ev", at_root=True),
                op("probe", path="/noroot", at_root=True),
                op("probe", path="/emptyroot", at_root=True),
                op("probe", path="/emptyroot", at_root=False),
                op("probe", path="/folder", at_root=True),
                op("probe", path="/plain", at_root=True),
                op("probe", path="/bare", at_root=True),
                op("probe", path="/boom", at_root=True),
                op("probe", path="/boom", at_root=True),
                op("probe", path="/hang", at_root=True),
                op("probe", path="/hang", at_root=True),
            ],
        },
        {
            "name": "probe_all",
            "capture": {
                "/a": _repo_cap("/a"),
                "/b": {"s": "outside"},
                "/c": folder,
                "/boom": "raise",
            },
            "steps": [
                op("probe", path="/a", at_root=False),
                op(
                    "probe_all",
                    jobs=[
                        ["/a/", True],
                        ["/a", True],
                        ["/a//", True],
                        ["/b", False],
                        ["/a", False],
                        ["/c", True],
                        ["/b/", False],
                        ["/boom", True],
                        ["/boom", True],
                    ],
                ),
                op("probe_all", jobs=[]),
                op("probe_all", jobs=[["/a", True], ["/c/", True]]),
            ],
        },
        _prefetch_case("prefetch", {}),
        _prefetch_case("prefetch_plan_raises", {"/r": "raise"}),
        _prefetch_case("prefetch_probe_raises", {}, (memory("R9", '{"cwd": "/q"}'),)),
        {
            "name": "live_set",
            "liveness": {
                "/k1": "live",
                "/k2": "live",
                "/k3": "live",
                "/k4": "live",
                "/k5": "live",
                "/k6/": "live_legacy",
                "/k7": "live",
                "/k8": "live",
            },
            "capture": {
                "/k1": _repo_cap("/k1"),
                "/k3": _repo_cap("/k3"),
                "/k4": {"s": "outside", "kind": "folder", "root": "/k4"},
                "/k5": {"s": "outside"},
                "/k6/": _repo_cap("/k6", common=""),
                "/k7": _repo_cap("/k7"),
                "/k8": _repo_cap("/k8"),
            },
            "realpath": {"/k6/": "/k6"},
            "steps": [
                sql(
                    project("P1", "one"),
                    project("P2", "two"),
                    project("P3", "three", "P1"),
                    *_views(),
                    _checkout_sql("K1", "P1", git_dir="/k1/.git"),
                    _checkout_sql("K2", "P1", legacy=1),
                    _checkout_sql("K3", "P1", machine="M2"),
                    _checkout_sql("K4", "P1"),
                    _checkout_sql("K5", "P1"),
                    _checkout_sql("K6", "P1", kind="linked"),
                    _checkout_sql("K7", "P1", kind="bare"),
                    _checkout_sql("K8", "P3"),
                    _checkout_sql("K9", "P1"),
                ),
                op("set_live", checkout="K8", path="/elsewhere"),
                op("live_set"),
                op("live_set"),
                op("live_project", checkout="K1"),
                op("live_project", checkout="K8"),
                op("live_project", checkout="K9"),
                op("live_project", checkout="K0"),
            ],
        },
        {
            "name": "live_set_raises",
            "liveness": {"/k1": "live", "/k3": "live"},
            "capture": {"/k1": "raise", "/k3": _repo_cap("/k3")},
            "steps": [
                sql(*_views(), _checkout_sql("K1", "P1"), _checkout_sql("K3", "P1")),
                op("live_set"),
                op("live_set"),
            ],
        },
        _live_root_case(),
        {
            "name": "location_written",
            "write_token": True,
            "strict": True,
            "capture": {
                "/r": _repo_cap("/r"),
                "/w": _repo_cap("/w", ts="written"),
                "/f": {
                    **folder,
                    "root": "/f",
                    "common": "/f/.git",
                    "ts": "skipped:policy",
                },
                "/x": _repo_cap("/x"),
            },
            "histories": {},
            "ladder": {
                "resolve": {
                    "/r": ["P1", "K1", "r1", True],
                    "/w": ["P1", None, "r2", True],
                    "/f": [None, "K2", "r3", True],
                    "/x": "raise",
                }
            },
            "steps": [
                op("location", path="/r"),
                op("location", path="/w"),
                op("location", path="/f"),
                op("resolve", path="/r"),
                op("resolve", path="/r"),
                op("resolve", path="/w"),
                op("resolve", path="/f"),
                op("resolve", path="/x"),
            ],
        },
    ]


def _checkout_sql(kid: str, project_id: str, **kw: Any) -> tuple[str, list[Any]]:
    """A checkout row written by hand, as the store writes `_CHECKOUT`."""
    row = {**_CHECKOUT, "id": kid, "project": project_id, **kw}
    columns = list(row)
    values = [
        json.dumps(v) if c.endswith("_json") and v is not None else v
        for c, v in row.items()
    ]
    marks = ", ".join("?" for _ in columns)
    return (f"INSERT INTO checkouts({', '.join(columns)}) VALUES ({marks})", values)


def _views() -> list[tuple[str, list[Any]]]:
    return [
        view("K1", MACHINE, "/k1", 1),
        view("K2", MACHINE, "/k2", 2),
        view("K3", "M2", "/k3x", 3),
        view("K3", MACHINE, "/k3", 4),
        view("K4", MACHINE, "/k4", 5),
        view("K5", MACHINE, "/k5", 6),
        view("K6", MACHINE, "/k6/", 7),
        view("K7", MACHINE, "/k7", 8),
        view("K8", MACHINE, "/k8", 9),
        view("K9", MACHINE, "/k9", 10),
    ]


def _prefetch_case(
    name: str, plan_raises: dict[str, str], extra: tuple[Any, ...] = ()
) -> dict[str, Any]:
    """A prefetch over records whose live root and cwd are spelled only
    otherwise than their normal form (`/r/`, `/r//`; `/c/`, `/c//`), so a
    prefetch that looks a probe up by the raw spelling misses them."""
    plan: dict[str, Any] = {"/r": [["K1", "/k1"]], "/c": [["K4", "/k4"], ["K1", "/k1"]]}
    plan.update(plan_raises)
    return {
        "name": name,
        "liveness": {"/k1": "live", "/r": "live", "/k9": "live_legacy"},
        "capture": {
            "/r": _repo_cap("/r"),
            "/s": {"s": "outside"},
            "/c": {"s": "outside", "kind": "folder", "root": "/c"},
            "/k1": _repo_cap("/k1"),
            "/k9": _repo_cap("/k9"),
            "/q": "raise",
        },
        "realpath": {},
        "ladder": {"plan": plan},
        "steps": [
            sql(
                memory("R1", '{"worktree_root": "/s/", "cwd": "/x"}'),
                memory("R2", '{"worktree_root": "/r/"}'),
                memory("R3", '{"worktree_root": "/r//", "cwd": "/c"}'),
                memory("R4", '{"worktree_root": "  ", "cwd": "/c/"}'),
                memory("R5", '{"cwd": "/d"}'),
                memory("R6", '{"worktree_root": 7, "cwd": "/e"}'),
                memory("R7", '{"cwd": "  "}'),
                memory("R8", "not json"),
                tombstone("T1", '{"worktree_root": "/t"}'),
                episode("E1", '{"cwd": "/c//"}'),
                *extra,
                *_views(),
                _checkout_sql("K1", "P1"),
                _checkout_sql("K2", "P1", legacy=1),
                _checkout_sql("K3", "P1", machine="M2"),
                _checkout_sql("K4", "P1"),
                _checkout_sql("K9", "P1", kind="linked"),
            ),
            op("prefetch"),
            op("prefetch"),
        ],
    }


def _live_root_case() -> dict[str, Any]:
    abbrev = FULL[:7]
    return {
        "name": "live_root",
        "capture": {
            "/fold": {
                "s": "outside",
                "kind": "folder",
                "root": "/fold",
                "common": "/fold/.git",
            },
            "/nores": _repo_cap("/nores"),
            "/r": _repo_cap("/r"),
            "/r2": _repo_cap("/r2"),
            "/r3": _repo_cap("/r3"),
            "/bad": _repo_cap("/bad"),
            "/exp": _repo_cap("/exp"),
            "/nocommon": _repo_cap("/nocommon", common=None),
        },
        "stat": {"/gone": ["FileNotFoundError", "ENOENT"]},
        "histories": {
            "/r/.git": {
                "expand": {FULL: FULL, abbrev: OTHER, "beef": "beef" * 10},
                "fingerprint": {FULL: "fp-full"},
                "blobs": {FULL: ["b2", "b1", "b2"], OTHER: ["b3"]},
            },
            "/r3/.git": {"expand": {FULL: FULL}},
            "/bad/.git": {"expand": {abbrev: abbrev}},
            "/exp/.git": {"raise": True},
        },
        "ladder": {
            "resolve": {
                "/fold": ["P1", "K1", "folder", True],
                "/nores": [None, None, "none", False],
                "/r": ["P3", "K2", "found", False],
                "/r2": ["P2", "K3", "token", True],
                "/r3": ["P1", "K9", "moved", False],
                "/bad": ["P1", "K4", "found", False],
                "/exp": ["P1", "K5", "found", False],
                "/nocommon": ["P2", "K6", "found", False],
            }
        },
        "steps": [
            sql(
                project("P1", "one"), project("P2", "two"), project("P3", "three", "P1")
            ),
            op("live_root", root="/gone", records=[[[FULL], []]]),
            op("live_root", root="/nores", records=[]),
            op("live_root", root="/fold", records=[[[FULL], []]]),
            op(
                "live_root",
                root="/r",
                records=[[[FULL, abbrev], ["beef"]], [[], [abbrev, "dead"]], [[], []]],
            ),
            op("live_root", root="/r2", records=[[[], []]]),
            op("set_live", checkout="K9", path="/old"),
            op("set_live", checkout="K7", path="/seven"),
            op("live_root", root="/r3", records=[[[FULL], []]]),
            op("live_root", root="/r3/", records=[[[FULL], []]]),
            op("live_root", root="/nocommon", records=[[[FULL], []]]),
            op("live_root", root="/bad", records=[[[abbrev], []]]),
            op("live_root", root="/exp", records=[[[FULL], []]]),
        ],
    }


def generate_probe() -> dict[str, bytes]:
    lines: list[dict[str, Any]] = [
        {
            "fixture": "membership_migrate_probe",
            "engine_version": ENGINE,
            "store_id": STORE_ID,
            "pragmas": list(PRAGMAS),
            "machine": MACHINE,
            "now": isoformat_utc(NOW),
        }
    ]
    with world():
        lines += _fs_rows()
        runs = [run_probe_case(c) for c in probe_cases()]
        with tempfile.TemporaryDirectory() as raw:
            c = Path(raw) / "c"
            _made("created", {}, c)
            with _engine():
                store = Store.open(
                    c / "memory.sqlite", keys_dir=c / "keys", allow_rekey=True
                )
            try:
                lines[0]["opened"] = state(c, Path(raw))
            finally:
                store.close()
    lines += runs
    text = "".join(
        json.dumps(line, sort_keys=True, ensure_ascii=True, separators=(",", ":"))
        + "\n"
        for line in lines
    )
    return {"membership_migrate_probe.jsonl": text.encode("ascii")}


# -- unit 3a: the gone roots and the mints ------------------------------------------------------
#
# ``membership_migrate_roots.jsonl``: runs made as the probe file's are
# (`run_probe_case`, the same machine, histories and ladder stubs, a
# history now also answering ``holds`` from its ``holds`` list), with
# six ops of their own:
#
# - ``gone_root``: `_gone_root(root, recs, state, run._prior(),
#   run._moves())`, a record being ``[first, last, strong, weak, repo]``
#   (``_Record("R<i>", "memory", "memories", {"repo": repo} or None,
#   first, last)`` with its commit sets), answered by the decision it set
#   as ``[path, state, project, checkout, rule, recorded, held items,
#   asks, near items, apart]``;
# - ``split_live``: `_split_live(root, recs, run._probe(root,
#   at_root=True))`, answered by the ids it keeps and the ids it tells
#   apart;
# - ``apart_root``: `_apart_root(root, recs, besides, run._decisions())`,
#   answered by the decision;
# - ``mint``, ``legacy_checkout``, ``prior_view``: the writers called
#   alone, a checkout's remotes given as a list, ``beneath`` where given.
#
# Each step records what a probe step records, and after each of them
# that committed a log row the membership tables (every membership write
# commits one, so a step without one leaves them as they were). The
# ``carrier`` case's local keys (an absolute path, a ``file://`` URL, a
# path relative to the root) are resolved by the real ``realpath`` under
# top-level folders no host has (``/bm-absent``, ``/sibling``), so each is
# its own path on every POSIX host; every other key is hosted and reads no
# file system. A case's live checkouts are this machine's primary
# checkouts whose one view the liveness reads live and whose capture is a
# repository at that view (history ``<path>/.git``) or a folder (none).

ABBREV = FULL[:7]
THIRD = "abcdefabcdefabcdefabcdefabcdefabcdefabcd"
LONG = "0123456789abcdef" * 4
ROOT_WRITES = (
    "gone_root",
    "apart_root",
    "mint",
    "legacy_checkout",
    "prior_view",
)


def _decision(d: _Decision) -> list[Any]:
    return [
        d.path,
        d.state,
        d.project,
        d.checkout,
        d.rule,
        d.recorded,
        [list(i) for i in d.held.items()],
        d.asks,
        [[k, list(keys)] for k, keys in d.near.items()],
        d.apart,
    ]


def _do_roots(
    run: _Run, store: Store, op: dict[str, Any], marks: dict[str, Any]
) -> Any:
    what = op["op"]
    recs = []
    for i, (first, last, strong, weak, repo) in enumerate(op.get("records", ())):
        origin = None if repo is None else {"repo": repo}
        rec = _Record(f"R{i}", "memory", "memories", origin, first, last)
        rec.strong, rec.weak = set(strong), set(weak)
        recs.append(rec)
    if what == "split_live":
        probe = run._probe(op["root"], at_root=True)
        here, others = run._split_live(op["root"], recs, probe)
        groups = run._groups(op["root"], others)
        return [[r.id for r in here], [[r.id for r in g] for g in groups]]
    if what == "apart_root":
        root, besides = op["root"], op["besides"]
        return _decision(run._apart_root(root, recs, besides, run._decisions()))
    if what == "gone_root":
        run._gone_root(op["root"], recs, op["state"], run._prior(), run._moves())
        return _decision(run.decided[op["root"]])
    if what == "mint":
        return run._mint(op["name"], reason=op["reason"], provisional=op["provisional"])
    if what == "legacy_checkout":
        return run._legacy_checkout(
            op["project"],
            op["path"],
            op["rule"],
            op["remotes"],
            op["first"],
            op["last"],
            beneath=op.get("beneath", False),
        )
    if what == "prior_view":
        run._prior_view(
            op["checkout"], op["path"], op["first"], op["last"], op["moved"]
        )
        return None
    return _do_probe(run, store, op, marks)


def gone(root: str, *records: list[Any], state: str = "gone") -> dict[str, Any]:
    return op("gone_root", root=root, state=state, records=list(records))


def rec(
    strong: list[str] = [],  # noqa: B006 - never mutated
    weak: list[str] = [],  # noqa: B006 - never mutated
    repo: str | None = None,
    first: str = "f1",
    last: str = "l1",
) -> list[Any]:
    return [first, last, strong, weak, repo]


def remote(project_id: str, key: str) -> tuple[str, list[Any]]:
    return (
        "INSERT INTO project_remotes(project, remote_key) VALUES (?, ?)",
        [project_id, key],
    )


def _world(
    name: str,
    live: list[tuple[str, str, str, list[str] | None]],
    projects: list[tuple[str, str, str | None]],
    extra: list[tuple[str, list[Any]]],
    steps: list[dict[str, Any]],
    named: dict[str, tuple[list[str], list[str]]] | None = None,
) -> dict[str, Any]:
    """A case whose live checkouts are ``(kid, project, path, holds)``,
    ``holds`` None for a folder (no history); `named` gives, by path, the
    keys of a repository's main remote and those of its others."""
    capture: dict[str, Any] = {}
    histories: dict[str, Any] = {}
    statements: list[tuple[str, list[Any]]] = [
        project(pid, pname, merged) for pid, pname, merged in projects
    ]
    for n, (kid, pid, path, holds) in enumerate(live):
        statements.append(_checkout_sql(kid, pid))
        statements.append(view(kid, MACHINE, path, 10 + n))
        if holds is None:
            capture[path] = {"s": "outside", "kind": "folder", "root": path}
        else:
            main, others = (named or {}).get(path, ([], []))
            keys = {"remotes": main + others} if main or others else {}
            if others:
                keys["others"] = others
            capture[path] = _repo_cap(path, **keys)
            histories[path + "/.git"] = {"holds": holds}
    return {
        "name": name,
        "liveness": {path: "live" for _, _, path, _ in live},
        "capture": capture,
        "histories": histories,
        "steps": [sql(*statements, *extra), *steps],
    }


def _holds_raise() -> dict[str, Any]:
    """A gone root whose second live checkout's history raises at
    `holds`: the holders' reading ends there, and nothing is decided."""
    case = _world(
        "holds_raise",
        [("K1", "P1", "/a", [FULL]), ("K2", "P2", "/b", [FULL])],
        [("P1", "one", None), ("P2", "two", None)],
        [],
        [gone("/g", rec([FULL], [OTHER])), gone("/h", rec([], [OTHER]))],
    )
    case["histories"]["/b/.git"]["raise_holds"] = True
    return case


def _born(day: int) -> int:
    """A time on a day of January 2026, in ns."""
    at = datetime(2026, 1, day, 12, 30, 15, 250_000, tzinfo=timezone.utc)
    return int(at.timestamp()) * 1_000_000_000 + 250_000_000


def _on(day: int, **kw: Any) -> list[Any]:
    return rec(first=f"2026-01-{day:02}T12:30:15.100Z", **kw)


def _dated_case() -> dict[str, Any]:
    """Repositories whose git directory's age is known: what one no older
    than a record says of it (`_told_apart`, `_made_at`)."""
    gh = "https://github.com/acme/"
    seven = OTHER[:7]

    def split(root: str, *records: list[Any]) -> dict[str, Any]:
        return op("split_live", root=root, records=list(records))

    def stamp(name: str, at: int) -> list[Any]:
        return [name, 5, at, 6, 7]

    repo = {"head": THIRD, "remotes": ["github.com/acme/new"]}
    older = [_on(5), _on(9, repo=gh + "old"), _on(11, repo=gh + "old"), _on(12)]
    lacks = [_on(5, strong=[FULL]), _on(11, strong=[FULL])]
    return {
        "name": "dated",
        "capture": {
            "/born": _repo_cap("/born", key=["1", "2", str(_born(10))], **repo),
            "/kept": _repo_cap(
                "/kept",
                key=["1", "2", str(_born(20))],
                stamps=[
                    stamp("description", _born(11)),
                    stamp("info/exclude", _born(9)),
                ],
                **repo,
            ),
            "/undated": _repo_cap(
                "/undated",
                key=["1", "2", None],
                stamps=[stamp("description", 1_000_000_000)],
                **repo,
            ),
            "/after": _repo_cap("/after", key=["1", "2", str(10**30)], **repo),
            "/linked": _repo_cap(
                "/linked",
                key=["1", "2", str(_born(10))],
                ckey=["1", "3", str(_born(3))],
                **{**repo, "kind": "linked"},
            ),
        },
        "histories": {
            f"/{root}/.git": {"holds": [THIRD, OTHER, seven, seven[:6]]}
            for root in ("born", "kept", "undated", "after", "linked")
        },
        "steps": [
            *(split(root, *older) for root in ("/born", "/kept", "/undated", "/after")),
            *(split(root, *lacks) for root in ("/born", "/undated", "/linked")),
            # Told by the second, whatever its fraction.
            split("/born", _on(10, repo=gh + "old"), _on(9, repo=gh + "old")),
            split("/born", _on(11, repo=gh + "old", strong=[FULL])),
            split("/born", _on(12), _on(5, strong=[FULL]), _on(6), _on(11, repo=gh)),
            split("/linked", _on(5, repo=gh + "old"), _on(2)),
            split("/linked", _on(5, repo=gh + "old"), _on(2, strong=[FULL])),
            split("/linked", _on(5, repo=gh + "old", strong=[FULL]), _on(6), _on(2)),
            split("/linked", _on(11, repo=gh + "old", strong=[FULL])),
            split("/born", _on(1, repo="git@work:Acme/new.git"), _on(2, repo=gh + "x")),
            split("/born", _on(1, repo="git@work:new"), _on(2, repo="/local/acme/new")),
            split("/born", _on(1, repo=gh + "a", weak=[seven])),
            split("/born", _on(1, repo=gh + "a", weak=[seven[:6]])),
            split(
                "/born",
                _on(3, repo=gh + "two"),
                _on(1),
                _on(2, repo=gh + "one", weak=[LONG]),
                _on(4),
                _on(6, repo=gh + "was", strong=[LONG]),
                _on(5, repo="git@work:acme/two"),
                _on(7),
                _on(9, repo=gh + "three"),
                _on(8, repo=gh + "new"),
            ),
            split(
                "/born",
                _on(1, repo=gh + "one", weak=[LONG]),
                _on(2, repo=gh + "two", weak=[FULL]),
                _on(3, repo=gh + "both", weak=[FULL, LONG]),
                _on(4, repo=gh + "short", weak=[LONG[:6]]),
            ),
        ],
    }


def _split_case() -> dict[str, Any]:
    """Live repositories and the records at their roots: each way
    `_split_live` answers with no question asked of the history, and each way
    `_told_apart` tells a record."""
    gh = "https://github.com/acme/"

    def split(root: str, *records: list[Any]) -> dict[str, Any]:
        return op("split_live", root=root, records=list(records))

    def on(day: int, **kw: Any) -> list[Any]:
        return rec(first=f"f{day}", **kw)

    remotes = ["github.com/acme/new", "github.com/acme/up"]
    repo = {"head": THIRD, "remotes": remotes}
    return {
        "name": "split",
        "capture": {
            "/f": {"s": "outside", "kind": "folder", "root": "/f"},
            "/nocommon": _repo_cap("/nocommon", common=None),
            "/r": _repo_cap("/r", **repo),
            "/mute": _repo_cap("/mute", **repo),
            "/shallow": _repo_cap("/shallow", shallow=True, **repo),
            "/unborn": _repo_cap("/unborn"),
            "/raises": _repo_cap("/raises", **repo),
        },
        "stat": {"/gone": ["FileNotFoundError", "ENOENT"]},
        "histories": {
            "/r/.git": {"holds": [THIRD, OTHER, ABBREV]},
            "/shallow/.git": {"holds": [THIRD]},
            "/raises/.git": {"raise_holds": True},
        },
        "steps": [
            split("/gone", on(1, repo=gh + "old")),
            split("/f", on(1, repo=gh + "old", strong=[FULL])),
            split("/nocommon", on(1, repo=gh + "old")),
            split("/r"),
            split("/r", on(1, repo=gh + "new"), on(2, repo=gh + "UP.git"), on(3)),
            split("/r", on(1, repo=gh + "old"), on(1), on(2), on(3, repo=gh + "new")),
            split("/r", on(1, repo=gh + "old"), on(2, repo=gh + "old", weak=[OTHER])),
            split("/r", on(1, repo=gh + "x", strong=[ABBREV]), on(2, repo=gh + "old")),
            split("/r", on(1), on(2, strong=[FULL]), on(3, weak=[FULL]), on(4)),
            split("/r", on(1, strong=["abcd1234"]), on(2, strong=[LONG])),
            split("/r", on(1, strong=[FULL, OTHER])),
            split("/mute", on(1, repo=gh + "old", strong=[FULL])),
            split("/shallow", on(1, strong=[FULL]), on(2, repo=gh + "old")),
            split("/shallow", on(1, strong=[FULL])),
            split("/unborn", on(1, repo=gh + "old"), on(2)),
            split("/raises", on(1, repo=gh + "old")),
        ],
    }


def _apart_cases() -> list[dict[str, Any]]:
    gh = "https://github.com/acme/"

    def apart(
        root: str, *records: list[Any], besides: str | None = None
    ) -> dict[str, Any]:
        return op("apart_root", root=root, besides=besides, records=list(records))

    def decided(path: str, project_id: Any, state: str, **kw: Any) -> dict[str, Any]:
        return {"path": path, "project": project_id, "state": state, **kw}

    return [
        _world(
            "apart_earlier",
            [("K1", "P1", "/r", [OTHER])],
            [("P1", "new", None), ("P2", "old", None), ("P3", "gone", "P2")],
            [
                remote("P1", "github.com/acme/new"),
                remote("P2", "github.com/acme/old"),
                _checkout_sql("K2", "P3"),
                _checkout_sql("K3", "P2", kind="unresolved"),
                view("K2", MACHINE, "/v", 3),
                view("K1", MACHINE, "/v", 9),
                _checkout_sql("K4", "P4", remotes_json=["github.com/acme/kept"]),
                project("P4", "bare", None),
                view("K4", MACHINE, "/v", 2),
                view("K3", MACHINE, "/u", 4),
                logged(
                    "membership_migrated",
                    {
                        "machine": MACHINE,
                        "roots": [
                            decided("/r/", "P3", "live", checkout="K7", rule="live:x"),
                            decided("/r", "P1", "live", checkout="K1", rule="live:y"),
                            decided("/s", "P2", "replaced", checkout=5, rule="none"),
                            decided("/s", 7, "replaced"),
                            decided("/s", "P1", "live", checkout="K1"),
                        ],
                    },
                ),
            ],
            [
                apart("/r", rec(repo=gh + "old"), besides="P1"),
                apart("/r", rec(repo=gh + "old")),
                apart("/r", rec([FULL]), besides="P1"),
                apart("/s", rec(repo=gh + "old"), besides="P1"),
                apart("/v", rec(repo=gh + "old"), besides="P1"),
                apart("/v", rec(), besides="P1"),
                apart("/u", rec(repo=gh + "old"), besides="P1"),
                # By the checkout's own remote, or the same name elsewhere.
                apart("/v", rec(repo=gh + "kept"), besides="P1"),
                apart("/v", rec(repo="git@work:acme/old"), besides="P1"),
                apart("/v", rec(repo=gh + "unknown"), besides="P1"),
            ],
        ),
        _world(
            "apart_placed",
            [("K1", "P1", "/r", [OTHER]), ("K2", "P2", "/moved", [FULL])],
            [("P1", "new", None), ("P2", "old", None)],
            [
                remote("P1", "github.com/acme/new"),
                remote("P2", "github.com/acme/old"),
                view("K1", MACHINE, "/other", 5),
                view("K1", "M2", "/fresh", 6),
            ],
            [
                apart("/r", rec([FULL], [], gh + "old"), besides="P1"),
                apart("/r", rec(repo=gh + "gone", first="f0"), besides="P1"),
                apart("/r", rec([LONG], first="f3", last="l9"), rec(), besides="P1"),
                apart("/other", rec(repo=gh + "old"), besides="P1"),
                apart("/fresh", rec(repo=gh + "lost"), besides="P1"),
                op(
                    "legacy_checkout",
                    project="P1",
                    path="/r",
                    rule="none",
                    remotes=[],
                    first="f",
                    last="l",
                    beneath=True,
                ),
            ],
        ),
    ]


def roots_cases() -> list[dict[str, Any]]:
    gh = "https://github.com/acme/"
    return [
        _world(
            "prior",
            [],
            [("P1", "one", None), ("P2", "two", "P1")],
            [
                logged(
                    "membership_migrated",
                    {
                        "machine": MACHINE,
                        "roots": [
                            {
                                "path": "/was_live/",
                                "state": "live",
                                "project": "P2",
                                "checkout": "K7",
                                "rule": "live:found",
                            },
                            {
                                "path": "/was_gone",
                                "state": "gone",
                                "project": "P1",
                                "checkout": 5,
                                "rule": "lineage",
                            },
                            {"path": "/no_rule", "state": "replaced", "project": "P2"},
                            {
                                "path": "/odd_rule",
                                "project": "P1",
                                "rule": [1, 2.5, None],
                            },
                            {"path": "/no_project", "state": "gone", "rule": "lineage"},
                            {"path": "/int_project", "project": 7, "checkout": "K1"},
                        ],
                    },
                ),
                logged(
                    "membership_migrated",
                    {"machine": "M2", "roots": [{"path": "/other", "project": "P1"}]},
                ),
            ],
            [
                gone(
                    "/was_live", rec(first="f2", last="l2"), rec(first="f1", last="l3")
                ),
                gone("/was_gone", state="replaced"),
                gone("/no_rule"),
                gone("/odd_rule"),
                gone("/no_project", rec(first="f9", last="l0")),
                gone("/other"),
            ],
        ),
        _world(
            "views",
            [],
            [("P1", "one", None), ("P2", "two", "P1")],
            [
                _checkout_sql("K1", "P2"),
                _checkout_sql("K2", "P1", kind="unresolved"),
                _checkout_sql("K3", "P1"),
                view("K1", MACHINE, "/kv", 3),
                view("K1", MACHINE, "/kvp", 6),
                view("K2", MACHINE, "/ku", 4),
                view("K3", "M2", "/ku", 5),
                logged(
                    "membership_migrated",
                    {"machine": MACHINE, "roots": [{"path": "/kvp", "project": "P1"}]},
                ),
            ],
            [
                gone("/kvp", rec()),
                gone("/kv"),
                gone("/ku", state="replaced"),
            ],
        ),
        _world(
            "moves",
            [("K1", "P1", "/new", []), ("K2", "P2", "/two", [])],
            [("P1", "one", None), ("P2", "two", None)],
            [
                view("K1", MACHINE, "/seen/", 7),
                view("K1", "M2", "/m2", -2),
                logged("memory_put", put("A", "/old")),
                logged("memory_put", put("A", "/new")),
                logged("memory_put", put("B", "/old/")),
                logged("memory_put", put("B", "/new")),
                logged("memory_put", put("C", "/split")),
                logged("memory_put", put("C", "/new")),
                logged("memory_put", put("D", "/split")),
                logged("memory_put", put("D", "/two")),
                logged("memory_put", put("E", "/seen")),
                logged("memory_put", put("E", "/new")),
                logged("memory_put", put("F", "/m2")),
                logged("memory_put", put("F", "/new")),
                logged("memory_put", put("G", "/old3")),
                logged("memory_put", put("G", "/decided")),
            ],
            [
                gone("/old", rec(first="f3", last="l3"), rec(first="f2", last="l4")),
                gone("/seen", rec()),
                gone("/m2"),
                gone("/split", rec()),
                op(
                    "decide",
                    path="/decided",
                    state="live",
                    project="P2",
                    checkout="K2",
                    rule="live:found",
                    recorded=0,
                    held=[],
                ),
                gone("/old3", state="replaced"),
            ],
        ),
        _world(
            "lineage",
            [
                ("K1", "P1", "/a", [FULL, ABBREV]),
                ("K2", "P2", "/x/app", [OTHER]),
                ("K3", "P3", "/c", None),
                ("K4", "P4", "/d", [FULL, LONG]),
                ("K5", "P5", "/e", [THIRD]),
            ],
            [
                ("P1", "one", None),
                ("P2", "two", None),
                ("P3", "three", None),
                ("P4", "four", None),
                ("P5", "five", "P1"),
            ],
            [remote("P1", "github.com/acme/one"), remote("P4", "github.com/acme/four")],
            [
                gone("/g1", rec([ABBREV], ["dead"])),
                gone("/y/app", rec([], [OTHER])),
                gone("/y/other", rec([], [OTHER, "beef"])),
                gone("/both", rec([FULL, LONG, "abcd1234"], [OTHER])),
                gone("/filter", rec([FULL], [], gh + "one")),
                gone("/cited", rec([THIRD], [OTHER])),
            ],
            {"/a": (["github.com/acme/one"], []), "/d": (["github.com/acme/four"], [])},
        ),
        _world(
            "remote",
            [("K1", "P1", "/a", []), ("K2", "P2", "/b", [])],
            [("P1", "one", None), ("P2", "two", None), ("P3", "three", None)],
            [
                remote("P1", "github.com/acme/b"),
                remote("P2", "github.com/acme/b"),
                remote("P2", "github.com/acme/c"),
                remote("P3", "github.com/acme/d"),
            ],
            [
                gone("/r1", rec(repo=gh + "c"), rec(repo=gh + "d")),
                gone(
                    "/r3", rec(repo=gh + "new"), rec(repo="git@github.com:acme/b.git")
                ),
                gone("/r4", rec([FULL, "abcd"], [], gh + "c")),
                gone("/r5", rec([], ["beef"], gh + "c")),
                gone("/r6", rec(repo=gh + "c"), rec(first="f0"), rec(repo="  ")),
            ],
            {
                "/a": (["github.com/acme/b"], []),
                "/b": (["github.com/acme/b"], ["github.com/acme/c"]),
            },
        ),
        _world(
            "main",
            [
                ("K1", "P1", "/app", [FULL]),
                ("K2", "P2", "/fork", [OTHER]),
                ("K3", "P3", "/clone", []),
                ("K4", "P4", "/twin", []),
                ("K5", "P4", "/twin2", []),
                ("K6", "P5", "/folder", None),
            ],
            [
                ("P1", "app", None),
                ("P2", "fork", None),
                ("P3", "clone", None),
                ("P4", "twin", None),
                ("P5", "folder", None),
                ("P6", "left", None),
                ("P7", "partly", "P4"),
            ],
            [
                remote("P1", "github.com/acme/app"),
                remote("P1", "github.com/acme/starter"),
                remote("P2", "github.com/acme/fork"),
                remote("P2", "github.com/acme/starter"),
                remote("P3", "github.com/acme/clone"),
                remote("P4", "github.com/acme/twin"),
                remote("P5", "github.com/acme/none"),
                remote("P6", "github.com/acme/left"),
                _checkout_sql("K7", "P6", legacy=1),
                view("K7", MACHINE, "/was", 3),
            ],
            [
                # The address two name beside their own: apart from both.
                gone("/s1", rec(repo=gh + "starter")),
                # A second folder of that address: with the first.
                gone("/s2", rec(repo=gh + "starter")),
                # With a commit one of them holds, verified and cited.
                gone("/s3", rec([FULL], [], gh + "starter")),
                gone("/s4", rec([], [OTHER], gh + "starter")),
                # A main address, written other ways.
                gone("/c1", rec(repo=gh + "clone")),
                gone("/c2", rec(repo="git@GitHub.com:acme/clone.git")),
                gone("/c3", rec(repo="https://me:x@github.com/acme/clone.git/")),
                # Two checkouts of one project at it.
                gone("/t", rec(repo=gh + "twin")),
                # A folder is at no address, whatever its project's rows say.
                gone("/n", rec(repo=gh + "none")),
                # The project another import left there.
                gone("/l", rec(repo=gh + "left")),
                gone("/l2", rec([THIRD], [], gh + "left")),
                # No address, and a verified commit one holds.
                gone("/v", rec([OTHER])),
                gone("/v2", rec([OTHER], [], gh + "elsewhere")),
                gone("/e", rec()),
            ],
            {
                "/app": (["github.com/acme/app"], ["github.com/acme/starter"]),
                "/fork": (["github.com/acme/fork"], ["github.com/acme/starter"]),
                "/clone": (["github.com/acme/clone"], ["github.com/acme/app"]),
                "/twin": (["github.com/acme/twin"], []),
                "/twin2": (["github.com/acme/twin"], ["github.com/acme/starter"]),
            },
        ),
        _world(
            "away",
            [("K1", "P1", "/renamed", []), ("K2", "P2", "/live", [])],
            [
                ("P1", "renamed", None),
                ("P2", "live", None),
                ("P3", "original", None),
                ("P4", "fork", None),
                ("P5", "twin", None),
                ("P6", "twin2", None),
            ],
            [
                # Named before, by a repository that has another address now.
                remote("P1", "github.com/acme/old"),
                remote("P2", "github.com/acme/live"),
                # Seen by 9, their folders away.
                *(
                    _checkout_sql(
                        k, p, remotes_json=[f"github.com/acme/{n}" for n in ns]
                    )
                    for k, p, ns in (
                        ("K3", "P3", ["original"]),
                        ("K4", "P4", ["fork", "original"]),
                        ("K5", "P4", ["fork"]),
                        ("K6", "P5", ["twins"]),
                        ("K7", "P6", ["twins"]),
                        ("K8", "P6", ["live"]),
                        ("K9", "P6", ["kit", "live"]),
                    )
                ),
            ],
            [
                gone("/o1", rec(repo=gh + "old")),
                gone("/a1", rec(repo=gh + "original")),
                gone("/a2", rec([FULL], [], gh + "original")),
                gone("/f1", rec(repo=gh + "fork")),
                gone("/t1", rec(repo=gh + "twins")),
                gone("/t2", rec(repo=gh + "twins")),
                gone("/l1", rec(repo=gh + "live")),
                gone("/k1", rec(repo=gh + "kit")),
                gone("/k2", rec(repo=gh + "kit"), rec(repo=gh + "live")),
                gone("/n1", rec()),
            ],
            {
                "/renamed": (["github.com/acme/new"], []),
                "/live": (["github.com/acme/live"], []),
            },
        ),
        _world(
            "carrier",
            [("K1", "P1", "/a", []), ("K2", "P2", "/b", [])],
            [("P1", "one", None), ("P2", "two", None)],
            [remote("P1", "github.com/acme/b"), remote("P1", "local:/bm-absent/repo")],
            [
                gone("/r", rec(repo=gh + "b")),
                gone("/rl", rec(repo="/bm-absent/repo")),
                gone(
                    "/rf",
                    rec(repo="file:///bm-absent/other"),
                    rec(repo="../sibling"),
                ),
            ],
            {"/a": (["github.com/acme/b", "local:/bm-absent/repo"], [])},
        ),
        _world(
            "asks",
            [("K1", "P1", "/x/app", [OTHER]), ("K2", "P2", "/b", [OTHER])],
            [("P1", "one", None), ("P2", "two", None)],
            [],
            [gone("/y/app", rec([], [OTHER]))],
        ),
        _holds_raise(),
        _world(
            "writers",
            [],
            [("P1", "one", None)],
            [_checkout_sql("K1", "P1"), view("K1", MACHINE, "/v/", 4)],
            [
                op("mint", name="n", reason="why", provisional=None),
                op("mint", name="", reason="r", provisional="x"),
                op(
                    "legacy_checkout",
                    project="P1",
                    path="/p",
                    rule="none",
                    remotes=["b", "a", "b"],
                    first="f",
                    last="l",
                ),
                op(
                    "prior_view", checkout="K1", path="/v", first="f", last="l", moved=0
                ),
                op(
                    "prior_view", checkout="K1", path="/w", first="f", last="l", moved=3
                ),
                op(
                    "prior_view", checkout="K2", path="/w", first="f", last="l", moved=1
                ),
            ],
        ),
        _world(
            "unviewed",
            [],
            [("P1", "one", None)],
            [_checkout_sql("K1", "P1")],
            [
                op(
                    "prior_view", checkout="K1", path="/w", first="f", last="l", moved=1
                ),
            ],
        ),
        _split_case(),
        _dated_case(),
        *_apart_cases(),
    ]


def generate_roots() -> dict[str, bytes]:
    lines: list[dict[str, Any]] = [
        {
            "fixture": "membership_migrate_roots",
            "engine_version": ENGINE,
            "store_id": STORE_ID,
            "pragmas": list(PRAGMAS),
            "machine": MACHINE,
            "now": isoformat_utc(NOW),
        }
    ]
    with world():
        runs = [run_probe_case(c, _do_roots, ROOT_WRITES) for c in roots_cases()]
        with tempfile.TemporaryDirectory() as raw:
            c = Path(raw) / "c"
            _made("created", {}, c)
            with _engine():
                store = Store.open(
                    c / "memory.sqlite", keys_dir=c / "keys", allow_rekey=True
                )
            try:
                lines[0]["opened"] = state(c, Path(raw))
            finally:
                store.close()
    lines += runs
    text = "".join(
        json.dumps(line, sort_keys=True, ensure_ascii=True, separators=(",", ":"))
        + "\n"
        for line in lines
    )
    return {"membership_migrate_roots.jsonl": text.encode("ascii")}
