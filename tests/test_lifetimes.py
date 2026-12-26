"""How long a memory keeps coming up by itself (`lifetimes`, ENG-408).

A rule comes up until it is replaced, a fact for 90 days, a hunch for 30
and a ``key:`` slot's value for 14, each counted from its last change or
use. Pinned here: each kind's boundary, what renews a memory and what does
not, that the user's own words and the rules never lapse, that the prompt
recall and the Stop's audit leave a lapsed memory out before they rank,
and that a search still finds it, with nothing written or removed.
"""

from __future__ import annotations

import shutil
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any
from unittest import mock

import pytest
from hypothesis import given, strategies as st

from bettermemory import log, recall_settle, standing
from bettermemory.config import Config, StorageConfig, TelemetryConfig
from bettermemory.events import Recorder
from bettermemory.handlers.search import POOL_SIZE, resolve_search_pool
from bettermemory.hook import run_audit
from bettermemory.lifetimes import (
    FACT_DAYS,
    HUNCH_DAYS,
    STATE_DAYS,
    has_lapsed,
    key_of,
    lapsed_ids,
    lifetime_days,
)
from bettermemory.migrate_v8 import migrate
from bettermemory.models import Category, Confidence, Memory, Source, generate_ulid
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import STORE_FILENAME, Store
from bettermemory.time_utils import isoformat_utc

from ._mcp import call_tool as _mcp_call
from .test_migrate_v8 import FIXTURE_DIR, MANIFEST
from .test_recall_prompt import BODY, QUERY, PromptWorld

NOW = datetime(2026, 12, 23, 12, 0, tzinfo=timezone.utc)
SECOND = timedelta(seconds=1)
RULING = "Ruling: the tag waits for the owner."


def _memory(
    days: float = 0,
    *,
    category: Category | None = None,
    source: Source = Source.INFERRED,
    scopes: list[str] | None = None,
    body: str = BODY,
    **fields: Any,
) -> Memory:
    """A record last changed `days` before NOW."""
    at = NOW - timedelta(days=days)
    return Memory(
        id=generate_ulid(),
        created=at,
        updated=at,
        scopes=scopes or ["infra"],
        confidence=Confidence.MEDIUM,
        source=source,
        body=body,
        category=category,
        **fields,
    )


@pytest.fixture
def store(tmp_path: Path) -> Store:
    return Store(tmp_path / "memories")


def _put(store: Store, days: float, **kw: Any) -> Memory:
    return store.put_memory(_memory(days, **kw))


def _lapsed(store: Store, *memories: Memory, now: datetime = NOW) -> set[str]:
    return lapsed_ids(store, store.load_many([m.id for m in memories]), now=now)


def _record(
    store: Store,
    kind: str,
    *,
    at: datetime = NOW,
    telemetry: bool = True,
    **fields: Any,
) -> None:
    """One log row of `kind`, recorded at `at`."""
    with mock.patch.object(log, "_utcnow_iso", return_value=isoformat_utc(at)):
        Recorder(store=store, session_id="sess_test", enabled=telemetry).record(
            kind, **fields
        )


# ---------------------------------------------------------------------------
# Each kind's end
# ---------------------------------------------------------------------------

KINDS: list[tuple[dict[str, Any], int]] = [
    ({}, FACT_DAYS),
    ({"category": Category.FACT}, FACT_DAYS),
    ({"category": Category.USER_INFERENCE}, FACT_DAYS),
    ({"category": Category.HUNCH}, HUNCH_DAYS),
    ({"category": Category.HUNCH, "scopes": ["key:deploy"]}, HUNCH_DAYS),
    ({"scopes": ["infra", "key:deploy"]}, STATE_DAYS),
]


def test_the_four_lifetimes() -> None:
    assert (FACT_DAYS, HUNCH_DAYS, STATE_DAYS) == (90, 30, 14)


@pytest.mark.parametrize("fields, days", KINDS)
def test_a_memory_lapses_a_moment_past_its_lifetime(
    store: Store, fields: dict[str, Any], days: int
) -> None:
    memory = _put(store, days, **fields)
    assert _lapsed(store, memory) == set()
    assert _lapsed(store, memory, now=NOW + SECOND) == {memory.id}


