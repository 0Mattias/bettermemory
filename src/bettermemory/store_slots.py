"""The current value of a slot, where two memories hold it.

A ``key:<name>`` scope makes a memory the current value of that name in its
project, and a write with the key takes its place (`handlers.write_settle`).
So on one device a slot has one holder. Two devices that sync can each fill
it, or both change it, before they hear of each other, and then the store
holds two values. The one changed last is current, as it would be had both
been written here, and the others are history: `later_values` says so to the
reads of a memory's links (`store_index`), as if the current one had a
``supersedes`` link to each.

No link is written. Every device would write its own, for what it holds at
that moment, and a sync takes two records that differ in a link for two
edits, and keeps both. Read off the records, all devices that hold the same
say the same, and a value that a device wrote while it was away is current
when it is the later one.

A rule is never replaced so: it goes out of force on the user's words only.
And what outside input wrote replaces nothing until it is confirmed.
It lives apart from `store_index.py` to keep each module under the package's
2,000-line bound (ENG-96).
"""

from __future__ import annotations

import json
from collections.abc import Iterable
from datetime import datetime
from typing import TYPE_CHECKING

from .models import Category
from .store_rows import _dt, _load_json
from .store_schema import _PROVENANCE_BATCH

if TYPE_CHECKING:
    from .store import Store

__all__ = ["LATER_VALUE", "later_values"]

#: The note of the link that a later value stands for.
LATER_VALUE = "a later value of the same key"

_KEY = "key:"

_CARRIERS = (
    "SELECT m.id AS id, m.updated AS updated, m.category AS category, "
    "m.scopes_json AS scopes_json, h.project AS project, "
    "s.probability AS probability FROM memories m "
    "JOIN homes h ON h.record_id = m.id AND h.kind = 'memory' "
    "LEFT JOIN standing s ON s.record_id = m.id "
    "WHERE instr(m.scopes_json, ?) > 0 AND NOT EXISTS (SELECT 1 "
    "FROM memory_links l WHERE l.target_id = m.id AND l.type = 'supersedes')"
)


def _keys(scopes_json: str) -> list[str]:
    scopes = (str(scope) for scope in _load_json(scopes_json, []))
    return [s for s in scopes if s.startswith(_KEY) and len(s) > len(_KEY)]


def later_values(
    self: Store, memory_ids: Iterable[str]
) -> dict[str, list[tuple[str, str]]]:
    """``{id: [(source_id, source updated)]}`` for each of `memory_ids`
    whose slot holds a later value in the same project: the memory that
    holds it now. A memory that another one replaces by a link of its own
    is history already and holds no slot, nor does a hunch, a rule, or a
    memory for every project."""
    ids = list(dict.fromkeys(memory_ids))
    keys: dict[str, set[str]] = {}
    for start in range(0, len(ids), _PROVENANCE_BATCH):
        batch = ids[start : start + _PROVENANCE_BATCH]
        for row in self._conn.execute(
            "SELECT id, scopes_json FROM memories WHERE instr(scopes_json, ?) > 0 "
            f"AND id IN ({','.join('?' * len(batch))})",
            (f'"{_KEY}', *batch),
        ):
            for key in _keys(row["scopes_json"]):
                keys.setdefault(key, set()).add(str(row["id"]))
    out: dict[str, list[tuple[str, str]]] = {}
    for key, asked in sorted(keys.items()):
        for held in _holders(self, key):
            newest = max(held)
            for _at, memory_id, _updated in held:
                if memory_id in asked and memory_id != newest[1]:
                    found = out.setdefault(memory_id, [])
                    if (newest[1], newest[2]) not in found:
                        found.append((newest[1], newest[2]))
    return out


def _holders(self: Store, key: str) -> list[list[tuple[datetime, str, str]]]:
    """The memories that hold the slot `key`, a list to a project, each
    ``(updated, id, updated as stored)``; those of a project with several."""
    from .standing import is_standing

    rows = [
        row
        for row in self._conn.execute(_CARRIERS, (json.dumps(key, ensure_ascii=False),))
        if key in _keys(row["scopes_json"])
        and row["category"] != Category.HUNCH.value
        and not is_standing(row["category"], row["probability"])
    ]
    if len(rows) < 2:
        return []
    # One that came from outside input and nobody confirmed is withheld, so it
    # hides no other. Without the store's key that cannot be told.
    outside = self.outside_withheld([str(row["id"]) for row in rows])
    rows = [r for r in rows if outside is not None and str(r["id"]) not in outside]
    if len(rows) < 2:
        return []
    into = dict(self._conn.execute("SELECT id, merged_into FROM projects").fetchall())
    held: dict[str, list[tuple[datetime, str, str]]] = {}
    for row in rows:
        project, seen = str(row["project"]), set[str]()
        while into.get(project) is not None and project not in seen:
            seen.add(project)
            project = str(into[project])
        if project in into:
            one = (_dt(row["updated"]), str(row["id"]), str(row["updated"]))
            held.setdefault(project, []).append(one)
    return [each for each in held.values() if len(each) > 1]
