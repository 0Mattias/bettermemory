//! Every case of `membership_anchoring.jsonl` (not gated): the native
//! `Anchoring` over `membership::anchoring::ModelView`, the model itself
//! over the generator's recording store, against the reference's
//! `Anchoring` over its `Membership`. The path rules, `expanduser` and
//! `holds_commit` are the stand-ins of `gen_verify_anchoring_anchor`.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::fsdata::PyErr;
use bettermemory_core::gitfile_rule::hostpath::text::Process;
use bettermemory_core::membership::anchoring::{settle, ModelView};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::store::caller::Resolution;
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verify_anchoring::anchor::{
    AnchorPaths, Anchoring, CallerView, ClaimAnchor, HoldsFn,
};
use common::membership_core::{raised, tables_of};
use common::membership_rows::{enc, field, lines, list, name, same};
use common::membership_views::Run;
use common::parity::Ledger;

type Log = Rc<RefCell<Vec<PyValue>>>;

struct Cwd;

impl Process for Cwd {
    fn getcwd(&self) -> Result<PyStr, PyErr> {
        Ok(cps("/cwd"))
    }
}

fn s(t: &str) -> PyValue {
    PyValue::str(t)
}

fn o(t: Option<&str>) -> PyValue {
    t.map_or(PyValue::None, s)
}

fn text(v: &PyValue) -> Option<String> {
    match v {
        PyValue::Str(t) => Some(to_string(t).expect("plain text")),
        _ => None,
    }
}

fn inside(p: &str, r: &str) -> bool {
    p == r || p.starts_with(&format!("{r}/"))
}

struct Paths(Log);

impl Paths {
    fn note(&self, entry: Vec<PyValue>) {
        self.0.borrow_mut().push(PyValue::List(entry));
    }
}

impl AnchorPaths for Paths {
    fn expected_home(&self, path: &str, roots: &[PyStr]) -> bool {
        let roots: Vec<String> = roots.iter().map(|r| to_string(r).unwrap()).collect();
        self.note(vec![
            s("expected_home"),
            s(path),
            PyValue::List(roots.iter().map(|r| s(r)).collect()),
        ]);
        roots.iter().any(|r| inside(path, r))
    }
    fn relative_under(&self, path: &str, root: Option<&str>) -> Option<String> {
        self.note(vec![s("relative_under"), s(path), o(root)]);
        let root = root?;
        if !inside(path, root) {
            return None;
        }
        let rest = path.get(root.len() + 1..).unwrap_or("");
        Some(if rest.is_empty() { "." } else { rest }.to_string())
    }
    fn inside(&self, path: &str, root: &str) -> bool {
        self.note(vec![s("inside"), s(path), s(root)]);
        inside(path, root)
    }
}

/// The generator's `Resolution("resolved", project, checkout, "stamped")`.
fn caller(v: &PyValue) -> Option<Resolution> {
    let PyValue::List(who) = v else {
        return None;
    };
    Some(Resolution {
        outcome: cps("resolved"),
        project: text(&who[0]).map(|t| cps(&t)),
        checkout: text(&who[1]).map(|t| cps(&t)),
        rule: cps("stamped"),
        proposal: None,
        candidates: Vec::new(),
        witnesses: Vec::new(),
        chain: Vec::new(),
        tenant: None,
        lines: Vec::new(),
        rows: Vec::new(),
        remint_token: false,
    })
}

fn pair(a: Option<&str>, b: &str) -> PyValue {
    PyValue::List(vec![o(a), s(b)])
}

fn anchor_value(a: &Option<ClaimAnchor>) -> PyValue {
    let Some(a) = a else {
        return PyValue::None;
    };
    let origin = a.origin_root.as_deref().map(|r| to_string(r).unwrap());
    PyValue::Dict(vec![
        (s("root"), o(a.root.as_deref())),
        (s("rule"), s(&a.rule)),
        (s("caller_root"), o(a.caller_root.as_deref())),
        (s("origin_root"), o(origin.as_deref())),
        (
            s("recorded_roots"),
            PyValue::List(a.recorded_roots.iter().map(|r| s(r)).collect()),
        ),
        (s("commit_standin"), PyValue::Bool(a.commit_standin)),
    ])
}

