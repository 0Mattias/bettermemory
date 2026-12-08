//! Every case of `daemon_proof_client.jsonl` (not gated) against
//! `daemon_proof`'s client side: `proves`, `identify` over a scripted
//! probe and the two warning lines, with `PROOF_REPLY_CAP`, the nonce
//! `token_hex` gives for the header's random bytes and `identify`'s
//! default timeout from the header.

mod common;

use bettermemory_core::daemon_proof::{
    self as dp, Identified, Probe, ProbeRaise, Raise, IDENTIFY_TIMEOUT, PROOF_REPLY_CAP,
};
use bettermemory_core::float_repr::repr;
use bettermemory_core::json;
use bettermemory_core::pyvalue::{PyError, PyValue};
use bettermemory_core::unicode;
use common::parity::Ledger;
use serde_json::{json, Value};

/// A state or reply from its `json.dumps` text.
fn value(text: &Value) -> PyValue {
    json::loads(&unicode::cps(text.as_str().expect("JSON text"))).expect("valid JSON")
}

fn class(e: PyError) -> &'static str {
    e.name()
}

/// A raise as the file spells it.
fn raised(e: Raise) -> Value {
    match e {
        Raise::KeyError(key) => json!({"raise": "KeyError", "key": key}),
        Raise::AttributeError => json!({"raise": "AttributeError"}),
        Raise::Py(e) => json!({"raise": class(e)}),
    }
}

/// `health` as the generator scripts it: one answer or one raise, and
/// the calls it was given.
struct Scripted {
    answer: Result<Option<PyValue>, ProbeRaise>,
    calls: Vec<(String, f64, Option<String>)>,
}

impl Probe for Scripted {
    fn health(
        &mut self,
        port: &str,
        timeout: f64,
        nonce: Option<&str>,
    ) -> Result<Option<PyValue>, ProbeRaise> {
        self.calls
            .push((port.to_string(), timeout, nonce.map(str::to_string)));
        self.answer.clone()
    }
}

fn random_of(header: &Value) -> [u8; 16] {
    common::unhex(header["random"].as_str().unwrap())
        .try_into()
        .expect("16 bytes")
}

#[test]
fn daemon_proof_client_every_case() {
    let file = "daemon_proof_client.jsonl";
    let lines = common::jsonl(file);
    let (h, rows) = (&lines[0], &lines[1..]);
    assert_eq!(h["cases"].as_u64().unwrap() as usize, rows.len());
    assert_eq!(
        h["proof_reply_cap"].as_u64().unwrap() as usize,
        PROOF_REPLY_CAP
    );
    assert_eq!(h["default_timeout"], repr(IDENTIFY_TIMEOUT));
    let random = random_of(h);
    let nonce = h["nonce"].as_str().unwrap();
    assert_eq!(dp::token_hex(&random), nonce);
    let mut ledger = Ledger::new("daemon_proof_client_every_case", file);
    for (i, r) in rows.iter().enumerate() {
        ledger.case(format!("line {} {}", i + 2, r), || {
            let state = value(&r["state"]);
            match r["k"].as_str().unwrap() {
                "proves" => {
                    let answer = value(&r["answer"]);
                    let got = dp::proves(&state, &answer, r["nonce"].as_str().unwrap());
                    let got = match got {
                        Ok(b) => json!(b),
                        Err(e) => raised(e),
                    };
                    assert_eq!(got, r["r"]);
                }
                "identify" => {
                    let p = &r["p"];
                    let scripted = match p.get("raise") {
                        Some(c) => {
                            assert_eq!(c, "OverflowError");
                            Err(ProbeRaise(PyError::OverflowError))
                        }
                        None if p["a"].is_null() => Ok(None),
                        None => Ok(Some(value(&p["a"]))),
                    };
                    let expected_answer = scripted.clone().ok().flatten();
                    let mut probe = Scripted {
                        answer: scripted,
                        calls: Vec::new(),
                    };
                    let timeout = match r.get("t") {
                        Some(t) => t.as_str().unwrap().parse::<f64>().unwrap(),
                        None => IDENTIFY_TIMEOUT,
                    };
                    let got = dp::identify(&state, timeout, &random, &mut probe);
                    let calls: Vec<Value> = probe
                        .calls
                        .iter()
                        .map(|(port, t, n)| {
                            assert_eq!(n.as_deref(), Some(nonce));
                            json!([port, repr(*t)])
                        })
                        .collect();
                    assert!(calls.len() <= 1);
                    assert_eq!(calls.first().cloned().unwrap_or(Value::Null), r["call"]);
                    let got = match got {
                        Ok(Identified { answer, ours }) => {
                            let answered = answer.is_some();
                            if answered {
                                assert_eq!(answer, expected_answer);
                            }
                            let foreign = Identified { answer, ours }.foreign();
                            json!({"answered": answered, "ours": ours, "foreign": foreign})
                        }
                        Err(e) => raised(e),
                    };
                    assert_eq!(got, r["r"]);
                }
                k @ ("unreplaceable" | "foreign") => {
                    let got = if k == "foreign" {
                        dp::warn_foreign(&state)
                    } else {
                        dp::warn_unreplaceable(&state)
                    };
                    match got {
                        Ok(line) => assert_eq!(line, common::text_field(&r["r"], "line")),
                        Err(e) => assert_eq!(raised(e), r["r"]),
                    }
                }
                other => panic!("unknown kind {other}"),
            }
        });
    }
    ledger.finish(rows.len());
}
