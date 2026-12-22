//! `handlers/conflicts.py` whole (unit h_conflicts-1):
//! `memory_admin(action="conflicts")` as `memory_conflicts` (63-105), the
//! hint texts (113-148), `_pending_hint` (150-184), `_render_pending`
//! (187-264), `_SHARED_LEAD_CHARS` (268), `_sides` (271-293),
//! `_load_active_member` (296-312), `_member_bodies` (315-336),
//! `_clear_contradicts_links` (339-381) and `_resolve_verdict` (384-532).
//!
//! Effects are arguments. The store outside the queue's batch is a
//! [`ConflictStore`]: the queue's own traits, `load_one` ([`MemberReads`])
//! and `load_all`. Inside the batch the reference's `Store.update` joins
//! the open batch, so the batch's handle is a [`MemberWrites`] (`load_one`
//! and `update`) and the verdicts' link writes run on it inside
//! `before_stamp`: an error there rolls the whole batch back. The session,
//! the recorder (a `UseLog`), the clock (`utcnow`, read by the scan and by
//! `resolve`) and the queue's warning sink come in [`Deps`].

use std::collections::{HashMap, HashSet};

use crate::conflicts::{
    scan_conflicts, split_judgeable, ConflictCandidate, ConflictError, ConflictQueue, QueueError,
    QueueStore, Upserted,
};
use crate::control_tokens::{refuse_control_tokens, BARE_NAME_REMEDY, FIELD_WHY};
use crate::datetime::DateTime;
use crate::handler_log::recorder_failure;
use crate::pyvalue::{list_sort, repr_str, PyError, PyStr, PyValue};
use crate::recall::choose::SUMMARY_CHARS;
use crate::recall::render::summarize;
use crate::recall::words::join_words;
use crate::records::{is_valid_ulid, Category, LinkType, Memory, MemoryLink};
use crate::session::{Effects, SessionState};
use crate::store::reads::failure_of;
use crate::store::record_reads::ReadError;
use crate::store::schema::{absent_text, Absent};
use crate::store::write::WriteError;
use crate::store::StoreError;
use crate::tool_handlers::{Failure, SqliteFailure};
use crate::unicode::{self, cps};
use crate::use_tokens::{advance_turn, Row, UseLog, UseTokenError};

/// `_SHARED_LEAD_CHARS`: the shared words a member's summary keeps before
/// the two bodies part.
pub const SHARED_LEAD_CHARS: usize = 24;

/// `_UNJUDGEABLE_ROWS`, `{n}` the count of omitted rows.
pub const UNJUDGEABLE_ROWS: &str = "{n} queued candidate(s) name a memory that is no longer \
active, so they are omitted from `pending` and `pending_total` \u{2014} a one-sided pair cannot be \
judged. No count of arbitration work advertises them: the health report runs the same rows \
through the same filter. A scan's `pending_rows_on_disk` is the counter that does include them, \
because it counts the queue rather than judgeable work.";
/// `_COLLECT_BY_SCANNING`.
pub const COLLECT_BY_SCANNING: &str = "The rows sit in the queue until a full scan collects \
them: memory_admin(action=\"conflicts\", scan=True). A scan collects nothing and reports \
`gc_deferred=1` instead whenever it cannot prove its snapshot accounted for every `.md` file \
under the store root \u{2014} a file it could not read must not look like a dead conflict member \
and take a settled verdict with it.";
/// `_GC_WAS_DEFERRED`.
pub const GC_WAS_DEFERRED: &str = "The scan just run reported `gc_deferred=1`: it could not \
prove its snapshot accounted for every `.md` file under the store root, so it collected nothing \
rather than delete a settled verdict on the evidence of a bad read. These rows are what it left \
behind; the next pass that reads the store completely collects the ones whose member is really \
gone.";
/// `_GC_RAN_ANYWAY`.
pub const GC_RAN_ANYWAY: &str = "The scan just run did collect (`gc_deferred=0`), so these rows \
turned one-sided only after its snapshot \u{2014} a member removed, or a file that stopped \
reading, in the moment since. The next scan collects them or lists them again, depending on \
which it was.";
/// `_NOTHING_PENDING`.
pub const NOTHING_PENDING: &str = "No pending conflict candidates. Run \
memory_admin(action=\"conflicts\", scan=True) after bulk writes.";
/// The compatible verdict's hint, when it cleared a link.
pub const CLEARED_HINT: &str = "A stale `contradicts` link between the pair was removed, so \
retrieval no longer annotates the two as disagreeing. If that was wrong, re-link explicitly via \
memory_update.";
/// The contradiction verdict's hint.
pub const LINKED_HINT: &str = "The pair is now linked contradicts-wise and both sides surface \
it at retrieval. Resolve the substance next: memory_verify the side that matches reality, then \
memory_update or memory_remove the other.";

