//! `handler_show_posix.jsonl` has no Windows case: its legs open passes
//! at `str(Path(cwd))` and its anchors compare paths through the host's
//! `Path`, its drift reports hold slashed paths `render_show` spells with
//! the host's separator, and its origins are encoded with the host's
//! `os.fsencode` (ENG-305). `golden_handler_show_posix.rs` runs on POSIX
//! only. `drift_host` is POSIX only as well: its passes read through the
//! POSIX readers, and fsdata's Windows flavour does not port `realpath`
//! or `abspath` (ENG-124), so a pass that must resolve a path declines
//! there where the reference on Windows answers. Here the gaps are
//! recorded. `golden_handler_show.rs` and the kills and robustness tests
//! of the handler run everywhere, but the kill of the ENG-305 raise,
//! which `os.fsencode` makes only on POSIX.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_show_fixture_has_no_case_here() {
    common::parity::record(
        "golden_handler_show_posix",
        "handler_show_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["passes, anchors, separators and fsencode follow the host; \
           Windows has no case"
            .to_owned()],
    );
}

#[test]
fn the_host_drift_passes_are_not_built_here() {
    common::parity::record(
        "drift_host_kills",
        "none",
        "os",
        0,
        &["the host's drift passes and walk".to_owned()],
        &["the POSIX readers only; the Windows flavour declines (ENG-124)".to_owned()],
    );
}