@pytest.mark.parametrize(
    "scopes, key",
    [
        ([], None),
        (["infra"], None),
        (["key:"], None),
        (["key:", "key:b"], "b"),
        (["infra", "key:a", "key:b"], "a"),
        (["key:a:b"], "a:b"),
        (["keys:a"], None),
    ],
)
def test_the_slot_a_records_scopes_name(scopes: list[str], key: str | None) -> None:
    assert key_of(scopes) == key


# ---------------------------------------------------------------------------
# What never lapses
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("source", [Source.EXPLICIT, Source.CORRECTION])
@pytest.mark.parametrize("category", [None, *Category])
@pytest.mark.parametrize("scopes", [["infra"], ["key:deploy"]])
def test_the_users_own_words_never_lapse(
    source: Source, category: Category | None, scopes: list[str]
) -> None:
    memory = _memory(10_000, source=source, category=category, scopes=scopes)
    assert lifetime_days(memory) is None
    assert not has_lapsed(memory, answer=0.0, last_used=None, now=NOW)


def test_a_rule_never_lapses(store: Store) -> None:
    answered = _put(store, 0)
    store.put_standing(answered.id, standing.answer_of(0.9, "asked"))
    ambient = _put(store, 0, category=Category.AMBIENT)
    reads_as_one = _put(store, 0, body=RULING)
    late = NOW + timedelta(days=10_000)
    assert _lapsed(store, answered, ambient, reads_as_one, now=late) == set()


def test_an_answer_wins_over_the_words(store: Store) -> None:
    """Answered as no rule, a record that reads as one lapses as a fact."""
    memory = _put(store, FACT_DAYS + 1, body=RULING)
    assert _lapsed(store, memory) == set()
    store.put_standing(memory.id, standing.answer_of(0.0, "asked"))
    assert _lapsed(store, memory) == {memory.id}


def test_an_answer_for_an_earlier_body_is_none(store: Store) -> None:
    memory = _put(store, FACT_DAYS + 1)
    store.put_standing(memory.id, standing.answer_of(0.9, "asked"))
    assert _lapsed(store, memory) == set()
    edited = store.put_memory(memory.model_copy(update={"body": f"{BODY}, weekly"}))
    assert _lapsed(store, edited) == {memory.id}


# ---------------------------------------------------------------------------
# What renews
# ---------------------------------------------------------------------------


#: The first moment of the day `NOW` is in.
MORNING = NOW.replace(hour=0)


@pytest.mark.parametrize(
    "field, first",
    [("updated", NOW), ("last_verified_at", MORNING), ("last_corroborated", MORNING)],
)
def test_a_date_on_the_record_renews(field: str, first: datetime) -> None:
    """Of a check and a recurrence the whole day counts, as the owner's other
    devices hear of them."""
    cutoff = first - timedelta(days=FACT_DAYS)
    for at, lapsed in ((cutoff, False), (cutoff - SECOND, True)):
        memory = _memory(400).model_copy(update={field: at})
        assert has_lapsed(memory, answer=None, last_used=None, now=NOW) is lapsed


def test_a_recurrence_renews(store: Store) -> None:
    memory = _put(store, 400)
    store.record_corroboration(memory.id, session="sess_a")
    assert _lapsed(store, memory, now=datetime.now(timezone.utc)) == set()


@pytest.mark.parametrize("telemetry", [True, False])
@pytest.mark.parametrize(
    "kind, fields, renews",
    [
        ("show", {}, True),
        ("use", {"outcome": "applied"}, True),
        ("use", {"outcome": "applied", "attribution": "hook", "auto": False}, True),
        ("use", {"outcome": "corrected"}, True),
        ("use", {"outcome": "ignored"}, False),
        ("use", {"outcome": "unused"}, False),
        ("use", {"outcome": "contradicted"}, False),
        # The server's own row for a hit nobody settled.
        ("use", {"outcome": "applied", "auto": True, "attribution": "auto"}, False),
        ("search", {}, False),
        ("session_brief", {}, False),
        ("prompt_recall", {}, False),
    ],
)
def test_what_the_log_says_renews(
    store: Store, kind: str, fields: dict[str, Any], renews: bool, telemetry: bool
) -> None:
    """The rows are read with telemetry off too: `show` and `use` keep the
    fields the clock needs."""
    memory = _put(store, FACT_DAYS + 5)
    other = _put(store, FACT_DAYS + 5)
    names: dict[str, dict[str, Any]] = {
        "show": {"id": memory.id},
        "use": {"ids": [memory.id]},
        "search": {"returned": [memory.id]},
        "session_brief": {"ids": [memory.id]},
        "prompt_recall": {"shown_ids": [memory.id]},
    }
    _record(store, kind, telemetry=telemetry, **names[kind], **fields)
    expected = {other.id} if renews else {memory.id, other.id}
    assert _lapsed(store, memory, other) == expected


