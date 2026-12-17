//! Every row of `pyre_caprep.jsonl` (unit pyre-caprep) against
//! `pyre::regex`: a capture under a repeat of more than one, built and run
//! as `re` runs it. Each case is asked under the three ways of decision
//! condition 7 (plain, the memo from the first step, as shipped), which
//! must agree with the reference and so with each other; the sweep's
//! patterns and texts are drawn again here by `gen_pyre_caprep._draw` and
//! `_text` and compared by count and digest.

mod common;
mod pyre_api_support;

use bettermemory_core::pyre::memo::{Setting, Way};
use bettermemory_core::pyre::regex::Regex;
use common::parity::Ledger;
use pyre_api_support::{build, line, refusal_name, replaced, Built};
use serde_json::Value;
use sha2::{Digest, Sha256};

const METHODS: [&str; 5] = ["match", "fullmatch", "search", "finditer", "findall"];

/// The three ways of condition 7.
const WAYS: [Setting; 3] = [
    Setting::OFF,
    Setting {
        way: Way::On,
        intervals: true,
    },
    Setting::SHIPPED,
];

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("a text: {v}"))
}

fn codes(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

/// `gen_pyre_caprep._five`.
fn five(b: &Built, t: &[u32], pos: isize, endpos: isize) -> String {
    METHODS.map(|m| line(b, t, pos, endpos, m, true)).join(" ")
}

fn ways(b: &Built) -> Vec<Built> {
    WAYS.iter()
        .map(|&w| Built {
            re: b.re.clone().with_memo(w),
            bytes: b.bytes,
        })
        .collect()
}

fn check_case(row: &Value) -> usize {
    let b = build(row).unwrap_or_else(|e| panic!("{e:?}: {row}"));
    assert_eq!(
        b.re.groups() as u64,
        row["groups"].as_u64().expect("groups")
    );
    let calls = row["calls"].as_array().expect("calls");
    assert!(!calls.is_empty());
    for call in calls {
        let t = codes(text(&call[0]));
        let n = t.len() as isize;
        for (i, w) in ways(&b).iter().enumerate() {
            assert_eq!(five(w, &t, 0, n), text(&call[1]), "way {i}: {row} {call}");
            let r: Vec<String> = ["split", "subn_fn"]
                .iter()
                .map(|m| replaced(w, &t, m, &[], 0).unwrap_or_else(|e| panic!("{e:?}")))
                .collect();
            assert_eq!(r.join(" "), text(&call[2]), "way {i}: {row} {call}");
        }
    }
    calls.len()
}

fn check_refuse(row: &Value) {
    assert_eq!(refusal_name(row), text(&row["refused"]), "{row}");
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

const ATOMS: [&str; 8] = ["a", "b", "c", "a", "b", ".", "[ab]", "x"];
const QUANTS: [&str; 9] = [
    "*", "+", "?", "{2}", "{1,3}", "{0,2}", "{2,}", "{1,20}", "{3,4}",
];

/// `gen_pyre_caprep._draw`.
fn draw(rng: &mut SplitMix64) -> String {
    fn alt(rng: &mut SplitMix64, named: &mut usize, depth: usize) -> String {
        let n = if rng.below(5) < 3 {
            1
        } else {
            2 + rng.below(2)
        };
        (0..n)
            .map(|_| seq(rng, named, depth))
            .collect::<Vec<_>>()
            .join("|")
    }
    fn seq(rng: &mut SplitMix64, named: &mut usize, depth: usize) -> String {
        let n = 1 + rng.below(3);
        let mut out = String::new();
        for _ in 0..n {
            out += &atom(rng, named, depth);
            out += &quant(rng);
        }
        out
    }
    fn atom(rng: &mut SplitMix64, named: &mut usize, depth: usize) -> String {
        let r = rng.below(20);
        if depth >= 3 || r < 9 {
            return ATOMS[rng.below(ATOMS.len())].into();
        }
        if r < 15 {
            return format!("({})", alt(rng, named, depth + 1));
        }
        if r < 17 {
            *named += 1;
            let k = *named;
            return format!("(?P<n{k}>{})", alt(rng, named, depth + 1));
        }
        format!("(?:{})", alt(rng, named, depth + 1))
    }
    fn quant(rng: &mut SplitMix64) -> String {
        if rng.below(20) < 8 {
            return String::new();
        }
        let mut q = QUANTS[rng.below(QUANTS.len())].to_string();
        if rng.below(3) == 0 {
            q.push('?');
        }
        q
    }
    let mut named = 0;
    alt(rng, &mut named, 0)
}

/// `gen_pyre_caprep._text`.
fn draw_text(rng: &mut SplitMix64) -> Vec<u32> {
    let n = rng.below(10);
    (0..n).map(|_| u32::from(b"abc"[rng.below(3)])).collect()
}

fn check_sweep(row: &Value) {
    let mut rng = SplitMix64(row["seed"].as_u64().expect("seed"));
    let patterns = row["patterns"].as_u64().expect("patterns");
    let per = row["texts"].as_u64().expect("texts") as usize;
    let mut digests: Vec<Sha256> = (0..3).map(|_| Sha256::new()).collect();
    let (mut built, mut refused, mut calls) = (0u64, 0u64, 0u64);
    for _ in 0..patterns {
        let pattern = draw(&mut rng);
        let texts: Vec<Vec<u32>> = (0..per).map(|_| draw_text(&mut rng)).collect();
        let Ok(re) = Regex::new(&codes(&pattern), 0) else {
            refused += 1;
            for d in &mut digests {
                d.update(b"refused\n");
            }
            continue;
        };
        built += 1;
        let b = Built { re, bytes: false };
        let all = ways(&b);
        for t in &texts {
            let n = t.len() as isize;
            let starts: &[isize] = if n > 0 { &[0, 1] } else { &[0] };
            for &pos in starts {
                calls += 1;
                for (d, w) in digests.iter_mut().zip(&all) {
                    d.update(five(w, t, pos, n).as_bytes());
                    d.update(b"\n");
                }
            }
        }
    }
    assert_eq!(built, row["built"].as_u64().expect("built"));
    assert_eq!(refused, row["refused"].as_u64().expect("refused"));
    assert_eq!(calls, row["calls"].as_u64().expect("calls"));
    for (i, d) in digests.into_iter().enumerate() {
        assert_eq!(
            common::hex(&d.finalize()),
            text(&row["sha256"]),
            "the sweep under way {i}"
        );
    }
}

#[test]
fn pyre_caprep_every_row() {
    let mut file = common::jsonl("pyre_caprep.jsonl");
    let header = file.remove(0);
    assert_eq!(header["part"], "header");
    assert_eq!(header["fixture"], "pyre_caprep");
    let mut ledger = Ledger::new("pyre_caprep_every_row", "pyre_caprep.jsonl");
    let (mut cases, mut refusals, mut sweeps, mut calls) = (0, 0, 0, 0);
    for row in &file {
        let part = text(&row["part"]);
        let name = format!("{part} {}", row["pattern"]);
        match part {
            "caprep.case" => {
                cases += 1;
                ledger.case(name, || calls += check_case(row));
            }
            "caprep.refuse" => {
                refusals += 1;
                ledger.case(name, || check_refuse(row));
            }
            "caprep.sweep" => {
                sweeps += 1;
                ledger.case(name, || check_sweep(row));
            }
            other => panic!("a part this test does not know: {other}"),
        }
    }
    assert!(cases > 0 && refusals > 0 && sweeps == 1);
    assert!(calls > 0);
    common::assert_count(
        "pyre_caprep.jsonl header",
        file.len(),
        header["rows"].as_u64().expect("rows") as usize,
    );
    ledger.finish(file.len());
}
