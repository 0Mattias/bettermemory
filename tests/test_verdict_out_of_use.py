"""A memory that is replaced, out of force or disputed never reads ``fresh``,
on a search hit and on memory_show alike (`_response_objections`)."""

from __future__ import annotations

from collections.abc import Iterator
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import _response_objections as objections
from bettermemory.conflicts import ConflictQueue, _pair_id
from bettermemory.models import LinkType, MemoryLink
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.time_utils import isoformat_utc

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_membership_security import Lab, neutral_git
from .test_recall_disputed import _file

OLD = "The staging API listens on port 9400."
NEW = "The staging API listens on port 9500."


async def _tool(server: Any, name: str, **args: Any) -> Any:
    found = await call_tool(server, name, args)
    return found["result"] if set(found) == {"result"} else found


async def _hits(server: Any, query: str, **args: Any) -> dict[str, dict[str, Any]]:
    found = await _tool(server, "memory_search", query=query, **args)
    return {row["id"]: row for row in found}


async def _both(server: Any, query: str, record_id: str) -> tuple[str, str]:
    """The verdict and the reason, which the hit and the show agree on."""
    hit = (await _hits(server, query))[record_id]
    shown = await _tool(server, "memory_show", id=record_id)
    said = (hit["staleness_verdict"], hit.get("reason", ""))
    assert said == (shown["staleness_verdict"], shown.get("reason", ""))
    return said


@pytest.fixture
def h(
    workspace: Path,
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Harness:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("checkout"))
    set_tau(monkeypatch)
    return Harness(tmp_path / "store", monkeypatch)


def _replacing(h: Harness, target: str, text: str) -> str:
    return h.store.write(
        content=text,
        scopes=["tools"],
        origin=h.store.load_one(target).origin,
        home=h.home,
        links=[{"type": "supersedes", "target_id": target}],
    ).id


async def test_both_sides_of_an_open_pair_ask(h: Harness) -> None:
    a, b = (h.store.load_one(h.seed(text)) for text in (OLD, NEW))
    pair = _file(h.store, a, b, "value")
    for one, other in ((a, b), (b, a)):
        verdict, reason = await _both(h.server, "staging API port", one.id)
        assert verdict == "spot_check_recommended"
        assert other.id in reason and pair in reason

    # What the reason names ends it.
    await _tool(
        h.server,
        "memory_update",
        id=a.id,
        content=OLD.replace("9400", "9500"),
        standing=0,
    )
    for one in (a, b):
        assert await _both(h.server, "staging API port", one.id) == ("fresh", "")


async def test_a_pair_that_was_dismissed_asks_nothing(h: Harness) -> None:
    a, b = (h.store.load_one(h.seed(text)) for text in (OLD, NEW))
    _file(h.store, a, b, "value")
    ConflictQueue(h.store).resolve(
        _pair_id(a.id, b.id),
        status="dismissed",
        note="",
        member_bodies={a.id: a.body, b.id: b.body},
    )
    assert await _both(h.server, "staging API port", a.id) == ("fresh", "")


async def test_a_dispute_with_a_disabled_scope_stays_unsaid(h: Harness) -> None:
    a = h.store.load_one(h.seed(OLD))
    b = h.store.write(content=NEW, scopes=["quiet"], home=h.home)
    _file(h.store, a, b, "value")
    h.state.disabled_scopes.add("quiet")
    assert await _both(h.server, "staging API port", a.id) == ("fresh", "")


async def test_a_replaced_memory_names_what_replaced_it(h: Harness) -> None:
    old = h.seed(OLD)
    new = _replacing(h, old, NEW)
    verdict, reason = await _both(h.server, "staging API port", old)
    assert verdict == objections.REPLACED and new in reason
    assert await _both(h.server, "staging API port", new) == ("fresh", "")


