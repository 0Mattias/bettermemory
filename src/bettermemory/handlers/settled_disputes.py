"""A correction that ends a disagreement between two memories.

Two memories that give one thing different values are filed as a pair
(`conflicts`), and a verdict of ``contradiction`` links them with
``contradicts``. Both leave a mark on both: the session brief and the
recall say "disputed", a search lists `contradicts` and asks for a check.
What settles it is a new text for the side that was wrong. Without this,
nothing noticed that text: the right value stayed disputed at every session
start, for good once the pair was linked.

So an update of the text asks of each memory the edited one was in
disagreement with whether they still state different values
(`write_matches.states_another_value`, what the write asks). When they did
before the edit and do not after it, the pair is set aside and the link
dropped, as a ``compatible`` verdict does, and the reply names the other
one. A pair the edit leaves apart, or one filed on other words than a
value, stays.
"""

from __future__ import annotations

import logging
import sqlite3
from typing import TYPE_CHECKING, Any

from .._response import contradicting_ids
from ..admission import Admission
from ..conflicts import ConflictQueue, _pair_id
from ..membership import SEARCH_AUTO_SCOPE
from ..models import Memory
from ._shared import caller_anchoring
from .conflicts import _clear_contradicts_links
from .write_matches import states_another_value

if TYPE_CHECKING:
    from .._handlers import ToolHandlers

log = logging.getLogger("bettermemory.write")

__all__ = ["named_in", "settled_by"]

_NOTE = "an edit of one of the two ended the disagreement"
_HINT = (
    "This text no longer disagrees with the memories under `agrees_with`, so none "
    "of them is marked as disputed with it any more."
)


def _disputing(deps: ToolHandlers, record_id: str) -> list[str]:
    """The active memories `record_id` is in a pending pair or a
    ``contradicts`` link with."""
    filed = [
        b if a == record_id else a
        for a, b, _pair in deps.store.open_conflict_pairs()
        if record_id in (a, b)
    ]
    linked = contradicting_ids(deps.store, [record_id]).get(record_id, [])
    return list(dict.fromkeys([*filed, *linked]))


def settled_by(deps: ToolHandlers, existing: Memory, updated: Memory) -> list[str]:
    """Settles what the committed edit from `existing` to `updated` ends, and
    returns the memories its new text no longer disagrees with, the ones this
    session may be shown. Best-effort: the edit is committed already."""
    if updated.body == existing.body:
        return []
    settled: list[str] = []
    try:
        for other in deps.store.get_many(_disputing(deps, updated.id)):
            if not states_another_value(existing.body, other):
                continue
            if states_another_value(updated.body, other):
                continue
            ConflictQueue(deps.store).resolve(
                _pair_id(updated.id, other.id),
                status="dismissed",
                note=_NOTE,
                member_bodies={updated.id: updated.body, other.id: other.body},
            )
            _clear_contradicts_links(deps, updated.id, other.id)
            settled.append(other.id)
    except (OSError, ValueError, sqlite3.Error) as exc:
        log.warning(
            "whether the edit of %s ended a disagreement was not settled (%s: %s)",
            updated.id,
            exc.__class__.__name__,
            exc,
        )
    if not settled:
        return []
    _, caller = caller_anchoring(deps.store, deps.config)
    return list(Admission.of(SEARCH_AUTO_SCOPE, caller).admitted_ids(settled))


def named_in(response: dict[str, Any], settled: list[str]) -> dict[str, Any]:
    """`response` with the memories of `settled_by` under ``agrees_with``."""
    if not settled:
        return response
    given = response.get("hint")
    return {
        **response,
        "agrees_with": settled,
        "hint": f"{given} {_HINT}" if given else _HINT,
    }
