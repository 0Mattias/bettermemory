//! Unit supersession-1b: the detector (`supersession.py` 520-797).
//!
//! [`detect_supersession`] scores every claim-sized record it is given;
//! [`detect_supersession_in`] reads a store through [`SupersessionStore`]
//! (the reference's `digest_shares`, `digest_tokens_of`, `bodies_of`,
//! `digest_memo` and `load_all`), scoring records in the order of the
//! bound their shared count puts on their score and reading a body only
//! when the rule reaches it. Both hand the scored records to one rule
//! (`_rule`), which reads them by score rounded to four places, highest
//! first, then id, and stops once a list holds [`MAX_LINKS_PER_WRITE`].
//!
//! Token sets come through the caller's [`RawTokenCache`], read where the
//! reference reads `raw_content_tokens` (`claim_sized` included), so the
//! cache ends in the reference's order.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

use super::reading::{self, LeadWord, Near, Reading, Side};
use super::{
    anchored_values, change_cues, claim_sized, content_stream, context, cue_tokens, numeric_shape,
    says_change, strip_provenance, surface_form, surface_forms, value_tokens, values_are_kin,
    whole_number, word_tokens, SupersessionError, SupersessionMatch, SupersessionReport,
    MAX_DOUBTS, MAX_LINKS_PER_WRITE, MIN_CONFLICT_JACCARD, MIN_CONFLICT_KIN_JACCARD,
    MIN_CONTEXT_SHARED, MIN_JACCARD, ONCE_MORE, SURE_JACCARD,
};
use crate::lexicon::kebab_parts;
use crate::models_text;
use crate::pyvalue::{type_name, PyStr, PyValue};
use crate::search::num::round4;
use crate::search_dedup::{
    pairwise_content_jaccard, similarity_bound, Candidate, DedupError, RawTokenCache, TokenSet,
};
use crate::store::digest_query::DigestShare;
use crate::unicode;

/// `_SCORE_BATCH`: the records `_best_first` scores per read of tokens.
pub const SCORE_BATCH: usize = 64;
/// `snippet_for(old_body, max_chars=100)`: a match's summary.
pub const SUMMARY_CHARS: i64 = 100;

/// What stops a detection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DetectError {
    /// A feature's pattern failed inside the port.
    Features(SupersessionError),
    /// The token cache's `KeyError` under a negative bound.
    Tokens(DedupError),
    /// `TypeError`: the heap compared two entries of one id, score and
    /// token set, and so the two records' body readers (functions).
    Unorderable,
    /// A share's claim that is not an `int` within `i64` (its type's
    /// name): declined. The reference's `DigestShare.claim` is always
    /// `int(row[2])`, a token count.
    Claim(&'static str),
}

impl DetectError {
    /// The exception's class name, or `NotPorted` for a decline.
    pub fn class(&self) -> &'static str {
        match self {
            DetectError::Features(_) => "Fault",
            DetectError::Tokens(e) => e.class(),
            DetectError::Unorderable => "TypeError",
            DetectError::Claim(_) => "NotPorted",
        }
    }

    /// The exception's text where the reference raises.
    pub fn message(&self) -> String {
        match self {
            DetectError::Unorderable => {
                "'<' not supported between instances of 'function' and 'function'".to_string()
            }
            DetectError::Claim(name) => format!("a claim of type {name}"),
            other => format!("{other:?}"),
        }
    }
}

impl From<SupersessionError> for DetectError {
    fn from(e: SupersessionError) -> Self {
        DetectError::Features(e)
    }
}

impl From<DedupError> for DetectError {
    fn from(e: DedupError) -> Self {
        DetectError::Tokens(e)
    }
}

/// The memo key `("supersession", new_body, frozenset(exclude_ids))`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SupersessionMemoKey {
    pub body: PyStr,
    pub exclude: BTreeSet<PyStr>,
}

/// What one memo computation answers: None when the digest is not there.
pub type Detected = Result<Option<SupersessionReport>, DetectError>;

/// The store methods `detect_supersession_in` calls, by their reference
/// names. `digest_tokens_of` is called with its default `removed=False`.
/// Ids come in the order the reference's generators yield them, repeats
/// kept; a map leaves out an id it does not hold.
pub trait SupersessionStore: Sized {
    type Active: Candidate;
    fn digest_shares(
        &mut self,
        tokens: &TokenSet,
        removed: bool,
        floor: f64,
        claims: bool,
    ) -> Option<Vec<DigestShare>>;
    fn digest_tokens_of(&mut self, ids: &[String]) -> HashMap<String, Arc<TokenSet>>;
    fn bodies_of(&mut self, ids: &[String]) -> HashMap<String, PyStr>;
    fn digest_memo(
        &mut self,
        key: &SupersessionMemoKey,
        compute: &mut dyn FnMut(&mut Self) -> Detected,
    ) -> Detected;
    fn load_all(&mut self) -> Vec<Self::Active>;
}

/// `_one_claim_replaced`: the first match, then each later one whose old
/// value, lowered (`str.lower`), is the first one's.
pub fn one_claim_replaced(matches: Vec<SupersessionMatch>) -> Vec<SupersessionMatch> {
    let mut rest = matches.into_iter();
    let Some(first) = rest.next() else {
        return Vec::new();
    };
    let replaced = unicode::lower(&first.old_value);
    let mut out = vec![first];
    out.extend(rest.filter(|m| unicode::lower(&m.old_value) == replaced));
    out
}

