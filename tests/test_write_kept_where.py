"""What a save says of where it is kept (`handlers.kept_where`): outside every
project from a folder that is none, in one project whatever the scope `global`
says, and beside another folder's value under the same key."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from bettermemory import _handlers
from bettermemory.origin import Origin

from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_membership_security import checkout

RULE = {"review": {"standing": 0.9}}
DEADLINE = "The deadline of the article is the {} of March."
SLOT = {"scopes": ["projects:article", "key:deadline"]}


class Folders:
    """Two repositories and three folders that are none, one of them the
    home folder the others are in."""

    def __init__(self, h: Harness, base: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        self.h, self.monkeypatch, self.base = h, monkeypatch, base
        monkeypatch.setattr(Path, "home", lambda: base)
        checkout(base / "shop")
        for name in ("cafe", "article"):
            (base / name).mkdir()

    async def save(self, place: str, body: str, **args: Any) -> dict[str, Any]:
        path = self.base / place
        self.monkeypatch.setattr(
            _handlers, "capture_origin", lambda *_a, **_k: Origin(cwd=str(path))
        )
        self.monkeypatch.chdir(path)
        reply: dict[str, Any] = await self.h.write(body, **args)
        assert reply["status"] == "committed", reply
        return reply


@pytest.fixture
def folders(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Folders:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("cwd"))
    set_tau(monkeypatch)
    home = tmp_path / "home"
    home.mkdir()
    return Folders(Harness(tmp_path / "store", monkeypatch), home, monkeypatch)


# ---- a folder that is no project --------------------------------------------


async def test_a_folder_that_is_no_project_is_said_once(folders: Folders) -> None:
    first = await folders.save("cafe", "The cafe opens at eight.")
    assert "each project's search finds it" in first["hint"]
    assert "`bettermemory project init`" in first["hint"]
    assert f"memory move {first['id']} --project NAME" in first["hint"]
    second = await folders.save("cafe", "The menu is printed on Fridays.")
    assert "hint" not in second


async def test_the_home_folder_is_never_offered_as_a_project(folders: Folders) -> None:
    """A project file there would take in every folder below it."""
    reply = await folders.save(".", "The journal takes 3000 words.")
    assert "each project's search finds it" in reply["hint"]
    assert "project init" not in reply["hint"]


async def test_a_save_in_a_project_says_nothing(folders: Folders) -> None:
    assert "hint" not in await folders.save("shop", "The shop opens at eight.")


# ---- the scope `global` ------------------------------------------------------


async def test_a_fact_scoped_global_names_the_move(folders: Folders) -> None:
    reply = await folders.save(
        "shop", "The laptop has 16 GB of memory.", scopes=["global"]
    )
    assert "The scope `global` shares nothing" in reply["hint"]
    assert f"memory move {reply['id']} --project global" in reply["hint"]


async def test_the_next_value_of_a_key_is_not_told_of_the_scope_again(
    folders: Folders,
) -> None:
    """A loop that writes where it stands each time was told each time."""
    args: dict[str, Any] = {"scopes": ["key:release", "global"]}
    first = await folders.save("shop", "Step one of five is done.", **args)
    assert "The scope `global` shares nothing" in first["hint"]
    second = await folders.save("shop", "Step two of five is done.", **args)
    assert second["id"] == first["id"] and "hint" not in second


async def test_a_rule_scoped_global_names_the_call_that_widens_it(
    folders: Folders,
) -> None:
    reply = await folders.save(
        "shop", "Tables come before charts.", scopes=["global"], **RULE
    )
    assert f'memory_update(id="{reply["id"]}", everywhere=True' in reply["hint"]
    assert "memory move" not in reply["hint"]


async def test_a_rule_whose_words_say_so_is_told_once(folders: Folders) -> None:
    """`everywhere` has the hint for the words already."""
    reply = await folders.save(
        "shop", "Tabs, no spaces, in every repo.", scopes=["global"], **RULE
    )
    assert reply["hint"].count("everywhere=True") == 1
    assert "The scope `global`" not in reply["hint"]


async def test_a_rule_for_every_project_is_told_nothing_of_the_folder(
    folders: Folders,
) -> None:
    reply = await folders.save(
        "cafe",
        "Tabs, no spaces, in every repo.",
        everywhere=True,
        review={**RULE["review"], "said": "tabs, no spaces, in every repo"},
    )
    assert reply["holds_in"] == "every project" and "hint" not in reply, reply


# ---- a key outside any project ----------------------------------------------


async def test_a_value_another_folder_holds_under_the_key_is_named(
    folders: Folders,
) -> None:
    desktop = await folders.save(".", DEADLINE.format("first"), **SLOT)
    cursor = await folders.save("article", DEADLINE.format("twentieth"), **SLOT)
    assert cursor["id"] != desktop["id"]
    assert f"{desktop['id']}, written in another folder" in cursor["hint"]
    assert "still holds key:deadline" in cursor["hint"]


async def test_the_next_value_of_the_key_does_not_name_it_again(
    folders: Folders,
) -> None:
    await folders.save(".", DEADLINE.format("first"), **SLOT)
    first = await folders.save("article", DEADLINE.format("twentieth"), **SLOT)
    reply = await folders.save("article", DEADLINE.format("last day"), **SLOT)
    assert reply["id"] == first["id"] and "hint" not in reply


async def test_a_value_of_another_project_s_key_is_not(folders: Folders) -> None:
    other = {"scopes": ["projects:thesis", "key:deadline"]}
    thesis = await folders.save(".", DEADLINE.format("first"), **other)
    reply = await folders.save("article", DEADLINE.format("twentieth"), **SLOT)
    assert thesis["id"] not in reply.get("hint", "")
    shop = await folders.save("shop", DEADLINE.format("last day"), **SLOT)
    assert "hint" not in shop


async def test_a_reading_that_fails_leaves_the_save_as_it_is(
    folders: Folders, monkeypatch: pytest.MonkeyPatch
) -> None:
    def busy(*_a: Any, **_k: Any) -> str:
        raise OSError("gone")

    monkeypatch.setattr("bettermemory.handlers.write.kept_where_hint", busy)
    reply = await folders.save("cafe", "The cafe opens at eight.")
    assert "hint" not in reply and folders.h.store.has_memory(reply["id"])
