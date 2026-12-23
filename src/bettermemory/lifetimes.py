"""How long a memory keeps coming up by itself (ENG-408).

Four kinds, four lifetimes:

- a rule (`rules`, and any ambient record): until it is replaced;
- a fact, or a claim about the user an agent inferred: `FACT_DAYS`;
- a hunch: `HUNCH_DAYS`;
- work in progress, a record that holds a ``key:`` slot: `STATE_DAYS`.

Using a memory renews it. Its clock runs from the newest of its last
change, its last verification, its last recurrence, the last time an agent
opened it (a ``show`` row) and the last time a reply used it (a ``use`` row
whose outcome is in `_RENEWING`). Being shown by a hook does not renew it:
a memory that comes up and is never used would otherwise come up for ever.
Nothing the user said in their own words lapses (`rules.said_by_user`).

A lapsed memory stops coming up by itself: the session start and the
prompt recall leave it out. Nothing is written, moved or erased, a search
still finds it, and opening or using it brings it back. So a build without
this module reads the same store, and the clocks are this machine's own:
the rows that renew are not synced.
"""

from __future__ import annotations

from collections.abc import Iterable, Sequence
from datetime import datetime, timedelta
from typing import TYPE_CHECKING

from . import rules as _rules
from . import standing as _standing
from .models import Category, Memory
from .time_utils import ensure_utc, parse_event_ts

if TYPE_CHECKING:
    from .store import Store

__all__ = [
    "FACT_DAYS",
    "HUNCH_DAYS",
    "KEY_SCOPE",
    "STATE_DAYS",
    "key_of",
    "lapsed_ids",
    "lifetime_days",
]

FACT_DAYS = 90
HUNCH_DAYS = 30
STATE_DAYS = 14

#: The scope prefix that makes a record a slot's current value: a write to
#: a held key replaces the holder (`handlers.write_settle`).
KEY_SCOPE = "key:"

#: The outcomes of a ``use`` row that say a reply used the memory.
#: ``ignored``, ``unused`` and ``contradicted`` do not.
_RENEWING = frozenset({"applied", "corrected"})


def key_of(scopes: Iterable[str]) -> str | None:
    """The slot a record's scopes name, without the prefix: the first
    ``key:`` scope's name, or None."""
    for scope in scopes:
        if scope.startswith(KEY_SCOPE) and len(scope) > len(KEY_SCOPE):
            return scope[len(KEY_SCOPE) :]
    return None


def lifetime_days(memory: Memory) -> int | None:
    """The days `memory` keeps coming up unused, or None for one that
    never lapses by what it says of itself. A standing answer is not on
    the record, so `lapsed_ids` reads it."""
    if memory.category == Category.HUNCH:
        return HUNCH_DAYS
    if memory.category == Category.AMBIENT or _rules.said_by_user(memory):
        return None
    if key_of(memory.scopes) is not None:
        return STATE_DAYS
    return FACT_DAYS


def _last_touch(memory: Memory) -> datetime:
    """The newest date on the record itself."""
    dates = (memory.updated, memory.last_verified_at, memory.last_corroborated)
    return max(at for at in map(ensure_utc, dates) if at is not None)


def _last_used(
    store: Store, ids: Sequence[str], since: datetime
) -> dict[str, datetime]:
    """The last time each of `ids` was opened or used at or after `since`."""
    wanted = set(ids)
    found: dict[str, datetime] = {}
    for event in store.events_of_kinds(("show", "use"), since=since, naming=ids):
        at = parse_event_ts(event.get("ts"))
        if at is None:
            continue
        if event.get("kind") == "show":
            named = [event.get("id")]
        elif event.get("outcome") in _RENEWING:
            listed = event.get("ids")
            named = listed if isinstance(listed, list) else []
        else:
            continue
        for memory_id in named:
            if isinstance(memory_id, str) and memory_id in wanted:
                found[memory_id] = max(at, found.get(memory_id, at))
    return found


def lapsed_ids(store: Store, memories: Iterable[Memory], *, now: datetime) -> set[str]:
    """The ids of `memories` whose lifetime has run out by `now`. The log
    and the standing answers are read only for records whose own dates are
    past it, so a store in daily use pays for neither."""
    due: dict[str, tuple[Memory, datetime]] = {}
    for memory in memories:
        days = lifetime_days(memory)
        if days is None:
            continue
        cutoff = now - timedelta(days=days)
        if _last_touch(memory) < cutoff:
            due[memory.id] = (memory, cutoff)
    if not due:
        return set()
    ids = list(due)
    answers = _standing.answers(store, ids)
    for memory_id in ids:
        memory, _ = due[memory_id]
        answer = answers.get(memory_id)
        rule = (
            _rules.reads_as_rule(memory)
            if answer is None
            else _standing.is_standing(
                memory.category.value if memory.category else None, answer
            )
        )
        if rule:
            del due[memory_id]
    if not due:
        return set()
    earliest = min(cutoff for _, cutoff in due.values())
    used = _last_used(store, list(due), earliest)
    return {
        memory_id
        for memory_id, (_, cutoff) in due.items()
        if (at := used.get(memory_id)) is None or at < cutoff
    }
