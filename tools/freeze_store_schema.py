"""Write the schema a new store has, as this build creates it.

``tests/fixtures/release_schemas/`` holds one file for each schema a release
created, named by the first release that created it, and
``tests/test_store_admission.py`` holds every later build to opening each. A
release that changes the schema adds its file:

    uv run python tools/freeze_store_schema.py 9.0.0 \
        > tests/fixtures/release_schemas/9.0.0.sql

A release whose schema is the last file's adds none: the two outputs are the
same past the comment. The text is SQLite's own of each table and index, in
the order they were made, without the full-text table's shadow tables, which
SQLite makes itself. It creates a store in a temporary directory and touches
no other.
"""

from __future__ import annotations

import sqlite3
import sys
import tempfile
from pathlib import Path

HEADER = """\
-- The store schema {version} created, frozen from the release
-- tags' schema texts; the full-text table's shadow tables are
-- FTS5's own, made by SQLite when the virtual table is (ENG-107).
"""


def schema() -> str:
    """The statements of a store this build creates, one after another."""
    from bettermemory.store import Store

    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as scratch:
        path = Path(scratch) / "store" / "memory.sqlite"
        path.parent.mkdir(mode=0o700)
        Store.create(path, keys_dir=Path(scratch) / "keys").close()
        conn = sqlite3.connect(str(path))
        try:
            rows = conn.execute(
                "SELECT type, name, sql FROM sqlite_master "
                "WHERE sql IS NOT NULL ORDER BY rowid"
            ).fetchall()
        finally:
            conn.close()
    virtual = [name for _, name, sql in rows if sql.startswith("CREATE VIRTUAL")]
    shadows = tuple(f"{name}_" for name in virtual)
    return "".join(
        f"{sql};\n"
        for kind, name, sql in rows
        if not (kind == "table" and shadows and name.startswith(shadows))
    )


def main(argv: list[str]) -> int:
    if len(argv) != 1:
        sys.stderr.write("usage: freeze_store_schema.py VERSION\n")
        return 2
    sys.stdout.write(HEADER.format(version=argv[0]) + schema())
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
