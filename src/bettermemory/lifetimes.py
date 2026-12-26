"""How long a memory keeps coming up by itself (ENG-408).

Four kinds, four lifetimes:

- a rule (`rules`, and any ambient record): until it is replaced;
- a fact, or a claim about the user an agent inferred: `FACT_DAYS`;
- a hunch: `HUNCH_DAYS`;
- work in progress, a record that holds a ``key:`` slot: `STATE_DAYS`.

Nothing the user said in their own words lapses, whatever its kind
(`rules.said_by_user`).

Using a memory renews it. Its clock runs from its last change, or from the
newest day after that on which it was verified, was said again, was opened by
an agent (a ``show`` row) or was used by a reply (a ``use`` row that says
``applied`` or ``corrected``; `Store.renewed_at`). Being shown by a hook does
not renew it: a memory that comes up and is never used would otherwise come up
for ever.
Nor does being returned by a search: the ``applied`` row the server writes
by itself for a hit nobody settled (``auto``) says only that the hit was
returned.

A day counts whole, in UTC: that is what a sync tells the owner's other
devices of a use (a ``renewed`` row there, native ``store::used``), so all of
them stop at the same time.

A lapsed memory stops coming up by itself: the session start and the
prompt recall leave it out. Nothing is written, moved or erased, a search
still finds it, and opening or using it brings it back. So a build without
this module reads the same store.
"""

from __future__ import annotations

from collections.abc import Iterable
from datetime import date, datetime, timedelta, timezone
from typing import TYPE_CHECKING

from . import rules as _rules
from . import standing as _standing
from .models import Category, Memory
from .time_utils import ensure_utc

if TYPE_CHECKING:
    from .store import Store

__all__ = [
    "FACT_DAYS",
    "HUNCH_DAYS",
    "KEY_SCOPE",
    "STATE_DAYS",
    "has_lapsed",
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


def key_of(scopes: Iterable[str]) -> str | None:
    """The slot a record's scopes name, without the prefix: the first
    ``key:`` scope's name, or None."""
    return next(iter(keys_of(scopes)), None)


def keys_of(scopes: Iterable[str]) -> list[str]:
    """Every slot `scopes` name, without the prefix. The tools store one
    at most (`check_one_key`)."""
    return [
        scope[len(KEY_SCOPE) :]
        for scope in scopes
        if scope.startswith(KEY_SCOPE) and len(scope) > len(KEY_SCOPE)
    ]


def check_one_key(scopes: Iterable[str]) -> None:
    """Raise a teaching ValueError for `scopes` that name two slots: a
    memory holds one value, so a write to the one key would take the other
    key's value with it."""
    keys = list(dict.fromkeys(keys_of(scopes)))
    if len(keys) > 1:
        raise ValueError(
            f"scopes name {len(keys)} keys ({', '.join(keys)}): a memory "
            "is the value of one key: scope. Write one memory for each key."
        )


def lifetime_days(memory: Memory) -> int | None:
    """The days `memory` keeps coming up unused, or None for one that
    never lapses by what it says of itself. A standing answer is not on
    the record, so `has_lapsed` takes it."""
    if memory.category == Category.AMBIENT or _rules.said_by_user(memory):
        return None
    if memory.category == Category.HUNCH:
        return HUNCH_DAYS
    if key_of(memory.scopes) is not None:
        return STATE_DAYS
    return FACT_DAYS


def _day(at: datetime) -> date:
    at = at if at.tzinfo is not None else at.replace(tzinfo=timezone.utc)
    return at.astimezone(timezone.utc).date()


def _renews(memory: Memory, days: Iterable[date], cutoff: datetime) -> bool:
    """Whether the newest of `days` keeps `memory`: it is after the day of its
    last change, which every device knows to the second, and not before
    `cutoff`'s."""
    newest = max(days, default=None)
    if newest is None or newest < _day(cutoff):
        return False
    return newest > _day(memory.updated)


def _due_since(memory: Memory, now: datetime) -> datetime | None:
    """The instant the lifetime of `memory` reaches back to from `now`,
    when every date on the record is before it; None when one is not, or
    when the record never lapses. A memory exactly its lifetime old has
    not lapsed."""
    days = lifetime_days(memory)
    if days is None:
        return None
    cutoff = now - timedelta(days=days)
    changed = ensure_utc(memory.updated)
    if changed is not None and changed >= cutoff:
        return None
    dates = (memory.last_verified_at, memory.last_corroborated)
    said = [_day(at) for at in dates if at is not None]
    return None if _renews(memory, said, cutoff) else cutoff


def _is_rule(memory: Memory, answer: float | None) -> bool:
    """Whether `memory` directs later work, `answer` its standing answer
    for its current body: the answer decides, and with none the words."""
    if answer is None:
        return _rules.reads_as_rule(memory)
    category = memory.category.value if memory.category else None
    return _standing.is_standing(category, answer)


def has_lapsed(
    memory: Memory,
    *,
    answer: float | None,
    last_used: datetime | None,
    now: datetime,
) -> bool:
    """Whether the lifetime of `memory` has run out by `now`, given its
    standing answer (None for none) and the last time it was opened or
    used (None for never), of which the day counts. Reads nothing."""
    cutoff = _due_since(memory, now)
    if cutoff is None or _is_rule(memory, answer):
        return False
    return last_used is None or not _renews(memory, [_day(last_used)], cutoff)


def lapsed_ids(store: Store, memories: Iterable[Memory], *, now: datetime) -> set[str]:
    """The ids of `memories` whose lifetime has run out by `now`
    (`has_lapsed`). The log and the standing answers are read only for
    records whose own dates are past it, and the log only for those no
    answer makes a rule, so a store in daily use pays for neither."""
    due = {m.id: m for m in memories if _due_since(m, now) is not None}
    if not due:
        return set()
    answers = _standing.answers(store, list(due))
    due = {i: m for i, m in due.items() if not _is_rule(m, answers.get(i))}
    if not due:
        return set()
    used = store.renewed_at(list(due))
    return {
        memory_id
        for memory_id, memory in due.items()
        if has_lapsed(
            memory,
            answer=answers.get(memory_id),
            last_used=used.get(memory_id),
            now=now,
        )
    }
