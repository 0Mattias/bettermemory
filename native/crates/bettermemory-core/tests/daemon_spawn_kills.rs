//! Cases a plausible wrong `daemon_spawn` fails: the child environment's
//! order and pins, the log's narrowing and close, the launch's detachment,
//! the last log line's cut, separators and window, and `DaemonExited`'s
//! reason. The log and the launch are scripted and run everywhere; the
//! cases that resolve links run on POSIX.

use bettermemory_core::daemon_spawn::{
    daemon_process_env, last_log_line, open_log, DaemonExited, LogFs, LogStat, Paths, Started,
    LOG_LINE_CODE_POINTS, WINDOWS_DETACHED_FLAGS,
};
use bettermemory_core::daemon_state::{Host, StateError};
use bettermemory_core::fsdata::{Flavour, OsError, PyErr, StdFs};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;
use bettermemory_core::verify_candidates::scan::UserHome;

/// A scripted log: one handle, its stat, and what each call did.
#[derive(Default)]
struct Script {
    stat: Option<LogStat>,
    fchmod_fails: bool,
    tail: Vec<u8>,
    calls: Vec<String>,
    start: Option<u64>,
}

impl LogFs for Script {
    type Handle = u32;
    fn open_append(&mut self, _: &[u8]) -> Result<u32, OsError> {
        self.calls.push("open".into());
        Ok(7)
    }
    fn fstat(&mut self, _: &u32) -> Result<LogStat, OsError> {
        self.calls.push("fstat".into());
        self.stat.ok_or(OsError::new(PyErr::Permission, "EACCES"))
    }
    fn fchmod(&mut self, _: &u32, mode: u32) -> Result<(), OsError> {
        self.calls.push(format!("fchmod {mode:o}"));
        if self.fchmod_fails {
            return Err(OsError::new(PyErr::Permission, "EPERM"));
        }
        Ok(())
    }
    fn close(&mut self, _: u32) -> Result<(), OsError> {
        self.calls.push("close".into());
        Ok(())
    }
    fn read_tail(&mut self, _: &[u8], start: &dyn Fn(u64) -> u64) -> Result<Vec<u8>, OsError> {
        let at = start(self.tail.len() as u64);
        self.start = Some(at);
        Ok(self.tail.get(at as usize..).unwrap_or_default().to_vec())
    }
}

const ME: u32 = 501;

fn stat(uid: u32, mode: u32) -> Option<LogStat> {
    Some(LogStat {
        uid,
        mode: 0o100_000 | mode,
        size: 3,
    })
}

#[test]
fn a_log_another_account_owns_is_left() {
    let mut logs = Script {
        stat: stat(0, 0o644),
        ..Script::default()
    };
    open_log(&mut logs, false, || ME, b"/s/d.log").expect("opened");
    assert_eq!(logs.calls, ["open", "fstat"]);
}

#[test]
fn a_log_this_account_owns_is_narrowed_on_any_group_or_other_bit() {
    for (mode, narrowed) in [
        (0o644, true),
        (0o601, true),
        (0o610, true),
        (0o700, false),
        (0o600, false),
        (0o400, false),
    ] {
        let mut logs = Script {
            stat: stat(ME, mode),
            ..Script::default()
        };
        open_log(&mut logs, false, || ME, b"/s/d.log").expect("opened");
        let want: &[&str] = if narrowed {
            &["open", "fstat", "fchmod 600"]
        } else {
            &["open", "fstat"]
        };
        assert_eq!(logs.calls, want, "{mode:o}");
    }
}

#[test]
fn the_narrowing_s_errors_are_ignored_and_windows_only_opens() {
    let mut logs = Script {
        stat: stat(ME, 0o644),
        fchmod_fails: true,
        ..Script::default()
    };
    assert_eq!(open_log(&mut logs, false, || ME, b"/s/d.log"), Ok(7));
    let mut logs = Script::default();
    assert_eq!(open_log(&mut logs, false, || ME, b"/s/d.log"), Ok(7));
    assert_eq!(logs.calls, ["open", "fstat"]);
    let mut logs = Script {
        stat: stat(ME, 0o644),
        ..Script::default()
    };
    open_log(&mut logs, true, || panic!("no uid on Windows"), b"/s/d.log").expect("opened");
    assert_eq!(logs.calls, ["open"]);
}

