"""A memory says who its claim is from, where it is written and where it
is read.

`memory_write` took `source` with the default `explicit-statement`, so a
write that named no source was stored as the user's own words, and a
search hit and a recall pointer carried no source at all. What is pinned
here:

* a write that names no source is stored `inferred`; a write that names
  one is stored as named;
* a search hit names its record's `source` when it is not
  `explicit-statement`, and carries no key when it is (the rule
  memory_show already follows);
* a recall pointer's line names it the same way;
* a record stored before the change keeps the label it was stored with.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from bettermemory.config import Config, StorageConfig
from bettermemory.handlers.search import _attach_sources
from bettermemory.models import Source
from bettermemory.recall import RecallPointer, _recall_line, render_recall_block
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store

from ._mcp import call_tool as _mcp_call


@pytest.fixture
def memory_dir(tmp_path: Path) -> Path:
    return tmp_path / "memories"


@pytest.fixture
def store(memory_dir: Path) -> Store:
    return Store(memory_dir)


@pytest.fixture
def server(memory_dir: Path, store: Store) -> Any:
    cfg = Config(storage=StorageConfig(directory=str(memory_dir)))
    return build_server(config=cfg, store=store, state=SessionState())


async def _call(server: Any, name: str, **kwargs: Any) -> Any:
    res = await _mcp_call(server, name, kwargs)
    return res.get("result", res) if isinstance(res, dict) and "result" in res else res


BODY = "The staging database listens on port 6543 behind the pgbouncer pool."


# ---------------------------------------------------------------------------
# The write
# ---------------------------------------------------------------------------


async def test_a_write_that_names_no_source_is_stored_inferred(
    server: Any, store: Store
) -> None:
    written = await _call(server, "memory_write", content=BODY, scopes=["infra"])
    assert written["status"] == "committed", written
    assert store.load_one(written["id"]).source is Source.INFERRED


@pytest.mark.parametrize(
    "source", ["explicit-statement", "user-correction", "inferred"]
)
async def test_a_write_that_names_its_source_is_stored_as_named(
    server: Any, store: Store, source: str
) -> None:
    written = await _call(
        server, "memory_write", content=BODY, scopes=["infra"], source=source
    )
    assert written["status"] == "committed", written
    assert store.load_one(written["id"]).source.value == source


async def test_the_served_schema_names_the_default(server: Any) -> None:
    tools = {tool.name: tool for tool in await server.list_tools()}
    schema = tools["memory_write"].input_schema
    assert schema["properties"]["source"]["default"] == "inferred"


def test_the_store_level_default_is_unchanged(store: Store) -> None:
    """`Store.write` is the import and migration path too, where a record
    with no source on file was stored by an 8.x write that defaulted to
    `explicit-statement`. Only the tool's default moves."""
    memory = store.write(content=BODY, scopes=["infra"])
    assert memory.source is Source.EXPLICIT


# ---------------------------------------------------------------------------
# The search hit
# ---------------------------------------------------------------------------


async def test_a_hit_names_an_inferred_source(server: Any) -> None:
    written = await _call(server, "memory_write", content=BODY, scopes=["infra"])
    hits = await _call(server, "memory_search", query="staging database port")
    hit = next(h for h in hits if h["id"] == written["id"])
    assert hit["source"] == "inferred"


async def test_a_hit_names_a_user_correction(server: Any) -> None:
    written = await _call(
        server,
        "memory_write",
        content=BODY,
        scopes=["infra"],
        source="user-correction",
    )
    hits = await _call(server, "memory_search", query="staging database port")
    hit = next(h for h in hits if h["id"] == written["id"])
    assert hit["source"] == "user-correction"


async def test_a_hit_on_the_users_own_statement_carries_no_source(
    server: Any,
) -> None:
    written = await _call(
        server,
        "memory_write",
        content=BODY,
        scopes=["infra"],
        source="explicit-statement",
    )
    hits = await _call(server, "memory_search", query="staging database port")
    hit = next(h for h in hits if h["id"] == written["id"])
    assert "source" not in hit


async def test_show_and_hit_agree(server: Any) -> None:
    """memory_show leaves `source` out at `explicit-statement` and names it
    otherwise (`_response._SHOW_DEFAULTS`); a hit follows the same rule."""
    inferred = await _call(server, "memory_write", content=BODY, scopes=["infra"])
    shown = await _call(server, "memory_show", id=inferred["id"])
    assert shown["source"] == "inferred"


def test_attach_sources_leaves_an_unknown_row_alone(store: Store) -> None:
    """A row whose record is not in the side list gets no key; a row with
    no id raises as every other pass over the rows does."""
    memory = store.write(content=BODY, scopes=["infra"], source=Source.INFERRED)
    rows: list[dict[str, Any]] = [{"id": memory.id}, {"id": "01UNKNOWN"}]
    _attach_sources(rows, [memory])
    assert rows == [{"id": memory.id, "source": "inferred"}, {"id": "01UNKNOWN"}]
    with pytest.raises(KeyError):
        _attach_sources([{}], [memory])


# ---------------------------------------------------------------------------
# The recall pointer
# ---------------------------------------------------------------------------


def test_a_recall_line_names_the_source() -> None:
    pointer = RecallPointer(
        id="01ABC", summary="Staging listens on 6543.", snippet="", source="inferred"
    )
    assert _recall_line(pointer, None) == (
        "01ABC Staging listens on 6543. [source: inferred]"
    )


def test_a_recall_line_without_a_source_is_unchanged() -> None:
    pointer = RecallPointer(id="01ABC", summary="Staging listens on 6543.", snippet="")
    assert _recall_line(pointer, None) == "01ABC Staging listens on 6543."


def test_the_source_follows_the_other_marks() -> None:
    pointer = RecallPointer(
        id="01ABC",
        summary="Staging listens on 6543.",
        snippet="port 6543",
        provenance="imported",
        disputed="[disputed: 01XYZ]",
        source="inferred",
    )
    assert _recall_line(pointer, "port 6543") == (
        "01ABC Staging listens on 6543. [provenance: imported] "
        "[disputed: 01XYZ] [source: inferred] | port 6543"
    )


def test_the_block_keeps_the_source_under_its_cap() -> None:
    pointer = RecallPointer(
        id="01ABC", summary="Staging listens on 6543.", snippet="", source="inferred"
    )
    block, shown = render_recall_block([pointer])
    assert shown == ["01ABC"]
    assert "[source: inferred]" in block