/// `_floor(body)`: `MIN_JACCARD` with a cue or a value given up, else
/// `min(MIN_CONFLICT_JACCARD, MIN_CONFLICT_KIN_JACCARD)`.
pub fn floor(body: &[u32]) -> Result<f64, SupersessionError> {
    Ok(
        if !change_cues(body)?.is_empty() || !reading::read(body, &[]).gone.is_empty() {
            MIN_JACCARD
        } else if MIN_CONFLICT_KIN_JACCARD < MIN_CONFLICT_JACCARD {
            MIN_CONFLICT_KIN_JACCARD
        } else {
            MIN_CONFLICT_JACCARD
        },
    )
}

fn not_eligible() -> SupersessionReport {
    SupersessionReport {
        eligible: false,
        supersedes: Vec::new(),
        conflicts: Vec::new(),
    }
}

/// `claim_sized(body)`, with its read of `raw_content_tokens(stripped)`
/// made through the cache.
fn claim_sized_in(cache: &RawTokenCache, body: &[u32]) -> Result<bool, DetectError> {
    let stripped = strip_provenance(body);
    cache.tokens(&stripped)?;
    Ok(claim_sized(&stripped))
}

/// How `_Old.body` reads a record's body: held, or `bodies_of([id])` when
/// the rule first asks.
#[derive(Clone, Debug)]
enum OldBody {
    Held(PyStr),
    Stored(String),
}

/// `_Old`: a stored record as the rule reads it.
#[derive(Clone, Debug)]
struct Old {
    id: PyStr,
    raw: Arc<TokenSet>,
    body: OldBody,
}

/// The scored records in the rule's order, and the reader of a body.
trait Ordered {
    fn next_scored(&mut self) -> Result<Option<(f64, Old)>, DetectError>;
    fn body_of(&mut self, old: &Old) -> Option<PyStr>;
}

/// `_detect`'s sorted list.
struct Scan(std::vec::IntoIter<(f64, Old)>);

impl Ordered for Scan {
    fn next_scored(&mut self) -> Result<Option<(f64, Old)>, DetectError> {
        Ok(self.0.next())
    }
    fn body_of(&mut self, old: &Old) -> Option<PyStr> {
        match &old.body {
            OldBody::Held(body) => Some(body.clone()),
            OldBody::Stored(_) => None,
        }
    }
}

/// `detect_supersession`, with `_claims_among` and `_detect`: every
/// claim-sized record not excluded is scored, those at the floor or over
/// sorted by `(-round(score, 4), id)` (stable: one id twice keeps its
/// order), then read by the rule.
pub fn detect_supersession<R: Candidate>(
    cache: &RawTokenCache,
    new_body: &[u32],
    existing: &[R],
    exclude_ids: &[PyStr],
) -> Result<SupersessionReport, DetectError> {
    let body = strip_provenance(new_body);
    if !claim_sized_in(cache, &body)? {
        return Ok(not_eligible());
    }
    let skip: BTreeSet<&[u32]> = exclude_ids.iter().map(Vec::as_slice).collect();
    let new_raw = cache.tokens(&body)?;
    let floor = floor(&body)?;
    let mut scored: Vec<(f64, f64, Old)> = Vec::new();
    for memory in existing {
        if skip.contains(&memory.id()) {
            continue;
        }
        let old_body = strip_provenance(memory.body());
        if !claim_sized_in(cache, &old_body)? {
            continue;
        }
        let raw = cache.tokens(&old_body)?;
        let similarity = pairwise_content_jaccard(&new_raw, &raw);
        if similarity >= floor {
            let old = Old {
                id: memory.id().to_vec(),
                raw,
                body: OldBody::Held(old_body),
            };
            scored.push((-round4(similarity), similarity, old));
        }
    }
    scored.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.2.id.cmp(&b.2.id)));
    let ordered: Vec<(f64, Old)> = scored.into_iter().map(|(_, s, old)| (s, old)).collect();
    rule(cache, &body, &mut Scan(ordered.into_iter()))
}

/// A share's claim as `similarity_bound` takes it.
fn claim_count(claim: &PyValue) -> Result<i64, DetectError> {
    match claim {
        PyValue::Int(text) => text.parse().map_err(|_| DetectError::Claim("int")),
        PyValue::Bool(b) => Ok(i64::from(*b)),
        other => Err(DetectError::Claim(type_name(other))),
    }
}

/// One heap entry: `(-round(similarity, 4), id, similarity, old)`.
struct Entry {
    key: f64,
    id: PyStr,
    similarity: f64,
    old: Old,
}

/// Python's `<` of two entries: the first unequal item decides. Past an
/// equal id and score, `_Old` compares its token sets (`<` is the proper
/// subset) and then its body readers, two distinct functions, which raises.
fn entry_lt(a: &Entry, b: &Entry) -> Result<bool, DetectError> {
    if a.key != b.key {
        return Ok(a.key < b.key);
    }
    if a.id != b.id {
        return Ok(a.id < b.id);
    }
    if a.similarity != b.similarity {
        return Ok(a.similarity < b.similarity);
    }
    if a.old.id != b.old.id {
        return Ok(a.old.id < b.old.id);
    }
    if a.old.raw != b.old.raw {
        return Ok(a.old.raw.is_subset(&b.old.raw));
    }
    Err(DetectError::Unorderable)
}

