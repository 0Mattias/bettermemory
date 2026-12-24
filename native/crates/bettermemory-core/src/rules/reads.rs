//! The half of `rules.py` that reads the store: `_worded_as_rules` with
//! the memo of what each body says (`_READ`), `unanswered_rules`,
//! `rule_ids` and `RuleView`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::Connection;

use super::{is_rule, words, Words, USER_SOURCES};
use crate::admission_handle::AdmissionHandle;
use crate::caches;
use crate::in_force::RecordView;
use crate::pyvalue::PyStr;
use crate::records::Category;
use crate::standing::{self, body_sha256, Admission, ReadError, StandingStore};
use crate::store::caller::{ModelError, Relation, PROJECT_SCOPE};
use crate::store::record_reads::{self, TextRow};
use crate::unicode::cps;

/// `_READ_BOUND`: the bodies `_READ` keeps the reading of.
pub const READ_BOUND: usize = 65_536;

/// The store's reads this half makes past `standing`'s.
pub trait RuleStore: StandingStore {
    /// `Store.digest_unanswered_shas()`.
    fn digest_unanswered_shas(&mut self) -> Option<Vec<(String, String)>>;
    /// `Store.memory_ids()`.
    fn memory_ids(&mut self) -> Vec<String>;
    /// `Store.texts_of(ids)`.
    fn texts_of(&mut self, ids: &[String]) -> Vec<TextRow>;
}

/// `_READ`: what each body read says, by its sha256, oldest first out.
#[derive(Default)]
struct ReadMemo {
    says: HashMap<String, Words>,
    order: VecDeque<String>,
}

impl ReadMemo {
    fn put(&mut self, sha: String, says: Words) {
        if self.says.insert(sha.clone(), says).is_none() {
            self.order.push_back(sha);
        }
        while self.says.len() > READ_BOUND {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.says.remove(&oldest);
        }
    }
}

static READ: Mutex<Option<ReadMemo>> = Mutex::new(None);

fn read() -> MutexGuard<'static, Option<ReadMemo>> {
    caches::register("rules._clear_read", clear_read);
    READ.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `_clear_read()`.
pub fn clear_read() {
    *READ.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// `_worded_as_rules(store)`: the records that read as rules, of those the
/// digest says hold no answer for their body (every active record where it
/// does not say).
fn worded_as_rules<S: RuleStore + ?Sized>(store: &mut S) -> Result<Vec<String>, ReadError> {
    let shas = match store.digest_unanswered_shas() {
        Some(shas) => shas,
        None => {
            let ids = store.memory_ids();
            ids.into_iter().map(|id| (id, String::new())).collect()
        }
    };
    let mut says: HashMap<String, Words> = HashMap::new();
    let mut unread = Vec::new();
    {
        let held = read();
        for (id, sha) in &shas {
            match held.as_ref().and_then(|memo| memo.says.get(sha)) {
                Some(&w) => {
                    says.insert(id.clone(), w);
                }
                None => unread.push(id.clone()),
            }
        }
    }
    for row in store.texts_of(&unread) {
        let body = cps(&row.body);
        let w = words(&body);
        read()
            .get_or_insert_with(ReadMemo::default)
            .put(body_sha256(&body)?, w);
        says.insert(row.id, w);
    }
    let directing: Vec<String> = shas
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| says.get(id).is_some_and(|w| *w != Words::Neither))
        .collect();
    Ok(store
        .texts_of(&directing)
        .into_iter()
        .filter(|row| {
            let hunch = row.category.as_deref() == Some(Category::Hunch.value());
            let user = USER_SOURCES
                .iter()
                .any(|source| row.source.as_deref() == Some(source.value()));
            is_rule(says[&row.id], hunch, user)
        })
        .map(|row| row.id)
        .collect())
}

