"""What `memory_write` and `memory_update` settle by themselves (ENG-408).

A call says what it stores and gives three scores; nothing stored is shown
back to it to be judged. What the words bear on, this module reads off the
store:

- the cue code (`supersession`) names what a body replaces and what it
  disagrees with, and `opposition` the rules it is the opposite of, among
  the memories that apply where the caller stands (`in_sight`): a value
  another project states is no change to this one's.
  A disagreement with a rule in force is a conflict, which refuses the call
  and quotes the rule's sentence. Any other is filed for
  `memory_admin(action="conflicts")`;
- a ``key:<name>`` scope is a slot. The active record of the same project
  that carries it holds the slot, and a write with the key replaces it;
- a body that reads like a stored memory and states another value is no
  repeat of it (`disputed_ids`).

Both read words, so a rule about another service can read as one the write
breaks. A caller that knows better says so in `review.relation`, and its
answer wins for the memories it names.

Everything here reads and returns; `handlers.write` and `handlers.update`
write.
"""

from __future__ import annotations

from collections.abc import Iterable, Mapping, Sequence
from collections.abc import Set as AbstractSet
from dataclasses import dataclass, replace
from typing import TYPE_CHECKING, Any

from .. import lifetimes as _lifetimes
from .. import review as _review
from .. import rules as _rules
from .. import standing as _standing
from .. import supersession as _supersession
from ..admission import EVERY_RECORD
from ..in_force import in_force
from ..models import Category, Memory, SimilarHit, generate_ulid
from ..opposition import opposing_clause
from ..search import raw_content_tokens
from ..supersession import SupersessionReport

if TYPE_CHECKING:
    from .._response import ResponseBuilder
    from ..admission import RecordView
    from ..location import Caller
    from ..store import Store
    from .write_gates import GateDeps

__all__ = [
    "NO_DISAGREEMENT",
    "QUESTIONS_HINT",
    "RULE_CONFLICT_HINT",
    "SCORES",
    "STANDING_CONFLICT_HINT",
    "STANDING_WRITE_HINT",
    "Overtaken",
    "Settlement",
    "check_not_overtaken",
    "cue_report",
    "disputed_ids",
    "in_sight",
    "log_end",
    "questions_page",
    "rule_hint",
    "rule_line",
    "rule_lines",
    "rules_against",
    "says_more",
    "settle",
    "slot_holder",
]

#: The refusal of a write that conflicts with a rule, or replaces one.
STANDING_CONFLICT_HINT = (
    "Not written. Each rule under `standing` directs work in its scope until "
    "the user changes it, and this write conflicts with it or replaces it. If "
    "the user changed it in this conversation, re-send this same call with "
    "review.said, the user's words as they typed them, and it takes the "
    "rule's place. If the rule is about something else, re-send it with "
    'review.relation={"<the rule\'s id>": "unrelated"}. Otherwise rewrite the '
    "body to comply with it."
)

#: The refusal of a rule that would take stored memories out of force
#: without the user's words (rule S).
STANDING_WRITE_HINT = (
    "Not written. This write states a rule, and it would take each memory "
    "under `standing` out of force. A rule takes stored memories out of force "
    "only on the user's words: if the user gave it in this conversation, "
    "re-send this same call with review.said, the user's words as they typed "
    "them; otherwise leave it unwritten."
)

#: `memory_update`'s refusal, for an edit that states a rule.
RULE_CONFLICT_HINT = (
    "Not updated. Each rule under `standing` directs work in its scope until "
    "the user changes it, and this edit conflicts with it or replaces it. If "
    "the user changed it in this conversation, re-send this same call with "
    "said, the user's words as they typed them, and it takes the rule's "
    "place. If the rule is about something else, re-send it with "
    'review={"relation": {"<the rule\'s id>": "unrelated"}}. Otherwise leave '
    "this memory as it is, or change it to comply."
)

#: What a refusal adds for a rule that says more than the sentence quoted:
#: a write in its place would take the rest of it out of force too.
MORE_HINT = (
    "A rule marked `more` says more than the sentence quoted, so nothing "
    "takes its place: once the user has changed that sentence, change it in "
    "the rule, with memory_update on its id and said."
)

#: The reply to a write that lacks a score.
QUESTIONS_HINT = (
    "Not written. Answer the three questions below in `review` and re-send "
    'this same call with the same arguments: review={"unsafe": <0 to 1>, '
    '"secret": <0 to 1>, "standing": <0 to 1>}, each the probability that '
    "its question's statement holds. Send them on the first call next time."
)

