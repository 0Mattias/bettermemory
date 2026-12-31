//! Cases a plausible wrong `location_host` fails: a runner that answers
//! a raise as None, a history that memoizes across a raise, a tally that
//! loses the runner's class, `answer` folding the runner's raise into no
//! answer, a history reading objects from the working directory, a cache
//! lock held over the whole capture, a capture kept after its uncached
//! capture raised, `forget` without a cwd keeping the project files
//! above, `capture_in`'s reading of the discovery variables, its mapping
//! of discovery's raises, its record bound to another state directory or
//! answering an unencodable path or a decline as recorded, and the history
//! replayed whole (`repository_history.jsonl`) through the host's runner.

mod common;

#[cfg(unix)]
use std::sync::atomic::AtomicI64;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bettermemory_core::capture::{Capture, State};
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::git_calls::RunRaised;
use bettermemory_core::gitdir_pin::PinFs;
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::githead::discovery::Env as DiscoveryEnv;
use bettermemory_core::gitobjects::files::ObjectReader;
use bettermemory_core::gitsystem::ask::{Env, PINS};
use bettermemory_core::location::capture::{self as cap, walk_files, ProjectFiles, Walk};
use bettermemory_core::location_answer as la;
use bettermemory_core::location_cache::{
    self as lc, Asked, Cache, CwdPart, Declined, Effects, Signature,
};
use bettermemory_core::location_git::{above, clear_above};
use bettermemory_core::location_host::{
    capture_in, forget_in, Caller, CaptureError, HostRun, Live,
};
use bettermemory_core::location_reads::{Board, Clock};
use bettermemory_core::membership::Error;
use bettermemory_core::membership_records::records::{HistoryReader, IndependentReader};
use bettermemory_core::project_file::Above;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::repository_history::{HistoryError, RepositoryHistory};
use bettermemory_core::repository_history_readers::{run_raised, Spawn, SPAWN};
use bettermemory_core::unicode::cps;
use common::location_host::with_host;
use common::repository_history::{answer, factory};
use common::repository_history_readers::Declined as Model;
use serde_json::{json, Value};

fn env() -> Env {
    vec![(cps("PATH"), cps("/usr/bin"))]
}

fn ok(rc: i64, out: &[u8]) -> Value {
    json!(["ok", rc, common::hex(out), ""])
}

fn row(sp: Vec<Value>) -> Value {
    json!({ "sp": sp, "clock": [] })
}

fn body(parent: &str) -> Vec<u8> {
    format!(
        "tree {}\nparent {parent}\nauthor A <a> 1 +0000\ncommitter C <c> 7 +0000\n\nm\n",
        "11".repeat(20)
    )
    .into_bytes()
}

/// The incomplete reader of `repository_history.jsonl`'s cases.
fn incomplete() -> Value {
    json!({"r": {"c": false}})
}

const SHA: &str = "abababababababababababababababababababab";

#[test]
fn a_raise_writes_no_memo_and_none_does() {
    let parent = "cd".repeat(20);
    // The first ask raises: asked again, git runs again and answers.
    let (got, left) = with_host(
        &row(vec![json!(["v"]), ok(0, &body(&parent))]),
        &env(),
        |run| {
            let h = RepositoryHistory::new("C", factory(&incomplete()), run);
            let first = h.parents(SHA);
            let second = h.parents(SHA);
            let committed = h.committed(SHA);
            (first, second, committed)
        },
    );
    assert_eq!(got.0, Err(HistoryError::Run(RunRaised::Other)));
    assert_eq!(got.1, Ok(vec![parent.clone()]));
    assert_eq!(got.2, Ok(7));
    assert_eq!(left.unspent, 0);
    // A git that cannot run answers no parents, and that is kept.
    let (got, left) = with_host(&row(vec![json!(["nf", "git"])]), &env(), |run| {
        let h = RepositoryHistory::new("C", factory(&incomplete()), run);
        (h.parents(SHA), h.parents(SHA))
    });
    assert_eq!(got, (Ok(vec![]), Ok(vec![])));
    assert_eq!(left.spawn.as_array().unwrap().len(), 1);
}

#[test]
fn the_deadline_stops_batch_check_before_any_spawn() {
    let mut r = row(vec![]);
    r["dl"] = json!("5.0");
    r["clock"] = json!(["10.0"]);
    let (got, left) = with_host(&r, &env(), |run| {
        let h = RepositoryHistory::new("C", factory(&incomplete()), run);
        HistoryReader::<Model>::holds(&h, &[cps(SHA)])
    });
    let Err(Error::Raised(raised)) = got else {
        panic!("{got:?}")
    };
    assert_eq!(
        (raised.class, raised.message.as_str()),
        ("ReadDeadline", "")
    );
    assert_eq!(left.spawn, json!([]));
    assert_eq!(left.moved, json!([1, 1, 0, 0]));
}

