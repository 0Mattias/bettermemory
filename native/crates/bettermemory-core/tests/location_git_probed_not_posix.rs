//! `githead_discovery.jsonl` is POSIX only (its generator walks trees with
//! links and devices), so `location_git_probed_kills.rs` runs on POSIX
//! only; here the gap is recorded.

#![cfg(not(unix))]

mod common;

#[test]
fn the_probed_binding_has_no_case_here() {
    common::parity::record(
        "location_git_probed_kills",
        "githead_discovery.jsonl",
        "os",
        0,
        &["every probed query of the fixture".to_owned()],
        &["the fixture walks trees with links and devices; Windows has no case".to_owned()],
    );
}