/// What `Store.load_one` raised.
#[derive(Clone, Debug, PartialEq)]
pub enum LoadError {
    /// MemoryNotFoundError or TombstonedError, with its args.
    Absent(Vec<PyValue>),
    /// Anything else, passed up as it is.
    Failed(Failure),
}

/// What `Store.update` raised.
#[derive(Clone, Debug, PartialEq)]
pub enum UpdateError {
    /// ConcurrentUpdateError, with its `str()`.
    Concurrent(PyStr),
    /// Anything else, passed up as it is.
    Failed(Failure),
}

/// `Store.load_one`.
pub trait MemberReads {
    fn load_one(&mut self, id: &[u32]) -> Result<Memory, LoadError>;
}

/// The store as the verdicts write it inside the queue's batch.
pub trait MemberWrites: MemberReads {
    /// `Store.update(memory, preserve_verification=)`.
    fn update(&mut self, memory: Memory, preserve_verification: bool) -> Result<(), UpdateError>;
}

/// The store outside the batch: the queue's traits, `load_one` and
/// `load_all`.
pub trait ConflictStore: QueueStore + MemberReads {
    /// `Store.load_all()`.
    fn load_all(&mut self) -> Result<Vec<Memory>, Failure>;
}

/// One call's effects.
pub struct Deps<'c> {
    /// `deps.sessions.for_request(ctx)`.
    pub state: &'c SessionState,
    pub fx: &'c mut dyn Effects,
    /// `deps.recorder`.
    pub log: &'c mut dyn UseLog,
    /// `models.utcnow`, as `conflicts.py` reads it.
    pub utcnow: &'c mut dyn FnMut() -> DateTime,
    /// The queue's `log.warning`.
    pub warn: &'c mut dyn FnMut(&str),
}

/// The tool's arguments.
#[derive(Clone, Copy, Debug)]
pub struct Args<'a> {
    pub scan: bool,
    pub resolve: Option<&'a [u32]>,
    pub verdict: Option<&'a [u32]>,
    pub note: Option<&'a [u32]>,
    pub max_results: i64,
}

impl Default for Args<'_> {
    fn default() -> Self {
        Args {
            scan: false,
            resolve: None,
            verdict: None,
            note: None,
            max_results: 10,
        }
    }
}

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn value(text: &str) -> Failure {
    Failure::Value(cps(text))
}

fn dict(items: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(items.into_iter().map(|(k, v)| (s(k), v)).collect())
}

fn is(text: &[u32], word: &str) -> bool {
    text.iter().copied().eq(word.chars().map(u32::from))
}

/// What the turn's bookkeeping raised, as the tool boundary meets it.
pub fn use_token_failure(e: UseTokenError) -> Failure {
    match e {
        UseTokenError::Int(PyError::ValueError) => Failure::Value(cps(&e.message())),
        UseTokenError::Store(raised) => recorder_failure(raised),
        other => Failure::Other(cps(other.name())),
    }
}

/// A SQLite error with its `sqlite_errorcode` and its text.
pub fn sqlite_failure(e: &rusqlite::Error) -> SqliteFailure {
    let text = match e {
        rusqlite::Error::SqliteFailure(_, Some(m)) => m.clone(),
        other => other.to_string(),
    };
    SqliteFailure {
        code: failure_of(e).and_then(|(_, code)| code),
        text: cps(&text),
    }
}

/// What a queue call raised, as the tool boundary meets it: `resolve`'s
/// ValueError and a hashed text's UnicodeEncodeError (a ValueError) with
/// their text, an operational SQLite error with its code, anything else by
/// its class.
pub fn queue_failure(e: QueueError) -> Failure {
    match &e {
        QueueError::Value(text) | QueueError::Conflict(ConflictError::Encode(text)) => {
            Failure::Value(text.clone())
        }
        QueueError::Write(WriteError::Sqlite(x))
        | QueueError::Store(StoreError::Sqlite(x))
        | QueueError::Read(ReadError::Sqlite(x))
            if e.class() == "OperationalError" =>
        {
            Failure::Sqlite(sqlite_failure(x))
        }
        _ => Failure::Other(cps(&e.class())),
    }
}

