"""How long a memory keeps coming up by itself (ENG-408).

Four kinds, four lifetimes:

- a rule (`rules`, and any ambient record): until it is replaced;
- a fact, or a claim about the user an agent inferred: `FACT_DAYS`;
- a hunch: `HUNCH_DAYS`;
- work in progress, a record that holds a ``key:`` slot: `STATE_DAYS`.

Nothing the user said in their own words lapses, whatever its kind
(`rules.said_by_user`).

Using a memory renews it. Its clock runs from the newest of its last
change, its last verification, its last recurrence, the last time an agent
opened it (a ``show`` row) and the last time a reply used it (a ``use`` row
that says ``applied`` or ``corrected``; `Store.renewed_at`). Being shown by a hook does not renew it:
a memory that comes up and is never used would otherwise come up for ever.
Nor does being returned by a search: the ``applied`` row the server writes
by itself for a hit nobody settled (``auto``) says only that the hit was
returned.

A memory with an end date (`store_ends`) has the lifetime it names in place
of all these: it lapses when its last day is over, a rule too, and not before.

A lapsed memory stops coming up by itself: the session start and the
prompt recall leave it out. Nothing is written, moved or erased, a search
still finds it, and opening or using it brings it back. So a build without
this module reads the same store, and the clocks are this machine's own:
the rows that renew are not synced.
"""

from __future__ import annotations

from collections.abc import Iterable
from datetime import datetime, timedelta
from typing import TYPE_CHECKING

from . import rules as _rules
from . import standing as _standing
from .models import Category, Memory, check_day
from .store_ends import has_ended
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
    "read_until",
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


#: What `until` takes beside a day: the word that clears one.
NO_END = "none"


def read_until(until: str | None, *, stored: str | None, now: datetime) -> str | None:
    """The end date a save or an edit leaves, given its `until` and the date
    `stored` before: `NO_END` clears it, and nothing (an empty text too, which
    some clients send for every argument) leaves it as it is. A day that is
    over is taken from an edit alone: a memory that no longer holds is not
    worth saving."""
    text = (until or "").strip()
    if not text:
        return stored
    if text.lower() == NO_END:
        return None
    try:
        return check_day(text)
    except ValueError:
        raise ValueError(
            "until is the last day the memory holds, as YYYY-MM-DD (today is "
            f"{now.astimezone().date().isoformat()}), or {NO_END!r} for no end; "
            f"got {text[:40]!r}"
        ) from None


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


def _last_touch(memory: Memory) -> datetime:
    """The newest date on the record itself."""
    dates = (memory.updated, memory.last_verified_at, memory.last_corroborated)
    return max(at for at in map(ensure_utc, dates) if at is not None)


def _due_since(memory: Memory, now: datetime) -> datetime | None:
    """The instant the lifetime of `memory` reaches back to from `now`,
    when every date on the record is before it; None when one is not, or
    when the record never lapses. A memory exactly its lifetime old has
    not lapsed."""
    days = lifetime_days(memory)
    if days is None:
        return None
    cutoff = now - timedelta(days=days)
    return cutoff if _last_touch(memory) < cutoff else None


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
    used (None for never). Reads nothing."""
    cutoff = _due_since(memory, now)
    if cutoff is None or _is_rule(memory, answer):
        return False
    return last_used is None or last_used < cutoff


def lapsed_ids(store: Store, memories: Iterable[Memory], *, now: datetime) -> set[str]:
    """The ids of `memories` whose lifetime has run out by `now`
    (`has_lapsed`). The log and the standing answers are read only for
    records whose own dates are past it, and the log only for those no
    answer makes a rule, so a store in daily use pays for neither. One with
    an end date lapses by that alone."""
    memories = list(memories)
    ends = store.ends_of(m.id for m in memories)
    ended = {i for i, until in ends.items() if has_ended(until, now)}
    due = {
        m.id: m for m in memories if m.id not in ends and _due_since(m, now) is not None
    }
    if not due:
        return ended
    answers = _standing.answers(store, list(due))
    due = {i: m for i, m in due.items() if not _is_rule(m, answers.get(i))}
    if not due:
        return ended
    used = store.renewed_at(list(due))
    return ended | {
        memory_id
        for memory_id, memory in due.items()
        if has_lapsed(
            memory,
            answer=answers.get(memory_id),
            last_used=used.get(memory_id),
            now=now,
        )
    }
