"""MCP SDK wiring layer — instantiate a server, bind every tool.

Pre-Round-3 ``build_server`` and ``_register_tools`` lived in
``server.py``. The colocation was historical: ``server.py`` was both the
MCP-wiring module and the CLI ``main()`` shim. After the CLI extraction
into ``bettermemory.cli`` (Round-2 audit finding H10) the CLI package
needed ``build_server`` from ``cli/serve.py:run_serve``; a top-level
``from ..server import build_server`` would have re-opened a load-time
cycle because ``server.py`` imported back from ``cli.consolidate`` and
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

import json
import logging
from typing import Any

from mcp.server.mcpserver import MCPServer
from mcp.server.mcpserver.exceptions import ToolError
from mcp.types import CallToolResult, TextContent

from ._handlers import (
    DESC_MEMORY_REMOVE,
    DESC_MEMORY_SEARCH,
    DESC_MEMORY_SHOW,
    DESC_MEMORY_UPDATE,
    DESC_MEMORY_WRITE,
    Offload,
    ToolHandlers,
)
from . import identity
from ._response import ResponseBuilder
from .config import Config, load_config
from .control_tokens import defang_control_tokens
from .events import Recorder
from .handlers._arguments import NOTES, REFUSE_UNKNOWN, unknown_arguments
from .session import (
    SessionSource,
    SessionState,
    get_default_registry,
)
from .store import STORE_FILENAME, Store, StoreSource


log = logging.getLogger("bettermemory")


# The server-level instructions block. Every MCP client surfaces it at
# the system-prompt level, and Claude Code truncates it past about 1.8 KB.
# It carries only the policy that changes what the model does; each tool
# description says what its tool does, and the addendum in `prompts.py`
# carries the long form for clients that paste it in.
INSTRUCTIONS = (
    "Memory between sessions lives in these tools, not in files.\n"
    "Search when the user refers to shared context you lack or a stored "
    "preference could settle an ambiguity; otherwise do not.\n"
    "Write unasked whenever something durable appears: a preference, a "
    "decision, a tool or config fact, finished work and its reason.\n"
    "A staleness_verdict other than fresh means a check failed or a record "
    "objects; `reason` names it. Check before relying on the memory: "
    "memory_update(id, verified=True) if it holds, its new `content` if it "
    "does not.\n"
    "Say briefly when a memory shaped your reply. Keep work in progress in "
    "one memory with a key:<name> scope.\n"
    "`bettermemory ...` in a reply is a shell command; if it is not "
    "installed, `uvx bettermemory@latest ...`."
)


class _Served(MCPServer[Any]):
    """The server, with each chat-template control token in a failed
    call's text written as its bare name (ENG-189). The SDK checks a call's
    arguments against the served schema before a tool runs, outside the
    refusal wrapper (`_handlers._refusals_as_tool_errors`), and its error
    quotes pydantic's ``input_value`` as sent: the round-2 review's probe
    sent ``<|im_start|>`` as memory_write's `scopes` and memory_search's
    `max_results`, and read it back. The error keeps its type and cause, so the SDK still logs field
    names alone for a rejected argument; only its text changes."""

    async def run_stdio_async(self) -> None:
        """The SDK's, over lines with half an emoji mended
        (`shim.MendedLines`), which `serve` meets as the shim does."""
        from mcp.server.stdio import stdio_server

        from .shim import MendedLines

        server = self._lowlevel_server
        async with stdio_server() as (stdin, stdout):
            await server.run(
                MendedLines(stdin), stdout, server.create_initialization_options()
            )

    async def call_tool(
        self, name: str, arguments: dict[str, Any], *args: Any, **kwargs: Any
    ) -> Any:
        unknown = self._unknown(name, arguments)
        notes: list[str] = []
        held = NOTES.set(notes.append)
        try:
            if unknown is not None and name in REFUSE_UNKNOWN:
                raise ToolError(f"Error executing tool {name}: {unknown}")
            result = await super().call_tool(name, arguments, *args, **kwargs)
        except ToolError as exc:
            text = str(exc)
            if unknown is not None and unknown not in text:
                # The missing argument is often the unknown one's right name.
                text = f"{text}\n{self._unknown(name, arguments, failed=True)}"
            named = defang_control_tokens(text)
            if named != str(exc):
                exc.args = (named,)
            raise
        finally:
            NOTES.reset(held)
        if unknown is not None:
            notes.append(unknown)
        if isinstance(result, CallToolResult):
            # In the text an agent reads; the structured result keeps its shape.
            for said in notes:
                note = json.dumps({"note": defang_control_tokens(said)}, indent=2)
                result.content.append(TextContent(type="text", text=note))
        return result

    def _unknown(
        self, name: str, arguments: dict[str, Any], *, failed: bool = False
    ) -> str | None:
        """What to say of a call that names an argument the tool does not
        have. The SDK's validation drops one in silence, and the call then
        reads as done (`handlers/_arguments.py`)."""
        tool = self._tool_manager.get_tool(name)
        if tool is None:
            return None
        return unknown_arguments(
            name,
            arguments,
            list(tool.fn_metadata.arg_model.model_fields),
            failed=failed,
        )


def build_server(
    *,
    config: Config | None = None,
    store: Store | None = None,
    state: SessionState | SessionSource | None = None,
    recorder: Recorder | None = None,
    # The per-request store seam. `None` means "every request is served
    # from `store`", which is the behaviour every caller has today.
    store_source: StoreSource | None = None,
    # The tool bodies' worker pool (`ToolHandlers.offload`): the daemon
    # passes its pool's `run_coroutine`; every other caller runs inline.
    offload: Offload | None = None,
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
    store = store or Store.open_or_create(config.resolved_directory() / STORE_FILENAME)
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
        # the process lifetime) so events carry it. Routed through the `_handlers`
        # shim to honor the test-monkeypatch contract other origin
        # captures use.
        from . import _handlers as _h

        recorder = Recorder(
            store=store,
            session_id=recorder_session_id,
            enabled=config.telemetry.enabled,
            worktree_root=_h.capture_origin().worktree_root,
        )

    # Imported lazily, for the same reason `_handlers` is above: `__init__`
    # imports this module before it binds `__version__`, so a module-level
    # `from . import __version__` is a circular import. By call time the
    # package is fully initialised. Reading it from one place rather than
    # re-deriving it here keeps `serverInfo.version` and
    # `bettermemory.__version__` from being able to disagree.
    from . import __version__

    mcp = _Served(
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
        instructions=INSTRUCTIONS,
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
        offload=offload,
    )
    return mcp


def _register_tools(
    mcp: MCPServer,
    *,
    config: Config,
    store: Store,
    sessions: SessionSource,
    recorder: Recorder,
    store_source: StoreSource | None = None,
    offload: Offload | None = None,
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
        offload=offload,
    )

    mcp.tool(name="memory_search", description=DESC_MEMORY_SEARCH)(
        handlers.memory_search
    )
    mcp.tool(name="memory_show", description=DESC_MEMORY_SHOW)(handlers.memory_show)
    mcp.tool(name="memory_write", description=DESC_MEMORY_WRITE)(handlers.memory_write)
    mcp.tool(name="memory_update", description=DESC_MEMORY_UPDATE)(
        handlers.memory_update
    )
    mcp.tool(name="memory_remove", description=DESC_MEMORY_REMOVE)(
        handlers.memory_remove
    )

    _strip_schema_titles(mcp)


def _strip_titles(node: object) -> None:
    """Delete pydantic's auto-generated `title` annotations and the
    information-free `default: null` and `additionalProperties: true`
    entries, in place.

    `title` in JSON Schema is a display annotation: nothing validates
    against it, and no client behaviour depends on it. Pydantic emits one
    per property (`content` -> `"title": "Content"`) plus one per schema
    (`"title": "memory_writeArguments"`), and every byte of that ships to
    every client on every turn. `default: null` is the same kind of byte
    on every optional parameter.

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
        # `default: null` on an optional parameter says nothing the
        # schema does not already say (absent from `required`, `null`
        # admitted), so it goes the same way; a default that carries a
        # value, such as `false` or `30`, stays.
        if "default" in node and node["default"] is None:
            del node["default"]
        # What JSON Schema reads where nothing is said.
        if node.get("additionalProperties") is True:
            del node["additionalProperties"]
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


