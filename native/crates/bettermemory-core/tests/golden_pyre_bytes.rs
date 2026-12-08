//! Every row of `pyre_bytes.jsonl`: the categories `\s \S \d \D \w \W` on
//! a bytes pattern, alone and inside classes, built by the engine and
//! matched against each of the 256 bytes as `re` matches them (sre's
//! ASCII classes); `re.ASCII` answering the same in `re` while the engine
//! still refuses that flag, `re.UNICODE` refused as `re` refuses it; and
//! `fullmatch` and `search` spans over a few texts (`gen_pyre_bytes`).

mod common;

use bettermemory_core::pyre::regex::{Match, Regex};
use serde_json::{json, Value};

const ASCII: u32 = 256;
const UNICODE: u32 = 32;

fn latin1(v: &Value) -> Vec<u8> {
    v.as_str()
        .expect("a text")
        .chars()
        .map(|c| u8::try_from(u32::from(c)).expect("latin-1"))
        .collect()
}

fn span(m: Option<Match>) -> Value {
    match m.and_then(|m| m.span(0)) {
        Some((a, b)) => json!([a, b]),
        None => Value::Null,
    }
}

#[test]
fn pyre_bytes_every_row() {
    let file = common::jsonl("pyre_bytes.jsonl");
    let (header, rows) = file.split_first().expect("a header");
    let mut checked = 0;
    for row in rows {
        let pattern = latin1(&row["pattern"]);
        let shown = row["pattern"].as_str().unwrap();
        let re = Regex::new_bytes(&pattern, 0)
            .unwrap_or_else(|e| panic!("{shown}: the engine refuses it: {e:?}"));
        match row["k"].as_str().unwrap() {
            "byte" => {
                let got: String = (0..=255u8)
                    .map(|b| {
                        let m = re.fullmatch(&[b][..], 0, isize::MAX).expect("no budget");
                        if m.is_some() {
                            '1'
                        } else {
                            '0'
                        }
                    })
                    .collect();
                assert_eq!(got, row["fm"].as_str().unwrap(), "{shown}");
                assert_eq!(row["ascii"], true, "{shown}: re.ASCII answers otherwise");
                assert!(Regex::new_bytes(&pattern, ASCII).is_err(), "{shown}");
                assert_eq!(row["unicode"], true, "{shown}");
                assert!(Regex::new_bytes(&pattern, UNICODE).is_err(), "{shown}");
            }
            "text" => {
                for case in row["cases"].as_array().unwrap() {
                    let text = latin1(&case[0]);
                    let full = re
                        .fullmatch(text.as_slice(), 0, isize::MAX)
                        .expect("no budget");
                    let search = re
                        .search(text.as_slice(), 0, isize::MAX)
                        .expect("no budget");
                    assert_eq!(span(full), case[1], "{shown} on {}", case[0]);
                    assert_eq!(span(search), case[2], "{shown} on {}", case[0]);
                }
            }
            other => panic!("no row kind {other}"),
        }
        checked += 1;
    }
    common::assert_count("pyre_bytes.jsonl", checked, rows.len());
    common::assert_count(
        "pyre_bytes.jsonl header",
        checked,
        header["count"].as_u64().unwrap() as usize,
    );
}
