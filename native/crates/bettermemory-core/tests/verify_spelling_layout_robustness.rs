//! Hostile input for `verify_spelling` and `verify_layout`: sources of
//! tens of thousands of lines and of a megabyte of one byte (time linear
//! in the input), deep brackets, cookies hidden past long blank runs,
//! every byte as a whole source, two megabytes of comments each holding
//! a byte UTF-8 does not read, a batch whose held sizes reach the
//! integer bounds, values of a megabyte for `git_bool`, and thousands of
//! specs. No input panics, in debug or release.

mod common;
mod timing;

use bettermemory_core::origin_patch::MAX_PATCH_STREAM_BYTES;
use bettermemory_core::symbols::MAX_MODULE_BYTES;
use bettermemory_core::unicode::cps;
use bettermemory_core::verify_layout::{decode, single_line_assignments, Decoded, LayoutError};
use bettermemory_core::verify_spelling::{git_bool, literal_pathspecs};
use common::verify_spelling_layout::run_row;
use serde_json::{json, Value};

fn lines(n: usize) -> Vec<u8> {
    (0..n)
        .map(|i| format!("x{i} = {i}\n"))
        .collect::<String>()
        .into_bytes()
}

#[test]
fn many_assignments_are_read_in_linear_time() {
    let (small, large) = (lines(2_000), lines(20_000));
    assert_eq!(single_line_assignments(&small).unwrap().len(), 2_000);
    timing::grows_within(
        "single_line_assignments: 2,000 and 20,000 lines",
        timing::TENFOLD,
        &mut || timing::once(|| single_line_assignments(&small)),
        &mut || timing::once(|| single_line_assignments(&large)),
    );
}

#[test]
fn a_long_first_line_is_decoded_in_linear_time() {
    let line = |n: usize| {
        let mut s = vec![b'#'];
        s.extend(b" coding".repeat(n));
        s.extend_from_slice(b"\nx = 1\n");
        s
    };
    let (small, large) = (line(20_000), line(200_000));
    assert!(matches!(decode(&small), Decoded::Text(..)));
    timing::grows_within(
        "decode: a cookie-shaped line of 140 kB and 1.4 MB",
        timing::TENFOLD,
        &mut || timing::once(|| decode(&small)),
        &mut || timing::once(|| decode(&large)),
    );
}

#[test]
fn a_megabyte_of_one_byte_answers_as_the_reference() {
    // CPython 3.13.13: MemoryError for `-` (the parser's stack), the empty
    // set for every other byte.
    for byte in [
        b'(', b'[', b'-', b'\n', b'\r', b'#', b' ', b'\\', 0xFF, 0xEF, b'\'', 0,
    ] {
        let source = vec![byte; 1 << 20];
        let want = if byte == b'-' {
            Err(LayoutError::MemoryError)
        } else {
            Ok(Default::default())
        };
        assert_eq!(single_line_assignments(&source), want, "{byte:#x}");
    }
}

/// `b'#\xff\n' * n`: every line a comment holding a byte UTF-8 does not
/// read.
fn undecodable_comments(n: usize) -> Vec<u8> {
    b"#\xff\n".repeat(n)
}

#[test]
fn undecodable_bytes_in_comments_are_read_past_in_linear_time() {
    let (small, large) = (undecodable_comments(2_000), undecodable_comments(20_000));
    assert_eq!(single_line_assignments(&small), Ok(Default::default()));
    timing::grows_within(
        "single_line_assignments: 2,000 and 20,000 comments holding 0xff",
        timing::TENFOLD,
        &mut || timing::once(|| single_line_assignments(&small)),
        &mut || timing::once(|| single_line_assignments(&large)),
    );
}

#[test]
fn two_megabytes_of_undecodable_comments_end_within_ten_times_the_reference() {
    // Just under `MAX_MODULE_BYTES`. CPython 3.13.13 reads it in 12 to 19
    // ms on the machine the bound was set on: 120 ms is ten times that, in
    // release (a debug build is held to twenty times as much).
    let source = undecodable_comments(MAX_MODULE_BYTES as usize / 3);
    assert!(source.len() <= MAX_MODULE_BYTES as usize);
    assert_eq!(single_line_assignments(&source), Ok(Default::default()));
    let bound = std::time::Duration::from_millis(120) * if cfg!(debug_assertions) { 20 } else { 1 };
    timing::ends_within(
        "single_line_assignments: 2 MiB of comments",
        bound,
        &mut || timing::wall(|| single_line_assignments(&source)),
    );
}