def test_a_use_renews_for_one_lifetime(store: Store) -> None:
    memory = _put(store, 400)
    _record(store, "show", id=memory.id)
    end = MORNING + timedelta(days=FACT_DAYS + 1)
    assert _lapsed(store, memory, now=end - SECOND) == set()
    assert _lapsed(store, memory, now=end) == {memory.id}


def test_a_use_on_another_device_renews(store: Store) -> None:
    """The row a sync writes for it says the day, whenever it came. The latest
    day counts, and what is no day does not."""
    memory = _put(store, 400)
    row = {"id": memory.id}
    late = NOW + timedelta(days=50)
    for day in ("2026-12-20", "2026-12-01", "soon"):
        with (
            mock.patch.object(log, "_utcnow_iso", return_value=isoformat_utc(late)),
            store._transaction() as tx,
        ):
            store._append(tx, "renewed", {**row, "day": day}, session="sync:desk")
    if_used = datetime(2026, 12, 20, tzinfo=timezone.utc) + timedelta(days=FACT_DAYS)
    end = if_used + timedelta(days=1)
    assert _lapsed(store, memory, now=end - SECOND) == set()
    assert _lapsed(store, memory, now=end) == {memory.id}
    assert "renewed" not in {event["kind"] for event in store.iter_events()}
    store.forget([memory.id])
    kept = store._conn.execute("SELECT payload FROM log WHERE kind = 'renewed'")
    assert not any(memory.id in str(said[0]) for said in kept)


def test_a_use_on_the_day_of_a_change_adds_nothing() -> None:
    """The other devices know when it was changed, and hear of no such use."""
    memory = _memory(FACT_DAYS)
    used = memory.updated + timedelta(hours=11)
    assert has_lapsed(memory, answer=None, last_used=used, now=NOW + SECOND)


def test_each_record_is_measured_against_its_own_lifetime(store: Store) -> None:
    """One read of the log serves records of several lifetimes."""
    slot = _put(store, 400, scopes=["key:deploy"])
    fact = _put(store, 400)
    used = NOW - timedelta(days=STATE_DAYS + 5)
    _record(store, "use", at=used, ids=[slot.id, fact.id], outcome="applied")
    assert _lapsed(store, slot, fact) == {slot.id}


class _Tools:
    """The served tools over one store."""

    def __init__(self, store: Store, directory: Path, telemetry: bool) -> None:
        config = Config(
            storage=StorageConfig(directory=str(directory)),
            telemetry=TelemetryConfig(enabled=telemetry),
        )
        self.server = build_server(config=config, store=store, state=SessionState())

    async def __call__(self, name: str, **kwargs: Any) -> Any:
        res = await _mcp_call(self.server, name, kwargs)
        return res.get("result", res) if isinstance(res, dict) else res


def _backdate(store: Store, memory_id: str, days: float) -> Memory:
    """The stored record as it stands had it last changed `days` ago."""
    at = datetime.now(timezone.utc) - timedelta(days=days)
    memory = store.load_one(memory_id)
    return store.put_memory(memory.model_copy(update={"created": at, "updated": at}))


@pytest.mark.parametrize("telemetry", [True, False])
@pytest.mark.parametrize(
    "tool, arguments, renews",
    [
        ("memory_show", {}, True),
        ("memory_update", {"confidence": "high"}, True),
        ("memory_verify", {}, True),
        ("memory_search", {"query": QUERY}, False),
        ("memory_search", {"query": QUERY, "expand_top": True}, False),
    ],
)
async def test_the_tools_that_renew(
    store: Store,
    tmp_path: Path,
    tool: str,
    arguments: dict[str, Any],
    renews: bool,
    telemetry: bool,
) -> None:
    tools = _Tools(store, tmp_path / "memories", telemetry)
    written = await tools("memory_write", content=BODY, scopes=["infra"])
    memory = _backdate(store, written["id"], 400)
    named = {} if tool == "memory_search" else {"id": memory.id}
    answer = await tools(tool, **named, **arguments)
    if tool == "memory_search":
        assert [hit["id"] for hit in answer] == [memory.id]
    now = datetime.now(timezone.utc)
    assert _lapsed(store, memory, now=now) == (set() if renews else {memory.id})


