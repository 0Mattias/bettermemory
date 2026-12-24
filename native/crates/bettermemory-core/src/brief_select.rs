//! `brief_select.py`: which rules, current values and recent memories the
//! session brief shows, in which order (`_select_brief` with `_live`,
//! `_coming_up`, `_merged`, `_values` and `_enough`), their layout
//! (`brief_layout`, over [`crate::recall_brief::render`]), and the
//! `recall_suppressed` payload of `recall._note_brief_suppressed`.
//!
//! The decisions are [`select_brief`] over a [`SelectReads`]: the rules'
//! ids under the caller's rule view, the records read by id, the verified
//! labels, the outside rows, `in_force` under either view, the lapsed and
//! the contradicted, the records in a slot, the probe's pool and the newest
//! records under the POOL_PREFILTER admission, the SESSION_BRIEF
//! admission's prime and test, the deliverable rows, the suppressed reason
//! and the ranker. The daemon's reads are [`LiveSelect`], over the worker's
//! reading connection.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use rusqlite::Connection;

use crate::admission_handle::AdmissionHandle;
use crate::datetime::DateTime;
use crate::in_force::{in_force, RecordView};
use crate::lifetimes::{key_of, KEY_SCOPE};
use crate::live::store::LiveStore;
use crate::pyvalue::{PyStr, PyValue};
use crate::recall::choose::{contradiction_open, ChoiceMemory, DELIVERED_PROVENANCE};
use crate::recall::words::join_words;
use crate::recall_brief::render::{lay_out, opening, BriefTextError, Item, Layout};
use crate::recall_brief::select::{delivered, ranked, ranked_by, suppressed_reason, TrustRead};
use crate::recall_prompt::PyException;
use crate::recall_settle::interrupted::Settings;
use crate::recall_settle::live_pool::lapsed;
use crate::records::{Category, Memory};
use crate::rules::{rule_ids, rule_text, RuleView};
use crate::store::caller::{Relation, Resolution, Surface};
use crate::store::pool::{self, Filters, PoolReader, POOL_SIZE};
use crate::store::provenance::{Provenance, TrustRow};
use crate::store_bind::StandingReads;
use crate::unicode::{casefold, cps, py_strip};

/// `BRIEF_WORK`: how many recent memories the brief shows.
pub const BRIEF_WORK: usize = 8;
/// `BRIEF_PROBE_CHARS`: the owner's words the probe holds at most.
pub const BRIEF_PROBE_CHARS: i64 = 12_000;
/// `_SUPPRESSED_NAMED`: the withheld records a `recall_suppressed` row names.
pub const SUPPRESSED_NAMED: usize = 8;

/// `BriefSelection`: what the brief may show, in the order it is shown, or
/// why there is nothing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BriefSelection {
    /// The rules, the ones of `everywhere` last.
    pub standing: Vec<Memory>,
    /// The current values (`values`), then the recent memories.
    pub work: Vec<Memory>,
    /// `probe` or `recency`.
    pub ranked_by: &'static str,
    /// The withheld records' ids, each with why.
    pub suppressed: Vec<(PyStr, &'static str)>,
    pub candidates: usize,
    /// The rules written outside any project.
    pub everywhere: HashSet<PyStr>,
    /// How often the user said a rule, for the ones said more than once.
    pub said: HashMap<PyStr, i64>,
    /// The rules another record holds with other reasons.
    pub varied: HashSet<PyStr>,
    pub values: HashSet<PyStr>,
}

/// The view a read goes under: the caller's rules (`rules.RuleView`) or
/// the SESSION_BRIEF admission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Under {
    Rules,
    Brief,
}

