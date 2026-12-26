"""The outside-input label: a memory written in a session that read
outside content waits for the owner before it is delivered unasked.

A session that called WebFetch, WebSearch, another server's MCP tool or
an MCP resource has read text neither the user nor the local machine
wrote. A memory that session then writes may carry that text, and three
surfaces put memory text in front of the model without a tool call: the
rule check at a tool call (`rule_check`), the session brief
(`recall._select_brief`) and the prompt recall pointer
(`recall._choose_hits`). Any of them would read a sentence a page
planted as if the owner had said it.

Where the label comes from. The plugin's PreToolUse hook is bound to
the outside tools as well as to the writing ones. The client posts such
a call (`_daemon_client._pre_tool_worth_posting`), and the daemon notes
the tool under the harness session (`OUTSIDE.note`, in this process
only, never written anywhere, as `recall.WORDS` holds the user's
prompts). PreToolUse fires before the tool runs, so the note is in
place before any write the result could lead to. A memory_write or
memory_update that commits in a session with a note gets one
``outside_input`` state row on the signed log naming the record and the
tools (`label_committed`). The model sets nothing and clears nothing.

What it changes. While a record's newest ``outside_input`` row has no
``outside_confirmed`` row after it (`withheld`), the brief does not
deliver it, prompt recall holds it back (reason ``outside_input``), and
the rule check restates only the rule lines the user typed. The record
stays stored, and search, memory_show and memory_list read it as before:
holding outside evidence out of what the model can find was the cost a
provenance ranking paid in the literature, and the label does not pay it.

The user's own rules. A rule the user dictates in a session that had
searched the web is still the user's. At the commit, each rule line of
the body (`rule_check.rule_lines`) that the prompt hook saw the user
type in the caller's checkout (`recall.WORDS.holds`, the check a
standing change's ``said`` passes) is kept on the row as its sha256
(`owner_lines`), and the rule check restates those lines. A line the
user did not type, a sentence from a page among them, waits. A rule the
model paraphrased also waits: only the user's words pass.

Confirming. `bettermemory outside confirm ID` writes the
``outside_confirmed`` row. It needs a terminal on both ends and the id
typed back, which keeps the session that wrote the memory from
confirming it in passing; an agent with a pseudo-terminal can still
drive it, so it is defense in depth and not a boundary (SECURITY.md:
an agent running as the user holds the store's key). Nothing else says
that a memory waits, so the reply of the call that left it waiting, or that
was refused as a repeat of it, names the memory and the command (`say_waiting`).

What it misses. A daemon restart forgets the notes, so a write right
after one is not labeled. A client that declares no harness session is
never labeled. Outside content reached through Bash (curl and kin) is
not seen. A labeled memory's content can still be repeated into an
unlabeled one by a later, clean session.
"""

from __future__ import annotations

import hashlib
import threading
from collections import OrderedDict
from collections.abc import Collection, Iterable, Mapping, Sequence
from dataclasses import dataclass
from datetime import datetime, timezone
from typing import TYPE_CHECKING, Any

from .models import LinkType

if TYPE_CHECKING:
    from .admission import RecordView
    from .store import Store

__all__ = [
    "CONFIRMED_KIND",
    "CONNECTION",
    "KINDS",
    "LABEL_KIND",
    "MAX_TOOLS",
    "OUTSIDE",
    "Label",
    "OutsideSeen",
    "Unconfirmed",
    "confirm",
    "fold",
    "is_outside_tool",
    "label_committed",
    "line_sha",
    "note_pre_tool",
    "owner_lines",
    "pending",
    "say_waiting",
    "serve_connections",
    "session_tools",
    "withheld",
]

#: What the label names of a memory that came through a remote connection
#: (`remote`), before the connection's name. No hook saw the user there, so on
#: the user's own computers it waits like text from outside. Only the process
#: that serves the connections shows it to them as it stands.
CONNECTION = "connection:"
_SERVES = False


def serve_connections(on: bool = True) -> None:
    """Say that this process serves the remote connections, whose memories
    wait for nobody in it."""
    global _SERVES
    _SERVES = on


