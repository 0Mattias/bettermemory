"""What a search that found nothing says.

An empty list read the same whether nothing is stored about the matter, a
filter left it out, the query held no word, or the match belongs to another
project, and only the first of those means that there is no point in asking
again. `why_empty` gives the one sentence that says which, with what to
change. It looks before it names an argument: each relaxation is asked of
the index (`resolve_search_pool`, one candidate), so it never sends the
caller to a second empty search.
"""

from __future__ import annotations

from typing import TYPE_CHECKING

from ..membership import SEARCH_UNSCOPED
from ..search_lexicon import fts_match_query

if TYPE_CHECKING:
    from collections.abc import Mapping

    from ..admission import Admission
    from ..store import Store

NO_WORD = (
    "`query` holds no word to search for, so nothing was searched. Say in it what "
    "the memory would be about."
)
NO_CALLER = (
    "No memory is listed here: bettermemory could not tell which project this "
    "folder belongs to."
)
FIRST_SESSION = (
    "No other session is on record yet, so there is none to list changes since. "
    "Leave `since_prior_session` out to search everything."
)
NO_CHANGE = (
    "Nothing that matches changed since another session was last active. Leave "
    "`since_prior_session` out to search everything."
)
NONE_STORED = "Nothing is stored yet."
NOWHERE = (
    "No memory matches, in this project or any other shown here. Try the words the "
    "memory itself would use."
)


def _and(names: list[str]) -> str:
    return " or ".join(f"`{name}`" for name in names)


def why_empty(
    store: Store,
    query: str,
    *,
    admission: Admission,
    auto_scope: bool,
    filters: Mapping[str, object],
    disabled: set[str],
) -> str:
    """The sentence for a search of `query` that listed nothing under
    `admission`. `filters` holds what the call passed for each argument that
    narrows a search, and `disabled` the session's own disabled scopes, which
    no argument lifts."""
    from .search import resolve_search_pool

    if admission.nothing is not None:
        return NO_CALLER
    if not fts_match_query(query):
        return NO_WORD
    if store.count_memories() == 0:
        return NONE_STORED
    given = [name for name, value in filters.items() if value]
    wide = admission.on(SEARCH_UNSCOPED)

    def found(under: Admission, kept: Mapping[str, object]) -> bool:
        excluded = {*disabled, *_texts(kept.get("exclude_scopes"))}
        pool = resolve_search_pool(
            store,
            query,
            scopes=_texts(kept.get("scopes")) or None,
            excluded_scopes=excluded,
            admission=under,
            client_filter=_text(kept.get("client")),
            model_filter=_text(kept.get("model")),
            size=1,
            hunches=True,
        )
        return bool(pool.memories)

    if given and found(admission, {}):
        return f"No memory matches with {_and(given)} as given. Without, some do."
    if auto_scope:
        if found(wide, filters):
            return (
                "No memory of this project matches. Some of other projects do: "
                "auto_scope=False lists them."
            )
        if given and found(wide, {}):
            return (
                "No memory of this project matches. Some of other projects do, with "
                f"auto_scope=False and without {_and(given)}."
            )
    return NOWHERE


def _texts(value: object) -> list[str]:
    return [str(item) for item in value] if isinstance(value, (list, tuple)) else []


def _text(value: object) -> str | None:
    return value if isinstance(value, str) and value else None


__all__ = ["why_empty"]