async def test_a_replacement_is_listed_ahead_of_what_it_replaced(h: Harness) -> None:
    first = h.seed("The staging API port is 9400, the staging API port.")
    other = h.seed("The staging API port of the demo stand is 7000.")
    second = _replacing(h, first, "We moved staging to port 9500.")
    third = _replacing(h, second, "Now staging answers on 9600.")
    listed = list(await _hits(h.server, "staging API port"))
    assert listed.index(third) < listed.index(second) < listed.index(first)
    assert other in listed


def test_replacements_first_keeps_every_other_rank_and_survives_a_ring() -> None:
    def rows(*pairs: tuple[str, list[str]]) -> list[dict[str, Any]]:
        return [{"id": i, "_superseded_by": by} for i, by in pairs]

    out = rows(("a", []), ("b", ["d", "gone"]), ("c", []), ("d", []))
    hits: list[Any] = ["A", "B", "C", "D"]
    objections.replacements_first(out, hits)
    assert [row["id"] for row in out] == ["a", "d", "b", "c"]
    assert hits == ["A", "D", "B", "C"]

    ring = rows(("a", ["b"]), ("b", ["a"]))
    objections.replacements_first(ring, ["A", "B"])  # type: ignore[list-item]
    assert {row["id"] for row in ring} == {"a", "b"}


async def test_a_memory_out_of_force_says_so(h: Harness) -> None:
    old = h.seed(OLD)
    new = _replacing(h, old, NEW)
    await _tool(h.server, "memory_remove", id=new)
    verdict, reason = await _both(h.server, "staging API port", old)
    assert verdict == objections.OUT_OF_FORCE and "Do not state it as current" in reason
    # The call memory_show gives for a fact that holds again.
    await _tool(h.server, "memory_update", id=old, content=OLD, standing=0)
    assert await _both(h.server, "staging API port", old) == ("fresh", "")


@pytest.mark.parametrize("days", [1, 40])
async def test_a_memory_marked_wrong_says_so_until_it_is_checked(
    h: Harness, days: int
) -> None:
    """The session brief left it out for good, and the show called it fresh
    after thirty days, or once a use had applied it."""
    old = h.seed(OLD)
    then = datetime.now(timezone.utc) - timedelta(days=days)
    past = then - timedelta(days=1)
    memory = h.store.load_one(old)
    h.store.put_memory(memory.model_copy(update={"created": past, "updated": past}))
    for outcome, after in (("contradicted", 0), ("applied", 1), ("ignored", 2)):
        h.store.import_event(
            {
                "kind": "use",
                "ts": isoformat_utc(then + timedelta(hours=after)),
                "session": "s",
                "ids": [old],
                "outcome": outcome,
            },
            imported_from="version 8",
        )
    verdict, reason = await _both(h.server, "staging API port", old)
    assert verdict == "spot_check_recommended"
    assert f"A use marked it wrong on {then:%Y-%m-%d}, so nothing brings it" in reason
    await _tool(h.server, "memory_update", id=old, verified=True)
    assert await _both(h.server, "staging API port", old) == ("fresh", "")


async def test_every_hit_whose_value_changed_is_marked(h: Harness) -> None:
    """The mark stopped at ten in one answer: a hit past the tenth read as
    if nothing of it had changed."""
    changed = {}
    for i in range(12):
        held = h.seed(f"Hall {i} takes {i + 60} climbers. Its desk opens at nine.")
        note = (
            f"set at write time: value changed in this memory, {i + 200} against "
            f"{i + 60} (value)"
        )
        changed[held] = h.store.write(
            content=f"Hall {i} went to {i + 200} climbers.",
            scopes=["tools"],
            origin=h.store.load_one(held).origin,
            home=h.home,
            links=[{"type": "extends", "target_id": held, "note": note}],
        ).id
    hits = await _hits(h.server, "hall climbers desk", max_results=50)
    marked = {i: hits[i].get("partly_superseded_by") for i in changed}
    assert marked == {i: [by] for i, by in changed.items()}


def _changing(target: str, new: int, old: int) -> MemoryLink:
    note = f"set at write time: value changed in this memory, {new} against {old} (v)"
    return MemoryLink(type=LinkType.EXTENDS, target_id=target, note=note)