#[test]
fn the_spawns_raise_reaches_the_tally_with_its_text() {
    let ids = [cps(SHA), cps(&"cd".repeat(20))];
    let (got, _) = with_host(&row(vec![json!(["v"])]), &env(), |run| {
        let h = RepositoryHistory::new("C", factory(&incomplete()), run);
        IndependentReader::<Model>::independent(&h, &ids)
    });
    let Err(Error::Raised(raised)) = got else {
        panic!("{got:?}")
    };
    let text = if cfg!(unix) {
        "embedded null byte"
    } else {
        "embedded null character"
    };
    assert_eq!(
        (raised.class, raised.message.as_str()),
        ("ValueError", text)
    );
    assert_eq!(
        run_raised(RunRaised::Other, Spawn::Windows).1,
        "embedded null character"
    );
    assert_eq!(
        run_raised(RunRaised::Other, Spawn::Posix).1,
        "embedded null byte"
    );
    assert_eq!(
        run_raised(RunRaised::AssertionError, SPAWN),
        ("AssertionError", "")
    );
}

#[test]
fn the_null_device_and_the_bound_reach_merge_base() {
    let ids = vec![SHA.to_owned(), "cd".repeat(20)];
    let (got, left) = with_host(
        &row(vec![ok(0, format!("{SHA}\n").as_bytes())]),
        &env(),
        |run| RepositoryHistory::new("C", factory(&incomplete()), run).independent(&ids),
    );
    assert_eq!(got, Ok(Some(vec![SHA.to_owned()])));
    let spawn = &left.spawn[0];
    assert_eq!(spawn[3], json!("1.0"));
    let pairs = spawn[4].as_array().unwrap();
    assert!(
        pairs.contains(&json!(["GIT_GRAFT_FILE", "<devnull>"])),
        "{spawn}"
    );
    assert!(spawn[0].as_array().unwrap().contains(&json!("--git-dir=C")));
}

/// `repository_history.jsonl` whole through the host's runner: each
/// answer as the reference's, each git call the argv `run_git` builds
/// from the case's arguments, and one DEBUG line per non-zero exit.
#[test]
fn repository_history_replayed_through_the_host_runner() {
    let rows = common::jsonl("repository_history.jsonl");
    let mut steps = 0;
    for case in &rows[1..] {
        let sp: Vec<Value> = case["g"]
            .as_array()
            .map(|g| {
                g.iter()
                    .map(|a| {
                        if a.is_null() {
                            return json!(["nf", "git"]);
                        }
                        let out = match a.get("ox") {
                            Some(x) => common::unhex(x.as_str().unwrap()),
                            None => a["o"].as_str().unwrap_or("").as_bytes().to_vec(),
                        };
                        let err = a["e"].as_str().unwrap_or("").as_bytes();
                        json!([
                            "ok",
                            a["rc"].as_i64().unwrap_or(0),
                            common::hex(&out),
                            common::hex(err)
                        ])
                    })
                    .collect()
            })
            .unwrap_or_default();
        let (answers, left) = with_host(&row(sp), &env(), |run| {
            let h = RepositoryHistory::new("C", factory(case), run);
            case["s"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| answer(&h, s[0].as_str().unwrap(), &s[1]))
                .collect::<Vec<_>>()
        });
        let name = &case["name"];
        assert_eq!(left.unspent, 0, "case {name}");
        let mut runs = Vec::new();
        let mut logs = 0;
        steps += answers.len();
        let expected = common::repository_history::run(case);
        for (got, want) in answers.iter().zip(&expected) {
            assert_eq!(*got, want["a"], "case {name}");
            for q in want["q"].as_array().unwrap() {
                match q[0].as_str().unwrap() {
                    "run" => runs.push(q.clone()),
                    _ => logs += 1,
                }
            }
        }
        let spawns = left.spawn.as_array().unwrap();
        assert_eq!(spawns.len(), runs.len(), "case {name}");
        for (s, q) in spawns.iter().zip(&runs) {
            let mut argv: Vec<Value> = std::iter::once("git")
                .chain(PINS)
                .chain(["--git-dir=C"])
                .map(|a| json!(a))
                .collect();
            argv.extend(q[1].as_array().unwrap().iter().cloned());
            assert_eq!(s[0], json!(argv), "case {name}");
            let stdin = q[2].as_str().map(|t| common::hex(t.as_bytes()));
            assert_eq!(s[2], json!(stdin), "case {name}");
            let graft = q[4].get("GIT_GRAFT_FILE").is_some();
            let pairs = s[4].as_array().unwrap();
            assert_eq!(
                pairs.contains(&json!(["GIT_GRAFT_FILE", "<devnull>"])),
                graft,
                "case {name}"
            );
        }
        let debug = left
            .log
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l[0] == "DEBUG")
            .count();
        assert_eq!(debug, logs, "case {name}");
    }
    assert!(steps > 50, "only {steps} steps");
}

// ---------------------------------------------------------------------------
// The cache's lock and the capture's raise.

