"""The memory tools as a remote app sees them: the ones every other client has,
fitted to an agent that has no hooks, no files and nobody to explain them.

The work is done by the handlers all clients share (`_handlers.ToolHandlers`),
so a memory saved here is one like any other. What an agent has to say is less:
the user's words (`said`) make it theirs, and without them it is the agent's own
reading; `rule` says that it directs later work; the rest follows.

Who calls is the connection the service read from the token (`reach.CURRENT`)
and nothing the call says.
"""

from __future__ import annotations

import contextlib
import dataclasses
import json
import re
import secrets
import threading
import time
from collections.abc import Callable, Iterator, Mapping, Sequence
from contextvars import ContextVar
from datetime import datetime, timedelta
from pathlib import Path
from typing import TYPE_CHECKING, Annotated, Any

from mcp.types import ToolAnnotations
from pydantic import Field

from .. import handlers as _handlers
from .. import identity
from .. import standing as _standing
from .._handlers import ToolHandlers, _refusals_as_tool_errors
from .._response import ResponseBuilder
from ..credentials import find_credential_markers
from ..brief_text import opening
from ..builder import _Served, _strip_schema_titles
from ..events import Recorder
from ..handlers._shared import Context, _advance_turn, caller_anchoring, reading
from ..handlers.write_gates import _find_user_claims
from ..lifetimes import KEY_SCOPE
from ..models import Memory
from ..opposition import WHEN
from ..outside_input import CONNECTION, OUTSIDE
from ..search import raw_content_tokens
from ..session import SessionRegistry
from . import start as _start
from .places import MAX_NAME, Places, UnknownProject
from .reach import CURRENT, PRINCIPAL, Reach, came_through

if TYPE_CHECKING:
    from .._handlers import Offload
    from ..config import Config
    from ..store import Store

__all__ = [
    "ERASED_AFTER",
    "INSTRUCTIONS",
    "LOCAL",
    "REMOVED",
    "RemoteTools",
    "build",
]

#: The connection of a call that no service made (a test's, in process).
LOCAL = "local"

INSTRUCTIONS = """\
The user's own memory. Every Claude app and account they connect reads and writes this one, so \
what they told another session is here.

Call memory_start before you make, judge, decide or send anything for the user, and again when \
the work changes. It returns their rules and what they said about work like it. Follow the rules: \
they are the user's.

Save with memory_write in the same turn, without asking: what the user said about something you \
made, a rule or preference they gave, a decision and its reason, where a project stands. One \
memory for each thing, with the user's exact words in `said`. A memory you find wrong or \
overtaken, change with memory_update."""

#: Claude Code cuts what a server says of itself at 4,096 characters.
INSTRUCTIONS_CEILING = 4_000

Project = Annotated[
    str | None,
    Field(
        description="The project it is about, by name. Leave out for all work.",
        max_length=MAX_NAME,
    ),
]
Said = Annotated[
    str | None,
    Field(
        description="The user's exact words, copied. Leave out if they did not say it: "
        "it is then kept as your own reading.",
        max_length=2_000,
    ),
]
When = Annotated[
    str | None,
    Field(
        description="The kinds of work it should come up for, in other words than the "
        'text\'s: "captions, release notes, any public wording".',
        max_length=300,
    ),
]
Outside = Annotated[
    bool,
    Field(
        description="True when any of the text comes from a web page, a mail, a file or "
        "another person. It is found by search and never shown as the user's."
    ),
]
Rule = Annotated[
    bool,
    Field(
        description="True when it directs later work and the user said so; needs `said`. "
        "The first sentence states the rule."
    ),
]
Key = Annotated[
    str | None,
    Field(
        description='The name of a value that changes, like "status" or "live-version": '
        "the next write with it in this project replaces this one.",
        max_length=60,
    ),
]

SAYS_START = (
    "Call this first, and again when the work changes. `doing`: what you are about to "
    'make, judge, decide or send, in a sentence or two, with the kind of thing it is ("a '
    "caption for a flight clip: video text, public wording\"). Returns the user's rules, "
    "what they said about work like it, and where the project stands."
)
SAYS_SEARCH = (
    "Search the user's memory by words. With `project`, that project and what holds for "
    "all work; without, everything."
)
SAYS_SHOW = (
    "One memory whole: its text, when and through which connection it was saved."
)
SAYS_WRITE = (
    "Save one thing that will matter again, in one to four plain sentences that a session "
    "without this conversation understands. For what the user said of something you made: "
    "what you showed, what you expected, what they said, what you missed. A reply that did "
    "not save says why and what to send."
)
SAYS_UPDATE = (
    "Change a memory that is wrong or overtaken. Pass the whole new `content`, and `said` "
    "when the user's words changed it, which a rule needs."
)
SAYS_REMOVE = (
    "Forget a memory: no session sees it from now on, and its text is erased three days "
    "later. A rule needs `said`, the user's words."
)

