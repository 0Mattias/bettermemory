"""What the log says a session has seen of a memory.

The prompt recall points at nothing its session segment has seen
(`_seen_in_log`), and an edit of a text another session changed meanwhile is
asked again (`changed_since_seen`, `written_by_another`,
`read_before_own_edits`). All four read rows and nothing else, in the order
of the log.

This module lives apart from `recall.py` to keep each module under the
package's 2,000-line bound (ENG-96); `recall` imports it and re-exports what
callers import from there.
"""

from __future__ import annotations

from collections.abc import Collection, Iterable, Mapping
from datetime import datetime
from typing import Any

from .events import HARNESS_SESSION_FIELD, wrote_text
from .recall_state import _str_ids, agent_of
from .sessions import _session_of
from .time_utils import parse_event_ts

# The kinds whose ids count as retrieved, written or updated in a segment.
_SEEN_KINDS: frozenset[str] = frozenset(
    {"search", "show", "list", "list_active", "write", "update"}
)
# The two show rows and the field each names its ids in: read beside the
# kinds above, so a pointer's place in the log is known when another
# session changes the memory's text after it.
_SHOWN_FIELDS: Mapping[str, str] = {
    "prompt_recall": "shown_ids",
    "session_brief": "ids",
}


def _seen_in_log(
    events: Iterable[dict[str, Any]],
    *,
    since: datetime,
    own_since: datetime,
    sessions: Collection[str],
    worktree_root: str | None,
    harness_session: str | None = None,
    renamed_at: datetime | None = None,
    shown: Collection[str] = (),
) -> set[str]:
    """The ids `shown` in the segment by either surface and the ones
    retrieved (a search, list or show hit), written or updated in it, from
    the log, less those whose text another session changed since.

    The rows are read in log order. An update of the content that is not
    this conversation's takes its id out, whatever the conversation saw
    before it, and a later sight puts it back: the row that showed an id of
    `shown`, a retrieval, its own update. An update of anything
    else about a record leaves the text the agent holds as it was.

    Two halves, the union the audit's retrieval shield counts
    (`audit._count_recent_retrievals`): events recorded under one of
    `sessions` (the harness session and the bridged server session) at
    or after `own_since`, and events stamped with the caller's worktree
    under any session at or after `since`, the segment's start. The two
    cuts differ for a session's first segment, which began when the
    session did, a moment no record may carry (a brief is recorded only
    when one was shown): the caller passes the idle window for its own
    sessions there, and the first sight of the session for the worktree
    half, which would otherwise reach back into an earlier conversation
    in the same checkout. The worktree half errs toward holding a pointer
    back: a concurrent session's retrieval in the same checkout counts.

    An event stamped with a harness session (`events.HARNESS_SESSION_FIELD`)
    is this conversation's, under the own cut, when the stamp names
    `harness_session` or its session is one of `sessions` (a server whose
    stamp predates a /clear, which the bridge joined) and it came at or
    after `renamed_at`, when this conversation took its id: what that
    server did before is another conversation's. Never by worktree: the
    two halves above are the bridge for events that carry no stamp."""
    seen = set(shown)
    for event in events:
        kind = event.get("kind")
        if kind not in _SEEN_KINDS and kind not in _SHOWN_FIELDS:
            continue
        stamp = parse_event_ts(event.get("ts"))
        if stamp is None:
            continue
        if isinstance(kind, str) and kind in _SHOWN_FIELDS:
            if (
                harness_session is not None
                and _session_of(event) == harness_session
                and agent_of(event) is None
                and stamp >= since
            ):
                # `shown` decides what was shown (a subagent's brief is taken
                # back out of it); the row says where in the log.
                ids = _str_ids(event.get(_SHOWN_FIELDS[kind]))
                seen.update(i for i in ids if i in shown)
            continue
        stamped = event.get(HARNESS_SESSION_FIELD)
        if isinstance(stamped, str) and stamped:
            # Another stamp joins through its session alone: a server
            # stamped with this window's id from before a /clear is in
            # `sessions` by the bridge, another window's never is.
            own = stamped == harness_session or (
                (event.get("session") or event.get("session_id")) in sessions
                and (renamed_at is None or stamp >= renamed_at)
            )
            here = False
        else:
            own = (event.get("session") or event.get("session_id")) in sessions
            here = (
                worktree_root is not None
                and event.get("worktree_root") == worktree_root
                and stamp >= since
            )
        if not ((own and stamp >= own_since) or here):
            if not own and wrote_text(event):
                seen.discard(event["id"])
            continue
        if kind in ("show", "write", "update"):
            # A refused write or update carries a status; a committed
            # update carries none, a committed write may say so.
            if kind != "show" and event.get("status", "committed") != "committed":
                continue
            memory_id = event.get("id")
            if isinstance(memory_id, str):
                seen.add(memory_id)
            continue
        seen.update(
            _str_ids(
                event.get("returned") or event.get("memory_ids") or event.get("hit_ids")
            )
        )
    return seen


def _wrote_text(event: Mapping[str, Any]) -> bool:
    """Whether `event` set a record's body: an update of it, or a write (a
    write of a memory that was there before rewrote it)."""
    return wrote_text(event)


def _set_part(event: Mapping[str, Any], part: str) -> bool:
    """Whether `event` set `part` of a record: its ``scopes`` or its
    ``links``, or, with none named, its text. A write that rewrote a memory set all."""
    if not part or event.get("kind") == "write":
        return _wrote_text(event)
    fields = event.get("fields")
    return (
        event.get("kind") == "update"
        and event.get("status", "committed") == "committed"
        and isinstance(fields, list)
        and part in fields
    )