fn outside(label: &str) -> Signature {
    Signature::Outside {
        cwd: CwdPart {
            path: label.as_bytes().to_vec(),
            id: Some((1, 1)),
        },
        project: None,
    }
}

fn tagged(cwd: &[u8], tag: &str) -> Capture {
    let mut cap = Capture::new(cps(std::str::from_utf8(cwd).unwrap()), State::Outside);
    cap.detail = cps(tag);
    cap
}

/// One capture over `cache` whose uncached capture runs `inside` first.
fn capture_with(
    cache: &Mutex<Cache>,
    cwd: &[u8],
    clock: f64,
    inside: &mut dyn FnMut() -> Result<(), Declined>,
) -> Result<Capture, Declined> {
    let mut sig = |at: &[u8]| Ok(Some(outside(std::str::from_utf8(at).unwrap())));
    let mut clocks = || (clock, clock);
    let mut unchanged = |_: &Capture| Ok(true);
    let mut uncached = |at: &[u8], _: bool, _: f64, _: bool| {
        inside()?;
        Ok(tagged(at, "made"))
    };
    let mut record = |_: &PyStr, _: &PyStr| Ok("kept".to_owned());
    let mut fx = Effects {
        signature: &mut sig,
        clocks: &mut clocks,
        config_unchanged: &mut unchanged,
        uncached: &mut uncached,
        record_working_tree: &mut record,
    };
    lc::capture(cache, &mut fx, cwd, Asked::new(false))
}

/// The reference holds `_CACHE_LOCK` only around the get and the put: a
/// capture of another directory reads and keeps its entry while this one
/// is still capturing.
#[test]
fn the_lock_is_not_held_while_a_capture_runs() {
    let cache = Mutex::new(Cache::default());
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let shared = &cache;
    std::thread::scope(|s| {
        let slow = s.spawn(move || {
            capture_with(shared, b"/a", 1.0, &mut || {
                started_tx.send(()).unwrap();
                done_rx
                    .recv_timeout(Duration::from_secs(20))
                    .map_err(|_| Declined::NotPorted)
            })
        });
        started_rx.recv().unwrap();
        let other = capture_with(shared, b"/b", 1.0, &mut || Ok(()));
        done_tx.send(()).unwrap();
        assert!(other.is_ok());
        assert!(
            slow.join().unwrap().is_ok(),
            "the other capture waited on the lock"
        );
    });
    let keys: Vec<Vec<u8>> = cache
        .lock()
        .unwrap()
        .entries()
        .iter()
        .map(|(k, _)| k.0.clone())
        .collect();
    assert_eq!(keys, vec![b"/b".to_vec(), b"/a".to_vec()]);
}

/// After the uncached capture raised: the error comes back, the entry
/// kept before is untouched and still counted, nothing new is put, a
/// stale read asks again, and a fresh one answers from the entry.
#[test]
fn a_raise_leaves_the_kept_entry_as_it_was() {
    let cache = Mutex::new(Cache::default());
    capture_with(&cache, b"/w", 1.0, &mut || Ok(())).unwrap();
    let before = cache.lock().unwrap().entries().to_vec();
    let mut asked = 0;
    let got = capture_with(&cache, b"/w", 900.0, &mut || {
        asked += 1;
        Err(Declined::NotPorted)
    });
    assert_eq!(got, Err(Declined::NotPorted));
    assert_eq!(asked, 1);
    assert_eq!(cache.lock().unwrap().entries(), &before[..]);
    let fresh = capture_with(&cache, b"/w", 2.0, &mut || {
        panic!("asked again while fresh")
    });
    assert_eq!(fresh.unwrap().detail, cps("made"));
    bettermemory_core::location_host::forget_in(&cache, Some(b"/w"));
    assert!(cache.lock().unwrap().entries().is_empty());
}

/// `Kept` hands back what was kept, and a decline where nothing was.
#[test]
fn kept_settles_the_raise_it_holds() {
    let kept = bettermemory_core::location_host::Kept::<&str>::default();
    assert_eq!(
        kept.settle(Err(Declined::ValueError)),
        Err(CaptureError::Declined(Declined::ValueError))
    );
    let marker = kept.keep(CaptureError::Uncached("OverflowError"));
    assert_eq!(marker, Declined::NotPorted);
    assert_eq!(
        kept.settle(Err(marker)),
        Err(CaptureError::Uncached("OverflowError"))
    );
    assert_eq!(
        kept.settle(Err(marker)),
        Err(CaptureError::Declined(marker))
    );
}

