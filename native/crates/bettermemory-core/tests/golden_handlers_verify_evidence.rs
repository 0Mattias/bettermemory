//! Every case of `handlers_verify_evidence.jsonl` (POSIX only) against
//! `handlers::verify::bound::refuse_evidence_free`: the scratch tree
//! rebuilt from the first row, the gate's root test and drift read over
//! `anchor_host::HostDrift` with `StdFs`, `HOME` the row's, the working
//! directory the tree's root (the process's too, while the test runs)
//! and a fresh skip memo. The same rows under the Windows flavour decline
//! wherever the gate reads.
//!
//! Every case of `handlers_verify_unseen.jsonl` against
//! `bound::refuse_unseen` the same way.
#![cfg(unix)]

mod common;

use bettermemory_core::anchor_host::HostDrift;
use bettermemory_core::attestation_paths::{Kind, Paths, Raised};
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::gitfile_rule::discovery::Rule;
use bettermemory_core::gitfile_rule::follow::NoRecords;
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::githead::discovery::Env;
use bettermemory_core::handlers::verify::bound::{
    refuse_evidence_free, refuse_unseen, HostStopped,
};
use bettermemory_core::handlers::verify::handler::Evidence;
use bettermemory_core::handlers::verify::{Machine, Refused};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::to_string;
use bettermemory_core::verify_anchoring::anchor::ClaimAnchor;
use bettermemory_core::verify_anchoring::detect::DriftError;
use bettermemory_core::verify_anchoring::skip::SkipMemo;
use common::anchor_host::{class, cps, nobody, world, NoPaths, GIT};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "handlers_verify_evidence.jsonl";

type Std<'a> = HostDrift<'a, StdFs, StdFs, NoRecords>;

/// `call` over the host of a row: the disk, `HOME` the row's, the
/// working directory the tree's root, a fresh skip memo.
fn hosted(
    row: &Value,
    root: &str,
    flavour: Flavour,
    call: impl FnOnce(&Machine<'_, StdFs>, &mut Std<'_>) -> Result<(), HostStopped>,
) -> Result<(), HostStopped> {
    let at = |s: &str| s.replace('@', root);
    let ctx = Ctx {
        fs: &StdFs,
        flavour,
        cwd: root.as_bytes(),
    };
    let rule = Rule {
        ctx: &ctx,
        answers: &StdFs,
        records: &NoRecords,
        env: None,
        git: &GIT,
    };
    let env = Env::default();
    let home = cps(&at(row["home"].as_str().expect("home")));
    let mut memo = SkipMemo::new();
    let mut drift = HostDrift::new(
        &rule,
        &env,
        Some(&home),
        &nobody,
        root.as_bytes(),
        &mut memo,
        &NoPaths,
    );
    let m = Machine {
        fs: &StdFs,
        flavour,
        cwd: Some(root.as_bytes()),
    };
    call(&m, &mut drift)
}

fn anchor_of(row: &Value, root: &str) -> Option<ClaimAnchor> {
    row.get("anchor").map(|a| {
        ClaimAnchor::new(
            a[0].as_str().map(|s| s.replace('@', root)),
            a[1].as_str().expect("a rule"),
        )
    })
}

fn placed(row: &Value, key: &str, root: &str) -> Option<PyStr> {
    row.get(key)
        .map(|v| cps(&v.as_str().expect("a text").replace('@', root)))
}

fn gate(row: &Value, root: &str, flavour: Flavour) -> Result<(), HostStopped> {
    let anchor = anchor_of(row, root);
    let origin = placed(row, "origin", root);
    let flag = |i: usize| row["flags"][i].as_bool().expect("a flag");
    hosted(row, root, flavour, |m, drift| {
        refuse_evidence_free(
            m,
            drift,
            &cps(row["id"].as_str().expect("id")),
            &placed(row, "body", root).expect("body"),
            origin.as_deref(),
            Evidence {
                attests_paths: flag(0),
                attests_absence: flag(1),
                declares_claims: flag(2),
            },
            anchor.as_ref(),
        )
    })
}

fn texts(list: &Value, root: &str) -> Vec<PyStr> {
    list.as_array()
        .expect("a list")
        .iter()
        .map(|p| cps(&p.as_str().expect("a path").replace('@', root)))
        .collect()
}

/// `record_paths(snapshot)`: the targets that are not None where the
/// record holds targets, else its legacy list.
fn record_paths(row: &Value, root: &str) -> Paths {
    match row.get("targets") {
        Some(targets) => Paths {
            kind: Kind::Literal,
            items: targets
                .as_array()
                .expect("targets")
                .iter()
                .filter(|pair| !pair[1].is_null())
                .map(|pair| cps(&pair[1].as_str().expect("a target").replace('@', root)))
                .collect(),
        },
        None => Paths {
            kind: Kind::Reference,
            items: texts(&row["stored"], root),
        },
    }
}