/// What `_select_brief` reads; each raise is the reference's, passed up.
pub trait SelectReads {
    /// `rules.rule_ids(store, view)`: the ones answered for, the ones that
    /// only read as rules.
    fn rule_ids(&mut self) -> Result<(Vec<PyStr>, Vec<PyStr>), PyException>;
    /// `store.light_by_ids(ids, seed_tokens=...)`: `ranks` for records the
    /// ranker is given, whose index text is kept where this build spelled
    /// the index.
    fn light_by_ids(&mut self, ids: &[PyStr], ranks: bool) -> Result<Vec<Memory>, PyException>;
    /// `_delivered(store, memories)`.
    fn delivered(&mut self, memories: &[Memory]) -> Result<Option<Vec<Memory>>, PyException>;
    /// `store.outside_withheld(ids)`.
    fn outside_withheld(&mut self, ids: &[PyStr]) -> Result<HashSet<PyStr>, PyException>;
    /// `in_force(store, ids, view)`: `(history, held)` by id.
    fn in_force(
        &mut self,
        ids: &[PyStr],
        under: Under,
    ) -> Result<HashMap<PyStr, (bool, bool)>, PyException>;
    /// `store.contradicted_at(ids)`.
    fn contradicted_at(&mut self, ids: &[PyStr]) -> Result<HashMap<PyStr, DateTime>, PyException>;
    /// `lifetimes.lapsed_ids(store, memories, now=now)`.
    fn lapsed(&mut self, memories: &[Memory]) -> Result<HashSet<PyStr>, PyException>;
    /// `store.ids_scoped(KEY_SCOPE)`.
    fn keyed(&mut self) -> Result<Vec<PyStr>, PyException>;
    /// Whether the record's home is the caller's own project.
    fn own(&mut self, id: &[u32]) -> Result<bool, PyException>;
    /// Those of `ids`, primed in one read, that were written outside any
    /// project and name none, under the rule view.
    fn everywhere(&mut self, ids: &[PyStr]) -> Result<HashSet<PyStr>, PyException>;
    /// `resolve_search_pool(store, query, excluded_scopes=set(),
    /// admission=prefilter, size=size).memories`; the probe's pool (the
    /// first call) is the one whose statistics `ranked` prices with.
    fn pool(&mut self, query: &[u32], size: usize) -> Result<Vec<Memory>, PyException>;
    /// `admission.prime(ids)`.
    fn prime(&mut self, ids: &[PyStr]) -> Result<(), PyException>;
    /// `admission.admits_id(id)`.
    fn admits_id(&mut self, id: &[u32]) -> Result<bool, PyException>;
    /// `store.brief_rows(admit=lambda _s, _h: True,
    /// provenance=_DELIVERED_PROVENANCE)`.
    fn brief_rows(&mut self) -> Result<Vec<PyStr>, PyException>;
    /// `_suppressed_reason(admission, id)`.
    fn suppressed_reason(&mut self, id: &[u32]) -> Result<&'static str, PyException>;
    /// `_ranked(memories, probe, limit=, admission=, pool=, cfg=, now=)`.
    fn ranked(
        &mut self,
        memories: &[Memory],
        probe: &[u32],
        limit: usize,
        under: Under,
    ) -> Result<Vec<Memory>, PyException>;
}

fn ids_of(memories: &[Memory]) -> Vec<PyStr> {
    memories.iter().map(|m| m.fields.id.clone()).collect()
}

/// `_live(store, memories, view)`: None when the store verifies no label.
fn live<R: SelectReads + ?Sized>(
    reads: &mut R,
    memories: &[Memory],
    under: Under,
) -> Result<Option<Vec<Memory>>, PyException> {
    let Some(mut found) = reads.delivered(memories)? else {
        return Ok(None);
    };
    if found.is_empty() {
        return Ok(Some(found));
    }
    let ids = ids_of(&found);
    let outside = reads.outside_withheld(&ids)?;
    let forced = reads.in_force(&ids, under)?;
    found.retain(|m| {
        let id = &m.fields.id;
        let (history, held) = forced.get(id).copied().unwrap_or_default();
        !outside.contains(id) && !history && !held
    });
    Ok(Some(found))
}

fn choice(memory: &Memory) -> ChoiceMemory {
    let f = &memory.fields;
    ChoiceMemory {
        id: f.id.clone(),
        body: Vec::new(),
        updated: Some(f.updated),
        last_verified_at: f.last_verified_at,
        source: f.source,
    }
}

/// `_coming_up(store, memories, now)`: less the ones with an open
/// contradiction and the lapsed ones.
fn coming_up<R: SelectReads + ?Sized>(
    reads: &mut R,
    mut memories: Vec<Memory>,
) -> Result<Vec<Memory>, PyException> {
    if memories.is_empty() {
        return Ok(memories);
    }
    let contradicted = reads.contradicted_at(&ids_of(&memories))?;
    let lapsed = reads.lapsed(&memories)?;
    memories.retain(|m| {
        !lapsed.contains(&m.fields.id) && !contradiction_open(&choice(m), &contradicted)
    });
    Ok(memories)
}

