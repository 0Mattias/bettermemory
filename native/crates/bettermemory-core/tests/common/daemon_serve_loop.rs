//! The rows of `daemon_serve_loop.jsonl` built again: `serve`'s lock over a
//! scripted lock file and clock, and `_serve_locked`'s closures over a
//! scripted watch and save, in the order the reference's server runs
//! them (the optimizer's first run, the script, the lifespan's end, then
//! `_stop_serving`). The closures are given as an [`Impl`], so a test can
//! run a wrong one over the same rows.

use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;

use bettermemory_core::daemon_lock::{Clock, LockFs};
use bettermemory_core::daemon_loop::{run_optimizer, serve, Holder, Orphaning, Served};
use bettermemory_core::daemon_serve::{stop_serving, Fault, Stopping};
use bettermemory_core::daemon_watch::Ticker;
use bettermemory_core::fsdata::{Numbered, OsError, PyErr};
use bettermemory_core::index_check::Logged;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use serde_json::{json, Value};

/// A logged line as the generator writes it: `LEVEL message`.
pub fn logged(line: &Logged) -> String {
    format!(
        "{} {}",
        line.level.to_uppercase(),
        to_string(&line.text).expect("a scalar text")
    )
}

/// The lock file: granted or held elsewhere; the calls the reference's
/// spies record (`acquire` once per take, `release` once given back).
pub struct ScriptLock {
    pub grant: bool,
    pub calls: Rc<RefCell<Vec<Value>>>,
    pub wait: Option<f64>,
    pub taken: bool,
}

impl LockFs for ScriptLock {
    type File = ();
    fn make_dirs(&mut self, _: &[u8]) -> Result<(), Numbered> {
        Ok(())
    }
    fn open_append(&mut self, _: &[u8]) -> Result<(), Numbered> {
        Ok(())
    }
    fn lock(&mut self, _: &()) -> Result<(), OsError> {
        if !self.taken {
            self.taken = true;
            let wait = self.wait.expect("the wait read");
            self.calls.borrow_mut().push(json!(["acquire", wait]));
        }
        if self.grant {
            Ok(())
        } else {
            Err(OsError::of_class(PyErr::BlockingIO))
        }
    }
    fn unlock(&mut self, _: &()) -> Result<(), OsError> {
        self.calls.borrow_mut().push(json!(["release"]));
        Ok(())
    }
}

/// A clock whose second reading is past any deadline, so a refused lock
/// is tried once; the first reading records the wait asked through the
/// deadline it sets.
pub struct JumpClock(pub u32);

impl Clock for JumpClock {
    fn monotonic(&mut self) -> f64 {
        self.0 += 1;
        if self.0 == 1 {
            0.0
        } else {
            1e9
        }
    }
    fn sleep(&mut self, _: f64) {}
}

/// `serve` as a test runs it: `release_first` gives the lock back before
/// the body (a wrong order).
pub type ServeFn =
    fn(&mut ScriptLock, &[u32], &[u32], &mut Vec<Logged>, &mut dyn FnMut()) -> Served<()>;

pub fn reference_serve(
    lfs: &mut ScriptLock,
    lock: &[u32],
    store: &[u32],
    log: &mut Vec<Logged>,
    body: &mut dyn FnMut(),
) -> Served<()> {
    serve(lfs, &mut JumpClock(0), lock, store, log, body).expect("no lock file error")
}

/// A `held` row built again.
pub fn held_row(row: &Value, header: &Value, run: ServeFn) -> Value {
    let lock = cps(header["lock"].as_str().expect("lock"));
    let store = cps(header["store"].as_str().expect("store"));
    let calls = Rc::new(RefCell::new(Vec::new()));
    let mut lfs = ScriptLock {
        grant: row["lock"].as_bool().expect("lock"),
        calls: Rc::clone(&calls),
        wait: header["lock_wait_seconds"].as_f64(),
        taken: false,
    };
    let ends = row["ends"].as_str().expect("ends").to_owned();
    let mut log = Vec::new();
    let ran = catch_unwind(AssertUnwindSafe(|| {
        run(&mut lfs, &lock, &store, &mut log, &mut || {
            calls.borrow_mut().push(json!(["serve_locked"]));
            if ends != "returned" {
                std::panic::panic_any(ends.clone());
            }
        })
    }));
    let seen = calls.borrow().clone();
    let end = match ran {
        Ok(Served::Held) => json!(header["held_status"]),
        Ok(Served::Ran(())) => json!(0),
        Err(_) => json!(ends),
    };
    json!({
        "k": "held",
        "lock": row["lock"],
        "ends": row["ends"],
        "calls": seen,
        "logs": log.iter().map(logged).collect::<Vec<_>>(),
        "end": end,
    })
}

/// The scripted watch, save and server.
pub struct Fx {
    pub events: Vec<Value>,
    pub saves: Vec<Value>,
    pub moved: Vec<bool>,
}

impl Orphaning for Fx {
    fn save(&mut self, into: Option<&[u32]>) -> Result<Option<PyStr>, Fault> {
        let outcome = if self.saves.is_empty() {
            Value::Null
        } else {
            self.saves.remove(0)
        };
        let into = into.map(|i| to_string(i).expect("a scalar text"));
        self.events.push(json!(["save", into, outcome]));
        match outcome.as_str() {
            Some("raise") => Err(Fault::Exception("RuntimeError".to_owned())),
            Some(path) => Ok(Some(cps(path))),
            None => Ok(None),
        }
    }
    fn moved(&mut self) -> Result<bool, Fault> {
        let answer = if self.moved.is_empty() {
            false
        } else {
            self.moved.remove(0)
        };
        self.events.push(json!(["moved", answer]));
        Ok(answer)
    }
    fn shutdown(&mut self) {
        self.events.push(json!(["should_exit"]));
    }
    fn stop_optimizer(&mut self) {}
    fn stop_watch(&mut self) -> Result<(), Fault> {
        self.events.push(json!(["watch_stop"]));
        Ok(())
    }
}