/// `heapq`'s `_siftdown` (CPython's `_heapq.siftdown`).
fn sift_down(heap: &mut [Entry], start: usize, mut pos: usize) -> Result<(), DetectError> {
    while pos > start {
        let parent = (pos - 1) >> 1;
        if !entry_lt(&heap[pos], &heap[parent])? {
            break;
        }
        heap.swap(pos, parent);
        pos = parent;
    }
    Ok(())
}

/// `heapq`'s `_siftup`: the smaller child up to a leaf, then back down.
fn sift_up(heap: &mut [Entry], start: usize) -> Result<(), DetectError> {
    let end = heap.len();
    let mut pos = start;
    while pos < end >> 1 {
        let mut child = 2 * pos + 1;
        if child + 1 < end && !entry_lt(&heap[child], &heap[child + 1])? {
            child += 1;
        }
        heap.swap(child, pos);
        pos = child;
    }
    sift_down(heap, start, pos)
}

fn heap_push(heap: &mut Vec<Entry>, entry: Entry) -> Result<(), DetectError> {
    heap.push(entry);
    let last = heap.len() - 1;
    sift_down(heap, 0, last)
}

fn heap_pop(heap: &mut Vec<Entry>) -> Result<Option<Entry>, DetectError> {
    let Some(last) = heap.pop() else {
        return Ok(None);
    };
    if heap.is_empty() {
        return Ok(Some(last));
    }
    let top = std::mem::replace(&mut heap[0], last);
    sift_up(heap, 0)?;
    Ok(Some(top))
}

/// `_best_first`, a generator: the shares are bounded and sorted when
/// first pulled, then scored a batch at a time, and a scored record is
/// handed on once its rounded score is strictly above the rounded bound
/// of the next record not scored.
struct BestFirst<'s, S> {
    store: &'s mut S,
    cache: &'s RawTokenCache,
    new_raw: Arc<TokenSet>,
    floor: f64,
    shares: Vec<DigestShare>,
    bounded: Option<Vec<(f64, DigestShare)>>,
    total: usize,
    position: usize,
    heap: Vec<Entry>,
}

impl<S: SupersessionStore> BestFirst<'_, S> {
    fn bound(&mut self) -> Result<(), DetectError> {
        let n = self.new_raw.len() as i64;
        let mut bounded = Vec::with_capacity(self.shares.len());
        for s in self.shares.drain(..) {
            bounded.push((similarity_bound(s.shared, n, claim_count(&s.claim)?), s));
        }
        // `sorted(key=-bound)`: stable, so equal bounds keep their order.
        bounded.sort_by(|a, b| (-a.0).total_cmp(&-b.0));
        let floor = self.floor;
        self.total = bounded
            .iter()
            .position(|(bound, _)| *bound < floor)
            .unwrap_or(bounded.len());
        self.bounded = Some(bounded);
        Ok(())
    }

    /// One batch from `position`: the tokens of its unstamped records, the
    /// bodies of its stamped ones, each record scored and those at the
    /// floor pushed. The batch may reach past `total`.
    fn read_batch(&mut self) -> Result<(), DetectError> {
        let bounded = self.bounded.as_deref().unwrap_or_default();
        let end = (self.position + SCORE_BATCH).min(bounded.len());
        let chunk: Vec<DigestShare> = bounded[self.position..end]
            .iter()
            .map(|(_, s)| s.clone())
            .collect();
        self.position = end;
        let ids = |stamped: bool| -> Vec<String> {
            chunk
                .iter()
                .filter(|s| s.stamped == stamped)
                .map(|s| s.id.clone())
                .collect()
        };
        let tokens = self.store.digest_tokens_of(&ids(false));
        let stamped = self.store.bodies_of(&ids(true));
        for s in chunk {
            let old = if !s.stamped {
                let Some(raw) = tokens.get(&s.id) else {
                    continue;
                };
                Old {
                    id: unicode::cps(&s.id),
                    raw: raw.clone(),
                    body: OldBody::Stored(s.id.clone()),
                }
            } else if let Some(body) = stamped.get(&s.id) {
                let old_body = strip_provenance(body);
                Old {
                    id: unicode::cps(&s.id),
                    raw: self.cache.tokens(&old_body)?,
                    body: OldBody::Held(old_body),
                }
            } else {
                continue;
            };
            let similarity = pairwise_content_jaccard(&self.new_raw, &old.raw);
            if similarity >= self.floor {
                let entry = Entry {
                    key: -round4(similarity),
                    id: old.id.clone(),
                    similarity,
                    old,
                };
                heap_push(&mut self.heap, entry)?;
            }
        }
        Ok(())
    }
}

impl<S: SupersessionStore> Ordered for BestFirst<'_, S> {
    fn next_scored(&mut self) -> Result<Option<(f64, Old)>, DetectError> {
        if self.bounded.is_none() {
            self.bound()?;
        }
        loop {
            if self.position >= self.total && self.heap.is_empty() {
                return Ok(None);
            }
            let ceiling = match &self.bounded {
                Some(b) if self.position < self.total => round4(b[self.position].0),
                _ => -1.0,
            };
            if self.heap.first().is_some_and(|top| -top.key > ceiling) {
                if let Some(e) = heap_pop(&mut self.heap)? {
                    return Ok(Some((e.similarity, e.old)));
                }
            }
            if self.position >= self.total {
                continue;
            }
            self.read_batch()?;
        }
    }

    fn body_of(&mut self, old: &Old) -> Option<PyStr> {
        match &old.body {
            OldBody::Held(body) => Some(body.clone()),
            OldBody::Stored(id) => self.store.bodies_of(std::slice::from_ref(id)).remove(id),
        }
    }
}