/// `unanswered_rules(store, admission)`: the admitted records with no
/// standing answer for their current body that read as rules, newest
/// `updated` first.
pub fn unanswered_rules<S: RuleStore + ?Sized, A: Admission + ?Sized>(
    store: &mut S,
    admission: &mut A,
) -> Result<Vec<String>, ReadError> {
    let worded = worded_as_rules(store)?;
    if worded.is_empty() {
        return Ok(worded);
    }
    Ok(standing::backlog_among(store, admission, &worded)?.ids)
}

/// `rule_ids(store, admission)`: the standing records in force, and the
/// unanswered ones that read as rules.
pub fn rule_ids<S: RuleStore, A: Admission>(
    store: &mut S,
    admission: &mut A,
) -> Result<(Vec<String>, Vec<String>), ReadError> {
    let known = standing::standing_ids(store, admission, None, false)?;
    let mut worded = unanswered_rules(store, admission)?;
    let held: HashSet<&String> = known.iter().collect();
    worded.retain(|id| !held.contains(id));
    Ok((known, worded))
}

/// `RuleView`: the records whose rules apply where the caller stands. It
/// reads the scopes that name a project over its own connection, and keeps
/// the first error of that read ([`RuleView::failed`]).
pub struct RuleView<'a> {
    /// The caller's admission on SEARCH_AUTO_SCOPE.
    pub admission: AdmissionHandle,
    conn: &'a Connection,
    naming: Option<HashSet<String>>,
    failed: Option<record_reads::ReadError>,
}

impl<'a> RuleView<'a> {
    pub fn new(admission: &AdmissionHandle, conn: &'a Connection) -> RuleView<'a> {
        RuleView {
            admission: admission.on(crate::store::caller::Surface::SearchAutoScope),
            conn,
            naming: None,
            failed: None,
        }
    }

    /// What the read of the scopes that name projects raised.
    pub fn failed(&self) -> Option<&record_reads::ReadError> {
        self.failed.as_ref()
    }

    /// `admission.relation(admission.home(id))`.
    pub fn relation(&self, id: &str) -> Relation {
        // The caller has asked the admission for `id`, so its home is read.
        let home = self.admission.home(id).ok().flatten();
        self.admission.relation(home.as_deref().map(|h| &h.home))
    }

    /// `_elsewhere(id)`: whether a record written outside any project names
    /// projects, none of them the caller's.
    fn elsewhere(&mut self, id: &str) -> bool {
        if !self.admission.in_project() {
            return false;
        }
        if self.naming.is_none() {
            let ids = record_reads::ids_scoped(self.conn, PROJECT_SCOPE).unwrap_or_else(|e| {
                self.failed.get_or_insert(e);
                Vec::new()
            });
            self.naming = Some(ids.into_iter().collect());
        }
        self.naming.as_ref().is_some_and(|ids| ids.contains(id))
    }
}

impl RecordView for RuleView<'_> {
    fn prime(&mut self, ids: &[String]) {
        RecordView::prime(&mut self.admission, ids);
    }

    fn admits_id(&mut self, id: &str) -> bool {
        if !RecordView::admits_id(&mut self.admission, id) {
            return false;
        }
        match self.relation(id) {
            Relation::Global => !self.elsewhere(id),
            relation => relation != Relation::SubProject,
        }
    }
}

impl Admission for RuleView<'_> {
    fn admits_row(
        &mut self,
        scopes: &[PyStr],
        recorded: Option<&[u32]>,
    ) -> Result<bool, ModelError> {
        let Some(recorded) = recorded else {
            return Ok(false);
        };
        if !AdmissionHandle::admits_row(&self.admission, scopes, Some(recorded))? {
            return Ok(false);
        }
        let relation = self.admission.row_relation(scopes, recorded)?;
        if relation == Relation::Global && self.admission.in_project() {
            let prefix = cps(PROJECT_SCOPE);
            return Ok(!scopes.iter().any(|scope| scope.starts_with(&prefix)));
        }
        Ok(relation != Relation::SubProject)
    }
}