def _counts(tools: Iterable[str]) -> bool:
    """Whether a label with `tools` holds a memory back in this process."""
    return not _SERVES or any(not tool.startswith(CONNECTION) for tool in tools)


#: The state row a labeled commit writes, and the one confirming writes.
LABEL_KIND = "outside_input"
CONFIRMED_KIND = "outside_confirmed"
KINDS: tuple[str, ...] = (LABEL_KIND, CONFIRMED_KIND)

#: The distinct tools a row names, first seen first.
MAX_TOOLS = 8
#: Sessions the process keeps notes for, least recently noted dropped.
MAX_SESSIONS = 500

_OWN_PLUGIN_PREFIX = "plugin_bettermemory_"
_NAME_CHARS = frozenset(
    "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-"
)
_WEB_TOOLS = frozenset({"WebFetch", "WebSearch"})
_RESOURCE_TOOLS = frozenset({"ReadMcpResourceTool", "ListMcpResourcesTool"})
_EPOCH = datetime(1970, 1, 1, tzinfo=timezone.utc)


def _own_server(server: str) -> bool:
    """Whether `server` is bettermemory's own MCP server: ``bettermemory``,
    or the name the plugin gives it (``plugin_bettermemory_<name>``)."""
    if server == "bettermemory":
        return True
    rest = server[len(_OWN_PLUGIN_PREFIX) :]
    return (
        server.startswith(_OWN_PLUGIN_PREFIX)
        and bool(rest)
        and all(c in _NAME_CHARS for c in rest)
    )


def _mcp_server(name: str) -> str | None:
    if not name.startswith("mcp__"):
        return None
    server, sep, _tool = name[len("mcp__") :].partition("__")
    return server if sep and server else None


def is_outside_tool(name: object, tool_input: object = None) -> bool:
    """Whether a call to `name` returns text from outside the user and the
    machine: WebFetch, WebSearch, any MCP tool of a server other than
    bettermemory's own, and the MCP resource tools unless they name
    bettermemory's server (`tool_input`'s ``server``)."""
    if not isinstance(name, str):
        return False
    if name in _WEB_TOOLS:
        return True
    if name in _RESOURCE_TOOLS:
        server = tool_input.get("server") if isinstance(tool_input, Mapping) else None
        return not (isinstance(server, str) and _own_server(server))
    server = _mcp_server(name)
    return server is not None and not _own_server(server)


class OutsideSeen:
    """The outside tools each harness session called, per store, in this
    process only: what `label_committed` names on a row. Sticky for the
    session's life in the process (a session that read a page once may
    carry its text into any later write), capped at `MAX_TOOLS` per
    session and `MAX_SESSIONS` sessions."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._tools: OrderedDict[tuple[str, str], list[str]] = OrderedDict()

    def note(self, store_path: object, session: str, tool: str) -> None:
        key = (str(store_path), session)
        with self._lock:
            held = self._tools.get(key)
            if held is None:
                held = []
                self._tools[key] = held
                while len(self._tools) > MAX_SESSIONS:
                    self._tools.popitem(last=False)
            else:
                self._tools.move_to_end(key)
            if tool not in held and len(held) < MAX_TOOLS:
                held.append(tool)

    def tools(self, store_path: object, session: str | None) -> list[str]:
        if not session:
            return []
        with self._lock:
            return list(self._tools.get((str(store_path), session), ()))

    def clear(self) -> None:
        with self._lock:
            self._tools.clear()


#: The process's one table of notes (the daemon's for its lifetime).
OUTSIDE = OutsideSeen()


def session_tools(store_path: object, session: str | None) -> list[str]:
    """The outside tools `session` called that hold back what it writes."""
    tools = OUTSIDE.tools(store_path, session)
    return tools if tools and _counts(tools) else []


def note_pre_tool(store_path: object, payload: Mapping[str, Any]) -> bool:
    """Note a PreToolUse payload's outside call under its session; whether
    it was one. The rule check returns no answer for such a call."""
    name = payload.get("tool_name")
    if not is_outside_tool(name, payload.get("tool_input")):
        return False
    session = payload.get("session_id")
    if isinstance(session, str) and session and isinstance(name, str):
        OUTSIDE.note(store_path, session, name)
    return True


def line_sha(line: str) -> str:
    """The sha256 a row keeps for a rule line: of the line with whitespace
    and case folded, as the user's words are compared."""
    folded = " ".join(line.split()).casefold()
    return hashlib.sha256(folded.encode("utf-8")).hexdigest()


