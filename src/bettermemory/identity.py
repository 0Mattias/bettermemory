"""Who is calling, and from where — resolved once per request.

Until 7.10.0 both answers were inferred from process geometry and the
inference failed silently. A memory carried `origin{cwd, repo, branch,
worktree_root}` and no actor at all; the workspace was the server's own
`Path.cwd()`; the per-client `SessionRegistry` keyed on a `_meta.client_id`
that no known client sends, so every request collapsed into one shared
state even over HTTP. One long-lived gateway process serving many chat
platforms from `$HOME` (the Hermes shape) breaks every one of those
assumptions at once: nothing on the wire said which client, model or
person wrote a memory, and every write landed anchored to wherever the
gateway happened to start.

This module resolves ONE per-request `Caller` and publishes it through a
`ContextVar` so the three consumers read it without threading a new
argument through twenty handler sites:

* `origin.capture()` reads `workspace_declaration()` to decide WHICH
  directory to describe, and stamps the channel on `Origin.source`.
* `events.Recorder.record` stamps `current_actor()` on every event.
* `session.SessionRegistry` keys per-client state on `registry_key()`.

Two blocks, never merged:

* `Actor{client, client_version, model, principal, session, sources}` —
  the WHO. `principal` is ATTESTED: it comes only from the SDK's
  `authenticated_principal`, the (client, issuer, subject) triple of a
  verified OAuth token, and is `None` on every unauthenticated transport.
  Everything else is DECLARED and forgeable — a header is client input, an
  environment variable is operator config, `clientInfo` is what the
  client software says about itself. The two kinds stay in separate
  fields forever: this product is a trust layer, and folding a declared
  value into an attested field would launder a claim into evidence.
* `Workspace{path, source}` — the WHERE. `origin.capture()` turns the
  path into git facts; `source` says which channel supplied it.

`source` is the whole point. Every resolution records which channel
answered, in precedence order — attested principal, HTTP header,
environment variable, MCP roots, process cwd — and the cwd is kept as a
LABELED fallback, never a silent default. A reader can tell "this memory
says bettermemory because the client declared it" from "…because the
server happened to be started there".

Identity here is EVIDENCE — for attribution, filtering, per-model
telemetry and targeted rollback — and never a permission boundary. No
RBAC, no per-agent auth, no tenant isolation: `memory_show(id)` stays
unrestricted exactly as `origin.py` documents for auto-scope.

Leaf module: imports nothing else from this package and reaches for the
MCP SDK lazily, so `session.py` and `origin.py` can depend on it without
a cycle and the module stays importable where the SDK is absent.
"""

from __future__ import annotations

import json

import logging
import os
import unicodedata
import weakref
from collections.abc import Mapping
from contextvars import ContextVar, Token
from pathlib import Path
from typing import Any
from urllib.parse import unquote, urlparse

from pydantic import BaseModel, Field

log = logging.getLogger("bettermemory.identity")


# ---------------------------------------------------------------------------
# Channels — the `source` vocabulary
# ---------------------------------------------------------------------------

#: An attested OAuth principal, read through the SDK's
#: `mcp.server.request_state.authenticated_principal`. Actor only.
SOURCE_PRINCIPAL = "principal"
#: An `x-bettermemory-*` request header. HTTP transports only.
SOURCE_HEADER = "header"
#: A `BETTERMEMORY_*` environment variable on the server process — the
#: only out-of-band channel a stdio server has; `bettermemory init` writes
#: `BETTERMEMORY_CLIENT` into each client's config block.
SOURCE_ENV = "env"
#: The `clientInfo` block of the MCP `initialize` handshake. Optional under
#: the 2026-07-28 protocol, so its absence is normal, not an error.
SOURCE_CLIENT_INFO = "client-info"
#: The transport's own session id (`mcp-session-id` under streamable
#: HTTP). `None` on stdio and stateless HTTP.
SOURCE_TRANSPORT = "transport"
#: The first `file://` root the client offered on `roots/list`. Workspace
#: only; primed once per connection by `middleware`, and again after the
#: client says its roots changed. A client that does not declare that it
#: will say so is asked before each tool call.
SOURCE_ROOTS = "roots"
#: The server process's working directory — the labeled fallback.
SOURCE_PROCESS_CWD = "process-cwd"
#: The Claude Code Stop hook, which reads the transcript rather than the
#: wire (`hook.py`); the session it names is the transcript id.
SOURCE_TRANSCRIPT = "transcript"

