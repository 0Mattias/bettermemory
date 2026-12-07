//! `doctor_store.jsonl`, `doctor_store_posix.jsonl` and
//! `doctor_store_sqlite.jsonl` have no Windows case: their paths, the
//! keys directory and the key's path are the host's spelling, and the
//! missing-store cases make links. `golden_doctor_store.rs` and
//! `golden_doctor_store_posix.rs` run on POSIX only; here the gaps are
//! recorded. `doctor_store_kills.rs` and `doctor_store_robustness.rs`
//! run everywhere.

#![cfg(not(unix))]

mod common;

#[test]
fn the_doctor_store_fixtures_have_no_case_here() {
    for (test, file) in [
        ("golden_doctor_store", "doctor_store.jsonl"),
        ("golden_doctor_store", "doctor_store_sqlite.jsonl"),
        ("golden_doctor_store_posix", "doctor_store_posix.jsonl"),
    ] {
        common::parity::record(
            test,
            file,
            "os",
            0,
            &["every case of the fixture".to_owned()],
            &[
                "the fixture's paths are the host's spelling (POSIX); Windows has no case; \
                 under the Windows flavour fsdata answers NotPorted for realpath and abspath \
                 (ENG-124), which the binding of the open will meet"
                    .to_owned(),
            ],
        );
    }
}
