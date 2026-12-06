//! Every case of `recall_compact.jsonl` (not gated) against the native
//! `recall::compact`: the header's constants, and for each case the
//! answer, every call its fakes saw in order (the rows recorded among
//! them) and the caller's state afterwards. The spelling is the
//! generator's (`tests/contract/gen_recall_compact.py`).

mod common;

use bettermemory_core::recall::compact::SUBAGENT_WAIT_SECONDS;
use bettermemory_core::recall_state::{RULE, WITHDRAWN_FIELD};
use common::recall_compact::{run, HARNESS, NOW, SESSION, TP};
use common::settle::plain;
use serde_json::json;

#[test]
fn recall_compact_every_case() {
    let lines = common::jsonl("recall_compact.jsonl");
    let header = &lines[0];
    assert_eq!(header["k"], "consts");
    assert_eq!(header["rule"], json!(RULE));
    assert_eq!(header["wait"], json!(SUBAGENT_WAIT_SECONDS));
    assert_eq!(header["withdrawn"], json!(WITHDRAWN_FIELD));
    assert_eq!(header["key"], json!([HARNESS, SESSION]));
    assert_eq!(header["now"], json!(NOW));
    assert_eq!(header["tp"], json!(TP));
    let mut checked = 0;
    for r in &lines[1..] {
        assert_eq!(r["k"], "case");
        let name = &r["name"];
        let (answer, log, end) = run(&r["c"]);
        assert!(
            log == plain(&r["log"]),
            "calls of {name}\n got {log:?}\nwant {:?}",
            plain(&r["log"])
        );
        assert_eq!(answer, r["o"], "answer of {name}");
        assert_eq!(end, r["end"], "state after {name}");
        checked += 1;
    }
    let in_file = header["n"].as_u64().unwrap() as usize;
    assert_eq!(in_file, lines.len() - 1);
    common::assert_count("recall_compact.jsonl", checked, in_file);
}
