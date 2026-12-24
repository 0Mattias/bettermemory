//! `lifetimes.py`: a record's slot, the days it keeps coming up unused,
//! whether they have run out given its standing answer and its last use,
//! and which of several records' have, both read from the store
//! (`lapsed_ids`).

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::datetime::DateTime;
use crate::pyvalue::PyStr;
use crate::records::{Category, Memory};
use crate::rules::{reads_as_rule, said_by_user};
use crate::standing::{answers, is_standing, ReadError, StandingStore};
use crate::unicode::cps;

/// `FACT_DAYS`.
pub const FACT_DAYS: i64 = 90;
/// `HUNCH_DAYS`.
pub const HUNCH_DAYS: i64 = 30;
/// `STATE_DAYS`.
pub const STATE_DAYS: i64 = 14;
/// `KEY_SCOPE`: the prefix of a scope that makes a record a slot's value.
pub const KEY_SCOPE: &str = "key:";

const DAY_US: i128 = 86_400_000_000;

/// `key_of(scopes)`: the first `key:` scope's name, None without one.
pub fn key_of<S: AsRef<[u32]>>(scopes: &[S]) -> Option<&[u32]> {
    let prefix = cps(KEY_SCOPE);
    scopes
        .iter()
        .filter_map(|scope| scope.as_ref().strip_prefix(&prefix[..]))
        .find(|name| !name.is_empty())
}

/// `check_one_key(scopes)`: the ValueError of `scopes` that name two slots.
pub fn check_one_key<S: AsRef<[u32]>>(scopes: &[S]) -> Result<(), PyStr> {
    let prefix = cps(KEY_SCOPE);
    let mut keys: Vec<&[u32]> = Vec::new();
    for scope in scopes {
        match scope.as_ref().strip_prefix(&prefix[..]) {
            Some(name) if !name.is_empty() && !keys.contains(&name) => keys.push(name),
            _ => {}
        }
    }
    if keys.len() < 2 {
        return Ok(());
    }
    let mut message = cps(&format!("scopes name {} keys (", keys.len()));
    message.extend(keys.join(&cps(", ")[..]));
    message.extend(cps(
        "): a memory is the value of one key: scope. Write one memory for each key.",
    ));
    Err(message)
}

/// `lifetime_days(memory)`: None for a record that never lapses by what it
/// says of itself.
pub fn lifetime_days(memory: &Memory) -> Option<i64> {
    let f = &memory.fields;
    if f.category == Some(Category::Ambient) || said_by_user(memory) {
        None
    } else if f.category == Some(Category::Hunch) {
        Some(HUNCH_DAYS)
    } else if key_of(&f.scopes).is_some() {
        Some(STATE_DAYS)
    } else {
        Some(FACT_DAYS)
    }
}

/// An instant in microseconds, a naive value read as UTC (`ensure_utc`).
fn instant(at: &DateTime) -> i128 {
    at.wall_micros() - i128::from(at.offset_us.unwrap_or(0))
}

/// `_due_since(memory, now)`: the instant the lifetime reaches back to,
/// when every date on the record is before it. A record exactly its
/// lifetime old has not lapsed.
fn due_since(memory: &Memory, now: &DateTime) -> Option<i128> {
    let cutoff = instant(now) - i128::from(lifetime_days(memory)?) * DAY_US;
    let f = &memory.fields;
    let dates = [
        Some(&f.updated),
        f.last_verified_at.as_ref(),
        memory.last_corroborated.as_ref(),
    ];
    let past = dates.into_iter().flatten().all(|at| instant(at) < cutoff);
    past.then_some(cutoff)
}

/// `_is_rule(memory, answer)`: the answer decides, and with none the words.
fn is_rule(memory: &Memory, answer: Option<f64>) -> bool {
    match answer {
        None => reads_as_rule(memory),
        Some(p) => {
            let category = memory.fields.category.map(|c| cps(c.value()));
            is_standing(category.as_deref(), Some(p))
        }
    }
}

/// `has_lapsed(memory, answer=, last_used=, now=)`.
pub fn has_lapsed(
    memory: &Memory,
    answer: Option<f64>,
    last_used: Option<&DateTime>,
    now: &DateTime,
) -> bool {
    match due_since(memory, now) {
        Some(cutoff) if !is_rule(memory, answer) => last_used.is_none_or(|at| instant(at) < cutoff),
        _ => false,
    }
}

/// `lapsed_ids(store, memories, now=)`: the ids of `memories` whose
/// lifetime has run out. The standing answers are read only for records
/// whose own dates are past it, and the log (`store.renewed_at`, the
/// closure) only for those no answer makes a rule.
pub fn lapsed_ids<S: StandingStore + ?Sized>(
    store: &mut S,
    memories: &[Memory],
    now: &DateTime,
    renewed_at: &mut dyn FnMut(&[PyStr]) -> BTreeMap<PyStr, DateTime>,
) -> Result<HashSet<PyStr>, ReadError> {
    let mut due: Vec<&Memory> = memories
        .iter()
        .filter(|m| due_since(m, now).is_some())
        .collect();
    if due.is_empty() {
        return Ok(HashSet::new());
    }
    let asked: Vec<String> = due
        .iter()
        .map(|m| crate::json::utf8_text(&m.fields.id))
        .collect();
    let answers: HashMap<PyStr, Option<f64>> = answers(store, &asked)?
        .into_iter()
        .map(|(id, answer)| (cps(&id), answer))
        .collect();
    let answer = |m: &Memory| answers.get(&m.fields.id).copied().flatten();
    due.retain(|m| !is_rule(m, answer(m)));
    if due.is_empty() {
        return Ok(HashSet::new());
    }
    let ids: Vec<PyStr> = due.iter().map(|m| m.fields.id.clone()).collect();
    let used = renewed_at(&ids);
    Ok(due
        .into_iter()
        .filter(|m| has_lapsed(m, answer(m), used.get(&m.fields.id), now))
        .map(|m| m.fields.id.clone())
        .collect())
}
