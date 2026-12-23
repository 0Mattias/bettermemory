//! What a change to a standing memory rests on, and what a write settles
//! by itself, over a live call: [`GuardDeps`] for the write and the update
//! ([`Guard`]), and the records a new body conflicts with or replaces
//! ([`settled_by_cues`]).

use std::cell::RefCell;
use std::rc::Rc;

use super::caller::{model_failure, Resolved};
use super::standing::tau_set;
use super::{failure, spelled, Call};
use crate::handler_update::UpdateReads;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Memory;
use crate::search_dedup::RawTokenCache;
use crate::standing::{self, ReadError};
use crate::standing_guard::{check, GuardDeps, GuardError};
use crate::store::caller::Surface;
use crate::store::record_reads;
use crate::supersession::{detect_supersession, SupersessionReport};
use crate::tool_handlers::Failure;
use crate::unicode::{cps, lower};

/// The caller of one call, resolved once.
pub type SharedCaller = Rc<RefCell<Resolved>>;

/// [`GuardDeps`] over a live call. A read that raises answers nothing and
/// is kept ([`Guard::settle`]), as the trait's answers carry no error.
pub struct Guard<'a> {
    pub call: Call<'a>,
    pub caller: Option<SharedCaller>,
    raised: Option<Failure>,
}

impl<'a> Guard<'a> {
    pub fn new(call: Call<'a>) -> Self {
        Guard {
            call,
            caller: None,
            raised: None,
        }
    }

    /// The first error a read or a row met.
    pub fn settle(&mut self) -> Result<(), Failure> {
        self.raised.take().map_or(Ok(()), Err)
    }

    /// `found`, or its default with the error kept.
    pub fn keep<T: Default>(&mut self, found: Result<T, Failure>) -> T {
        found.unwrap_or_else(|e| {
            self.raised.get_or_insert(e);
            T::default()
        })
    }

    /// `caller_anchoring(deps.store, deps.config)`'s caller, once.
    pub fn resolved(&mut self) -> Result<SharedCaller, Failure> {
        if let Some(found) = &self.caller {
            return Ok(Rc::clone(found));
        }
        let origin = self.call.capture_origin()?;
        let found = Rc::new(RefCell::new(self.call.resolve_caller(&origin)?));
        self.caller = Some(Rc::clone(&found));
        Ok(found)
    }
}

impl GuardDeps for Guard<'_> {
    type Caller = SharedCaller;
    type Error = Failure;

    fn guarded_ids(&mut self, ids: &[PyStr]) -> Vec<PyStr> {
        let ids: Vec<String> = ids.iter().map(|i| spelled(i)).collect();
        let found = self.call.guarded_ids(&ids);
        self.keep(found).iter().map(|i| cps(i)).collect()
    }

    fn asking(&mut self) -> bool {
        standing::asking(tau_set())
    }

    fn caller(&mut self) -> Result<(Option<PyStr>, SharedCaller), Failure> {
        let found = self.resolved()?;
        let checkout = found.borrow().resolution().checkout.clone();
        Ok((checkout, found))
    }

    fn refusal_rows(&mut self, ids: &[PyStr], caller: &SharedCaller) -> PyValue {
        let ids: Vec<String> = ids.iter().map(|i| spelled(i)).collect();
        let mut admission = caller.borrow().admission(Surface::ReviewStrata);
        let rows = self
            .call
            .standing(|reads, _| standing::refusal_rows(reads, &ids, &mut admission));
        PyValue::List(self.keep(rows))
    }

    fn same_repository(&mut self, checkout: &[u32]) -> Vec<PyStr> {
        let found = self.resolved().and_then(|caller| {
            let caller = caller.borrow();
            let mut model = caller.caller.model.model.borrow_mut();
            model.same_repository(checkout).map_err(model_failure)
        });
        self.keep(found)
    }

    /// `WORDS.seen(deps.store.path, checkout)`: the prompts the daemon's
    /// hooks showed this process. Without the daemon nothing here receives
    /// a prompt, so none was seen, and the words are taken unchecked, as
    /// in the reference's server without its daemon.
    fn words_seen(&mut self, checkout: &[u32]) -> bool {
        let store = &self.call.deps.store.path;
        (self.call.tools.heard.as_ref()).is_some_and(|h| h.words_seen(store, checkout))
    }

    /// `WORDS.holds(deps.store.path, checkout, quote)`.
    fn words_hold(&mut self, checkout: &[u32], quote: &[u32]) -> bool {
        let store = &self.call.deps.store.path;
        (self.call.tools.heard.as_ref()).is_some_and(|h| h.words_hold(store, checkout, quote))
    }

    fn record_row(&mut self, kind: &str, fields: Vec<(&'static str, PyValue)>) {
        let written = self.call.record(kind, fields);
        self.keep(written);
    }
}