/// `_pending_hint(omitted, listed=, scan_counters=)`: `gc_deferred` is
/// the scan's counter, None when the call only listed.
pub fn pending_hint(omitted: usize, listed: bool, gc_deferred: Option<usize>) -> Option<PyStr> {
    if omitted > 0 {
        let remedy = match gc_deferred {
            None => COLLECT_BY_SCANNING,
            Some(n) if n != 0 => GC_WAS_DEFERRED,
            Some(_) => GC_RAN_ANYWAY,
        };
        let rows = UNJUDGEABLE_ROWS.replacen("{n}", &omitted.to_string(), 1);
        return Some(cps(&format!("{rows} {remedy}")));
    }
    if !listed && gc_deferred.is_none() {
        return Some(cps(NOTHING_PENDING));
    }
    None
}

/// `_sides(a, b)`: each member `(id, whitespace-collapsed body)` as its id
/// and a summary that starts where the two bodies first differ, keeping
/// [`SHARED_LEAD_CHARS`] of the shared text from a word boundary.
pub fn sides(a: (&[u32], &[u32]), b: (&[u32], &[u32])) -> PyValue {
    PyValue::Dict(side_pair(a, b))
}

fn side_pair(a: (&[u32], &[u32]), b: (&[u32], &[u32])) -> Row {
    let (first, second) = (a.1, b.1);
    let common = first.iter().zip(second).take_while(|(x, y)| x == y).count();
    let mut start = common.saturating_sub(SHARED_LEAD_CHARS);
    if start > 0 {
        // `first.rfind(" ", 0, start) + 1`.
        start = first[..start]
            .iter()
            .rposition(|&c| c == 0x20)
            .map_or(0, |i| i + 1);
    }
    let side = |(id, body): (&[u32], &[u32])| {
        let mut summary = summarize(body.get(start..).unwrap_or(&[]), SUMMARY_CHARS);
        if start > 0 {
            summary.insert(0, 0x2026);
        }
        dict(vec![
            ("id", PyValue::Str(id.to_vec())),
            ("summary", PyValue::Str(summary)),
        ])
    };
    vec![(s("a"), side(a)), (s("b"), side(b))]
}

/// `pending.sort(key=similarity, reverse=True)`: CPython reverses the list,
/// sorts it stably by `<` and reverses it again.
fn sort_by_similarity(pending: &mut [ConflictCandidate]) {
    pending.reverse();
    let sorted: Result<(), ()> =
        list_sort::sort_by(pending, |x, y| Ok(x.similarity < y.similarity));
    sorted.unwrap_or(());
    pending.reverse();
}

/// `_render_pending(deps, pending, max_results=)`: the rows inside the
/// window, the count of judgeable rows and the count omitted. Liveness is
/// `load_one`, memoised both ways; an absent member is dead.
fn render_pending<S: MemberReads + ?Sized>(
    store: &mut S,
    pending: Vec<ConflictCandidate>,
    max_results: i64,
) -> Result<(Vec<PyValue>, usize, usize), Failure> {
    let mut live: HashMap<PyStr, (PyStr, PyStr)> = HashMap::new();
    let mut dead: HashSet<PyStr> = HashSet::new();
    let (judgeable, omitted) = split_judgeable(pending, |id: &[u32]| {
        if live.contains_key(id) {
            return Ok(true);
        }
        if dead.contains(id) {
            return Ok(false);
        }
        match store.load_one(id) {
            Ok(m) => {
                let body = join_words(&m.fields.body);
                live.insert(id.to_vec(), (m.fields.id, body));
                Ok(true)
            }
            Err(LoadError::Absent(_)) => {
                dead.insert(id.to_vec());
                Ok(false)
            }
            Err(LoadError::Failed(f)) => Err(f),
        }
    })?;
    let window = usize::try_from(max_results).unwrap_or(usize::MAX);
    let rows = judgeable
        .iter()
        .take(window)
        .map(|c| {
            let (a, b) = (&live[&c.a_id], &live[&c.b_id]);
            let pair = side_pair((&a.0, &a.1), (&b.0, &b.1));
            let mut row = vec![
                (s("id"), PyValue::Str(c.id.clone())),
                (s("detector"), PyValue::Str(c.detector.clone())),
            ];
            row.extend(pair);
            PyValue::Dict(row)
        })
        .collect();
    Ok((rows, judgeable.len(), omitted))
}

