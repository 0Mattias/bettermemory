"""Every argument the package's text gives a tool is one the tool takes: a
hint that names another sends an agent to a call the server refuses. That no
text names a tool the server doesn't serve is `test_five_tools.py`'s."""

from __future__ import annotations

import ast
import inspect
import re
from functools import cache
from pathlib import Path

import bettermemory
from bettermemory._handlers import ToolHandlers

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
    )
}
CALL = re.compile(r"\b(memory_\w+)\(((?:[^()]|\([^()]*\))*)\)")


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


def test_every_call_in_a_text_has_arguments_that_exist() -> None:
    calls = [(w, *m.groups()) for w, text in _texts() for m in CALL.finditer(text)]
    assert len(calls) > 20
    wrong = []
    for where, tool, inside in calls:
        if tool not in TOOLS:  # a table in SQL, or a body nothing serves
            continue
        names = set(re.findall(r"(?:^|[,\s])([a-z_]+)=(?!=)", inside))
        if names - TOOLS[tool]:
            wrong.append((where, tool, inside))
    assert wrong == []
