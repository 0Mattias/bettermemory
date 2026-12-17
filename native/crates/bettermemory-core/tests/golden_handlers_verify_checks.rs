//! Every case of `handlers_verify_checks.jsonl` (class i, POSIX only)
//! against `handlers::verify::checks`: where the record is read, the
//! unseen attestations, the claims, the stamp's HEAD and whether the
//! stamp homes the record (`respond::home_it`), over the
//! header's tree in memory (`MemFs`), the effects being the generator's
//! stubs (`tests/contract/gen_handlers_verify.py`), their calls compared
//! too.

#![cfg(unix)]

mod common;

use std::cell::{Cell, RefCell};

use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::handlers::verify::checks::{
    refuse_unseen_attestations, verified_head, verify_claims, verify_read_site, Declared,
    OriginFacts, SiteEffects, SURFACE,
};
use bettermemory_core::handlers::verify::respond::home_it;
use bettermemory_core::handlers::verify::{AnchorFacts, Machine, ReadAt, Refused};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use serde_json::{json, Value};

const ROOT: &str = "/scratch-root";
const FILE: &str = "handlers_verify_checks.jsonl";

fn at(v: &Value) -> Option<PyStr> {
    v.as_str().map(|s| cps(&s.replace('@', ROOT)))
}

fn back(p: &[u32]) -> String {
    to_string(p).expect("text").replace(ROOT, "@")
}

fn opt_back(p: Option<&[u32]>) -> Value {
    p.map_or(Value::Null, |p| json!(back(p)))
}

fn list(v: &Value) -> Vec<PyStr> {
    v.as_array()
        .expect("a list")
        .iter()
        .map(|x| at(x).expect("a string"))
        .collect()
}

fn backs(v: &[PyStr]) -> Value {
    Value::Array(v.iter().map(|p| json!(back(p))).collect())
}

fn anchor(v: &Value) -> Option<AnchorFacts> {
    if v.is_null() {
        return None;
    }
    Some(AnchorFacts {
        root: at(&v["root"]),
        convicting: v["convicting"].as_bool().expect("a bool"),
    })
}

fn tree(header: &Value) -> MemFs {
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(ROOT.as_bytes(), Node::Dir);
    let path = |rel: &Value| format!("{ROOT}/{}", rel.as_str().unwrap()).into_bytes();
    for d in header["dirs"].as_array().unwrap() {
        fs.insert(&path(d), Node::Dir);
    }
    for f in header["files"].as_array().unwrap() {
        fs.insert(&path(f), Node::File(b"x\n".to_vec()));
    }
    for l in header["links"].as_array().unwrap() {
        let target = l[1].as_str().unwrap().replace('@', ROOT);
        fs.insert(&path(&l[0]), Node::Link(target.into_bytes()));
    }
    fs
}

fn refused(r: Refused) -> Value {
    match r {
        Refused::ValueError(m) => json!({"refused": back(&m)}),
        Refused::NotPorted => json!("not ported"),
    }
}

