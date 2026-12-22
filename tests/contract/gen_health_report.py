"""Fixtures: the health report's buckets (``health_report.jsonl``) and its
typo check (``health_scopes.jsonl``), not gated.

The native build reads them in
``native/crates/bettermemory-core/src/health/mod.rs``. This pins it to
``health.compute_health`` for records with no origin, so that no
repository is read: dead weight, the usage and scope buckets, verification
debt, cold endorsements, the typo scopes, the actors and the silent
misses, with the recommendations over them. The commit drift of the
caller's repository and of the others is pinned by ``live_tools.jsonl``.

The first line is a header with the count of rows. Each row is one report:

- ``memories``, each record's fields as ``Memory.model_validate`` takes
  them; ``events``, the log, oldest first; ``tombstoned``, the removed
  ids; ``now``; ``settings``, the arguments of ``compute_health`` by name;
- ``out``, ``json.dumps`` of the report's ``to_dict()``, its keys in the
  order the reference built them.

The rows are drawn from a fixed seed: `_Draw` of ``gen_health_stats_acc``.

``health_scopes.jsonl`` pins ``health_stats/scopes.rs``. Its first row
holds ``scopes`` and ``pairs``, for each scope a text of ``0`` and ``1``:
``_scope_typo_neighbor`` of it and each scope in turn. Each later row is one
``_rare_scopes``: ``counts``, as ``[scope, count]`` in order, ``exempt`` and
the scopes it gives, ``out``.
"""

from __future__ import annotations

import json
from collections import Counter
from datetime import datetime, timedelta, timezone
from typing import Any

from bettermemory import health_stats
from bettermemory.health import compute_health
from bettermemory.models import Memory

from ._common import jsonl
from .gen_health_stats_acc import _Draw

_NOW = datetime(2026, 10, 30, 12, tzinfo=timezone.utc)
_IDS = [f"01M000000000000000000000{n:02d}" for n in range(30)]
_REMOVED = _IDS[26:28]
_SCOPES = [
    "tools",
    "infrastructure",
    "infrastucture",
    "infra",
    "deploy",
    "deploys",
    "deploy-notes",
    "home",
    "homes",
    "ledger",
    "legder",
    "a",
    "b",
]
_BODIES = [
    "The deploy script lives in ops/deploy.sh.",
    "Retries are capped at five.",
    "# Heading\n\nThe queue drains nightly, see /srv/queue/drain.py.",
    "A line that goes on " + "and on " * 20,
    "See ~/notes/plan.md and `README.md`.",
]
_CLIENTS = [None, "claude-code", "codex", ""]
_MODELS = [None, "opus", "sonnet"]


def _ago(d: _Draw, days: int) -> str:
    return (_NOW - timedelta(minutes=d.pick(days * 1440))).isoformat()


def _memory(d: _Draw, id: str) -> dict[str, Any]:
    out: dict[str, Any] = {
        "id": id,
        "created": _ago(d, 120),
        "updated": _ago(d, 120),
        "scopes": sorted({_SCOPES[d.pick(len(_SCOPES))] for _ in range(1 + d.pick(3))}),
        "confidence": "high",
        "source": "explicit-statement",
        "body": _BODIES[d.pick(len(_BODIES))],
        "category": [None, None, "fact", "ambient", "user-inference"][d.pick(5)],
    }
    if d.pick(2):
        out["last_verified_at"] = _ago(d, 90)
        if d.pick(2):
            out["verified_paths"] = ["ops/deploy.sh"]
        if d.pick(3) == 0:
            out["claims"] = ["README.md"]
    if d.pick(5) == 0:
        out["last_corroborated"] = _ago(d, 60)
    if d.pick(3):
        client, model = _CLIENTS[d.pick(4)], _MODELS[d.pick(3)]
        principal = ["", "ann", None][d.pick(3)]
        out["actor"] = {"client": client, "model": model, "principal": principal}
    return out


