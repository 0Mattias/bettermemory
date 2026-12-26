"""Short memories and the questions a developer types, by kind.

`run.py` asks 120 questions over long, prose-like memories. The memories a
person saves in passing are one to three sentences, and a question about one
fails for reasons that bench can't tell apart: another form of a word, a
name written in one word, a date, another language. This one has 143 short
memories, 229 questions sorted into those kinds, and `run.py`'s 1,080
memories beside them as competition (``--alone`` leaves those out).

One author wrote the memories and the questions, before the change they were
first used on, so the figures compare two builds and say nothing about a
store's own rate. A third of each kind is held out: a run names it only with
``--held``, for the last look at a change that was tuned on the others.

The clock stands at `NOW`, and each memory carries the day it was written,
since a question about "last month" has no answer otherwise. Every search
goes through production's pool (`handlers.search.resolve_search_pool`).

Usage:

    venv/bin/python bench/retrieval/short.py
    venv/bin/python bench/retrieval/short.py --held --json out.json
    venv/bin/python bench/retrieval/short.py --compare before.json
"""

from __future__ import annotations

import argparse
import json
import sys
import tempfile
from collections import Counter
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

_HERE = Path(__file__).resolve().parent
_SRC = _HERE.parents[1] / "src"
for _entry in (str(_HERE.parent), str(_SRC)):
    if _entry not in sys.path:
        sys.path.insert(0, _entry)

from bettermemory.handlers.search import resolve_search_pool  # noqa: E402
from bettermemory.models import (  # noqa: E402
    Confidence,
    Memory,
    Source,
    generate_ulid,
)
from bettermemory.search import search  # noqa: E402
from bettermemory.store import Store  # noqa: E402
from scratch_store import scratch_store  # noqa: E402

CORPUS = _HERE / "corpus-short.jsonl"
COMPETITION = _HERE / "corpus.jsonl"
QUESTIONS = _HERE / "questions-short.jsonl"

#: The moment every question is asked: a Friday noon.
NOW = datetime(2026, 12, 25, 12, tzinfo=timezone.utc)


def read(path: Path) -> list[dict[str, Any]]:
    return [json.loads(line) for line in path.read_text("utf-8").splitlines()]


def build(root: Path, *, alone: bool) -> tuple[Store, dict[str, str]]:
    """The store, and each short memory's id by its slug. A competing
    memory carries no day of its own: they are spread over the year before
    `NOW`, in the order of the file."""
    store = scratch_store(root, root / "keys")
    ids: dict[str, str] = {}

    def put(row: dict[str, Any], written: datetime) -> str:
        memory = Memory(
            id=generate_ulid(),
            created=written,
            updated=written,
            scopes=row["scopes"],
            confidence=Confidence.MEDIUM,
            source=Source.EXPLICIT,
            body=row["body"] + "\n",
        )
        return store.put_memory(memory).id

    for row in read(CORPUS):
        day = datetime.fromisoformat(row["day"]).replace(tzinfo=timezone.utc)
        ids[row["slug"]] = put(row, day + timedelta(hours=12))
    others = [] if alone else read(COMPETITION)
    for i, row in enumerate(others):
        put(row, NOW - timedelta(days=1 + i % 360))
    return store, ids


def ask(store: Store, question: str, width: int = 5) -> list[str]:
    pool = resolve_search_pool(store, question, scopes=None, excluded_scopes=None)
    hits = search(
        pool.memories,
        question,
        max_results=width,
        now=NOW,
        corpus_stats_provider=pool.corpus_stats_provider,
        path_drift=False,
    )
    return [hit.id for hit in hits]


def run(*, alone: bool, held: bool) -> dict[str, int]:
    """Each question with the place its memory came at, 0 for none of the
    first five."""
    with tempfile.TemporaryDirectory(prefix="bm-short-") as scratch:
        store, ids = build(Path(scratch) / "store", alone=alone)
        places: dict[str, int] = {}
        for row in read(QUESTIONS):
            if row["held"] != held:
                continue
            found = ask(store, row["question"])
            gold = ids[row["slug"]]
            name = f"{row['kind']}: {row['question']} [{row['slug']}]"
            places[name] = found.index(gold) + 1 if gold in found else 0
        store.close()
    return places


def table(places: dict[str, int]) -> str:
    asked: Counter[str] = Counter()
    first: Counter[str] = Counter()
    five: Counter[str] = Counter()
    for name, place in places.items():
        for kind in (name.split(":", 1)[0], "all"):
            asked[kind] += 1
            first[kind] += place == 1
            five[kind] += place > 0
    lines = [f"{'kind':<10} {'asked':>5} {'first':>5} {'in five':>7}"]
    lines += [
        f"{kind:<10} {asked[kind]:>5} {first[kind]:>5} {five[kind]:>7}"
        for kind in sorted(asked, key=lambda k: (k == "all", k))
    ]
    return "\n".join(lines)


def changes(before: dict[str, int], after: dict[str, int]) -> str:
    """Every question whose memory changed places, losses first."""

    def rank(place: int) -> int:
        return place or 6

    moved = [
        (rank(after[name]) - rank(before[name]), name)
        for name in after
        if name in before and after[name] != before[name]
    ]
    return "\n".join(
        f"{'worse' if by > 0 else 'better':<6} {before[name] or '-'} -> "
        f"{after[name] or '-'}  {name}"
        for by, name in sorted(moved, key=lambda m: (-m[0], m[1]))
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    parser.add_argument("--alone", action="store_true", help="no competition")
    parser.add_argument("--held", action="store_true", help="the held-out third")
    parser.add_argument("--json", type=Path, help="write each question's place here")
    parser.add_argument(
        "--compare", type=Path, help="an earlier --json to compare with"
    )
    args = parser.parse_args()
    places = run(alone=args.alone, held=args.held)
    print(table(places))
    if args.json:
        args.json.write_text(
            json.dumps(places, indent=1, ensure_ascii=False) + "\n", "utf-8"
        )
    if args.compare:
        print(changes(json.loads(args.compare.read_text("utf-8")), places))


if __name__ == "__main__":
    main()
