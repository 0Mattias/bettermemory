"""No tool call runs git while it holds the store's write lock.

Every session of the machine saves through that lock. Git can take long, on a
cold disk or a network drive, and each save would wait for it.
"""

from __future__ import annotations

import subprocess
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any

import pytest

from bettermemory.config import Config, StorageConfig
from bettermemory.handlers import write_settle
from bettermemory.server import build_server
from bettermemory.store import Store

from ._mcp import call_tool

REVIEW = {"unsafe": 0, "secret": 0, "standing": 0}


def _commit(repo: Path, name: str) -> None:
    (repo / name).write_text(f"{name} = 1\n")
    for args in (["add", "."], ["commit", "-qm", name]):
        subprocess.run(
            ["git", "-c", "user.name=a", "-c", "user.email=a@example.com", *args],
            cwd=repo,
            check=True,
            capture_output=True,
        )


@pytest.mark.parametrize("last_try", [False, True])
async def test_git_is_asked_before_the_lock(
    tmp_path: Path, memory_dir: Path, monkeypatch: pytest.MonkeyPatch, last_try: bool
) -> None:
    """The last try of a save that others keep overtaking decides under the
    lock, and has asked git before."""
    repo = tmp_path / "repo"
    repo.mkdir()
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
    _commit(repo, "a.py")
    monkeypatch.chdir(repo)

    depth = 0
    ran: list[list[str]] = []
    begin, spawn = Store._transaction, subprocess.Popen.__init__

    @contextmanager
    def held(self: Store, *args: Any, **kwargs: Any) -> Iterator[Any]:
        nonlocal depth
        with begin(self, *args, **kwargs) as tx:
            depth += 1
            try:
                yield tx
            finally:
                depth -= 1

    def watched(self: Any, args: Any, *rest: Any, **kwargs: Any) -> None:
        if depth:
            ran.append(args)
        spawn(self, args, *rest, **kwargs)

    monkeypatch.setattr(Store, "_transaction", held)
    monkeypatch.setattr(subprocess.Popen, "__init__", watched)
    if last_try:
        decided = write_settle.decided
        monkeypatch.setattr(
            write_settle, "decided", lambda deps, _, decide: decided(deps, 1, decide)
        )
    server = build_server(
        config=Config(storage=StorageConfig(directory=str(memory_dir)))
    )

    async def save(content: str, **more: Any) -> str:
        said = {"content": content, "scopes": ["ops"], "review": REVIEW, **more}
        reply = await call_tool(server, "memory_write", said)
        assert reply["status"] == "committed", reply
        return str(reply["id"])

    memory = await save("The app listens on port 8080, as a.py says.", claims=["a.py"])
    await save("step 1 of 9", scopes=["key:status"])
    _commit(repo, "b.py")
    await save("step 2 of 9", scopes=["key:status"])
    check = {"id": memory, "verified": True}
    await call_tool(server, "memory_update", check)
    _commit(repo, "c.py")
    newer = await save("The app moved to port 9090.", supersedes=[memory])
    aside = {"id": newer, "restorable": True, "reason": "a test"}
    await call_tool(server, "memory_remove", aside)
    await call_tool(server, "memory_remove", {"id": memory})
    assert ran == []
