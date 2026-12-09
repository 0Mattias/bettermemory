//! Hostile input for `location_host`: very large git output through the
//! host's runner, a long stderr line, the most ids `independent` hands
//! git, many threads capturing at once past the cache's cap, and a
//! capture that panics. No panic escapes, no lock is left poisoned, and
//! time grows as the reference's does.

mod common;
mod timing;

use std::sync::Mutex;

use bettermemory_core::capture::{Capture, State};
use bettermemory_core::gitsystem::ask::Env;
use bettermemory_core::location_cache::{
    self as lc, Asked, Cache, CwdPart, Effects, Signature, CACHE_CAP,
};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::repository_history::{git, RepositoryHistory, INDEPENDENT_MAX};
use bettermemory_core::unicode::cps;
use common::location_host::with_host;
use common::repository_history::factory;
use serde_json::{json, Value};

fn env() -> Env {
    vec![(cps("PATH"), cps("/usr/bin"))]
}

fn row(sp: Vec<Value>) -> Value {
    json!({ "sp": sp, "clock": [] })
}

fn out_of(n: usize) -> Value {
    row(vec![json!(["ok", 0, common::hex(&vec![b'x'; n]), ""])])
}

fn read(r: &Value) -> usize {
    let args = vec!["cat-file".to_owned(), "commit".to_owned(), "ab".repeat(20)];
    let (got, _) = with_host(r, &env(), |run| git(run, "C", &args, None));
    got.unwrap().unwrap().len()
}

#[test]
fn large_output_grows_linearly() {
    let small = out_of(1 << 20);
    let large = out_of(10 << 20);
    timing::grows_within(
        "git: 1 MiB and 10 MiB of stdout through the host's runner",
        timing::TENFOLD,
        &mut || timing::once(|| read(&small)),
        &mut || timing::once(|| read(&large)),
    );
    assert_eq!(read(&large), 10 << 20);
}

#[test]
fn a_long_broken_stderr_logs_one_line() {
    let mut err = vec![0xffu8; 1 << 20];
    err.extend(b"\r\n".repeat(50_000));
    let r = row(vec![json!(["ok", 128, "", common::hex(&err)])]);
    let args = vec!["cat-file".to_owned(), "commit".to_owned(), "ab".repeat(20)];
    let (got, left) = with_host(&r, &env(), |run| git(run, "C", &args, None));
    assert_eq!(got, Ok(None));
    let log = left.log.as_array().unwrap();
    assert_eq!(log.len(), 1);
    let line = log[0][1].as_str().unwrap();
    assert!(line.starts_with("git cat-file exited 128 in C: \u{fffd}"));
    assert_eq!(line.chars().filter(|&c| c == '\u{fffd}').count(), 1 << 20);
}

#[test]
fn the_most_ids_independent_hands_git() {
    let ids: Vec<String> = (0..INDEPENDENT_MAX).map(|i| format!("{i:040x}")).collect();
    let reply: String = ids
        .iter()
        .map(|i| format!("{i}\n"))
        .collect::<String>()
        .repeat(50);
    let r = row(vec![json!(["ok", 0, common::hex(reply.as_bytes()), ""])]);
    let case = json!({"r": {"c": false}});
    let (got, left) = with_host(&r, &env(), |run| {
        RepositoryHistory::new("C", factory(&case), run).independent(&ids)
    });
    assert_eq!(got.unwrap().map(|v| v.len()), Some(INDEPENDENT_MAX));
    let argv = left.spawn[0][0].as_array().unwrap().len();
    assert!(argv > INDEPENDENT_MAX);
    let more: Vec<String> = (0..=INDEPENDENT_MAX).map(|i| format!("{i:040x}")).collect();
    let (got, left) = with_host(&row(vec![]), &env(), |run| {
        RepositoryHistory::new("C", factory(&case), run).independent(&more)
    });
    assert_eq!(got, Ok(None));
    assert_eq!(left.spawn, json!([]));
}

fn capture_at(cache: &Mutex<Cache>, cwd: &[u8], explode: bool) -> Option<Capture> {
    let label = cwd.to_vec();
    let mut sig = |_: &[u8]| {
        Ok(Some(Signature::Outside {
            cwd: CwdPart {
                path: label.clone(),
                id: Some((u64::MAX, u64::MAX)),
            },
            project: None,
        }))
    };
    let mut clocks = || (1.0, 1.0);
    let mut unchanged = |_: &Capture| Ok(true);
    let mut uncached = |at: &[u8], _: bool, _: f64, _: bool| {
        assert!(!explode, "a capture that panics");
        Ok(Capture::new(
            cps(&String::from_utf8_lossy(at)),
            State::Outside,
        ))
    };
    let mut record = |_: &PyStr, _: &PyStr| Ok("kept".to_owned());
    let mut fx = Effects {
        signature: &mut sig,
        clocks: &mut clocks,
        config_unchanged: &mut unchanged,
        uncached: &mut uncached,
        record_working_tree: &mut record,
    };
    lc::capture(cache, &mut fx, cwd, Asked::new(false)).ok()
}

#[test]
fn many_threads_past_the_cap_and_a_panic() {
    let cache = Mutex::new(Cache::default());
    std::thread::scope(|s| {
        for t in 0..8 {
            let cache = &cache;
            s.spawn(move || {
                for i in 0..200 {
                    let cwd = format!("/t{t}/{i}");
                    assert!(capture_at(cache, cwd.as_bytes(), false).is_some());
                }
            });
        }
    });
    assert_eq!(cache.lock().unwrap().entries().len(), CACHE_CAP);
    let panicked = std::thread::scope(|s| {
        s.spawn(|| capture_at(&cache, b"/boom", true))
            .join()
            .is_err()
    });
    assert!(panicked);
    assert!(!cache.is_poisoned(), "the lock was held over the capture");
    assert!(capture_at(&cache, b"/after", false).is_some());
    let held = cache.lock().unwrap();
    assert_eq!(held.entries().len(), CACHE_CAP);
    assert_eq!(held.entries().last().unwrap().0 .0, b"/after".to_vec());
}
