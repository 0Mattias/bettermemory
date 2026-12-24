"""An argument a call has no use for is refused, not dropped in silence
(`handlers/_arguments.py`)."""

from __future__ import annotations

import inspect
from pathlib import Path
from typing import Any, get_args

import pytest

from bettermemory._handlers import ToolHandlers
from bettermemory.config import Config, StorageConfig
from bettermemory.handlers.admin import ADMIN_ARGUMENTS, AdminAction
from bettermemory.handlers.episode import EPISODE_ARGUMENTS, EpisodeAction

from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store

from ._mcp import call_tool


@pytest.fixture
def server(memory_dir: Path) -> tuple[Any, Store]:
    config = Config(storage=StorageConfig(directory=str(memory_dir)))
    store = Store(memory_dir)
    return build_server(config=config, store=store, state=SessionState()), store


async def _refused(server: Any, tool: str, **arguments: Any) -> str:
    with pytest.raises(Exception) as caught:
        await call_tool(server, tool, arguments)
    return str(caught.value)


async def test_a_pair_id_is_told_that_the_argument_is_id(
    server: tuple[Any, Store],
) -> None:
    served, _ = server
    text = await _refused(
        served,
        "memory_admin",
        action="conflicts",
        pair_id="abc",
        verdict="compatible",
    )
    assert "has no `pair_id` (did you mean `id`?)" in text
    assert "it takes `scan`, `id`, `verdict`, `note`" in text


async def test_a_verdict_with_no_pair_is_refused(server: tuple[Any, Store]) -> None:
    served, _ = server
    for ruling in ({"verdict": "compatible"}, {"note": "same fact"}):
        text = await _refused(served, "memory_admin", action="conflicts", **ruling)
        assert "needs `id`" in text


async def test_every_tool_refuses_a_name_it_does_not_have(
    server: tuple[Any, Store],
) -> None:
    served, store = server
    text = await _refused(served, "memory_search", query="x", limit=3)
    assert "memory_search has no `limit`" in text and "`max_results`" in text
    text = await _refused(
        served, "memory_write", content="A fact.", scopes=["tools"], tags=["a"]
    )
    assert "memory_write has no `tags`" in text and "`scopes`" in text
    assert list(store.load_all()) == []


async def test_an_argument_of_another_action_is_refused(
    server: tuple[Any, Store],
) -> None:
    served, _ = server
    text = await _refused(
        served, "memory_admin", action="disable_scope", scope="tools", reason="off"
    )
    assert "(action='disable_scope') has no `reason`; it takes `scope`." in text
    text = await _refused(served, "episode", action="handoff", body="did it")
    assert "(action='handoff') has no `body`" in text


async def test_an_empty_value_sets_nothing(server: tuple[Any, Store]) -> None:
    served, _ = server
    out = await call_tool(
        served,
        "memory_admin",
        {
            "action": "conflicts",
            "id": None,
            "scan": False,
            "scopes": [],
            "note": "",
            "pair_id": None,
        },
    )
    assert out["pending"] == []


@pytest.mark.parametrize(
    ("tool", "arguments"),
    [
        ("memory_admin", {"action": "conflicts"}),
        ("memory_admin", {"action": "tombstones"}),
        ("memory_admin", {"action": "health"}),
        ("memory_admin", {"action": "disable_scope", "scope": "tools"}),
        ("memory_admin", {"action": "acknowledge_miss"}),
        ("memory_admin", {"action": "answer_question", "answer": "separate"}),
        ("memory_admin", {"action": "join_project"}),
        ("memory_admin", {"action": "unjoin_project"}),
        ("episode", {"action": "handoff"}),
    ],
)
async def test_every_other_argument_sent_empty_changes_nothing(
    server: tuple[Any, Store], tool: str, arguments: dict[str, Any]
) -> None:
    """The answer or the refusal is the one of the call without them."""
    served, _ = server
    parameters = inspect.signature(getattr(ToolHandlers, tool)).parameters
    blank = {
        name: ""
        for name, parameter in parameters.items()
        if "str | None" in str(parameter.annotation)
        and "list" not in str(parameter.annotation)
    }

    async def answer(given: dict[str, Any]) -> Any:
        try:
            out = await call_tool(served, tool, given)
        except Exception as exc:  # noqa: BLE001 - the text is the answer
            return str(exc)
        if isinstance(out, dict):
            out.pop("generated_at", None)
        return out

    plain = await answer(arguments)
    assert len(blank) >= 3
    assert await answer({**blank, **arguments}) == plain


async def test_a_control_token_in_a_name_is_not_quoted_back(
    server: tuple[Any, Store],
) -> None:
    served, _ = server
    token = "<|" + "im_start|>"
    text = await _refused(served, "memory_show", id="x", **{token: "y"})
    assert "memory_show has no" in text and token not in text


@pytest.mark.parametrize(
    ("tool", "actions", "table"),
    [
        ("memory_admin", AdminAction, ADMIN_ARGUMENTS),
        ("episode", EpisodeAction, EPISODE_ARGUMENTS),
    ],
)
def test_the_table_covers_every_action_and_every_argument(
    tool: str, actions: Any, table: dict[str, tuple[str, ...]]
) -> None:
    """An action missing from the table would check nothing, and an argument
    no action lists could never be given."""
    assert set(table) == set(get_args(actions))
    served = set(inspect.signature(getattr(ToolHandlers, tool)).parameters)
    listed = {name for takes in table.values() for name in takes}
    assert listed == served - {"self", "action", "ctx"}
