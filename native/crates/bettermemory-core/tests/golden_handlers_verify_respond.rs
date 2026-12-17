//! Every case of `handlers_verify_respond.jsonl` (class i, every
//! platform) against `handlers::verify::respond`: the stale answer, the
//! words for an OSError under the stamp and `_verify_response`, each
//! with the event the reference records
//! (`tests/contract/gen_handlers_verify.py`).

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::handlers::verify::respond::{
    stale, stamp_failed, verify_response, Said, Stamped, EVENT,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::symbols::{Binding, SymbolCitation, SymbolDriftReport};
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "handlers_verify_respond.jsonl";

fn text(v: &Value) -> PyStr {
    cps(v.as_str().expect("a string"))
}

fn list(v: &Value) -> Vec<PyStr> {
    v.as_array().expect("a list").iter().map(text).collect()
}

fn when(v: &Value) -> DateTime {
    DateTime::from_isoformat(&text(v)).expect("a datetime")
}

/// A Python value as the generator's `_pairs` spells it.
fn spelled(v: &PyValue) -> Value {
    match v {
        PyValue::None => Value::Null,
        PyValue::Bool(b) => json!(b),
        PyValue::Str(s) => json!(to_string(s).expect("text")),
        PyValue::List(items) => Value::Array(items.iter().map(spelled).collect()),
        PyValue::Dict(items) => json!({ "d": pairs(items) }),
        PyValue::Int(digits) => {
            let n: i64 = digits.parse().expect("a small int");
            json!(n)
        }
        other => panic!("no spelling for {other:?}"),
    }
}

fn pairs(items: &[(PyValue, PyValue)]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|(k, v)| json!([spelled(k), spelled(v)]))
            .collect(),
    )
}

fn event(said: &Said) -> Value {
    json!([EVENT, pairs(&said.event)])
}

fn targets(v: &Value) -> Option<Vec<(PyStr, Option<PyStr>)>> {
    Some(
        v.as_array()?
            .iter()
            .map(|row| (text(&row[0]), row[1].as_str().map(cps)))
            .collect(),
    )
}

fn citations(v: &Value) -> Vec<SymbolCitation> {
    v.as_array()
        .expect("citations")
        .iter()
        .map(|row| SymbolCitation {
            symbol: text(&row[0]),
            module: text(&row[1]),
            binding: match row[2].as_str().expect("a binding") {
                "top_level" => Binding::TopLevel,
                "nested" => Binding::Nested,
                "absent" => Binding::Absent,
                "unresolved" => Binding::Unresolved,
                "unconfirmed" => Binding::Unconfirmed,
                other => panic!("no binding {other}"),
            },
        })
        .collect()
}

/// The answer and the event.
fn answer(case: &Value) -> (Value, Value) {
    match case["f"].as_str().expect("f") {
        "stale" => {
            let said = stale(&text(&case["id"]), &when(&case["updated"]));
            (spelled(&said.response), event(&said))
        }
        "oserror" => {
            let message = stamp_failed(&text(&case["id"]), &text(&case["text"]));
            (json!(to_string(&message).expect("text")), Value::Null)
        }
        "response" => {
            let mem = &case["memory"];
            let id = text(&mem["id"]);
            let verified =
                (!mem["last_verified_at"].is_null()).then(|| when(&mem["last_verified_at"]));
            let updated = when(&mem["updated"]);
            let (paths, commits) = (list(&mem["paths"]), list(&mem["commits"]));
            let (versions, absent) = (list(&mem["versions"]), list(&mem["absent"]));
            let (path_targets, absent_targets) =
                (targets(&mem["targets"]), targets(&mem["absent_targets"]));
            let claims = list(&mem["claims"]);
            let head = mem["head"].as_str().map(cps);
            let note = case["note"].as_str().map(cps);
            let sym = &case["symbols"];
            let report = SymbolDriftReport {
                checked: citations(&sym["checked"]),
                unresolved: citations(&sym["unresolved"]),
                unconfirmed: citations(&sym["unconfirmed"]),
            };
            let said = verify_response(
                Stamped {
                    id: &id,
                    last_verified_at: verified.as_ref(),
                    updated: &updated,
                    verified_paths: &paths,
                    verified_commits: &commits,
                    verified_versions: &versions,
                    verified_absent_paths: &absent,
                    verified_path_targets: path_targets.as_deref(),
                    verified_absent_path_targets: absent_targets.as_deref(),
                    claims: &claims,
                    verified_head: head.as_deref(),
                },
                note.as_deref(),
                &report,
            );
            (spelled(&said.response), event(&said))
        }
        other => panic!("unknown case {other}"),
    }
}

#[test]
fn golden_handlers_verify_respond() {
    let lines = common::jsonl(FILE);
    let count = lines[0]["count"].as_u64().expect("a count") as usize;
    let mut ledger = Ledger::new("golden_handlers_verify_respond", FILE);
    for (i, case) in lines[1..].iter().enumerate() {
        let (o, event) = answer(case);
        let label = format!("line {}", i + 2);
        let same = o == case["o"] && event == case["event"];
        assert!(
            !ledger.differs_fatally(&label, same),
            "{label}: got {o} {event}, reference {} {}",
            case["o"],
            case["event"]
        );
    }
    assert_eq!(lines.len() - 1, count);
    assert!(count > 0);
    ledger.finish(count);
}