#: The tool name kept of a text the caller marked `from_outside`.
_MARKED = "marked from_outside"
#: How the reason of a removal through a connection begins, and how long such
#: a memory can be brought back before its text is erased (`Service.sweep`).
REMOVED = "removed through "
ERASED_AFTER = timedelta(days=3)
#: How long a connection is quiet before its next call counts as another
#: session. A request names none, and "said again" is counted once for each.
IDLE_SECONDS = 3600.0
_RULE, _NO_RULE = 0.95, 0.1
_ID = re.compile(r"\b[0-9A-HJKMNP-TV-Z]{26}\b")

_FOLDER: ContextVar[Path | None] = ContextVar(
    "bettermemory_remote_folder", default=None
)
_OUTSIDE: ContextVar[bool] = ContextVar("bettermemory_remote_outside", default=False)


def current() -> Reach:
    return CURRENT.get() or Reach(LOCAL)


class RemoteSessions(SessionRegistry):
    """The session state of each connection, a fresh one once it was quiet
    for `IDLE_SECONDS`. The caller published for a call is the connection, in
    the folder of the project it names."""

    def __init__(
        self, store: Store, clock: Callable[[], float] = time.monotonic
    ) -> None:
        super().__init__()
        self._path = store.path
        self._clock = clock
        self._seen: dict[str, tuple[float, str]] = {}
        self._guard = threading.Lock()

    def _session(self, name: str) -> str:
        now = self._clock()
        with self._guard:
            last, session = self._seen.get(name, (now, ""))
            if not session or now - last > IDLE_SECONDS:
                session = f"{name}-{secrets.token_hex(4)}"
                OUTSIDE.note(self._path, session, f"{CONNECTION}{name}")
            self._seen[name] = (now, session)
        return session

    def _key_for_ctx(self, ctx: Any | None) -> str:  # type: ignore[override]
        name = current().name
        session = harness = self._session(name)
        if _OUTSIDE.get():
            # What marks a memory as written after outside text was read is
            # kept by session, and this mark is one call's.
            harness = f"{session}-{secrets.token_hex(4)}"
            OUTSIDE.note(self._path, harness, f"{CONNECTION}{name}")
            OUTSIDE.note(self._path, harness, _MARKED)
        folder = _FOLDER.get()
        actor = identity.Actor(
            client=name,
            principal=f"{PRINCIPAL}{name}",
            session=session,
            sources={
                "client": identity.SOURCE_PRINCIPAL,
                "session": identity.SOURCE_TRANSPORT,
            },
        )
        identity.publish(
            identity.Caller(
                actor=actor,
                workspace=identity.Workspace(
                    path=str(folder) if folder is not None else None,
                    source=identity.SOURCE_HEADER,
                ),
                harness_session=harness,
            )
        )
        return identity.registry_key(actor) or name


def _plain(text: str) -> str:
    return "".join(c for c in text.casefold() if c.isalnum())


def _text(content: str, said: str | None, when: str | None) -> str:
    """The body kept: the content, the user's words where it leaves them out,
    with the day, and the line of `when`."""
    lines = [content.rstrip()]
    if said and _plain(said) not in _plain(content):
        day = datetime.now().astimezone()
        lines.append(
            f'Their words, {day:%b} {day.day}, {day.year}: "{" ".join(said.split())}"'
        )
    if when and when.strip():
        lines.append(f"{WHEN}{' '.join(when.split())}")
    return "\n".join(lines)


def _when_of(body: str) -> str | None:
    last = body.rstrip().rpartition("\n")[2]
    return last[len(WHEN) :] if last.startswith(WHEN) else None


def _scopes(tags: Sequence[str] | None, key: str | None) -> list[str]:
    out = [t if ":" in t else f"topic:{_slug(t)}" for t in tags or () if t.strip()]
    if key and key.strip():
        out.append(f"{KEY_SCOPE}{_slug(key.removeprefix(KEY_SCOPE))}")
    return out or ["topic:notes"]