def _spellings(line: str) -> list[str]:
    """The spans of a rule line that may be the user's words as typed: the
    line without its closing mark, and what follows its last colon when
    what comes before it says no rule of its own (a record often quotes
    the user after "the owner's words:"). A head with a normative word
    ("Docs must go to /tmp/x.md: <the user's words>") is not an
    attribution, and the line it heads is restated whole, so the user's
    words in its tail do not carry it."""
    from .rule_check import _NORMATIVE

    bare = line.rstrip().rstrip(".!?…").rstrip()
    out = [bare]
    head, sep, tail = bare.rpartition(": ")
    if sep and head and tail.strip() and not _NORMATIVE.search(head):
        out.append(tail.strip())
    return out


def owner_lines(store_path: object, checkout: str | None, body: str) -> list[str]:
    """The sha256s (`line_sha`) of the rule lines of `body` the prompt hook
    saw the user type in `checkout`, in body order. Nothing when no
    checkout is known or the hook saw no prompt there: a line no hook saw
    is not taken as the user's."""
    from .recall import WORDS
    from .rule_check import rule_lines

    if checkout is None or not WORDS.seen(store_path, checkout):
        return []
    out: list[str] = []
    for line in rule_lines(body):
        if any(WORDS.holds(store_path, checkout, s) for s in _spellings(line)):
            sha = line_sha(line)
            if sha not in out:
                out.append(sha)
    return out


def label_committed(
    deps: Any,
    memory_id: str,
    body: str,
    *,
    door: str,
    checkout: str | None,
    session: str | None,
) -> bool:
    """Write the ``outside_input`` row for a commit when the session called
    an outside tool; whether it did. `deps` holds the store and recorder."""
    tools = OUTSIDE.tools(deps.store.path, session)
    if not tools:
        return False
    # The kind spelled out, as every recording site spells it
    # (`tests/test_row_classes.py` reads the call): `LABEL_KIND`.
    deps.recorder.record(
        "outside_input",
        id=memory_id,
        door=door,
        tools=tools,
        owner_lines=owner_lines(deps.store.path, checkout, body),
    )
    return True


@dataclass(frozen=True)
class Label:
    """A record's standing label: the tools its newest row names, the
    rule lines (by `line_sha`) the user typed, and whether such a session
    wrote the record itself (`born`) and did not only edit it."""

    tools: tuple[str, ...]
    owner_lines: frozenset[str]
    born: bool = False


def _str_list(value: object) -> list[str]:
    if not isinstance(value, list):
        return []
    return [str(v) for v in value if isinstance(v, str)]


def fold(
    rows: Iterable[Mapping[str, Any]], ids: Iterable[str] | None = None
) -> dict[str, Label]:
    """The labels `rows` (``outside_input`` and ``outside_confirmed`` rows,
    in log order) leave standing: a record whose newest label row has no
    confirmation after it. `ids` keeps only those records."""
    wanted = None if ids is None else set(ids)
    out: dict[str, Label] = {}
    for row in rows:
        rid = row.get("id")
        if not isinstance(rid, str) or (wanted is not None and rid not in wanted):
            continue
        kind = row.get("kind")
        if kind == LABEL_KIND:
            standing = out.get(rid)
            # Text from outside is not washed by a later edit of it.
            before = standing.tools if standing else ()
            tools = sorted(
                dict.fromkeys([*before, *_str_list(row.get("tools"))]),
                key=lambda tool: tool.startswith(CONNECTION),
            )
            out[rid] = Label(
                born=standing.born if standing else row.get("door") == "write",
                tools=tuple(tools)[:MAX_TOOLS],
                owner_lines=frozenset(_str_list(row.get("owner_lines"))),
            )
        elif kind == CONFIRMED_KIND:
            out.pop(rid, None)
    return out


