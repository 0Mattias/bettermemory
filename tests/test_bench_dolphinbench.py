"""Invariant tests for the DolphinBench retrieval-proxy runner.

The upstream dataset is fetched at run time and never committed, so these
tests build a tiny synthetic checkout in the upstream layout and pin the
wiring that decides the number: how evidence labels are resolved, how
session ids are normalised, and that ids never leak into stored content.
"""

from __future__ import annotations

import importlib.util
import sys
from pathlib import Path
from types import ModuleType

_ROOT = Path(__file__).resolve().parents[1]
_RUN = _ROOT / "bench" / "dolphinbench" / "run.py"


def _load(name: str, path: Path) -> ModuleType:
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


db = _load("bench_dolphinbench_run", _RUN)


def _checkout(tmp_path: Path) -> Path:
    persona = tmp_path / "registry" / "personas" / "morgan"
    persona.mkdir(parents=True)
    (persona / "life_sim.yaml").write_text(
        "sessions:\n"
        "- id: '000001'\n"
        "  narrative_date: '2023-01-09T08:00:00-08:00'\n"
        "  messages:\n"
        "  - still doing blue bottle coffee if i'm out early enough\n"
        "- id: '000002'\n"
        "  narrative_date: '2023-01-10T08:30:00-08:00'\n"
        "  messages:\n"
        "  - Q1 all-hands first thing, keep the deck plain\n"
        "- id: 000091\n"
        "  narrative_date: '2023-02-01T09:00:00-08:00'\n"
        "  messages:\n"
        "  - no vendor calls on fridays unless it is a real emergency\n"
        "  - second message in the same session\n"
    )
    (persona / "facts.yaml").write_text(
        "facts:\n"
        "- id: 2\n"
        "  source_session_ids: ['000001']\n"
        "- id: 7\n"
        "  source_session_ids: [000091]\n"
    )
    tests = tmp_path / "tests" / "morgan"
    tests.mkdir(parents=True)
    (tests / "001.yaml").write_text(
        "id: '001'\n"
        "narrative_anchor_date: '2026-09-14'\n"
        "test: Order one small coffee for pickup, I'm out early.\n"
        "load_bearing_facts: [2]\n"
    )
    (tests / "002.yaml").write_text(
        "id: '002'\n"
        "narrative_anchor_date: '2026-09-14'\n"
        "test: Book the vendor call, any day works.\n"
        "load_bearing_facts: [2, 7]\n"
    )
    (tests / "003.yaml").write_text(
        "id: '003'\ntest: No facts here.\nload_bearing_facts: []\n"
    )
    (tests / "state.json").write_text("{}")
    return tmp_path


def test_sid_normalises_yaml_ints() -> None:
    # YAML reads an unquoted 000091 as the int 91; labels must still match.
    assert db._sid(91) == "000091"
    assert db._sid("000091") == "000091"


def test_sessions_join_messages_and_keep_dates(tmp_path: Path) -> None:
    sessions = db.load_sessions(_checkout(tmp_path), "morgan")
    assert [s.sid for s in sessions] == ["000001", "000002", "000091"]
    assert sessions[2].text.count("\n") == 1
    assert sessions[0].date.startswith("2023-01-09")


def test_evidence_is_union_of_load_bearing_fact_sources(tmp_path: Path) -> None:
    tests = {t.tid: t for t in db.load_tests(_checkout(tmp_path), "morgan")}
    assert set(tests) == {"001", "002", "003"}  # state.json is not a test
    assert tests["001"].evidence == {"000001"}
    assert tests["002"].evidence == {"000001", "000091"}
    assert tests["003"].evidence == set()


def test_session_ids_never_stored_as_content(tmp_path: Path) -> None:
    src = _checkout(tmp_path / "src")
    sessions = db.load_sessions(src, "morgan")
    root = tmp_path / "store"
    id_to_session = db.build_store(root, sessions)
    assert sorted(id_to_session.values()) == ["000001", "000002", "000091"]
    for memory in db.Store(root).load_all():
        assert "000091" not in memory.body
        assert "000001" not in memory.body
        assert "dolphinbench" in memory.scopes


def test_distinct_sessions_first_occurrence_wins() -> None:
    m = {"a": "s1", "b": "s1", "c": "s2"}
    assert db.distinct_sessions(["a", "b", "x", "c"], m) == ["s1", "s2"]


def test_end_to_end_on_synthetic_checkout(tmp_path: Path) -> None:
    res = db.run(_checkout(tmp_path), ["morgan"], None, progress=False)
    assert res.n == 2
    assert res.skipped_no_evidence == 1
    # Test 001's single evidence session is lexically obvious.
    assert res.per_test[0]["evidence_ranks"]["000001"] is not None
    for k in db.K_VALUES:
        assert 0.0 <= res.recall(k) <= res.ceil(k) <= 1.0


bd = _load(
    "bench_dolphinbench_breakdown", _ROOT / "bench" / "dolphinbench" / "breakdown.py"
)


def test_breakdown_recall_matches_runner_definition() -> None:
    rows = [
        {"evidence_ranks": {"a": 0}},
        {"evidence_ranks": {"a": 4, "b": None}},
        {"evidence_ranks": {"a": None, "b": 12}},
    ]
    r1, c1 = bd.recall(rows, 1)
    assert (r1, c1) == (1 / 3, (1 + 0.5 + 0.5) / 3)
    r5, c5 = bd.recall(rows, 5)
    assert (r5, c5) == ((1 + 0.5) / 3, 1.0)


def test_breakdown_buckets() -> None:
    assert bd._size_bucket(1) == "1"
    assert bd._size_bucket(5) == "3+"
    assert bd._age_bucket(10) == "< 6 months"
    assert bd._age_bucket(2000) == "36+ months"
