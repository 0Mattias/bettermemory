//! Every case of `capture_batch.jsonl` (not gated) and
//! `capture_batch_unicode.jsonl` (gated on the Unicode version) against
//! the native `capture_batch`. The spelling of texts is the generator's
//! (`tests/contract/gen_capture_batch.py`).

mod common;

use bettermemory_core::capture_batch::{self as cb, rows, Batch, CaptureBatchError};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::log::LogRow;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{self, cps};
use common::parity::Ledger;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn s(v: &Value) -> PyStr {
    cps(v.as_str().expect("a string"))
}

fn strs(v: &Value) -> Vec<PyStr> {
    v.as_array().expect("a list").iter().map(s).collect()
}

fn utf8(t: &[u32]) -> String {
    unicode::to_string(t).expect("UTF-8")
}

/// The generator's `_Mix`: splitmix64, each draw reduced below `n`.
pub struct Mix(pub u64);

impl Mix {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
}

struct Args {
    token: PyStr,
    since: Option<PyStr>,
    scopes: Vec<PyStr>,
    times: Vec<PyStr>,
    compacted: bool,
}

/// The generator's `_sweep_args`, draw for draw.
fn sweep_args(mix: &mut Mix) -> Args {
    const TOKENS: [&str; 5] = ["0123456789abcdef", " pad ", "", "a b", "\"q\""];
    const HEX: &[u8] = b"0123456789abcdef";
    let x200 = format!("projects:{}", "x".repeat(200));
    let y200 = "y".repeat(200);
    let scopes_pool: [&str; 7] = [
        "",
        " ",
        "projects:x",
        "projects:\"q\"",
        &x200,
        &y200,
        "scope\u{e9}",
    ];
    let kind = mix.below(TOKENS.len() + 1);
    let token = if kind == TOKENS.len() {
        (0..16).map(|_| u32::from(HEX[mix.below(16)])).collect()
    } else {
        cps(TOKENS[kind])
    };
    let since = match mix.below(4) {
        0 => None,
        1 => Some(cps("")),
        2 => Some(cps(" ")),
        _ => Some(cps("2026-10-12T09:00:00.000000Z")),
    };
    let n = mix.below(4);
    let scopes = (0..n).map(|_| cps(scopes_pool[mix.below(7)])).collect();
    let n = mix.below(31);
    let mut times = Vec::new();
    for _ in 0..n {
        times.push(match mix.below(3) {
            0 => Vec::new(),
            1 => cps(&format!("2026-10-12T09:{:02}:00Z", mix.below(60))),
            _ => cps("2026-10-12T09:00:00.000000Z"),
        });
    }
    let compacted = mix.below(2) == 1;
    Args {
        token,
        since,
        scopes,
        times,
        compacted,
    }
}

fn instruction(a: &Args) -> PyStr {
    cb::in_session_instruction(
        &a.token,
        a.since.as_deref(),
        &a.scopes,
        &a.times,
        a.compacted,
    )
}

fn args_of(r: &Value) -> Args {
    Args {
        token: s(&r["token"]),
        since: r["since"].as_str().map(cps),
        scopes: strs(&r["scopes"]),
        times: strs(&r["times"]),
        compacted: r["compacted"].as_bool().unwrap(),
    }
}

fn opt_text(o: &Value, name: &str) -> Option<PyStr> {
    match o.get(name) {
        Some(Value::Null) => None,
        _ => Some(common::text_field(o, name)),
    }
}

fn int(v: &PyValue) -> String {
    match v {
        PyValue::Int(d) => d.clone(),
        other => panic!("not an int: {other:?}"),
    }
}

fn row(r: &Value) -> LogRow {
    LogRow {
        seq: r["seq"].as_i64().unwrap(),
        ts: r["ts"].as_str().unwrap().to_string(),
        session: None,
        kind: "capture".to_string(),
        payload: r["payload"].as_str().unwrap().to_string(),
        prev_mac: String::new(),
        mac: String::new(),
    }
}

fn check_batch(got: &Batch, o: &Value) {
    assert_eq!(got.batch, common::text_field(o, "batch"));
    assert_eq!(got.token, common::text_field(o, "token"));
    assert_eq!(got.session_id, common::text_field(o, "session_id"));
    assert_eq!(got.opened_at.isoformat(), o["opened_at"].as_str().unwrap());
    assert_eq!(got.seq.to_string(), o["seq"].as_str().unwrap());
    assert_eq!(got.mode, common::text_field(o, "mode"));
    assert_eq!(int(&got.offset), o["offset"].as_str().unwrap());
    assert_eq!(
        int(&got.transcript_bytes),
        o["transcript_bytes"].as_str().unwrap()
    );
    assert_eq!(got.transcript_path, opt_text(o, "transcript_path"));
    assert_eq!(got.worktree_root, opt_text(o, "worktree_root"));
}

