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
from bettermemory.membership_migrate import _Decision, _Record, _Run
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
