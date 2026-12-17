//! `daemon_lock.jsonl` has no Windows case: its locks are `flock`'s, its
//! pids `os.kill`'s and its modes POSIX modes. `golden_daemon_lock.rs`
//! runs on POSIX only; here the gap is recorded, with the crate's Windows
//! gap (ENG-124): `daemon_locks` spells its state folder and each store
//! file as `str(WindowsPath)` does, as `try_lock` spells its lock path,
//! then names its lock files through the canonical store path, which
//! declines under the Windows flavour where the reference on Windows
//! answers; and `try_lock` declines a path
//! holding a lone surrogate, which CPython on Windows passes to the wide
//! calls and opens, as this build passes paths as UTF-8. The Windows
//! branches are pinned here: `pid_alive` passes a pid ctypes converts as its DWORD to
//! `OpenProcess`, and `StdLockFs` locks byte 0, as `msvcrt.locking` does
//! after the reference's `seek(0)`, so a native client and a Python
//! daemon exclude each other.

#![cfg(not(unix))]

mod common;

use bettermemory_core::daemon_lock::{pid_alive, PidError, StdProcesses};
use bettermemory_core::pyvalue::PyValue;

#[test]
fn the_posix_daemon_lock_fixture_has_no_case_here() {
    common::parity::record(
        "daemon_lock_every_case",
        "daemon_lock.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &[
            "the fixture holds flock locks, os.kill and POSIX modes; Windows has no case"
                .to_owned(),
            "the state folder and store are spelled as WindowsPath, then the canonical store path declines under the Windows flavour (ENG-124)".to_owned(),
            "a lock path holding a lone surrogate declines (NotPorted)".to_owned(),
        ],
    );
}

#[test]
fn this_process_is_alive_and_the_bounds_are_the_dword() {
    let mut procs = StdProcesses;
    let own = PyValue::Int(std::process::id().to_string());
    assert_eq!(pid_alive(&mut procs, &own), Ok(true));
    assert_eq!(
        pid_alive(&mut procs, &PyValue::Int("4294967296".into())),
        Err(PidError::Argument)
    );
    assert_eq!(pid_alive(&mut procs, &PyValue::Int("0".into())), Ok(false));
}

#[cfg(windows)]
#[test]
fn the_lock_is_byte_zero() {
    use bettermemory_core::daemon_lock::{release_lock, try_lock, StdLockFs};
    use bettermemory_core::unicode::cps;
    let dir = std::env::temp_dir().join(format!("bm-daemon-lock-win-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("daemon-x.lock");
    let text = cps(path.to_str().expect("text"));
    let mut lfs = StdLockFs;
    let held = try_lock(&mut lfs, &text).expect("no raise").expect("held");
    let other = std::fs::OpenOptions::new()
        .read(true)
        .append(true)
        .open(&path)
        .expect("open");
    assert!(bettermemory_sys::lock_byte(&other, 0).is_err());
    bettermemory_sys::lock_byte(&other, 1).expect("byte 1 is free");
    bettermemory_sys::unlock_byte(&other, 1).expect("unlock");
    assert!(try_lock(&mut lfs, &text).expect("no raise").is_none());
    release_lock(&mut lfs, held);
    bettermemory_sys::lock_byte(&other, 0).expect("byte 0 is free again");
    bettermemory_sys::unlock_byte(&other, 0).expect("unlock");
    drop(other);
    std::fs::remove_dir_all(&dir).expect("remove");
}

/// A lone surrogate in a lock path declines before any folder is made.
#[test]
fn a_lone_surrogate_path_declines_with_no_folder_made() {
    use bettermemory_core::daemon_lock::{try_lock, StdLockFs};
    use bettermemory_core::daemon_state::StateError;
    use bettermemory_core::unicode::cps;
    let dir = std::env::temp_dir().join(format!("bm-daemon-lock-sur-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut path = cps(dir.join("made").to_str().expect("text"));
    path.extend(cps("/q"));
    path.push(0xD800);
    let got = try_lock(&mut StdLockFs, &path);
    assert!(matches!(got, Err(StateError::NotPorted)));
    assert!(!dir.exists());
}
