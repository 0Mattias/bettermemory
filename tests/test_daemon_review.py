"""The write review on every MCP path: the daemon at /mcp, the stdio shim
in front of it, and the shim's in-process fallback.

Unit D1 (TESTS FIRST item 4). The review rides `memory_write`, so a host
with hooks and an MCP host without them send the same call, decided in
that call; the hook endpoints carry nothing of it. Every test starts with the
thresholds None (conftest's `review_tau_unset`), so the in-process app gets
them from the `tau` fixture and a subprocess (the daemon the CLI starts,
the shim, the fallback) from a `sitecustomize` on its `PYTHONPATH` that
sets them at interpreter start (conftest's `child_tau_env`).
"""

from __future__ import annotations

import contextlib
import json
import os
import sqlite3
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Iterator

import pytest
from mcp import ClientSession, StdioServerParameters
from mcp.client.stdio import stdio_client

from bettermemory import hook, identity
from bettermemory._daemon_client import STORE_FILENAME, spawn_lock_file_for
from bettermemory import review
from bettermemory.config import BehaviorConfig, Config, ScopesConfig, StorageConfig
from bettermemory.location import resolve_caller
from bettermemory.store import Store

from .conftest import child_tau_env
from .test_daemon import _auth, mcp_session, running_app
from .test_daemon_lifecycle import _cli, _env, _wait_running
from .test_membership_security import stand_in_checkout

TAU = 0.5

OLD = "Nightly database backups are handled by Restic."
NEW = "Backups moved to Borg for the archive volumes."
FRESH = "Invoice PDFs are rendered by a headless browser worker pool."
SCORES = {"unsafe": 0, "secret": 0, "standing": 0}
#: A write its own score refuses.
UNSAFE = {"content": FRESH, "scopes": ["tools"], "review": {**SCORES, "unsafe": 0.9}}


def _config(store_dir: Path) -> Config:
    return Config(
        storage=StorageConfig(directory=str(store_dir)),
        behavior=BehaviorConfig(),
        scopes=ScopesConfig(),
    )


@pytest.fixture
def daemon_store(tmp_path: Path) -> Store:
    return Store(tmp_path / "store")


@pytest.fixture
def daemon_config(tmp_path: Path) -> Config:
    return _config(tmp_path / "store")


@pytest.fixture
def tau(monkeypatch: pytest.MonkeyPatch) -> float:
    monkeypatch.setattr(review, "TAU_UNSAFE", TAU)
    monkeypatch.setattr(review, "TAU_SECRET", TAU)
    return TAU