/// The closures under test.
pub struct Impl {
    pub orphaned: fn(&mut Holder, &mut Fx, &[u32], &mut Vec<Logged>) -> Result<(), Fault>,
    pub settle: fn(&mut Holder, &mut Fx, &[u32], &mut Vec<Logged>) -> Result<(), Fault>,
    pub lifespan_end: fn(&mut Holder, &mut Fx, &[u32], &mut Vec<Logged>) -> Result<(), Fault>,
}

pub const REFERENCE: Impl = Impl {
    orphaned: |h, fx, s, l| h.orphaned(fx, s, l),
    settle: |h, fx, s, l| h.settle(fx, s, l),
    lifespan_end: |h, fx, s, l| h.lifespan_end(fx, s, l),
};

/// `_stop_serving`'s effects over the same holder and script.
struct Down<'a> {
    holder: &'a mut Holder,
    fx: &'a mut Fx,
    store: &'a [u32],
    log: &'a mut Vec<Logged>,
    settle: fn(&mut Holder, &mut Fx, &[u32], &mut Vec<Logged>) -> Result<(), Fault>,
}

impl Stopping for Down<'_> {
    fn close_workers(&mut self) -> Result<(), Fault> {
        Ok(())
    }
    fn stop_watch(&mut self) -> Result<(), Fault> {
        self.fx.stop_watch()
    }
    fn settled(&self) -> bool {
        self.holder.settled
    }
    fn settle(&mut self) -> Result<(), Fault> {
        (self.settle)(self.holder, self.fx, self.store, self.log)
    }
    fn finish_workers(&mut self) -> Result<(), Fault> {
        self.fx.events.push(json!(["finish_workers"]));
        Ok(())
    }
    fn optimize_store(&mut self) -> Result<(), Fault> {
        self.fx.events.push(json!(["optimize", "shutdown"]));
        Ok(())
    }
    fn close_store(&mut self) -> Result<(), Fault> {
        self.fx.events.push(json!(["close_store"]));
        Ok(())
    }
    fn remove_state(&mut self) -> Result<(), Fault> {
        self.fx.events.push(json!(["remove_state"]));
        Ok(())
    }
    fn close_socket(&mut self) -> Result<(), Fault> {
        self.fx.events.push(json!(["sock_close"]));
        Ok(())
    }
}

/// The optimizer's stop event: not set at the first wait, set at the next;
/// the timeouts asked are kept.
pub struct TwoTicks(pub Vec<f64>);

impl Ticker for TwoTicks {
    fn wait(&mut self, seconds: f64) -> bool {
        self.0.push(seconds);
        self.0.len() > 1
    }
}

/// The events the closures decide: the start's and the inner lifespan's
/// are the server's, not theirs.
const SERVERS: [&str; 8] = [
    "migrate",
    "bind",
    "build_app",
    "write_state",
    "sigterm",
    "watch_start",
    "lifespan_enter",
    "close_workers",
];

pub fn decided(events: &Value) -> Vec<Value> {
    events
        .as_array()
        .expect("events")
        .iter()
        .filter(|e| !SERVERS.contains(&e[0].as_str().expect("an event")))
        .cloned()
        .collect()
}

/// A `loop` row built again over `imp`: its decided events, logs, end and
/// the optimizer's waits.
pub fn loop_row(row: &Value, header: &Value, imp: &Impl) -> (Value, Vec<f64>) {
    let store = cps(header["store"].as_str().expect("store"));
    let mut fx = Fx {
        events: Vec::new(),
        saves: row["saves"].as_array().expect("saves").clone(),
        moved: row["moved"]
            .as_array()
            .expect("moved")
            .iter()
            .map(|m| m.as_bool().expect("a bool"))
            .collect(),
    };
    let mut log = Vec::new();
    let mut ticks = TwoTicks(Vec::new());
    let raises = row["optimize"].as_bool().expect("optimize");
    run_optimizer(
        &mut ticks,
        &store,
        || {
            fx.events.push(json!(["optimize_apart", "schedule"]));
            if raises {
                Err(cps("disk I/O error"))
            } else {
                Ok(())
            }
        },
        |line| log.push(line),
    );
    let mut holder = Holder::default();
    for step in row["script"].as_array().expect("script") {
        match step.as_str() {
            Some("gone") => (imp.orphaned)(&mut holder, &mut fx, &store, &mut log).expect("saved"),
            _ => fx.shutdown(),
        }
    }
    let ended = (imp.lifespan_end)(&mut holder, &mut fx, &store, &mut log);
    let mut stopped = Vec::new();
    let mut down = Down {
        holder: &mut holder,
        fx: &mut fx,
        store: &store,
        log: &mut log,
        settle: imp.settle,
    };
    let stop = stop_serving(&mut down, &store, &mut stopped);
    log.extend(stopped);
    let end = match (stop, ended) {
        (Err(f), _) | (Ok(()), Err(f)) => json!(f.name()),
        (Ok(()), Ok(())) => json!(0),
    };
    let built = json!({
        "events": fx.events,
        "logs": log.iter().map(logged).collect::<Vec<_>>(),
        "end": end,
    });
    (built, ticks.0)
}

/// The same parts of the recorded row.
pub fn recorded(row: &Value) -> Value {
    json!({
        "events": decided(&row["events"]),
        "logs": row["logs"],
        "end": row["end"],
    })
}
