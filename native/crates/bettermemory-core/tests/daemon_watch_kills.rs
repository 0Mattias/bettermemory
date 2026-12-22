//! Plausible wrong implementations of the store watch, each shown to
//! answer otherwise than the reference on at least one row of
//! `daemon_watch.jsonl` (and the port to answer as the reference on every
//! row the mutants run over): an identity of the inode alone or the
//! device alone, a missing path logged instead of fired, every failed
//! stat read as a missing path, a ValueError logged instead of raised,
//! the siblings watched too, the clock read before the siblings, a second
//! start keeping the first's siblings, the run checking before its first
//! wait, the run ending on a logged failure, and the log without the
//! exception's class.

mod common;

use bettermemory_core::daemon_watch::{
    Declined, Identity, StatFailure, StoreStat, StoreWatch, Ticker, Unstated, WatchLog, SIBLINGS,
};
use bettermemory_core::fsdata::PyErr;
use bettermemory_core::unicode::cps;
use common::daemon_watch::{raised, Run, Scripted, Waits};
use serde_json::{json, Value};

const FILE: &str = "daemon_watch.jsonl";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum M {
    Port,
    InodeOnly,
    DeviceOnly,
    MissingLogged,
    EveryFailureMissing,
    ValueLogged,
    SiblingsWatched,
    ClockFirst,
    SiblingsKept,
    CheckFirst,
    FailureEnds,
    NoClass,
}

const MUTANTS: [M; 11] = [
    M::InodeOnly,
    M::DeviceOnly,
    M::MissingLogged,
    M::EveryFailureMissing,
    M::ValueLogged,
    M::SiblingsWatched,
    M::ClockFirst,
    M::SiblingsKept,
    M::CheckFirst,
    M::FailureEnds,
    M::NoClass,
];

/// The scripted stat with a mutant's reading of its answers.
struct Bent<'a> {
    inner: &'a mut Scripted,
    m: M,
}

impl StoreStat for Bent<'_> {
    fn stat(&mut self, path: &[u8]) -> Result<Identity, Unstated> {
        match (self.m, self.inner.stat(path)) {
            (M::InodeOnly, Ok((_, ino))) => Ok((0, ino)),
            (M::DeviceOnly, Ok((dev, _))) => Ok((dev, 0)),
            (M::MissingLogged, Err(Unstated::Failed(f))) if f.class.missing() => {
                Err(Unstated::Failed(StatFailure {
                    class: PyErr::Permission,
                    text: f.text,
                }))
            }
            (M::EveryFailureMissing, Err(Unstated::Failed(f))) if f.class != PyErr::Value => {
                Err(Unstated::Failed(StatFailure {
                    class: PyErr::FileNotFound,
                    text: f.text,
                }))
            }
            (M::ValueLogged, Err(Unstated::Failed(f))) if f.class == PyErr::Value => {
                Err(Unstated::Failed(StatFailure {
                    class: PyErr::Os,
                    text: f.text,
                }))
            }
            (_, answer) => answer,
        }
    }
}

/// A log that drops the exception's class.
struct Classless<'a>(&'a mut Vec<Vec<u32>>);

impl WatchLog for Classless<'_> {
    fn warning(&mut self, text: Vec<u32>) {
        let mut out: String = text
            .iter()
            .map(|&c| char::from_u32(c).unwrap_or('\u{fffd}'))
            .collect();
        for class in ["FileNotFoundError: ", "PermissionError: ", "OSError: "] {
            out = out.replacen(class, "", 1);
        }
        self.0.push(cps(&out));
    }
}

