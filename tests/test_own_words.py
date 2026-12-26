"""What a text claims itself, apart from the quotes and dates that prove it."""

from __future__ import annotations

import time

import pytest

from bettermemory.opposition import WHEN, opposing_clause, own_words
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
            f"Beds are dug in March.\n{WHEN}spades, soil orders, spring plans",
            "Beds are dug in March",
            "soil",
        ),
        ('Call it "Moss" in every text.', "Moss", "\x00"),
    ],
)
def test_quotes_dates_and_occasions_are_no_claims(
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


def test_an_edit_takes_no_outside_mark_away() -> None:
    def row(*tools: str) -> dict[str, object]:
        return {"kind": "outside_input", "id": "A", "door": "write", "tools": tools}

    rows = [row("connection:phone", "marked from_outside")]
    rows += [row(f"connection:n{i}") for i in range(30)]
    label = fold([{**r, "tools": list(r["tools"])} for r in rows], ["A"])  # type: ignore[arg-type,call-overload]
    assert label["A"].tools[0] == "marked from_outside"


def test_a_long_text_with_one_quote_is_read_at_once() -> None:
    """Each word was a new start for the reading of who said it."""
    text = '"one two three" ' + "red lamp stands here " * 5_000
    started = time.perf_counter()
    kept = "two" in own_words(text)
    assert not kept
    assert time.perf_counter() - started < 5
