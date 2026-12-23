//! Cases a plausible wrong `git_process` fails: the candidate list, the
//! choice among candidates, the errno classes and `str(exc)` of both
//! platforms and the timeout's limits (POSIX `poll`'s and the Windows
//! join's and wait's), the answer to a spawn's and to `communicate`'s
//! error and `run`'s answer to how the core ended, which stops a
//! Windows stdin write, as pure functions run everywhere; on POSIX `communicate`'s
//! check of the time after each wait and its OSError;
//! and on POSIX a timed-out child reaped, the environment exactly the one
//! given, `argv[0]`, a relative candidate read in the child's working
//! directory and passed bare, a candidate in no runnable format skipped
//! and never run, and the working directory's own error.

use bettermemory_core::git_process::{
    answer, candidates, communicate_error, exception_text, first_run, limit_of, not_found,
    past_deadline, spawn_error, windows_join_refuses, windows_wait_ms, windows_write_closes, Ended,
    Limit, Origin, ENOENT, ENOTDIR, WINDOWS_NOT_FOUND,
};
use bettermemory_core::git_run::Spawned;
use bettermemory_core::unicode::{cps, to_string};

const EACCES: i32 = 13;
const ENOEXEC: i32 = 8;

fn list(items: &[&str]) -> Vec<Vec<u8>> {
    items.iter().map(|s| s.as_bytes().to_vec()).collect()
}

#[test]
fn candidates_follow_the_given_path_in_order() {
    assert_eq!(
        candidates(b"git", Some(b"/a:/b/:")),
        list(&["/a/git", "/b/git", "git"])
    );
    // `os.path.join('', 'git')` is the bare name, and of an empty
    // `argv0` the folder with a slash, or the empty name itself.
    assert_eq!(candidates(b"git", Some(b"")), list(&["git"]));
    assert_eq!(
        candidates(b"git", Some(b"::")),
        list(&["git", "git", "git"])
    );
    assert_eq!(candidates(b"", Some(b"/a::/b/")), list(&["/a/", "", "/b/"]));
    assert_eq!(
        candidates(b"git", None),
        list(&["/bin/git", "/usr/bin/git"])
    );
    assert_eq!(candidates(b"bin/git", Some(b"/a")), list(&["bin/git"]));
    assert_eq!(candidates(b"/x/git", None), list(&["/x/git"]));
    assert_eq!(candidates(b"git", Some(b"//")), list(&["//git"]));
}

