"""The everyday words a question is put in, which a search leaves out.

"Why did we do the export", "which one is the export" and "how should we use
the export" ask about the export. The stopword lists hold "do", "we" and
"which", and not "did", "one", "should" or "use", so those counted as
content: the keyword leg, which weighs no word by its rarity, put a memory
with "did" twice ahead of the one that names the export, and the fused order
gives that leg half the say.

On the retrieval bench (`bench/retrieval/results/query-words-*-2026-12-25.json`,
120 questions over 1,080 memories, the production pool) leaving them out
moves the questions as asked from 26 to 28 right at first place and from 57
to 58 in the first five, and moves no other probe down; the 20 questions of
the second set (``v2-``) go from 7 to 8 and stay at 12.

The words are left out of the query only, and only while another word
remains. They are no stopwords: those are left out of the store's statistics
and of the index's spelling too, so a word added there respells every store
(`search_lexicon._spelling_tables` reads every table of that module, which
is why this one stands apart from it). Verbs of the trade ("get", "make",
"run", "set") stay in, as they are often what is asked for.
"""

from __future__ import annotations

__all__ = ["QUERY_FILLER", "without_filler"]

#: As `search_lexicon.tokenize` spells them: did, made, one, ones, our,
#: ours, shall, should, use, used, uses, using.
QUERY_FILLER = frozenset(
    {"did", "mad", "one", "our", "shall", "should", "use", "used", "using"}
)


def without_filler(tokens: list[str], spoken: list[str]) -> list[str]:
    """`tokens` less `QUERY_FILLER`, or all of them when nothing else is
    there: "what do we use" is still asked by "use". `spoken` is the query
    with its stopwords in place. A "one" right after a word that stays is
    the name of that thing and stays too: without it "when is phase one
    due" is answered by phase two as well."""
    named = set(tokens) - QUERY_FILLER
    counted = any(
        word == "one" and before in named for before, word in zip(spoken, spoken[1:])
    )
    kept = [
        token
        for token in tokens
        if token not in QUERY_FILLER or (counted and token == "one")
    ]
    return kept or tokens
