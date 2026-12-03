//! `write_gates_posix.jsonl` has no Windows case: the scope mismatch gate
//! reads the store's roots through `_roots_of`, which folds `os.altsep`
//! into `os.sep` and reads the home through `WindowsPath`, neither ported
//! (the crate's Windows gap, ENG-124). So the gate declines
//! (`ScopeError::NotPorted`) for a store whose scopes have a root, where
//! the reference on Windows answers. The body gates read no path and run
//! everywhere (`golden_write_gates`); here the gap is recorded and the
//! decline checked.

#![cfg(not(unix))]

mod common;

use bettermemory_core::scope_match::ScopeError;
use bettermemory_core::write_gates::{GateContext, GateError, ScopeMismatchGate, WriteGate};
use common::write_gates::{cps, Deps};

#[test]
fn the_windows_flavour_declines() {
    let mut d = Deps::default();
    d.store.groups = Some(vec![(vec![cps("projects:a")], cps("C:\\w\\a"), 1)]);
    d.home = Some(cps("C:\\Users\\u"));
    let mut gc = GateContext::new(cps("see a here"), vec![cps("projects:b")], cps("fact"));
    assert_eq!(
        ScopeMismatchGate.evaluate(&mut d, &mut gc),
        Err(GateError::Scope(ScopeError::NotPorted))
    );
    assert!(gc.scope_mismatch_hits.is_empty());
}

#[test]
fn the_write_gates_posix_fixture_has_no_case_here() {
    common::parity::record(
        "write_gates_posix_every_case",
        "write_gates_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &[
            "os.sep, os.altsep and WindowsPath's home are not ported; Windows has no case"
                .to_owned(),
        ],
    );
}
