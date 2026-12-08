//! `origin_patch_posix.jsonl` has no Windows case: its generator makes a
//! repository with the host's git and a link, and reads the memos' keys
//! through the owner's check and `realpath`, which the Windows flavour does
//! not port (ENG-124): `HostKeys` reads no key there, so every window is
//! listed and bounded uncached, the same answers the reference keeps.
//! `golden_origin_patch_posix.rs` runs on POSIX only; here the gap is
//! recorded. `golden_origin_patch.rs`, `origin_patch_kills.rs` and
//! `origin_patch_robustness.rs` run everywhere.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_patch_fixture_has_no_case_here() {
    common::parity::record(
        "golden_origin_patch_posix",
        "origin_patch_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &[
            "the fixture makes a repository with the host's git and a link and reads \
             the memos' keys through the owner's check and realpath, which the Windows \
             flavour declines (not ported)"
                .to_owned(),
        ],
    );
}
