"""Does what comes up get used? Counted from a store's own log.

bettermemory shows memories by itself in two places: at a session's start
(the `brief`) and beside a prompt (the `recall`). Of the memories each one
showed, this counts the share the conversation then used. A use counts only
when the reply repeated the memory's words, so the real share is higher.

    python bench/surface_use.py --days 30
    python bench/surface_use.py --store ~/.claude-memory --until 2026-12-13T00:00:00Z

The store is read through a read-only connection, and only counts are
printed: no memory, prompt, id, name or path.

A show is a `session_brief` row carrying ids (a resume's brief that
omitted every id its segment had shown leaves a row without, and showed
nothing) or a `prompt_recall` row carrying `rule` (a `prompt_recall`
written by the one-hit hook before the recall carries none). Each id a
show names is one memory shown. What the conversation did with it is read
from the rows after the show: a `show` of the id opened it, and an applied
`use` of it that carries an excerpt and is not the automatic one used it.
This is use after a show, not use because of it: a memory the model would
have opened anyway counts the same.

A row after the show belongs to the show's conversation by its
``harness_session`` stamp when it carries one, by its own session when
that is the conversation's (the hooks' rows), and otherwise by the
worktree bridge: the conversation whose hook row (a show or a Stop's
`turn_audited`) was the latest in the row's worktree before it. A
conversation any row is stamped for is joined by the stamp only, as the
hooks join it. A stamp is read by the hooks' rule (`sessions.runs_beside`):
Claude Code names the conversation anew on /clear and /resume while the
server keeps the id it was spawned with, so a row stamped with an id
whose hooks do not run beside the bridge's conversation (none at or
after its first hook row) joins that conversation.

Every count is over shows inside the window. The rows after a show are
read up to the id's next show in the same conversation, by either surface
(a compaction shows a brief's ids again, a recall may show an id a brief
showed), or else up to the window's end: an open or a use counts once, for
the latest show of the id before it.
"""

from __future__ import annotations

import argparse
import bisect
import json
import sqlite3
import sys
import types
from collections.abc import Iterable, Mapping
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

_ROOT = Path(__file__).resolve().parents[1]
if str(_ROOT / "src") not in sys.path:
    sys.path.insert(0, str(_ROOT / "src"))

from bettermemory import store_events  # noqa: E402
from bettermemory.config import load_config  # noqa: E402
from bettermemory.events import (  # noqa: E402
    HARNESS_SESSION_FIELD,
    HARNESS_STAMPED_KINDS,
)
from bettermemory.recall import SURFACE_BRIEF, SURFACE_RECALL  # noqa: E402
from bettermemory.recall_state import SOURCE_SUBAGENT  # noqa: E402
from bettermemory.sessions import hook_spans, renames, runs_beside  # noqa: E402
from bettermemory.store import STORE_FILENAME  # noqa: E402
from bettermemory.time_utils import parse_event_ts  # noqa: E402

# The surface a show is made by, keyed by its row's kind; a settlement's
# `surface` carries the same names.
_SURFACE_OF_KIND: dict[str, str] = {
    "session_brief": SURFACE_BRIEF,
    "prompt_recall": SURFACE_RECALL,
}
SURFACES: tuple[str, ...] = (SURFACE_BRIEF, SURFACE_RECALL)

# The rows read: the shows, what a conversation did after one, the Stop's
# rows, and every kind a harness stamp rides on (a conversation any of them
# is stamped for is joined by the stamp only).
_ROW_KINDS: frozenset[str] = frozenset(
    {"session_brief", "prompt_recall", "turn_audited", "segment_opened"}
    | HARNESS_STAMPED_KINDS
)


def is_surface_row(event: Mapping[str, Any]) -> bool:
    """True for a row the count reads."""
    return event.get("kind") in _ROW_KINDS


def is_surface_show(event: Mapping[str, Any]) -> bool:
    """True for a show of the recall surface: a `session_brief` row that
    printed (a brief that omitted every id its segment had shown leaves one
    with no ids, and showed nothing) and not into a subagent at its start,
    since no Stop says what that did with it, or a `prompt_recall` row
    carrying the rule that delivered it."""
    kind = event.get("kind")
    if kind == "session_brief":
        return event.get("source") != SOURCE_SUBAGENT and bool(_ids(event.get("ids")))
    return kind == "prompt_recall" and isinstance(event.get("rule"), str)


def _anchors_conversation(event: Mapping[str, Any]) -> bool:
    """True for a hook row the worktree bridge anchors a conversation on:
    a show of either surface, a brief that printed nothing (the
    SessionStart ran under the session's id all the same), or a Stop's
    `turn_audited`."""
    kind = event.get("kind")
    return kind in ("session_brief", "turn_audited") or is_surface_show(event)


def surface_of(event: Mapping[str, Any]) -> str | None:
    """The surface a show row was made by, or None for any other row."""
    if not is_surface_show(event):
        return None
    return _SURFACE_OF_KIND[str(event.get("kind"))]


