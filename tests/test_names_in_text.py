"""Every tool, argument and action the package's text names is one the
server serves. 8.x had 27 tools; 9.0 folded most into nine, and a hint that
still says `episode_write` sends an agent to a tool that is not there."""

from __future__ import annotations

import ast
import inspect
import re
from functools import cache
from pathlib import Path
from typing import get_args

import bettermemory
from bettermemory._handlers import ToolHandlers
from bettermemory.handlers.admin import AdminAction
from bettermemory.handlers.episode import EpisodeAction

PACKAGE = Path(bettermemory.__file__).parent
SKILL = PACKAGE.parents[1] / "plugin/skills/bettermemory/SKILL.md"

TOOLS = {
    name: set(inspect.signature(getattr(ToolHandlers, name)).parameters)
    for name in (
        "memory_search",
        "memory_show",
        "memory_write",
        "memory_update",
        "memory_remove",
        "memory_verify",
        "memory_record_use",
        "episode",
        "memory_admin",
    )
}
ACTIONS = {"memory_admin": get_args(AdminAction), "episode": get_args(EpisodeAction)}

#: The names 9.0 folded into another tool or dropped. Some are still names
#: in the code and in the log, where they stand alone and not in a text.
FORMER = re.compile(
    r"\b(episode_(write|handoff)"
    r"|memory_(acknowledge_miss|audit_turn|conflicts|health|list|list_tombstones"
    r"|rename_scope|restore|scope_disable|scope_enable|scope_overview))\b"
)
CALL = re.compile(r"\b(memory_\w+|episode)\(((?:[^()]|\([^()]*\))*)\)")


@cache
def _texts() -> tuple[tuple[str, str], ...]:
    """Each string of the package that is a text (it holds a space) and no
    docstring, and the skill."""
    texts: list[tuple[str, str]] = []
    for path in sorted(PACKAGE.rglob("*.py")):
        tree = ast.parse(path.read_text(encoding="utf-8"))
        bare = {id(n.value) for n in ast.walk(tree) if isinstance(n, ast.Expr)}
        for node in ast.walk(tree):
            if (
                isinstance(node, ast.Constant)
                and isinstance(node.value, str)
                and " " in node.value
                and id(node) not in bare
            ):
                where = f"{path.relative_to(PACKAGE)}:{node.lineno}"
                texts.append((where, node.value))
    if SKILL.is_file():
        texts.append((SKILL.name, SKILL.read_text(encoding="utf-8")))
    return tuple(texts)


def test_no_text_names_a_tool_that_is_gone() -> None:
    assert [(w, m[0]) for w, text in _texts() for m in FORMER.finditer(text)] == []


def test_every_call_in_a_text_has_arguments_and_actions_that_exist() -> None:
    calls = [(w, *m.groups()) for w, text in _texts() for m in CALL.finditer(text)]
    assert len(calls) > 20
    wrong = []
    for where, tool, inside in calls:
        if tool == "memory_links":  # the table, in SQL
            continue
        known = TOOLS.get(tool, set())
        names = set(re.findall(r"(?:^|[,\s])([a-z_]+)=(?!=)", inside))
        actions = set(re.findall(r"action=[\"'](\w+)", inside))
        if not known or names - known or actions - set(ACTIONS.get(tool, ())):
            wrong.append((where, tool, inside))
    assert wrong == []
