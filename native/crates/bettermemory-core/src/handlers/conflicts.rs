//! `memory_admin(action="conflicts")` over a live call: `handler_conflicts`
//! on the store's own rows. Each read and each batch borrows the store for
//! its own length, so the recorder writes between them as the reference's
//! does.

use crate::conflicts::queue::{ConflictRows, QueueError, QueueStore, RawRow};
use crate::handler_conflicts::{
    self as handler, Args, ConflictStore, Deps, LoadError, MemberReads, MemberWrites, UpdateError,
};
use crate::live::{failure, flag, host, text, Call};
use crate::pyvalue::PyValue;
use crate::records::Memory;
use crate::session::System as SystemEffects;
use crate::store::membership_binding::MembershipBinding;
use crate::store::record_reads::{load_all, load_one, ReadError};
use crate::store::tx::Transaction;
use crate::store::writers::Update;
use crate::tool_handlers::forwarders::AdminArgs;
use crate::tool_handlers::Failure;
use crate::unicode::cps;

fn load(e: ReadError) -> LoadError {
    match e {
        ReadError::Raised {
            class: "MemoryNotFoundError" | "TombstonedError",
            message,
        } => LoadError::Absent(vec![PyValue::Str(message)]),
        e => LoadError::Failed(failure::read(e)),
    }
}

impl MemberReads for Transaction<'_> {
    fn load_one(&mut self, id: &[u32]) -> Result<Memory, LoadError> {
        load_one(self.connection(), id).map_err(load)
    }
}

impl MemberWrites for Transaction<'_> {
    fn update(&mut self, memory: Memory, preserve_verification: bool) -> Result<(), UpdateError> {
        let how = Update {
            preserve_verification,
            ..Update::default()
        };
        match Transaction::update(self, &memory, how) {
            Ok(_) => Ok(()),
            Err(e) if e.class() == "ConcurrentUpdateError" => {
                Err(UpdateError::Concurrent(e.text().unwrap_or_default()))
            }
            Err(e) => Err(UpdateError::Failed(failure::record_write(e))),
        }
    }
}

/// The queue's store: the call's own binding.
struct Rows<'a>(&'a MembershipBinding);

impl ConflictRows for Rows<'_> {
    fn list_conflicts(&mut self) -> Result<Vec<RawRow>, QueueError> {
        self.0.with_owner(|store, _, _| store.list_conflicts())
    }
    fn count_memories(&mut self) -> Result<i64, QueueError> {
        self.0.with_owner(|store, _, _| store.count_memories())
    }
}

impl QueueStore for Rows<'_> {
    type Batch<'t> = Transaction<'t>;
    fn batch<R>(
        &mut self,
        body: impl FnOnce(&mut Self::Batch<'_>) -> Result<R, QueueError>,
    ) -> Result<R, QueueError> {
        self.0.with_owner(|store, provider, commits| {
            let (value, _) = store.batch(provider, None, body)?;
            // The queue's rows change what a hit says of its record.
            *commits += 1;
            Ok(value)
        })
    }
}

impl MemberReads for Rows<'_> {
    fn load_one(&mut self, id: &[u32]) -> Result<Memory, LoadError> {
        self.0
            .with_connection(|conn| load_one(conn, id))
            .map_err(load)
    }
}

impl ConflictStore for Rows<'_> {
    fn load_all(&mut self) -> Result<Vec<Memory>, Failure> {
        self.0.with_connection(load_all).map_err(failure::read)
    }
}

/// `memory_conflicts(deps, scan=, resolve=id, verdict=, note=)`.
pub fn memory_conflicts(call: Call<'_>, args: &AdminArgs) -> Result<PyValue, Failure> {
    let state = call.state();
    let args = Args {
        scan: flag(&args.scan),
        resolve: text(&args.id).map(Vec::as_slice),
        verdict: text(&args.verdict).map(Vec::as_slice),
        note: text(&args.note).map(Vec::as_slice),
        ..Args::default()
    };
    call.deps.recorder.with_log(|log| {
        let deps = Deps {
            state: &state,
            fx: &mut SystemEffects,
            log,
            utcnow: &mut host::now,
            warn: &mut |line| call.log_line("bettermemory.conflicts", &cps(line)),
        };
        handler::memory_conflicts(deps, &mut Rows(&call.deps.store.binding), args)
    })
}
