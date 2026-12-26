"""Fixture: old usage emptied by the owner's writing open
(``store_usage.jsonl``, `store_usage.empty_some`).

The native build empties the same rows and signs the same ``emptied`` row
(``native/``, `store::usage`). Each case starts from a base of
``store_bases.json`` bound to its file, then rows of old usage, checks and
repetitions laid into its log as the chain signs them (``recipe``, SQL and
the head file), and is opened by its owner, twice, with every
clock fixed: the log's (``log_clock``) and the wall clock an open reads once
for the age of the rows (``wall_clock``). Recorded: each row's seq and
payload where the open changed it or added it, the ``emptied`` row whole,
the three values of meta it moves, and what `log_verify` says after.

POSIX only: the key ring binds a store by its resolved path.
"""

from __future__ import annotations

import json
import sqlite3
import tempfile
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

from bettermemory import log as blog
from bettermemory import store_usage
from bettermemory.store import Store

from ._common import jsonl
from ._fixed import Ticker, fixed
from .gen_log import STORE_ID
from .gen_store_files import load_bases, rebuild
from .gen_store_open import ENGINE, _engine, _made, setup
from .gen_store_open_upkeep import BIND, LOG0, LOG_STEP

#: When the planted rows were written, and when the store is opened.
OLD = "2027-01-02T03:04:05.000000Z"
OPENED = datetime(2028, 1, 1, tzinfo=timezone.utc)
#: What the emptying moves in meta.
META = ("min_reader_revision", "min_writer_revision", store_usage.EMPTIED_TO_KEY)


def _rows(case: Path) -> list[list[Any]]:
    conn = sqlite3.connect(case / "memory.sqlite")
    try:
        return [
            list(r)
            for r in conn.execute(
                "SELECT seq, ts, session, kind, payload, mac FROM log ORDER BY seq"
            )
        ]
    finally:
        conn.close()


def _put_of(bases: dict[str, Any]) -> dict[str, Any]:
    """The payload of the base's last put of a memory."""
    with tempfile.TemporaryDirectory() as raw:
        rebuild(bases["intact"], Path(raw) / "c")
        puts = [r for r in _rows(Path(raw) / "c") if r[3] == "memory_put"]
    return json.loads(puts[-1][4])


def _planted(bases: dict[str, Any], rows: list[tuple[Any, ...]]) -> list[Any]:
    """The ops that lay `rows` (kind, payload, session, ts) into the base's
    log as `log.append_row` signs them, the head moved to the last."""
    out: list[Any] = []
    with tempfile.TemporaryDirectory() as raw:
        case = Path(raw) / "c"
        rebuild(bases["intact"], case)
        key = (case / "keys" / f"{STORE_ID}.key").read_bytes()
        conn = sqlite3.connect(case / "memory.sqlite", isolation_level=None)
        try:
            conn.execute("BEGIN IMMEDIATE")
            for kind, payload, session, ts in rows:
                row = blog.append_row(
                    conn, key=key, kind=kind, payload=payload, session=session, ts=ts
                )
                values = conn.execute(
                    "SELECT quote(seq), quote(ts), quote(session), quote(kind), "
                    "quote(payload), quote(prev_mac), quote(mac) FROM log "
                    "WHERE seq = ?",
                    (row.seq,),
                ).fetchone()
                out.append(
                    {
                        "sql": "INSERT INTO log(seq, ts, session, kind, payload, "
                        f"prev_mac, mac) VALUES ({', '.join(values)});"
                    }
                )
            conn.execute("ROLLBACK")
        finally:
            conn.close()
    head = json.dumps({"seq": row.seq, "mac": row.mac, "ts": row.ts})
    return [*out, {"write": ".head", "hex": head.encode().hex()}]


def cases(bases: dict[str, Any]) -> list[dict[str, Any]]:
    put = _put_of(bases)

    def said(**changes: Any) -> dict[str, Any]:
        return {**put, "memory": {**put["memory"], **changes}}

    def use(outcome: str) -> tuple[Any, ...]:
        return ("use", {"id": put["memory"]["id"], "outcome": outcome}, "s1", OLD)

    show = ("show", {"id": put["memory"]["id"]}, "s1", OLD)
    search = ("search", {"query": "où", "returned": []}, None, OLD)
    checked = said(last_verified_at=OLD, verified_head="a" * 40, verified_blobs=None)
    repeated = {**said(corroborations=3), "corroboration": put["memory"]["id"]}
    late = "2027-12-01T00:00:00.000000Z"
    recipes: dict[str, list[tuple[Any, ...]]] = {
        "usage": [show, search, ("settings", {"scope": "x"}, "s1", OLD), show],
        "a_wrong_answer_stays": [show, use("contradicted"), use("applied")],
        "repeats": [
            ("memory_put", checked, None, OLD),
            ("memory_put", repeated, None, OLD),
            ("memory_put", said(body="Another text."), None, OLD),
            ("memory_put", checked, None, OLD),
        ],
        # The newest is too young, and what a wrong clock wrote behind it
        # waits for it.
        "young": [show, ("show", {"id": "x"}, "s2", late), show],
        "blocks": [show] * (store_usage.BLOCK_ROWS + 1),
    }
    out: list[dict[str, Any]] = [
        {"case": "nothing_old", "recipe": [], "opened": "2027-01-01T00:00:00Z"}
    ]
    out += [
        {"case": name, "recipe": _planted(bases, rows)}
        for name, rows in recipes.items()
    ]
    # A put whose payload is no JSON keeps no other row from being emptied.
    broken = _planted(bases, [("memory_put", checked, None, OLD), show])
    broken.append(
        {
            "sql": "UPDATE log SET payload = 'x{' WHERE seq = "
            "(SELECT max(seq) - 1 FROM log);"
        }
    )
    out.append({"case": "no_json", "recipe": broken})
    return out


def run_case(c: dict[str, Any], bases: dict[str, Any]) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as raw:
        case = Path(raw) / "c"
        _made("intact", bases, case)
        setup([BIND, *c["recipe"]], case)
        before = {row[0]: row[4] for row in _rows(case)}
        log = Ticker(LOG0, LOG_STEP)
        opened = c.get("opened")
        now = OPENED if opened is None else datetime.fromisoformat(opened)
        wall = Ticker(now, timedelta(0))
        with fixed(log=log, wall=wall), _engine():
            for _ in range(2):
                store = Store.open(
                    case / "memory.sqlite", keys_dir=case / "keys", allow_rekey=True
                )
                store.close()
        rows = _rows(case)
        conn = sqlite3.connect(case / "memory.sqlite")
        try:
            meta = {
                key: value
                for key, value in conn.execute(
                    "SELECT key, value FROM meta WHERE key IN (?, ?, ?)", META
                )
            }
        finally:
            conn.close()
    return {
        **c,
        "log_clock": log.stamps(),
        "wall_clock": wall.stamps(),
        "emptied": [r[0] for r in rows if before.get(r[0], r[4]) != r[4]],
        "added": [r for r in rows if r[0] not in before],
        "meta": meta,
    }


def generate() -> dict[str, bytes]:
    bases = load_bases()
    header = {
        "fixture": "store_usage",
        "engine_version": ENGINE,
        "store_id": STORE_ID,
        "days": store_usage.USAGE_DAYS,
        "kinds": list(store_usage.USAGE_KINDS),
    }
    rows = [run_case(c, bases) for c in cases(bases)]
    return {"store_usage.jsonl": jsonl([header, *rows])}


__all__ = ["generate"]
