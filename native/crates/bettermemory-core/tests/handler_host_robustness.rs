//! `handler_host` under load and over the host: ten thousand captures
//! through the process's cache grow linearly; a declared path of 100,000
//! code points with lone surrogates; and on unix `capture_origin`,
//! `capture_caller` and the recorder's capture closure over `Live` in a
//! scratch folder, git's discovery bounded by `GIT_CEILING_DIRECTORIES`
//! at the folder's parent, with a scripted git: the lines each capture
//! logged reach the host's loggers in order, and a capture closure kept
//! across requests reads the budget scope current at each capture.

mod timing;

use bettermemory_core::fsdata::Flavour;
use bettermemory_core::githead::signature::{First, Signature};
use bettermemory_core::handler_host::{capture_origin_over, raised};
use bettermemory_core::origin_cache::CaptureSignature;
use bettermemory_core::origin_capture::{CaptureReads, Error};
use bettermemory_core::origin_git::{Remote, Root};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;

/// Cheap scripted reads: the declared directory, a fixed signature, every
/// root the directory itself.
struct Reads {
    decl: PyStr,
}

impl CaptureReads for Reads {
    fn declaration(&mut self) -> Result<Option<(PyStr, PyStr)>, Error> {
        Ok(Some((self.decl.clone(), cps("env"))))
    }
    fn process_cwd(&mut self) -> Result<Option<PyStr>, Error> {
        Ok(None)
    }
    fn realpath(&mut self, path: &[u32]) -> Result<Option<PyStr>, Error> {
        Ok(Some(path.to_vec()))
    }
    fn flavour(&self) -> Flavour {
        Flavour::Posix
    }
    fn monotonic(&mut self) -> f64 {
        1.0
    }
    fn wall(&mut self) -> f64 {
        1.0
    }
    fn signature(&mut self, _: &[u32], _: bool) -> Result<CaptureSignature, Error> {
        Ok(CaptureSignature {
            base: Signature {
                first: First::GitDir(b"s".to_vec()),
                head: None,
                config: None,
                head_file: None,
                refs: None,
                packed: None,
                git_dir: None,
                git_work_tree: None,
                ceilings: None,
            },
            extra: None,
        })
    }
    fn unanswered(&mut self) -> u64 {
        0
    }
    fn probe_worktree_root(&mut self, cwd: &[u32]) -> Result<Root, Error> {
        Ok((Some(cwd.to_vec()), false, None))
    }
    fn remote_url_and_alternates(&mut self, _: &[u32]) -> Result<Remote, Error> {
        Ok((None, Vec::new(), false))
    }
    fn branch(&mut self, _: &[u32]) -> Result<Option<PyStr>, Error> {
        Ok(None)
    }
}

fn captures(n: usize) -> std::time::Duration {
    let dirs: Vec<PyStr> = (0..n).map(|i| cps(&format!("/rb/d{}", i % 100))).collect();
    timing::once(|| {
        for dir in dirs {
            let found = capture_origin_over(&mut Reads { decl: dir }).unwrap();
            assert!(found.origin.worktree_root.is_some());
        }
    })
}

#[test]
fn ten_thousand_captures_through_the_process_cache_grow_linearly() {
    timing::grows_within(
        "handler_host captures",
        timing::TENFOLD,
        &mut || captures(1_000),
        &mut || captures(10_000),
    );
}

#[test]
fn a_declared_path_of_100000_code_points_with_lone_surrogates() {
    let mut decl = cps("/rb/");
    decl.extend((0..100_000u32).map(|i| if i % 7 == 0 { 0xDC80 + i % 64 } else { 0x61 }));
    let found = capture_origin_over(&mut Reads { decl: decl.clone() }).unwrap();
    assert_eq!(found.origin.cwd, Some(decl.clone()));
    assert_eq!(found.origin.worktree_root, Some(decl));
    let long = bettermemory_core::config::Raised {
        class: "RuntimeError",
        message: "x".repeat(1_000_000),
    };
    let e = raised(&Error::Declaration(long));
    assert_eq!(
        (e.class.as_str(), e.message.len()),
        ("RuntimeError", 1_000_000)
    );
}

