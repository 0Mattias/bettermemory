//! Every case of `handler_search_expand.jsonl` (not gated) against
//! `handlers::search_request::expand`: the gate's two arms, the store's
//! caught and uncaught classes, and the expanded row with every leg over
//! the scripted verdict `gen_handler_search_expand.py` puts in place of
//! `memory_verdict`; rows compared whole with their key order, and the
//! four `TopExpansion` fields.

mod common;
mod search_expand_double;

use search_expand_double::{expand_texts, loaded, outcome, Scripted, Store, TOP};
use serde_json::Value;

#[test]
fn golden_handler_search_expand() {
    let file = "handler_search_expand.jsonl";
    let lines = common::jsonl(file);
    let header = &lines[0];
    assert_eq!(header["k"], "header");
    let texts = header["texts"].clone();
    let count = header["count"].as_u64().expect("a count") as usize;
    let mut ledger = common::parity::Ledger::new("golden_handler_search_expand", file);
    let mut checked = 0;
    for (i, case) in lines[1..].iter().enumerate() {
        let a = &case["a"];
        let mut store = Store {
            load: a["load"].clone(),
            memory: loaded(&a["load"]),
            asked: Vec::new(),
        };
        let mut verdict = Scripted {
            v: a["v"].clone(),
            texts: texts.clone(),
            asked: Vec::new(),
        };
        let got = outcome(
            a,
            &texts,
            &mut store,
            &mut verdict,
            String::clone,
            String::clone,
        );
        let want = expand_texts(&case["o"], &texts);
        let label = format!("line {} ({})", i + 2, case["n"]);
        assert!(
            !ledger.differs_fatally(&label, got == want),
            "{label}: got {got}\nwant {want}"
        );
        // The verdict is asked only for a record the store answered.
        let fired = !store.asked.is_empty();
        if !verdict.asked.is_empty() {
            assert!(fired, "{label}: a verdict without a load");
            assert_eq!(verdict.asked, vec![TOP.to_owned()], "{label}");
        }
        assert_eq!(
            want.get("te").and_then(|t| t[0].as_str()).is_some(),
            !verdict.asked.is_empty() && want.get("raise").is_none_or(Value::is_null),
            "{label}: expanded exactly where a verdict was read"
        );
        checked += 1;
    }
    assert!(checked > 0);
    assert_eq!(checked, count);
    ledger.finish(count);
}
