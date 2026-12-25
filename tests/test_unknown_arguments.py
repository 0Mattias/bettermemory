"""An argument a call has no use for is named in the reply, not dropped in
silence, and refused where the call would change something
(`handlers/_arguments.py`)."""

from __future__ import annotations

import inspect
import json
from pathlib import Path
from typing import Any, get_args

import pytest

from bettermemory.config import Config, StorageConfig
from bettermemory.handlers._arguments import REFUSE_UNKNOWN
from bettermemory.handlers.admin import ADMIN_ARGUMENTS, AdminAction
from bettermemory.handlers.episode import EPISODE_ARGUMENTS, EpisodeAction

from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store

from ._mcp import call_tool
from ._unserved import Unserved


@pytest.fixture
def server(memory_dir: Path) -> tuple[Any, Store]:
    config = Config(storage=StorageConfig(directory=str(memory_dir)))
    store = Store(memory_dir)
    return build_server(config=config, store=store, state=SessionState()), store


async def _refused(server: Any, tool: str, **arguments: Any) -> str:
    with pytest.raises(Exception) as caught:
        await call_tool(server, tool, arguments)
    return str(caught.value)


async def test_a_verdict_with_no_pair_is_refused(server: tuple[Any, Store]) -> None:
    served, _ = server
    for ruling in ({"verdict": "compatible"}, {"note": "same fact"}):
        text = await _refused(served, "memory_admin", action="conflicts", **ruling)
        assert "needs `id`" in text


async def test_a_tool_that_changes_something_refuses_a_name_it_does_not_have(
    server: tuple[Any, Store],
) -> None:
    """Without what the caller meant, the call would do another thing."""
    served, store = server
    text = await _refused(
        served, "memory_write", content="A fact.", scopes=["tools"], tags=["a"]
    )
    assert "memory_write has no `tags`" in text and "`scopes`" in text
    assert list(store.load_all()) == []

    held = store.write(content="A fact.", scopes=["tools"])
    calls: dict[str, dict[str, Any]] = {
        "memory_update": {"id": held.id, "scopes": ["other"]},
        "memory_remove": {"id": held.id},
    }
    assert set(calls) | {"memory_write"} == REFUSE_UNKNOWN
    for tool, arguments in calls.items():
        text = await _refused(served, tool, **arguments, client_tag="c1")
        assert "has no `client_tag`" in text and "Nothing was done." in text
    assert store.load_one(held.id) == held


async def test_the_other_tools_do_the_call_and_say_what_they_left_out(
    server: tuple[Any, Store],
) -> None:
    """A client that puts an argument of its own on every call can still
    read."""
    served, store = server
    held = store.write(content="The gateway listens on port 8080.", scopes=["tools"])
    calls: dict[str, dict[str, Any]] = {
        "memory_search": {"query": "gateway port"},
        "memory_show": {"id": held.id},
    }
    names = {tool.name for tool in await served.list_tools()}
    assert set(calls) | REFUSE_UNKNOWN == names
    for tool, arguments in calls.items():
        plain = await served.call_tool(tool, dict(arguments))
        assert "has no" not in str(plain.content)
        tagged = await served.call_tool(tool, {**arguments, "client_tag": "c1"})
        assert not tagged.is_error
        *reply, note = tagged.content
        assert len(reply) == len(plain.content)
        # What a program reads keeps its shape.
        structured = tagged.structured_content or {}
        assert structured.keys() == (plain.structured_content or {}).keys()
        assert "client_tag" not in str(structured)
        said = json.loads(note.text)["note"]
        assert "has no `client_tag`; it takes " in said
        assert "Nothing was done" not in said


async def test_a_misnamed_argument_that_is_missed_is_named_in_the_error(
    server: tuple[Any, Store],
) -> None:
    served, _ = server
    text = await _refused(served, "memory_show", memory_id="x")
    assert "Field required" in text
    assert "memory_show has no `memory_id` (did you mean `id`?)" in text


async def test_an_answer_sent_beside_the_review_is_shown_its_place(
    server: tuple[Any, Store],
) -> None:
    """The refusals write `review.said`, and the scores go in `review` too.
    An agent that sends one as an argument was read the list of fourteen."""
    served, store = server
    call = {"content": "Always squash.", "scopes": ["tools"]}
    for given in ({"standing": 1}, {"review.standing": 1}):
        text = await _refused(served, "memory_write", **call, **given)
        assert 'takes this inside `review`: review={"standing": ...}' in text
    text = await _refused(served, "memory_write", **call, said="squash", unsafe=0.1)
    assert '"said": ...' in text and '"unsafe": ...' in text
    held = store.write(content="A fact.", scopes=["tools"])
    text = await _refused(served, "memory_update", id=held.id, **{"review.said": "no"})
    assert "did you mean `said`?" in text


async def test_a_call_that_failed_is_not_said_to_have_been_read(
    server: tuple[Any, Store],
) -> None:
    served, _ = server
    text = await _refused(served, "memory_search", q="heron")
    assert "did you mean `query`?" in text and "Nothing was done." in text
    assert "was read without it" not in text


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
    parameters = inspect.signature(getattr(Unserved, tool)).parameters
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
    out = await served.call_tool("memory_search", {"query": "x", token: "y"})
    assert "memory_search has no" in str(out.content) and token not in str(out.content)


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
    served = set(inspect.signature(getattr(Unserved, tool)).parameters)
    listed = {name for takes in table.values() for name in takes}
    assert listed == served - {"self", "action", "ctx"}
