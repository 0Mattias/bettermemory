//! The ops of `membership_migrate_roots.jsonl`
//! (`gen_membership_migrate_run._do_roots`) over a run made as
//! `membership_migrate_probe.jsonl`'s are: `gone_root` with the run's own
//! `_prior()` and `_moves()`, `split_live` with the run's own probe,
//! `apart_root` with its `_decisions()`, and the three writers called alone.

#![allow(dead_code)]

use std::collections::BTreeSet;

use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::membership::Error;
use bettermemory_core::membership_migrate::{
    Decision, Gone, MigrationMachine, ProbeBoard, Record, Run,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::store::membership_binding::MembershipBinding;
use bettermemory_core::store::write::WriteError;
use bettermemory_core::unicode::cps;
use serde_json::{json, Value};

use super::migrate_probe::t;

fn text(v: &Value) -> PyStr {
    cps(v.as_str().expect("a text"))
}

/// A record `[first, last, strong, weak, repo]` as `_Record("R<i>",
/// "memory", "memories", {"repo": repo} or None, first, last)`.
pub fn record(i: usize, spec: &Value) -> Record {
    let origin = spec[4]
        .as_str()
        .map(|repo| vec![(PyValue::str("repo"), PyValue::str(repo))]);
    let mut r = Record::new(
        cps(&format!("R{i}")),
        cps("memory"),
        cps("memories"),
        origin,
        text(&spec[0]),
        text(&spec[1]),
    );
    r.strong = spec[2]
        .as_array()
        .expect("strong")
        .iter()
        .map(text)
        .collect();
    r.weak = spec[3].as_array().expect("weak").iter().map(text).collect();
    r
}

/// `_decision(d)`.
pub fn decision_spec(d: &Decision) -> Value {
    let held: Vec<Value> = d.held.iter().map(|(k, n)| json!([t(k), n])).collect();
    let near: Vec<Value> = d
        .near
        .iter()
        .map(|(k, keys)| json!([t(k), keys.iter().map(|x| t(x)).collect::<Vec<_>>()]))
        .collect();
    json!([
        t(&d.path),
        t(&d.state),
        t(&d.project),
        d.checkout.as_deref().map(t),
        t(&d.rule),
        d.recorded,
        held,
        d.asks,
        near,
        d.apart,
    ])
}

/// What `_gone_root` reads of the machine here: the real file system,
/// which only the `carrier` case's local keys read, each under a
/// top-level folder no host has.
pub fn gone<'a>(
    board: &'a ProbeBoard,
    machine: &'a dyn MigrationMachine<WriteError>,
) -> Gone<'a, StdFs, WriteError> {
    Gone {
        board,
        machine,
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: b"/",
    }
}

/// One of the six ops, None for another.
pub fn roots_op(
    r: &mut Run<MembershipBinding>,
    at: &Gone<'_, StdFs, WriteError>,
    op: &Value,
) -> Option<Result<Value, Error<WriteError>>> {
    let s = |k: &str| text(&op[k]);
    let records = || -> Vec<Record> {
        let given = op["records"].as_array().expect("records");
        given
            .iter()
            .enumerate()
            .map(|(i, x)| record(i, x))
            .collect()
    };
    Some(match op["op"].as_str().expect("op") {
        "gone_root" => (|| {
            let recs = records();
            let prior = r.prior()?;
            let moves = r.moves()?;
            let root = s("root");
            r.gone_root(at, &root, &recs, &s("state"), &prior, &moves)?;
            Ok(decision_spec(r.decided.get(&root).expect("decided")))
        })(),
        "split_live" => (|| {
            let ids = |recs: &[Record]| recs.iter().map(|x| t(&x.id)).collect::<Vec<_>>();
            r.probe(at.board, at.machine, &s("root"), true)?;
            let (here, apart) = r.split_live(at, &s("root"), &records())?;
            let groups = r.groups(at, &s("root"), &apart)?;
            let groups: Vec<_> = groups.iter().map(|g| ids(g)).collect();
            Ok(json!([ids(&here), groups]))
        })(),
        "apart_root" => (|| {
            let besides = op["besides"].as_str().map(cps);
            let decisions = r.decisions()?;
            let d = r.apart_root(at, &s("root"), &records(), besides.as_deref(), &decisions)?;
            Ok(decision_spec(&d))
        })(),
        "mint" => {
            let provisional = op["provisional"].as_str().map(cps);
            let reason = op["reason"].as_str().expect("a reason");
            r.mint(&s("name"), reason, provisional)
                .map(|p| json!(t(&p)))
        }
        "legacy_checkout" => {
            let remotes: BTreeSet<PyStr> = op["remotes"]
                .as_array()
                .expect("remotes")
                .iter()
                .map(text)
                .collect();
            r.legacy_checkout(
                &s("project"),
                &s("path"),
                &s("rule"),
                &remotes,
                &s("first"),
                &s("last"),
                op["beneath"].as_bool().unwrap_or(false),
            )
            .map(|k| json!(t(&k)))
        }
        "prior_view" => {
            let moved = i128::from(op["moved"].as_i64().expect("moved"));
            r.prior_view(&s("checkout"), &s("path"), &s("first"), &s("last"), moved)
                .map(|()| Value::Null)
        }
        _ => return None,
    })
}
