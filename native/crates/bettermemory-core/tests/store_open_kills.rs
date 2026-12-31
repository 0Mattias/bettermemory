//! A native writing open killed anywhere leaves a store both builds open
//! and verify ok, holding every record it held, and a further writing
//! open succeeds.
//!
//! Three starting states that make the open write: `intact` (the key
//! ring to bind, `engine_version` to record, the digest behind by every
//! record kind but a restore), `fts` with no digest (a build from 18
//! records), and `intact` in rollback-journal mode, bound (the switch to
//! WAL, then the digest). The test binary runs itself as the opening child
//! (`open_kill_child`, ignored when run alone), which ends at each
//! [`Boundary`] the state passes, by `abort` and by `exit` (no destructors
//! either way); on top, children slowed a millisecond per boundary are
//! killed from outside at fixed pseudo-random delays. After each kill: a
//! copy is kept for the reference, the native check verifies the store ok
//! and counts its records, and a native writing open of it succeeds and
//! verifies ok. The copies are then opened for writing, verified and
//! counted by the reference in one child process, when
//! `BM_REFERENCE_PYTHON` imports `bettermemory` (else set aside, said in a
//! PARITY line). What each boundary left is printed.

#![cfg(unix)]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use bettermemory_core::log::KeyRing;
use bettermemory_core::store::keys::load_key_ring;
use bettermemory_core::store::open::{open_for_writing, open_for_writing_with, Boundary};
use bettermemory_core::store::{StoreError, StoreFile};
use common::created::{reference_python, run_reference};
use common::opened;
use common::parity::record;
use common::stores::scratch;
use serde_json::{json, Value};

const ROOT_ENV: &str = "BM_TEST_OPEN_ROOT";
const AT_ENV: &str = "BM_TEST_OPEN_KILL_AT";
const HOW_ENV: &str = "BM_TEST_OPEN_KILL_HOW";

/// The states: a name, a base, a recipe.
fn states() -> Vec<(&'static str, &'static str, Vec<Value>)> {
    let bind = json!({"bind": "memory.sqlite"});
    vec![
        ("intact", "intact", vec![]),
        (
            "fts_no_digest",
            "fts",
            vec![
                json!({"sql": "DROP TABLE digest_records; DROP TABLE digest_tokens; \
                               DROP TABLE digest_state;"}),
                bind.clone(),
            ],
        ),
        (
            "rollback_journal",
            "intact",
            vec![json!({"sql": "PRAGMA journal_mode = DELETE;"}), bind],
        ),
    ]
}

fn index(b: Boundary) -> usize {
    assert_eq!(
        Boundary::ALL.len(),
        19,
        "a boundary added: name what a kill there leaves"
    );
    Boundary::ALL
        .iter()
        .position(|x| *x == b)
        .expect("boundary")
}

/// The opening child: a writing open of `$ROOT/c`, ended at boundary `$AT`
/// by `$HOW` (abort, exit), or slowed (`slow`) for a kill from outside.
/// Writes each boundary passed to `$ROOT/progress`.
#[test]
#[ignore = "run by the kill test as its child"]
fn open_kill_child() {
    let Some(root) = std::env::var_os(ROOT_ENV).map(PathBuf::from) else {
        return;
    };
    let at: Option<usize> = std::env::var(AT_ENV).ok().and_then(|v| v.parse().ok());
    let how = std::env::var(HOW_ENV).unwrap_or_default();
    let progress = root.join("progress");
    let mut hook = |b: Boundary| {
        let i = index(b);
        let _ = fs::write(&progress, i.to_string());
        if how == "slow" {
            std::thread::sleep(Duration::from_millis(1));
        }
        if at == Some(i) {
            if how == "abort" {
                std::process::abort();
            }
            std::process::exit(9);
        }
    };
    let (header, _) = opened::cases();
    let c = root.join("c");
    let store = open_for_writing_with(
        &c.join("memory.sqlite"),
        &c.join("keys"),
        &opened::provider(&header),
        &mut hook,
    )
    .expect("opened");
    store.close().expect("closed");
    hook(Boundary::Closed);
}

fn loader(
    keys: PathBuf,
    id: String,
) -> impl FnMut(&StoreFile) -> Result<(KeyRing, String), StoreError> {
    move |s: &StoreFile| {
        let fp = s
            .meta()?
            .into_iter()
            .find(|(k, _)| k == "key_fingerprint")
            .map(|(_, v)| v)
            .unwrap_or_default();
        let ring = load_key_ring(&keys, &id).map_err(|e| StoreError::Refused(format!("{e:?}")))?;
        Ok((ring, fp))
    }
}

/// The native check: verifies ok; the number of active records.
fn native_ok(c: &Path, id: &str) -> usize {
    let file = StoreFile::open(&c.join("memory.sqlite")).expect("the store opens natively");
    let report = file
        .log_verify_loading(&mut loader(c.join("keys"), id.to_owned()))
        .expect("native verify");
    assert_eq!(report.status, "ok", "{report:?}");
    let mut n = 0;
    file.each_memory(&mut |_| n += 1).expect("memories");
    n
}

fn set_up(root: &Path, base: &str, recipe: &[Value], id: &str) {
    let c = root.join("c");
    opened::made(base, &c);
    opened::setup(recipe, &c, id);
}

