//! Every case of `daemon_wait.jsonl` against `daemon_wait`. The reference
//! ran with `read_state`, `identify`, `_held_elsewhere`, `_spawn`, the
//! child's `poll`, `_last_log_line` and the clock scripted; here the same
//! script answers one level lower, so the port's own composition runs:
//! the state file's bytes through a `StateFs`, the `/health` reply through
//! a `Probe` (a proof computed over the nonce the port sent), the lock
//! through a `LockFs` over a lock file that exists in a `MemFs`, the
//! child through `Children`, the log's bytes through a `LogFs`. Every
//! double writes the trace the reference's patches wrote, but one: the
//! port's `start_and_wait` hands its timeout to `wait_for_daemon` inside
//! itself, where no double sees it, so the `["wait", t]` entry is this
//! test's `wait_timeout` over the clock reading that followed the spawn;
//! `daemon_wait_kills::the_wait_after_a_start_gets_what_is_left` pins
//! that the wait is given it. The clock and the timeout are read through
//! `serde_json`'s `float_roundtrip`, so a reading of 17 significant
//! digits is the reference's float.

mod common;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use bettermemory_core::daemon_lock::{Clock, LockFs};
use bettermemory_core::daemon_proof::{health_proof, Probe, ProbeRaise, Raise};
use bettermemory_core::daemon_spawn::{LogFs, LogStat, Started};
use bettermemory_core::daemon_state::{
    file_for, Host, StateError, StateFile, StateFs, POLL_SECONDS,
};
use bettermemory_core::daemon_wait::{
    session_version, start_and_wait, wait_for_daemon, wait_timeout, Answered, Children, Client,
    SessionVersions, WaitError, Warning,
};
use bettermemory_core::fsdata::{Flavour, MemFs, Node, Numbered, OsError, PyErr};
use bettermemory_core::pyvalue::{PyError, PyValue};
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "daemon_wait.jsonl";

type Trace = Rc<RefCell<Vec<Value>>>;

fn list(row: &Value, key: &str) -> VecDeque<Value> {
    row.get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into()
}

fn not_found() -> OsError {
    OsError::new(PyErr::FileNotFound, "ENOENT")
}

struct States {
    trace: Trace,
    reads: VecDeque<Value>,
    state: Value,
}

impl StateFs for States {
    type File = ();
    fn owner_only_dir(&mut self, _: &[u8]) -> Result<(), OsError> {
        unreachable!("no folder is made")
    }
    fn open_new(&mut self, _: &[u8]) -> Result<(), OsError> {
        unreachable!("nothing is written")
    }
    fn write_synced(&mut self, _: (), _: &[u8]) -> Result<(), OsError> {
        unreachable!("nothing is written")
    }
    fn unlink(&mut self, _: &[u8]) -> Result<(), OsError> {
        unreachable!("nothing is removed")
    }
    fn replace(&mut self, _: &[u8], _: &[u8]) -> Result<(), OsError> {
        unreachable!("nothing is renamed")
    }
    fn read(&mut self, _: &[u8]) -> Result<Vec<u8>, OsError> {
        self.trace.borrow_mut().push(json!(["read"]));
        let answer = self.reads.pop_front().expect("a scripted read");
        let answer = answer.as_str().expect("a read");
        if answer == "none" {
            return Err(not_found());
        }
        let mut state = self.state.clone();
        if let Some((_, version)) = answer.split_once(':') {
            state["version"] = json!(version);
        }
        Ok(serde_json::to_vec(&state).expect("JSON"))
    }
    fn win32(&self) -> bool {
        false
    }
    fn sleep(&mut self, _: f64) {
        unreachable!("the state file's own pause is not taken")
    }
}

struct Probes {
    trace: Trace,
    answers: VecDeque<Value>,
    token: Vec<u32>,
}

impl Probe for Probes {
    fn health(
        &mut self,
        port: &str,
        timeout: f64,
        nonce: Option<&str>,
    ) -> Result<Option<PyValue>, ProbeRaise> {
        assert_eq!(port, "7397");
        self.trace.borrow_mut().push(json!(["probe", timeout]));
        let answer = self.answers.pop_front().expect("a scripted probe");
        let ok = (PyValue::Str(cps("status")), PyValue::Str(cps("ok")));
        match answer.as_str() {
            Some("none") => Ok(None),
            Some("foreign") => Ok(Some(PyValue::Dict(vec![ok]))),
            Some("ours") => {
                let proof = health_proof(&self.token, nonce.expect("a nonce")).expect("ASCII");
                Ok(Some(PyValue::Dict(vec![
                    ok,
                    (PyValue::Str(cps("proof")), PyValue::Str(cps(&proof))),
                ])))
            }
            _ => Err(ProbeRaise(match answer["raised"].as_str() {
                Some("ValueError") => PyError::ValueError,
                Some("TypeError") => PyError::TypeError,
                other => panic!("no class {other:?}"),
            })),
        }
    }
}