/// `memory_conflicts(deps, scan=, resolve=, verdict=, note=, max_results=)`.
pub fn memory_conflicts<S>(
    deps: Deps<'_>,
    store: &mut S,
    args: Args<'_>,
) -> Result<PyValue, Failure>
where
    S: ConflictStore,
    for<'t> S::Batch<'t>: MemberWrites,
{
    let Deps {
        state,
        fx,
        log,
        utcnow,
        warn,
    } = deps;
    advance_turn(state, log, None, fx).map_err(use_token_failure)?;
    if args.resolve.is_some() && args.scan {
        return Err(value("pass either scan=True or resolve=<id>, not both"));
    }
    if args.max_results < 1 {
        return Err(value("max_results must be a positive integer"));
    }
    let mut out: Row = Vec::new();
    let mut gc_deferred = None;
    if let Some(id) = args.resolve {
        let resolved = resolve_verdict(log, utcnow, store, id, args.verdict, args.note)?;
        out.push((s("resolved"), resolved));
    } else if args.scan {
        // A hunch is not a claim, so the scan pairs it with nothing.
        let memories: Vec<Memory> = store
            .load_all()?
            .into_iter()
            .filter(|m| m.fields.category != Some(Category::Hunch))
            .collect();
        let now = utcnow();
        let counters: Upserted =
            scan_conflicts(store, &memories, None, None, &now, warn).map_err(queue_failure)?;
        let fields: Row = counters
            .items()
            .iter()
            .map(|(k, n)| (s(k), PyValue::Int(n.to_string())))
            .collect();
        out.push((s("scan"), PyValue::Dict(fields.clone())));
        log.record("conflict_scan", fields)
            .map_err(recorder_failure)?;
        gc_deferred = Some(counters.gc_deferred);
    }
    let mut pending = ConflictQueue::new(&mut *store)
        .pending()
        .map_err(queue_failure)?;
    sort_by_similarity(&mut pending);
    let (rows, listable, omitted) = render_pending(store, pending, args.max_results)?;
    let listed = !rows.is_empty();
    out.push((s("pending"), PyValue::List(rows)));
    out.push((s("pending_total"), PyValue::Int(listable.to_string())));
    if args.resolve.is_none() {
        if let Some(hint) = pending_hint(omitted, listed, gc_deferred) {
            out.push((s("hint"), PyValue::Str(hint)));
        }
    }
    Ok(PyValue::Dict(out))
}

/// `_load_active_member(deps, memory_id)`.
fn load_active_member<S: MemberReads + ?Sized>(
    store: &mut S,
    id: &[u32],
) -> Result<Memory, Failure> {
    match store.load_one(id) {
        Ok(m) => Ok(m),
        Err(LoadError::Failed(f)) => Err(f),
        Err(LoadError::Absent(args)) => {
            let said = absent_text(Absent::Message, &args).map_err(Failure::Py)?;
            let mut text = cps("conflict member ");
            text.extend_from_slice(id);
            text.extend(cps(" is no longer active ("));
            text.extend(said);
            text.extend(cps(
                "); re-scan (memory_admin(action=\"conflicts\", scan=True)) to GC the candidate",
            ));
            Err(Failure::Value(text))
        }
    }
}

/// `_member_bodies(deps, candidate)`: `{memory_id: body}` for the members
/// that load.
fn member_bodies<S: MemberReads + ?Sized>(
    store: &mut S,
    cand: &ConflictCandidate,
) -> Result<HashMap<PyStr, PyStr>, Failure> {
    let mut bodies = HashMap::new();
    for id in [&cand.a_id, &cand.b_id] {
        match store.load_one(id) {
            Ok(m) => {
                bodies.insert(id.clone(), m.fields.body);
            }
            Err(LoadError::Absent(_)) => {}
            Err(LoadError::Failed(f)) => return Err(f),
        }
    }
    Ok(bodies)
}

/// The ValueError a concurrent update raises inside a verdict.
fn concurrent(id: &[u32], exc: &[u32]) -> Failure {
    let mut text = cps("memory ");
    text.extend_from_slice(id);
    text.extend(cps(
        " changed concurrently; re-fetch via memory_show and retry the verdict (",
    ));
    text.extend_from_slice(exc);
    text.push(0x29);
    Failure::Value(text)
}

fn updated<W: MemberWrites + ?Sized>(w: &mut W, memory: Memory, id: &[u32]) -> Result<(), Failure> {
    match w.update(memory, true) {
        Ok(()) => Ok(()),
        Err(UpdateError::Concurrent(exc)) => Err(concurrent(id, &exc)),
        Err(UpdateError::Failed(f)) => Err(f),
    }
}

