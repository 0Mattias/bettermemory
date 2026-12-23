//! What a process with workers of its own needs of the tools: a store one
//! worker keeps and lends to its calls ([`WorkerStore`]), and the start
//! taken in steps, so that the run at open is made under the store's lock
//! with the words of `daemon._migrate_at_start`.
#![cfg(unix)]

use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::Duration;

use bettermemory_core::live::{Deps, LiveTools, WorkerStore};
use bettermemory_core::session::SessionRegistry;
use bettermemory_core::startup::{open_store, AtOpen, Log, OpenedStore};
use bettermemory_core::unicode::to_string;

const WAIT: Duration = Duration::from_secs(5);

struct Home {
    root: PathBuf,
    said: Arc<Mutex<Vec<String>>>,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Home {
    fn new() -> Home {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("bm-worker-{}-{n}", std::process::id());
        let root = std::env::temp_dir().canonicalize().unwrap().join(name);
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("home")).unwrap();
        Home {
            root,
            said: Arc::default(),
        }
    }

    /// The first step of a start, on this home. The environment is the
    /// process's, so one home is opened at a time.
    fn open(&self) -> OpenedStore {
        static ENVIRONMENT: Mutex<()> = Mutex::new(());
        let _held = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
        std::env::set_var("HOME", self.root.join("home"));
        for (name, folder) in [
            ("BETTERMEMORY_DIR", "mem"),
            ("BETTERMEMORY_KEYS_DIR", "keys"),
            ("BETTERMEMORY_STATE_DIR", "state"),
        ] {
            std::env::set_var(name, self.root.join(folder));
        }
        let said = Arc::clone(&self.said);
        let log: Log = Arc::new(move |level, logger, line| {
            let line = to_string(line).unwrap();
            said.lock()
                .unwrap()
                .push(format!("{level} {logger}: {line}"));
        });
        match open_store("0.0.0+test", &log, &mut |_| {}) {
            Ok(opened) => opened,
            Err(exit) => panic!("{:?}", to_string(&exit.stderr)),
        }
    }

    fn tools(&self) -> Arc<LiveTools> {
        let started = self.open().serve(Arc::new(SessionRegistry::default()));
        Arc::new(started.unwrap_or_else(|_| panic!("the tools bind")).tools)
    }

    /// The membership lines logged since the last call, the root as `@`.
    fn said(&self) -> Vec<String> {
        let root = self.root.to_str().unwrap();
        let said = std::mem::take(&mut *self.said.lock().unwrap());
        said.iter()
            .filter(|l| l.contains("membership"))
            .map(|l| l.replace(root, "@"))
            .collect()
    }
}

/// `body` over the store the next call on this thread runs on.
fn on<T>(tools: &LiveTools, body: impl FnOnce(&rusqlite::Connection) -> T) -> T {
    let run = |deps: &Deps, _: &_| Ok(deps.store.binding.with_connection(body));
    tools.with_deps(run).unwrap_or_else(|e| panic!("{e:?}"))
}

/// Marks the connection: a temporary table is its connection's own.
fn mark(tools: &LiveTools) {
    on(tools, |c| c.execute_batch("CREATE TEMP TABLE marked (x)")).unwrap();
}

fn marked(tools: &LiveTools) -> bool {
    on(tools, |c| c.prepare("SELECT x FROM temp.marked").is_ok())
}

#[test]
fn a_call_runs_on_the_store_its_worker_lends_and_on_no_other() {
    let home = Home::new();
    let tools = home.tools();
    let mut mine = tools.worker_store(WAIT).unwrap();
    let mut other = tools.worker_store(WAIT).unwrap();
    mine.lend(|| mark(&tools)).unwrap();
    assert!(mine.lend(|| marked(&tools)).unwrap());
    assert!(!other.lend(|| marked(&tools)).unwrap());
    assert!(!marked(&tools), "the pool's own store");
    // Lent on this thread, not on another.
    let elsewhere = mine
        .lend(|| std::thread::scope(|s| s.spawn(|| marked(&tools)).join().unwrap()))
        .unwrap();
    assert!(!elsewhere);
    // An inner lending ends with the outer one's store in place.
    let seen = mine
        .lend(|| {
            let inner = other.lend(|| marked(&tools)).unwrap();
            (inner, marked(&tools))
        })
        .unwrap();
    assert_eq!(seen, (false, true));
}

#[test]
fn a_store_lent_to_one_file_s_tools_is_not_another_s() {
    let (here, there) = (Home::new(), Home::new());
    let (tools, others) = (here.tools(), there.tools());
    let mut store = tools.worker_store(WAIT).unwrap();
    assert_eq!(store.path(), here.root.join("mem/memory.sqlite"));
    let file = |c: &rusqlite::Connection| c.path().unwrap().to_owned();
    let (a, b) = store
        .lend(|| (on(&tools, file), on(&others, file)))
        .unwrap();
    assert!(a.starts_with(here.root.to_str().unwrap()), "{a}");
    assert!(b.starts_with(there.root.to_str().unwrap()), "{b}");
}

