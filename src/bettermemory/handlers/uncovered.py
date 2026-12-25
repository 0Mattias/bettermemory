"""The facts a removal leaves with nothing replacing them.

A plain fact stays out of force when the memory that replaced it is
removed (`standing.out_of_force`), which reads one mark and holds the fact
for every session. That is right only where every session that is shown
the fact was shown its replacement too. A fact of one project, or one
written outside any project, can be replaced by a memory only another
project's sessions see: it was in force everywhere else all along, and
removing that memory must not hide it there. A forgotten memory leaves
nothing that says who saw it, so `before_removal` decides while both are
still there (`_covers`), and `after_removal` drops the mark of a fact the
removed memory did not cover and names every one in the reply.

A held fact is put back by its own restore, by an update that
sends its text or by a ``supersedes`` link it is given (`says_it_holds`).
Any other change leaves it held, and the reply says which it is
(`settled`). With the middle of a chain removed, its end is what counts,
so `before_removal` links the end to the oldest value: that one is replaced
as it was, not held, and every surface names what replaced it.
"""

from __future__ import annotations

from collections.abc import Sequence
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

from .. import standing as _standing
from ..admission import Admission
from ..membership import GLOBAL, SEARCH_AUTO_SCOPE
from ..models import LinkType, Memory, MemoryLink
from ..store_returned import link_past, replaced_by
from ..store_slots import earlier_values, later_values
from ._shared import caller_anchoring

if TYPE_CHECKING:
    from .._handlers import ToolHandlers
    from ..membership import Home
    from ..store import Store

__all__ = [
    "Removal",
    "after_removal",
    "before_removal",
    "is_out",
    "says_it_holds",
    "settled",
    "uncovered_facts",
]

#: The held facts the tombstones answer lists.
FACTS_LISTED = 50

#: What leads the hint on the facts a removal left out of force.
_LEAD = "What replaced each memory under `uncovered`{but} is gone. "

#: What a removal says of the facts that are in force again: the ones this
#: session is shown, and the ones only others are.
_AGAIN = (
    "Each memory under `uncovered` with `in_force` holds again, because it is "
    "also shown where the removed one was not. Tell the user. If the user wants "
    "it forgotten there too: {calls}."
)
_ELSEWHERE = (
    "A memory with `admitted` false and `in_force` belongs to another project "
    "and holds there, as it did all along."
)

#: What it says of an older value of the same key.
_EARLIER = (
    "The removed memory was the later value of a key, and an older value is the "
    "current one again: {ids}. Tell the user. If that one is wrong as well: {calls}."
)

#: What an update that did not settle a held fact says.
_STILL_OUT = (
    "The change is saved, but this memory was replaced, and nothing in force says "
    "by what. "
)

_BACK = "This memory is in force again: a session brief can deliver it."


def _covers(admission: Admission, newer: Home | None, older: Home | None) -> bool:
    """Whether every session that is shown a memory of the home `older` on
    its own is shown one of `newer` too, by the rule every surface admits
    records with (`membership_records.relation`): a project's memory is
    shown in it and below it, one written outside any project in the
    projects its scopes name, and to a search anywhere. False when either
    home is not known."""
    if newer is None or older is None:
        return False
    places = older.named if older.project == GLOBAL else {older.project}
    if not places:
        return newer.project == GLOBAL
    for place in places:
        at = admission.project_home(place)
        chain = {at.project, *at.chain}
        if newer.project == GLOBAL:
            if newer.named.isdisjoint(chain):
                return False
        elif newer.project not in chain or newer.tenant != at.tenant:
            return False
    return True


@dataclass(frozen=True)
class Removal:
    """What a removal needs to know of the facts under the memory `id`,
    read before it: `wider`, the ones it replaced only for some of the
    sessions that are shown them, and `earlier`, the older values of its
    key, of which the last is the current one again on every device."""

    id: str
    wider: tuple[str, ...] = ()
    earlier: tuple[str, ...] = ()


def before_removal(deps: ToolHandlers, record_id: str) -> Removal:
    """Read what the removal of `record_id` leaves (`Removal`), and keep
    what the store knows of it:

    - a memory that replaced this one replaced what this one had, so it is
      linked to that itself (`store_returned.link_past`). A forget takes
      its link away, and the oldest value of the chain would be left with
      nothing that says what counts now;
    - a fact this one had replaced and no longer does was put back by
      dropping the link. An earlier candidate left its mark, which the
      removal would read as a replacement removed, so the mark goes."""
    store = deps.store
    if not store.has_memory(record_id):
        return Removal(record_id)
    # The older values of its key are history without a link (`store_slots`).
    earlier = tuple(earlier_values(store, record_id))
    targets = [
        link.target_id
        for link in store.load_one(record_id).links
        if link.type == LinkType.SUPERSEDES
    ]
    marks = store.returned_rows()
    _standing.bring_back(
        store, [i for i, row in marks.items() if row["via"] == record_id != i]
    )
    if not targets:
        return Removal(record_id, earlier=earlier)
    heads = replaced_by(store, record_id)
    _, caller = caller_anchoring(store, deps.config)
    admission = Admission.of(SEARCH_AUTO_SCOPE, caller)
    admission.prime([record_id, *targets, *heads])

    def covered(by: str) -> list[str]:
        newer = admission.home(by)
        return [i for i in targets if _covers(admission, newer, admission.home(i))]

    replaced = covered(record_id)
    for head in heads:
        link_past(store, head, [i for i in covered(head) if i in replaced])
    wider = tuple(i for i in targets if i not in replaced)
    return Removal(record_id, wider, earlier)