struct Ticks {
    trace: Trace,
    readings: VecDeque<Value>,
}

impl Clock for Ticks {
    fn monotonic(&mut self) -> f64 {
        let now = self.readings.pop_front().expect("a scripted reading");
        self.trace.borrow_mut().push(json!(["clock", now]));
        now.as_f64().expect("a reading")
    }
    fn sleep(&mut self, seconds: f64) {
        self.trace.borrow_mut().push(json!(["sleep", seconds]));
    }
}

struct Locks {
    trace: Trace,
    held: VecDeque<Value>,
}

impl LockFs for Locks {
    type File = ();
    fn make_dirs(&mut self, _: &[u8]) -> Result<(), Numbered> {
        Ok(())
    }
    fn open_append(&mut self, _: &[u8]) -> Result<(), Numbered> {
        Ok(())
    }
    fn lock(&mut self, _: &()) -> Result<(), OsError> {
        let held = self.held.pop_front().expect("a scripted lock");
        self.trace.borrow_mut().push(json!(["held", held]));
        if held.as_bool().expect("held") {
            Err(OsError::new(PyErr::BlockingIO, "EAGAIN"))
        } else {
            Ok(())
        }
    }
    fn unlock(&mut self, _: &()) -> Result<(), OsError> {
        Ok(())
    }
}

struct Kids {
    trace: Trace,
    polls: VecDeque<Value>,
}

impl Children for Kids {
    fn poll(&mut self, pid: u32) -> Option<i64> {
        assert_eq!(pid, 4242);
        self.trace.borrow_mut().push(json!(["poll"]));
        self.polls.pop_front().and_then(|p| p.as_i64())
    }
}

struct Logs {
    trace: Trace,
    line: Option<String>,
}

impl LogFs for Logs {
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
    fn read_tail(&mut self, path: &[u8], _: &dyn Fn(u64) -> u64) -> Result<Vec<u8>, OsError> {
        assert_eq!(path, b"/state/daemon-x.log");
        self.trace.borrow_mut().push(json!(["log_line"]));
        self.line
            .as_ref()
            .map(|l| l.clone().into_bytes())
            .ok_or_else(not_found)
    }
}

fn class(error: &WaitError) -> String {
    match error {
        WaitError::State(e) => e.name().to_owned(),
        WaitError::Raise(Raise::KeyError(_)) => "KeyError".into(),
        WaitError::Raise(Raise::AttributeError) => "AttributeError".into(),
        WaitError::Raise(Raise::Py(e)) => e.name().into(),
        WaitError::Exited(_) => unreachable!(),
    }
}

fn warning(w: &Option<Warning>) -> Value {
    match w {
        None => Value::Null,
        Some(Ok(line)) => match to_string(line) {
            Some(text) => json!({ "line": text }),
            None => json!({ "line_cps": line }),
        },
        Some(Err(e)) => json!({ "unformattable": e.name() }),
    }
}

fn outcome(got: Result<Option<Answered>, WaitError>) -> Value {
    match got {
        Ok(None) => Value::Null,
        Ok(Some(found)) => {
            let version = match found.state.get("version") {
                Some(PyValue::Str(v)) => to_string(v).expect("text"),
                other => panic!("a version: {other:?}"),
            };
            json!({ "answered": version, "warning": warning(&found.warning) })
        }
        Err(WaitError::Exited(e)) => json!({ "exited": to_string(&e.message()).expect("text") }),
        Err(e) => json!({ "raised": class(&e) }),
    }
}