impl UpdateReads for Guard<'_> {
    fn guarded_ids(&mut self, ids: &[PyStr]) -> Result<Vec<PyStr>, ReadError> {
        Ok(GuardDeps::guarded_ids(self, ids))
    }
    fn answers(&mut self, ids: &[PyStr]) -> Result<Vec<(PyStr, Option<f64>)>, ReadError> {
        let ids: Vec<String> = ids.iter().map(|i| spelled(i)).collect();
        let found = self
            .call
            .standing(|reads, _| standing::answers(reads, &ids));
        let found = self.keep(found);
        Ok(found.into_iter().map(|(i, p)| (cps(&i), p)).collect())
    }
    fn has_memory(&mut self, id: &[u32]) -> Result<bool, ReadError> {
        let id = spelled(id);
        let found = self
            .call
            .deps
            .store
            .binding
            .with_connection(|c| record_reads::has_memory(c, &id))
            .map_err(failure::read);
        Ok(self.keep(found))
    }
}

/// What the guard raised, as the call's failure.
pub fn guard_failure(e: GuardError<Failure>) -> Failure {
    match e {
        GuardError::Caller(e) => e,
        GuardError::Value(text) => Failure::Value(text),
    }
}

impl Call<'_> {
    /// `_guard.guard(deps, door, [id], said)`: the refusal, or None with
    /// the row written when the change rests on the user's words.
    pub fn guard(
        &self,
        door: &str,
        id: &[u32],
        said: Option<&PyStr>,
    ) -> Result<Option<PyValue>, Failure> {
        self.guard_all(door, &[id.to_vec()], said)
    }

    /// `_guard.guard(deps, door, ids, said)`.
    pub fn guard_all(
        &self,
        door: &str,
        ids: &[PyStr],
        said: Option<&PyStr>,
    ) -> Result<Option<PyValue>, Failure> {
        let mut deps = Guard::new(*self);
        let checked = check(&mut deps, &cps(door), ids, said.map(Vec::as_slice), None);
        deps.settle()?;
        let (refusal, held) = checked.map_err(guard_failure)?;
        if let Some(held) = held {
            held.write(&mut deps);
            deps.settle()?;
        }
        Ok(refusal)
    }
}

/// The store's active records.
pub fn active(call: Call<'_>) -> Result<Vec<Memory>, Failure> {
    call.deps
        .store
        .binding
        .with_connection(record_reads::load_all)
        .map_err(failure::read)
}

/// The cue code over `active`: what `body` replaces and what it disagrees
/// with. The reference reads the same from the store's digest.
pub fn settled_by_cues(
    body: &[u32],
    active: &[Memory],
    exclude: &[PyStr],
) -> Result<SupersessionReport, Failure> {
    detect_supersession(&RawTokenCache::default(), body, active, exclude)
        .map_err(|e| Failure::Other(cps(e.class())))
}

/// The sentence of `memory` that states `value`, whole; its first line
/// where none does.
pub fn sentence_with(memory: &Memory, value: &[u32]) -> PyStr {
    let body = &memory.fields.body;
    let wanted = lower(value);
    let sentences = crate::review::write_sentences(body);
    let holds = |s: &&PyStr| {
        let s = lower(s);
        !wanted.is_empty() && s.windows(wanted.len()).any(|w| w == wanted.as_slice())
    };
    sentences
        .iter()
        .find(holds)
        .or(sentences.first())
        .cloned()
        .unwrap_or_else(|| standing::record_text(body))
}

/// One rule a refusal quotes, with no id (ENG-408 item 4): its sentence,
/// how often it was said and when it was last repeated.
pub fn rule_line(memory: &Memory, text: PyStr) -> PyValue {
    let said = memory.corroborations.parse::<u64>().unwrap_or(0) + 1;
    let last = memory
        .last_corroborated
        .as_ref()
        .and_then(|at| at.isoformat_utc().get(..10).map(PyValue::str));
    super::dict(vec![
        ("text", PyValue::Str(text)),
        ("said", PyValue::Int(said.to_string())),
        ("last_said", last.unwrap_or(PyValue::None)),
    ])
}
