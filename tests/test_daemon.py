"""The daemon's HTTP app, driven in-process through an ASGI transport.

One daemon owns the store, the recorder and the session registry; the
MCP surface is served at ``/mcp`` over streamable HTTP, the three hook
bodies at ``/api/v1/hook/<event>``, and ``/health`` is the only open
route. Everything else needs the bearer token the state file carries.
"""

from __future__ import annotations

import json
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Any, AsyncIterator

import httpx2
import pytest
from mcp import ClientSession
from mcp.client.streamable_http import streamable_http_client

from bettermemory import __version__
from bettermemory.config import BehaviorConfig, Config, ScopesConfig, StorageConfig
from bettermemory.daemon import _migrate_at_start, build_app
from bettermemory.identity import HEADER_SESSION
from bettermemory.location import resolve_caller, resolve_here
from bettermemory.store import Store

TOKEN = "test-token-0123456789abcdef"
BASE = "http://127.0.0.1:7397"
TOOLS = {
    "memory_search",
    "memory_show",
    "memory_write",
    "memory_update",
    "memory_remove",
}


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


@asynccontextmanager
async def running_app(
    config: Config, store: Store, *, shutdown_calls: list[int] | None = None
) -> AsyncIterator[httpx2.AsyncClient]:
    """The app inside its lifespan (the SDK's session manager must be
    running before the first ``/mcp`` request), behind an ASGI transport,
    over the store as the daemon's start leaves it: migrated before the
    app is built (`daemon._migrate_at_start`, design 8.6), so a record
    seeded without a home is homed as an upgrade homes it."""
    calls = shutdown_calls if shutdown_calls is not None else []
    _migrate_at_start(store, config)
    app = build_app(
        config=config,
        store=store,
        token=TOKEN,
        shutdown=lambda: calls.append(1),
    )
    async with app.router.lifespan_context(app):
        transport = httpx2.ASGITransport(app=app)
        async with httpx2.AsyncClient(transport=transport, base_url=BASE) as client:
            yield client


def _auth(**extra: str) -> dict[str, str]:
    return {"Authorization": f"Bearer {TOKEN}", **extra}


@asynccontextmanager
async def mcp_session(
    client: httpx2.AsyncClient, *, headers: dict[str, str]
) -> AsyncIterator[ClientSession]:
    client.headers.update(headers)
    async with streamable_http_client(f"{BASE}/mcp", http_client=client) as (r, w):
        async with ClientSession(r, w) as session:
            await session.initialize()
            yield session


async def test_health_answers_without_a_token(
    daemon_config: Config, daemon_store: Store
) -> None:
    async with running_app(daemon_config, daemon_store) as client:
        response = await client.get("/health")
    assert response.status_code == 200
    body = response.json()
    assert body["status"] == "ok"
    assert body["version"] == __version__
    assert body["store"] == str(daemon_store.path)
    assert isinstance(body["pid"], int)


async def test_every_other_route_needs_the_token(
    daemon_config: Config, daemon_store: Store
) -> None:
    async with running_app(daemon_config, daemon_store) as client:
        for path in (
            "/api/v1/hook/session-start",
            "/api/v1/hook/prompt",
            "/api/v1/hook/stop",
            "/api/v1/admin/shutdown",
        ):
            response = await client.post(path, json={})
            assert response.status_code == 401, path
        wrong = await client.post(
            "/api/v1/hook/session-start",
            json={},
            headers={"Authorization": "Bearer nope"},
        )
        assert wrong.status_code == 401
        mcp = await client.post(
            "/mcp", json={"jsonrpc": "2.0", "id": 1, "method": "ping"}
        )
        assert mcp.status_code == 401


async def test_tools_list_through_mcp_is_the_five(
    daemon_config: Config, daemon_store: Store
) -> None:
    async with running_app(daemon_config, daemon_store) as client:
        async with mcp_session(client, headers=_auth()) as session:
            listed = await session.list_tools()
    assert {tool.name for tool in listed.tools} == TOOLS


async def test_write_then_search_round_trip(
    daemon_config: Config, daemon_store: Store
) -> None:
    async with running_app(daemon_config, daemon_store) as client:
        async with mcp_session(client, headers=_auth()) as session:
            written = await session.call_tool(
                "memory_write",
                {
                    "content": "the daemon serves the store over streamable http",
                    "scopes": ["tools"],
                },
            )
            assert not written.is_error
            found = await session.call_tool(
                "memory_search", {"query": "daemon streamable http", "max_results": 3}
            )
    assert not found.is_error
    text = "".join(getattr(block, "text", "") for block in found.content)
    assert "streamable http" in text


