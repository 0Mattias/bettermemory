"""What a ``key:`` slot holds once two projects that each had a value are one."""

from __future__ import annotations

import shutil
import sys
from pathlib import Path
from typing import Any

import pytest

from bettermemory import cli, location
from bettermemory.config import ENV_DIR_OVERRIDE, Config, StorageConfig
from bettermemory.recall import session_brief
from bettermemory.recall_state import RecallState
from bettermemory.store import RecordHome

from .test_identity import _call, _server
from .test_membership_resolution import make_repo, neutral_git

__all__ = ["neutral_git"]

pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")

_HOST = "https://h.invalid/o/"
SHOP = "The shop work is at step one."
BLOG = "The blog work is at step four."
BOTH = "The joined work is at step five."


@pytest.mark.parametrize("synced", [False, True])
async def test_sessions_open_with_the_newest_and_the_next_save_leaves_one(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, synced: bool
) -> None:
    root = tmp_path / "store"
    server, store = _server(root)
    config = Config(storage=StorageConfig(directory=str(root)))
    folders = [
        make_repo(tmp_path / name, remote=f"{_HOST}{name}.git")
        for name in ("shop", "blog")
    ]
    starts = iter(range(9))

    async def save(folder: Path, content: str) -> dict[str, Any]:
        monkeypatch.chdir(folder)
        location.forget()
        done: dict[str, Any] = await _call(
            server,
            "memory_write",
            content=content,
            scopes=["key:status"],
            review={"unsafe": 0, "secret": 0, "standing": 0},
        )
        assert done["status"] == "committed", done
        return done

    def shown(folder: Path) -> list[str]:
        location.forget()
        text = session_brief(
            session_id=f"start-{next(starts)}",
            source="startup",
            cwd=folder,
            config=config,
            store=store,
            state=RecallState(),
        ).stdout
        return [line for line in text.splitlines() if line.startswith("- ")]

    try:
        shop = (await save(folders[0], SHOP))["id"]
        blog = (await save(folders[1], BLOG))["id"]
        if synced:  # From another device, which says no checkout.
            (row,) = store.membership_rows("homes", where={"record_id": blog})
            home = RecordHome(row["project"], None, "import:commits")
            store.tombstone(blog, "x")
            blog = store.write(
                content=BLOG, scopes=["key:status"], home=home, session="sync:hub"
            ).id
        assert [shown(f) for f in folders] == [
            [f"- status: {SHOP}"],
            [f"- status: {BLOG}"],
        ]
        monkeypatch.setenv(ENV_DIR_OVERRIDE, str(root))
        monkeypatch.chdir(folders[0])
        monkeypatch.setattr(sys, "argv", ["bettermemory", "project", "join", "blog"])
        cli.main()
        assert [shown(f) for f in folders] == [[f"- status: {BLOG}"]] * 2
        done = await save(folders[0], BOTH)
        # The folder's own holder takes the value, so that an undone join can
        # give the other project back what it had.
        assert done["id"] == shop
        assert [row["id"] for row in done["supersedes"]] == [blog]
        assert [shown(f) for f in folders] == [[f"- status: {BOTH}"]] * 2
    finally:
        store.close()
