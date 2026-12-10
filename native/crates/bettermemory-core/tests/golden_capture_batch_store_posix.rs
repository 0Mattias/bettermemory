//! Every case of `capture_batch_store_posix.jsonl`: `daily_count` given
//! a naive `now`, which the reference reads in the local zone, under the
//! fixed offset the file records. POSIX only: the generator sets `TZ`
//! with `time.tzset`.

#![cfg(unix)]

mod capture_batch_store_support;
#[path = "capture_batch_store_support/cases.rs"]
mod cases;
mod common;

#[test]
fn capture_batch_store_posix_every_case() {
    cases::every_case(
        "capture_batch_store_posix_every_case",
        "capture_batch_store_posix.jsonl",
    );
}
