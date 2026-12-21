"""MCP SDK wiring layer — instantiate a server, bind every tool.

Pre-Round-3 ``build_server`` and ``_register_tools`` lived in
``server.py``. The colocation was historical: ``server.py`` was both the
MCP-wiring module and the CLI ``main()`` shim. After the CLI extraction
into ``bettermemory.cli`` (Round-2 audit finding H10) the CLI package
needed ``build_server`` from ``cli/serve.py:run_serve``; a top-level
``from ..server import build_server`` would have re-opened a load-time
cycle because ``server.py`` imports back from ``cli.consolidate`` and
``cli.export`` at the bottom to preserve historical test re-exports.
That cycle was previously dodged with a lazy ``from ..server import
build_server`` inside ``run_serve`` and a comment explaining it. This
module is the structural fix: lifting the wiring helpers to a sibling
of both ``server.py`` and ``cli/`` means ``cli/serve.py`` can do a
top-level ``from ..builder import build_server`` with no cycle, and
``server.py`` is left with the CLI shim + the historical re-export
surface only.

What's here:

* ``build_server(...)``: the entry point both tests and the CLI call.
  Takes optional ``config`` / ``store`` / ``state`` / ``recorder``
  injections (tests use them for hermeticity; ``run_serve`` lets
  ``load_config`` resolve everything).
* ``_register_tools(mcp, ...)``: binds each ``ToolHandlers`` method
  against the ``MCPServer`` instance, one ``mcp.tool(...)`` call per tool.

``server.py`` re-exports ``build_server`` so any out-of-tree caller
and the full test suite (forty+ files import ``from bettermemory.server
import build_server``) keeps working without churn.
"""

from __future__ import annotations

import functools
import logging
from typing import Any

from mcp.server.mcpserver import MCPServer
from mcp.types import CallToolResult, TextContent

from ._handlers import (
    DESC_EPISODE_HANDOFF,
    DESC_EPISODE_PATTERNS,
    DESC_EPISODE_PROMOTE,
    DESC_EPISODE_SEARCH,
    DESC_EPISODE_WRITE,
    DESC_MEMORY_ACKNOWLEDGE_MISS,
    DESC_MEMORY_AUDIT_TURN,
    DESC_MEMORY_CONFLICTS,
    DESC_MEMORY_CURATE,
    DESC_MEMORY_HEALTH,
    DESC_MEMORY_LIST,
    DESC_MEMORY_LIST_TOMBSTONES,
    DESC_MEMORY_PROPOSALS,
    DESC_MEMORY_RECORD_USE,
    DESC_MEMORY_REMOVE,
    DESC_MEMORY_RENAME_SCOPE,
    DESC_MEMORY_RESTORE,
    DESC_MEMORY_SCOPE_DISABLE,
    DESC_MEMORY_SCOPE_ENABLE,
    DESC_MEMORY_SCOPE_OVERVIEW,
    DESC_MEMORY_SEARCH,
    DESC_MEMORY_SHOW,
    DESC_MEMORY_UPDATE,
    DESC_MEMORY_VERIFY,
    DESC_MEMORY_WRITE,
    DESC_MEMORY_WRITE_CANCEL,
    DESC_MEMORY_WRITE_CONFIRM,
    ToolHandlers,
)
from . import identity, tool_groups
from .handlers.short_descriptions import SHORT_DESCRIPTIONS
from ._response import ResponseBuilder
from ._search_wire import render_search_text
from .config import Config, load_config
from .events import Recorder
from .session import (
    SessionSource,
    SessionState,
    get_default_registry,
)
from .store import MemoryStore, Store, StoreSource


log = logging.getLogger("bettermemory")

# The tools `[behavior] core_tool_surface = true` registers: recall, read,
# remember, re-verify and outcome override. memory_write_confirm and
# memory_write_cancel join them when require_write_confirmation is on.
CORE_TOOLS: tuple[str, ...] = (
    "memory_search",
    "memory_show",
    "memory_write",
    "memory_verify",
    "memory_record_use",
)


