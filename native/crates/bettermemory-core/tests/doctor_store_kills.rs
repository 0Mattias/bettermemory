//! Cases a plausible wrong `doctor_store` fails: a refusal the
//! reference raises as a plain OperationalError sent to the restore-a-copy
//! remedy, a raise after the open reported as a store that does not open,
//! a bundle's file opened, a later store's refusal read as a foreign file,
//! an unreadable schema read as a foreign file and a foreign file whose
//! names hold the unreadable words read as an unreadable schema, a
//! MemoryError caught, a store that kept changing let through, the
//! remedies tested in another order, a head past 64 bits read as behind,
//! the key checked when the store failed, and the texts of open failures
//! a `StoreError` does not carry whole. Runs everywhere but the cases on
//! POSIX paths and modes: the assertions read statuses, remedies and the
//! parts of texts that name no path, or a path the test spells.

use std::io;
use std::path::{Path, PathBuf};

use bettermemory_core::doctor_model::{Check, Context, Status};
use bettermemory_core::doctor_store::{
    check_restore, check_store, head_finding, open_remedy, Escaped, KeyView, OpenFailure, Opened,
    Said, ROLLBACK_REMEDY,
};
use bettermemory_core::index_check::{sqlite_text, CheckError, Found, IndexReport};
use bettermemory_core::log::Head;
use bettermemory_core::pyvalue::{PyError, PyStr, PyValue};
use bettermemory_core::store::admission::{self, Refusal};
use bettermemory_core::store::restore_lock::{Finding, State};
use bettermemory_core::store::versions::StoreVersionError;
use bettermemory_core::store::{StoreError, StoreFile};

const CHECK_THAT: &str = "check that /s/memory.sqlite and its directory are readable and \
writable by this user and that no process holds the store locked, then run doctor again; \
doctor leaves the file as it is";

const COPY: &str = "restore the store from a copy; doctor leaves the file as it is";
const UPGRADE: &str = "upgrade bettermemory: a newer release wrote this store";

fn cps(s: &str) -> PyStr {
    s.chars().map(u32::from).collect()
}

fn text(p: &[u32]) -> String {
    p.iter().map(|&c| char::from_u32(c).unwrap()).collect()
}

fn refusal(why: &str) -> Refusal {
    Refusal {
        why: why.to_owned(),
        timed_out: false,
        holds_meta: None,
        later: None,
        reference_raises: None,
    }
}

fn classify(e: StoreError) -> OpenFailure {
    OpenFailure::from(
        e,
        Path::new("/s/memory.sqlite"),
        "0.0.0+fixture",
        Said::default(),
    )
}

fn remedy_of(e: StoreError) -> String {
    text(&open_remedy(&cps("/s/memory.sqlite"), &classify(e)))
}

fn sqlite(code: i32, message: &str) -> StoreError {
    StoreError::Sqlite(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(code),
        Some(message.to_owned()),
    ))
}

fn report() -> IndexReport {
    IndexReport {
        pages: Vec::new(),
        fts: None,
        tokenizer: None,
        memories: 3,
        seconds: 0.0,
    }
}

fn opened() -> Opened {
    Opened {
        store_id: cps("0123456789abcdef0123456789abcdef"),
        schema_version: PyValue::int(1),
        memories: 3,
        tombstones: 0,
        episodes: 0,
        log_rows: 7,
        size_bytes: 4096,
        status_head_seq: Some(PyValue::int(7)),
        orphans: Vec::new(),
        key: KeyView {
            present: true,
            summary: cps("the key matches"),
            remedy: None,
            details: Vec::new(),
        },
        keys_dir: PathBuf::from("/s/keys"),
        head_path: PathBuf::from("/s/keys/x.head"),
        head: Some(Head {
            seq: PyValue::int(7),
            mac: cps("m"),
        }),
        tail: Some((7, cps("m"))),
        index: report(),
    }
}

fn ctx() -> Context {
    Context {
        directory: Some(PathBuf::from("/s")),
        ..Context::default()
    }
}

fn run(
    failure: Option<OpenFailure>,
    read: impl FnOnce(()) -> Result<Opened, CheckError>,
) -> Result<Vec<Check>, Escaped> {
    check_store(
        &mut ctx(),
        |_| Found::File,
        |_| false,
        |_| None,
        |_| false,
        |_| failure.map_or(Ok(()), Err),
        read,
    )
}

