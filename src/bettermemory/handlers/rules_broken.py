"""The rules a stored memory speaks against where it comes to stand.

`memory_write` and `memory_update` read a text against the rules in force
before it is stored (`write_settle`, `standing_review`). A restore and a move
store no text: they bring one in force where rules may have come since, or
where other rules hold. So both read it here, with the same check.

A restore an agent asks for without the user's words is refused, as a save
is. A command is the user's own hand, so it does what it was told and names
each rule, for the user to settle."""

from __future__ import annotations

from collections.abc import Sequence
from typing import TYPE_CHECKING, Any

from .. import standing as _standing
from ..admission import EVERY_RECORD
from ..control_tokens import defang_control_tokens
from ..membership_records import GLOBAL
from ..models import Category, Memory
from ..recall_admission import summarize
from ..supersession import reachable_ids
from . import write_settle as _settle
from .write_gates import GateBundle

if TYPE_CHECKING:
    from ..config import Config
    from ..membership import Membership
    from ..store import Store

__all__ = ["RESTORE_HINT", "STANDS_HINT", "command_lines", "rules_broken"]

RESTORE_HINT = (
    "Not restored. The memory says the opposite of each rule under `standing`, "
    "which directs work until the user changes it. If the user asked for the "
    "memory back in this conversation, re-send this same call with said, the "
    "user's words as they typed them. If the rule is about something else, store "
    "the memory anew with memory_write and "
    'review.relation={"<that rule\'s id>": "unrelated"}.'
)
STANDS_HINT = (
    "Each rule under `standing` says the opposite and is still in force. Ask the "
    "user which of the two holds, and correct or remove the other."
)


def rules_broken(
    store: Store,
    config: Config,
    model: Membership,
    memory: Memory,
    *,
    restored: bool = False,
) -> list[dict[str, Any]]:
    """The rules in force `memory`, active and in its home, cannot hold beside,
    as a refusal quotes them: its own project's and the ones of every project.
    Empty for a hunch, which claims nothing, and for a memory out of force. A
    rule that comes back is held until it is read (`standing.held_ids`), so a
    restore (`restored`) leaves it to that."""
    home = model.home(memory.id)
    if home is None or memory.category == Category.HUNCH or not _standing.asking():
        return []
    if memory.id in _standing.out_of_force(store, [memory.id]):
        return []
    answer = _standing.answers(store, [memory.id]).get(memory.id)
    if restored and _standing.is_standing(memory.category, answer):
        return []
    known = [memory.id, *(link.target_id for link in memory.links)]
    here = {GLOBAL, home.project}

    def at_home(ids: Sequence[str]) -> set[str]:
        homes = model.homes(ids) if ids else {}
        return {i for i, at in homes.items() if at.project in here}

    # Another project's are left out before the check, which stops at a few.
    near = reachable_ids(store, memory.body) or []
    known += set(near) - at_home(near)
    deps = GateBundle.for_store(store, config)
    found = _settle.rules_against(deps, memory.body, known, EVERY_RECORD)
    held = at_home(list(found))
    ids = [i for i in found if i in held]
    return _settle.rule_lines(store, ids, found, EVERY_RECORD, body=memory.body)


def command_lines(lines: list[dict[str, Any]]) -> list[str]:
    """What a command prints of `lines`, one sentence for each rule."""
    return [
        f"It says the opposite of the rule {line['id']}"
        + (
            f': "{defang_control_tokens(summarize(line["text"]))}"'
            if line["text"]
            else ""
        )
        + ". Both are in force now, so change or forget the one that no longer holds."
        for line in lines
    ]