def build_server(
    *,
    config: Config | None = None,
    # `MemoryStore`, the protocol, because the seam it names is now
    # exercised rather than merely declared. What used to block this was
    # `_handlers.py` reaching `store._load_path` on the hot search path —
    # a private no protocol can expose. That reach is `Store.load_many`
    # now, so the annotation is a real conformance check: this parameter
    # is the assignment mypy checks the protocol against, and a member
    # added to `MemoryStore` that `Store` lacks fails here rather than
    # only in the one-directional name-set test.
    #
    # The narrower thing a type cannot see: `MemoryStore` still carries
    # `root`, so a hosted backend must still present a local directory.
    # That is stated on the protocol itself and is unchanged by D2.
    store: MemoryStore | None = None,
    state: SessionState | SessionSource | None = None,
    recorder: Recorder | None = None,
    # The per-request store seam. `None` means "every request is served
    # from `store`", which is the behaviour every caller has today.
    store_source: StoreSource | None = None,
) -> MCPServer:
    """Return a configured `MCPServer` instance.

    Tests pass in their own `store`, `state`, and `recorder` to keep
    things hermetic. The real entry point in `main()` lets
    `load_config` resolve everything. When `recorder` is None, one is
    constructed from `config` — `enabled=False` in the telemetry
    config makes every event a no-op.

    The `state` argument accepts two shapes:

    * A bare `SessionState` (back-compat / single-client tests):
      every request resolves to the same state regardless of the
      client id the request carries. The MVP single-process/stdio
      assumption — what every test in the suite still uses.
    * A `SessionRegistry` (multi-client): each distinct
      client id gets its own `SessionState`, so pending
      writes / disabled scopes / use-tokens from one MCP client
      can't leak into another. `main()` uses the
      process-wide `get_default_registry()` for production runs.

    Passing `state=None` defaults to the process-wide registry. The
    recorder's `session_id` is still a process-level audit tag
    (per-client event correlation is a separate concern); for the
    common stdio case the recorder session_id matches the resolved
    state's session_id, so this is identical to the old behavior.

    `store_source` is the store's counterpart to `state`, and it is
    deliberately NOT symmetric with it yet: `state` resolves a
    different object per client, while the shipped
    `DefaultStoreSource` returns one store for every request. The
    parameter exists so the seam is reachable and testable; the
    tenancy policy that would use it is a later unit.
    """
    config = config or load_config()
    # `Store.open`: this is a process entry point, so it provisions and
    # runs the startup checks (flagged-index auto-heal, S4 divergence).
    # A diagnostic constructing a Store must NOT — see `Store.open`.
    store = store or Store.open(config.resolved_directory())
    sessions: SessionSource = state if state is not None else get_default_registry()
    if recorder is None:
        # The recorder needs a stable session_id at construction time;
        # in the multi-client SessionRegistry case there isn't one
        # canonical session_id (each client has its own), so we read
        # the "default" (no-ctx) state to get something stable. Single-
        # client tests pass a SessionState directly and get that same
        # state's session_id — unchanged from the pre-registry behavior.
        recorder_session_id = sessions.for_request(None).session_id
        # Capture the server's worktree once at construction (stable for
        # the process lifetime) so events carry it for episode_handoff's
        # worktree match (queue #28). Routed through the `_handlers`
        # shim to honor the test-monkeypatch contract other origin
        # captures use.
        from . import _handlers as _h

        recorder = Recorder(
            root=config.resolved_directory(),
            session_id=recorder_session_id,
            enabled=config.telemetry.enabled,
            max_bytes=config.telemetry.max_bytes,
            log_queries_verbatim=config.telemetry.log_queries_verbatim,
            worktree_root=_h.capture_origin().worktree_root,
        )

    # Imported lazily, for the same reason `_handlers` is above: `__init__`
    # imports this module before it binds `__version__`, so a module-level
    # `from . import __version__` is a circular import. By call time the
    # package is fully initialised. Reading it from one place rather than
    # re-deriving it here keeps `serverInfo.version` and
    # `bettermemory.__version__` from being able to disagree.
    from . import __version__

    mcp = MCPServer(
        "bettermemory",
        # `version` is what a client receives as `serverInfo.version` on
        # `initialize`, and it must be passed explicitly. mcp 1.x's
        # lowlevel server defaulted an unset version to the *mcp package's*
        # own version, so this server spent its whole 1.x life reporting
        # the SDK's version as its own — wrong, but non-empty and easy to
        # miss. 2.x replaced that fallback with `version: str = ""`, which
        # turns the same omission into an empty string on the wire. Neither
        # is the right answer; this project's own version is, and passing
        # it makes the field mean what its name says.
        version=__version__,
        # The server-level instructions block is the canonical "what is
        # this server" message every MCP client surfaces at the
        # system-prompt level. Empirically validated on Claude Code
        # 2.1.x: the block lands in the "MCP Server Instructions"
        # section of the system prompt. Claude Code truncates the block
        # if it exceeds roughly 1.8KB. The cut is mid-sentence, with
        # an ellipsis. Keep this body comfortably under that ceiling
        # (~1500 chars is the working budget). Detail beyond what fits
        # belongs on the individual tool descriptions, which are not
        # subject to the same truncation. The optional system-prompt
        # addendum (`docs/system_prompt.md` /
        # `bettermemory.SYSTEM_PROMPT_ADDENDUM`) carries the long form
        # for clients that want it pasted into a project CLAUDE.md.
        # The instructions-length regression test in tests/test_server.py
        # guards the budget.
        instructions=(
            "Persistent memory between sessions lives in this server's "
            "MCP tools (listed below). Don't fragment memory across "
            "ad-hoc files alongside; future sessions only see what "
            "these tools surface.\n\n"
            "Memory is OPT-IN retrieval. Stored memories are NOT in "
            "your context unless you call memory_search. Default to "
            "NOT retrieving — false positives hurt more than false "
            "negatives. Call only when the user references shared "
            'context ("my project") or a request is ambiguous in a '
            "way stored preferences could resolve. Skip generic "
            "factual or self-contained questions.\n\n"
            "Writing is the OPPOSITE axis: PROACTIVE. memory_write is "
            "a routine reflex — reach for it whenever something "
            "durable enters the conversation: a stated preference (→ "
            "category='user-inference'), a project "
            "decision (→ category='fact'), a tool/infra/config fact, "
            "a finished unit of work with a why git won't capture. "
            'Don\'t wait for "remember that" — your job is to '
            "capture. Rejects are cheap — re-issue with the fix or "
            "pass `acknowledge_*`.\n\n"
            "Schema-deferred harness? Load the core set in ONE "
            "ToolSearch call: memory_scope_overview, memory_search, "
            "memory_write, memory_record_use.\n\n"
            "Session-start: memory_scope_overview returns counts plus "
            "curation_pending. If total=0, skip memory_search unless "
            "asked. memory_search auto-scopes to caller's repo + "
            "worktree.\n\n"
            "When a retrieved memory shapes your reply, say so briefly "
            '("Using your stored preference for…"). memory_record_use '
            "settles as `applied` at turn end; call to override.\n\n"
            "Verify before relying. When staleness_verdict isn't fresh, "
            "spot-check; memory_verify if it holds, memory_update if "
            "drifted."
        ),
    )

    # Wire-path identity (`identity.middleware`): before a `tools/call`
    # reaches its handler, ask a roots-capable client where it works —
    # once per connection — and publish the resolved caller for the
    # request's task. In-process callers never pass through here; they
    # reach the same resolution through `sessions.for_request`.
    mcp.middleware.append(identity.middleware)

    _register_tools(
        mcp,
        config=config,
        store=store,
        sessions=sessions,
        recorder=recorder,
        store_source=store_source,
    )
    return mcp


