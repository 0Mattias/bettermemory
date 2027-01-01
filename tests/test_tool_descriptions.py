"""The bodies of `episode` and `memory_admin`, two dispatch tools no client
is served since 9.0.0 (`tests/_unserved.py`). These tests pin
the dispatch (the action reaches its body, a missing argument is named)
and that each action returns the keys its former tool returned.
"""

from __future__ import annotations

import ast
import importlib
from pathlib import Path
from typing import Any

import pytest

import bettermemory
from bettermemory.config import Config, StorageConfig

from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store

from ._mcp import call_tool as _mcp_call


@pytest.fixture
def served(memory_dir: Path) -> tuple[Any, SessionState, Store]:
    cfg = Config(storage=StorageConfig(directory=str(memory_dir)))
    state = SessionState()
    store = Store(memory_dir)
    return build_server(config=cfg, store=store, state=state), state, store


async def _call(server: Any, name: str, **kwargs: Any) -> Any:
    return await _mcp_call(server, name, kwargs)


# ---------------------------------------------------------------------------
# descriptions
# ---------------------------------------------------------------------------


def _desc_bindings(tree: ast.Module) -> tuple[list[str], list[str]]:
    """The `DESC_*` names a module binds at its top level, and those it
    binds anywhere else (in a function, a class or a block), by an
    assignment of any shape, unpacking included."""
    top: list[str] = []
    nested: list[str] = []
    module_level = {id(node) for node in tree.body}
    for node in ast.walk(tree):
        if isinstance(node, ast.Assign):
            targets = node.targets
        elif isinstance(node, ast.AnnAssign):
            targets = [node.target]
        else:
            continue
        names = [
            leaf.id
            for target in targets
            for leaf in ast.walk(target)
            if isinstance(leaf, ast.Name) and leaf.id.startswith("DESC_")
        ]
        (top if id(node) in module_level else nested).extend(names)
    return top, nested


async def test_every_description_constant_in_the_package_is_served(
    served: tuple[Any, SessionState, Store],
) -> None:
    """Every `DESC_*` binding anywhere in the package is a module-level
    constant and the description of a tool the server lists (ENG-192).
    The unserved ones (`DESC_MEMORY_ADMIN`, `DESC_EPISODE`,
    `DESC_MEMORY_VERIFY`, `DESC_MEMORY_RECORD_USE`, `DESC_MEMORY_RENAME_SCOPE`,
    `DESC_MEMORY_CONFLICTS`, `DESC_MEMORY_RESTORE`,
    `DESC_MEMORY_LIST_TOMBSTONES`, `DESC_MEMORY_SCOPE_DISABLE`,
    `DESC_MEMORY_SCOPE_ENABLE`, `DESC_EPISODE_HANDOFF` and
    `DESC_EPISODE_WRITE`) were deleted as `DESC_MEMORY_ACKNOWLEDGE_MISS`
    was; one written again in any module, a helper's included, is caught
    here, not only beside an action body, and so is one bound inside a
    function or a block, where no module attribute holds it."""
    server, _, _ = served
    descriptions = {tool.description for tool in await server.list_tools()}
    source = Path(bettermemory.__file__).resolve().parent
    unserved: list[str] = []
    not_top_level: list[str] = []
    bound = 0
    for path in sorted(source.rglob("*.py")):
        names, nested = _desc_bindings(ast.parse(path.read_text(encoding="utf-8")))
        dotted = ".".join(path.relative_to(source.parent).with_suffix("").parts)
        not_top_level += [f"{dotted}:{name}" for name in nested]
        if not names:
            continue
        module = importlib.import_module(dotted)
        for name in names:
            bound += 1
            if getattr(module, name) not in descriptions:
                unserved.append(f"{dotted}.{name}")
    assert not_top_level == []
    assert unserved == []
    # The five served tools' constants and `_handlers`' five re-exports.
    assert bound == 10
