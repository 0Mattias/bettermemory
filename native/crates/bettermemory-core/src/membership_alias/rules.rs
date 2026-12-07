//! `_settled`, `_minted_on`, `_first_remotes`, `_committed`, `_loads`,
//! `_declared`, `_says`, `_moved_into` and `_values`
//! (`membership_alias.py` 397-635).
//!
//! A payload is read as `json.loads` reads it (`crate::json`): ValueError
//! makes it `{}` (`_loads`), RecursionError passes out. Values are
//! compared as Python compares them: `x in at` over a set of `str` is
//! true only for an equal `str`, and TypeError for a list or a dict
//! (unhashable); `str(x or "")` is Python's truth value and `str()`.

use std::cmp::{max, min};
use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::rc::Rc;

use super::memo::{self, Found};
use super::{AliasLog, DECLARING, MARKS};
use crate::json::{self, DumpOptions};
use crate::log::LogRow;
use crate::membership::{raise, Error, Membership, Result2};
use crate::membership_records::records::Checkout;
use crate::membership_shared::SUBJECT;
use crate::pyvalue::{py_str_limited, PyError, PyStr, PyValue};
use crate::unicode::cps;

fn py<E>(e: PyError) -> Error<E> {
    Error::Raised(crate::membership_lines::Raised {
        class: e.name(),
        message: String::new(),
    })
}

/// `_loads(payload)`: the payload as a dict, `{}` where `json.loads`
/// refuses it with ValueError or reads no dict.
fn loads<E>(payload: &str) -> Result2<PyValue, E> {
    match json::loads(&cps(payload)) {
        Ok(v @ PyValue::Dict(_)) => Ok(v),
        Ok(_) | Err(PyError::ValueError) => Ok(PyValue::Dict(Vec::new())),
        Err(e) => Err(py(e)),
    }
}

/// Python's truth value of a JSON value.
fn truthy(v: &PyValue) -> bool {
    match v {
        PyValue::None => false,
        PyValue::Bool(b) => *b,
        PyValue::Int(t) => t != "0",
        PyValue::Float(f) => *f != 0.0,
        PyValue::Str(s) | PyValue::Path(s) => !s.is_empty(),
        PyValue::Tuple(x) | PyValue::List(x) => !x.is_empty(),
        PyValue::Dict(x) => !x.is_empty(),
        PyValue::DateTime(_) => true,
    }
}

/// `str(value or "")` of `d.get(key)`.
fn text<E>(d: &PyValue, key: &str) -> Result2<PyStr, E> {
    match d.get(key) {
        Some(v) if truthy(v) => py_str_limited(v).map_err(py),
        _ => Ok(Vec::new()),
    }
}

/// `word in text`, over code points.
fn holds(text: &[u32], word: &str) -> bool {
    let w = cps(word);
    text.windows(w.len()).any(|x| x == w.as_slice())
}

/// `d.get(key) in s`, `s` a set of `str`: TypeError for a value that
/// cannot be hashed.
fn member<E>(d: &PyValue, key: &str, s: &BTreeSet<PyStr>) -> Result2<bool, E> {
    match d.get(key) {
        Some(PyValue::Str(x)) => Ok(s.contains(x)),
        Some(PyValue::List(_) | PyValue::Dict(_)) => raise("TypeError", String::new()),
        _ => Ok(false),
    }
}

/// `_values(raw)`: every `str` in `raw` at any depth (a dict's values,
/// not its keys), read with a work list rather than recursion.
pub fn values(raw: &PyValue) -> BTreeSet<PyStr> {
    let mut out = BTreeSet::new();
    let mut work = vec![raw];
    while let Some(v) = work.pop() {
        match v {
            PyValue::Str(s) => {
                out.insert(s.clone());
            }
            PyValue::Dict(items) => work.extend(items.iter().map(|(_, x)| x)),
            PyValue::List(items) => work.extend(items.iter()),
            _ => {}
        }
    }
    out
}

/// `_committed(base, since, found)`: what `_first_remotes` keeps of
/// `found` where no row past `base` is committed; None, nothing to keep,
/// where `base` is before `since`.
pub fn committed(base: Option<i64>, since: i64, found: Found) -> Option<Found> {
    let Some(base) = base else {
        return Some(found);
    };
    if base < since {
        return None;
    }
    let (mint, read, first) = found;
    if mint.is_some_and(|m| m > base) {
        return Some((None, base, None));
    }
    if first.is_some() && read > base {
        return Some((mint, base, None));
    }
    Some((mint, min(read, base), first))
}