/// What a kill left: the store directory's names, the keys directory's,
/// the journal mode, and the digest's state keys.
fn left(c: &Path, id: &str) -> String {
    let names = |d: &Path| {
        let mut v: Vec<String> = fs::read_dir(d)
            .map(|r| {
                r.flatten()
                    .map(|e| e.file_name().to_string_lossy().replace(id, "<id>"))
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v.join(" ")
    };
    let dir = names(c).replace("keys", "").trim().to_owned();
    let ring = names(&c.join("keys"));
    // Read-write, creating nothing: a kill inside a transaction on a
    // rollback-journal store leaves a hot journal, which the next
    // connection that may write rolls back, and a read-only one cannot
    // (SQLITE_READONLY_ROLLBACK; the macOS runner's kill landed there once,
    // CI run on 908635ec).
    let conn = rusqlite::Connection::open_with_flags(
        c.join("memory.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .expect("open");
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .expect("mode");
    let digest: String = conn
        .query_row(
            "SELECT group_concat(key, ',') FROM (SELECT key FROM digest_state ORDER BY key)",
            [],
            |r| r.get::<_, Option<String>>(0),
        )
        .map(|v| v.unwrap_or_default())
        .unwrap_or_else(|_| "no digest".to_owned());
    format!("dir [{dir}]; keys [{ring}]; {mode}; digest_state [{digest}]")
}

/// A copy of the case for the reference, its binding pointed at the copy.
fn keep_copy(c: &Path, to: &Path, id: &str) {
    fs::create_dir_all(to.join("keys")).expect("copy dir");
    for entry in fs::read_dir(c).expect("case").flatten() {
        if entry.file_type().expect("type").is_file() {
            fs::copy(entry.path(), to.join(entry.file_name())).expect("copy");
        }
    }
    for entry in fs::read_dir(c.join("keys")).expect("keys").flatten() {
        fs::copy(entry.path(), to.join("keys").join(entry.file_name())).expect("copy key");
    }
    let binding = to.join("keys").join(format!("{id}.path"));
    if let Ok(text) = fs::read_to_string(&binding) {
        let from = fs::canonicalize(c).expect("c").display().to_string();
        let into = fs::canonicalize(to).expect("to").display().to_string();
        fs::write(&binding, text.replace(&from, &into)).expect("rebind");
    }
}

type Job = (usize, Option<usize>, &'static str, Option<u64>);

struct Outcome {
    state: usize,
    at: Option<usize>,
    reached: Option<usize>,
    left: String,
    copy: PathBuf,
    want: usize,
}

fn one_kill(root: &Path, job: Job, id: &str) -> Outcome {
    let (state, at, how, delay) = job;
    let (_, base, recipe) = &states()[state];
    set_up(root, base, recipe, id);
    let c = root.join("c");
    let want = native_ok(&c, id);
    let mut cmd = Command::new(std::env::current_exe().expect("exe"));
    cmd.args([
        "--exact",
        "open_kill_child",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ])
    .env(ROOT_ENV, root)
    .env(HOW_ENV, how)
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
    if let Some(at) = at {
        cmd.env(AT_ENV, at.to_string());
    }
    let mut child = cmd.spawn().expect("child");
    if let Some(us) = delay {
        std::thread::sleep(Duration::from_micros(us));
        let _ = child.kill();
    }
    let _ = child.wait();
    let reached = fs::read_to_string(root.join("progress"))
        .ok()
        .and_then(|t| t.parse().ok());
    let left = left(&c, id);
    let copy = root.join("copy");
    keep_copy(&c, &copy, id);
    assert_eq!(native_ok(&c, id), want, "records after the kill");
    let (header, _) = opened::cases();
    let again = open_for_writing(
        &c.join("memory.sqlite"),
        &c.join("keys"),
        &opened::provider(&header),
    )
    .unwrap_or_else(|e| panic!("a further writing open after {left}: {} {e}", e.class()));
    again.close().expect("close");
    assert_eq!(native_ok(&c, id), want, "records after a further open");
    Outcome {
        state,
        at,
        reached,
        left,
        copy,
        want,
    }
}

/// The boundaries an unkilled open of each state passes.
fn reached_by(state: usize, base: &Path, id: &str) -> Vec<usize> {
    let root = base.join(format!("dry{state}"));
    fs::create_dir(&root).expect("dry");
    let (_, b, recipe) = &states()[state];
    set_up(&root, b, recipe, id);
    let c = root.join("c");
    let (header, _) = opened::cases();
    let mut seen = Vec::new();
    open_for_writing_with(
        &c.join("memory.sqlite"),
        &c.join("keys"),
        &opened::provider(&header),
        &mut |b| {
            let i = index(b);
            if !seen.contains(&i) {
                seen.push(i);
            }
        },
    )
    .expect("dry open")
    .close()
    .expect("close");
    seen.push(index(Boundary::Closed));
    seen
}

const REFERENCE: &str = r#"
import json, sys
from bettermemory.store import Store
out = []
args = sys.argv[1:]
for i in range(0, len(args), 2):
    s = Store.open(args[i], keys_dir=args[i + 1], allow_rekey=True)
    try:
        out.append([s.log_verify()["status"], sum(1 for _ in s.iter_memories())])
    finally:
        s.close()
print(json.dumps(out))
"#;

#[test]
fn a_killed_writing_open_leaves_a_whole_store() {
    let dir = scratch("open-kills");
    let id = common::stores::store_id();
    let mut jobs: Vec<Job> = Vec::new();
    for state in 0..states().len() {
        for at in reached_by(state, &dir.0, &id) {
            for how in ["abort", "exit"] {
                jobs.push((state, Some(at), how, None));
            }
        }
    }
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    for k in 0..60 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        jobs.push((k % states().len(), None, "slow", Some(seed % 40_000)));
    }
    let jobs: Vec<(usize, Job)> = jobs.into_iter().enumerate().collect();
    let outcomes: Vec<Outcome> = std::thread::scope(|scope| {
        let workers: Vec<_> = jobs
            .chunks(jobs.len().div_ceil(4))
            .map(|chunk| {
                let base = &dir.0;
                let id = &id;
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|&(k, job)| {
                            let root = base.join(format!("k{k}"));
                            fs::create_dir(&root).expect("root");
                            one_kill(&root, job, id)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().expect("worker"))
            .collect()
    });
    let mut table: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    for o in &outcomes {
        let name = states()[o.state].0;
        let label = match (o.at, o.reached) {
            (Some(i), reached) => {
                assert_eq!(reached, Some(i), "the child stopped elsewhere than {i}");
                format!("{name} {i:02} after {:?}", Boundary::ALL[i])
            }
            (None, Some(r)) => format!("{name} {r:02} killed after {:?}", Boundary::ALL[r]),
            (None, None) => format!("{name} killed before any boundary"),
        };
        *table
            .entry(label)
            .or_default()
            .entry(o.left.clone())
            .or_default() += 1;
    }
    for (label, lefts) in &table {
        for (left, count) in lefts {
            eprintln!("{label} x{count}: {left}");
        }
    }
    eprintln!("{} kills", outcomes.len());
    assert!(outcomes.len() >= 100);
    match reference_python() {
        Err(why) => {
            eprintln!("NOT RUN the reference's half: {why}");
            record(
                "a_killed_writing_open_leaves_a_whole_store",
                "reference Python",
                "i",
                0,
                &["the reference's writing open and verify".to_owned()],
                &[why],
            );
        }
        Ok(python) => {
            let args: Vec<PathBuf> = outcomes
                .iter()
                .flat_map(|o| [o.copy.join("memory.sqlite"), o.copy.join("keys")])
                .collect();
            let refs: Vec<&Path> = args.iter().map(PathBuf::as_path).collect();
            let out = run_reference(&python, &dir.0.join("home"), REFERENCE, &refs);
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let said: Vec<(String, usize)> =
                serde_json::from_slice(out.stdout.trim_ascii()).expect("JSON");
            assert_eq!(said.len(), outcomes.len());
            for (o, (status, n)) in outcomes.iter().zip(&said) {
                assert_eq!(status, "ok", "{}", o.left);
                assert_eq!(*n, o.want, "{}", o.left);
            }
            eprintln!("the reference opened and verified {} stores ok", said.len());
            record(
                "a_killed_writing_open_leaves_a_whole_store",
                "reference Python",
                "i",
                said.len(),
                &[],
                &[],
            );
        }
    }
}

/// A refusal of meta sets `_connect`'s owner-only modes only where the
/// reference's do: on a WAL store, whose `PRAGMA journal_mode = WAL` is a
/// no-op the reference passes before its chmod. A rollback-journal store
/// that another connection is reading keeps its modes and its journal: the
/// reference's switch to WAL needs the exclusive lock and fails the open
/// ("database is locked") before the chmod.
#[test]
fn a_refusal_sets_the_modes_only_past_the_wal_switch() {
    use std::os::unix::fs::PermissionsExt;
    let id = common::stores::store_id();
    for (name, journal, want) in [("wal", "WAL", 0o600), ("delete", "DELETE", 0o644)] {
        let dir = scratch(&format!("open-refused-modes-{name}"));
        let c = dir.0.join("c");
        opened::made("intact", &c);
        opened::setup(
            &[
                json!({"bind": "memory.sqlite"}),
                json!({"sql": format!(
                    "PRAGMA journal_mode = {journal}; \
                     UPDATE meta SET value = 'NOT-AN-ID' WHERE key = 'store_id';"
                )}),
            ],
            &c,
            &id,
        );
        let file = c.join("memory.sqlite");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).expect("chmod");
        let reader = rusqlite::Connection::open(&file).expect("reader");
        reader
            .execute_batch("BEGIN; SELECT count(*) FROM meta;")
            .expect("a read lock");
        let got = open_for_writing(&file, &c.join("keys"), &opened::engine_provider());
        assert_eq!(
            got.as_ref().map(|_| ()).map_err(|e| e.class().to_owned()),
            Err("ValueError".to_owned()),
            "{name}"
        );
        drop(got);
        reader.execute_batch("ROLLBACK").expect("rollback");
        let mode = fs::metadata(&file).expect("stat").permissions().mode() & 0o777;
        assert_eq!(mode, want, "{name}: mode {mode:o}");
        let mode_now: String = reader
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .expect("journal");
        assert_eq!(mode_now.to_uppercase(), journal, "{name}");
    }
}

// ---------------------------------------------------------------------------
// The schema steps at the writing open: what a plausible wrong runner gets
// wrong, each held by a test of its own.
// ---------------------------------------------------------------------------

mod steps {
    use std::fs;
    use std::path::{Path, PathBuf};

    use bettermemory_core::log::Key;
    use bettermemory_core::store::create::{system_now, Clocks, Fixed, Provider, System};
    use bettermemory_core::store::open::{
        open_for_writing, open_for_writing_mut, open_for_writing_mut_with, Boundary, OpenError,
        Reopened, WritableStore,
    };
    use bettermemory_core::store::restore_lock;
    use bettermemory_core::store::steps::{whole, STEPS};
    use bettermemory_core::store::StoreFile;
    use serde_json::{json, Value};

    use super::common::opened::{self, Draws};
    use super::common::record_calls::Minting;
    use super::common::stores::{scratch, store_id, Scratch};
    use super::common::written;

    const STAMP: &str = "2001-02-03T07:08:09.101010Z";

    /// The revision a store stands at once every step is recorded.
    const NEWEST: &str = "9";

    fn rev(v: &str) -> Value {
        json!({"sql": format!(
            "INSERT INTO meta(key, value) VALUES ('schema_revision', '{v}') \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value;"
        )})
    }

    fn meta_sql(key: &str, v: &str) -> Value {
        json!({"sql": format!("UPDATE meta SET value = '{v}' WHERE key = '{key}';")})
    }

    fn made(name: &str, recipe: &[Value]) -> (Scratch, PathBuf) {
        let dir = scratch(&format!("steps-{name}"));
        let c = dir.0.join("c");
        opened::made("intact", &c);
        let mut all = recipe.to_vec();
        all.push(json!({"bind": "memory.sqlite"}));
        opened::setup(&all, &c, &store_id());
        (dir, c)
    }

    fn draws() -> Draws {
        Draws {
            wall: std::iter::repeat_n(written::instant(STAMP), 7).collect(),
            minted: std::iter::repeat_n("5e".repeat(16), 7).collect(),
            log: Default::default(),
        }
    }

    fn open(c: &Path) -> Result<WritableStore, OpenError> {
        open_for_writing_mut(&c.join("memory.sqlite"), &c.join("keys"), &mut draws())
    }

    fn meta(c: &Path, key: &str) -> Option<String> {
        let conn = rusqlite::Connection::open(c.join("memory.sqlite")).expect("open");
        conn.query_row("SELECT value FROM meta WHERE key = ?", [key], |r| r.get(0))
            .ok()
    }

    fn has_index(c: &Path, name: &str) -> bool {
        let conn = rusqlite::Connection::open(c.join("memory.sqlite")).expect("open");
        conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = ?",
            [name],
            |r| r.get::<_, i64>(0),
        )
        .expect("master")
            == 1
    }

    /// `json.dumps(entries, sort_keys=True)`: sorted keys, `", "` and
    /// `": "`, ASCII, `null` for the backup. A compact dump fails.
    #[test]
    fn schema_steps_is_dumped_as_json_dumps_sorts_and_spaces_it() {
        let (_d, c) = made("dump", &[rev("5")]);
        open(&c).expect("open").close().expect("close");
        assert_eq!(
            meta(&c, "schema_steps").as_deref(),
            Some(
                "[{\"applied\": \"2001-02-03T07:08:09.101010Z\", \"backup\": null, \"by\": \
                 \"9.0.0\", \"name\": \"the index of the log's rows by session\", \"step\": 6}, \
                 {\"applied\": \"2001-02-03T07:08:09.101010Z\", \"backup\": null, \"by\": \
                 \"9.0.0\", \"name\": \"the erased rows of forgotten memories\", \"step\": 7}, \
                 {\"applied\": \"2001-02-03T07:08:09.101010Z\", \"backup\": null, \"by\": \
                 \"9.0.0\", \"name\": \"the devices, versions and forgets of sync\", \"step\": 8}, \
                 {\"applied\": \"2001-02-03T07:08:09.101010Z\", \"backup\": null, \"by\": \
                 \"9.0.0\", \"name\": \"what a record says in its signed row alone\", \"step\": 9}]"
            )
        );
        assert_eq!(meta(&c, "schema_revision").as_deref(), Some(NEWEST));
    }

    /// A minimum above the step's is kept; one spelled with a leading zero
    /// is spelled again as the number (`str(max(...))`).
    #[test]
    fn a_minimum_is_never_lowered() {
        let (_d, c) = made(
            "minimums",
            &[
                rev("000005"),
                meta_sql("min_reader_revision", "3"),
                meta_sql("min_writer_revision", "05"),
            ],
        );
        open(&c).expect("open").close().expect("close");
        assert_eq!(meta(&c, "min_reader_revision").as_deref(), Some("3"));
        assert_eq!(meta(&c, "min_writer_revision").as_deref(), Some("5"));
        assert_eq!(meta(&c, "schema_revision").as_deref(), Some(NEWEST));
    }

    /// A step whose apply raises is not recorded, and no later step runs:
    /// the record comes after the apply.
    #[test]
    fn a_step_whose_apply_raises_is_not_recorded() {
        let renamed = json!({"sql":
            "ALTER TABLE checkouts RENAME COLUMN unresolved_json TO Unresolved_JSON; \
             DROP INDEX log_by_session;"});
        let (_d, c) = made("apply-raises", &[rev("4"), renamed]);
        let e = open(&c).expect_err("the apply raises");
        assert_eq!(e.class(), "OperationalError");
        assert_eq!(e.to_string(), "duplicate column name: unresolved_json");
        assert_eq!(meta(&c, "schema_revision").as_deref(), Some("4"));
        assert_eq!(meta(&c, "schema_steps"), None);
        assert!(!has_index(&c, "log_by_session"), "step 6 ran after a raise");
    }

    /// A record a writer keeps from being written (the busy timeout run
    /// out) leaves the step pending and stops the runner: no later step is
    /// recorded above it, the open goes on, and the next open records both.
    #[test]
    fn a_failed_record_stops_the_later_steps() {
        let (_d, c) = made(
            "busy",
            &[rev("4"), json!({"sql": "DROP INDEX log_by_session;"})],
        );
        let held = opened::hold(&c.join("memory.sqlite"), "write");
        let store = open(&c).expect("the open goes on");
        let logged = store.schema_logged().to_vec();
        store.close().expect("close");
        held.execute_batch("ROLLBACK").expect("release");
        drop(held);
        assert_eq!(logged.len(), 1, "{logged:?}");
        assert!(
            logged[0].contains(
                "schema step 5 (the exact native strings of membership rows) not recorded \
                 (database is locked); the next writing open records it"
            ),
            "{logged:?}"
        );
        assert_eq!(meta(&c, "schema_revision").as_deref(), Some("4"));
        assert_eq!(meta(&c, "schema_steps"), None);
        assert!(
            !has_index(&c, "log_by_session"),
            "step 6 ran after a failed record"
        );
        open(&c).expect("open").close().expect("close");
        assert_eq!(meta(&c, "schema_revision").as_deref(), Some(NEWEST));
        assert!(has_index(&c, "log_by_session"));
    }

    /// The barrier is taken exactly when meta's minimum writer is below 5
    /// and a pending step's writer is above it: a second connection on the
    /// store then refuses the open, and otherwise is no matter. A later
    /// writer's minimum (10) is still refused as not ported, before any step.
    #[test]
    fn the_barrier_is_taken_exactly_when_an_old_writer_could_be_live() {
        for (revision, writer, want) in [
            ("4", "5", "opens"),
            ("5", "4", "barrier"),
            ("4", "2", "barrier"),
            ("1", "1", "barrier"),
            ("7", "1", "barrier"),
            ("8", "1", "barrier"),
            ("9", "1", "opens"),
            ("5", "9", "opens"),
            ("5", "10", "NotPorted"),
        ] {
            let (_d, c) = made(
                &format!("barrier-{revision}-{writer}"),
                &[rev(revision), meta_sql("min_writer_revision", writer)],
            );
            let held = opened::hold(&c.join("memory.sqlite"), "open");
            let got = open(&c);
            drop(held);
            let label = format!("{revision}/{writer}");
            match got {
                Ok(store) => {
                    assert_eq!(want, "opens", "{label}: opened");
                    store.close().expect("close");
                    assert_eq!(
                        meta(&c, "schema_revision").as_deref(),
                        Some(NEWEST),
                        "{label}"
                    );
                }
                Err(e) if want == "barrier" => {
                    assert_eq!(e.class(), "StoreVersionError", "{label}");
                    assert!(
                        e.to_string().contains("needs a newer writer"),
                        "{label}: {e}"
                    );
                    assert_eq!(meta(&c, "schema_revision").as_deref(), Some(revision));
                }
                Err(e) => {
                    assert_eq!(e.class(), want, "{label}: {e}");
                    assert_eq!(meta(&c, "schema_revision").as_deref(), Some(revision));
                }
            }
            assert!(!c.join("memory.sqlite.restore-lock").exists());
        }
    }

    /// The restore lock is released with its marker cleared only when no
    /// marker was there: an empty one is removed, one a restore wrote is
    /// kept, and its open refuses.
    #[test]
    fn the_restore_lock_is_cleared_only_without_a_marker() {
        let lock = |c: &Path| c.join("memory.sqlite.restore-lock");
        let (_d, c) = made(
            "empty-marker",
            &[rev("4"), meta_sql("min_writer_revision", "2")],
        );
        fs::write(lock(&c), b"").expect("an empty marker");
        open(&c).expect("open").close().expect("close");
        assert!(!lock(&c).exists(), "an empty marker is cleared");
        let (_d2, c) = made("marker", &[rev("4"), meta_sql("min_writer_revision", "2")]);
        let marker = br#"{"format": "bettermemory.restore-lock/1", "stage": "swapped"}"#;
        let mut hook = |b: Boundary| {
            if b == Boundary::Connected {
                fs::write(lock(&c), marker).expect("a marker");
            }
        };
        let e = open_for_writing_mut_with(
            &c.join("memory.sqlite"),
            &c.join("keys"),
            &mut draws(),
            &mut hook,
        )
        .expect_err("an unfinished restore");
        assert!(e
            .to_string()
            .ends_with(" has an unfinished restore; finish it before upgrading"));
        assert_eq!(fs::read(lock(&c)).expect("kept"), marker);
        assert_eq!(meta(&c, "schema_revision").as_deref(), Some("4"));
    }

    /// A restore lock another thread of this process holds (a restore
    /// running beside the open) is not borrowed and not waited for: the
    /// barrier refuses at once, with nothing written and the lock left.
    ///
    /// The holder waits for the lock as a restore does (`RESTORE_WAIT`): the
    /// store's opens before it held the directory shared, and a child another
    /// test starts meanwhile keeps a copy of that descriptor, and so the
    /// lock, until its exec. The holder owns the only sender, so a holder that
    /// panics fails the test instead of leaving it blocked on `recv`.
    #[test]
    fn a_restore_lock_held_elsewhere_refuses_the_barrier() {
        use std::sync::mpsc;
        let (_d, c) = made(
            "held-elsewhere",
            &[rev("4"), meta_sql("min_writer_revision", "2")],
        );
        let file = c.join("memory.sqlite");
        let (held_tx, held_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let (mut held_tx, mut done_rx) = (Some(held_tx), Some(done_rx));
        let mut holder = None;
        let mut hook = |b: Boundary| {
            if b == Boundary::Connected {
                let file = file.clone();
                let held_tx = held_tx.take().expect("once");
                let done_rx = done_rx.take().expect("once");
                holder = Some(std::thread::spawn(move || {
                    let lock = restore_lock::acquire(&file, restore_lock::RESTORE_WAIT)
                        .expect("acquire")
                        .expect("the lock");
                    held_tx.send(()).expect("held");
                    done_rx.recv().expect("done");
                    lock.release(true);
                }));
                held_rx.recv().expect("held");
            }
        };
        let got = open_for_writing_mut_with(&file, &c.join("keys"), &mut draws(), &mut hook);
        done_tx.send(()).expect("done");
        holder.take().expect("a holder").join().expect("the holder");
        let e = got.expect_err("the lock is another's");
        assert_eq!(e.class(), "StoreVersionError");
        assert!(
            e.to_string().ends_with(
                " cannot be upgraded while another opener or restore holds it; open it again"
            ),
            "{e}"
        );
        assert_eq!(meta(&c, "schema_revision").as_deref(), Some("4"));
    }

    /// A reopen (``allow_rekey`` False, not read-only) applies no step but
    /// adds what the membership step finds missing, as `_open_connected`
    /// does for every open that is not read-only; a later writer's reopen
    /// warns instead. A reader's open writes neither.
    #[test]
    fn a_reopen_adds_the_membership_objects_and_applies_no_step() {
        let (_d, c) = made("reopen", &[]);
        let owner = open(&c).expect("the owner's open");
        let conn = rusqlite::Connection::open(c.join("memory.sqlite")).expect("open");
        conn.execute_batch(
            "DROP INDEX log_corroborations; \
             UPDATE meta SET value = '5' WHERE key = 'schema_revision';",
        )
        .expect("edit");
        let mut logged = Vec::new();
        let other = owner
            .reopen(&opened::engine_provider(), None, &mut logged)
            .expect("reopen");
        assert!(matches!(other, Reopened::Writer(_)));
        drop(other);
        assert!(has_index(&c, "log_corroborations"));
        assert_eq!(meta(&c, "schema_revision").as_deref(), Some("5"));
        conn.execute_batch(
            "DROP INDEX log_corroborations; \
             UPDATE meta SET value = '10' WHERE key = 'min_writer_revision';",
        )
        .expect("edit");
        let mut logged = Vec::new();
        let other = owner
            .reopen(&opened::engine_provider(), None, &mut logged)
            .expect("reopen");
        drop(other);
        assert!(!has_index(&c, "log_corroborations"));
        let said: Vec<String> = logged
            .iter()
            .flat_map(|l| l.args.iter())
            .map(|a| a.iter().filter_map(|&c| char::from_u32(c)).collect())
            .collect();
        assert!(
            said.iter()
                .any(|s| s.ends_with("is read-only; not added: log_corroborations")),
            "{said:?}"
        );
        owner.close().expect("close");
        conn.execute_batch("UPDATE meta SET value = '5' WHERE key = 'min_writer_revision';")
            .expect("edit");
        drop(conn);
        drop(StoreFile::open(&c.join("memory.sqlite")).expect("a reader"));
        assert!(!has_index(&c, "log_corroborations"));
        assert_eq!(meta(&c, "schema_revision").as_deref(), Some("5"));
    }

    fn upsert(key: &str, v: &str) -> Value {
        json!({"sql": format!(
            "INSERT INTO meta(key, value) VALUES ('{key}', '{v}') \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value;"
        )})
    }

    /// A key ring binding nested past the JSON reader's depth is raised
    /// where the reference raises it: once the steps (three, under the
    /// barrier), `engine_version` and the membership step have written,
    /// since `key_state` reads the binding after `check_versions` and
    /// `_add_membership_tables`. The depth is staged here, 100,000 lists,
    /// past the native reader's limit; `store_open_python.jsonl` holds the
    /// reference's answer where its interpreter stops.
    #[test]
    fn a_nested_binding_is_raised_after_the_steps() {
        let (_d, c) = made(
            "nested-binding",
            &[
                rev("3"),
                meta_sql("min_writer_revision", "2"),
                upsert("engine_version", "8.0.0"),
                json!({"sql": "DROP INDEX log_corroborations;"}),
            ],
        );
        opened::setup(&[json!({"nested_binding": 100_000})], &c, &store_id());
        let binding = c.join("keys").join(format!("{}.path", store_id()));
        let written = fs::read(&binding).expect("the binding");
        let mut d = draws();
        let e = open_for_writing_mut(&c.join("memory.sqlite"), &c.join("keys"), &mut d)
            .expect_err("the binding raises");
        assert_eq!(e.class(), "RecursionError", "{e}");
        assert_eq!(meta(&c, "schema_revision").as_deref(), Some("8"));
        assert_eq!(meta(&c, "min_writer_revision").as_deref(), Some("5"));
        let entries: Value =
            serde_json::from_str(&meta(&c, "schema_steps").expect("the entries")).expect("JSON");
        let numbers: Vec<i64> = entries
            .as_array()
            .expect("a list")
            .iter()
            .map(|e| e["step"].as_i64().expect("a step"))
            .collect();
        assert_eq!(numbers, [4, 5, 6, 7, 8]);
        assert_eq!(meta(&c, "engine_version").as_deref(), Some("9.0.0"));
        assert!(has_index(&c, "log_corroborations"), "the membership step");
        assert_eq!(d.wall.len(), 2, "a clock reading per step");
        assert!(!c.join("memory.sqlite.restore-lock").exists());
        assert_eq!(fs::read(&binding).expect("kept"), written);
    }

    /// A restore lock this thread already holds is borrowed by the barrier
    /// (`quiescent`'s `held_here`): neither taken again nor refused, and
    /// left held, its marker kept, when the steps are done.
    #[test]
    fn the_barrier_borrows_a_restore_lock_held_here() {
        let (_d, c) = made(
            "borrowed",
            &[rev("4"), meta_sql("min_writer_revision", "2")],
        );
        let file = c.join("memory.sqlite");
        // Waited for, as a_restore_lock_held_elsewhere_refuses_the_barrier says.
        let lock = restore_lock::acquire(&file, restore_lock::RESTORE_WAIT)
            .expect("acquire")
            .expect("the lock");
        let got = open(&c);
        let held = restore_lock::held_here(&file).expect("held_here");
        let kept = c.join("memory.sqlite.restore-lock").exists();
        lock.release(true);
        got.expect("the barrier borrows the lock")
            .close()
            .expect("close");
        assert!(held, "the borrowed lock was let go");
        assert!(kept, "the borrowed lock's marker was cleared");
        assert_eq!(meta(&c, "schema_revision").as_deref(), Some(NEWEST));
        assert!(!c.join("memory.sqlite.restore-lock").exists());
    }

    /// A record that fails after its BEGIN IMMEDIATE (another writer leaves
    /// `schema_steps` not UTF-8 as the steps begin) is rolled back: the step
    /// stays pending, the line logged names sqlite3's OperationalError as
    /// sqlite3 words it, and the open goes on to name `engine_version` in a
    /// transaction of its own, its connection in none after.
    #[test]
    fn a_failed_record_is_rolled_back() {
        let (_d, c) = made(
            "not-utf8",
            &[
                rev("5"),
                json!({"sql": "DROP INDEX log_by_session;"}),
                upsert("engine_version", "8.0.0"),
            ],
        );
        let file = c.join("memory.sqlite");
        let mut hook = |b: Boundary| {
            if b == Boundary::Connected {
                let other = rusqlite::Connection::open(&file).expect("another writer");
                other
                    .execute_batch(
                        "INSERT INTO meta(key, value) VALUES ('schema_steps', \
                         CAST(X'5BFF5D' AS TEXT)) \
                         ON CONFLICT(key) DO UPDATE SET value = excluded.value;",
                    )
                    .expect("not UTF-8");
            }
        };
        let store = open_for_writing_mut_with(&file, &c.join("keys"), &mut draws(), &mut hook)
            .expect("the open goes on");
        assert!(store.connection().is_autocommit(), "left in a transaction");
        let logged = store.schema_logged().to_vec();
        store.close().expect("close");
        assert_eq!(
            logged,
            [format!(
                "store {}: schema step 6 (the index of the log's rows by session) not \
                 recorded (Could not decode to UTF-8 column 'value' with text \
                 '[\u{fffd}]'); the next writing open records it",
                file.display()
            )]
        );
        assert_eq!(meta(&c, "schema_revision").as_deref(), Some("5"));
        assert_eq!(meta(&c, "engine_version").as_deref(), Some("9.0.0"));
        assert!(has_index(&c, "log_by_session"), "the step's apply");
    }

    /// A failed record's line reaches the caller with an error the open
    /// raises once the steps are done (`OpenError::SchemaLogged`), in the
    /// reference's order: logged, then raised. Both raises the open holds
    /// until then: the key that cannot be read (`KeyUnreadableError`) and
    /// a binding nested past the JSON reader's depth (RecursionError). The
    /// line is the reference's, read under 3.13.13.
    #[test]
    fn a_failed_records_line_is_kept_by_a_held_raise() {
        let unreadable = vec![
            json!({"rmtree": "keys"}),
            json!({"symlink": "keys", "to": "nowhere"}),
        ];
        let nested = vec![json!({"nested_binding": 100_000})];
        for (name, recipe, class) in [
            ("key", unreadable, "KeyUnreadableError"),
            ("binding", nested, "RecursionError"),
        ] {
            let dir = scratch(&format!("steps-held-{name}"));
            let c = dir.0.join("c");
            opened::made("intact", &c);
            let mut all = vec![rev("5"), json!({"sql": "DROP INDEX log_by_session;"})];
            all.extend(recipe);
            opened::setup(&all, &c, &store_id());
            let file = c.join("memory.sqlite");
            let mut hook = |b: Boundary| {
                if b == Boundary::Connected {
                    let other = rusqlite::Connection::open(&file).expect("another writer");
                    other
                        .execute_batch(
                            "INSERT INTO meta(key, value) VALUES ('schema_steps', \
                             CAST(X'5BFF5D' AS TEXT)) \
                             ON CONFLICT(key) DO UPDATE SET value = excluded.value;",
                        )
                        .expect("not UTF-8");
                }
            };
            let e = open_for_writing_mut_with(&file, &c.join("keys"), &mut draws(), &mut hook)
                .expect_err("the held raise");
            assert!(matches!(e, OpenError::SchemaLogged { .. }), "{name}: {e:?}");
            assert_eq!((e.class(), e.inner().class()), (class, class), "{name}");
            assert!(e.upkeep().is_empty(), "{name}");
            assert_eq!(
                e.schema_logged(),
                [format!(
                    "store {}: schema step 6 (the index of the log's rows by session) not \
                     recorded (Could not decode to UTF-8 column 'value' with text \
                     '[\u{fffd}]'); the next writing open records it",
                    file.display()
                )],
                "{name}"
            );
            assert_eq!(meta(&c, "schema_revision").as_deref(), Some("5"), "{name}");
            assert!(has_index(&c, "log_by_session"), "{name}: the step's apply");
        }
    }

    /// An error raised before the steps log anything, or after steps that
    /// logged nothing, comes back as it is: no `OpenError::SchemaLogged`.
    #[test]
    fn a_raise_after_quiet_steps_is_not_wrapped() {
        let dir = scratch("steps-held-quiet");
        let c = dir.0.join("c");
        opened::made("intact", &c);
        opened::setup(
            &[
                rev("5"),
                json!({"sql": "DROP INDEX log_by_session;"}),
                json!({"rmtree": "keys"}),
                json!({"symlink": "keys", "to": "nowhere"}),
            ],
            &c,
            &store_id(),
        );
        let e = open(&c).expect_err("the held raise");
        assert!(matches!(e, OpenError::KeyUnreadable { .. }), "{e:?}");
        assert!(e.schema_logged().is_empty());
        assert_eq!(meta(&c, "schema_revision").as_deref(), Some(NEWEST));
    }

    /// The entries that share the provider draw a step's stamp and the
    /// membership store id through it (`shared_wall_now`,
    /// `shared_membership_store_id`), the owner's open and a reopen alike;
    /// a provider that wraps another (`create::Clocks`,
    /// `common::record_calls::Minting`) forwards both to it.
    #[test]
    fn the_shared_entries_draw_through_the_callers_provider() {
        let stamp = "2002-03-04T05:06:07.080910Z";
        let fixed = |id: &str| Fixed {
            store_id: String::new(),
            membership_store_id: id.repeat(16),
            key: Key::new(vec![0; 32]),
            clock: vec![written::instant(stamp)],
            engine_version: opened::ENGINE.to_owned(),
        };
        let clocks = |id: &str| Clocks {
            inner: fixed(id),
            wall: vec![written::instant("1999-01-01T00:00:00.000000Z")],
        };
        let minting = |id: &str| Minting {
            inner: fixed(id),
            next: 0,
        };
        // Each provider twice: the owner's open's ("ab") and the reopen's
        // ("cd").
        let providers: [(&str, [Box<dyn Provider>; 2]); 3] = [
            ("Fixed", [Box::new(fixed("ab")), Box::new(fixed("cd"))]),
            ("Clocks", [Box::new(clocks("ab")), Box::new(clocks("cd"))]),
            (
                "Minting",
                [Box::new(minting("ab")), Box::new(minting("cd"))],
            ),
        ];
        for (name, [owning, reopening]) in providers {
            let (_d, c) = made(
                "shared",
                &[
                    rev("5"),
                    json!({"sql": "DELETE FROM meta WHERE key = 'membership_store_id';"}),
                ],
            );
            let owner = open_for_writing(&c.join("memory.sqlite"), &c.join("keys"), &*owning)
                .expect("open");
            let entries: Value =
                serde_json::from_str(&meta(&c, "schema_steps").expect("entries")).expect("JSON");
            assert_eq!(entries[0]["applied"], stamp, "{name}");
            assert_eq!(
                meta(&c, "membership_store_id"),
                Some("ab".repeat(16)),
                "{name}"
            );
            let conn = rusqlite::Connection::open(c.join("memory.sqlite")).expect("open");
            conn.execute_batch("DELETE FROM meta WHERE key = 'membership_store_id';")
                .expect("edit");
            let mut logged = Vec::new();
            drop(
                owner
                    .reopen(&*reopening, None, &mut logged)
                    .expect("reopen"),
            );
            assert_eq!(
                meta(&c, "membership_store_id"),
                Some("cd".repeat(16)),
                "{name}"
            );
            owner.close().expect("close");
        }
    }

    /// A provider that declines the shared draws (the trait's defaults,
    /// `create::System`'s, and a `create::Fixed` that holds no clock
    /// reading or membership store id) gets the system's: a stamp of now
    /// and 32 lowercase hex digits.
    #[test]
    fn a_declined_shared_draw_is_the_systems() {
        let empty = Fixed {
            store_id: String::new(),
            membership_store_id: String::new(),
            key: Key::new(vec![0; 32]),
            clock: Vec::new(),
            engine_version: opened::ENGINE.to_owned(),
        };
        assert!(empty.shared_wall_now().is_none());
        assert!(empty.shared_membership_store_id().is_none());
        let system = System {
            engine_version: opened::ENGINE.to_owned(),
        };
        assert!(system.shared_wall_now().is_none());
        assert!(system.shared_membership_store_id().is_none());
        let providers: [(&str, &dyn Provider); 2] = [("Fixed", &empty), ("System", &system)];
        for (name, provider) in providers {
            let (_d, c) = made(
                "declined",
                &[
                    rev("5"),
                    json!({"sql": "DELETE FROM meta WHERE key = 'membership_store_id';"}),
                ],
            );
            let before = system_now();
            let owner = open_for_writing(&c.join("memory.sqlite"), &c.join("keys"), provider)
                .expect("open");
            let entries: Value =
                serde_json::from_str(&meta(&c, "schema_steps").expect("entries")).expect("JSON");
            let applied = entries[0]["applied"].as_str().expect("applied");
            assert!(
                applied >= before.isoformat_utc().as_str()
                    && applied <= system_now().isoformat_utc().as_str(),
                "{name}: {applied}"
            );
            let id = meta(&c, "membership_store_id").expect("an id");
            assert!(
                id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                "{name}: {id}"
            );
            owner.close().expect("close");
        }
    }

    /// Every step is additive, numbered from 1 without a gap, and the
    /// highest minimums are this build's (`MIN_READER_REVISION` 1,
    /// `MIN_WRITER_REVISION` 5); `_whole` reads ASCII digits only, nine at
    /// most.
    #[test]
    fn the_steps_and_whole_are_the_references() {
        assert!(STEPS.iter().all(|s| s.additive));
        assert!(STEPS
            .iter()
            .enumerate()
            .all(|(i, s)| s.number == i as i64 + 1));
        assert_eq!(STEPS.iter().map(|s| s.reader).max(), Some(1));
        assert_eq!(STEPS.iter().map(|s| s.writer).max(), Some(5));
        for (raw, want) in [
            (None, 0),
            (Some(""), 0),
            (Some("6"), 6),
            (Some("000000006"), 6),
            (Some("0000000006"), 0),
            (Some("999999999"), 999_999_999),
            (Some(" 6"), 0),
            (Some("+6"), 0),
            (Some("-1"), 0),
            (Some("\u{666}"), 0),
            (Some("6.0"), 0),
        ] {
            assert_eq!(whole(raw), want, "{raw:?}");
        }
    }
}
