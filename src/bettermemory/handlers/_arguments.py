"""One rule for an argument a call has no use for: the reply says so and
names the arguments the call takes.

An argument that is dropped in silence reads as one that worked:
`memory_admin(action="conflicts", pair_id=..., verdict=...)` listed the
queue and ruled on nothing, because the pair goes in `id`. The served
schema's validation drops a name the tool does not have, so the server
checks the names first (`builder._Served.call_tool`), and the two tools
that hold several actions check what their action takes
(`refuse_unused`).

A name the tool does not have is refused by the tools of
`REFUSE_UNKNOWN`, where a call done without what the caller meant changes
or loses something. The others do the call and add a note to the reply:
some clients put an argument of their own on every call, and a refusal
would then leave the session with no search either.
"""

from __future__ import annotations

from collections.abc import Collection, Mapping
from typing import Any


#: The tools that refuse a call with a name they do not have.
REFUSE_UNKNOWN = frozenset(
    {"memory_write", "memory_update", "memory_remove", "memory_admin"}
)

_NOT_DONE = "Nothing was done."
_LEFT_OUT = "The rest of the call was read without it."


def _refusal(
    call: str, unknown: list[str], takes: Collection[str], end: str = _NOT_DONE
) -> str:
    named = ", ".join(f"`{name[:64]}`" for name in unknown[:8])
    # `pair_id` for `id`, `ids` for `memory_ids`.
    meant = [
        known
        for known in takes
        if any(
            name.endswith(f"_{known}") or known.endswith(f"_{name}") for name in unknown
        )
    ]
    hint = f" (did you mean `{meant[0]}`?)" if len(meant) == 1 else ""
    listed = ", ".join(f"`{name}`" for name in takes) or "no argument"
    return f"{call} has no {named}{hint}; it takes {listed}. {end}"


def unknown_arguments(
    tool: str,
    given: Mapping[str, Any],
    known: Collection[str],
    *,
    action: object = None,
    actions: Mapping[str, tuple[str, ...]] | None = None,
) -> str | None:
    """What the reply says of the names `given` sets that `tool` does not
    have, the refusal for a tool of `REFUSE_UNKNOWN`, or None (an empty
    value sets nothing, as in `refuse_unused`). For a tool with actions it
    lists what the call's action takes."""
    unknown = [name for name, value in given.items() if value and name not in known]
    if not unknown:
        return None
    end = _NOT_DONE if tool in REFUSE_UNKNOWN else _LEFT_OUT
    if actions is not None and isinstance(action, str) and action in actions:
        return _refusal(f"{tool}(action={action!r})", unknown, actions[action], end)
    return _refusal(tool, unknown, known, end)


def refuse_unused(
    tool: str,
    action: str,
    given: Mapping[str, Any],
    actions: Mapping[str, tuple[str, ...]],
) -> None:
    """Raise ValueError when `given` sets an argument `action` does not
    take. An empty value (None, False, an empty list) sets nothing: some
    clients send every argument of the schema."""
    takes = actions.get(action)
    if takes is None:
        return
    unused = [name for name, value in given.items() if value and name not in takes]
    if unused:
        raise ValueError(_refusal(f"{tool}(action={action!r})", unused, takes))


__all__ = ["REFUSE_UNKNOWN", "refuse_unused", "unknown_arguments"]