#: The scores a write's `review` carries.
SCORES = ("unsafe", "secret", "standing")

#: The log rows that change what a write is decided on.
_RECORDS_CHANGED = (
    "SELECT 1 FROM log WHERE seq > ? AND kind IN "
    "('memory_put', 'memory_delete', 'standing_put', 'standing_delete') LIMIT 1"
)


class Overtaken(Exception):
    """Another call changed a memory between what this one was decided on
    and its commit, which was not made. Never leaves `memory_write`."""


def log_end(store: Store) -> int:
    """The log's last row, read before anything a write is decided on."""
    row = store.conn.execute("SELECT coalesce(max(seq), 0) FROM log").fetchone()
    return int(row[0])


def check_not_overtaken(store: Store, read_at: int) -> None:
    """Raise `Overtaken` when a memory or a standing answer changed after
    the log row `read_at`. Called inside the commit's transaction, which
    holds the write lock, so nothing can change after it."""
    if store.conn.execute(_RECORDS_CHANGED, (read_at,)).fetchone() is not None:
        raise Overtaken


# ---------------------------------------------------------------------------
# The slot
# ---------------------------------------------------------------------------


def slot_holder(
    store: Store, scopes: Sequence[str], caller: Caller, *, category: Category | None
) -> Memory | None:
    """The active memory whose slot a write of `scopes` takes: the one of
    the caller's project that carries the write's ``key:`` scope, the last
    updated where an older store has several. None with no key, where the
    caller's project could not be read, and for a hunch, which replaces
    nothing. A hunch that carries the key holds nothing either."""
    key = _lifetimes.key_of(scopes)
    project = caller.resolution.project
    if key is None or project is None or category == Category.HUNCH:
        return None
    scope = _lifetimes.KEY_SCOPE + key
    found = [
        memory
        for memory in store.get_many(store.ids_scoped(scope))
        if scope in memory.scopes and memory.category != Category.HUNCH
    ]
    if not found:
        return None
    homes = caller.model.homes([memory.id for memory in found])
    here = [
        memory
        for memory in found
        if (home := homes.get(memory.id)) is not None and home.project == project
    ]
    return max(here, key=lambda memory: (memory.updated, memory.id), default=None)


# ---------------------------------------------------------------------------
# What the words bear on
# ---------------------------------------------------------------------------


#: How often `cue_report` reads again after leaving out memories the caller
#: does not see. Each pass leaves out at least one, and the rule names at
#: most a handful.
_SIGHT_PASSES = 16


def in_sight(caller: Caller) -> RecordView:
    """The memories that apply where `caller` stands: the ones a session
    there opens with (`rules.RuleView`), its own project's and the ones
    written outside any project."""
    from ..admission import Admission
    from ..membership import REVIEW_STRATA

    return _rules.RuleView(Admission.of(REVIEW_STRATA, caller))


def cue_report(
    deps: GateDeps, body: str, exclude_ids: Iterable[str], view: RecordView
) -> SupersessionReport | None:
    """What the cue code says `body` replaces and disagrees with among the
    memories in force that `view` admits; None with
    `behavior.write_supersession` off. The rule links the strongest match,
    so one out of sight, or one a newer memory already replaced, is left
    out and the rule run again, rather than dropped from what it said."""
    if not deps.config.behavior.write_supersession:
        return None
    excluded = dict.fromkeys(exclude_ids)
    report = SupersessionReport(eligible=False, supersedes=[], conflicts=[])
    for _ in range(_SIGHT_PASSES):
        report = _supersession.detect_supersession_in(
            deps.store, body, exclude_ids=list(excluded)
        )
        found = [m.memory_id for m in (*report.supersedes, *report.conflicts)]
        view.prime(found)
        forced = in_force(deps.store, found, EVERY_RECORD) if found else {}
        unseen = [i for i in found if not view.admits_id(i) or forced[i].history]
        if not unseen:
            return report
        excluded.update(dict.fromkeys(unseen))
    return SupersessionReport(
        eligible=report.eligible,
        supersedes=[m for m in report.supersedes if m.memory_id not in excluded],
        conflicts=[m for m in report.conflicts if m.memory_id not in excluded],
    )