# ---------------------------------------------------------------------------
# What it costs and what it leaves
# ---------------------------------------------------------------------------


def test_nothing_is_read_where_nothing_is_due() -> None:
    class NoStore:
        def __getattr__(self, name: str) -> Any:
            raise AssertionError(f"the store was read: {name}")

    memories = [
        _memory(FACT_DAYS),
        _memory(HUNCH_DAYS, category=Category.HUNCH),
        _memory(400, category=Category.AMBIENT),
        _memory(400, source=Source.EXPLICIT),
    ]
    assert lapsed_ids(NoStore(), memories, now=NOW) == set()  # type: ignore[arg-type]


def test_the_log_is_not_read_for_rules(
    store: Store, monkeypatch: pytest.MonkeyPatch
) -> None:
    memory = _put(store, 400, body=RULING)
    monkeypatch.setattr(
        Store, "renewed_at", lambda *_a, **_k: pytest.fail("the log was read")
    )
    assert _lapsed(store, memory) == set()


def _state(store: Store) -> list[Any]:
    rows = [dict(e) for e in store.iter_events()]
    return [sorted(store.load_all(), key=lambda m: m.id), rows]


def test_lapsing_writes_nothing(store: Store) -> None:
    memory = _put(store, 400)
    before = _state(store)
    assert _lapsed(store, memory) == {memory.id}
    assert _state(store) == before


_DAYS = st.one_of(st.none(), st.integers(min_value=0, max_value=200))


@given(
    changed=st.integers(min_value=0, max_value=200),
    verified=_DAYS,
    recurred=_DAYS,
    used=_DAYS,
    kind=st.sampled_from(KINDS),
)
def test_the_newest_date_decides(
    changed: int,
    verified: int | None,
    recurred: int | None,
    used: int | None,
    kind: tuple[dict[str, Any], int],
) -> None:
    fields, days = kind

    def ago(count: int | None) -> datetime | None:
        return None if count is None else NOW - timedelta(days=count)

    memory = _memory(
        changed,
        last_verified_at=ago(verified),
        last_corroborated=ago(recurred),
        **fields,
    )
    newest = min(d for d in (changed, verified, recurred, used) if d is not None)
    lapsed = has_lapsed(memory, answer=None, last_used=ago(used), now=NOW)
    assert lapsed is (newest > days)


# ---------------------------------------------------------------------------
# The prompt recall
# ---------------------------------------------------------------------------


class World(PromptWorld):
    """`PromptWorld` whose memories are an agent's, `days` old."""

    def aged(self, days: float, body: str = BODY, **kw: Any) -> Memory:
        written = self.write(body, **kw)
        at = datetime.now(timezone.utc) - timedelta(days=days)
        return self.store.put_memory(
            written.model_copy(
                update={"created": at, "updated": at, "source": Source.INFERRED}
            )
        )

    def held(self) -> list[dict[str, Any]]:
        return [e for e in self.store.iter_events() if e["kind"] == "recall_held"]


@pytest.fixture
def world(tmp_path: Path) -> World:
    return World(tmp_path)


@pytest.mark.parametrize("mode", ["project", "everywhere"])
def test_the_recall_delivers_no_lapsed_memory(world: World, mode: str) -> None:
    world.config.behavior.prompt_recall = mode
    world.aged(FACT_DAYS + 1)
    assert world.recall().stdout == ""
    assert world.held()[-1]["cause"] == "no_signal"
    live = world.aged(FACT_DAYS - 1)
    assert world.recall().ids == (live.id,)


def test_a_lapsed_memory_takes_no_live_ones_place(world: World) -> None:
    """Three lapsed records rank above three live ones for the prompt."""
    for i in range(3):
        world.aged(FACT_DAYS + 1, f"backup strategy {i}")
    live = {
        world.aged(1, f"{BODY}, and more words to rank it lower, note {i}").id
        for i in range(3)
    }
    assert set(world.recall().ids) == live


