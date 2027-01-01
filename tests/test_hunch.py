"""A hunch: a half-formed thought or an open question, kept apart from
what the store holds as a claim.

`category="hunch"` is the fourth `models.Category`. What is pinned here:

* a write files one and memory_show names its category;
* a search returns it with `category` on the hit, the one category a hit
  names, and a fact's hit carries no such key;
* no pool but memory_search's holds one (`resolve_search_pool`), so the
  hooks, the write review's related statements and the rule check never
  read it;
* a search returns it at any age;
* it is never standing, whatever its answer;
* it takes nothing out of force: a declared `supersedes` is refused on the
  write and on an update, and the cue code that links a fact to the fact
  it replaces is not read for it;
* `memory_update(category="fact")` confirms it, `memory_remove` drops it,
  and no update makes a stored record a hunch.
"""

from __future__ import annotations

from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory import standing
from bettermemory.config import Config, StorageConfig
from bettermemory.handlers.search import resolve_search_pool
from bettermemory.models import Category, LinkType, Memory
from bettermemory.review import related_for
from bettermemory.search import search
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store

from ._mcp import call_tool as _mcp_call


@pytest.fixture
def memory_dir(tmp_path: Path) -> Path:
    return tmp_path / "memories"


@pytest.fixture
def store(memory_dir: Path) -> Store:
    return Store(memory_dir)


@pytest.fixture
def config(memory_dir: Path) -> Config:
    return Config(storage=StorageConfig(directory=str(memory_dir)))


@pytest.fixture
def server(config: Config, store: Store) -> Any:
    return build_server(config=config, store=store, state=SessionState())


async def _call(server: Any, name: str, **kwargs: Any) -> Any:
    res = await _mcp_call(server, name, kwargs)
    return res.get("result", res) if isinstance(res, dict) and "result" in res else res


FACT = "The staging database listens on port 6543 behind the pgbouncer pool."
HUNCH = "The nightly export may be what holds the staging database lock at 02:00."
QUERY = "staging database"


async def _write(server: Any, content: str, **kwargs: Any) -> str:
    written = await _call(
        server, "memory_write", content=content, scopes=["infra"], **kwargs
    )
    assert written["status"] == "committed", written
    return str(written["id"])


def _age(store: Store, memory_id: str, days: float) -> Memory:
    """The record as it would stand had it last changed `days` ago."""
    then = datetime.now(timezone.utc) - timedelta(days=days)
    memory = store.load_one(memory_id)
    return store.put_memory(
        memory.model_copy(update={"created": then, "updated": then})
    )


# ---------------------------------------------------------------------------
# The write and the show
# ---------------------------------------------------------------------------


async def test_a_write_files_a_hunch(server: Any, store: Store) -> None:
    hunch = await _write(server, HUNCH, category="hunch")
    assert store.load_one(hunch).category is Category.HUNCH


async def test_show_names_the_category(server: Any) -> None:
    hunch = await _write(server, HUNCH, category="hunch")
    assert (await _call(server, "memory_show", id=hunch))["category"] == "hunch"


async def test_an_unknown_category_names_hunch_among_the_four(server: Any) -> None:
    with pytest.raises(
        ToolError, match=r"\['ambient', 'fact', 'hunch', 'user-inference'\]"
    ):
        await _call(
            server, "memory_write", content=HUNCH, scopes=["infra"], category="guess"
        )


# ---------------------------------------------------------------------------
# The search hit
# ---------------------------------------------------------------------------


async def test_a_hit_names_a_hunch(server: Any) -> None:
    hunch = await _write(server, HUNCH, category="hunch")
    hits = await _call(server, "memory_search", query=QUERY)
    assert next(h for h in hits if h["id"] == hunch)["category"] == "hunch"


@pytest.mark.parametrize("category", ["fact", "ambient"])
async def test_a_hit_names_no_other_category(server: Any, category: str) -> None:
    fact = await _write(server, FACT, category=category)
    hits = await _call(server, "memory_search", query=QUERY)
    assert "category" not in next(h for h in hits if h["id"] == fact)


