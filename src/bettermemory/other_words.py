"""The other words people ask with, kept beside a memory for the search.

Search is lexical: a question finds a memory only through a word the two
share, and months later the question is rarely put in the memory's own
words. So a memory can carry other wordings, short askings a model wrote
after reading it (`bettermemory care`), and a search ranks the memory by
its body and those words together. No model runs here: the words are given
to the store, and ranking stays lexical and deterministic.

Measured on the committed retrieval bench (1,080 memories, 120 questions,
three authors who never saw each other's text: `bench/retrieval/`,
``--other-words``): the right
memory is first for 35% of the plain questions instead of 22%, and among
the first five for 67% instead of 48%.

The words are an index, never content. They are ranked by and shown to
nobody: not in a hit, a snippet, a brief or a pointer, and no gate, rule
check, duplicate check or review reads them.

**Where they are kept.** One ``other_words`` event row on the signed log
per memory and body: the memory's ``id``, the sha256 of the body the words
were written for (``body_hash``), the ``words``, each under ``body``, the
name the audit export redacts, and the ``run`` that brought them. The
newest row of a memory counts, and only while the body is the one it
names, so an edit by any path puts the memory back to its own words. A
forget erases every row under the memory's id with the rest of what it
said (`erasure.erased_payload`). The rows are this machine's own: they are
not synced.
"""

from __future__ import annotations

import threading
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import datetime, timezone
from typing import TYPE_CHECKING, Any

from . import _caches
from .search_lexicon import _expand_kebab, _strip_stopwords, tokenize
from .store_rows import body_sha256

if TYPE_CHECKING:
    from .models import Memory
    from .store import Store

__all__ = [
    "KIND",
    "MAX_CHARS",
    "MAX_WORDINGS",
    "Wordings",
    "check",
    "keep",
    "wordings",
]

KIND = "other_words"
#: The most wordings one memory keeps, and the most characters of all of
#: them. The bench's had five or six, 60 words at most.
MAX_WORDINGS = 8
MAX_CHARS = 600

_EPOCH = datetime(1970, 1, 1, tzinfo=timezone.utc)


def check(words: object) -> list[str]:
    """`words` as they are kept: each on one line, blanks and repeats left
    out. ValueError for anything that is not a list of short texts, one
    with a credential in it, or one with a chat-template control token."""
    from .control_tokens import find_control_tokens
    from .credentials import find_credential_markers

    if not isinstance(words, list) or not all(isinstance(w, str) for w in words):
        raise ValueError("the words are a list of texts")
    kept = list(dict.fromkeys(" ".join(w.split()) for w in words if w.strip()))
    if len(kept) > MAX_WORDINGS or sum(map(len, kept)) > MAX_CHARS:
        raise ValueError(
            f"at most {MAX_WORDINGS} wordings and {MAX_CHARS} characters in all"
        )
    text = "\n".join(kept)
    if find_credential_markers(text) or find_control_tokens(text):
        raise ValueError("the words hold a credential or a control token")
    return kept


def keep(recorder: Any, memory: Memory, words: Sequence[str], *, run: str) -> None:
    """Write the ``other_words`` row for `memory`'s current body. An empty
    list is kept too: it says the memory was read and needs none."""
    recorder.record(
        "other_words",
        id=memory.id,
        body_hash=body_sha256(memory.body),
        words=[{"body": wording} for wording in words],
        run=run,
    )


@dataclass(frozen=True)
class Wordings:
    """What the store's newest ``other_words`` rows say: `rows` maps a
    memory's id to the body's sha256 and the words, `terms` a search term
    to the ids whose words hold it, and `streams` an id to its words as the
    rankers read a body."""

    rows: Mapping[str, tuple[str, tuple[str, ...]]] = field(default_factory=dict)
    streams: Mapping[str, tuple[str, ...]] = field(default_factory=dict)
    terms: Mapping[str, frozenset[str]] = field(default_factory=dict)

    def fits(self, memory: Memory) -> bool:
        """Whether `memory` was read for the body it has now, words or none."""
        row = self.rows.get(memory.id)
        return row is not None and row[0] == body_sha256(memory.body)

    def candidates(self, query_tokens: Iterable[str], limit: int) -> list[str]:
        """The ids whose words hold a term of the query, the rarest terms
        counting most, at most `limit`."""
        scores: dict[str, float] = {}
        for term in dict.fromkeys(query_tokens):
            ids = self.terms.get(term, frozenset())
            for memory_id in ids:
                scores[memory_id] = scores.get(memory_id, 0.0) + 1.0 / len(ids)
        return sorted(scores, key=lambda i: (-scores[i], i))[:limit]

    def index_text(self, memory: Memory) -> str:
        """The words of `memory` as its index text, or "" when it has none
        or they were written for another body."""
        if memory.id not in self.streams or not self.fits(memory):
            return ""
        return " ".join(self.streams[memory.id])


def _stream(words: Iterable[str]) -> tuple[str, ...]:
    return tuple(_expand_kebab(tokenize("\n".join(words))))


def _fold(rows: Iterable[Mapping[str, Any]], onto: Wordings) -> Wordings:
    """`onto` with the rows that came after it."""
    newest: dict[str, tuple[str, tuple[str, ...]]] = {}
    for row in rows:
        memory_id, sha, words = row.get("id"), row.get("body_hash"), row.get("words")
        if (
            isinstance(memory_id, str)
            and isinstance(sha, str)
            and isinstance(words, list)
        ):
            kept = (w.get("body") for w in words if isinstance(w, dict))
            newest[memory_id] = (sha, tuple(w for w in kept if isinstance(w, str)))
    streams = dict(onto.streams)
    moved: dict[str, set[str]] = {}

    def ids_of(term: str) -> set[str]:
        return moved.setdefault(term, set(onto.terms.get(term, ())))

    for memory_id, (_sha, words) in newest.items():
        for term in set(_strip_stopwords(list(streams.pop(memory_id, ())))):
            ids_of(term).discard(memory_id)
        if words:
            streams[memory_id] = _stream(words)
            for term in set(_strip_stopwords(list(streams[memory_id]))):
                ids_of(term).add(memory_id)
    terms = {**onto.terms, **{term: frozenset(ids) for term, ids in moved.items()}}
    return Wordings(
        rows={**onto.rows, **newest},
        streams=streams,
        terms={term: ids for term, ids in terms.items() if ids},
    )


# One store's fold, kept while neither the newest row of the kind nor the
# newest erase (which can take a row's words away) has moved. New rows are
# folded onto it, an erase starts it over. Exact.
_LOCK = threading.Lock()
_HELD: dict[str, tuple[tuple[int, int], Wordings]] = {}
_HELD_STORES = 8


@_caches.register
def _clear() -> None:
    with _LOCK:
        _HELD.clear()


def wordings(store: Store) -> Wordings:
    """The words the store's memories carry now."""
    from .log import ERASED

    mark = (store.newest_seq(KIND), store.newest_seq(ERASED))
    if not mark[0]:
        return Wordings()
    key = str(store.path)
    with _LOCK:
        held = _HELD.get(key)
    if held is not None and held[0] == mark:
        return held[1]
    onto, after = Wordings(), 0
    if held is not None and held[0][1] == mark[1] and held[0][0] < mark[0]:
        onto, after = held[1], held[0][0]
    folded = _fold(store.events_of_kinds((KIND,), since=_EPOCH, after=after), onto)
    with _LOCK:
        while len(_HELD) >= _HELD_STORES and key not in _HELD:
            _HELD.pop(next(iter(_HELD)))
        _HELD[key] = (mark, folded)
    return folded
