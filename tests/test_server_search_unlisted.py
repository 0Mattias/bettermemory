"""A search whose `max_results` left matches out says so on its last hit.

Asked to delete everything about an old job, an agent removed the five
hits a default search listed, of eleven that matched, and reported it done:
nothing in the reply said there were more.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from bettermemory.cli._common import run_migration_at_open
from bettermemory.config import Config, StorageConfig
from bettermemory.handlers.search import POOL_SIZE
from bettermemory.search import search
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store

from ._mcp import call_tool

KEY = "more_matches_not_listed"
_FACTS = (
    "tracked tickets in jira",
    "ran label printers from a zebra server",
    "started shifts at six",
    "served good soup in the canteen",
    "needed a hardware token for the vpn",
    "counted stock over three nights",
    "rented a warehouse in the harbour",
)


@pytest.fixture
def server(tmp_path: Path) -> Any:
    cfg = Config(storage=StorageConfig(directory=str(tmp_path / "store")))
    store = Store(cfg.resolved_directory())
    return build_server(config=cfg, store=store, state=SessionState())


async def _call(server: Any, name: str, **args: Any) -> Any:
    return await call_tool(server, name, args)


async def _seed(server: Any, body: str) -> None:
    await _call(server, "memory_write", content=body, scopes=["tools"])


async def _search(server: Any, query: str, **kw: Any) -> list[dict[str, Any]]:
    reply = await _call(server, "memory_search", query=query, **kw)
    found: list[dict[str, Any]] = reply["result"]
    return found


async def test_the_last_hit_counts_the_matches_the_width_left_out(server: Any) -> None:
    for fact in _FACTS:
        await _seed(server, f"Northwick {fact}.")
    await _seed(server, "The espresso machine wants descaling monthly.")

    default = await _search(server, "Northwick")
    assert len(default) == 5
    assert [hit.get(KEY) for hit in default] == [None] * 4 + [2]
    [only] = await _search(server, "Northwick", max_results=1)
    assert only[KEY] == 6

    # Nothing left out, nothing said: the count is no standing field.
    for whole in (
        await _search(server, "Northwick", max_results=7),
        await _search(server, "Northwick", max_results=50),
        await _search(server, "espresso"),
    ):
        assert whole and all(KEY not in hit for hit in whole)
    assert await _search(server, "submarine") == []

    # Told, an agent reaches the end of the topic.
    removed = 0
    while hits := await _search(server, "Northwick"):
        for hit in hits:
            await _call(server, "memory_remove", id=hit["id"], reason="asked")
            removed += 1
    assert removed == len(_FACTS)


async def test_the_count_goes_on_past_the_records_a_search_ranks(
    tmp_path: Path,
) -> None:
    """A search ranks `POOL_SIZE` records at most; asked to forget everything
    of a topic, an agent has to know of those beyond them too."""
    cfg = Config(storage=StorageConfig(directory=str(tmp_path / "store")))
    store = Store(cfg.resolved_directory())
    beyond = POOL_SIZE + 30
    with store.batch():
        for n in range(beyond):
            store.write(content=f"Northwick shelf {n} holds paper.", scopes=["tools"])
        for n in range(10):
            store.write(content=f"Northwick aisle {n} is shut.", scopes=["other"])
            store.write(content=f"The espresso machine cost {n}.", scopes=["tools"])
    run_migration_at_open(store, cfg)
    server = build_server(config=cfg, store=store, state=SessionState())

    async def left_out(**kw: Any) -> tuple[int, int]:
        hits = await _search(server, "Northwick", auto_scope=False, **kw)
        return len(hits), hits[-1][KEY]

    assert await left_out() == (5, beyond + 10 - 5)
    assert await left_out(max_results=50) == (50, beyond + 10 - 50)
    # Only what the call's own filter admits.
    assert await left_out(scopes=["tools"]) == (5, beyond - 5)
    assert await left_out(exclude_scopes=["tools"]) == (5, 10 - 5)


def test_a_browse_counts_what_it_left_out(tmp_path: Path) -> None:
    with Store(tmp_path / "store") as store:
        memories = [store.write(content=f, scopes=["tools"]) for f in _FACTS]
        for width, left in ((3, 4), (7, 0), (50, 0)):
            unlisted: list[int] = []
            hits = search(
                memories,
                "",
                max_results=width,
                allow_empty_query=True,
                unlisted_out=unlisted,
            )
            assert (len(hits), unlisted) == (len(_FACTS) - left, [left])
