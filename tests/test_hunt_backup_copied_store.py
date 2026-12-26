"""A store copied to another folder (``cp -r ~/.claude-memory NEW``, then
``[storage] directory = NEW``) opens for reading only while the original is
still there, since the key ring stays bound to it. The agent and the user must
hear that.
"""

from __future__ import annotations

import shutil
import subprocess
from pathlib import Path

import pytest

from bettermemory import location
from bettermemory.config import Config, StorageConfig
from bettermemory.recall import session_brief
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import STORE_FILENAME, Store

from ._mcp import call_tool, crash_text


def _repo(path: Path) -> Path:
    path.mkdir()
    for argv in (["init", "-q", "."], ["add", "."]):
        subprocess.run(["git", *argv], cwd=path, check=True, capture_output=True)
    return path


@pytest.fixture
async def copied(
    memory_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> Path:
    """The directory of a copy of a store whose original is still there, with
    one memory for every project, saved from a folder that is none."""
    plain = tmp_path / "plain"
    plain.mkdir()
    monkeypatch.chdir(plain)
    config = Config(storage=StorageConfig(directory=str(memory_dir)))
    with Store.open_or_create(memory_dir / STORE_FILENAME) as store:
        server = build_server(config=config, store=store, state=SessionState())
        await call_tool(
            server,
            "memory_write",
            {
                "content": "Deploys go out on Tuesdays after the smoke test.",
                "scopes": ["tool:deploy"],
                "source": "explicit-statement",
            },
        )
    copy = tmp_path / "memory-new"
    shutil.copytree(memory_dir, copy)
    location._clear_machine()
    monkeypatch.chdir(_repo(tmp_path / "a-new-project"))
    return copy


async def test_a_copied_store_answers_a_search_and_says_why_it_keeps_nothing(
    copied: Path,
) -> None:
    config = Config(storage=StorageConfig(directory=str(copied)))
    with Store.open_or_create(copied / STORE_FILENAME) as store:
        assert not store.has_key
        rows = len(store.log_rows())
        server = build_server(config=config, store=store, state=SessionState())
        for _ in range(2):
            found = await call_tool(
                server, "memory_search", {"query": "deploys", "auto_scope": False}
            )
            hits = found.get("result", found) if isinstance(found, dict) else found
            assert ["Tuesdays" in str(hit) for hit in hits] == [True]
        with pytest.raises(Exception) as refused:
            await call_tool(
                server,
                "memory_write",
                {"content": "Staging lives on host blue.", "scopes": ["tools"]},
            )
        said = crash_text(refused.value)
        assert "bettermemory key adopt --yes" in said and "wrote nothing" in said
        assert len(store.log_rows()) == rows
        assert not store.conn.execute("PRAGMA query_only").fetchone()[0]


async def test_the_session_brief_of_a_copied_store_says_that_nothing_is_saved(
    copied: Path,
) -> None:
    config = Config(storage=StorageConfig(directory=str(copied)))
    with Store.open_or_create(copied / STORE_FILENAME) as store:
        shown = session_brief(
            session_id="s-1", source="startup", config=config, store=store
        )
    first = shown.stdout.splitlines()[0]
    assert "saves nothing" in first and "bettermemory key adopt --yes" in first
