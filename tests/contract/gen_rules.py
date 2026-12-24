"""Cases for `rules.py`'s reading of one record.

The native build reads them in
``native/crates/bettermemory-core/tests/golden_rules.rs``. The header pins
the patterns' texts. A row is one of:

- ``para``: ``first_paragraph(b)``;
- ``text``: ``rule_text(b)``;
- ``rule``: ``reads_as_rule`` of a record with the category ``c`` (null for
  none), the source ``src`` and the body ``b``.

No row depends on the platform or the Python release: every character
outside ASCII here reads the same in every Unicode version.
"""

from __future__ import annotations

from datetime import datetime, timezone
from typing import Any

from bettermemory import rules
from bettermemory.models import Category, Confidence, Memory, Source

from ._common import jsonl

_AT = datetime(2026, 1, 2, 3, 4, 5, tzinfo=timezone.utc)

_PARAGRAPHS = (
    "",
    "   ",
    "one line",
    "  one line  ",
    "one\ntwo",
    "one\n\ntwo",
    "one\n \t \ntwo\n\nthree",
    "\n\n  first\n\nsecond",
    "one\r\n\r\ntwo",
    "one  \n\n\n\ntwo",
    "one\u00a0\n\u00a0\ntwo",
    "one\x0b\x0ctwo",
    # What only leads to the next: a heading, an introduction, a title.
    "# One\n\ntwo\n\nthree.",
    "# One\ntwo\n\nthree.",
    "one:\n\ntwo.\n\nthree.",
    "one\ntwo:\n\nthree.\n\nfour.",
    "**One**\n\ntwo.\n\nthree.",
    "**One.**\n\ntwo.",
    '"One!"\n\ntwo.',
    "One\u2026\n\ntwo.",
    "\u4e00\u3002\n\ntwo.",
    "Never one\n\ntwo.",
    "- one\n\n- two\n\nthree.",
    "# One\n\n## Two",
    # Lists with empty lines between their items, and what directs later.
    "One\n\n1. two\n\n2) three\n\nfour.\n\n- five",
    "One\n\n\u2022 two\n\n+ three\n\n* four\n\nWhy.",
    "One.\n\nNever two.\n\nWhy.\n\nRule: three.\n\nDon\u2019t four.",
    "One.\n\n- never two\n\n- three\n\nWhy.\n\n- four",
    "1.two\n\nthree.",
)

_BODIES = (
    # It names itself a rule.
    "Rule: tests run before a push.",
    "ruling, 2026-10-23: the tag waits for the owner.",
    "**Owner's rule:** no push on a Friday.",
    "## Standing order: deploy from main.",
    "> - User's directive (security): keys stay local.",
    "House rule: tabs.",
    "standing\norder: x",
    # The label is not the paragraph's start, has no colon, or is too far
    # from it.
    "The rule: x",
    "Rules: x",
    "Rules: never x",
    "The user's standing rules:\n\n- Never push to main.",
    "the owner's rulings, by topic: from now on, x",
    "The house directives: x",
    "# Commits\n\nNever mention the vendor.",
    "**Commits**\n\nRuling: x",
    "Commits\n\nThe owner's rules: always x",
    "Commits\n\nThe owner's rules: x",
    "Commits:\n\nNo.\n\nRuling: x",
    "Commits.\n\nNever mention the vendor.",
    "Ruler: x",
    "Rule of thumb. Keep it: short.",
    "Rule\nof: x",
    "Rule " + "x" * 59 + ": y",
    "Rule " + "x" * 60 + ": y",
    "Context first.\n\nRule: x",
    "",
    # It directs later work.
    "Never push to main.",
    "NEVER push to main.",
    "Deploys always go through CI.",
    "You must not merge on red.",
    "You mustn't merge on red.",
    "You must merge on green.",
    "Do  not\nmerge on red.",
    "Don't merge on red.",
    "Don\u2019t merge on red.",
    "Don\u2018t merge on red.",
    "Merging on red is not allowed.",
    "No emojis allowed.",
    "No more emojis ever.",
    "No emojis in the commit messages allowed.",
    "No emojis in any of the commit messages allowed.",
    "No caf\u00e9 ever.",
    "Force pushes are forbidden.",
    "From now on, tag from main.",
    # It does not.
    "The job nevertheless runs.",
    "Mustard is yellow.",
    "Now on to the next.",
    "The port is 6543.",
    "The port is 6543.\n\nNever change it.",
)


def _record(c: Category | None, src: Source, b: str) -> Memory:
    return Memory(
        id="01ARZ3NDEKTSV4RRFFQ69G5FAV",
        created=_AT,
        updated=_AT,
        scopes=["global"],
        confidence=Confidence.MEDIUM,
        source=src,
        body=b,
        category=c,
    )


def _rule(c: Category | None, src: Source, b: str) -> dict[str, Any]:
    return {
        "k": "rule",
        "c": None if c is None else c.value,
        "src": src.value,
        "b": b,
        "r": rules.reads_as_rule(_record(c, src, b)),
    }


def _cases() -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = [
        {"k": k, "b": b, "r": read(b)}
        for k, read in (("para", rules.first_paragraph), ("text", rules.rule_text))
        for b in _PARAGRAPHS
    ]
    for b in _BODIES:
        out.append(_rule(None, Source.EXPLICIT, b))
        out.append(_rule(None, Source.INFERRED, b))
    # The category and the source, over a label and over directing words.
    for b in ("Rule: x", "Never x"):
        for c in (None, *Category):
            for src in Source:
                out.append(_rule(c, src, b))
    return out


def generate() -> dict[str, bytes]:
    cases = _cases()
    header = {
        "k": "header",
        "cases": len(cases),
        "paragraph": rules._PARAGRAPH.pattern,
        "label": rules._LABEL.pattern,
        "labels": rules._LABELS.pattern,
        "listed": rules._LISTED.pattern,
        "closers": rules._CLOSERS,
        "stops": rules._STOPS,
        "directs": rules._DIRECTS.pattern,
        "user": sorted(source.value for source in rules.USER_SOURCES),
    }
    return {"rules.jsonl": jsonl([header, *cases])}