async def test_a_browse_since_the_prior_session_names_a_hunch(
    config: Config, memory_dir: Path
) -> None:
    """The pool a `since_prior_session` search reads is not the ranked
    one; its hunch is named the same way."""
    earlier = build_server(config=config, store=Store(memory_dir), state=SessionState())
    await _write(earlier, FACT)
    later = build_server(config=config, store=Store(memory_dir), state=SessionState())
    hunch = await _write(later, HUNCH, category="hunch")
    hits = await _call(later, "memory_search", query="", since_prior_session=True)
    assert [(h["id"], h.get("category")) for h in hits] == [(hunch, "hunch")]


# ---------------------------------------------------------------------------
# The pool
# ---------------------------------------------------------------------------


async def test_only_a_pool_that_asks_holds_a_hunch(server: Any, store: Store) -> None:
    fact = await _write(server, FACT)
    hunch = await _write(server, HUNCH, category="hunch")
    for query in (QUERY, ""):
        default = [m.id for m in resolve_search_pool(store, query).memories]
        asked = [m.id for m in resolve_search_pool(store, query, hunches=True).memories]
        assert default == [fact], query
        assert sorted(asked) == sorted([fact, hunch]), query


async def test_the_write_review_is_shown_no_hunch(
    server: Any, store: Store, config: Config
) -> None:
    fact = await _write(server, FACT)
    await _write(server, HUNCH, category="hunch")
    related = related_for(
        store, "The staging database lock is held at 02:00.", behavior=config.behavior
    )
    assert related.ids == [fact]


# ---------------------------------------------------------------------------
# At any age
# ---------------------------------------------------------------------------


async def test_a_search_returns_an_old_hunch(server: Any, store: Store) -> None:
    fact = await _write(server, FACT)
    hunch = await _write(server, HUNCH, category="hunch")
    _age(store, hunch, 400)
    hits = await _call(server, "memory_search", query=QUERY)
    assert {h["id"]: h.get("category") for h in hits} == {fact: None, hunch: "hunch"}


async def test_the_ranker_and_the_browse_keep_an_old_hunch(
    server: Any, store: Store
) -> None:
    fact = await _write(server, FACT)
    hunch = await _write(server, HUNCH, category="hunch")
    memories = store.load_many([fact, hunch])
    late = datetime.now(timezone.utc) + timedelta(days=4000)
    for query, browse in ((QUERY, False), ("", True)):
        hits = search(memories, query, now=late, allow_empty_query=browse)
        assert {h.id for h in hits} == {fact, hunch}, query


# ---------------------------------------------------------------------------
# Never standing
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("probability", [None, 0.0, 0.3, 1.0])
def test_a_hunch_is_never_standing(probability: float | None) -> None:
    assert standing.is_standing("hunch", probability) is False


def test_the_other_categories_stand_as_before() -> None:
    assert standing.is_standing("ambient", None) is True
    assert standing.is_standing("fact", 1.0) is True
    assert standing.is_standing("fact", 0.0) is False
    assert standing.is_standing(None, 1.0) is True


# ---------------------------------------------------------------------------
# It takes nothing out of force
# ---------------------------------------------------------------------------


MOVED = "The staging database moved to port 7000 behind the pgbouncer pool."


async def test_a_fact_with_a_change_cue_replaces_the_fact_it_changes(
    server: Any, store: Store
) -> None:
    """The control for the test below: the cue code links these bodies."""
    fact = await _write(server, FACT)
    moved = await _write(server, MOVED)
    links = store.load_one(moved).links
    assert [(link.type, link.target_id) for link in links] == [
        (LinkType.SUPERSEDES, fact)
    ]


async def test_a_hunch_with_a_change_cue_replaces_nothing(
    server: Any, store: Store
) -> None:
    fact = await _write(server, FACT)
    written = await _call(
        server, "memory_write", content=MOVED, scopes=["infra"], category="hunch"
    )
    assert written["status"] == "committed", written
    assert "supersedes" not in written and "conflicts_filed" not in written
    assert store.load_one(written["id"]).links == []
    assert store.list_conflicts() == []
    hits = await _call(server, "memory_search", query=QUERY)
    assert "superseded_by" not in next(h for h in hits if h["id"] == fact)


