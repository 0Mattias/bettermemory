//! Every case of `capture_batch_store.jsonl` (not gated) against the
//! native `capture_batch::store`, over the generator's `_Store` and its
//! patched clock (`capture_batch_store_support`). No case reads the local
//! zone; those that do are in `golden_capture_batch_store_posix.rs`.

mod capture_batch_store_support;
#[path = "capture_batch_store_support/cases.rs"]
mod cases;
mod common;

#[test]
fn capture_batch_store_every_case() {
    cases::every_case(
        "capture_batch_store_every_case",
        "capture_batch_store.jsonl",
    );
}
