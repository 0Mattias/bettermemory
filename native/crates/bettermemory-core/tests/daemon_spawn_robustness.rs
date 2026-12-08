//! Hostile inputs for `daemon_spawn`: a 10 MB log, a log of 100,000 lines
//! and one 64 KiB line, the integer bounds of the offset and the status, a
//! 1 MB variable, and 100,000 variables pinned in linear time. On POSIX,
//! `StdProcessEnv` itself, in a child process started with an environment
//! built entry by entry: a repeated name, an empty name, an entry without
//! `=`, bytes that are not UTF-8, and the refusals of `set` and `chdir`.

mod timing;

use bettermemory_core::daemon_spawn::{last_log_line, DaemonExited, Started, StdLogFs};
use bettermemory_core::unicode::cps;

struct File(std::path::PathBuf);

impl File {
    fn new(tag: &str, data: &[u8]) -> File {
        let path =
            std::env::temp_dir().join(format!("bm-spawn-robust-{tag}-{}", std::process::id()));
        std::fs::write(&path, data).expect("log");
        File(path)
    }
    fn started(&self, offset: u64) -> Started {
        Started {
            pid: 1,
            log: cps(self.0.to_str().expect("UTF-8")),
            log_offset: offset,
        }
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn a_large_log_is_read_by_its_tail() {
    let mut data = vec![b'a'; 10 << 20];
    data.extend_from_slice(b"\nlast\n");
    let big = File::new("10mb", &data);
    let small = File::new("1mb", &data[(9 << 20)..]);
    assert_eq!(
        last_log_line(&mut StdLogFs, &big.started(0)),
        Ok(Some(cps("last")))
    );
    timing::grows_within(
        "the tail of a 1 MB and a 10 MB log",
        timing::TENFOLD,
        &mut || timing::wall(|| last_log_line(&mut StdLogFs, &small.started(0))),
        &mut || timing::wall(|| last_log_line(&mut StdLogFs, &big.started(0))),
    );
}

#[test]
fn many_lines_and_one_long_line() {
    let lines = "x\n".repeat(100_000);
    let log = File::new("lines", lines.as_bytes());
    assert_eq!(
        last_log_line(&mut StdLogFs, &log.started(0)),
        Ok(Some(cps("x")))
    );
    let long = File::new("long", &vec![b'y'; 1 << 16]);
    let got = last_log_line(&mut StdLogFs, &long.started(0)).expect("read");
    assert_eq!(got.map(|l| l.len()), Some(500));
    let blank = File::new("blank", &vec![b' '; 1 << 17]);
    assert_eq!(last_log_line(&mut StdLogFs, &blank.started(0)), Ok(None));
}

#[test]
fn integer_bounds() {
    let log = File::new("bounds", b"line\n");
    for offset in [0, 4, 5, 6, 1 << 40, i64::MAX as u64] {
        let want = (offset < 4).then(|| cps("line"));
        assert_eq!(
            last_log_line(&mut StdLogFs, &log.started(offset)),
            Ok(want),
            "{offset}"
        );
    }
    for status in [i64::MIN, -1, 0, i64::MAX] {
        let e = DaemonExited {
            store_path: cps("/s"),
            status,
            error: None,
            log: cps("/l"),
        };
        let text =
            String::from_utf8(e.message().iter().map(|&c| c as u8).collect()).expect("ASCII");
        assert!(text.contains(&format!("status {status} before")), "{text}");
    }
}

#[cfg(unix)]
mod on_disk {
    use super::timing;
    use bettermemory_core::daemon_spawn::{daemon_process_env, Paths};
    use bettermemory_core::daemon_state::Host;
    use bettermemory_core::fsdata::{Flavour, StdFs};
    use bettermemory_core::pyvalue::PyStr;
    use bettermemory_core::unicode::cps;
    use bettermemory_core::verify_candidates::scan::UserHome;

    fn pinned(env: &[(PyStr, PyStr)]) -> Vec<(PyStr, PyStr)> {
        let fs = StdFs;
        let tmp = std::fs::canonicalize(std::env::temp_dir()).expect("tmp");
        let cwd = tmp.to_str().expect("UTF-8").as_bytes().to_vec();
        let mut lookup = |_: &[u32]| UserHome::Unknown;
        let mut paths = Paths {
            host: Host {
                fs: &fs,
                flavour: Flavour::Posix,
                cwd: &cwd,
                cached: false,
            },
            home: None,
            lookup: &mut lookup,
        };
        daemon_process_env(&mut paths, env, &cps("."), &cps("m.sqlite")).expect("pinned")
    }

    #[test]
    fn a_megabyte_variable_passes_and_a_megabyte_folder_is_pinned() {
        let value = vec![u32::from(b'v'); 1 << 20];
        let got = pinned(&[(cps("BIG"), value.clone())]);
        assert_eq!(got[0], (cps("BIG"), value));
        let mut folder = cps("/nonexistent-bm-fixture/");
        folder.extend(vec![u32::from(b'd'); 1 << 20]);
        let got = pinned(&[(cps("BETTERMEMORY_DIR"), folder.clone())]);
        assert_eq!(got[0].1, folder);
    }

    #[test]
    fn many_variables_are_pinned_in_linear_time() {
        let env = |n: usize| -> Vec<(PyStr, PyStr)> {
            (0..n).map(|i| (cps(&format!("V{i}")), cps("x"))).collect()
        };
        let (small, large) = (env(10_000), env(100_000));
        assert_eq!(pinned(&large).len(), 100_002);
        timing::grows_within(
            "10,000 and 100,000 variables",
            timing::TENFOLD,
            &mut || timing::once(|| pinned(&small)),
            &mut || timing::once(|| pinned(&large)),
        );
    }
}

/// Each case runs in a child process: this test binary, started alone on
/// the case with an environment given entry by entry (`Command` merges a
/// repeated name and drops an empty one, so `posix_spawn` is called
/// directly), so that the variables it sets and the folder it moves to
/// touch no other test. The child finds its scratch folder in [`CHILD`].
#[cfg(unix)]
mod process_env {
    use bettermemory_core::daemon_spawn::{
        enter_state_dir, spawn, ChildOptions, Environ, Launch, Paths, ProcessEnv, SpawnRequest,
        StdLogFs, StdProcessEnv,
    };
    use bettermemory_core::daemon_state::{Host, StateError, StdStateFs};
    use bettermemory_core::fsdata::{Flavour, OsError, PyErr, StdFs};
    use bettermemory_core::pyvalue::PyStr;
    use bettermemory_core::unicode::cps;
    use bettermemory_core::verify_candidates::scan::UserHome;
    use std::ffi::{c_char, c_int, c_void, CString};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    const CHILD: &str = "BM_SPAWN_PROCESS_ENV_CHILD";

    extern "C" {
        fn posix_spawn(
            pid: *mut i32,
            path: *const c_char,
            actions: *const c_void,
            attributes: *const c_void,
            argv: *const *const c_char,
            envp: *const *const c_char,
        ) -> c_int;
        fn waitpid(pid: i32, status: *mut c_int, options: c_int) -> i32;
    }

    /// Runs the test `process_env::<name>` of this binary alone, in a
    /// child whose environment is `entries` in their order and then the
    /// marker; true where it passed.
    fn run_child(name: &str, scratch: &Path, entries: &[&[u8]]) -> bool {
        let c = |b: &[u8]| CString::new(b).expect("no NUL");
        let exe = c(std::env::current_exe().expect("exe").as_os_str().as_bytes());
        let exact = format!("process_env::{name}");
        let args = [
            exe.clone(),
            c(b"--exact"),
            c(exact.as_bytes()),
            c(b"--test-threads=1"),
            c(b"--quiet"),
        ];
        let mut marker = format!("{CHILD}=").into_bytes();
        marker.extend_from_slice(scratch.as_os_str().as_bytes());
        let envs: Vec<CString> = entries.iter().map(|e| c(e)).chain([c(&marker)]).collect();
        let argv: Vec<*const c_char> = args
            .iter()
            .map(|a| a.as_ptr())
            .chain([std::ptr::null()])
            .collect();
        let envp: Vec<*const c_char> = envs
            .iter()
            .map(|e| e.as_ptr())
            .chain([std::ptr::null()])
            .collect();
        let mut pid = 0;
        // SAFETY: every pointer is a live NUL-ended string or the null
        // pointer that ends its array; null actions and attributes ask for
        // none.
        let failed = unsafe {
            posix_spawn(
                &mut pid,
                exe.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                argv.as_ptr(),
                envp.as_ptr(),
            )
        };
        assert_eq!(failed, 0, "posix_spawn");
        let mut status = 0;
        loop {
            // SAFETY: `status` is a live int and `pid` the child started
            // above.
            if unsafe { waitpid(pid, &mut status, 0) } == pid {
                return status == 0;
            }
            let error = std::io::Error::last_os_error();
            assert_eq!(error.kind(), std::io::ErrorKind::Interrupted, "{error}");
        }
    }

    /// The parent's side: a scratch folder, the child run on it.
    fn parent(name: &str, tag: &str, entries: &[&[u8]]) {
        let made = std::env::temp_dir().join(format!("bm-spawn-env-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&made);
        std::fs::create_dir_all(&made).expect("scratch");
        let scratch = std::fs::canonicalize(&made).expect("canonical");
        let passed = run_child(name, &scratch, entries);
        let _ = std::fs::remove_dir_all(&scratch);
        assert!(passed, "the child of {name} failed");
    }

    fn text(path: &Path) -> PyStr {
        cps(path.to_str().expect("ASCII"))
    }

    fn named(env: &Environ, name: &str) -> Vec<PyStr> {
        env.iter()
            .filter(|(k, _)| *k == cps(name))
            .map(|(_, v)| v.clone())
            .collect()
    }

    fn with<T>(dir: &Path, f: impl FnOnce(&mut Paths<'_, '_, StdFs>) -> T) -> T {
        let fs = StdFs;
        let cwd = dir.as_os_str().as_bytes().to_vec();
        let mut lookup = |_: &[u32]| UserHome::Unknown;
        let mut paths = Paths {
            host: Host {
                fs: &fs,
                flavour: Flavour::Posix,
                cwd: &cwd,
                cached: false,
            },
            home: None,
            lookup: &mut lookup,
        };
        f(&mut paths)
    }

    /// A launch through `Command`, as a std launch is built: it runs
    /// `env` with exactly the environment given and keeps what it printed.
    struct EnvCommand(Vec<u8>);

    impl Launch<std::fs::File> for EnvCommand {
        fn spawn(
            &mut self,
            _: &[PyStr],
            env: &[(PyStr, PyStr)],
            cwd: &[u32],
            _: &std::fs::File,
            _: &ChildOptions,
        ) -> std::io::Result<u32> {
            let ascii = |t: &[u32]| {
                t.iter()
                    .map(|&c| char::from_u32(c).expect("text"))
                    .collect::<String>()
            };
            let out = std::process::Command::new("/usr/bin/env")
                .env_clear()
                .envs(env.iter().map(|(k, v)| (ascii(k), ascii(v))))
                .current_dir(ascii(cwd))
                .output()?;
            assert!(out.status.success());
            self.0 = out.stdout;
            Ok(1)
        }
        fn uid(&self) -> u32 {
            u32::MAX
        }
        fn win32(&self) -> bool {
            false
        }
    }

    /// `os.environ` keeps the first entry of a repeated name, so the
    /// daemon pins and keeps that one: after `enter_state_dir` the C
    /// library's `getenv` answers it made absolute, and a launch with no
    /// environment of its own hands the child that value alone. (Every
    /// entry set in order, the second, relative and unpinned, was set
    /// last and the daemon resolved its store under the state folder.)
    #[test]
    fn a_repeated_variable_keeps_its_first_value() {
        let Some(dir) = std::env::var_os(CHILD) else {
            return parent(
                "a_repeated_variable_keeps_its_first_value",
                "repeated",
                &[
                    b"BETTERMEMORY_DIR=rel-first",
                    b"BETTERMEMORY_DIR=rel-second",
                    b"KEEP=1",
                ],
            );
        };
        let dir = PathBuf::from(dir);
        std::env::set_current_dir(&dir).expect("cwd");
        let mut process = StdProcessEnv;
        let env = process.environ();
        assert_eq!(named(&env, "BETTERMEMORY_DIR"), [cps("rel-first")]);
        assert_eq!(named(&env, "KEEP"), [cps("1")]);
        let state = text(&dir.join("state"));
        let store = cps("/x/memory.sqlite");
        let program = [cps("bm")];
        let request = SpawnRequest {
            state_dir: &state,
            store_path: &store,
            port: None,
            env: None,
            program: &program,
        };
        let mut launch = EnvCommand(Vec::new());
        with(&dir, |p| {
            spawn(
                p,
                &mut StdStateFs,
                &mut StdLogFs,
                &mut launch,
                &process,
                &request,
            )
        })
        .expect("spawned");
        let printed = String::from_utf8(launch.0).expect("UTF-8");
        let seen: Vec<&str> = printed
            .lines()
            .filter(|l| l.starts_with("BETTERMEMORY_DIR="))
            .collect();
        let first = dir.join("rel-first");
        assert_eq!(seen, [format!("BETTERMEMORY_DIR={}", first.display())]);
        let got = with(&dir, |p| {
            enter_state_dir(p, &mut StdStateFs, &mut process, &state, &store)
        });
        assert_eq!(got, Ok(state.clone()));
        assert_eq!(
            std::env::var_os("BETTERMEMORY_DIR"),
            Some(first.clone().into())
        );
        assert_eq!(
            named(&process.environ(), "BETTERMEMORY_DIR"),
            [text(&first)]
        );
        assert_eq!(std::env::current_dir().expect("cwd"), dir.join("state"));
    }

    /// An entry that starts with `=` is the empty name in `os.environ`
    /// (split at its first `=`), whose `setenv` refuses it with EINVAL:
    /// `enter_state_dir` raises there, after setting the names before it,
    /// and does not move. An entry without `=` is left out; bytes that
    /// are not UTF-8 are decoded with surrogateescape.
    #[test]
    fn an_empty_name_is_refused_as_setenv_refuses_it() {
        let Some(dir) = std::env::var_os(CHILD) else {
            return parent(
                "an_empty_name_is_refused_as_setenv_refuses_it",
                "empty",
                &[
                    b"BETTERMEMORY_DIR=rel-first",
                    b"=weird",
                    b"NOEQ",
                    b"=a=b",
                    b"BM_RAW=\xff",
                ],
            );
        };
        let dir = PathBuf::from(dir);
        std::env::set_current_dir(&dir).expect("cwd");
        let mut process = StdProcessEnv;
        let env = process.environ();
        assert_eq!(
            env[..3],
            [
                (cps("BETTERMEMORY_DIR"), cps("rel-first")),
                (Vec::new(), cps("weird")),
                (cps("BM_RAW"), vec![0xDCFF]),
            ]
        );
        assert_eq!(env.len(), 4, "{env:?}");
        assert_eq!(named(&env, CHILD).len(), 1);
        let state = text(&dir.join("state"));
        let got = with(&dir, |p| {
            enter_state_dir(
                p,
                &mut StdStateFs,
                &mut process,
                &state,
                &cps("/x/memory.sqlite"),
            )
        });
        assert_eq!(got, Err(StateError::Os(OsError::new(PyErr::Os, "EINVAL"))));
        assert_eq!(
            std::env::var_os("BETTERMEMORY_DIR"),
            Some(dir.join("rel-first").into())
        );
        assert_eq!(std::env::current_dir().expect("cwd"), dir);
    }

    /// `set` refuses as `os.environ[name] = value` does: a NUL in the name
    /// or the value and a lone surrogate (ValueError) before a name with
    /// `=` (ValueError) before an empty name (EINVAL); a surrogate escape
    /// is its byte. `chdir` refuses a NUL and raises the OS's error.
    #[test]
    fn set_and_chdir_refuse_as_the_reference_does() {
        let Some(dir) = std::env::var_os(CHILD) else {
            return parent("set_and_chdir_refuse_as_the_reference_does", "set", &[]);
        };
        let dir = PathBuf::from(dir);
        let mut process = StdProcessEnv;
        let value = OsError::value();
        for (name, v, want) in [
            (cps(""), cps("x"), Err(OsError::new(PyErr::Os, "EINVAL"))),
            (cps(""), cps("x\0"), Err(value)),
            (cps("A=B"), cps("x"), Err(value)),
            (cps("A\0"), cps("x"), Err(value)),
            (cps("A\0="), cps("x"), Err(value)),
            (cps("BM_SET"), vec![0xD800], Err(value)),
            (vec![0xDC7F], cps("x"), Err(value)),
            (cps("BM_SET"), vec![u32::from(b'a'), 0xDCFF], Ok(())),
        ] {
            assert_eq!(process.set(&name, &v), want, "{name:?} {v:?}");
        }
        assert_eq!(
            std::env::var_os("BM_SET").map(|v| v.as_bytes().to_vec()),
            Some(b"a\xff".to_vec())
        );
        assert_eq!(
            named(&process.environ(), "BM_SET"),
            [vec![u32::from(b'a'), 0xDCFF]]
        );
        assert_eq!(process.chdir(&cps("a\0b")), Err(value));
        let missing = process.chdir(&text(&dir.join("missing")));
        assert_eq!(missing.map_err(|e| e.class), Err(PyErr::FileNotFound));
        std::fs::create_dir(dir.join("sub")).expect("sub");
        assert_eq!(process.chdir(&text(&dir.join("sub"))), Ok(()));
        assert_eq!(std::env::current_dir().expect("cwd"), dir.join("sub"));
    }
}