/// The runner keeps its lines in order across calls, and hands
/// `run_git`'s raise out unchanged.
#[test]
fn the_runner_keeps_lines_and_raises() {
    let (got, left) = with_host(
        &row(vec![json!(["to"]), ok(128, b""), json!(["v"])]),
        &env(),
        |run: &mut HostRun<'_>| {
            let args = vec!["cat-file".to_owned(), "commit".to_owned(), SHA.to_owned()];
            let a = bettermemory_core::repository_history::git(run, "C", &args, None);
            let b = bettermemory_core::repository_history::git(run, "C", &args, None);
            let c = bettermemory_core::repository_history::git(run, "C", &args, None);
            (a, b, c)
        },
    );
    assert_eq!(got, (Ok(None), Ok(None), Err(RunRaised::Other)));
    assert_eq!(
        left.log,
        json!([
            ["WARNING", "git cat-file timed out after 20.0s in C"],
            ["DEBUG", "git cat-file exited 128 in C: "]
        ])
    );
}

/// `location.answer` over a capture whose common directory holds a NUL:
/// the spawn of `merge-base --independent` raises ValueError, and the
/// raise ends the round as the reference's does, where an answer with
/// `top` null would let the daemon's traversal decide.
#[test]
fn answer_lets_the_runners_raise_out_of_independent() {
    let facts = common::repository_history_readers::facts();
    let common_dir = "/r\0/.git";
    let mut cap = Capture::new(cps("/x"), State::Repo);
    cap.common_dir = Some(cps(common_dir));
    let asked = vec![
        PyValue::str(&"ab".repeat(20)),
        PyValue::str(&"cd".repeat(20)),
    ];
    let question = PyValue::Dict(vec![(PyValue::str("independent"), PyValue::List(asked))]);
    let answers = PyValue::Dict(vec![]);
    let clock: Clock = Arc::new(|| 0.0);
    let board: la::ViewBoard<String> = Board::new(clock);
    let read: la::ViewRead<String> = Arc::new(|_: &[u32], _: &_| Ok(cps("live")));
    let fs = StdFs;
    let (got, left) = with_host(&row(vec![json!(["v"])]), &env(), |run| {
        let mut run = Some(run);
        la::answer(
            &question,
            &answers,
            &cap,
            &mut |c: &[u32]| {
                let make = |at: &str| {
                    Ok(ObjectReader::new(
                        &fs,
                        Flavour::Posix,
                        b"/x",
                        facts,
                        at.as_bytes(),
                    ))
                };
                let common = common::location_host::text(c);
                RepositoryHistory::new(&common, make, run.take().unwrap())
            },
            &mut |_: &[u32], _, _, _| (None, "written".to_owned()),
            &board,
            &read,
        )
    });
    let Err(la::AnswerError::History(Error::Raised(raised))) = got else {
        panic!("{got:?}")
    };
    let text = if cfg!(unix) {
        "embedded null byte"
    } else {
        "embedded null character"
    };
    assert_eq!(
        (raised.class, raised.message.as_str()),
        ("ValueError", text)
    );
    let spawns = left.spawn.as_array().unwrap();
    assert_eq!(spawns.len(), 1);
    assert!(spawns[0][0]
        .as_array()
        .unwrap()
        .contains(&json!(format!("--git-dir={common_dir}"))));
}

// ---------------------------------------------------------------------------
// The project files above, which `forget` without a cwd drops.

/// `_ABOVE` is the process's: the tests that read or clear it take
/// turns.
static ABOVE_HELD: Mutex<()> = Mutex::new(());

fn above_held() -> std::sync::MutexGuard<'static, ()> {
    ABOVE_HELD.lock().unwrap_or_else(|e| e.into_inner())
}

/// Project files that find nothing, so `walk_files` keeps the key.
struct Nothing;

impl ProjectFiles for Nothing {
    type Above = Above;
    fn above_start(&mut self, _cwd: &[u32], root: &[u32]) -> Result<Option<PyStr>, cap::Declined> {
        Ok(Some(root.to_vec()))
    }
    fn find(
        &mut self,
        _: &[u32],
        _: Option<&[u32]>,
        _: Option<&Above>,
    ) -> Result<Walk<Above>, cap::Declined> {
        Ok(Walk {
            files: vec![],
            errors: vec![],
            above: Above {
                start: None,
                items: vec![],
            },
            folder: None,
            root: None,
        })
    }
}

#[test]
fn forget_without_a_cwd_drops_the_project_files_above() {
    let _held = above_held();
    clear_above();
    let key = cps("/above");
    let _ = walk_files(
        &mut Nothing,
        above(),
        &mut || (1e9, 1e9),
        &mut |_| Ok(None),
        &cps("/x"),
        Some(&key),
    );
    assert_eq!(above().keys(), vec![key.clone()]);
    let cache = Mutex::new(Cache::default());
    forget_in(&cache, Some(b"/w"));
    assert_eq!(above().keys(), vec![key]);
    forget_in(&cache, None);
    assert!(above().keys().is_empty());
}

// ---------------------------------------------------------------------------
// `capture_in`'s bindings.

/// The uncached capture's raise in these cases: its class and text.
type Raise = (String, String);

#[cfg(unix)]
fn overflow() -> Raise {
    ("OverflowError".to_owned(), "too large".to_owned())
}

