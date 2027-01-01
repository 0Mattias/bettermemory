"""What an update is checked against: the rules in force (ENG-112, ENG-408).

What a memory says is read against the rules before it is in force.
`memory_write` does that as it settles a write; this module does it for a
`memory_update` that leaves its memory standing and in force with a
statement nothing has read (`standing.makes_standing`): its body edited
while it stays standing, a `standing` answer that makes it standing, or its
category made ambient. An edit of a fact, and one that makes a hunch a fact,
is read as well (`_claims_anew`): it would otherwise be the way round a write
the rules refuse. `bettermemory review standing` sends an
answer that would make a memory in force standing here, one memory at a
time (`handlers.standing`).

The check is the write's (`write_settle.rules_against`): a rule in force the
new text cannot hold beside, or replaces, refuses the edit, quoted, unless
the call carries the user's words, and then the edit takes the rule's
place, or says in `review.relation` that the rule is about something else.

A memory out of force is not read here. One that comes back into force
standing (the memory replacing it removed or unlinked, or itself restored,
ENG-200) is held out of force (`standing.held_ids`) until a change through
here reads it: any update that leaves it standing does, and the commit
releases it (`RuleCheck.releases`, `release`). So does an update that makes
a memory that came back while it was not standing standing: its read drops
the mark that would hold it. Each door that holds one names it in its reply
(`held_reply`).
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from collections.abc import Set as AbstractSet
from dataclasses import dataclass, field, replace
from typing import TYPE_CHECKING, Any

from .. import review as _review
from .. import standing as _standing
from ..in_force import in_force
from ..models import Category, LinkType, Memory, MemoryLink, SimilarHit
from . import _guard
from . import everywhere as _everywhere
from . import rules_alike as _alike
from . import write_settle as _settle
from ._shared import caller_anchoring
from .write import MAX_LINKS

if TYPE_CHECKING:
    from .._handlers import ToolHandlers
    from ..admission import RecordView
    from ..location import Caller

__all__ = [
    "RuleCheck",
    "after_commit",
    "check_rules",
    "held_reply",
    "release",
    "rule_links",
    "with_held",
]

_HELD_HINT = "Each memory under `held` is standing and came back through this call. "


@dataclass(frozen=True)
class RuleCheck:
    """What the check of a change that makes a rule found: the refusal its
    rules call for, or the rules the change replaces on the user's `words`
    and the ones it leaves in force beside it (`still`), as a refusal quotes
    them.
    `texts` holds the first words of each rule it replaces
    (`write_settle.retired_texts`).
    `releases` says the memory carries a ``returned`` mark (ENG-200), which
    this read lets the commit drop."""

    refusal: dict[str, Any] | None = None
    replaces: list[str] = field(default_factory=list)
    still: list[dict[str, Any]] = field(default_factory=list)
    words: _guard.Words | None = None
    texts: Mapping[str, str] = field(default_factory=dict)
    releases: bool = False
    #: The rules about one thing with a new one, which its reply names, and
    #: the view they are in force under (`rules_alike`).
    beside: Sequence[SimilarHit] = ()
    view: RecordView | None = None


def check_rules(
    deps: ToolHandlers,
    memory: Memory,
    *,
    body: str,
    category: str | None,
    probability: float | None,
    links: Sequence[MemoryLink],
    said: str | None,
    review: Mapping[str, Any] | None = None,
    disabled: AbstractSet[str] = frozenset(),
    holds: bool = False,
    scopes: Sequence[str] | None = None,
    widens: bool = False,
) -> RuleCheck | None:
    """Take an update of `memory` that leaves `body`, `category` and the
    standing answer `probability`; return None when it makes no standing
    statement (`standing.makes_standing`) and no new claim (`_claims_anew`),
    or the write's questions are off, else what the rules in force say of it.
    A rule the memory already spoke against refuses no edit that leaves it a
    fact. The memories `links` already
    names are not read again, nor the ones `review.relation` says it does
    not disagree with; a rule it says the change conflicts with or replaces
    is taken as one, and is the only kind the user's words replace
    (`write_settle.settle`). The ones that replaced `memory` stand as they
    are (`write_settle.apart_from`). A marked memory the change leaves not
    standing is released when the change `holds`, says that the memory does
    (`uncovered.says_it_holds`).

    `widens` says the change has the rule hold in every project (it leaves
    `scopes`): then it is read as a write for every project is, whether or
    not its text is new, a rule it replaced in its own project alone is
    named, since it would go everywhere, and one that says other things too
    refuses the change. Raises `review.ReviewAnswerError` for a `review` it
    cannot read, or an answer about a memory that is not active, and a
    ValueError for one that names a memory that replaced this one."""
    answers = _review.parse_update_answers(review)
    if _review.current_tau() is None:
        return None
    states = _standing.makes_standing(
        deps.store,
        memory.id,
        category=category,
        probability=probability,
        body_changed=body != memory.body,
    )
    # A fact that came back into force and stays a plain one: a change that
    # says it holds settles its mark (`standing.out_of_force`), and no other
    # one does.
    plain = not _standing.is_standing(category, probability)
    marked = bool(deps.store.returned_rows([memory.id]))
    settles = holds and plain and marked
    _, caller = caller_anchoring(deps.store, deps.config)
    if not (
        widens
        or states
        or settles
        or _claims_anew(deps, memory, caller, body, category)
    ):
        return None
    releases = marked and (settles or not plain)
    everywhere = widens or _everywhere.recorded_everywhere(deps.store, memory.id)
    views = _settle.views_of(deps.store, caller, everywhere=everywhere)
    replaced = [link.target_id for link in links if link.type == LinkType.SUPERSEDES]
    taken = (
        _standing.replaced_here_alone(deps.store, memory.id, replaced) if widens else []
    )
    apart = _settle.apart_from(
        deps.store, memory.id, scopes or memory.scopes, caller, everywhere=everywhere
    )
    excluded = [memory.id, *(link.target_id for link in links), *apart]
    named: list[str] = []
    if answers is not None:
        given = list(answers.relation)
        active = [m.id for m in deps.store.get_many(given)] if given else []
        _review.check_answered_ids(answers, active, form=_review.UPDATE_ANSWER_FORMAT)
        for target, label in answers.relation.items():
            keeps = label in _settle.NO_DISAGREEMENT
            (excluded if keeps else named).append(target)
        _settle.check_no_circle(deps.store, memory.id, named)
    report, quotes = _settle.bearing(
        deps, body, views, replaced=excluded, settled=named, disabled=disabled
    )
    if not (widens or states or settles) and memory.category != Category.HUNCH:
        # What the memory said of a rule before this edit is no news of it.
        before, stood = _settle.bearing(
            deps, memory.body, views, replaced=excluded, settled=named
        )
        known = {*stood, *(m.memory_id for m in (before.supersedes if before else ()))}
        quotes = {rule: text for rule, text in quotes.items() if rule not in known}
        if report is not None:
            news = [m for m in report.supersedes if m.memory_id not in known]
            report = replace(report, supersedes=news)
    whole = [*taken, *named]
    if report is not None:
        named += [m.memory_id for m in report.supersedes]
    named = [i for i in dict.fromkeys(named) if i not in excluded]
    named = [*taken, *named]
    rules = list(
        dict.fromkeys([*_standing.guarded_anywhere(deps.store, named), *quotes])
    )
    if not rules:
        words = None
        if states and _everywhere.raises_everywhere(deps.store, memory):
            words = _guard.read_words(deps, caller, said)
            if words is None:
                return RuleCheck(_everywhere.raised_refusal(), releases=releases)
        given = list(answers.relation) if answers is not None else []
        return RuleCheck(
            words=words,
            releases=releases,
            beside=(
                _beside(deps, body, views[0], [*excluded, *given]) if states else ()
            ),
            view=views[0],
        )
    lines = _settle.rule_lines(deps.store, rules, quotes, views[0], body=body)
    told = [*excluded, *rules, *(answers.relation if answers is not None else ())]
    unnamed = [
        line for line in lines if not line.get("more") and line["id"] not in whole
    ]
    # Words for a rule the call did not name are not read: the refusal asks
    # which rule they are for.
    words = None if unnamed else _guard.read_words(deps, caller, said)
    # A rule that says other things too keeps its place: the words change
    # one of them, which stands in it still. Only a ``supersedes`` link the
    # call gives, or one this rule had in its own project, replaces it whole.
    left = [line for line in lines if line.get("more") and line["id"] not in taken]
    if words is not None and widens and left:
        return RuleCheck(
            refusal={
                "status": _review.ACTION_STANDING,
                "standing": left,
                "hint": _settle.WIDEN_MORE_HINT,
            },
            releases=releases,
        )
    if words is not None:
        kept = {line["id"] for line in left}
        replaces = [i for i in rules if i not in kept]
        return RuleCheck(
            replaces=replaces,
            still=left,
            words=words,
            texts=_settle.retired_texts(deps.store, replaces, views[0]),
            releases=releases,
            beside=_beside(deps, body, views[0], told) if states else (),
            view=views[0],
        )
    return RuleCheck(
        refusal={
            "status": _review.ACTION_STANDING,
            "standing": lines,
            "hint": _settle.rule_hint(lines, widens=widens),
        },
        releases=releases,
    )


def _claims_anew(
    deps: ToolHandlers, memory: Memory, caller: Caller, body: str, category: str | None
) -> bool:
    """Whether an update leaves `memory` in force as a claim it did not make
    before: another text, or a guess that is one no more. A write that makes
    the claim is read against the rules, and so is this. A hunch claims
    nothing, nor does a memory another one replaced. One that does not hold
    where the caller stands is under other rules."""
    if category == Category.HUNCH:
        return False
    if body.strip() == memory.body.strip() and memory.category != Category.HUNCH:
        return False
    view = _settle.in_sight(deps.store, caller)
    view.prime([memory.id])
    if not view.admits_id(memory.id):
        return False
    forced = in_force(deps.store, [memory.id], view)[memory.id]
    return not forced.history and not forced.held


def _beside(
    deps: ToolHandlers, body: str, view: RecordView, told: Sequence[str]
) -> list[SimilarHit]:
    """The rules in force about one thing with `body`, a rule from now on: the
    words do not show whether the two agree, so the reply names them, as the
    reply to a write does."""
    return _alike.with_rules(deps.store, body, view, [], told)


def rule_links(links: list[MemoryLink], check: RuleCheck | None) -> list[MemoryLink]:
    """`links` with a ``supersedes`` link to each rule the change replaces
    (note `review.REVIEW_LINK_NOTE`). Raises a teaching ValueError, before
    anything is written, when they would take the memory past the cap."""
    held = {link.target_id for link in links if link.type == LinkType.SUPERSEDES}
    if check is None or held.issuperset(check.replaces):
        return links
    out = [
        *links,
        *(
            MemoryLink(
                type=LinkType.SUPERSEDES,
                target_id=target,
                note=_review.REVIEW_LINK_NOTE,
            )
            for target in check.replaces
            if target not in held
        ),
    ]
    if len(out) > MAX_LINKS:
        raise ValueError(
            f"links list capped at {MAX_LINKS} entries: the rules this change "
            f"replaces would leave this memory {len(out)}; nothing was "
            "written. Drop links it no longer needs, then re-send this call."
        )
    return out


def release(deps: ToolHandlers, record_id: str, check: RuleCheck | None) -> None:
    """Release the marked memory a committed update read (ENG-200): drop
    its ``returned`` mark. Called inside the commit's transaction, so the read
    and the release land together."""
    if check is not None and check.releases:
        deps.store.release_returned(record_id)


def held_reply(deps: ToolHandlers, ids: list[str]) -> dict[str, Any]:
    """The reply keys of a call that brought standing memories back into
    force (ENG-200): ``held``, each of `ids` now held, as a refusal names a
    standing memory (`standing.refusal_rows`), and the ``hint`` naming
    the calls that settle each (`standing.held_calls`); {} when none is
    held."""
    from ..admission import Admission
    from ..membership import SEARCH_AUTO_SCOPE

    held = _standing.held_ids(deps.store, ids) if ids else set()
    ordered = [i for i in dict.fromkeys(ids) if i in held]
    if not ordered:
        return {}
    _, caller = caller_anchoring(deps.store, deps.config)
    return {
        "held": _standing.refusal_rows(
            deps.store, ordered, Admission.of(SEARCH_AUTO_SCOPE, caller)
        ),
        "hint": _HELD_HINT + _standing.held_calls(ordered),
    }


def with_held(response: dict[str, Any], reply: dict[str, Any]) -> dict[str, Any]:
    """`response` with `held_reply`'s keys, its own hint kept first."""
    if not reply:
        return response
    out = dict(response)
    out["held"] = reply["held"]
    out["hint"] = f"{out['hint']} {reply['hint']}" if out.get("hint") else reply["hint"]
    return out


def after_commit(
    deps: ToolHandlers, check: RuleCheck | None, *, by: str
) -> dict[str, Any]:
    """After the update of the memory `by` committed: write the `standing_guard` row for the
    rules the user's words were given for, and return the committed
    response's ``supersedes``, for the rules that still say the opposite
    ``standing``, and for those about the same thing ``related``, each with
    its ``hint``."""
    if check is None:
        return {}
    out: dict[str, Any] = {}
    if check.beside and check.view is not None:
        deps.responses.add_similar(out, "related", check.beside)
        near = [hit.id for hit in check.beside]
        out["hint"] = _settle.rules_beside_hint(deps.store, by, near, check.view)
    if check.words is None:
        return out
    # Words that named no rule had this memory hold in every project.
    touched = [*check.replaces, *(str(line["id"]) for line in check.still)] or [by]
    _guard.record(deps, "memory_update", touched, check.words, by=by)
    if check.replaces:
        out["supersedes"] = [
            {
                "id": target,
                "evidence": "review",
                **({"summary": check.texts[target]} if target in check.texts else {}),
            }
            for target in check.replaces
        ]
    if check.still:
        out["standing"] = check.still
        out = _everywhere.with_hint(out, _settle.STILL_SAYS_HINT)
    return out
