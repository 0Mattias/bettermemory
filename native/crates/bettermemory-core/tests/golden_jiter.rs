//! Every input of `jiter.jsonl`: what pydantic-core 2.50.1's `from_json`
//! returned for it, value for value and type for type (a float by its
//! bits), or the `ValueError` it raised with its message, against
//! `jiter::from_json`; each sweep's inputs drawn again by its rule and
//! compared by count, the number loaded and the SHA-256 of the answers.

mod common;

use bettermemory_core::float_repr;
use bettermemory_core::jiter;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode;
use common::parity::Ledger;
use common::{jsonl, unhex};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// `_common.neutral` of the values `from_json` returns.
fn to_neutral(v: &PyValue) -> Value {
    match v {
        PyValue::None => json!({"t": "null"}),
        PyValue::Bool(b) => json!({"t": "bool", "v": b}),
        PyValue::Int(t) => json!({"t": "int", "v": t}),
        PyValue::Float(f) => json!({
            "t": "float",
            "bits": format!("{:016x}", f.to_bits()),
            "repr": float_repr::repr(*f),
        }),
        PyValue::Str(s) => match unicode::to_string(s) {
            Some(text) => json!({"t": "str", "v": text}),
            None => json!({"t": "str", "v_cps": s}),
        },
        PyValue::List(items) => {
            json!({"t": "list", "v": items.iter().map(to_neutral).collect::<Vec<_>>()})
        }
        PyValue::Dict(items) => json!({"t": "dict", "v": items
            .iter()
            .map(|(k, v)| json!([to_neutral(k), to_neutral(v)]))
            .collect::<Vec<_>>()}),
        other => panic!("from_json returns no {other:?}"),
    }
}

fn depth(value: &Value) -> usize {
    let mut deepest = 0;
    let mut stack = vec![(value, 1)];
    while let Some((item, d)) = stack.pop() {
        deepest = deepest.max(d);
        match item {
            Value::Object(map) => stack.extend(map.values().map(|v| (v, d + 1))),
            Value::Array(items) => stack.extend(items.iter().map(|v| (v, d + 1))),
            _ => {}
        }
    }
    deepest
}