fn check_reader(kind: &str, r: &Value) {
    let lr = row(r);
    let o = &r["o"];
    match kind {
        "batch" => match rows::batch_of(&lr).unwrap() {
            None => assert!(o.is_null(), "expected a batch"),
            Some(b) => check_batch(&b, o),
        },
        "close" => match rows::close_of(&lr).unwrap() {
            None => assert!(o.is_null(), "expected a close"),
            Some(c) => {
                assert_eq!(c.batch, common::text_field(o, "batch"));
                assert_eq!(c.session_id, common::text_field(o, "session_id"));
                assert_eq!(c.outcome, common::text_field(o, "outcome"));
                assert_eq!(int(&c.watermark), o["watermark"].as_str().unwrap());
                assert_eq!(
                    int(&c.transcript_bytes),
                    o["transcript_bytes"].as_str().unwrap()
                );
                assert_eq!(c.closed_at.isoformat(), o["closed_at"].as_str().unwrap());
                let want: Vec<(PyStr, Vec<PyStr>)> = o["relations_pending"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| (s(&p[0]), strs(&p[1])))
                    .collect();
                assert_eq!(c.relations_pending, want);
            }
        },
        "member" => match rows::member_of(&lr).unwrap() {
            None => assert!(o.is_null(), "expected a member"),
            Some(m) => {
                assert_eq!(m.batch, common::text_field(o, "batch"));
                assert_eq!(m.memory_id, common::text_field(o, "memory_id"));
                assert_eq!(m.body_hash, common::text_field(o, "body_hash"));
                assert_eq!(m.harness_session, opt_text(o, "harness_session"));
                assert_eq!(m.server_session, opt_text(o, "server_session"));
                assert_eq!(m.joined_by, common::text_field(o, "joined_by"));
                assert_eq!(m.seq.to_string(), o["seq"].as_str().unwrap());
                let want = match &o["review"] {
                    Value::Null => None,
                    v => Some(common::neutral(v)),
                };
                assert_eq!(m.review, want);
            }
        },
        _ => unreachable!(),
    }
}

fn hash_answer(t: &[u32]) -> Value {
    match cb::body_hash(t) {
        Ok(h) => json!(h),
        Err(e) => json!(e.name()),
    }
}

fn blocks() -> (u64, String) {
    let mut digest = Sha256::new();
    let mut count = 0;
    for start in (0..0x110000u32).step_by(256) {
        let mut text = Vec::new();
        for c in (start..start + 256).filter(|c| !(0xD800..=0xDFFF).contains(c)) {
            text.push(c);
            text.push(u32::from(b'a'));
        }
        if text.is_empty() {
            continue;
        }
        let h = cb::body_hash(&text).expect("no surrogate");
        digest.update(format!("{start:x}:{h}\n"));
        count += 1;
    }
    (count, common::hex(&digest.finalize()))
}

fn check(r: &Value) {
    match r["k"].as_str().unwrap() {
        "scopes" => assert_eq!(utf8(&cb::scopes_line(&strs(&r["s"]))), r["o"]),
        "instr" => assert_eq!(utf8(&instruction(&args_of(r))), r["o"]),
        "longest" => {
            let out = instruction(&args_of(r));
            assert!(out.len() <= cb::INSTRUCTION_MAX_CHARS);
            assert_eq!(out.len() as u64, r["n"].as_u64().unwrap());
            assert_eq!(
                common::hex(&Sha256::digest(utf8(&out).as_bytes())),
                r["sha"].as_str().unwrap()
            );
        }
        "sweep" => {
            let mut mix = Mix(r["seed"].as_u64().unwrap());
            let count = r["count"].as_u64().unwrap();
            let mut digest = Sha256::new();
            let mut longest = 0;
            for _ in 0..count {
                let out = instruction(&sweep_args(&mut mix));
                longest = longest.max(out.len());
                digest.update(format!("{}:{}\n", out.len(), utf8(&out)));
            }
            assert!(longest <= cb::INSTRUCTION_MAX_CHARS);
            assert_eq!(longest as u64, r["max_len"].as_u64().unwrap());
            assert_eq!(
                common::hex(&digest.finalize()),
                r["sha"].as_str().unwrap(),
                "sweep digest"
            );
        }
        "mint" => {
            let raw: [u8; cb::TOKEN_BYTES] =
                common::unhex(r["b"].as_str().unwrap()).try_into().unwrap();
            assert_eq!(cb::mint_token(raw), r["o"].as_str().unwrap());
        }
        "token_of" => {
            let got = cb::token_of(&common::text_field(r, "s"));
            let want = match r.get("o") {
                Some(Value::Null) => None,
                _ => Some(common::text_field(r, "o")),
            };
            assert_eq!(got, want);
        }
        "is_token" => assert_eq!(json!(cb::is_token(&common::text_field(r, "t"))), r["o"]),
        "body_hash" => assert_eq!(hash_answer(&common::text_field(r, "t")), r["o"]),
        "expired" => {
            let lr = LogRow {
                seq: 1,
                ts: r["ts"].as_str().unwrap().to_string(),
                session: None,
                kind: "capture".to_string(),
                payload: r#"{"batch":"b1","token":"0123456789abcdef","session_id":"s1"}"#
                    .to_string(),
                prev_mac: String::new(),
                mac: String::new(),
            };
            let batch = rows::batch_of(&lr).unwrap().unwrap();
            let now = DateTime::from_isoformat(&cps(r["now"].as_str().unwrap())).unwrap();
            let got = match batch.expired(&now) {
                Ok(b) => json!(b),
                Err(e) => json!(e.name()),
            };
            assert_eq!(got, r["o"]);
        }
        k @ ("batch" | "close" | "member") => check_reader(k, r),
        "blocks" => {
            let (count, sha) = blocks();
            assert_eq!(count, r["count"].as_u64().unwrap(), "block count");
            assert_eq!(sha, r["sha"].as_str().unwrap(), "block digest");
        }
        other => panic!("unknown row kind {other}"),
    }
}