fn line(tail: &[u8], offset: u64) -> (Option<PyStr>, Option<u64>) {
    let mut logs = Script {
        tail: tail.to_vec(),
        ..Script::default()
    };
    let started = Started {
        pid: 1,
        log: cps("/s/d.log"),
        log_offset: offset,
    };
    (
        last_log_line(&mut logs, &started).expect("no raise"),
        logs.start,
    )
}

#[test]
fn the_cut_is_500_code_points_not_bytes() {
    let text = "é".repeat(600);
    let (got, _) = line(text.as_bytes(), 0);
    assert_eq!(got, Some(cps(&"é".repeat(LOG_LINE_CODE_POINTS))));
    let text = format!("{}\n", "\u{1F600}".repeat(501));
    let (got, _) = line(text.as_bytes(), 0);
    assert_eq!(got.expect("a line").len(), 500);
}

#[test]
fn splitlines_takes_every_python_separator() {
    for sep in [
        "\n", "\r", "\r\n", "\x0b", "\x0c", "\x1c", "\x1d", "\x1e", "\u{85}", "\u{2028}",
        "\u{2029}",
    ] {
        let text = format!("first{sep}last");
        assert_eq!(line(text.as_bytes(), 0).0, Some(cps("last")), "{sep:?}");
    }
    // A blank line by `str.strip()` (U+3000, U+00A0) is skipped.
    let text = "kept\n\u{3000}\u{a0}\n";
    assert_eq!(line(text.as_bytes(), 0).0, Some(cps("kept")));
}

#[test]
fn the_tail_starts_at_the_later_of_the_offset_and_the_window() {
    let mut data = b"head\n".to_vec();
    data.extend(vec![b'x'; 70_000]);
    let size = data.len() as u64;
    assert_eq!(line(&data, 0).1, Some(size - 65_536));
    assert_eq!(line(&data, size - 10).1, Some(size - 10));
    assert_eq!(line(b"old\nnew\n", 4), (Some(cps("new")), Some(4)));
    assert_eq!(line(b"old\nnew\n", 100), (None, Some(100)));
}

#[test]
fn invalid_utf8_is_replaced_as_python_replaces_it() {
    let (got, _) = line(b"a\xed\xa0\x80b\xf0\x9f\x98\xc3", 0);
    assert_eq!(got, Some(cps("a\u{fffd}\u{fffd}\u{fffd}b\u{fffd}\u{fffd}")));
}

#[test]
fn a_log_that_cannot_be_read_is_none_and_a_nul_raises() {
    struct Refused(PyErr);
    impl LogFs for Refused {
        type Handle = ();
        fn open_append(&mut self, _: &[u8]) -> Result<(), OsError> {
            unreachable!()
        }
        fn fstat(&mut self, _: &()) -> Result<LogStat, OsError> {
            unreachable!()
        }
        fn fchmod(&mut self, _: &(), _: u32) -> Result<(), OsError> {
            unreachable!()
        }
        fn close(&mut self, _: ()) -> Result<(), OsError> {
            unreachable!()
        }
        fn read_tail(&mut self, _: &[u8], _: &dyn Fn(u64) -> u64) -> Result<Vec<u8>, OsError> {
            Err(OsError::of_class(self.0))
        }
    }
    let started = Started {
        pid: 1,
        log: cps("/s/d.log"),
        log_offset: 0,
    };
    let got = last_log_line(&mut Refused(PyErr::FileNotFound), &started);
    assert_eq!(got, Ok(None));
    let got = last_log_line(&mut Refused(PyErr::Value), &started);
    assert_eq!(got, Err(StateError::Value));
    let unencodable = Started {
        log: vec![0x2f, 0xd800],
        ..started
    };
    assert_eq!(
        last_log_line(&mut Refused(PyErr::FileNotFound), &unencodable),
        Err(StateError::Encode)
    );
}

