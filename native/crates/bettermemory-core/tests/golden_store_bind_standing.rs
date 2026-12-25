//! Every call of `store_bind_standing.jsonl` against
//! `store_bind::StandingReads` as `StandingStore` and `LinkReader`: each
//! case's store built from the header's tables, its `base_sql` and its
//! `sql` run on a fresh copy, its calls made on one binding over a
//! `StoreMarks` whose native mark answers as the case's stand-in, each
//! answer, the marks asked and the carried class compared.

mod common;

use std::cell::RefCell;

use bettermemory_core::in_force::LinkReader;
use bettermemory_core::standing::{clear_shas, ReadError, StandingStore};
use bettermemory_core::store::digest_mark::DigestMarkError;
use bettermemory_core::store_bind::{BindError, Marks, NativeMark, StandingReads, StoreMarks};
use bettermemory_core::unicode;
use common::jsonl;
use common::parity::Ledger;
use common::store_record_reads::store;
use serde_json::{json, Value};

fn text(t: &[u32]) -> String {
    unicode::to_string(t).expect("a text")
}

/// The case's stand-in `digest_mark`, each `build` asked kept.
struct Script {
    mark: Value,
    asked: RefCell<Vec<bool>>,
}

impl NativeMark for Script {
    fn digest_mark(&self, build: bool) -> Result<Option<String>, DigestMarkError> {
        self.asked.borrow_mut().push(build);
        match self.mark.as_str() {
            None => Ok(None),
            Some("OverflowError") => Err(DigestMarkError::Overflow),
            Some("IndexError") => Err(DigestMarkError::Index),
            Some("RuntimeError") => Err(DigestMarkError::Raised("RuntimeError".into())),
            Some(mark) => Ok(Some(mark.to_owned())),
        }
    }
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .expect("ids")
        .iter()
        .map(|s| s.as_str().expect("an id").to_owned())
        .collect()
}

fn ids_arg(v: &Value) -> Option<Vec<String>> {
    (!v.is_null()).then(|| strings(v))
}

fn class(e: &BindError) -> Value {
    match e {
        BindError::Raised { class, .. } => json!(class),
        BindError::NotPorted(what) => json!({ "declined": what }),
    }
}

/// The call's answer as the generator spells it, or `{"not_found": true}`.
fn answer(reads: &mut StandingReads<'_>, call: &[Value]) -> Value {
    let fn_ = call[0].as_str().expect("a read");
    match fn_ {
        "body_of" => json!(reads.body_of(call[1].as_str().unwrap()).map(|b| text(&b))),
        "standing_rows" => {
            let ids = ids_arg(&call[1]);
            let rows = reads.standing_rows(ids.as_deref());
            json!(rows
                .iter()
                .map(|r| json!([
                    r.id,
                    r.category,
                    r.updated,
                    r.scopes.iter().map(|s| text(s)).collect::<Vec<_>>(),
                    r.recorded.as_ref().map(|t| text(t)),
                    r.log_mac,
                    r.probability,
                    r.body_sha256,
                ]))
                .collect::<Vec<_>>())
        }
        "returned_rows" => json!(reads
            .returned_rows(ids_arg(&call[1]).as_deref())
            .into_iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>()),
        "digest_unanswered_ids" => json!(reads.digest_unanswered_ids()),
        "standing_candidate_ids" => json!(reads.standing_candidate_ids(call[1].as_f64())),
        "get_many" => json!(reads
            .get_many(&strings(&call[1]))
            .iter()
            .map(|m| json!([text(&m.fields.id), text(&m.fields.body)]))
            .collect::<Vec<_>>()),
        "tombstone_links" => match reads.tombstone_links(call[1].as_str().unwrap()) {
            Ok(links) => json!(links
                .iter()
                .map(|l| json!([
                    l.link_type.value(),
                    text(&l.target_id),
                    l.note.as_ref().map(|n| text(n))
                ]))
                .collect::<Vec<_>>()),
            Err(ReadError::NotFound(id)) => {
                assert_eq!(id, call[1].as_str().unwrap());
                json!({"not_found": true})
            }
            Err(other) => panic!("tombstone_links answered {other:?}"),
        },
        "inbound_links" => {
            let types = strings(&call[2]);
            let types: Vec<&str> = types.iter().map(String::as_str).collect();
            let found = reads.inbound_links(&strings(&call[1]), &types);
            let mut out: Vec<(String, Vec<_>)> = found.into_iter().collect();
            out.sort();
            json!(out
                .into_iter()
                .map(|(k, v)| json!([
                    k,
                    v.into_iter()
                        .map(|(t, s, u)| json!([t, s, u]))
                        .collect::<Vec<_>>()
                ]))
                .collect::<Vec<_>>())
        }
        "held_ids" => {
            let mut held: Vec<String> = reads.held_ids(&strings(&call[1])).into_iter().collect();
            held.sort();
            json!(held)
        }
        other => panic!("no read {other}"),
    }
}

