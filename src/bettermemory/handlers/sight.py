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

from collections.abc import Collection, Iterable
from datetime import datetime, timezone
from typing import TYPE_CHECKING

from .. import identity
from ..events import HARNESS_SESSION_FIELD
from ..models import Memory, is_valid_ulid
from ..recall import CHANGE_KINDS, written_by_another
from ..search import raw_content_tokens
from ..store import MemoryNotFoundError, TombstonedError
from ..store_forget import has_synced
from ..store_returned import replaced_by
from ._shared import caller_anchoring
from .write_matches import Sight, _head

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


#: Before every row of a log.
_EVER = datetime(1970, 1, 1, tzinfo=timezone.utc)


def since_written(deps: ToolHandlers, memory: Memory) -> datetime:
    """Where the log's rows of the memory begin. Its dates can be another
    device's, by a clock that is ahead, and the rows are stamped by the one
    here."""
    return _EVER if has_synced(deps.store.conn) else memory.created


def _met(deps: ToolHandlers, memory_id: str, since: datetime) -> bool:
    """Whether a row of this session, or a pointer a hook showed it, names
    the memory."""
    session = deps.recorder.session_for_request()
    harness_session = identity.current_harness_session()
    return any(
        event.get("session") in (session, harness_session)
        or (
            harness_session is not None
            and event.get(HARNESS_SESSION_FIELD) == harness_session
        )
        for event in deps.store.events_known_to(
            CHANGE_KINDS,
            naming=memory_id,
            since=since,
            session=session,
            harness_session=harness_session,
        )
    )


def _replaced_unseen(deps: ToolHandlers, memory: Memory) -> str | None:
    """The memory that took the place of `memory`, when this session, which
    knows `memory`, never met it."""
    if not replaced_by(deps.store, memory.id):
        return None
    _, caller = caller_anchoring(deps.store, deps.config)
    head = _head(deps.store, memory.id, Sight.of(caller))
    since = since_written(deps, memory)
    if head is None or _met(deps, head, since):
        return None
    return head if _met(deps, memory.id, since) else None


def refuse_unseen(deps: ToolHandlers, memory_ids: Iterable[str]) -> None:
    """Refuse a call that says of each of `memory_ids` that it replaces or
    repeats it, where another session changed its text since this one last saw
    it, or replaced it with a memory this one never met. The caller judged the
    text it had read. Applied to the newer one, the answer takes the other
    session's text out of force, drops the caller's own as a repeat, or leaves
    two current versions of one fact, with neither session told. A memory_show
    is the sight the call needs to go through."""
    from .update import _changed_elsewhere

    for memory_id in dict.fromkeys(memory_ids):
        if not is_valid_ulid(memory_id):
            continue
        try:
            memory = deps.store.load_one(memory_id)
        except (MemoryNotFoundError, TombstonedError):
            continue
        if _changed_elsewhere(deps, memory):
            raise ValueError(
                f"nothing was written: another session changed {memory_id}, "
                "which this call replaces or repeats, since this session last saw "
                "it. Read it with memory_show, and send the call again if that "
                "still holds."
            )
        head = _replaced_unseen(deps, memory)
        if head is not None:
            raise ValueError(
                f"nothing was written: another session replaced {memory_id}, "
                f"which this call replaces or repeats, with {head}, which this "
                f"session has not seen. Read it with memory_show(id={head!r}), and "
                "send the call again, naming that one if it is the one meant."
            )


def _statements(text: str) -> set[str]:
    """The statements of a body, each a line or a sentence in it, without the
    mark of a list."""
    out: set[str] = set()
    for line in text.splitlines():
        words: list[str] = []
        for word in [*line.split(), ""]:
            if word:
                words.append(word)
            if words and (not word or word[-1] in ".!?"):
                out.add(" ".join(words).strip(" -*\u2022").casefold())
                words = []
    return out - {""}


def _is_new_wording(statement: str, dropped: set[str]) -> bool:
    """Whether `statement` puts one of the `dropped` in other words: it has
    half of that one's words and not all. One that has them all says more."""
    own = raw_content_tokens(statement)
    return any(
        not (words := raw_content_tokens(old)) <= own
        and 2 * len(words & own) >= len(words)
        for old in dropped
    )


def leaves_out_own_edit(read: str, stored: str, content: str) -> bool:
    """Whether `content` reads as an edit of `read`, the text this session
    last read, made without what the session itself changed since, `stored`.

    Agents that run at once in one conversation share its session, so what
    one of them just wrote counts as the other's own, and the log cannot
    tell that the other never saw it. The words can, as far as they go:

    - a text that holds a statement only the change brought was made with it;
    - a text that is `read` again takes the change back, which one agent does
      and an edit made beside it does not;
    - a text that holds again what the change took out was made without it;
    - a text that has nothing of what the change added, and not half of the
      words that came with any of it either, was made without it. With half
      of them it is the statement rewritten, as an agent does with its own.
      Words that `read` had tell nothing: a new statement names the subject
      again, and so does every edit. Nor does a statement put in other words
      (`_is_new_wording`): one agent changes a value twice in a row.

    The agent that drops its own new statement for another one is asked too,
    once: the reply is a sight of the text, and the same call then goes
    through."""
    was, now, new = _statements(read), _statements(stored), _statements(content)
    added, dropped = now - was, was - now
    if new == was or new & added:
        return False
    if new & dropped:
        return True
    known, words = raw_content_tokens(read), raw_content_tokens(content)
    brought = [
        fresh
        for statement in added
        if not _is_new_wording(statement, dropped)
        and (fresh := raw_content_tokens(statement) - known)
    ]
    return bool(brought) and all(
        2 * len(fresh & words) < len(fresh) for fresh in brought
    )


__all__ = ["leaves_out_own_edit", "note_overtaken"]