/// The answer, the calls and, for `unseen`, whether `record_paths` was
/// read.
fn answer(fs: &MemFs, case: &Value) -> (Value, Value, Option<bool>) {
    let cwd = format!("{ROOT}/tree");
    let m = Machine {
        fs,
        flavour: Flavour::Posix,
        cwd: Some(cwd.as_bytes()),
    };
    let calls = RefCell::new(Vec::new());
    let live = |root: &[u32]| {
        calls.borrow_mut().push(json!(["live", back(root)]));
        case["live"].as_bool().expect("live")
    };
    let mut asked = None;
    let o = match case["f"].as_str().unwrap() {
        "site" => {
            let wt = case["origin"]
                .as_bool()
                .unwrap()
                .then(|| at(&case["wt"]))
                .flatten();
            let site = verify_read_site(
                &m,
                wt.as_deref(),
                SiteEffects {
                    has_home: &mut || {
                        calls.borrow_mut().push(json!(["has_home", "m1"]));
                        case["homed"].as_bool().expect("homed")
                    },
                    request_cwd: &mut || {
                        calls.borrow_mut().push(json!(["request_cwd"]));
                        at(&case["cwd"])
                    },
                    caller_anchoring: &mut || {
                        calls.borrow_mut().push(json!(["caller_anchoring"]));
                        anchor(&case["anchoring"]["anchor"])
                    },
                    for_record: &mut |held: &mut Option<AnchorFacts>, root| {
                        calls
                            .borrow_mut()
                            .push(json!(["for_record", "m1", opt_back(root)]));
                        held.clone()
                    },
                    anchor_root: &|a: &AnchorFacts| a.root.clone(),
                    root_is_live: &mut |root| live(root),
                },
            );
            match site {
                Ok(site) => json!({
                    "origin_root": opt_back(site.origin_root.as_deref()),
                    "anchoring": site.anchoring.is_some(),
                    "anchor": site.anchor.is_some(),
                    "live_root": opt_back(site.live_root.as_deref()),
                }),
                Err(r) => refused(r),
            }
        }
        "unseen" => {
            let paths = (!case["paths"].is_null()).then(|| list(&case["paths"]));
            let a = anchor(&case["anchor"]);
            let origin = at(&case["origin"]);
            let live_root = at(&case["live_root"]);
            let read = Cell::new(false);
            let out = refuse_unseen_attestations(
                &m,
                paths.as_deref(),
                || {
                    read.set(true);
                    list(&case["stored"])
                },
                origin.as_deref(),
                a.as_ref(),
                live_root.as_deref(),
                &mut |entries, how, stored| {
                    calls.borrow_mut().push(match how {
                        // The reference passes `stored=True` with an
                        // anchor alone.
                        ReadAt::Anchor(_) => json!(["anchor", backs(entries), stored]),
                        ReadAt::WorktreeRoot(r) => {
                            json!(["root", opt_back(r), backs(entries), false])
                        }
                    });
                    list(&case["unseen"])
                },
            );
            asked = Some(read.get());
            out.map_or_else(refused, |()| Value::Null)
        }
        "claims" => {
            let claims = (!case["claims"].is_null()).then(|| list(&case["claims"]));
            let origin = at(&case["origin"]);
            let spec = &case["anchor"];
            let declared = (!spec.is_null()).then(|| Declared {
                declared_root: at(&spec["declared_root"]),
                rule: cps(spec["rule"].as_str().expect("a rule")),
            });
            let out = verify_claims(
                claims.as_deref(),
                !case["stored"].as_array().expect("stored").is_empty(),
                origin.as_deref(),
                declared.as_ref(),
                |claims, root, rule| {
                    calls.borrow_mut().push(json!([
                        "validate",
                        backs(claims),
                        opt_back(root),
                        SURFACE,
                        opt_back(rule)
                    ]));
                    match &case["valid"] {
                        Value::Object(o) => Err(Refused::ValueError(cps(o["raise"]
                            .as_str()
                            .expect("a message")))),
                        valid => Ok(list(valid)),
                    }
                },
                || {
                    calls
                        .borrow_mut()
                        .push(json!(["stale", opt_back(origin.as_deref())]));
                    match case["stale"].as_str() {
                        Some(message) => Err(Refused::ValueError(cps(message))),
                        None => Ok(()),
                    }
                },
            );
            match out {
                Ok(Some(stored)) => backs(&stored),
                Ok(None) => Value::Null,
                Err(r) => refused(r),
            }
        }
        "head" => {
            let spec = &case["origin"];
            let wt = at(&spec["wt"]);
            let origin = (!spec.is_null()).then(|| OriginFacts {
                repo: !spec["repo"].is_null(),
                worktree_root: wt.as_deref(),
            });
            let a = anchor(&case["anchor"]);
            let origin_root = at(&case["origin_root"]);
            let for_record = (!case["anchoring"].is_null()).then_some(|id: &[u32]| {
                calls.borrow_mut().push(json!(["for_record", back(id)]));
                anchor(&case["anchoring"]["anchor"])
            });
            let head = verified_head(
                origin,
                &cps("m1"),
                for_record,
                a.as_ref(),
                origin_root.as_deref(),
                live,
                |root| {
                    calls.borrow_mut().push(json!(["head", back(root)]));
                    case["head"].as_str().map(cps)
                },
            );
            opt_back(head.as_deref())
        }
        "home_it" => {
            let spec = &case["anchoring"];
            let live_root = at(&case["live_root"]);
            let mut read = || {
                calls.borrow_mut().push(json!(["caller_root"]));
                at(&spec["caller_root"])
            };
            let caller_root: Option<&mut dyn FnMut() -> Option<PyStr>> = if spec.is_null() {
                None
            } else {
                Some(&mut read)
            };
            match home_it(
                &m,
                !case["anchor"].is_null(),
                caller_root,
                live_root.as_deref(),
            ) {
                Ok(homes) => {
                    calls.borrow_mut().push(json!(["stamp", homes]));
                    Value::Null
                }
                Err(r) => refused(r),
            }
        }
        other => panic!("unknown check {other}"),
    };
    (o, Value::Array(calls.into_inner()), asked)
}

#[test]
fn golden_handlers_verify_checks() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    let count = header["count"].as_u64().expect("a count") as usize;
    let fs = tree(header);
    let mut ledger = Ledger::new("golden_handlers_verify_checks", FILE);
    for (i, case) in lines[1..].iter().enumerate() {
        let (o, calls, asked) = answer(&fs, case);
        let label = format!("line {}", i + 2);
        let same = o == case["o"]
            && calls == case["calls"]
            && asked == case.get("asked").and_then(Value::as_bool);
        assert!(
            !ledger.differs_fatally(&label, same),
            "{label}: got {o} {calls} {asked:?}, reference {} {} {:?}",
            case["o"],
            case["calls"],
            case.get("asked")
        );
    }
    assert_eq!(lines.len() - 1, count);
    assert!(count > 0);
    ledger.finish(count);
}
