"""What a save in one project says of the others: no memory of another
project, of one behind a boundary or of a sub-project refuses it or shows in
its answer, and what it replaces holds on where it is not seen."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

from bettermemory import _handlers
from bettermemory.handlers.write_settle import in_sight
from bettermemory.in_force import in_force
from bettermemory.location import Caller, resolve_caller
from bettermemory.origin import Origin
from bettermemory.project_file import PROJECT_FILE_NAME
from bettermemory.store import StandingAnswer

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_membership_security import checkout, project_file

FACT = "The staging API listens on port 8443 behind the gateway."
MOVED = "The staging API moved to port 9443 behind the gateway."
RULE = "Always sign commits in the ledger repository."
OPPOSITE = "Never sign commits in the ledger repository."
REMOVED = "The staging queue of the ledger listens on port 5555."


class Places:
    """Two projects, a sub-project of the first, one behind a boundary inside
    it and one beside it, and a folder outside any."""

    def __init__(self, h: Harness, base: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        self.h, self.monkeypatch = h, monkeypatch
        root = checkout(
            base / "a",
            files={
                f"part/{PROJECT_FILE_NAME}": project_file("part"),
                f"vault/{PROJECT_FILE_NAME}": project_file("vault", boundary=True),
            },
        )
        walled = {PROJECT_FILE_NAME: project_file("client", boundary=True)}
        (base / "plain").mkdir()
        self.paths = {
            "a": root,
            "part": root / "part",
            "vault": root / "vault",
            "b": checkout(base / "b"),
            "client": checkout(base / "client", files=walled),
            "plain": base / "plain",
        }

    def at(self, place: str) -> None:
        self.stand(Origin(cwd=str(self.paths[place])))
        self.monkeypatch.chdir(self.paths[place])

    def stand(self, origin: Origin | None) -> None:
        self.monkeypatch.setattr(_handlers, "capture_origin", lambda *_a, **_k: origin)

    def caller(self, place: str) -> Caller:
        return resolve_caller(self.h.store, self.h.config, str(self.paths[place]))

    def seed(self, place: str, body: str, *scopes: str, rule: bool = False) -> str:
        memory_id = self.h.store.write(
            content=body,
            scopes=list(scopes or ("tools",)),
            origin=Origin(cwd=str(self.paths[place])),
            home=self.caller(place).home(),
        ).id
        if rule:
            self.h.store.put_standing(memory_id, StandingAnswer(0.9, "asked", "t/t"))
        return memory_id

    def holds(self, place: str, memory_id: str) -> bool:
        view = in_sight(self.h.store, self.caller(place))
        return not in_force(self.h.store, [memory_id], view)[memory_id].history


@pytest.fixture
def places(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Places:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("cwd"))
    set_tau(monkeypatch)
    return Places(Harness(tmp_path / "store", monkeypatch), tmp_path, monkeypatch)


WRITES: list[tuple[str, dict[str, Any]]] = [
    (FACT, {}),
    (FACT.replace("8443", "9443"), {}),
    (MOVED, {}),
    (OPPOSITE, {"review": {"standing": 0.9}}),
    (RULE, {"review": {"standing": 0.9}}),
    ("The staging API port is 7000.", {"scopes": ["key:port"]}),
    (REMOVED, {}),
]


async def _says_nothing(
    places: Places, owner: str, *, updates: bool, nowhere: bool = False
) -> None:
    """Save what `owner`'s memories say, and the opposite, where the caller
    stands: each goes in, and no answer holds an id or a reason of theirs."""
    h = places.h
    ids = [
        places.seed(owner, FACT),
        places.seed(owner, RULE, rule=True),
        places.seed(owner, "The staging API port is 6000.", "key:port"),
        places.seed(owner, REMOVED),
    ]
    h.store.tombstone(ids[3], "their own reason")
    for body, given in WRITES:
        args = dict(given)
        if nowhere and "review" in args:
            # A rule from no project is one for every project.
            args = {"everywhere": True, "review": {**args["review"], "said": body}}
        done = await h.write(body, **args)
        assert done["status"] == "committed", done
        answers = [done]
        if updates:
            h.store.forget([done["id"]])
            mine = (await h.write("Lunch is served at noon."))["id"]
            edit = {"id": mine, "content": body, "standing": 0.9, "said": body}
            answers.append(await call_tool(h.server, "memory_update", edit))
            assert answers[-1]["status"] == "committed", answers[-1]
            done = answers[-1]
        text = json.dumps(answers)
        assert not [i for i in ids if i in text], text
        assert "their own reason" not in text
        assert h.store.load_one(done["id"]).links == []
        h.store.forget([done["id"]])


@pytest.mark.parametrize(
    ("caller", "owner"),
    [
        ("a", "b"),
        ("a", "part"),
        ("a", "client"),
        ("a", "vault"),
        ("vault", "a"),
        ("client", "a"),
        ("plain", "a"),
        ("plain", "client"),
    ],
)
async def test_a_save_says_nothing_of_another_project(
    places: Places, caller: str, owner: str
) -> None:
    places.at(caller)
    await _says_nothing(places, owner, updates=True, nowhere=caller == "plain")


@pytest.mark.parametrize("origin", [None, Origin(cwd=None)])
async def test_a_caller_whose_place_is_not_read_hears_nothing_from_behind_a_boundary(
    places: Places, origin: Origin | None
) -> None:
    places.stand(origin)
    await _says_nothing(places, "client", updates=False)


@pytest.mark.parametrize(
    ("caller", "owner", "told"),
    [("a", "b", True), ("a", "client", False), ("client", "a", False)],
)
async def test_a_scope_behind_a_boundary_is_not_suggested(
    places: Places, caller: str, owner: str, told: bool
) -> None:
    places.seed(owner, "The importer reads csv files.", "projects:acmeledger")
    places.at(caller)
    for body in (
        "The acmeledger importer reads xml files.",
        f"The importer lives in {places.paths[owner]}/src/importer.py on disk.",
    ):
        res = await places.h.write(body, scopes=["projects:mine"])
        assert res["status"] == ("scope_mismatch" if told else "committed"), res
        assert ("projects:acmeledger" in json.dumps(res)) is told


async def test_a_change_saved_outside_any_project_replaces_nothing_inside_one(
    places: Places,
) -> None:
    fact = places.seed("a", FACT)
    places.at("plain")
    for body in (MOVED, "The staging API now listens on port 9443, not 8443."):
        done = await places.h.write(body, force=True)
        assert done["status"] == "committed" and "supersedes" not in done
    assert places.holds("a", fact)


@pytest.mark.parametrize(
    ("writer", "owner", "elsewhere"),
    [("a", "plain", ["b", "client", "plain"]), ("part", "a", ["a"])],
)
async def test_a_change_in_one_project_leaves_the_old_value_to_the_others(
    places: Places, writer: str, owner: str, elsewhere: list[str]
) -> None:
    fact = places.seed(owner, FACT)
    places.at(writer)
    done = await places.h.write(MOVED)
    assert [row["id"] for row in done["supersedes"]] == [fact]
    assert f"{fact} was written outside this project" in done["hint"]
    assert not places.holds(writer, fact)
    assert all(places.holds(place, fact) for place in elsewhere)
    if owner == "plain":
        places.at("b")
        again = await places.h.write(FACT)
        assert again["status"] == "duplicate" and done["id"] not in str(again)


async def test_a_change_beside_the_old_value_says_no_more(places: Places) -> None:
    places.seed("a", FACT)
    places.at("a")
    done = await places.h.write(MOVED)
    assert done["supersedes"] and "hint" not in done


async def test_an_update_that_replaces_for_one_project_says_so(places: Places) -> None:
    fact = places.seed("plain", FACT)
    mine = places.seed("a", "The staging API answers elsewhere.")
    places.at("a")
    link = {"type": "supersedes", "target_id": fact}
    done = await call_tool(
        places.h.server, "memory_update", {"id": mine, "links": [link]}
    )
    assert f"{fact} was written outside this project" in done["hint"]


@pytest.mark.parametrize("tool", ["memory_update", "memory_remove"])
async def test_a_rule_replaced_in_one_project_is_guarded_for_the_others(
    places: Places, tool: str
) -> None:
    rule = places.seed("plain", RULE, rule=True)
    places.at("a")
    said = {"standing": 0.9, "said": "never sign commits here"}
    named = {**said, "relation": {rule: "update"}}
    done = await places.h.write(OPPOSITE, review=named)
    assert done["status"] == "committed"
    args: dict[str, Any] = {"id": rule}
    if tool == "memory_update":
        args |= {"content": "Sign what you like.", "standing": 0.0}
    else:
        args |= {"reason": "unused", "restorable": True}
    for place in ("a", "b"):
        places.at(place)
        res = await call_tool(places.h.server, tool, args)
        assert res["status"] == "refused_standing", res
        assert [row["id"] for row in res["standing"]] == [rule]
    assert places.h.store.load_one(rule).body.strip() == RULE
