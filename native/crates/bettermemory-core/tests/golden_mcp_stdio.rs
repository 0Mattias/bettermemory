//! `mcp_stdio.jsonl` against `mcp_stdio`: each stream row's cuts read by
//! `read_lines`, every line handed on at the same read with the same text,
//! and each through `read_line` to the same member and dump or dropped;
//! each write row's dump framed by `frame` with `"\n"` and `"\r\n"` to the
//! same bytes; the two sweep rows' streams rebuilt by the generator's rule
//! and compared by count and SHA-256. Gated on pydantic-core, whose
//! verdicts these are.

mod common;

use bettermemory_core::json::{dumps, DumpOptions};
use bettermemory_core::mcp_stdio::{frame, read_line, read_lines, Inbound};
use bettermemory_core::unicode::to_string;
use common::parity::Ledger;
use common::{hex, jsonl, unhex};
use serde_json::Value;
use sha2::{Digest, Sha256};

const FILE: &str = "mcp_stdio.jsonl";

/// A text spelled as a string or pieces (`[unit, count]` for a run).
fn unpiece(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(pieces) => pieces
            .iter()
            .map(|p| bytes_piece(p, false))
            .map(|b| String::from_utf8(b).expect("text"))
            .collect(),
        other => panic!("pieces: {other}"),
    }
}

/// One piece of a cut: a string's UTF-8, `[string, n]`, or `{"hex": h}`.
fn bytes_piece(p: &Value, hex_allowed: bool) -> Vec<u8> {
    match p {
        Value::String(s) => s.as_bytes().to_vec(),
        Value::Array(run) => {
            let n = usize::try_from(run[1].as_u64().expect("count")).expect("count");
            run[0].as_str().expect("unit").repeat(n).into_bytes()
        }
        Value::Object(o) if hex_allowed => unhex(o["hex"].as_str().expect("hex")),
        other => panic!("piece: {other}"),
    }
}

fn cut_of(v: &Value) -> Vec<u8> {
    v.as_array()
        .expect("a cut")
        .iter()
        .flat_map(|p| bytes_piece(p, true))
        .collect()
}

/// The member and its dump as `json.dumps` writes it, or None: dropped.
fn verdict(line: &str) -> Option<(String, String)> {
    match read_line(line) {
        Inbound::Message(m) => {
            let dump =
                to_string(&dumps(&m.dump(), DumpOptions::DEFAULT).expect("dumps")).expect("ascii");
            Some((m.kind().to_owned(), dump))
        }
        Inbound::Dropped => None,
        Inbound::NotPorted(why) => panic!("declined a line: {why}"),
    }
}

fn check_stream(row: &Value) {
    let cuts: Vec<Vec<u8>> = row["cuts"]
        .as_array()
        .expect("cuts")
        .iter()
        .map(cut_of)
        .collect();
    let got = read_lines(cuts.iter().map(Vec::as_slice));
    let want = row["lines"].as_array().expect("lines");
    assert_eq!(got.len(), want.len(), "lines handed on");
    for ((at, line), w) in got.iter().zip(want) {
        assert_eq!(
            serde_json::json!(at),
            w["at"],
            "the read that hands on {line:?}"
        );
        assert_eq!(*line, unpiece(&w["line"]));
        match verdict(line) {
            Some((kind, dump)) => {
                assert!(
                    w.get("dropped").is_none(),
                    "read a line the reference drops: {line:?}"
                );
                assert_eq!(Some(kind.as_str()), w["kind"].as_str());
                assert_eq!(dump, unpiece(&w["dump"]));
            }
            None => assert_eq!(
                w["dropped"], true,
                "dropped a line the reference reads: {line:?}"
            ),
        }
    }
}

fn check_write(row: &Value) {
    let dump = row["dump"].as_str().expect("dump");
    assert_eq!(Some(hex(&frame(dump, "\n")).as_str()), row["lf"].as_str());
    assert_eq!(
        Some(hex(&frame(dump, "\r\n")).as_str()),
        row["crlf"].as_str()
    );
}

/// The generator's `LCG`: Knuth's MMIX constants, the state's top 31 bits.
struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        usize::try_from(self.0 >> 33).expect("31 bits") % n
    }
}

fn hex_list(v: &Value) -> Vec<Vec<u8>> {
    v.as_array()
        .expect("a list")
        .iter()
        .map(|h| unhex(h.as_str().expect("hex")))
        .collect()
}

/// `gen_mcp_stdio.mutations`: the sweep's streams, as cuts.
fn mutations(seed: u64, count: usize, bases: &[Vec<u8>], tokens: &[Vec<u8>]) -> Vec<Vec<Vec<u8>>> {
    let mut rng = Lcg(seed);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let mut data = bases[rng.below(bases.len())].clone();
        for _ in 0..1 + rng.below(3) {
            let kind = rng.below(3);
            let at = rng.below(data.len() + 1);
            let token = &tokens[rng.below(tokens.len())];
            let end = (at + 1).min(data.len());
            match kind {
                0 => drop(data.splice(at..at, token.iter().copied())),
                1 => drop(data.splice(at..end, [])),
                _ => drop(data.splice(at..end, token.iter().copied())),
            }
        }
        let mut cuts = Vec::new();
        let mut i = 0;
        while i < data.len() {
            let n = 1 + rng.below(8);
            cuts.push(data[i..(i + n).min(data.len())].to_vec());
            i += n;
        }
        out.push(cuts);
    }
    out
}

