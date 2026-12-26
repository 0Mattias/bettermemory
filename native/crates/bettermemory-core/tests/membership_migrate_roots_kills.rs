//! Cases a plausible wrong `membership_migrate::roots` fails, each over a
//! native writing store opened as `membership_migrate_roots.jsonl`'s
//! cases open theirs: an earlier run's missing rule read as anything but
//! `None`, a remote taken while the records hold a commit, a record
//! naming no repository read as blocking the remote (ENG-265 is
//! reproduced: it does not block), a live project carrying no remote
//! counted as a carrier, the held counts sorted by project
//! rather than in the live checkouts' order, an abbreviated id written as
//! a witness, a holder carrying other remotes taken as compatible,
//! citation under another name read as lineage, a `none` decision with
//! a cited holder under the same name not asking, the first and last
//! stamps compared as anything but text, a prior view ordered against
//! this machine's views only, a prior view of a checkout with no views
//! ordered anywhere but 0, an order below `i64::MIN` written, and a
//! local key under the Windows flavour (ENG-124) answered instead of
//! declined.
//! POSIX only, as the fixture's stores are.

#![cfg(unix)]

mod common;
#[path = "common/membership_model.rs"]
mod membership_model;
#[path = "common/migrate_probe.rs"]
mod migrate_probe;
#[path = "common/migrate_roots.rs"]
mod migrate_roots;
#[path = "common/migrate_run.rs"]
mod migrate_run;

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::membership::Error;
use bettermemory_core::membership_migrate::Decision;
use bettermemory_core::unicode::cps;
use common::jsonl;
use common::rows::Replay;
use common::written;
use migrate_probe::{board, open_run, t, Machine, Opened};
use migrate_roots::{gone, roots_op};
use migrate_run::Marks;
use serde_json::{json, Value};

const FULL: &str = "0123456789abcdef0123456789abcdef01234567";
const OTHER: &str = "fedcba9876543210fedcba9876543210fedcba98";
const GH: &str = "https://github.com/acme/";

struct Fx {
    o: Opened,
    machine: Machine,
}

/// A run over the case's live checkouts `(kid, project, path, holds)`,
/// each a repository whose history holds `holds` and whose one remote is
/// the one `extra` gives its project, with the projects `projects` and the
/// `extra` statements written first.
fn fx(name: &str, live: &[(&str, &str, &str, &[&str])], projects: &[&str], extra: &[Value]) -> Fx {
    let mut case = json!({"liveness": {}, "capture": {}, "histories": {}});
    let mut statements: Vec<Value> = projects
        .iter()
        .map(|p| {
            json!([
                "INSERT INTO projects(id, name, merged_into, folder, boundary, minted) \
                    VALUES (?, ?, NULL, 0, 0, 'm')",
                [p, p]
            ])
        })
        .collect();
    for (n, (kid, pid, path, holds)) in live.iter().enumerate() {
        case["liveness"][path] = json!("live");
        case["capture"][path] = json!({"s": "repo", "kind": "primary", "root": path,
            "common": format!("{path}/.git"), "ts": "skipped:policy"});
        let named = extra.iter().find(|e| e[1][0] == **pid);
        if let Some(key) = named.and_then(|e| e[1][1].as_str()) {
            case["capture"][path]["remotes"] = json!([key]);
        }
        case["histories"][format!("{path}/.git")] = json!({"holds": holds});
        statements.push(checkout(kid, pid));
        statements.push(view(kid, "M1", path, 10 + n as i64));
    }
    statements.extend(extra.iter().cloned());
    let header = jsonl("membership_migrate_roots.jsonl").remove(0);
    let mut o = open_run(&header, name, &case);
    let machine = Machine::of(&case, Rc::new(RefCell::new(Vec::new())));
    migrate_run::run(
        &mut o.run,
        &o.binding,
        &json!({"op": "sql", "statements": statements}),
        &mut Marks::default(),
    )
    .expect("sql");
    let stamps: Vec<String> = (0..400)
        .map(|i| format!("2001-02-03T05:{:02}:{:02}.000000Z", i / 60, i % 60))
        .collect();
    *o.clocks.0.borrow_mut() =
        Replay::of(&json!({"log_clock": stamps, "wall_clock": [], "minted": []}));
    Fx { o, machine }
}

fn checkout(kid: &str, pid: &str) -> Value {
    json!([
        "INSERT INTO checkouts(id, project, machine, kind, token_status, stamps_json, \
            remotes_json, legacy, retired, registered) VALUES (?, ?, 'M1', 'primary', \
            'written', '[]', '[]', 0, 0, 'r')",
        [kid, pid]
    ])
}

