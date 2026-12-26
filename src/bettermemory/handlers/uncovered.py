"""The memories a removal leaves with nothing replacing them.

A plain fact stays out of force when the memory that replaced it is
removed (`standing.out_of_force`), which reads one mark and holds the fact
for every session. That is right only where every session that is shown
the fact was shown its replacement too. A fact of one project, or one
written outside any project, can be replaced by a memory only another
project's sessions see: it was in force everywhere else all along, and
removing that memory must not hide it there. A forgotten memory leaves
nothing that says who saw it, so `before_removal` decides while both are
still there (`covers`), `settle_marks` drops the mark of a memory the
removed one did not cover, a rule's too, and `after_removal` names every
one in the reply.

The store marks what no active memory replaces any more, whatever project
the others are in. One that only some sessions are shown replaces nothing
for the rest, so `settle_marks` marks those the store passed over.

A held fact is put back by its own restore, by an update that
sends its text or by a ``supersedes`` link it is given (`says_it_holds`).
Any other change leaves it held, and the reply says which it is
(`settled`). With the middle of a chain removed, its end is what counts,
so `before_removal` links the end to the oldest value: that one is replaced
as it was, not held, and every surface names what replaced it.

A memory that waits for the user (`outside_input`) replaces nothing yet, so its
removal uncovers nothing, and beside one the removal of another memory does. It
is linked to what that one had replaced all the same: once it is confirmed, it
replaces that.
"""

from __future__ import annotations

from collections.abc import Collection, Sequence
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

from .. import standing as _standing
from ..admission import Admission, covers
from ..membership import SEARCH_AUTO_SCOPE
from ..models import LinkType, Memory, MemoryLink
from ..store_returned import (
    counting,
    counts,
    link_past,
    overtaken,
    replaced_by,
    steps_over,
    waits,
)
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
    "say_left",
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


@dataclass(frozen=True)
class Removal:
    """What a removal needs to know of the memories under the memory `id`,
    read before it: `covered`, the ones it replaced for every session that
    is shown them, `wider`, the ones it replaced only for some, `home`,
    where it was shown itself, and `earlier`, the older values of its key,
    of which the last is the current one again on every device."""

    id: str
    covered: tuple[str, ...] = ()
    wider: tuple[str, ...] = ()
    home: Home | None = None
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
    # One that replaced it in turn, later, holds and is not uncovered.
    links = store.load_one(record_id).links
    links = [link for link in links if link.type == LinkType.SUPERSEDES]
    targets = [i.target_id for i in links]
    targets = [i for i in targets if not overtaken(store, record_id, i)]
    marks = store.returned_rows()
    _standing.bring_back(
        store, [i for i, row in marks.items() if row["via"] == record_id != i]
    )
    if not targets:
        return Removal(record_id, earlier=earlier)
    # And what one of them would replace that waits for the user.
    targets += steps_over(store, record_id)
    heads = replaced_by(store, record_id)
    _, caller = caller_anchoring(store, deps.config)
    admission = Admission.of(SEARCH_AUTO_SCOPE, caller)
    admission.prime([record_id, *targets, *heads])

    def covered(by: str) -> list[str]:
        newer = admission.home(by)
        return [i for i in targets if covers(admission, newer, admission.home(i))]

    replaced = covered(record_id)
    for head in heads:
        link_past(store, head, [i for i in covered(head) if i in replaced])
    # While it waits itself it has replaced none.
    targets = [i for i in targets if counts(store, record_id, i)]
    return Removal(
        record_id,
        covered=tuple(i for i in replaced if i in targets),
        wider=tuple(i for i in targets if i not in replaced),
        home=admission.home(record_id),
        earlier=earlier,
    )