/// `sorted(memories, key=lambda m: (m.updated, m.id), reverse=True)`.
fn newest_first(memories: &mut [&Memory]) {
    let at = |m: &Memory| {
        let updated = &m.fields.updated;
        updated
            .instant_us()
            .unwrap_or_else(|| updated.wall_micros())
    };
    memories.sort_by(|a, b| (at(b), &b.fields.id).cmp(&(at(a), &a.fields.id)));
}

/// `memory.corroborations`, a count SQLite holds in 64 bits.
fn corroborations(memory: &Memory) -> i64 {
    memory.corroborations.parse().unwrap_or(i64::MAX)
}

/// The rules kept, how often each was said, and the varied ones.
type Merged = (Vec<Memory>, HashMap<PyStr, i64>, HashSet<PyStr>);

/// `_merged(rules, everywhere, guessed)`: each rule once, how often the
/// user said the ones said more than once, and the ones another record
/// holds with other reasons.
fn merged(mut rules: Vec<Memory>, everywhere: &HashSet<PyStr>, guessed: &HashSet<PyStr>) -> Merged {
    let mut order: Vec<&Memory> = rules.iter().collect();
    newest_first(&mut order);
    order.sort_by_key(|m| {
        let id = &m.fields.id;
        (
            everywhere.contains(id),
            guessed.contains(id),
            std::cmp::Reverse(corroborations(m)),
        )
    });
    let mut kept: HashMap<PyStr, &Memory> = HashMap::new();
    let mut said: HashMap<PyStr, i64> = HashMap::new();
    let mut varied = HashSet::new();
    for memory in order {
        let text = casefold(&join_words(&rule_text(&memory.fields.body)));
        let first = *kept.entry(text).or_insert(memory);
        let id = &first.fields.id;
        let times = corroborations(memory).saturating_add(1);
        if times > said.get(id).copied().unwrap_or(1) {
            said.insert(id.clone(), times);
        }
        if join_words(&memory.fields.body) != join_words(&first.fields.body) {
            varied.insert(id.clone());
        }
    }
    let chosen: HashSet<PyStr> = kept.values().map(|m| m.fields.id.clone()).collect();
    rules.retain(|m| chosen.contains(&m.fields.id));
    (rules, said, varied)
}

/// `_values(store, admission, rules, now)`: the newest record of each
/// slot, the caller's own project before any other, newest first; None
/// when the store verifies no label.
fn values<R: SelectReads + ?Sized>(
    reads: &mut R,
    rules: &HashSet<PyStr>,
) -> Result<Option<Vec<Memory>>, PyException> {
    let ids = reads.keyed()?;
    reads.prime(&ids)?;
    let mut admitted = Vec::new();
    for id in ids {
        if !rules.contains(&id) && reads.admits_id(&id)? {
            admitted.push(id);
        }
    }
    let mut held = reads.light_by_ids(&admitted, false)?;
    held.retain(|m| m.fields.category != Some(Category::Hunch));
    let Some(held) = live(reads, &held, Under::Brief)? else {
        return Ok(None);
    };
    let (mut own, mut others) = (Vec::new(), Vec::new());
    for memory in &held {
        if reads.own(&memory.fields.id)? {
            own.push(memory);
        } else {
            others.push(memory);
        }
    }
    let mut named: HashSet<&[u32]> = HashSet::new();
    let mut shown: Vec<&Memory> = own
        .into_iter()
        .chain(others)
        .filter(|m| key_of(&m.fields.scopes).is_some_and(|key| named.insert(key)))
        .collect();
    newest_first(&mut shown);
    let shown = shown.into_iter().cloned().collect();
    coming_up(reads, shown).map(Some)
}

fn unprinted(e: BriefTextError) -> PyException {
    raised("RuntimeError", &e)
}

/// `bool(opening(memory.body))`.
fn opens(memory: &Memory) -> Result<bool, PyException> {
    opening(&memory.fields.body)
        .map(|text| !text.is_empty())
        .map_err(unprinted)
}