WORKSPACE_SOURCES: tuple[str, ...] = (
    SOURCE_HEADER,
    SOURCE_ENV,
    SOURCE_ROOTS,
    SOURCE_PROCESS_CWD,
)

HEADER_CLIENT = "x-bettermemory-client"
HEADER_CLIENT_VERSION = "x-bettermemory-client-version"
HEADER_MODEL = "x-bettermemory-model"
HEADER_WORKSPACE = "x-bettermemory-workspace"
HEADER_WORKSPACE_JSON = "x-bettermemory-workspace-json"
_WORKSPACE_HEADERS = (HEADER_WORKSPACE, HEADER_WORKSPACE_JSON)
#: The streamable-HTTP transport's session header, per the MCP spec.
HEADER_MCP_SESSION = "mcp-session-id"
#: The session a client declares when the transport carries none: the
#: stdio shim sets it per process, so two shims against one stateless
#: daemon keep separate session state (`session.SessionRegistry`).
HEADER_SESSION = "x-bettermemory-session"
#: The harness's own session id, as the stdio shim found it in the
#: client's environment (`ENV_HARNESS_SESSION`). It is the id the hooks
#: name in their payloads, so a tool event stamped with it joins the hook
#: rows of the same conversation without the worktree bridge.
HEADER_HARNESS_SESSION = "x-bettermemory-harness-session"

ENV_CLIENT = "BETTERMEMORY_CLIENT"
ENV_CLIENT_VERSION = "BETTERMEMORY_CLIENT_VERSION"
ENV_MODEL = "BETTERMEMORY_MODEL"
ENV_WORKSPACE = "BETTERMEMORY_WORKSPACE"
#: The harness session id Claude Code sets in the environment of every
#: process it starts, the MCP server's among them. Read by the shim (to
#: forward as `HEADER_HARNESS_SESSION`) and by an in-process server with
#: no daemon in front of it; never by the daemon, whose environment is
#: whichever client happened to start it (`_daemon_client.daemon_env_for`
#: drops it).
ENV_HARNESS_SESSION = "CLAUDE_CODE_SESSION_ID"

#: Declared values are client input and land in YAML frontmatter, which
#: has a hard byte cap. Anything longer than this is not an identity.
MAX_DECLARED_LEN = 256

#: A path is no label: the folder it names is where a save is filed, so its
#: cap is the longest one a system takes (Linux's ``PATH_MAX``), not a
#: name's.
MAX_PATH_LEN = 4096

#: The longest non-ASCII value `_clean` walks for format characters, four
#: times the cap. The walk reads a code point at a time in Python, and a
#: `clientInfo` name can be megabytes long (the transport's body cap is
#: 4 MiB), read again on every request: 200 ms a request for a 4 MB name.
#: A value longer than this cannot be a name padded with marks, so it is
#: dropped unread, as every over-long value was before the walk existed.
_MAX_FORMAT_WALK_LEN = 4 * MAX_DECLARED_LEN

#: How long `middleware` waits for a client to answer `roots/list`. Waited
#: for in vain once per connection (and per change the client announces),
#: never per request.
ROOTS_TIMEOUT_SECONDS = 2.0


# ---------------------------------------------------------------------------
# The two blocks
# ---------------------------------------------------------------------------


class Actor(BaseModel):
    """The WHO of a request.

    `sources` maps each DECLARED field that is set to the channel that
    supplied it (`header`, `env`, `client-info`, `transport`,
    `transcript`). `principal` never appears there: it has exactly one
    channel and it is attested, so listing it would blur the one line
    this record exists to draw.
    """

    client: str | None = None
    client_version: str | None = None
    model: str | None = None
    principal: str | None = None
    session: str | None = None
    sources: dict[str, str] = Field(default_factory=dict)

    def is_empty(self) -> bool:
        return (
            self.client is None
            and self.client_version is None
            and self.model is None
            and self.principal is None
            and self.session is None
        )

    def to_record(self) -> dict[str, Any]:
        """The additive, conditional shape memory frontmatter and event
        payloads carry: set fields only, `sources` only when non-empty.
        An actor with nothing set serialises to `{}`, and the writers drop
        an empty block entirely — a non-declaring client's memory is
        byte-identical to the 7.9.0 format."""
        out = self.model_dump(mode="json", exclude_none=True)
        if not out.get("sources"):
            out.pop("sources", None)
        return out