async def test_two_sessions_against_one_daemon_stay_two(
    daemon_config: Config, daemon_store: Store
) -> None:
    """The shim sets x-bettermemory-session per process; two of them
    against one daemon write one store, each write under the session that
    made it. The state behind each is `test_session_registry.py`'s."""
    async with running_app(daemon_config, daemon_store) as client:
        for name in ("sess_a", "sess_b"):
            headers = _auth(**{HEADER_SESSION: name})
            async with mcp_session(client, headers=headers) as session:
                written = await session.call_tool(
                    "memory_write",
                    {"content": f"a fact {name} wrote down", "scopes": ["tools"]},
                )
                assert not written.is_error
    written_by = {
        m.body.strip(): m.actor and m.actor.session for m in daemon_store.iter_active()
    }
    assert written_by == {
        "a fact sess_a wrote down": "sess_a",
        "a fact sess_b wrote down": "sess_b",
    }


_FIELDS = {"stdout", "surface", "ids", "chars", "rule", "event_id"}


async def test_session_start_endpoint_returns_the_brief(
    daemon_config: Config, daemon_store: Store, tmp_path: Path
) -> None:
    """The endpoint answers the session brief in `stdout`, and beside it
    the fields an adapter wraps: the surface, the ids shown, the text's
    length, the rule and the id of the `session_brief` event."""
    from bettermemory.origin import capture

    from .test_verdict import _repo

    repo = _repo(tmp_path)
    written = daemon_store.write(
        content="prefer short release notes in this project",
        scopes=["projects:foo"],
        origin=capture(repo),
    )
    daemon_store.mark_verified(written.id)
    # A checkout seen before: its first sight's line is not read here.
    resolve_here(daemon_store, daemon_config, str(repo))
    async with running_app(daemon_config, daemon_store) as client:
        response = await client.post(
            "/api/v1/hook/session-start",
            json={"cwd": str(repo), "session_id": "sess_hook", "source": "startup"},
            headers=_auth(),
        )
    assert response.status_code == 200
    body = response.json()
    assert set(body) == _FIELDS
    assert body["stdout"].startswith("bettermemory brief, from stored memories.")
    assert body["surface"] == "session_brief"
    assert body["ids"] == [written.id]
    assert body["chars"] == len(body["stdout"])
    assert body["rule"] == "rs-v9"
    events = [e for e in daemon_store.iter_events() if e["kind"] == "session_brief"]
    assert [e["event_id"] for e in events] == [body["event_id"]]


