//! Every case of `daemon_watch.jsonl` against `daemon_watch`: the watch's
//! path, `start`, `moved`, `_run` and `stop` over a scripted stat, clock,
//! log and stop event, the same on every platform.

mod common;

use std::sync::Arc;
use std::time::Duration;

use bettermemory_core::daemon_watch::{
    StopFlag, StoreWatch, OPTIMIZE_EVERY_SECONDS, SIBLINGS, STOP_JOIN_SECONDS, STORE_WATCH_SECONDS,
};
use bettermemory_core::float_repr::repr;
use bettermemory_core::fsdata::Flavour;
use common::daemon_watch::{raised, Run, Waits};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "daemon_watch.jsonl";

fn merge(mut base: Value, more: Value) -> Value {
    for (k, v) in more.as_object().expect("object") {
        base[k] = v.clone();
    }
    base
}

fn path_row(row: &Value) -> Value {
    let path = row["path"].as_str().expect("path");
    let cwd = row["cwd"].as_str().expect("cwd");
    let watch: StoreWatch<()> =
        StoreWatch::new(Flavour::Posix, path.as_bytes(), cwd.as_bytes(), 1.0);
    json!({"k": "path", "path": path, "cwd": cwd,
           "r": String::from_utf8(watch.path().to_vec()).expect("utf-8")})
}

fn start_row(row: &Value) -> Value {
    let mut run = Run::new(row, 30.0);
    let windows = row["platform"] == "win32";
    let times = row["times"].as_u64().expect("times");
    let r: Vec<Value> = (0..times).map(|_| run.start(windows)).collect();
    let head = json!({"k": "start", "platform": row["platform"], "times": times,
                      "stat": row["stat"], "r": r});
    merge(head, run.state())
}

fn moved_row(row: &Value) -> Value {
    let mut run = Run::new(row, 30.0);
    let start = row["start"].as_bool().expect("start");
    let started = if start { run.start(false) } else { Value::Null };
    let ticks = row["ticks"].as_u64().expect("ticks");
    let r: Vec<Value> = (0..ticks)
        .map(|_| match run.watch.moved(&mut run.stat, &mut run.logs) {
            Ok(m) => json!(m),
            Err(e) => raised(e),
        })
        .collect();
    let head = json!({"k": "moved", "start": start, "stat": row["stat"],
                      "started": started, "ticks": ticks, "r": r});
    merge(head, run.state())
}

fn run_row(row: &Value) -> Value {
    let interval: f64 = row["interval"]
        .as_str()
        .expect("interval")
        .parse()
        .expect("float");
    let mut run = Run::new(row, interval);
    let started = run.start(false);
    let waits: Vec<bool> = row["waits"]
        .as_array()
        .expect("waits")
        .iter()
        .map(|w| w.as_bool().expect("bool"))
        .collect();
    let mut ticker = Waits {
        left: waits.clone(),
        intervals: Vec::new(),
    };
    let mut removed = 0;
    let end = run
        .watch
        .run(&mut run.stat, &mut ticker, &mut run.logs, || {
            removed += 1;
        });
    let end = match end {
        Ok(()) => json!("returned"),
        Err(e) => raised(e)["raised"].clone(),
    };
    let head = json!({"k": "run", "stat": row["stat"], "waits": waits,
                      "interval": repr(interval), "started": started,
                      "intervals": ticker.intervals, "removed": removed, "end": end});
    merge(head, run.state())
}

fn stop_row(row: &Value) -> Value {
    let start = row["start"].as_bool().expect("start");
    let flag = StopFlag::new();
    flag.set();
    let joined: Vec<Value> = if start {
        vec![json!([repr(STOP_JOIN_SECONDS), "2.5"])]
    } else {
        Vec::new()
    };
    json!({"k": "stop", "start": start, "set": flag.is_set(), "joined": joined})
}

/// A real stop event's wait. Past `threading.TIMEOUT_MAX` the reference
/// raises OverflowError; the port waits until the flag is set (D1), set
/// here by another thread.
fn event_row(row: &Value, stated: &Value) -> Value {
    let timeout: f64 = row["timeout"]
        .as_str()
        .expect("timeout")
        .parse()
        .expect("float");
    let flag = Arc::new(StopFlag::new());
    if row["preset"] == true {
        flag.set();
    }
    if let Some(id) = row.get("difference") {
        assert!(stated.as_array().expect("ids").contains(id), "{id}");
        let other = Arc::clone(&flag);
        let setter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            other.set();
        });
        assert!(flag.wait_for(timeout), "D1: waits until set");
        setter.join().expect("joined");
        return row.clone();
    }
    json!({"k": "event", "timeout": repr(timeout), "preset": row["preset"],
           "r": flag.wait_for(timeout)})
}

#[test]
fn daemon_watch_every_case() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    assert_eq!(
        header["store_watch_seconds"],
        json!(repr(STORE_WATCH_SECONDS))
    );
    assert_eq!(
        header["optimize_every_seconds"],
        json!(repr(OPTIMIZE_EVERY_SECONDS))
    );
    assert_eq!(header["siblings"], json!(SIBLINGS));
    assert_eq!(header["stop_timeout"], json!(repr(STOP_JOIN_SECONDS)));
    let rows = &lines[1..];
    assert!(!rows.is_empty());
    let mut ledger = Ledger::new("daemon_watch_every_case", FILE);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{FILE} case {i}"), || {
            let got = match row["k"].as_str().expect("k") {
                "path" => path_row(row),
                "start" => start_row(row),
                "moved" => moved_row(row),
                "run" => run_row(row),
                "stop" => stop_row(row),
                "event" => event_row(row, &header["stated_differences"]),
                other => panic!("no kind {other}"),
            };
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
