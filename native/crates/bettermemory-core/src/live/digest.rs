//! The active records as a write reads them: through the store's digest,
//! which names the few that share enough words with the new body, and one
//! by one for the few a write goes on to name ([`Actives`]). A store whose
//! digest is not available is read whole, as the reference reads it. The
//! reference keeps an answer while no record changed (`digest_memo`);
//! here each is asked once a decision.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use rusqlite::Connection;

use super::{failure, Call};
use crate::datetime::DateTime;
use crate::digest_reads::{self, MarkError, MarkSource};
use crate::pyvalue::{PyStr, PyValue};
use crate::records::{Confidence, Memory, Tombstone};
use crate::scope_match::detect::{ComputedScopes, ScopeGroup, ScopeMemoKey, ScopeStore};
use crate::search_dedup::{
    find_similar_in, find_similar_tombstones_in, Candidate, Computed, DedupError, DigestDoc,
    DigestStore, MemoKey, RawTokenCache, SimilarHit, TokenSet,
};
use crate::store::digest_mark::DigestMarkError;
use crate::store::digest_query::{self, Answer, DigestShare, QueryError};
use crate::store::record_reads;
use crate::store::tombstone_reads;
use crate::store::SqlValue;
use crate::store_bind::NativeMark;
use crate::supersession::{
    detect_supersession_in, Detected, SupersessionMemoKey, SupersessionReport, SupersessionStore,
};
use crate::tool_handlers::Failure;
use crate::unicode::{cps, to_string};

/// The active records of one decision, each read when it is first named.
/// A clone is the same records.
#[derive(Clone)]
pub struct Actives<'a>(Rc<Held<'a>>);

/// The digest's rows whose scopes hold a JSON text.
const CARRY: &str =
    "SELECT id FROM digest_records WHERE removed = 0 AND instr(scopes, ?) > 0 ORDER BY rid";

struct Held<'a> {
    call: Call<'a>,
    named: RefCell<HashMap<PyStr, Option<Rc<Memory>>>>,
    all: OnceCell<Vec<Memory>>,
    /// The digest's mark, once asked for.
    mark: OnceCell<Option<String>>,
    raised: Cell<Option<Failure>>,
}

impl<'a> Actives<'a> {
    pub fn new(call: Call<'a>) -> Self {
        Actives(Rc::new(Held {
            call,
            named: RefCell::default(),
            all: OnceCell::new(),
            mark: OnceCell::new(),
            raised: Cell::new(None),
        }))
    }