/// `_enough(memories)`: whether `BRIEF_WORK` of them can be shown.
fn enough<'m>(memories: impl Iterator<Item = &'m Memory>) -> Result<bool, PyException> {
    let mut left = BRIEF_WORK;
    for memory in memories {
        if opens(memory)? {
            left -= 1;
            if left == 0 {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// The recent memories that may be shown: the probe's pool, then the
/// newest records, read a pool's worth at a time until enough of them can
/// be shown or there are no more. None when the store verifies no label.
fn recent<R: SelectReads + ?Sized>(
    reads: &mut R,
    probe: &[u32],
    excluded: &HashSet<PyStr>,
) -> Result<Option<Vec<Memory>>, PyException> {
    let probing = !py_strip(probe).is_empty();
    let pool = reads.pool(probe, POOL_SIZE)?;
    let mut size = POOL_SIZE;
    loop {
        let newest = if probing || size != POOL_SIZE {
            reads.pool(&[], size)?
        } else {
            pool.clone()
        };
        let ranked: HashSet<&PyStr> = if probing {
            pool.iter().map(|m| &m.fields.id).collect()
        } else {
            HashSet::new()
        };
        let rows: Vec<&Memory> = pool
            .iter()
            .filter(|_| probing)
            .chain(newest.iter().filter(|m| !ranked.contains(&m.fields.id)))
            .collect();
        reads.prime(&rows.iter().map(|m| m.fields.id.clone()).collect::<Vec<_>>())?;
        let mut admitted = Vec::new();
        for memory in rows {
            let f = &memory.fields;
            if !excluded.contains(&f.id) && key_of(&f.scopes).is_none() && reads.admits_id(&f.id)? {
                admitted.push(memory.clone());
            }
        }
        let Some(found) = live(reads, &admitted, Under::Brief)? else {
            return Ok(None);
        };
        let recent = coming_up(reads, found)?;
        let fresh: HashSet<&PyStr> = newest.iter().map(|m| &m.fields.id).collect();
        if newest.len() < size || enough(recent.iter().filter(|m| fresh.contains(&m.fields.id)))? {
            return Ok(Some(recent));
        }
        size = size.saturating_mul(4);
    }
}

/// `_select_brief(store, admission=, probe=, cfg=, now=)`.
pub fn select_brief<R: SelectReads + ?Sized>(
    reads: &mut R,
    probe: &[u32],
) -> Result<BriefSelection, PyException> {
    let by = ranked_by(probe);
    let nothing = || BriefSelection {
        ranked_by: by,
        ..BriefSelection::default()
    };
    let (answered, worded) = reads.rule_ids()?;
    let known: Vec<PyStr> = answered.iter().chain(&worded).cloned().collect();
    let light = if known.is_empty() {
        Vec::new()
    } else {
        reads.light_by_ids(&known, true)?
    };
    let rules = live(reads, &light, Under::Rules)?;
    let excluded: HashSet<PyStr> = known.into_iter().collect();
    let values = values(reads, &excluded)?;
    let (Some(rules), Some(values)) = (rules, values) else {
        return Ok(nothing());
    };
    let Some(recent) = recent(reads, probe, &excluded)? else {
        return Ok(nothing());
    };
    if rules.is_empty() && values.is_empty() && recent.is_empty() {
        let candidates = reads.brief_rows()?;
        reads.prime(&candidates)?;
        let mut withheld = Vec::new();
        for rid in candidates {
            if !reads.admits_id(&rid)? {
                withheld.push(rid);
            }
        }
        let mut suppressed = Vec::new();
        for rid in withheld.iter().take(SUPPRESSED_NAMED) {
            suppressed.push((rid.clone(), reads.suppressed_reason(rid)?));
        }
        return Ok(BriefSelection {
            suppressed,
            candidates: withheld.len(),
            ..nothing()
        });
    }
    let outside = reads.everywhere(&ids_of(&rules))?;
    let guessed: HashSet<PyStr> = worded.into_iter().collect();
    let (rules, said, varied) = merged(rules, &outside, &guessed);
    // What an agent answered for comes before what only reads as a rule.
    let repeated_first = |mut memories: Vec<Memory>| {
        memories.sort_by_key(|m| {
            let id = &m.fields.id;
            let times = said.get(id).copied().unwrap_or(1);
            (guessed.contains(id), std::cmp::Reverse(times))
        });
        memories
    };
    let limit = rules.len();
    let (rest, here): (Vec<Memory>, Vec<Memory>) = rules
        .into_iter()
        .partition(|m| outside.contains(&m.fields.id));
    let here = reads.ranked(&here, probe, limit, Under::Rules)?;
    let rest = reads.ranked(&rest, probe, limit, Under::Rules)?;
    let mut top = reads.ranked(&recent, probe, BRIEF_WORK, Under::Brief)?;
    let mut all_open = true;
    for memory in &top {
        all_open = all_open && opens(memory)?;
    }
    if !all_open {
        let mut openable = Vec::new();
        for memory in recent {
            if opens(&memory)? {
                openable.push(memory);
            }
        }
        top = reads.ranked(&openable, probe, BRIEF_WORK, Under::Brief)?;
    }
    let everywhere = ids_of(&rest).into_iter().collect();
    let mut standing = repeated_first(here);
    standing.extend(repeated_first(rest));
    let named = ids_of(&values).into_iter().collect();
    let mut work = values;
    work.extend(top);
    Ok(BriefSelection {
        standing,
        work,
        everywhere,
        said,
        varied,
        values: named,
        ..nothing()
    })
}

/// `brief_layout(selection, disputed=, shown=)`: the selection laid out for
/// printing, without the records of `shown`.
pub fn brief_layout(
    selection: &BriefSelection,
    disputed: &HashSet<PyStr>,
    shown: &HashSet<PyStr>,
) -> Result<Layout, PyException> {
    let item = |memory: &Memory, text: PyStr, name: PyStr, short: PyStr| {
        let id = &memory.fields.id;
        Item {
            id: id.clone(),
            text,
            short,
            more: selection.varied.contains(id),
            name,
            said: selection.said.get(id).copied().unwrap_or(1),
            disputed: disputed.contains(id),
        }
    };
    let none = PyStr::new;
    let (mut rules, mut everywhere) = (Vec::new(), Vec::new());
    let (mut values, mut recent) = (Vec::new(), Vec::new());
    let unseen = |m: &&Memory| !shown.contains(&m.fields.id);
    for memory in selection.standing.iter().filter(unseen) {
        let f = &memory.fields;
        let group = if selection.everywhere.contains(&f.id) {
            &mut everywhere
        } else {
            &mut rules
        };
        group.push(item(memory, f.body.clone(), none(), rule_text(&f.body)));
    }
    for memory in selection.work.iter().filter(unseen) {
        let f = &memory.fields;
        if selection.values.contains(&f.id) {
            let name = key_of(&f.scopes).map(<[u32]>::to_vec).unwrap_or_default();
            values.push(item(memory, f.body.clone(), name, none()));
        } else {
            let text = opening(&f.body).map_err(unprinted)?;
            recent.push(item(memory, text, none(), none()));
        }
    }
    lay_out([&rules, &everywhere, &values, &recent]).map_err(unprinted)
}

/// The `recall_suppressed` payload `_note_brief_suppressed` records: None
/// when the selection withheld nothing or the caller has no resolution.
pub fn suppressed_payload(
    resolution: Option<&Resolution>,
    selection: &BriefSelection,
) -> Option<PyValue> {
    let resolution = resolution.filter(|_| !selection.suppressed.is_empty())?;
    let s = PyValue::str;
    let entries = selection
        .suppressed
        .iter()
        .map(|(id, reason)| {
            PyValue::Dict(vec![
                (s("id"), PyValue::Str(id.clone())),
                (s("reason"), s(reason)),
            ])
        })
        .collect();
    Some(PyValue::Dict(vec![
        (s("surface"), s(Surface::SessionBrief.name())),
        (
            s("checkout"),
            resolution
                .checkout
                .clone()
                .map_or(PyValue::None, PyValue::Str),
        ),
        (s("caller_rule"), PyValue::Str(resolution.rule.clone())),
        (s("suppressed"), PyValue::List(entries)),
        (s("candidates"), PyValue::int(selection.candidates as i128)),
    ]))
}

// -- the daemon's reads ---------------------------------------------------------

fn raised(class: &str, e: &dyn std::fmt::Debug) -> PyException {
    PyException {
        class: class.to_owned(),
        message: cps(&format!("{e:?}")),
    }
}

fn strings(ids: &[PyStr]) -> Vec<String> {
    ids.iter().map(|i| crate::json::utf8_text(i)).collect()
}

/// The verified labels, or None for a reader that verifies none.
pub struct Trust<'a>(pub Option<Provenance<'a>>);

impl TrustRead for Trust<'_> {
    type Error = PyException;
    fn trust_rows(&mut self, ids: &[&str]) -> Result<Option<Vec<(String, TrustRow)>>, PyException> {
        match &self.0 {
            None => Ok(None),
            Some(p) => p
                .trust_rows(ids)
                .map_err(|e| raised("OperationalError", &e)),
        }
    }
}

/// `_select_brief`'s reads over the worker's reading connection.
pub struct LiveSelect<'a> {
    pub conn: &'a Connection,
    pub store: &'a LiveStore,
    pub trust: Trust<'a>,
    pub links: StandingReads<'a>,
    /// The SESSION_BRIEF admission.
    pub admission: AdmissionHandle,
    /// `rules.RuleView(admission, store)`.
    pub view: RuleView<'a>,
    pub pools: &'a PoolReader<'a>,
    /// `admission.on(POOL_PREFILTER)`'s pool filter table.
    pub prefilter: &'a pool::Admission,
    pub settings: &'a Settings,
    pub now: DateTime,
    /// The probe's pool, whose statistics the ranker prices with.
    pub stats: Option<pool::SearchPool<'a, 'a>>,
    /// The index text of every record read with `seed_tokens`: the
    /// rules' and every pool's, the first read of each kept.
    pub seeds: crate::search::Seeds,
}

impl LiveSelect<'_> {
    /// The first error a read with no error slot kept.
    fn failed(&self) -> Result<(), PyException> {
        if let Some(e) = self.links.failed() {
            return Err(raised("OperationalError", e));
        }
        if let Some(e) = self.view.failed() {
            return Err(raised("OperationalError", e));
        }
        match self.admission.error() {
            Some(e) => Err(raised("OperationalError", &e)),
            None => Ok(()),
        }
    }
}

