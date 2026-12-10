"""Slice a DolphinBench retrieval-proxy result by the axes the release offers.

The DolphinBench release carries no question-type label (tests have only
`test`, `load_bearing_facts`, `expected_tool_calls`, `grade`, app state). So
"by type" here means the four axes that ARE in the release:

  persona          alex / morgan / riley
  evidence size    number of distinct evidence sessions (1, 2, 3+)
  action           the first expected tool call (top 8, rest as "other")
  evidence age     anchor date minus the OLDEST evidence session date

Each slice reports macro recall@k with its ceiling and n.

    uv run python bench/dolphinbench/breakdown.py results/full-600-2026-12-10.json
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import sys
from collections import Counter, defaultdict
from datetime import datetime
from pathlib import Path
from typing import Any

import yaml

_HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location(
    "bench_dolphinbench_run", _HERE / "run.py"
)
assert _spec is not None and _spec.loader is not None
db = importlib.util.module_from_spec(_spec)
sys.modules["bench_dolphinbench_run"] = db
_spec.loader.exec_module(db)

K = (1, 5, 10)


def _age_bucket(days: float) -> str:
    if days < 180:
        return "< 6 months"
    if days < 540:
        return "6-18 months"
    if days < 1095:
        return "18-36 months"
    return "36+ months"


def _size_bucket(n: int) -> str:
    return str(n) if n < 3 else "3+"


def slices(
    result: dict[str, Any], src: Path
) -> dict[str, dict[str, list[dict[str, Any]]]]:
    meta: dict[tuple[str, str], dict[str, Any]] = {}
    for persona in result["personas"]:
        dates = {s.sid: s.date for s in db.load_sessions(src, persona)}
        for path in sorted((src / "tests" / persona).glob("[0-9][0-9][0-9].yaml")):
            t = yaml.safe_load(path.read_text())
            meta[(persona, str(t["id"]))] = {
                "tool": (t.get("expected_tool_calls") or ["none"])[0],
                "anchor": str(t.get("narrative_anchor_date", "")),
                "dates": dates,
            }
    tool_counts = Counter(
        meta[(r["persona"], r["test"])]["tool"] for r in result["per_test"]
    )
    top_tools = {t for t, _ in tool_counts.most_common(8)}

    out: dict[str, dict[str, list[dict[str, Any]]]] = defaultdict(
        lambda: defaultdict(list)
    )
    for r in result["per_test"]:
        m = meta[(r["persona"], r["test"])]
        out["persona"][r["persona"]].append(r)
        out["evidence sessions"][_size_bucket(len(r["evidence_ranks"]))].append(r)
        out["action"][m["tool"] if m["tool"] in top_tools else "other"].append(r)
        anchor = datetime.fromisoformat(m["anchor"]).date()
        oldest = min(
            datetime.fromisoformat(m["dates"][sid]).date()
            for sid in r["evidence_ranks"]
        )
        out["evidence age"][_age_bucket((anchor - oldest).days)].append(r)
    return out


def recall(rows: list[dict[str, Any]], k: int) -> tuple[float, float]:
    got = ceil = 0.0
    for r in rows:
        ranks = r["evidence_ranks"].values()
        n = len(ranks)
        got += sum(1 for x in ranks if x is not None and x < k) / n
        ceil += min(k, n) / n
    return got / len(rows), ceil / len(rows)


def render(result: dict[str, Any], src: Path) -> str:
    lines = [
        "DolphinBench retrieval proxy by slice (macro recall, ceiling in brackets)",
        "NOT the agent accuracy score.",
    ]
    for axis, groups in slices(result, src).items():
        lines += ["", f"## {axis}", ""]
        head = "| slice | n | " + " | ".join(f"R@{k}" for k in K) + " |"
        lines += [head, "|---|---:|" + "---:|" * len(K)]
        for name in sorted(groups, key=lambda g: (-len(groups[g]), g)):
            rows = groups[name]
            cells = []
            for k in K:
                r, c = recall(rows, k)
                cells.append(f"{100 * r:.1f}% [{100 * c:.0f}%]")
            lines.append(f"| {name} | {len(rows)} | " + " | ".join(cells) + " |")
    return "\n".join(lines) + "\n"


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("result", type=Path)
    ap.add_argument("--cache", type=Path, default=db.DEFAULT_CACHE)
    ap.add_argument("--src", type=Path)
    args = ap.parse_args()
    result = json.loads(args.result.read_text())
    src = args.src or db.fetch(args.cache, result["upstream_commit"])
    sys.stdout.write(render(result, src))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