fn view(kid: &str, machine: &str, path: &str, order: i64) -> Value {
    json!([
        "INSERT INTO checkout_views(checkout, machine, path, first_seen, last_seen, \
            seen_order) VALUES (?, ?, ?, 'f', 'l', ?)",
        [kid, machine, path, order]
    ])
}

fn remote(pid: &str, key: &str) -> Value {
    json!([
        "INSERT INTO project_remotes(project, remote_key) VALUES (?, ?)",
        [pid, key]
    ])
}

fn rec(strong: &[&str], weak: &[&str], repo: Option<&str>) -> Value {
    json!(["f", "l", strong, weak, repo])
}

impl Fx {
    fn op(
        &mut self,
        op: Value,
    ) -> Result<Value, Error<bettermemory_core::store::write::WriteError>> {
        let b = board();
        let at = gone(&b, &self.machine);
        roots_op(&mut self.o.run, &at, &op).expect("a roots op")
    }

    fn gone(&mut self, root: &str, recs: &[Value]) -> Decision {
        self.op(json!({"op": "gone_root", "root": root, "state": "gone", "records": recs}))
            .expect("gone_root");
        self.o.run.decided.get(&cps(root)).expect("decided").clone()
    }

    /// The log rows from `seq` on, as `[kind, payload]`.
    fn rows(&self, seq: i64) -> Vec<(String, Value)> {
        written::log_rows(&self.o.at.file, seq)
            .as_array()
            .expect("rows")
            .iter()
            .map(|r| {
                let payload: Value =
                    serde_json::from_str(r[4].as_str().expect("payload")).expect("json");
                (r[3].as_str().expect("kind").to_owned(), payload)
            })
            .collect()
    }

    fn seq(&self) -> i64 {
        written::last_seq(&self.o.at.file)
    }
}

#[test]
fn an_earlier_runs_missing_rule_reads_none_and_a_live_one_view() {
    let roots = json!({"machine": "M1", "roots": [
        {"path": "/a", "state": "gone", "project": "P1"},
        {"path": "/b", "state": "live", "project": "P1", "checkout": "K5", "rule": "x"},
        {"path": "/c", "state": "gone", "project": "P1", "checkout": 3, "rule": false},
    ]});
    let log = json!([
        "INSERT INTO log(seq, ts, session, kind, payload, prev_mac, mac) \
        SELECT COALESCE(MAX(seq), 0) + 1, 't', NULL, 'membership_migrated', ?, 'p', 'm' \
        FROM log",
        [roots.to_string()]
    ]);
    let mut f = fx("kill-prior", &[], &["P1"], &[log]);
    let d = f.gone("/a", &[]);
    assert_eq!((t(&d.rule), d.checkout), ("None".to_owned(), None));
    let d = f.gone("/b", &[]);
    assert_eq!(
        (t(&d.rule), d.checkout.as_deref().map(t)),
        ("view".to_owned(), Some("K5".to_owned()))
    );
    let d = f.gone("/c", &[]);
    assert_eq!((t(&d.rule), d.checkout), ("False".to_owned(), None));
}

#[test]
fn a_commit_nobody_holds_says_nothing_against_the_remote() {
    let mut f = fx(
        "kill-unheld",
        &[("K1", "P1", "/a", &[])],
        &["P1"],
        &[remote("P1", "github.com/acme/b")],
    );
    let b = format!("{GH}b");
    for (root, strong, weak) in [
        ("/r", &[FULL, "abcd123"][..], &[][..]),
        ("/w", &[][..], &["beef"][..]),
    ] {
        let d = f.gone(root, &[rec(strong, weak, Some(&b))]);
        assert_eq!(
            (t(&d.rule), t(&d.project)),
            ("remote".to_owned(), "P1".to_owned())
        );
    }
}

#[test]
fn a_remote_nobody_carries_leaves_the_commits_as_witnesses() {
    let mut f = fx(
        "kill-refused",
        &[("K1", "P1", "/a", &[])],
        &["P1"],
        &[remote("P1", "github.com/acme/b")],
    );
    let before = f.seq();
    let d = f.gone(
        "/r",
        &[rec(&[FULL, "abcd123"], &[], Some(&format!("{GH}z")))],
    );
    assert_eq!(t(&d.rule), "none");
    assert_ne!(t(&d.project), "P1");
    let witnessed: Vec<Value> = f
        .rows(before)
        .into_iter()
        .filter(|(k, _)| k == "witness_put")
        .map(|(_, p)| p["commit"].clone())
        .collect();
    assert_eq!(witnessed, [json!(FULL)], "the abbreviated id is no witness");
}

