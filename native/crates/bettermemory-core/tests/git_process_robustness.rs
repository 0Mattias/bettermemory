//! `StdGitProcess` under load and at its edges: 1,000 runs leave no
//! zombie and no descriptor behind in this process, a timed-out run and a
//! run whose grandchild holds a pipe answer within the timeout and a
//! small margin (wall clock: the timed part waits on a child), a
//! grandchild still writing after a timeout meets a closed pipe and ends,
//! 2,000 missing PATH folders cost this process one fork, not one each
//! (the thread's clock: the search runs in the child), and a real
//! repository answers `rev-parse --show-toplevel` through `run_git`
//! where a git is on PATH.

#![cfg(unix)]

mod timing;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicI64;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use bettermemory_core::git_calls::Tally;
use bettermemory_core::git_process::StdGitProcess;
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::git_run::{self as gr, Call, GitProcess, Out, Spawned};
use bettermemory_core::gitsystem::ask::Env;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;

/// The tests of this file count this process's descriptors and children:
/// they run one at a time.
static ONE: Mutex<()> = Mutex::new(());

fn one() -> MutexGuard<'static, ()> {
    ONE.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn root(name: &str) -> PathBuf {
    let at = std::env::temp_dir().join(format!("bm-gpr-{name}-{}", std::process::id()));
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

fn open_descriptors() -> usize {
    std::fs::read_dir("/dev/fd").unwrap().count()
}

/// This process's children that are zombies, as `ps` lists them.
fn zombies() -> usize {
    let me = std::process::id().to_string();
    let out = Command::new("/bin/ps")
        .args(["-A", "-o", "ppid=,stat="])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| {
            let mut parts = l.split_whitespace();
            parts.next() == Some(me.as_str()) && parts.next().is_some_and(|s| s.starts_with('Z'))
        })
        .count()
}

