//! `hook_host` under load and over the host: ten thousand rows through
//! one recorder grow linearly; a hundred thousand calls after a kept
//! raise write nothing; a field of a million code points; and on unix
//! `origin_for`, `capture_root`, `compact_capture` and `recorder_capture`
//! over `Live` in a scratch folder, git's discovery bounded by
//! `GIT_CEILING_DIRECTORIES` at the folder's parent, with a scripted git.

mod timing;

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::event_hook::HookScope;
use bettermemory_core::event_recorder::{EventActor, EventSink, PyException};
use bettermemory_core::hook_host::{HookRecorder, Kept};
use bettermemory_core::identity::Published;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::recall_settle::{Recorder, RecorderSpec};
use bettermemory_core::unicode::cps;

/// Counts the rows written; the `fail`th call raising.
struct Count(Rc<RefCell<usize>>, usize);

impl EventSink for Count {
    fn record_event(
        &mut self,
        _: &[u32],
        _: PyValue,
        _: EventActor,
        _: Option<bool>,
        _: Option<u32>,
        _: Option<f64>,
        fields: Vec<(PyStr, PyValue)>,
    ) -> Result<(), PyException> {
        assert!(!fields.is_empty());
        *self.0.borrow_mut() += 1;
        if *self.0.borrow() == self.1 {
            return Err(PyException {
                class: "OperationalError".into(),
                message: cps("database is locked"),
            });
        }
        Ok(())
    }
}

type Capture = fn(&Published) -> Result<Option<PyStr>, PyException>;

fn no_capture(_: &Published) -> Result<Option<PyStr>, PyException> {
    Ok(None)
}

fn recorder(published: &Published, sink: Count) -> HookRecorder<'_, Count, Capture> {
    HookRecorder::new(
        &RecorderSpec {
            session_id: &cps("S"),
            enabled: true,
            worktree_root: Some(&cps("/rb/own")),
            triggered_from: &cps("stop_hook"),
        },
        sink,
        Box::new(|_: &Published| Ok(None)),
        no_capture as Capture,
        HookScope::new(),
        published,
        Box::new(|_| Ok(())),
        Kept::new(),
    )
}

fn fields(i: usize) -> Vec<(PyValue, PyValue)> {
    vec![
        (
            PyValue::str("ids"),
            PyValue::List(vec![PyValue::str(&format!("m{i}"))]),
        ),
        (PyValue::str("outcome"), PyValue::str("applied")),
    ]
}

fn rows(n: usize) -> std::time::Duration {
    let published = Published::default();
    let written = Rc::new(RefCell::new(0));
    let mut r = recorder(&published, Count(written.clone(), 0));
    let inputs: Vec<_> = (0..n).map(fields).collect();
    let took = timing::once(|| {
        for f in inputs {
            r.try_record("use", f).unwrap();
        }
    });
    assert_eq!(*written.borrow(), n);
    took
}

#[test]
fn ten_thousand_rows_through_one_recorder_grow_linearly() {
    timing::grows_within(
        "hook_host rows",
        timing::TENFOLD,
        &mut || rows(1_000),
        &mut || rows(10_000),
    );
}

#[test]
fn a_hundred_thousand_calls_after_a_kept_raise_write_nothing() {
    let published = Published::default();
    let written = Rc::new(RefCell::new(0));
    let mut r = recorder(&published, Count(written.clone(), 3));
    for i in 0..100_000 {
        r.record("use", fields(i));
    }
    assert_eq!(*written.borrow(), 3);
    assert_eq!(
        r.take_error().map(|e| e.class),
        Some("OperationalError".into())
    );
    assert!(r.take_error().is_none());
}

#[test]
fn a_field_of_a_million_code_points_with_lone_surrogates() {
    let published = Published::default();
    let written = Rc::new(RefCell::new(0));
    let mut r = recorder(&published, Count(written.clone(), 0));
    let text: PyStr = (0..1_000_000u32)
        .map(|i| if i % 5 == 0 { 0xD800 + i % 1024 } else { 0x61 })
        .collect();
    r.try_record(
        "use",
        vec![(PyValue::str("claim_excerpts"), PyValue::Str(text))],
    )
    .unwrap();
    // A kind the reference never records, past the basic plane.
    r.try_record("\u{1F600}", vec![(PyValue::str("x"), PyValue::None)])
        .unwrap();
    assert_eq!(*written.borrow(), 2);
}

