//! What `location_early` leaves unchecked away from POSIX, recorded as
//! class os. `location_early_posix.jsonl` is POSIX only (its tree holds
//! links), so `golden_location_early_posix.rs` runs on POSIX only. And
//! under the Windows flavour `view_path_live` declines (the crate's
//! Windows gap: `fsdata` does not port `realpath` or `abspath` there,
//! Linear ENG-124), so `machineless` fails there where the reference
//! answers with `ntpath`.

#![cfg(not(unix))]

mod common;

#[test]
fn the_on_disk_cases_have_no_case_here() {
    common::parity::record(
        "golden_location_early_posix",
        "location_early_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture's tree holds symbolic links; Windows has no case".to_owned()],
    );
}

#[test]
fn view_path_and_machineless_decline_under_the_windows_flavour() {
    use bettermemory_core::fsdata::{Flavour, MemFs};
    use bettermemory_core::location_early::view_path_live;
    use bettermemory_core::location_probe::Declined;
    use bettermemory_core::unicode::cps;

    let fs = MemFs::new(Flavour::Windows);
    assert_eq!(
        view_path_live(&fs, Flavour::Windows, None, &cps("C:\\w")),
        Err(Declined::NotPorted)
    );
    common::parity::record(
        "location_early_kills",
        "location_early.jsonl",
        "os",
        0,
        &["view_path_live and machineless under the Windows flavour".to_owned()],
        &[
            "fsdata ports neither realpath nor abspath for Windows (ENG-124): \
           view_path_live declines, so machineless fails where the reference \
           answers with ntpath"
                .to_owned(),
        ],
    );
}
