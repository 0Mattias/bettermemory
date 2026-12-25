"""The current value of a slot, where two memories hold it.

A ``key:<name>`` scope makes a memory the current value of that name in its
project and among those whose ``projects:<name>`` scopes name the same other
projects, and a write with the key takes its place (`handlers.write_settle`).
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

Two devices can also each link their own value over the other's. Then of the
two links the one from the later memory counts (`OVERTAKEN`), or neither would
be current.

A rule is never replaced so, also one that only reads as a rule and has no
answer here: it goes out of force on the user's words only.
And what outside input wrote replaces nothing until it is confirmed.
It lives apart from `store_index.py` to keep each module under the package's
2,000-line bound (ENG-96).
"""

from __future__ import annotations

import json
import sqlite3
from collections.abc import Iterable, Mapping
from typing import TYPE_CHECKING, Any

from .models import Category
from .store_rows import _dt, _load_json, body_sha256
from .store_schema import _PROVENANCE_BATCH

if TYPE_CHECKING:
    from .store import Store

__all__ = ["LATER_VALUE", "OVERTAKEN", "earlier_values", "later_values"]

#: The note of the link that a later value stands for.
LATER_VALUE = "a later value of the same key"

#: Is the link `l` of `memory_links` a ``supersedes`` from the earlier of two
#: memories that each say they replaced the other? A write here makes no such
#: pair, and a sync can bring one.
OVERTAKEN = (
    "(l.type = 'supersedes' AND EXISTS (SELECT 1 FROM memory_links back "
    "JOIN memories one ON one.id = back.target_id "
    "JOIN memories other ON other.id = back.source_id "
    "WHERE back.source_id = l.target_id AND back.type = 'supersedes' "
    "AND back.target_id = l.source_id "
    "AND (one.updated, one.id) < (other.updated, other.id)))"
)

_KEY = "key:"
_PROJECT = "projects:"

_CARRIERS = (
    "SELECT m.id AS id, m.updated AS updated, m.category AS category, "
    "m.source AS source, m.scopes_json AS scopes_json, h.project AS project, "
    "s.probability AS probability, s.body_sha256 AS answered_sha, "
    "(SELECT group_concat(l.source_id, ' ') FROM memory_links l "
    f"WHERE l.target_id = m.id AND l.type = 'supersedes' AND NOT {OVERTAKEN}) "
    "AS replaced_by "
    "FROM memories m "
    "JOIN homes h ON h.record_id = m.id AND h.kind = 'memory' "
    "LEFT JOIN standing s ON s.record_id = m.id "
    "WHERE "
)

#: So many keys are looked for by name, and more by reading every keyed memory.
_FEW_KEYS = 16

#: What a slot is: its key, the project it is in, and the other projects the
#: scopes name (`handlers.slots.place`, which is the rule for a write).
_Slot = tuple[str, str, tuple[str, ...]]


def _keys(scopes_json: str) -> list[str]:
    scopes = (str(scope) for scope in _load_json(scopes_json, []))
    return [s for s in scopes if s.startswith(_KEY) and len(s) > len(_KEY)]


def _named(scopes_json: str) -> set[str]:
    """The ``projects:`` scopes, spelled as they are compared."""
    scopes = (str(scope) for scope in _load_json(scopes_json, []))
    return {scope.casefold() for scope in scopes if scope.startswith(_PROJECT)}


def _projects(self: Store) -> dict[str, tuple[str, str]]:
    """Each project's id: the one it was merged into, itself where it was
    not, and its name."""
    rows = self._conn.execute("SELECT id, merged_into, name FROM projects").fetchall()
    into = {str(row["id"]): row["merged_into"] for row in rows}
    out: dict[str, tuple[str, str]] = {}
    for row in rows:
        project, seen = str(row["id"]), set[str]()
        while into.get(project) is not None and project not in seen:
            seen.add(project)
            project = str(into[project])
        out[str(row["id"])] = (project, str(row["name"]))
    return out


def later_values(
    self: Store, memory_ids: Iterable[str]
) -> dict[str, list[tuple[str, str]]]:
    """``{id: [(source_id, source updated)]}`` for each of `memory_ids`
    whose slot holds a later value in the same project: the memory that
    holds it now. A memory that another one replaces by a link of its own
    is history already and holds no slot, nor does a hunch, a rule, or a
    memory for every project."""
    asked = set(memory_ids)
    if not asked:
        return {}
    out: dict[str, list[tuple[str, str]]] = {}
    for _slot, held in sorted(_shared(self, asked).items()):
        newest = max(held, key=lambda row: (_dt(row["updated"]), str(row["id"])))
        later = (str(newest["id"]), str(newest["updated"]))
        for memory_id in sorted({str(row["id"]) for row in held} & asked):
            if memory_id != later[0]:
                found = out.setdefault(memory_id, [])
                if later not in found:
                    found.append(later)
    return out