/// The log rows of `kinds` after `since` through `step`, until it stops
/// or raises; a raise passes out before the store is read further.
fn each_row<S: AliasLog>(
    store: &S,
    kinds: &[&str],
    since: i64,
    mut step: impl FnMut(LogRow) -> Result2<ControlFlow<()>, S::Error>,
) -> Result2<(), S::Error> {
    let mut raised = None;
    let read = store.membership_log_since(kinds, since, &mut |row| match step(row) {
        Ok(flow) => flow,
        Err(e) => {
            raised = Some(e);
            ControlFlow::Break(())
        }
    });
    match raised {
        Some(e) => Err(e),
        None => read.map_err(Error::Store),
    }
}

impl<S: AliasLog> Membership<S> {
    /// `_settled(pid, tenant)`: no question open on the project, in the
    /// tenant, and no part, folder project or boundary.
    pub fn settled(&mut self, pid: &[u32], tenant: Option<&[u32]>) -> Result2<bool, S::Error> {
        let p = self.project(pid)?;
        Ok(p.provisional.is_none()
            && p.tenant.as_deref() == tenant
            && p.parent.is_none()
            && !p.folder
            && !p.boundary)
    }

    /// `_minted_on(pid, aliases, fetched)`: the first checkout row names
    /// one of `aliases` and none of `fetched`.
    pub fn minted_on(
        &mut self,
        pid: &[u32],
        aliases: &[PyStr],
        fetched: &[PyStr],
    ) -> Result2<bool, S::Error> {
        Ok(self.first_remotes(pid)?.is_some_and(|first| {
            aliases.iter().any(|a| first.contains(a)) && !fetched.iter().any(|f| first.contains(f))
        }))
    }

    /// `_first_remotes(pid)`: the remotes of the first checkout row the
    /// log holds for the project from its `project_minted` row on; None
    /// where there is none yet. How far the log was read is kept in
    /// `_FIRST`, up to the last row committed.
    pub fn first_remotes(&mut self, pid: &[u32]) -> Result2<Option<BTreeSet<PyStr>>, S::Error> {
        let store = Rc::clone(&self.store);
        let key = (store.store_id(), pid.to_vec());
        let (mut mint, mut read, mut first) = memo::first_read(store.memo_id(), &key);
        if first.is_some() {
            return Ok(first);
        }
        let since = read;
        let quoted = json::dumps(&PyValue::Str(pid.to_vec()), DumpOptions::DEFAULT).map_err(py)?;
        let quoted: String = quoted.iter().filter_map(|&c| char::from_u32(c)).collect();
        let me = PyValue::Str(pid.to_vec());
        if mint.is_none() {
            each_row(&*store, &["project_minted"], read, |row| {
                read = row.seq;
                if row.payload.contains(&quoted) && loads(&row.payload)?.get("project") == Some(&me)
                {
                    (mint, read) = (Some(row.seq), row.seq.saturating_sub(1));
                    return Ok(ControlFlow::Break(()));
                }
                Ok(ControlFlow::Continue(()))
            })?;
        }
        if mint.is_some() {
            each_row(&*store, &["checkout_put"], read, |row| {
                read = row.seq;
                if !row.payload.contains(&quoted) {
                    return Ok(ControlFlow::Continue(()));
                }
                let payload = loads(&row.payload)?;
                match payload.get("checkout") {
                    Some(put @ PyValue::Dict(_)) if put.get("project") == Some(&me) => {
                        first = Some(values(put.get("remotes_json").unwrap_or(&PyValue::None)));
                        Ok(ControlFlow::Break(()))
                    }
                    _ => Ok(ControlFlow::Continue(())),
                }
            })?;
        }
        if let Some(kept) = committed(store.committed_seq(), since, (mint, read, first.clone())) {
            memo::first_put(store.memo_id(), key, kept);
        }
        Ok(first)
    }

