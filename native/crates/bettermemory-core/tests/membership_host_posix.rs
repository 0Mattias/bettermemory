//! `membership::hands::resolve_caller_on` (POSIX): a caller's resolution
//! over one host, end to end in this build. A scratch repository on the
//! machine's file system is captured by the live steps under the cache,
//! resolved by the model over the recording store of the membership
//! fixtures, and read by `membership::live::Live`.
//!
//! There is no fixture of the reference here: the parts are pinned by
//! their own (`location_steps_posix.jsonl`, `location_host.jsonl`,
//! `membership_wired.jsonl`, `membership_live_posix.jsonl`). This checks
//! their joint: the location resolved is the capture's, the store is
//! asked, and a capture that raises is the answer with the store unasked.

#![cfg(unix)]

mod caller_host_support;
mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod location_steps_support;
mod membership_observe_cases;
mod membership_resolve_cases;
#[path = "common/membership_rung.rs"]
mod rung;
#[path = "membership_sight_cases/mod.rs"]
mod sight;

use std::os::unix::ffi::OsStrExt;

use bettermemory_core::capture::location::to_location;
use bettermemory_core::capture::State;
use bettermemory_core::location::capture::Remotes;
use bettermemory_core::location_host::Stopped;
use bettermemory_core::membership::hands::Stop;
use caller_host_support::run;
use location_steps_support::{cps, Scratch};

fn none() -> Remotes {
    Remotes {
        keys: Vec::new(),
        aliases: Vec::new(),
        others: Vec::new(),
        sources: Vec::new(),
        files: Vec::new(),
        declined: None,
    }
}

fn scratch(tag: &str) -> (Scratch, std::path::PathBuf, Vec<u8>) {
    let top = Scratch::new(tag);
    let repo = top.0.join("r");
    for dir in ["objects", "refs/heads", "info"] {
        std::fs::create_dir_all(repo.join(".git").join(dir)).unwrap();
    }
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(repo.join(".git/config"), "[core]\n\tbare = false\n").unwrap();
    let here = top.0.as_os_str().as_bytes().to_vec();
    (top, repo, here)
}

#[test]
fn a_caller_resolves_over_one_host() {
    let (top, repo, here) = scratch("host");
    let (direct, _) = location_steps_support::capture_in(
        &top.0,
        &here,
        &cps(repo.to_str().unwrap()),
        false,
        true,
        Some(none()),
    );
    let direct = direct.expect("the steps capture the repository");
    assert_eq!(direct.state, State::Repo);
    let ran = run(
        &top.0,
        &here,
        repo.to_str().unwrap(),
        None,
        false,
        Some(none()),
    );
    let (location, resolution) = ran.got.expect("the caller resolves");
    assert_eq!(location, to_location(&direct, &cps("M1"), None));
    assert!(!resolution.outcome.is_empty());
    assert!(!ran.log.is_empty(), "the model asked the store");
    assert_eq!(ran.asked.len(), 1);
}

#[test]
fn a_capture_that_raises_is_the_answer_and_the_store_is_not_asked() {
    let (top, repo, here) = scratch("host-stop");
    let ran = run(&top.0, &here, repo.to_str().unwrap(), None, false, None);
    match ran.got {
        Err(Stop::Capture(Stopped::Capture(_))) => {}
        other => panic!("not the capture's raise: {other:?}"),
    }
    assert!(ran.log.is_empty());
}
