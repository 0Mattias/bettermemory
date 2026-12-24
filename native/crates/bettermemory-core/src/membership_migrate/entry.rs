//! The migration's entry points (`membership_migrate.py`), unit
//! membership_migrate-4: `unhomed`, `migrate` and `ensure_migrated`.
//! `settle_at_open` is `startup`'s, beside the run at open.

use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::rc::Rc;

use super::reads::{Cell, RunReads};
use super::report::MigrationReport;
use super::rootless::Ground;
use super::run::{raise, Now, Run};
use super::RECORD_TABLES;
use crate::fsdata::Fs;
use crate::machine::MachineIdentity;
use crate::membership::shared_heal::MembershipLog;
use crate::membership::{Error, LivenessSeam, Result2};
use crate::membership_lines::Raised;
use crate::unicode::cps;

/// `_RolledBack`: what a dry run's transaction ends in.
const ROLLED_BACK: &str = "_RolledBack";

/// `migrate`'s keywords, with the liveness its model reads views by.
pub struct Asked {
    pub dry_run: bool,
    pub now: Now,
    pub write_token: bool,
    pub strict: bool,
    pub liveness: LivenessSeam,
}

/// `unhomed(store)`: whether a memory, a removed memory or an episode has
/// no home row, each table read to its first record without one.
pub fn unhomed<S: RunReads>(store: &S) -> Result<bool, Raised> {
    for (table, _) in RECORD_TABLES {
        let mut found = false;
        store.each_row(
            &format!(
                "SELECT 1 FROM {table} t WHERE NOT EXISTS \
                 (SELECT 1 FROM homes h WHERE h.record_id = t.id) LIMIT 1"
            ),
            &[] as &[Cell],
            &mut |_| {
                found = true;
                Ok(())
            },
        )?;
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `migrate(store, identity, dry_run=, now=, write_token=, strict=)`:
/// every record without a home homed in one transaction, which a dry run
/// rolls back once its report is made. What the run reads of the disk is
/// read before the transaction, but where the caller holds one already;
/// there it runs as asked for a run that is kept, and a dry run is refused.
pub fn migrate<S, F>(
    store: S,
    identity: &MachineIdentity,
    asked: Asked,
    on: &mut Ground<'_, F, S>,
) -> Result2<MigrationReport, S::Error>
where
    S: MembershipLog + RunReads,
    F: Fs + ?Sized,
{
    let dry_run = asked.dry_run;
    if dry_run && store.in_batch() {
        return Err(Error::Raised(Raised {
            class: "RuntimeError",
            message: "a dry run needs a transaction of its own".into(),
        }));
    }
    if !unhomed(&store).map_err(Error::Raised)? {
        return Ok(MigrationReport {
            dry_run,
            kept: cps("nothing to home"),
            machine: identity.id.clone(),
            ..MigrationReport::default()
        });
    }
    let mut run = Run::open(
        store,
        identity.clone(),
        asked.now,
        asked.liveness,
        asked.write_token,
        asked.strict,
    )?;
    // `with run.model.liveness_held():` around a run that owns the model.
    let opened = run.model.open_span();
    let out = catch_unwind(AssertUnwindSafe(|| held(&mut run, on, dry_run)));
    if opened {
        run.model.close_span();
    }
    out.unwrap_or_else(|unwound| resume_unwind(unwound))
}

fn held<S, F>(
    run: &mut Run<S>,
    on: &mut Ground<'_, F, S>,
    dry_run: bool,
) -> Result2<MigrationReport, S::Error>
where
    S: MembershipLog + RunReads,
    F: Fs + ?Sized,
{
    let store = Rc::clone(&run.model.store);
    if store.in_batch() {
        return run.run(on, false);
    }
    run.prefetch(on.gone.board, on.gone.machine, on.ladder);
    if !dry_run {
        return store.batch(&mut || run.run(on, false));
    }
    let mut made = None;
    let rolled = store.batch(&mut || {
        made = Some(run.run(on, true)?);
        raise::<(), _>(ROLLED_BACK)
    });
    match (rolled, made) {
        (Err(Error::Raised(e)), Some(report)) if e.class == ROLLED_BACK => Ok(report),
        (Err(e), _) => Err(e),
        (Ok(()), _) => unreachable!("a dry run's transaction ends in its raise"),
    }
}

/// `ensure_migrated(store, identity, config=config)`: the run at an open,
/// None where every record had a home or the run homed none.
pub fn ensure_migrated<S, F>(
    store: S,
    identity: &MachineIdentity,
    asked: Asked,
    on: &mut Ground<'_, F, S>,
) -> Result2<Option<MigrationReport>, S::Error>
where
    S: MembershipLog + RunReads,
    F: Fs + ?Sized,
{
    let report = migrate(store, identity, asked, on)?;
    Ok(Some(report).filter(|r| r.homed() != 0))
}
