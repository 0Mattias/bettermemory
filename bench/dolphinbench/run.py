"""DolphinBench — retrieval PROXY against the benchmark's own evidence labels.

READ THIS FIRST: THIS IS NOT A DOLPHINBENCH SCORE. DolphinBench (Rathi et
al., Mem0, arXiv:2609.24971; data and code at github.com/mem0ai/dolphinbench,
Apache-2.0) grades an AGENT: a harness ingests ~500k tokens of dated user
messages per persona through its own memory-writing behaviour, then runs 600
tool-using tasks against simulated apps, and graders check the recorded tool
calls (deterministic field checks plus an LLM judge). The headline metric is
task accuracy, alongside agent cost, memory cost and latency. Producing that
number for bettermemory needs an agent loop, a model budget and the upstream
runner (`python -m harness.runner init`, docs/DRIVER_CONTRACT.md upstream).
This script does none of that.

WHAT IT DOES MEASURE. Every DolphinBench test names its `load_bearing_facts`,
and every fact in `registry/personas/<p>/facts.yaml` names the
`source_session_ids` that establish it. Those labels were authored at
construction time from the planned history and verified by the benchmark's
own oracle runs (2x pass with the source messages, 2x fail without), so they
are third-party ground truth for "which past sessions does this task need".
This runner asks the narrower question that sits underneath the agent score:
given the test request as the only query, does bettermemory's retrieval put
the evidence sessions in its top k?

  ingest unit   one item per history SESSION (DolphinBench sessions carry
                only user messages; multi-message sessions are joined),
                body prefixed with the session's narrative date
  store         one store per persona, built once, shared by its 200 tests
                (mirrors the benchmark's "one memory per persona" rule)
  query         the test's `test` string, `now` = narrative_anchor_date
  evidence      union of source_session_ids over load_bearing_facts
  recall@k      |top-k distinct sessions ∩ evidence| / |evidence|,
                macro-averaged over tests; the ceiling (min(k,|E|)/|E|)
                is printed beside it, as in bench/longmemeval/run.py

The session id is never written into a body or a scope; it lives only in a
side map, so it cannot be retrieved as content.

Ingest goes through `Store.write`, NOT `memory_write`, for the same reason as
the LongMemEval runner: pushing thousands of synthetic messages through the
capture guardrails would measure the write policy, not retrieval.

DATA IS FETCHED AT RUN TIME, never committed. The upstream repo is fetched
at a pinned commit (sparse: `registry/` and `tests/` only, ~18 MB of the
~730 MB repo) into a cache directory outside the working tree.

Usage:

    uv run python bench/dolphinbench/run.py --persona morgan --limit 20   # sample
    uv run python bench/dolphinbench/run.py                               # all 600
    uv run python bench/dolphinbench/run.py --json out.json
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import yaml

# Add `src/` to sys.path so this script is runnable without an install.
_SRC = Path(__file__).resolve().parents[2] / "src"
if str(_SRC) not in sys.path:
    sys.path.insert(0, str(_SRC))

from bettermemory.search import search as run_search  # noqa: E402
from bettermemory.store import Store  # noqa: E402

UPSTREAM = "https://github.com/mem0ai/dolphinbench"
# Pinned so a re-run scores the same labels. Bump deliberately.
UPSTREAM_COMMIT = "81cb6f8405b40a9e76089cef650806a80af06ea2"
PERSONAS = ("alex", "morgan", "riley")
K_VALUES = (1, 3, 5, 10)
RETRIEVAL_DEPTH = 50
SCOPE = ["dolphinbench"]
DEFAULT_CACHE = (
    Path(
        os.environ.get("BM_BENCH_CACHE", Path.home() / ".cache" / "bettermemory-bench")
    )
    / "dolphinbench"
)


# ---------------------------------------------------------------------------
# Data
# ---------------------------------------------------------------------------


def fetch(cache: Path, commit: str = UPSTREAM_COMMIT) -> Path:
    """Sparse-fetch the upstream repo at `commit`. Idempotent."""
    src = cache / commit[:12]
    if (src / "registry" / "personas").is_dir() and (src / "tests").is_dir():
        return src
    if src.exists():
        shutil.rmtree(src)
    src.mkdir(parents=True)

    def git(*args: str) -> None:
        subprocess.run(["git", *args], cwd=src, check=True)

    git("init", "-q")
    git("remote", "add", "origin", UPSTREAM)
    git("sparse-checkout", "set", "--no-cone", "/registry/", "/tests/", "/LICENSE")
    git("fetch", "-q", "--depth", "1", "--filter=blob:none", "origin", commit)
    git("checkout", "-q", "FETCH_HEAD")
    return src


@dataclass
class Session:
    sid: str
    date: str
    text: str


@dataclass
class Test:
    persona: str
    tid: str
    request: str
    anchor: str
    evidence: set[str]


def _sid(value: Any) -> str:
    # facts.yaml quotes most ids ('000001') but YAML reads a few unquoted
    # ones (000091) as ints; normalise both to the 6-digit string.
    return f"{int(value):06d}" if isinstance(value, int) else str(value)


def load_sessions(src: Path, persona: str) -> list[Session]:
    raw = yaml.safe_load(
        (src / "registry" / "personas" / persona / "life_sim.yaml").read_text()
    )
    out = []
    for s in raw["sessions"]:
        msgs = [str(m) for m in s.get("messages") or []]
        out.append(
            Session(_sid(s["id"]), str(s.get("narrative_date", "")), "\n".join(msgs))
        )
    return out


def load_tests(src: Path, persona: str) -> list[Test]:
    facts_raw = yaml.safe_load(
        (src / "registry" / "personas" / persona / "facts.yaml").read_text()
    )
    fact_sources = {
        int(f["id"]): {_sid(x) for x in f.get("source_session_ids") or []}
        for f in facts_raw["facts"]
    }
    tests = []
    for path in sorted((src / "tests" / persona).glob("[0-9][0-9][0-9].yaml")):
        t = yaml.safe_load(path.read_text())
        evidence: set[str] = set()
        for fid in t.get("load_bearing_facts") or []:
            evidence |= fact_sources.get(int(fid), set())
        tests.append(
            Test(
                persona=persona,
                tid=str(t["id"]),
                request=str(t["test"]),
                anchor=str(t.get("narrative_anchor_date", "")),
                evidence=evidence,
            )
        )
    return tests


def _parse_dt(value: str) -> datetime | None:
    if not value:
        return None
    try:
        dt = datetime.fromisoformat(value)
    except ValueError:
        return None
    return dt if dt.tzinfo else dt.replace(tzinfo=timezone.utc)


# ---------------------------------------------------------------------------
# Scoring
# ---------------------------------------------------------------------------


@dataclass
class Result:
    n: int = 0
    skipped_no_evidence: int = 0
    macro: dict[int, float] = field(
        default_factory=lambda: dict.fromkeys(K_VALUES, 0.0)
    )
    ceiling: dict[int, float] = field(
        default_factory=lambda: dict.fromkeys(K_VALUES, 0.0)
    )
    per_test: list[dict[str, Any]] = field(default_factory=list)
    items_written: int = 0
    seconds: float = 0.0

    def recall(self, k: int) -> float:
        return self.macro[k] / self.n if self.n else 0.0

    def ceil(self, k: int) -> float:
        return self.ceiling[k] / self.n if self.n else 0.0


def build_store(root: Path, sessions: list[Session]) -> dict[str, str]:
    store = Store(root)
    id_to_session: dict[str, str] = {}
    for s in sessions:
        body = f"[{s.date}]\n{s.text}" if s.date else s.text
        memory = store.write(content=body, scopes=SCOPE)
        id_to_session[memory.id] = s.sid
    return id_to_session


def distinct_sessions(
    ranked_ids: list[str], id_to_session: dict[str, str]
) -> list[str]:
    seen: list[str] = []
    known: set[str] = set()
    for mid in ranked_ids:
        sid = id_to_session.get(mid)
        if sid is not None and sid not in known:
            known.add(sid)
            seen.append(sid)
    return seen


def run(src: Path, personas: list[str], limit: int | None, progress: bool) -> Result:
    res = Result()
    started = time.time()
    for persona in personas:
        sessions = load_sessions(src, persona)
        tests = load_tests(src, persona)
        if limit is not None:
            tests = tests[:limit]
        root = Path(tempfile.mkdtemp(prefix=f"bm-dolphin-{persona}-"))
        try:
            if progress:
                print(
                    f"[{persona}] ingesting {len(sessions)} sessions", file=sys.stderr
                )
            id_to_session = build_store(root, sessions)
            res.items_written += len(id_to_session)
            memories = Store(root).load_all()
            for i, t in enumerate(tests):
                if not t.evidence:
                    res.skipped_no_evidence += 1
                    continue
                hits = run_search(
                    memories,
                    t.request,
                    max_results=RETRIEVAL_DEPTH,
                    mode="hybrid",
                    now=_parse_dt(t.anchor),
                )
                ranked = distinct_sessions([h.id for h in hits], id_to_session)
                ranks = {
                    sid: (ranked.index(sid) if sid in ranked else None)
                    for sid in sorted(t.evidence)
                }
                res.n += 1
                for k in K_VALUES:
                    got = len(set(ranked[:k]) & t.evidence)
                    res.macro[k] += got / len(t.evidence)
                    res.ceiling[k] += min(k, len(t.evidence)) / len(t.evidence)
                res.per_test.append(
                    {
                        "persona": persona,
                        "test": t.tid,
                        "evidence_ranks": ranks,
                        "top10": ranked[:10],
                    }
                )
                if progress and (i + 1) % 20 == 0:
                    print(
                        f"[{persona}] {i + 1}/{len(tests)} "
                        f"recall@5 so far {res.recall(5):.3f}",
                        file=sys.stderr,
                    )
        finally:
            shutil.rmtree(root, ignore_errors=True)
    res.seconds = time.time() - started
    return res


def main() -> int:
    ap = argparse.ArgumentParser(
        description="DolphinBench evidence-session retrieval proxy (not the agent score)."
    )
    ap.add_argument("--persona", action="append", choices=PERSONAS)
    ap.add_argument("--limit", type=int, help="first N tests per persona (a SAMPLE)")
    ap.add_argument("--cache", type=Path, default=DEFAULT_CACHE)
    ap.add_argument("--src", type=Path, help="use an existing upstream checkout")
    ap.add_argument("--json", type=Path, help="write results JSON here")
    ap.add_argument("--quiet", action="store_true")
    args = ap.parse_args()

    src = args.src or fetch(args.cache)
    personas = args.persona or list(PERSONAS)
    res = run(src, personas, args.limit, progress=not args.quiet)

    sample = args.limit is not None or set(personas) != set(PERSONAS)
    label = "SAMPLE" if sample else "FULL (600 tests)"
    print(f"DolphinBench retrieval proxy — {label} — NOT the agent accuracy score")
    print(
        f"personas={','.join(personas)} tests={res.n} "
        f"skipped_no_evidence={res.skipped_no_evidence} "
        f"items={res.items_written} upstream={UPSTREAM_COMMIT[:12]} "
        f"seconds={res.seconds:.0f}"
    )
    for k in K_VALUES:
        print(
            f"  recall@{k:<2} {100 * res.recall(k):5.1f}%   [ceiling {100 * res.ceil(k):5.1f}%]"
        )

    if args.json:
        args.json.parent.mkdir(parents=True, exist_ok=True)
        args.json.write_text(
            json.dumps(
                {
                    "benchmark": "dolphinbench-retrieval-proxy",
                    "not_the_agent_score": True,
                    "sample": sample,
                    "upstream": UPSTREAM,
                    "upstream_commit": UPSTREAM_COMMIT,
                    "personas": personas,
                    "limit_per_persona": args.limit,
                    "unit": "session",
                    "n_tests": res.n,
                    "skipped_no_evidence": res.skipped_no_evidence,
                    "items_written": res.items_written,
                    "seconds": round(res.seconds, 1),
                    "recall_macro": {str(k): round(res.recall(k), 4) for k in K_VALUES},
                    "ceiling": {str(k): round(res.ceil(k), 4) for k in K_VALUES},
                    "per_test": res.per_test,
                    "generated": datetime.now(timezone.utc).isoformat(
                        timespec="seconds"
                    ),
                },
                indent=2,
            )
            + "\n"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