#[test]
fn a_cited_commit_of_another_project_is_not_overruled_by_the_remote() {
    let mut f = fx(
        "kill-cited",
        &[("K1", "P1", "/a", &[]), ("K2", "P2", "/b", &["beef"])],
        &["P1", "P2"],
        &[remote("P1", "github.com/acme/b")],
    );
    let b = format!("{GH}b");
    let d = f.gone("/r", &[rec(&[], &["beef"], Some(&b))]);
    assert_eq!(t(&d.rule), "none");
    // The carrier's own is no objection.
    let mut f = fx(
        "kill-cited-own",
        &[("K1", "P1", "/a", &["beef"])],
        &["P1"],
        &[remote("P1", "github.com/acme/b")],
    );
    let d = f.gone("/r", &[rec(&[], &["beef"], Some(&b))]);
    assert_eq!(t(&d.rule), "remote");
}

#[test]
fn a_record_naming_no_repository_does_not_block_the_remote() {
    // ENG-265, reproduced: the record without an origin gives no key and
    // the one key decides.
    let mut f = fx(
        "kill-eng265",
        &[("K1", "P1", "/a", &[])],
        &["P1"],
        &[remote("P1", "github.com/acme/b")],
    );
    let d = f.gone(
        "/r",
        &[rec(&[], &[], None), rec(&[], &[], Some(&format!("{GH}b")))],
    );
    assert_eq!(
        (t(&d.rule), t(&d.project)),
        ("remote".to_owned(), "P1".to_owned())
    );
}

#[test]
fn a_live_project_carrying_no_remote_is_no_carrier() {
    let mut f = fx(
        "kill-carrier",
        &[("K1", "P1", "/a", &[]), ("K2", "P2", "/b", &[])],
        &["P1", "P2"],
        &[remote("P1", "github.com/acme/b")],
    );
    let d = f.gone("/r", &[rec(&[], &[], Some(&format!("{GH}b")))]);
    assert_eq!(
        (t(&d.rule), t(&d.project)),
        ("remote".to_owned(), "P1".to_owned()),
        "P2 carries no remote, so P1 is the one carrier"
    );
}

#[test]
fn a_none_decision_with_a_cited_holder_under_the_same_name_asks() {
    let mut f = fx(
        "kill-none-asks",
        &[
            ("K1", "P1", "/x/app", &[OTHER]),
            ("K2", "P2", "/b", &[OTHER]),
        ],
        &["P1", "P2"],
        &[],
    );
    let d = f.gone("/y/app", &[rec(&[], &[OTHER], None)]);
    assert_eq!(t(&d.rule), "none", "two cited holders decide nothing");
    assert!(d.asks, "a cited holder under the same name asks");
    let held: Vec<(String, i64)> = d.held.iter().map(|(k, n)| (t(k), *n)).collect();
    assert_eq!(held, [("K1".to_owned(), 1), ("K2".to_owned(), 1)]);
}

#[test]
fn the_held_counts_follow_the_live_checkouts_and_the_ambiguous_mint_asks() {
    let mut f = fx(
        "kill-held",
        &[
            ("K1", "P9", "/a", &[FULL]),
            ("K2", "P1", "/b", &[FULL, OTHER]),
        ],
        &["P1", "P9"],
        &[],
    );
    let before = f.seq();
    let d = f.gone("/r", &[rec(&[FULL], &[OTHER], None)]);
    assert_eq!(t(&d.rule), "ambiguous");
    assert!(d.asks);
    let held: Vec<(String, i64)> = d.held.iter().map(|(k, n)| (t(k), *n)).collect();
    assert_eq!(held, [("K1".to_owned(), 1), ("K2".to_owned(), 2)]);
    let minted: Vec<Value> = f
        .rows(before)
        .into_iter()
        .filter(|(k, _)| k == "project_minted")
        .map(|(_, p)| p["provisional"].clone())
        .collect();
    assert_eq!(minted, [json!("ambiguous_lineage")]);
    let d = f.gone("/s", &[rec(&[OTHER], &[], None)]);
    assert_eq!(
        (t(&d.rule), t(&d.project), d.held.len(), d.recorded),
        ("lineage".to_owned(), "P1".to_owned(), 0, 1)
    );
}

#[test]
fn a_holder_carrying_other_remotes_is_not_compatible() {
    let mut f = fx(
        "kill-compatible",
        &[
            ("K1", "P1", "/a", &[FULL]),
            ("K2", "P2", "/b", &[FULL]),
            ("K3", "P3", "/c", &[OTHER]),
        ],
        &["P1", "P2", "P3"],
        &[
            remote("P1", "github.com/acme/one"),
            remote("P2", "github.com/acme/two"),
        ],
    );
    let d = f.gone("/r", &[rec(&[FULL], &[], Some(&format!("{GH}one")))]);
    assert_eq!(
        (t(&d.rule), t(&d.project)),
        ("lineage".to_owned(), "P1".to_owned())
    );
    let d = f.gone("/s", &[rec(&[OTHER], &[], Some(&format!("{GH}one")))]);
    assert_eq!(
        (t(&d.rule), t(&d.project)),
        ("lineage".to_owned(), "P3".to_owned()),
        "no remotes: compatible"
    );
}

