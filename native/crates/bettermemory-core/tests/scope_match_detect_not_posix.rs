//! `scope_match_detect_posix.jsonl` and `scope_match_detect_unicode.jsonl`
//! have no Windows case: the reference folds `os.altsep` (`/`) into
//! `os.sep` (`\`) there and reads the home through `WindowsPath`, which
//! the crate does not port (its Windows gap, ENG-124), so the two passes,
//! `detect_scope_mismatch` on a non-empty body, `collect_project_roots`
//! and `project_scopes_and_roots` decline. An empty body is the empty
//! report there too, before anything is read, and `collect_project_scopes`
//! reads no separator and answers as everywhere.
//! `golden_scope_match_detect_posix.rs`, `scope_match_detect_kills.rs` and
//! `scope_match_detect_robustness.rs` run on POSIX only; here the gap is
//! recorded and the decline checked.

#![cfg(not(unix))]

mod common;

use bettermemory_core::fsdata::StdFs;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::records::Memory;
use bettermemory_core::scope_match::detect::{
    collect_project_roots, collect_project_scopes, detect_scope_mismatch, project_name_matches,
    project_root_matches, project_scopes_and_roots, ComputedScopes, Found, ScopeGroup,
    ScopeMemoKey, ScopeStore,
};
use bettermemory_core::scope_match::{volume_probe, ScopeError, ScopeMismatchReport};

fn cps(t: &str) -> PyStr {
    t.chars().map(u32::from).collect()
}

/// A store whose digest holds one group.
struct OneGroup;

impl ScopeStore for OneGroup {
    fn digest_scope_groups(&mut self) -> Option<Vec<ScopeGroup>> {
        Some(vec![(vec![cps("projects:a")], cps("C:\\w\\a"), 1)])
    }

    fn digest_memo(
        &mut self,
        _key: &ScopeMemoKey,
        compute: &mut dyn FnMut(&mut Self) -> ComputedScopes,
    ) -> ComputedScopes {
        compute(self)
    }

    fn load_all(&mut self) -> Vec<Memory> {
        Vec::new()
    }
}

#[test]
fn the_windows_flavour_declines() {
    let home = cps("C:\\Users\\u");
    let home = Some(home.as_slice());
    let fs = StdFs;
    let mut probe = volume_probe(&fs);
    let scope = cps("projects:a");
    let roots = vec![(scope.clone(), cps("C:\\w\\a"))];
    let body = cps("see a and C:\\w\\a\\x");
    let scopes = std::slice::from_ref(&scope);
    assert_eq!(
        detect_scope_mismatch(&[], &[], scopes, &roots, home, &mut probe),
        Ok(ScopeMismatchReport::default())
    );
    assert_eq!(
        detect_scope_mismatch(&body, &[], scopes, &roots, home, &mut probe),
        Err(ScopeError::NotPorted)
    );
    let mut found = Found::default();
    assert_eq!(
        project_name_matches(&body, &[], scopes, &roots, &mut found, home, &mut probe),
        Err(ScopeError::NotPorted)
    );
    assert_eq!(
        project_root_matches(&body, &[], &roots, &mut found, home, &mut probe),
        Err(ScopeError::NotPorted)
    );
    assert_eq!(found, Found::default());
    let none: [Memory; 0] = [];
    assert!(collect_project_scopes(&none).is_empty());
    assert_eq!(
        collect_project_roots(&none, home, &mut probe),
        Err(ScopeError::NotPorted)
    );
    assert_eq!(
        project_scopes_and_roots(&mut OneGroup, home, &mut probe),
        Err(ScopeError::NotPorted)
    );
}

#[test]
fn the_scope_match_detect_fixtures_have_no_case_here() {
    for (test, file) in [
        (
            "scope_match_detect_posix_every_case",
            "scope_match_detect_posix.jsonl",
        ),
        (
            "scope_match_detect_unicode_every_case",
            "scope_match_detect_unicode.jsonl",
        ),
    ] {
        common::parity::record(
            test,
            file,
            "os",
            0,
            &["every case of the fixture".to_owned()],
            &[
                "os.sep, os.altsep and WindowsPath's home are not ported; Windows has no case"
                    .to_owned(),
            ],
        );
    }
}
