"""Fixture: the rule lines of a body and which of them the user typed
(``rule_line.jsonl``, ungated).

The native build reads it in
``native/crates/bettermemory-core/src/rule_line.rs`` and
``outside_input.rs``. Each row holds a ``body``, the ``typed`` prompts the
prompt hook saw, and what the reference makes of them: ``lines``
(`rule_check.rule_lines`), ``shas`` (`outside_input.line_sha` of each),
``spellings`` (`outside_input._spellings` of each) and ``owner``
(`outside_input.owner_lines`). After the written bodies comes a seeded
sweep of short bodies over the words, marks and spaces the patterns and
the cuts turn on (`Lcg`, the generator's own).
"""

from __future__ import annotations

from typing import Any

from bettermemory import outside_input as oi
from bettermemory.recall import WORDS
from bettermemory.rule_check import rule_lines

from ._common import jsonl

RULE = "never write plans to a file on disk"

BODIES: list[tuple[str, list[str]]] = [
    ("", []),
    ("The deploy script lives at tools/deploy.sh.", ["deploy"]),
    (f"{RULE}.", []),
    (f"{RULE}.", [f"remember this: {RULE}"]),
    (f"{RULE}.", [f"remember this: {RULE.upper()}  thanks"]),
    (f"The owner's words: {RULE}.", [f"please note: {RULE}"]),
    (f"The owner's words:\t{RULE}.", [f"please note: {RULE}"]),
    (f"Docs must always go to /tmp/plan.md: {RULE}.", [f"please note: {RULE}"]),
    (
        "Remember this for later please: notes must always go to /tmp/x.md.",
        ["remember this for later please"],
    ),
    (f"A: b: {RULE} ?!…", [RULE]),
    (f": {RULE}", [RULE]),
    ("Only plans in the store: ", ["only plans in the store"]),
    (f"- {RULE}\n- {RULE}\n* > # {RULE}\n", [RULE]),
    (f"-\t{RULE}\n- \t- {RULE}\n\u00a0- {RULE}", [RULE]),
    (f"First. {RULE}! Keep notes in the cache?\n\nDone.", ["keep notes in the cache"]),
    (f"{RULE}.no space after the mark. Notes never go on disk", [RULE]),
    ("Do\nnot keep notes in files. Do  not keep notes in files.", []),
    ("Don't keep docs in a .md; dont keep docs in x.md.", []),
    ("Mustnt write-ups go to a directory? mustn't writeups go to folders?", []),
    ("Knever plan files. Never planned files. Never plan filets.", []),
    ("\u212aeep notes in the \u017ftore.", ["keep notes in the store"]),
    ("Never write note.txt", []),
    ("Never write the pronote.txt.", []),
    ("Never write STRASSE notes to disk", ["never write stra\u00dfe notes to disk"]),
    ("Never keep notes on disk " + "x" * 374, []),
    ("Never keep notes on disk " + "x" * 375, []),
    ("Never keep notes on disk " + "x" * 376, []),
    ("Never keep notes " + "x " * 192 + "on disk past the cap", []),
    ("Never keep notes on disk\u2028never keep notes on disk", []),
    ("Never keep notes on disk.\u2003Never keep plans on disk.\x1cDone", []),
]

PIECES = [
    "never", "No", "keep", "plan", "notes", "docs", "file", "store", "x.md",
    ".", "!", ": ", ":", "\n", " ", " ", " ", "\t", "- ", "#", "\u2026", "'",
]  # fmt: skip


class Lcg:
    def __init__(self, seed: int) -> None:
        self.state = seed

    def below(self, n: int) -> int:
        self.state = (self.state * 6364136223846793005 + 1442695040888963407) % 2**64
        return (self.state >> 33) % n


def _row(path: str, body: str, typed: list[str]) -> dict[str, Any]:
    WORDS.clear()
    for words in typed:
        WORDS.remember(path, "/w", words)
    lines = rule_lines(body)
    return {
        "body": body,
        "typed": typed,
        "lines": lines,
        "shas": [oi.line_sha(line) for line in lines],
        "spellings": [oi._spellings(line) for line in lines],
        "owner": oi.owner_lines(path, "/w", body),
    }


def generate() -> dict[str, bytes]:
    path = "/store/memory.sqlite"
    rng = Lcg(20261224)
    rows = [_row(path, body, typed) for body, typed in BODIES]
    for _ in range(1500):
        body = " ".join(
            PIECES[rng.below(len(PIECES))] for _ in range(6 + rng.below(12))
        )
        if rng.below(2):
            body = body.replace(" .", ".").replace(" : ", ": ")
        words = body.split()
        at = rng.below(len(words)) if words else 0
        typed = [" ".join(words[at:])] if rng.below(3) else [body]
        rows.append(_row(path, body, typed))
    WORDS.clear()
    return {"rule_line.jsonl": jsonl([{"k": "header", "cases": len(rows)}, *rows])}