#[test]
fn a_thousand_runs_leave_no_zombie_and_no_descriptor() {
    let _one = one();
    let r = root("many");
    script(
        &r.join("bin/git"),
        "printf '%s' \"$1\"; printf e >&2; exit 1\n",
    );
    let env = env_of(&r.join("bin"));
    let before = open_descriptors();
    for i in 0..1_000 {
        let arg = cps(&i.to_string());
        let stdin: Option<&[u8]> = if i % 2 == 0 { Some(b"in") } else { None };
        let got = StdGitProcess.run(&[cps("git"), arg], None, &env, stdin, 30.0);
        let expected = Spawned::Exited {
            returncode: 1,
            stdout: i.to_string().into_bytes(),
            stderr: b"e".to_vec(),
        };
        assert_eq!(got, expected, "run {i}");
    }
    // Every child is reaped before its answer: none is left a zombie.
    assert_eq!(zombies(), 0);
    // The reader and writer threads end with their children, and their
    // pipe ends with them.
    let mut after = open_descriptors();
    for _ in 0..40 {
        if after <= before {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        after = open_descriptors();
    }
    assert!(
        after <= before,
        "{before} descriptors before, {after} after"
    );
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn a_timed_out_run_answers_within_its_timeout() {
    let _one = one();
    let r = root("late");
    script(&r.join("a/git"), "exec /bin/sleep 30\n");
    script(
        &r.join("b/git"),
        &format!(
            "/bin/sleep 30 &\necho $! >> {}/held\nprintf hi\n",
            r.display()
        ),
    );
    for folder in ["a", "b"] {
        let env = env_of(&r.join(folder));
        timing::ends_within(folder, Duration::from_millis(300 + 1_500), &mut || {
            timing::wall(|| {
                let got = StdGitProcess.run(&[cps("git")], None, &env, None, 0.3);
                assert_eq!(got, Spawned::TimedOut);
            })
        });
    }
    // The grandchildren that held stdout are left to this test to end.
    let held = std::fs::read_to_string(r.join("held")).unwrap();
    for pid in held.split_whitespace() {
        let _ = Command::new("/bin/kill").arg(pid).status();
    }
    let _ = std::fs::remove_dir_all(&r);
}

/// After a timeout nothing reads on: every pipe is closed, so a
/// grandchild that still writes to stdout meets a broken pipe and ends
/// (its loop exits at the first failed write), and nothing piles up in
/// this process.
#[test]
fn a_writing_grandchild_ends_after_a_timeout() {
    let _one = one();
    let r = root("writer");
    let pidfile = r.join("gc");
    script(
        &r.join("bin/git"),
        &format!(
            "( while :; do printf '%096d\\n' 0 || exit 9; done ) &\necho $! > {}\nexec /bin/sleep 100\n",
            pidfile.display()
        ),
    );
    let got = StdGitProcess.run(&[cps("git")], None, &env_of(&r.join("bin")), None, 1.0);
    assert_eq!(got, Spawned::TimedOut);
    let pid: i32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // Reparented once its parent is killed: gone when its own parent has
    // reaped it. Allow ten seconds on a loaded machine.
    let mut alive = true;
    for _ in 0..200 {
        if bettermemory_sys::kill_zero(pid).is_err() {
            alive = false;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if alive {
        let _ = Command::new("/bin/kill").arg(pid.to_string()).status();
    }
    assert!(
        !alive,
        "the grandchild {pid} still writes after the timeout"
    );
    let _ = std::fs::remove_dir_all(&r);
}

/// The candidates are tried in the one child, as `_posixsubprocess`
/// tries them: 2,000 missing folders before the git cost this process
/// what one does (its own thread's processor time; a fork per candidate
/// costs it 2,000 forks).
#[test]
fn missing_path_folders_cost_one_fork() {
    let _one = one();
    let r = root("forks");
    script(&r.join("bin/git"), "exit 0\n");
    let env_for = |missing: usize| -> Env {
        let mut path: Vec<String> = (0..missing)
            .map(|i| format!("{}/gone{i}", r.display()))
            .collect();
        path.push(r.join("bin").to_str().unwrap().to_owned());
        vec![(cps("PATH"), cps(&path.join(":")))]
    };
    let (small, large) = (env_for(1), env_for(2_000));
    let time = |env: &Env| {
        timing::once(|| {
            let got = StdGitProcess.run(&[cps("git")], None, env, None, 30.0);
            assert!(
                matches!(got, Spawned::Exited { returncode: 0, .. }),
                "{got:?}"
            );
        })
    };
    let mut small_run = || time(&small);
    let mut large_run = || time(&large);
    timing::grows_within("2,000 missing folders", 10, &mut small_run, &mut large_run);
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn megabytes_on_both_streams_and_stdin_do_not_deadlock() {
    let _one = one();
    let r = root("big");
    script(
        &r.join("bin/git"),
        // A background job reads /dev/null: `cat` is the shell itself.
        "/usr/bin/head -c 8000000 /dev/zero &\nexec /bin/cat >&2\n",
    );
    let input = vec![b'a'; 8_000_000];
    let got = StdGitProcess.run(
        &[cps("git")],
        None,
        &env_of(&r.join("bin")),
        Some(&input),
        60.0,
    );
    match got {
        Spawned::Exited {
            returncode: 0,
            stdout,
            stderr,
        } => {
            assert_eq!(stdout.len(), 8_000_000);
            assert_eq!(stderr, input);
        }
        other => panic!("{other:?}"),
    }
    let _ = std::fs::remove_dir_all(&r);
}

fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|c| c.is_file())
}

#[test]
fn a_real_repository_answers_its_toplevel() {
    let _one = one();
    let Some(git) = on_path("git") else {
        eprintln!("skipped: no git on PATH");
        return;
    };
    let r = root("real");
    let repo = r.join("repo");
    let home = r.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let made = Command::new(&git)
        .args(["init", "-q"])
        .arg(&repo)
        .env_clear()
        .env("HOME", &home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap();
    assert!(made.success());
    let dir = git.parent().unwrap().to_str().unwrap();
    let os_env: Env = vec![
        (cps("PATH"), cps(dir)),
        (cps("HOME"), cps(home.to_str().unwrap())),
        (cps("GIT_CONFIG_NOSYSTEM"), cps("1")),
    ];
    let args: Vec<PyStr> = vec![cps("rev-parse"), cps("--show-toplevel")];
    let cwd = cps(repo.to_str().unwrap());
    let mut call = Call::new(&args);
    call.cwd = Some(&cwd);
    call.timeout = 30.0;
    call.text = false;
    let clock = || -> f64 { panic!("no budget") };
    let (got, lines) = gr::run_git(
        &Scope::default(),
        &clock,
        &AtomicI64::new(0),
        &mut Tally::default(),
        &mut StdGitProcess,
        &os_env,
        &call,
        || true,
    );
    let done = got.unwrap().expect("git ran");
    assert_eq!(done.returncode, 0, "{lines:?}");
    let mut expected = repo.to_str().unwrap().as_bytes().to_vec();
    expected.push(b'\n');
    assert_eq!(done.stdout, Out::Bytes(expected));
    let _ = std::fs::remove_dir_all(&r);
}