/// The port's outcome in the generator's spelling: the answer and the
/// marks it asked, `{"raised"}` for the call that carried the first
/// error, `{"carried"}` (with an empty answer and no mark) after it.
fn outcome(
    reads: &mut StandingReads<'_>,
    script: &Script,
    call: &[Value],
    want: &Value,
) -> Vec<String> {
    let mut diffs = Vec::new();
    let before = reads.failed().cloned();
    script.asked.borrow_mut().clear();
    let got = answer(reads, call);
    let asked = json!(*script.asked.borrow());
    let after = reads.failed().cloned();
    let empty = got.is_null() || got.as_array().is_some_and(Vec::is_empty);
    if let Some(wanted) = want.get("carried") {
        match &before {
            Some(e) if *wanted == class(e) => {}
            other => diffs.push(format!("carried {wanted}, held {other:?}")),
        }
        if !empty {
            diffs.push(format!("a carried read answered {got}"));
        }
        if asked != json!([]) {
            diffs.push(format!("a carried read asked the mark {asked}"));
        }
        return diffs;
    }
    if before.is_some() {
        diffs.push(format!("carried before the reference raised: {before:?}"));
    }
    if asked != want["marks"] {
        diffs.push(format!("marks {asked} != {}", want["marks"]));
    }
    if let Some(wanted) = want.get("raised") {
        match &after {
            Some(e) if *wanted == class(e) => {}
            other => diffs.push(format!("raised {wanted}, carried {other:?}")),
        }
        return diffs;
    }
    if want.get("declined").is_some() {
        if !matches!(after, Some(BindError::NotPorted(_))) {
            diffs.push(format!("declined, carried {after:?}"));
        }
        return diffs;
    }
    if after.is_some() {
        diffs.push(format!("carried {after:?} where the reference answered"));
    }
    let expected = if want.get("not_found").is_some() {
        json!({"not_found": true})
    } else {
        want["ok"].clone()
    };
    if got != expected {
        diffs.push(format!("answer {got} != {expected}"));
    }
    if call[0] == "standing_candidate_ids" {
        let warned = !reads.warnings().is_empty();
        if json!(warned) != want["warned"] {
            diffs.push(format!("warned {warned} != {}", want["warned"]));
        }
    }
    diffs
}

#[test]
fn every_standing_read_answers_as_the_reference() {
    let name = "store_bind_standing.jsonl";
    let lines = jsonl(name);
    let header = &lines[0];
    let cases = &lines[1..];
    assert_eq!(header["cases"].as_u64().unwrap() as usize, cases.len());
    let ledger = Ledger::new("golden_store_bind_standing", name);
    let mut failures = Vec::new();
    let mut total = 0;
    for case in cases {
        clear_shas();
        let conn = store(header, "main");
        let statements = header["base_sql"].as_array().unwrap().iter().chain(
            case.get("sql")
                .and_then(Value::as_array)
                .into_iter()
                .flatten(),
        );
        for sql in statements {
            conn.execute_batch(sql.as_str().unwrap()).unwrap();
        }
        let script = Script {
            mark: case["mark"].clone(),
            asked: RefCell::new(Vec::new()),
        };
        let tau = case["tau"].as_bool().unwrap();
        let mut reads = StandingReads::new(
            &conn,
            "/scratch/store.db",
            tau,
            Marks::Store(StoreMarks::new(&script)),
        );
        let calls = case["calls"].as_array().unwrap();
        let outs = case["out"].as_array().unwrap();
        assert_eq!(calls.len(), outs.len());
        for (i, (call, want)) in calls.iter().zip(outs).enumerate() {
            total += 1;
            let label = format!("{} call {i} {}", case["case"], call[0]);
            let diffs = outcome(&mut reads, &script, call.as_array().unwrap(), want);
            if !diffs.is_empty() {
                failures.push(format!("{label}: {}", diffs.join("; ")));
            }
        }
    }
    clear_shas();
    assert!(total > 0);
    ledger.settle(total, &failures);
}
