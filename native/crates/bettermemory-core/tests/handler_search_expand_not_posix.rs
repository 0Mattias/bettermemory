//! `handler_search_expand_posix.jsonl` has no Windows case: its generator
//! opens the scripted passes at `str(Path(cwd))`, which spells the caller's
//! folder with backslashes on Windows, as `commit_legs_posix.jsonl` does.
//! `golden_handler_search_expand_posix.rs` and the legs cases of
//! `handler_search_expand_kills.rs` run on POSIX only; here the gap is
//! recorded. The scripted file, `handler_search_expand.jsonl`, runs
//! everywhere. Under the Windows flavour the legs resolve no path of their
//! own here; the crate's stated Windows gap (ENG-124) is that `realpath`
//! and `abspath` decline.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_search_expand_fixture_has_no_case_here() {
    common::parity::record(
        "golden_handler_search_expand_posix",
        "handler_search_expand_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the passes open at the host Path's spelling; Windows has no case".to_owned()],
    );
}