/// `_clear_contradicts_links(deps, a_id, b_id)`: each `contradicts` edge
/// between the pair dropped, a→b then b→a, one `(source, target)` per
/// memory rewritten; a member that no longer loads is skipped.
fn clear_contradicts_links<W: MemberWrites + ?Sized>(
    w: &mut W,
    a_id: &[u32],
    b_id: &[u32],
) -> Result<Vec<(PyStr, PyStr)>, Failure> {
    let mut cleared = Vec::new();
    for (source_id, target_id) in [(a_id, b_id), (b_id, a_id)] {
        let mut source = match w.load_one(source_id) {
            Ok(m) => m,
            Err(LoadError::Absent(_)) => continue,
            Err(LoadError::Failed(f)) => return Err(f),
        };
        let before = source.links.len();
        source
            .links
            .retain(|l| !(l.link_type == LinkType::Contradicts && l.target_id == target_id));
        if source.links.len() == before {
            continue;
        }
        updated(w, source, source_id)?;
        cleared.push((source_id.to_vec(), target_id.to_vec()));
    }
    Ok(cleared)
}

/// What `before_stamp` raised, kept whole: a ValueError travels through
/// the queue as its own [`QueueError::Value`], anything else as its class
/// with the failure kept here.
fn stamp_error(kept: &mut Option<Failure>, f: Failure) -> QueueError {
    let class = match &f {
        Failure::Value(text) => return QueueError::Value(text.clone()),
        Failure::Other(name) => unicode::to_string(name).unwrap_or_default(),
        Failure::Sqlite(_) => "OperationalError".to_owned(),
        Failure::Absent(Absent::NotFound, _) => "NotFoundError".to_owned(),
        Failure::Absent(Absent::Message, _) => "KeyError".to_owned(),
        Failure::Tool(r) => r.class.name().to_owned(),
        Failure::Py(e) => e.name().to_owned(),
    };
    *kept = Some(f);
    QueueError::Raised(class)
}

/// A queue `resolve` error as the tool boundary meets it: what
/// `before_stamp` raised, else the queue's own (the UnicodeEncodeError of
/// hashing a judged body, a then b, with Python's text, among them).
fn resolve_failure(e: QueueError, kept: Option<Failure>) -> Failure {
    match kept {
        Some(f) => f,
        None => queue_failure(e),
    }
}

fn verdict_row(cand: &ConflictCandidate, id: &[u32], verdict: &str, last: (&str, PyValue)) -> Row {
    let fields = vec![
        ("candidate", PyValue::Str(id.to_vec())),
        ("verdict", s(verdict)),
        ("a", PyValue::Str(cand.a_id.clone())),
        ("b", PyValue::Str(cand.b_id.clone())),
        last,
    ];
    fields.into_iter().map(|(k, v)| (s(k), v)).collect()
}