/// The machine's log refuses a NUL in its path as `open` does
/// (ValueError), before the OS is asked.
#[test]
fn the_machine_s_log_raises_on_a_nul() {
    use bettermemory_core::daemon_spawn::StdLogFs;
    let started = Started {
        pid: 1,
        log: cps("/nonexistent-bm-fixture/a\0b.log"),
        log_offset: 0,
    };
    assert_eq!(
        last_log_line(&mut StdLogFs, &started),
        Err(StateError::Value)
    );
    let opened = StdLogFs.open_append(b"/nonexistent-bm-fixture/a\0b.log");
    assert_eq!(opened.err(), Some(OsError::value()));
    let missing = Started {
        log: cps("/nonexistent-bm-fixture/ab.log"),
        ..started
    };
    assert_eq!(last_log_line(&mut StdLogFs, &missing), Ok(None));
}

/// `os.environ` keeps the first value of a repeated name, the empty name
/// included, in the order the names first come.
#[test]
fn the_environment_keeps_the_first_of_a_repeated_name() {
    use bettermemory_core::daemon_spawn::environ_of;
    let got = environ_of([
        (cps("A"), cps("1")),
        (cps("B"), cps("2")),
        (cps("A"), cps("3")),
        (Vec::new(), cps("x")),
        (Vec::new(), cps("y")),
        (cps("B"), cps("4")),
    ]);
    assert_eq!(
        got,
        [
            (cps("A"), cps("1")),
            (cps("B"), cps("2")),
            (Vec::new(), cps("x")),
        ]
    );
}

#[test]
fn daemon_exited_drops_an_empty_reason_only() {
    let mut e = DaemonExited {
        store_path: cps("/s/m.sqlite"),
        status: 3,
        error: Some(Vec::new()),
        log: cps("/st/d.log"),
    };
    let none = "the daemon started for /s/m.sqlite exited with status 3 before it answered (log /st/d.log)";
    assert_eq!(e.message(), cps(none));
    e.error = None;
    assert_eq!(e.message(), cps(none));
    e.error = Some(cps(" "));
    e.status = -15;
    assert_eq!(
        e.message(),
        cps("the daemon started for /s/m.sqlite exited with status -15 before it answered:   (log /st/d.log)")
    );
}

#[test]
fn the_windows_flavour_declines_the_environment() {
    let fs = StdFs;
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
    let got = daemon_process_env(&mut paths, &[], &cps("C:\\s"), &cps("C:\\m\\memory.sqlite"));
    assert_eq!(got, Err(StateError::NotPorted));
    assert_eq!(WINDOWS_DETACHED_FLAGS, 0x200 | 0x0800_0000);
}