    /// `_declared(pid, q, clones, full)`: whether a row a declaration
    /// wrote is the user's word about P or Q. A pair found so is kept in
    /// `_DECLARED`; where none is found, how far the log was read is kept
    /// in `_SCANNED`, up to the last row committed.
    ///
    /// The reference reads its log generator once and reads the
    /// proposals and projects while it is open; here a row that carries
    /// a mark stops the read, is judged, and the read goes on from its
    /// sequence number, so the store's visitor reads nothing of the
    /// store. The rows read, and their order, are the reference's.
    pub fn declared(
        &mut self,
        pid: &[u32],
        q: &[u32],
        clones: &[Checkout],
        full: &[Checkout],
    ) -> Result2<bool, S::Error> {
        let store = Rc::clone(&self.store);
        let pair = (store.store_id(), pid.to_vec(), q.to_vec());
        if memo::kept(&memo::lock().declared, &pair) {
            return Ok(true);
        }
        let both = clones.iter().chain(full);
        let at: BTreeSet<PyStr> = both.clone().map(|c| c.id.clone()).collect();
        let own: BTreeSet<PyStr> = both.map(|c| c.project.clone()).collect();
        let key = (pid.to_vec(), q.to_vec(), at.clone());
        let since = memo::scanned_read(store.memo_id(), &key);
        let mut read = since;
        loop {
            let mut marked = None;
            each_row(&*store, &DECLARING, read, |row| {
                read = row.seq;
                if MARKS.iter().any(|m| row.payload.contains(m)) {
                    marked = Some(row);
                    return Ok(ControlFlow::Break(()));
                }
                Ok(ControlFlow::Continue(()))
            })?;
            let Some(row) = marked else { break };
            let payload = loads(&row.payload)?;
            if self.says(&row.kind, &payload, &at, &own, [pid, q])?
                || self.moved_into(&row.kind, &payload, pid, full)?
            {
                memo::keep(&mut memo::lock().declared, pair);
                return Ok(true);
            }
        }
        let base = store.committed_seq();
        let upto = max(since, base.map_or(read, |b| min(read, b)));
        memo::scanned_put(store.memo_id(), key, upto);
        Ok(false)
    }

    /// `_says(kind, payload, at, own, both)`: whether a row a declaration
    /// wrote is the user's word about P's or Q's own identity.
    pub fn says(
        &mut self,
        kind: &str,
        payload: &PyValue,
        at: &BTreeSet<PyStr>,
        own: &BTreeSet<PyStr>,
        both: [&[u32]; 2],
    ) -> Result2<bool, S::Error> {
        match kind {
            "resolution_joined" | "resolution_new" => {
                Ok(payload.get("principal").is_some() && member(payload, "checkout", at)?)
            }
            "project_file_bound" => Ok(holds(&text(payload, "evidence")?, "declaration")
                && member(payload, "checkout", at)?),
            "project_merged" | "project_unmerged" => {
                Ok(holds(&text(payload, "evidence")?, "declaration")
                    && member(payload, "project", own)?)
            }
            "proposal_answered" => {
                if !holds(&text(payload, "by")?, "declaration") {
                    return Ok(false);
                }
                let pr = match self.proposal(&text(payload, "proposal")?) {
                    Err(Error::Raised(r)) if r.class == "KeyError" => return Ok(false),
                    other => other?,
                };
                if SUBJECT.iter().any(|(k, _)| pr.kind == cps(k)) {
                    return Ok(false);
                }
                let mut named = BTreeSet::new();
                for c in &pr.candidates {
                    named.insert(self.canon(c)?);
                }
                Ok(member(payload, "checkout", at)? || both.iter().all(|b| named.contains(*b)))
            }
            _ => Ok(false),
        }
    }

    /// `_moved_into(kind, payload, pid, full)`: whether a home row is the
    /// user's move of a record written at a full-URL clone of Q into P.
    pub fn moved_into(
        &mut self,
        kind: &str,
        payload: &PyValue,
        pid: &[u32],
        full: &[Checkout],
    ) -> Result2<bool, S::Error> {
        if kind != "home_put" {
            return Ok(false);
        }
        let Some(home @ PyValue::Dict(_)) = payload.get("home") else {
            return Ok(false);
        };
        let rule = text(home, "rule")?;
        let bar = u32::from(b'|');
        let writer = match rule.iter().rposition(|&c| c == bar) {
            Some(i) => &rule[i + 1..],
            None => &rule[..],
        };
        if !(writer.starts_with(&cps("declaration:")) && writer.ends_with(&cps(":move"))) {
            return Ok(false);
        }
        let ids: BTreeSet<PyStr> = full.iter().map(|c| c.id.clone()).collect();
        if !member(home, "checkout", &ids)? {
            return Ok(false);
        }
        let project = text(home, "project")?;
        Ok(self.canon(&project)? == pid)
    }
}