def earlier_values(self: Store, memory_id: str) -> list[str]:
    """The memories whose slot `memory_id` holds now: what `later_values`
    names it for."""
    slots = _shared(self, {memory_id}).values()
    held = {str(row["id"]) for each in slots for row in each}
    later = later_values(self, held)
    return sorted(i for i, by in later.items() if memory_id in {one for one, _ in by})


def _shared(self: Store, asked: set[str]) -> dict[_Slot, list[Any]]:
    """The slots that several memories hold, one of `asked` among them, and
    the rows of those. The memories with a key are read once, whatever is
    asked: a session start asks for all there are."""
    from .standing import out_of_force

    keys = _asked_keys(self, asked)
    if not keys:
        return {}
    where = " OR ".join(["instr(m.scopes_json, ?) > 0"] * len(keys))
    try:
        rows = self._conn.execute(_CARRIERS + where, keys).fetchall()
    except sqlite3.OperationalError as exc:
        if "no such table" not in str(exc):
            raise
        # A store whose file lacks the homes knows no slot.
        return {}
    if len(rows) < 2 or asked.isdisjoint(str(row["id"]) for row in rows):
        return {}
    projects = _projects(self)
    called: dict[str, set[str]] = {}
    for project, name in projects.values():
        called.setdefault(project, set()).add(_PROJECT + name.casefold())
    slots: dict[_Slot, list[Any]] = {}
    for row in rows:
        if str(row["project"]) not in projects:
            continue
        project = projects[str(row["project"])][0]
        others = _named(row["scopes_json"]) - called.get(project, set())
        for key in _keys(row["scopes_json"]):
            slots.setdefault((key, project, tuple(sorted(others))), []).append(row)
    slots = _several(slots, asked)
    held = {str(row["id"]): row for each in slots.values() for row in each}
    if not held:
        return {}
    # One that is out of force, as what replaced it was removed, holds none.
    apart = _rules(self, held) | out_of_force(self, sorted(held))
    # One that came from outside input and nobody confirmed is withheld, so it
    # hides no other. Without the store's key that cannot be told.
    # Nor does it replace one by a link.
    replacing = {i: str(row["replaced_by"] or "").split() for i, row in held.items()}
    outside = self.outside_withheld(
        list(dict.fromkeys([*held, *(i for by in replacing.values() for i in by)]))
    )
    if outside is None:
        return {}
    apart |= set(outside)
    apart |= {i for i, by in replacing.items() if not set(by) <= set(outside)}
    return _several(
        {
            slot: [row for row in each if str(row["id"]) not in apart]
            for slot, each in slots.items()
        },
        asked,
    )


def _asked_keys(self: Store, asked: set[str]) -> list[str]:
    """What the memories to look at spell in their scopes: the few keys that
    `asked` have, or how each key begins. Nothing where no slot can be
    shared: they have no key, as nearly all a search finds."""
    every = f'"{_KEY}'
    if len(asked) > _PROVENANCE_BATCH:
        return [every]
    found = self._conn.execute(
        "SELECT scopes_json FROM memories WHERE instr(scopes_json, ?) > 0 "
        f"AND id IN ({','.join('?' * len(asked))})",
        (every, *asked),
    )
    keys = {key for row in found for key in _keys(row["scopes_json"])}
    if len(keys) > _FEW_KEYS:
        return [every]
    return [json.dumps(key, ensure_ascii=False) for key in sorted(keys)]


def _several(
    slots: Mapping[_Slot, list[Any]], asked: set[str]
) -> dict[_Slot, list[Any]]:
    return {
        slot: rows
        for slot, rows in slots.items()
        if len(rows) > 1 and any(str(row["id"]) in asked for row in rows)
    }


def _rules(self: Store, held: Mapping[str, Any]) -> set[str]:
    """Those of `held` that hold no slot: hunches, and what a session is shown
    as a rule (`rules.rule_ids`), by its answer or, where its text has none,
    by its words. An answer stays on the device it was given on."""
    from .rules import words_as_rule
    from .standing import is_standing

    bodies = {record_id: body for record_id, _, _, body in self.texts_of(list(held))}
    out: set[str] = set()
    for memory_id, row in held.items():
        category = row["category"]
        body = bodies.get(memory_id, "")
        is_answered = row["answered_sha"] == body_sha256(body)
        if (
            category == Category.HUNCH.value
            or is_standing(category, row["probability"])
            or (not is_answered and words_as_rule(body, category, row["source"]))
        ):
            out.add(memory_id)
    return out
