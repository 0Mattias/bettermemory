"""A differential of the membership migration: the reference against
native, on every store the Python tests migrate (a pytest plugin, not part
of the test suite).

Run from the repository root with the project's Python, after a build of
the example (``cargo build --example bm-migrate`` in ``native``)::

    BM_MIGRATE=native/target/debug/examples/bm-migrate \\
    BM_MIGRATE_LOG=/tmp/differential.jsonl PYTHONPATH=native/tools \\
    .venv/bin/python -m pytest -p migrate_differential \\
        tests/test_membership_migration.py tests/test_membership_migrate_parts.py \\
        tests/test_membership_migrate_apart.py

Each call of `membership_migrate.migrate` first runs native on a copy of
the store with the same clock, then the reference on the store itself: the
probes of both only read, so both see the same repositories. Compared are
the report (`to_dict` and `lines`), every row of every table but the log and
the recall digest, and the log's kinds, sessions and payloads. A difference fails the test
that made the store. A test that swaps a part of the reference for a fake
is told apart by hand: native reads the machine as it is.
``BM_MIGRATE_LOG`` takes one line a comparison.
"""

from __future__ import annotations

import contextlib
import json
import os
import shutil
import sqlite3
import subprocess
import tempfile
from pathlib import Path
from typing import Any

from bettermemory import membership_migrate as mm
from bettermemory._daemon_client import resolve_state_dir
from bettermemory.time_utils import isoformat_utc

_REFERENCE = mm.migrate
_BINARY = str(Path(os.environ["BM_MIGRATE"]).resolve())


def _rows(conn: sqlite3.Connection) -> dict[str, list[Any]]:
    names = [
        str(r[0])
        for r in conn.execute(
            "SELECT name FROM sqlite_master WHERE type = 'table' "
            "AND name NOT LIKE 'sqlite_stat%' ORDER BY name"
        )
    ]
    out: dict[str, list[Any]] = {}
    for name in names:
        if name.startswith("digest_"):
            # The recall digest: kept from the records at an open or a read.
            continue
        if name == "meta":
            out[name] = sorted(
                [str(r[0]), repr(r[1])]
                for r in conn.execute("SELECT key, value FROM meta")
                if r[0] != "engine_version"
            )
        elif name == "log":
            out[name] = [
                [r[0], r[1], r[2], json.loads(r[3])]
                for r in conn.execute(
                    "SELECT seq, kind, session, payload FROM log ORDER BY seq"
                )
            ]
        else:
            out[name] = sorted(
                repr(tuple(r)) for r in conn.execute(f"SELECT * FROM {name}")
            )
    return out


def _copy(store: Any, to: Path) -> tuple[Path, Path]:
    file, keys = to / "store" / "memory.sqlite", to / "keys"
    file.parent.mkdir()
    file.parent.chmod(0o700)
    with contextlib.closing(sqlite3.connect(file)) as copy:
        store.conn.backup(copy)
        copy.execute("PRAGMA journal_mode = WAL")
    file.chmod(0o600)
    shutil.copytree(store.keys_dir, keys)
    # The copied ring is the copied store's.
    for bound in keys.glob("*.path"):
        bound.write_text(json.dumps({"path": str(file)}))
    return file, keys


def _differences(want: dict[str, Any], got: dict[str, Any]) -> list[str]:
    out = []
    for key in sorted(set(want) | set(got)):
        a, b = want.get(key), got.get(key)
        if a == b:
            continue
        if isinstance(a, list) and isinstance(b, list):
            out += [f"{key}: reference only {x!r}" for x in a if x not in b]
            out += [f"{key}: native only {x!r}" for x in b if x not in a]
            if sorted(map(repr, a)) == sorted(map(repr, b)):
                out.append(f"{key}: another order")
        else:
            out.append(f"{key}: reference {a!r}, native {b!r}")
    return out


def migrate(store: Any, identity: Any, **asked: Any) -> Any:
    if store.in_batch or not mm.unhomed(store):
        return _REFERENCE(store, identity, **asked)
    now = asked.get("now", mm.utcnow)()
    asked["now"] = lambda: now
    with tempfile.TemporaryDirectory(prefix="bm-differential-") as raw:
        to = Path(raw).resolve()
        file, keys = _copy(store, to)
        flags = [
            *(["--dry-run"] if asked.get("dry_run") else []),
            *([] if asked.get("write_token", True) else ["--no-token"]),
            *(["--strict"] if asked.get("strict") else []),
        ]
        ran = subprocess.run(
            [
                _BINARY,
                str(file),
                str(keys),
                str(resolve_state_dir()),
                json.dumps(
                    {
                        "id": identity.id,
                        "facts": identity.facts.to_dict(),
                        "predecessor": identity.predecessor,
                    }
                ),
                isoformat_utc(now),
                *flags,
            ],
            capture_output=True,
            text=True,
            timeout=120,
        )
        report = _REFERENCE(store, identity, **asked)
        native: dict[str, Any]
        try:
            native = json.loads(ran.stdout)
        except ValueError:
            native = {"error": ran.stderr[-2000:]}
        found = [f"native: {native['error']}"] if "error" in native else []
        if not found:
            found += _differences(
                json.loads(json.dumps(report.to_dict())), native["report"]
            )
            found += _differences(
                {"lines": report.lines()}, {"lines": native["lines"]}
            )
            with contextlib.closing(sqlite3.connect(file)) as copy:
                found += _differences(
                    json.loads(json.dumps(_rows(store.conn))),
                    json.loads(json.dumps(_rows(copy))),
                )
    if log := os.environ.get("BM_MIGRATE_LOG"):
        with open(log, "a", encoding="utf-8") as out:
            test = os.environ.get("PYTEST_CURRENT_TEST", "").split(" ")[0]
            line = {"test": test, "homed": report.homed, "differences": found}
            out.write(json.dumps(line) + "\n")
    if found:
        raise AssertionError("native differs:\n" + "\n".join(found[:40]))
    return report


mm.migrate = migrate
