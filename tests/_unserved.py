"""The four tools version 9 no longer serves, for the tests of their bodies.

A client is served five tools (`tests/test_tool_surface.py`). The bodies of
the other four stay in the package: the command line runs the ones that
curate (`bettermemory memory verify`, `review conflicts`, `review misses`,
`review standing`, `project answer`, `tombstones restore`), and the native
port still compares itself with all of them. `call` reaches a body as the
served tool did, over the dependencies of the server the test built:
arguments checked by the SDK, refusals worded at the tool boundary.
"""

from __future__ import annotations

from typing import Any

from pydantic import Field
from pydantic.fields import FieldInfo

from bettermemory import handlers as _handlers_pkg
from bettermemory._handlers import Context, ToolHandlers, _refusals_as_tool_errors
from bettermemory.attestation_paths import PathMode
from bettermemory.builder import _Served, _strip_schema_titles
from bettermemory.handlers.admin import AdminAction
from bettermemory.handlers.episode import EpisodeAction

UNSERVED = ("memory_verify", "memory_record_use", "episode", "memory_admin")


class Unserved(ToolHandlers):
    """The served bundle with the four methods the served one lost."""

    @_refusals_as_tool_errors
    async def memory_verify(
        self,
        id: str,
        note: str | None = None,
        verified_paths: list[str] | None = None,
        verified_commits: list[str] | None = None,
        verified_versions: list[str] | None = None,
        verified_absent_paths: list[str] | None = None,
        claims: list[str] | None = None,
        ctx: Context | None = None,
        path_mode: PathMode = "auto",
    ) -> dict[str, Any]:
        deps = self.for_request(ctx)
        return await deps._run(
            lambda d: _handlers_pkg.memory_verify(
                d,
                id,
                note=note,
                verified_paths=verified_paths,
                verified_commits=verified_commits,
                verified_versions=verified_versions,
                verified_absent_paths=verified_absent_paths,
                claims=claims,
                path_mode=path_mode,
                ctx=ctx,
            )
        )

    @_refusals_as_tool_errors
    async def memory_record_use(
        self,
        memory_ids: list[str],
        outcome: str,
        note: str | None = None,
        claim_excerpts: list[str | None] | None = None,
        ctx: Context | None = None,
    ) -> dict[str, Any]:
        deps = self.for_request(ctx)
        return await deps._run(
            lambda d: _handlers_pkg.memory_record_use(
                d,
                memory_ids,
                outcome,
                note=note,
                claim_excerpts=claim_excerpts,
                ctx=ctx,
            )
        )

    @_refusals_as_tool_errors
    async def episode(
        self,
        action: EpisodeAction,
        body: str | None = None,
        takeaway: str | None = None,
        scopes: list[str] | None = None,
        swarm_id: str | None = None,
        prior_session_id: str | None = None,
        max_episodes: int | None = None,
        include_bodies: bool = False,
        ctx: Context | None = None,
    ) -> dict[str, Any]:
        deps = self.for_request(ctx)
        return await deps._run(
            lambda d: _handlers_pkg.episode(
                d,
                action,
                body=body,
                takeaway=takeaway,
                scopes=scopes,
                swarm_id=swarm_id,
                prior_session_id=prior_session_id,
                max_episodes=max_episodes,
                include_bodies=include_bodies,
                ctx=ctx,
            )
        )

    @_refusals_as_tool_errors
    async def memory_admin(
        self,
        action: AdminAction,
        id: str | None = None,
        scope: str | None = None,
        scopes: list[str] | None = None,
        old_scope: str | None = None,
        new_scope: str | None = None,
        scan: bool = False,
        verdict: str | None = None,
        note: str | None = None,
        reason: str | None = None,
        before: str | None = None,
        # The membership declarations (`handlers/questions.py`).
        answer: str | None = None,
        target: str | None = None,
        said: str | None = None,
        # answer_standing: record id -> probability. Served as a plain
        # object, as `review` is.
        standing: dict[str, Any] = Field(default_factory=dict),
        # health: one section in full instead of the summary.
        section: str | None = None,
        # tombstones: the rows whose id or summary holds this text.
        query: str | None = None,
        ctx: Context | None = None,
    ) -> dict[str, Any]:
        deps = self.for_request(ctx)
        if isinstance(standing, FieldInfo):
            standing = {}
        return await deps._run(
            lambda d: _handlers_pkg.memory_admin(
                d,
                action,
                id=id,
                scope=scope,
                scopes=scopes,
                old_scope=old_scope,
                new_scope=new_scope,
                scan=scan,
                verdict=verdict,
                note=note,
                reason=reason,
                before=before,
                answer=answer,
                target=target,
                said=said,
                standing=standing,
                section=section,
                query=query,
                ctx=ctx,
            )
        )


def server_of(server: Any) -> Any:
    """A server of the four tools over the dependencies of `server`."""
    served = server._tool_manager._tools["memory_show"].fn.__self__
    mine = object.__new__(Unserved)
    mine.__dict__.update(served.__dict__)
    out = _Served("unserved")
    for name in UNSERVED:
        out.tool(name=name, description=f"unserved {name}")(getattr(mine, name))
    _strip_schema_titles(out)
    return out