/// A capture whose folder follows the git directory `git_dir` kept apart.
fn apart(at: &[u8], git_dir: PyStr, root: PyStr) -> Capture {
    let mut cap = tagged(at, "apart");
    cap.state = State::Repo;
    cap.git_dir = Some(git_dir);
    cap.root = Some(root);
    cap.kept_apart = true;
    cap
}

/// One `capture_in` of `at` over `ctx`: the answer and how many times
/// the uncached capture ran (`made` answers each run).
#[allow(clippy::too_many_arguments)]
fn capture_once<F: PinFs>(
    cache: &Mutex<Cache>,
    ctx: &Ctx<'_, F>,
    env: &DiscoveryEnv,
    state_dir: Option<&[u8]>,
    at: &[u8],
    clock: f64,
    made: &dyn Fn(&[u8]) -> Result<Capture, Raise>,
) -> (Result<Capture, CaptureError<Raise>>, usize) {
    let facts = common::repository_history_readers::facts();
    let mut token = || [0u8; 6];
    let live = Live {
        ctx,
        answers: &StdFs,
        git: &facts,
        env,
        state_dir,
        token: &mut token,
    };
    let calls = std::cell::Cell::new(0);
    let mut clocks = || (clock, clock);
    let mut unchanged = |_: &Capture| Ok(true);
    let mut uncached = |at: &[u8], _: bool, _: f64, _: bool| {
        calls.set(calls.get() + 1);
        made(at)
    };
    let caller = Caller {
        clocks: &mut clocks,
        config_unchanged: &mut unchanged,
        uncached: &mut uncached,
    };
    let got = capture_in(cache, live, caller, at, Asked::new(false));
    (got, calls.get())
}

fn moved() -> DiscoveryEnv {
    DiscoveryEnv {
        git_work_tree: Some(b"/w".to_vec()),
        ..DiscoveryEnv::default()
    }
}

/// A git directory or tree that does not encode is "kept" (the
/// reference's `os.stat` raises ValueError in `recorded` and `put`, both
/// caught): the capture comes back with no tree recorded.
#[test]
fn an_unencodable_record_path_is_kept_not_first() {
    let ctx = Ctx {
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: b"/",
    };
    let cache = Mutex::new(Cache::default());
    let lone = [cps("/g"), vec![0xd800]].concat();
    for (git_dir, root) in [(lone.clone(), cps("/t")), (cps("/g"), lone)] {
        let made = |at: &[u8]| Ok(apart(at, git_dir.clone(), root.clone()));
        let (got, calls) = capture_once(&cache, &ctx, &moved(), None, b"/t", 1.0, &made);
        let got = got.unwrap();
        assert_eq!(
            (got.tree_recorded, got.detail, calls),
            (false, cps("apart"), 1)
        );
    }
}

/// Under the Windows flavour the pin store resolves no path (ENG-124):
/// the record declines, and the capture with it, where the reference on
/// Windows records the tree.
#[test]
fn a_declined_record_declines_the_capture() {
    let ctx = Ctx {
        fs: &StdFs,
        flavour: Flavour::Windows,
        cwd: br"C:\w",
    };
    let cache = Mutex::new(Cache::default());
    let made = |at: &[u8]| Ok(apart(at, cps(r"C:\w\g"), cps(r"C:\w\t")));
    let state: &[u8] = br"C:\w\state";
    let (got, calls) = capture_once(&cache, &ctx, &moved(), Some(state), br"C:\w\t", 1.0, &made);
    assert_eq!(
        (got, calls),
        (Err(CaptureError::Declined(Declined::NotPorted)), 1)
    );
    assert!(cache.lock().unwrap().entries().is_empty());
}

#[cfg(unix)]
mod live {
    //! `capture_in` over the machine's file system, each case in a scratch
    //! folder of its own, removed on every path out.

    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use super::*;

    /// A folder under the build's temporary folder, removed when dropped.
    pub struct Scratch(pub PathBuf);

