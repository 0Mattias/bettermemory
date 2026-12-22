//! Every case of `daemon_workers.jsonl` against `daemon_workers`: the
//! pools over a stand-in store, their stop, the interrupts after it, the
//! stop's wait and the app's lifespan.

mod common;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bettermemory_core::daemon_workers::{
    close_pools_within, wait_for_workers, Failed, Interrupted, Lifespan, Outcome, Pending, Pool,
    Refused, Workers, WorkersLog, GRACEFUL_SHUTDOWN_SECONDS, HOOK_BUSY_TIMEOUT_SECONDS,
    HOOK_WORKERS, INTERRUPT_EVERY_SECONDS, TOOL_BUSY_TIMEOUT_SECONDS, TOOL_WORKERS,
    WORKERS_CLOSE_SECONDS,
};
use bettermemory_core::float_repr::repr;
use common::daemon_workers::{quiet_panics, Book, Fake, Held, Logs};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "daemon_workers.jsonl";

type P = Workers<Fake>;

fn pool(book: &Arc<Book>, count: usize, name: &str, busy: f64, logs: &Arc<Logs>) -> P {
    let log: Arc<dyn WorkersLog> = logs.clone();
    Workers::new(Fake(Arc::clone(book)), count, name, busy, log)
}

fn answer(outcome: Outcome<String, String>) -> Value {
    match outcome {
        Ok(v) => json!(v),
        Err(Failed::Raised(_)) => json!({"raised": "body"}),
        Err(Failed::Open(_)) => json!({"raised": "open"}),
        Err(Failed::Cancelled) => json!("cancelled"),
        Err(Failed::Dropped) => json!("dropped"),
    }
}

fn texts(v: &Value) -> Vec<String> {
    v.as_array()
        .expect("array")
        .iter()
        .map(|s| s.as_str().expect("text").to_owned())
        .collect()
}

fn body(kind: &str, i: usize) -> impl FnOnce(&mut Held) -> String + Send + 'static {
    let kind = kind.to_owned();
    move |held: &mut Held| {
        held.book.add(format!("body {i} {}", held.name));
        if kind == "leave_tx" || kind == "raise_tx" {
            held.tx = true;
        }
        if kind == "leave_batch" {
            held.batch = true;
        }
        if kind == "raise" || kind == "raise_tx" {
            panic!("boom");
        }
        format!("ok {}", held.name)
    }
}

fn submit(pool: &P, kind: &str, i: usize) -> Pending<String, String> {
    if kind == "coroutine" {
        return pool
            .run_coroutine(move |held: &mut Held| {
                held.book.add(format!("body {i} {}", held.name));
                let name = held.name.clone();
                async move { format!("co {name}") }
            })
            .expect("runs");
    }
    pool.run(body(kind, i)).expect("runs")
}

fn alive(pools: &[&P]) -> Value {
    let mut out = Vec::new();
    for p in pools {
        let living = p.living();
        for i in 0..p.thread_names().len() {
            out.push(json!(living.contains(&i)));
        }
    }
    json!(out)
}

fn jobs_row(row: &Value) -> Value {
    let name = row["name"].as_str().expect("name");
    let busy: f64 = row["busy"].as_str().expect("busy").parse().expect("float");
    let script = texts(&row["reopen"]);
    let book = Book::new(&script.iter().map(String::as_str).collect::<Vec<_>>());
    let logs = Arc::new(Logs::default());
    let p = pool(&book, 1, name, busy, &logs);
    let jobs = texts(&row["jobs"]);
    let results: Vec<Value> = jobs
        .iter()
        .enumerate()
        .map(|(i, kind)| answer(submit(&p, kind, i).wait()))
        .collect();
    let threads = p.thread_names();
    p.close(WORKERS_CLOSE_SECONDS);
    let residues = logs.residues.lock().unwrap().clone();
    json!({"k": "jobs", "name": name, "busy": row["busy"], "reopen": row["reopen"],
           "jobs": row["jobs"], "results": results, "events": book.events(),
           "residues": residues, "threads": threads, "logs": logs.texts()})
}

fn many_row(row: &Value) -> Value {
    let count = row["count"].as_u64().expect("count") as usize;
    let jobs = row["jobs"].as_u64().expect("jobs") as usize;
    let book = Book::new(&[]);
    let logs = Arc::new(Logs::default());
    let p = pool(&book, count, "tool", 2.5, &logs);
    let pending: Vec<_> = (0..jobs)
        .map(|_| p.run(|_: &mut Held| "ok".to_owned()).expect("runs"))
        .collect();
    let results: Vec<Value> = pending.into_iter().map(|w| answer(w.wait())).collect();
    let threads = p.thread_names();
    p.close(WORKERS_CLOSE_SECONDS);
    let opened = book.opened.load(std::sync::atomic::Ordering::SeqCst);
    let closed = book.closed.load(std::sync::atomic::Ordering::SeqCst);
    json!({"k": "many", "count": count, "jobs": jobs, "results": results,
           "opened_at_most_count": opened <= count, "each_closed": opened == closed,
           "alive": alive(&[&p]), "threads": threads, "logs": logs.texts()})
}

