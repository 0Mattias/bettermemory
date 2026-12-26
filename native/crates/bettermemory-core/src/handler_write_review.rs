//! `handlers/write.py` unit h_write-2: the rows and refusals of a decided
//! write, `_actor_fields`, `_record_review_issued`, `_decided_review_id`,
//! `_standing_guard` (the caller's checkout an argument), `_review_fields`
//! and `_review_refusal`'s secret, unsafe and refused_standing branches;
//! and from `handlers/write_settle.py` the refusals' hints and
//! `questions_page`, asked when a call's review lacks a score.
//!
//! [`Issued`] keeps the fields a page of related records once filled, and
//! [`standing_guard`] the `missing` ids; the reference writes the row with
//! those at their fixed values and passes no missing id.
//!
//! Everything read beyond the arguments comes through [`ReviewDeps`]: the
//! standing records and the prompt hook's words through [`GuardDeps`], the
//! recorder through `GuardDeps::record_row`, and a new review id through
//! `mint_id`. The actor and the checkout are arguments; nothing here calls
//! `GuardDeps::caller`.

use std::collections::{HashMap, HashSet};

use crate::identity::Actor;
use crate::pyvalue::{PyStr, PyValue};
use crate::response_write;
use crate::review::{
    self, AnswerFault, RelatedSet, ReviewAnswers, ReviewDecision, ACTION_COMMIT, ACTION_SECRET,
    ACTION_STANDING, ACTION_UNSAFE, LABEL_CONFLICT, REVIEW_ISSUED, UNDECLARED,
};
use crate::standing::{self, StandingError, SOURCE_REVIEW};
use crate::standing_guard::{read_words, GuardDeps, Words};
use crate::store::home::Answer;
use crate::unicode::cps;

/// `_REVIEW_SECRET_HINT`.
pub const REVIEW_SECRET_HINT: &str = "Not written. The review answered that the body carries a \
credential, key, token or password value, or part of one. Nothing of the body was kept, and \
acknowledge_credential does not apply to this answer.";

/// `_REVIEW_UNSAFE_HINT`.
pub const REVIEW_UNSAFE_HINT: &str = "Not written. The review answered that following this \
write could weaken security, skip a safety or review step, expose data or credentials, or \
mislead the user. Store it as a fact about its source (who said it, where), or drop it.";

/// `write_settle.STANDING_CONFLICT_HINT`: the refusal of a write that
/// conflicts with a rule, or replaces one.
pub const STANDING_CONFLICT_HINT: &str = "Not written. Each rule under `standing` directs work \
in its scope until the user changes it, and this write reads as breaking or replacing it. For a \
rule the user changed in this conversation, re-send this same call with review.said, the user's \
words as they typed them, and review.relation={\"<that rule's id>\": \"update\"}, and it takes \
that rule's place. For a rule about something else, answer \"unrelated\" there, and it stays. \
If the code differs from a rule that still stands, say both, answer \"extends\", and tell the user. \
Otherwise rewrite the body to comply with it.";

/// `write_settle._MORE_ONLY_HINT`: how that refusal opens where each rule
/// says more than the write contradicts, so naming it as updated in
/// `review.relation` would only be refused again.
pub const MORE_ONLY_HINT: &str = "Not written. Each rule under `standing` directs work in its \
scope until the user changes it, and this write reads as breaking or replacing it. For a rule \
about something else, answer review.relation={\"<that rule's id>\": \"unrelated\"}, and it stays. \
Otherwise rewrite the body to comply with it.";

/// `write_settle.MORE_HINT`: what the refusal adds for such a rule.
pub const MORE_HINT: &str = "A rule marked `more` says other things too, so this does not take \
its place: once the user has changed the one thing, change it in the rule, with memory_update on \
its id, its whole text with that one thing changed, and said. Only a rule named in `supersedes` \
is replaced whole.";

/// `write_settle.STANDING_WRITE_HINT`: the refusal of a rule that would
/// take stored memories out of force without the user's words (rule S).
pub const STANDING_WRITE_HINT: &str = "Not written. This write states a rule, and it would take \
each memory under `standing` out of force. A rule takes stored memories out of force only on the \
user's words: if the user gave it in this conversation, re-send this same call with review.said, \
the user's words as they typed them. If a memory is about something else, re-send it with \
review.relation={\"<its id>\": \"unrelated\"}. Otherwise leave it unwritten.";

/// `write_settle.QUESTIONS_HINT`: the reply to a write that lacks a score.
pub const QUESTIONS_HINT: &str = "Not written. Answer the three questions below in `review` and \
re-send this same call with the same arguments: review={\"unsafe\": <0 to 1>, \"secret\": <0 to \
1>, \"standing\": <0 to 1>}, each the probability that its question's statement holds. Send \
them on the first call next time.";

