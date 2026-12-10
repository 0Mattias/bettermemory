"""LoCoMo and BEAM: session-level retrieval recall, LongMemEval's rules.

WHY THIS EXISTS. `bench/longmemeval/run.py` is the project's comparative
retrieval instrument, and it reads one corpus. LoCoMo and BEAM are the two
public conversational-memory sets where bettermemory's published numbers
trail, and until now they were reachable only through `bench/aml/run.py`,
which answers with a reader model and grades with an LLM judge (paid, and
the judge is a stand-in). This runner asks the cheaper, judge-free question
first: did the engine surface the evidence at all?

THE RULES ARE LONGMEMEVAL'S, IMPORTED, NOT RESTATED. Ingest unit, ranking
call, session attribution, recall@k, ceiling and per-question record all
come from `bench/longmemeval/run.py` (`rounds_of`, `distinct_sessions`,
`question_record`, `ArmResult`, `K_VALUES`, `RETRIEVAL_DEPTH`, the engine
flags). A change there moves all three instruments together, which is the
point: a number here is comparable to the LongMemEval row only while the
two share one scorer.

ONE DIFFERENCE, FORCED BY THE DATA. LongMemEval gives every question its
own haystack. LoCoMo and BEAM ask many questions of one conversation, so
the store is built once per conversation and searched once per question.
The engine's ranking is per-query and reads no query history, so this
changes cost, not scores.

THE CORPORA ARE NOT COMMITTED. LoCoMo (Maharana et al., ACL 2024,
github.com/snap-research/locomo) is CC BY-NC 4.0; BEAM (Tavakoli et al.,
ICLR 2026, huggingface.co/datasets/Mohammadta/BEAM) is CC BY-SA 4.0 and
ships as Parquet. Both are fetched at run time:

    # LoCoMo: the official release file, pinned by sha256 below
    python bench/convmem/run.py --dataset locomo --fetch

    # BEAM: download the split's Parquet from the HF dataset into
    # bench/aml/data/beam/<split>.parquet, then convert with the existing
    # converter (it alone needs pyarrow) and run
    uv run --no-project --with pyarrow python bench/aml/beam_convert.py 100K
    python bench/convmem/run.py --dataset beam-100k

LABELS.
- LoCoMo: each QA's `evidence` names dialogue turns (`D3:7` = session 3,
  turn 7); the session part is the evidence session. Category 5
  (adversarial: the conversation does not contain the answer) is excluded
  by default, as in the LoCoMo paper's QA table; `--include-adversarial`
  keeps the ones that still carry evidence ids.
- BEAM: each probing question's `source_chat_ids` names messages; a
  message's chat batch is its evidence session (`B<i>`). Questions with no
  source ids (BEAM's abstention and some summary probes) have undefined
  recall and are skipped and counted, never scored 0.

WHAT THIS IS NOT. Session recall is a retrieval floor, not QA accuracy:
LoCoMo's official metric is token F1 on generated answers and BEAM's is a
rubric judge. Those stay in `bench/aml/run.py`. LoCoMo sessions are short
(roughly 20 turns), so session-level recall is coarser here than on
LongMemEval; `--k` values are printed with their ceilings for that reason.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import re
import shutil
import sys
import tempfile
import time
import urllib.request
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

_HERE = Path(__file__).resolve().parent
_BENCH = _HERE.parent
_SRC = _BENCH.parent / "src"
for p in (str(_SRC), str(_BENCH)):
    if p not in sys.path:
        sys.path.insert(0, p)


def _load_lme():
    spec = importlib.util.spec_from_file_location(
        "bench_longmemeval_run", _BENCH / "longmemeval" / "run.py"
    )
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)
    return mod


lme = _load_lme()

from bettermemory.search import search as run_search  # noqa: E402
from bettermemory.store import Store  # noqa: E402

DATA = _HERE / "data"
LOCOMO_URL = (
    "https://raw.githubusercontent.com/snap-research/locomo/main/data/locomo10.json"
)
LOCOMO_PATH = DATA / "locomo10.json"
# sha256 of locomo10.json as fetched 2026-12-10 from the URL above.
LOCOMO_SHA = "79fa87e90f04081343b8c8debecb80a9a6842b76a7aa537dc9fdf651ea698ff4"
BEAM_DIR = _BENCH / "aml" / "data" / "beam"

LOCOMO_CATEGORIES = {
    1: "multi-hop",
    2: "temporal",
    3: "open-domain",
    4: "single-hop",
    5: "adversarial",
}

_SESSION_KEY = re.compile(r"^session_(\d+)$")
_EVIDENCE = re.compile(r"D(\d+)\s*:")


# ---------------------------------------------------------------------------
# Loaders: each returns conversations in one shape
#   {"cid", "session_ids", "sessions" (list of turn lists),
#    "dates" (one per session), "question_date", "questions"}
# where a question is {"question_id", "question_type", "question",
#                      "answer_session_ids"}.
# ---------------------------------------------------------------------------


def _locomo_date(raw: str) -> datetime | None:
    try:
        dt = datetime.strptime(raw.strip(), "%I:%M %p on %d %B, %Y")
    except ValueError:
        return None
    return dt.replace(tzinfo=timezone.utc)


def _fmt(dt: datetime | None) -> str:
    return dt.strftime("%Y/%m/%d (%a) %H:%M") if dt else ""


def evidence_sessions(evidence: list[Any]) -> list[str]:
    """`["D1:3", "D4:12"]` -> `["D1", "D4"]`, first occurrence order.
    Upstream has a few malformed ids (`"D8:6; D9:17"` in one string); every
    `D<n>:` inside an entry counts."""
    out: list[str] = []
    for e in evidence or []:
        for m in _EVIDENCE.finditer(str(e)):
            sid = f"D{int(m.group(1))}"
            if sid not in out:
                out.append(sid)
    return out


def load_locomo(path: Path, include_adversarial: bool) -> list[dict[str, Any]]:
    raw = json.loads(path.read_text(encoding="utf-8"))
    convs = []
    for sample in raw:
        c = sample["conversation"]
        a, b = c.get("speaker_a"), c.get("speaker_b")
        idxs = sorted(int(m.group(1)) for k in c if (m := _SESSION_KEY.match(k)))
        session_ids, sessions, dates = [], [], []
        last: datetime | None = None
        for i in idxs:
            dt = _locomo_date(c.get(f"session_{i}_date_time", ""))
            last = dt or last
            turns = []
            for t in c[f"session_{i}"]:
                text = f"{t['speaker']}: {t['text']}"
                if t.get("blip_caption"):
                    text += f" [shared an image: {t['blip_caption']}]"
                role = (
                    "user"
                    if t["speaker"] == a
                    else "assistant"
                    if t["speaker"] == b
                    else "?"
                )
                turns.append({"role": role, "content": text})
            session_ids.append(f"D{i}")
            sessions.append(turns)
            dates.append(_fmt(dt))
        questions = []
        for n, q in enumerate(sample["qa"]):
            cat = int(q.get("category", 0))
            if cat == 5 and not include_adversarial:
                continue
            questions.append(
                {
                    "question_id": f"locomo:{sample['sample_id']}:{n}",
                    "question_type": LOCOMO_CATEGORIES.get(cat, str(cat)),
                    "question": q["question"],
                    "answer_session_ids": evidence_sessions(q.get("evidence", [])),
                }
            )
        convs.append(
            {
                "cid": f"locomo:{sample['sample_id']}",
                "session_ids": session_ids,
                "sessions": sessions,
                "dates": dates,
                # Questions are asked after the last session.
                "question_date": last.strftime("%Y/%m/%d (%a) %H:%M") if last else None,
                "questions": questions,
            }
        )
    return convs


def _beam_date(anchor: str | None) -> datetime | None:
    if not anchor:
        return None
    try:
        return datetime.strptime(anchor.strip(), "%B-%d-%Y").replace(
            tzinfo=timezone.utc
        )
    except ValueError:
        return None


def load_beam(path: Path) -> list[dict[str, Any]]:
    raw = json.loads(path.read_text(encoding="utf-8"))
    convs = []
    for c in raw:
        session_ids, sessions, dates = [], [], []
        msg_to_session: dict[int, str] = {}
        last: datetime | None = None
        for i, batch in enumerate(c["batches"]):
            sid = f"B{i}"
            dt = _beam_date(batch[0].get("time_anchor") if batch else None)
            last = dt or last
            for m in batch:
                if isinstance(m.get("id"), int):
                    msg_to_session[m["id"]] = sid
            session_ids.append(sid)
            sessions.append(
                [{"role": m["role"], "content": m["content"]} for m in batch]
            )
            dates.append(_fmt(dt))
        questions = []
        for q in c["questions"]:
            ev = list(
                dict.fromkeys(
                    msg_to_session[i]
                    for i in q.get("source_chat_ids", [])
                    if i in msg_to_session
                )
            )
            questions.append(
                {
                    "question_id": q["question_id"],
                    "question_type": q["category"],
                    "question": q["question"],
                    "answer_session_ids": ev,
                }
            )
        convs.append(
            {
                "cid": f"beam:{c['conversation_id']}",
                "session_ids": session_ids,
                "sessions": sessions,
                "dates": dates,
                "question_date": last.strftime("%Y/%m/%d (%a) %H:%M") if last else None,
                "questions": questions,
            }
        )
    return convs


# ---------------------------------------------------------------------------
# Run
# ---------------------------------------------------------------------------


def build_store(root: Path, conv: dict[str, Any]) -> tuple[dict[str, str], int]:
    """One store per conversation; same body format as LongMemEval's
    `build_question_store` (date line, then the round). The session id is
    never written into the body."""
    store = Store(root)
    id_to_session: dict[str, str] = {}
    n = 0
    for sid, date, session in zip(conv["session_ids"], conv["dates"], conv["sessions"]):
        for body in lme.rounds_of(session):
            text = f"[{date}]\n{body}" if date else body
            memory = store.write(content=text, scopes=lme.SCOPE)
            id_to_session[memory.id] = sid
            n += 1
    return id_to_session, n


def run(
    convs: list[dict[str, Any]], *, arm: str, limit: int, progress: bool
) -> tuple[Any, int]:
    """Score every question with evidence; returns (ArmResult, skipped)."""
    res = lme.ArmResult(arm=arm)
    skipped = 0
    asked = 0
    started = time.time()
    for conv in convs:
        todo = []
        for q in conv["questions"]:
            if not q["answer_session_ids"]:
                skipped += 1
                continue
            if limit and asked >= limit:
                break
            todo.append(q)
            asked += 1
        if not todo:
            if limit and asked >= limit:
                break
            continue
        root = Path(tempfile.mkdtemp(prefix="bm-convmem-"))
        try:
            id_to_session, n_items = build_store(root, conv)
            memories = Store(root).load_all()
            now = lme.question_now({"question_date": conv["question_date"]})
            res.items_written += n_items
            for q in todo:
                hits = run_search(
                    memories,
                    q["question"],
                    max_results=lme.RETRIEVAL_DEPTH,
                    mode="hybrid",
                    rescue_expansion=lme.RESCUE_EXPANSION,
                    conversational=lme.CONVERSATIONAL,
                    now=now,
                )
                ranked = lme.distinct_sessions([h.id for h in hits], id_to_session)
                evidence = set(q["answer_session_ids"])
                res.per_question.append(lme.question_record(q, ranked))
                res.n += 1
                res.total_evidence += len(evidence)
                qtype = q["question_type"]
                res.type_n[qtype] += 1
                for k in lme.K_VALUES:
                    got = set(ranked[:k]) & evidence
                    recall = len(got) / len(evidence)
                    res.macro[k] += recall
                    res.hit[k] += len(got)
                    res.ceiling[k] += min(k, len(evidence)) / len(evidence)
                    res.by_type[qtype][k] += recall
                    if len(ranked) < k:
                        res.truncated[k] += 1
        finally:
            shutil.rmtree(root, ignore_errors=True)
        if progress:
            print(
                f"  [{arm}] {conv['cid']}: {res.n} scored, "
                f"{res.recall_macro(5):.3f} macro recall@5 so far",
                file=sys.stderr,
            )
        if limit and asked >= limit:
            break
    res.seconds = time.time() - started
    return res, skipped


def summary(res: Any, skipped: int, meta: dict[str, Any]) -> dict[str, Any]:
    ks = lme.K_VALUES
    return {
        **meta,
        "n_scored": res.n,
        "n_skipped_no_evidence": skipped,
        "items_written": res.items_written,
        "seconds": round(res.seconds, 1),
        "recall_macro": {str(k): round(res.recall_macro(k), 4) for k in ks},
        "recall_macro_ci95": {
            str(k): [round(x, 4) for x in res.macro_ci(k)] for k in ks
        },
        "recall_micro": {str(k): round(res.recall_micro(k), 4) for k in ks},
        "ceiling": {str(k): round(res.ceiling_at(k), 4) for k in ks},
        "by_type": {
            t: {
                "n": res.type_n[t],
                **{str(k): round(res.type_recall(t, k), 4) for k in ks},
            }
            for t in sorted(res.type_n)
        },
    }


def fetch_locomo() -> None:
    DATA.mkdir(parents=True, exist_ok=True)
    with urllib.request.urlopen(LOCOMO_URL, timeout=60) as r:  # noqa: S310
        body = r.read()
    sha = hashlib.sha256(body).hexdigest()
    if sha != LOCOMO_SHA:
        raise SystemExit(
            f"locomo10.json sha256 {sha} is not the pinned {LOCOMO_SHA}; "
            "upstream changed, so numbers would not be comparable. Not written."
        )
    LOCOMO_PATH.write_bytes(body)
    print(f"fetched {LOCOMO_PATH} ({len(body)} bytes, sha256 pinned)", file=sys.stderr)


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument(
        "--dataset",
        required=True,
        choices=("locomo", "beam-100k", "beam-500k", "beam-1m", "beam-10m"),
    )
    p.add_argument("--fetch", action="store_true", help="Download LoCoMo (pinned).")
    p.add_argument("--corpus", default=None, help="Override the corpus path.")
    p.add_argument("--limit", type=int, default=0, help="First N scored questions.")
    p.add_argument("--include-adversarial", action="store_true")
    p.add_argument("--out", default=None, help="Write the JSON summary here.")
    p.add_argument("--per-question", action="store_true")
    p.add_argument("--quiet", action="store_true")
    args = p.parse_args()

    if args.dataset == "locomo":
        if args.fetch:
            fetch_locomo()
        path = Path(args.corpus) if args.corpus else LOCOMO_PATH
        if not path.exists():
            print(f"missing corpus: {path}\nfetch it with --fetch", file=sys.stderr)
            return 1
        sha = hashlib.sha256(path.read_bytes()).hexdigest()
        convs = load_locomo(path, args.include_adversarial)
    else:
        split = args.dataset.split("-", 1)[1].upper()
        path = Path(args.corpus) if args.corpus else BEAM_DIR / f"{split}.json"
        if not path.exists():
            print(
                f"missing corpus: {path}\nput the {split} Parquet from "
                "huggingface.co/datasets/Mohammadta/BEAM in bench/aml/data/beam/ "
                f"and run: uv run --no-project --with pyarrow python "
                f"bench/aml/beam_convert.py {split}",
                file=sys.stderr,
            )
            return 1
        sha = hashlib.sha256(path.read_bytes()).hexdigest()
        convs = load_beam(path)

    meta = {
        "dataset": args.dataset,
        "corpus_sha256": sha,
        "pinned": (sha == LOCOMO_SHA) if args.dataset == "locomo" else None,
        "sample": bool(args.limit),
        "limit": args.limit or None,
        "adversarial_included": args.include_adversarial,
        "unit": "session (LongMemEval attribution rule)",
        "provenance": lme._provenance(),
    }
    res, skipped = run(convs, arm="lexical", limit=args.limit, progress=not args.quiet)
    out = summary(res, skipped, meta)
    if args.per_question:
        out["per_question"] = res.per_question
    text = json.dumps(out, indent=2)
    if args.out:
        Path(args.out).write_text(text + "\n", encoding="utf-8")
    print(text)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
