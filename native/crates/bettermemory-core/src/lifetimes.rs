//! `lifetimes.py`'s decision over one record: its slot, the days it keeps
//! coming up unused, and whether they have run out given its standing
//! answer and its last use. `lapsed_ids`, which reads both from the store,
//! is not ported.

use crate::datetime::DateTime;
use crate::records::{Category, Memory};
use crate::rules::{reads_as_rule, said_by_user};
use crate::standing::is_standing;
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

/// `has_lapsed(memory, answer=, last_used=, now=)`. A record exactly its
/// lifetime old has not lapsed.
pub fn has_lapsed(
    memory: &Memory,
    answer: Option<f64>,
    last_used: Option<&DateTime>,
    now: &DateTime,
) -> bool {
    let Some(days) = lifetime_days(memory) else {
        return false;
    };
    let cutoff = instant(now) - i128::from(days) * DAY_US;
    let f = &memory.fields;
    let dates = [
        Some(&f.updated),
        f.last_verified_at.as_ref(),
        memory.last_corroborated.as_ref(),
        last_used,
    ];
    if dates.into_iter().flatten().any(|at| instant(at) >= cutoff) {
        return false;
    }
    match answer {
        None => !reads_as_rule(memory),
        Some(p) => {
            let category = f.category.map(|c| cps(c.value()));
            !is_standing(category.as_deref(), Some(p))
        }
    }
}