#[test]
fn every_byte_alone_and_after_an_assignment_answers() {
    for byte in 0..=255u8 {
        for source in [vec![byte], [b"x = 1\n".as_slice(), &[byte]].concat()] {
            assert!(single_line_assignments(&source).is_ok(), "{source:?}");
        }
    }
}

#[test]
fn deep_brackets_are_refused_without_overflowing() {
    // CPython 3.13.13: read to 200 levels, past them the tokenizer's
    // "too many nested parentheses".
    for depth in [100, 199, 200, 201, 1_000, 100_000] {
        let source = format!("x = {}1{}\n", "(".repeat(depth), ")".repeat(depth));
        let want: Vec<&str> = if depth <= 200 { vec!["x"] } else { vec![] };
        let found = single_line_assignments(source.as_bytes()).unwrap();
        let found: Vec<String> = found
            .iter()
            .map(|n| n.iter().map(|&c| char::from_u32(c).unwrap()).collect())
            .collect();
        assert_eq!(found, want, "{depth}");
    }
}

#[test]
fn git_bool_over_a_megabyte_answers() {
    assert!(!git_bool(Some(&vec![0x20; 1 << 20])));
    assert!(!git_bool(Some(&vec![u32::from(b'1'); 1 << 20])));
    let mut padded = vec![0x3000; 1 << 19];
    padded.extend(cps("yes"));
    padded.extend(vec![0x85; 1 << 19]);
    assert!(git_bool(Some(&padded)));
    let names = vec![cps("n"); 100_000];
    assert_eq!(literal_pathspecs(&names, None).len(), 100_000);
}

fn floor_row(held: String, out: Value) -> Value {
    let x1 = "0000000000000000000000000000000000000011";
    let window = format!(
        "\x01{a}\n:000000 100644 {z} {x1} A\ta.py\n",
        a = "a".repeat(40),
        z = "0".repeat(40)
    );
    let held = format!("{x1} blob {held}\n");
    json!({"k": "floor", "cwd": "w", "top": "top", "found": null, "shas": ["a".repeat(40)],
           "specs": ["a.py"], "pathspecs": [":(literal)a.py"],
           "claims": [["literal", "a.py", "X"]], "spell": [],
           "g": [window, held], "blob": out, "refusal": null})
}

#[test]
fn held_sizes_at_the_integer_bounds_block_without_a_read() {
    for size in [
        (u128::from(MAX_MODULE_BYTES) + 1).to_string(),
        MAX_PATCH_STREAM_BYTES.to_string(),
        u64::MAX.to_string(),
        u128::MAX.to_string(),
        "9".repeat(4_300),
    ] {
        let (answer, calls, _) = run_row(&floor_row(size.clone(), Value::Null));
        assert_eq!(answer["paths"], json!(["a.py"]), "{size}");
        assert_eq!(
            calls.as_array().unwrap().len(),
            2,
            "{size}: git read no blob"
        );
    }
}

#[test]
fn a_batch_claiming_more_than_it_holds_is_no_answer() {
    let x1 = "0000000000000000000000000000000000000011";
    let out = format!("{x1} blob {MAX_MODULE_BYTES}\nX = 1\n");
    let (answer, _, failed) = run_row(&floor_row(
        MAX_MODULE_BYTES.to_string(),
        json!({"rc": 0, "out": out}),
    ));
    assert_eq!(answer["paths"], json!(["a.py"]));
    assert_eq!(failed, 1);
}

#[test]
fn thousands_of_specs_are_spelled_without_git_where_none_varies() {
    let specs: Vec<String> = (0..20_000).map(|i| format!("src/m{i}.py")).collect();
    let row = json!({"k": "spelled", "cwd": "w", "specs": specs, "top": "top",
                     "anchor": "a".repeat(40), "since": null, "found": null, "env": null,
                     "g": [], "pairs": []});
    let (answer, calls, _) = run_row(&row);
    assert_eq!(answer, json!({"chosen": [], "declined": false}));
    assert_eq!(calls, json!([]));
}
