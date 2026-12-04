//! Cases a plausible wrong `membership_migrate::Run` fails, each over a
//! native writing store opened as `membership_migrate_run.jsonl`'s cases
//! open theirs: `str()` of NULL read as anything but `None`, a digest
//! blind to a value's type, a move counted once however often it repeats,
//! another machine's prior decisions kept, the newest view chosen by its
//! checkout or by text order, an unresolved checkout chosen, the
//! witnesses counted by their rows, a counter reset by a write, `_event`'s
//! payload passed through `_jsonable`, `_put` or `_event` adding to the
//! model's rows, two negative `seen_order` values compared by magnitude, an
//! empty log's `MAX(seq)` read as anything but 0, and a project whose id is
//! `global` read for `_name("global")`. POSIX only, as the fixture's stores are.

#![cfg(unix)]

mod common;
#[path = "common/membership_model.rs"]
mod membership_model;
#[path = "common/migrate_run.rs"]
mod migrate_run;

use bettermemory_core::membership_migrate::Record;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::membership_binding::MembershipBinding;
use bettermemory_core::unicode::cps;
use common::jsonl;
use common::rows::Replay;
use common::written;
use membership_model::{created, Shared};
use migrate_run::{open, MigrateRun};
use rusqlite::types::Value as Sql;
use serde_json::json;

const FULL: &str = "0123456789abcdef0123456789abcdef01234567";

struct Fixture {
    _at: membership_model::Opened,
    clocks: Shared,
    binding: MembershipBinding,
    run: MigrateRun,
}

fn fixture(name: &str) -> Fixture {
    let header = jsonl("membership_migrate_run.jsonl").remove(0);
    let now = written::instant(header["now"].as_str().expect("now"));
    let (at, store) = created(&header, name);
    let clocks = Shared::new();
    let binding = MembershipBinding::new(store, Box::new(clocks.clone()));
    let run = open(&binding, now);
    Fixture {
        _at: at,
        clocks,
        binding,
        run,
    }
}

impl Fixture {
    fn sql(&self, statement: &str, params: Vec<Sql>) {
        self.binding
            .with_connection(|c| c.execute(statement, rusqlite::params_from_iter(params)))
            .expect("sql");
    }

    fn logged(&self, kind: &str, payload: &str) {
        self.sql(
            "INSERT INTO log(seq, ts, session, kind, payload, prev_mac, mac) \
             SELECT COALESCE(MAX(seq), 0) + 1, 't', NULL, ?, ?, 'p', 'm' FROM log",
            vec![Sql::Text(kind.into()), Sql::Text(payload.into())],
        );
    }

    fn memory(&self, id: &str) {
        self.sql(
            "INSERT INTO memories(id, created, updated, confidence, body, scopes_text, \
             scopes_json, provenance, source) VALUES (?, 'c', 'u', 'high', 'b', 's', '[]', \
             'p', 's')",
            vec![Sql::Text(id.into())],
        );
    }

    /// Log clocks for `writes` membership writes, two each.
    fn clocks(&self, writes: usize) {
        let log: Vec<String> = (0..2 * writes)
            .map(|i| format!("2001-02-03T05:{i:02}:00.111111Z"))
            .collect();
        *self.clocks.0.borrow_mut() = Replay::of(&json!({
            "log_clock": log, "wall_clock": [], "minted": []
        }));
    }

    fn checkout(&self, id: &str, kind: &str) {
        self.sql(
            "INSERT INTO checkouts(id, project, machine, kind, token_status, stamps_json, \
             remotes_json, legacy, retired, registered) VALUES (?, 'P1', 'M1', ?, 'written', \
             '[]', '[]', 0, 0, 'r')",
            vec![Sql::Text(id.into()), Sql::Text(kind.into())],
        );
    }

    fn view(&self, checkout: &str, path: &str, seen: i64) {
        self.sql(
            "INSERT INTO checkout_views(checkout, machine, path, first_seen, last_seen, \
             seen_order) VALUES (?, 'M1', ?, 'f', 'l', ?)",
            vec![
                Sql::Text(checkout.into()),
                Sql::Text(path.into()),
                Sql::Integer(seen),
            ],
        );
    }
}