def actor_matches(
    actor: Actor | None, *, client: str | None, model: str | None
) -> bool:
    """Does a record written by `actor` survive a client/model filter?

    The single definition of the actor-selection rule, read by
    `search.candidate_admitted` (and so by the ranked set and the BM25
    corpus-IDF denominator alike) and by `rollback`. It lives here,
    beside the type it reads, so those surfaces cannot drift apart.

    Two properties the callers depend on:

    * **Exact, case-sensitive, no normalisation.** A declared value has
      already been through `_clean`, so it is a bounded exact string,
      and equality here is the same set `index.query`'s SQL `WHERE`
      selects. Folding either side would break that: `COLLATE NOCASE`
      folds ASCII only and Python's `.casefold()` does not agree with it
      beyond ASCII, so the SQL prefilter and this predicate would
      silently disagree on exactly the non-ASCII client names a filter
      would be introduced to fold.
    * **No actor matches no filter.** `None` here is a record whose
      writer declared nothing — every record written before 7.10.0, and
      any written since by a client that names itself in no channel. It
      is not evidence of some OTHER writer, so it is excluded rather
      than passed. This is where the rule differs from
      `origin.should_include_for_caller`, which passes an unlabelled
      memory because that one is an admission rule and an origin-less
      memory is global. Selection and admission are not the same
      question, and the two must not be "harmonised".
    """
    if client is None and model is None:
        return True
    if actor is None:
        return False
    if client is not None and actor.client != client:
        return False
    if model is not None and actor.model != model:
        return False
    return True


class Workspace(BaseModel):
    """The WHERE of a request, before git is asked about it.

    `path` is the directory the declaration named; `None` when a header
    named one that cannot be used (or said the client has none), or when
    the process cwd itself could not be read. `source` is one of
    `WORKSPACE_SOURCES` and is never `None`: an undeclared workspace is
    the process cwd, and it says so.
    """

    path: str | None = None
    source: str = SOURCE_PROCESS_CWD

    @property
    def declared(self) -> bool:
        """True when a channel other than the process cwd answered."""
        return self.source != SOURCE_PROCESS_CWD and self.path is not None


class Caller(BaseModel):
    """One request's resolved identity: actor and workspace, plus the
    request id the resolution was made for (None outside a request) and
    the harness session it came from (None when nothing declared one).

    `harness_session` stays off `Actor` on purpose: the actor is written
    into memory frontmatter and onto every event, and this id is a join
    key the recorder stamps on a few tool kinds only
    (`events.HARNESS_STAMPED_KINDS`)."""

    actor: Actor = Field(default_factory=Actor)
    workspace: Workspace = Field(default_factory=Workspace)
    request_id: str | None = None
    harness_session: str | None = None


# ---------------------------------------------------------------------------
# Resolution
# ---------------------------------------------------------------------------


def _strip_format_characters(text: str) -> str:
    """`text` without its Unicode format characters (category Cf): the
    bidirectional controls (U+202A..U+202E, U+2066..U+2069, the LRM and
    RLM marks), the zero-width space and joiners (U+200B..U+200D, the
    word joiner U+2060), the byte-order mark U+FEFF, the soft hyphen and
    the tag characters. None of them shows in running text as a glyph of
    its own; each changes how the text around it renders, or hides that
    two strings differ."""
    return "".join(ch for ch in text if unicodedata.category(ch) != "Cf")