def _event(d: _Draw, known: list[str], hooked: bool) -> dict[str, Any]:
    def some(n: int) -> list[str]:
        return [known[d.pick(len(known))] for _ in range(1 + d.pick(n))]

    kind = ["search", "search", "search", "use", "use", "show", "write", "audit"][
        d.pick(8)
    ]
    out: dict[str, Any] = {"session": f"s{d.pick(4)}"}
    if client := _CLIENTS[d.pick(4)]:
        out["actor"] = {"client": client}
    if kind == "search":
        return {**out, "kind": kind, "returned": some(12)}
    if kind == "use":
        outcome = ["applied", "applied", "ignored", "contradicted", "corrected"]
        out |= {"kind": kind, "outcome": outcome[d.pick(5)], "ids": some(3)}
        if d.pick(3) == 0:
            out["auto"] = True
        if hooked and d.pick(2):
            out["attribution"] = "hook"
        if d.pick(3) == 0:
            out["note"] = "said so"
        return out
    if kind == "show":
        return {
            **out,
            "kind": ["show", "update", "verify"][d.pick(3)],
            "id": some(1)[0],
        }
    if kind == "write":
        markers = ["sha:874b0b0", "transient_warning", "credential_warning"]
        out |= {"kind": kind, "id": some(1)[0], "markers": [markers[d.pick(3)]]}
        out[["status", "forced"][d.pick(2)]] = "duplicate"
        return out
    pick = d.pick(8)
    if pick == 0:
        return {**out, "kind": "miss_ack", "event_id": f"e{d.pick(6)}"}
    if pick == 1:
        return {**out, "kind": "silent_miss_cutoff", "cutoff_ts": _ago(d, 60)}
    if pick < 5:
        return {
            **out,
            "kind": "turn_audited",
            "verdict": ["miss", "no_signal"][pick % 2],
        }
    return {
        **out,
        "kind": "search_miss",
        "top_hits": [{"id": some(1)[0]}],
        "event_id": f"e{d.pick(6)}",
        "probe_query": {"preview": "where is the deploy"},
    }


def _row(d: _Draw, n: int) -> dict[str, Any]:
    known = _IDS[: [0, 3, 12, 26][n % 4]]
    memories = [_memory(d, id) for id in known]
    named = [*known, *_REMOVED, _IDS[29]]
    hooked = d.pick(4) > 0
    events = [_event(d, named, hooked) for _ in range([0, 40, 120, 240][d.pick(4)])]
    for event, ts in zip(events, sorted(_ago(d, 70) for _ in events), strict=True):
        event["ts"] = ts
    settings: dict[str, Any] = {
        "window_days": [30, 30, 7, 0, 10**7, -(10**7)][d.pick(6)],
        "heavily_used_top_k": [10, 10, 2, 0, -1][d.pick(5)],
        "heavily_used_min_applied": [3, 3, 1, 0][d.pick(4)],
        "verification_stale_days": [30, 30, 5][d.pick(3)],
        "cold_endorsement_min_retrievals": [30, 10, 5, 0][d.pick(4)],
        "cold_endorsement_ratio_threshold": [0.0, 0.0, 0.2, 2.0][d.pick(4)],
        "hook_telemetry_events": [None, 0, 0, 5][d.pick(4)],
        "typo_scope_exceptions": [[], [], ["deploys", "infra"]][d.pick(3)],
    }
    report = compute_health(
        [Memory.model_validate(m) for m in memories],
        events,
        now=_NOW,
        tombstoned_ids=set(_REMOVED),
        **settings,
    )
    return {
        "memories": memories,
        "events": events,
        "tombstoned": _REMOVED,
        "now": _NOW.isoformat(),
        "settings": settings,
        "out": json.dumps(report.to_dict()),
    }


_STEMS = ["a", "ab", "abc", "abcd", "tools", "deploy", "ledgers", "backups"]
_LETTERS = "abdelops-_:v12"


def _scope(d: _Draw) -> str:
    """A stem in up to three segments, edited up to three times."""
    text = ":".join(_STEMS[d.pick(len(_STEMS))] for _ in range(1 + d.pick(6) // 3))
    text += ["", "", "", "-2", "_v3", "v10", "7"][d.pick(7)]
    for _ in range(d.pick(4)):
        at, letter = d.pick(len(text) + 1), _LETTERS[d.pick(len(_LETTERS))]
        text = text[:at] + [letter, letter, ""][d.pick(3)] + text[at + d.pick(2) :]
    return text or "a"


def generate_scopes() -> dict[str, bytes]:
    d = _Draw(20261223)
    scopes = sorted({_scope(d) for _ in range(330)})
    pairs = [
        "".join(str(int(health_stats._scope_typo_neighbor(a, b))) for b in scopes)
        for a in scopes
    ]
    rows: list[dict[str, Any]] = [{"scopes": scopes, "pairs": pairs}]
    for n in range(40):
        counts = Counter({_scope(d): 1 + d.pick(4) // 3 for _ in range(4 + 2 * n)})
        exempt = sorted(counts)[: d.pick(5)]
        out = health_stats._rare_scopes(counts, exempt)
        rows.append({"counts": list(counts.items()), "exempt": exempt, "out": out})
    header = {"fixture": "health_scopes", "rows": len(rows)}
    return {"health_scopes.jsonl": jsonl([header, *rows])}


def generate() -> dict[str, bytes]:
    d = _Draw(20261222)
    rows = [_row(d, n) for n in range(48)]
    header = {
        "fixture": "health_report",
        "read": " ".join((__doc__ or "").split("\n\n", 1)[1].split()),
        "rows": len(rows),
    }
    return {"health_report.jsonl": jsonl([header, *rows])}


if __name__ == "__main__":
    print(json.dumps(sorted(generate())))
