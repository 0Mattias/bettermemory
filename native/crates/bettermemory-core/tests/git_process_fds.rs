//! `close_fds=True`: a child of `StdGitProcess` holds no descriptor of
//! this process but its three streams, descriptors 3 and 7 this process
//! inherited without close-on-exec included; with `input=None` its stdin
//! is this process's own; and a call does not wait on a grandchild of
//! another call made at the same moment (on macOS `std` makes a pipe and
//! sets close-on-exec afterwards, so a fork on another thread in between
//! would pass that pipe end on). A descriptor numbered above a lowered
//! soft `RLIMIT_NOFILE` is not passed on either (CPython closes every
//! descriptor `/dev/fd` lists on macOS, and all from 3 up on Linux). A
//! pipe this process cannot make, every descriptor in use, is the
//! OSError `os.pipe` raises, which names no file. Its own test binary:
//! the parent cases run this binary again with descriptors 3 and 7 open
//! and stdin a file, with descriptor 300 open above a soft limit of 256,
//! and with a soft limit of 64.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bettermemory_core::git_process::StdGitProcess;
use bettermemory_core::git_run::{GitProcess, Spawned};
use bettermemory_core::gitsystem::ask::Env;
use bettermemory_core::unicode::cps;

const CHILD: &str = "BM_GIT_PROCESS_FDS_CHILD";

/// One test at a time writes the programs it starts or starts any: a child
/// forked while a program is still open for writing keeps a copy of that
/// descriptor until its exec, and Linux refuses to run the program
/// meanwhile (ETXTBSY, "Text file busy").
static ONE: Mutex<()> = Mutex::new(());

