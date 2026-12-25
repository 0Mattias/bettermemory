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
from ..search import raw_content_tokens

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
