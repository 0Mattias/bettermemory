//! Every case of `handler_log.jsonl` against `handler_log::HostLog` over
//! the real `Recorder`: `advance_turn`, `emit_expired_use_tokens`,
//! `scan_settled_use_events` and `record_search` with the store's write,
//! the declaration, the capture, the warning handler or the backward read
//! raising, each step's store calls, warnings, raise, tool error and
//! session compared.

mod common;

use common::handler_log::run;
use common::jsonl;
use common::parity::Ledger;

#[test]
fn every_case_matches_the_reference() {
    let name = "handler_log.jsonl";
    let lines = jsonl(name);
    let header = &lines[0];
    assert_eq!(header["header"], "handler_log");
    assert_eq!(header["errors"]["locked"][0], common::handler_log::LOCKED);
    assert_eq!(header["errors"]["full"][0], common::handler_log::FULL);
    assert_eq!(header["errors"]["value"], common::handler_log::REFUSED);
    let cases = &lines[1..];
    let mut ledger = Ledger::new("golden_handler_log", name);
    for case in cases {
        let label = case["c"].as_str().unwrap().to_owned();
        let got = run(case);
        let want = case["out"].as_array().unwrap();
        ledger.case(&label, || {
            assert_eq!(got.len(), want.len(), "{label}: steps");
            for (i, (g, w)) in got.iter().zip(want).enumerate() {
                assert_eq!(g, w, "{label} step {i}");
            }
        });
    }
    ledger.finish(cases.len());
}
