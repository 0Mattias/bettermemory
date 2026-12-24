//! Every case of `capture_hook.jsonl` (not gated) against
//! `capture_hook::read_stretch`, `capture_hook::unflushed_reply` and
//! `owner_probe::probe_text`.

mod common;

use bettermemory_core::capture_hook::{read_stretch, unflushed_reply, Stretch};
use bettermemory_core::owner_probe::{probe, probe_text};
use bettermemory_core::unicode::{cps, to_string};
use common::capture_hook::segments;
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "capture_hook.jsonl";

fn text(t: &[u32]) -> Value {
    json!(to_string(t).expect("UTF-8"))
}

fn stretch_json(s: &Stretch) -> Value {
    json!([
        s.chars,
        s.since.as_deref().map(text),
        s.prompt_times.iter().map(|t| text(t)).collect::<Vec<_>>(),
        s.compacted,
        text(&s.tail),
    ])
}

#[test]
fn capture_hook_every_case() {
    let rows = common::jsonl(FILE);
    let header = &rows[0];
    let cases = &rows[1..];
    assert_eq!(header["cases"].as_u64().unwrap() as usize, cases.len());
    let mut ledger = Ledger::new("golden_capture_hook", FILE);
    for (i, row) in cases.iter().enumerate() {
        let label = format!("row {i} {}", row["k"]);
        ledger.case(&label, || match row["k"].as_str().unwrap() {
            "stretch" => {
                let data = segments(&row["x"]);
                match read_stretch(&data, &probe) {
                    Ok(s) => {
                        assert_eq!(row["e"], Value::Null, "{label}");
                        assert_eq!(stretch_json(&s), row["o"], "{label}");
                    }
                    Err(e) => assert_eq!(json!(e.class), row["e"], "{label}"),
                }
            }
            "unflushed" => {
                let stretch = Stretch {
                    tail: cps(row["tail"].as_str().unwrap()),
                    ..Stretch::default()
                };
                let n = unflushed_reply(&stretch, &cps(row["reply"].as_str().unwrap()));
                assert_eq!(json!(n), row["o"], "{label}");
            }
            "probe" => {
                let got = probe_text(
                    &cps(row["text"].as_str().unwrap()),
                    row["cut"].as_bool().unwrap(),
                )
                .unwrap();
                assert_eq!(text(&got), row["o"], "{label}");
            }
            other => panic!("unknown row kind {other}"),
        });
    }
    ledger.finish(cases.len());
}