#[cfg(unix)]
mod live {
    use super::*;
    use bettermemory_core::config::report::SystemFs;
    use bettermemory_core::event_recorder::{EventActor, EventSink, PyException, Recorder};
    use bettermemory_core::fsdata::StdFs;
    use bettermemory_core::git_read_budget::{ReadBudget, Scope};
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
    use bettermemory_core::handler_host::{
        capture_caller, capture_origin, capture_worktree, CaptureParts,
    };
    use bettermemory_core::identity::{Caller, Published, Workspace};
    use bettermemory_core::origin_capture::{std_monotonic, std_wall};
    use bettermemory_core::origin_git::{
        Counts, Level, Line, Logger, RepositoryFiles, RunnerParts,
    };
    use bettermemory_core::origin_gitfiles::root::{ConfigMemo, NotADirectorySeen};
    use bettermemory_core::pyvalue::PyValue;
    use std::cell::RefCell;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::rc::Rc;
    use std::sync::atomic::AtomicI64;

    /// A scripted git, each run counted. With no `repo` every run asks
    /// `rev-parse --show-toplevel` in a folder outside any repository and
    /// exits 128. With one, `rev-parse --show-toplevel` prints it and
    /// every other command exits 1, so each probe after the root logs a
    /// line of its own.
    struct NoRepository {
        runs: usize,
        repo: Option<String>,
    }

    impl GitProcess for NoRepository {
        fn run(
            &mut self,
            argv: &[PyStr],
            _: Option<&[u32]>,
            _: &Env,
            _: Option<&[u8]>,
            _: f64,
        ) -> Spawned {
            self.runs += 1;
            let toplevel = argv.ends_with(&[cps("rev-parse"), cps("--show-toplevel")]);
            if let Some(repo) = &self.repo {
                return if toplevel {
                    Spawned::Exited {
                        returncode: 0,
                        stdout: format!("{repo}\n").into_bytes(),
                        stderr: Vec::new(),
                    }
                } else {
                    Spawned::Exited {
                        returncode: 1,
                        stdout: Vec::new(),
                        stderr: b"fatal: scripted\n".to_vec(),
                    }
                };
            }
            assert!(toplevel);
            Spawned::Exited {
                returncode: 128,
                stdout: Vec::new(),
                stderr: b"fatal: not a git repository (or any of the parent directories): .git\n"
                    .to_vec(),
            }
        }
    }