#[test]
fn a_refusal_the_reference_raises_as_operational_error_is_not_restored_from_a_copy() {
    let raised = "Could not decode to UTF-8 column 'name' with text 'x'";
    let mut r = refusal(&format!(
        "it is not a store this build wrote, or it is damaged: its schema cannot be read \
         ({raised})"
    ));
    r.reference_raises = Some(raised.to_owned());
    let failure = classify(StoreError::Admission(r));
    assert_eq!(
        failure,
        OpenFailure::Sqlite {
            class: "OperationalError",
            message: cps(raised)
        }
    );
    let remedy = text(&open_remedy(&cps("/s/memory.sqlite"), &failure));
    assert_ne!(remedy, COPY);
    assert!(remedy.starts_with("check that /s/memory.sqlite and its directory"));
}

#[test]
fn an_unreadable_schema_is_restored_from_a_copy_and_a_foreign_file_is_moved_aside() {
    let unreadable = refusal(
        "it is not a store this build wrote, or it is damaged: its schema cannot be read \
         (file is not a database)",
    );
    assert_eq!(remedy_of(StoreError::Admission(unreadable)), COPY);
    let foreign = refusal("it is not a store this build wrote (it holds a view named 'v')");
    assert!(remedy_of(StoreError::Admission(foreign)).starts_with("move /s/memory.sqlite aside"));
    let mut timed = refusal("reading its schema ran past the 2 s");
    timed.timed_out = true;
    assert!(remedy_of(StoreError::Admission(timed)).starts_with("check the disk under"));
}

#[test]
fn the_needed_revision_wins_over_the_phrase_and_the_phrase_over_the_key() {
    let needed = StoreVersionError {
        message: "this build reads up to 6".to_owned(),
        key: Some("min_reader_revision"),
        needed: Some(9),
    };
    assert!(remedy_of(StoreError::Version(needed)).starts_with(
        "open it with a bettermemory build that reads schema revision 9 or later (meta's \
         min_reader_revision)"
    ));
    let keyed = StoreVersionError {
        message: "this build reads up to 6".to_owned(),
        key: Some("schema_revision"),
        needed: None,
    };
    assert_eq!(remedy_of(StoreError::Version(keyed)), UPGRADE);
    let bare = StoreVersionError {
        message: "no".to_owned(),
        key: Some("schema_revision"),
        needed: None,
    };
    assert!(remedy_of(StoreError::Version(bare)).starts_with("set meta's schema_revision"));
    // An OperationalError whose text holds the phrase is an upgrade, not
    // a lock.
    assert_eq!(remedy_of(sqlite(1, "this build reads up to 1")), UPGRADE);
}

#[test]
fn a_lock_or_a_permission_is_not_damage_but_a_corrupt_file_is() {
    assert!(remedy_of(sqlite(5, "database is locked")).starts_with("check that"));
    assert!(remedy_of(StoreError::Io(io::Error::from_raw_os_error(13))).starts_with("check that"));
    assert_eq!(
        remedy_of(sqlite(11, "database disk image is malformed")),
        COPY
    );
    assert_eq!(remedy_of(sqlite(26, "file is not a database")), COPY);
    // A text that is not UTF-8 is sqlite3's OperationalError, not damage.
    assert!(remedy_of(StoreError::NotUtf8 {
        table: "meta",
        column: "value"
    })
    .starts_with("check that"));
    // What rusqlite refuses before SQLite runs is a ProgrammingError.
    assert_eq!(
        classify(StoreError::Sqlite(rusqlite::Error::InvalidQuery)),
        OpenFailure::Sqlite {
            class: "ProgrammingError",
            message: cps(&sqlite_text(&rusqlite::Error::InvalidQuery)),
        }
    );
    assert_eq!(
        remedy_of(StoreError::Sqlite(rusqlite::Error::InvalidQuery)),
        COPY
    );
    assert_eq!(
        remedy_of(StoreError::Refused("carries no store id".into())),
        COPY
    );
}

#[test]
fn a_raise_after_the_open_escapes_and_sets_no_index() {
    let mut context = ctx();
    let raised = check_store(
        &mut context,
        |_| Found::File,
        |_| false,
        |_| None,
        |_| false,
        |_| Ok(()),
        |()| {
            Err(CheckError::Sqlite(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(1),
                Some("status raised".into()),
            )))
        },
    );
    assert!(matches!(raised, Err(Escaped::Read(_))));
    assert!(context.index.is_none());
    let mut context = ctx();
    let checks = check_store(
        &mut context,
        |_| Found::File,
        |_| false,
        |_| None,
        |_| false,
        |_| Ok(()),
        |()| Ok(opened()),
    )
    .expect("checks");
    assert_eq!(checks.len(), 2);
    assert_eq!(context.index.map(|r| r.memories), Some(3));
}

