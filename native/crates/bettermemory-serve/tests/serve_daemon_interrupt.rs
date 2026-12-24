//! The daemon's pools over the tools' store: each worker keeps a store of
//! the tools' file and lends it to the calls it runs, so the stop's
//! interrupt (`_finish_pools`) reaches the connection of the call that
//! still runs, one opened anew after an earlier call's panic included.

#![cfg(unix)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use bettermemory_core::daemon_workers::{
    Connection, Failed, Opener, Workers, WorkersLog, HOOK_BUSY_TIMEOUT_SECONDS,
    TOOL_BUSY_TIMEOUT_SECONDS,
};
use bettermemory_core::live::{Deps, LiveTools};
use bettermemory_core::session::SessionRegistry;
use bettermemory_core::startup::{open_store, Log};
use bettermemory_serve::daemon::{ToolsOpener, WorkerConn};

const ENDLESS: &str = "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n) \
                       SELECT count(*) FROM n";

/// A scratch home, store and state folder, removed at the end.
struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn tools() -> (Home, Arc<LiveTools>) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    static ENVIRONMENT: Mutex<()> = Mutex::new(());
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!("bm-serve-interrupt-{}-{n}", std::process::id());
    let root = std::env::temp_dir().canonicalize().unwrap().join(name);
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("home")).unwrap();
    let home = Home(root.clone());
    let _held = ENVIRONMENT.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("HOME", root.join("home"));
    for (name, folder) in [
        ("BETTERMEMORY_DIR", "mem"),
        ("BETTERMEMORY_KEYS_DIR", "keys"),
        ("BETTERMEMORY_STATE_DIR", "state"),
    ] {
        std::env::set_var(name, root.join(folder));
    }
    let log: Log = Arc::new(|_, _, _| {});
    let Ok(opened) = open_store("0.0.0+test", &log, &mut |_| {}) else {
        panic!("the store opens");
    };
    let Ok(started) = opened.serve(Arc::new(SessionRegistry::default())) else {
        panic!("the tools bind");
    };
    (home, Arc::new(started.tools))
}

#[derive(Default)]
struct Said(Mutex<Vec<String>>);

impl WorkersLog for Said {
    fn warning(&self, text: &str) {
        self.0.lock().unwrap().push(text.to_owned());
    }
}

/// The first statement a worker's call runs, on the store the worker
/// lent it: `panic` panics inside the call, else the endless query runs
/// after `started` hears of it and answers SQLite's error code.
fn call(tools: &LiveTools, started: Option<mpsc::Sender<()>>) -> String {
    let run = |deps: &Deps, _: &_| {
        Ok(deps.store.binding.with_connection(|c| {
            let Some(started) = started else {
                panic!("the body");
            };
            started.send(()).unwrap();
            let out = c.query_row(ENDLESS, [], |r| r.get::<_, i64>(0));
            format!("{:?}", out.map_err(|e| e.sqlite_error_code()))
        }))
    };
    tools.with_deps(run).unwrap_or_else(|e| panic!("{e:?}"))
}

fn pool(tools: &Arc<LiveTools>, said: &Arc<Said>) -> Workers<ToolsOpener> {
    let opener = ToolsOpener {
        tools: Arc::clone(tools),
    };
    Workers::new(
        opener,
        1,
        "tool",
        TOOL_BUSY_TIMEOUT_SECONDS,
        Arc::clone(said) as _,
    )
}

/// A long call on the pool's one worker, then the pool's close: what the
/// call answered.
fn interrupted(tools: &Arc<LiveTools>, workers: &Workers<ToolsOpener>) -> String {
    let (started, running) = mpsc::channel();
    let on = Arc::clone(tools);
    let pending = workers
        .run(move |conn: &mut WorkerConn| conn.lend(|| call(&on, Some(started))).unwrap())
        .unwrap();
    running.recv_timeout(Duration::from_secs(30)).unwrap();
    // The close interrupts until the job ends; one that never reaches the
    // call leaves it running, which the wait's bound reports.
    let closing = workers.clone();
    let closer = std::thread::spawn(move || closing.close(0.0));
    let answer = match pending.wait_timeout(Duration::from_secs(30)) {
        Some(Ok(answer)) => answer,
        Some(Err(_)) => panic!("the call failed"),
        None => panic!("the interrupt did not reach the call"),
    };
    closer.join().unwrap();
    answer
}

const STOPPED: &str = "Err(Some(OperationInterrupted))";

#[test]
fn the_stop_s_interrupt_reaches_the_call_that_runs() {
    let (_home, tools) = tools();
    let said = Arc::new(Said::default());
    let workers = pool(&tools, &said);
    assert_eq!(interrupted(&tools, &workers), STOPPED);
    let said = said.0.lock().unwrap();
    assert_eq!(
        said[..],
        ["1 of the daemon's workers still run a job after the stop's 10 s; interrupting them"]
    );
}

#[test]
fn after_a_call_s_panic_the_interrupt_reaches_the_store_opened_anew() {
    let (_home, tools) = tools();
    let said = Arc::new(Said::default());
    let workers = pool(&tools, &said);
    let on = Arc::clone(&tools);
    let panicked = workers
        .run(move |conn: &mut WorkerConn| conn.lend(|| call(&on, None)).unwrap())
        .unwrap()
        .wait();
    assert!(matches!(panicked, Err(Failed::Raised(_))));
    assert_eq!(interrupted(&tools, &workers), STOPPED);
}

#[test]
fn a_worker_s_store_is_the_tools_file_and_shows_a_call_s_transaction() {
    let (home, tools) = tools();
    let opener = ToolsOpener {
        tools: Arc::clone(&tools),
    };
    let mut conn = opener.reopen(HOOK_BUSY_TIMEOUT_SECONDS).unwrap();
    assert_eq!(
        Connection::path(&conn),
        home.0.join("mem/memory.sqlite").display().to_string()
    );
    assert_eq!(conn.path(), home.0.join("mem/memory.sqlite"));
    let sql = |sql: &'static str| {
        let on = Arc::clone(&tools);
        move || {
            on.with_deps(|deps: &Deps, _: &_| {
                deps.store
                    .binding
                    .with_connection(|c| c.execute_batch(sql).unwrap());
                Ok(())
            })
            .unwrap()
        }
    };
    assert!(!conn.in_transaction());
    conn.lend(sql("BEGIN")).unwrap();
    assert!(conn.in_transaction());
    conn.lend(sql("ROLLBACK")).unwrap();
    assert!(!conn.in_transaction());
    // An interrupt with no call running does nothing.
    (conn.interrupter())();
    conn.lend(sql("SELECT 1")).unwrap();
    conn.close();
}
