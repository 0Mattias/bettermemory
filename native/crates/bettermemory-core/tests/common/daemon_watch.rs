//! The scripted effects of `daemon_watch.jsonl`'s rows: `os.stat`
//! answering a row's script suffix by suffix, the stop event's waits, and
//! a run of the watch over them with a counting clock.

use std::collections::BTreeMap;

use bettermemory_core::daemon_watch::{
    Declined, Identity, StatFailure, StoreStat, StoreWatch, Ticker, Unstated, THREAD_NAME,
};
use bettermemory_core::float_repr::repr;
use bettermemory_core::fsdata::{Flavour, PyErr};
use bettermemory_core::unicode::{cps, to_string};
use serde_json::{json, Value};

pub const WATCH: &str = "/srv/bm/store.db";

pub fn class_of(name: &str) -> PyErr {
    match name {
        "FileNotFoundError" => PyErr::FileNotFound,
        "NotADirectoryError" => PyErr::NotADirectory,
        "PermissionError" => PyErr::Permission,
        "TimeoutError" => PyErr::Timeout,
        "InterruptedError" => PyErr::Interrupted,
        "OSError" => PyErr::Os,
        "ValueError" => PyErr::Value,
        other => panic!("no class {other}"),
    }
}

/// `os.stat` answering the row's script, suffix by suffix.
pub struct Scripted {
    pub queues: BTreeMap<String, Vec<Value>>,
    pub stats: Vec<String>,
}

impl Scripted {
    pub fn of(row: &Value) -> Scripted {
        let queues = row["stat"]
            .as_object()
            .expect("stat")
            .iter()
            .map(|(k, v)| (k.clone(), v.as_array().expect("answers").clone()))
            .collect();
        Scripted {
            queues,
            stats: Vec::new(),
        }
    }
}

impl StoreStat for Scripted {
    fn stat(&mut self, path: &[u8]) -> Result<Identity, Unstated> {
        let text = std::str::from_utf8(path).expect("utf-8");
        let suffix = text
            .strip_prefix(WATCH)
            .expect("the watch's path")
            .to_owned();
        self.stats.push(suffix.clone());
        let queue = self.queues.entry(suffix).or_default();
        if queue.is_empty() {
            return Err(Unstated::Failed(StatFailure {
                class: PyErr::FileNotFound,
                text: cps(&format!("[Errno 2] No such file or directory: '{text}'")),
            }));
        }
        let answer = queue.remove(0);
        if let Some(class) = answer.get("class") {
            return Err(Unstated::Failed(StatFailure {
                class: class_of(class.as_str().expect("class")),
                text: cps(answer["text"].as_str().expect("text")),
            }));
        }
        Ok((
            answer[0].as_u64().expect("dev"),
            answer[1].as_u64().expect("ino"),
        ))
    }
}

/// The stop event's waits answering the row's script, then true.
pub struct Waits {
    pub left: Vec<bool>,
    pub intervals: Vec<String>,
}

impl Ticker for Waits {
    fn wait(&mut self, seconds: f64) -> bool {
        self.intervals.push(repr(seconds));
        if self.left.is_empty() {
            true
        } else {
            self.left.remove(0)
        }
    }
}

/// A scripted run: the watch, its stat, its log, the clock's calls and
/// the threads started.
pub struct Run {
    pub watch: StoreWatch<String>,
    pub stat: Scripted,
    pub logs: Vec<Vec<u32>>,
    pub clock: usize,
    pub threads: usize,
}

impl Run {
    pub fn new(row: &Value, interval: f64) -> Run {
        Run {
            watch: StoreWatch::new(Flavour::Posix, WATCH.as_bytes(), b"/", interval),
            stat: Scripted::of(row),
            logs: Vec::new(),
            clock: 0,
            threads: 0,
        }
    }

    pub fn start(&mut self, windows: bool) -> Value {
        let clock = &mut self.clock;
        let r = self
            .watch
            .start(windows, &mut self.stat, &mut self.logs, || {
                *clock += 1;
                format!("T{clock}")
            });
        match r {
            Ok(true) => {
                self.threads += 1;
                json!(true)
            }
            Ok(false) => json!(false),
            Err(e) => raised(e),
        }
    }

    pub fn state(&self) -> Value {
        json!({
            "identity": self.watch.identity.map(|(d, i)| json!([d, i])),
            "files": self.watch.files.iter().map(|(s, (d, i))| json!([s, [d, i]])).collect::<Vec<_>>(),
            "started_at": self.watch.started_at,
            "thread": (0..self.threads).map(|_| json!([THREAD_NAME, true, true])).collect::<Vec<_>>(),
            "stats": self.stat.stats,
            "logs": self.logs.iter().map(|t| format!("WARNING {}", to_string(t).expect("text"))).collect::<Vec<_>>(),
        })
    }
}

pub fn raised(e: Declined) -> Value {
    match e {
        Declined::Raised(c) => json!({"raised": c.name()}),
        other => panic!("declined: {other:?}"),
    }
}