fn start(run: &mut Run, m: M) -> Value {
    let clock = &mut run.clock;
    let mut now = || {
        *clock += 1;
        format!("T{clock}")
    };
    let mut stat = Bent {
        inner: &mut run.stat,
        m,
    };
    let r = match m {
        M::ClockFirst | M::SiblingsKept => {
            bent_start(&mut run.watch, &mut stat, &mut run.logs, &mut now, m)
        }
        M::NoClass => run
            .watch
            .start(false, &mut stat, &mut Classless(&mut run.logs), now),
        _ => run.watch.start(false, &mut stat, &mut run.logs, now),
    };
    match r {
        Ok(true) => {
            run.threads += 1;
            json!(true)
        }
        Ok(false) => json!(false),
        Err(e) => raised(e),
    }
}

/// `start` with the clock read first, or the siblings of an earlier
/// start kept.
fn bent_start(
    watch: &mut StoreWatch<String>,
    stat: &mut dyn StoreStat,
    log: &mut Vec<Vec<u32>>,
    now: &mut dyn FnMut() -> String,
    m: M,
) -> Result<bool, Declined> {
    let path = watch.path().to_vec();
    let found = match stat.stat(&path) {
        Ok(f) => f,
        Err(Unstated::Failed(f)) if f.class == PyErr::Value => {
            return Err(Declined::Raised(f.class))
        }
        Err(_) => {
            log.push(cps("a failure"));
            return Ok(false);
        }
    };
    if m == M::ClockFirst {
        watch.started_at = Some(now());
    }
    watch.identity = Some(found);
    if m == M::SiblingsKept {
        watch.files.retain(|(s, _)| !s.is_empty());
        watch.files.insert(0, ("", found));
    } else {
        watch.files = vec![("", found)];
    }
    for suffix in SIBLINGS {
        let mut sibling = path.clone();
        sibling.extend_from_slice(suffix.as_bytes());
        match stat.stat(&sibling) {
            Ok(id) => {
                watch.files.retain(|(s, _)| *s != suffix);
                watch.files.push((suffix, id));
            }
            Err(Unstated::Failed(f)) if f.class == PyErr::Value => {
                return Err(Declined::Raised(f.class))
            }
            Err(_) => {}
        }
    }
    if m != M::ClockFirst {
        watch.started_at = Some(now());
    }
    Ok(true)
}

fn moved(run: &mut Run, m: M) -> Result<bool, Declined> {
    let mut stat = Bent {
        inner: &mut run.stat,
        m,
    };
    if m == M::NoClass {
        return run.watch.moved(&mut stat, &mut Classless(&mut run.logs));
    }
    let r = run.watch.moved(&mut stat, &mut run.logs)?;
    if m == M::SiblingsWatched && run.watch.identity.is_some() {
        let mut changed = r;
        for (suffix, id) in run.watch.files.clone().into_iter().skip(1) {
            let mut sibling = run.watch.path().to_vec();
            sibling.extend_from_slice(suffix.as_bytes());
            changed |= stat.stat(&sibling).map_or(true, |now| now != id);
        }
        return Ok(changed);
    }
    Ok(r)
}

fn rows(kind: &str) -> Vec<Value> {
    common::jsonl(FILE)
        .into_iter()
        .skip(1)
        .filter(|r| r["k"] == kind)
        .collect()
}

fn merge(mut base: Value, more: Value) -> Value {
    for (k, v) in more.as_object().expect("object") {
        base[k] = v.clone();
    }
    base
}

fn start_row(row: &Value, m: M) -> Value {
    let mut run = Run::new(row, 30.0);
    let times = row["times"].as_u64().expect("times");
    let windows = row["platform"] == "win32";
    let r: Vec<Value> = (0..times)
        .map(|_| {
            if windows {
                json!(false)
            } else {
                start(&mut run, m)
            }
        })
        .collect();
    merge(
        json!({"k": "start", "platform": row["platform"], "times": times, "stat": row["stat"], "r": r}),
        run.state(),
    )
}

fn moved_row(row: &Value, m: M) -> Value {
    let mut run = Run::new(row, 30.0);
    let started = if row["start"] == true {
        start(&mut run, m)
    } else {
        Value::Null
    };
    let ticks = row["ticks"].as_u64().expect("ticks");
    let r: Vec<Value> = (0..ticks)
        .map(|_| moved(&mut run, m).map_or_else(raised, |b| json!(b)))
        .collect();
    merge(
        json!({"k": "moved", "start": row["start"], "stat": row["stat"], "started": started,
               "ticks": ticks, "r": r}),
        run.state(),
    )
}

