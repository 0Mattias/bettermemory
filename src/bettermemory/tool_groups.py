"""Tools kept off the served list until a skill asks for them.

`[behavior] progressive_tools = true` leaves the tools in `TOOL_GROUPS` out
of `tools/list`, so a client that loads every schema upfront does not pay
for them on turns that never use them. One extra tool, `memory_tools`,
shows a group again for the client that asked.

A hidden tool is unlisted, not unregistered. The filter rewrites the
`tools/list` response, so a call by name still reaches the handler: a
client holding an older list, or one that calls without listing, gets an
answer rather than "unknown tool".

Which groups are shown lives on `SessionState`, next to `disabled_scopes`,
so it is per client under a `SessionRegistry` and resets with the server.
"""

from __future__ import annotations

import logging
from types import SimpleNamespace
from typing import Any, Literal, TypeAlias

import anyio
from mcp.server.mcpserver import MCPServer

from .events import Recorder
from .handlers._shared import Context, _advance_turn
from .session import SessionSource, SessionState

log = logging.getLogger("bettermemory")

ToolGroup: TypeAlias = Literal["loop", "scopes"]

# Group name -> the tools it hides. `loop` is what the skill's /loop
# iteration pattern drives; `scopes` is the "unrelated to project X" pair.
TOOL_GROUPS: dict[ToolGroup, tuple[str, ...]] = {
    "loop": (
        "episode_write",
        "episode_handoff",
        "episode_search",
        "episode_promote",
    ),
    "scopes": ("memory_scope_disable", "memory_scope_enable"),
}

# How long `memory_tools` holds its answer for the client to refetch.
REFETCH_TIMEOUT_SECONDS = 2.0

HINT_NOT_REFETCHED = (
    "This client has not refetched its tool list. If the tools are still "
    "missing on your next step, it does not follow list changes: set "
    "`[behavior] progressive_tools = false` to list them always."
)

DESC_MEMORY_TOOLS = (
    "Show memory tools that are hidden to keep this list short. Groups: "
    "`loop` (episode_write, episode_handoff, episode_search, "
    "episode_promote: the run journal; show it at /loop entry or when "
    "resuming a prior session's work) and `scopes` (memory_scope_disable, "
    "memory_scope_enable: mute a project's memories this session). Omit "
    "`groups` to show both."
)


def _hidden_tools(state: SessionState) -> set[str]:
    return {
        name
        for group, names in TOOL_GROUPS.items()
        if group not in state.shown_tool_groups
        for name in names
    }


def install(mcp: MCPServer, *, sessions: SessionSource, recorder: Recorder) -> None:
    """Register `memory_tools` and hide the grouped tools from `tools/list`."""
    # Set when a client whose `memory_tools` call is in flight refetches.
    refetched: dict[str, anyio.Event] = {}

    async def memory_tools(
        groups: list[ToolGroup] | None = None, ctx: Context | None = None
    ) -> dict[str, Any]:
        state = sessions.for_request(ctx)
        _advance_turn(state, recorder)
        wanted = list(TOOL_GROUPS) if groups is None else groups
        newly_shown = set(wanted) - state.shown_tool_groups
        state.shown_tool_groups |= newly_shown
        answer: dict[str, Any] = {
            "shown_groups": sorted(state.shown_tool_groups),
            "tools": [
                name
                for group, names in TOOL_GROUPS.items()
                if group in state.shown_tool_groups
                for name in names
            ],
        }
        if newly_shown and ctx is not None:
            # Claude Code builds the model's next request the moment this
            # call returns. Answering before it has refetched leaves the
            # shown tools out of that request, so the answer waits.
            event = refetched[state.session_id] = anyio.Event()
            await _notify_list_changed(ctx)
            with anyio.move_on_after(REFETCH_TIMEOUT_SECONDS):
                await event.wait()
            if not event.is_set():
                answer["hint"] = HINT_NOT_REFETCHED
            if refetched.get(state.session_id) is event:
                del refetched[state.session_id]
        return answer

    mcp.tool(name="memory_tools", description=DESC_MEMORY_TOOLS)(memory_tools)

    async def middleware(ctx: Any, call_next: Any) -> Any:
        result = await call_next(ctx)
        # The SDK hands middleware the wire dict, already serialized.
        if not isinstance(result, dict):
            return result
        method = getattr(ctx, "method", None)
        if method == "initialize":
            # Handshake-era clients refetch the list only when this flag was
            # advertised, and the SDK's default initialization options leave
            # it false. 2026-07-28 clients get it from the SDK already.
            tools = (result.get("capabilities") or {}).get("tools")
            if isinstance(tools, dict):
                tools["listChanged"] = True
        elif method == "tools/list":
            # `for_request` wants the handler-side context shape.
            handler_ctx: Any = SimpleNamespace(request_context=ctx)
            state = sessions.for_request(handler_ctx)
            hidden = _hidden_tools(state)
            result["tools"] = [
                tool for tool in result.get("tools", []) if tool["name"] not in hidden
            ]
            event = refetched.get(state.session_id)
            if event is not None:
                event.set()
        return result

    mcp.middleware.append(middleware)


async def _notify_list_changed(ctx: Context) -> None:
    """Tell the client to refetch, on whichever channel its era uses.

    Each call is a no-op on the other era's connections. A failure to
    notify must not fail the call: the group is shown either way, and the
    client's next `tools/list` carries it.
    """
    try:
        await ctx.notify_tools_changed()
        await ctx.session.send_tool_list_changed()
    except Exception:
        log.warning("could not send tools/list_changed", exc_info=True)


__all__ = ["DESC_MEMORY_TOOLS", "TOOL_GROUPS", "ToolGroup", "install"]