    impl Scratch {
        pub fn new(label: &str) -> Scratch {
            let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
                .join(format!("loc2host-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(std::fs::canonicalize(&dir).unwrap())
        }

        pub fn dir(&self, rel: &str) -> PathBuf {
            let at = self.0.join(rel);
            std::fs::create_dir_all(&at).unwrap();
            at
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub fn raw(p: &Path) -> Vec<u8> {
        p.as_os_str().as_bytes().to_vec()
    }

    /// git, with no configuration of the machine's, at `at`.
    pub fn git(scratch: &Scratch, at: &Path, args: &[&str], stdin: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let home = scratch.dir("home");
        let mut child = Command::new("git")
            .args(args)
            .current_dir(at)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(stdin).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "git {args:?}");
        out.stdout
    }

    /// A repository `git init` made in a scratch folder: its root.
    pub fn repo(scratch: &Scratch) -> PathBuf {
        let root = scratch.dir("repo");
        git(scratch, &root, &["init", "-q", "."], b"");
        root
    }

    fn here() -> Vec<u8> {
        raw(&std::env::current_dir().unwrap())
    }

    fn live(at: &[u8]) -> Result<Capture, Raise> {
        Ok(tagged(at, "live"))
    }

    fn raising(_: &[u8]) -> Result<Capture, Raise> {
        Err(overflow())
    }

    /// The signature is read through the ported discovery walk of the
    /// scratch repository, a capture is kept, a stale read whose uncached
    /// capture raises returns the raise and leaves the entry, a fresh
    /// read answers from it, and a discovery variable keeps nothing.
    #[test]
    fn capture_in_binds_discovery_and_keeps_the_raise() {
        let _held = above_held();
        let scratch = Scratch::new("live");
        let at = raw(&repo(&scratch));
        let cwd = here();
        let ctx = Ctx {
            fs: &StdFs,
            flavour: Flavour::Posix,
            cwd: &cwd,
        };
        let cache = Mutex::new(Cache::default());
        let plain = DiscoveryEnv::default();
        let (got, calls) = capture_once(&cache, &ctx, &plain, None, &at, 1.0, &live);
        assert_eq!((got.unwrap().detail, calls), (cps("live"), 1));
        let kept = cache.lock().unwrap().entries().to_vec();
        assert_eq!(kept.len(), 1);
        assert!(
            matches!(kept[0].1.signature, Signature::Repo(_)),
            "the scratch repository"
        );
        let (got, calls) = capture_once(&cache, &ctx, &plain, None, &at, 900.0, &raising);
        assert_eq!((got, calls), (Err(CaptureError::Uncached(overflow())), 1));
        assert_eq!(cache.lock().unwrap().entries(), &kept[..]);
        let (got, calls) = capture_once(&cache, &ctx, &plain, None, &at, 2.0, &raising);
        assert_eq!((got.unwrap().detail, calls), (cps("live"), 0));
        forget_in(&cache, None);
        let (got, calls) = capture_once(&cache, &ctx, &moved(), None, &at, 3.0, &live);
        assert_eq!((got.unwrap().detail, calls), (cps("live"), 1));
        assert!(cache.lock().unwrap().entries().is_empty());
    }

    /// `_DISCOVERY_ENV` is any of `GIT_DIR`, `GIT_WORK_TREE` and
    /// `GIT_COMMON_DIR` set and not empty: an empty `GIT_WORK_TREE` or
    /// `GIT_COMMON_DIR` keeps the capture against the signature a plain
    /// environment reads (neither is handed to discovery), and a set
    /// `GIT_COMMON_DIR` keeps nothing though discovery would read it. An
    /// empty `GIT_DIR` keeps nothing either: git dies on it in every
    /// folder, so discovery does.
    #[test]
    fn the_discovery_variables_are_read_as_the_reference_reads_them() {
        let scratch = Scratch::new("vars");
        let root = repo(&scratch);
        let at = raw(&root);
        let cwd = here();
        let ctx = Ctx {
            fs: &StdFs,
            flavour: Flavour::Posix,
            cwd: &cwd,
        };
        let cache = Mutex::new(Cache::default());
        let signature = |env: &DiscoveryEnv| {
            lc::forget(&mut cache.lock().unwrap(), None, &mut || {});
            let (got, calls) = capture_once(&cache, &ctx, env, None, &at, 1.0, &live);
            assert_eq!((got.unwrap().detail, calls), (cps("live"), 1));
            let held = cache.lock().unwrap().entries().to_vec();
            held.first().map(|(_, e)| e.signature.clone())
        };
        let plain = signature(&DiscoveryEnv::default());
        assert!(matches!(plain, Some(Signature::Repo(_))), "{plain:?}");
        let empty_dir = DiscoveryEnv {
            git_dir: Some(Vec::new()),
            ..DiscoveryEnv::default()
        };
        assert_eq!(signature(&empty_dir), None);
        let empty_tree = DiscoveryEnv {
            git_work_tree: Some(Vec::new()),
            ..DiscoveryEnv::default()
        };
        assert_eq!(signature(&empty_tree), plain);
        let empty_common = DiscoveryEnv {
            git_common_dir: Some(Vec::new()),
            ..DiscoveryEnv::default()
        };
        assert_eq!(signature(&empty_common), plain);
        let common = DiscoveryEnv {
            git_common_dir: Some(raw(&root.join(".git"))),
            ..DiscoveryEnv::default()
        };
        assert_eq!(signature(&common), None);
    }

    /// Discovery's GitDies (a `GIT_DISCOVERY_ACROSS_FILESYSTEM` git
    /// refuses) and OSError (the normalized cwd missing, as `os.stat`
    /// raises it) are caught by `signature`: the uncached capture answers
    /// and nothing is kept.
    #[test]
    fn discoverys_git_dies_and_os_error_keep_nothing() {
        let scratch = Scratch::new("raises");
        let root = repo(&scratch);
        let cwd = here();
        let ctx = Ctx {
            fs: &StdFs,
            flavour: Flavour::Posix,
            cwd: &cwd,
        };
        let cache = Mutex::new(Cache::default());
        let dies = DiscoveryEnv {
            across_filesystem: Some(b"maybe".to_vec()),
            ..DiscoveryEnv::default()
        };
        let (got, calls) = capture_once(&cache, &ctx, &dies, None, &raw(&root), 1.0, &live);
        assert_eq!((got.unwrap().detail, calls), (cps("live"), 1));
        assert!(cache.lock().unwrap().entries().is_empty());
        // `link/../missing` is a folder through the link; normalized,
        // `missing` beside the link is not there.
        let deep = scratch.dir("deep/a");
        scratch.dir("deep/missing");
        std::os::unix::fs::symlink(&deep, scratch.0.join("link")).unwrap();
        let at = [raw(&scratch.0), b"/link/../missing".to_vec()].concat();
        assert!(std::fs::metadata(std::ffi::OsStr::from_bytes(&at)).is_ok());
        assert!(!scratch.0.join("missing").exists());
        let plain = DiscoveryEnv::default();
        let (got, calls) = capture_once(&cache, &ctx, &plain, None, &at, 1.0, &live);
        assert_eq!((got.unwrap().detail, calls), (cps("live"), 1));
        assert!(cache.lock().unwrap().entries().is_empty());
    }

    /// The pin record goes to the state directory given, with
    /// `gitdir_pin`'s bytes, and nowhere else; a second folder naming the
    /// same git directory finds the record elsewhere and is captured
    /// again with no tree recorded.
    #[test]
    fn the_record_goes_to_the_state_directory_given() {
        use std::os::unix::fs::MetadataExt;

        use bettermemory_core::gitdir_pin::{body, name, PINS_DIR};

        let scratch = Scratch::new("record");
        let git_dir = scratch.dir("apart");
        for part in ["objects", "refs/heads"] {
            scratch.dir(&format!("apart/{part}"));
        }
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            git_dir.join("config"),
            "[core]\n\trepositoryformatversion = 0\n\tbare = false\n",
        )
        .unwrap();
        let gitfile = format!("gitdir: {}\n", git_dir.display());
        let first = scratch.dir("first");
        let second = scratch.dir("second");
        std::fs::write(first.join(".git"), &gitfile).unwrap();
        std::fs::write(second.join(".git"), &gitfile).unwrap();
        let state = scratch.dir("state");
        let cwd = here();
        let ctx = Ctx {
            fs: &StdFs,
            flavour: Flavour::Posix,
            cwd: &cwd,
        };
        let cache = Mutex::new(Cache::default());
        let text = |p: &Path| cps(p.to_str().unwrap());
        let made = |at: &[u8]| {
            let tree = Path::new(std::ffi::OsStr::from_bytes(at));
            Ok(apart(at, text(&git_dir), text(tree)))
        };
        let state_dir = raw(&state);
        let (got, calls) = capture_once(
            &cache,
            &ctx,
            &moved(),
            Some(&state_dir),
            &raw(&first),
            1.0,
            &made,
        );
        assert_eq!((got.unwrap().tree_recorded, calls), (true, 1));
        let st = std::fs::metadata(&git_dir).unwrap();
        let pins = state.join(PINS_DIR);
        let file = pins.join(name(st.dev(), st.ino()));
        let want = body(&raw(&git_dir), &raw(&first));
        assert_eq!(std::fs::read(&file).unwrap(), want);
        let listed = |p: &Path| -> Vec<PathBuf> {
            let mut names: Vec<PathBuf> = std::fs::read_dir(p)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            names.sort();
            names
        };
        assert_eq!(listed(&state), vec![pins.clone()]);
        assert_eq!(listed(&pins), vec![file.clone()]);
        let (got, calls) = capture_once(
            &cache,
            &ctx,
            &moved(),
            Some(&state_dir),
            &raw(&second),
            1.0,
            &made,
        );
        assert_eq!((got.unwrap().tree_recorded, calls), (false, 2));
        assert_eq!(std::fs::read(&file).unwrap(), want);
        assert_eq!(listed(&pins), vec![file]);
        let mut top = listed(&scratch.0);
        top.retain(|p| p.file_name().unwrap() != "home");
        let names: Vec<String> = top
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["apart", "first", "second", "state"]);
    }