/// `_resolve_verdict(deps, queue, candidate_id=, verdict=, note=)`.
fn resolve_verdict<S>(
    log: &mut dyn UseLog,
    utcnow: &mut dyn FnMut() -> DateTime,
    store: &mut S,
    candidate_id: &[u32],
    verdict: Option<&[u32]>,
    note: Option<&[u32]>,
) -> Result<PyValue, Failure>
where
    S: ConflictStore,
    for<'t> S::Batch<'t>: MemberWrites,
{
    let compatible = match verdict {
        Some(v) if is(v, "compatible") => true,
        Some(v) if is(v, "contradiction") => false,
        _ => {
            let mut text = cps("resolve requires verdict='contradiction' or 'compatible', got ");
            text.extend(verdict.map_or_else(|| cps("None"), repr_str));
            return Err(Failure::Value(text));
        }
    };
    refuse_control_tokens(&cps("note"), note, &cps(BARE_NAME_REMEDY), &cps(FIELD_WHY))
        .map_err(|e| Failure::Value(e.message))?;
    let pending = ConflictQueue::new(&mut *store)
        .pending()
        .map_err(queue_failure)?;
    let Some(cand) = pending.into_iter().find(|c| c.id == candidate_id) else {
        let mut text = cps("no pending conflict candidate with id ");
        text.extend(repr_str(candidate_id));
        text.extend(cps(
            " (already resolved, or GC'd because a member was removed \u{2014} call \
             memory_admin(action=\"conflicts\") to list what's live)",
        ));
        return Err(Failure::Value(text));
    };
    let (a_id, b_id) = (cand.a_id.clone(), cand.b_id.clone());
    let mut kept = None;
    if compatible {
        let bodies = member_bodies(store, &cand)?;
        let mut cleared: Vec<(PyStr, PyStr)> = Vec::new();
        let stamp = |tx: &mut S::Batch<'_>| -> Result<(), QueueError> {
            let done =
                clear_contradicts_links(tx, &a_id, &b_id).map_err(|f| stamp_error(&mut kept, f))?;
            cleared.extend(done);
            Ok(())
        };
        let resolved = ConflictQueue::new(&mut *store)
            .resolve(
                candidate_id,
                &cps("dismissed"),
                note,
                &bodies,
                Some(stamp),
                None,
                &mut *utcnow,
            )
            .map_err(|e| resolve_failure(e, kept.take()))?;
        let rewritten = PyValue::Int(cleared.len().to_string());
        log.record(
            "conflict_verdict",
            verdict_row(
                &cand,
                candidate_id,
                "compatible",
                ("memories_rewritten", rewritten),
            ),
        )
        .map_err(recorder_failure)?;
        let links: Vec<PyValue> = cleared
            .iter()
            .map(|(src, tgt)| {
                dict(vec![
                    ("source", PyValue::Str(src.clone())),
                    ("target", PyValue::Str(tgt.clone())),
                ])
            })
            .collect();
        let status = if resolved.is_some() {
            "dismissed"
        } else {
            "already_resolved"
        };
        let mut out = vec![
            ("id", PyValue::Str(candidate_id.to_vec())),
            ("verdict", s("compatible")),
            ("status", s(status)),
            ("links_cleared", PyValue::List(links)),
        ];
        if !cleared.is_empty() {
            out.push(("hint", s(CLEARED_HINT)));
        }
        return Ok(dict(out));
    }
    let source = load_active_member(store, &a_id)?;
    let target = load_active_member(store, &b_id)?;
    let already = source
        .links
        .iter()
        .any(|l| l.link_type == LinkType::Contradicts && l.target_id == b_id);
    let mut bodies = HashMap::new();
    bodies.insert(a_id.clone(), source.fields.body.clone());
    bodies.insert(b_id.clone(), target.fields.body.clone());
    let mut link_written = false;
    let link_note = match note {
        Some(n) if !n.is_empty() => n.to_vec(),
        _ => {
            let mut text = cps("conflicts verdict (");
            text.extend_from_slice(&cand.detector);
            text.extend(cps(" detector)"));
            text
        }
    };
    let stamp = |tx: &mut S::Batch<'_>| -> Result<(), QueueError> {
        if already {
            return Ok(());
        }
        // `MemoryLink(target_id=...)` validates the target: pydantic's
        // ValidationError rolls the batch back by its own class, and as a
        // ValueError it is a refusal at the boundary. Its text follows the
        // pydantic release; this build answers the validator's own message
        // (stated difference D1).
        if !is_valid_ulid(&b_id) {
            let mut text = cps("target_id must be a valid ULID, got ");
            text.extend(repr_str(&b_id));
            kept = Some(Failure::Value(text));
            return Err(QueueError::Raised("ValidationError".to_owned()));
        }
        let mut new = source.clone();
        new.links.push(MemoryLink {
            link_type: LinkType::Contradicts,
            target_id: b_id.clone(),
            note: Some(link_note),
        });
        updated(tx, new, &a_id).map_err(|f| stamp_error(&mut kept, f))?;
        link_written = true;
        Ok(())
    };
    let resolved = ConflictQueue::new(&mut *store)
        .resolve(
            candidate_id,
            &cps("confirmed"),
            note,
            &bodies,
            Some(stamp),
            None,
            &mut *utcnow,
        )
        .map_err(|e| resolve_failure(e, kept.take()))?;
    log.record(
        "conflict_verdict",
        verdict_row(
            &cand,
            candidate_id,
            "contradiction",
            ("link_written", PyValue::Bool(link_written)),
        ),
    )
    .map_err(recorder_failure)?;
    let status = if resolved.is_some() {
        "confirmed"
    } else {
        "already_resolved"
    };
    Ok(dict(vec![
        ("id", PyValue::Str(candidate_id.to_vec())),
        ("verdict", s("contradiction")),
        ("status", s(status)),
        ("link_written", PyValue::Bool(link_written)),
        ("hint", s(LINKED_HINT)),
    ]))
}