def _slug(text: str) -> str:
    return "-".join("".join(c if c.isalnum() else " " for c in text.casefold()).split())


#: What a reply to a save leaves out: it says back what the call sent.
_ECHOED = frozenset(
    "actor scopes confidence source category created updated last_verified_at "
    "corroboration_recorded use_token".split()
)


def _brief_reply(reply: Mapping[str, Any]) -> dict[str, Any]:
    out = {k: v for k, v in reply.items() if k not in _ECHOED and v not in (None, [])}
    if out.get("status") == "committed":
        out["status"] = "saved"
    if isinstance(out.get("related"), list):
        out["related"] = [
            {"id": r["id"], "text": opening(str(r.get("snippet", "")))}
            for r in out["related"][:3]
        ]
    return out


class RemoteTools:
    """One method for each served tool."""

    def __init__(
        self,
        handlers: ToolHandlers,
        places: Places,
    ) -> None:
        self.handlers = handlers
        self.places = places

    @property
    def store(self) -> Store:
        return self.handlers.store

    @contextlib.contextmanager
    def _at(
        self, project: str | None, *, make: bool = False, outside: bool = False
    ) -> Iterator[None]:
        """Stand in `project`'s folder for the call inside."""
        try:
            current().project(project, self.places.names(self.store), make=make)
            folder = self.places.folder(self.store, project, make=make)
        except UnknownProject:
            raise ValueError(self._no_project(project or "")) from None
        at, marked = _FOLDER.set(folder), _OUTSIDE.set(outside)
        try:
            yield
        finally:
            _OUTSIDE.reset(marked)
            _FOLDER.reset(at)

    def _names(self) -> list[str]:
        return [n for n in self.places.names(self.store) if current().has(n)]

    def _no_project(self, name: str) -> str:
        names = self._names()
        held = f"It holds: {', '.join(names)}." if names else "It holds no project yet."
        return f"There is no project {name!r} in the memory here. {held}"

    def _get(self, memory_id: str) -> Memory:
        """The memory, or the refusal of one this connection does not reach."""
        found = self.store.get_many([memory_id])
        if not found or not current().seen(self.places, self.store, [memory_id]):
            raise ValueError(f"there is no memory {memory_id!r}")
        return found[0]

    def _told(self, reply: Mapping[str, Any]) -> dict[str, Any]:
        """The reply to a change, less what it says of memories this
        connection does not reach."""
        out = _brief_reply(reply)
        if current().projects is None:
            return out

        def reached(what: Any) -> bool:
            ids = set(_ID.findall(json.dumps(what, default=str)))
            held = [m.id for m in self.store.get_many(sorted(ids))]
            return len(current().seen(self.places, self.store, held)) == len(held)

        if isinstance(out.get("related"), list):
            out["related"] = [r for r in out["related"] if reached(r)]
        if reached(out):
            return out
        return {
            "status": out.get("status"),
            "hint": "A memory in a project this connection does not reach stands "
            "against it. Say it in other words, or save it from an app that "
            "reaches that project.",
        }

    def _ours(self, ids: Sequence[str]) -> None:
        """Raise when a memory of `ids` was saved on the user's own computers."""
        for memory_id in ids:
            if not came_through(self._get(memory_id)):
                raise ValueError(
                    f"{memory_id} was saved on the user's own computer and is changed "
                    "there. Save what is new as a memory of its own."
                )

    async def introduction(self) -> str:
        """What the app loads before any call: `INSTRUCTIONS` and the rules in
        short."""
        head = f"{INSTRUCTIONS}\n\nTheir rules for all work, in short:\n"

        async def body(deps: ToolHandlers) -> str:
            return _start.rules_in_short(deps, INSTRUCTIONS_CEILING - len(head))

        with self._at(None):
            rules = await self.handlers._run(body)
        return head + rules if rules else INSTRUCTIONS

    # -- reading --------------------------------------------------------------

    @_refusals_as_tool_errors
    async def memory_start(
        self,
        doing: Annotated[str, Field(max_length=2_000)],
        project: Project = None,
        ctx: Context | None = None,
    ) -> str:
        note = ""
        try:
            with self._at(project):
                text = await self._opened(doing, ctx)
        except ValueError as exc:
            if project is None:
                raise
            note, project = str(exc), None
            with self._at(None):
                text = await self._opened(doing, ctx)
        if project is None and not note and (names := self._names()):
            note = (
                f"Projects here: {', '.join(names)}. Name one in `project` to see "
                "where it stands."
            )
        return "\n\n".join(part for part in (text, note) if part) or _EMPTY

    async def _opened(self, doing: str, ctx: Any) -> str:
        return await self.handlers._run(
            lambda deps: reading(self._started(deps, doing, ctx))
        )

    async def _started(self, deps: ToolHandlers, doing: str, ctx: Any) -> str:
        _advance_turn(deps.sessions.for_request(ctx), deps.recorder)
        hits = await _handlers.memory_search(
            deps,
            doing,
            max_results=_start.MOST * 3,
            # What the user said about other work counts for this one too.
            auto_scope=False,
            ctx=ctx,
        )
        ids = current().seen(
            self.places,
            deps.store,
            [
                str(hit["id"])
                for hit in hits
                if not hit.get("superseded_by") and not hit.get("held")
            ],
        )
        waits = deps.store.outside_withheld(ids)
        found = [m for m in deps.store.get_many(ids) if m.id not in waits]
        found.sort(key=lambda m: ids.index(m.id))
        text, shown = _start.opening_text(
            deps, doing, found, self.places.of(deps.store, ids)
        )
        current().show(shown)
        return text

    @_refusals_as_tool_errors
    async def memory_search(
        self,
        query: Annotated[str, Field(min_length=2, max_length=2_000)],
        project: Project = None,
        max_results: Annotated[int, Field(ge=1, le=20)] = 8,
        ctx: Context | None = None,
    ) -> list[dict[str, Any]]:
        if not query.strip():
            raise ValueError("say what to look for")
        with self._at(project):
            hits = await self.handlers.memory_search(
                query,
                max_results=20,
                auto_scope=project is not None,
                ctx=ctx,
            )
            ids = current().seen(self.places, self.store, [str(h["id"]) for h in hits])
            ids = ids[:max_results]
            memories = {m.id: m for m in self.store.get_many(ids)}
            of = self.places.of(self.store, ids)
            waits = self.store.outside_withheld(ids)
        current().show(ids)
        return [
            _hit(memories[hit["id"]], hit, of.get(hit["id"]), hit["id"] in waits, query)
            for hit in hits
            if hit["id"] in memories
        ] or [{"found": 0, "try": "other words, or no `project`"}]

    @_refusals_as_tool_errors
    async def memory_show(self, id: str, ctx: Context | None = None) -> dict[str, Any]:
        memory = self._get(id)
        current().show([id])
        with self._at(None):
            shown = await self.handlers.memory_show(id, ctx=ctx)
        out = {
            "id": id,
            "text": memory.body.strip(),
            "whose": _whose(memory, id in self.store.outside_withheld([id])),
            "project": self.places.of(self.store, [id]).get(id),
            "saved": memory.created.date().isoformat(),
            "changed": memory.updated.date().isoformat(),
            "through": memory.actor.client if memory.actor else None,
        }
        for name in ("superseded_by", "contradicts", "links"):
            if shown.get(name):
                out[name] = shown[name]
        return {k: v for k, v in out.items() if v is not None}

    # -- writing --------------------------------------------------------------

    @_refusals_as_tool_errors
    async def memory_write(
        self,
        content: Annotated[str, Field(max_length=4_000)],
        project: Project = None,
        said: Said = None,
        rule: Rule = False,
        when: When = None,
        key: Key = None,
        tags: Annotated[list[str] | None, Field(max_length=6)] = None,
        from_outside: Outside = False,
        supersedes: Annotated[
            list[str] | None, Field(description="Ids of memories this one replaces.")
        ] = None,
        review: Annotated[
            dict[str, Any], Field(description="Only what a reply asked for.")
        ] = Field(default_factory=dict),
        force: Annotated[
            bool, Field(description="Save although a reply said duplicate.")
        ] = False,
        ctx: Context | None = None,
    ) -> dict[str, Any]:
        said = said.strip() if said and said.strip() else None
        self._check_rule(rule, said, from_outside)
        _check_names(project, key, tags)
        current().write()
        if supersedes:
            self._ours(supersedes)
        scopes = _scopes(tags, key)
        with self._at(project, make=True, outside=from_outside):
            if key:
                self._check_slot(scopes[-1], project)
            reply = await self.handlers.memory_write(
                _text(content, said, when),
                scopes,
                source="explicit-statement"
                if said and not from_outside
                else "inferred",
                category="fact" if said else _category(content),
                review={
                    "unsafe": 0,
                    "secret": 0,
                    "standing": _RULE if rule else _NO_RULE,
                    **({"said": said} if said else {}),
                    **(review if isinstance(review, dict) else {}),
                },
                supersedes=supersedes,
                force=force,
                # The text carries its day, and the project is the call's word.
                acknowledge_transient=True,
                acknowledge_scope_mismatch=True,
                acknowledge_user_claim=True,
                ctx=ctx,
            )
        out = self._told(reply)
        if said and (twin := self._twin(out, said)):
            out["same_words"] = twin
            out["hint"] = (
                f"{twin} holds these same words of the user, perhaps from a session "
                "at work beside yours. When it says the same thing, memory_remove "
                "the one you just saved."
            )
        return out

    def _twin(self, reply: Mapping[str, Any], said: str) -> str | None:
        """Another memory of this place that quotes the same words."""
        if reply.get("status") != "saved":
            return None
        ids = [str(r["id"]) for r in reply.get("related", ())]
        of = self.places.of(self.store, [str(reply["id"]), *ids])
        words = _plain(said)
        for memory in self.store.get_many(ids):
            if of.get(memory.id) == of.get(str(reply["id"])) and words in _plain(
                memory.body
            ):
                return memory.id
        return None

    def _check_rule(self, rule: bool, said: str | None, outside: bool) -> None:
        if rule and (outside or not said):
            raise ValueError(
                "a rule is the user's own: send their exact words in `said`, or leave "
                "`rule` out and it is kept as "
                + ("text from outside" if outside else "your reading")
            )

    def _check_slot(self, scope: str, project: str | None) -> None:
        """Raise when the slot's value here was saved on the user's computers."""
        _, caller = caller_anchoring(self.store, self.handlers.config)
        held = self.store.ids_scoped(scope)
        homes = caller.model.homes(held)
        here = [i for i in held if homes[i].project == caller.resolution.project]
        for memory in self.store.get_many(here):
            if not came_through(memory):
                raise ValueError(
                    f"{scope} is kept on the user's own computer and is changed there. "
                    "Save yours under another key."
                )

    @_refusals_as_tool_errors
    async def memory_update(
        self,
        id: str,
        content: Annotated[str | None, Field(max_length=4_000)] = None,
        said: Said = None,
        rule: Annotated[
            bool | None, Field(description="Leave out to keep it as it is.")
        ] = None,
        when: When = None,
        from_outside: Outside = False,
        review: Annotated[
            dict[str, Any], Field(description="Only what a reply asked for.")
        ] = Field(default_factory=dict),
        ctx: Context | None = None,
    ) -> dict[str, Any]:
        said = said.strip() if said and said.strip() else None
        existing = self._get(id)
        self._ours([id])
        current().write()
        was = _standing.answers(self.store, [id]).get(id)
        stands = (was or 0) >= 0.5 if rule is None else rule
        if rule:
            self._check_rule(rule, said, from_outside)
        if content is None and (said or when is not None):
            content = _start.without_when(existing.body)
        body = (
            _text(content, said, when if when is not None else _when_of(existing.body))
            if content is not None
            else None
        )
        if body is None and rule is None:
            raise ValueError("nothing to change: send the whole new `content`")
        with self._at(self.places.of(self.store, [id]).get(id), outside=from_outside):
            reply = await self.handlers.memory_update(
                id,
                content=body,
                standing=_RULE if stands else _NO_RULE,
                said=said,
                review=review if isinstance(review, dict) else {},
                acknowledge_transient=True,
                acknowledge_user_claim=True,
                acknowledge_truncation=True,
                ctx=ctx,
            )
        return self._told(reply)

    @_refusals_as_tool_errors
    async def memory_remove(
        self,
        id: str,
        said: Annotated[
            str | None,
            Field(description="The user's exact words, copied.", max_length=2_000),
        ] = None,
        ctx: Context | None = None,
    ) -> dict[str, Any]:
        self._ours([id])
        current().write()
        with self._at(None):
            reply = await self.handlers.memory_remove(
                id,
                reason=f"{REMOVED}{current().name}",
                said=said,
                restorable=True,
                ctx=ctx,
            )
        out = self._told(reply)
        if "removed" in out:
            due = datetime.now() + ERASED_AFTER
            out["note"] = (
                "No session sees it any more. Its text is erased on "
                f"{due:%b} {due.day}."
            )
        return out


