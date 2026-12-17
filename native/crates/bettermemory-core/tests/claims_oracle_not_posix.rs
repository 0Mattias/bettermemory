//! `claims_oracle_posix.jsonl` has no Windows case: its trees hold links,
//! a FIFO and a mode-000 file and directory, and the Windows flavour of
//! `realpath`, which `check_claim` resolves its root and every claimed
//! path through, is not ported (it declines). Here the gap is recorded.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_claims_oracle_fixture_has_no_case_here() {
    common::parity::record(
        "golden_claims_oracle_posix",
        "claims_oracle_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["POSIX trees (links, a FIFO, modes); Windows realpath is not ported".to_owned()],
    );
}
