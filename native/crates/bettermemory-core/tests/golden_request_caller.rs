//! Every case of `request_caller.jsonl`: `caller_anchoring` with the
//! generator's recorders (the rolled-back block, the origin, the session,
//! the resolution and the anchoring, in the reference's order, with the
//! checkout token's write the resolution saw), and `request_cwd` over
//! the origin's `cwd`.

mod common;

use bettermemory_core::origin_model::CapturedOrigin;
use bettermemory_core::request_caller::{request, request_cwd};
use common::jsonl;
use common::parity::Ledger;
use common::request_caller::{field, put, replay};
use serde_json::{json, Map, Value};

fn check_cwd(row: &Value) {
    let cwd = field(row, "origin_cwd");
    let mut calls = Vec::new();
    let got = request_cwd(|| {
        calls.push("origin");
        let mut origin = CapturedOrigin::default();
        origin.origin.cwd = cwd.clone();
        origin
    });
    let mut out = Map::new();
    out.insert("calls".into(), json!(calls));
    put(&mut out, "answer", got.as_deref());
    for (k, v) in out {
        assert_eq!(row[&k], v, "{k} of {row}");
    }
    assert!(row.get("answer").is_some() || row.get("answer_cps").is_some());
}

fn check_anchoring(header: &Value, row: &Value) {
    let path = common::text_field(header, "store_path");
    let got = replay(row, &path, request);
    for (k, v) in got.as_object().expect("an object") {
        assert_eq!(&row[k], v, "{k} of {row}");
    }
    for k in ["anchoring", "caller", "raised"] {
        assert_eq!(row.get(k).is_some(), got.get(k).is_some(), "{k} of {row}");
    }
}

#[test]
fn request_caller_every_case() {
    let name = "request_caller.jsonl";
    let rows = jsonl(name);
    let header = &rows[0];
    let mut ledger = Ledger::new("request_caller_every_case", name);
    let (mut anchorings, mut cwds) = (0, 0);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{name}:{}", i + 1), || {
            if i == 0 {
                assert_eq!(row["fixture"], "request_caller");
            } else if row.get("request_cwd").is_some() {
                cwds += 1;
                check_cwd(row);
            } else {
                anchorings += 1;
                check_anchoring(header, row);
            }
        });
    }
    assert!(anchorings > 0 && cwds > 0);
    assert_eq!(header["cases"].as_u64(), Some((anchorings + cwds) as u64));
    ledger.finish(rows.len());
}
