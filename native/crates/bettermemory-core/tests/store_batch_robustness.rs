//! The record writers inside a batch and the bound store's alias log
//! under load: batches joined to `JOINED_LIMIT` deep, each putting a
//! record, commit every level; ten thousand writers in one batch take
//! time linear in their number; the alias rule's memo of a store is
//! forgotten when the store drops without a close, kept while the store
//! moves from one binding to the next, and never read by a store opened
//! after it, which takes a new memo identity; and the log read the rule
//! takes from the bound store is linear in the rows it reads, inside a
//! held batch as outside one. Two stores of different ids in one process
//! keep the declared rule's marks apart. POSIX only, as the alias fixture
//! `seeded` reads is; `store_batch_not_posix.rs` records the gap.

#![cfg(unix)]

#[path = "common/membership_alias.rs"]
mod alias;
mod common;
mod timing;

use std::cell::Cell;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use bettermemory_core::datetime::DateTime;
use bettermemory_core::membership::{Error, LivenessSeam, Membership, MembershipStore, Options};
use bettermemory_core::membership_alias::{self as ma, AliasLog};
use bettermemory_core::membership_records::records::{Checkout, View};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::records::Memory;
use bettermemory_core::store::create;
use bettermemory_core::store::membership_binding::{MembershipBinding, JOINED_LIMIT};
use bettermemory_core::store::open::{open_for_writing, WritableStore};
use bettermemory_core::store::tx::Parts;
use bettermemory_core::store::write::WriteError;
use bettermemory_core::store::writers::{Put, RecordWriteError, Verify, WriteArgs};
use bettermemory_core::unicode::cps;
use common::created::{fixed, fixture};
use common::membership_rows::{dec, field, lines};
use common::opened;
use common::stores::scratch;
use common::written::{self, instant, ulid};

fn clock() -> create::Fixed {
    written::clock(&[instant("2001-02-03T06:00:00.000001Z")])
}

/// The fixed clock with a counted mint, so each `write` takes an id of
/// its own.
struct Counted(create::Fixed, u64);

impl create::Provider for Counted {
    fn store_id(&mut self) -> std::io::Result<String> {
        self.0.store_id()
    }
    fn key(&mut self) -> std::io::Result<bettermemory_core::log::Key> {
        self.0.key()
    }
    fn membership_store_id(&mut self) -> std::io::Result<String> {
        self.0.membership_store_id()
    }
    fn now(&mut self) -> std::io::Result<DateTime> {
        self.0.now()
    }
    fn engine_version(&self) -> String {
        self.0.engine_version()
    }
    fn ulid(&mut self) -> std::io::Result<String> {
        self.1 += 1;
        Ok(ulid(self.1, "01W"))
    }
}

fn made(root: &Path) -> PathBuf {
    let c = root.join("c");
    create::create(&c, &c.join("keys"), &mut fixed(&fixture())).expect("create");
    c
}

/// A store as `made` makes it, under another store id.
fn made_as(root: &Path, store_id: &str) -> PathBuf {
    let c = root.join("c");
    let mut provider = fixed(&fixture());
    provider.store_id = store_id.to_owned();
    create::create(&c, &c.join("keys"), &mut provider).expect("create");
    c
}

fn open(c: &Path) -> WritableStore {
    open_for_writing(
        &c.join("memory.sqlite"),
        &c.join("keys"),
        &opened::engine_provider(),
    )
    .expect("open")
}

fn bind(c: &Path) -> MembershipBinding {
    MembershipBinding::new(open(c), Box::new(clock()))
}

fn rec(n: u64) -> Memory {
    let p = written::memory_payload(&ulid(n, "01J"), &format!("record {n}"), &["global"], &[]);
    Memory::from_payload(p.get("memory").expect("memory")).expect("valid")
}

fn put() -> Put<'static> {
    Put {
        session: Some("load"),
        ..Put::default()
    }
}

fn parts(b: MembershipBinding) -> Parts {
    b.into_parts().ok().expect("the last handle, no batch held")
}