/// `_common.dumps_line`: serde_json writes a `Value` with sorted keys and
/// compact; `ensure_ascii` then writes each other character as `\uXXXX`.
fn dumps_line(value: &Value) -> String {
    let text = serde_json::to_string(value).expect("JSON");
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        // `ensure_ascii` keeps `' '..='~'` and escapes DEL with the rest.
        if c.is_ascii() && c != '\u{7f}' {
            out.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// What the generator's `outcome` records for an input.
fn outcome(data: &[u8]) -> Value {
    match jiter::from_json(data) {
        Ok(value) => {
            let shown = to_neutral(&value);
            let text = dumps_line(&shown);
            if depth(&shown) > 100 || text.len() > 600 {
                json!({ "ok_sha256": sha256(text.as_bytes()) })
            } else {
                json!({ "ok": shown })
            }
        }
        Err(msg) => json!({
            "err": "ValueError",
            "msg": unicode::to_string(&msg).expect("a message is text"),
        }),
    }
}

/// A `doc` (text) or `doc_hex` field: a string, or pieces `[unit, count]`.
fn doc(record: &Value, name: &str) -> Vec<u8> {
    let (field, hex) = match record.get(name) {
        Some(field) => (field, false),
        None => (&record[format!("{name}_hex")], true),
    };
    let bytes = |text: &str| {
        if hex {
            unhex(text)
        } else {
            text.as_bytes().to_vec()
        }
    };
    match field {
        Value::String(text) => bytes(text),
        Value::Array(pieces) => pieces
            .iter()
            .flat_map(|piece| {
                let count = piece[1].as_u64().expect("a count") as usize;
                bytes(piece[0].as_str().expect("a unit")).repeat(count)
            })
            .collect(),
        other => panic!("no input {other}"),
    }
}

/// The generator's `SplitMix64`.
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// The generator's `short`.
fn short(rng: &mut SplitMix64, alphabet: &[u8]) -> Vec<u8> {
    let n = 1 + rng.below(12);
    (0..n)
        .map(|_| alphabet[rng.below(alphabet.len())])
        .collect()
}

/// The generator's `mutated`.
fn mutated(rng: &mut SplitMix64, alphabet: &[u8], base: &[u8]) -> Vec<u8> {
    let mut body = base.to_vec();
    for _ in 0..1 + rng.below(3) {
        let edit = rng.below(3);
        let at = rng.below(body.len() + 1);
        let byte = alphabet[rng.below(alphabet.len())];
        match edit {
            0 if at < body.len() => body[at] = byte,
            1 if at < body.len() => {
                body.remove(at);
            }
            2 => body.insert(at, byte),
            _ => {}
        }
    }
    body
}

/// The generator's `decimal`.
fn decimal(rng: &mut SplitMix64) -> Vec<u8> {
    fn digits(rng: &mut SplitMix64, n: usize) -> Vec<u8> {
        (0..n).map(|_| b'0' + rng.below(10) as u8).collect()
    }
    let mut out = Vec::new();
    if rng.below(4) == 0 {
        out.push(b'-');
    }
    let n = 1 + rng.below(20);
    out.extend(digits(rng, n));
    if rng.below(3) != 0 {
        out.push(b'.');
        let n = 1 + rng.below(20);
        out.extend(digits(rng, n));
    }
    if rng.below(2) == 1 {
        out.push([b'e', b'E'][rng.below(2)]);
        out.extend_from_slice([&b""[..], b"+", b"-"][rng.below(3)]);
        let n = 1 + rng.below(3);
        out.extend(digits(rng, n));
    }
    out
}

/// A sweep row's inputs, drawn again by its rule.
fn sweep_inputs(row: &Value) -> Vec<Vec<u8>> {
    let count = row["count"].as_u64().expect("a count") as usize;
    let seed = || SplitMix64(row["seed"].as_u64().expect("a seed"));
    let alphabet = || unhex(row["alphabet_hex"].as_str().expect("an alphabet"));
    match row["sweep"].as_str().expect("a sweep") {
        "short" => {
            let (mut rng, alphabet) = (seed(), alphabet());
            (0..count).map(|_| short(&mut rng, &alphabet)).collect()
        }
        "mutated" => {
            let (mut rng, alphabet, base) = (seed(), alphabet(), doc(row, "doc"));
            (0..count)
                .map(|_| mutated(&mut rng, &alphabet, &base))
                .collect()
        }
        "decimal" => {
            let mut rng = seed();
            (0..count).map(|_| decimal(&mut rng)).collect()
        }
        "prefixes" => {
            let base = doc(row, "doc");
            (0..=base.len()).map(|cut| base[..cut].to_vec()).collect()
        }
        other => panic!("no sweep {other}"),
    }
}

/// The digests hash `dumps_line`'s text, so it is held to what Python's
/// `json.dumps(..., ensure_ascii=True)` writes, DEL and controls included.
#[test]
fn dumps_line_escapes_as_python() {
    assert_eq!(
        dumps_line(&json!({"b": "\u{7f}\u{1f}~ \n\u{e9}\u{1f600}", "a": 1})),
        r#"{"a":1,"b":"\u007f\u001f~ \n\u00e9\ud83d\ude00"}"#
    );
}

#[test]
fn jiter_every_input() {
    let lines = jsonl("jiter.jsonl");
    let header = &lines[0];
    assert_eq!(header["fixture"], "jiter");
    assert_eq!(header["pydantic_core"], "2.50.1");
    let rows = header["rows"].as_u64().expect("rows") as usize;
    let mut ledger = Ledger::new("golden_jiter", "jiter.jsonl");
    let mut checked = 0;
    for (i, record) in lines[1..].iter().enumerate() {
        if record.get("sweep").is_some() {
            assert!(i >= rows, "#{i}: a sweep among the written rows");
            let inputs = sweep_inputs(record);
            let mut digest = Sha256::new();
            let mut loaded = 0;
            for data in &inputs {
                let answer = outcome(data);
                loaded += usize::from(answer.get("err").is_none());
                digest.update(dumps_line(&answer).as_bytes());
                digest.update(b"\n");
            }
            let sha: String = digest
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let got = json!({"count": inputs.len(), "ok": loaded, "sha256": sha});
            let want = json!({
                "count": record["count"],
                "ok": record["ok"],
                "sha256": record["sha256"],
            });
            let label = format!("sweep {}: native {got} reference {want}", record["sweep"]);
            assert!(!ledger.differs_fatally(&label, got == want), "{label}");
            checked += inputs.len();
            continue;
        }
        assert!(i < rows, "#{i}: a written row after the sweeps");
        let data = doc(record, "doc");
        let got = outcome(&data);
        let mut want = record.clone();
        let fields = want.as_object_mut().expect("an object");
        fields.remove("doc");
        fields.remove("doc_hex");
        let shown: String = String::from_utf8_lossy(&data).chars().take(120).collect();
        let label = format!("#{i} {shown:?}: native {got} reference {want}");
        assert!(!ledger.differs_fatally(&label, got == want), "{label}");
        checked += 1;
    }
    assert!(checked > 0, "no input checked");
    assert_eq!(
        header["inputs"].as_u64(),
        Some(checked as u64),
        "checked {checked} inputs"
    );
    ledger.finish(lines.len() - 1);
}