fn check_mutations(row: &Value) {
    let count = usize::try_from(row["count"].as_u64().expect("count")).expect("count");
    let streams = mutations(
        row["seed"].as_u64().expect("seed"),
        count,
        &hex_list(&row["bases"]),
        &hex_list(&row["tokens"]),
    );
    let mut digest = Sha256::new();
    let (mut lines, mut dropped) = (0, 0);
    for cuts in &streams {
        for (at, line) in read_lines(cuts.iter().map(Vec::as_slice)) {
            let said = match verdict(&line) {
                Some((kind, dump)) => format!("{kind} {dump}"),
                None => {
                    dropped += 1;
                    "drop".to_owned()
                }
            };
            lines += 1;
            digest.update(format!("{at} {} {said}\n", hex(line.as_bytes())).as_bytes());
        }
        digest.update(b"|\n");
    }
    assert_eq!(serde_json::json!(streams.len()), row["count"]);
    assert_eq!(serde_json::json!(lines), row["lines"]);
    assert_eq!(serde_json::json!(dropped), row["dropped"]);
    assert_eq!(
        Some(hex(&digest.finalize()).as_str()),
        row["sha256"].as_str()
    );
}

/// `gen_mcp_stdio.decode_streams`: every string of one to three bytes over
/// `alphabet`, the first byte varying slowest.
fn decode_streams(alphabet: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for n in 1..=3u32 {
        for mut i in 0..alphabet.len().pow(n) {
            let mut data = Vec::new();
            for _ in 0..n {
                data.insert(0, alphabet[i % alphabet.len()]);
                i /= alphabet.len();
            }
            out.push(data);
        }
    }
    out
}

fn said(lines: &[(usize, String)]) -> String {
    let items: Vec<String> = lines
        .iter()
        .map(|(at, line)| format!("{at}:{}", hex(line.as_bytes())))
        .collect();
    items.join(" ")
}

fn check_decode(row: &Value) {
    let streams = decode_streams(&unhex(row["bytes"].as_str().expect("bytes")));
    let (mut whole, mut single) = (Sha256::new(), Sha256::new());
    for data in &streams {
        whole.update(said(&read_lines([data.as_slice()])).as_bytes());
        whole.update(b"\n");
        single.update(said(&read_lines(data.chunks(1))).as_bytes());
        single.update(b"\n");
    }
    assert_eq!(serde_json::json!(streams.len()), row["count"]);
    assert_eq!(
        Some(hex(&whole.finalize()).as_str()),
        row["whole_sha256"].as_str()
    );
    assert_eq!(
        Some(hex(&single.finalize()).as_str()),
        row["single_sha256"].as_str()
    );
}

#[test]
fn every_stream_is_read_and_every_message_written_as_the_reference_does() {
    let rows = jsonl(FILE);
    let header = &rows[0];
    assert_eq!(header["fixture"], "mcp_stdio");
    let mut ledger = Ledger::new(
        "every_stream_is_read_and_every_message_written_as_the_reference_does",
        FILE,
    );
    let mut checked = 0;
    for row in &rows[1..] {
        checked += 1;
        match row["sweep"].as_str() {
            Some("decode") => ledger.case("decode", || check_decode(row)),
            Some("mutations") => ledger.case("mutations", || check_mutations(row)),
            Some(other) => panic!("sweep {other}"),
            None => {
                let name = row["name"].as_str().expect("name").to_owned();
                if row.get("dump").is_some() && row.get("lines").is_none() {
                    ledger.case(name, || check_write(row));
                } else {
                    ledger.case(name, || check_stream(row));
                }
            }
        }
    }
    assert_eq!(serde_json::json!(checked), header["cases"]);
    ledger.finish(checked);
}

#[test]
fn the_rows_cover_each_member_a_drop_a_held_line_and_both_sweeps() {
    let rows = jsonl(FILE);
    let mut kinds = std::collections::BTreeSet::new();
    let mut held = false;
    let mut sweeps = 0;
    for row in &rows[1..] {
        if row.get("sweep").is_some() {
            sweeps += 1;
            continue;
        }
        let cuts = row
            .get("cuts")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        for line in row
            .get("lines")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            kinds.insert(line["kind"].as_str().unwrap_or("dropped").to_owned());
            held |= line["at"].as_u64() == Some(u64::try_from(cuts).expect("count")) && cuts > 0;
        }
    }
    assert_eq!(kinds.len(), 5, "{kinds:?}");
    assert!(held, "no line waits for the end of input");
    assert_eq!(sweeps, 2);
}