async def test_a_hunch_declares_no_supersedes(server: Any, store: Store) -> None:
    fact = await _write(server, FACT)
    with pytest.raises(ToolError, match="a hunch replaces nothing"):
        await _call(
            server,
            "memory_write",
            content=HUNCH,
            scopes=["infra"],
            category="hunch",
            supersedes=[fact],
        )
    assert [m.id for m in store.load_all()] == [fact]


async def test_an_update_gives_a_hunch_no_supersedes_link(
    server: Any, store: Store
) -> None:
    fact = await _write(server, FACT)
    hunch = await _write(server, HUNCH, category="hunch")
    link = {"type": "supersedes", "target_id": fact}
    with pytest.raises(ToolError, match="a hunch replaces nothing"):
        await _call(server, "memory_update", id=hunch, links=[link])
    assert store.load_one(hunch).links == []
    # `extends` leaves its target in force, so a hunch may carry it.
    extends = {"type": "extends", "target_id": fact}
    updated = await _call(server, "memory_update", id=hunch, links=[extends])
    assert updated["status"] == "committed", updated


async def test_an_update_gives_a_hunch_no_contradicts_link(
    server: Any, store: Store
) -> None:
    fact = await _write(server, FACT)
    hunch = await _write(server, HUNCH, category="hunch")
    link = {"type": "contradicts", "target_id": fact}
    with pytest.raises(ToolError, match="disputes nothing"):
        await _call(server, "memory_update", id=hunch, links=[link])
    assert store.load_one(hunch).links == []


async def _reviewed(server: Any, content: str, label: str, **kwargs: Any) -> Any:
    """Write `content` through the two-call review, answering `label` for
    every related statement; the second call's reply."""
    first = await _call(
        server, "memory_write", content=content, scopes=["infra"], **kwargs
    )
    assert first["status"] == "review", first
    body = first["review"]
    return await _call(
        server,
        "memory_write",
        content=content,
        scopes=["infra"],
        review={
            "review_id": body["review_id"],
            "relation": {entry["id"]: label for entry in body["related"]},
            "unsafe": 0,
            "secret": 0,
            "standing": 0,
        },
        **kwargs,
    )


@pytest.mark.shipped_tau
async def test_a_reviewed_update_answer_links_a_fact_and_names_it_for_a_hunch(
    server: Any, store: Store
) -> None:
    """With the review on, an `update` answer between claim-sized
    statements sets the link for a fact; for a hunch it is named in
    `update_suggested` and nothing is linked."""
    fact = await _reviewed(server, FACT, "unrelated")
    assert fact["status"] == "committed", fact
    as_fact = await _reviewed(server, MOVED, "update")
    assert as_fact["status"] == "committed", as_fact
    assert [row["id"] for row in as_fact["supersedes"]] == [fact["id"]]

    await _call(server, "memory_remove", id=as_fact["id"], reason="the control")
    await _call(server, "memory_update", id=fact["id"], content=FACT, standing=0.0)
    as_hunch = await _reviewed(server, MOVED, "update", category="hunch", force=True)
    assert as_hunch["status"] == "committed", as_hunch
    assert "supersedes" not in as_hunch
    assert as_hunch["update_suggested"] == [fact["id"]]
    assert store.load_one(as_hunch["id"]).links == []


@pytest.mark.shipped_tau
async def test_a_confirmation_is_one_call_with_the_review_on(
    server: Any, store: Store
) -> None:
    hunch = await _reviewed(server, HUNCH, "unrelated", category="hunch")
    assert hunch["status"] == "committed", hunch
    confirmed = await _call(server, "memory_update", id=hunch["id"], category="fact")
    assert confirmed["status"] == "committed", confirmed
    assert store.load_one(hunch["id"]).category is Category.FACT


# ---------------------------------------------------------------------------
# It disputes nothing
# ---------------------------------------------------------------------------


PORT = (
    "The auth service listens on port 8443 inside the cluster; the ingress "
    "terminates TLS and forwards to that port."
)
OTHER_PORT = (
    "The auth service accepts traffic on port 9443 from the ingress, which "
    "forwards after terminating TLS."
)