#[cfg(unix)]
mod live {
    use super::*;
    use bettermemory_core::config::report::SystemFs;
    use bettermemory_core::fsdata::{Flavour, StdFs};
    use bettermemory_core::git_read_budget::Scope;
    use bettermemory_core::git_run::{GitProcess, Spawned};
    use bettermemory_core::gitconfig::paths::Machine;
    use bettermemory_core::gitconfig::remotes::{self, Inputs, Sources};
    use bettermemory_core::gitconfig::stamped::StampedReads;
    use bettermemory_core::gitfile_rule::discovery::Rule;
    use bettermemory_core::gitfile_rule::follow::NoRecords;
    use bettermemory_core::gitfile_rule::format::GitFacts;
    use bettermemory_core::gitfile_rule::gitdir::Ctx;
    use bettermemory_core::githead::discovery::{Env as HeadEnv, Host};
    use bettermemory_core::gitsystem::ask::Env;
    use bettermemory_core::handler_host::CaptureParts;
    use bettermemory_core::hook_host::{
        capture_root, compact_capture, origin_for, recorder_capture,
    };
    use bettermemory_core::identity::{Caller, Workspace};
    use bettermemory_core::origin_capture::{std_monotonic, std_wall};
    use bettermemory_core::origin_git::{Counts, Line, RepositoryFiles, RunnerParts};
    use bettermemory_core::origin_gitfiles::root::{ConfigMemo, NotADirectorySeen};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::AtomicI64;

    /// A git that answers every `rev-parse --show-toplevel` as outside
    /// any repository, each run counted.
    struct NoRepository(usize);

    impl GitProcess for NoRepository {
        fn run(
            &mut self,
            argv: &[PyStr],
            _: Option<&[u32]>,
            _: &Env,
            _: Option<&[u8]>,
            _: f64,
        ) -> Spawned {
            self.0 += 1;
            assert!(argv.ends_with(&[cps("rev-parse"), cps("--show-toplevel")]));
            Spawned::Exited {
                returncode: 128,
                stdout: Vec::new(),
                stderr: b"fatal: not a git repository (or any of the parent directories): .git\n"
                    .to_vec(),
            }
        }
    }

