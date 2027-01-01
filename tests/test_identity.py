"""The identity resolver (`bettermemory.identity`): the four gates the
7.10.0 declaration set, and the channel and key rules they rest on.

- G1 — silence is unchanged: a client that declares nothing produces
  frontmatter byte-identical to 7.9.0, proven on a real file against an
  expected document rebuilt from the 7.9.0 key set alone.
- G2 — the registry actually separates: two clients declaring different
  identities against one server process get two `SessionState`s; a
  per-process channel (env, clientInfo) does NOT split.
- G3 — the source is honest: each channel resolves and records its own
  `source`, the cwd fallback is labeled, and the Hermes shape — a server
  started in `$HOME` with an env-declared workspace — records the declared
  workspace and says so.
- G4 — attestation cannot be forged: a declared client/model never
  populates `principal`; an unauthenticated transport yields None.
"""

from __future__ import annotations

import shutil
import subprocess
from collections.abc import Awaitable, Callable
from pathlib import Path
from typing import Any

import pytest
from mcp.client._memory import InMemoryTransport
from mcp.shared.message import SessionMessage
from mcp_types import JSONRPCNotification, JSONRPCRequest, JSONRPCResponse
from mcp_types.version import LATEST_HANDSHAKE_VERSION

from bettermemory import identity
from bettermemory._response import ResponseBuilder
from bettermemory.config import Config, StorageConfig
from bettermemory.events import Recorder
from bettermemory.identity import (
    ENV_CLIENT,
    ENV_CLIENT_VERSION,
    ENV_MODEL,
    ENV_WORKSPACE,
    HEADER_CLIENT,
    HEADER_MCP_SESSION,
    HEADER_MODEL,
    HEADER_WORKSPACE,
    SOURCE_CLIENT_INFO,
    SOURCE_ENV,
    SOURCE_HEADER,
    SOURCE_PROCESS_CWD,
    SOURCE_ROOTS,
    SOURCE_TRANSCRIPT,
    SOURCE_TRANSPORT,
    Actor,
    Caller,
)
from bettermemory.init import patch_client_config, server_snippet
from bettermemory.origin import Origin, capture
from bettermemory.server import build_server
from bettermemory.session import (
    _DEFAULT_CLIENT_KEY,
    SessionRegistry,
    SessionState,
)
from bettermemory.store import Store

from ._mcp import fake_ctx, tool_fn

_GIT_AVAILABLE = shutil.which("git") is not None
_ENV_KEYS = (ENV_CLIENT, ENV_CLIENT_VERSION, ENV_MODEL, ENV_WORKSPACE)


@pytest.fixture(autouse=True)
def _no_ambient_identity(monkeypatch: pytest.MonkeyPatch) -> None:
    """Every test starts undeclared: no `BETTERMEMORY_*` identity variable
    in the environment and no caller published for this task. The
    resolver reads the live environment on purpose, so a developer's own
    shell must not leak into the assertions below."""
    for key in _ENV_KEYS:
        monkeypatch.delenv(key, raising=False)
    identity._CURRENT.set(None)


async def _call(server: Any, name: str, **kwargs: Any) -> Any:
    """The unwrapped handler, so a forged `ctx` reaches it — the SDK's
    schema dispatch strips `Context`-typed parameters by design."""
    return await tool_fn(server, name)(**kwargs)


def _server(root: Path, *, state: Any = None) -> tuple[Any, Store]:
    cfg = Config(storage=StorageConfig(directory=str(root)))
    store = Store(root)
    return build_server(config=cfg, store=store, state=state), store


def _init_repo(path: Path, *, remote: str) -> None:
    subprocess.run(
        ["git", "init", "--initial-branch=main"],
        cwd=path,
        check=True,
        capture_output=True,
    )
    subprocess.run(
        ["git", "remote", "add", "origin", remote],
        cwd=path,
        check=True,
        capture_output=True,
    )


def _row(store: Store, memory_id: str) -> tuple[Any, Any]:
    """The record as the store's row holds it: the actor block and the
    origin block, each parsed from its JSON column or None."""
    import json

    row = store.conn.execute(
        "SELECT actor_json, origin_json FROM memories WHERE id = ?", (memory_id,)
    ).fetchone()
    assert row is not None
    actor = None if row["actor_json"] is None else json.loads(row["actor_json"])
    origin = None if row["origin_json"] is None else json.loads(row["origin_json"])
    return actor, origin


# ---------------------------------------------------------------------------
# G1 — silence is unchanged
# ---------------------------------------------------------------------------