async def _disagree(server: Any, first: str | None, second: str | None) -> Any:
    """Write PORT, then OTHER_PORT, each under its category (None: a fact);
    the second write's reply."""
    for content, category in ((PORT, first), (OTHER_PORT, second)):
        kwargs = {} if category is None else {"category": category}
        written = await _call(
            server, "memory_write", content=content, scopes=["infra"], **kwargs
        )
        assert written["status"] == "committed", written
    return written


async def test_a_fact_that_disagrees_with_a_fact_is_filed(
    server: Any, store: Store
) -> None:
    """The control for the two tests below: these bodies disagree with no
    change cue, which the cue code files as a pair."""
    written = await _disagree(server, None, None)
    assert len(written["conflicts_filed"]) == 1
    assert len(store.list_conflicts()) == 1


async def test_a_hunch_that_disagrees_with_a_fact_files_no_pair(
    server: Any, store: Store
) -> None:
    written = await _disagree(server, None, "hunch")
    assert "conflicts_filed" not in written
    assert store.list_conflicts() == []


async def test_a_fact_that_disagrees_with_a_hunch_files_no_pair(
    server: Any, store: Store
) -> None:
    written = await _disagree(server, "hunch", None)
    assert "conflicts_filed" not in written
    assert store.list_conflicts() == []


NEGATED = "The deploy pipeline does not run the integration suite before a release tag."
AFFIRMED = "The deploy pipeline does run the integration suite before a release tag."


@pytest.mark.parametrize("hunch", [False, True])
async def test_a_scan_pairs_a_hunch_with_nothing(
    server: Any, store: Store, hunch: bool
) -> None:
    """Two facts of opposite polarity are a pair the scan files; with one
    of them a hunch the scan files nothing."""
    store.write(content=NEGATED, scopes=["infra"])
    store.write(
        content=AFFIRMED,
        scopes=["infra"],
        category=Category.HUNCH if hunch else Category.FACT,
    )
    scanned = await _call(server, "memory_admin", action="conflicts", scan=True)
    assert len(scanned["pending"]) == (0 if hunch else 1), scanned
    assert len(store.list_conflicts()) == (0 if hunch else 1)


# ---------------------------------------------------------------------------
# Confirmed, dropped, and never minted by a relabel
# ---------------------------------------------------------------------------


async def test_an_update_confirms_a_hunch(server: Any, store: Store) -> None:
    hunch = await _write(server, HUNCH, category="hunch")
    confirmed = await _call(server, "memory_update", id=hunch, category="fact")
    assert confirmed["status"] == "committed", confirmed
    assert store.load_one(hunch).category is Category.FACT
    hits = await _call(server, "memory_search", query=QUERY)
    assert "category" not in next(h for h in hits if h["id"] == hunch)
    assert "category" not in await _call(server, "memory_show", id=hunch)
    assert [m.id for m in resolve_search_pool(store, QUERY).memories] == [hunch]


async def test_a_confirmation_may_carry_the_link(server: Any, store: Store) -> None:
    fact = await _write(server, FACT)
    hunch = await _write(server, MOVED, category="hunch")
    link = {"type": "supersedes", "target_id": fact}
    confirmed = await _call(
        server, "memory_update", id=hunch, category="fact", links=[link]
    )
    assert confirmed["status"] == "committed", confirmed
    hits = await _call(server, "memory_search", query=QUERY)
    assert next(h for h in hits if h["id"] == fact)["superseded_by"] == [hunch]


async def test_a_removal_drops_a_hunch(server: Any, store: Store) -> None:
    hunch = await _write(server, HUNCH, category="hunch")
    await _call(
        server, "memory_remove", id=hunch, reason="checked: the export ends at 01:10"
    )
    assert store.load_all() == []
    assert await _call(server, "memory_search", query=QUERY) == []


async def test_no_update_makes_a_record_a_hunch(server: Any, store: Store) -> None:
    fact = await _write(server, FACT)
    said = r"one of \['ambient', 'fact', 'user-inference'\] on update"
    with pytest.raises(ToolError, match=said):
        await _call(server, "memory_update", id=fact, category="hunch")
    assert store.load_one(fact).category is Category.FACT