def shown_ids(event: Mapping[str, Any]) -> list[str]:
    """The ids a show row put in front of the model, in its order."""
    field_name = "ids" if event.get("kind") == "session_brief" else "shown_ids"
    return _ids(event.get(field_name))


def session_of(event: Mapping[str, Any]) -> str | None:
    session = event.get("session") or event.get("session_id")
    return session if isinstance(session, str) and session else None


def _ids(value: Any) -> list[str]:
    if isinstance(value, str) and value:
        return [value]
    if not isinstance(value, list):
        return []
    out: list[str] = []
    for item in value:
        if isinstance(item, str) and item and item not in out:
            out.append(item)
    return out


def _str(value: Any) -> str | None:
    return value if isinstance(value, str) and value else None


def _in_window(
    stamp: datetime | None, start: datetime | None, end: datetime | None
) -> bool:
    if stamp is None:
        return start is None and end is None
    return (start is None or stamp >= start) and (end is None or stamp < end)


def _attested(event: Mapping[str, Any], memory_id: str) -> bool:
    """Whether an applied `use` row attests `memory_id`: not the auto
    fallback, with a non-empty excerpt in the id's slot."""
    if event.get("outcome") != "applied" or event.get("auto") is True:
        return False
    if event.get("attribution") == "auto":
        return False
    ids = event.get("ids") or event.get("memory_ids")
    excerpts = event.get("claim_excerpts")
    if not isinstance(ids, list) or not isinstance(excerpts, list):
        return False
    for index, value in enumerate(ids):
        if value != memory_id or index >= len(excerpts):
            continue
        excerpt = excerpts[index]
        if isinstance(excerpt, str) and excerpt.strip():
            return True
    return False


@dataclass(frozen=True)
class _After:
    """A row after a show that may be what the conversation did with it."""

    stamp: datetime
    kind: str
    ids: tuple[str, ...]
    event: Mapping[str, Any]


def _conversation_rows(
    rows: list[Mapping[str, Any]], end: datetime | None
) -> dict[str, list[_After]]:
    """The `show` and `use` rows, each under the conversation it joins.

    Walks the rows in log order, holding per worktree the conversation of
    the latest hook row there (the bridge); a row stamped with a harness
    session joins that one unless its hooks do not run beside the
    bridge's answer (`sessions.runs_beside`: the stamp is that window's own
    server under the id it had before a /clear or /resume), a row
    recorded under a conversation's own id joins it, and any other row
    joins the bridge's answer for its worktree. The bridge never answers
    with a conversation any row is stamped for. Rows at or
    after `end` take no part, so a window's report does not move when the
    log grows past it."""
    bounded: list[Mapping[str, Any]] = []
    for row in rows:
        stamp = parse_event_ts(row.get("ts"))
        if stamp is not None and (end is None or stamp < end):
            bounded.append(row)
    conversations: set[str] = set()
    stamped: set[str] = set()
    for row in bounded:
        if _anchors_conversation(row):
            hook_session = session_of(row)
            if hook_session is not None:
                conversations.add(hook_session)
        harness = _str(row.get(HARNESS_SESSION_FIELD))
        if harness is not None:
            stamped.add(harness)
    spans, renamed = hook_spans(bounded), renames(bounded)
    latest: dict[str, str] = {}
    out: dict[str, list[_After]] = {}
    for row in bounded:
        kind = row.get("kind")
        stamp = parse_event_ts(row.get("ts"))
        assert stamp is not None
        worktree = _str(row.get("worktree_root"))
        session = session_of(row)
        if _anchors_conversation(row):
            if worktree is not None and session is not None:
                latest[worktree] = session
            continue
        if kind not in ("show", "use"):
            continue
        bridged = latest.get(worktree) if worktree is not None else None
        if bridged in stamped:
            bridged = None
        conversation = _str(row.get(HARNESS_SESSION_FIELD))
        if conversation is not None:
            # A server keeps the id it was spawned with across a /clear or
            # /resume: a stamp whose hooks do not run beside the bridged
            # conversation is that window's own server under its old id.
            if (
                bridged is not None
                and conversation != bridged
                and not runs_beside(spans, conversation, bridged, renamed)
            ):
                conversation = bridged
        elif session in conversations:
            conversation = session
        else:
            conversation = bridged
        if conversation is None:
            continue
        ids = (
            _ids(row.get("id"))
            if kind == "show"
            else _ids(row.get("ids") or row.get("memory_ids"))
        )
        if ids:
            out.setdefault(conversation, []).append(
                _After(stamp=stamp, kind=str(kind), ids=tuple(ids), event=row)
            )
    return out


