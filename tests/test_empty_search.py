"""A search that lists nothing says why, and what it names finds something."""

from __future__ import annotations

import json
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest

from bettermemory.handlers import empty_search
from bettermemory.server import build_server
from bettermemory.session import SessionState

from .test_membership_security import Lab, neutral_git


@pytest.fixture
def lab(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[Lab]:
    neutral_git(tmp_path, monkeypatch)
    yield Lab(tmp_path)


def _at(lab: Lab, monkeypatch: pytest.MonkeyPatch, place: str) -> Any:
    monkeypatch.chdir(lab.places[place])
    return build_server(config=lab.config, store=lab.store, state=SessionState())


async def _said(server: Any, **args: Any) -> str:
    """The note of a search that listed nothing."""
    result = await server.call_tool("memory_search", args)
    assert result.structured_content == {"result": []}
    (note,) = (json.loads(part.text)["note"] for part in result.content)
    return str(note)


async def _finds(server: Any, **args: Any) -> bool:
    result = await server.call_tool("memory_search", args)
    return bool(result.structured_content["result"])


async def test_a_word_nobody_stored(lab: Lab, monkeypatch: pytest.MonkeyPatch) -> None:
    server = _at(lab, monkeypatch, "root")
    assert await _said(server, query="zeppelin") == empty_search.NOWHERE
    said = await _said(server, query="zeppelin", scopes=["tools"], auto_scope=False)
    assert said == empty_search.NOWHERE


@pytest.mark.parametrize("query", ["", "   ", "?!"])
async def test_no_word_to_search_for(
    lab: Lab, monkeypatch: pytest.MonkeyPatch, query: str
) -> None:
    server = _at(lab, monkeypatch, "root")
    assert await _said(server, query=query) == empty_search.NO_WORD


async def test_a_match_of_another_project(
    lab: Lab, monkeypatch: pytest.MonkeyPatch
) -> None:
    lab.write("other", "The heron gateway retries three times.")
    server = _at(lab, monkeypatch, "root")
    assert "auto_scope=False" in await _said(server, query="heron")
    assert await _finds(server, query="heron", auto_scope=False)
    both = await _said(server, query="heron", scopes=["infra"])
    assert "auto_scope=False" in both and "`scopes`" in both


async def test_a_match_behind_a_boundary_is_not_hinted_at(
    lab: Lab, monkeypatch: pytest.MonkeyPatch
) -> None:
    lab.write("client", "The heron gateway retries three times.")
    server = _at(lab, monkeypatch, "root")
    assert await _said(server, query="heron") == empty_search.NOWHERE


async def test_a_filter_that_left_the_match_out(
    lab: Lab, monkeypatch: pytest.MonkeyPatch
) -> None:
    lab.write("root", "The heron gateway retries three times.")
    server = _at(lab, monkeypatch, "root")
    for args, named in (
        ({"scopes": ["infra"]}, "`scopes`"),
        ({"exclude_scopes": ["tools"]}, "`exclude_scopes`"),
        ({"client": "nobody", "model": "none"}, "`client` or `model`"),
    ):
        assert named in await _said(server, query="heron", **args)
    assert await _finds(server, query="heron")


async def test_changes_since_another_session(
    lab: Lab, monkeypatch: pytest.MonkeyPatch
) -> None:
    server = _at(lab, monkeypatch, "root")
    said = await _said(server, query="heron", since_prior_session=True)
    assert said in (empty_search.FIRST_SESSION, empty_search.NO_CHANGE)


async def test_a_search_that_lists_something_carries_no_note(
    lab: Lab, monkeypatch: pytest.MonkeyPatch
) -> None:
    server = _at(lab, monkeypatch, "root")
    result = await server.call_tool("memory_search", {"query": "lanternfish"})
    assert result.structured_content["result"]
    assert not any('"note"' in part.text for part in result.content)