def _clean(
    value: object, *, strip_format: bool = True, limit: int = MAX_DECLARED_LEN
) -> str | None:
    """A declared value, or None when it is not a usable identity: not a
    string, blank, control characters, or longer than `limit`.
    Silently dropping a bad value is the right failure here — the fields
    are evidence, and a mangled header is no evidence of anything.

    Format characters are stripped before the checks
    (`_strip_format_characters`). A declared client or model name is
    printed in the health text, the rollback output and every record's
    actor block, and a right-to-left override or a zero-width space there
    makes one name read as another. They are stripped rather than
    refused: a client that pads its name with a byte-order mark keeps its
    attribution, under the name it reads as. A value that was nothing but
    format characters is blank and dropped. ASCII holds no format
    character, so an ASCII value is not walked, and a value longer than
    `_MAX_FORMAT_WALK_LEN` is dropped before it is.

    `strip_format=False` keeps them for the two values whose exact code
    points are their meaning, not a label: a declared workspace path,
    which names a directory a zero-width joiner may be part of (emoji
    names are spelled with it), and the attested principal, an identity
    provider's subject that is never folded onto another (stripping
    could make two distinct subjects one)."""
    if not isinstance(value, str):
        return None
    text = value.strip()
    if strip_format and not text.isascii():
        if len(text) > _MAX_FORMAT_WALK_LEN:
            return None
        text = _strip_format_characters(text).strip()
    if not text or len(text) > limit:
        return None
    if any(ch.isspace() and ch != " " for ch in text) or any(
        ord(ch) < 32 or ord(ch) == 127 for ch in text
    ):
        return None
    return text


def _clean_path(value: object) -> str | None:
    """A declared workspace path: every code point kept, up to
    `MAX_PATH_LEN`."""
    return _clean(value, strip_format=False, limit=MAX_PATH_LEN)


def _headers_of(request_context: Any) -> dict[str, str]:
    """The request's headers as a lower-cased plain dict, `{}` when the
    transport has none. Read the same way the SDK's `Context.headers`
    reads them — `request_context.request.headers` — so a forged
    stand-in with that path works and stdio (no `request`) yields `{}`."""
    request = getattr(request_context, "request", None)
    headers = getattr(request, "headers", None)
    if headers is None:
        return {}
    try:
        items = headers.items()
    except AttributeError:
        return {}
    out: dict[str, str] = {}
    for key, value in items:
        if isinstance(key, str) and isinstance(value, str):
            out[key.lower()] = value
    return out


def _carries_http(request_context: Any) -> bool:
    """Whether the request came over HTTP (the daemon), where the headers
    are the client's only channel and the server's environment belongs to
    someone else."""
    request = getattr(request_context, "request", None)
    return getattr(request, "headers", None) is not None


def _client_info_of(request_context: Any) -> tuple[str | None, str | None]:
    """`(name, version)` from the `initialize` handshake's `clientInfo`,
    `(None, None)` when the client sent none — optional under the
    2026-07-28 protocol, so the absence is ordinary."""
    session = getattr(request_context, "session", None)
    params = getattr(session, "client_params", None)
    info = getattr(params, "client_info", None)
    if info is None:
        return None, None
    return _clean(getattr(info, "name", None)), _clean(getattr(info, "version", None))


def _principal_of(request_context: Any) -> str | None:
    """The attested principal, or None. Read ONLY through the SDK's
    binding — never from a header, never from `clientInfo` — so a
    declared identity cannot reach this field by any path."""
    if request_context is None:
        return None
    try:
        from mcp.server.request_state import authenticated_principal
    except ImportError:  # pragma: no cover — the SDK is a runtime dependency
        return None
    try:
        return _clean(authenticated_principal(request_context), strip_format=False)
    except Exception as exc:  # noqa: BLE001 — a broken auth context is "not attested"
        log.debug("authenticated_principal raised %r; treating as unauthenticated", exc)
        return None


def _request_id_of(request_context: Any) -> str | None:
    rid = getattr(request_context, "request_id", None)
    return str(rid) if rid is not None else None


def _json_workspace(value: str | None) -> str | None:
    """An ASCII JSON header carries an exact native directory, never header syntax."""
    if not isinstance(value, str) or len(value) > 6 * MAX_PATH_LEN + 2:
        return None
    try:
        path = json.loads(value)
    except (ValueError, RecursionError):
        return None
    if (
        not isinstance(path, str)
        or not path
        or len(path) > MAX_PATH_LEN
        or "\x00" in path
    ):
        return None
    return path


