"""The bodies only the command line runs, for the tests that reach them as
a call over a server.

A client is served five tools (`tests/test_tool_surface.py`). `memory
verify`, `review conflicts`, `review standing`, `project
answer`, `project merge`, `project unjoin` and `tombstones restore` run
bodies under `handlers/` that no client is served. `call` reaches one over
the dependencies of the server the test built, its arguments checked by the
SDK and its refusals worded at the tool boundary, under the name of the tool
that once served it. Some calls have no body in the package:
`memory_record_use` writes the `use` row an earlier version's tool wrote,
which every store that version served still holds; `disable_scope` and
`enable_scope` set the scopes the session keeps out; `rename_scope` checks
and renames as `bettermemory rename-scope` does.
"""

from __future__ import annotations

from typing import Any, Literal

from pydantic import Field
from pydantic.fields import FieldInfo

from bettermemory import handlers as _handlers_pkg
from bettermemory._handlers import Context, ToolHandlers, _refusals_as_tool_errors
from bettermemory.attestation_paths import PathMode
from bettermemory.builder import _Served, _strip_schema_titles
from bettermemory.handlers._shared import _advance_turn, caller_anchoring
from bettermemory.handlers.conflicts import memory_conflicts
from bettermemory.handlers.questions import (
    answer_question,
    join_project,
    unjoin_project,
)
from bettermemory.handlers.restore import memory_restore
from bettermemory.handlers.slots import check_rename
from bettermemory.handlers.standing import answer_standing

UNSERVED = ("memory_verify", "memory_record_use", "memory_admin")

AdminAction = Literal[
    "restore",
    "conflicts",
    "answer_question",
    "join_project",
    "unjoin_project",
    "answer_standing",
    "disable_scope",
    "enable_scope",
    "rename_scope",
]


class Unserved(ToolHandlers):
    """The served bundle with a method for each of `UNSERVED`."""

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
        state = deps.sessions.for_request(ctx)
        _advance_turn(state, deps.recorder, override_ids=set(memory_ids))
        for memory_id in memory_ids:
            state.purge_use_token(memory_id)
        fields: dict[str, Any] = {
            "ids": list(memory_ids),
            "outcome": outcome,
            "note": note,
            "attribution": "model",
        }
        if claim_excerpts is not None:
            fields["claim_excerpts"] = claim_excerpts
        deps.recorder.record("use", **fields)
        return {"recorded": list(memory_ids), "outcome": outcome}

    @_refusals_as_tool_errors
    async def memory_admin(
        self,
        action: AdminAction,
        id: str | None = None,
        scope: str = "",
        old_scope: str = "",
        new_scope: str = "",
        scan: bool = False,
        verdict: str | None = None,
        note: str | None = None,
        answer: str | None = None,
        target: str | None = None,
        said: str | None = None,
        # answer_standing: record id -> probability.
        standing: dict[str, Any] = Field(default_factory=dict),
        ctx: Context | None = None,
    ) -> dict[str, Any]:
        deps = self.for_request(ctx)
        if action in ("disable_scope", "enable_scope"):
            state = deps.sessions.for_request(ctx)
            _advance_turn(state, deps.recorder)
            (state.disable if action == "disable_scope" else state.enable)(scope)
            kind = "scope_disable" if action == "disable_scope" else "scope_enable"
            deps.recorder.record(kind, scope=scope)
            return {"disabled_scopes": sorted(state.disabled_scopes)}
        if action == "rename_scope":
            _, caller = caller_anchoring(deps.store, deps.config)
            check_rename(deps.store, caller.model, old_scope, new_scope)
            deps.recorder.record("rename_scope", old=old_scope, new=new_scope)
            return dict(deps.store.rename_scope(old_scope, new_scope))
        answers = {} if isinstance(standing, FieldInfo) else standing

        def body(d: ToolHandlers) -> Any:
            if action == "restore":
                return memory_restore(d, id or "", said=said, ctx=ctx)
            if action == "conflicts":
                return memory_conflicts(
                    d, scan=scan, resolve=id, verdict=verdict, note=note, ctx=ctx
                )
            if action == "answer_standing":
                return answer_standing(d, answers, said=said, ctx=ctx)
            if action == "answer_question":
                return answer_question(
                    d, id=id, answer=answer, target=target, said=said, ctx=ctx
                )
            if action == "join_project":
                return join_project(d, id=id, said=said, ctx=ctx)
            return unjoin_project(d, id=id, ctx=ctx)

        return await deps._run(body)


def server_of(server: Any) -> Any:
    """A server of `UNSERVED` over the dependencies of `server`."""
    served = server._tool_manager._tools["memory_show"].fn.__self__
    mine = object.__new__(Unserved)
    mine.__dict__.update(served.__dict__)
    out = _Served("unserved")
    for name in UNSERVED:
        out.tool(name=name, description=f"unserved {name}")(getattr(mine, name))
    _strip_schema_titles(out)
    return out
