"""Integration tests for the credential gate in memory_write / memory_update.

Pins the contract end-to-end through the MCP tool surface: a secret-shaped
body returns `credential_warning` without persisting anything, the raw
secret never reaches the event log, `acknowledge_credential=True` overrides
(recording the kind, not the value), and the gate fires before the
durability gate — and can't be bypassed via memory_update.

Fixture note: secret-SHAPED fixtures are assembled from fragments via
`_shaped(...)` so the complete token literal never appears in source — a
credential gate's own fixtures otherwise trip push-protection secret
scanners and block the push (see tests/test_credentials.py).
"""

from __future__ import annotations
from ._mcp import call_tool as _mcp_call

from pathlib import Path
from typing import Any

import pytest

from bettermemory.config import Config, StorageConfig
from bettermemory.events import Recorder
from bettermemory.log import CONTROL_KINDS
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import MUTATION_KINDS, Store


def _shaped(*parts: str) -> str:
    """Join fragments into a secret-shaped value with no scannable literal."""
    return "".join(parts)


# Public AWS example key (a shape fixture, never a live credential) + the
# synthetic secrets these tests feed the gate — all fragment-assembled.
_AWS = _shaped("AKIA", "IOSFODNN7EXAMPLE")
_OPENAI = _shaped("sk-", "abcdEFGH1234ijklMNOP5678")
_ANTHROPIC = _shaped("sk-ant-", "api03-SUPERsecretVALUE0123456789abcd")
_GITHUB = _shaped("ghp_", "1234567890abcdefABCDEF1234567890abcd")


@pytest.fixture
def server_with_events(memory_dir: Path) -> tuple[Any, Store]:
    cfg = Config(storage=StorageConfig(directory=str(memory_dir)))
    state = SessionState()
    store = Store(memory_dir)
    rec = Recorder(store=store, session_id=state.session_id)
    server = build_server(
        config=cfg,
        store=store,
        state=state,
        recorder=rec,
    )
    return server, store


async def _call(server: Any, name: str, **kwargs: Any) -> Any:
    """Invoke a tool and return its structured payload.

    Delegates to `tests/_mcp.py`, which owns the SDK's return shape so
    the mcp 2.x port edits one function rather than forty-four.
    """
    return await _mcp_call(server, name, kwargs)


def _raw_event_log(store: Store) -> str:
    """The telemetry rows' raw payload text, straight from the log table:
    what the v8 tests read as the bytes of `.events*.jsonl`. The store's
    mutation rows carry committed bodies by design and are not the log
    this contract is about."""
    return "".join(
        str(row["payload"])
        for row in store.conn.execute("SELECT kind, payload FROM log ORDER BY seq")
        if row["kind"] not in MUTATION_KINDS and row["kind"] not in CONTROL_KINDS
    )


# ---------------------------------------------------------------------------
# Secret-shaped bodies are blocked by default
# ---------------------------------------------------------------------------


async def test_credential_body_returns_warning(
    server_with_events: tuple[Any, Store],
) -> None:
    server, _ = server_with_events
    res = await _call(
        server,
        "memory_write",
        content=f"My prod AWS access key is {_AWS}.",
        scopes=["infrastructure"],
    )
    assert res["status"] == "credential_warning"
    kinds = [m["kind"] for m in res["markers"]]
    assert "aws-access-key-id" in kinds


async def test_credential_warning_does_not_persist(
    server_with_events: tuple[Any, Store],
) -> None:
    server, store = server_with_events
    await _call(
        server,
        "memory_write",
        content=f"openai key {_OPENAI} for the bot",
        scopes=["tools"],
    )
    assert store.load_all() == []


async def test_warning_response_redacts_secret(
    server_with_events: tuple[Any, Store],
) -> None:
    server, _ = server_with_events
    res = await _call(
        server,
        "memory_write",
        content=f"prod key {_AWS} do not lose",
        scopes=["infrastructure"],
    )
    snippet = res["markers"][0]["snippet"]
    assert _AWS not in snippet
    assert "[redacted:aws-access-key-id]" in snippet


# ---------------------------------------------------------------------------
# The raw secret must never reach the event log
# ---------------------------------------------------------------------------


async def test_secret_never_written_to_event_log(
    server_with_events: tuple[Any, Store],
) -> None:
    """The strongest contract: the value the gate refused must not be
    recoverable from the event log, not in the warning event, not
    anywhere. We read the raw payload text, not the parsed events."""
    server, store = server_with_events
    secret = _ANTHROPIC
    await _call(
        server,
        "memory_write",
        content=f"anthropic key {secret} for prod",
        scopes=["tools"],
    )
    # Override path: even when committed, the value must stay out of the log.
    await _call(
        server,
        "memory_write",
        content=f"documented example key {secret}",
        scopes=["tools"],
        acknowledge_credential=True,
    )
    raw = _raw_event_log(store)
    assert secret not in raw
    # The kind, however, is logged so override-rate analytics works.
    assert "openai-anthropic-key" in raw