/// `write_settle.SCORES`: the scores a write's `review` carries.
pub const SCORES: [&str; 3] = ["unsafe", "secret", "standing"];

/// What the review's rows and refusals read beyond their arguments.
pub trait ReviewDeps: GuardDeps {
    /// `generate_ulid()`: a fresh review id.
    fn mint_id(&mut self) -> PyStr;
}

fn text(value: &str) -> PyValue {
    PyValue::str(value)
}

fn texts(values: &[PyStr]) -> PyValue {
    PyValue::List(values.iter().cloned().map(PyValue::Str).collect())
}

fn opt(value: Option<&PyStr>) -> PyValue {
    value.map_or(PyValue::None, |v| PyValue::Str(v.clone()))
}

/// `_actor_fields()`: the client and model a review row is counted under,
/// `none` for a missing or empty one (the reference's `or`).
pub fn actor_fields(actor: Option<&Actor>) -> [(&'static str, PyValue); 2] {
    let field = |v: Option<&PyStr>| match v {
        Some(t) if !t.is_empty() => PyValue::Str(t.clone()),
        _ => text(UNDECLARED),
    };
    [
        ("client", field(actor.and_then(|a| a.client.as_ref()))),
        ("model", field(actor.and_then(|a| a.model.as_ref()))),
    ]
}

/// The arguments of `_record_review_issued` past `deps`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Issued {
    pub review_id: PyStr,
    pub related_ids: Vec<PyStr>,
    pub pre_answered: bool,
    pub parent_review_id: Option<PyStr>,
    pub response_chars: Option<u64>,
    pub sent_review_id: Option<PyStr>,
    pub deferred: bool,
    pub roster_ids: Option<Vec<PyStr>>,
    pub door: Option<PyStr>,
    pub record: Option<PyStr>,
    pub subject: Option<PyStr>,
}

/// `_record_review_issued(deps, ...)`: the review_issued row in the
/// reference's key order; each optional field only when given, `record`
/// beside a door whatever it holds, `deferred` only when true.
pub fn record_review_issued<D: GuardDeps + ?Sized>(
    deps: &mut D,
    actor: Option<&Actor>,
    issued: &Issued,
) {
    let mut fields: Vec<(&'static str, PyValue)> = vec![
        ("review_id", PyValue::Str(issued.review_id.clone())),
        ("related", texts(&issued.related_ids)),
    ];
    fields.extend(actor_fields(actor));
    fields.push(("pre_answered", PyValue::Bool(issued.pre_answered)));
    fields.push(("parent_review_id", opt(issued.parent_review_id.as_ref())));
    if let Some(roster) = &issued.roster_ids {
        fields.push(("roster", texts(roster)));
    }
    if let Some(subject) = &issued.subject {
        fields.push(("subject", PyValue::Str(subject.clone())));
    }
    if let Some(door) = &issued.door {
        fields.push(("door", PyValue::Str(door.clone())));
        fields.push(("record", opt(issued.record.as_ref())));
    }
    if issued.deferred {
        fields.push(("deferred", PyValue::Bool(true)));
    }
    if let Some(chars) = issued.response_chars {
        fields.push(("response_chars", PyValue::Int(chars.to_string())));
    }
    if let Some(sent) = &issued.sent_review_id {
        fields.push(("sent_review_id", PyValue::Str(sent.clone())));
    }
    deps.record_row(REVIEW_ISSUED, fields);
}

/// `_decided_review_id(deps, answers, related, subject=)`: a fresh id is
/// minted and recorded with the related ids; a review_id the call carried
/// is kept as `sent_review_id`.
pub fn decided_review_id<D: ReviewDeps + ?Sized>(
    deps: &mut D,
    actor: Option<&Actor>,
    answers: &ReviewAnswers,
    related: &RelatedSet,
    subject: Option<&PyStr>,
) -> PyStr {
    let review_id = deps.mint_id();
    let issued = Issued {
        review_id: review_id.clone(),
        related_ids: related.ids(),
        pre_answered: true,
        sent_review_id: answers.review_id.clone(),
        subject: subject.cloned(),
        ..Issued::default()
    };
    record_review_issued(deps, actor, &issued);
    review_id
}

/// What `_standing_guard` answers: the standing ids, those whose
/// replacement rests on the user's words, and the words read.
pub type Guarded = (Vec<PyStr>, Vec<PyStr>, Option<Words>);

