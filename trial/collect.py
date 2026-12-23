"""Writes trial/store.json: what the trial's throwaway store holds and logged."""

import json
import sqlite3
from pathlib import Path

STORE = "/opt/bettermemory-trial/data/store/memory.sqlite"
SKIPPED = {"mac", "prev_mac", "log_mac"}

conn = sqlite3.connect(f"file:{STORE}?mode=ro", uri=True)
conn.row_factory = sqlite3.Row
out = {}
for table in ("memories", "tombstones", "standing", "conflicts", "log"):
    rows = conn.execute(f"SELECT * FROM {table}").fetchall()
    out[table] = [
        {k: r[k] for k in r.keys() if k not in SKIPPED and not isinstance(r[k], bytes)}
        for r in rows
    ]
target = Path(__file__).with_name("store.json")
target.write_text(
    json.dumps(out, indent=1, ensure_ascii=False) + "\n", encoding="utf-8"
)
print({table: len(rows) for table, rows in out.items()})
