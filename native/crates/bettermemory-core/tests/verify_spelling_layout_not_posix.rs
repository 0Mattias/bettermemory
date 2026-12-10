//! `verify_spelling_layout_posix.jsonl` has no Windows case: its generator
//! makes a repository with the host's git, and the port resolves the root
//! and reads the listing's memo key through `realpath` and the owner's
//! check, which the Windows flavour does not port (ENG-124): there
//! `literal_floor` declines where it must find the root, and
//! `read_blobs` passes the discovery rule's NotPorted out as
//! `LayoutError::NotPorted`. `golden_verify_spelling_layout_posix.rs` runs
//! on POSIX only; here the gap is recorded. `golden_verify_spelling_layout.rs`,
//! `verify_spelling_layout_kills.rs` and
//! `verify_spelling_layout_robustness.rs` run everywhere.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_spelling_layout_fixture_has_no_case_here() {
    common::parity::record(
        "golden_verify_spelling_layout_posix",
        "verify_spelling_layout_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &[
            "the fixture makes a repository with the host's git and resolves its root \
             and the listing's memo key through realpath and the owner's check, which \
             the Windows flavour declines (not ported)"
                .to_owned(),
        ],
    );
}