#[test]
fn what_the_reference_does_not_catch_escapes_the_open() {
    for e in [
        StoreError::Py(PyError::TypeError),
        StoreError::Py(PyError::RecursionError),
        StoreError::Py(PyError::OverflowError),
        sqlite(7, "out of memory"),
        StoreError::KeptChanging,
        StoreError::Type {
            table: "meta",
            column: "value",
            found: "NULL",
        },
    ] {
        let failure = classify(e);
        assert!(matches!(failure, OpenFailure::Escapes(_)), "{failure:?}");
        assert!(matches!(
            run(Some(failure), |()| Ok(opened())),
            Err(Escaped::Open(_))
        ));
    }
    // A ValueError and its Unicode subclasses are caught.
    for e in [
        PyError::ValueError,
        PyError::UnicodeDecodeError,
        PyError::UnicodeEncodeError,
    ] {
        let checks = run(Some(classify(StoreError::Py(e))), |()| Ok(opened())).expect("caught");
        assert_eq!(checks[0].status, Status::Fail);
    }
}

#[test]
fn a_bundle_file_is_never_opened() {
    let checks = check_store(
        &mut ctx(),
        |_| Found::File,
        |_| false,
        |p| Some(p.with_file_name("manifest.json")),
        |_| panic!("a bundle's file was looked into"),
        |_| -> Result<(), OpenFailure> { panic!("a bundle's file was opened") },
        |()| -> Result<Opened, CheckError> { panic!("read") },
    )
    .expect("checks");
    assert_eq!(checks[0].status, Status::Fail);
    assert!(text(&checks[0].summary).contains("is in a backup bundle"));
    assert_eq!(checks[1].status, Status::Warn);
}

#[test]
fn the_key_is_not_checked_when_the_store_does_not_open() {
    for failure in [
        OpenFailure::Value {
            message: "v".into(),
        },
        OpenFailure::RestoreRunning,
    ] {
        let checks = run(Some(failure), |()| Ok(opened())).expect("checks");
        assert_eq!(checks[1].id, "key");
        assert!(text(&checks[1].summary).starts_with("not checked: "));
    }
}

#[test]
fn a_later_store_names_the_revision_it_needs() {
    let failure = OpenFailure::Later {
        key: "schema_revision",
        needed: 9,
        message: cps("m"),
    };
    let remedy = text(&open_remedy(&cps("/s/memory.sqlite"), &failure));
    assert!(remedy.contains("schema revision 9 or later (meta's schema_revision)"));
}

#[test]
fn the_head_is_compared_as_a_whole_number() {
    let tail = (i64::MAX, cps("m"));
    let past = Head {
        seq: PyValue::int_from_decimal("9223372036854775808").unwrap(),
        mac: cps("m"),
    };
    let found = head_finding(Some(&past), Some(&tail), &cps("/h")).expect("past the tail");
    assert_eq!(
        found.remedy.as_deref().map(text).as_deref(),
        Some(ROLLBACK_REMEDY)
    );
    let far = Head {
        seq: PyValue::int_from_decimal(&"9".repeat(60)).unwrap(),
        mac: cps("m"),
    };
    assert!(head_finding(Some(&far), Some(&tail), &cps("/h")).is_some());
    let below = Head {
        seq: PyValue::int_from_decimal(&format!("-{}", "9".repeat(60))).unwrap(),
        mac: cps("x"),
    };
    assert!(head_finding(Some(&below), Some(&tail), &cps("/h")).is_none());
    let other_mac = Head {
        seq: PyValue::int(7),
        mac: cps("n"),
    };
    assert!(head_finding(Some(&other_mac), Some(&(7, cps("m"))), &cps("/h")).is_some());
    assert!(head_finding(Some(&other_mac), Some(&(8, cps("m"))), &cps("/h")).is_none());
}

#[test]
fn a_missing_key_fails_whatever_the_head() {
    let mut o = opened();
    o.key.present = false;
    o.key.remedy = Some(cps("file it back"));
    let checks = run(None, |()| Ok(o)).expect("checks");
    assert_eq!(checks[1].status, Status::Fail);
    assert_eq!(
        checks[1].remedy.as_deref().map(text).as_deref(),
        Some("file it back")
    );
}

#[test]
fn the_restore_state_maps_to_its_status() {
    for (state, status) in [
        (State::Clear, Status::Ok),
        (State::Running, Status::Warn),
        (State::Unfinished, Status::Fail),
    ] {
        let check = check_restore(&ctx(), |_| {
            Ok::<_, ()>(Finding {
                state,
                summary: cps("s"),
                remedy: None,
                details: Vec::new(),
            })
        })
        .expect("finding");
        assert_eq!(check.status, status);
    }
    assert_eq!(
        check_restore(&ctx(), |_| Err::<Finding, _>("raised")).err(),
        Some("raised")
    );
}