fn records(c: &Path) -> i64 {
    rusqlite::Connection::open_with_flags(
        c.join("memory.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("read")
    .query_row("SELECT count(*) FROM memories", [], |r| r.get(0))
    .expect("count")
}

fn verified(c: &Path) {
    let id = common::stores::store_id();
    let (status, _) = written::native_verify(c, &id);
    assert_eq!(status, "ok");
}

/// Batches joined `depth..JOINED_LIMIT`, each level putting a record.
fn level(b: &MembershipBinding, depth: usize, ran: &Cell<usize>) -> Result<(), RecordWriteError> {
    b.batch_with(&mut || {
        ran.set(ran.get() + 1);
        let m = rec(1000 + depth as u64);
        b.in_transaction(
            |tx| tx.put_memory(&m, put()),
            |s, p| s.put_memory(p, &m, put()).map(|d| (d.value, d.committed)),
        )?;
        if depth + 1 < JOINED_LIMIT {
            level(b, depth + 1, ran)?;
        }
        Ok(())
    })
}

#[test]
fn batches_joined_to_the_limit_commit_every_level() {
    let dir = scratch("batch-joined-writers");
    let c = made(&dir.0);
    let b = bind(&c);
    let before = records(&c);
    let ran = Cell::new(0);
    level(&b, 0, &ran).expect("every level within the limit");
    assert_eq!(ran.get(), JOINED_LIMIT);
    parts(b).store.close().expect("close");
    assert_eq!(records(&c) - before, JOINED_LIMIT as i64);
    verified(&c);
}

/// `rounds` times a record written, one put and the put one marked
/// verified, in one batch: three times `rounds` writers, none naming a
/// returned mark. Returns the time of the batch alone.
fn writers(root: &Path, rounds: u64) -> std::time::Duration {
    let _ = std::fs::remove_dir_all(root);
    let c = made(root);
    let mut store = open(&c);
    let mut clock = Counted(clock(), 0);
    let scopes = PyValue::List(vec![PyValue::str("global")]);
    let took = timing::once(|| {
        store
            .batch(&mut clock, None, |tx| {
                for n in 1..=rounds {
                    let content = PyValue::str(&format!("written {n}"));
                    tx.write(WriteArgs {
                        content: &content,
                        scopes: &scopes,
                        confidence: None,
                        source: None,
                        origin: None,
                        category: None,
                        claims: None,
                        links: None,
                        actor: None,
                        session: Some("load"),
                        home: None,
                        standing: None,
                    })?;
                    tx.put_memory(&rec(n), put())?;
                    tx.mark_verified(&ulid(n, "01J"), Verify::default())?;
                }
                Ok::<_, RecordWriteError>(())
            })
            .expect("the batch")
    });
    store.close().expect("close");
    assert_eq!(records(&c), 2 * rounds as i64);
    took
}

#[test]
fn ten_thousand_writers_in_one_batch_take_linear_time() {
    let dir = scratch("batch-many-writers");
    let (small, large) = (dir.0.join("small"), dir.0.join("large"));
    timing::grows_within(
        "ten thousand writers in one batch",
        timing::TENFOLD,
        &mut || writers(&small, 334),
        &mut || writers(&large, 3_340),
    );
    verified(&large.join("c"));
}

type Model = Membership<MembershipBinding>;

fn model(b: &MembershipBinding) -> Model {
    let dt = DateTime::from_isoformat(&cps("2026-03-04T05:06:07+00:00")).expect("a datetime");
    Membership::new(
        b.clone(),
        cps("M1"),
        Options {
            liveness: LivenessSeam::Default {
                one: Box::new(|_: &Checkout, _: &View| cps("live")),
                many: Box::new(|views: &[(&Checkout, &View)]| vec![None; views.len()]),
            },
            token_writer: None,
            now: Box::new(move || dt),
            session: None,
        },
    )
}

/// A project minted and a checkout of it with one remote, as the alias
/// fixture's header holds the checkout row.
fn seeded(b: &MembershipBinding) {
    let header = lines("membership_alias_store.jsonl").swap_remove(0);
    let row = dec(field(&header, "checkout"));
    let s = cps("s1");
    let minted = PyValue::Dict(vec![(PyValue::str("project"), PyValue::str("P1"))]);
    b.record_membership(&cps("project_minted"), &minted, Some(&s))
        .expect("minted");
    b.put_membership(&cps("checkout"), &row, Some(&s))
        .expect("checkout");
}

fn first(b: &MembershipBinding) -> Result<(), Error<WriteError>> {
    let found = model(b).first_remotes(&cps("P1"))?;
    assert!(found.is_some(), "the project's first remotes");
    Ok(())
}

fn kept(b_memo: u64, b: &MembershipBinding) -> bool {
    ma::first_kept(b_memo, &b.store_id(), &cps("P1")).is_some()
}

#[test]
fn the_memo_follows_the_open_store() {
    let _turn = alias::serial();
    ma::clear();
    let dir = scratch("batch-memo");
    let c = made(&dir.0);
    let b = bind(&c);
    seeded(&b);
    first(&b).expect("first remotes");
    let memo = b.memo_id();
    assert!(kept(memo, &b), "the read is kept for the open store");

    // The store moves to a new binding: the same open store, the same memo.
    let Parts { store, provider } = parts(b);
    let b = MembershipBinding::new(store, provider);
    assert_eq!(b.memo_id(), memo);
    assert!(kept(memo, &b), "kept across bindings of one open store");

    // Dropped without a close: its memo is forgotten.
    let store_id = b.store_id();
    drop(parts(b));
    assert!(
        ma::first_kept(memo, &store_id, &cps("P1")).is_none(),
        "a dropped store's memo was kept"
    );

    // A store opened after it, of the same file and store id, takes a new
    // identity and reads nothing the dropped one kept.
    let again = bind(&c);
    assert!(again.memo_id() > memo, "a memo identity is never reused");
    assert_eq!(again.store_id(), store_id);
    assert!(!kept(again.memo_id(), &again));
    first(&again).expect("first remotes again");
    assert!(kept(again.memo_id(), &again));
    parts(again).store.close().expect("close");
    ma::clear();
}

/// The time of one read of every `project_minted` row from the bound
/// store, `rows` of them, inside a held batch where `held`.
fn log_read(root: &Path, rows: usize, held: bool) -> std::time::Duration {
    let _ = std::fs::remove_dir_all(root);
    let c = made(root);
    let b = bind(&c);
    let s = cps("s1");
    b.batch_with(&mut || {
        for n in 0..rows {
            let minted = PyValue::Dict(vec![(
                PyValue::str("project"),
                PyValue::str(&format!("P{n}")),
            )]);
            b.record_membership(&cps("project_minted"), &minted, Some(&s))?;
        }
        Ok::<_, Error<WriteError>>(())
    })
    .expect("the rows");
    let read = || {
        let mut seen = 0;
        AliasLog::membership_log_since(&b, &["project_minted"], 0, &mut |_| {
            seen += 1;
            ControlFlow::Continue(())
        })
        .expect("the read");
        assert_eq!(seen, rows);
    };
    let took = if held {
        let took = Cell::new(std::time::Duration::ZERO);
        b.batch_with(&mut || {
            assert!(b.in_batch(), "a held batch");
            took.set(timing::once(read));
            Ok::<_, Error<WriteError>>(())
        })
        .expect("the held read");
        took.get()
    } else {
        timing::once(read)
    };
    parts(b).store.close().expect("close");
    took
}

#[test]
fn the_alias_log_read_is_linear_in_its_rows() {
    let dir = scratch("batch-alias-log");
    for held in [false, true] {
        let (small, large) = (dir.0.join("small"), dir.0.join("large"));
        timing::grows_within(
            if held {
                "the alias log read inside a batch"
            } else {
                "the alias log read"
            },
            timing::TENFOLD,
            &mut || log_read(&small, 400, held),
            &mut || log_read(&large, 4_000, held),
        );
    }
}

/// `_declared` over `b` for project P1 asked about P2, with one clone K3
/// of P1.
fn declared(b: &MembershipBinding) -> bool {
    let header = lines("membership_alias_store.jsonl").swap_remove(0);
    let pair = PyValue::List(vec![PyValue::str("K3"), PyValue::str("P1")]);
    let clone = alias::clone_of(field(&header, "checkout"), &pair);
    model(b)
        .declared(&cps("P1"), &cps("P2"), &[clone], &[])
        .expect("declared")
}

#[test]
fn two_stores_keep_their_declared_marks_apart() {
    let _turn = alias::serial();
    ma::clear();
    let dir = scratch("batch-two-stores");
    let (one, other) = (
        made(&dir.0.join("one")),
        made_as(&dir.0.join("other"), &"f".repeat(32)),
    );
    let (a, b) = (bind(&one), bind(&other));
    assert_ne!(a.store_id(), b.store_id(), "two store ids");
    let joined = PyValue::Dict(vec![
        (PyValue::str("checkout"), PyValue::str("K3")),
        (PyValue::str("principal"), PyValue::str("declaration:me")),
        (PyValue::str("project"), PyValue::str("P1")),
    ]);
    a.record_membership(&cps("resolution_joined"), &joined, Some(&cps("s1")))
        .expect("joined");
    assert!(declared(&a), "the declaration holds in the first store");
    assert!(ma::declared_kept(&a.store_id(), &cps("P1"), &cps("P2")));
    // The second store holds no declaration: nothing is kept for it, and
    // the rule reads its own log.
    assert!(!ma::declared_kept(&b.store_id(), &cps("P1"), &cps("P2")));
    assert!(!declared(&b), "no declaration in the second store");
    assert!(!ma::declared_kept(&b.store_id(), &cps("P1"), &cps("P2")));
    assert!(ma::declared_kept(&a.store_id(), &cps("P1"), &cps("P2")));
    parts(a).store.close().expect("close");
    parts(b).store.close().expect("close");
    ma::clear();
}