def _register_tools(
    mcp: MCPServer,
    *,
    config: Config,
    store: MemoryStore,
    sessions: SessionSource,
    recorder: Recorder,
    store_source: StoreSource | None = None,
) -> None:
    """Bind each `ToolHandlers` method against the `MCPServer` instance.

    `sessions` is the SessionSource captured by every handler. Each
    handler resolves its per-request `state` by calling
    `sessions.for_request(ctx)` at entry, before `_advance_turn` —
    either the same shared SessionState (when a bare SessionState
    is passed) or the per-client SessionState (when a SessionRegistry
    is passed). The handler body uses the resolved `state` exactly
    as before; the routing layer is invisible past the entry line.
    """
    # Short descriptions by default; the long reference forms behind
    # `[behavior] full_tool_descriptions`. See handlers/short_descriptions.py.
    full_descriptions = config.behavior.full_tool_descriptions

    # `[behavior] core_tool_surface`: register only the core set, for clients
    # that load every tool schema upfront and want the smallest surface.
    core_only = config.behavior.core_tool_surface
    core = set(CORE_TOOLS)
    if config.behavior.require_write_confirmation:
        core |= {"memory_write_confirm", "memory_write_cancel"}

    def _tool(*, name: str, description: str) -> Any:
        if core_only and name not in core:
            return lambda fn: fn
        return mcp.tool(name=name, description=description)

    def _desc(name: str, full: str) -> str:
        if full_descriptions:
            return full
        return SHORT_DESCRIPTIONS.get(name, full)

    responses = ResponseBuilder(
        stale_after_days=config.behavior.verification_stale_days
    )
    handlers = ToolHandlers(
        config=config,
        store=store,
        sessions=sessions,
        recorder=recorder,
        responses=responses,
        store_source=store_source,
    )

    # Order matches `server.py`'s module docstring's tool list so a reader
    # can scan top-to-bottom. The DEFAULT surface is lean: the curation /
    # power-user tools at the bottom are gated behind `[behavior]
    # full_tool_surface` so the typical client doesn't pay their (long)
    # descriptions in context on every turn. See BehaviorConfig.
    # full_tool_surface for the rationale and the dogfood measurement.
    _tool(name="memory_search", description=_desc("memory_search", DESC_MEMORY_SEARCH))(
        _slim_search_text(handlers.memory_search)
    )
    _tool(name="memory_show", description=_desc("memory_show", DESC_MEMORY_SHOW))(
        handlers.memory_show
    )
    _tool(name="memory_list", description=_desc("memory_list", DESC_MEMORY_LIST))(
        handlers.memory_list
    )
    _tool(
        name="memory_scope_overview",
        description=_desc("memory_scope_overview", DESC_MEMORY_SCOPE_OVERVIEW),
    )(handlers.memory_scope_overview)

    _tool(name="memory_write", description=_desc("memory_write", DESC_MEMORY_WRITE))(
        handlers.memory_write
    )
    _tool(
        name="memory_write_confirm",
        description=_desc("memory_write_confirm", DESC_MEMORY_WRITE_CONFIRM),
    )(handlers.memory_write_confirm)
    _tool(
        name="memory_write_cancel",
        description=_desc("memory_write_cancel", DESC_MEMORY_WRITE_CANCEL),
    )(handlers.memory_write_cancel)
    _tool(name="memory_update", description=_desc("memory_update", DESC_MEMORY_UPDATE))(
        handlers.memory_update
    )

    _tool(name="memory_remove", description=_desc("memory_remove", DESC_MEMORY_REMOVE))(
        handlers.memory_remove
    )

    _tool(name="memory_verify", description=_desc("memory_verify", DESC_MEMORY_VERIFY))(
        handlers.memory_verify
    )

    _tool(
        name="memory_record_use",
        description=_desc("memory_record_use", DESC_MEMORY_RECORD_USE),
    )(handlers.memory_record_use)
    _tool(
        name="memory_audit_turn",
        description=_desc("memory_audit_turn", DESC_MEMORY_AUDIT_TURN),
    )(handlers.memory_audit_turn)

    _tool(
        name="memory_scope_disable",
        description=_desc("memory_scope_disable", DESC_MEMORY_SCOPE_DISABLE),
    )(handlers.memory_scope_disable)
    _tool(
        name="memory_scope_enable",
        description=_desc("memory_scope_enable", DESC_MEMORY_SCOPE_ENABLE),
    )(handlers.memory_scope_enable)

    # Episode-tier tools — sibling to memory, journal-shaped writes for
    # run-state and iteration takeaways the durability gate rejects. Always
    # registered: /loop, audit-loop and curate-loop drive episode_handoff /
    # episode_write directly, and the server instructions reference them.
    #
    # Gating the low-use pair (episode_search / episode_promote) out of the
    # lean surface was evaluated 2026-07-30 and is not available, despite
    # low recorded call volume: the shipped plugin skill instructs
    # episode_promote, docs/system_prompt.md (always loaded) names it, the
    # audit-loop / curate-loop commands drive both, and
    # episode_search(swarm_id=…) is the multi-agent fan-in primitive with
    # no substitute. Call volume measures how often the owner ran a swarm,
    # not whether anything depends on the tool. The per-turn cost was
    # addressed by trimming DESC_EPISODE_SEARCH instead — description
    # prose is not part of the compatibility contract.
    _tool(name="episode_write", description=_desc("episode_write", DESC_EPISODE_WRITE))(
        handlers.episode_write
    )
    _tool(
        name="episode_handoff",
        description=_desc("episode_handoff", DESC_EPISODE_HANDOFF),
    )(handlers.episode_handoff)
    _tool(
        name="episode_search", description=_desc("episode_search", DESC_EPISODE_SEARCH)
    )(handlers.episode_search)
    _tool(
        name="episode_promote",
        description=_desc("episode_promote", DESC_EPISODE_PROMOTE),
    )(handlers.episode_promote)

    # `memory_proposals` is the UI for the opt-in [proposals] write-reflex
    # queue, so it surfaces whenever that feature is on — even under the lean
    # surface — and otherwise only under the full surface.
    if config.behavior.full_tool_surface or config.proposals.auto_propose:
        _tool(
            name="memory_proposals",
            description=_desc("memory_proposals", DESC_MEMORY_PROPOSALS),
        )(handlers.memory_proposals)

    # Curation / power-user tools — gated out of the lean default surface.
    # Membership rule, stated so additions don't have to re-derive it: the
    # tool serves a deliberate curation pass rather than a conversational
    # turn, so the typical client shouldn't pay its (long) description in
    # context every turn. BehaviorConfig.full_tool_surface records the
    # dogfood call-volume measurement behind the original cut and names the
    # tools that census covered; anything gated since — memory_curate, and
    # the 3.28.0 pair below — qualifies under the rule, not under that
    # measurement, which predates them.
    #
    # A `bettermemory` CLI counterpart is the usual escape hatch for a
    # client left on the lean surface, but it is neither uniform across
    # this block nor a condition of membership: memory_acknowledge_miss
    # exposes a bulk cutoff there rather than a per-event equivalent, and
    # the 3.28.0 pair has no CLI counterpart at all. docs/api.md carries
    # the per-tool mapping.
    #
    # The curate-loop skill drives memory_health / memory_acknowledge_miss
    # / memory_restore as MCP tools, so it requires
    # `full_tool_surface = true`.
    if config.behavior.full_tool_surface:
        _tool(
            name="memory_restore",
            description=_desc("memory_restore", DESC_MEMORY_RESTORE),
        )(handlers.memory_restore)
        _tool(
            name="memory_list_tombstones",
            description=_desc("memory_list_tombstones", DESC_MEMORY_LIST_TOMBSTONES),
        )(handlers.memory_list_tombstones)
        _tool(
            name="memory_health", description=_desc("memory_health", DESC_MEMORY_HEALTH)
        )(handlers.memory_health)
        _tool(
            name="memory_curate", description=_desc("memory_curate", DESC_MEMORY_CURATE)
        )(handlers.memory_curate)
        _tool(
            name="memory_acknowledge_miss",
            description=_desc("memory_acknowledge_miss", DESC_MEMORY_ACKNOWLEDGE_MISS),
        )(handlers.memory_acknowledge_miss)
        _tool(
            name="memory_rename_scope",
            description=_desc("memory_rename_scope", DESC_MEMORY_RENAME_SCOPE),
        )(handlers.memory_rename_scope)
        # Corpus-inference pair (3.28.0): the server detects
        # memory-vs-memory contradiction candidates and cross-session
        # episode patterns mechanically; these tools are where the model
        # arbitrates. Curation-tier by nature — same gate as
        # memory_curate, and the curate-loop skill is their main driver.
        # Both are MCP-only — arbitration and pattern promotion need the
        # model in the loop, so neither has a `bettermemory` subcommand.
        # The conflict *scan* that fills the queue is the exception: it
        # runs on every applying memory_curate / auto-consolidate pass,
        # so `bettermemory consolidate --apply` keeps the queue current
        # even though only memory_conflicts can rule on a pair.
        _tool(
            name="memory_conflicts",
            description=_desc("memory_conflicts", DESC_MEMORY_CONFLICTS),
        )(handlers.memory_conflicts)
        _tool(
            name="episode_patterns",
            description=_desc("episode_patterns", DESC_EPISODE_PATTERNS),
        )(handlers.episode_patterns)

    # `[behavior] progressive_tools`: every tool above stays registered; the
    # loop and scope groups are left out of `tools/list` until asked for.
    if config.behavior.progressive_tools and not core_only:
        tool_groups.install(mcp, sessions=sessions, recorder=recorder)

    _strip_schema_titles(mcp)


