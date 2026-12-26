//! Every case of `daemon_wait_posix.jsonl` against `daemon_wait`, on this
//! machine: `held_elsewhere` and `lock_free` over real lock files in a
//! scratch folder (`StdFs`, `StdLockFs`; a holder is another open of the
//! file under `flock`), and the live spawn through `spawn_daemon` over
//! `StdLaunch`, whose child is a shell that reports relations to its log;
//! and `Popen`'s refusals through `StdLaunch` itself.
//!
//! The reference's child read its session id; a shell cannot on macOS
//! (`ps -o sess=` prints 0 there), so this process reads the child's
//! (`bettermemory_sys::getsid`) while the child waits for a file to
//! appear, and the shell reports its process group. The fixture is POSIX
//! only (`daemon_wait_not_posix`).

#![cfg(unix)]

mod common;

use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use bettermemory_core::daemon_lock::StdLockFs;
use bettermemory_core::daemon_spawn::{
    ChildOptions, Environ, Launch, Paths, ProcessEnv, SpawnRequest, Stream,
};
use bettermemory_core::daemon_state::{Host, StateError, StdStateFs};
use bettermemory_core::daemon_wait::{
    held_elsewhere, lock_free, spawn_daemon, Children, StdLaunch,
};
use bettermemory_core::fsdata::{Flavour, OsError, StdFs};
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verify_candidates::scan::UserHome;
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "daemon_wait_posix.jsonl";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let made = std::env::temp_dir().join(format!(
            "bm-daemon-wait-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&made);
        std::fs::create_dir_all(&made).expect("scratch");
        Scratch(std::fs::canonicalize(&made).expect("canonical scratch"))
    }

    fn text(&self) -> String {
        self.0.to_str().expect("an ASCII scratch folder").to_owned()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn lexists(path: &[u8]) -> bool {
    !path.contains(&0) && std::fs::symlink_metadata(std::ffi::OsStr::from_bytes(path)).is_ok()
}

fn held_row(row: &Value) -> Value {
    let s = Scratch::new();
    std::fs::create_dir(s.0.join("s")).expect("s");
    let mut path = cps(&s.text());
    path.push(u32::from(b'/'));
    path.extend(common::text_field(row, "path"));
    let bytes = bettermemory_core::gitfile_rule::follow::fsencode(&path);
    let native = |b: &[u8]| PathBuf::from(std::ffi::OsStr::from_bytes(b));
    let mut holder = None;
    match row["setup"].as_str().expect("setup") {
        "none" => {}
        "file" => std::fs::write(native(bytes.as_deref().unwrap()), b"").expect("file"),
        "held" => {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .append(true)
                .create(true)
                .open(native(bytes.as_deref().unwrap()))
                .expect("open");
            file.try_lock().expect("held");
            holder = Some(file);
        }
        "dir" => std::fs::create_dir(native(bytes.as_deref().unwrap())).expect("dir"),
        "fifo" => {
            let made = std::process::Command::new("mkfifo")
                .arg(native(bytes.as_deref().unwrap()))
                .status()
                .expect("mkfifo");
            assert!(made.success());
        }
        "under_file" => std::fs::write(s.0.join("f"), b"").expect("f"),
        other => panic!("no setup {other}"),
    }
    let mut lfs = StdLockFs;
    let got = if row["f"] == "held" {
        held_elsewhere(&StdFs, &mut lfs, &path)
    } else {
        lock_free(&mut lfs, &path)
    };
    let r = match got {
        Ok(answer) => json!(answer),
        Err(e) => json!({ "raised": e.name() }),
    };
    let exists = bytes.as_deref().is_some_and(lexists);
    drop(holder);
    let mut out = row.clone();
    out["r"] = r;
    out["exists"] = json!(exists);
    out
}

/// The shell child's report: one `name=true|false` line per relation,
/// and a line on stderr. Whether the inherited descriptor is open is
/// read first; then the child waits, at most a minute, for `$BM_GO`, so
/// that this process can read its session while it runs.
const CHILD: &str = r#"
if { true >&"$BM_INHERITED_FD"; } 2>/dev/null; then closed=false; else closed=true; fi
echo "inherited_fd_closed=$closed"
i=0
while [ ! -e "$BM_GO" ] && [ "$i" -lt 6000 ]; do sleep 0.01; i=$((i + 1)); done
t() { if "$@"; then echo "$name=true"; else echo "$name=false"; fi; }
pg=$(/bin/ps -o pgid= -p $$ | tr -d ' ')
name=group_leader t [ "$pg" = "$$" ]
name=group_differs t [ "$pg" != "$BM_PARENT_PGID" ]
name=cwd_is_state_dir t [ "$(pwd -P)" = "$BETTERMEMORY_STATE_DIR" ]
if stat -L -c %d:%i /dev/null >/dev/null 2>&1; then f=-c; else f=-f; fi
name=stdin_null t [ "$(stat -L $f %d:%i /dev/stdin)" = "$(stat -L $f %d:%i /dev/null)" ]
name=parent_var_absent t [ -z "${BM_ABSENT_NAME_VALUE+x}" ]
name=given_var_kept t [ "${BM_GIVEN-}" = "given value" ]
name=store_dir_pinned t [ "${BETTERMEMORY_DIR-}" = "$(dirname "$BETTERMEMORY_STATE_DIR")/st" ]
echo "stderr line" >&2
"#;

struct NoProcess;

impl ProcessEnv for NoProcess {
    fn environ(&self) -> Environ {
        unreachable!("the environment is given")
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

fn own_pgid() -> String {
    let out = std::process::Command::new("/bin/ps")
        .args(["-o", "pgid=", "-p", &std::process::id().to_string()])
        .output()
        .expect("ps");
    String::from_utf8(out.stdout)
        .expect("text")
        .trim()
        .to_owned()
}

/// Waits for the child through `poll`, at most a minute; its status.
fn reaped(launch: &mut StdLaunch, pid: u32) -> i64 {
    for _ in 0..6000 {
        if let Some(status) = launch.poll(pid) {
            return status;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the child did not exit");
}

/// Starts `program` as the daemon of `<scratch>/st/memory.db` under the
/// state folder `<scratch>/s` with `env`, hands its pid to `running`,
/// then waits for it; its log's text and status.
fn launched(
    s: &Scratch,
    program: &[&str],
    env: &[(&str, &str)],
    running: &mut dyn FnMut(u32),
) -> Result<(String, String, i64), StateError> {
    let fs = StdFs;
    let cwd = s.text().into_bytes();
    let home = cps(&s.text());
    let mut lookup = |_: &[u32]| UserHome::Unknown;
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
    let env: Vec<_> = env.iter().map(|(n, v)| (cps(n), cps(v))).collect();
    let program: Vec<_> = program.iter().map(|p| cps(p)).collect();
    let state_dir = cps(&format!("{}/s", s.text()));
    let store = cps(&format!("{}/st/memory.db", s.text()));
    let mut launch = StdLaunch::default();
    let started = spawn_daemon(
        &mut paths,
        &mut StdStateFs,
        &mut launch,
        &NoProcess,
        &SpawnRequest {
            state_dir: &state_dir,
            store_path: &store,
            port: None,
            env: Some(&env),
            program: &program,
        },
    )?;
    running(started.pid);
    let status = reaped(&mut launch, started.pid);
    let log = to_string(&started.log).expect("text");
    let text = std::fs::read_to_string(&log).expect("the log");
    let shown = text_back(&log.replace(&s.text(), "<scratch>"));
    Ok((text, shown, status))
}

fn text_back(log: &str) -> String {
    let at = log.find("daemon-").expect("a daemon file");
    format!("{}daemon-<digest16>{}", &log[..at], &log[at + 23..])
}

fn live_row() -> Value {
    let s = Scratch::new();
    let pgid = own_pgid();
    // A name of this process's environment the child is not given, and
    // that no shell sets for itself. `daemon_process_env` gives every child
    // the last two, whatever this process holds.
    let child_has = [
        "PATH",
        "PWD",
        "OLDPWD",
        "SHLVL",
        "_",
        "IFS",
        "PPID",
        "OPTIND",
        "BETTERMEMORY_DIR",
        "BETTERMEMORY_STATE_DIR",
    ];
    let absent = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .find(|name| {
            !child_has.contains(&name.as_str())
                && !name.starts_with("BM_")
                && name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
                && !name.starts_with(|c: char| c.is_ascii_digit())
        })
        .expect("a variable of this process");
    let script = CHILD.replace("BM_ABSENT_NAME_VALUE", &absent);
    // A descriptor of this process without FD_CLOEXEC, which
    // `close_fds=True` keeps from the child.
    let inherited = std::fs::File::open("/dev/null").expect("open");
    bettermemory_sys::set_inheritable(&inherited, true).expect("inheritable");
    let fd = std::os::unix::io::AsRawFd::as_raw_fd(&inherited).to_string();
    let go = s.0.join("go");
    let go_text = go.to_str().expect("an ASCII scratch folder").to_owned();
    let own_sid = bettermemory_sys::getsid(std::process::id()).expect("own session");
    let mut child_sid = None;
    let got = launched(
        &s,
        &["/bin/sh", "-c", &script],
        &[
            ("BM_GIVEN", "given value"),
            ("BM_PARENT_PGID", &pgid),
            ("BM_INHERITED_FD", &fd),
            ("BM_GO", &go_text),
        ],
        &mut |pid| {
            child_sid = Some((
                pid,
                bettermemory_sys::getsid(pid).expect("the child's session"),
            ));
            std::fs::write(&go, b"").expect("go");
        },
    );
    drop(inherited);
    let (text, log, status) = got.expect("the spawn");
    let (pid, sid) = child_sid.expect("the child ran");
    let mut relations = serde_json::Map::new();
    for line in text.lines() {
        if let Some((name, answer)) = line.split_once('=') {
            relations.insert(name.into(), json!(answer == "true"));
        }
    }
    relations.insert("stdout_in_log".into(), json!(true));
    relations.insert(
        "stderr_in_log".into(),
        json!(text.lines().any(|l| l == "stderr line")),
    );
    relations.insert(
        "stderr_is_stdout".into(),
        relations["stderr_in_log"].clone(),
    );
    relations.insert("exit_status_zero".into(), json!(status == 0));
    relations.insert("session_leader".into(), json!(sid == pid));
    relations.insert("session_differs".into(), json!(sid != own_sid));
    json!({ "k": "live", "relations": relations, "log": log })
}

fn texts(list: &Value) -> Vec<Vec<u32>> {
    list.as_array()
        .expect("a list")
        .iter()
        .map(|t| common::text_field(t, "v"))
        .collect()
}

/// `StdLaunch::spawn` of the row's arguments as `_spawn` gives them: the
/// class it refused them with.
fn refused_row(row: &Value) -> Value {
    let s = Scratch::new();
    let log = std::fs::File::create(s.0.join("log")).expect("log");
    let argv = texts(&row["argv"]);
    let env: Vec<_> = row["env"]
        .as_array()
        .expect("env")
        .iter()
        .map(|pair| {
            (
                common::text_field(&pair[0], "v"),
                common::text_field(&pair[1], "v"),
            )
        })
        .collect();
    let cwd = common::text_field(&row["cwd"], "v");
    let options = ChildOptions {
        stdin: Stream::Null,
        stdout: Stream::Log,
        stderr: Stream::Stdout,
        close_fds: true,
        new_session: true,
        windows_flags: 0,
    };
    let error = StdLaunch::default()
        .spawn(&argv, &env, &cwd, &log, &options)
        .expect_err("a refusal");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{error}");
    let mut out = row.clone();
    out["r"] = json!(error.to_string());
    out
}

#[test]
fn daemon_wait_posix_every_case() {
    let lines = common::jsonl(FILE);
    let rows = &lines[1..];
    let mut ledger = Ledger::new("daemon_wait_posix_every_case", FILE);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{FILE} case {i}"), || {
            let got = match row["k"].as_str().expect("k") {
                "held" => held_row(row),
                "refuse" => refused_row(row),
                "live" => live_row(),
                other => panic!("no kind {other}"),
            };
            assert_eq!(&got, row, "case {i}");
        });
    }
    common::assert_count(
        FILE,
        rows.len(),
        lines[0]["count"].as_u64().expect("count") as usize,
    );
    ledger.finish(rows.len());
}

/// The child's environment is the one given, exactly: `awk` prints
/// `ENVIRON` whole (its program is a `BEGIN` block, so the `up
/// --foreground` after it is never read).
#[test]
fn the_child_gets_the_environment_exactly() {
    let s = Scratch::new();
    let (text, _, status) = launched(
        &s,
        &[
            "/usr/bin/awk",
            "BEGIN { for (k in ENVIRON) print k \"=\" ENVIRON[k] }",
        ],
        &[("BM_GIVEN", "given value"), ("EMPTY", "")],
        &mut |_| {},
    )
    .expect("the spawn");
    assert_eq!(status, 0);
    // gawk puts its own search paths into `ENVIRON` where the
    // environment names none.
    let mut got: Vec<&str> = text
        .lines()
        .filter(|l| !l.starts_with("AWKPATH=") && !l.starts_with("AWKLIBPATH="))
        .collect();
    got.sort_unstable();
    let state = format!("BETTERMEMORY_STATE_DIR={}/s", s.text());
    let store = format!("BETTERMEMORY_DIR={}/st", s.text());
    let mut want = vec!["BM_GIVEN=given value", "EMPTY=", &store, &state];
    want.sort_unstable();
    assert_eq!(got, want);
}

/// Through `spawn_daemon`: a name holding `=` is the ValueError `Popen`
/// raises before it starts anything, and a NUL in a value too (the
/// fixture's `refuse` rows hold the rest, lone surrogates among them); a
/// missing program is the launch's OSError.
#[test]
fn the_launch_refuses_what_popen_refuses() {
    let s = Scratch::new();
    let refused =
        |env: &[(&str, &str)]| launched(&s, &["/usr/bin/true"], env, &mut |_| {}).map(|_| ());
    assert_eq!(refused(&[("A=B", "x")]), Err(StateError::Value));
    assert_eq!(refused(&[("A", "x\0y")]), Err(StateError::Value));
    assert_eq!(
        launched(&s, &["/no/such/program"], &[], &mut |_| {}).map(|_| ()),
        Err(StateError::Os(OsError::new(
            bettermemory_core::fsdata::PyErr::FileNotFound,
            "ENOENT"
        )))
    );
}
