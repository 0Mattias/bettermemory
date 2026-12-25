"""Episode credential gate and the credential hints (9.0.0rc12).

- `episode(action="write")` runs the credential detector over body and
  takeaway and refuses a hit in memory_write's `credential_warning` shape,
  with no acknowledge flag: nothing is written, and the event names the
  kinds and the fields, never the value.
- The memory_write and memory_update credential hints no longer name the
  removed `sync` lane.

Fixture note: secret-SHAPED fixtures are assembled from fragments via
`_shaped(...)` so the complete token literal never appears in source (see
tests/test_credentials.py).
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from bettermemory.builder import build_server
from bettermemory.config import Config, StorageConfig
from bettermemory.events import Recorder
from bettermemory.log import CONTROL_KINDS
from bettermemory.session import SessionState
from bettermemory.store import MUTATION_KINDS, Store

from ._mcp import call_tool
from ._review_rows import FACTS
from .test_credentials import _AWS
from .test_membership_security import stand_in_checkout


def _shaped(*parts: str) -> str:
    """Join fragments into a secret-shaped value with no scannable literal."""
    return "".join(parts)


_GHO = _shaped("gho_", "1234567890abcdefABCDEF1234567890abcd")
_ASSIGNMENT = _shaped("password=", "Hunter2Abc9XyZ12Q")


def _raw_event_log(store: Store) -> str:
    """The telemetry rows' raw payload text, straight from the log table
    (the mutation rows carry committed bodies by design)."""
    return "".join(
        str(row["payload"])
        for row in store.conn.execute("SELECT kind, payload FROM log ORDER BY seq")
        if row["kind"] not in MUTATION_KINDS and row["kind"] not in CONTROL_KINDS
    )


def _rows(store: Store, kind: str) -> list[dict[str, Any]]:
    return [e for e in store.iter_events() if e.get("kind") == kind]


# ---------------------------------------------------------------------------
# episode(action="write") runs the credential gate
# ---------------------------------------------------------------------------


@pytest.fixture
def episode_server(
    memory_dir: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> tuple[Any, Store]:
    """A server whose recorder writes into the store's log, run from a
    checkout (an episode is homed to the caller's checkout)."""
    stand_in_checkout(tmp_path_factory.mktemp("checkout"), monkeypatch)
    store = Store(memory_dir)
    state = SessionState()
    server = build_server(
        config=Config(storage=StorageConfig(directory=str(memory_dir))),
        store=store,
        state=state,
        recorder=Recorder(store=store, session_id=state.session_id),
    )
    return server, store


# ---------------------------------------------------------------------------
# The credential hints name no sync lane
# ---------------------------------------------------------------------------


async def test_the_credential_hints_name_no_sync_lane(memory_dir: Path) -> None:
    store = Store(memory_dir)
    server = build_server(
        config=Config(storage=StorageConfig(directory=str(memory_dir))),
        store=store,
        state=SessionState(),
    )
    secret_body = f"The deploy key is {_AWS} on the runner."
    refused = await call_tool(
        server, "memory_write", {"content": secret_body, "scopes": ["tools"]}
    )
    assert refused["status"] == "credential_warning"
    written = await call_tool(
        server, "memory_write", {"content": FACTS[3], "scopes": ["tools"]}
    )
    edited = await call_tool(
        server, "memory_update", {"id": written["id"], "content": secret_body}
    )
    assert edited["status"] == "credential_warning"
    for hint in (refused["hint"], edited["hint"]):
        assert "sync" not in hint and "via git" not in hint
        assert hint.startswith("The ")
        assert "Describe the secret without embedding it" in hint
        assert "acknowledge_credential=True" in hint