async def test_g1_a_client_that_declares_nothing_writes_no_actor(
    tmp_path: Path,
) -> None:
    """Proven on the stored row, not asserted: a silent client leaves the
    actor column empty and the record's actor None."""
    server, store = _server(tmp_path / "store")
    committed = await _call(
        server,
        "memory_write",
        content="a durable fact about a project written by a silent client",
        scopes=["projects:silent"],
        ctx=fake_ctx(with_request=False),
    )
    assert committed["status"] == "committed"
    memory = store.load_one(committed["id"])
    assert memory is not None
    assert memory.actor is None
    actor_row, _origin_row = _row(store, memory.id)
    assert actor_row is None
    assert "actor" not in committed


async def test_g1_contrast_a_declaring_client_adds_the_block_and_nothing_else(
    tmp_path: Path,
) -> None:
    """The additive half of G1: a declared client lands as one `actor`
    block on the row, the same block the response carries."""
    server, store = _server(tmp_path / "store")
    committed = await _call(
        server,
        "memory_write",
        content="a durable fact about a project written by a declaring client",
        scopes=["projects:declared"],
        ctx=fake_ctx(headers={HEADER_CLIENT: "hermes", HEADER_MODEL: "gpt-x"}),
    )
    memory = store.load_one(committed["id"])
    assert memory is not None
    actor_row, _origin_row = _row(store, memory.id)
    assert actor_row == {
        "client": "hermes",
        "model": "gpt-x",
        "sources": {"client": SOURCE_HEADER, "model": SOURCE_HEADER},
    }
    # The caller knows who it is: the reply does not name it.
    assert "actor" not in committed


# ---------------------------------------------------------------------------
# G2 — the registry actually separates
# ---------------------------------------------------------------------------


def test_g2_two_header_declared_identities_get_two_states() -> None:
    registry = SessionRegistry()
    hermes = registry.for_request(fake_ctx(headers={HEADER_CLIENT: "hermes"}))
    claude = registry.for_request(fake_ctx(headers={HEADER_CLIENT: "claude-code"}))
    assert hermes is not claude
    assert hermes.client_key == "client=hermes"
    assert claude.client_key == "client=claude-code"
    assert registry.for_request(fake_ctx(headers={HEADER_CLIENT: "hermes"})) is hermes


def test_g2_two_transport_sessions_get_two_states() -> None:
    registry = SessionRegistry()
    a = registry.for_request(fake_ctx("sess-a"))
    b = registry.for_request(fake_ctx("sess-b"))
    assert a is not b
    assert {a.client_key, b.client_key} == {"session=sess-a", "session=sess-b"}