    /// The call these are read for.
    pub fn caller(&self) -> Call<'a> {
        self.0.call
    }

    /// The active record `id`, None where no active record has it.
    pub fn get(&self, id: &PyStr) -> Result<Option<Rc<Memory>>, Failure> {
        if let Some(found) = self.0.named.borrow().get(id) {
            return Ok(found.clone());
        }
        let found = self
            .read(|c| record_reads::get_many_python_ids(c, std::slice::from_ref(id)))
            .map_err(failure::read)?
            .pop()
            .map(Rc::new);
        self.0.named.borrow_mut().insert(id.clone(), found.clone());
        Ok(found)
    }

    /// Every active record, in `load_all`'s order.
    pub fn all(&self) -> Result<&[Memory], Failure> {
        if self.0.all.get().is_none() {
            let all = self.read(record_reads::load_all).map_err(failure::read)?;
            let _ = self.0.all.set(all);
        }
        Ok(self.0.all.get().expect("just read"))
    }

    /// The active records that carry `scope`, in `load_all`'s order. A
    /// valid scope is spelled in the digest's JSON column as it is.
    pub fn scoped(&self, scope: &PyStr) -> Result<Vec<Rc<Memory>>, Failure> {
        let mark = self.mark();
        self.settled(())?;
        if mark.is_none() {
            let all = self.all()?.iter();
            let with = all.filter(|m| m.fields.scopes.contains(scope));
            return Ok(with.map(|m| Rc::new(m.clone())).collect());
        }
        let quoted = format!("\"{}\"", super::spelled(scope));
        let ids: Vec<String> = self
            .read(|c| {
                c.prepare_cached(CARRY)?
                    .query_map([&quoted], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()
            })
            .map_err(|e| Failure::Other(cps(&e.to_string())))?;
        let mut found = Vec::new();
        for id in ids {
            found.extend(
                self.get(&cps(&id))?
                    .filter(|m| m.fields.scopes.contains(scope)),
            );
        }
        Ok(found)
    }

    /// `find_similar_in(store, body)`.
    pub fn similar(&self, body: &[u32]) -> Result<Result<Vec<SimilarHit>, DedupError>, Failure> {
        self.settled(find_similar_in(
            &RawTokenCache::default(),
            &mut self.clone(),
            body,
        ))
    }

    /// `find_similar_tombstones_in(store, body)`.
    pub fn removed_similar(
        &self,
        body: &[u32],
    ) -> Result<Result<Vec<SimilarHit>, DedupError>, Failure> {
        let cache = RawTokenCache::default();
        self.settled(find_similar_tombstones_in(&cache, &mut self.clone(), body))
    }

    /// The cue code: what `body` replaces and what it disagrees with.
    pub fn settled_by_cues(
        &self,
        body: &[u32],
        exclude: &[PyStr],
    ) -> Result<SupersessionReport, Failure> {
        let cache = RawTokenCache::default();
        self.settled(detect_supersession_in(
            &cache,
            &mut self.clone(),
            body,
            exclude,
        ))?
        .map_err(|e| Failure::Other(cps(e.class())))
    }

    /// `out`, unless a read under it raised: the store traits carry no
    /// error, so it is kept until here.
    pub fn settled<T>(&self, out: T) -> Result<T, Failure> {
        self.0.raised.take().map_or(Ok(out), Err)
    }

    fn read<T>(&self, read: impl FnOnce(&Connection) -> T) -> T {
        self.0.call.deps.store.binding.with_connection(read)
    }

    fn keep<T: Default>(&self, found: Result<T, Failure>) -> T {
        found.unwrap_or_else(|e| {
            let first = self.0.raised.take().unwrap_or(e);
            self.0.raised.set(Some(first));
            T::default()
        })
    }

    fn path(&self) -> String {
        to_string(&self.0.call.deps.store.path).unwrap_or_default()
    }

    fn warned<T>(&self, answer: Answer<T>) -> Option<Vec<T>> {
        if let Some(line) = answer.warning {
            self.0.call.log_line("bettermemory.store", &cps(&line));
        }
        answer.rows
    }

    /// The digest's mark, the digest brought up to the log first.
    fn mark(&self) -> Option<String> {
        if let Some(mark) = self.0.mark.get() {
            return mark.clone();
        }
        let found = self.0.call.deps.store.digest_mark(true);
        let mark = self.keep(found.map_err(|e| {
            Failure::Other(cps(match &e {
                DigestMarkError::Overflow => "OverflowError",
                DigestMarkError::Index => "IndexError",
                DigestMarkError::Raised(class) => class,
            }))
        }));
        self.0.mark.get_or_init(|| mark).clone()
    }

    fn query<T>(
        &self,
        ask: impl FnOnce(&Connection, &str, Option<&str>) -> Result<Answer<T>, QueryError>,
    ) -> Option<Vec<T>> {
        let mark = self.mark();
        let path = self.path();
        let answer = self.read(|c| ask(c, &path, mark.as_deref()));
        let answer = answer.map_err(|e| Failure::Other(cps(&format!("{e:?}"))));
        self.warned(self.keep(answer.map(Some))?)
    }

    fn digest<T: Default>(&self, found: Result<T, digest_reads::ReadError>) -> T {
        self.keep(found.map_err(|e| Failure::Other(cps(e.class()))))
    }
}

/// The mark already asked for, as `digest_reads` takes it.
struct Asked(Option<String>);

impl MarkSource for Asked {
    fn digest_mark(&mut self, _: bool) -> Result<Option<String>, MarkError> {
        Ok(self.0.clone())
    }
}

/// `LightRecord` with its columns as a hit takes them.
pub struct Light {
    record: digest_reads::LightRecord,
    scopes: Vec<PyStr>,
    confidence: Confidence,
    reason: Option<PyStr>,
}

impl Light {
    fn of(record: digest_reads::LightRecord) -> Result<Light, Failure> {
        let confidence = [Confidence::High, Confidence::Medium, Confidence::Low]
            .into_iter()
            .find(|c| cps(c.value()) == record.confidence)
            .ok_or_else(|| Failure::Other(cps("ValueError")))?;
        let scopes = match &record.scopes {
            PyValue::List(items) => items.iter().filter_map(super::text).cloned().collect(),
            _ => Vec::new(),
        };
        let reason = match &record.removed_reason {
            SqlValue::Text(t) => Some(cps(t)),
            _ => None,
        };
        Ok(Light {
            record,
            scopes,
            confidence,
            reason,
        })
    }
}

