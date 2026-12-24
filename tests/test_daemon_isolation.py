"""One daemon, many conversations in many projects: where the work stands
(a ``key:`` memory) and the event log keep each project apart.

The daemon serves every shim on the machine from one process, so the
session an event belongs to is the request's (the shim's
``x-bettermemory-session``, one per conversation), and the worktree it
was recorded in is the request's declared workspace, never the daemon's
own working directory.
"""

from __future__ import annotations

import json
import subprocess
from pathlib import Path
from typing import Any

import pytest

from bettermemory.config import BehaviorConfig, Config, ScopesConfig, StorageConfig
from bettermemory.identity import HEADER_SESSION, HEADER_WORKSPACE
from bettermemory.store import Store

from .test_daemon import _auth, mcp_session, running_app


@pytest.fixture
def daemon_store(tmp_path: Path) -> Store:
    return Store(tmp_path / "store")


@pytest.fixture
def daemon_config(tmp_path: Path) -> Config:
    return Config(
        storage=StorageConfig(directory=str(tmp_path / "store")),
        behavior=BehaviorConfig(),
        scopes=ScopesConfig(),
    )


def _checkout(path: Path) -> Path:
    path.mkdir(parents=True)
    subprocess.run(["git", "init", "-q", str(path)], check=True)
    return path.resolve()


def _payload(result: Any) -> Any:
    assert not result.is_error, result
    # A list answers as one block a row.
    blocks = [json.loads(getattr(block, "text", "")) for block in result.content]
    return blocks[0] if len(blocks) == 1 else blocks


_KEY = "key:loop"


async def _call(
    client: Any, session: str, workspace: Path, name: str, **args: Any
) -> Any:
    headers = _auth(**{HEADER_SESSION: session, HEADER_WORKSPACE: str(workspace)})
    async with mcp_session(client, headers=headers) as s:
        return _payload(await s.call_tool(name, args))


async def _leave(client: Any, session: str, workspace: Path, state: str) -> str:
    """One conversation writes where its loop stands; the memory's id."""
    out = await _call(
        client,
        session,
        workspace,
        "memory_write",
        content=state,
        scopes=["loops", _KEY],
        review={"unsafe": 0, "secret": 0, "standing": 0.1},
    )
    assert out["status"] == "committed", out
    return str(out["id"])


async def _found(client: Any, session: str, workspace: Path) -> list[str]:
    """What the next conversation there is told of the loop."""
    hits = await _call(
        client, session, workspace, "memory_search", query="loop is at", scopes=[_KEY]
    )
    rows = hits if isinstance(hits, list) else [hits]
    return [row["id"] for row in rows]


@pytest.fixture
def projects(tmp_path: Path) -> tuple[Path, Path]:
    return _checkout(tmp_path / "proj-a"), _checkout(tmp_path / "proj-b")


async def test_the_next_conversation_finds_its_own_projects_state(
    daemon_config: Config, daemon_store: Store, projects: tuple[Path, Path]
) -> None:
    a, b = projects
    async with running_app(daemon_config, daemon_store) as client:
        in_a = await _leave(client, "sess_a1", a, "The lexer loop is at step two.")
        in_b = await _leave(client, "sess_b1", b, "The router loop is at step nine.")
        assert in_a != in_b
        assert await _found(client, "sess_a2", a) == [in_a]
        assert await _found(client, "sess_b2", b) == [in_b]


async def test_a_restart_does_not_merge_projects(
    daemon_config: Config, daemon_store: Store, projects: tuple[Path, Path]
) -> None:
    a, b = projects
    async with running_app(daemon_config, daemon_store) as client:
        in_a = await _leave(client, "sess_a1", a, "The lexer loop is at step two.")
        in_b = await _leave(client, "sess_b1", b, "The router loop is at step nine.")
    async with running_app(daemon_config, daemon_store) as client:
        assert await _found(client, "sess_a2", a) == [in_a]
        assert await _found(client, "sess_b2", b) == [in_b]
        # And the next value replaces its own project's, not the other's.
        assert (
            await _leave(client, "sess_a2", a, "The lexer loop is at step three.")
            == in_a
        )
    assert "step nine" in daemon_store.load_one(in_b).body


async def test_one_session_in_two_worktrees_keeps_two_states(
    daemon_config: Config, daemon_store: Store, projects: tuple[Path, Path]
) -> None:
    """The request's workspace says which project a write is of, whatever
    session it comes from."""
    a, b = projects
    async with running_app(daemon_config, daemon_store) as client:
        in_a = await _leave(client, "sess_mixed", a, "The lexer loop is at step two.")
        in_b = await _leave(client, "sess_mixed", b, "The router loop is at step nine.")
        assert await _found(client, "sess_a2", a) == [in_a]
        assert await _found(client, "sess_b2", b) == [in_b]


async def test_events_carry_the_requests_session_and_worktree(
    daemon_config: Config, daemon_store: Store, projects: tuple[Path, Path]
) -> None:
    _, b = projects
    async with running_app(daemon_config, daemon_store) as client:
        await _leave(client, "sess_b1", b, "The router loop is at step nine.")
    writes = [e for e in daemon_store.iter_events() if e.get("kind") == "write"]
    assert [(e.get("session"), e.get("worktree_root")) for e in writes] == [
        ("sess_b1", str(b))
    ]