fn cancel_row() -> Value {
    let book = Book::new(&[]);
    let logs = Arc::new(Logs::default());
    let p = pool(&book, 1, "hook", 2.5, &logs);
    let (release, gate) = mpsc::channel::<()>();
    let first = p
        .run(move |held: &mut Held| {
            held.book.add(format!("body 0 {}", held.name));
            gate.recv_timeout(Duration::from_secs(30))
                .expect("released");
            format!("ok {}", held.name)
        })
        .expect("runs");
    book.wait_for("body 0");
    let second = submit(&p, "ok", 1);
    assert!(second.cancel());
    let third = submit(&p, "ok", 2);
    release.send(()).expect("sent");
    let results = vec![
        answer(first.wait()),
        answer(second.wait()),
        answer(third.wait()),
    ];
    p.close(WORKERS_CLOSE_SECONDS);
    json!({"k": "cancel", "results": results, "events": book.events(), "logs": logs.texts()})
}

fn refused(r: Result<Pending<String, String>, Refused>) -> Value {
    match r {
        Err(Refused::Stopped(text)) => json!({"refused": text}),
        Err(other) => panic!("refused otherwise: {other:?}"),
        Ok(_) => panic!("ran after stop"),
    }
}

fn stopped_row(row: &Value) -> Value {
    let before = row["before"].as_bool().expect("before");
    let book = Book::new(&[]);
    let logs = Arc::new(Logs::default());
    let p = pool(&book, 1, "hook", 2.5, &logs);
    let mut results = Vec::new();
    if before {
        results.push(answer(submit(&p, "ok", 0).wait()));
    }
    Pool::stop(&p);
    Pool::stop(&p);
    results.push(refused(p.run(body("ok", 1))));
    Pool::join(&p, Instant::now() + Duration::from_secs(30));
    p.finish();
    json!({"k": "stopped", "before": before, "results": results, "events": book.events(),
           "alive": alive(&[&p]), "logs": logs.texts()})
}

fn race_row(row: &Value, differences: &Value) -> Value {
    // The port takes the start check and the put under one lock, so a
    // stop cannot land between them: a run after the stop is refused.
    assert_eq!(row["id"], "D1");
    assert!(differences.as_array().expect("list").contains(&json!("D1")));
    assert_eq!(row["reference"]["hung"], true);
    let book = Book::new(&[]);
    let logs = Arc::new(Logs::default());
    let p = pool(&book, 1, "hook", 2.5, &logs);
    Pool::stop(&p);
    let mut difference = refused(p.run(body("ok", 0)));
    p.close(WORKERS_CLOSE_SECONDS);
    difference["events"] = json!(book.events());
    json!({"k": "race", "id": "D1", "reference": row["reference"], "difference": difference})
}

fn stuck_body(rounds: u32) -> impl FnOnce(&mut Held) -> String + Send + 'static {
    move |held: &mut Held| {
        held.book.add(format!("body 0 {}", held.name));
        held.interrupts.wait(rounds);
        held.book.add("end 0".into());
        panic!("interrupted");
    }
}

fn stuck_row(row: &Value) -> Value {
    let pools = row["pools"].as_u64().expect("pools") as usize;
    let rounds = row["rounds"].as_u64().expect("rounds") as u32;
    let logs = Arc::new(Logs::default());
    let books: Vec<Arc<Book>> = (0..pools).map(|_| Book::new(&[])).collect();
    let stuck: Vec<P> = books
        .iter()
        .enumerate()
        .map(|(n, b)| pool(b, 1, &format!("p{n}"), 2.5, &logs))
        .collect();
    let extra: Vec<Arc<Book>> = if pools > 1 {
        vec![Book::new(&[]), Book::new(&[])]
    } else {
        Vec::new()
    };
    let idle: Vec<P> = extra
        .iter()
        .enumerate()
        .map(|(n, b)| pool(b, 1, &format!("x{n}"), 2.5, &logs))
        .collect();
    let pending: Vec<_> = stuck
        .iter()
        .map(|p| p.run(stuck_body(rounds)).expect("runs"))
        .collect();
    for book in &books {
        book.wait_for("body 0");
    }
    if let Some(first) = idle.first() {
        answer(submit(first, "ok", 0).wait());
        Pool::stop(first);
        Pool::join(first, Instant::now() + Duration::from_secs(30));
    }
    if pools == 1 {
        stuck[0].close(0.0);
    } else {
        let all: Vec<&dyn Pool> = stuck
            .iter()
            .chain(idle.iter())
            .map(|p| p as &dyn Pool)
            .collect();
        close_pools_within(&all, 0.0, logs.as_ref());
    }
    let results: Vec<Value> = pending.into_iter().map(|w| answer(w.wait())).collect();
    let every: Vec<&P> = stuck.iter().chain(idle.iter()).collect();
    let all_books: Vec<Vec<String>> = books
        .iter()
        .chain(extra.iter())
        .map(|b| b.events())
        .collect();
    json!({"k": "stuck", "pools": pools, "rounds": rounds, "results": results,
           "books": all_books, "alive": alive(&every), "logs": logs.texts()})
}