impl Candidate for Light {
    fn id(&self) -> &[u32] {
        &self.record.id
    }
    fn scopes(&self) -> &[PyStr] {
        &self.scopes
    }
    fn confidence(&self) -> Confidence {
        self.confidence
    }
    fn body(&self) -> &[u32] {
        &self.record.body
    }
    fn created(&self) -> DateTime {
        self.record.created
    }
    fn updated(&self) -> DateTime {
        self.record.updated
    }
    fn removed(&self) -> Option<DateTime> {
        self.record.removed
    }
    fn removed_reason(&self) -> Option<&[u32]> {
        self.reason.as_deref()
    }
}

impl DigestStore for Actives<'_> {
    type Light = Light;
    type Active = Memory;
    type Removed = Tombstone;

    fn digest_candidates(
        &mut self,
        tokens: &TokenSet,
        removed: bool,
        floor: f64,
    ) -> Option<Vec<DigestDoc>> {
        let found = self.query(|c, path, mark| {
            digest_query::digest_candidates(c, path, mark, tokens, removed, floor, false)
        })?;
        Some(found.into_iter().map(|f| f.doc).collect())
    }
    fn light_records(&mut self, ids: &[PyStr], removed: bool) -> Vec<Light> {
        let found = self.read(|c| digest_reads::light_records(c, ids, removed));
        let found = self.digest(found);
        self.keep(found.into_iter().map(Light::of).collect())
    }
    fn digest_memo(
        &mut self,
        _: &MemoKey,
        compute: &mut dyn FnMut(&mut Self) -> Computed,
    ) -> Computed {
        compute(self)
    }
    fn load_all(&mut self) -> Vec<Memory> {
        self.keep(self.all().map(<[Memory]>::to_vec))
    }
    fn load_tombstones(&mut self) -> Vec<Tombstone> {
        let found = self.read(tombstone_reads::load_tombstones);
        self.keep(found.map_err(failure::read))
    }
}

impl SupersessionStore for Actives<'_> {
    type Active = Memory;

    fn digest_shares(
        &mut self,
        tokens: &TokenSet,
        removed: bool,
        floor: f64,
        claims: bool,
    ) -> Option<Vec<DigestShare>> {
        self.query(|c, path, mark| {
            digest_query::digest_shares(c, path, mark, tokens, removed, floor, claims)
        })
    }
    fn digest_tokens_of(&mut self, ids: &[String]) -> HashMap<String, Arc<TokenSet>> {
        self.digest(self.read(|c| digest_reads::digest_tokens_of(c, ids, false)))
    }
    fn bodies_of(&mut self, ids: &[String]) -> HashMap<String, PyStr> {
        self.digest(self.read(|c| digest_reads::bodies_of(c, ids)))
    }
    fn digest_memo(
        &mut self,
        _: &SupersessionMemoKey,
        compute: &mut dyn FnMut(&mut Self) -> Detected,
    ) -> Detected {
        compute(self)
    }
    fn load_all(&mut self) -> Vec<Memory> {
        DigestStore::load_all(self)
    }
}

impl ScopeStore for Actives<'_> {
    fn digest_scope_groups(&mut self) -> Option<Vec<ScopeGroup>> {
        let mut mark = Asked(self.mark());
        let path = self.path();
        let found = self.read(|c| digest_reads::digest_scope_groups(c, &path, &mut mark));
        let groups = self.warned(self.digest(found.map(Some))?)?;
        let group = |(scopes, cwd, count): digest_reads::RawScopeGroup| {
            let scopes = scopes.iter().filter_map(super::text).cloned().collect();
            (scopes, cwd, u64::try_from(count).unwrap_or(0))
        };
        Some(groups.into_iter().map(group).collect())
    }
    fn digest_memo(
        &mut self,
        _: &ScopeMemoKey,
        compute: &mut dyn FnMut(&mut Self) -> ComputedScopes,
    ) -> ComputedScopes {
        compute(self)
    }
    fn load_all(&mut self) -> Vec<Memory> {
        DigestStore::load_all(self)
    }
}
