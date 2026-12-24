"""Writes trial/store.json (what the trial's store holds and logged, and the
service's program and log) for the report."""

import json
import os
import sqlite3
from pathlib import Path

STORE = Path.home() / ".claude-memory/memory.sqlite"
SKIPPED = {"mac", "prev_mac", "log_mac"}


def rows(conn: sqlite3.Connection, table: str) -> list[dict[str, object]]:
    found = conn.execute(f"SELECT * FROM {table}").fetchall()
    return [
        {k: r[k] for k in r.keys() if k not in SKIPPED and not isinstance(r[k], bytes)}
        for r in found
    ]


def service() -> list[dict[str, object]]:
    out = []
    for proc in Path("/proc").glob("[0-9]*"):
        try:
            program = os.readlink(proc / "exe")
        except OSError:
            continue
        if "bettermemory-daemon" in program:
            log = os.path.realpath(proc / "fd/2")
            text = Path(log).read_text(errors="replace") if os.path.isfile(log) else ""
            out.append({"pid": int(proc.name), "program": program, "log": text})
    return out


def main() -> None:
    conn = sqlite3.connect(f"file:{STORE}?mode=ro", uri=True)
    conn.row_factory = sqlite3.Row
    tables = ("memories", "tombstones", "standing", "conflicts", "log")
    out: dict[str, list[dict[str, object]]] = {t: rows(conn, t) for t in tables}
    out["service"] = service()
    target = Path(__file__).with_name("store.json")
    target.write_text(
        json.dumps(out, indent=1, ensure_ascii=False) + "\n", encoding="utf-8"
    )
    print({table: len(found) for table, found in out.items()})


if __name__ == "__main__":
    main()