# ---------------------------------------------------------------------------
# Override path
# ---------------------------------------------------------------------------


async def test_acknowledge_credential_commits(
    server_with_events: tuple[Any, Store],
) -> None:
    server, _ = server_with_events
    res = await _call(
        server,
        "memory_write",
        content=f"The AWS docs use the example key {_AWS} in their tutorial.",
        scopes=["reference"],
        acknowledge_credential=True,
    )
    assert res["status"] == "committed"


async def test_acknowledge_credential_records_kinds(
    server_with_events: tuple[Any, Store],
) -> None:
    server, store = server_with_events
    await _call(
        server,
        "memory_write",
        content=f"example key {_AWS} from the public AWS tutorial",
        scopes=["reference"],
        acknowledge_credential=True,
    )
    write_events = [e for e in store.iter_events() if e["kind"] == "write"]
    assert write_events
    e = write_events[-1]
    assert e["status"] == "committed"
    assert "aws-access-key-id" in e.get("credentials_acknowledged", [])


async def test_clean_body_records_empty_credentials_acknowledged(
    server_with_events: tuple[Any, Store],
) -> None:
    server, store = server_with_events
    await _call(
        server,
        "memory_write",
        content="The auth service uses JWT with rotating refresh tokens.",
        scopes=["projects:auth"],
    )
    write_events = [e for e in store.iter_events() if e["kind"] == "write"]
    assert write_events[-1]["status"] == "committed"
    assert write_events[-1]["credentials_acknowledged"] == []


# ---------------------------------------------------------------------------
# Ordering: credential fires before durability
# ---------------------------------------------------------------------------


async def test_credential_fires_before_durability(
    server_with_events: tuple[Any, Store],
) -> None:
    """A body with BOTH a secret and a transient marker returns
    credential_warning — the higher-severity refusal wins."""
    server, _ = server_with_events
    res = await _call(
        server,
        "memory_write",
        content=f"Currently the prod key is {_AWS}.",
        scopes=["infrastructure"],
    )
    assert res["status"] == "credential_warning"


async def test_acknowledged_credential_still_hits_durability(
    server_with_events: tuple[Any, Store],
) -> None:
    """Once acknowledge_credential passes the credential gate, the durability
    gate runs normally — a body that is also transient still warns."""
    server, _ = server_with_events
    res = await _call(
        server,
        "memory_write",
        content=f"Currently the example key is {_AWS}.",
        scopes=["infrastructure"],
        acknowledge_credential=True,
    )
    assert res["status"] == "transient_warning"


# ---------------------------------------------------------------------------
# Telemetry of the warning itself
# ---------------------------------------------------------------------------


async def test_credential_warning_logs_event_with_kinds(
    server_with_events: tuple[Any, Store],
) -> None:
    server, store = server_with_events
    await _call(
        server,
        "memory_write",
        content=f"prod key {_AWS}",
        scopes=["infrastructure"],
    )
    write_events = [e for e in store.iter_events() if e["kind"] == "write"]
    assert len(write_events) == 1
    e = write_events[0]
    assert e["status"] == "credential_warning"
    assert "aws-access-key-id" in e["credential_kinds"]


# ---------------------------------------------------------------------------
# memory_update must not bypass the gate (review finding #7)
# ---------------------------------------------------------------------------


async def test_update_body_with_credential_warns_and_does_not_persist(
    server_with_events: tuple[Any, Store],
) -> None:
    """A secret can't be smuggled into the store by EDITING a memory: a body
    update that introduces a secret returns credential_warning and the stored
    body is unchanged."""
    server, _ = server_with_events
    created = await _call(
        server,
        "memory_write",
        content="The auth service uses JWT with rotating refresh tokens.",
        scopes=["projects:auth"],
    )
    mid = created["id"]
    upd = await _call(
        server,
        "memory_update",
        id=mid,
        content=f"the prod key is {_AWS}",
    )
    assert upd["status"] == "credential_warning"
    assert "aws-access-key-id" in [m["kind"] for m in upd["markers"]]
    # The stored body must be unchanged — nothing persisted.
    shown = await _call(server, "memory_show", id=mid)
    assert _AWS not in shown["body"]
    assert "rotating refresh tokens" in shown["body"]


async def test_update_secret_never_in_event_log(
    server_with_events: tuple[Any, Store],
) -> None:
    server, store = server_with_events
    created = await _call(
        server, "memory_write", content="auth notes.", scopes=["projects:auth"]
    )
    secret = _GITHUB
    await _call(server, "memory_update", id=created["id"], content=f"token {secret}")
    raw = _raw_event_log(store)
    assert secret not in raw
    assert "github-token" in raw