/// The context's store file, `/s/memory.sqlite`, as the host spells it.
#[cfg(windows)]
const STORE_FILE: &str = "\\s\\memory.sqlite";
#[cfg(not(windows))]
const STORE_FILE: &str = "/s/memory.sqlite";

#[test]
fn a_store_that_changed_every_time_it_was_copied_does_not_open() {
    let failure = classify(StoreError::Changed);
    let said = "/s/memory.sqlite changed every time it was copied to be read; run the command \
                again";
    assert_eq!(
        failure,
        OpenFailure::Sqlite {
            class: "OperationalError",
            message: cps(said),
        }
    );
    let checks = run(Some(failure), |()| Ok(opened())).expect("caught");
    assert_eq!(checks[0].status, Status::Fail);
    assert_eq!(
        text(&checks[0].summary),
        // The summary names the store as the reference's `Path` spells
        // the context's directory joined with the file name: every
        // separator a backslash on Windows, where `Path("/s")` is `\s`.
        format!("{STORE_FILE} does not open: {said}")
    );
    // The remedy names the store by the same spelling.
    assert_eq!(
        checks[0].remedy.as_deref().map(text),
        Some(CHECK_THAT.replace("/s/memory.sqlite", STORE_FILE))
    );
    assert_eq!(
        text(&checks[1].summary),
        "not checked: the store does not open"
    );
}

#[test]
fn a_name_holding_the_unreadable_words_is_moved_aside() {
    for name in ["schema cannot be read (", "x schema cannot be read (y"] {
        let r = refusal(&format!(
            "it is not a store this build wrote (it holds a view named '{name}', which this \
             build never creates)"
        ));
        assert!(remedy_of(StoreError::Admission(r)).starts_with("move /s/memory.sqlite aside"));
    }
    // The upgrade phrase in the name does not make it a later store.
    let r = refusal(
        "it is not a store this build wrote (it holds a view named 'x schema cannot be read \
         (this build reads up to', which this build never creates)",
    );
    assert!(remedy_of(StoreError::Admission(r)).starts_with("move /s/memory.sqlite aside"));
    // Only the reason's prefix makes it the cause's.
    let r = refusal(&format!(
        "{}this build reads up to 1)",
        admission::SCHEMA_UNREADABLE
    ));
    assert_eq!(remedy_of(StoreError::Admission(r)), UPGRADE);
}

/// D1: an unreadable schema's message that holds U+FFFD is the
/// reference's UnicodeDecodeError, restored from a copy before the
/// upgrade phrase is read; only the cause an unreadable schema's refusal
/// quotes is read for it.
#[test]
fn a_message_read_with_the_replacement_character_is_restored_from_a_copy_first() {
    let unreadable = |cause: &str| {
        StoreError::Admission(refusal(&format!(
            "{}malformed database schema ({cause}) - near \"junk\": syntax error)",
            admission::SCHEMA_UNREADABLE
        )))
    };
    assert_eq!(
        remedy_of(unreadable("this build reads up to\u{fffd}")),
        COPY
    );
    assert_eq!(
        remedy_of(unreadable("\u{fffd}this build reads up to")),
        COPY
    );
    assert_eq!(remedy_of(unreadable("plain\u{fffd}")), COPY);
    assert_eq!(remedy_of(unreadable("this build reads up to")), UPGRADE);
    // A foreign file's reason quoting a name that holds U+FFFD is moved
    // aside: it is not the cause's.
    let foreign = refusal(
        "it is not a store this build wrote (it holds a view named 'x\u{fffd}', which this \
         build never creates)",
    );
    assert!(remedy_of(StoreError::Admission(foreign)).starts_with("move /s/memory.sqlite aside"));
    // An error past the refusal keeps the reference's order: the phrase
    // first.
    assert_eq!(
        remedy_of(sqlite(11, "this build reads up to\u{fffd}")),
        UPGRADE
    );
    assert_eq!(
        remedy_of(sqlite(5, "database is locked \u{fffd}")),
        CHECK_THAT
    );
}