#[test]
fn a_null_id_keys_the_text_none() {
    let f = fixture("kills-none");
    f.memory("None");
    f.memory("null");
    f.logged("verify", r#"{"verified_head": "beef"}"#);
    let mut records = f.run.unhomed().unwrap_or_else(|_| panic!("unhomed"));
    f.run
        .evidence(&mut records)
        .unwrap_or_else(|_| panic!("evidence"));
    assert_eq!(records[0].id, cps("None"));
    assert_eq!(records[0].strong.iter().next(), Some(&cps("beef")));
    assert!(records[1].strong.is_empty(), "null is not None");
}

#[test]
fn the_digest_tells_types_apart() {
    let f = fixture("kills-digest");
    f.sql("CREATE TABLE loose(x)", vec![]);
    let read = |v: Sql| {
        f.sql("DELETE FROM loose", vec![]);
        f.sql("INSERT INTO loose(x) VALUES (?)", vec![v]);
        f.run.digest("loose").unwrap_or_else(|_| panic!("digest"))
    };
    let all = [
        read(Sql::Integer(1)),
        read(Sql::Real(1.0)),
        read(Sql::Text("1".into())),
        read(Sql::Blob(b"1".to_vec())),
        read(Sql::Real(0.0)),
        read(Sql::Real(-0.0)),
        read(Sql::Null),
        read(Sql::Text("None".into())),
        read(Sql::Integer(1.0f64.to_bits().cast_signed())),
    ];
    for (i, a) in all.iter().enumerate() {
        for b in &all[i + 1..] {
            assert_ne!(a, b);
        }
    }
    assert_eq!(read(Sql::Integer(1)), all[0]);
}

#[test]
fn the_newest_of_two_negative_seen_orders_is_the_lesser_magnitude() {
    let mut f = fixture("kills-negative");
    f.sql(
        "INSERT INTO projects(id, name, folder, boundary, minted) VALUES ('P1', 'a', 0, 0, 'm')",
        vec![],
    );
    f.checkout("K1", "primary");
    f.checkout("K2", "primary");
    f.view("K1", "/n", -5);
    f.view("K2", "/n", -7);
    f.view("K2", "/m", -50);
    f.view("K1", "/m", -7);
    for (path, want) in [("/n", "K1"), ("/m", "K1")] {
        let k = f
            .run
            .known_view(&cps(path))
            .unwrap_or_else(|_| panic!("view"));
        assert_eq!(k.map(|k| k.id), Some(cps(want)), "{path}");
    }
}

#[test]
fn an_empty_log_has_last_seq_zero() {
    let f = fixture("kills-empty-log");
    f.sql("DELETE FROM log", vec![]);
    assert_eq!(f.run.last_seq().ok(), Some(0));
}

#[test]
fn a_project_named_global_is_not_read_for_global() {
    let mut f = fixture("kills-global");
    f.sql(
        "INSERT INTO projects(id, name, folder, boundary, minted) \
         VALUES ('global', 'x', 0, 0, 'm')",
        vec![],
    );
    assert_eq!(f.run.name(&cps("global")).ok(), Some(cps("global")));
}

#[test]
fn a_repeated_move_counts_each_time() {
    let f = fixture("kills-moves");
    for root in ["/a", "/b", "/a", "/b/"] {
        f.logged(
            "memory_put",
            &format!(r#"{{"memory": {{"id": "A", "origin": {{"worktree_root": "{root}"}}}}}}"#),
        );
    }
    let moves = f.run.moves().unwrap_or_else(|_| panic!("moves"));
    let got: Vec<_> = moves.iter().map(|(k, n)| (k.clone(), *n)).collect();
    assert_eq!(
        got,
        vec![((cps("/a"), cps("/b")), 2), ((cps("/b"), cps("/a")), 1)]
    );
}

#[test]
fn another_machines_prior_is_not_kept() {
    let f = fixture("kills-prior");
    f.logged(
        "membership_migrated",
        r#"{"machine": "M2", "roots": [{"path": "/o"}]}"#,
    );
    f.logged(
        "membership_migrated",
        r#"{"machine": "M1", "roots": [{"path": "/m/"}]}"#,
    );
    let prior = f.run.prior().unwrap_or_else(|_| panic!("prior"));
    let keys: Vec<_> = prior.keys().cloned().collect();
    assert_eq!(keys, vec![cps("/m")]);
}

#[test]
fn the_newest_view_is_by_seen_order_and_resolved() {
    let mut f = fixture("kills-views");
    f.sql(
        "INSERT INTO projects(id, name, folder, boundary, minted) VALUES ('P1', 'a', 0, 0, 'm')",
        vec![],
    );
    f.checkout("K1", "primary");
    f.checkout("K2", "primary");
    f.checkout("K3", "unresolved");
    f.view("K1", "/w", 10);
    f.view("K2", "/w", 9);
    f.view("K3", "/w", 11);
    let k = f
        .run
        .known_view(&cps("/w/"))
        .unwrap_or_else(|_| panic!("view"));
    assert_eq!(k.map(|k| k.id), Some(cps("K1")));
}

#[test]
fn the_witness_count_is_the_models() {
    let mut f = fixture("kills-witnesses");
    for (commit, arrival) in [(FULL, 1), ("abcd", 2), (&FULL[..39], 3)] {
        f.sql(
            "INSERT INTO project_witnesses(project, commit_id, arrival, source) \
             VALUES ('P1', ?, ?, 's')",
            vec![Sql::Text(commit.into()), Sql::Integer(arrival)],
        );
    }
    assert_eq!(f.run.count("project_witnesses").ok(), Some(1));
}

#[test]
fn writes_keep_their_counters_and_add_no_model_rows() {
    let mut f = fixture("kills-counters");
    f.clocks(4);
    let rec = |id: &str| {
        Record::new(
            cps(id),
            cps("memory"),
            cps("memories"),
            None,
            vec![],
            vec![],
        )
    };
    f.run
        .home(&rec("M1"), &cps("P1"), None, &cps("live"))
        .unwrap_or_else(|_| panic!("home"));
    f.run
        .home(&rec("M2"), &cps("P1"), None, &cps("live"))
        .unwrap_or_else(|_| panic!("home"));
    let keyed = PyValue::Dict(vec![
        (PyValue::int(10), PyValue::str("a")),
        (PyValue::int(9), PyValue::str("b")),
    ]);
    f.run
        .event(
            "checkout_registered",
            vec![
                ("checkout", PyValue::str("K1")),
                ("rule", PyValue::str("r")),
                ("keyed", keyed),
            ],
        )
        .unwrap_or_else(|_| panic!("event"));
    assert_eq!(migrate_run_tally(&f.run, "migration:live"), 2);
    assert_eq!(f.run.model.rows().len(), 0);
    let payload: String = f
        .binding
        .with_connection(|c| {
            c.query_row(
                "SELECT payload FROM log ORDER BY seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
        })
        .expect("a row");
    assert_eq!(
        payload,
        r#"{"checkout":"K1","keyed":{"9":"b","10":"a"},"rule":"r"}"#
    );
    let mixed = PyValue::Dict(vec![
        (PyValue::int(1), PyValue::str("a")),
        (PyValue::str("b"), PyValue::str("c")),
    ]);
    let refused = f.run.event(
        "checkout_registered",
        vec![
            ("checkout", PyValue::str("K1")),
            ("rule", PyValue::str("r")),
            ("keyed", mixed),
        ],
    );
    assert!(
        matches!(&refused, Err(e) if membership_model::class(e) == "TypeError"),
        "a payload `_jsonable` would mend is refused as the store refuses it"
    );
}

fn migrate_run_tally(run: &MigrateRun, key: &str) -> i64 {
    bettermemory_core::membership_migrate::run::tally(&run.homes_by_rule, key)
}
