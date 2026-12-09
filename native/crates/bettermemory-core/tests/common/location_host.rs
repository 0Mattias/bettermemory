#![allow(dead_code)]

//! The scripted process and budget of `gen_location_host`, shared by the
//! golden, kills and robustness tests of `location_host`.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicI64, Ordering};

use bettermemory_core::float_repr;
use bettermemory_core::git_calls::Tally;
use bettermemory_core::git_read_budget::{ReadBudget, Scope};
use bettermemory_core::git_run::{GitProcess, Level, Line, Spawned};
use bettermemory_core::gitsystem::ask::Env;
use bettermemory_core::location_host::HostRun;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::repository_history::NULL_DEVICE;
use bettermemory_core::unicode::{cps, to_string};
use serde_json::{json, Value};

use super::{hex, unhex};

/// A text as the generator spells it.
pub fn text(t: &[u32]) -> String {
    to_string(t).unwrap_or_else(|| t.iter().filter_map(|&c| char::from_u32(c)).collect())
}

/// The header's `os.environ`.
pub fn environ(header: &Value) -> Env {
    header["environ"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (cps(p[0].as_str().unwrap()), cps(p[1].as_str().unwrap())))
        .collect()
}

/// `subprocess.run` answering each scripted outcome in turn, every
/// process started recorded as the generator records it.
pub struct Script {
    pub outcomes: VecDeque<Value>,
    pub spawns: Vec<Value>,
}

impl Script {
    pub fn new(sp: &Value) -> Script {
        Script {
            outcomes: sp.as_array().unwrap().iter().cloned().collect(),
            spawns: Vec::new(),
        }
    }
}

/// One scripted outcome as `subprocess.run` gives it.
pub fn spawned(sp: &Value) -> Spawned {
    match sp[0].as_str().unwrap() {
        "ok" => Spawned::Exited {
            returncode: sp[1].as_i64().unwrap(),
            stdout: unhex(sp[2].as_str().unwrap()),
            stderr: unhex(sp[3].as_str().unwrap()),
        },
        "nf" => Spawned::NotFound(cps(&format!("[Errno 2] {}", sp[1].as_str().unwrap()))),
        "to" => Spawned::TimedOut,
        "os" => Spawned::OsError(cps(&format!("[Errno 13] {}", sp[1].as_str().unwrap()))),
        "v" => Spawned::Other,
        other => panic!("spawn {other}"),
    }
}

impl GitProcess for Script {
    fn run(
        &mut self,
        argv: &[PyStr],
        cwd: Option<&[u32]>,
        env: &Env,
        stdin: Option<&[u8]>,
        timeout: f64,
    ) -> Spawned {
        let devnull = |v: &[u32]| {
            let v = text(v);
            if v == NULL_DEVICE {
                "<devnull>".to_owned()
            } else {
                v
            }
        };
        self.spawns.push(json!([
            argv.iter().map(|a| text(a)).collect::<Vec<_>>(),
            cwd.map(text),
            stdin.map(hex),
            float_repr::repr(timeout),
            env.iter()
                .map(|(k, v)| json!([text(k), devnull(v)]))
                .collect::<Vec<_>>(),
        ]));
        let sp = self.outcomes.pop_front().expect("a scripted spawn");
        spawned(&sp)
    }
}

/// The lines as the generator records them.
pub fn lines(lines: &[Line]) -> Value {
    json!(lines
        .iter()
        .map(|(level, message)| {
            let level = match level {
                Level::Debug => "DEBUG",
                Level::Warning => "WARNING",
            };
            json!([level, text(message)])
        })
        .collect::<Vec<_>>())
}

fn num(v: &Value) -> f64 {
    v.as_str().unwrap().parse().unwrap()
}

/// What a row's call left besides its answer.
pub struct Left {
    pub spawn: Value,
    pub moved: Value,
    pub log: Value,
    pub n: usize,
    pub unspent: usize,
}

/// `f` over a host runner made from the row's budget (`dl`), clock and
/// spawns, with the header's environment.
pub fn with_host<T>(row: &Value, env: &Env, f: impl FnOnce(&mut HostRun<'_>) -> T) -> (T, Left) {
    let mut scope = Scope::default();
    if let Some(dl) = row["dl"].as_str() {
        scope.active = Some(Rc::new(RefCell::new(ReadBudget {
            deadline: Some(dl.parse().unwrap()),
            ..ReadBudget::default()
        })));
    }
    let clock: Vec<f64> = row["clock"]
        .as_array()
        .map(|c| c.iter().map(num).collect())
        .unwrap_or_default();
    let n = Cell::new(0usize);
    let tick = || {
        let v = clock[n.get()];
        n.set(n.get() + 1);
        v
    };
    let unanswered = AtomicI64::new(0);
    let mut tally = Tally::default();
    let mut script = Script::new(&row["sp"]);
    let isdir = |_: &[u32]| -> bool { panic!("no call here has a working directory") };
    let mut run = HostRun {
        scope: &scope,
        clock: &tick,
        unanswered: &unanswered,
        tally: &mut tally,
        process: &mut script,
        env,
        isdir: &isdir,
        lines: Vec::new(),
    };
    let got = f(&mut run);
    let log = lines(&run.lines);
    drop(run);
    let left = Left {
        spawn: json!(script.spawns),
        moved: json!([
            unanswered.load(Ordering::SeqCst),
            tally.failed,
            tally.timed_out,
            tally.missing
        ]),
        log,
        n: n.get(),
        unspent: script.outcomes.len(),
    };
    (got, left)
}
