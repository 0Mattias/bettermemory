//! Every case of `handler_claims.jsonl` against
//! `handler_claims::validate_declared_claims`: the claims answered or the
//! refusal's words, and what `os.path.isdir` and `check_claim` were asked,
//! in order. The Windows flavour declines exactly where the POSIX one
//! first spells its root, having asked nothing.

mod common;

use std::cell::RefCell;

use bettermemory_core::fsdata::Flavour;
use bettermemory_core::handler_claims::{validate_declared_claims, ClaimsError};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "handler_claims.jsonl";

/// The generator's `V` read back: a text.
fn t(v: &Value) -> PyStr {
    match v {
        Value::String(s) => cps(s),
        _ => common::cps_of(&v["$cps"]),
    }
}

fn opt(v: &Value) -> Option<PyStr> {
    (!v.is_null()).then(|| t(v))
}

/// The generator's `V` of a text.
fn w(text: &[u32]) -> Value {
    match to_string(text) {
        Some(s) => json!(s),
        None => json!({ "$cps": text }),
    }
}

/// The generator's `_said`: a message, as its code points where it holds
/// two backslashes in a row.
fn said(text: &[u32]) -> Value {
    if text.windows(2).any(|pair| pair == [0x5C, 0x5C]) {
        json!({ "$cps": text })
    } else {
        w(text)
    }
}

/// The answer and the calls under `flavour`.
fn answer(case: &Value, flavour: Flavour) -> (Result<Vec<PyStr>, ClaimsError>, Value) {
    let claims: Vec<PyStr> = case["claims"]
        .as_array()
        .expect("claims")
        .iter()
        .map(t)
        .collect();
    let (root, rule, refusal) = (
        opt(&case["root"]),
        opt(&case["rule"]),
        opt(&case["refusal"]),
    );
    let reasons: Vec<(PyStr, PyStr)> = case["reasons"]
        .as_array()
        .expect("reasons")
        .iter()
        .map(|pair| (t(&pair[0]), t(&pair[1])))
        .collect();
    let calls = RefCell::new(Vec::new());
    let got = validate_declared_claims(
        flavour,
        &claims,
        root.as_deref(),
        case["surface"].as_str().expect("surface"),
        rule.as_deref(),
        refusal.as_deref(),
        |root| {
            calls.borrow_mut().push(json!(["isdir", w(root)]));
            case["isdir"].as_bool().expect("isdir")
        },
        |claim, root| {
            let rendered = claim.render();
            calls
                .borrow_mut()
                .push(json!(["check", w(&rendered), w(root)]));
            reasons
                .iter()
                .find(|(name, _)| *name == rendered)
                .map(|(_, reason)| reason.clone())
        },
    );
    (got, Value::Array(calls.into_inner()))
}

fn spelled(got: &Result<Vec<PyStr>, ClaimsError>) -> Value {
    match got {
        Ok(claims) => json!({"ok": claims.iter().map(|c| w(c)).collect::<Vec<_>>()}),
        Err(ClaimsError::Value(m)) => json!({"err": said(m)}),
        Err(ClaimsError::Gap(g)) => json!({"gap": format!("{g:?}")}),
        Err(ClaimsError::NotPorted) => json!("not ported"),
    }
}

#[test]
fn golden_handler_claims() {
    let lines = common::jsonl(FILE);
    let count = lines[0]["count"].as_u64().expect("a count") as usize;
    let mut ledger = Ledger::new("golden_handler_claims", FILE);
    let mut declined = 0;
    for (i, case) in lines[1..].iter().enumerate() {
        let label = format!("line {}", i + 2);
        let (got, calls) = answer(case, Flavour::Posix);
        let o = spelled(&got);
        let same = o == case["o"] && calls == case["calls"];
        assert!(
            !ledger.differs_fatally(&label, same),
            "{label}: got {o} {calls}, reference {} {}",
            case["o"],
            case["calls"]
        );
        // Windows: the same refusal where the reference asked nothing,
        // else a decline before anything is asked.
        let (windows, asked) = answer(case, Flavour::Windows);
        assert_eq!(asked, json!([]), "{label}");
        if calls == json!([]) {
            assert_eq!(spelled(&windows), o, "{label}");
        } else {
            assert_eq!(windows, Err(ClaimsError::NotPorted), "{label}");
            declined += 1;
        }
    }
    assert_eq!(lines.len() - 1, count);
    assert!(count > 0 && declined > 0 && declined < count);
    ledger.finish(count);
}