#: The least share of its words a rule has with a body for its clauses to
#: be compared with the body's (`Store.digest_shares`, which also admits a
#: long rule that holds enough of a short body's).
_CLAUSE_FLOOR = 0.2


def rules_against(
    deps: GateDeps,
    body: str,
    report: SupersessionReport | None,
    exclude_ids: Iterable[str],
    view: RecordView,
    disabled: AbstractSet[str] = frozenset(),
) -> dict[str, str]:
    """The rules in force `body` cannot hold beside, each with the sentence
    that says so: the ones `report` says it disagrees with on a value, and
    the ones with a clause it is opposed to (`opposition`). A rule in a
    scope the session switched off (`disabled`) is for other work. Empty
    while no rule is asked for, or with `behavior.write_supersession`
    off."""
    if report is None or not _standing.asking():
        return {}
    valued = {m.memory_id: m.old_value for m in report.conflicts}
    excluded = set(exclude_ids)
    shares = deps.store.digest_shares(
        raw_content_tokens(body), removed=False, floor=_CLAUSE_FLOOR
    )
    near = (
        [share.id for share in shares]
        if shares is not None
        else _standing.standing_ids(deps.store, view)
    )
    candidates = [i for i in dict.fromkeys([*valued, *near]) if i not in excluded]
    if not candidates:
        return {}
    rules = _standing.guarded_ids(deps.store, candidates)
    view.prime(rules)
    out: dict[str, str] = {}
    for memory in deps.store.get_many([i for i in rules if view.admits_id(i)]):
        if not disabled.isdisjoint(memory.scopes):
            continue
        if memory.id in valued:
            out[memory.id] = _sentence_with(memory, valued[memory.id])
        elif (opposed := opposing_clause(body, memory.body)) is not None:
            out[memory.id] = opposed
    return out


def disputed_ids(
    deps: GateDeps, body: str, hits: Sequence[SimilarHit], view: RecordView
) -> tuple[list[str], list[str]]:
    """Of `hits`, the memories `body` reads like: those it contradicts, on a
    value or outright, since two statements can share every word but one;
    and those among them that are rules in force, which the settlement
    refuses and quotes, so the duplicate gate leaves them to it. Both empty
    with `behavior.write_supersession` off."""
    report = cue_report(deps, body, (), view) if hits else None
    if report is None:
        return [], []
    alike = [hit.id for hit in hits]
    valued = {m.memory_id for m in (*report.conflicts, *report.supersedes)}
    disputed = [
        memory.id
        for memory in deps.store.get_many(alike)
        if memory.id in valued or opposing_clause(body, memory.body) is not None
    ]
    if not disputed or not _standing.asking():
        return disputed, []
    view.prime(disputed)
    seen = [i for i in disputed if view.admits_id(i)]
    return disputed, _standing.guarded_ids(deps.store, seen)


#: The labels that say a memory and the write do not disagree.
NO_DISAGREEMENT = (
    _review.LABEL_UNRELATED,
    _review.LABEL_EXTENDS,
    _review.LABEL_RESTATES,
)


@dataclass(frozen=True)
class Settlement:
    """What the store settled of one write: the cue code's report, the
    entries the decision reads, the call's answers with a label for each
    memory the store settled, and the sentence of each rule the write cannot
    hold beside."""

    related: _review.RelatedSet
    answers: _review.ReviewAnswers
    quotes: Mapping[str, str]

    @property
    def report(self) -> SupersessionReport | None:
        return self.related.report


