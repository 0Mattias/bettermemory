"""What a session saw of a memory, when another one changed it meanwhile.

`memory_update` and `memory_remove` ask the log whether another session
changed a memory after this one last saw it (`recall.changed_since_seen`),
and read the rows in log order: a change before a sight was seen, one after
it was not. A change's row is written in the change's own transaction, so it
stands where the change does. The row of a sight cannot: a `memory_show`, a
search or a ``stale`` reply is recorded after the text was read, and a change
that lands in between stands before the row that never showed it.

So the read notes where the log ended before it began (`write_settle.log_end`)
and, once its row is written, asks whether another session changed what it
showed since (`note_overtaken`). The session has not been answered yet, so no
edit of its own can come in between.
"""

from __future__ import annotations

from collections.abc import Collection
from typing import TYPE_CHECKING

from .. import identity
from ..recall import written_by_another

if TYPE_CHECKING:
    from .._handlers import ToolHandlers


def note_overtaken(
    deps: ToolHandlers, ids: Collection[str], read_at: int, *, search: bool = False
) -> None:
    """Record, as one more ``show`` row, or ``search`` row for a `search`,
    marked ``overtaken``, which of the `ids` just shown another session changed after the log row `read_at`:
    what was shown of them may be the text from before. A change that landed
    after `read_at` and before the text was read is marked too, which costs
    a later edit one ``stale`` reply and never a change."""
    changes = list(deps.store.events_after(read_at, ("update", "write")))
    for i in dict.fromkeys(ids):
        # What a sync brought has no row of a session's.
        came = deps.store.texts_arrived(i, after=read_at)
        changes += [event for _, event in came]
    if not changes:
        return
    session = deps.recorder.session_for_request()
    harness_session = identity.current_harness_session()
    late = [
        i
        for i in dict.fromkeys(ids)
        if written_by_another(
            changes, i, session=session, harness_session=harness_session
        )
    ]
    if not late:
        return
    if search:
        deps.recorder.record("search", returned=late, overtaken=True)
    else:
        for i in late:
            deps.recorder.record("show", id=i, overtaken=True)


__all__ = ["note_overtaken"]