    /// A scratch folder, removed on drop, and its resolved path. Each
    /// test's folder has a name of its own, so the process's origin cache,
    /// which the tests share, never answers one test from another's.
    struct Folder(std::path::PathBuf, std::path::PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let made = std::env::temp_dir().join(format!(
                "bettermemory-hook-host-{name}-{}",
                std::process::id(),
            ));
            for sub in ["home", "posted", "declared"] {
                std::fs::create_dir_all(made.join(sub)).unwrap();
            }
            let real = made.canonicalize().unwrap();
            Folder(made, real)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn text(path: &std::path::Path) -> PyStr {
        cps(path.to_str().unwrap())
    }

    type Parts<'a> = CaptureParts<'a, StdFs, StdFs, NoRecords, StdFs>;

    /// `body` over the host's parts in `real`, git scripted; answers what
    /// `body` did, how many times git ran and the lines emitted.
    fn with_parts<T>(
        real: &std::path::Path,
        body: impl FnOnce(Parts<'_>) -> T,
    ) -> (T, usize, Vec<Line>) {
        let root = real.as_os_str().as_bytes();
        let home = real.join("home");
        let ceiling = real.parent().unwrap().to_str().unwrap().to_owned();
        let env: Env = [
            ("GIT_CEILING_DIRECTORIES", ceiling.as_str()),
            ("LC_ALL", "C"),
        ]
        .map(|(k, v)| (cps(k), cps(v)))
        .to_vec();
        let git = GitFacts {
            release: Some((2, 54)),
            reads_compat: Some(true),
        };
        let ctx = Ctx {
            fs: &StdFs,
            flavour: Flavour::Posix,
            cwd: root,
        };
        let rule = Rule {
            ctx: &ctx,
            answers: &StdFs,
            records: &NoRecords,
            env: None,
            git: &git,
        };
        let host = Host {
            euid: std::fs::metadata(real).unwrap().uid(),
            owners: &StdFs,
        };
        let head_env = HeadEnv {
            ceilings: Some(ceiling.as_bytes().to_vec()),
            ..HeadEnv::default()
        };
        let machine = Machine {
            flavour: Flavour::Posix,
            home: Some(home.as_os_str().as_bytes().to_vec()),
            profile: None,
            user_home: &|_| None,
        };
        let inputs = Inputs {
            machine: &machine,
            env: remotes::Env {
                git_config_nosystem: Some(b"1".to_vec()),
                git_config_global: Some(b"/dev/null".to_vec()),
                ..Default::default()
            },
            sources: Sources::default(),
            git,
            cwd: root.to_vec(),
            asked_branch: None,
        };
        let mut memo = ConfigMemo::new();
        let mut files = RepositoryFiles {
            rule: &rule,
            config_memo: &mut memo,
            head_env: &head_env,
            darwin: cfg!(target_os = "macos"),
        };
        let mut process = NoRepository(0);
        let mut seen = NotADirectorySeen::new();
        let mut counts = Counts::default();
        let global = AtomicI64::new(0);
        let config_fs = SystemFs {
            home: Some(home.to_str().unwrap().to_owned()),
            cwd: Some(real.to_str().unwrap().to_owned()),
        };
        let mut stamped = StampedReads::default();
        let mut environ = |_: &str| -> Option<PyStr> { None };
        let cwd_text = text(real);
        let mut getcwd = || Some(cwd_text.clone());
        let mut lines = Vec::new();
        let mut emit = |line: Line| lines.push(line);
        let scope = Scope::default;
        let answer = body(CaptureParts {
            environ: &mut environ,
            config_fs: &config_fs,
            getcwd: &mut getcwd,
            monotonic: &std_monotonic,
            wall: &std_wall,
            rule: &rule,
            host: &host,
            head_env: &head_env,
            stamped: &mut stamped,
            inputs: &inputs,
            darwin: cfg!(target_os = "macos"),
            scope: &scope,
            runner: RunnerParts {
                flavour: Flavour::Posix,
                clock: &std_monotonic,
                env: &env,
                global_unanswered: &global,
                first_not_a_directory: &mut seen,
                process: &mut process,
                files: &mut files,
                counts: &mut counts,
            },
            emit: &mut emit,
        });
        (answer, process.0, lines)
    }

    fn declaring(path: PyStr) -> Published {
        let mut published = Published::default();
        let _ = published.publish(Caller {
            workspace: Workspace {
                path: Some(path),
                source: cps("header"),
            },
            ..Caller::default()
        });
        published
    }

    #[test]
    fn a_hook_captures_its_posted_cwd_over_the_host() {
        let folder = Folder::new("posted");
        let real = folder.1.clone();
        let posted = text(&real.join("posted"));
        let declared = declaring(text(&real.join("declared")));
        let ((found, root, none), runs, lines) = with_parts(&real, |mut parts| {
            let found = origin_for(Some(&posted), &declared, &mut parts).unwrap();
            let root = capture_root(Some(&posted), &declared, &mut parts);
            let none = origin_for(None, &declared, &mut parts).unwrap();
            (found, root, none)
        });
        assert_eq!(found.origin.cwd, Some(posted.clone()));
        assert_eq!(found.origin.source, Some(cps("process-cwd")));
        assert_eq!(found.origin.worktree_root, None, "outside any repository");
        assert_eq!(root, Ok(None));
        // No cwd: the published caller's declaration.
        assert_eq!(none.origin.cwd, Some(text(&real.join("declared"))));
        assert_eq!(none.origin.source, Some(cps("header")));
        assert_eq!(
            runs, 2,
            "one run per folder; the second capture of posted is a hit"
        );
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn the_compaction_and_the_recorder_capture_over_the_host() {
        let folder = Folder::new("closures");
        let real = folder.1.clone();
        let posted = text(&real.join("posted"));
        // `with_parts` lends its parts for any lifetime, so the published
        // caller the closure holds lives for the whole test binary.
        let declared: &'static Published =
            Box::leak(Box::new(declaring(text(&real.join("declared")))));
        let (answers, runs, _) = with_parts(&real, |parts| {
            let mut capture = compact_capture(declared, parts);
            let a = capture(Some(&posted));
            let b = capture(None);
            (a, b)
        });
        assert_eq!(answers, (Ok(None), Ok(None)));
        assert_eq!(runs, 2);
        let (answers, runs, _) = with_parts(&real, |parts| {
            let mut capture = recorder_capture(parts);
            (capture(declared), capture(&Published::default()))
        });
        assert_eq!(answers, (Ok(None), Ok(None)));
        assert_eq!(
            runs, 1,
            "the declared folder is a hit in the process's cache; the process's folder runs git"
        );
    }

    #[test]
    fn a_recorder_over_the_host_stamps_its_own_root_without_a_declaration() {
        let folder = Folder::new("recorder");
        let real = folder.1.clone();
        let published = Published::default();
        let written = Rc::new(RefCell::new(0));
        let (outcome, runs, _) = with_parts(&real, |parts| {
            let mut r = HookRecorder::new(
                &RecorderSpec {
                    session_id: &cps("S"),
                    enabled: true,
                    worktree_root: Some(&cps("/rb/own")),
                    triggered_from: &[],
                },
                Count(written.clone(), 0),
                Box::new(|_: &Published| Ok(None)),
                recorder_capture(parts),
                HookScope::new(),
                &published,
                Box::new(|_| Ok(())),
                Kept::new(),
            );
            r.try_record("use", fields(0))
        });
        assert_eq!(outcome, Ok(()));
        assert_eq!(runs, 0, "no declaration, no capture");
        assert_eq!(*written.borrow(), 1);
    }
}
