"""One rule for an argument a call has no use for: the reply says so and
names the arguments the call takes.

An argument that is dropped in silence reads as one that worked:
`memory_remove(id, restoreable=True)` erased for good. The served schema's
validation drops a name the tool does not have, so the server checks the
names first (`builder._Served.call_tool`), and the two bodies that hold
several actions, `handlers.admin` and `handlers.episode`, check what their
action takes (`refuse_unused`).

A name the tool does not have is refused by the tools of
`REFUSE_UNKNOWN`, where a call done without what the caller meant changes
or loses something. The others do the call and add a note to the reply:
some clients put an argument of their own on every call, and a refusal
would then leave the session with no search either.
"""

from __future__ import annotations

from collections.abc import Callable, Collection, Mapping
from contextvars import ContextVar
from typing import Any

#: Where a tool's body puts a note for the end of its reply's text, beside
#: the structured result, while the server that writes it runs the call.
NOTES: ContextVar[Callable[[str], None] | None] = ContextVar("notes", default=None)

#: The tools that refuse a call with a name they do not have.
REFUSE_UNKNOWN = frozenset({"memory_write", "memory_update", "memory_remove"})

_NOT_DONE = "Nothing was done."
_LEFT_OUT = "The rest of the call was read without it."

#: What a tool takes inside its `review`, which agents send beside it.
_IN_REVIEW: Mapping[str, tuple[str, ...]] = {
    "memory_write": ("unsafe", "secret", "standing", "said", "relation"),
    "memory_update": ("unsafe", "secret", "relation"),
}


def _refusal(
    call: str, unknown: list[str], takes: Collection[str], end: str = _NOT_DONE
) -> str:
    named = ", ".join(f"`{name[:64]}`" for name in unknown[:8])
    # `pair_id` for `id`, `ids` for `memory_ids`, `q` for `query`.
    meant = [
        known
        for known in takes
        if any(
            name.endswith((f"_{known}", f".{known}"))
            or known.endswith(f"_{name}")
            or known.startswith(name)
            for name in unknown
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
    failed: bool = False,
) -> str | None:
    """What the reply says of the names `given` sets that `tool` does not
    have, the refusal for a tool of `REFUSE_UNKNOWN`, or None (an empty
    value sets nothing, as in `refuse_unused`). `failed` is whether the call
    did nothing for a reason of its own."""
    unknown = [name for name, value in given.items() if value and name not in known]
    if not unknown:
        return None
    end = _NOT_DONE if failed or tool in REFUSE_UNKNOWN else _LEFT_OUT
    inside = [
        inner
        for name in unknown
        if (inner := name.removeprefix("review.")) in _IN_REVIEW.get(tool, ())
    ]
    if inside and len(inside) == len(unknown):
        keys = ", ".join(f'"{inner}": ...' for inner in inside)
        return f"{tool} takes this inside `review`: review={{{keys}}}. {end}"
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


__all__ = ["NOTES", "REFUSE_UNKNOWN", "refuse_unused", "unknown_arguments"]
