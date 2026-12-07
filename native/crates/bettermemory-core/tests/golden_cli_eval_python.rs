//! `bettermemory eval`'s whole outcomes against `cli_eval_python.jsonl`
//! (3.13.13's alone): the help at widths 78 and 510, each refusal's
//! stderr, `type=int` over the texts `int()` reads or refuses, and bounds
//! at `fromisoformat`'s edges; runs of one character spelled `<run:C*N>`.

mod common;

use bettermemory_core::unicode::cps;
use common::cli_eval::{answer, argv, now, product, row_of, unsqueezed, Ended};
use common::cli_index_cmd::spelled;
use common::jsonl;
use common::parity::Ledger;
use serde_json::{json, Map, Value};

#[test]
fn cli_eval_python_every_case() {
    let name = "cli_eval_python.jsonl";
    let rows = jsonl(name);
    let header = &rows[0];
    let mut ledger = Ledger::new("cli_eval_python_every_case", name);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{name}:{}", i + 1), || {
            if i == 0 {
                assert_eq!(row["python"], "3.13.13");
                assert!(row.get("declined").is_none(), "declined: {row}");
                assert_eq!(row["now"], json!(now().isoformat()));
                return;
            }
            let row = unsqueezed(row);
            let width = row["w"].as_i64().expect("a width");
            let a = argv(&row);
            match answer(&a, width, now()) {
                Ended::Plan(p) => {
                    let want = json!({ "mode": row["mode"], "call": row["call"] });
                    assert_eq!(row_of(&p), want, "{row}");
                }
                Ended::Exit(o, _) => {
                    let mut got = Map::new();
                    got.insert("code".into(), json!(o.code));
                    spelled(&mut got, "out", &o.stdout);
                    let mut want = Map::new();
                    want.insert("code".into(), row["code"].clone());
                    want.insert("out".into(), row["out"].clone());
                    if let Some(m) = row.get("message") {
                        let usage = header["usage"].as_str().expect("the usage");
                        let message = m.as_str().expect("a message");
                        want.insert("err".into(), json!(format!("{usage}{message}")));
                    } else {
                        want.insert("err".into(), row["err"].clone());
                    }
                    spelled(&mut got, "err", &o.stderr);
                    assert_eq!(Value::Object(got), Value::Object(want), "{row}");
                    if o.code == 2 {
                        assert_eq!(product(&a, width, now()), Ok(o.clone()));
                    }
                }
            }
            assert!(!a.is_empty() && a[0] != cps("eval"));
        });
    }
    if header.get("declined").is_none() {
        assert_eq!(header["cases"].as_u64(), Some(rows.len() as u64 - 1));
        assert!(rows.len() > 1);
    }
    ledger.finish(rows.len());
}