/// The loop over scripted results: what it answers and how many it tried.
fn choose(results: &[Result<&'static str, i32>]) -> (Result<&'static str, i32>, usize) {
    let names: Vec<Vec<u8>> = (0..results.len()).map(|i| vec![b'0' + i as u8]).collect();
    let mut tried = 0;
    let got = first_run(&names, |c| {
        tried += 1;
        results[usize::from(c[0] - b'0')]
    });
    (got, tried)
}

#[test]
fn enoent_and_enotdir_move_on_and_the_first_other_code_is_kept() {
    assert_eq!(choose(&[Err(ENOENT), Err(ENOTDIR), Ok("c")]), (Ok("c"), 3));
    assert_eq!(choose(&[Err(EACCES), Ok("b")]), (Ok("b"), 2));
    assert_eq!(choose(&[Err(ENOEXEC), Ok("b")]), (Ok("b"), 2));
    assert_eq!(choose(&[Ok("a"), Ok("b")]), (Ok("a"), 1));
    assert_eq!(
        choose(&[Err(ENOENT), Err(EACCES), Err(ENOEXEC)]),
        (Err(EACCES), 3)
    );
    assert_eq!(
        choose(&[Err(ENOEXEC), Err(ENOENT), Err(EACCES)]),
        (Err(ENOEXEC), 3)
    );
    assert_eq!(choose(&[Err(ENOENT), Err(ENOTDIR)]), (Err(ENOTDIR), 2));
    assert_eq!(choose(&[Err(ENOTDIR), Err(ENOENT)]), (Err(ENOENT), 2));
    assert_eq!(choose(&[]), (Err(ENOENT), 0));
}

#[test]
fn errno_classes_of_both_platforms() {
    assert!(not_found(2, false));
    for code in [3, 5, 13, 20, 8, 267] {
        assert!(!not_found(code, false), "{code}");
    }
    for code in WINDOWS_NOT_FOUND {
        assert!(not_found(code, true), "{code}");
    }
    for code in [5, 13, 20, 267, 193, 0] {
        assert!(!not_found(code, true), "{code}");
    }
}

#[test]
fn the_exception_text_of_both_platforms() {
    let t = |code, m: Option<&str>, f: &str, w| {
        to_string(&exception_text(code, m, Some(&cps(f)), w)).unwrap()
    };
    assert_eq!(
        t(2, Some("No such file or directory"), "git", false),
        "[Errno 2] No such file or directory: 'git'"
    );
    assert_eq!(t(20, None, "/r/file", false), "[Errno 20]: '/r/file'");
    assert_eq!(
        t(267, None, "C:\\gone", true),
        "[WinError 267]: 'C:\\\\gone'"
    );
    assert_eq!(
        t(13, Some("Permission denied"), "it's", false),
        "[Errno 13] Permission denied: \"it's\""
    );
    // A read or write of `communicate` names no file.
    let bare = |code, m: Option<&str>, w| to_string(&exception_text(code, m, None, w)).unwrap();
    assert_eq!(
        bare(5, Some("Input/output error"), false),
        "[Errno 5] Input/output error"
    );
    assert_eq!(bare(5, None, false), "[Errno 5]");
    assert_eq!(bare(109, None, true), "[WinError 109]");
}

/// `limit_of` reads the time left, as `_communicate` and
/// `PollSelector.select` read it before each wait.
#[test]
fn the_limits_of_the_time_left() {
    for t in [f64::NAN, f64::INFINITY, 1e300, 2_147_483.648, 1e7] {
        assert_eq!(limit_of(t), Limit::Refused, "{t}");
    }
    // `_communicate` raises TimeoutExpired at `timeout <= 0`: zero and
    // negative zero included.
    for t in [0.0, -0.0, -1e-12, -1.0, f64::NEG_INFINITY, -1e300] {
        assert_eq!(limit_of(t), Limit::Expired, "{t}");
    }
    assert_eq!(limit_of(f64::MIN_POSITIVE), Limit::Within(1));
    assert_eq!(limit_of(0.5), Limit::Within(500));
    assert_eq!(limit_of(0.000_1), Limit::Within(1));
    assert_eq!(limit_of(1e-9), Limit::Within(1));
    assert_eq!(limit_of(2_147_483.647), Limit::Within(i32::MAX));
    // A timeout just past the bound, once a little time has passed: the
    // time left is within it (`ceil` of 2147483647.0001 ms is past it).
    assert_eq!(limit_of(2_147_483.647_000_1), Limit::Refused);
    assert_eq!(
        limit_of(2_147_483.647_000_1 - 0.000_001),
        Limit::Within(i32::MAX)
    );
}

/// `_check_timeout` after each `select`: `_time() > endtime`, so the
/// deadline itself is not past it.
#[test]
fn the_check_after_each_wait() {
    assert!(past_deadline(-1e-12));
    assert!(past_deadline(f64::NEG_INFINITY));
    assert!(!past_deadline(0.0));
    assert!(!past_deadline(-0.0));
    assert!(!past_deadline(1e-12));
    assert!(!past_deadline(f64::NAN));
}

/// CPython's Windows `_communicate`: `Thread.join` refuses NaN and a time
/// past 64-bit nanoseconds, and `_wait` passes `int(left * 1000)` to
/// `WaitForSingleObject` as a DWORD, refusing more. Between `poll`'s
/// bound and the DWORD's the reference waits on Windows.
#[test]
fn the_limits_of_the_windows_wait() {
    for t in [f64::NAN, f64::INFINITY, 1e300, 9.3e9] {
        assert!(windows_join_refuses(t), "{t}");
    }
    for t in [f64::NEG_INFINITY, -1.0, 0.0, 30.0, 3e6, 9.2e9] {
        assert!(!windows_join_refuses(t), "{t}");
    }
    // The bound itself: 9223372036.854776 s is 2**63 ns exactly, which
    // `Thread.join` refuses (it takes below 2**63 only); the float just
    // below it is taken (both read from CPython 3.13's join).
    assert!(windows_join_refuses(9_223_372_036.854_776));
    assert!(!windows_join_refuses(9_223_372_036.854_774));
    assert_eq!(windows_wait_ms(-1.0), Some(0));
    assert_eq!(windows_wait_ms(0.0), Some(0));
    assert_eq!(windows_wait_ms(0.000_9), Some(0));
    assert_eq!(windows_wait_ms(1.5), Some(1_500));
    assert_eq!(windows_wait_ms(2_147_483.648), Some(2_147_483_648));
    assert_eq!(windows_wait_ms(3e6), Some(3_000_000_000));
    assert_eq!(windows_wait_ms(4_294_967.295), Some(u32::MAX));
    assert_eq!(windows_wait_ms(4_294_967.296), None);
    assert_eq!(windows_wait_ms(f64::NAN), None);
    assert_eq!(windows_wait_ms(f64::INFINITY), None);
}

/// `str(exc)` of a failed spawn names the working directory where its
/// `chdir` failed and the program where every `execve` did, and no file
/// where a pipe or the fork failed in this process; an OSError out of
/// `communicate` names no file.
#[test]
fn the_answer_to_a_spawns_and_to_communicates_error() {
    let text = |s: Spawned| match s {
        Spawned::NotFound(t) => ("NotFound", to_string(&t).unwrap()),
        Spawned::OsError(t) => ("OsError", to_string(&t).unwrap()),
        other => panic!("{other:?}"),
    };
    let git = cps("git");
    let cwd = cps("/r/gone");
    let emfile = Some("Too many open files");
    assert_eq!(
        text(spawn_error(
            24,
            Origin::Parent,
            &git,
            Some(&cwd),
            emfile,
            false
        )),
        ("OsError", "[Errno 24] Too many open files".to_owned())
    );
    assert_eq!(
        text(spawn_error(35, Origin::Parent, &git, None, None, false)),
        ("OsError", "[Errno 35]".to_owned())
    );
    let gone = Some("No such file or directory");
    assert_eq!(
        text(spawn_error(2, Origin::Cwd, &git, Some(&cwd), gone, false)),
        (
            "NotFound",
            "[Errno 2] No such file or directory: '/r/gone'".to_owned()
        )
    );
    assert_eq!(
        text(spawn_error(2, Origin::Exec, &git, Some(&cwd), gone, false)),
        (
            "NotFound",
            "[Errno 2] No such file or directory: 'git'".to_owned()
        )
    );
    assert_eq!(
        text(spawn_error(267, Origin::Cwd, &git, Some(&cwd), None, true)),
        ("OsError", "[WinError 267]: '/r/gone'".to_owned())
    );
    assert_eq!(
        text(communicate_error(9, Some("Bad file descriptor"), false)),
        ("OsError", "[Errno 9] Bad file descriptor".to_owned())
    );
    assert_eq!(
        text(communicate_error(2, None, false)),
        ("NotFound", "[Errno 2]".to_owned())
    );
    assert_eq!(
        text(communicate_error(109, None, true)),
        ("OsError", "[WinError 109]".to_owned())
    );
}

/// `run`'s answer to how the core ended: a spawn's error names the
/// program where every `execve` failed, `communicate`'s names no file, a
/// stream left `None` by a Windows reader passes through as `run_git`'s
/// AttributeError, and the C library's text is the one given.
#[test]
fn the_answer_to_how_the_core_ended() {
    #[cfg(unix)]
    let status = |code: i32| {
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(code << 8)
    };
    #[cfg(windows)]
    let status = |code: i32| {
        use std::os::windows::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(code as u32)
    };
    let git = cps("git");
    let strerror = |code: i32| Some(format!("text of {code}"));
    let text = |s: Spawned| match s {
        Spawned::NotFound(t) => ("NotFound", to_string(&t).unwrap()),
        Spawned::OsError(t) => ("OsError", to_string(&t).unwrap()),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        text(answer(Ended::Failed(9), &git, None, &strerror, false)),
        ("OsError", "[Errno 9] text of 9".to_owned())
    );
    assert_eq!(
        text(answer(Ended::Failed(2), &git, None, &strerror, false)),
        ("NotFound", "[Errno 2] text of 2".to_owned())
    );
    assert_eq!(
        text(answer(
            Ended::NotStarted(2, Origin::Exec),
            &git,
            None,
            &strerror,
            false
        )),
        ("NotFound", "[Errno 2] text of 2: 'git'".to_owned())
    );
    let out = |stdout: Option<&[u8]>, stderr: Option<&[u8]>| {
        answer(
            Ended::Exited(
                status(3),
                stdout.map(<[u8]>::to_vec),
                stderr.map(<[u8]>::to_vec),
            ),
            &git,
            None,
            &strerror,
            false,
        )
    };
    assert_eq!(
        out(Some(b"o"), Some(b"e")),
        Spawned::Exited {
            returncode: 3,
            stdout: b"o".to_vec(),
            stderr: b"e".to_vec(),
        }
    );
    assert_eq!(out(None, Some(b"e")), Spawned::Other);
    assert_eq!(out(Some(b"o"), None), Spawned::Other);
    assert_eq!(
        answer(Ended::TimedOut, &git, None, &strerror, false),
        Spawned::TimedOut
    );
    assert_eq!(
        answer(Ended::Raised, &git, None, &strerror, false),
        Spawned::Other
    );
}

/// The Windows write errors after which CPython's `_stdin_write` still
/// closes stdin: those the C library's `write` answers EPIPE or EINVAL.
#[test]
fn a_windows_stdin_write_closes_on_epipe_and_einval_only() {
    // BROKEN_PIPE (EPIPE); INVALID_FUNCTION, INVALID_ACCESS, INVALID_DATA,
    // OUTOFMEMORY (outside the table), INVALID_PARAMETER, the second
    // INVALID_HANDLE, NEGATIVE_SEEK, NO_DATA and an unknown code (EINVAL).
    for code in [0, 1, 12, 13, 14, 87, 109, 124, 131, 232, 1_000_000] {
        assert!(windows_write_closes(code), "{code}");
    }
    // FILE_NOT_FOUND, ACCESS_DENIED (EBADF), INVALID_HANDLE, NOT_ENOUGH_MEMORY,
    // BAD_FORMAT, INVALID_DRIVE, WRITE_PROTECT and SHARING_BUFFER_EXCEEDED
    // (EACCES), BAD_NETPATH, DISK_FULL, WAIT_NO_CHILDREN, CHILD_NOT_COMPLETE,
    // SEEK_ON_DEVICE, INVALID_STARTINGCODESEG and INFLOOP_IN_RELOC_CHAIN
    // (ENOEXEC), FILENAME_EXCED_RANGE, NOT_ENOUGH_QUOTA.
    for code in [
        2, 5, 6, 8, 11, 15, 19, 36, 53, 65, 67, 80, 82, 83, 89, 108, 112, 114, 128, 129, 130, 132,
        145, 158, 161, 164, 167, 183, 188, 202, 206, 215, 1816,
    ] {
        assert!(!windows_write_closes(code), "{code}");
    }
}

/// The bound `close_fds_on_exec` marks up to: the highest listed
/// descriptor plus 1 and 1,024 more whatever the soft limit (a
/// descriptor opened before the limit was lowered sits above it), 65,536
/// within the soft limit where nothing listed, from 0 to an `int`'s
/// largest.
#[test]
fn the_bound_of_the_descriptors_marked() {
    use bettermemory_sys::close_bound;
    assert_eq!(close_bound(Some(6), i64::MAX), 7 + 1_024);
    assert_eq!(close_bound(Some(3), 256), 4 + 1_024);
    assert_eq!(close_bound(Some(300), 256), 301 + 1_024);
    assert_eq!(close_bound(None, i64::MAX), 65_536);
    assert_eq!(close_bound(None, 4_096), 4_096);
    assert_eq!(close_bound(None, -5), 0);
    assert_eq!(close_bound(Some(i64::MAX), i64::MAX), i32::MAX);
    assert_eq!(close_bound(Some(i64::MIN), i64::MAX), 0);
    assert_eq!(close_bound(Some(-2_000), 10), 0);
}

/// `bettermemory_sys::child::communicate`: what a `poll` found is not
/// read once the time is past (`_check_timeout` right after `select`), so
/// a `poll` that wakes late with the last end of file answers TimedOut,
/// not the streams; and a read that fails is `communicate`'s OSError.
#[cfg(unix)]
mod streams {
    use std::os::fd::OwnedFd;

    use bettermemory_sys::child::{communicate, Stop, Streams};

    /// Both streams at their end, ready at once.
    fn ended() -> (OwnedFd, OwnedFd) {
        let (out, w1) = std::io::pipe().unwrap();
        let (err, w2) = std::io::pipe().unwrap();
        drop((w1, w2));
        (out.into(), err.into())
    }

    #[test]
    fn what_a_late_poll_found_is_not_read() {
        let (out, err) = ended();
        let mut limits = 0;
        let mut checks = 0;
        let got = communicate(
            None,
            out,
            err,
            || {
                limits += 1;
                Ok(10_000)
            },
            || {
                checks += 1;
                true
            },
        );
        assert_eq!(got, Streams::Stopped(Stop::Expired));
        assert_eq!((limits, checks), (1, 1));
        // The same streams within the time: both read to their end.
        let (out, err) = ended();
        let got = communicate(None, out, err, || Ok(10_000), || false);
        assert_eq!(
            got,
            Streams::Done {
                stdout: Vec::new(),
                stderr: Vec::new(),
            }
        );
    }

    #[test]
    fn a_read_that_fails_is_an_os_error() {
        // A folder: `poll` answers at once and `read` fails with EISDIR
        // (21 on Linux and macOS).
        let folder = std::fs::File::open(std::env::temp_dir()).unwrap();
        let (_, err) = ended();
        let got = communicate(None, folder.into(), err, || Ok(10_000), || false);
        assert_eq!(got, Streams::Failed(21));
    }
}

#[cfg(unix)]
mod live {
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    use bettermemory_core::git_process::StdGitProcess;
    use bettermemory_core::git_run::{GitProcess, Spawned};
    use bettermemory_core::gitsystem::ask::Env;
    use bettermemory_core::pyvalue::PyStr;
    use bettermemory_core::unicode::{cps, to_string};

    /// Held to start a program, since one test changes the process's
    /// environment, and to write one: a child forked while a program is
    /// still open for writing keeps a copy of that descriptor until its
    /// exec, and Linux refuses to run the program meanwhile (ETXTBSY,
    /// "Text file busy").
    static ENV: Mutex<()> = Mutex::new(());

    fn held() -> MutexGuard<'static, ()> {
        ENV.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn root(name: &str) -> PathBuf {
        let at = std::env::temp_dir().join(format!("bm-gpk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        std::fs::create_dir_all(&at).unwrap();
        std::fs::canonicalize(at).unwrap()
    }

    fn script(at: &Path, body: &str) {
        let _held = held();
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn p(t: &str) -> PyStr {
        cps(t)
    }

    fn env(path: &str) -> Env {
        vec![(p("PATH"), p(path))]
    }

    fn run(argv: &[&str], cwd: Option<&Path>, env: &Env, timeout: f64) -> Spawned {
        let _held = held();
        let argv: Vec<PyStr> = argv.iter().map(|a| p(a)).collect();
        let cwd = cwd.map(|c| p(c.to_str().unwrap()));
        StdGitProcess.run(&argv, cwd.as_deref(), env, None, timeout)
    }

    fn stdout(s: &Spawned) -> String {
        match s {
            Spawned::Exited { stdout, .. } => String::from_utf8(stdout.clone()).unwrap(),
            other => panic!("not exited: {other:?}"),
        }
    }

    #[test]
    fn a_timed_out_child_is_killed_and_reaped() {
        let r = root("reap");
        script(
            &r.join("bin/git"),
            &format!("echo $$ > {}/pid\nexec /bin/sleep 30\n", r.display()),
        );
        let bin = r.join("bin");
        let started = Instant::now();
        let got = run(&["git"], Some(&r), &env(bin.to_str().unwrap()), 1.0);
        assert_eq!(got, Spawned::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(20));
        let pid: i32 = std::fs::read_to_string(r.join("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // Signalled and reaped: no process, not even a zombie, has the pid.
        let gone = bettermemory_sys::kill_zero(pid).unwrap_err();
        assert_eq!(gone.raw_os_error(), Some(3), "{gone}");
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn the_environment_is_the_one_given_and_nothing_of_this_process() {
        let r = root("env");
        script(
            &r.join("bin/git"),
            "printf '%s|%s|%s' \"$GIT_DIR\" \"$HOME\" \"$GIVEN\"\n",
        );
        let bin = r.join("bin");
        let mut given = env(bin.to_str().unwrap());
        given.push((p("GIVEN"), p("yes")));
        let got = {
            let _held = held();
            std::env::set_var("GIT_DIR", "/sentinel/.git");
            let argv = [p("git")];
            let got = StdGitProcess.run(&argv, None, &given, None, 30.0);
            std::env::remove_var("GIT_DIR");
            got
        };
        assert_eq!(stdout(&got), "||yes");
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn argv0_is_the_commands_own() {
        let r = root("arg0");
        std::fs::create_dir_all(r.join("bin")).unwrap();
        std::os::unix::fs::symlink("/bin/sh", r.join("bin/git")).unwrap();
        let bin = r.join("bin");
        let got = run(
            &["git", "-c", "printf %s \"$0\""],
            None,
            &env(bin.to_str().unwrap()),
            30.0,
        );
        assert_eq!(stdout(&got), "git");
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn an_empty_path_entry_names_the_git_in_the_childs_working_directory() {
        let r = root("rel");
        script(&r.join("repo/git"), "printf here\n");
        std::fs::create_dir_all(r.join("other")).unwrap();
        let got = run(&["git"], Some(&r.join("repo")), &env(""), 30.0);
        assert_eq!(stdout(&got), "here");
        // Not this process's working directory: there it is not found.
        let got = run(&["git"], Some(&r.join("other")), &env(""), 30.0);
        assert!(matches!(got, Spawned::NotFound(_)), "{got:?}");
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn a_missing_working_directory_names_itself_and_stops_the_search() {
        let r = root("cwd");
        script(&r.join("bin/git"), "printf good\n");
        let bin = r.join("bin");
        let missing = r.join("missing");
        match run(&["git"], Some(&missing), &env(bin.to_str().unwrap()), 30.0) {
            Spawned::NotFound(text) => {
                let text = to_string(&text).unwrap();
                assert!(text.starts_with("[Errno 2]"), "{text}");
                assert!(
                    text.ends_with(&format!("'{}'", missing.display())),
                    "{text}"
                );
            }
            other => panic!("{other:?}"),
        }
        std::fs::write(r.join("file"), b"").unwrap();
        match run(
            &["git"],
            Some(&r.join("file")),
            &env(bin.to_str().unwrap()),
            30.0,
        ) {
            Spawned::OsError(text) => assert!(to_string(&text).unwrap().starts_with("[Errno 20]")),
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&r);
    }

    fn plain(at: &Path, text: &[u8]) {
        let _held = held();
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A candidate `execve` refuses as no runnable format (ENOEXEC: a
    /// text without `#!`, an empty file) is skipped, as `_posixsubprocess`
    /// skips it, and never run: the C library's `execvp` would run it
    /// with `/bin/sh`.
    #[test]
    fn a_candidate_in_no_runnable_format_is_skipped_and_never_run() {
        let r = root("noexec");
        let ran = r.join("ran");
        plain(
            &r.join("text/git"),
            format!("touch {}\nexit 7\n", ran.display()).as_bytes(),
        );
        plain(&r.join("empty/git"), b"");
        script(&r.join("ok/git"), "printf good\n");
        for first in ["text", "empty"] {
            let path = format!("{0}/{first}:{0}/ok", r.display());
            let got = run(&["git"], None, &env(&path), 30.0);
            assert_eq!(stdout(&got), "good", "{first}");
        }
        // Alone, it is the OSError of its own code, ENOEXEC (8).
        let path = format!("{}/text", r.display());
        match run(&["git"], None, &env(&path), 30.0) {
            Spawned::OsError(text) => {
                let text = to_string(&text).unwrap();
                assert!(text.starts_with("[Errno 8] "), "{text}");
                assert!(text.ends_with(": 'git'"), "{text}");
            }
            other => panic!("{other:?}"),
        }
        assert!(!ran.exists(), "the text ran");
        let _ = std::fs::remove_dir_all(&r);
    }

    /// The first code other than ENOENT and ENOTDIR is the answer where
    /// nothing starts: a link loop (ELOOP) or a file without the execute
    /// bit (EACCES) before a text in no runnable format.
    #[test]
    fn the_first_kept_code_is_the_answer() {
        let r = root("kept");
        std::fs::create_dir_all(r.join("loop")).unwrap();
        std::os::unix::fs::symlink("git", r.join("loop/git")).unwrap();
        std::fs::create_dir_all(r.join("ro")).unwrap();
        std::fs::write(r.join("ro/git"), "#!/bin/sh\nprintf no\n").unwrap();
        plain(&r.join("text/git"), b"printf text\n");
        let eloop = if cfg!(target_os = "linux") { 40 } else { 62 };
        for (first, code) in [("loop", eloop), ("ro", 13)] {
            let path = format!("{0}/{first}:{0}/gone:{0}/text", r.display());
            match run(&["git"], None, &env(&path), 30.0) {
                Spawned::OsError(text) => {
                    let text = to_string(&text).unwrap();
                    assert!(text.starts_with(&format!("[Errno {code}] ")), "{text}");
                }
                other => panic!("{first}: {other:?}"),
            }
        }
        let _ = std::fs::remove_dir_all(&r);
    }

    /// An empty PATH entry passes the bare name, as `os.path.join('',
    /// 'git')` does: a script's interpreter sees `git` as its `$0`. An
    /// empty `argv[0]` there is the empty name, which is not found.
    #[test]
    fn an_empty_path_entry_passes_the_bare_name() {
        let r = root("bare");
        script(&r.join("repo/git"), "printf '%s' \"$0\"\n");
        let got = run(&["git"], Some(&r.join("repo")), &env(""), 30.0);
        assert_eq!(stdout(&got), "git");
        match run(&[""], Some(&r.join("repo")), &env(""), 30.0) {
            Spawned::NotFound(text) => {
                let text = to_string(&text).unwrap();
                assert!(text.starts_with("[Errno 2] "), "{text}");
                assert!(text.ends_with(": ''"), "{text}");
            }
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&r);
    }

    /// A working directory that can be read but not searched fails the
    /// child's `chdir` with EACCES: the error names the directory and no
    /// candidate is tried.
    #[test]
    fn a_working_directory_without_search_permission_names_itself() {
        let r = root("nosearch");
        let ran = r.join("ran");
        script(&r.join("bin/git"), &format!("touch {}\n", ran.display()));
        let dir = r.join("nosearch");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o600)).unwrap();
        let bin = r.join("bin");
        let got = run(&["git"], Some(&dir), &env(bin.to_str().unwrap()), 30.0);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        if bettermemory_sys::getuid() == 0 {
            eprintln!("skipped: root searches any folder");
        } else {
            match got {
                Spawned::OsError(text) => {
                    let text = to_string(&text).unwrap();
                    assert!(text.starts_with("[Errno 13] "), "{text}");
                    assert!(text.ends_with(&format!("'{}'", dir.display())), "{text}");
                }
                other => panic!("{other:?}"),
            }
            assert!(!ran.exists());
        }
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn refusals_start_nothing() {
        let r = root("refuse");
        script(&r.join("bin/git"), &format!("touch {}/ran\n", r.display()));
        let bin = r.join("bin");
        let base = env(bin.to_str().unwrap());
        let cases: Vec<(Vec<PyStr>, Option<PyStr>, Env)> = vec![
            (vec![p("git"), p("a\0b")], None, base.clone()),
            (vec![p("git"), vec![0xD800]], None, base.clone()),
            (vec![p("git")], Some(p("/a\0b")), base.clone()),
            (
                vec![p("git")],
                None,
                [base.clone(), vec![(p("A=B"), p("1"))]].concat(),
            ),
            (
                vec![p("git")],
                None,
                [base.clone(), vec![(p("=A"), p("1"))]].concat(),
            ),
            (
                vec![p("git")],
                None,
                [base.clone(), vec![(p("A\0"), p("1"))]].concat(),
            ),
            (
                vec![p("git")],
                None,
                [base.clone(), vec![(p("A"), p("1\0"))]].concat(),
            ),
            (
                vec![p("git")],
                None,
                [base.clone(), vec![(p("A"), vec![0xDFFF])]].concat(),
            ),
        ];
        for (argv, cwd, e) in cases {
            let _held = held();
            let got = StdGitProcess.run(&argv, cwd.as_deref(), &e, None, 30.0);
            assert_eq!(got, Spawned::Other, "{argv:?} {e:?}");
        }
        assert!(!r.join("ran").exists());
        // An escaped byte (U+DC80 to U+DCFF) is the byte itself.
        script(&r.join("bin/git"), "printf '%s' \"$1\"\n");
        let _held = held();
        let got = StdGitProcess.run(&[p("git"), vec![0xDCFF]], None, &base, None, 30.0);
        assert!(
            matches!(&got, Spawned::Exited { stdout, .. } if stdout == &[0xFF]),
            "{got:?}"
        );
        let _ = std::fs::remove_dir_all(&r);
    }
}