    /// A scratch folder in the system's temporary directory, removed on
    /// drop, and its path with every link resolved.
    struct Folder(std::path::PathBuf, std::path::PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let made = std::env::temp_dir().join(format!(
                "bettermemory-handler-host-{name}-{}",
                std::process::id(),
            ));
            std::fs::create_dir_all(made.join("home")).unwrap();
            std::fs::create_dir_all(made.join("sub")).unwrap();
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

    /// `body` over the host's parts in `real` (the process directory),
    /// git scripted, each capture under the scope `scope` reads then;
    /// answers what `body` did, how many times git ran and the lines
    /// emitted, in order.
    fn with_parts<T>(
        real: &std::path::Path,
        repo: Option<String>,
        scope: &dyn Fn() -> Scope,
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
        let mut process = NoRepository { runs: 0, repo };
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
            scope,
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
        (answer, process.runs, lines)
    }

    /// No budget: the scope outside any read budget.
    fn unbudgeted() -> Scope {
        Scope::default()
    }

    /// The line one run of git in `dir`, outside any repository, logs.
    fn not_a_repository(dir: &PyStr) -> Line {
        let mut text = cps("git rev-parse exited 128 in ");
        text.extend_from_slice(dir);
        text.extend(cps(
            ": fatal: not a git repository (or any of the parent directories): .git",
        ));
        (Logger::Git, Level::Debug, text)
    }

    /// A published caller whose workspace the header declared.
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
    fn the_request_declared_workspace_is_captured_over_the_host() {
        let folder = Folder::new("declared");
        let real = folder.1.clone();
        let sub = text(&real.join("sub"));
        let published = declaring(sub.clone());
        let (found, runs, lines) = with_parts(&real, None, &unbudgeted, |mut parts| {
            let first = capture_origin(&published, &mut parts).unwrap();
            // The second is a hit in the process's cache: git does not run.
            let again = capture_origin(&published, &mut parts).unwrap();
            assert_eq!(again, first);
            // Nothing declared: the process directory, labelled as such.
            let own = capture_origin(&Published::default(), &mut parts).unwrap();
            assert_eq!(own.origin.cwd, Some(text(&real)));
            assert_eq!(own.origin.source, Some(cps("process-cwd")));
            // A posted cwd is captured as the process cwd it was, whatever
            // the published caller declares.
            let posted = capture_caller(Some(&sub), &published, &mut parts).unwrap();
            assert_eq!(posted.origin.source, Some(cps("process-cwd")));
            assert_eq!(posted.origin.cwd, Some(sub.clone()));
            first
        });
        // One line for each run of git, in the order the captures ran.
        assert_eq!(
            lines,
            [not_a_repository(&sub), not_a_repository(&text(&real))]
        );
        assert_eq!(found.origin.cwd, Some(sub));
        assert_eq!(found.origin.source, Some(cps("header")));
        assert_eq!(found.origin.worktree_root, None, "no repository");
        assert!(!found.git_indeterminate);
        assert_eq!(
            runs, 2,
            "one run for the declared folder, one for the process's"
        );
    }

    struct Rows(Vec<Option<PyValue>>);

    impl EventSink for Rows {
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
            let root = fields.into_iter().find(|(k, _)| *k == cps("worktree_root"));
            self.0.push(root.map(|(_, v)| v));
            Ok(())
        }
    }

    #[test]
    fn the_recorder_captures_for_the_published_caller_over_the_host() {
        let folder = Folder::new("recorder");
        let real = folder.1.clone();
        let declared = text(&real.join("sub"));
        let published = declaring(declared.clone());
        let (answers, runs, lines) = with_parts(&real, None, &unbudgeted, |parts| {
            let mut recorder = Recorder {
                store: Rows(Vec::new()),
                session_id: cps("s"),
                enabled: true,
                worktree_root: Some(cps("/own")),
                attribution: vec![],
                triggered_from: vec![],
                secret_spans: Box::new(|_| Vec::new()),
                declaration: Box::new(|p: &Published| {
                    Ok(p.current()
                        .map(|c| (c.workspace.path.clone().unwrap(), cps("header"))))
                }),
                capture_worktree: capture_worktree(parts),
                warn: Box::new(|_| Ok(())),
            };
            let declared = recorder.worktree_for_request(&published);
            let own = recorder.worktree_for_request(&Published::default());
            (declared, own)
        });
        assert_eq!(answers, (Ok(None), Ok(Some(cps("/own")))));
        assert_eq!(runs, 1, "the declaration's capture, outside any repository");
        assert_eq!(lines, [not_a_repository(&declared)]);
    }

