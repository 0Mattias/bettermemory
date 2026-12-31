"""What a tool's reply leaves out because the caller knows it or nothing
asks for it, and what it may never leave out.

A committed `memory_write` or `memory_update` names the memory and what the
store added, and repeats nothing the call sent. A field comes back only
where the stored value is another one.

A search hit carries a short text whole, and an answer of any tool so much of
the stored texts and no more, with the call that reads on."""

from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory.answer_size import ANSWER_TEXT_BYTES, WHOLE_TEXTS_CHARS
from bettermemory.models import generate_ulid

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau

SCORES = {"unsafe": 0, "secret": 0, "standing": 0.1}
FACT = "The build cache lives under the target directory."


@pytest.fixture(autouse=True)
def _setup(
    workspace: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Iterator[None]:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("checkout"))
    set_tau(monkeypatch)
    yield


@pytest.fixture
def h(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Harness:
    return Harness(tmp_path / "store", monkeypatch)


async def _write(h: Harness, content: str, **args: Any) -> dict[str, Any]:
    args = {"scopes": ["tools"], "review": SCORES, **args}
    return await call_tool(h.server, "memory_write", {"content": content, **args})


async def _update(h: Harness, **args: Any) -> dict[str, Any]:
    return await call_tool(h.server, "memory_update", args)


# ---------------------------------------------------------------------------
# A committed write or update
# ---------------------------------------------------------------------------


async def test_a_committed_write_names_the_memory_and_nothing_sent(h: Harness) -> None:
    res = await _write(h, FACT, confidence="high", source="explicit-statement")
    assert res == {"status": "committed", "id": res["id"]}
    assert h.store.load_one(res["id"]).confidence.value == "high"


async def test_a_committed_update_names_the_memory_and_nothing_sent(
    h: Harness,
) -> None:
    record = (await _write(h, FACT))["id"]
    done = {"status": "committed", "id": record}
    edit = await _update(h, id=record, content=FACT + " It is big.", standing=0.1)
    assert edit == done
    assert await _update(h, id=record, scopes=["ci"], confidence="low") == done
    assert await _update(h, id=record, standing=0.2) == done
    stored = h.store.load_one(record)
    assert (stored.scopes, stored.confidence.value) == (["ci"], "low")


async def test_a_reply_keeps_what_the_store_added(h: Harness) -> None:
    old = (await _write(h, FACT))["id"]
    res = await _write(
        h, "The build cache moved to the out directory.", supersedes=[old]
    )
    assert res["status"] == "committed"
    assert res["supersedes"] == [{"id": old, "evidence": "declared"}]
    assert not {"scopes", "actor", "updated", "source"} & set(res)
    back = await _update(h, id=old, standing=0.1)
    assert back["superseded_by"] == [res["id"]] and back["hint"]


async def test_a_write_into_a_taken_slot_says_the_memory_is_older(h: Harness) -> None:
    """The write replaced what the slot held, so the id is a memory's that
    was there: `created` is the one stamp the caller cannot know."""
    scopes = ["tools", "key:release"]
    first = await _write(h, "The release is run 17.", scopes=scopes)
    again = await _write(h, "The release is run 18.", scopes=scopes)
    assert "created" not in first
    assert again["id"] == first["id"]
    created = h.store.load_one(first["id"]).created
    assert again["created"].startswith(created.strftime("%Y-%m-%dT%H:%M:%S"))


def test_a_stored_value_other_than_the_one_sent_is_named(h: Harness) -> None:
    from bettermemory._response import ResponseBuilder

    memory = h.store.load_one(h.seed(FACT))
    held = {
        "scopes": memory.scopes,
        "confidence": memory.confidence.value,
        "source": memory.source.value,
        "category": "fact",
    }
    build = ResponseBuilder(stale_after_days=30).committed
    assert "scopes" not in build(memory, sent=held)
    assert build(memory, sent={**held, "scopes": ["Other"]})["scopes"] == memory.scopes
    # A capture's `source` argument is its batch's tag.
    del held["source"]
    assert build(memory, sent=held)["source"] == memory.source.value
    # A restore sends nothing but the id, so its reply names it all.
    assert {"scopes", "source", "created", "updated"} <= set(build(memory))


async def test_an_edit_says_that_it_cleared_a_verification(h: Harness) -> None:
    record = (await _write(h, FACT))["id"]
    done = {"status": "committed", "id": record}
    await _update(h, id=record, verified=True)
    assert h.store.load_one(record).last_verified_at is not None
    assert await _update(h, id=record, scopes=["ci"]) == done
    edit = await _update(h, id=record, content=FACT + " It is big.", standing=0.1)
    assert "The old text's check went with it" in edit.pop("hint")
    assert edit == done
    assert await _update(h, id=record, content=FACT, standing=0.1) == done


# ---------------------------------------------------------------------------
# A search hit
# ---------------------------------------------------------------------------


async def _search(h: Harness, query: str, **args: Any) -> list[dict[str, Any]]:
    found = await call_tool(h.server, "memory_search", {"query": query, **args})
    return list(found["result"])


def _long(word: str, size: int) -> str:
    text = f"The {word} importer reads one file. " * (size // 20)
    return text[:size].rsplit(" ", 1)[0].rstrip(".") + "."


async def test_a_short_memory_comes_whole_and_a_cut_one_says_so(h: Harness) -> None:
    whole, cut = _long("heron", 500), _long("heron", 900)
    ids = {h.seed(whole): whole, h.seed(cut): cut}
    for hit in await _search(h, "heron importer"):
        text = ids[hit["id"]]
        assert (hit["snippet"] == text) is (text == whole)
        assert hit.get("cut", False) is (text == cut)


async def test_a_wide_search_carries_so_many_whole_texts_and_no_more(
    h: Harness,
) -> None:
    for i in range(30):
        h.seed(f"Number {i}. " + _long("heron", 560))
    hits = await _search(h, "heron importer", max_results=50)
    assert len(hits) == 30
    whole = [hit for hit in hits if "cut" not in hit]
    assert hits[: len(whole)] == whole, "in rank order"
    assert 0 < sum(len(hit["snippet"]) for hit in whole) <= WHOLE_TEXTS_CHARS
    assert all(len(hit["snippet"]) <= 210 for hit in hits[len(whole) :])


# ---------------------------------------------------------------------------
# The limit of one answer
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("letter", ["a", "é", "日"])
async def test_a_long_memory_is_read_part_by_part(h: Harness, letter: str) -> None:
    body = " ".join(f"{i}{letter * 12}" for i in range(9_000))
    record = h.seed(body)
    body = h.store.load_one(record).body
    parts, call = [], {"id": record}
    while call:
        shown = await call_tool(h.server, "memory_show", call)
        assert len(shown["body"].encode()) <= ANSWER_TEXT_BYTES
        parts.append(shown["body"])
        part = shown["part"]
        assert part["of"] == len(body) and part["to"] - part["from"] == len(parts[-1])
        named = part.get("read_on", "")
        call = {"id": record, "start": part["to"]} if named else {}
        assert named in ("", f'memory_show(id="{record}", start={part["to"]})')
    assert "".join(parts) == body and len(parts) > 2
    for start in (len(body), -1):
        with pytest.raises(ToolError, match=f"the text has {len(body)} characters"):
            await call_tool(h.server, "memory_show", {"id": record, "start": start})


async def test_an_expanded_hit_is_cut_as_a_show_is(h: Harness) -> None:
    record = h.seed("The heron importer. " + "word " * 20_000)
    h.seed("Something else about the importer.")
    (top, *_) = await _search(h, "heron importer", expand_top=True)
    assert top["id"] == record and len(top["body"]) <= ANSWER_TEXT_BYTES
    assert top["part"]["read_on"].startswith("memory_show(")


async def test_an_edit_made_from_a_part_is_not_taken_for_the_whole(
    h: Harness,
) -> None:
    body = "The importer reads one file. " * 2_500
    record = h.seed(body)
    shown = await call_tool(h.server, "memory_show", {"id": record})
    assert "part" in shown
    first = shown["body"].rpartition(".")[0] + "."
    # The last part ends where the text does, and holds none of its start.
    call = {"id": record, "start": shown["part"]["to"]}
    last = (await call_tool(h.server, "memory_show", call))["body"]
    for text in (last, first):
        edit = {"id": record, "content": text, "standing": 0}
        held = await _update(h, **edit)
        assert held["status"] == "truncation_warning"
        assert "part of it" in held["hint"]
        assert h.store.load_one(record).body.strip() == body.strip()
    done = await _update(h, **edit, acknowledge_truncation=True)
    assert done["status"] == "committed"


async def test_several_memories_are_opened_in_one_call(h: Harness) -> None:
    ids = [h.seed(f"Fact number {i}.") for i in range(3)]
    found = await call_tool(h.server, "memory_show", {"id": [*ids, ids[0]]})
    assert [row["id"] for row in found["memories"]] == ids
    alone = await call_tool(h.server, "memory_show", {"id": ids[1]})
    row = found["memories"][1]
    assert {**row, "use_token": ""} == {**alone, "use_token": ""}

    gone = generate_ulid()
    found = await call_tool(h.server, "memory_show", {"id": [gone, ids[2]]})
    assert set(found["memories"][0]) == {"id", "error"}
    assert found["memories"][1]["body"].strip() == "Fact number 2."


async def test_the_texts_of_one_call_share_the_limit(h: Harness) -> None:
    ids = [h.seed(f"Text {i}. " + "word " * 5_000) for i in range(3)]
    found = (await call_tool(h.server, "memory_show", {"id": ids}))["memories"]
    assert sum(len(row["body"]) for row in found) <= ANSWER_TEXT_BYTES
    assert "part" not in found[0] and found[2]["body"] == ""
    assert found[2]["part"]["read_on"] == f'memory_show(id="{ids[2]}", start=0)'


async def test_a_call_that_lists_too_much_or_nothing_is_refused(h: Harness) -> None:
    record = h.seed(FACT)
    for call, said in (
        ({"id": []}, "names no memory"),
        ({"id": [generate_ulid() for _ in range(21)]}, "one call opens 20"),
        ({"id": [record, generate_ulid()], "start": 5}, "name that one alone"),
    ):
        with pytest.raises(ToolError, match=said):
            await call_tool(h.server, "memory_show", call)