def _first_file_root(roots: Any) -> str | None:
    """The first usable `file://` root's bounded path, None otherwise."""
    for root in roots or ():
        uri = str(getattr(root, "uri", "") or "")
        parsed = urlparse(uri)
        if parsed.scheme != "file":
            continue
        path = unquote(parsed.path, errors="surrogateescape")
        # `file:///C:/work` parses to `/C:/work`; strip the leading slash
        # that a drive-lettered path does not want.
        if len(path) >= 3 and path[0] == "/" and path[2] == ":":
            path = path[1:]
        if parsed.netloc and parsed.netloc != "localhost":
            # A UNC host: `file://server/share/dir`.
            path = f"//{parsed.netloc}{path}"
        cleaned = _clean_path(path)
        if cleaned is not None:
            return cleaned
    return None


# Roots primed by `middleware`, keyed weakly so a closed connection takes
# its entries with it. The entry under the SDK's connection object
# (`_connection_of`) is what later requests reuse; the one under a request's
# own session is what that request was told, and is read first. `None` means
# the client was asked (or could not be asked) and offered no `file://`
# root; absence under the connection means nobody has asked yet, or not
# since the client said its roots changed.
_ROOTS: weakref.WeakKeyDictionary[Any, str | None] = weakref.WeakKeyDictionary()

# How often each connection said its roots changed: an answer to a question
# asked before the last change is not kept for the connection.
_ROOTS_CHANGES: weakref.WeakKeyDictionary[Any, int] = weakref.WeakKeyDictionary()

# The connections on which an ask failed since the last change: they are not
# asked again, so a client that does not answer costs one wait.
_ROOTS_SETTLED: weakref.WeakSet[Any] = weakref.WeakSet()


def _connection_of(request_context: Any) -> Any | None:
    """What lives as long as the client's connection: the SDK's `Connection`
    behind the request's session, or None for a context with no session.

    `mcp` 2.x builds a `ServerSession` per request, and the session names
    its connection only as `_connection`. A session without one (a
    stand-in) is its own connection."""
    session = getattr(request_context, "session", None)
    if session is None:
        return None
    connection = getattr(session, "_connection", None)
    return session if connection is None else connection


def _roots_of(request_context: Any) -> str | None:
    session = getattr(request_context, "session", None)
    if session is None:
        return None
    try:
        if session in _ROOTS:
            return _ROOTS[session]
        return _ROOTS.get(_connection_of(request_context))
    except TypeError:
        # A stand-in session that is not weak-referenceable was never
        # primed either.
        return None


def _roots_changes(connection: Any) -> int:
    try:
        return _ROOTS_CHANGES.get(connection, 0)
    except TypeError:
        return 0


def _announces_roots(session: Any) -> bool:
    """Whether what the client answered stands until it says otherwise: it
    declared `listChanged` (or no roots at all). One that declares roots
    alone can move without a word."""
    declared = getattr(getattr(session, "client_capabilities", None), "roots", None)
    return declared is None or bool(declared.list_changed)


def _forget_roots(request_context: Any) -> None:
    """Drop the connection's entry, so its next tool call asks again, and
    have an answer still on its way not kept."""
    connection = _connection_of(request_context)
    try:
        _ROOTS_CHANGES[connection] = _roots_changes(connection) + 1
        _ROOTS.pop(connection, None)
        _ROOTS_SETTLED.discard(connection)
    except TypeError:
        pass


