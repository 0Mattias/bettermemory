"""What a text claims itself, apart from the quotes and dates that prove it."""

from __future__ import annotations

import time
from typing import Any

import pytest

from bettermemory.opposition import opposing_clause, own_words, statements
from bettermemory.outside_input import fold


@pytest.mark.parametrize(
    ("text", "kept", "left_out"),
    [
        (
            'Labels name the plant first. Dana, Mar 3, 2026: "never print the price '
            'on the front of a label".',
            "Labels name the plant first",
            "price",
        ),
        (
            'Labels carry no price (Dana wrote "nothing on the front please").',
            "Labels carry no price",
            "front",
        ),
        ('Call it "Moss" in every text.', "Moss", "\x00"),
    ],
)
def test_quotes_and_who_said_them_are_no_claims(
    text: str, kept: str, left_out: str
) -> None:
    own = own_words(text)
    assert kept in own
    assert left_out not in own


def test_a_text_that_is_only_a_quote_is_what_it_says() -> None:
    text = 'Dana: "never print the price on a label"'
    assert own_words(text) == text


def test_two_rules_that_share_a_day_and_a_speaker_do_not_clash() -> None:
    assert (
        opposing_clause(
            'Send the seed list on paper. Dana, Mar 3, 2026: "yes, do both of them".',
            'Never plant ferns in the sun. Dana, Mar 3, 2026: "no, do none of them".',
        )
        is None
    )
    assert opposing_clause(
        "Print the price on the front of the label.",
        'Never print the price on the front of the label. Dana: "no prices there".',
    )


WORDS = '"all rights reserved here"'


@pytest.mark.parametrize(
    ("stored", "text"),
    [
        ("Never deploy on Dec 24.", "Deploys run on December 24."),
        (
            "Never deploy to production on 2026-12-24.",
            "Deploy to production on Dec 24.",
        ),
        (
            f"Never write {WORDS} on the public site.",
            f"Write {WORDS} on the public site.",
        ),
        (
            "Never push to main (Dana, Mar 3, 2026).",
            "Since Apr 9, 2026, push to main.",
        ),
        (
            "Set the label margin 8 on every print.",
            "Set the label margin 12 on every print.",
        ),
    ],
)
def test_a_day_or_a_wording_a_rule_is_about_is_its_claim(
    stored: str, text: str
) -> None:
    assert opposing_clause(text, stored) == stored


@pytest.mark.parametrize(
    ("stored", "text"),
    [
        ("Never deploy to production on Dec 24.", "Deploy to production on Jan 7."),
        ("The office never opens on Dec 24.", "The office opens on Dec 23."),
        (
            "The seed list was sent out on paper on Mar 3.",
            "The seed list was sent out on paper on Apr 4.",
        ),
        (
            f"Never write {WORDS} on the public site.",
            'Write "made by hand in Norway" on the public site.',
        ),
    ],
)
def test_two_days_or_wordings_do_not_clash(stored: str, text: str) -> None:
    assert opposing_clause(text, stored) is None


def test_an_edit_takes_no_outside_mark_away() -> None:
    def row(tool: str) -> dict[str, Any]:
        return {"kind": "outside_input", "id": "A", "door": "write", "tools": [tool]}

    rows = [row("WebFetch")]
    rows += [row(f"mcp__mail__read{i}") for i in range(30)]
    label = fold(rows, ["A"])
    assert label["A"].tools[0] == "WebFetch"


@pytest.mark.parametrize("run", [", ", ": ", " ", '" '])
def test_a_long_run_of_marks_is_read_at_once(run: str) -> None:
    text = 'Dana: "one two three". ' + run * 40_000 + "The lamp is red."
    started = time.perf_counter()
    assert "red" in own_words(text) and statements(text)
    assert time.perf_counter() - started < 5


def test_a_long_text_with_one_quote_is_read_at_once() -> None:
    """Each word was a new start for the reading of who said it."""
    text = '"one two three". ' + "red lamp stands here " * 5_000
    started = time.perf_counter()
    kept = "two" in own_words(text)
    assert not kept
    assert time.perf_counter() - started < 5


def test_a_clause_that_lacks_a_thing_a_thousand_times_is_read_in_one_go() -> None:
    """Each "without" was read on to the end of the clause: 80 kilobytes took
    six seconds of every write beside a rule."""
    body = "Deploy " + "without a review " * 5_000
    began = time.process_time()
    assert statements(body)
    assert time.process_time() - began < 1.5