def _fold_types(node: object) -> None:
    """Fold a parameter's two-branch ``anyOf`` into one type array, in
    place: pydantic serves ``X | None`` as ``{"anyOf": [{"type":
    "<x>", ...}, {"type": "null"}]}``, and JSON Schema spells the same
    set of values ``{"type": ["<x>", "null"], ...}``. The meaning is
    identical; the envelope is forty characters shorter per optional
    parameter, and the served surface has forty of them (owner decision
    O6: the session surface stays under its ceiling by trimming, and
    this trim costs no word of any description).

    Only the exact shape is folded: two branches of one named type each,
    one of them saying nothing but its type; a branch with a ``$ref``,
    several types or an ``anyOf`` of its own is left as it is. So a text or
    a list of texts folds too: what a list's branch says of its items says
    nothing of a text.
    Structure-aware as `_strip_titles` is: the maps keyed by caller-chosen
    names are descended into by value only."""
    if isinstance(node, dict):
        branches = node.get("anyOf")
        if (
            isinstance(branches, list)
            and len(branches) == 2
            and "type" not in node
            and all(
                isinstance(branch, dict)
                and isinstance(branch.get("type"), str)
                and not ({"anyOf", "$ref"} & set(branch))
                for branch in branches
            )
            and any(set(branch) == {"type"} for branch in branches)
        ):
            named = sorted(branches, key=lambda branch: branch["type"] == "null")
            del node["anyOf"]
            for branch in named:
                node.update({k: v for k, v in branch.items() if k != "type"})
            node["type"] = [branch["type"] for branch in named]
        for key, value in node.items():
            if key in ("properties", "$defs", "definitions") and isinstance(
                value, dict
            ):
                for sub in value.values():
                    _fold_types(sub)
            else:
                _fold_types(value)
    elif isinstance(node, list):
        for item in node:
            _fold_types(item)


def _strip_schema_titles(mcp: MCPServer) -> None:
    """Scrub the served schemas after registration: the titles and null
    defaults (`_strip_titles`), then the nullable fold (`_fold_types`).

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
            _fold_types(params)
        output_schema = getattr(
            getattr(tool, "fn_metadata", None), "output_schema", None
        )
        if isinstance(output_schema, dict):
            _strip_titles(output_schema)
            _fold_types(output_schema)


__all__ = ["build_server", "_register_tools"]