impl SelectReads for LiveSelect<'_> {
    fn rule_ids(&mut self) -> Result<(Vec<PyStr>, Vec<PyStr>), PyException> {
        let found = rule_ids(&mut self.links, &mut self.view)
            .map_err(|e| raised("OperationalError", &e))?;
        self.failed()?;
        let wide = |ids: Vec<String>| ids.iter().map(|i| cps(i)).collect();
        Ok((wide(found.0), wide(found.1)))
    }

    fn light_by_ids(&mut self, ids: &[PyStr], ranks: bool) -> Result<Vec<Memory>, PyException> {
        // `seed_tokens=store.index_spelled_here()`, asked before the read.
        let spelled = ranks
            && pool::index_spelled_here(self.conn).map_err(|e| raised("OperationalError", &e))?;
        let seeds = if spelled { Some(&mut self.seeds) } else { None };
        crate::store::record_reads::light_by_ids_seeded(self.conn, &strings(ids), seeds)
            .map_err(|e| raised("OperationalError", &e))
    }

    fn delivered(&mut self, memories: &[Memory]) -> Result<Option<Vec<Memory>>, PyException> {
        delivered(&mut self.trust, memories).map_err(|e| match e {
            crate::recall_brief::DeliveredError::Store(e) => e,
            other => raised("UnicodeEncodeError", &other),
        })
    }

    fn outside_withheld(&mut self, ids: &[PyStr]) -> Result<HashSet<PyStr>, PyException> {
        match crate::recall_hook::prompt::outside_withheld(self.conn, ids) {
            (_, Some(e)) => Err(raised("OperationalError", &e)),
            (found, None) => Ok(found),
        }
    }

    fn pool(&mut self, query: &[u32], size: usize) -> Result<Vec<Memory>, PyException> {
        let filters = Filters {
            scopes: None,
            excluded: &[],
            admission: Some(self.prefilter),
            client: None,
            model: None,
        };
        let found = self
            .pools
            .resolve_search_pool(
                &crate::json::utf8_text(query),
                &filters,
                size,
                Some(crate::store::digest::fingerprint()),
            )
            .map_err(|e| raised("OperationalError", &e))?;
        let memories = found.memories().to_vec();
        for (id, text) in found.seeds() {
            self.seeds.entry(id.clone()).or_insert_with(|| text.clone());
        }
        if self.stats.is_none() {
            self.stats = Some(found);
        }
        Ok(memories)
    }

    fn prime(&mut self, ids: &[PyStr]) -> Result<(), PyException> {
        self.admission
            .try_prime(&strings(ids))
            .map_err(|e| raised("OperationalError", &e))
    }

    fn admits_id(&mut self, id: &[u32]) -> Result<bool, PyException> {
        self.admission
            .try_admits_id(&crate::json::utf8_text(id))
            .map_err(|e| raised("OperationalError", &e))
    }

    fn in_force(
        &mut self,
        ids: &[PyStr],
        under: Under,
    ) -> Result<HashMap<PyStr, (bool, bool)>, PyException> {
        let ids = strings(ids);
        let found = match under {
            Under::Rules => in_force(&mut self.links, &ids, &mut self.view),
            Under::Brief => in_force(&mut self.links, &ids, &mut self.admission),
        };
        self.failed()?;
        Ok(found
            .into_iter()
            .map(|f| (cps(&f.asked), (f.history(), f.held)))
            .collect())
    }

    fn contradicted_at(&mut self, ids: &[PyStr]) -> Result<HashMap<PyStr, DateTime>, PyException> {
        self.store
            .uses
            .borrow_mut()
            .contradicted_at(self.conn, ids)
            .map(|m| m.into_iter().collect())
            .map_err(|e| raised("OperationalError", &e))
    }

    fn lapsed(&mut self, memories: &[Memory]) -> Result<HashSet<PyStr>, PyException> {
        lapsed(&mut self.links, self.store, memories, &self.now)
    }

    fn keyed(&mut self) -> Result<Vec<PyStr>, PyException> {
        crate::store::record_reads::ids_scoped(self.conn, KEY_SCOPE)
            .map(|ids| ids.iter().map(|i| cps(i)).collect())
            .map_err(|e| raised("OperationalError", &e))
    }

    fn own(&mut self, id: &[u32]) -> Result<bool, PyException> {
        let home = self
            .admission
            .home(&crate::json::utf8_text(id))
            .map_err(|e| raised("OperationalError", &e))?;
        let caller = self.admission.caller().and_then(|c| c.project.as_ref());
        Ok(home
            .zip(caller)
            .is_some_and(|(row, project)| row.home.project.is_text(project)))
    }

    fn everywhere(&mut self, ids: &[PyStr]) -> Result<HashSet<PyStr>, PyException> {
        RecordView::prime(&mut self.view, &strings(ids));
        self.failed()?;
        Ok(ids
            .iter()
            .filter(|id| self.view.relation(&crate::json::utf8_text(id)) == Relation::Global)
            .cloned()
            .collect())
    }

    fn brief_rows(&mut self) -> Result<Vec<PyStr>, PyException> {
        let labels: Vec<String> = DELIVERED_PROVENANCE
            .iter()
            .map(|l| (*l).to_owned())
            .collect();
        crate::store::reads::brief_rows(self.conn, &labels, None, &mut |_, _| true)
            .map(|ids| ids.iter().map(|i| cps(i)).collect())
            .map_err(|e| raised("OperationalError", &e))
    }

    fn suppressed_reason(&mut self, id: &[u32]) -> Result<&'static str, PyException> {
        suppressed_reason(&self.admission, &crate::json::utf8_text(id))
            .map_err(|e| raised("OperationalError", &e))
    }

    fn ranked(
        &mut self,
        memories: &[Memory],
        probe: &[u32],
        limit: usize,
        under: Under,
    ) -> Result<Vec<Memory>, PyException> {
        let failed: RefCell<Option<pool::PoolError>> = RefCell::new(None);
        let stats = self.stats.as_ref();
        let price = |terms: &[String]| match stats.map(|s| s.statistics(terms)) {
            Some(Ok(found)) => found,
            Some(Err(e)) => {
                failed.borrow_mut().get_or_insert(e);
                None
            }
            None => None,
        };
        let provider: Option<crate::search::Provider<'_>> =
            stats.filter(|s| s.priced()).map(|_| &price as _);
        let mut admission = match under {
            Under::Rules => self.view.admission.clone(),
            Under::Brief => self.admission.clone(),
        };
        let mut drift = crate::recall_hook::prompt::Unread;
        let got = ranked(
            memories,
            probe,
            limit as i64,
            &mut admission,
            provider,
            Some(&self.seeds),
            self.settings,
            &self.now,
            &crate::recall_hook::prompt::Unread,
            &mut drift,
        );
        if let Some(e) = failed.into_inner() {
            return Err(raised("OperationalError", &e));
        }
        got.map_err(|e| raised("ValueError", &e))
    }
}