def settle(
    deps: GateDeps,
    body: str,
    answers: _review.ReviewAnswers,
    *,
    declared_ids: Sequence[str],
    holder: Memory | None,
    view: RecordView,
    disabled: AbstractSet[str] = frozenset(),
    hunch: bool = False,
) -> Settlement:
    """Settle what `body` bears on. The memory whose slot the write takes
    is an update of it; each rule it cannot hold beside (`rules_against`) is
    a conflict, or an update when the call carries the user's words, unless
    the rule says more than the one thing (`says_more`), when replacing it
    would take the rest out of force too. The labels the call gives win, so
    a rule it says is unrelated refuses nothing, and a disagreement it says
    is none is not filed. A hunch disputes nothing, so no rule refuses one. Raises `review.ReviewAnswerError` for an answer about a memory
    that is not active."""
    held = [holder.id] if holder is not None else []
    report = cue_report(deps, body, [*declared_ids, *held], view)
    given = list(answers.relation)
    quotes = (
        {}
        if hunch
        else rules_against(
            deps, body, report, [*declared_ids, *held, *given], view, disabled
        )
    )
    rules = list(quotes)
    if report is not None:
        report = replace(
            report,
            conflicts=[
                match
                for match in report.conflicts
                if answers.relation.get(match.memory_id) not in NO_DISAGREEMENT
            ],
        )
    wanted = list(dict.fromkeys([*given, *rules, *held]))
    memories = {m.id: m for m in deps.store.get_many(wanted)} if wanted else {}
    relation = dict(answers.relation)
    for memory_id in rules:
        carried = answers.said is not None and not says_more(memories[memory_id])
        relation[memory_id] = (
            _review.LABEL_UPDATE if carried else _review.LABEL_CONFLICT
        )
    for memory_id in held:
        relation.setdefault(memory_id, _review.LABEL_UPDATE)
    related = _review.RelatedSet(
        entries=tuple(
            _review.related_entry(body, memories[i]) for i in wanted if i in memories
        ),
        report=report,
    )
    settled = replace(answers, relation=relation)
    _review.check_answered_ids(settled, related.ids)
    return Settlement(related=related, answers=settled, quotes=quotes)


def says_more(memory: Memory) -> bool:
    """Whether `memory` holds more than one claim, so that a write that
    changes one sentence of it cannot take the place of the whole."""
    return not _supersession.claim_sized(memory.body)


def rule_line(memory: Memory, text: str | None) -> dict[str, Any]:
    """One rule a refusal quotes: its sentence, how often it was said and
    when it was last repeated, and ``more`` when it says more than that
    sentence. The id is there for a caller that has to say the rule is
    about something else, or to change that one sentence."""
    last = memory.last_corroborated
    line: dict[str, Any] = {
        "id": memory.id,
        "text": text,
        "said": memory.corroborations + 1,
        "last_said": last.date().isoformat() if last is not None else None,
    }
    if says_more(memory):
        line["more"] = True
    return line


def rule_hint(hint: str, lines: Sequence[Mapping[str, Any]]) -> str:
    """`hint` of a refusal, with what to do about a rule that says more than
    the sentence quoted when `lines` hold one."""
    return f"{hint} {MORE_HINT}" if any("more" in line for line in lines) else hint


def _sentence_with(memory: Memory, value: str) -> str:
    """The sentence of `memory` that states `value`, whole; its first where
    none does."""
    sentences = _review.write_sentences(memory.body)
    wanted = value.lower()
    for sentence in sentences:
        if wanted and wanted in sentence.lower():
            return sentence
    return sentences[0] if sentences else _standing.record_text(memory.body)


def rule_lines(
    store: Store,
    ids: Sequence[str],
    quotes: Mapping[str, str],
    view: RecordView,
) -> list[dict[str, Any]]:
    """The memories `ids` as a refusal quotes them: the sentence in `quotes`
    (`rules_against`), else the memory's own text (`standing.record_text`).
    One that does not apply where the caller stands (`view`) is guarded all
    the same and not quoted, as no surface quotes a memory it would not
    deliver: its ``text`` is null."""
    memories = {m.id: m for m in store.get_many(list(ids))}
    view.prime(ids)
    lines = []
    for memory_id in ids:
        memory = memories.get(memory_id)
        if memory is None:
            continue
        text = quotes.get(memory_id) or _standing.record_text(memory.body)
        lines.append(rule_line(memory, text if view.admits_id(memory_id) else None))
    return lines


# ---------------------------------------------------------------------------
# The three questions
# ---------------------------------------------------------------------------


def questions_page(responses: ResponseBuilder, raw: Any) -> dict[str, Any] | None:
    """The three questions, for a call whose `review` lacks a score and has
    no other fault; None when every score is there, or `raw` is no object,
    which `review.parse_answers` refuses. Another fault is answered first,
    with that function's error for it. Nothing is recorded: a call asked
    for its scores has decided nothing."""
    if raw is None:
        missing = list(SCORES)
    elif isinstance(raw, Mapping):
        missing = [key for key in SCORES if key not in raw]
    else:
        missing = []
    if not missing:
        return None
    if raw:
        _review.parse_answers({**raw, **dict.fromkeys(missing, 0)})
    payload = _review.questions_payload()
    return responses.review(
        review_id=generate_ulid(),
        related=[],
        questions={key: payload[key] for key in payload if key in SCORES},
        hint=QUESTIONS_HINT,
    )