    /// `history` reads the objects of the common directory it is given,
    /// not of the working directory: a blob git wrote there is held, and
    /// git is not asked.
    #[test]
    fn history_reads_objects_from_the_common_directory() {
        use bettermemory_core::git_calls::Tally;
        use bettermemory_core::git_read_budget::Scope;
        use bettermemory_core::location_host::history;

        let scratch = Scratch::new("history");
        let root = repo(&scratch);
        let sha = git(&scratch, &root, &["hash-object", "-w", "--stdin"], b"x\n");
        let sha = String::from_utf8(sha).unwrap().trim().to_owned();
        let common_dir = root.join(".git");
        let scope = Scope::default();
        let clock = || 0.0;
        let unanswered = AtomicI64::new(0);
        let mut tally = Tally::default();
        let missing = format!("{sha} missing\n");
        let mut script = common::location_host::Script::new(&json!([ok(0, missing.as_bytes())]));
        let env = env();
        let isdir = |_: &[u32]| false;
        let run = HostRun {
            scope: &scope,
            clock: &clock,
            unanswered: &unanswered,
            tally: &mut tally,
            process: &mut script,
            env: &env,
            isdir: &isdir,
            lines: Vec::new(),
        };
        let facts = common::repository_history_readers::facts();
        let root_bytes = raw(&root);
        let h = history(
            &StdFs,
            Flavour::Posix,
            &root_bytes,
            facts,
            common_dir.to_str().unwrap(),
            run,
        );
        let got = h.holds_objects(std::slice::from_ref(&sha));
        drop(h);
        assert_eq!(got.ok(), Some([sha].into_iter().collect()));
        assert!(script.spawns.is_empty(), "{:?}", script.spawns);
    }
}

/// `Captures`: the capture cache as `location_resolve::Capturer`.
mod captures {
    use std::sync::Mutex;

