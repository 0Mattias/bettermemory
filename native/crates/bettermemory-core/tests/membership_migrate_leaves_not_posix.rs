//! Off POSIX `membership_migrate_leaves_posix.jsonl` is not made (its
//! trees hold links), and the Windows flavour resolves no path (`realpath`
//! is not ported there, ENG-124): `remote_keys` declines at the first
//! record whose key is local, where the reference on Windows answers
//! `local:` and the path `ntpath.realpath` gives. Hosted keys read no file
//! system and answer under the Windows flavour as under POSIX. Class os.

#![cfg(not(unix))]

use bettermemory_core::fsdata::realpath::Unresolved;
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::membership_migrate::{remote_keys, Record};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::cps;

fn rec(repo: &str) -> Record {
    Record::new(
        cps("M1"),
        cps("memory"),
        cps("memories"),
        Some(vec![(PyValue::str("repo"), PyValue::str(repo))]),
        cps("t1"),
        cps("t2"),
    )
}

#[test]
fn the_windows_flavour_declines_a_local_key() {
    let root = cps("C:\\w\\app");
    for local in ["C:\\x", "file:///C:/x", "..\\x", "\\\\host\\share\\x"] {
        let recs = [rec("https://github.com/acme/app"), rec(local)];
        let got = remote_keys(&StdFs, Flavour::Windows, b"C:\\", &recs, &root);
        assert_eq!(got, Err(Unresolved::NotPorted), "{local}");
    }
    let hosted = [rec("git@github.com:acme/app.git")];
    let got = remote_keys(&StdFs, Flavour::Windows, b"C:\\", &hosted, &root).unwrap();
    assert_eq!(
        got.into_iter().collect::<Vec<_>>(),
        [cps("github.com/acme/app")]
    );
    eprintln!(
        "PARITY membership_migrate_leaves_not_posix: 0 compared, 1 set aside (os: no links, realpath not ported)"
    );
}