fn idle_row() -> Value {
    let book = Book::new(&[]);
    let logs = Arc::new(Logs::default());
    let p = pool(&book, 1, "hook", 2.5, &logs);
    submit(&p, "ok", 0).wait().expect("ok");
    for worker in 0..p.thread_names().len() {
        p.interrupt(worker);
    }
    p.close(WORKERS_CLOSE_SECONDS);
    json!({"k": "idle", "events": book.events(), "logs": logs.texts()})
}

fn wait_row(row: &Value) -> Value {
    let raises = row["raises"].as_u64().expect("raises") as usize;
    let logs = Logs::default();
    let mut calls = 0;
    wait_for_workers(
        || {
            calls += 1;
            if calls <= raises {
                Err(Interrupted)
            } else {
                Ok(())
            }
        },
        &logs,
    );
    json!({"k": "wait", "raises": raises, "calls": calls, "logs": logs.texts()})
}

fn lifespan_row(row: &Value) -> Value {
    let raised = row["raised"].as_bool().expect("raised");
    let logs = Arc::new(Logs::default());
    let books = [Book::new(&[]), Book::new(&[])];
    let hooks = pool(&books[0], 1, "hook", 2.5, &logs);
    let tools = pool(&books[1], 1, "tool", 2.5, &logs);
    let log: Arc<dyn WorkersLog> = logs.clone();
    let life = Lifespan {
        pools: vec![Arc::new(hooks.clone()), Arc::new(tools.clone())],
        log,
    };
    submit(&hooks, "ok", 0).wait().expect("ok");
    submit(&tools, "ok", 0).wait().expect("ok");
    let ran = catch_unwind(AssertUnwindSafe(|| {
        life.run(|| {
            if raised {
                panic!("served");
            }
        })
    }));
    let end = if ran.is_ok() {
        "returned"
    } else {
        "ValueError"
    };
    let after_close: Vec<Vec<String>> = books.iter().map(|b| b.events()).collect();
    life.close_workers();
    life.finish_workers();
    let refused = match hooks.run(body("ok", 1)) {
        Err(Refused::Stopped(text)) => json!(text),
        Err(other) => panic!("{other:?}"),
        Ok(_) => json!("ran"),
    };
    json!({"k": "lifespan", "raised": raised, "end": end, "after_close": after_close,
           "books": books.iter().map(|b| b.events()).collect::<Vec<_>>(),
           "alive": alive(&[&hooks, &tools]), "refused": refused, "logs": logs.texts()})
}

#[test]
fn daemon_workers_every_case() {
    quiet_panics();
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    assert_eq!(header["hook_workers"], json!(HOOK_WORKERS));
    assert_eq!(header["tool_workers"], json!(TOOL_WORKERS));
    assert_eq!(
        header["graceful_shutdown_seconds"],
        json!(GRACEFUL_SHUTDOWN_SECONDS)
    );
    assert_eq!(
        header["workers_close_seconds"],
        json!(repr(WORKERS_CLOSE_SECONDS))
    );
    assert_eq!(header["close_timeout"], json!(repr(WORKERS_CLOSE_SECONDS)));
    assert_eq!(
        header["interrupt_every_seconds"],
        json!(repr(INTERRUPT_EVERY_SECONDS))
    );
    assert_eq!(
        header["hook_busy_timeout_seconds"],
        json!(repr(HOOK_BUSY_TIMEOUT_SECONDS))
    );
    assert_eq!(
        header["tool_busy_timeout_seconds"],
        json!(repr(TOOL_BUSY_TIMEOUT_SECONDS))
    );
    assert_eq!(header["default_count"], json!(HOOK_WORKERS));
    assert_eq!(header["default_name"], "hook");
    assert_eq!(
        header["default_busy_timeout"],
        json!(repr(HOOK_BUSY_TIMEOUT_SECONDS))
    );
    let rows = &lines[1..];
    assert!(!rows.is_empty());
    let mut ledger = Ledger::new("daemon_workers_every_case", FILE);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{FILE} case {i}"), || {
            let got = match row["k"].as_str().expect("k") {
                "jobs" => jobs_row(row),
                "many" => many_row(row),
                "cancel" => cancel_row(),
                "stopped" => stopped_row(row),
                "race" => race_row(row, &header["stated_differences"]),
                "stuck" => stuck_row(row),
                "idle" => idle_row(),
                "wait" => wait_row(row),
                "lifespan" => lifespan_row(row),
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