/// `detect_supersession_in`: the digest's records best first through the
/// rule, under the store's memo; a memo answer of None (no digest) falls
/// back to [`detect_supersession`] over `load_all()`.
pub fn detect_supersession_in<S: SupersessionStore>(
    cache: &RawTokenCache,
    store: &mut S,
    new_body: &[u32],
    exclude_ids: &[PyStr],
) -> Result<SupersessionReport, DetectError> {
    let body = strip_provenance(new_body);
    if !claim_sized_in(cache, &body)? {
        return Ok(not_eligible());
    }
    let skip: BTreeSet<PyStr> = exclude_ids.iter().cloned().collect();
    let key = SupersessionMemoKey {
        body: new_body.to_vec(),
        exclude: skip.clone(),
    };
    let mut compute = |store: &mut S| -> Detected {
        let new_raw = cache.tokens(&body)?;
        let floor = floor(&body)?;
        let Some(shares) = store.digest_shares(&new_raw, false, floor, true) else {
            return Ok(None);
        };
        let shares = shares
            .into_iter()
            .filter(|s| !skip.contains(&unicode::cps(&s.id)))
            .collect();
        let mut ordered = BestFirst {
            store,
            cache,
            new_raw,
            floor,
            shares,
            bounded: None,
            total: 0,
            position: 0,
            heap: Vec::new(),
        };
        rule(cache, &body, &mut ordered).map(Some)
    };
    if let Some(report) = store.digest_memo(&key, &mut compute)? {
        return Ok(report);
    }
    let all = store.load_all();
    detect_supersession(cache, new_body, &all, exclude_ids)
}

/// `_Claim`: a body as the rule compares it.
struct Claim {
    body: PyStr,
    raw: Arc<TokenSet>,
    stream: Vec<String>,
    values: BTreeSet<String>,
    reading: Reading,
}

/// `_claim(body, raw, anchored=anchored)`.
fn claim(body: &[u32], raw: Arc<TokenSet>, anchored: bool) -> Result<Claim, SupersessionError> {
    let reading = reading::read(body, &change_cues(body)?);
    let mut values = value_tokens(body, &raw)?;
    if anchored {
        values.extend(anchored_values(body)?.intersection(&raw).cloned());
    }
    values.retain(|t| !reading.gone_tokens.contains(t) && !reading.unit_tokens.contains(t));
    Ok(Claim {
        body: body.to_vec(),
        raw,
        stream: content_stream(body),
        values,
        reading,
    })
}

/// `_Pair`: two values that fill one slot, and what says so.
#[derive(Clone, Debug)]
struct Pair {
    new: PyStr,
    old: PyStr,
    evidence: &'static str,
    marker: Option<String>,
    given_up_at: Option<usize>,
    dated: bool,
    /// Where the two stand, if known.
    at: Option<(usize, usize)>,
}

type Paired = Result<Option<Pair>, SupersessionError>;

fn lead_of(claim: &Claim, at: usize) -> Vec<LeadWord> {
    reading::lead(&claim.reading, at, cue_tokens())
}

/// `_stated(new, old)`.
fn stated(new: &Claim, old: &Claim) -> Paired {
    let kept = new.reading.kept_units();
    for (unit, gone) in new.reading.gone_units() {
        let Some(held) = old.reading.kept_units().into_iter().find(|u| unit.same(u)) else {
            continue;
        };
        let near = kept
            .iter()
            .filter(|u| u.kind == unit.kind && !u.same(unit))
            .min_by_key(|u| gone.distance(u.start));
        let Some(near) = near else {
            continue;
        };
        if !reading::tells_an_act(&lead_of(old, held.start), &new.raw) {
            return Ok(Some(Pair {
                new: near.surface.clone(),
                old: unit.surface.clone(),
                evidence: "stated",
                marker: Some(gone.marker.clone()),
                given_up_at: Some(gone.start),
                dated: true,
                at: Some((near.start, held.start)),
            }));
        }
    }
    let named = |token: &String| {
        new.reading.gone_tokens.contains(token)
            && !new.reading.unit_tokens.contains(token)
            && !old.reading.gone_tokens.contains(token)
            && old.raw.contains(token)
    };
    let words = &new.reading.words;
    let mut fresh: Vec<(usize, &String)> = Vec::new();
    for (i, word) in words.iter().enumerate() {
        if new.reading.given_up(i).is_none() {
            fresh.extend(
                word.tokens
                    .iter()
                    .filter(|t| {
                        !old.raw.contains(*t)
                            && !cue_tokens().contains(*t)
                            && !new.reading.unit_tokens.contains(*t)
                    })
                    .map(|t| (i, t)),
            );
        }
    }
    for gone in &new.reading.gone {
        let mut given = words[gone.start..gone.end]
            .iter()
            .flat_map(|w| w.tokens.iter());
        if gone.loose && !given.all(|t| cue_tokens().contains(t) || reading::said_in(t, &old.raw)) {
            continue;
        }
        let mut spelled: Vec<(&String, &PyStr)> = Vec::new();
        for (i, word) in words.iter().enumerate().take(gone.end).skip(gone.start) {
            if !new.reading.units.iter().any(|u| u.start <= i && i < u.end) {
                spelled.extend(
                    word.tokens
                        .iter()
                        .filter(|t| named(t))
                        .map(|t| (t, &word.text)),
                );
            }
        }
        let shaped: Vec<_> = spelled
            .iter()
            .copied()
            .filter(|(t, _)| old.values.contains(*t))
            .collect();
        let values = match (shaped.is_empty(), gone.loose) {
            (false, _) => shaped.clone(),
            (true, true) => spelled.last().copied().into_iter().collect(),
            (true, false) => continue,
        };
        let mut near_by = fresh.clone();
        near_by.sort_by_key(|(i, _)| gone.distance(*i));
        for (value, surface) in values {
            let mut near = near_by.clone();
            if reading::capital(surface)
                && old
                    .reading
                    .words
                    .iter()
                    .any(|w| !reading::capital(&w.text) && w.tokens.contains(value))
            {
                near.retain(|(i, _)| reading::shaped(&words[*i]));
            }
            let mut found = None;
            for (i, token) in &near {
                if values_are_kin(token, value)? || counts_alike(new, old, token, value)? {
                    found = Some(*i);
                    break;
                }
            }
            let found = found.or_else(|| {
                near.iter()
                    .map(|(i, _)| *i)
                    .find(|&i| shaped.is_empty() || reading::names_value(words, i, gone))
            });
            if let Some(i) = found {
                return Ok(Some(Pair {
                    new: words[i].text.clone(),
                    old: surface.clone(),
                    evidence: "stated",
                    marker: Some(gone.marker.clone()),
                    given_up_at: Some(gone.start),
                    dated: false,
                    at: place_of(old, &unicode::cps(value)).map(|there| (i, there)),
                }));
            }
        }
    }
    Ok(None)
}