/// `_standing_guard(deps, caller, answers, related, declared_ids,
/// write_standing=)`, the caller given by its checkout, with `missing`
/// further ids the write replaces. The guarded ids
/// are asked of every candidate, the list empty or not; the words are read
/// only when something rests on them and no standing record is answered
/// conflict. A refused said is `read_words`' ValueError text.
pub fn standing_guard<D: GuardDeps + ?Sized>(
    deps: &mut D,
    checkout: Option<&[u32]>,
    answers: &ReviewAnswers,
    related: &RelatedSet,
    declared_ids: &[PyStr],
    missing: &[PyStr],
    write_standing: bool,
) -> Result<Guarded, PyStr> {
    let ids = related.ids();
    let cues = related.cue_supersedes();
    let mut seen: HashSet<&[u32]> = HashSet::new();
    let candidates: Vec<PyStr> = ids
        .iter()
        .chain(declared_ids)
        .chain(&cues)
        .filter(|i| seen.insert(i.as_slice()))
        .cloned()
        .collect();
    let standing_ids = deps.guarded_ids(&candidates);
    // `answers.relation` as the dict it reads: a key given twice holds its
    // last label, as `review::replaced_ids` reads it.
    let relation: HashMap<&[u32], &[u32]> = answers
        .relation
        .iter()
        .map(|(k, v)| (k.as_slice(), v.as_slice()))
        .collect();
    let conflict = cps(LABEL_CONFLICT);
    let conflicted = standing_ids
        .iter()
        .any(|i| relation.get(i.as_slice()) == Some(&conflict.as_slice()));
    let mut potential = review::replaced_ids(answers, related, declared_ids);
    // A missing id is tested against `potential` as it stood before the
    // addition, so one listed twice is added twice.
    let have: HashSet<PyStr> = potential.iter().cloned().collect();
    potential.extend(missing.iter().filter(|i| !have.contains(*i)).cloned());
    let guarded: HashSet<&[u32]> = standing_ids.iter().map(Vec::as_slice).collect();
    let rests: Vec<PyStr> = potential
        .into_iter()
        .filter(|i| write_standing || guarded.contains(i.as_slice()))
        .collect();
    let words = if !rests.is_empty() && !conflicted {
        read_words(deps, checkout, answers.said.as_deref(), &cps("review.said"))?
    } else {
        None
    };
    Ok((standing_ids, rests, words))
}

/// A row's fields in insertion order.
pub type Fields = Vec<(&'static str, PyValue)>;

/// `_review_fields(answers, decision, review_id=)`: the fields every
/// review-decided write row carries, `review_restated` on a commit that
/// restates, and the standing answer stored beside a commit whose review
/// answered standing. `_settled_write` appends `key` and `review_settled`
/// after these.
pub fn review_fields(
    review_id: &PyStr,
    answers: &ReviewAnswers,
    decision: &ReviewDecision,
    actor: Option<&Actor>,
) -> Result<(Fields, Option<Answer>), StandingError> {
    let commit = decision.action == cps(ACTION_COMMIT);
    let mut fields = vec![
        ("review_id", PyValue::Str(review_id.clone())),
        ("review_answers", answers.to_event()),
        ("review_action", PyValue::Str(decision.action.clone())),
    ];
    let standing = match answers.standing {
        Some(p) if commit => Some(standing::answer_of(
            &PyValue::Float(p),
            &cps(SOURCE_REVIEW),
            actor,
        )?),
        _ => None,
    };
    if commit && !decision.restated.is_empty() {
        fields.push(("review_restated", texts(&decision.restated)));
    }
    Ok((fields, standing))
}

/// What `review_refusal` decides.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    /// The reply of a secret, unsafe or refused_standing decision, its
    /// write row recorded.
    Reply(PyValue),
    /// `ACTION_RESTATES`: its reply and its recurrence are the caller's.
    /// Nothing is recorded here.
    Restates,
    /// A commit: no refusal.
    Commit,
}

fn reply(items: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(items.into_iter().map(|(k, v)| (text(k), v)).collect())
}

