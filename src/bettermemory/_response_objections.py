"""What takes a memory out of use, or puts it in doubt, on the two reads.

A memory another one replaced, one that came back when its replacement was
removed, and either side of a pair filed as disagreeing are all still
readable. `memory_search` and `memory_show` say so in the verdict and in
`reason`, so that none of them reads as current:

- ``replaced``: an active memory supersedes it (`_response.superseding_ids`).
- ``out_of_force``: nothing supersedes it any more, and nobody has said that
  it holds again (`standing.out_of_force`).
- ``spot_check_recommended``: an open pair says that another memory gives a
  different value (`disputing`), or a ``contradicts`` link does.

A memory of which one value alone changed keeps its verdict, and both reads
name the newer one under ``partly_superseded_by`` (`partly_superseding`).

The first two are not a check to run: reading the files again cannot bring a
replaced memory back, so their reason names what to read instead and leaves
the drift out.
"""

from __future__ import annotations

import sqlite3
from collections.abc import Callable, Iterable, Sequence
from typing import TYPE_CHECKING, Any

from .in_force import changed_since, in_force

if TYPE_CHECKING:
    from .admission import Admission
    from .models import MemoryHit

REPLACED = "replaced"
OUT_OF_FORCE = "out_of_force"

_HELD_REASON = (
    "Out of force: what replaced it was removed or unlinked, or a restore brought "
    "it back, and nobody has said since that it holds. Do not state it as current. "
    "memory_show's `held_hint` gives the calls that settle it."
)

#: How many disputes a reason spells out before it counts the rest: each
#: takes a command with an id of its own.
_DISPUTES_NAMED = 1


def out_of_use(
    row: dict[str, Any], listed: Callable[[Sequence[str]], str]
) -> tuple[str, str] | None:
    """The verdict and the reason of a row whose memory is not to be used as it
    stands, or None. `listed` spells a list of ids (`_response._named`)."""
    by = row.get("_superseded_by") or ()
    if by:
        what = "it says" if len(by) == 1 else "they say"
        return REPLACED, f"Replaced by {listed(by)}. Go by what {what}, not by this."
    if row.get("held"):
        return OUT_OF_FORCE, _HELD_REASON
    return None


def dispute_reason(pairs: Sequence[tuple[str, str]]) -> str | None:
    """The sentence for the open pairs a memory is in, each ``(other id, pair
    id)``: what disagrees with it and what ends that."""
    if not pairs:
        return None
    other, pair = pairs[0]
    more = len(pairs) - _DISPUTES_NAMED
    rest = f" So do {more} more." if more > 1 else " So does 1 more." if more else ""
    return (
        f"Disputed: {other} says something else.{rest} Read both and correct or "
        "remove the wrong one; memory_update(id, verified=True) does not clear it. "
        "If both hold, `bettermemory review conflicts --resolve "
        f"{pair} --verdict compatible` does."
    )


def disputing(
    store: Any,
    ids: Sequence[str],
    *,
    admission: Admission | None = None,
    excluded_scopes: frozenset[str] | set[str] = frozenset(),
) -> dict[str, list[tuple[str, str]]]:
    """The open pairs each of `ids` is in, by id, as ``(other id, pair id)``:
    the pairs the session brief marks (`Store.open_conflict_pairs`), less those
    whose other side the caller is not admitted to or keeps in a disabled
    scope. One read, whatever the number of ids; best-effort, as every
    annotation of a hit is."""
    wanted = set(ids)
    found: dict[str, list[tuple[str, str]]] = {}
    try:
        for a_id, b_id, pair in store.open_conflict_pairs():
            for one, other in ((a_id, b_id), (b_id, a_id)):
                if one in wanted:
                    found.setdefault(one, []).append((other, pair))
        others = list(dict.fromkeys(o for rows in found.values() for o, _ in rows))
        if not others:
            return {}
        if admission is not None:
            others = admission.admitted_ids(others)
        scopes = store.scopes_for(others) if others else {}
    except (OSError, sqlite3.Error):
        return {}
    excluded = set(excluded_scopes)
    readable = {i for i, tags in scopes.items() if not (set(tags) & excluded)}
    return {
        one: kept
        for one, rows in found.items()
        if (kept := [row for row in rows if row[0] in readable])
    }