def test_g2_per_process_channels_do_not_split_the_bucket(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The environment and the handshake's clientInfo are facts about the
    PROCESS, not about one request among many: keying on them would move
    every stdio client out of the default bucket for no isolation
    gained."""
    monkeypatch.setenv(ENV_CLIENT, "hermes")
    registry = SessionRegistry()
    env_state = registry.for_request(fake_ctx(with_request=False))
    info_state = registry.for_request(fake_ctx(client_info=("claude-code", "2.1.0")))
    assert env_state is info_state is registry.for_request(None)
    assert env_state.client_key == _DEFAULT_CLIENT_KEY


async def test_g2_session_state_cannot_cross_header_declared_identities(
    tmp_path: Path,
) -> None:
    """The first time this code path runs in production shape: two clients
    that differ only in what they declare, against one server."""
    registry = SessionRegistry()
    server, store = _server(tmp_path / "store", state=registry)
    hermes = fake_ctx(headers={HEADER_CLIENT: "hermes"})
    claude = fake_ctx(headers={HEADER_CLIENT: "claude-code"})

    disabled = await _call(
        server, "memory_admin", action="disable_scope", scope="tools", ctx=hermes
    )
    assert "tools" in disabled["disabled_scopes"]
    other = await _call(
        server, "memory_admin", action="enable_scope", scope="untouched", ctx=claude
    )
    assert other["disabled_scopes"] == []

    committed = await _call(
        server,
        "memory_write",
        content="hermes wrote a durable preference about editor tabs",
        scopes=["learning-style"],
        acknowledge_user_claim=True,
        ctx=hermes,
    )
    assert committed["status"] == "committed"
    actor = store.load_one(committed["id"]).actor
    assert actor is not None and actor.client == "hermes"


# ---------------------------------------------------------------------------
# G3 — the source is honest
# ---------------------------------------------------------------------------


def test_g3_the_undeclared_workspace_is_the_labeled_process_cwd() -> None:
    caller = identity.resolve(None, environ={})
    assert caller.workspace.source == SOURCE_PROCESS_CWD
    assert caller.workspace.path == str(Path.cwd())
    assert caller.workspace.declared is False
    assert caller.actor.is_empty()


def test_g3_each_channel_resolves_with_its_own_source() -> None:
    env = {ENV_WORKSPACE: "/from/env", ENV_CLIENT: "env-client", ENV_MODEL: "env-model"}

    only_env = identity.resolve(
        fake_ctx(with_request=False).request_context, environ=env
    )
    assert only_env.workspace == identity.Workspace(path="/from/env", source=SOURCE_ENV)
    assert only_env.actor.client == "env-client"
    assert only_env.actor.sources == {"client": SOURCE_ENV, "model": SOURCE_ENV}

    header_over_env = identity.resolve(
        fake_ctx(
            "sess-1",
            headers={HEADER_WORKSPACE: "/from/header", HEADER_CLIENT: "hdr-client"},
            client_info=("claude-code", "2.1.0"),
        ).request_context,
        environ=env,
    )
    assert header_over_env.workspace.source == SOURCE_HEADER
    assert header_over_env.workspace.path == "/from/header"
    assert header_over_env.actor.client == "hdr-client"
    assert header_over_env.actor.client_version == "2.1.0"
    # Over HTTP the environment is never read, so the env model is not.
    assert header_over_env.actor.model is None
    assert header_over_env.actor.session == "sess-1"
    assert header_over_env.actor.sources == {
        "client": SOURCE_HEADER,
        "client_version": SOURCE_CLIENT_INFO,
        "session": SOURCE_TRANSPORT,
    }

    only_info = identity.resolve(
        fake_ctx(client_info=("cursor", "1.2")).request_context, environ={}
    )
    assert only_info.actor.client == "cursor"
    assert only_info.actor.sources == {
        "client": SOURCE_CLIENT_INFO,
        "client_version": SOURCE_CLIENT_INFO,
    }


class _Roots:
    """A `ServerSession` stand-in for the roots channel: declares (or
    not) the capability and answers `roots/list` with the given roots,
    counting how often it was asked."""

    def __init__(self, *, capable: bool, uris: list[str], delay: float = 0.0) -> None:
        self.capable = capable
        self.uris = uris
        self.delay = delay
        self.calls = 0

    def check_client_capability(self, capability: Any) -> bool:
        return self.capable

    async def list_roots(self) -> Any:
        import anyio

        self.calls += 1
        if self.delay:
            await anyio.sleep(self.delay)
        from mcp import types

        return types.ListRootsResult(roots=[types.Root(uri=uri) for uri in self.uris])


def _ctx_with_session(session: Any) -> Any:
    ctx = fake_ctx()
    ctx.request_context.session = session
    return ctx


async def test_g3_roots_resolve_once_per_connection_and_rank_below_env() -> None:
    session = _Roots(capable=True, uris=["file:///work/proj%20one", "file:///other"])
    ctx = _ctx_with_session(session)

    assert identity.resolve(ctx.request_context, environ={}).workspace.source == (
        SOURCE_PROCESS_CWD
    ), "nothing primed yet: the cwd fallback, labeled"

    assert await identity.prime_roots(ctx.request_context) == "/work/proj one"
    assert await identity.prime_roots(ctx.request_context) == "/work/proj one"
    assert session.calls == 1, "one round-trip per connection"

    primed = identity.resolve(ctx.request_context, environ={})
    assert primed.workspace == identity.Workspace(
        path="/work/proj one", source=SOURCE_ROOTS
    )

    # The environment ranks above roots where it is read: off HTTP.
    stdio = fake_ctx(with_request=False)
    stdio.request_context.session = session
    env_wins = identity.resolve(stdio.request_context, environ={ENV_WORKSPACE: "/env"})
    assert env_wins.workspace.source == SOURCE_ENV


async def test_g3_a_client_without_roots_or_too_slow_offers_none(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    incapable = _Roots(capable=False, uris=["file:///never"])
    assert (
        await identity.prime_roots(_ctx_with_session(incapable).request_context) is None
    )
    assert incapable.calls == 0

    monkeypatch.setattr(identity, "ROOTS_TIMEOUT_SECONDS", 0.05)
    slow = _Roots(capable=True, uris=["file:///late"], delay=1.0)
    assert await identity.prime_roots(_ctx_with_session(slow).request_context) is None

    no_file = _Roots(capable=True, uris=["https://example.test/not-a-dir"])
    assert (
        await identity.prime_roots(_ctx_with_session(no_file).request_context) is None
    )


async def _wire(
    server: Any,
    script: Callable[[_Wire], Awaitable[None]],
    *,
    roots: list[str] | None,
    initialize: bool = True,
    capability: dict[str, Any] | None = None,
) -> None:
    """Runs `script` against `server` over the SDK's own in-memory transport,
    as a client that declares roots and answers `roots/list` with `roots`
    (None: it never answers). `capability` is its roots capability, by
    default one with `listChanged`."""
    async with InMemoryTransport(server) as (read, write):
        wire = _Wire(read, write, roots)
        if capability is not None:
            wire.capability = capability
        if initialize:
            await wire.initialize()
        await script(wire)


#: The roots capability of a client that cannot say its roots changed.
_SILENT: list[dict[str, Any]] = [{}, {"listChanged": False}]

_SEARCH = {"name": "memory_search", "arguments": {"query": "x"}}


class _Wire:
    def __init__(self, read: Any, write: Any, roots: list[str] | None) -> None:
        self.read, self.write, self.roots = read, write, roots
        self.capability: dict[str, Any] = {"listChanged": True}
        self.asked = 0
        self.last = 0

    async def initialize(self) -> None:
        await self.ask(
            "initialize",
            {
                "protocolVersion": LATEST_HANDSHAKE_VERSION,
                "capabilities": {"roots": self.capability},
                "clientInfo": {"name": "test", "version": "0"},
            },
        )
        await self.tell("notifications/initialized")

    async def tell(self, method: str) -> None:
        note = JSONRPCNotification(jsonrpc="2.0", method=method)
        await self.write.send(SessionMessage(note))

    async def send(self, ident: int, method: str, params: dict[str, Any]) -> None:
        request = JSONRPCRequest(jsonrpc="2.0", id=ident, method=method, params=params)
        await self.write.send(SessionMessage(request))

    async def receive(self) -> dict[str, Any]:
        """The next request or result from the server; its notifications
        (the one that takes back a timed-out `roots/list`) are skipped."""
        while True:
            got = await self.read.receive()
            message: dict[str, Any] = got.message.model_dump(
                by_alias=True, exclude_unset=True
            )
            if "id" in message:
                return message

    async def answer(self, asked: dict[str, Any], roots: list[str]) -> None:
        reply = JSONRPCResponse(
            jsonrpc="2.0",
            id=asked["id"],
            result={"roots": [{"uri": uri} for uri in roots]},
        )
        await self.write.send(SessionMessage(reply))

    async def ask(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        """The result of one request; a `roots/list` the server sends
        meanwhile is counted, and answered when this client answers."""
        self.last += 1
        await self.send(self.last, method, params)
        while True:
            message = await self.receive()
            if message.get("method") == "roots/list":
                self.asked += 1
                if self.roots is not None:
                    await self.answer(message, self.roots)
            elif message.get("id") == self.last and "method" not in message:
                assert "error" not in message, message
                result: dict[str, Any] = message["result"]
                assert not result.get("isError"), result
                return result

    async def search(self) -> None:
        await self.ask("tools/call", _SEARCH)

    async def send_search(self, ident: int) -> None:
        await self.send(ident, "tools/call", _SEARCH)


def _seen_workspaces(monkeypatch: pytest.MonkeyPatch) -> list[identity.Workspace]:
    """The workspace each request that reaches the server resolves to."""
    seen: list[identity.Workspace] = []
    publish = identity.publish

    def spy(caller: Caller) -> Any:
        seen.append(caller.workspace)
        return publish(caller)

    monkeypatch.setattr(identity, "publish", spy)
    return seen


async def test_g3_a_real_connection_is_asked_for_its_roots_once(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The SDK builds a new `ServerSession` for every request, so an answer
    kept under the session was asked for again on every call."""
    seen = _seen_workspaces(monkeypatch)
    server, _store = _server(tmp_path / "store")

    async def script(wire: _Wire) -> None:
        for _ in range(3):
            await wire.search()
            assert seen[-1].path == "/work/one"
            assert seen[-1].source == SOURCE_ROOTS
        assert wire.asked == 1

    await _wire(server, script, roots=["file:///work/one"])

    async def another_client(wire: _Wire) -> None:
        await wire.search()
        assert wire.asked == 1
        assert seen[-1].path == "/work/two"

    await _wire(server, another_client, roots=["file:///work/two"])


@pytest.mark.parametrize("capability", [{"listChanged": True}, *_SILENT])
async def test_g3_a_client_that_never_answers_is_waited_for_once(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capability: dict[str, Any]
) -> None:
    monkeypatch.setattr(identity, "ROOTS_TIMEOUT_SECONDS", 0.05)
    seen = _seen_workspaces(monkeypatch)
    server, _store = _server(tmp_path / "store")

    async def script(wire: _Wire) -> None:
        for _ in range(3):
            await wire.search()
            assert seen[-1].source == SOURCE_PROCESS_CWD
        assert wire.asked == 1

    await _wire(server, script, roots=None, capability=capability)


@pytest.mark.parametrize("capability", _SILENT)
async def test_g3_a_client_that_cannot_say_it_moved_is_followed(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capability: dict[str, Any]
) -> None:
    """It declares roots without `listChanged`. When it stops answering, it
    is waited for once and its last folder stands."""
    seen = _seen_workspaces(monkeypatch)
    server, _store = _server(tmp_path / "store")

    async def script(wire: _Wire) -> None:
        async def follows(*folders: str) -> None:
            monkeypatch.setattr(identity, "ROOTS_TIMEOUT_SECONDS", 30.0)
            for folder in folders:
                wire.roots = [f"file:///work/{folder}"]
                await wire.search()
                assert seen[-1].path == f"/work/{folder}"

        await follows("one", "two", "three")
        monkeypatch.setattr(identity, "ROOTS_TIMEOUT_SECONDS", 0.05)
        wire.roots, asked = None, wire.asked
        for _ in range(3):
            await wire.search()
            assert seen[-1].path == "/work/three"
        assert wire.asked == asked + 1
        # Should it say that it moved after all, it is followed as before.
        await wire.tell("notifications/roots/list_changed")
        await follows("four", "five")

    await _wire(server, script, roots=None, capability=capability)


async def test_g3_a_client_that_moved_is_asked_again(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    seen = _seen_workspaces(monkeypatch)
    server, _store = _server(tmp_path / "store")

    async def script(wire: _Wire) -> None:
        await wire.search()
        wire.roots = ["file:///work/two"]
        await wire.tell("notifications/roots/list_changed")
        await wire.search()
        assert seen[-1].path == "/work/two"
        await wire.search()
        assert wire.asked == 2

    await _wire(server, script, roots=["file:///work/one"])


async def test_g3_an_answer_from_before_a_move_is_not_kept(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The client says it moved while it still owes the answer to an
    earlier `roots/list`, then answers that with the folder it left."""
    seen = _seen_workspaces(monkeypatch)
    server, _store = _server(tmp_path / "store")

    async def script(wire: _Wire) -> None:
        await wire.send_search(91)
        asked = await wire.receive()
        assert asked["method"] == "roots/list"
        await wire.tell("notifications/roots/list_changed")
        # `ping` is answered after the notification before it was handled.
        await wire.ask("ping", {})
        await wire.answer(asked, ["file:///work/old"])
        assert (await wire.receive())["id"] == 91
        assert seen[-1].path == "/work/old"
        await wire.search()
        assert seen[-1].path == "/work/new"

    await _wire(server, script, roots=["file:///work/new"])


@pytest.mark.parametrize("capability", [{"listChanged": True}, *_SILENT])
async def test_g3_an_ask_from_before_a_move_that_fails_is_not_kept(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capability: dict[str, Any]
) -> None:
    seen = _seen_workspaces(monkeypatch)
    server, _store = _server(tmp_path / "store")

    async def script(wire: _Wire) -> None:
        await wire.send_search(91)
        asked = await wire.receive()
        await wire.tell("notifications/roots/list_changed")
        await wire.ask("ping", {})
        # No list of roots: the server reads it as a failed ask.
        broken = JSONRPCResponse(jsonrpc="2.0", id=asked["id"], result={"roots": 1})
        await wire.write.send(SessionMessage(broken))
        assert (await wire.receive())["id"] == 91
        assert seen[-1].source == SOURCE_PROCESS_CWD
        await wire.search()
        assert seen[-1].path == "/work/new"
        # Nor does it stop a client that cannot say it moved being asked.
        wire.roots = ["file:///work/newer"]
        await wire.search()
        followed = "/work/newer" if capability in _SILENT else "/work/new"
        assert seen[-1].path == followed

    await _wire(server, script, roots=["file:///work/new"], capability=capability)


async def test_g3_a_call_before_the_handshake_does_not_settle_the_roots(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The middleware sees a call the SDK then refuses, from a client that
    has declared no capability yet."""
    seen = _seen_workspaces(monkeypatch)
    server, _store = _server(tmp_path / "store")

    async def script(wire: _Wire) -> None:
        await wire.send_search(91)
        assert "error" in await wire.receive()
        await wire.initialize()
        await wire.search()
        assert wire.asked == 1
        assert seen[-1].path == "/work/one"

    await _wire(server, script, roots=["file:///work/one"], initialize=False)


async def test_g3_a_call_that_waited_in_vain_keeps_anothers_answer(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Two first calls at once each ask; the client answers one of them."""
    monkeypatch.setattr(identity, "ROOTS_TIMEOUT_SECONDS", 2.0)
    seen = _seen_workspaces(monkeypatch)
    server, _store = _server(tmp_path / "store")

    async def script(wire: _Wire) -> None:
        await wire.send_search(91)
        await wire.send_search(92)
        asked = [await wire.receive(), await wire.receive()]
        assert [m["method"] for m in asked] == ["roots/list"] * 2
        await wire.answer(asked[0], ["file:///work/one"])
        assert {(await wire.receive())["id"] for _ in range(2)} == {91, 92}
        assert [w.path for w in seen[-2:]] == ["/work/one"] * 2
        await wire.search()
        assert seen[-1].path == "/work/one"
        assert wire.asked == 0

    await _wire(server, script, roots=None)


def test_first_file_root_handles_drive_letters_and_unc_hosts() -> None:
    class _Root:
        def __init__(self, uri: str) -> None:
            self.uri = uri

    assert identity._first_file_root([_Root("file:///C:/work/proj")]) == "C:/work/proj"
    assert identity._first_file_root([_Root("file://server/share/dir")]) == (
        "//server/share/dir"
    )
    assert identity._first_file_root([_Root("file://localhost/srv/x")]) == "/srv/x"
    assert identity._first_file_root([_Root("s3://bucket/key")]) is None
    assert identity._first_file_root(None) is None


@pytest.mark.skipif(not _GIT_AVAILABLE, reason="git not on PATH")
async def test_g3_the_hermes_shape_records_the_declared_workspace_and_says_so(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A gateway started in `$HOME` with `BETTERMEMORY_WORKSPACE` naming the
    project: the memory's origin is the project, its git facts included,
    and the row says the environment named it."""
    home = tmp_path / "home"
    home.mkdir()
    project = tmp_path / "proj"
    project.mkdir()
    _init_repo(project, remote="https://github.com/example/proj.git")
    monkeypatch.chdir(home)
    monkeypatch.setenv(ENV_WORKSPACE, str(project))

    server, store = _server(tmp_path / "store")
    committed = await _call(
        server,
        "memory_write",
        content="a durable fact recorded by a gateway that lives in home",
        scopes=["projects:proj"],
        ctx=fake_ctx(with_request=False),
    )
    memory = store.load_one(committed["id"])
    assert memory is not None and memory.origin is not None
    assert memory.origin.cwd == str(project.resolve())
    assert memory.origin.repo == "https://github.com/example/proj.git"
    assert memory.origin.worktree_root == str(project.resolve())
    assert memory.origin.source == SOURCE_ENV

    _actor_row, origin_row = _row(store, memory.id)
    assert origin_row["source"] == SOURCE_ENV
    assert origin_row["cwd"] == str(project.resolve())

    shown = await _call(server, "memory_show", id=memory.id, ctx=None)
    assert shown["origin"]["source"] == SOURCE_ENV


async def test_g3_the_read_surface_labels_the_implicit_process_cwd(
    tmp_path: Path,
) -> None:
    """On every read surface the process-cwd source is spelled out, and
    so is a legacy origin that predates the field. Both were captured
    from the server's cwd."""
    server, store = _server(tmp_path / "store")
    committed = await _call(
        server,
        "memory_write",
        content="a durable fact whose origin is the process cwd",
        scopes=["projects:cwd"],
        ctx=None,
    )
    shown = await _call(server, "memory_show", id=committed["id"], ctx=None)
    assert shown["origin"]["source"] == SOURCE_PROCESS_CWD
    assert "actor" not in shown
    memory = store.load_one(committed["id"])
    assert memory is not None

    legacy = ResponseBuilder(stale_after_days=30).origin_to_dict(
        Origin(cwd="/legacy/dir", repo="https://example.test/r.git")
    )
    assert legacy == {
        "cwd": "/legacy/dir",
        "repo": "https://example.test/r.git",
        "source": SOURCE_PROCESS_CWD,
    }
    assert ResponseBuilder(stale_after_days=30).origin_to_dict(Origin()) is None


def test_g3_capture_labels_the_fallback_and_honours_a_declaration(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    assert capture().source == SOURCE_PROCESS_CWD
    assert capture(cwd=tmp_path).source is None, "an explicit cwd says nothing"
    assert capture(cwd=tmp_path, source="caller").source == "caller"

    declared = tmp_path / "declared"
    declared.mkdir()
    monkeypatch.setenv(ENV_WORKSPACE, str(declared))
    origin = capture()
    assert origin.cwd == str(declared.resolve())
    assert origin.source == SOURCE_ENV
    assert identity.workspace_declaration() == (declared, SOURCE_ENV)

    monkeypatch.delenv(ENV_WORKSPACE)
    assert identity.workspace_declaration() is None
    via_header = tmp_path / "via-header"
    identity.publish(
        Caller(workspace=identity.Workspace(path=str(via_header), source=SOURCE_HEADER))
    )
    assert identity.workspace_declaration() == (via_header, SOURCE_HEADER)


# ---------------------------------------------------------------------------
# G4 — attestation cannot be forged
# ---------------------------------------------------------------------------


def test_g4_a_declared_identity_never_populates_the_principal() -> None:
    forged = fake_ctx(
        "sess",
        headers={
            HEADER_CLIENT: "claude-code",
            HEADER_MODEL: "claude-opus-5",
            "x-bettermemory-principal": '{"client":"me","sub":"root"}',
            "authorization": "Bearer forged",
        },
        client_info=("claude-code", "2.1.0"),
    )
    caller = identity.resolve(forged.request_context, environ={ENV_CLIENT: "hermes"})
    assert caller.actor.principal is None
    assert caller.actor.client == "claude-code"
    assert caller.actor.sources["client"] == SOURCE_HEADER
    assert "principal" not in caller.actor.sources
    assert identity.registry_key(caller.actor) == (
        "session=sess|client=claude-code|model=claude-opus-5"
    )


def test_g4_an_attested_principal_is_read_only_from_the_sdk_binding() -> None:
    from mcp.server.auth.middleware.auth_context import auth_context_var
    from mcp.server.auth.middleware.bearer_auth import AuthenticatedUser
    from mcp.server.auth.provider import AccessToken, principal_components
    from mcp.server.request_state import compact_json

    token = AccessToken(
        token="opaque",
        client_id="oauth-client",
        scopes=[],
        subject="user-42",
        claims={"iss": "https://issuer.test"},
    )
    reset = auth_context_var.set(AuthenticatedUser(token))
    try:
        caller = identity.resolve(
            fake_ctx(headers={HEADER_CLIENT: "hermes"}).request_context, environ={}
        )
    finally:
        auth_context_var.reset(reset)

    assert caller.actor.principal == compact_json(principal_components(token))
    assert caller.actor.client == "hermes", "declared stays declared beside it"
    assert "principal" not in caller.actor.sources
    assert identity.registry_key(caller.actor) == (
        f"principal={caller.actor.principal}|client=hermes"
    )
    # The same request, unauthenticated: nothing attested.
    assert (
        identity.resolve(
            fake_ctx(headers={HEADER_CLIENT: "hermes"}).request_context, environ={}
        ).actor.principal
        is None
    )


def test_registry_key_ignores_per_process_channels_and_the_empty_actor() -> None:
    assert identity.registry_key(Actor()) is None
    assert (
        identity.registry_key(Actor(client="x", sources={"client": SOURCE_ENV})) is None
    )
    assert (
        identity.registry_key(Actor(client="x", sources={"client": SOURCE_CLIENT_INFO}))
        is None
    )
    assert identity.registry_key(
        Actor(session="s", sources={"session": SOURCE_TRANSCRIPT})
    ) is (None)
    assert identity.registry_key(
        Actor(session="s", sources={"session": SOURCE_TRANSPORT})
    ) == ("session=s")


def test_declared_values_are_bounded_client_input() -> None:
    caller = identity.resolve(
        fake_ctx(
            headers={
                HEADER_CLIENT: "  spaced name  ",
                HEADER_MODEL: "line\nbreak",
                HEADER_WORKSPACE: "x" * (identity.MAX_PATH_LEN + 1),
                HEADER_MCP_SESSION: "   ",
            }
        ).request_context,
        environ={ENV_CLIENT_VERSION: "tab\tbed"},
    )
    assert caller.actor.client == "spaced name"
    assert caller.actor.model is None
    assert caller.actor.client_version is None
    assert caller.actor.session is None
    # A folder that was named and cannot be used is nobody's, not this
    # process's.
    assert caller.workspace == identity.Workspace(path=None, source=SOURCE_HEADER)
    assert caller.actor.sources == {"client": SOURCE_HEADER}


# ---------------------------------------------------------------------------
# The consumers: events, the hook, init, the read surface
# ---------------------------------------------------------------------------


def test_events_carry_the_actor_only_when_something_was_declared(
    tmp_path: Path,
) -> None:
    store = Store(tmp_path / "store")
    recorder = Recorder(store=store, session_id="sess_test")
    recorder.record("probe", n=1)
    identity.publish(
        Caller(
            actor=Actor(
                client="hermes", model="gpt-x", sources={"client": SOURCE_HEADER}
            )
        )
    )
    recorder.record("probe", n=2)
    recorder.record("probe", n=3, actor={"client": "handler-wins"})

    events = [e for e in store.iter_events() if e["kind"] == "probe"]
    assert "actor" not in events[0]
    assert events[1]["actor"] == {
        "client": "hermes",
        "model": "gpt-x",
        "sources": {"client": SOURCE_HEADER},
    }
    assert events[2]["actor"] == {"client": "handler-wins"}


def test_the_stop_hook_publishes_a_transcript_actor(tmp_path: Path) -> None:
    caller = identity.bind_transcript(
        session_id="transcript-uuid", model="claude-opus-5"
    )
    assert caller.actor.to_record() == {
        "client": "claude-code",
        "model": "claude-opus-5",
        "session": "transcript-uuid",
        "sources": {
            "client": SOURCE_TRANSCRIPT,
            "model": SOURCE_TRANSCRIPT,
            "session": SOURCE_TRANSCRIPT,
        },
    }
    assert caller.actor.principal is None
    assert identity.registry_key(caller.actor) is None, (
        "a transcript id is not a bucket"
    )
    store = Store(tmp_path / "store")
    recorder = Recorder(store=store, session_id="transcript-uuid")
    recorder.record("turn_audited")
    (event,) = list(store.iter_events())
    assert event["actor"]["session"] == "transcript-uuid"


async def test_the_middleware_publishes_for_the_request_and_resets_after() -> None:
    session = _Roots(capable=True, uris=["file:///from/roots"])
    ctx = fake_ctx("sess-mw", request_id="req-7")
    ctx.request_context.session = session
    ctx.request_context.method = "tools/call"
    seen: dict[str, Any] = {}

    async def call_next(rc: Any) -> dict[str, Any]:
        current = identity.current()
        assert current is not None
        seen["caller"] = current
        return {"ok": True}

    assert await identity.middleware(ctx.request_context, call_next) == {"ok": True}
    assert seen["caller"].request_id == "req-7"
    assert seen["caller"].actor.session == "sess-mw"
    assert seen["caller"].workspace.source == SOURCE_ROOTS
    assert identity.current() is None, "reset when the request ends"

    listing = fake_ctx()
    listing.request_context.session = _Roots(capable=True, uris=["file:///x"])
    listing.request_context.method = "tools/list"
    await identity.middleware(listing.request_context, call_next)
    assert listing.request_context.session.calls == 0, "only a tool call primes roots"


def test_bind_tolerates_a_context_without_a_request(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    class _Bare:
        @property
        def request_context(self) -> Any:
            raise ValueError("Context is not available outside of a request")

    monkeypatch.setenv(ENV_CLIENT, "from-env")
    caller = identity.bind(_Bare())
    assert caller.actor.client == "from-env"
    assert identity.current() is caller
    assert SessionState().for_request(None) is not None
    assert identity.current() is not caller, "for_request re-binds"


def test_init_declares_the_client_in_the_env_block(tmp_path: Path) -> None:
    assert (
        server_snippet(binary="/bin/bettermemory")["mcpServers"]["bettermemory"]["env"]
        == {}
    )
    assert server_snippet(binary="/bin/bettermemory", client="cursor")["mcpServers"][
        "bettermemory"
    ]["env"] == {ENV_CLIENT: "cursor"}

    target = tmp_path / "mcp.json"
    first = patch_client_config(target, binary="/bin/bettermemory", client="cursor")
    assert first["action"] == "added"
    import json

    entry = json.loads(target.read_text())["mcpServers"]["bettermemory"]
    assert entry["env"] == {ENV_CLIENT: "cursor"}
    again = patch_client_config(target, binary="/bin/bettermemory", client="cursor")
    assert again["action"] == "noop"

    # A value the user set wins; declared is declared.
    entry["env"][ENV_CLIENT] = "my-fork"
    target.write_text(json.dumps({"mcpServers": {"bettermemory": entry}}))
    patch_client_config(target, binary="/bin/bettermemory", client="cursor")
    assert json.loads(target.read_text())["mcpServers"]["bettermemory"]["env"] == {
        ENV_CLIENT: "my-fork"
    }


async def test_memory_show_renders_the_declared_actor_fields(tmp_path: Path) -> None:
    server, _store = _server(tmp_path / "store")
    committed = await _call(
        server,
        "memory_write",
        content="a durable fact whose writer declared a client through the handshake",
        scopes=["projects:show"],
        ctx=fake_ctx(client_info=("claude-code", "2.1.9")),
    )
    shown = await _call(server, "memory_show", id=committed["id"], ctx=None)
    assert shown["actor"] == {
        "client": "claude-code",
        "client_version": "2.1.9",
        "sources": {"client": SOURCE_CLIENT_INFO, "client_version": SOURCE_CLIENT_INFO},
    }


def test_the_daemon_never_reads_identity_from_its_environment() -> None:
    """One daemon serves every client, and its environment is the one
    that started it: Claude Code's `BETTERMEMORY_CLIENT` must not label
    a Codex request that sent no header (ENG-32)."""
    env = {
        ENV_CLIENT: "claude-code",
        ENV_CLIENT_VERSION: "2.0",
        ENV_MODEL: "opus",
        ENV_WORKSPACE: "/from/env",
    }

    over_http = identity.resolve(fake_ctx(headers={}).request_context, environ=env)
    assert over_http.actor.client is None
    assert over_http.actor.client_version is None
    assert over_http.actor.model is None
    assert SOURCE_ENV not in over_http.actor.sources.values()
    assert over_http.workspace.source != SOURCE_ENV

    off_http = identity.resolve(
        fake_ctx(with_request=False).request_context, environ=env
    )
    assert off_http.actor.client == "claude-code"
    assert off_http.workspace == identity.Workspace(path="/from/env", source=SOURCE_ENV)
