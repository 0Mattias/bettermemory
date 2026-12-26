"""A value whose slot a joined project took, and which takes it back, holds."""

from __future__ import annotations

import sys
import threading
from pathlib import Path
from typing import Any

import pytest

from bettermemory import cli, identity, location
from bettermemory.config import ENV_DIR_OVERRIDE, Config, StorageConfig
from bettermemory.history import slot_values
from bettermemory.identity import Actor
from bettermemory.recall import session_brief
from bettermemory.recall_state import RecallState
from bettermemory.rollback import apply_rollback, plan_rollback, store_slots
from bettermemory.store import RecordHome

from ._review_rows import set_tau

from .test_identity import _call, _server
from .test_membership_resolution import make_repo, neutral_git

__all__ = ["neutral_git"]

FIVE = "The blog work is at step five."


class Two:
    """The folders of a shop and a blog, which are joined later."""

    def __init__(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        set_tau(monkeypatch)
        self.root, self.patch, self.starts = tmp_path / "store", monkeypatch, 0
        self.server, self.store = _server(self.root)
        self.config = Config(storage=StorageConfig(directory=str(self.root)))
        self.folders = {
            name: make_repo(tmp_path / name, remote=f"https://h.invalid/o/{name}.git")
            for name in ("shop", "blog")
        }

    def stand(self, name: str) -> None:
        self.patch.chdir(self.folders[name])
        location.forget()

    async def save(
        self,
        name: str,
        content: str,
        client: str = "claude",
        scope: str = "key:status",
        **more: Any,
    ) -> str:
        self.stand(name)
        self.patch.setenv(identity.ENV_CLIENT, client)
        review = {"unsafe": 0, "secret": 0, "standing": 0}
        done = await _call(
            self.server,
            "memory_write",
            content=content,
            scopes=[scope],
            review=review,
            **more,
        )
        assert done["status"] == "committed", done
        return str(done["id"])

    def shown(self, name: str) -> list[str]:
        self.stand(name)
        self.starts += 1
        text = session_brief(
            session_id=f"start-{self.starts}",
            source="startup",
            cwd=self.folders[name],
            config=self.config,
            store=self.store,
            state=RecallState(),
        ).stdout
        return [line for line in text.splitlines() if line.startswith("- ")]

    def project(self, *args: str) -> None:
        self.patch.setenv(ENV_DIR_OVERRIDE, str(self.root))
        self.patch.setattr(sys, "argv", ["bettermemory", "project", *args])
        # The command runs a loop of its own.
        run = threading.Thread(target=cli.main)
        run.start()
        run.join()

    def home(self, record_id: str) -> RecordHome:
        (row,) = self.store.membership_rows("homes", where={"record_id": record_id})
        return RecordHome(row["project"], row["checkout"], "caller")

    def undo(self, client: str) -> None:
        slots = store_slots(self.store)
        plan = plan_rollback(self.store.load_all(), client=client, slots=slots)
        apply_rollback(self.store, plan)


@pytest.fixture
def two(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Two:
    return Two(tmp_path, monkeypatch)


async def test_a_value_that_took_its_slot_back_outlives_the_undo_of_the_other(
    two: Two,
) -> None:
    await two.save("shop", "The shop work is at step nought.", "hermes")
    await two.save("blog", "The blog work is at step four.")
    two.stand("shop")
    two.project("join", "blog")
    await two.save("shop", "The shop work is at step one.", "hermes")
    await two.save("blog", FIVE)
    assert two.shown("shop") == two.shown("blog") == [f"- status: {FIVE}"]
    two.undo("hermes")
    assert two.shown("blog") == [f"- status: {FIVE}"]


async def test_a_value_that_took_its_slot_back_holds_again_after_an_undo(
    two: Two,
) -> None:
    await two.save("shop", "The shop work is at step one.")
    blog = await two.save("blog", "The blog work is at step four.")
    two.stand("shop")
    two.project("join", "blog")
    await two.save("shop", "The shop work is at step two.")
    assert await two.save("blog", FIVE) == blog
    two.store.write(
        content="The blog is done.",
        scopes=["ops"],
        actor=Actor(client="hermes"),
        home=two.home(blog),
        links=[{"type": "supersedes", "target_id": blog}],
    )
    two.undo("hermes")
    assert two.shown("blog") == [f"- status: {FIVE}"]


@pytest.mark.parametrize("joined", [True, False])
async def test_an_undone_value_is_not_shown_again(two: Two, joined: bool) -> None:
    """An undo goes back to the last value that stands, not to one that an
    earlier undo took away, whoever wrote what came after."""
    where = "blog"
    if joined:
        await two.save("shop", "The work is at step one.")
        where = "shop"
    await two.save("blog", "The work is at step two.")
    if joined:
        two.stand("shop")
        two.project("join", "blog")
    await two.save("blog", "The work is at step three.", "hermes")
    two.undo("hermes")
    assert two.shown("blog") == ["- status: The work is at step two."]
    await two.save(where, "The work is at step four.")
    two.undo("claude")
    assert "three" not in str(two.shown("blog"))


async def test_the_values_of_a_slot_after_an_undo(two: Two) -> None:
    """The one that was put back is the last again, and what is written after it
    comes after it."""
    slot = await two.save("blog", "The work is at step one.")
    await two.save("blog", "The work is at step two.", "hermes")
    await two.save("blog", "The work is at step three.", "hermes")
    two.undo("hermes")

    def values() -> list[str]:
        return [value.memory.body[-7:-2] for value in slot_values(two.store, slot)]

    assert values() == ["p one"]
    await two.save("blog", "The work is at step two.", "hermes")
    assert values() == ["p one", "p two"]
    two.undo("hermes")
    assert two.shown("blog") == ["- status: The work is at step one."]