    /// A declared folder that does not exist: the capture answers no
    /// root, and the warning the reference logs on `bettermemory.origin`
    /// reaches the host's logger, once for each capture.
    #[test]
    fn the_recorder_emits_what_its_captures_log() {
        let folder = Folder::new("missing");
        let real = folder.1.clone();
        let missing = text(&real.join("nope"));
        let published = declaring(missing.clone());
        let (answers, runs, lines) = with_parts(&real, None, &unbudgeted, |parts| {
            let mut recorder = Recorder {
                store: Rows(Vec::new()),
                session_id: cps("s"),
                enabled: true,
                worktree_root: Some(cps("/own")),
                attribution: vec![],
                triggered_from: vec![],
                secret_spans: Box::new(|_| Vec::new()),
                declaration: Box::new(|p: &Published| {
                    Ok(p.current()
                        .map(|c| (c.workspace.path.clone().unwrap(), cps("header"))))
                }),
                capture_worktree: capture_worktree(parts),
                warn: Box::new(|_| Ok(())),
            };
            [
                recorder.worktree_for_request(&published),
                recorder.worktree_for_request(&published),
            ]
        });
        assert_eq!(answers, [Ok(None), Ok(None)]);
        assert_eq!(runs, 0, "no git runs for a folder that is not there");
        // `origin._probe_worktree_root`: a warning the first time the
        // folder is met, a debug line after (`first_not_a_directory`).
        let mut said = cps("the origin of ");
        said.extend_from_slice(&missing);
        said.extend(cps(
            " is indeterminate: it is not a directory this host holds",
        ));
        assert_eq!(
            lines,
            [
                (Logger::Origin, Level::Warning, said.clone()),
                (Logger::Origin, Level::Debug, said),
            ]
        );
    }

    /// A recorder's capture closure built once runs each capture under
    /// the scope current when it runs: unbudgeted, git runs; under a
    /// budget whose deadline has passed, the capture raises
    /// `ReadDeadline` with no text, as the reference's `run_git` does.
    #[test]
    fn a_kept_capture_closure_reads_the_current_scope() {
        let folder = Folder::new("scope");
        let real = folder.1.clone();
        let published = declaring(text(&real.join("sub")));
        let current = Rc::new(RefCell::new(Scope::default()));
        let reader = current.clone();
        let scope = move || reader.borrow().clone();
        let (answers, runs, _) = with_parts(&real, None, &scope, |parts| {
            let mut capture = capture_worktree(parts);
            let free = capture(&published);
            let spent = ReadBudget {
                deadline: Some(0.0),
                ..ReadBudget::default()
            };
            *current.borrow_mut() = Scope {
                active: Some(Rc::new(RefCell::new(spent))),
                ..Scope::default()
            };
            let late = capture(&Published::default());
            (free, late)
        });
        assert_eq!(answers.0, Ok(None), "outside any repository");
        let late = answers.1.unwrap_err();
        assert_eq!(
            (late.class.as_str(), late.message.len()),
            ("ReadDeadline", 0)
        );
        assert_eq!(runs, 1, "no git runs once the budget is spent");
    }

    /// A capture inside a repository whose probes after the root each
    /// fail: every line its runner logged reaches `emit`, in the order
    /// the probes ran.
    #[test]
    fn a_capture_emits_its_lines_in_order() {
        let folder = Folder::new("lines");
        let real = folder.1.clone();
        let repo = real.join("sub");
        for dir in [".git/objects", ".git/refs/heads"] {
            std::fs::create_dir_all(repo.join(dir)).unwrap();
        }
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            repo.join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n",
        )
        .unwrap();
        let published = declaring(text(&repo));
        let named = repo.to_str().unwrap().to_owned();
        let (found, runs, lines) = with_parts(&real, Some(named), &unbudgeted, |mut parts| {
            capture_origin(&published, &mut parts)
        });
        let root = text(&repo);
        assert_eq!(found.unwrap().origin.worktree_root, Some(root.clone()));
        assert_eq!(runs, 4, "the root, the remote twice, the branch");
        let failed = |command: &str| {
            let mut said = cps(&format!("git {command} exited 1 in "));
            said.extend_from_slice(&root);
            said.extend(cps(": fatal: scripted"));
            (Logger::Git, Level::Debug, said)
        };
        // `remote get-url origin`, then `remote`, then `symbolic-ref`.
        assert_eq!(
            lines,
            [failed("remote"), failed("remote"), failed("symbolic-ref")]
        );
    }
}