def settle_marks(
    deps: ToolHandlers, removal: Removal, apart: Collection[str] = ()
) -> list[str]:
    """Leave the memories the removed one had replaced marked where they
    are out of force now, and unmarked where they hold; return the ones it
    was the last to replace for the sessions that were shown it.

    One it covered is out: it gets the mark the store did not give it
    because a memory only other sessions are shown replaces it too. One it
    did not cover was in force elsewhere all along, so its mark goes, and a
    rule's with it: nothing changed where it held. A rule whose home, or
    whose replacement's, is not known keeps its mark until it is read. The
    rules of `apart` are left as they are: the removed one stood in their
    place in its project alone, and `everywhere.put_back` settles them."""
    store = deps.store
    old = [
        i
        for i in [*removal.covered, *removal.wider]
        if i not in apart and store.has_memory(i)
    ]
    if not old:
        return []
    _, caller = caller_anchoring(store, deps.config)
    admission = Admission.of(SEARCH_AUTO_SCOPE, caller)
    left = {i: counting(store, i) for i in old}
    admission.prime([*old, *(head for heads in left.values() for head in heads)])

    def still(i: str) -> bool:
        where = admission.home(i) if i in removal.covered else removal.home
        return any(covers(admission, admission.home(head), where) for head in left[i])

    def at_home(i: str) -> bool:
        """Whether one that is left replaces it in its own project."""
        where = admission.home(i)
        return any(covers(admission, admission.home(head), where) for head in left[i])

    marks = store.returned_rows(old)

    def was_out(i: str) -> bool:
        """Whether another record had put it out before, wherever it is."""
        return i in removal.wider and marks.get(i, {}).get("via", removal.id) not in (
            removal.id,
            i,
        )

    back = [i for i in old if not still(i) and not was_out(i) and not at_home(i)]
    # Another memory replaces the rest wherever the removed one did, by the
    # chain it was part of or from a project above: the store reads neither,
    # and its mark would take them out of force where they hold. That the
    # removed one replaced them stays said of those it covered.
    rest = [i for i in old if i not in back]
    for i in rest:
        if i in removal.covered and marks.get(i, {}).get("via") == removal.id:
            store.drop_returned(i)
    _release(store, removal.id, [i for i in rest if i not in removal.covered])
    for i in back:
        if i in removal.covered:
            store.mark_returned(i, via=removal.id)
        elif removal.home is not None and admission.home(i) is not None:
            store.release_returned(i)
        else:
            _standing.bring_back(store, [i])
    return back


def say_left(deps: ToolHandlers, removal: Removal) -> None:
    """Before `removal` forgets a memory: say of each one it covers, and that
    others replace as well, that this one did too (`Store.say_replaced`).
    A tombstone would say it, and a forgotten memory leaves none. Said while the
    memory is active, it is no word on anything until that is gone."""
    store = deps.store
    if not store.has_memory(removal.id):
        store.keep_words(removal.id)
    for i in removal.covered:
        others = set(counting(store, i)) - {removal.id}
        if others and not waits(store, removal.id):
            store.say_replaced(i, via=removal.id)


def release_covered(deps: ToolHandlers, by: str, ids: Sequence[str]) -> None:
    """Drop the marks that an edit of the memory `by`, which no longer
    replaces `ids`, left on the ones another memory still does replace for
    every session that is shown them."""
    store = deps.store
    marked = [i for i, row in store.returned_rows(ids).items() if row["via"] == by]
    heads = {i: counting(store, i) for i in marked}
    if not any(heads.values()):
        return
    _, caller = caller_anchoring(store, deps.config)
    admission = Admission.of(SEARCH_AUTO_SCOPE, caller)
    admission.prime([*marked, *(head for found in heads.values() for head in found)])
    kept = [
        i
        for i, found in heads.items()
        if any(covers(admission, admission.home(h), admission.home(i)) for h in found)
    ]
    _release(store, by, kept)


def _release(store: Store, by: str, ids: Sequence[str]) -> None:
    for i, row in (store.returned_rows(ids) if ids else {}).items():
        if row["via"] == by:
            store.release_returned(i)


def after_removal(
    deps: ToolHandlers, removal: Removal, back: Sequence[str], reply: dict[str, Any]
) -> dict[str, Any]:
    """`reply` with the memories of `back` (`settle_marks`) that are out of
    force and no rule, or in force again, under ``uncovered``, the latter
    marked ``in_force``, and the calls that settle them."""
    store = deps.store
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