fn one() -> MutexGuard<'static, ()> {
    ONE.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn root(name: &str) -> PathBuf {
    let at = std::env::temp_dir().join(format!("bm-gpf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&at);
    std::fs::create_dir_all(&at).unwrap();
    std::fs::canonicalize(at).unwrap()
}

fn script(at: &Path, body: &str) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn env_of(bin: &Path) -> Env {
    vec![(cps("PATH"), cps(bin.to_str().unwrap()))]
}

/// The descriptors a child lists: `ls` replaces the shell (whose own
/// descriptors are close-on-exec) and lists `/dev/fd`, the ones it opens
/// for that among them.
fn listed(out: &[u8]) -> Vec<u32> {
    let mut fds: Vec<u32> = String::from_utf8(out.to_vec())
        .unwrap()
        .split_whitespace()
        .map(|f| f.parse().unwrap())
        .collect();
    fds.sort_unstable();
    fds
}

/// Run with descriptors 3 and 7 open and inheritable and stdin a file of
/// known bytes (the parent test starts this binary so); elsewhere it does
/// nothing.
#[test]
fn child_with_an_inherited_descriptor() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let r = root("child");
    script(&r.join("bin/git"), "exec /bin/ls /dev/fd\n");
    let got = StdGitProcess.run(&[cps("git")], None, &env_of(&r.join("bin")), None, 30.0);
    let Spawned::Exited { stdout, .. } = got else {
        panic!("{got:?}")
    };
    let fds = listed(&stdout);
    // 0, 1 and 2, and the lowest free numbers, which `ls` takes to list
    // the folder (two on macOS): nothing this process held.
    let expected: Vec<u32> = (0..fds.len() as u32).collect();
    assert_eq!(fds, expected);
    assert!(fds.len() <= 5, "{fds:?}");
    // Without the marking, the same child sees descriptors 3 and 7.
    let plain = Command::new(r.join("bin/git")).output().unwrap();
    let seen = listed(&plain.stdout);
    assert!(
        seen.contains(&3) && seen.contains(&7),
        "the control saw {seen:?}"
    );
    // `input=None`: the child reads this process's stdin, the file.
    script(&r.join("cat/git"), "exec /bin/cat\n");
    let got = StdGitProcess.run(&[cps("git")], None, &env_of(&r.join("cat")), None, 30.0);
    let Spawned::Exited { stdout, .. } = got else {
        panic!("{got:?}")
    };
    assert_eq!(stdout, STDIN_BYTES);
    let _ = std::fs::remove_dir_all(&r);
}

/// What the child binary's stdin holds.
const STDIN_BYTES: &[u8] = b"the parent's stdin\n";

#[test]
fn a_child_holds_none_of_this_process_descriptors() {
    let _one = one();
    let exe = std::env::current_exe().unwrap();
    let r = root("parent");
    let input = r.join("stdin");
    std::fs::write(&input, STDIN_BYTES).unwrap();
    let status = Command::new("/bin/sh")
        .arg("-c")
        .arg("exec 3</dev/null 7</dev/null <\"$1\"; exec \"$0\" --exact child_with_an_inherited_descriptor --nocapture")
        .arg(&exe)
        .arg(&input)
        .env(CHILD, "1")
        .status()
        .unwrap();
    assert!(status.success(), "the child run failed: {status}");
    let _ = std::fs::remove_dir_all(&r);
}

const ABOVE: &str = "BM_GIT_PROCESS_FDS_ABOVE";
const OUT_OF: &str = "BM_GIT_PROCESS_FDS_OUT_OF";

/// Starts this binary's case `case` under bash, after `setup`, with the
/// variable `marker` set.
fn rerun(case: &str, marker: &str, setup: &str) {
    let _one = one();
    let exe = std::env::current_exe().unwrap();
    let status = Command::new("/bin/bash")
        .arg("-c")
        .arg(format!(
            "{setup}; exec \"$0\" --exact {case} --nocapture --test-threads 1"
        ))
        .arg(&exe)
        .env(marker, "1")
        .status()
        .unwrap();
    assert!(status.success(), "the child run failed: {status}");
}

/// Run with descriptor 300 open and inheritable above a soft limit of
/// 256 (the parent test starts this binary so); elsewhere it does
/// nothing.
#[test]
fn child_with_a_descriptor_above_the_soft_limit() {
    if std::env::var_os(ABOVE).is_none() {
        return;
    }
    let r = root("above");
    // The limit holds in this process: a control child reads it.
    let soft = Command::new("/bin/sh")
        .args(["-c", "ulimit -S -n"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&soft.stdout).trim(), "256");
    script(&r.join("bin/git"), "exec /bin/ls /dev/fd\n");
    // Without the marking, the same child sees descriptor 300.
    let plain = Command::new(r.join("bin/git")).output().unwrap();
    let seen = listed(&plain.stdout);
    assert!(seen.contains(&300), "the control saw {seen:?}");
    let got = StdGitProcess.run(&[cps("git")], None, &env_of(&r.join("bin")), None, 30.0);
    let Spawned::Exited { stdout, .. } = got else {
        panic!("{got:?}")
    };
    let fds = listed(&stdout);
    let expected: Vec<u32> = (0..fds.len() as u32).collect();
    assert_eq!(fds, expected);
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn a_descriptor_above_the_soft_limit_is_not_passed_on() {
    rerun(
        "child_with_a_descriptor_above_the_soft_limit",
        ABOVE,
        "exec 300</dev/null; ulimit -S -n 256",
    );
}

/// Run under a soft limit of 64 (the parent test starts this binary so);
/// elsewhere it does nothing. Every free descriptor is taken, so the
/// spawn's first pipe fails with EMFILE in this process.
#[test]
fn child_out_of_descriptors() {
    if std::env::var_os(OUT_OF).is_none() {
        return;
    }
    let r = root("out-of");
    script(&r.join("bin/git"), "printf ran\n");
    let env = env_of(&r.join("bin"));
    let mut held = Vec::new();
    let full = loop {
        match std::fs::File::open("/dev/null") {
            Ok(f) => held.push(f),
            Err(e) => break e,
        }
        assert!(held.len() < 100_000, "the soft limit of 64 did not hold");
    };
    assert_eq!(full.raw_os_error(), Some(24), "{full}");
    let got = StdGitProcess.run(&[cps("git")], None, &env, Some(b"\0"), 30.0);
    drop(held);
    let expected = Spawned::OsError(cps("[Errno 24] Too many open files"));
    assert_eq!(got, expected);
    // With the descriptors back, the same call runs.
    let got = StdGitProcess.run(&[cps("git")], None, &env, Some(b"\0"), 30.0);
    assert!(
        matches!(got, Spawned::Exited { returncode: 0, .. }),
        "{got:?}"
    );
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn a_pipe_this_process_cannot_make_names_no_file() {
    rerun("child_out_of_descriptors", OUT_OF, "ulimit -S -n 64");
}

#[test]
fn a_call_waits_on_no_grandchild_of_a_concurrent_call() {
    let _one = one();
    let r = root("race");
    script(
        &r.join("a/git"),
        "/bin/sleep 5 </dev/null >/dev/null 2>&1 &\nexit 0\n",
    );
    script(&r.join("b/git"), "printf x\n");
    let a = env_of(&r.join("a"));
    let b = env_of(&r.join("b"));
    let until = Instant::now() + Duration::from_secs(3);
    let spawner = std::thread::spawn(move || {
        let mut n = 0;
        while Instant::now() < until {
            let got = StdGitProcess.run(&[cps("git")], None, &a, None, 30.0);
            assert!(
                matches!(got, Spawned::Exited { returncode: 0, .. }),
                "{got:?}"
            );
            n += 1;
        }
        n
    });
    let mut calls = 0;
    let mut slowest = Duration::ZERO;
    while Instant::now() < until {
        let started = Instant::now();
        let got = StdGitProcess.run(&[cps("git")], None, &b, None, 4.0);
        slowest = slowest.max(started.elapsed());
        let expected = Spawned::Exited {
            returncode: 0,
            stdout: b"x".to_vec(),
            stderr: Vec::new(),
        };
        assert_eq!(got, expected, "call {calls}, after {slowest:?}");
        calls += 1;
    }
    let spawned: usize = spawner.join().unwrap();
    assert!(calls > 0 && spawned > 0);
    // A leaked pipe end would hold a call until a sleep of 5 s ended.
    assert!(slowest < Duration::from_secs(4), "slowest call {slowest:?}");
    let _ = std::fs::remove_dir_all(&r);
}