async def test_update_acknowledge_credential_commits(
    server_with_events: tuple[Any, Store],
) -> None:
    server, _ = server_with_events
    created = await _call(
        server, "memory_write", content="aws docs notes.", scopes=["reference"]
    )
    upd = await _call(
        server,
        "memory_update",
        id=created["id"],
        content=f"The public AWS tutorial uses {_AWS} as its example.",
        acknowledge_credential=True,
    )
    assert upd["status"] == "committed"


async def test_update_acknowledge_credential_records_kinds(
    server_with_events: tuple[Any, Store],
) -> None:
    """The override marker is auditable on the UPDATE surface too. An
    acknowledged body edit must record the detector KIND on the update
    success event (never the value), exactly as the write path does
    (write.py). Without it the too-loose-detector override-rate signal
    and a forensic `grep credentials_acknowledged` sweep silently miss
    every secret introduced by EDIT rather than by write."""
    server, store = server_with_events
    created = await _call(
        server, "memory_write", content="aws docs notes.", scopes=["reference"]
    )
    upd = await _call(
        server,
        "memory_update",
        id=created["id"],
        content=f"The public AWS tutorial uses {_AWS} as its example.",
        acknowledge_credential=True,
    )
    assert upd["status"] == "committed"
    # The committed update event (it carries `fields`, unlike the
    # credential_warning / stale short-circuits) must log the acknowledged
    # detector kind so override-rate analytics covers the edit surface.
    committed = [
        e for e in store.iter_events() if e["kind"] == "update" and e.get("fields")
    ]
    assert committed, "no committed update event recorded"
    assert "aws-access-key-id" in committed[-1].get("credentials_acknowledged", [])
    # ...and the raw secret must never reach the event log — kind only.
    raw = _raw_event_log(store)
    assert _AWS not in raw


# ---------------------------------------------------------------------------
# memory_remove: the tombstone's reason is gated like a body (main b03e46d0)
# ---------------------------------------------------------------------------


async def test_remove_reason_with_credential_warns_and_removes_nothing(
    server_with_events: tuple[Any, Store],
) -> None:
    """The reason is kept in the tombstone and read back in every later
    `removed_matches`, so a secret in it leaks as one in a body would. The
    removal is refused before the store is touched, and neither the warning
    nor the event log carries the value."""
    server, store = server_with_events
    created = await _call(
        server, "memory_write", content="deploy notes.", scopes=["reference"]
    )
    res = await _call(
        server,
        "memory_remove",
        id=created["id"],
        reason=f"rotated; the old key was {_AWS}",
        restorable=True,
    )
    assert res["status"] == "credential_warning"
    assert [m["kind"] for m in res["markers"]] == ["aws-access-key-id"]
    assert _AWS not in str(res)
    assert store.has_memory(created["id"]), "the memory stays active"
    assert list(store.iter_tombstones()) == []
    removes = [e for e in store.iter_events() if e["kind"] == "remove"]
    assert len(removes) == 1
    assert removes[0]["status"] == "credential_warning"
    assert removes[0]["credential_kinds"] == ["aws-access-key-id"]
    assert "reason" not in removes[0]
    assert _AWS not in _raw_event_log(store)


async def test_remove_acknowledge_credential_tombstones_and_records_kinds(
    server_with_events: tuple[Any, Store],
) -> None:
    server, store = server_with_events
    created = await _call(
        server, "memory_write", content="aws docs notes.", scopes=["reference"]
    )
    reason = f"superseded; the tutorial's example key {_AWS} moved"
    res = await _call(
        server,
        "memory_remove",
        id=created["id"],
        reason=reason,
        acknowledge_credential=True,
        restorable=True,
    )
    assert res["removed"] == created["id"]
    assert store.get_tombstone(created["id"]).removed_reason == reason
    (event,) = [e for e in store.iter_events() if e["kind"] == "remove"]
    assert event["credentials_acknowledged"] == ["aws-access-key-id"]
    # The tombstone keeps the acknowledged value; the event log does not.
    assert event["reason"] == (
        "superseded; the tutorial's example key [redacted:aws-access-key-id] moved"
    )
    assert _AWS not in _raw_event_log(store)


async def test_remove_clean_reason_is_unchanged(
    server_with_events: tuple[Any, Store],
) -> None:
    server, store = server_with_events
    created = await _call(
        server, "memory_write", content="stale notes.", scopes=["reference"]
    )
    res = await _call(
        server, "memory_remove", id=created["id"], reason="stale", restorable=True
    )
    assert res["removed"] == created["id"]
    (event,) = [e for e in store.iter_events() if e["kind"] == "remove"]
    assert event["reason"] == "stale"
    assert "credentials_acknowledged" not in event
