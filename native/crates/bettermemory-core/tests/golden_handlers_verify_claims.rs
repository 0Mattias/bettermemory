//! Every case of `handlers_verify_claims.jsonl`: `bound::verify_claims`,
//! `_verify_claims` over a tree, with the header's files in memory
//! (`MemFs`, POSIX flavour) and each file's module read replayed from
//! the reference's by the text's digest. POSIX only, as the fixture is;
//! `handlers_verify_gates_not_posix.rs` records the gap elsewhere. With
//! no working directory a relative root is read as no tree; under the
//! Windows flavour a case that reads a tree declines.

#![cfg(unix)]

mod common;

use bettermemory_core::fsdata::{Flavour, MemFs};
use bettermemory_core::handlers::verify::bound::{verify_claims, ClaimsStopped};
use bettermemory_core::handlers::verify::{Machine, Refused};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verify_anchoring::anchor::ClaimAnchor;
use common::claims_oracle::Replay;
use common::parity::Ledger;
use common::symbols::mem_tree;
use serde_json::{json, Value};

const FILE: &str = "handlers_verify_claims.jsonl";
/// The case's directory, which no message holds otherwise.
const HERE: &str = "/bm-scratch-here";

fn list(v: &Value) -> Vec<PyStr> {
    let rows = v.as_array().expect("a list");
    rows.iter().map(|x| cps(x.as_str().unwrap())).collect()
}

/// A root spelled with `@` for the case's directory.
fn root(v: &Value) -> Option<String> {
    v.as_str().map(|s| match s.strip_prefix('@') {
        Some(rest) => format!("{HERE}{rest}"),
        None => s.to_owned(),
    })
}

fn answer(
    fs: &MemFs,
    case: &Value,
    flavour: Flavour,
    cwd: Option<&[u8]>,
) -> Result<Value, ClaimsStopped> {
    let m = Machine { fs, flavour, cwd };
    let modules = Replay::of(case);
    let claims = (!case["claims"].is_null()).then(|| list(&case["claims"]));
    let stored = list(&case["stored"]);
    let origin = root(&case["origin"]).map(|r| cps(&r));
    let anchor = (!case["anchor"].is_null()).then(|| {
        let rule = case["anchor"][1].as_str().expect("a rule");
        ClaimAnchor::new(root(&case["anchor"][0]), rule)
    });
    let got = verify_claims(
        &m,
        &modules,
        claims.as_deref(),
        &stored,
        origin.as_deref(),
        anchor.as_ref(),
    );
    assert_eq!(*modules.misses.borrow(), 0, "a text no file holds");
    got.map(|claims| match claims {
        None => Value::Null,
        Some(claims) => claims.iter().map(|c| to_string(c).unwrap()).collect(),
    })
}

fn spelled(got: &Result<Value, ClaimsStopped>) -> Value {
    match got {
        Ok(claims) => json!({ "ok": claims }),
        Err(ClaimsStopped::Refused(Refused::ValueError(m))) => {
            // A message holding a backslash is its code points, as the
            // generator writes it.
            let said = to_string(m).expect("a message").replace(HERE, "@");
            if said.contains('\\') {
                json!({"err": { "$cps": cps(&said) }})
            } else {
                json!({ "err": said })
            }
        }
        Err(other) => json!({"stopped": format!("{other:?}")}),
    }
}

#[test]
fn golden_handlers_verify_claims() {
    let lines = common::jsonl(FILE);
    let count = lines[0]["cases"].as_u64().expect("a count") as usize;
    let fs = mem_tree(&lines[0], HERE);
    let mut ledger = Ledger::new("golden_handlers_verify_claims", FILE);
    for (i, case) in lines[1..].iter().enumerate() {
        let label = format!("line {}", i + 2);
        let o = spelled(&answer(&fs, case, Flavour::Posix, Some(HERE.as_bytes())));
        let same = o == case["o"];
        assert!(
            !ledger.differs_fatally(&label, same),
            "{label}: got {o}, reference {}",
            case["o"]
        );
    }
    assert_eq!(lines.len() - 1, count);
    assert!(count > 0);
    ledger.finish(count);
}

/// Whether the case names its tree by a relative root.
fn relative(case: &Value) -> bool {
    let spelled = |v: &Value| v.as_str().is_some_and(|s| !s.starts_with('@'));
    spelled(&case["origin"]) || spelled(&case["anchor"][0])
}

#[test]
fn a_relative_root_is_no_tree_where_the_working_directory_is_gone() {
    let lines = common::jsonl(FILE);
    let fs = mem_tree(&lines[0], HERE);
    let mut moved = 0;
    for case in &lines[1..] {
        let o = spelled(&answer(&fs, case, Flavour::Posix, None));
        if !relative(case) {
            assert_eq!(o, case["o"], "an absolute root reads as it did");
            continue;
        }
        moved += 1;
        if case["claims"].is_null() {
            // The stored claims are not read: the tree is not visible.
            assert_eq!(o, json!({ "ok": null }));
        } else {
            let said = o["err"].as_str().expect("a refusal");
            assert!(said.starts_with("claims cannot be checked: the origin worktree 'pkg'"));
        }
    }
    assert!(moved >= 2);
}

#[test]
fn the_windows_flavour_declines_where_a_tree_is_read() {
    let lines = common::jsonl(FILE);
    let fs = mem_tree(&lines[0], HERE);
    let (mut declined, mut same) = (0, 0);
    for case in &lines[1..] {
        let got = answer(&fs, case, Flavour::Windows, Some(HERE.as_bytes()));
        if got == Err(ClaimsStopped::Refused(Refused::NotPorted)) {
            declined += 1;
        } else {
            assert_eq!(spelled(&got), case["o"]);
            same += 1;
        }
    }
    assert!(declined > 0 && same > 0);
}