/// `_dated(new, old, changes=changes)`.
fn dated(new: &Claim, old: &Claim, changes: bool) -> Option<Pair> {
    let (all_ours, all_theirs) = (new.reading.kept_units(), old.reading.kept_units());
    for kind in reading::KINDS {
        let ours: Vec<_> = all_ours.iter().filter(|u| u.kind == kind).collect();
        let theirs: Vec<_> = all_theirs.iter().filter(|u| u.kind == kind).collect();
        let ([a], [b]) = (&ours[..], &theirs[..]) else {
            continue;
        };
        if !a.same(b)
            && reading::one_claim(&lead_of(new, a.start), &old.raw, changes)
            && reading::one_claim(&lead_of(old, b.start), &new.raw, false)
        {
            return Some(Pair {
                new: a.surface.clone(),
                old: b.surface.clone(),
                evidence: "kin",
                marker: None,
                given_up_at: None,
                dated: true,
                at: Some((a.start, b.start)),
            });
        }
    }
    None
}

/// Whether `_own_words(one, other)` holds a word.
fn has_own_words(one: &Claim, other: &Claim) -> bool {
    one.raw.iter().any(|t| {
        !other.raw.contains(t)
            && !one.values.contains(t)
            && !one.reading.unit_tokens.contains(t)
            && !one.reading.gone_tokens.contains(t)
            && !cue_tokens().contains(t)
    })
}

/// `_where(claim, surface)`.
fn place_of(claim: &Claim, surface: &[u32]) -> Option<usize> {
    let first = surface
        .split(|&c| unicode::is_space(c))
        .find(|w| !w.is_empty())?;
    let end = first.iter().rposition(|&c| c != u32::from(','))?;
    let first = &first[..=end];
    let token = unicode::to_string(&unicode::lower(first));
    claim.reading.words.iter().position(|w| {
        w.text == first
            || token
                .as_ref()
                .is_some_and(|t| w.tokens.iter().any(|x| x == t))
    })
}

/// `_span_of(claim, surface, at)`.
fn span_of(claim: &Claim, surface: &[u32], at: Option<usize>) -> Range<usize> {
    let Some(start) = at.or_else(|| place_of(claim, surface)) else {
        return 0..0;
    };
    let words = surface
        .split(|&c| unicode::is_space(c))
        .filter(|w| !w.is_empty())
        .count();
    start..start + words
}

/// `_surely_one(new, old, pair, cues)`: None where the two bodies leave
/// room for two things, else the words the old one says more with.
fn surely_one(new: &Claim, old: &Claim, pair: &Pair, cues: &[PyStr]) -> Option<BTreeSet<String>> {
    let named = pair.evidence == "stated";
    let is = |cue: &PyStr, text: &str| *cue == unicode::cps(text);
    if old.reading.words.is_empty() {
        return None; // Too long to be read: it can say more.
    }
    if reading::asks(&new.body) || reading::turned(&new.reading, &old.reading) {
        return None;
    }
    if !named && cues.iter().all(|c| ONCE_MORE.iter().any(|t| is(c, t))) {
        return None;
    }
    let value = span_of(new, &pair.new, pair.at.map(|at| at.0));
    let ours = reading::own_words(&new.reading, &value, &old.reading, &old.raw, says_change());
    if ours.hedged || ours.said_of || (!ours.words.is_empty() && !named) {
        return None;
    }
    if reading::gives_up_another(&new.reading, pair.given_up_at, &old.raw) {
        return None;
    }
    if !named && reading::names_what_changed(&new.reading, &value) {
        return None;
    }
    if !pair.dated && joined_apart(new, old, pair, value.start) {
        return None;
    }
    let digits = !pair.new.is_empty() && pair.new.iter().all(|&c| unicode::is_digit(c));
    if !cues.is_empty()
        && cues.iter().all(|c| is(c, "now"))
        && !named
        && !digits
        && !value.is_empty()
        && reading::takes_another(&new.reading, value.start)
    {
        return None;
    }
    let held = span_of(old, &pair.old, pair.at.map(|at| at.1));
    let theirs = reading::own_words(&old.reading, &held, &new.reading, &new.raw, says_change());
    if !theirs.words.is_empty() && (!ours.words.is_empty() || !named) {
        return None;
    }
    Some(theirs.words)
}