def holding_here(
    links: Admission | None, record_id: str, by: Sequence[str]
) -> list[str]:
    """Of the memories `by` that replace `record_id`, the ones that do so where
    the caller stands. A search in a repository lists the memories of its
    sub-projects too, but a rule of one part replaces the repository's only
    there (`uncovered`): at the root "write tests with pytest" is in force,
    whatever ``legacy/`` says. A search over every project also meets
    replacements the caller's own does not hold; one of those counts where it
    replaces the memory for everyone who is shown it (`admission.covers`), so
    an exception another project made says nothing here."""
    from .admission import covers
    from .membership import LINKS, SEARCH_UNSCOPED

    if links is None or links.caller is None:
        return list(by)
    found = links.home(record_id)
    if found is None:
        return list(by)
    here = links.caller.project
    own = links.on(LINKS) if links.surface == SEARCH_UNSCOPED else None

    def holds(other: str) -> bool:
        home = links.home(other)
        if own is not None and not own.admits_id(other):
            return covers(links, home, found)
        return (
            home is None
            or home.project in (here, *found.chain)
            or here not in home.chain
        )

    return [other for other in by if holds(other)]


class _NamedOn:
    """The records that may be named on `record_id`: those `links` admits,
    outside the session's `disabled` scopes, that hold where the caller stands
    (`holding_here`)."""

    def __init__(
        self, store: Any, links: Admission, record_id: str, disabled: set[str]
    ) -> None:
        self._store = store
        self._links = links
        self._record_id = record_id
        self._disabled = disabled
        self._off: set[str] = set()

    def prime(self, record_ids: Iterable[str]) -> None:
        ids = list(record_ids)
        self._links.prime(ids)
        if self._disabled:
            scopes = self._store.scopes_for(ids)
            self._off.update(
                i for i, tags in scopes.items() if self._disabled & {*tags}
            )

    def admits_id(self, record_id: str) -> bool:
        return (
            record_id not in self._off
            and self._links.admits_id(record_id)
            and bool(holding_here(self._links, self._record_id, [record_id]))
        )

    def admits_row(self, scopes: Sequence[str], recorded: str | None) -> bool:
        return self._links.admits_row(scopes, recorded)


def partly_superseding(
    store: Any, record_id: str, links: Admission, disabled: set[str]
) -> list[str]:
    """The memory that says a value in `record_id` changed, where the rest of
    it still holds: the one the session brief marks it for
    (`in_force.changed_since`), so a newer memory that was itself replaced is
    never named as the current one. Best-effort, as `disputing` is."""
    view = _NamedOn(store, links, record_id, disabled)
    try:
        forced = in_force(store, [record_id], view)
        return list(changed_since(store, forced.values()).values())
    except (OSError, sqlite3.Error):
        return []


def objecting_here(
    links: Admission | None, record_id: str, others: Sequence[str]
) -> list[str]:
    """Of the memories `others` that disagree with `record_id`, the ones that
    object to it where the caller stands: those of the caller's own project,
    and for a memory of another project those that count wherever it does
    (`admission.covers`). A search over every project meets the others too,
    and what one project says of its port is no objection to this one's."""
    from .admission import covers
    from .membership import LINKS, SEARCH_UNSCOPED

    if links is None or links.caller is None or links.surface != SEARCH_UNSCOPED:
        return list(others)
    own, found = links.on(LINKS), links.home(record_id)
    return [
        other
        for other in others
        if own.admits_id(other) or covers(links, links.home(other), found)
    ]


def replacements_first(out: list[dict[str, Any]], hits: list[MemoryHit]) -> None:
    """Put each listed replacement ahead of what it replaces, in `out` and in
    `hits` alike; everything else keeps its rank. The replacement takes the
    place of the memory it replaced, whose words the query matched, so a list
    read from the top never gives the old value first."""
    at = {row["id"]: i for i, row in enumerate(out)}
    order: list[int] = []
    seen: set[int] = set()

    def place(i: int) -> None:
        if i in seen:
            return
        seen.add(i)
        for j in sorted(at[n] for n in out[i].get("_superseded_by") or () if n in at):
            place(j)
        order.append(i)

    for i in range(len(out)):
        place(i)
    out[:] = [out[i] for i in order]
    hits[:] = [hits[i] for i in order]


__all__ = [
    "OUT_OF_FORCE",
    "REPLACED",
    "dispute_reason",
    "disputing",
    "holding_here",
    "objecting_here",
    "out_of_use",
    "partly_superseding",
    "replacements_first",
]