async def test_hook_bodies_run_on_a_worker_thread(
    daemon_config: Config,
    daemon_store: Store,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The session-start and prompt bodies run off the event loop, each
    worker thread on its own connection to the store."""
    import threading

    from bettermemory import recall

    seen: dict[str, tuple[int, Store]] = {}
    real_brief, real_prompt = recall.session_brief, recall.prompt_recall

    def brief(**kw: Any) -> recall.HookResult:
        seen["session-start"] = (threading.get_ident(), kw["store"])
        return real_brief(**kw)

    def prompt(**kw: Any) -> recall.HookResult:
        seen["prompt"] = (threading.get_ident(), kw["store"])
        return real_prompt(**kw)

    monkeypatch.setattr(recall, "session_brief", brief)
    monkeypatch.setattr(recall, "prompt_recall", prompt)
    loop_thread = threading.get_ident()
    async with running_app(daemon_config, daemon_store) as client:
        for path, payload in (
            ("/api/v1/hook/session-start", {"session_id": "s", "cwd": str(tmp_path)}),
            (
                "/api/v1/hook/prompt",
                {"session_id": "s", "cwd": str(tmp_path), "prompt": "backup plan"},
            ),
        ):
            response = await client.post(path, json=payload, headers=_auth())
            assert response.status_code == 200, response.text
    for name in ("session-start", "prompt"):
        thread, store = seen[name]
        assert thread != loop_thread, name
        assert store is not daemon_store, name
        assert store.path == daemon_store.path


async def test_the_stop_endpoint_carries_the_fields_too(
    daemon_config: Config, daemon_store: Store
) -> None:
    async with running_app(daemon_config, daemon_store) as client:
        response = await client.post("/api/v1/hook/stop", json={}, headers=_auth())
    assert response.status_code == 200
    body = response.json()
    assert set(body) == _FIELDS | {"result"}
    assert body["stdout"] == "" and body["surface"] == "turn_audit"


async def test_session_start_endpoint_is_silent_on_an_empty_store(
    daemon_config: Config, daemon_store: Store, tmp_path: Path
) -> None:
    async with running_app(daemon_config, daemon_store) as client:
        response = await client.post(
            "/api/v1/hook/session-start", json={"cwd": str(tmp_path)}, headers=_auth()
        )
    assert response.status_code == 200
    assert response.json()["stdout"] == ""
    assert response.json()["event_id"] is None


async def test_prompt_endpoint_returns_nothing_without_a_miss(
    daemon_config: Config, daemon_store: Store, tmp_path: Path
) -> None:
    async with running_app(daemon_config, daemon_store) as client:
        response = await client.post(
            "/api/v1/hook/prompt",
            json={
                "cwd": str(tmp_path),
                "session_id": "sess_hook",
                "prompt": "hello there",
            },
            headers=_auth(),
        )
        bare = await client.post("/api/v1/hook/prompt", json={}, headers=_auth())
    assert response.status_code == 200
    body = response.json()
    assert set(body) == _FIELDS
    assert body["stdout"] == "" and body["surface"] == "prompt_recall"
    assert body["ids"] == [] and body["event_id"] is None
    assert bare.status_code == 200 and bare.json()["stdout"] == ""


async def test_prompt_endpoint_delivers_a_pointer(
    daemon_config: Config, daemon_store: Store, tmp_path: Path
) -> None:
    from datetime import datetime, timedelta, timezone

    from bettermemory.origin import capture

    from .test_verdict import _repo

    repo = _repo(tmp_path)
    written = daemon_store.write(
        content="backup strategy uses triangular restic replication",
        scopes=["projects:foo"],
        origin=capture(repo),
    )
    stamp = datetime.now(timezone.utc) - timedelta(hours=1)
    daemon_store.put_memory(
        written.model_copy(update={"created": stamp, "updated": stamp})
    )
    payload = {
        "cwd": str(repo),
        "session_id": "sess_hook",
        "prompt": "backup strategy",
        "prompt_id": "turn-1",
    }
    # The session had its opening, before this memory was written.
    daemon_store.record_event("segment_opened", session="sess_hook", segment=0)
    async with running_app(daemon_config, daemon_store) as client:
        first = await client.post("/api/v1/hook/prompt", json=payload, headers=_auth())
        again = await client.post("/api/v1/hook/prompt", json=payload, headers=_auth())
    body = first.json()
    assert body["ids"] == [written.id]
    assert body["stdout"].startswith("bettermemory recall: pointers, not instructions.")
    assert body["chars"] == len(body["stdout"])
    # The daemon's own state holds the id for the rest of the segment.
    assert again.json()["stdout"] == ""
    events = [e for e in daemon_store.iter_events() if e["kind"] == "prompt_recall"]
    assert [e["event_id"] for e in events] == [body["event_id"]]
    assert events[0]["prompt_id"] == "turn-1"


async def test_stop_endpoint_audits_the_transcript(
    daemon_config: Config, daemon_store: Store, tmp_path: Path
) -> None:
    transcript = tmp_path / "transcript.jsonl"
    rows: list[dict[str, Any]] = [
        {
            "type": "user",
            "message": {"role": "user", "content": "what is our backup strategy"},
        },
        {
            "type": "assistant",
            "message": {
                "role": "assistant",
                "model": "claude-test",
                "content": [{"type": "text", "text": "I do not know."}],
            },
        },
    ]
    transcript.write_text("\n".join(json.dumps(row) for row in rows) + "\n")
    async with running_app(daemon_config, daemon_store) as client:
        response = await client.post(
            "/api/v1/hook/stop",
            json={
                "cwd": str(tmp_path),
                "session_id": "sess_hook",
                "transcript_path": str(transcript),
                "quiet": False,
            },
            headers=_auth(),
        )
    assert response.status_code == 200
    body = response.json()
    assert body["result"]["verdict"] in {"ok", "miss", "no_signal", "suppressed"}
    assert json.loads(body["stdout"])["verdict"] == body["result"]["verdict"]
    kinds = [event["kind"] for event in daemon_store.iter_events()]
    assert "turn_audited" in kinds


async def test_shutdown_endpoint_calls_the_hook(
    daemon_config: Config, daemon_store: Store
) -> None:
    calls: list[int] = []
    async with running_app(daemon_config, daemon_store, shutdown_calls=calls) as client:
        response = await client.post("/api/v1/admin/shutdown", headers=_auth())
    assert response.status_code == 200
    assert calls == [1]


async def test_a_cli_write_is_visible_to_the_next_request(
    daemon_config: Config, daemon_store: Store, tmp_path: Path
) -> None:
    """The daemon holds no cache of rows: a second connection to the
    same file (what a CLI command opens) writes, and the daemon's next
    search finds it. The write is homed as the write handler homes it,
    by the caller resolved at the request's directory (design 8.1)."""
    async with running_app(daemon_config, daemon_store) as client:
        with Store(tmp_path / "store") as other:
            caller = resolve_caller(other, daemon_config, Path.cwd())
            other.write(
                content="written by another process entirely",
                scopes=["tools"],
                home=caller.home(),
            )
        async with mcp_session(client, headers=_auth()) as session:
            found = await session.call_tool(
                "memory_search", {"query": "written by another process"}
            )
    assert "written by another process" in "".join(
        getattr(block, "text", "") for block in found.content
    )


async def test_stop_endpoint_settles_from_last_assistant_message(
    daemon_config: Config, daemon_store: Store, tmp_path: Path
) -> None:
    """The stop endpoint reads Claude Code's ``last_assistant_message``:
    a brief pointer the reply used is settled with its surface, and an
    open review chain of the bridged server session is counted."""
    from bettermemory.events import Recorder
    from bettermemory.models import generate_ulid

    sentence = (
        "The deploy pipeline signs every release artifact with the hardware "
        "key kept in the vault on the third floor."
    )
    memory = daemon_store.write(content=sentence, scopes=["tools"])
    brief_event = generate_ulid()
    Recorder(
        store=daemon_store, session_id="sess_hook", triggered_from="session_hook"
    ).record(
        "session_brief",
        event_id=brief_event,
        session_id="sess_hook",
        harness="claude-code",
        segment=0,
        ids=[memory.id],
    )
    root = generate_ulid()
    Recorder(store=daemon_store, session_id="sess_srv").record(
        "review_issued", review_id=root, related=[], parent_review_id=None
    )
    transcript = tmp_path / "transcript.jsonl"
    # The turn's user row carries the payload's prompt id, as Claude Code
    # stamps it: the Stop finds its turn by that id (RS-F5).
    rows: list[dict[str, Any]] = [
        {
            "type": "user",
            "promptId": "turn-3",
            "message": {"role": "user", "content": "ship the release"},
        },
        {
            "type": "assistant",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "ok"}],
            },
        },
    ]
    transcript.write_text("\n".join(json.dumps(row) for row in rows) + "\n")
    async with running_app(daemon_config, daemon_store) as client:
        response = await client.post(
            "/api/v1/hook/stop",
            json={
                "cwd": str(tmp_path),
                "session_id": "sess_hook",
                "transcript_path": str(transcript),
                "last_assistant_message": f"Shipped. {sentence}",
                "prompt_id": "turn-3",
            },
            headers=_auth(),
        )
    assert response.status_code == 200
    events = list(daemon_store.iter_events())
    [use] = [e for e in events if e["kind"] == "use"]
    assert (use["ids"], use["surface"], use["shown_event_id"], use["prompt_id"]) == (
        [memory.id],
        "brief",
        brief_event,
        "turn-3",
    )
    [unanswered] = [e for e in events if e["kind"] == "review_unanswered"]
    assert unanswered["root_ids"] == [root]


