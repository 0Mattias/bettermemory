"""The rules in force that a new rule says again, or speaks beside (ENG-408).

A write is compared with the store by the words the two share, which short
rules in other words have few of. A rule is therefore compared with every rule
in force where it is written: one that says it again is counted on the one
that stands (`restated`), and one about the same thing is named with it in the
reply (`with_rules`), for the writer to see whether the two agree."""

from __future__ import annotations

from collections.abc import Collection, Sequence
from typing import TYPE_CHECKING

from .. import standing as _standing
from .._response import SIMILAR_HITS_SHOWN
from ..models import Category, Memory, SimilarHit, snippet_for
from ..restating import about_one_thing, restates
from ..search import raw_content_tokens

if TYPE_CHECKING:
    from ..admission import RecordView
    from ..store import Store

__all__ = ["restated", "with_rules"]


def _rules(store: Store, view: RecordView) -> list[Memory]:
    """The rules a session there is shown: none that waits for the user."""
    if not _standing.asking():
        return []
    ids = _standing.standing_ids(store, view)
    waits = store.outside_withheld(ids) if ids else frozenset()
    return store.get_many([i for i in ids if i not in waits]) if ids else []


def restated(store: Store, body: str, view: RecordView) -> list[str]:
    """The rules in force that say what the rule `body` says."""
    return [m.id for m in _rules(store, view) if restates(body, m.body)]


def with_rules(
    store: Store,
    body: str,
    view: RecordView,
    related: Sequence[SimilarHit],
    told: Collection[str],
) -> list[SimilarHit]:
    """`related`, the memories the reply to the rule `body` lists, with the
    rules about one thing with it that it leaves out, less those the call
    answered for (`told`). They stand among the ones the reply shows."""
    known = {*told, *(hit.id for hit in related)}
    words = raw_content_tokens(body)
    found = []
    for rule in _rules(store, view):
        if rule.id in known or rule.category == Category.AMBIENT:
            continue
        if about_one_thing(body, rule.body):
            theirs = raw_content_tokens(rule.body)
            shared = len(words & theirs) / max(len(words | theirs), 1)
            found.append(_hit(rule, shared))
    found.sort(key=lambda hit: -hit.similarity)
    kept = max(SIMILAR_HITS_SHOWN - len(found), 0)
    return [*related[:kept], *found, *related[kept:]]


def _hit(rule: Memory, similarity: float) -> SimilarHit:
    return SimilarHit(
        id=rule.id,
        scopes=list(rule.scopes),
        confidence=rule.confidence,
        snippet=snippet_for(rule.body),
        similarity=round(similarity, 4),
        relevance="medium",
        created=rule.created,
        updated=rule.updated,
    )
