"""`Store.episode_volume`, the size of the notes 8.x sessions left: what
`bettermemory stats` prints, and how much of it `episodes prune` would
collect. No session and no hook reads it: the count scans the table.
"""

from __future__ import annotations

import re
from datetime import timedelta
from pathlib import Path
from typing import Any

import pytest

from bettermemory.config import Config, StorageConfig
from bettermemory.events import Recorder
from bettermemory.models import utcnow
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import DEFAULT_EPISODE_TTL_DAYS, EpisodeVolume, Store

from ._mcp import call_tool as _mcp_call


@pytest.fixture
def server(store: Store) -> Any:
    cfg = Config(storage=StorageConfig(directory=str(store.path.parent)))
    state = SessionState()
    rec = Recorder(store=store, session_id=state.session_id)
    return build_server(config=cfg, store=store, state=state, recorder=rec)


async def _call(server: Any, name: str, **kwargs: Any) -> Any:
    return await _mcp_call(server, name, kwargs)


def _days_ago(days: int) -> Any:
    return utcnow() - timedelta(days=days)


def _stored_bytes(store: Store) -> int:
    """The gauge's own definition, computed from the rows: the UTF-8 size
    of every body and takeaway."""
    total = 0
    for sid in store.episode_session_ids():
        for episode in store.episodes_by_session(sid):
            total += len(episode.body.encode("utf-8"))
            total += len((episode.takeaway or "").encode("utf-8"))
    return total


# ---------------------------------------------------------------------------
# The gauge itself
# ---------------------------------------------------------------------------


def test_episode_volume_counts_sessions_episodes_and_bytes(store: Store) -> None:
    """`episode_volume()` reports the journal's real shape: sessions,
    episode rows, and their summed body and takeaway size."""
    store.write_episode(session_id="sess_a", body="first body")
    store.write_episode(session_id="sess_a", body="second body", takeaway="two")
    store.write_episode(session_id="sess_b", body="third body")

    vol = store.episode_volume()

    assert isinstance(vol, EpisodeVolume)
    assert vol.sessions == 2
    assert vol.episodes == 3
    assert vol.ttl_days == DEFAULT_EPISODE_TTL_DAYS
    assert _stored_bytes(store) > 0
    assert vol.bytes == _stored_bytes(store)


def test_episode_volume_is_all_zero_on_a_fresh_store(store: Store) -> None:
    """A store that never wrote an episode reports zeroes rather than
    crashing the whole health report on a fresh install."""
    vol = store.episode_volume()

    assert (vol.sessions, vol.episodes, vol.bytes, vol.prunable_sessions) == (
        0,
        0,
        0,
        0,
    )
    # Still self-describing: a consumer reading `prunable_sessions == 0`
    # needs to know which TTL produced that zero.
    assert vol.ttl_days == DEFAULT_EPISODE_TTL_DAYS


def test_prunable_sessions_predicts_exactly_what_prune_collects(
    store: Store,
) -> None:
    """The load-bearing parity: `prunable_sessions` is only useful if it
    agrees with the GC it is predicting.

    `episode_volume()` must not carry its own transcription of the TTL
    rule; that is how the CLI dry-run and the store drifted apart before,
    and a third copy for the health rollup would have made it worse.
    Seed the cases `prune_episode_sessions` distinguishes (fresh, past
    the TTL, a second past-TTL session), snapshot the prediction, then
    run the real prune and compare.
    """
    store.write_episode(session_id="sess_fresh", body="written just now")
    store.write_episode(session_id="sess_old_one", body="ancient", now=_days_ago(40))
    store.write_episode(
        session_id="sess_old_two", body="also ancient", now=_days_ago(99)
    )

    predicted_ids = set(store.prunable_episode_sessions())
    predicted_count = store.episode_volume().prunable_sessions

    assert predicted_count == len(predicted_ids)

    actually_pruned = set(store.prune_episode_sessions())

    assert predicted_ids == actually_pruned
    assert predicted_ids == {"sess_old_one", "sess_old_two"}
    assert store.episodes_by_session("sess_fresh")

    # And the gauge tracks the deletion: post-prune the store is two
    # sessions lighter with nothing left to collect.
    after = store.episode_volume()
    assert after.sessions == 1
    assert after.episodes == 1
    assert after.prunable_sessions == 0


def test_prunable_sessions_is_zero_for_a_non_positive_ttl(store: Store) -> None:
    """`prune_episode_sessions` early-returns [] for `ttl_days <= 0`: a
    non-positive TTL is a no-op, never "collect everything". The gauge
    mirrors that guard, or it would report a whole store as collectable
    while a real prune deletes nothing."""
    store.write_episode(session_id="sess_ancient", body="ancient", now=_days_ago(400))

    assert store.prunable_episode_sessions(ttl_days=0) == []
    assert store.episode_volume(ttl_days=0).prunable_sessions == 0
    assert store.prune_episode_sessions(ttl_days=0) == []
    assert store.episode_volume(ttl_days=30).prunable_sessions == 1


# ---------------------------------------------------------------------------
# "No new read on the hot path": the AC, proved two ways
# ---------------------------------------------------------------------------


def test_the_volume_gauge_has_exactly_one_call_site_in_the_package() -> None:
    """The call graph, pinned: `episode_volume()` is called by `stats` and
    nowhere else, so no handler, hook or CLI fast path can quietly acquire
    the read.

    `prunable_episode_sessions` is the shared TTL predicate: the store
    calls it from the gauge and from the prune it mirrors, and the
    episodes CLI from its dry run. None of those is a per-turn read.
    """
    src = Path(__file__).resolve().parents[1] / "src" / "bettermemory"
    volume_callers = set()
    predicate_callers = set()
    for path in src.rglob("*.py"):
        text = path.read_text(encoding="utf-8")
        rel = str(path.relative_to(src))
        # An attribute call, so `def episode_volume(` (the definition,
        # inside store_journal.py) does not register as a call site.
        if re.search(r"\.episode_volume\(", text):
            volume_callers.add(rel)
        if re.search(r"\.prunable_episode_sessions\(", text):
            predicate_callers.add(rel)

    assert volume_callers == {str(Path("cli") / "stats_cmd.py")}, (
        "Store.episode_volume() gained a call site outside the stats "
        f"command: {sorted(volume_callers)}. Every other surface pays this "
        "read per turn."
    )
    assert predicate_callers == {
        "store_journal.py",
        str(Path("cli") / "episodes.py"),
    }, (
        "the shared TTL predicate gained an unexpected caller: "
        f"{sorted(predicate_callers)}."
    )