def after_removal(
    deps: ToolHandlers, removal: Removal, reply: dict[str, Any]
) -> dict[str, Any]:
    """`reply` with the plain facts the removal uncovered under
    ``uncovered``, the ones in force again marked ``in_force``, and the
    calls that settle them."""
    store = deps.store
    back = _standing.brought_back(store, [removal.id])
    _standing.bring_back(store, [i for i in back if i in removal.wider])
    held = _standing.held_ids(store, back)
    out_now = _standing.uncovered_ids(store, back)
    again_ids = {i for i in back if i in removal.wider and i not in held}
    earlier = _again_current(store, removal)
    ids = [*(i for i in back if i in out_now | again_ids), *earlier]
    if not ids:
        return reply
    rows = _rows(deps, ids)
    for row in rows:
        if row["id"] in again_ids or row["id"] in earlier:
            row["in_force"] = True
    again = [row for row in rows if row["id"] in again_ids]
    hints = []
    if out_now:
        hints.append(
            _LEAD.format(but=" without `in_force`" if again or earlier else "")
            + _standing.UNCOVERED_HINT
            + _standing.settling_calls([i for i in ids if i in out_now])
        )
    here = [f'memory_remove(id="{r["id"]}")' for r in again if "admitted" not in r]
    if here:
        hints.append(_AGAIN.format(calls=", ".join(here)))
    if len(here) < len(again):
        hints.append(_ELSEWHERE)
    if earlier:
        calls = ", ".join(f'memory_remove(id="{i}")' for i in earlier)
        hints.append(_EARLIER.format(ids=", ".join(earlier), calls=calls))
    return {**reply, "uncovered": rows, "hint": _joined(reply, " ".join(hints))}


def _again_current(store: Store, removal: Removal) -> list[str]:
    """Those of `removal.earlier` that are the current value of their key
    now that the later one is gone."""
    held = [i for i in removal.earlier if store.has_memory(i)]
    out = set(later_values(store, held)) | _standing.out_of_force(store, held)
    return [i for i in held if i not in out]


def is_out(deps: ToolHandlers, record_id: str) -> bool:
    """Whether a removal left the fact `record_id` out of force."""
    return bool(_standing.uncovered_ids(deps.store, [record_id]))


def says_it_holds(
    existing: Memory, content: str | None, links: Sequence[MemoryLink]
) -> bool:
    """Whether an update says that the memory holds: it sends the text, or
    links a memory this one replaces."""
    kept = {(link.type, link.target_id) for link in existing.links}
    return content is not None or any(
        link.type == LinkType.SUPERSEDES and (link.type, link.target_id) not in kept
        for link in links
    )


def settled(
    deps: ToolHandlers, response: dict[str, Any], was_out: bool
) -> dict[str, Any]:
    """`response` of a committed change to a memory that was held out of
    force (`is_out`) before it, saying whether it still is; unchanged for
    any other."""
    if not was_out:
        return response
    record_id = response["id"]
    if not is_out(deps, record_id):
        return {**response, "hint": _joined(response, _BACK)}
    hint = _STILL_OUT + _standing.UNCOVERED_HINT + _standing.settling_calls([record_id])
    return {
        **response,
        "uncovered": _rows(deps, [record_id]),
        "hint": _joined(response, hint),
    }


def uncovered_facts(deps: ToolHandlers) -> dict[str, Any]:
    """The facts removals left out of force, newest first, for the
    tombstones answer: at most `FACTS_LISTED` rows, how many there are, and
    how to settle one; {} for none."""
    found = _standing.uncovered_ids(deps.store)
    if not found:
        return {}
    rows = sorted(
        _rows(deps, sorted(found)), key=lambda r: (r["updated"], r["id"]), reverse=True
    )
    return {
        "uncovered_total": len(rows),
        "uncovered": rows[:FACTS_LISTED],
        "uncovered_hint": "Each of these was replaced, and nothing in force says by "
        "what. " + _standing.UNCOVERED_HINT + _standing.settling_calls(["<id>"]),
    }


def _rows(deps: ToolHandlers, ids: Sequence[str]) -> list[dict[str, Any]]:
    """`ids` as a refusal shows a memory (`standing.refusal_rows`), with
    the text of each one a search here returns."""
    _, caller = caller_anchoring(deps.store, deps.config)
    return _standing.refusal_rows(
        deps.store, ids, Admission.of(SEARCH_AUTO_SCOPE, caller)
    )


def _joined(response: dict[str, Any], hint: str) -> str:
    given = response.get("hint")
    return f"{given} {hint}" if given else hint