fn check_header(h: &Value) {
    assert_eq!(h["rules"], cb::CAPTURE_RULES);
    assert_eq!(h["rules_len"], cps(cb::CAPTURE_RULES).len());
    assert_eq!(
        h["rules_sha"],
        common::hex(&Sha256::digest(cb::CAPTURE_RULES.as_bytes()))
    );
    assert_eq!(h["max_chars"], cb::INSTRUCTION_MAX_CHARS);
    assert_eq!(h["max_times"], cb::MAX_PROMPT_TIMES);
    assert_eq!(h["setup_note"], cb::SETUP_NOTE);
    assert_eq!(h["source_prefix"], cb::SOURCE_PREFIX);
    assert_eq!(h["token_bytes"], cb::TOKEN_BYTES);
    assert_eq!(h["token_pattern"], cb::TOKEN_PATTERN);
    assert_eq!(
        h["ttl_seconds"].as_f64().unwrap() as i128 * 1_000_000,
        cb::BATCH_TTL_US
    );
    assert_eq!(
        h["modes"],
        json!([cb::MODE_CHECKPOINT, cb::MODE_CHECKPOINT_COMPACTED])
    );
    assert_eq!(
        h["outcomes"],
        json!([
            cb::OUTCOME_SETTLED,
            cb::OUTCOME_INTERRUPTED,
            cb::OUTCOME_EXPIRED,
            cb::OUTCOME_FAILED
        ])
    );
    assert_eq!(h["outcome_set"], json!(cb::OUTCOMES));
    assert_eq!(
        h["joined_by"],
        json!([cb::JOINED_BY_STOP_SESSION, cb::JOINED_BY_BRIDGE])
    );
    assert_eq!(
        h["rule_names"],
        json!([cb::TOKEN_UNKNOWN, cb::BATCH_CLOSED, cb::BATCH_EXPIRED])
    );
    let errors = [
        CaptureBatchError::Capture(String::new()),
        CaptureBatchError::BatchAlreadyOpen(String::new()),
        CaptureBatchError::BatchClosed(String::new()),
    ];
    let want: Vec<Value> = errors
        .iter()
        .enumerate()
        .map(|(i, e)| {
            json!([
                e.name(),
                if i == 0 {
                    "RuntimeError"
                } else {
                    "CaptureError"
                }
            ])
        })
        .collect();
    assert_eq!(h["errors"], json!(want));
}

fn run(test: &str, file: &str) {
    let lines = common::jsonl(file);
    let header = &lines[0];
    let rows = &lines[1..];
    assert_eq!(header["cases"].as_u64().unwrap() as usize, rows.len());
    if header["k"] == "consts" {
        check_header(header);
    }
    let mut ledger = Ledger::new(test, file);
    for (i, r) in rows.iter().enumerate() {
        ledger.case(format!("line {} {}", i + 2, r["k"]), || check(r));
    }
    ledger.finish(rows.len());
}

#[test]
fn capture_batch_every_case() {
    run("capture_batch_every_case", "capture_batch.jsonl");
}

#[test]
fn capture_batch_unicode_every_case() {
    run(
        "capture_batch_unicode_every_case",
        "capture_batch_unicode.jsonl",
    );
}