def _reshown(
    rows: list[Mapping[str, Any]], end: datetime | None
) -> dict[tuple[str, str], list[tuple[datetime, int]]]:
    """Per conversation and id, when a show (of either surface) put the
    id in front of the model before `end`: (timestamp, log position),
    sorted."""
    out: dict[tuple[str, str], list[tuple[datetime, int]]] = {}
    for index, row in enumerate(rows):
        if not is_surface_show(row):
            continue
        session = session_of(row)
        stamp = parse_event_ts(row.get("ts"))
        if session is None or stamp is None or (end is not None and stamp >= end):
            continue
        for memory_id in shown_ids(row):
            out.setdefault((session, memory_id), []).append((stamp, index))
    for times in out.values():
        times.sort()
    return out


def _next_show(
    reshown: Mapping[tuple[str, str], list[tuple[datetime, int]]],
    session: str | None,
    memory_id: str,
    stamp: datetime | None,
    index: int,
) -> datetime | None:
    """When the id is next shown in the conversation after the show at
    (`stamp`, `index`), or None: the show's follow-ups for the id end
    there, so an open or a use counts for the latest show before it."""
    if session is None or stamp is None:
        return None
    times = reshown.get((session, memory_id), [])
    position = bisect.bisect_right(times, (stamp, index))
    return times[position][0] if position < len(times) else None


@dataclass
class _Tally:
    shows: int = 0
    shown: int = 0
    opened: int = 0
    used: int = 0

    def to_dict(self) -> dict[str, Any]:
        return {
            "shows": self.shows,
            "shown": self.shown,
            "opened": self.opened,
            "used": self.used,
            "used_share": round(self.used / self.shown, 4) if self.shown else None,
        }


def measure(
    events: Iterable[Mapping[str, Any]],
    *,
    start: datetime | None,
    end: datetime | None,
) -> dict[str, dict[str, Any]]:
    """Per surface over [start, end): how often it showed anything
    (``shows``), how many memories it showed, and how many of them were then
    opened and used."""
    rows = [e for e in events if isinstance(e, Mapping) and is_surface_row(e)]
    after = _conversation_rows(rows, end)
    reshown = _reshown(rows, end)
    tallies = {surface: _Tally() for surface in SURFACES}
    for index, show in enumerate(rows):
        surface = surface_of(show)
        stamp = parse_event_ts(show.get("ts"))
        if surface is None or not _in_window(stamp, start, end):
            continue
        session = session_of(show)
        tally = tallies[surface]
        tally.shows += 1
        later = [
            row
            for row in after.get(session or "", [])
            if stamp is not None and row.stamp >= stamp
        ]
        for memory_id in shown_ids(show):
            tally.shown += 1
            until = _next_show(reshown, session, memory_id, stamp, index)
            mine = [
                row
                for row in later
                if memory_id in row.ids and (until is None or row.stamp < until)
            ]
            tally.opened += any(row.kind == "show" for row in mine)
            tally.used += any(
                row.kind == "use" and _attested(row.event, memory_id) for row in mine
            )
    return {surface: tally.to_dict() for surface, tally in tallies.items()}


def read_events(path: Path) -> list[dict[str, Any]]:
    """The log rows of the store file at `path`, in the product's event
    shape, through a connection that cannot write."""
    conn = sqlite3.connect(f"{path.resolve().as_uri()}?mode=ro", uri=True)
    try:
        return list(store_events.iter_events(types.SimpleNamespace(_conn=conn)))  # type: ignore[arg-type]
    finally:
        conn.close()


def render(doc: Mapping[str, Any]) -> str:
    lines = [f"{doc['window']['since']} to {doc['window']['until']}"]
    for surface, title in (
        (SURFACE_RECALL, "beside a prompt"),
        (SURFACE_BRIEF, "at a session's start"),
    ):
        row = doc[surface]
        share = "" if row["used_share"] is None else f", {100 * row['used_share']:.0f}%"
        lines.append(
            f"{title}: {row['used']} of {row['shown']} used{share} "
            f"({row['opened']} opened), shows: {row['shows']}"
        )
    return "\n".join(lines) + "\n"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=(__doc__ or "").split("\n\n")[0])
    parser.add_argument(
        "--store",
        type=Path,
        help="The store's directory or its file. Default: the one the settings name.",
    )
    parser.add_argument("--days", type=float, default=30, help="Default: 30.")
    parser.add_argument(
        "--until",
        type=parse_event_ts,
        default=datetime.now(timezone.utc),
        metavar="TS",
        help="The window's end, as 2026-12-13T00:00:00Z. Default: now.",
    )
    parser.add_argument("--json", action="store_true", help="Print JSON.")
    args = parser.parse_args(argv)
    if args.until is None or args.days <= 0:
        parser.error("--until takes a time with its zone, --days a number above 0")
    path = args.store or load_config().storage.resolved_directory()
    if path.is_dir():
        path = path / STORE_FILENAME
    if not path.is_file():
        parser.error("there is no version 9 store there")
    start = args.until - timedelta(days=args.days)
    doc: dict[str, Any] = {
        "window": {"since": start.isoformat(), "until": args.until.isoformat()},
        **measure(read_events(path), start=start, end=args.until),
    }
    sys.stdout.write(json.dumps(doc, indent=2) + "\n" if args.json else render(doc))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
