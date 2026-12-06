//! Every case of `write_gates_chain_posix.jsonl`: `apply_write_gates`
//! over the default chain where it reaches the scope mismatch gate, whose
//! store read folds separators and reads the home as `PosixPath` does.

#![cfg(unix)]

mod common;

use common::write_gates::check_chain;

#[test]
fn write_gates_chain_posix_every_case() {
    let name = "write_gates_chain_posix.jsonl";
    let lines = common::jsonl(name);
    let (header, rows) = lines.split_first().expect("a header");
    let mut checked = 0;
    let mut bad = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        for b in check_chain(row) {
            bad.push(format!("row {i} ({}): {b}", row["body"]));
        }
        checked += 1;
    }
    assert!(bad.is_empty(), "{name}:\n{}", bad.join("\n"));
    let cases = usize::try_from(header["cases"].as_u64().expect("cases")).expect("usize");
    common::assert_count(name, checked, cases);
}