def _slim_search_text(fn: Any) -> Any:
    """Wrap the `memory_search` handler so its TEXT block is the slim form.

    `functools.wraps` keeps the handler's signature and annotations
    reachable (`__wrapped__`), so the served input and output schemas are
    unchanged. Returning a `CallToolResult` makes the SDK pass the result
    through instead of pretty-printing one text block per hit; the
    structured payload is the handler's list exactly as before, and the
    SDK still validates it against the output schema. See
    `_search_wire` for what the text drops and why.
    """

    @functools.wraps(fn)
    async def wrapper(*args: Any, **kwargs: Any) -> Any:
        hits = await fn(*args, **kwargs)
        return CallToolResult(
            content=[TextContent(type="text", text=render_search_text(hits))],
            structured_content={"result": hits},
        )

    return wrapper


def _strip_titles(node: object) -> None:
    """Delete pydantic's auto-generated `title` annotations, in place.

    `title` in JSON Schema is a display annotation: nothing validates
    against it, and no client behaviour depends on it. Pydantic emits one
    per property (`content` -> `"title": "Content"`) plus one per schema
    (`"title": "memory_writeArguments"`), and every byte of that ships to
    every client on every turn.

    Structure-aware on purpose. Values under `properties` / `$defs` /
    `definitions` are keyed by CALLER-CHOSEN names, so a parameter
    literally named `title` would be deleted from the wire by a naive
    recursive walk — the schema would keep validating and the parameter
    would silently stop being advertised. Those maps are descended into
    by value only; `title` is removed from schema NODES. No tool has a
    parameter by that name today, which is exactly why the guard has to
    be structural rather than a name check.
    """
    if isinstance(node, dict):
        node.pop("title", None)
        for key, value in node.items():
            if key in ("properties", "$defs", "definitions") and isinstance(
                value, dict
            ):
                for sub in value.values():
                    _strip_titles(sub)
            else:
                _strip_titles(value)
    elif isinstance(node, list):
        for item in node:
            _strip_titles(item)