@pytest.mark.parametrize("telemetry", [True, False])
async def test_memory_show_brings_a_lapsed_memory_back(
    world: World, telemetry: bool
) -> None:
    memory = world.aged(400)
    tools = _Tools(world.store, world.store_dir, telemetry)
    # Two days on, past the cooldown the tools' own rows open.
    later = datetime.now(timezone.utc) + timedelta(days=2)
    found = await tools("memory_search", query=QUERY, auto_scope=False)
    assert [hit["id"] for hit in found] == [memory.id]
    assert world.recall(session_id="one", now=later).ids == ()
    await tools("memory_show", id=memory.id)
    assert world.recall(session_id="two", now=later).ids == (memory.id,)


def test_a_lapsed_head_holds_the_slot(world: World) -> None:
    """A live hit whose head has lapsed: neither the replaced value nor the
    lapsed one is delivered."""
    old = world.aged(1)
    # The head shares no word with the prompt, so it is not ranked.
    head = world.aged(
        FACT_DAYS + 1,
        "snapshots go to the vault nightly",
        links=[{"type": "supersedes", "target_id": old.id}],
    )
    assert world.recall(session_id="one").ids == ()
    row = world.held()[-1]
    assert (row["cause"], row["held"]) == (
        "every_hit_held",
        [{"id": old.id, "reason": "lapsed"}],
    )
    _record(
        world.store,
        "use",
        at=datetime.now(timezone.utc) - timedelta(days=2),
        ids=[head.id],
        outcome="applied",
    )
    assert world.recall(session_id="two").ids == (head.id,)


def test_live_memories_below_a_pool_of_lapsed_ones_are_reached(
    world: World, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The lapsed records fill the first pool; the wider draw finds the
    live one."""
    dense = "backup strategy " * 6
    for i in range(POOL_SIZE + 10):
        world.aged(FACT_DAYS + 1, f"{dense} filler-{i}")
    live = world.aged(1, "backup strategy " + " ".join(f"pad{j}" for j in range(200)))
    pool = resolve_search_pool(world.store, QUERY)
    assert pool.more and live.id not in {m.id for m in pool.memories}
    assert world.recall(session_id="one").ids == (live.id,)

    sizes: list[int] = []

    def spy(*args: Any, **kw: Any) -> Any:
        sizes.append(kw["size"])
        return resolve_search_pool(*args, **kw)

    monkeypatch.setattr("bettermemory.handlers.search.resolve_search_pool", spy)
    world.recall(session_id="two")
    assert sizes == [POOL_SIZE, recall_settle._WIDE_POOL]


# ---------------------------------------------------------------------------
# The Stop's audit
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("days, verdict", [(1, "miss"), (FACT_DAYS + 1, "no_signal")])
def test_a_lapsed_memory_is_no_miss(world: World, days: int, verdict: str) -> None:
    memory = world.aged(days, home=world.global_home())
    answer = run_audit(
        user_message=BODY,
        assistant_response=None,
        session_id="transcript-stop",
        config=world.config,
        store=world.store,
        cwd=world.worktree,
    )
    assert answer["verdict"] == verdict, answer
    missed = [e for e in world.store.iter_events() if e["kind"] == "search_miss"]
    assert [m["top_hits"][0]["id"] for m in missed] == (
        [memory.id] if verdict == "miss" else []
    )


# ---------------------------------------------------------------------------
# A store imported from version 8
# ---------------------------------------------------------------------------


def test_an_imported_stores_old_facts_lapse_and_are_all_kept(tmp_path: Path) -> None:
    """A fact 8.x stored as inferred lapses by its own dates. One it stored
    as the user's words does not: 8.x gave that label to a write that named
    no source as well, and the record does not say which it was."""
    source = tmp_path / "v8"
    shutil.copytree(FIXTURE_DIR / "store", source, symlinks=True)
    plain = source / MANIFEST["memories"]["plain"]["filename"]
    text = plain.read_text(encoding="utf-8")
    plain.write_text(
        text.replace("source: explicit-statement", "source: inferred"),
        encoding="utf-8",
    )
    path = tmp_path / "v9" / STORE_FILENAME
    migrate(source, path, keys_dir=tmp_path / "keys")
    with Store.open(path, keys_dir=tmp_path / "keys", allow_rekey=False) as store:
        memories = store.load_all()
        by_name = {name: row["id"] for name, row in MANIFEST["memories"].items()}
        late = NOW + timedelta(days=400)
        assert lapsed_ids(store, memories, now=late) == {
            by_name["plain"],
            by_name["full"],
        }
        assert store.load_all() == memories
        for memory in memories:
            found = resolve_search_pool(store, memory.body, hunches=True).memories
            assert memory.id in {m.id for m in found}
