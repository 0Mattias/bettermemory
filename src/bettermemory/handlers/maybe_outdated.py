"""The older memories a change told in free words may put out of date.

What a write surely replaces is linked, and what disagrees with it on a value
is filed (`write_settle`). "We stopped using Sentry" is neither to a rule that
compares values, so both notes stood as current without a word. The reply names
the older ones (`told_change`) with the call that replaces one, and changes
nothing: which of them is meant is the writer's to say."""

from __future__ import annotations

import json
from collections.abc import Collection
from typing import TYPE_CHECKING, Any

from ..models import Category
from ..search import raw_content_tokens
from ..supersession import claim_sized
from ..told_change import may_be_about, read_change
from .write_matches import in_force_among
from .write_settle import first_words

if TYPE_CHECKING:
    from ..admission import RecordView
    from ..store import Store

__all__ = ["name_older"]

#: The most a reply names, and how many of the memories that share the most
#: words with the write are read for them.
_NAMED = 3
_READ = 200

_HINT = (
    "This says that something changed, and each memory under `maybe_outdated` may "
    "be how it was before. Nothing was changed there. If {id} is out of date "
    'now, call memory_update(id="{by}", links={links}). A rule also needs '
    "said=<the user's words>. If it still holds, there is nothing to do."
)


def _older(store: Store, by: str, body: str, view: RecordView) -> list[str]:
    told = read_change(body) if claim_sized(body) else None
    if told is None:
        return []
    shares = store.digest_shares(raw_content_tokens(body), removed=False, floor=0)
    if not shares:
        return []
    shares = sorted(shares, key=lambda share: -share.shared)[:_READ]
    ids = [share.id for share in shares if share.id != by]
    view.prime(ids)
    ids = [i for i in ids if view.admits_id(i)]
    found = [
        memory.id
        for memory in store.get_many(ids)
        if memory.category != Category.HUNCH
        and claim_sized(memory.body)
        and may_be_about(told, memory.body)
    ]
    return in_force_among(store, found, view)


def name_older(
    store: Store,
    response: dict[str, Any],
    body: str,
    view: RecordView,
    answered: Collection[str] = (),
) -> dict[str, Any]:
    """`response`, to a write of `body` that committed, with the memories the
    change it tells may be about. Those the write replaced, marked or filed a
    disagreement with are named there already, and the call `answered` for
    others."""
    told = set(answered)
    for key in ("supersedes", "extends", "conflicts_filed"):
        told.update(str(row["id"]) for row in response.get(key) or ())
    by = str(response["id"])
    older = [i for i in _older(store, by, body, view) if i not in told][:_NAMED]
    if not older:
        return response
    words = first_words(store, older)
    older = [i for i in older if words.get(i) is not None]
    if not older:
        return response
    links = [
        link.model_dump(mode="json", exclude_none=True)
        for link in store.load_one(by).links
    ]
    links.append({"type": "supersedes", "target_id": older[0]})
    hint = _HINT.format(id=older[0], by=by, links=json.dumps(links))
    return {
        **response,
        "maybe_outdated": [{"id": i, "text": words[i]} for i in older],
        "hint": f"{response['hint']} {hint}" if response.get("hint") else hint,
    }
