//! The alias rule of `membership_alias.py` (ENG-207), unit malias1 of the
//! module's cut: the constants, the memos the rule's helpers keep and
//! their bound (`_KEPT`, `_kept`, `_keep`, `_clear`), and the helpers
//! `_settled`, `_minted_on`, `_first_remotes`, `_committed`, `_loads`,
//! `_declared`, `_says`, `_moved_into` and `_values`, as methods of
//! [`Membership`](crate::membership::Membership) over the [`AliasLog`]
//! trait; and unit malias2, in `rejoin`: `rejoin` and its readers
//! (`_held`, `_keys`, `planned`, `_target`, `_alias_clones`) with the
//! `_PASSED` and `_HOLDS` memos.
//!
//! The store side the reference reads (`store.store_id`,
//! `store.membership_log(kinds, since_seq=)` row by row,
//! `store.committed_seq()`) is the [`AliasLog`] trait. The memos the
//! reference keys weakly by the store object are keyed here by
//! [`AliasLog::memo_id`], an identity taken when a store opens
//! ([`new_memo_id`]) and never reused, and dropped by `memo::forget` when
//! the store closes; at most [`KEPT`] stores are kept, the oldest
//! evicted.

pub(crate) mod memo;
mod rejoin;
mod rules;

use std::ops::ControlFlow;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::log::LogRow;
use crate::membership::shared_heal::MembershipLog;
use crate::pyvalue::PyStr;

pub use memo::{
    clear, declared_kept, first_kept, holds_keys, passed_keys, scanned_kept, Found, HeldKey, Seen,
    CLEAR_KEY,
};
pub use rejoin::alias_keys_of;
pub use rules::{committed, values};

/// `_KEPT`: sightings and pairs kept, oldest evicted first.
pub const KEPT: usize = 1024;
/// `_MARKS`: words a log row carries where a user's declaration wrote it.
pub const MARKS: [&str; 3] = ["declaration", "declared", "\"principal\""];
/// `_DECLARING`: the log rows `_declared` reads.
pub const DECLARING: [&str; 7] = [
    "home_put",
    "project_file_bound",
    "project_merged",
    "project_unmerged",
    "proposal_answered",
    "resolution_joined",
    "resolution_new",
];

/// The store as the alias rule reads it, beyond [`MembershipLog`].
pub trait AliasLog: MembershipLog {
    /// `store.store_id`.
    fn store_id(&self) -> PyStr;
    /// The identity of this open store for the memos the reference keys
    /// weakly by the store object: unique for the process and never
    /// reused ([`new_memo_id`], taken when the store opens). Never an
    /// address, and never the store id, which a restored store shares.
    fn memo_id(&self) -> u64;
    /// `Store.committed_seq()`: the last sequence number no rollback can
    /// take away, or None where every row a read sees now is committed.
    fn committed_seq(&self) -> Option<i64>;
    /// `Store.membership_log(kinds, since_seq=since_seq)`: the rows of
    /// `kinds` after `since_seq`, in log order, each handed to `each`
    /// once it is read, the next read only after `each` answers
    /// `Continue`. `each` reads nothing of the store.
    fn membership_log_since(
        &self,
        kinds: &[&str],
        since_seq: i64,
        each: &mut dyn FnMut(LogRow) -> ControlFlow<()>,
    ) -> Result<(), Self::Error>;
}

static MEMO_IDS: AtomicU64 = AtomicU64::new(1);

/// A new identity for an open store's memos ([`AliasLog::memo_id`]):
/// one more than the last taken in this process.
pub fn new_memo_id() -> u64 {
    MEMO_IDS.fetch_add(1, Ordering::Relaxed)
}