/// Runs a `wait` or `start` row; its trace and outcome.
fn run(header: &Value, row: &Value) -> (Vec<Value>, Value) {
    let trace: Trace = Rc::default();
    let store = cps(header["store"].as_str().expect("store"));
    let state_dir = cps(header["state_dir"].as_str().expect("state_dir"));
    let log = cps(header["log"].as_str().expect("log"));
    let mut fs = MemFs::new(Flavour::Posix);
    let lock_path = {
        let host = Host {
            fs: &fs,
            flavour: Flavour::Posix,
            cwd: b"/",
            cached: false,
        };
        file_for(&host, &state_dir, &store, StateFile::Lock).expect("the lock's name")
    };
    fs.insert(
        &to_string(&lock_path).expect("text").into_bytes(),
        Node::File(Vec::new()),
    );
    let mut sfs = States {
        trace: trace.clone(),
        reads: list(row, "reads"),
        state: header["state"].clone(),
    };
    let mut probe = Probes {
        trace: trace.clone(),
        answers: list(row, "probes"),
        token: cps(header["state"]["token"].as_str().expect("token")),
    };
    let mut clock = Ticks {
        trace: trace.clone(),
        readings: list(row, "clock"),
    };
    let mut versions = SessionVersions::default();
    if let Some(began) = row["began"].as_str() {
        versions.began.insert(store.clone(), cps(began));
    }
    let mut random = || Ok([7u8; 16]);
    let mut kids = Kids {
        trace: trace.clone(),
        polls: list(row, "polls"),
    };
    let mut logs = Logs {
        trace: trace.clone(),
        line: row["log_line"].as_str().map(str::to_owned),
    };
    let mut client = Client {
        host: Host {
            fs: &fs,
            flavour: Flavour::Posix,
            cwd: b"/",
            cached: false,
        },
        sfs: &mut sfs,
        probe: &mut probe,
        random: &mut random,
        clock: &mut clock,
        versions: &mut versions,
    };
    let timeout = row["timeout"].as_f64().expect("timeout");
    let started = Started {
        pid: 4242,
        log,
        log_offset: 0,
    };
    let got = if row["k"] == "wait" {
        let child = row.get("polls").map(|_| started);
        wait_for_daemon(
            &mut client,
            &mut kids,
            &mut logs,
            &state_dir,
            &store,
            timeout,
            child,
        )
    } else {
        let mut locks = Locks {
            trace: trace.clone(),
            held: list(row, "held"),
        };
        let spawn_trace = trace.clone();
        let spawn = |_: &mut Kids| {
            spawn_trace.borrow_mut().push(json!(["spawn"]));
            match row["spawn"].as_str() {
                Some("ok") => Ok(started),
                _ => match row["spawn"]["raised"].as_str() {
                    Some("FileNotFoundError") => Err(StateError::Os(not_found())),
                    other => panic!("no class {other:?}"),
                },
            }
        };
        start_and_wait(
            &mut client,
            &mut locks,
            &mut kids,
            &mut logs,
            &state_dir,
            &store,
            timeout,
            spawn,
        )
    };
    let mut events = trace.borrow().clone();
    // The timeout `start_and_wait` handed the wait, computed here with
    // the port's `wait_timeout` over the reading that followed the spawn
    // (the hand-over itself is pinned by `daemon_wait_kills`).
    if let Some(at) = events.iter().position(|e| *e == json!(["spawn"])) {
        if let Some(now) = events.get(at + 1).and_then(|e| e[1].as_f64()) {
            let deadline = row["clock"][0].as_f64().expect("a reading") + timeout;
            events.insert(at + 2, json!(["wait", wait_timeout(deadline, now)]));
        }
    }
    (events, outcome(got))
}

/// A state value: `neutral`'s form, or the int of `n` nines.
fn value(spec: &Value) -> PyValue {
    if spec["t"] == "int9" {
        let n = spec["n"].as_u64().expect("n") as usize;
        return PyValue::Int("9".repeat(n));
    }
    common::neutral(spec)
}

fn session(row: &Value) -> Value {
    let mut versions = SessionVersions::default();
    let got: Vec<Value> = row["states"]
        .as_array()
        .expect("states")
        .iter()
        .map(|pairs| {
            let state = PyValue::Dict(
                pairs
                    .as_array()
                    .expect("pairs")
                    .iter()
                    .map(|p| {
                        (
                            PyValue::Str(cps(p[0].as_str().expect("a key"))),
                            value(&p[1]),
                        )
                    })
                    .collect(),
            );
            match session_version(&mut versions, &state) {
                Ok(w) => warning(&w),
                Err(e) => json!({ "raised": class(&WaitError::Raise(e)) }),
            }
        })
        .collect();
    Value::Array(got)
}

#[test]
fn daemon_wait_every_case() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    assert_eq!(header["poll"].as_f64(), Some(POLL_SECONDS));
    let rows = &lines[1..];
    let mut ledger = Ledger::new("daemon_wait_every_case", FILE);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{FILE} case {i}"), || {
            let mut got = row.clone();
            match row["k"].as_str().expect("k") {
                "session" => got["r"] = session(row),
                "wait" | "start" => {
                    let (trace, r) = run(header, row);
                    got["trace"] = Value::Array(trace);
                    got["r"] = r;
                }
                other => panic!("no kind {other}"),
            }
            assert_eq!(&got, row, "case {i}");
        });
    }
    common::assert_count(
        FILE,
        rows.len(),
        header["count"].as_u64().expect("count") as usize,
    );
    ledger.finish(rows.len());
}