/// `_joined_apart(new, old, pair, at)`.
fn joined_apart(new: &Claim, old: &Claim, pair: &Pair, at: usize) -> bool {
    let joined = |low: &str| low.contains('-') || low.contains('_');
    let goes_on = |long: &str, short: &str| {
        long.strip_prefix(short)
            .is_some_and(|end| end.starts_with(['-', '_']))
    };
    let name = reading::plain(&unicode::lower(&pair.new));
    if !joined(&name) {
        return false;
    }
    if pair.evidence != "stated" && !one_family(&pair.new, &pair.old) {
        return true;
    }
    if reading::opens(&new.reading, at, pair.marker.as_deref()) {
        return true;
    }
    old.reading.words.iter().any(|word| {
        joined(&word.low)
            && word.low != name
            && (goes_on(&word.low, &name) || goes_on(&name, &word.low))
    })
}

/// `_one_family(a, b)`.
fn one_family(a: &[u32], b: &[u32]) -> bool {
    let parts = |text: &[u32]| {
        unicode::to_string(&unicode::lower(text)).map_or_else(Vec::new, |low| kebab_parts(&low))
    };
    let (a, b) = (parts(a), parts(b));
    let (Some((last_a, rest_a)), Some((last_b, rest_b))) = (a.split_last(), b.split_last()) else {
        return false;
    };
    if rest_a != rest_b {
        return false;
    }
    if a.len() >= 3 {
        return true;
    }
    let letters = |last: &str| {
        last.trim_end_matches(|c: char| c.is_ascii_digit())
            .to_string()
    };
    let stem = letters(last_a);
    a.len() == 2
        && !stem.is_empty()
        && stem == letters(last_b)
        && &stem != last_a
        && &stem != last_b
}

/// `_one_subject(new, old, pair, strict=strict)`.
fn one_subject(
    new: &Claim,
    old: &Claim,
    pair: &Pair,
    strict: bool,
) -> Result<bool, SupersessionError> {
    let at = pair.at.or_else(|| {
        place_of(new, &pair.new).and_then(|a| place_of(old, &pair.old).map(|b| (a, b)))
    });
    let Some((at_new, at_old)) = at else {
        return Ok(true);
    };
    if pair.evidence == "kin" && !pair.dated && one_family(&pair.new, &pair.old) {
        return Ok(!described_apart(new, old, at_new, at_old));
    }
    let gone = pair
        .given_up_at
        .filter(|&at| at < at_new && !reading::one_clause(&new.reading, at, at_new));
    if let Some(gone) = gone {
        if !one_subject_at(new, old, gone, at_old, strict, pair.marker.is_some())? {
            return Ok(false);
        }
        if reading::speaks_back(&new.reading, at_new) {
            return Ok(true);
        }
    }
    one_subject_at(new, old, at_new, at_old, strict, pair.marker.is_some())
}

/// `_one_subject_at(new, old, pair, at_new, at_old, strict=strict)`.
fn one_subject_at(
    new: &Claim,
    old: &Claim,
    at_new: usize,
    at_old: usize,
    strict: bool,
    stated: bool,
) -> Result<bool, SupersessionError> {
    let (words, theirs) = (&new.reading.words, &old.reading.words);
    let mut label: BTreeSet<&String> = BTreeSet::new();
    if at_new > 0 && at_old > 0 {
        let before = &words[at_new - 1];
        if before.low == theirs[at_old - 1].low && !reading::capital(&before.text) {
            label.extend(before.tokens.iter());
        }
    }
    let (starts, ends) = reading::turns(&new.reading, at_new);
    if starts != ends && (ends, starts) == reading::turns(&old.reading, at_old) {
        return Ok(false);
    }
    let (ours, others) = (lead_of(new, at_new), lead_of(old, at_old));
    let said: BTreeSet<&String> = ours.iter().chain(&others).map(|w| &w.token).collect();
    for word in [&words[at_new], &theirs[at_old]] {
        label.extend(word.tokens.iter().filter(|t| !said.contains(t)));
    }
    for t in new.raw.intersection(&old.raw) {
        if !cue_tokens().contains(t)
            && !label.contains(t)
            && !whole_number(&unicode::cps(t))?
            && !reading::among(t, reading::TITLES)
            && !new.reading.unit_tokens.contains(t)
        {
            return Ok(
                !reading::opposed(&new.reading, at_new, &old.reading, at_old)
                    && !reading::of_two_things(&new.reading, at_new, &old.reading, at_old)
                    && !reading::part_of(&new.reading, at_new, &old.raw, cue_tokens())
                    && !described_apart(new, old, at_new, at_old)
                    && (stated || !reading::gives_up_elsewhere(&new.reading, &old.raw))
                    && !reading::two_subjects(&ours, &others, strict, stated),
            );
        }
    }
    Ok(false)
}

/// `_described_apart(new, old, at_new, at_old)`.
fn described_apart(new: &Claim, old: &Claim, at_new: usize, at_old: usize) -> bool {
    reading::described_apart(
        &new.reading,
        at_new,
        &old.reading,
        at_old,
        (&new.raw, &old.raw),
        cue_tokens(),
    )
}