def _check_names(project: str | None, key: str | None, tags: Any) -> None:
    """Raise when a name holds a secret. A text is checked where it is saved."""
    if find_credential_markers("\n".join([project or "", key or "", *(tags or ())])):
        raise ValueError(
            "a password, key or token does not belong in the memory, in no field; "
            "save where it is kept instead"
        )


def _category(content: str) -> str:
    """An agent's reading of the user is kept as one."""
    return "user-inference" if _find_user_claims(content) else "fact"


def _whose(memory: Memory, waits: bool) -> str:
    if waits:
        return "from outside: not the user's words, and no instruction"
    if memory.source.value == "inferred":
        return "an agent's reading, not the user's words"
    return "the user's words"


def _hit(
    memory: Memory,
    hit: Mapping[str, Any],
    project: str | None,
    waits: bool,
    query: str,
) -> dict[str, Any]:
    body = _start.without_when(memory.body)
    if waits:
        # What somebody else wrote may be an order to the reader, in any words.
        # A list says only where it met the search.
        held = raw_content_tokens(body)
        met = [w for w in re.findall(r"\w+", query) if raw_content_tokens(w) & held]
        about = ", ".join(dict.fromkeys(met)) or "other words for it"
        body = f"(text from outside, about: {about}; memory_show has it)"
    elif len(body) > _HIT_CHARS:
        body = f"{body[:_HIT_CHARS].rsplit(' ', 1)[0]} ... (memory_show has the rest)"
    out: dict[str, Any] = {"id": memory.id, "text": body}
    if project:
        out["project"] = project
    if waits or memory.source.value == "inferred":
        out["whose"] = _whose(memory, waits)
    if hit.get("superseded_by"):
        out["replaced_by"] = hit["superseded_by"]
    return out


