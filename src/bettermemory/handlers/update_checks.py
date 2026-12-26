"""What `memory_update` checks of an edit that sends no new text: the memories
its links name, and a label that would make a guess an established fact."""

from __future__ import annotations

from collections.abc import Sequence
from typing import TYPE_CHECKING, Any

from ..models import Category, Memory, MemoryLink
from ..store import MemoryNotFoundError, TombstonedError
from ..store_schema import absent_text

if TYPE_CHECKING:
    from ..store import Store

__all__ = ["check_targets", "makes_established", "relabelled"]

_RELABEL_HINT = (
    "Not updated. This memory is a guess about the user, and the new category "
    "would have it read as established. If the user confirmed it, or it is about "
    "someone or something else, re-issue this same memory_update with "
    "acknowledge_user_claim=True. Otherwise leave its category as it is."
)
_GUESSES = (Category.USER_INFERENCE, Category.HUNCH)


def makes_established(old: Category | None, new: Category | None) -> bool:
    """Whether the change of label takes a guess for a fact. `memory_write`
    files a claim about the user as an inference or not at all, so the label
    alone does not make it one either."""
    return old in _GUESSES and new not in _GUESSES


def relabelled(refusal: dict[str, Any] | None) -> dict[str, Any] | None:
    """The user-claim gate's refusal for that change, whose way on is another."""
    return None if refusal is None else {**refusal, "hint": _RELABEL_HINT}


def check_targets(store: Store, existing: Memory, links: Sequence[MemoryLink]) -> None:
    """Raise a teaching ValueError for a link the call adds to what is no
    active memory, as `memory_write` does for its `supersedes`: the link would
    do nothing, and the value it was to replace stays current. One the record
    has already may outlive its target."""
    kept = {link.target_id for link in existing.links}
    for i, link in enumerate(links):
        if link.target_id in kept:
            continue
        try:
            store.load_one(link.target_id)
        except (MemoryNotFoundError, TombstonedError) as exc:
            raise ValueError(
                f"links[{i}].target_id {link.target_id!r} is not an active "
                f"memory: {absent_text(exc)}"
            ) from exc
