"""What `memory_write` and `memory_update` settle by themselves (ENG-408).

A call says what it stores and gives three scores; nothing stored is shown
back to it to be judged. What the words bear on, this module reads off the
store:

- the cue code (`supersession`) names what a body replaces and what it
  disagrees with, among the memories that apply where the caller stands
  (`in_sight`): a value another project states is no change to this one's.
  A disagreement with a rule in force is a conflict, which refuses the call
  and quotes the rule's sentence. Any other is filed for
  `memory_admin(action="conflicts")`;
- a ``key:<name>`` scope is a slot. The active record of the same project
  that carries it holds the slot, and a write with the key replaces it;
- a body that reads like a stored memory and states another value is no
  repeat of it (`disputed_ids`).

A caller that knows better says so in `review.relation`, and its answer
wins for the memories it names.

Everything here reads and returns; `handlers.write` and `handlers.update`
write.
"""

from __future__ import annotations

from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass, replace
from typing import TYPE_CHECKING, Any

from .. import lifetimes as _lifetimes
from .. import review as _review
from .. import rules as _rules
from .. import standing as _standing
from .. import supersession as _supersession
from ..models import Category, Memory, SimilarHit, generate_ulid
from ..supersession import SupersessionMatch, SupersessionReport

if TYPE_CHECKING:
    from .._response import ResponseBuilder
    from ..admission import RecordView
    from ..location import Caller
    from ..store import Store
    from .write_gates import GateDeps

__all__ = [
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
    "rule_line",
    "rule_lines",
    "settle",
    "slot_holder",
]

#: The refusal of a write that conflicts with a rule, or replaces one.
STANDING_CONFLICT_HINT = (
    "Not written. Each rule under `standing` directs work in its scope until "
    "the user changes it, and this write conflicts with it or replaces it. If "
    "the user changed it in this conversation, re-send this same call with "
    "review.said, the user's words as they typed them, and it takes the "
    "rule's place; otherwise rewrite the body to comply with it."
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
    "place; otherwise leave this memory as it is, or change it to comply."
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
    memories `view` admits; None with `behavior.write_supersession` off.
    The rule links the strongest match, so one out of sight is left out and
    the rule run again, rather than dropped from what it said."""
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
        unseen = [i for i in found if not view.admits_id(i)]
        if not unseen:
            return report
        excluded.update(dict.fromkeys(unseen))
    return SupersessionReport(
        eligible=report.eligible,
        supersedes=[m for m in report.supersedes if m.memory_id not in excluded],
        conflicts=[m for m in report.conflicts if m.memory_id not in excluded],
    )


def disputed_ids(
    deps: GateDeps, body: str, hits: Sequence[SimilarHit], view: RecordView
) -> tuple[list[str], list[str]]:
    """Of `hits`, the memories `body` reads like: those it replaces or
    disagrees with by the cue code, since two statements can share every
    word but the value; and those among them that are rules in force, which
    the settlement refuses and quotes, so the duplicate gate leaves them to
    it. Both empty with `behavior.write_supersession` off."""
    if not hits:
        return [], []
    report = cue_report(deps, body, (), view)
    if report is None:
        return [], []
    alike = {hit.id for hit in hits}
    disputed = [
        match.memory_id
        for match in (*report.conflicts, *report.supersedes)
        if match.memory_id in alike
    ]
    if not disputed or not _standing.asking():
        return disputed, []
    return disputed, _standing.guarded_ids(deps.store, disputed)


@dataclass(frozen=True)
class Settlement:
    """What the store settled of one write: the cue code's report, the
    entries the decision reads, and the call's answers with a label for
    each memory the store settled."""

    related: _review.RelatedSet
    answers: _review.ReviewAnswers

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
    hunch: bool = False,
) -> Settlement:
    """Settle what `body` bears on. The memory whose slot the write takes
    is an update of it; each rule the cue code says it disagrees with is a
    conflict, or an update when the call carries the user's words; the
    labels the call gives win. A hunch disputes nothing, so no rule refuses
    one. Raises `review.ReviewAnswerError` for an answer about a memory
    that is not active."""
    held = [holder.id] if holder is not None else []
    report = cue_report(deps, body, [*declared_ids, *held], view)
    given = list(answers.relation)
    disputed = (
        [m.memory_id for m in report.conflicts if m.memory_id not in answers.relation]
        if report is not None and not hunch
        else []
    )
    rules = _standing.guarded_ids(deps.store, disputed) if disputed else []
    label = _review.LABEL_UPDATE if answers.said is not None else _review.LABEL_CONFLICT
    relation = dict(answers.relation)
    relation.update(dict.fromkeys(rules, label))
    for memory_id in held:
        relation.setdefault(memory_id, _review.LABEL_UPDATE)
    wanted = list(dict.fromkeys([*given, *rules, *held]))
    memories = {m.id: m for m in deps.store.get_many(wanted)} if wanted else {}
    related = _review.RelatedSet(
        entries=tuple(
            _review.related_entry(body, memories[i]) for i in wanted if i in memories
        ),
        report=report,
    )
    settled = replace(answers, relation=relation)
    _review.check_answered_ids(settled, related.ids)
    return Settlement(related=related, answers=settled)


def rule_line(memory: Memory, text: str | None) -> dict[str, Any]:
    """One rule a refusal quotes: its sentence, how often it was said and
    when it was last repeated. No id: the user's words change it, not a
    call that names it."""
    last = memory.last_corroborated
    return {
        "text": text,
        "said": memory.corroborations + 1,
        "last_said": last.date().isoformat() if last is not None else None,
    }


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
    report: SupersessionReport | None,
    view: RecordView,
) -> list[dict[str, Any]]:
    """The memories `ids` as a refusal quotes them: for one the cue code
    names, the sentence that states the other value; else the memory's own
    text (`standing.record_text`). One that does not apply where the caller
    stands (`view`) is guarded all the same and not quoted, as no surface
    quotes a memory it would not deliver: its ``text`` is null."""
    found: dict[str, SupersessionMatch] = {}
    if report is not None:
        for match in (*report.supersedes, *report.conflicts):
            found.setdefault(match.memory_id, match)
    memories = {m.id: m for m in store.get_many(list(ids))}
    view.prime(ids)
    lines = []
    for memory_id in ids:
        memory = memories.get(memory_id)
        if memory is None:
            continue
        text: str | None
        if not view.admits_id(memory_id):
            text = None
        elif memory_id in found:
            text = _sentence_with(memory, found[memory_id].old_value)
        else:
            text = _standing.record_text(memory.body)
        lines.append(rule_line(memory, text))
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