#[test]
fn citation_decides_only_under_the_same_name() {
    let mut f = fx(
        "kill-cited",
        &[("K1", "P1", "/x/app", &[OTHER])],
        &["P1"],
        &[],
    );
    let d = f.gone("/y/app", &[rec(&[], &[OTHER], None)]);
    assert_eq!(
        (t(&d.rule), t(&d.project)),
        ("lineage_cited+same_name".to_owned(), "P1".to_owned())
    );
    let d = f.gone("/y/other", &[rec(&[], &[OTHER], None)]);
    assert_eq!(t(&d.rule), "none");
    assert!(!d.asks, "cited under another name asks nothing");
    let held: Vec<(String, i64)> = d.held.iter().map(|(k, n)| (t(k), *n)).collect();
    assert_eq!(held, [("K1".to_owned(), 1)]);
}

#[test]
fn first_and_last_are_compared_as_text() {
    let mut f = fx("kill-stamps", &[], &[], &[]);
    let before = f.seq();
    f.gone(
        "/r",
        &[
            json!(["f9", "l10", [], [], null]),
            json!(["f10", "l9", [], [], null]),
        ],
    );
    let view = f
        .rows(before)
        .into_iter()
        .find(|(k, _)| k == "checkout_view_put")
        .expect("a view")
        .1;
    assert_eq!(view["checkout_view"]["first_seen"], "f10");
    assert_eq!(view["checkout_view"]["last_seen"], "l9");
    let before = f.seq();
    f.gone("/s", &[]);
    let stamp = t(&f.o.run.stamp);
    let view = f
        .rows(before)
        .into_iter()
        .find(|(k, _)| k == "checkout_view_put")
        .expect("a view")
        .1;
    assert_eq!(view["checkout_view"]["first_seen"], json!(stamp));
}

#[test]
fn a_prior_view_is_ordered_before_every_machines_views() {
    let mut f = fx(
        "kill-prior-view",
        &[],
        &["P1"],
        &[
            checkout("K1", "P1"),
            view("K1", "M1", "/v/", 4),
            view("K1", "M2", "/w", -3),
            checkout("K2", "P1"),
            view("K2", "M1", "/z", i64::MIN),
        ],
    );
    let before = f.seq();
    let op = |k: &str, p: &str| json!({"op": "prior_view", "checkout": k, "path": p, "first": "f", "last": "l", "moved": 2});
    f.op(op("K1", "/v")).expect("prior_view");
    assert!(
        f.rows(before).is_empty(),
        "this machine's view normalizes to the path"
    );
    f.op(op("K1", "/w")).expect("prior_view");
    let rows = f.rows(before);
    assert_eq!(rows[0].1["checkout_view"]["seen_order"], -4);
    assert_eq!(rows[1].1["moved_records"], 2);
    match f.op(op("K2", "/y")) {
        Err(Error::Raised(e)) => assert_eq!(e.class, "NotPorted"),
        other => panic!("an order below i64::MIN is declined: {other:?}"),
    }
    assert_eq!(f.rows(before).len(), 2, "the decline writes nothing");
}

#[test]
fn a_prior_view_of_a_checkout_with_no_views_is_ordered_zero() {
    let mut f = fx("kill-unviewed", &[], &["P1"], &[checkout("K1", "P1")]);
    let before = f.seq();
    f.op(json!({"op": "prior_view", "checkout": "K1", "path": "/w", "first": "f", "last": "l", "moved": 1}))
        .expect("prior_view");
    let rows = f.rows(before);
    assert_eq!(rows[0].0, "checkout_view_put");
    assert_eq!(rows[0].1["checkout_view"]["seen_order"], 0);
}

#[test]
fn a_local_key_under_the_windows_flavour_is_declined_and_writes_nothing() {
    use bettermemory_core::fsdata::{Flavour, StdFs};
    use bettermemory_core::membership_migrate::Gone;
    let mut f = fx("kill-windows", &[], &[], &[]);
    let before = f.seq();
    let b = board();
    let at = Gone {
        board: &b,
        machine: &f.machine,
        fs: &StdFs,
        flavour: Flavour::Windows,
        cwd: b"C:\\",
    };
    let recs = [migrate_roots::record(0, &rec(&[], &[], Some("C:\\x")))];
    let got = f.o.run.gone_root(
        &at,
        &cps("C:\\w\\app"),
        &recs,
        &cps("gone"),
        &Default::default(),
        &Default::default(),
    );
    match got {
        Err(Error::Raised(e)) => assert_eq!(e.class, "NotPorted"),
        other => panic!("declined: {other:?}"),
    }
    assert!(f.rows(before).is_empty() && f.o.run.decided.is_empty());
}