def _is_own(
    event: Mapping[str, Any], session: str, harness_session: str | None
) -> bool:
    """Whether `event` was recorded under `session` or carries the stamp
    `harness_session`."""
    return event.get("session") == session or (
        harness_session is not None
        and event.get(HARNESS_SESSION_FIELD) == harness_session
    )


def written_by_another(
    events: Iterable[Mapping[str, Any]],
    memory_id: str,
    *,
    session: str,
    harness_session: str | None = None,
    part: str = "",
) -> bool:
    """Whether any of `events` set `part` of `memory_id` (`_set_part`) in
    another session: without one `changed_since_seen` is False, whatever else
    the log holds."""
    return any(
        event.get("id") == memory_id
        and _set_part(event, part)
        and not _is_own(event, session, harness_session)
        for event in events
    )


#: The rows `changed_since_seen` reads.
CHANGE_KINDS: frozenset[str] = _SEEN_KINDS.union(_SHOWN_FIELDS)


def changed_since_seen(
    events: Iterable[Mapping[str, Any]],
    memory_id: str,
    *,
    session: str,
    harness_session: str | None = None,
    hit_is_whole: bool = False,
    part: str = "",
) -> bool:
    """Whether another session changed `memory_id`'s text after this one
    last saw it, from the log in its order: what an edit made of the whole
    text would undo.

    A row is this session's when it was recorded under `session`, the
    server's own id for the request, or is stamped with `harness_session`.
    A `memory_show`, in as many parts as its text needs, its write and its
    own edit of the text are sights of the whole of it, and so are a
    ``stale`` update, whose reply gave the text, a search that expanded the
    memory, and one whose row names it under `whole`. Any other hit carries a
    snippet: the whole text when that is short, which the caller says with
    `hit_is_whole` (of the text as it stands, the only one a hit after the
    last change can have shown), else a part that need not hold what was
    changed. A write refused for a rule quotes the rule and counts as such
    a hit: its hint has the call sent again to replace it. Such a hit, a pointer a hook showed and any other update of
    its own say that it knew the memory, not that it read the text as it
    then stood, so a change before one still counts. False for a session
    that never met the memory.

    A change's row is written in its own transaction and stands where the
    change does. A sight's is written after the text was read, and one that
    another session's change got ahead of is followed by a row that says so,
    ``overtaken``: what it showed may be the text from before.

    With `part` ``scopes`` or ``links`` the same is asked of that list, which
    an update replaces as it does the text. A `memory_show` and a ``stale``
    reply give both; no hit gives either."""
    known = changed = False
    for event in events:
        kind = event.get("kind")
        if isinstance(kind, str) and kind in _SHOWN_FIELDS:
            if harness_session is not None and event.get("session") == harness_session:
                known = known or memory_id in _str_ids(event.get(_SHOWN_FIELDS[kind]))
            continue
        named = _str_ids(
            event.get("id")
            or event.get("returned")
            or event.get("memory_ids")
            or event.get("hit_ids")
        )
        quoted = event.get("status") == "refused_standing" and memory_id in _str_ids(
            event.get("standing")
        )
        if kind not in _SEEN_KINDS or not (quoted or memory_id in named):
            continue
        wrote = _set_part(event, part)
        if not _is_own(event, session, harness_session):
            changed = changed or (known and wrote)
            continue
        if event.get("overtaken"):
            known = changed = True
            continue
        if kind in ("write", "update"):
            whole = (
                wrote
                or event.get("status") == "stale"
                or (quoted and hit_is_whole and not part)
            )
        else:
            whole = kind == "show" or (
                not part
                and (
                    hit_is_whole
                    or event.get("expanded_id") == memory_id
                    or memory_id in _str_ids(event.get("whole"))
                )
            )
        if whole:
            changed = False
        known = True
    return changed


def read_before_own_edits(
    events: Iterable[Mapping[str, Any]],
    memory_id: str,
    *,
    session: str,
    harness_session: str | None = None,
    hit_is_whole: bool = False,
) -> int | None:
    """The ``seq`` of the row at which this session last read `memory_id`
    before it edited the text, when nothing gave it the text since; None
    when it has read the text as it stands, never read it, or did not edit
    it since. `events` are numbered (`Store.events_known_to`).

    One agent knows what it wrote. Agents that run at once in one
    conversation share its session, and what one of them wrote is here as
    much the session's own: only the row they both read from tells that a
    text may be made without it (`handlers.sight.leaves_out_own_edit`)."""
    edited = False
    for event in reversed(list(events)):
        kind = event.get("kind")
        if not _is_own(event, session, harness_session):
            continue
        returned = _str_ids(event.get("returned"))
        read = (
            (kind == "show" and event.get("id") == memory_id)
            or (kind == "search" and memory_id in returned)
            or (
                kind == "update"
                and event.get("status") == "stale"
                and event.get("id") == memory_id
            )
        )
        if read and edited:
            seq = event.get("seq")
            return seq if isinstance(seq, int) else None
        if read:
            # A hit with a part of the text is no sight of the edit.
            if (
                kind != "search"
                or hit_is_whole
                or event.get("expanded_id") == memory_id
                or memory_id in _str_ids(event.get("whole"))
            ):
                return None
        elif event.get("id") == memory_id and _wrote_text(event):
            edited = True
    return None
