//! `repository_history_readers_posix.jsonl` has no Windows case: there
//! `ntpath.realpath` answers an alternates entry holding a NUL without
//! raising, `CreateProcessW` takes a commit holding a lone surrogate, so
//! git runs and answers nothing, and `_winapi.CreateProcess` refuses a
//! commit holding a NUL with its own text, "embedded null character"
//! (read from CPython's source; the kills test pins it through
//! `Spawn::Windows`). `golden_repository_history_readers_posix.rs`
//! runs on POSIX only; here the gap is recorded. The Windows flavour's
//! `realpath` is not ported (Linear ENG-124), so a reader over it
//! declines. `golden_repository_history_readers.rs` runs everywhere.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_repository_history_readers_fixture_has_no_case_here() {
    common::parity::record(
        "golden_repository_history_readers_posix",
        "repository_history_readers_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["ntpath.realpath of a NUL and CreateProcessW of a lone surrogate raise nothing, and a NUL commit is worded otherwise; Windows has no case".to_owned()],
    );
}