#[test]
fn membership_anchoring_every_case() {
    let file = "membership_anchoring.jsonl";
    let all = lines(file);
    let mut ledger = Ledger::new("membership_anchoring_every_case", file);
    let mut total = 0usize;
    for l in &all {
        let case = name(field(l, "case"));
        let Run { m, lv, .. } = Run::new(tables_of(field(l, "tables")), field(l, "live"));
        if let PyValue::List(at) = field(l, "fail") {
            let PyValue::Int(n) = &at[1] else {
                panic!("no count")
            };
            m.store().0.borrow_mut().fail = Some((name(&at[0]), n.parse().unwrap()));
        }
        let model = Rc::new(RefCell::new(m));
        let pl: Log = Rc::default();
        let paths = Rc::new(Paths(Rc::clone(&pl)));
        let who = caller(field(l, "c"));
        let view = ModelView::new(Rc::clone(&model), who.clone(), Rc::new(Cwd));
        let kept = view.kept();
        let table: Vec<(String, String)> = list(field(l, "hc"))
            .iter()
            .map(|p| (text(&list(p)[0]).unwrap(), text(&list(p)[1]).unwrap()))
            .collect();
        let hlog = Rc::clone(&pl);
        let hc: HoldsFn = Rc::new(move |r: &str, sha: &str| {
            hlog.borrow_mut()
                .push(PyValue::List(vec![s("holds_commit"), s(r), s(sha)]));
            table.iter().any(|(a, b)| a == r && b == sha)
        });
        let elog = Rc::clone(&pl);
        let expand = Rc::new(move |p: &str| {
            elog.borrow_mut()
                .push(PyValue::List(vec![s("expanduser"), s(p)]));
            match p.strip_prefix('~') {
                Some(rest) => format!("/h/u{rest}"),
                None => p.to_string(),
            }
        });
        let mut anchoring = Anchoring::new(
            Rc::new(view),
            who.map(|w| CallerView {
                checkout: w.checkout.map(|c| to_string(&c).unwrap()),
            }),
            hc.clone(),
            paths.clone(),
            expand,
        );
        let mut anchors: Vec<Option<ClaimAnchor>> = Vec::new();
        let steps = list(field(l, "steps"));
        for (i, st) in steps.iter().enumerate() {
            let op = list(field(st, "op"));
            let arg = |n: usize| text(&op[n]);
            let start = model.borrow().store().0.borrow().log.len();
            let at = pl.borrow().len();
            lv.borrow_mut().clear();
            let got = match name(&op[0]).as_str() {
                "prime" => {
                    let ids: Vec<String> = list(&op[1]).iter().map(|x| text(x).unwrap()).collect();
                    anchoring.prime(&ids);
                    PyValue::None
                }
                "home" => match anchoring.home(&arg(1).unwrap()) {
                    None => PyValue::None,
                    Some(h) => PyValue::List(vec![s(&h.project), o(h.checkout.as_deref())]),
                },
                "caller_root" => o(anchoring.caller_root().as_deref()),
                "for_record" => {
                    let a = anchoring.for_record(&arg(1).unwrap(), arg(2).as_deref());
                    let v = anchor_value(&a);
                    anchors.push(a);
                    v
                }
                "holds" => PyValue::Bool(anchoring.holds(&arg(1).unwrap(), &arg(2).unwrap())),
                "translate" => {
                    let (path, rule) = anchoring.translate(&arg(1).unwrap());
                    pair(Some(&path), &rule)
                }
                other => {
                    let PyValue::Int(n) = &op[1] else {
                        panic!("no index")
                    };
                    let a = anchors[n.parse::<usize>().unwrap()]
                        .as_ref()
                        .expect("an anchor");
                    match other {
                        "convicting" => PyValue::Bool(a.convicting()),
                        "declared_root" => o(a.declared_root()),
                        "absolute" => {
                            let (path, rule) = a.absolute(&arg(2).unwrap(), paths.as_ref());
                            pair(path.as_deref(), &rule)
                        }
                        "commit_root" => {
                            let (root, rule) =
                                a.commit_root(arg(2).as_deref(), &|r: &str, sha: &str| hc(r, sha));
                            pair(root.as_deref(), &rule)
                        }
                        other => panic!("no op {other}"),
                    }
                }
            };
            let settled = settle(&kept);
            let ended = settled.is_err();
            let o = match settled {
                Ok(()) => enc(&got),
                Err(e) => raised(&e),
            };
            let log = enc(&PyValue::List(
                model.borrow().store().0.borrow().log[start..].to_vec(),
            ));
            let lvs = PyValue::List(lv.borrow().clone());
            let pls = PyValue::List(pl.borrow()[at..].to_vec());
            let label = format!("{case} step {i}");
            for (part, got) in [("o", &o), ("log", &log), ("lv", &lvs), ("pl", &pls)] {
                let want = field(st, part);
                // Once the model has raised, the anchoring goes on over
                // empty answers until it is settled: the path rules it
                // asks then are not the reference's, the store's calls
                // and the liveness reads are.
                if ended && part == "pl" {
                    continue;
                }
                total += 1;
                assert!(
                    !ledger.differs_fatally(format!("{label} {part}"), same(got, want)),
                    "{label} {part} {op:?}: got {got:?}, want {want:?}"
                );
            }
            // A raise ends the request, and the case.
            assert_eq!(
                ended,
                i + 1 == steps.len() && is_raise(field(st, "o")),
                "{label}"
            );
        }
    }
    assert!(total > 0);
    ledger.finish(total);
}

fn is_raise(v: &PyValue) -> bool {
    matches!(v, PyValue::Dict(pairs) if pairs.len() == 1 && pairs[0].0 == s("raised"))
}