#[test]
fn the_texts_a_store_error_does_not_carry_are_said() {
    let said = |e: StoreError, said: Said<'_>| {
        OpenFailure::from(e, Path::new("/s/memory.sqlite"), "0.0.0+fixture", said)
    };
    assert_eq!(
        said(
            StoreError::NotUtf8 {
                table: "meta",
                column: "value"
            },
            Said {
                undecodable: Some(b"x\xff"),
                message: None,
            }
        ),
        OpenFailure::Sqlite {
            class: "OperationalError",
            message: cps("Could not decode to UTF-8 column 'value' with text 'x\u{fffd}'"),
        }
    );
    for e in [
        PyError::ValueError,
        PyError::UnicodeDecodeError,
        PyError::UnicodeEncodeError,
    ] {
        let message = "invalid literal for int() with base 10: 'x'";
        assert_eq!(
            said(
                StoreError::Py(e),
                Said {
                    undecodable: None,
                    message: Some(message),
                }
            ),
            OpenFailure::Value {
                message: message.to_owned()
            }
        );
    }
}

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bm-doctor-store-kills-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");
    dir.canonicalize().expect("canonical")
}

#[test]
fn a_store_gone_before_the_open_is_no_store_there() {
    let dir = scratch_dir("gone");
    let path = dir.join("memory.sqlite");
    let e = match StoreFile::open(&path) {
        Ok(_) => panic!("nothing to open"),
        Err(e) => e,
    };
    let failure = OpenFailure::from(e, &path, "0.0.0+fixture", Said::default());
    let _ = std::fs::remove_dir_all(&dir);
    let shown = path.to_str().expect("utf-8");
    assert_eq!(
        failure,
        OpenFailure::Os {
            text: cps(&format!("no store at {shown}")),
        }
    );
}

#[cfg(unix)]
#[test]
fn an_os_error_names_the_file_it_was_on() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch_dir("wal");
    let path = dir.join("memory.sqlite");
    rusqlite::Connection::open(&path)
        .and_then(|c| c.execute_batch("CREATE TABLE t(x)"))
        .expect("a file");
    let wal = dir.join("memory.sqlite-wal");
    std::fs::write(&wal, b"").expect("wal");
    std::fs::set_permissions(&wal, std::fs::Permissions::from_mode(0o000)).expect("mode");
    // Whoever reads a mode 000 file (root) has nothing to show here.
    let readable = std::fs::File::open(&wal).is_ok();
    let opened = StoreFile::open(&path);
    std::fs::set_permissions(&wal, std::fs::Permissions::from_mode(0o600)).expect("mode");
    let _ = std::fs::remove_dir_all(&dir);
    if readable {
        return;
    }
    let e = match opened {
        Ok(_) => panic!("the -wal cannot be copied"),
        Err(e) => e,
    };
    let failure = OpenFailure::from(e, &path, "0.0.0+fixture", Said::default());
    // EACCES's words are the same in macOS's and glibc's strerror.
    let named = format!(
        "[Errno 13] Permission denied: '{}'",
        wal.to_str().expect("utf-8")
    );
    assert_eq!(failure, OpenFailure::Os { text: cps(&named) });
    let remedy = text(&open_remedy(&cps("/s/memory.sqlite"), &failure));
    assert_eq!(remedy, CHECK_THAT);
}

#[cfg(unix)]
#[test]
fn a_later_store_under_an_undecodable_path_keeps_the_byte_one_character() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let mut conn = rusqlite::Connection::open_in_memory().expect("memory");
    conn.execute_batch(&format!(
        "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL); \
         INSERT INTO meta VALUES('schema_revision','{}'); CREATE VIEW v AS SELECT 1;",
        bettermemory_core::store::SCHEMA_REVISION + 1
    ))
    .expect("script");
    let deadline = admission::install(&mut conn).expect("install");
    let refusal = match admission::admit(&conn, &deadline) {
        Err(admission::AdmitError::Refused(r)) => r,
        other => panic!("not refused: {other:?}"),
    };
    assert!(refusal.later.is_some());
    let mut context = Context {
        directory: Some(PathBuf::from(OsStr::from_bytes(b"/x\xff"))),
        ..Context::default()
    };
    let checks = check_store(
        &mut context,
        |_| Found::File,
        |_| false,
        |_| None,
        |_| false,
        |p| -> Result<(), OpenFailure> {
            Err(OpenFailure::from(
                StoreError::Admission(refusal),
                p,
                "0.0.0+fixture",
                Said::default(),
            ))
        },
        |()| -> Result<Opened, CheckError> { panic!("refused") },
    )
    .expect("checks");
    let summary = &checks[0].summary;
    assert_eq!(summary.iter().filter(|&&c| c == 0xDCFF).count(), 2);
    assert!(!summary.contains(&u32::from(b'\\')));
    assert_eq!(
        &summary[..4],
        &[u32::from(b'/'), u32::from(b'x'), 0xDCFF, u32::from(b'/')]
    );
}
