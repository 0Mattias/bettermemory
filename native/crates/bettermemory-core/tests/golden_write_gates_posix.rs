//! Every case of `write_gates_posix.jsonl` against
//! `write_gates::ScopeMismatchGate`: a recording store, the row's home and
//! a probe table; the result, the context's lists, the store's calls and
//! the paths probed. The fixture folds separators by `os.sep` and
//! `os.altsep` and reads the home through `PosixPath`, so it exists on
//! POSIX only (`write_gates_not_posix`).

#![cfg(unix)]

mod common;

use bettermemory_core::write_gates::SCOPE_MISMATCH_HINT;
use common::write_gates::check;

#[test]
fn write_gates_posix_every_case() {
    let name = "write_gates_posix.jsonl";
    let lines = common::jsonl(name);
    let (header, rows) = lines.split_first().expect("a header");
    assert_eq!(header["hint"], SCOPE_MISMATCH_HINT);
    let mut checked = 0;
    let mut bad = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        for b in check(row) {
            bad.push(format!("row {i} ({}): {b}", row["body"]));
        }
        checked += 1;
    }
    assert!(bad.is_empty(), "{name}:\n{}", bad.join("\n"));
    let cases = usize::try_from(header["cases"].as_u64().expect("cases")).expect("usize");
    common::assert_count(name, checked, cases);
}