async def _changed_by(server: Any, query: str, record_id: str) -> list[str]:
    """What the hit and the show name as the change of a value in a memory."""
    hit = (await _hits(server, query, auto_scope=False))[record_id]
    shown = await _tool(server, "memory_show", id=record_id)
    said: list[str] = hit.get("partly_superseded_by", [])
    assert said == shown.get("partly_superseded_by", [])
    return said


async def test_the_newest_change_of_a_value_is_named(
    lab: Lab, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The memory that changed a value was named when it had been replaced
    itself, and memory_show named none."""
    old = lab.write("root", "Hall 7 takes 60 climbers. Its desk opens at nine.")
    monkeypatch.chdir(lab.places["root"])
    state = SessionState()
    server = build_server(config=lab.config, store=lab.store, state=state)
    newer = lab.write(
        "root", "Hall 7 went to 200 climbers.", links=[_changing(old, 200, 60)]
    )
    assert await _changed_by(server, "hall climbers", old) == [newer]
    newest = lab.write("root", "Hall 7 went to 250 climbers.", links=_by(newer))
    assert await _changed_by(server, "hall climbers", old) == [newest]
    # What another project, a part of this one or a disabled scope says is not
    # named, and does not hide what is.
    for place in ("other", "part"):
        lab.write(place, "Hall 7 went to 90.", links=[_changing(old, 90, 60)])
    lab.store.write(
        content="Hall 7 went to 80 climbers.",
        scopes=["off"],
        links=_by(newest),
        home=lab.resolve(lab.places["root"]).home(),
    )
    state.disabled_scopes.add("off")
    assert await _changed_by(server, "hall climbers", old) == [newest]
    await _tool(
        server,
        "memory_update",
        id=old,
        content="Hall 7 takes 250 climbers. Its desk opens at nine.",
    )
    assert await _changed_by(server, "hall climbers", old) == []


# ---- a search over every project ---------------------------------------------


@pytest.fixture
def lab(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[Lab]:
    neutral_git(tmp_path, monkeypatch)
    yield Lab(tmp_path)


def _server(lab: Lab, monkeypatch: pytest.MonkeyPatch, place: str) -> Any:
    monkeypatch.chdir(lab.places[place])
    return build_server(config=lab.config, store=lab.store, state=SessionState())


def _by(target: str) -> list[MemoryLink]:
    return [MemoryLink(type=LinkType.SUPERSEDES, target_id=target)]


@pytest.mark.parametrize("place", ["root", "other", "plain"])
async def test_another_projects_replaced_memory_says_so_from_everywhere(
    lab: Lab, monkeypatch: pytest.MonkeyPatch, place: str
) -> None:
    old = lab.write("root", "The Jenkins agents carry the label marmot.")
    new = lab.write("root", "Builds run on Forgejo.", links=_by(old))
    server = _server(lab, monkeypatch, place)
    hit = (await _hits(server, "Jenkins agents label", auto_scope=False))[old]
    assert hit["superseded_by"] == [new]
    assert hit["staleness_verdict"] == objections.REPLACED
    shown = await _tool(server, "memory_show", id=old)
    assert shown["staleness_verdict"] == objections.REPLACED


async def test_an_exception_of_another_project_replaces_nothing_here(
    lab: Lab, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A memory of every project that `other` replaced for itself holds in
    `root`, however wide the search there is."""
    wide = lab.write("plain", "Sample decks use the teal palette.")
    lab.write("other", "Decks here use the amber palette.", links=_by(wide))
    server = _server(lab, monkeypatch, "root")
    hit = (await _hits(server, "decks palette", auto_scope=False))[wide]
    assert "superseded_by" not in hit and hit["staleness_verdict"] == "fresh"
    server = _server(lab, monkeypatch, "other")
    hit = (await _hits(server, "decks palette"))[wide]
    assert hit["staleness_verdict"] == objections.REPLACED
