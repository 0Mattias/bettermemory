//! `daemon_wait_posix.jsonl` has no Windows case: its locks are `flock`'s,
//! it makes a FIFO, and its live row reads a POSIX session and process
//! group. `golden_daemon_wait_posix.rs` runs on POSIX only; here the gap
//! is recorded, with the crate's Windows gap (ENG-124): `fsdata` does not
//! port `ntpath.realpath`, so the lock file's name and the spawn decline
//! under the Windows flavour where the reference on Windows answers. The
//! machine's launcher declines off POSIX as well: Windows `Popen`
//! (`list2cmdline`, its environment checks, the inherited handle list)
//! is not ported.
//! `golden_daemon_wait.rs`, `daemon_wait_kills.rs` and
//! `daemon_wait_robustness.rs` run everywhere.

#![cfg(not(unix))]

mod common;

use bettermemory_core::daemon_spawn::{Paths, SpawnRequest};
use bettermemory_core::daemon_state::{file_for, Host, StateError, StateFile, StdStateFs};
use bettermemory_core::daemon_wait::{spawn_daemon, StdLaunch};
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::unicode::cps;
use bettermemory_core::verify_candidates::scan::UserHome;

#[test]
fn the_posix_daemon_wait_fixture_has_no_case_here() {
    common::parity::record(
        "daemon_wait_posix_every_case",
        "daemon_wait_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture takes flock locks, makes a FIFO and reads a POSIX session; Windows has no case".to_owned()],
    );
}

#[test]
fn the_windows_flavour_declines_the_lock_file_and_the_spawn() {
    let fs = StdFs;
    let host = Host {
        fs: &fs,
        flavour: Flavour::Windows,
        cwd: b"C:\\",
        cached: false,
    };
    let got = file_for(
        &host,
        &cps("C:\\state"),
        &cps("C:\\stores\\m.db"),
        StateFile::Lock,
    );
    assert_eq!(got, Err(StateError::NotPorted));
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let mut paths = Paths {
        host: Host {
            fs: &fs,
            flavour: Flavour::Windows,
            cwd: b"C:\\",
            cached: false,
        },
        home: None,
        lookup: &mut lookup,
    };
    struct NoProcess;
    impl bettermemory_core::daemon_spawn::ProcessEnv for NoProcess {
        fn environ(&self) -> bettermemory_core::daemon_spawn::Environ {
            Vec::new()
        }
        fn set(&mut self, _: &[u32], _: &[u32]) -> Result<(), bettermemory_core::fsdata::OsError> {
            unreachable!()
        }
        fn unset(&mut self, _: &[u32]) -> Result<(), bettermemory_core::fsdata::OsError> {
            unreachable!()
        }
        fn chdir(&mut self, _: &[u32]) -> Result<(), bettermemory_core::fsdata::OsError> {
            unreachable!()
        }
    }
    let program = [cps("bettermemory.exe")];
    let got = spawn_daemon(
        &mut paths,
        &mut StdStateFs,
        &mut StdLaunch::default(),
        &NoProcess,
        &SpawnRequest {
            state_dir: &cps("C:\\state"),
            store_path: &cps("C:\\stores\\m.db"),
            port: None,
            env: Some(&[]),
            program: &program,
        },
    );
    assert_eq!(got, Err(StateError::NotPorted));
}

#[test]
fn the_launcher_declines_off_posix() {
    use bettermemory_core::daemon_spawn::{ChildOptions, Launch, Stream};
    let path = std::env::temp_dir().join(format!("bm-daemon-wait-{}.log", std::process::id()));
    let log = std::fs::File::create(&path).expect("log");
    let options = ChildOptions {
        stdin: Stream::Null,
        stdout: Stream::Log,
        stderr: Stream::Stdout,
        close_fds: true,
        new_session: false,
        windows_flags: 0x0800_0200,
    };
    let got = StdLaunch::default().spawn(
        &[cps("C:\\python.exe"), cps("-c"), cps("pass")],
        &[(cps("=C:"), cps("C:\\"))],
        &cps("C:\\"),
        &log,
        &options,
    );
    drop(log);
    let _ = std::fs::remove_file(&path);
    let error = got.expect_err("a decline");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(error.to_string(), "NotPorted");
}