def resolve(
    request_context: Any | None,
    *,
    environ: Mapping[str, str] | None = None,
) -> Caller:
    """Resolve the caller of one request.

    `request_context` is the SDK's `ServerRequestContext` (what a
    middleware receives, and what a handler's `Context.request_context`
    returns), a duck-typed stand-in carrying the same attribute paths,
    or None for an in-process call outside any request — where only the
    environment and the process cwd can answer.

    Pure over its inputs apart from the roots cache and `os.environ`
    (overridable through `environ` for tests). Never raises: a channel
    that cannot be read is a channel that did not answer.
    """
    # Over HTTP (the daemon) the environment is never read: it was
    # inherited from whichever client started the daemon and describes
    # none of the others, which declare themselves in headers.
    over_http = _carries_http(request_context)
    env: Mapping[str, str] = (
        {} if over_http else (os.environ if environ is None else environ)
    )
    headers = _headers_of(request_context)
    sources: dict[str, str] = {}

    def declared(field: str, header: str, env_key: str) -> str | None:
        value = _clean(headers.get(header))
        if value is not None:
            sources[field] = SOURCE_HEADER
            return value
        value = _clean(env.get(env_key))
        if value is not None:
            sources[field] = SOURCE_ENV
            return value
        return None

    client = declared("client", HEADER_CLIENT, ENV_CLIENT)
    client_version = declared(
        "client_version", HEADER_CLIENT_VERSION, ENV_CLIENT_VERSION
    )
    if client is None or client_version is None:
        info_name, info_version = _client_info_of(request_context)
        if client is None and info_name is not None:
            client, sources["client"] = info_name, SOURCE_CLIENT_INFO
        if client_version is None and info_version is not None:
            client_version, sources["client_version"] = info_version, SOURCE_CLIENT_INFO
    model = declared("model", HEADER_MODEL, ENV_MODEL)

    session = _clean(headers.get(HEADER_MCP_SESSION))
    if session is not None:
        sources["session"] = SOURCE_TRANSPORT
    else:
        session = _clean(headers.get(HEADER_SESSION))
        if session is not None:
            sources["session"] = SOURCE_HEADER

    actor = Actor(
        client=client,
        client_version=client_version,
        model=model,
        principal=_principal_of(request_context),
        session=session,
        sources=sources,
    )

    workspace = Workspace()
    declared_path = _clean_path(headers.get(HEADER_WORKSPACE))
    if declared_path is None:
        declared_path = _json_workspace(headers.get(HEADER_WORKSPACE_JSON))
    if declared_path is not None:
        workspace = Workspace(path=declared_path, source=SOURCE_HEADER)
    else:
        declared_path = _clean_path(env.get(ENV_WORKSPACE))
        if declared_path is not None:
            workspace = Workspace(path=declared_path, source=SOURCE_ENV)
        else:
            root = _roots_of(request_context)
            if root is not None:
                workspace = Workspace(path=root, source=SOURCE_ROOTS)
            elif any(headers.get(h, "").strip() for h in _WORKSPACE_HEADERS):
                # The client spoke of its folder and none can be read from
                # what it said: a path past the cap, or the shim's ``null``
                # for a folder it never had. This process's own folder is
                # not the client's, and would file the save outside every
                # project, for all of them to read.
                workspace = Workspace(path=None, source=SOURCE_HEADER)
            else:
                try:
                    workspace = Workspace(
                        path=str(Path.cwd()), source=SOURCE_PROCESS_CWD
                    )
                except (FileNotFoundError, OSError):
                    workspace = Workspace(path=None, source=SOURCE_PROCESS_CWD)

    # The harness session: the shim's header over HTTP; the environment
    # only off HTTP (a stdio server or a CLI process, which Claude Code
    # started itself). The daemon's environment is inherited from
    # whichever client started it, so it is never read there.
    harness_session = _clean(headers.get(HEADER_HARNESS_SESSION))
    if harness_session is None and not over_http:
        harness_session = _clean(env.get(ENV_HARNESS_SESSION))

    return Caller(
        actor=actor,
        workspace=workspace,
        request_id=_request_id_of(request_context),
        harness_session=harness_session,
    )


# ---------------------------------------------------------------------------
# The published caller — what the three consumers read
# ---------------------------------------------------------------------------

_CURRENT: ContextVar[Caller | None] = ContextVar("bettermemory_caller", default=None)


def current() -> Caller | None:
    """The caller published for this task, or None outside any request."""
    return _CURRENT.get()


def publish(caller: Caller) -> Token[Caller | None]:
    """Publish `caller` for the current task; the token resets it."""
    return _CURRENT.set(caller)


def reset(token: Token[Caller | None]) -> None:
    _CURRENT.reset(token)


