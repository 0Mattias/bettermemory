//! The stand-in store of `daemon_workers.jsonl`'s rows: an [`Opener`]
//! answering a reopen script, connections that record their events, and a
//! log that records warnings and residues.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, Once};
use std::time::{Duration, Instant};

use bettermemory_core::daemon_workers::{Connection, Interrupter, Opener, WorkersLog};
use bettermemory_core::float_repr::repr;

pub const PATH: &str = "/srv/bm/store.db";

/// Panics the bodies raise on purpose, kept off stderr.
pub const QUIET: [&str; 3] = ["boom", "interrupted", "served"];

pub fn quiet_panics() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let text = info
                .payload()
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str));
            if !text.is_some_and(|t| QUIET.contains(&t)) {
                default(info);
            }
        }));
    });
}

/// A pool's stand-in store: the reopen script and the events.
#[derive(Default)]
pub struct Book {
    pub events: Mutex<Vec<String>>,
    pub script: Mutex<VecDeque<String>>,
    pub opened: AtomicUsize,
    pub closed: AtomicUsize,
    /// Whether an interrupt is recorded every time, not only its first.
    pub every_interrupt: bool,
}

impl Book {
    pub fn new(script: &[&str]) -> Arc<Book> {
        Arc::new(Book {
            script: Mutex::new(script.iter().map(|s| s.to_string()).collect()),
            ..Book::default()
        })
    }

    pub fn add(&self, event: String) {
        let mut events = self.events.lock().unwrap();
        if !self.every_interrupt && event.starts_with("interrupt ") && events.contains(&event) {
            return;
        }
        events.push(event);
    }

    pub fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }

    /// Waits (bounded) until an event starting with `prefix` is recorded.
    pub fn wait_for(&self, prefix: &str) {
        let until = Instant::now() + Duration::from_secs(30);
        while !self.events().iter().any(|e| e.starts_with(prefix)) {
            assert!(Instant::now() < until, "no event {prefix}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

pub struct Fake(pub Arc<Book>);

#[derive(Default)]
pub struct Interrupts {
    pub count: Mutex<u32>,
    pub changed: Condvar,
}

impl Interrupts {
    /// Waits (bounded) until interrupted `rounds` times.
    pub fn wait(&self, rounds: u32) {
        let mut count = self.count.lock().unwrap();
        let until = Instant::now() + Duration::from_secs(30);
        while *count < rounds {
            let left = until.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "never interrupted");
            count = self.changed.wait_timeout(count, left).unwrap().0;
        }
    }
}

pub struct Held {
    pub book: Arc<Book>,
    pub name: String,
    pub tx: bool,
    pub batch: bool,
    pub interrupts: Arc<Interrupts>,
}

impl Opener for Fake {
    type Conn = Held;
    type Error = String;

    fn reopen(&self, busy_timeout: f64) -> Result<Held, String> {
        let answer = self.0.script.lock().unwrap().pop_front();
        if answer.as_deref() == Some("fail") {
            self.0.add("open failed".into());
            return Err("unable to open database file".into());
        }
        let n = self.0.opened.fetch_add(1, Ordering::SeqCst) + 1;
        let name = format!("c{n}");
        self.0.add(format!("open {name} {}", repr(busy_timeout)));
        Ok(Held {
            book: Arc::clone(&self.0),
            name,
            tx: false,
            batch: false,
            interrupts: Arc::default(),
        })
    }
}

impl Connection for Held {
    fn in_transaction(&self) -> bool {
        self.tx || self.batch
    }

    fn path(&self) -> String {
        PATH.into()
    }

    fn interrupter(&self) -> Interrupter {
        let book = Arc::clone(&self.book);
        let name = self.name.clone();
        let interrupts = Arc::clone(&self.interrupts);
        Arc::new(move || {
            book.add(format!("interrupt {name}"));
            *interrupts.count.lock().unwrap() += 1;
            interrupts.changed.notify_all();
        })
    }

    fn close(self) {
        self.book.closed.fetch_add(1, Ordering::SeqCst);
        self.book.add(format!("close {}", self.name));
    }
}

/// The daemon's log: warnings as `WARNING <text>`, residues as pairs.
#[derive(Default)]
pub struct Logs {
    pub texts: Mutex<Vec<String>>,
    pub residues: Mutex<Vec<[String; 2]>>,
}

impl Logs {
    pub fn texts(&self) -> Vec<String> {
        self.texts.lock().unwrap().clone()
    }
}

impl WorkersLog for Logs {
    fn warning(&self, text: &str) {
        self.texts.lock().unwrap().push(format!("WARNING {text}"));
    }

    fn residue(&self, connection: &str, then: &str) {
        self.residues
            .lock()
            .unwrap()
            .push([connection.to_owned(), then.to_owned()]);
    }
}
