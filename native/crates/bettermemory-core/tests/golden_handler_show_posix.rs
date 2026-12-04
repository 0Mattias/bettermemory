//! Every case of `handler_show_posix.jsonl` (POSIX only) against
//! `handlers::show::memory_show`: the legs opened at the caller's
//! checkout and at a record's home over the scripted passes, the anchors
//! a cited path projects, a drift report's slashed paths, and an origin
//! holding a surrogate (ENG-305, reproduced: a lone surrogate raises
//! `UnicodeEncodeError`). `handler_show_not_posix` records the gap off
//! POSIX as class os.
#![cfg(unix)]

mod common;

use bettermemory_core::fsdata::Flavour;

#[test]
fn every_posix_show_is_the_reference_s() {
    let checked = common::handler_show::check_file("handler_show_posix.jsonl", Flavour::Posix);
    assert!(checked >= 15, "{checked} cases");
}