def bind(ctx: Any | None) -> Caller:
    """Resolve from a handler `Context` (or None) and publish the result.

    The handler-entry chokepoint: `SessionSource.for_request(ctx)` calls
    this before anything else in a tool call runs, so `origin.capture()`
    and `Recorder.record` further down the same call see the request's
    declarations. The SDK's `Context.request_context` raises outside a
    request and a forged stand-in may lack it; either way the request
    contributes nothing and the environment still can.
    """
    request_context: Any | None = None
    if ctx is not None:
        try:
            request_context = ctx.request_context
        except (AttributeError, ValueError):
            request_context = None
    caller = resolve(request_context)
    publish(caller)
    return caller


def bind_transcript(
    *,
    session_id: str | None,
    model: str | None,
    client: str | None = "claude-code",
) -> Caller:
    """Publish the Stop hook's caller: the hook reads a transcript, not
    the wire, so its session is the transcript id and its client the
    one whose hook protocol it implements. Every value is declared;
    `principal` stays None."""
    sources: dict[str, str] = {}
    fields: dict[str, str | None] = {
        "client": _clean(client),
        "model": _clean(model),
        "session": _clean(session_id),
    }
    for name, value in fields.items():
        if value is not None:
            sources[name] = SOURCE_TRANSCRIPT
    actor = Actor(
        client=fields["client"],
        model=fields["model"],
        session=fields["session"],
        sources=sources,
    )
    workspace = resolve(None).workspace
    # No harness session: the hooks name their session in the payload and
    # record under it, so their rows need no join key.
    caller = Caller(actor=actor, workspace=workspace)
    publish(caller)
    return caller


def current_actor() -> Actor | None:
    """The published actor when it carries anything, else None — the
    shape the frontmatter and event writers key their conditional
    emission on."""
    caller = _CURRENT.get()
    if caller is None or caller.actor.is_empty():
        return None
    return caller.actor


def current_harness_session() -> str | None:
    """The harness session of the published caller, None when no caller is
    published or it declared none."""
    caller = _CURRENT.get()
    return caller.harness_session if caller is not None else None


def workspace_declaration() -> tuple[Path, str] | None:
    """`(path, source)` when a channel other than the process cwd named
    the workspace, else None — the question `origin.capture()` asks.

    Outside any request the environment alone is consulted, so a CLI
    process started with `BETTERMEMORY_WORKSPACE` set still records what
    it was told rather than where it stands.
    """
    caller = _CURRENT.get()
    workspace = caller.workspace if caller is not None else resolve(None).workspace
    if not workspace.declared or workspace.path is None:
        return None
    return Path(workspace.path).expanduser(), workspace.source


def workspace_unknown() -> bool:
    """Whether the published caller's own channel left its folder without
    a name (`Workspace.path` None under another source than the process
    cwd). `workspace_declaration` answers None then too, and must not be
    read as leave to use this process's folder: that one is somebody
    else's."""
    caller = _CURRENT.get()
    if caller is None or caller.workspace.path is not None:
        return False
    return caller.workspace.source != SOURCE_PROCESS_CWD


def registry_key(actor: Actor) -> str | None:
    """The per-client session bucket an actor belongs to, or None for the
    shared default.

    Keys on what can DIFFER between two requests reaching one process:
    the attested principal, the transport session, and header-declared
    client/model. Not on `clientInfo` or the environment — those are
    per-process, so keying on them would move every stdio client out of
    the default bucket for no isolation gained, and the pending-write
    sidecar files rows under the bucket name.
    """
    parts: list[str] = []
    if actor.principal is not None:
        parts.append(f"principal={actor.principal}")
    if actor.session is not None and actor.sources.get("session") in (
        SOURCE_TRANSPORT,
        SOURCE_HEADER,
    ):
        parts.append(f"session={actor.session}")
    if actor.client is not None and actor.sources.get("client") == SOURCE_HEADER:
        parts.append(f"client={actor.client}")
    if actor.model is not None and actor.sources.get("model") == SOURCE_HEADER:
        parts.append(f"model={actor.model}")
    return "|".join(parts) if parts else None


# ---------------------------------------------------------------------------
# Wire-path middleware — the one async channel
# ---------------------------------------------------------------------------


