//! Every case of `handler_show.jsonl` (not gated) against
//! `handlers::show::memory_show`: each show's response, the recorder's
//! rows and every scripted read in order (`gen_handler_show.py`).

mod common;

use bettermemory_core::handlers::show::DESC_MEMORY_SHOW;

const FILE: &str = "handler_show.jsonl";

/// POSIX only: off Unix the commit legs' anchor scan declines
/// (`NotPorted`), so a show whose legs run raises where the reference
/// answers; `handler_show_not_posix.rs` records the gap.
#[test]
#[cfg(unix)]
fn every_show_is_the_reference_s() {
    use bettermemory_core::fsdata::Flavour;
    let checked = common::handler_show::check_file(FILE, Flavour::Posix);
    assert!(checked >= 30, "{checked} cases");
}

#[test]
fn the_description_is_the_reference_s() {
    let rows = common::jsonl(FILE);
    assert_eq!(rows[0]["desc"].as_str(), Some(DESC_MEMORY_SHOW));
}