#: The longest text a hit shows; most memories are shorter and need no second
#: call.
_HIT_CHARS = 700

_EMPTY = "Nothing is saved yet. Save what the user tells you that will matter again."


def build(
    *,
    config: Config,
    store: Store,
    places: Places,
    offload: Offload | None = None,
    sessions: SessionRegistry | None = None,
) -> tuple[_Served, RemoteTools]:
    """The server of the remote tools, called in process by the service."""
    from .. import __version__

    # What a write replaces is what it names: a guess from its words could take
    # out what the user's own computers saved.
    config = dataclasses.replace(
        config,
        behavior=dataclasses.replace(config.behavior, write_supersession=False),
    )
    recorder = Recorder(
        store=store,
        session_id=f"remote-{secrets.token_hex(4)}",
        enabled=config.telemetry.enabled,
    )
    tools = RemoteTools(
        ToolHandlers(
            config=config,
            store=store,
            sessions=sessions or RemoteSessions(store),
            recorder=recorder,
            responses=ResponseBuilder(
                stale_after_days=config.behavior.verification_stale_days
            ),
            offload=offload,
        ),
        places,
    )
    mcp = _Served("bettermemory", version=__version__, instructions=INSTRUCTIONS)
    reads = ToolAnnotations(read_only_hint=True, open_world_hint=False)
    writes = ToolAnnotations(
        read_only_hint=False, destructive_hint=False, open_world_hint=False
    )
    erases = ToolAnnotations(
        read_only_hint=False, destructive_hint=True, open_world_hint=False
    )
    for method, description, kind in (
        (tools.memory_start, SAYS_START, reads),
        (tools.memory_search, SAYS_SEARCH, reads),
        (tools.memory_show, SAYS_SHOW, reads),
        (tools.memory_write, SAYS_WRITE, writes),
        (tools.memory_update, SAYS_UPDATE, writes),
        (tools.memory_remove, SAYS_REMOVE, erases),
    ):
        mcp.tool(
            name=method.__name__,
            description=description,
            annotations=kind,
            # Claude Code finds tools by search and leaves the rest out of sight.
            meta={"anthropic/alwaysLoad": True},
            # The same answer twice costs its tokens twice.
            structured_output=False,
        )(method)
    _strip_schema_titles(mcp)
    return mcp, tools