#[test]
fn a_panicking_call_loses_the_store_and_the_next_lending_opens_one() {
    let home = Home::new();
    let tools = home.tools();
    let mut store = tools.worker_store(WAIT).unwrap();
    store.lend(|| mark(&tools)).unwrap();
    let panicked = catch_unwind(AssertUnwindSafe(|| {
        store.lend(|| on(&tools, |_| -> () { panic!("the body") }))
    }));
    assert!(panicked.is_err());
    assert!(!marked(&tools), "nothing stays lent");
    assert!(!store.in_transaction());
    assert!(!store.lend(|| marked(&tools)).unwrap());
    // A panic between two calls loses nothing.
    store.lend(|| mark(&tools)).unwrap();
    let panicked = catch_unwind(AssertUnwindSafe(|| store.lend(|| panic!("between"))));
    assert!(panicked.is_err());
    assert!(store.lend(|| marked(&tools)).unwrap());
}

#[test]
fn a_transaction_a_call_left_open_shows_on_the_worker_s_store() {
    let home = Home::new();
    let tools = home.tools();
    let mut store = tools.worker_store(WAIT).unwrap();
    assert!(!store.in_transaction());
    let run = |sql: &'static str| move |c: &rusqlite::Connection| c.execute_batch(sql).unwrap();
    store.lend(|| on(&tools, run("BEGIN"))).unwrap();
    assert!(store.in_transaction());
    store.lend(|| on(&tools, run("ROLLBACK"))).unwrap();
    assert!(!store.in_transaction());
}

#[test]
fn an_interrupt_stops_the_call_that_runs() {
    let home = Home::new();
    let tools = home.tools();
    let mut store = tools.worker_store(WAIT).unwrap();
    let interrupt = store.interrupter();
    let (started, running) = mpsc::channel();
    let (ended, done) = mpsc::channel::<()>();
    let stopped = std::thread::scope(|s| {
        s.spawn(move || {
            running.recv().unwrap();
            // Again until the statement ended: the first may come before it.
            while done.recv_timeout(Duration::from_millis(5)).is_err() {
                interrupt();
            }
        });
        let endless = "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n) \
                       SELECT count(*) FROM n";
        let out = store.lend(|| {
            on(&tools, |c| {
                started.send(()).unwrap();
                c.query_row(endless, [], |r| r.get::<_, i64>(0))
            })
        });
        ended.send(()).unwrap();
        out.unwrap()
    });
    let code = stopped.unwrap_err().sqlite_error_code();
    assert_eq!(code, Some(rusqlite::ErrorCode::OperationInterrupted));
}

#[test]
fn a_worker_s_store_is_sent_to_its_thread() {
    fn sent<T: Send>() {}
    sent::<WorkerStore>();
}

#[test]
fn the_run_at_open_speaks_as_the_start_it_belongs_to() {
    let home = Home::new();
    let at = |at| home.open().run_at_open(at).map(drop).is_ok();
    // A store with nothing to do says nothing.
    assert!(at(AtOpen::Daemon) && at(AtOpen::Serve));
    assert_eq!(home.said(), [""; 0]);
    // The state folder is a file: no machine id.
    fs::remove_dir_all(home.root.join("state")).unwrap();
    fs::write(home.root.join("state"), "").unwrap();
    assert!(at(AtOpen::Daemon) && at(AtOpen::Serve));
    let said = home.said();
    let [daemon, serve] = &said[..] else {
        panic!("{said:?}");
    };
    let store = "@/mem/memory.sqlite";
    let start = format!("membership migration not run for {store}: no machine id (");
    assert!(
        daemon.starts_with(&format!("WARNING bettermemory.daemon: {start}")),
        "{daemon}"
    );
    assert!(
        daemon.ends_with("); the next start tries again"),
        "{daemon}"
    );
    assert!(
        serve.starts_with(&format!("WARNING bettermemory: {start}")),
        "{serve}"
    );
    assert!(serve.ends_with("); the next open tries again"), "{serve}");
}

#[test]
fn nothing_is_run_before_the_step_is_taken() {
    let home = Home::new();
    fs::write(home.root.join("state"), "").unwrap();
    let opened = home.open();
    assert_eq!(opened.store_path, home.root.join("mem/memory.sqlite"));
    assert_eq!(home.said(), [""; 0]);
    assert!(opened.run_at_open(AtOpen::Daemon).is_ok());
    assert_eq!(home.said().len(), 1);
}