async def prime_roots(request_context: Any) -> str | None:
    """Ask the client for its roots once per connection and cache the
    first `file://` path (or None) under the connection object, and under
    the request's own session for the rest of the request. A client that
    declares roots without `listChanged` is asked at every call instead,
    until an ask fails: it then keeps the last answer it gave.

    Only a client that declared the `roots` capability is asked, and the
    ask is bounded by `ROOTS_TIMEOUT_SECONDS`. One that fails (an error, or
    no answer in time) never raises into the tool call: the call gets the
    answer the connection holds, from before or from a call made at the same
    time, or "no roots", and the client is not asked again until it says its
    roots changed.
    `roots/list` is deprecated by the 2026-07-28 protocol revision, so the
    SDK's deprecation warning is expected and silenced here — a client that
    still offers roots is telling us where it works, and that is worth
    a round-trip.
    """
    session = getattr(request_context, "session", None)
    connection = _connection_of(request_context)
    if session is None or connection is None:
        return None
    try:
        if connection in _ROOTS and (
            _announces_roots(session) or connection in _ROOTS_SETTLED
        ):
            path = _ROOTS[session] = _ROOTS[connection]
            return path
    except TypeError:
        return None

    changes = _roots_changes(connection)
    answered = False
    path = None
    try:
        import warnings

        import anyio
        from mcp import types

        if session.check_client_capability(
            types.ClientCapabilities(roots=types.RootsCapability())
        ):
            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                with anyio.fail_after(ROOTS_TIMEOUT_SECONDS):
                    result = await session.list_roots()
            path = _first_file_root(getattr(result, "roots", None))
            answered = True
    except Exception as exc:  # noqa: BLE001 — a client that cannot answer offered no roots
        log.debug("roots/list did not answer: %r", exc)
        path = None
    try:
        current = _roots_changes(connection) == changes
        if current and not answered:
            _ROOTS_SETTLED.add(connection)
        if not answered and connection in _ROOTS:
            path = _ROOTS[connection]
        elif current:
            _ROOTS[connection] = path
        _ROOTS[session] = path
    except TypeError:
        pass
    return path


async def middleware(ctx: Any, call_next: Any) -> Any:
    """`ServerMiddleware`: prime the roots channel before a tool call and
    publish the resolved caller for the request's task.

    Registered on the server in `builder.build_server`. Runs on the wire
    path only — in-process callers (tests, the CLI) reach `bind` through
    `for_request` instead, which is why the handler entry resolves again:
    the two agree on everything but roots, which only this path can ask
    for. A client that says its roots changed is asked again at its next
    tool call, and so is one that initializes after a call was refused for
    coming first: it had declared nothing yet. The publication is reset
    when the request ends so a task reused by the runtime starts clean.
    """
    method = getattr(ctx, "method", None)
    if method == "tools/call":
        await prime_roots(ctx)
    elif method in ("initialize", "notifications/roots/list_changed"):
        _forget_roots(ctx)
    token = publish(resolve(ctx))
    try:
        return await call_next(ctx)
    finally:
        reset(token)


__all__ = [
    "Actor",
    "Caller",
    "Workspace",
    "WORKSPACE_SOURCES",
    "SOURCE_PRINCIPAL",
    "SOURCE_HEADER",
    "SOURCE_ENV",
    "SOURCE_CLIENT_INFO",
    "SOURCE_TRANSPORT",
    "SOURCE_ROOTS",
    "SOURCE_PROCESS_CWD",
    "SOURCE_TRANSCRIPT",
    "HEADER_CLIENT",
    "HEADER_CLIENT_VERSION",
    "HEADER_MODEL",
    "HEADER_WORKSPACE",
    "HEADER_WORKSPACE_JSON",
    "HEADER_MCP_SESSION",
    "HEADER_SESSION",
    "HEADER_HARNESS_SESSION",
    "ENV_CLIENT",
    "ENV_CLIENT_VERSION",
    "ENV_MODEL",
    "ENV_WORKSPACE",
    "ENV_HARNESS_SESSION",
    "MAX_DECLARED_LEN",
    "ROOTS_TIMEOUT_SECONDS",
    "resolve",
    "current",
    "publish",
    "reset",
    "bind",
    "bind_transcript",
    "current_actor",
    "current_harness_session",
    "workspace_declaration",
    "registry_key",
    "prime_roots",
    "middleware",
]
