//! Every case of `repository_history_readers_posix.jsonl` (POSIX only)
//! against `RepositoryHistory` over the real object reader, asked through
//! `TallyHistory`: an alternates entry holding a NUL (the ValueError of
//! `os.lstat` inside `posixpath.realpath`), and commits holding a lone
//! surrogate or a NUL asked where the reader is incomplete (the
//! UnicodeEncodeError or the ValueError "embedded null byte" the POSIX
//! spawn of git raises before git starts, so git is never run).
//! `repository_history_readers_not_posix.rs` records the gap elsewhere.

#![cfg(unix)]

mod common;

use common::parity::Ledger;
use common::repository_history_readers::run;
use serde_json::Value;

#[test]
fn repository_history_readers_posix_every_case() {
    let name = "repository_history_readers_posix.jsonl";
    let rows = common::jsonl(name);
    assert_eq!(rows[0]["cases"].as_u64().unwrap() as usize, rows.len() - 1);
    let mut ledger = Ledger::new("golden_repository_history_readers_posix", name);
    for case in &rows[1..] {
        ledger.case(case["name"].as_str().unwrap(), || {
            let (got, calls) = run(case);
            assert_eq!(Value::Array(got), case["a"], "case {}", case["name"]);
            assert_eq!(Value::Array(calls), case["g"], "case {}: git", case["name"]);
        });
    }
    ledger.finish(rows.len() - 1);
}
