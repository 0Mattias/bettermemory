//! `capture_batch_store_posix.jsonl` and
//! `capture_batch_store_posix_python.jsonl` have no Windows case: their generator
//! sets `TZ` through `time.tzset`, which Windows lacks. A naive `now` in
//! `daily_count` is checked here by `capture_batch_store_kills.rs`, which
//! runs everywhere.

#![cfg(not(unix))]

mod common;

#[test]
fn the_naive_daily_count_fixture_has_no_case_here() {
    for file in [
        "capture_batch_store_posix.jsonl",
        "capture_batch_store_posix_python.jsonl",
    ] {
        common::parity::record(
            "golden_capture_batch_store_posix",
            file,
            "os",
            0,
            &["every case of the fixture".to_owned()],
            &["the generator sets TZ with time.tzset; Windows has no case".to_owned()],
        );
    }
}