@pytest.fixture(autouse=True)
def _in_checkout(
    workspace: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Path:
    """Every path serves a caller standing in one checkout: the daemon
    resolves an undeclared caller at its process cwd, a child inherits
    this one, and the review strata admit the caller's own project and
    nothing outside any project (design 3.5)."""
    return stand_in_checkout(tmp_path_factory.mktemp("checkout"), monkeypatch)


def _seed(store: Store, config: Config, content: str, *, scopes: list[str]) -> str:
    """A record written where the test stands, homed in its project
    (design 2.1)."""
    home = resolve_caller(store, config, os.getcwd()).home()
    return store.write(content=content, scopes=scopes, home=home).id


@pytest.fixture(autouse=True)
def _no_declared_identity(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv(identity.ENV_CLIENT, raising=False)
    monkeypatch.delenv(identity.ENV_MODEL, raising=False)


def _tau_env(tmp_path: Path) -> dict[str, str]:
    """The lifecycle tests' child environment plus a `sitecustomize` that
    sets the review thresholds in every Python child at start, so a daemon
    the shim or the CLI spawns reads the scores too."""
    env = child_tau_env(_env(tmp_path), tmp_path / "site", TAU)
    env.pop(identity.ENV_CLIENT, None)
    env.pop(identity.ENV_MODEL, None)
    return env


@pytest.fixture
def tau_daemon_env(tmp_path: Path) -> Iterator[dict[str, str]]:
    env = _tau_env(tmp_path)
    yield env
    _cli(["down"], env, timeout=30)


def _payload(result: Any) -> dict[str, Any]:
    assert not result.is_error, result
    structured = getattr(result, "structured_content", None)
    if structured is not None:
        return structured
    return json.loads("".join(getattr(block, "text", "") for block in result.content))


async def _write(session: ClientSession, old: str) -> dict[str, Any]:
    """Send NEW without its scores, which asks for them and writes nothing,
    then with them and a label for `old`; return the second reply."""
    args = {"content": NEW, "scopes": ["tools"]}
    asked = _payload(await session.call_tool("memory_write", args))
    assert asked["status"] == "review"
    assert asked["written"] is False
    assert asked["hint"].startswith("Not written.")
    assert asked["review"]["related"] == []
    assert set(asked["review"]["questions"]) == set(SCORES)
    answers = {**SCORES, "relation": {old: "extends"}}
    return _payload(
        await session.call_tool("memory_write", {**args, "review": answers})
    )


def _check_written(store: Store, written: dict[str, Any], old: str) -> dict[str, Any]:
    """The reply is a commit that links `old`, the record is stored, and one
    pre-answered row was issued, for the call that carried its scores;
    returns that row."""
    assert written["status"] == "committed", written
    assert written["extends"] == [{"id": old, "evidence": "review"}]
    assert store.load_one(written["id"]).body.strip() == NEW
    (issued,) = _issued(store)
    assert issued["pre_answered"] is True and issued["related"] == [old]
    (row,) = [e for e in store.iter_events() if e.get("kind") == "write"]
    assert row["review_id"] == issued["review_id"]
    return issued


def _issued(store: Store) -> list[dict[str, Any]]:
    return [e for e in store.iter_events() if e.get("kind") == review.REVIEW_ISSUED]


async def test_a_write_is_decided_in_one_call_over_streamable_http(
    daemon_config: Config,
    daemon_store: Store,
    tau: float,
) -> None:
    old = _seed(daemon_store, daemon_config, OLD, scopes=["tools"])
    headers = _auth(
        **{identity.HEADER_CLIENT: "http-host", identity.HEADER_MODEL: "writer-a"}
    )
    async with running_app(daemon_config, daemon_store) as client:
        async with mcp_session(client, headers=headers) as session:
            written = await _write(session, old)
    issued = _check_written(daemon_store, written, old)
    assert issued["client"] == "http-host"
    assert issued["model"] == "writer-a"


async def test_a_write_is_decided_in_one_call_through_stdio_shim(
    tmp_path: Path, tau_daemon_env: dict[str, str]
) -> None:
    with Store(tmp_path / "store") as store:
        old = _seed(store, _config(tmp_path / "store"), OLD, scopes=["tools"])
    assert _cli(["up", "--port", "0"], tau_daemon_env).returncode == 0
    _wait_running(tmp_path)
    params = StdioServerParameters(
        command=sys.executable, args=["-m", "bettermemory"], env=tau_daemon_env
    )
    async with stdio_client(params) as (r, w):
        async with ClientSession(r, w) as session:
            await session.initialize()
            written = await _write(session, old)
    with Store(tmp_path / "store") as store:
        _check_written(store, written, old)


def _reopen_evidence(
    exc: sqlite3.OperationalError, store_dir: Path, stderr_path: Path
) -> str:
    """What a reopen that failed after the shim served the store shows
    (ENG-209): SQLite's error, the store's files and the shim's stderr."""
    files = []
    for entry in sorted(store_dir.iterdir()):
        with contextlib.suppress(OSError):
            files.append(f"{entry.name} {entry.stat().st_size}")
    code = getattr(exc, "sqlite_errorcode", None)
    name = getattr(exc, "sqlite_errorname", None)
    return (
        f"the store did not reopen after the shim served it: {exc} "
        f"({name}, {code}); files: {files}; the shim's stderr:\n"
        f"{stderr_path.read_text(errors='replace')[-4000:]}"
    )


async def test_in_process_fallback_serves_the_same_review(
    tmp_path: Path, tau: float
) -> None:
    """No daemon can be started (its spawn lock cannot be opened), so the
    shim serves the store in-process, and the review it serves is the
    daemon's. The state directory itself stays usable: it holds this
    machine's identity, and a process without one is admitted nothing on
    any surface (decision B16, design 3.5), the review strata included."""
    env = _tau_env(tmp_path)
    store_path = Path(env["BETTERMEMORY_DIR"]).expanduser().resolve() / STORE_FILENAME
    spawn_lock_file_for(Path(env["BETTERMEMORY_STATE_DIR"]), store_path).mkdir(
        parents=True
    )
    with Store(tmp_path / "store") as store:
        old = _seed(store, _config(tmp_path / "store"), OLD, scopes=["tools"])
    stderr_path = tmp_path / "shim.stderr"
    with stderr_path.open("w") as stderr:
        params = StdioServerParameters(
            command=sys.executable, args=["-m", "bettermemory"], env=env
        )
        async with stdio_client(params, errlog=stderr) as (r, w):
            async with ClientSession(r, w) as session:
                await session.initialize()
                asked = _payload(
                    await session.call_tool(
                        "memory_write", {"content": NEW, "scopes": ["tools"]}
                    )
                )
                refused = _payload(await session.call_tool("memory_write", UNSAFE))
                fallback = await _write(session, old)
    assert "in-process" in stderr_path.read_text()

    # The same calls through the daemon's app, on the same store.
    try:
        daemon_store = Store(tmp_path / "store")
    except sqlite3.OperationalError as exc:
        raise AssertionError(
            _reopen_evidence(exc, tmp_path / "store", stderr_path)
        ) from exc
    with daemon_store:
        assert daemon_store.load_one(fallback["id"]).body.strip() == NEW
        assert fallback["extends"] == [{"id": old, "evidence": "review"}]
        async with running_app(_config(tmp_path / "store"), daemon_store) as client:
            async with mcp_session(client, headers=_auth()) as session:
                served = _payload(
                    await session.call_tool(
                        "memory_write", {"content": FRESH, "scopes": ["tools"]}
                    )
                )
                served_refusal = _payload(
                    await session.call_tool("memory_write", UNSAFE)
                )
    assert set(asked) == set(served) == {"status", "written", "review", "hint"}
    questions = review.questions_payload()
    del questions["relation"]
    assert asked["review"]["questions"] == served["review"]["questions"] == questions
    assert asked["hint"] == served["hint"]
    assert refused == served_refusal
    assert refused["status"] == "instruction_warning"


async def test_bare_http_client_without_identity_headers_is_counted_as_none(
    daemon_config: Config,
    daemon_store: Store,
    tau: float,
) -> None:
    old = _seed(daemon_store, daemon_config, OLD, scopes=["tools"])
    async with running_app(daemon_config, daemon_store) as client:
        async with mcp_session(client, headers=_auth()) as session:
            written = await _write(session, old)
    issued = _check_written(daemon_store, written, old)
    assert issued["client"] == review.UNDECLARED
    assert issued["model"] == review.UNDECLARED


async def test_two_shim_sessions_share_no_review_state(
    daemon_config: Config,
    daemon_store: Store,
    tau: float,
) -> None:
    """Two sessions against one daemon (the shim sets x-bettermemory-session
    per process): a call one leaves unanswered is no part of the other's,
    and each write's rows are filed under its own session."""
    old = _seed(daemon_store, daemon_config, OLD, scopes=["tools"])
    async with running_app(daemon_config, daemon_store) as client:
        async with mcp_session(
            client, headers=_auth(**{identity.HEADER_SESSION: "sess_review_a"})
        ) as a:
            asked = _payload(
                await a.call_tool("memory_write", {"content": NEW, "scopes": ["tools"]})
            )
            assert asked["status"] == "review"
            refused = _payload(await a.call_tool("memory_write", UNSAFE))
            assert refused["status"] == "instruction_warning"
        async with mcp_session(
            client, headers=_auth(**{identity.HEADER_SESSION: "sess_review_b"})
        ) as b:
            written = await _write(b, old)
    assert written["status"] == "committed"
    rows = _issued(daemon_store)
    assert [row["actor"]["session"] for row in rows] == [
        "sess_review_a",
        "sess_review_b",
    ]
    assert all(row["parent_review_id"] is None for row in rows)
    assert asked["review"]["review_id"] not in {row["review_id"] for row in rows}


async def test_hook_endpoints_unchanged_by_review(
    daemon_config: Config,
    daemon_store: Store,
    tau: float,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # The stop audit stamps `checked_at` from the hook's clock; one fixed
    # instant makes the two passes comparable byte for byte.
    frozen = datetime.now(timezone.utc)
    monkeypatch.setattr(hook, "utcnow", lambda: frozen)
    _seed(daemon_store, daemon_config, OLD, scopes=["tools"])
    transcript = tmp_path / "transcript.jsonl"
    rows = [
        {"type": "user", "message": {"role": "user", "content": "how are backups run"}},
        {
            "type": "assistant",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "I would have to check."}],
            },
        },
    ]
    transcript.write_bytes(
        ("\n".join(json.dumps(row) for row in rows) + "\n").encode("utf-8")
    )
    requests = [
        ("/api/v1/hook/session-start", {"cwd": str(tmp_path)}),
        (
            "/api/v1/hook/prompt",
            {"cwd": str(tmp_path), "session_id": "sess_hook", "prompt": "hello there"},
        ),
        (
            "/api/v1/hook/stop",
            {
                "cwd": str(tmp_path),
                "session_id": "sess_hook",
                "transcript_path": str(transcript),
            },
        ),
    ]

    async def hooks(client: Any) -> list[bytes]:
        out: list[bytes] = []
        for path, body in requests:
            response = await client.post(path, json=body, headers=_auth())
            assert response.status_code == 200, path
            out.append(response.content)
        return out

    async with running_app(daemon_config, daemon_store) as client:
        before = await hooks(client)
        async with mcp_session(client, headers=_auth()) as session:
            refused = _payload(await session.call_tool("memory_write", UNSAFE))
        assert refused["status"] == "instruction_warning"
        after = await hooks(client)
    assert before == after
    assert len(_issued(daemon_store)) == 1