async def test_the_stop_body_runs_on_a_hook_worker(
    daemon_config: Config,
    daemon_store: Store,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    import threading

    from bettermemory import hook

    seen: list[tuple[int, Store]] = []

    def audit(**kw: Any) -> dict[str, Any] | None:
        seen.append((threading.get_ident(), kw["store"]))
        return None

    monkeypatch.setattr(hook, "audit_transcript", audit)
    loop_thread = threading.get_ident()
    async with running_app(daemon_config, daemon_store) as client:
        response = await client.post(
            "/api/v1/hook/stop",
            json={"session_id": "s", "transcript_path": str(tmp_path / "t.jsonl")},
            headers=_auth(),
        )
    assert response.status_code == 200
    [(thread, store)] = seen
    assert thread != loop_thread
    assert store is not daemon_store


async def test_hook_workers_keep_their_connections_and_close_them(
    daemon_config: Config,
    daemon_store: Store,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A worker opens its connection once and keeps it across hooks, so a
    burst of hooks reopens the store at most once per worker; the app's
    shutdown closes every one of them."""
    import sqlite3

    from bettermemory import daemon as daemon_module

    opened: list[Store] = []
    real_reopen = Store.reopen

    def reopen(self: Store, **kwargs: Any) -> Store:
        other = real_reopen(self, **kwargs)
        opened.append(other)
        return other

    monkeypatch.setattr(Store, "reopen", reopen)
    async with running_app(daemon_config, daemon_store) as client:
        for _ in range(12):
            response = await client.post(
                "/api/v1/hook/prompt",
                json={"session_id": "s", "cwd": str(tmp_path), "prompt": "backup plan"},
                headers=_auth(),
            )
            assert response.status_code == 200
    assert 1 <= len(opened) <= daemon_module.HOOK_WORKERS
    for store in opened:
        with pytest.raises(sqlite3.ProgrammingError):
            store._conn.execute("SELECT 1")


async def test_stop_endpoint_stamps_prompt_id_and_reply_source(
    daemon_config: Config, daemon_store: Store, tmp_path: Path
) -> None:
    """RS-F3: the daemon route's Stop row carries the payload's prompt_id
    and names the payload as the reply's source, so a delivery's turn
    joins its Stop without a transcript read."""
    daemon_store.write(content="the release is signed in the vault", scopes=["tools"])
    transcript = tmp_path / "transcript.jsonl"
    # The turn's user row carries the payload's prompt id, as Claude Code
    # stamps it: the Stop finds its turn by that id (RS-F5).
    rows: list[dict[str, Any]] = [
        {
            "type": "user",
            "promptId": "turn-3",
            "message": {"role": "user", "content": "ship the release"},
        },
        {
            "type": "assistant",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "ok"}],
            },
        },
    ]
    transcript.write_text("\n".join(json.dumps(row) for row in rows) + "\n")
    async with running_app(daemon_config, daemon_store) as client:
        response = await client.post(
            "/api/v1/hook/stop",
            json={
                "cwd": str(tmp_path),
                "session_id": "sess_hook",
                "transcript_path": str(transcript),
                "last_assistant_message": "Shipped.",
                "prompt_id": "turn-3",
            },
            headers=_auth(),
        )
    assert response.status_code == 200
    [audited] = [e for e in daemon_store.iter_events() if e["kind"] == "turn_audited"]
    assert (audited["prompt_id"], audited["reply_source"]) == ("turn-3", "payload")


async def test_tool_bodies_run_on_a_tool_worker(
    daemon_config: Config, daemon_store: Store, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A tool body runs on a thread of the tool pool, bound to that
    worker's connection: the store it reads and the recorder it writes
    through are the worker's, not the loop's (open list item 13)."""
    import threading

    from bettermemory import handlers as handlers_pkg

    seen: list[tuple[str, Store, Store]] = []
    real = handlers_pkg.memory_search

    async def spy(deps: Any, *args: Any, **kwargs: Any) -> Any:
        seen.append((threading.current_thread().name, deps.store, deps.recorder.store))
        return await real(deps, *args, **kwargs)

    monkeypatch.setattr(handlers_pkg, "memory_search", spy)
    async with running_app(daemon_config, daemon_store) as client:
        async with mcp_session(client, headers=_auth()) as session:
            found = await session.call_tool("memory_search", {"query": "anything"})
    assert not found.is_error
    [(thread, store, recorder_store)] = seen
    assert thread.startswith("bettermemory-tool-")
    assert store is not daemon_store
    assert store.path == daemon_store.path
    assert recorder_store is store


async def test_a_held_tool_body_blocks_neither_health_nor_a_hook(
    daemon_config: Config,
    daemon_store: Store,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A tool body waiting on git or sqlite holds no event loop: while one
    is held on its worker, ``/health`` and another session's hook are
    answered. Before item 13 the bodies ran on the loop, and a hook sent
    during a tool call waited the whole call out."""
    import asyncio
    import threading

    from bettermemory import handlers as handlers_pkg

    real = handlers_pkg.memory_search
    entered = threading.Event()
    release = threading.Event()

    async def held(deps: Any, *args: Any, **kwargs: Any) -> Any:
        entered.set()
        assert release.wait(60.0), "the test never released the body"
        return await real(deps, *args, **kwargs)

    monkeypatch.setattr(handlers_pkg, "memory_search", held)
    async with running_app(daemon_config, daemon_store) as client:
        async with mcp_session(client, headers=_auth()) as session:
            call = asyncio.ensure_future(
                session.call_tool("memory_search", {"query": "anything"})
            )
            try:
                assert await asyncio.to_thread(entered.wait, 30.0)
                health = await asyncio.wait_for(client.get("/health"), 30.0)
                hook = await asyncio.wait_for(
                    client.post(
                        "/api/v1/hook/prompt",
                        json={
                            "session_id": "o",
                            "cwd": str(tmp_path),
                            "prompt": "plan",
                        },
                        headers=_auth(),
                    ),
                    30.0,
                )
                # Both answered while the body was still held: the
                # property is the ordering, not a latency.
                assert not release.is_set()
            finally:
                release.set()
            found = await call
    assert health.status_code == 200
    assert hook.status_code == 200
    assert not found.is_error


async def test_tool_workers_keep_their_connections_and_close_them(
    daemon_config: Config, daemon_store: Store, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The tool pool opens at most one connection per worker across a run
    of calls, and the app's shutdown closes every one of them."""
    import sqlite3
    import threading

    from bettermemory import daemon as daemon_module

    opened: list[tuple[str, Store]] = []
    real_reopen = Store.reopen

    def reopen(self: Store, **kwargs: Any) -> Store:
        other = real_reopen(self, **kwargs)
        opened.append((threading.current_thread().name, other))
        return other

    monkeypatch.setattr(Store, "reopen", reopen)
    async with running_app(daemon_config, daemon_store) as client:
        async with mcp_session(client, headers=_auth()) as session:
            for _ in range(8):
                found = await session.call_tool("memory_search", {"query": "daemon"})
                assert not found.is_error
    tool_stores = [s for name, s in opened if name.startswith("bettermemory-tool-")]
    assert 1 <= len(tool_stores) <= daemon_module.TOOL_WORKERS
    for store in tool_stores:
        with pytest.raises(sqlite3.ProgrammingError):
            store._conn.execute("SELECT 1")


async def test_session_starts_hold_no_other_hook_up(
    daemon_config: Config,
    daemon_store: Store,
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """Every start worker busy and more session starts waiting: a prompt and
    a stop of a session that is already open are answered all the same."""
    import asyncio
    import threading

    from bettermemory import daemon as daemon_module
    from bettermemory import recall

    release = threading.Event()

    def held(**_: Any) -> recall.HookResult:
        assert release.wait(30)
        return recall.HookResult.empty("session_brief")

    async with running_app(daemon_config, daemon_store) as client:
        opened = await client.post(
            "/api/v1/hook/session-start",
            json={"session_id": "other", "cwd": str(tmp_path)},
            headers=_auth(),
        )
        assert opened.status_code == 200
        monkeypatch.setattr(recall, "session_brief", held)
        starts = [
            asyncio.create_task(
                client.post(
                    "/api/v1/hook/session-start",
                    json={"session_id": f"s{n}", "cwd": str(tmp_path)},
                    headers=_auth(),
                )
            )
            for n in range(2 * daemon_module.START_WORKERS)
        ]
        try:
            for event in ("prompt", "stop"):
                answered = await asyncio.wait_for(
                    client.post(
                        f"/api/v1/hook/{event}",
                        json={
                            "session_id": "other",
                            "cwd": str(tmp_path),
                            "prompt": "backup plan",
                            "transcript_path": str(tmp_path / "none.jsonl"),
                        },
                        headers=_auth(),
                    ),
                    10,
                )
                assert "surface" in answered.json(), event
            assert not any(start.done() for start in starts)
        finally:
            release.set()
        for start in starts:
            assert (await start).status_code == 200


async def test_a_worker_runs_a_coroutine_in_its_own_context(
    daemon_store: Store,
) -> None:
    """`_Workers.run_coroutine` runs the body to completion on the worker's
    own loop, with the worker's store; a context variable the body binds
    is gone for the next body on the same worker; an exception comes back
    as the body raised it."""
    import asyncio
    import contextvars
    import threading

    from bettermemory.daemon import _Workers

    var: contextvars.ContextVar[str] = contextvars.ContextVar("item13", default="unset")
    pool = _Workers(daemon_store, count=1, name="probe")

    async def binds(store: Store) -> tuple[str, str, Path]:
        var.set("bound")
        await asyncio.sleep(0)
        return var.get(), threading.current_thread().name, store.path

    async def reads(store: Store) -> str:
        return var.get()

    async def raises(store: Store) -> None:
        raise KeyError("boom")

    try:
        # The caller's binding travels with the job (a copy of the
        # caller's context), and the reset below ends it here.
        caller = var.set("caller")
        try:
            assert await pool.run_coroutine(reads) == "caller"
        finally:
            var.reset(caller)
        assert await pool.run_coroutine(binds) == (
            "bound",
            "bettermemory-probe-0",
            daemon_store.path,
        )
        assert await pool.run_coroutine(reads) == "unset"
        with pytest.raises(KeyError, match="boom"):
            await pool.run_coroutine(raises)
    finally:
        pool.close()


async def test_a_worker_reopens_a_connection_left_inside_a_transaction(
    daemon_store: Store,
    monkeypatch: pytest.MonkeyPatch,
    caplog: pytest.LogCaptureFixture,
) -> None:
    """A job that leaves its worker's connection inside a transaction (a
    rollback that failed) holds the write lock against every other
    writer. The worker's next job finds it before it runs: the connection
    is closed, which rolls the transaction back and frees the lock, and a
    fresh one opened at the pool's busy timeout. The first such residue
    in the process is logged, later ones are not, in the words the
    store's own recovery uses (`store.note_residue`)."""
    import logging
    import sqlite3

    from bettermemory import store as store_module
    from bettermemory.daemon import _Workers

    monkeypatch.setattr(store_module, "_residue_logged", False)
    pool = _Workers(daemon_store, count=1, name="probe", busy_timeout=1.5)

    def leaves_a_transaction(store: Store) -> Store:
        store.conn.execute("BEGIN IMMEDIATE")
        return store

    def looks(store: Store) -> tuple[Store, bool, float]:
        return store, store.conn.in_transaction, store.busy_timeout

    caplog.set_level(logging.WARNING, logger="bettermemory.store")
    try:
        first = await pool.run(leaves_a_transaction)
        # The residue holds the lock: another connection cannot write.
        daemon_store.set_busy_timeout(0.1)
        with pytest.raises(sqlite3.OperationalError, match="locked"):
            daemon_store.write(content="held off by the residue", scopes=["global"])
        second, in_transaction, timeout = await pool.run(looks)
        assert second is not first
        assert in_transaction is False and timeout == 1.5
        with pytest.raises(sqlite3.ProgrammingError):
            first.conn.execute("SELECT 1")
        # The lock went with the closed connection.
        daemon_store.write(content="written once it was closed", scopes=["global"])
        await pool.run(leaves_a_transaction)
        third, in_transaction, _ = await pool.run(looks)
        assert third is not second and in_transaction is False
    finally:
        pool.close()
    told = [r.message for r in caplog.records if "left inside" in r.message]
    assert told == [
        f"a probe worker's connection to {daemon_store.path} was left inside "
        "a transaction; it was closed and a new one opened"
    ]


async def test_a_pools_finish_interrupts_a_job_inside_sqlite(
    daemon_store: Store, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`finish` waits for every worker however long, interrupting a job
    still inside SQLite until it ends: its statement fails at once, the
    job's caller gets the error, and the worker has closed its
    connection when `finish` returns."""
    import asyncio
    import sqlite3
    import threading
    import time

    from bettermemory import daemon as daemon_module
    from bettermemory.daemon import _Workers

    monkeypatch.setattr(daemon_module, "WORKERS_CLOSE_SECONDS", 0.2)
    pool = _Workers(daemon_store, count=1, name="probe")
    entered = threading.Event()
    held: list[Store] = []

    def endless(store: Store) -> Any:
        held.append(store)
        entered.set()
        return store.conn.execute(
            "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) "
            "SELECT count(*) FROM c"
        ).fetchone()

    job = asyncio.ensure_future(pool.run(endless))
    assert await asyncio.to_thread(entered.wait, 30)
    started = time.monotonic()
    await asyncio.to_thread(pool.close, 0.2)
    assert time.monotonic() - started < 5
    with pytest.raises(sqlite3.OperationalError, match="interrupted"):
        await job
    with pytest.raises(sqlite3.ProgrammingError):
        held[0].conn.execute("SELECT 1")


async def test_finishing_the_pools_interrupts_every_worker_each_round(
    daemon_store: Store, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A worker of the first pool waits for the write lock a worker of
    the second pool holds while its statement runs. Each round of the
    stop's wait interrupts every living worker of both pools: the second
    pool's statement ends, its transaction rolls back and frees the lock,
    the first pool's worker takes it and runs into the next round's
    interrupt. Taken one pool at a time, the waiting worker would have
    waited out its whole busy timeout before the holder was reached."""
    import asyncio
    import sqlite3
    import threading
    import time

    from bettermemory import daemon as daemon_module
    from bettermemory.daemon import _close_pools, _Workers

    endless = (
        "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) "
        "SELECT count(*) FROM c"
    )
    monkeypatch.setattr(daemon_module, "WORKERS_CLOSE_SECONDS", 0.2)
    waiting = _Workers(daemon_store, count=1, name="waiting", busy_timeout=30.0)
    holding = _Workers(daemon_store, count=1, name="holding")
    holds = threading.Event()
    waits = threading.Event()

    def hold(store: Store) -> Any:
        with store.batch():
            holds.set()
            return store.conn.execute(endless).fetchone()

    def wait(store: Store) -> Any:
        waits.set()
        with store.batch():
            return store.conn.execute(endless).fetchone()

    held = asyncio.ensure_future(holding.run(hold))
    assert await asyncio.to_thread(holds.wait, 30)
    waited = asyncio.ensure_future(waiting.run(wait))
    assert await asyncio.to_thread(waits.wait, 30)
    await asyncio.sleep(0.3)
    started = time.monotonic()
    await asyncio.to_thread(_close_pools, (waiting, holding))
    assert time.monotonic() - started < 10
    for job in (held, waited):
        with pytest.raises(sqlite3.OperationalError, match="interrupted"):
            await job


def test_the_wait_for_the_workers_outlasts_an_interrupt(
    caplog: pytest.LogCaptureFixture,
) -> None:
    """A Ctrl-C repeated while the stop waits for its workers is logged
    and the wait goes on: the store's lock is given back only once every
    worker has ended."""
    import logging

    from bettermemory.daemon import _wait_for_workers

    calls: list[int] = []

    def finish() -> None:
        calls.append(1)
        if len(calls) < 3:
            raise KeyboardInterrupt

    caplog.set_level(logging.WARNING, logger="bettermemory.daemon")
    _wait_for_workers(finish)
    assert len(calls) == 3
    told = [r for r in caplog.records if "the store's lock is kept" in r.message]
    assert len(told) == 2


async def test_a_tool_body_runs_inline_without_a_pool_or_on_a_clone(
    tmp_path: Path,
) -> None:
    """`ToolHandlers._run`: with no pool (the stdio server, the in-process
    servers the tests build) the body runs on the caller's loop over the
    bundle itself; with a pool it runs over a copy bound to the worker's
    store, recorder included; a per-request clone (the store seam
    resolved another store) runs inline too, since a worker's connection
    is a reopen of the process store and not of the resolved one."""
    from bettermemory._handlers import ToolHandlers
    from bettermemory._response import ResponseBuilder
    from bettermemory.events import Recorder
    from bettermemory.session import SessionState

    store = Store(tmp_path / "store")
    other = Store(tmp_path / "other")
    worker = store.reopen()
    offloaded: list[int] = []

    async def offload(make: Any) -> Any:
        offloaded.append(1)
        return await make(worker)

    class Source:
        def for_request(self, ctx: Any) -> Store:
            return other if ctx == "other" else store

    def bundle(offload_: Any) -> ToolHandlers:
        cfg = Config(storage=StorageConfig(directory=str(tmp_path / "store")))
        state = SessionState()
        return ToolHandlers(
            config=cfg,
            store=store,
            sessions=state,
            recorder=Recorder(store=store, session_id=state.session_id, enabled=True),
            responses=ResponseBuilder(stale_after_days=1),
            store_source=Source(),
            offload=offload_,
        )

    async def body(deps: ToolHandlers) -> tuple[Store, Store]:
        return deps.store, deps.recorder.store

    pooled = bundle(offload)
    assert await pooled._run(body) == (worker, worker)
    assert offloaded == [1]
    assert pooled.store is store and pooled.recorder.store is store
    other_request: Any = "other"  # the fake source reads it; the type is the seam's
    clone = pooled.for_request(other_request)
    assert clone is not pooled and clone.offload is None
    # The seam keeps the recorder process-wide on purpose (`for_request`).
    assert await clone._run(body) == (other, store)
    assert offloaded == [1]
    assert await bundle(None)._run(body) == (store, store)
    assert offloaded == [1]


async def test_every_tool_runs_on_the_pool_without_error(
    daemon_config: Config, daemon_store: Store
) -> None:
    """One call per tool through the daemon app with the pool on. A handler
    reaching the process store's connection by any path but the bundle's
    store and recorder would raise sqlite's cross-thread error on the
    worker, which the in-process servers the rest of the suite builds (no
    pool) cannot catch. The row the write made on a worker reads back
    through the daemon's own store."""

    async with running_app(daemon_config, daemon_store) as client:
        async with mcp_session(client, headers=_auth()) as session:

            async def attempt(name: str, **arguments: Any) -> dict[str, Any] | None:
                """A call the handler may refuse (its words come back as
                the tool's error), never one that crashed on the worker."""
                result = await session.call_tool(name, arguments)
                text = "".join(getattr(block, "text", "") for block in result.content)
                for crash in ("ProgrammingError", "Traceback", "created in a thread"):
                    assert crash not in text, (name, text)
                if result.is_error:
                    return None
                payload = result.structured_content
                return payload if payload is not None else json.loads(text)

            async def call(name: str, **arguments: Any) -> dict[str, Any]:
                payload = await attempt(name, **arguments)
                assert payload is not None, (name, arguments)
                return payload

            written = await call(
                "memory_write",
                content="the daemon's tool pool serves every tool",
                scopes=["tools"],
            )
            memory_id = written["id"]
            assert daemon_store.load_one(memory_id).id == memory_id
            await call("memory_show", id=memory_id)
            await call("memory_search", query="tool pool serves every tool")
            await call("memory_update", id=memory_id, confidence="high")
            await call("memory_update", id=memory_id, verified=True)
            await call(
                "memory_remove",
                id=memory_id,
                reason="the test is done",
                restorable=True,
            )


async def test_parallel_calls_of_one_session_run_at_once_without_error(
    daemon_config: Config, daemon_store: Store
) -> None:
    """Claude Code sends a turn's parallel tool calls as parallel
    requests; on the tool pool they run at once, all over the one
    `SessionState` of the session (`SessionState.lock`). None fails."""
    import asyncio

    async with running_app(daemon_config, daemon_store) as client:
        async with mcp_session(client, headers=_auth()) as session:
            for i in range(3):
                written = await session.call_tool(
                    "memory_write",
                    {
                        "content": f"parallel calls share one session {i}",
                        "scopes": ["tools"],
                    },
                )
                assert not written.is_error
            for _ in range(4):
                results = await asyncio.gather(
                    *(
                        session.call_tool("memory_search", {"query": "parallel calls"})
                        for _ in range(12)
                    )
                )
                errors = [
                    "".join(getattr(b, "text", "") for b in r.content)
                    for r in results
                    if r.is_error
                ]
                assert errors == []