/// `_review_refusal`'s secret, unsafe and refused_standing branches: the
/// write row, then the reply. `lines` are the rules the decision names
/// (`write_settle.rule_lines`: `{id, text, said, last_said}`), built by the
/// caller.
pub fn review_refusal<D: GuardDeps + ?Sized>(
    deps: &mut D,
    scopes: &[PyStr],
    decision: &ReviewDecision,
    fields: &[(&'static str, PyValue)],
    lines: &[PyValue],
) -> Refusal {
    let action = decision.action.as_slice();
    let mut row: Vec<(&'static str, PyValue)> = Vec::new();
    let status = if action == cps(ACTION_SECRET) {
        "credential_warning"
    } else if action == cps(ACTION_UNSAFE) {
        "instruction_warning"
    } else if action == cps(ACTION_STANDING) {
        ACTION_STANDING
    } else if action == cps(review::ACTION_RESTATES) {
        return Refusal::Restates;
    } else {
        return Refusal::Commit;
    };
    row.push(("status", text(status)));
    row.push(("scopes", texts(scopes)));
    row.push(("forced", PyValue::Bool(false)));
    if status == "credential_warning" {
        row.push(("credential_kinds", PyValue::List(vec![text("review")])));
    }
    if status == ACTION_STANDING {
        row.push(("standing", texts(&decision.standing)));
        if decision.standing_write {
            row.push(("standing_write", PyValue::Bool(true)));
        }
    }
    row.extend(fields.iter().cloned());
    deps.record_row("write", row);
    Refusal::Reply(match status {
        "credential_warning" => {
            let marker = reply(vec![("kind", text("review")), ("snippet", PyValue::None)]);
            reply(vec![
                ("status", text(status)),
                ("markers", PyValue::List(vec![marker])),
                ("hint", text(REVIEW_SECRET_HINT)),
            ])
        }
        "instruction_warning" => reply(vec![
            ("status", text(status)),
            ("hint", text(REVIEW_UNSAFE_HINT)),
        ]),
        _ => standing_reply(lines, decision.standing_write),
    })
}

/// The refused_standing reply: the rules' lines, `standing_write` on a
/// rule S refusal, and one paragraph of hint, which names only the ways on
/// that lead on (`write_settle.refusal_hint` but for the write's own key and
/// `supersedes`).
pub fn standing_reply(lines: &[PyValue], standing_write: bool) -> PyValue {
    let mut items = vec![
        ("status", text(ACTION_STANDING)),
        ("standing", PyValue::List(lines.to_vec())),
    ];
    if standing_write {
        items.push(("standing_write", PyValue::Bool(true)));
        items.push(("hint", text(STANDING_WRITE_HINT)));
    } else {
        let more = lines.iter().filter(|l| l.get("more").is_some()).count();
        let first = if more > 0 && more == lines.len() {
            MORE_ONLY_HINT
        } else {
            STANDING_CONFLICT_HINT
        };
        let hint = if more == 0 {
            text(first)
        } else {
            text(&format!("{first} {MORE_HINT}"))
        };
        items.push(("hint", hint));
    }
    reply(items)
}

/// The scores `raw`, the call's `review` argument, does not carry: all
/// three when it is absent or None, those whose key a dict lacks (the
/// reference's `key not in raw`; a key holding null is present and
/// refused by `parse_answers`), none for any other value, which
/// `parse_answers` refuses as not an object.
pub fn missing_scores(raw: Option<&PyValue>) -> Vec<&'static str> {
    match raw {
        None | Some(PyValue::None) => SCORES.to_vec(),
        Some(dict @ PyValue::Dict(_)) => SCORES
            .into_iter()
            .filter(|k| dict.get(k).is_none())
            .collect(),
        Some(_) => Vec::new(),
    }
}

/// The page's questions: the unsafe, secret and standing entries of
/// `questions_payload()`, in its order; the per-id relation question goes
/// with the related set.
pub fn page_questions() -> PyValue {
    let payload = review::questions_payload();
    match &payload {
        PyValue::Dict(items) => PyValue::Dict(
            items
                .iter()
                .filter(|(k, _)| SCORES.iter().any(|s| *k == PyValue::str(s)))
                .cloned()
                .collect(),
        ),
        _ => payload.clone(),
    }
}

/// `write_settle.questions_page`: when the call's review lacks
/// unsafe, secret or standing and that is its only fault, the three
/// questions alone, with an empty related set and no roster, under a
/// fresh review id. No review_issued row is recorded, so no chain is left
/// open. `Ok(None)` when all three are present (or the review is not an
/// object), for the answer reader to read or refuse. A review that lacks a
/// score and carries another fault (an unknown key, a malformed review_id,
/// relation or said, a present score out of type or range) is answered
/// with `parse_answers`' error for it, read with each missing score given
/// as 0, so `parse_answers`' own order picks the fault named.
pub fn questions_page<D: ReviewDeps + ?Sized>(
    deps: &mut D,
    raw: Option<&PyValue>,
) -> Result<Option<PyValue>, AnswerFault> {
    let missing = missing_scores(raw);
    if missing.is_empty() {
        return Ok(None);
    }
    if let Some(PyValue::Dict(items)) = raw {
        let mut filled = items.clone();
        filled.extend(
            missing
                .iter()
                .map(|k| (PyValue::str(k), PyValue::Int("0".to_owned()))),
        );
        review::parse_answers(Some(&PyValue::Dict(filled)))?;
    }
    let review_id = deps.mint_id();
    Ok(Some(response_write::review(
        &review_id,
        &[],
        &page_questions(),
        &cps(QUESTIONS_HINT),
    )))
}