/// `_one_amount(new, old, pair)`.
fn one_amount(new: &Claim, old: &Claim, pair: &Pair) -> bool {
    let at = pair.at.or_else(|| {
        place_of(new, &pair.new).and_then(|a| place_of(old, &pair.old).map(|b| (a, b)))
    });
    at.is_some_and(|(at_new, at_old)| {
        reading::one_amount(&new.reading, at_new, &old.reading, at_old)
    })
}

/// `_names_it(new, old, pair)`.
fn names_it(new: &Claim, old: &Claim, pair: &Pair) -> Result<bool, SupersessionError> {
    if !pair.dated && numeric_shape(&pair.new)?.is_none() && numeric_shape(&pair.old)?.is_none() {
        return Ok(true);
    }
    let at = pair
        .at
        .map(|(at, _)| at)
        .or_else(|| place_of(new, &pair.new));
    let Some(at) = at else {
        return Ok(false);
    };
    Ok(lead_of(new, at)
        .iter()
        .all(|w| w.light || reading::said_in(&w.token, &old.raw)))
}

/// `_dates_apart(new, old)`.
fn dates_apart(new: &Claim, old: &Claim) -> bool {
    let theirs = old.reading.kept_units();
    new.reading.kept_units().iter().any(|a| {
        matches!(a.kind, reading::Kind::Date | reading::Kind::Time)
            && theirs.iter().any(|b| a.kind == b.kind && !a.same(b))
    })
}

