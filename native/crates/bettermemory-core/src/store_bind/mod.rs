//! The store's reads bound to the traits the response and the show call
//! through: [`StoreReads`] implements `response_objections::ObjectionStore`
//! (`Store.links_for_many`, `load_one`, `records_linking_to`, `scopes_for`,
//! `negative_uses`, `events_of_kinds`) and `handlers::show::ShowStore`
//! (`load_one`, `links_with_status`, `can_verify`) over one store's
//! connection and the reads already ported, each answering and raising as
//! the reference's `Store` does. [`errors`] maps each crate read error to
//! the class the reference raises. The rule is the README's "The store's
//! reads bound to the objections and the show".

pub mod errors;
mod objection;
mod standing;

use rusqlite::Connection;

use crate::datetime::DateTime;
use crate::store::provenance::Provenance;
use crate::use_reads::UseReads;

pub use errors::BindError;
pub use standing::{Marks, NativeMark, StandingReads, StoreMarks};

/// One store's reads: its connection (a writable store's, or a reopened
/// reader's), whether the open holds the store's key, the per-store memo
/// of the `use` rows, the trust reader (None answers no trust row, as the
/// reference's `trust_rows` answers None without a key), and the local
/// offset of a naive `since`.
pub struct StoreReads<'a, 'p> {
    conn: &'a Connection,
    can_verify: bool,
    uses: &'a mut UseReads,
    trust: Option<&'a Provenance<'p>>,
    local_offset: &'a dyn Fn(&DateTime) -> Option<i32>,
    declined: Option<String>,
}

impl<'a, 'p> StoreReads<'a, 'p> {
    pub fn new(
        conn: &'a Connection,
        can_verify: bool,
        uses: &'a mut UseReads,
        trust: Option<&'a Provenance<'p>>,
        local_offset: &'a dyn Fn(&DateTime) -> Option<i32>,
    ) -> StoreReads<'a, 'p> {
        StoreReads {
            conn,
            can_verify,
            uses,
            trust,
            local_offset,
            declined: None,
        }
    }

    /// The first read an `ObjectionStore` method did not port, taken. Such
    /// a read answers `Other("native:not_ported")`, which a caller of the
    /// trait cannot tell from a reference class; the caller asks here
    /// after the pass and refuses the call when it holds one.
    pub fn take_declined(&mut self) -> Option<String> {
        self.declined.take()
    }
}
