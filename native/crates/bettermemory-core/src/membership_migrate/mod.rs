//! `membership_migrate` (the migration of a store to the membership
//! model), units 1 and 1b: the module's constants (89-123), the report
//! types and their text (132-311), the pure text helpers (464-517) and
//! the run's leaves (518-619: `_Record`, `_Decision`, `_Live`, `_Probe`
//! and the five counting functions `_Run` reads); unit 2a (`run`,
//! `reads`): `_Run`'s state, its store reads, its homes and its report
//! (622-802, 978-1004, 1817-1868); unit 2b (`probe`): the probes, the
//! prefetch, the resolutions and the live root (804-976, 1088-1119),
//! over the machine and the ladder taken as traits; unit 3a (`roots`):
//! the gone roots, the mints, the legacy checkouts and the prior views
//! (1121-1368); `apart`: the records of a repository whose path another
//! one has now; unit 3b (`rootless`, `questions`): the records with no
//! root and the `legacy` questions; unit 2c (`steps`): `run`; unit 4
//! (`entry`): `unhomed`, `migrate` and `ensure_migrated`. The machine and
//! the ladder of a live process are `live::migrate`'s.

pub mod apart;
pub mod entry;
pub mod helpers;
pub mod leaves;
pub mod probe;
pub mod questions;
pub mod reads;
pub mod report;
pub mod rootless;
pub mod roots;
pub mod run;
pub mod steps;

pub use entry::{ensure_migrated, migrate, unhomed, Asked};
pub use helpers::{
    basename, basename_on, id_order, json_list, origin, repository_name, shas, text, HOST_NT,
};
pub use leaves::{
    by_repository, commit_sets, held_anywhere, held_counts, made_at, move_targets, remote_keys,
    same_name, told_apart, Decision, Here, Holders, Live, Probe, Record,
};
pub use probe::{
    read_probe, Found, History, MigrationHistory, MigrationLadder, MigrationMachine, Plan,
    ProbeBoard, ProbeRead, ProbeReads,
};
pub use reads::{Cell, RunReads};
pub use report::{LegacyQuestion, MigrationReport, MigrationTotals, RootDecision, RootlessHome};
pub use rootless::Ground;
pub use roots::Gone;
pub use run::{Counter, Now, Run};

use crate::location_answer::PROBE_BUDGET as LOCATION_PROBE_BUDGET;
use crate::location_resolve::FETCH_BUDGET;

/// What a probe found at a recorded root: the root is there.
pub const LIVE: &str = "live";
/// The recorded root is gone.
pub const GONE: &str = "gone";
/// Another checkout stands at the recorded root.
pub const REPLACED: &str = "replaced";
/// The probe did not answer.
pub const UNREACHABLE: &str = "unreachable";
/// Every home rule the migration writes starts with this.
pub const RULE_PREFIX: &str = "migration:";
/// The reason of the migration's `legacy` questions.
pub const LEGACY_REASON: &str = crate::membership::queries::LEGACY_NO_LIVE_CHECKOUT;
/// The membership row the run ends with.
pub const MIGRATED: &str = "membership_migrated";
/// `_RECORD_TABLES`: each record table and the kind of its records.
pub const RECORD_TABLES: [(&str, &str); 3] = [
    ("memories", "memory"),
    ("tombstones", "memory"),
    ("episodes", "episode"),
];
/// `_RECORD_KINDS`: the log kinds that carry a record.
pub const RECORD_KINDS: [&str; 6] = [
    "memory_put",
    "memory_delete",
    "tombstone_put",
    "tombstone_delete",
    "episode_put",
    "episode_delete",
];
/// `_PROBE_BUDGET`: a liveness read's bound plus a fetch's, in seconds.
pub const PROBE_BUDGET: f64 = LOCATION_PROBE_BUDGET + FETCH_BUDGET;
/// `_PROBE_WORKERS`: probes run at once.
pub const PROBE_WORKERS: usize = 8;