#[cfg(unix)]
mod on_disk {
    use super::*;
    use bettermemory_core::daemon_spawn::{
        pin_keys_dir, spawn, ChildOptions, Environ, Launch, ProcessEnv, SpawnRequest,
    };
    use bettermemory_core::daemon_state::StdStateFs;
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;

    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Dir {
            let made =
                std::env::temp_dir().join(format!("bm-spawn-kills-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&made);
            std::fs::create_dir_all(made.join("real")).expect("scratch");
            let dir = Dir(std::fs::canonicalize(&made).expect("canonical"));
            std::os::unix::fs::symlink(dir.0.join("real"), dir.0.join("link")).expect("link");
            dir
        }
        fn at(&self, rel: &str) -> PyStr {
            cps(self.0.join(rel).to_str().expect("ASCII"))
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn with<T>(dir: &Dir, f: impl FnOnce(&mut Paths<'_, '_, StdFs>) -> T) -> T {
        let fs = StdFs;
        let cwd = dir.0.to_str().expect("ASCII").as_bytes().to_vec();
        let home = dir.at("real");
        // `pwd.getpwnam`: a name it refuses (a NUL) raises, any other is
        // unknown here.
        let mut lookup = |name: &[u32]| {
            if bettermemory_core::verify_candidates::scan::getpwnam_refuses(name) {
                UserHome::Refused
            } else {
                UserHome::Unknown
            }
        };
        let mut paths = Paths {
            host: Host {
                fs: &fs,
                flavour: Flavour::Posix,
                cwd: &cwd,
                cached: false,
            },
            home: Some(&home),
            lookup: &mut lookup,
        };
        f(&mut paths)
    }

    fn pair(k: &str, v: &[u32]) -> (PyStr, PyStr) {
        (cps(k), v.to_vec())
    }

    #[test]
    fn the_state_folder_is_set_last_and_a_new_store_folder_before_it() {
        let dir = Dir::new("order");
        let env = vec![pair("A", &cps("1"))];
        let got = with(&dir, |p| {
            daemon_process_env(p, &env, &dir.at("link"), &dir.at("real/m.sqlite"))
        })
        .expect("pinned");
        let names: Vec<PyStr> = got.iter().map(|(k, _)| k.clone()).collect();
        assert_eq!(
            names,
            [
                cps("A"),
                cps("BETTERMEMORY_DIR"),
                cps("BETTERMEMORY_STATE_DIR")
            ]
        );
        assert_eq!(got[2].1, dir.at("real"));
        let env = vec![
            pair("BETTERMEMORY_STATE_DIR", &cps("x")),
            pair("B", &cps("")),
        ];
        let got = with(&dir, |p| {
            daemon_process_env(p, &env, &dir.at("real"), &dir.at("m.sqlite"))
        })
        .expect("pinned");
        assert_eq!(got[0], pair("BETTERMEMORY_STATE_DIR", &dir.at("real")));
        assert_eq!(got[1], pair("B", &cps("")));
    }

    #[test]
    fn the_keys_folder_keeps_its_last_component_and_the_store_folder_does_not() {
        let dir = Dir::new("keys");
        let link = dir.at("link");
        let env = vec![
            pair("BETTERMEMORY_KEYS_DIR", &link),
            pair("BETTERMEMORY_DIR", &link),
        ];
        let got = with(&dir, |p| {
            daemon_process_env(p, &env, &dir.at("real"), &dir.at("m.sqlite"))
        })
        .expect("pinned");
        assert_eq!(got[0].1, link);
        assert_eq!(got[1].1, dir.at("real"));
        assert_eq!(
            with(&dir, |p| pin_keys_dir(p, &cps("link/.."))),
            Ok(dir.at("")[..dir.at("").len() - 1].to_vec())
        );
        assert_eq!(
            with(&dir, |p| pin_keys_dir(p, &cps("~"))),
            Ok(dir.at("real"))
        );
    }

    /// `pwd.getpwnam` encodes a `~name` before it looks for a NUL: a lone
    /// surrogate is UnicodeEncodeError, wherever the name also holds a
    /// NUL; a NUL alone is ValueError; an escape is a name, here unknown.
    #[test]
    fn a_tilde_name_that_cannot_be_encoded_is_unicode_encode_error() {
        let dir = Dir::new("tilde");
        for (value, want) in [
            (vec![0x7e, 0xd800], StateError::Encode),
            (vec![0x7e, 0xd800, 0x2f, 0x78], StateError::Encode),
            (vec![0x7e, 0xdc7f], StateError::Encode),
            (vec![0x7e, 0xd800, 0], StateError::Encode),
            (vec![0x7e, 0x61, 0, 0x62], StateError::Value),
            (vec![0x7e, 0xdcff], StateError::NoHome),
        ] {
            assert_eq!(
                with(&dir, |p| pin_keys_dir(p, &value)),
                Err(want),
                "{value:x?}"
            );
            let got = with(&dir, |p| {
                daemon_process_env(p, &[], &value, &dir.at("m.sqlite"))
            });
            assert_eq!(got, Err(want), "{value:x?}");
        }
    }

    #[test]
    fn an_empty_keys_folder_is_kept_and_an_empty_store_folder_filled_in_place() {
        let dir = Dir::new("empty");
        let env = vec![
            pair("BETTERMEMORY_KEYS_DIR", &[]),
            pair("BETTERMEMORY_DIR", &[]),
        ];
        let got = with(&dir, |p| {
            daemon_process_env(p, &env, &dir.at("real"), &dir.at("link/m.sqlite"))
        })
        .expect("pinned");
        assert_eq!(got[0], pair("BETTERMEMORY_KEYS_DIR", &[]));
        assert_eq!(got[1], pair("BETTERMEMORY_DIR", &dir.at("real")));
        assert_eq!(got.len(), 3);
    }

    struct Child {
        win32: bool,
        fails: bool,
        seen: Vec<(bool, u32)>,
    }

    impl Launch<std::fs::File> for Child {
        fn spawn(
            &mut self,
            _: &[PyStr],
            _: &[(PyStr, PyStr)],
            _: &[u32],
            _: &std::fs::File,
            options: &ChildOptions,
        ) -> std::io::Result<u32> {
            self.seen.push((options.new_session, options.windows_flags));
            if self.fails {
                return Err(std::io::Error::from_raw_os_error(13));
            }
            Ok(9)
        }
        fn uid(&self) -> u32 {
            std::fs::metadata(std::env::temp_dir()).map_or(0, |m| m.uid())
        }
        fn win32(&self) -> bool {
            self.win32
        }
    }

    struct NoEnv;
    impl ProcessEnv for NoEnv {
        fn environ(&self) -> Environ {
            vec![(cps("FROM"), cps("process"))]
        }
        fn set(&mut self, _: &[u32], _: &[u32]) -> Result<(), OsError> {
            unreachable!()
        }
        fn unset(&mut self, _: &[u32]) -> Result<(), OsError> {
            unreachable!()
        }
        fn chdir(&mut self, _: &[u32]) -> Result<(), OsError> {
            unreachable!()
        }
    }

    /// [`StdLogFs`] with every close counted.
    #[derive(Default)]
    struct Closes(usize);
    impl LogFs for Closes {
        type Handle = std::fs::File;
        fn open_append(&mut self, p: &[u8]) -> Result<std::fs::File, OsError> {
            bettermemory_core::daemon_spawn::StdLogFs.open_append(p)
        }
        fn fstat(&mut self, h: &std::fs::File) -> Result<LogStat, OsError> {
            bettermemory_core::daemon_spawn::StdLogFs.fstat(h)
        }
        fn fchmod(&mut self, h: &std::fs::File, m: u32) -> Result<(), OsError> {
            bettermemory_core::daemon_spawn::StdLogFs.fchmod(h, m)
        }
        fn close(&mut self, h: std::fs::File) -> Result<(), OsError> {
            self.0 += 1;
            bettermemory_core::daemon_spawn::StdLogFs.close(h)
        }
        fn read_tail(&mut self, p: &[u8], s: &dyn Fn(u64) -> u64) -> Result<Vec<u8>, OsError> {
            bettermemory_core::daemon_spawn::StdLogFs.read_tail(p, s)
        }
    }

    fn run(
        dir: &Dir,
        child: &mut Child,
        env: Option<&[(PyStr, PyStr)]>,
    ) -> (Result<u32, StateError>, usize) {
        let program = vec![cps("bm")];
        let state = dir.at("state");
        let store = dir.at("real/m.sqlite");
        let request = SpawnRequest {
            state_dir: &state,
            store_path: &store,
            port: None,
            env,
            program: &program,
        };
        let mut logs = Closes::default();
        let got = with(dir, |p| {
            spawn(p, &mut StdStateFs, &mut logs, child, &NoEnv, &request)
        });
        (got.map(|s| s.pid), logs.0)
    }

    #[test]
    fn the_child_gets_a_new_session_off_windows_and_detached_flags_on_windows() {
        let dir = Dir::new("session");
        let mut child = Child {
            win32: false,
            fails: false,
            seen: Vec::new(),
        };
        assert_eq!(run(&dir, &mut child, Some(&[])), (Ok(9), 1));
        child.win32 = true;
        assert_eq!(run(&dir, &mut child, Some(&[])), (Ok(9), 1));
        assert_eq!(child.seen, [(true, 0), (false, WINDOWS_DETACHED_FLAGS)]);
    }

    #[test]
    fn the_log_is_closed_when_the_launch_fails_and_its_error_raised() {
        let dir = Dir::new("fails");
        let mut child = Child {
            win32: false,
            fails: true,
            seen: Vec::new(),
        };
        let (got, closes) = run(&dir, &mut child, None);
        assert_eq!(got.map_err(|e| e.name()), Err("PermissionError"));
        assert_eq!(closes, 1);
    }
}
