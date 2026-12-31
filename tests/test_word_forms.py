"""A question finds a memory that holds its words in another form.

`word_forms` reads the other spellings of a query's words, the full-text
index is asked for them and the rankers count them. The tests go through
production's pool, since a spelling only one of the two knew would be a
memory scored and never drawn, or drawn and never scored.
"""

from __future__ import annotations

import sys
from pathlib import Path
from typing import Any

import pytest

from bettermemory import search_lexicon, word_forms
from bettermemory.handlers.search import resolve_search_pool
from bettermemory.search import search
from bettermemory.store import Store

_BENCH = Path(__file__).resolve().parents[1] / "bench" / "retrieval"


def _found(tmp_path: Path, body: str, query: str) -> list[Any]:
    store = Store(tmp_path / "store")
    store.write(content=body, scopes=["tools"])
    store.write(content="The kettle is on the second shelf.", scopes=["kitchen"])
    pool = resolve_search_pool(store, query)
    return search(
        pool.memories, query, corpus_stats_provider=pool.corpus_stats_provider
    )


@pytest.mark.parametrize(
    ("query", "body"),
    [
        ("commit", "Run the formatter before committing."),
        ("committing", "Every commit is signed."),
        ("deployment", "We deploy on Tuesdays."),
        ("deploy", "Deployments wait for a second person."),
        ("retry a charge", "Charges are retried twice."),
        ("validate", "Validation happens on blur."),
        ("configuration", "The proxy is configured by Ansible."),
        ("migrate", "The migration took nine minutes."),
        ("notify", "A notification is sent once."),
        ("cache", "Caching is off for previews."),
        ("suppression", "The address is suppressed after two bounces."),
        ("management", "Tariffs are managed by Ines."),
        ("removal", "Old flags are removed after a month."),
        ("who chose this", "Ines has chosen the blue one."),
        ("organisation", "Organized by quarter."),
        ("installing", "Installed with one command."),
        ("releasing", "A release is signed."),
        ("release", "Released on Tuesdays."),
        ("note", "It was noted in the log."),
        # A noun in "-ment" or "-ion" that is a verb as well.
        ("implement", "The implementation is in Rust."),
        ("document", "Every flag is documented."),
        ("partition", "The events are partitioned by month."),
        ("embed", "The embedding is made at night."),
        # A word with a form no rule makes has the others too.
        ("run", "Running it twice is safe."),
        ("build", "Building takes nine minutes."),
        ("index", "Indexing waits for the import."),
        ("pay", "Payment is due in March."),
        ("decision", "We decided against Kafka."),
        # Two words for a name written in one, and the other way round.
        ("payment service", "PaymentService owns the table."),
        ("PaymentService", "The payment service owns the table."),
        ("get user by id", "getUserById reads the primary."),
        ("getUserById", "Get a user by their id from the primary."),
        ("pager duty", "PagerDuty wakes Ines."),
        ("unlockAccount", "Run unlock_account.py."),
        ("audit_events", "AuditEvents are kept for a year."),
        ("time zone", "The timezone is UTC."),
        # German endings, for a German question.
        ("wer macht die Schulungen", "Eine Schulung dauert zwei Stunden."),
        ("wann wurde gekündigt, welche Kündigung", "Wir kündigen im März."),
        ("wo sind die alten Rechner", "Ein alter Rechner steht im Keller."),
    ],
)
def test_another_form_of_a_word_is_found(tmp_path: Path, query: str, body: str) -> None:
    (hit,) = _found(tmp_path, body, query)
    assert hit.snippet == body


@pytest.mark.parametrize(
    ("query", "body"),
    [
        ("production", "The product has two names."),
        ("reaction", "React is pinned."),
        ("statement", "The state is kept in Redis."),
        ("department", "Trains depart on the hour."),
        ("string", "It rings twice."),
        ("station", "It is stateless."),
        ("during", "The surface is durable."),
        ("police", "The policies are public."),
        # The words of a name count when all of them are there.
        ("PaymentService", "The payment is late."),
        ("userId", "The user is new."),
        # "Test" and "Tester" are two things in an English question.
        ("tester", "Testen Sie das Programm."),
    ],
)
def test_two_things_that_only_look_alike_stay_apart(
    tmp_path: Path, query: str, body: str
) -> None:
    assert _found(tmp_path, body, query) == []


def test_the_word_asked_for_leads_its_other_forms(tmp_path: Path) -> None:
    store = Store(tmp_path / "store")
    exact = store.write(content="The deployment is blue.", scopes=["tools"])
    store.write(content="The deploying is blue.", scopes=["tools"])
    pool = resolve_search_pool(store, "deployment")
    hits = search(pool.memories, "deployment")
    assert len(hits) == 2
    assert hits[0].id == exact.id


def test_a_snippet_opens_where_the_other_form_stands(tmp_path: Path) -> None:
    body = "The kettle is descaled in spring. " * 12 + "Deploying waits for Ines."
    (hit,) = _found(tmp_path, body, "deployment")
    assert "Deploying waits" in hit.snippet
    assert hit.match_terms == ["deployment"]


def test_a_letter_or_two_is_a_query_like_any_other() -> None:
    letters = "abcdefghijklmnopqrstuvwxyz"
    for query in (*letters, *(a + b for a in letters for b in letters)):
        tokens = search_lexicon.tokenize(query)
        reading = search_lexicon.query_reading(query, tokens)
        assert all(len(form) > 2 for form in reading.others(tokens[0]))
    assert search_lexicon.query_reading("e", ["e"]) == word_forms.NOTHING


def test_a_long_message_is_searched_by_its_own_words() -> None:
    words = " ".join(f"word{chr(97 + i % 26)}{chr(97 + i // 26)}" for i in range(40))
    tokens = search_lexicon.tokenize(words)
    assert search_lexicon.query_reading(words, tokens) == word_forms.NOTHING


def _bench() -> Any:
    sys.path[:0] = [str(_BENCH), str(_BENCH.parent)]
    try:
        import short  # type: ignore[import-not-found]
    finally:
        del sys.path[:2]
    return short


def test_the_pool_holds_every_memory_the_rankers_score(tmp_path: Path) -> None:
    """Every question of the bench, over its memories: what a ranking of the
    whole store finds, the index's match finds too."""
    bench = _bench()
    store, ids = bench.build(tmp_path / "store", alone=True)
    everything = store.load_all()
    assert len(everything) == len(ids)
    missed = []
    for row in bench.read(bench.QUESTIONS):
        query = row["question"]
        drawn = {i for i, _ in store.query_candidates(query, max_results=500)}
        hits = search(everything, query, max_results=500, now=bench.NOW)
        missed += [(query, hit.id) for hit in hits if hit.id not in drawn]
    assert missed == []


def test_names_and_forms_on_the_bench() -> None:
    """The floor under what the bench measured, among the short memories
    alone: every question by a name leads with its memory."""
    bench = _bench()
    places = bench.run(alone=True, held=False)
    names = [place for name, place in places.items() if name.startswith("names:")]
    forms = [place for name, place in places.items() if name.startswith("forms:")]
    assert (len(names), names.count(1)) == (20, 20)
    assert forms.count(1) >= 18