def _strip_schema_titles(mcp: MCPServer) -> None:
    """Scrub the served schemas after registration.

    There is no SDK hook: `Tool.from_function` hard-codes
    `parameters = arg_model.model_json_schema(by_alias=True)`, and
    `MCPServer.list_tools` serves that dict verbatim as the served
    tool's `input_schema`. So the only place to do this is the
    registry, after the fact.

    Two deliberate choices:

    * Both legs are mutated IN PLACE rather than replaced. The MCP
      `Tool.output_schema` is a `cached_property` over
      `fn_metadata.output_schema`. Measured on the installed SDK: the
      cache is COLD at this point (nothing reads `Tool.output_schema`
      between `add_tool` and here), so assigning a new dict would in fact
      work today — but it would work by accident of ordering. On a warm
      cache assignment is silently ignored and the titles ship, while
      in-place mutation is correct either way. The difference is pinned
      against the SDK by
      `test_assigning_a_new_output_schema_would_be_silently_ignored` in
      `tests/test_schema_title_scrub.py`, so the reason this is not
      written the more obvious way stays checkable rather than folklore.
    * The output leg is scrubbed, NOT removed. Registering with
      `structured_output=False` would drop `structuredContent` from every
      tool result — a wire-shape change. `FuncMetadata.convert_result`
      only tests `output_schema is not None` and validates through
      `output_model`, never through this dict, so scrubbing keeps
      structured output on and keeps it validating.

    Both accesses stay feature-detected rather than pinned to an SDK
    version, and that is unchanged by the 2.x port even though the floor
    moved. `_tool_manager._tools` is private; the whole reach-through
    survived the major intact (verified attribute by attribute against a
    real 2.0.0 install), which is evidence that it is stable, not that it
    is guaranteed. The floor is `mcp>=2.2.0,<3.0.0`: 2.0 because of the
    port, 2.2 because every earlier 2.x carries published security
    advisories (see `pyproject.toml`). The 2.0 part is the port — `mcp.server.fastmcp` does not exist in
    2.x and there is no overlap version, so this module could not import
    a server class at all without moving. What has NOT changed is the
    manner the floor binds: raising it to protect a size optimisation
    would still be a real install-compat break in exchange for nothing.
    A floor moves only as a deliberate, announced, changelog'd act, never
    as a side effect of a tidy-up here. See
    `docs/incidents/2026-07-31-mcp-2-unbounded-constraint.md` for why the
    `<3.0.0` half is load-bearing rather than reflexive pessimism.

    A SILENT NO-OP is the failure mode that matters here: if a future SDK
    moves either attribute, this returns quietly and every served schema
    regrows by ~2.8k chars with no diff anywhere in this repo. Two guards
    watch for it — `tests/test_schema_title_scrub.py` measures that the
    scrub still finds something to scrub, and
    `tests/test_resident_footprint.py`'s remainder ceiling is set below
    the un-scrubbed total so the regrowth cannot fit under it.
    """
    registry = getattr(getattr(mcp, "_tool_manager", None), "_tools", None)
    if not isinstance(registry, dict):
        log.debug(
            "MCP tool registry is not at `_tool_manager._tools`; skipping the "
            "schema title scrub. Served schemas are correct, just larger."
        )
        return
    for tool in registry.values():
        params = getattr(tool, "parameters", None)
        if isinstance(params, dict):
            _strip_titles(params)
        output_schema = getattr(
            getattr(tool, "fn_metadata", None), "output_schema", None
        )
        if isinstance(output_schema, dict):
            _strip_titles(output_schema)


__all__ = ["CORE_TOOLS", "build_server", "_register_tools"]