fn run_row(row: &Value, m: M) -> Value {
    let interval: f64 = row["interval"]
        .as_str()
        .expect("interval")
        .parse()
        .expect("float");
    let mut run = Run::new(row, interval);
    let started = start(&mut run, m);
    let waits: Vec<bool> = serde_json::from_value(row["waits"].clone()).expect("waits");
    let mut ticker = Waits {
        left: waits.clone(),
        intervals: Vec::new(),
    };
    let mut removed = 0;
    let end: Result<(), Declined> =
        if !matches!(m, M::CheckFirst | M::FailureEnds | M::SiblingsWatched) {
            let mut stat = Bent {
                inner: &mut run.stat,
                m,
            };
            let on_removed = || removed += 1;
            if m == M::NoClass {
                run.watch.run(
                    &mut stat,
                    &mut ticker,
                    &mut Classless(&mut run.logs),
                    on_removed,
                )
            } else {
                run.watch
                    .run(&mut stat, &mut ticker, &mut run.logs, on_removed)
            }
        } else {
            (|| {
                let mut first = m == M::CheckFirst;
                loop {
                    if !first && ticker.wait(interval) {
                        return Ok(());
                    }
                    first = false;
                    let logged = run.logs.len();
                    if !moved(&mut run, m)? {
                        if m == M::FailureEnds && run.logs.len() > logged {
                            return Ok(());
                        }
                        continue;
                    }
                    run.logs.push(cps(&format!(
                        "the store {} was removed or replaced; the daemon stops",
                        common::daemon_watch::WATCH
                    )));
                    removed += 1;
                    return Ok(());
                }
            })()
        };
    let end = end.map_or_else(|e| raised(e)["raised"].clone(), |()| json!("returned"));
    merge(
        json!({"k": "run", "stat": row["stat"], "waits": waits, "interval": row["interval"],
               "started": started, "intervals": ticker.intervals, "removed": removed, "end": end}),
        run.state(),
    )
}

fn answer(row: &Value, m: M) -> Value {
    match row["k"].as_str().expect("k") {
        "start" => start_row(row, m),
        "moved" => moved_row(row, m),
        _ => run_row(row, m),
    }
}

#[test]
fn the_port_answers_every_row_the_mutants_run_over() {
    let mut n = 0;
    for kind in ["start", "moved", "run"] {
        for row in rows(kind) {
            assert_eq!(answer(&row, M::Port), row, "{kind}");
            n += 1;
        }
    }
    assert!(n > 40, "{n} rows");
}

#[test]
fn every_mutant_of_the_watch_is_killed() {
    let all: Vec<Value> = ["start", "moved", "run"]
        .iter()
        .flat_map(|k| rows(k))
        .collect();
    for m in MUTANTS {
        let killed = all.iter().filter(|row| answer(row, m) != **row).count();
        assert!(killed > 0, "{m:?} answers as the reference on every row");
    }
}

#[test]
fn the_port_run_ends_on_the_ticker_alone() {
    // A ticker that reports the stop at once: the port stats nothing.
    struct Stopped(usize);
    impl Ticker for Stopped {
        fn wait(&mut self, _: f64) -> bool {
            self.0 += 1;
            true
        }
    }
    let row = json!({"stat": {"": [[1, 10], [9, 9]]}});
    let mut run = Run::new(&row, 30.0);
    assert_eq!(start(&mut run, M::Port), json!(true));
    let mut t = Stopped(0);
    let mut fired = false;
    run.watch
        .run(&mut run.stat, &mut t, &mut run.logs, || fired = true)
        .expect("ends");
    assert_eq!((t.0, fired, run.stat.stats.len()), (1, false, 3));
}