def withheld(store: Store, ids: Sequence[str]) -> dict[str, Label]:
    """`Store.outside_withheld`: the records of `ids` whose label stands."""
    wanted = list(dict.fromkeys(ids))
    if not wanted:
        return {}
    rows = store.events_of_kinds(KINDS, since=_EPOCH, naming=wanted)
    return {i: label for i, label in fold(rows, wanted).items() if _counts(label.tools)}


class Unconfirmed:
    """`view` less the records a session that called an outside tool wrote
    and the user has not confirmed: what waits takes nothing out of force, or
    a reader that leaves it out would show neither. One it only edited had
    replaced what it replaces before. One that a later memory replaced, which
    waits for nobody, is a step on the way to that one, and what it replaced
    stays replaced."""

    def __init__(self, store: Store, view: RecordView) -> None:
        self._store = store
        self._view = view
        self._waits: set[str] = set()

    def prime(self, record_ids: Iterable[str]) -> None:
        ids = list(record_ids)
        self._view.prime(ids)
        labels = withheld(self._store, ids)
        waits = {rid for rid, label in labels.items() if label.born}
        self._waits.update(waits - self._passed(waits - self._waits))

    def _passed(self, waits: Collection[str]) -> set[str]:
        """Those of `waits` that a memory which waits for nobody replaced, by
        itself or through others."""
        above: dict[str, set[str]] = {}
        frontier = set(waits)
        clean: set[str] = set()
        while frontier:
            for rid, (_out, inbound) in self._store.links_for_many(frontier).items():
                above[rid] = {
                    by for kind, by, _n in inbound if kind == LinkType.SUPERSEDES.value
                }
            found = {by for rid in frontier for by in above.get(rid, ())}
            found -= above.keys() | clean
            self._view.prime(found)
            found = {by for by in found if self._view.admits_id(by)}
            labels = withheld(self._store, list(found)) if found else {}
            frontier = {by for by in found if by in labels and labels[by].born}
            clean |= found - frontier
        passed: set[str] = set()
        while more := {
            rid
            for rid, bys in above.items()
            if rid not in passed and bys & (clean | passed)
        }:
            passed |= more
        return passed & set(waits)

    def admits_id(self, record_id: str) -> bool:
        return record_id not in self._waits and self._view.admits_id(record_id)

    def admits_row(self, scopes: Sequence[str], recorded: str | None) -> bool:
        return self._view.admits_row(scopes, recorded)


def pending(store: Store) -> dict[str, Label]:
    """Every record whose label stands, for `bettermemory outside list`."""
    return fold(store.events_of_kinds(KINDS, since=_EPOCH))


def say_waiting(store: Store, response: dict[str, Any], ids: Sequence[str]) -> None:
    """Add to a tool's reply that the memories `ids` wait for the user, when
    every one of them does: ``waits_for_user``, each with the tools its
    session had called, and what settles it, at the end of the ``hint``. With
    one among them that is delivered the statement comes up all the same, and
    nothing is said."""
    labels = withheld(store, ids)
    if not labels or len(labels) < len(set(ids)):
        return
    response["waits_for_user"] = [
        {"id": memory_id, "tools": list(label.tools)}
        for memory_id, label in labels.items()
    ]
    given = response.get("hint") or ""
    commands = [f"`bettermemory outside confirm {i}`" for i in labels]
    if all(command in given for command in commands):
        return  # `write_settle.waits_hint` said it of a value beside its slot.
    said = _WAITS_HINT.format(commands=", ".join(commands))
    response["hint"] = f"{given} {said}" if given else said


_WAITS_HINT = (
    "No later session is shown this memory by itself: it was written after text "
    "from outside was read, and waits for the user (a search finds it). Tell the "
    "user, who confirms it in a terminal of their own: {commands}."
)


def confirm(recorder: Any, memory_id: str) -> None:
    """Write the ``outside_confirmed`` row for `memory_id`."""
    recorder.record("outside_confirmed", id=memory_id)  # `CONFIRMED_KIND`