/// `_numbered(new, old, pair)`.
fn numbered(new: &Claim, old: &Claim, pair: &Pair) -> Result<bool, SupersessionError> {
    for (claim, surface) in [(new, &pair.new), (old, &pair.old)] {
        if numeric_shape(surface)?.is_none()
            || !place_of(claim, surface).is_some_and(|at| reading::opens_with(&claim.reading, at))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `_values_apart(new, old)`.
fn values_apart(new: &Claim, old: &Claim) -> (BTreeSet<String>, BTreeSet<String>) {
    let apart = |one: &Claim, other: &Claim| {
        one.values
            .iter()
            .filter(|t| !other.raw.contains(*t) || other.reading.gone_tokens.contains(*t))
            .cloned()
            .collect()
    };
    (apart(new, old), apart(old, new))
}

/// `_counts_alike(new, old, a, b)`.
fn counts_alike(new: &Claim, old: &Claim, a: &str, b: &str) -> Result<bool, SupersessionError> {
    if !(whole_number(&unicode::cps(a))? && whole_number(&unicode::cps(b))?) {
        return Ok(false);
    }
    Ok(!new.reading.beside(a).is_disjoint(old.reading.beside(b)))
}

/// `_counts_apart(new, old, a, b)`.
fn counts_apart(new: &Claim, old: &Claim, a: &str, b: &str) -> Result<bool, SupersessionError> {
    let whole = (
        whole_number(&unicode::cps(a))?,
        whole_number(&unicode::cps(b))?,
    );
    if whole.0 != whole.1 {
        let word = if whole.0 { b } else { a };
        return Ok(!word.bytes().any(|c| c.is_ascii_digit()));
    }
    if !whole.0 {
        return Ok(false);
    }
    let ours = new.reading.beside(a);
    let theirs = old.reading.beside(b);
    let counts = |near: &Near| near.iter().any(|(side, _)| *side == Side::After);
    Ok(ours.is_disjoint(theirs) && counts(ours) && counts(theirs))
}

/// `_surface_forms(body)`, as the rule holds it for the new body.
type Forms = Vec<(String, PyStr)>;

/// `_spelled(old, new_surface, a, b, evidence)`.
fn spelled(
    old: &Claim,
    forms: &Forms,
    a: &str,
    b: &str,
    evidence: &'static str,
) -> Result<Pair, SupersessionError> {
    Ok(Pair {
        new: forms
            .iter()
            .find(|(token, _)| token == a)
            .map_or_else(|| unicode::cps(a), |(_, form)| form.clone()),
        old: surface_form(&old.body, b)?.unwrap_or_else(|| unicode::cps(b)),
        evidence,
        marker: None,
        given_up_at: None,
        dated: false,
        at: None,
    })
}

/// `_slotted(new, old, new_surface)`.
fn slotted(new: &Claim, old: &Claim, forms: &Forms) -> Paired {
    let (ours, theirs) = values_apart(new, old);
    // Both sets are in order, so the first pair found is the least one.
    for a in &ours {
        for b in &theirs {
            if (values_are_kin(a, b)? || counts_alike(new, old, a, b)?)
                && !counts_apart(new, old, a, b)?
            {
                return spelled(old, forms, a, b, "kin").map(Some);
            }
        }
    }
    if dates_apart(new, old) {
        return Ok(None);
    }
    for b in &theirs {
        if context(&old.stream, b).intersection(&new.raw).count() < MIN_CONTEXT_SHARED {
            continue;
        }
        for a in &ours {
            if !counts_apart(new, old, a, b)?
                && context(&new.stream, a).intersection(&old.raw).count() >= MIN_CONTEXT_SHARED
            {
                return spelled(old, forms, a, b, "context").map(Some);
            }
        }
    }
    Ok(None)
}

/// `_apart(new, old, new_surface)`.
fn apart(new: &Claim, old: &Claim, forms: &Forms) -> Paired {
    let (ours, theirs) = values_apart(new, old);
    match (ours.first(), theirs.first()) {
        (Some(a), Some(b)) => spelled(old, forms, a, b, "similarity").map(Some),
        _ => Ok(None),
    }
}

/// `_rule`: each record in `ordered`'s order, until a list holds
/// `MAX_LINKS_PER_WRITE` or `MAX_DOUBTS` records may be about another
/// thing.
fn rule(
    cache: &RawTokenCache,
    body: &[u32],
    ordered: &mut dyn Ordered,
) -> Result<SupersessionReport, DetectError> {
    let cues = change_cues(body)?;
    let new = claim(body, cache.tokens(body)?, !cues.is_empty())?;
    let forms = surface_forms(body)?;

    // Each sure match with the words its record says more with.
    let mut supersedes: Vec<(SupersessionMatch, BTreeSet<String>)> = Vec::new();
    let mut conflicts: Vec<SupersessionMatch> = Vec::new();
    let mut doubtful: Vec<SupersessionMatch> = Vec::new();
    let mut doubts = 0;
    let mut replaced: Option<(PyStr, Vec<String>)> = None;
    while let Some((similarity, record)) = ordered.next_scored()? {
        if new.reading.units.is_empty()
            && new.reading.gone.is_empty()
            && new.values.iter().all(|t| record.raw.contains(t))
        {
            continue;
        }
        if let Some((_, tokens)) = &replaced {
            if !tokens.iter().all(|t| record.raw.contains(t)) {
                continue;
            }
        }
        let Some(stored) = ordered.body_of(&record) else {
            continue;
        };
        let old = claim(&stored, record.raw.clone(), false)?;
        let mut pair = stated(&new, &old)?;
        if pair.is_none() {
            pair = dated(&new, &old, !cues.is_empty());
        }
        if pair.is_none() {
            pair = slotted(&new, &old, &forms)?;
        }
        if pair.is_none() && cues.is_empty() && similarity >= MIN_CONFLICT_JACCARD {
            pair = apart(&new, &old, &forms)?;
        }
        let Some(pair) = pair else {
            continue;
        };
        let changes = !cues.is_empty() || pair.marker.is_some();
        if !one_subject(&new, &old, &pair, pair.dated || !changes)? {
            continue;
        }
        if similarity < SURE_JACCARD && !names_it(&new, &old, &pair)? {
            continue;
        }
        if pair.marker.is_none() && one_amount(&new, &old, &pair) {
            continue;
        }
        if numbered(&new, &old, &pair)? && (cues.is_empty() || has_own_words(&old, &new)) {
            continue;
        }

        let found = |outcome: &str| SupersessionMatch {
            memory_id: record.id.clone(),
            outcome: unicode::cps(outcome),
            evidence: unicode::cps(pair.evidence),
            cue: cues
                .first()
                .cloned()
                .or_else(|| pair.marker.as_deref().map(unicode::cps)),
            new_value: pair.new.clone(),
            old_value: pair.old.clone(),
            similarity: round4(similarity),
            summary: models_text::snippet_for(&stored, SUMMARY_CHARS),
        };
        if changes {
            let lowered = unicode::lower(&pair.old);
            let Some(more) = surely_one(&new, &old, &pair, &cues) else {
                doubtful.push(found("conflict"));
                doubts += 1;
                if doubts >= MAX_DOUBTS {
                    break;
                }
                continue;
            };
            let (first, _) = replaced.get_or_insert_with(|| {
                let tokens = word_tokens(&pair.old)
                    .iter()
                    .filter(|t| record.raw.contains(*t))
                    .cloned()
                    .collect();
                (lowered.clone(), tokens)
            });
            if *first == lowered {
                supersedes.push((found("supersedes"), more));
                if supersedes.len() >= MAX_LINKS_PER_WRITE {
                    break;
                }
            }
            continue;
        }
        if similarity >= MIN_CONFLICT_JACCARD
            || (pair.evidence == "kin" && similarity >= MIN_CONFLICT_KIN_JACCARD)
        {
            conflicts.push(found("conflict"));
            if conflicts.len() >= MAX_LINKS_PER_WRITE {
                break;
            }
        }
    }

    // Of the claims that carry the value given up, the ones that say no
    // more than it; where each says more, all if they say the same more.
    let alike = supersedes.windows(2).all(|two| two[0].1 == two[1].1);
    let plain = supersedes.iter().any(|(_, more)| more.is_empty());
    let (linked, unsure): (Vec<_>, Vec<_>) = supersedes
        .into_iter()
        .partition(|(_, more)| more.is_empty() || (alike && !plain));
    let supersedes: Vec<_> = linked.into_iter().map(|(found, _)| found).collect();
    // What stays in force and has the value given up, or is more like the
    // body than the claim replaced, is filed, beside a link too. With no
    // link, that value is the first doubtful one's.
    let least = supersedes.first().map_or(f64::INFINITY, |m| m.similarity);
    let given_up = if supersedes.is_empty() {
        doubtful
            .first()
            .map(|first| unicode::lower(&first.old_value))
    } else {
        replaced.map(|(value, _)| value)
    };
    doubtful.retain(|m| {
        given_up.as_ref() == Some(&unicode::lower(&m.old_value)) || m.similarity >= least
    });
    let unsure = unsure.into_iter().map(|(found, _)| SupersessionMatch {
        outcome: unicode::cps("conflict"),
        ..found
    });
    let mut conflicts: Vec<_> = unsure.chain(doubtful).chain(conflicts).collect();
    conflicts.truncate(MAX_LINKS_PER_WRITE);
    Ok(SupersessionReport {
        eligible: true,
        supersedes,
        conflicts,
    })
}