fn unseen(row: &Value, root: &str, flavour: Flavour) -> Result<(), HostStopped> {
    let anchor = anchor_of(row, root);
    let (origin, live) = (placed(row, "origin", root), placed(row, "live", root));
    let passed = (!row["paths"].is_null()).then(|| texts(&row["paths"], root));
    let stored = record_paths(row, root);
    hosted(row, root, flavour, |m, drift| {
        refuse_unseen(
            m,
            drift,
            passed.as_deref(),
            &stored,
            origin.as_deref(),
            anchor.as_ref(),
            live.as_deref(),
        )
    })
}

fn spelled(got: &Result<(), HostStopped>, root: &str) -> Value {
    match got {
        Ok(()) => json!({ "ok": null }),
        Err(HostStopped::Refused(Refused::ValueError(m))) => {
            json!({"err": to_string(m).expect("a text").replace(root, "@")})
        }
        Err(HostStopped::Refused(Refused::NotPorted)) => json!({"raised": "NotPorted"}),
        Err(HostStopped::Drift(e)) => json!({ "raised": class(e) }),
    }
}

/// Under the Windows flavour a gate never refuses: it lets the stamp go
/// on where it reads nothing (evidence named, nothing cited or passed, or
/// a POSIX root that `ntpath` joins nothing under) and declines at its
/// first read everywhere else.
fn windows(rows: &[Value], root: &str, gate: fn(&Value, &str, Flavour) -> Result<(), HostStopped>) {
    use bettermemory_core::verify_candidates::scan::ScanError;
    let (mut declined, mut answered) = (0, 0);
    for row in rows {
        match gate(row, root, Flavour::Windows) {
            Ok(()) => answered += 1,
            Err(
                HostStopped::Refused(Refused::NotPorted)
                | HostStopped::Drift(
                    DriftError::Raised(Raised::NotPorted) | DriftError::Scan(ScanError::NotPorted),
                ),
            ) => declined += 1,
            Err(other) => panic!("{other:?}: {row}"),
        }
    }
    assert!(declined > 0 && answered > 0);
}

/// The rows of one file against one gate; what the reference answered
/// each, in order.
fn every(
    test: &str,
    file: &str,
    root: &str,
    gate: fn(&Value, &str, Flavour) -> Result<(), HostStopped>,
) -> Vec<Value> {
    let lines = common::jsonl(file);
    let rows = &lines[2..];
    assert_eq!(lines[0]["cases"].as_u64().unwrap() as usize, rows.len() + 1);
    let mut ledger = Ledger::new(test, file);
    for (i, row) in rows.iter().enumerate() {
        let label = format!("line {}", i + 3);
        let o = spelled(&gate(row, root, Flavour::Posix), root);
        assert!(
            !ledger.differs_fatally(&label, o == row["o"]),
            "{label}: got {o}, reference {}",
            row["o"]
        );
    }
    ledger.finish(rows.len());
    windows(rows, root, gate);
    rows.iter().map(|r| r["o"].clone()).collect()
}

/// One test, so that the process's working directory is the tree's root
/// while the gates read, as the reference's was: a relative root is read
/// under it. Both files hold the same tree.
#[test]
fn golden_handlers_verify_host_gates() {
    const UNSEEN: &str = "handlers_verify_unseen.jsonl";
    let tree = common::jsonl(FILE)[1].clone();
    assert_eq!(tree["k"], "tree");
    assert_eq!(common::jsonl(UNSEEN)[1], tree);
    let w = world(&tree["t"], "gates");
    let before = std::env::current_dir().expect("a working directory");
    std::env::set_current_dir(&w.root).expect("the tree's root");

    let outs = every("golden_handlers_verify_evidence", FILE, &w.root, gate);
    let texts: Vec<&str> = outs.iter().filter_map(|o| o["err"].as_str()).collect();
    assert!(!texts.is_empty() && texts.len() < outs.len());
    assert!(texts.iter().any(|m| m.contains(" more. ")));

    let outs = every("golden_handlers_verify_unseen", UNSEEN, &w.root, unseen);
    let texts: Vec<&str> = outs.iter().filter_map(|o| o["err"].as_str()).collect();
    let stored = texts
        .iter()
        .filter(|m| m.contains(" stored path(s) "))
        .count();
    // A home nobody has is a path that is not there, not an error.
    assert!(outs.iter().all(|o| o.get("raised").is_none()));
    assert!(stored > 0 && texts.len() > stored);
    assert!(texts.len() < outs.len());

    std::env::set_current_dir(before).expect("the directory before");
}