    use bettermemory_core::capture::{Capture, State};
    use bettermemory_core::location_cache::{Asked, Cache, FETCH_BUDGET};
    use bettermemory_core::location_host::{CaptureError, Captures, Stopped};
    use bettermemory_core::location_resolve::Capturer;

    fn cps(s: &str) -> Vec<u32> {
        s.chars().map(u32::from).collect()
    }

    /// The trait's arguments reach the capture, with the manifest read
    /// and the tree recorded.
    #[test]
    fn a_capture_is_asked_as_the_reference_asks_it() {
        let cache = Mutex::new(Cache::default());
        let mut seen: Vec<(Vec<u8>, Asked)> = Vec::new();
        let mut at = |cwd: &[u8], asked: Asked| -> Result<Capture, CaptureError<()>> {
            seen.push((cwd.to_vec(), asked));
            Ok(Capture::new(cps("/answered"), State::Repo))
        };
        let mut caps = Captures {
            cache: &cache,
            at: &mut at,
            raised: Default::default(),
        };
        let got = caps.capture(&cps("/w/\u{e9}"), true, 2.5, false);
        assert_eq!(got.cwd, cps("/answered"));
        let got = caps.capture(&cps("/v"), false, FETCH_BUDGET, true);
        assert_eq!(got.state, State::Repo);
        assert!(caps.raised.borrow().is_none());
        let asked = |write_token, budget, use_cache| Asked {
            write_token,
            budget,
            manifest: true,
            use_cache,
            record_tree: true,
        };
        assert_eq!(
            seen,
            [
                ("/w/\u{e9}".as_bytes().to_vec(), asked(true, 2.5, false)),
                (b"/v".to_vec(), asked(false, FETCH_BUDGET, true)),
            ]
        );
    }

    /// The first raise is kept, the answer is an indeterminate
    /// placeholder, and nothing is captured after it.
    #[test]
    fn a_raise_is_kept_and_stops_the_captures() {
        let cache = Mutex::new(Cache::default());
        let mut calls = 0;
        let mut at = |_: &[u8], _: Asked| -> Result<Capture, CaptureError<u8>> {
            calls += 1;
            Err(CaptureError::Uncached(7 + calls))
        };
        let mut caps = Captures {
            cache: &cache,
            at: &mut at,
            raised: Default::default(),
        };
        let got = caps.capture(&cps("/w"), true, 1.0, true);
        assert_eq!(
            (got.cwd.clone(), got.state),
            (cps("/w"), State::Indeterminate)
        );
        let again = caps.capture(&cps("/x"), true, 1.0, true);
        assert_eq!(
            (again.cwd.clone(), again.state),
            (cps("/x"), State::Indeterminate)
        );
        assert_eq!(
            *caps.raised.borrow(),
            Some(Stopped::Capture(CaptureError::Uncached(8)))
        );
        assert_eq!(calls, 1);
    }

    /// A working directory `os.fsencode` refuses stops without a capture.
    #[test]
    fn an_unencodable_cwd_declines() {
        let cache = Mutex::new(Cache::default());
        let mut at = |_: &[u8], _: Asked| -> Result<Capture, CaptureError<()>> {
            panic!("nothing is captured")
        };
        let mut caps = Captures {
            cache: &cache,
            at: &mut at,
            raised: Default::default(),
        };
        let cwd = [u32::from(b'/'), 0xD800];
        let got = caps.capture(&cwd, false, 1.0, true);
        assert_eq!(got.state, State::Indeterminate);
        assert_eq!(*caps.raised.borrow(), Some(Stopped::Unencodable));
        caps.forget(&cwd);
        caps.forget(&cps("/w"));
    }
}
