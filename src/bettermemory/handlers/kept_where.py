"""What a save says of where it is kept, when the agent would not guess it.

A memory belongs to the project it is written in. Three saves are kept
somewhere else than the words or the folder suggest, and each reply says so:

- One in a folder that is no project is kept outside every project, so each
  project's search finds it. Said once in a session.
- One with the scope ``global`` is kept for the one project it was written in
  all the same: the scope decides nothing. A rule whose words name all the
  user's work has a hint of its own (`everywhere.reply_fields`), and is not
  told twice. Said once in a session of one memory, which each value of a
  ``key:`` rewrites.
- A value under a ``key:`` outside any project takes no turn with the one a
  session in another folder wrote there (`slots.place`), nor does one in a
  project with a value of the key for another project its scopes name.

The reply only says it. What is kept where is `membership`'s to decide, and
a move is the user's.
"""

from __future__ import annotations

from collections.abc import Sequence
from pathlib import Path
from typing import TYPE_CHECKING

from .. import lifetimes as _lifetimes
from .._paths import home_folder
from ..membership_records import GLOBAL
from ..project_file import PROJECT_FILE_NAME
from . import everywhere as _everywhere
from . import slots as _slots

if TYPE_CHECKING:
    from ..location import Caller
    from ..models import Memory
    from ..session import SessionState
    from ..store import Store

__all__ = ["kept_where_hint"]

_FOLDER_HINT = (
    "This folder is no project (no git repository, no "
    f"{PROJECT_FILE_NAME}), so what is saved here is kept outside every "
    "project and each project's search finds it. If it should stay with this "
    "folder, tell the user: `bettermemory project init` there makes the folder "
    "a project, and `bettermemory memory move {id} --project NAME`, with the "
    "name that prints, moves this memory into it."
)
#: Where making the folder a project would take in everything below it.
_NO_FOLDER_HINT = (
    "This session stands in no project's folder, so what is saved here is kept "
    "outside every project and each project's search finds it."
)
_SCOPE_HINT = (
    "The scope `global` shares nothing: this memory is kept for the project it "
    "was written in. If the user means it for every project, {how}."
)
_MOVE = "run `bettermemory memory move {id} --project global`"
_KEY_HINT = (
    "Outside a project a key has one value per folder: {ids}, written in "
    "another folder, still holds {key}. If both are the same thing, remove the "
    "one that is out of date with memory_remove."
)
#: The same inside a project, whose memories can name others in their scopes.
_NAMES_HINT = (
    "{key} has another value here, {ids}: a key has one for each project the "
    "`projects:` scopes name. If both are the same thing, remove the one that is "
    "out of date with memory_remove, and write the other with its scopes."
)


def _around_home(cwd: str | None) -> bool:
    """Whether `cwd` is the home folder or one around it, or is not known."""
    if not cwd:
        return True
    home = home_folder()
    return home is not None and Path(home).is_relative_to(cwd)


def kept_where_hint(
    store: Store,
    state: SessionState,
    caller: Caller,
    memory: Memory,
    *,
    session: str,
    rule: bool,
    said: str,
    replaced: Sequence[str] = (),
    new_value: bool = True,
) -> str:
    """What to say of where `memory`, just saved for `caller`, is kept; empty
    where its place is the one a reader expects. `said` is the hint the reply
    has already, and `replaced` holds the ids the memory took the place of.
    Not `new_value` is the next value of a key this folder holds already: its
    first write named the other folder's, and a loop that writes one each
    iteration is not told again."""
    project = caller.resolution.project
    if project is None or caller.unread:
        return ""
    if project != GLOBAL:
        others = (
            _slots.under_other_names(store, caller.model, memory) if new_value else []
        )
        if others := [i for i in others if i not in replaced]:
            key = f"{_lifetimes.KEY_SCOPE}{_lifetimes.key_of(memory.scopes)}"
            return _NAMES_HINT.format(ids=", ".join(others), key=key)
        widen = _everywhere.widen_call(memory, rule=rule)
        if widen in said or "global" not in (s.casefold() for s in memory.scopes):
            return ""
        if not state.first_time(session, f"global:{memory.id}"):
            return ""
        how = widen if rule else _MOVE.format(id=memory.id)
        return _SCOPE_HINT.format(how=how)
    out = []
    if state.first_time(session, "folder"):
        cwd = memory.origin.cwd if memory.origin is not None else None
        hint = _NO_FOLDER_HINT if _around_home(cwd) else _FOLDER_HINT
        out.append(hint.format(id=memory.id))
    held = _slots.in_other_folders(store, caller.model, memory) if new_value else ()
    others = [i for i in held if i not in replaced]
    if others:
        key = f"{_lifetimes.KEY_SCOPE}{_lifetimes.key_of(memory.scopes)}"
        out.append(_KEY_HINT.format(ids=", ".join(others), key=key))
    return " ".join(out)
