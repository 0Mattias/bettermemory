//! Every case of `membership_migrate_leaves.jsonl` (not gated) against
//! the migration run's leaves (`membership_migrate::leaves`): the shapes'
//! fields and defaults, each shape built from the reference's positional
//! arguments and read back field by field, `move_targets`, `commit_sets`,
//! `held_counts`,
//! `held_anywhere`, and `remote_keys` over hosted URLs, scp forms and
//! records naming no repository, the last under both flavours (no case
//! names a local path, so neither reads the file system). The spelling is
//! the generator's (`tests/contract/gen_membership_migrate_report.py`).

mod common;

use std::collections::BTreeSet;

use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::membership_migrate::{
    commit_sets, held_anywhere, held_counts, move_targets, remote_keys, Decision, Holders, Live,
    Probe, Record,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::session::OrderedMap;
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "membership_migrate_leaves.jsonl";

fn t(v: &Value) -> PyStr {
    cps(v.as_str().expect("a text"))
}

fn out(s: &[u32]) -> Value {
    json!(to_string(s).expect("a text"))
}

fn set_out(s: &BTreeSet<PyStr>) -> Value {
    Value::Array(s.iter().map(|x| out(x)).collect())
}

fn texts(v: &Value) -> BTreeSet<PyStr> {
    v.as_array().expect("a list").iter().map(t).collect()
}

fn arr(v: &Value) -> &Vec<Value> {
    v.as_array().expect("a list")
}

fn record(origin: Option<Vec<(PyValue, PyValue)>>) -> Record {
    Record::new(
        cps("M1"),
        cps("memory"),
        cps("memories"),
        origin,
        cps("t1"),
        cps("t2"),
    )
}

/// A `neutral` origin: None or a dict.
fn origin_of(v: &Value) -> Option<Vec<(PyValue, PyValue)>> {
    match &common::neutral(v) {
        PyValue::None => None,
        PyValue::Dict(items) => Some(items.clone()),
        other => panic!("not an origin: {other:?}"),
    }
}

fn holders(v: &Value) -> Holders {
    let mut out = Holders::default();
    for pair in arr(v) {
        let mut per = OrderedMap::default();
        for held in arr(&pair[1]) {
            per.insert(t(&held[0]), texts(&held[1]));
        }
        out.insert(t(&pair[0]), per);
    }
    out
}

fn neutral_int(n: i64) -> Value {
    json!({"t": "int", "v": n.to_string()})
}

/// `_common.neutral` of the values the shapes hold.
fn neutral_of(v: &PyValue) -> Value {
    match v {
        PyValue::None => json!({"t": "null"}),
        PyValue::Bool(b) => json!({"t": "bool", "v": b}),
        PyValue::Int(n) => json!({"t": "int", "v": n}),
        PyValue::Str(s) => json!({"t": "str", "v": to_string(s).expect("a text")}),
        PyValue::Dict(items) => {
            let pairs: Vec<Value> = items
                .iter()
                .map(|(k, v)| json!([neutral_of(k), neutral_of(v)]))
                .collect();
            json!({"t": "dict", "v": pairs})
        }
        other => panic!("no neutral form here for {other:?}"),
    }
}

/// `["value", neutral]` of a text.
fn value_of(s: &[u32]) -> Value {
    json!(["value", neutral_of(&PyValue::Str(s.to_vec()))])
}

/// `["value", neutral]` of an optional text.
fn value_of_opt(s: &Option<PyStr>) -> Value {
    match s {
        Some(s) => value_of(s),
        None => json!(["value", {"t": "null"}]),
    }
}

/// `["value", neutral]` of an origin: None or a dict.
fn origin_value(o: &Option<Vec<(PyValue, PyValue)>>) -> Value {
    match o {
        Some(items) => json!(["value", neutral_of(&PyValue::Dict(items.clone()))]),
        None => json!(["value", {"t": "null"}]),
    }
}

/// A `held` dict's items as `_default` writes a factory's dict.
fn held_items(held: &OrderedMap<PyStr, i64>) -> Vec<Value> {
    held.iter().map(|(k, n)| json!([out(k), n])).collect()
}

fn near_items(near: &OrderedMap<PyStr, Vec<PyStr>>) -> Vec<Value> {
    assert!(near.is_empty(), "no shape or instance names an address");
    Vec::new()
}

/// `["value", neutral]` of a `held` dict.
fn held_value(held: &OrderedMap<PyStr, i64>) -> Value {
    let pairs: Vec<Value> = held
        .iter()
        .map(|(k, &n)| json!([neutral_of(&PyValue::Str(k.clone())), neutral_int(n)]))
        .collect();
    json!(["value", {"t": "dict", "v": pairs}])
}

/// `["value", null]` for a field left None, else a word no row holds.
fn null_or(is_none: bool, what: &str) -> Value {
    if is_none {
        json!(["value", {"t": "null"}])
    } else {
        json!(["value", what])
    }
}

/// A struct's fields as the generator writes a dataclass's,
/// `[[name, spelling], ...]`. The destructuring names every field and
/// holds no `..`, so a field of the struct added, removed or renamed fails
/// to compile, and each name written is the struct's own field name, the
/// one `_Run`'s port reads. The order of the list is the dataclass's, as
/// the row writes it; a Rust struct's field order is not observable. Each
/// spelling is one token tree (`null`, a `json!` list or object, or an
/// expression in parentheses).
macro_rules! fields {
    ($value:expr, $ty:ident { $($field:ident => $spell:tt),* $(,)? }) => {{
        #[allow(unused_variables)]
        let $ty { $($field),* } = $value;
        Value::Array(vec![$(json!([stringify!($field), $spell])),*])
    }};
}

/// The port's shapes, spelled as the generator spells the dataclasses:
/// null for a field without a default, its default for the others, read
/// from `Record::new`, `Decision::new` and `Probe::new`.
fn shapes() -> Value {
    let rec = record(None);
    let d = Decision::new(cps("p"), cps("s"), cps("P"), None, cps("r"));
    let live: Live<()> = Live {
        checkout: cps("K"),
        path: cps("p"),
        main: Default::default(),
        remotes: Default::default(),
        history: None,
    };
    let probe = Probe::new(cps("s"));
    json!([
        [
            "_Record",
            fields!(&rec, Record {
                id => null,
                kind => null,
                table => null,
                origin => null,
                first => null,
                last => null,
                strong => ["set", set_out(strong)],
                weak => ["set", set_out(weak)],
            })
        ],
        [
            "_Decision",
            fields!(&d, Decision {
                path => null,
                state => null,
                project => null,
                checkout => null,
                rule => null,
                recorded => ["value", neutral_int(*recorded)],
                held => ["dict", (held_items(held))],
                asks => ["value", {"t": "bool", "v": asks}],
                near => ["dict", (near_items(near))],
                apart => ["value", {"t": "bool", "v": apart}],
            })
        ],
        [
            "_Live",
            fields!(&live, Live {
                checkout => null,
                path => null,
                history => null,
                main => ["set", set_out(main)],
                remotes => ["set", set_out(remotes)],
            })
        ],
        [
            "_Probe",
            fields!(&probe, Probe {
                state => null,
                capture => (null_or(capture.is_none(), "a capture")),
            })
        ]
    ])
}

/// A text argument the row gives.
fn arg_text(v: &Value) -> PyStr {
    match &common::neutral(v) {
        PyValue::Str(s) => s.clone(),
        other => panic!("not a text: {other:?}"),
    }
}

/// An optional text argument the row gives.
fn arg_opt(v: &Value) -> Option<PyStr> {
    match &common::neutral(v) {
        PyValue::None => None,
        PyValue::Str(s) => Some(s.clone()),
        other => panic!("not a text or None: {other:?}"),
    }
}

/// Each shape built from the row's positional arguments, in the
/// dataclass's order, and every field read back by name: a constructor
/// that takes two of its arguments in the other order answers the other
/// value under both names.
fn instances(row: &Value) -> Value {
    let built: Vec<Value> = arr(&row["a"])
        .iter()
        .map(|pair| {
            let name = pair[0].as_str().expect("a class");
            let a = arr(&pair[1]);
            let spelled = match name {
                "_Record" => {
                    let rec = Record::new(
                        arg_text(&a[0]),
                        arg_text(&a[1]),
                        arg_text(&a[2]),
                        origin_of(&a[3]),
                        arg_text(&a[4]),
                        arg_text(&a[5]),
                    );
                    fields!(&rec, Record {
                        id => (value_of(id)),
                        kind => (value_of(kind)),
                        table => (value_of(table)),
                        origin => (origin_value(origin)),
                        first => (value_of(first)),
                        last => (value_of(last)),
                        strong => ["set", set_out(strong)],
                        weak => ["set", set_out(weak)],
                    })
                }
                "_Decision" => {
                    let d = Decision::new(
                        arg_text(&a[0]),
                        arg_text(&a[1]),
                        arg_text(&a[2]),
                        arg_opt(&a[3]),
                        arg_text(&a[4]),
                    );
                    fields!(&d, Decision {
                        path => (value_of(path)),
                        state => (value_of(state)),
                        project => (value_of(project)),
                        checkout => (value_of_opt(checkout)),
                        rule => (value_of(rule)),
                        recorded => ["value", neutral_int(*recorded)],
                        held => (held_value(held)),
                        asks => ["value", {"t": "bool", "v": asks}],
                        near => ["value", {"t": "dict", "v": (near_items(near))}],
                        apart => ["value", {"t": "bool", "v": apart}],
                    })
                }
                "_Live" => {
                    assert_eq!(common::neutral(&a[2]), PyValue::None, "no reader is built");
                    let live: Live<()> = Live {
                        checkout: arg_text(&a[0]),
                        path: arg_text(&a[1]),
                        main: Default::default(),
                        remotes: Default::default(),
                        history: None,
                    };
                    fields!(&live, Live {
                        checkout => (value_of(checkout)),
                        path => (value_of(path)),
                        history => (null_or(history.is_none(), "a reader")),
                        main => ["set", set_out(main)],
                        remotes => ["set", set_out(remotes)],
                    })
                }
                "_Probe" => {
                    let probe = Probe::new(arg_text(&a[0]));
                    fields!(&probe, Probe {
                        state => (value_of(state)),
                        capture => (null_or(capture.is_none(), "a capture")),
                    })
                }
                other => panic!("unknown shape {other}"),
            };
            json!([name, spelled])
        })
        .collect();
    Value::Array(built)
}

fn answer(row: &Value) -> Value {
    match row["k"].as_str().expect("a kind") {
        "shapes" => json!({"o": shapes()}),
        "instances" => json!({"o": instances(row)}),
        "move_targets" => {
            let mut moves = OrderedMap::default();
            for m in arr(&row["moves"]) {
                moves.insert((t(&m[0]), t(&m[1])), m[2].as_i64().expect("a count"));
            }
            let mut decided = OrderedMap::default();
            for d in arr(&row["decided"]) {
                let checkout = d[2].as_str().map(cps);
                decided.insert(
                    t(&d[0]),
                    Decision::new(t(&d[0]), t(&d[1]), cps("P1"), checkout, cps("rule")),
                );
            }
            let mut live = OrderedMap::default();
            for p in arr(&row["live"]) {
                live.insert(t(&p[0]), t(&p[1]));
            }
            let got = move_targets(&t(&row["root"]), &moves, &decided, &live);
            let items: Vec<Value> = got
                .iter()
                .map(|(k, &n)| json!([out(k), i64::try_from(n).expect("a small sum")]))
                .collect();
            json!({"o": items})
        }
        "commit_sets" => {
            let recs: Vec<Record> = arr(&row["recs"])
                .iter()
                .map(|r| {
                    let mut rec = record(None);
                    rec.strong = texts(&r[0]);
                    rec.weak = texts(&r[1]);
                    rec
                })
                .collect();
            let (strong, weak) = commit_sets(&recs);
            json!({"o": [set_out(&strong), set_out(&weak)]})
        }
        "held" => {
            let (s, w) = (holders(&row["by_strong"]), holders(&row["by_weak"]));
            let counts: Vec<Value> = held_counts(&s, &w)
                .iter()
                .map(|(k, n)| json!([out(k), n]))
                .collect();
            json!({"counts": counts, "anywhere": set_out(&held_anywhere(&s, &w))})
        }
        "remote_keys" => {
            let recs: Vec<Record> = arr(&row["origins"])
                .iter()
                .map(|o| record(origin_of(o)))
                .collect();
            let root = t(&row["root"]);
            let posix = remote_keys(&StdFs, Flavour::Posix, b"/", &recs, &root);
            let nt = remote_keys(&StdFs, Flavour::Windows, b"C:\\", &recs, &root);
            assert_eq!(posix, nt, "hosted keys read no flavour");
            json!({"o": set_out(&posix.expect("hosted keys only"))})
        }
        other => panic!("unknown kind {other}"),
    }
}

#[test]
fn every_leaf_case() {
    let all = common::jsonl(FILE);
    let header = &all[0];
    let mut ledger = Ledger::new("golden_membership_migrate_leaves", FILE);
    let mut kinds: BTreeSet<String> = BTreeSet::new();
    for (i, row) in all[1..].iter().enumerate() {
        let kind = row["k"].as_str().expect("a kind").to_string();
        ledger.case(format!("{i} {kind}"), || {
            let got = answer(row);
            for (key, value) in got.as_object().expect("answers") {
                assert_eq!(value, &row[key], "case {i} ({kind}) {key}");
            }
        });
        kinds.insert(kind);
    }
    assert_eq!(
        kinds.into_iter().collect::<Vec<_>>(),
        [
            "commit_sets",
            "held",
            "instances",
            "move_targets",
            "remote_keys",
            "shapes"
        ],
        "every kind of case is in the file"
    );
    assert_eq!(
        header["cases"].as_u64().expect("a count") as usize,
        all.len() - 1,
        "{FILE}: the header's count"
    );
    ledger.finish(all.len() - 1);
}
