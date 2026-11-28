//! `origin_capture` under hostile input: ten thousand captures through
//! the cache's cap, long and surrogate-escaped paths, a path of many
//! separators; no panic, linear time; `host_realpath`'s walk of the text
//! against `fsdata::realpath`'s walk of the bytes over random trees; and
//! the production reads over scratch folders: one that is no repository,
//! a declared workspace, a name spelled by its escapes, and the
//! signature's machine config read at the clock's time.

mod timing;

use std::sync::Mutex;

use bettermemory_core::fsdata::realpath::realpath;
use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::githead::signature::{First, Signature};
use bettermemory_core::gitsystem::record::surrogateescape;
use bettermemory_core::origin_cache::{CaptureSignature, OriginCache, ORIGIN_CACHE_CAP};
use bettermemory_core::origin_capture::{capture, host_realpath, CaptureReads, Error, Registry};
use bettermemory_core::origin_git::{Remote, Root};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;

fn sig(token: u64) -> CaptureSignature {
    CaptureSignature {
        base: Signature {
            first: First::GitDir(token.to_le_bytes().to_vec()),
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
    }
}

/// Reads that answer at once: a checkout with a remote, its clock moved
/// by the caller.
struct Quick {
    now: f64,
    remote: bool,
}

impl CaptureReads for Quick {
    fn declaration(&mut self) -> Result<Option<(PyStr, PyStr)>, Error> {
        Ok(None)
    }
    fn process_cwd(&mut self) -> Result<Option<PyStr>, Error> {
        Ok(Some(cps("/w/proc")))
    }
    fn realpath(&mut self, path: &[u32]) -> Result<Option<PyStr>, Error> {
        Ok(Some(path.to_vec()))
    }
    fn flavour(&self) -> Flavour {
        Flavour::Posix
    }
    fn monotonic(&mut self) -> f64 {
        self.now
    }
    fn wall(&mut self) -> f64 {
        self.now + 1.0e9
    }
    fn signature(&mut self, _: &[u32], _: bool) -> Result<CaptureSignature, Error> {
        Ok(sig(1))
    }
    fn unanswered(&mut self) -> u64 {
        0
    }
    fn probe_worktree_root(&mut self, cwd: &[u32]) -> Result<Root, Error> {
        Ok((Some(cwd.to_vec()), false, None))
    }
    fn remote_url_and_alternates(&mut self, _: &[u32]) -> Result<Remote, Error> {
        let url = self.remote.then(|| cps("https://h/o/r"));
        Ok((url, vec![cps("gh:o/r")], false))
    }
    fn branch(&mut self, _: &[u32]) -> Result<Option<PyStr>, Error> {
        Ok(Some(cps("main")))
    }
}

struct Ignored;
impl Registry for Ignored {
    fn register(&self, _: PyStr, _: Vec<PyStr>) {}
}

/// A seeded walk over `dirs` directories, `n` captures, the clock moving
/// a second each so entries expire and return.
fn walk(n: u64, dirs: u64, cache: &Mutex<OriginCache>) -> Vec<PyStr> {
    let keys: Vec<PyStr> = (0..dirs).map(|i| cps(&format!("/w/d{i}"))).collect();
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    let mut reads = Quick {
        now: 0.0,
        remote: true,
    };
    for _ in 0..n {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let key = &keys[(state % dirs) as usize];
        reads.now += 1.0;
        let found = capture(Some(key), None, &mut reads, cache, &Ignored).unwrap();
        assert_eq!(found.origin.cwd.as_ref(), Some(key));
    }
    keys
}

#[test]
fn ten_thousand_captures_hold_the_cap() {
    let cache = Mutex::new(OriginCache::default());
    let keys = walk(10_000, 300, &cache);
    let held = cache.lock().unwrap();
    let kept = keys.iter().filter(|k| held.lookup(k).is_some()).count();
    assert_eq!(kept, ORIGIN_CACHE_CAP, "a full cache holds exactly the cap");
}

#[test]
fn captures_take_linear_time() {
    timing::grows_within(
        "1,000 and 10,000 captures over 300 directories",
        timing::TENFOLD,
        &mut || {
            let cache = Mutex::new(OriginCache::default());
            timing::once(|| walk(1_000, 300, &cache))
        },
        &mut || {
            let cache = Mutex::new(OriginCache::default());
            timing::once(|| walk(10_000, 300, &cache))
        },
    );
}

#[test]
fn long_and_surrogate_escaped_paths() {
    let cache = Mutex::new(OriginCache::default());
    let mut reads = Quick {
        now: 0.0,
        remote: false,
    };
    let mut long: PyStr = cps("/w/");
    for i in 0..100_000u32 {
        long.push(if i % 7 == 0 {
            0xDC80 + i % 128
        } else {
            0x61 + i % 26
        });
    }
    let found = capture(Some(&long), None, &mut reads, &cache, &Ignored).unwrap();
    assert_eq!(found.origin.cwd.as_ref(), Some(&long));
    assert!(cache.lock().unwrap().lookup(&long).is_some());
    let mut slashes: PyStr = vec![u32::from(b'/'); 200_000];
    slashes.extend(cps("w"));
    let found = capture(Some(&slashes), None, &mut reads, &cache, &Ignored).unwrap();
    assert_eq!(found.origin.cwd, Some(cps("/w")));
    let lone = [cps("/w/"), vec![0xD800, 0xDFFF, 0x10_FFFF]].concat();
    let found = capture(Some(&lone), None, &mut reads, &cache, &Ignored).unwrap();
    assert_eq!(found.origin.cwd, Some(lone));
}

#[test]
fn clocks_at_their_bounds() {
    for now in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MAX, -0.0] {
        let cache = Mutex::new(OriginCache::default());
        let mut reads = Quick { now, remote: true };
        let key = cps("/w/r");
        capture(Some(&key), None, &mut reads, &cache, &Ignored).unwrap();
        capture(Some(&key), None, &mut reads, &cache, &Ignored).unwrap();
    }
}

fn xorshift(state: &mut u64, n: usize) -> usize {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    (*state % n as u64) as usize
}

/// Where the text round-trips through `os.fsencode` and `os.fsdecode`
/// (a path decoded from bytes), the walk of the text answers what the
/// walk of the bytes answers, decoded: folders, files and links in
/// random trees, loops among them, absolute and relative targets, names
/// that are no UTF-8.
#[test]
fn the_text_walk_agrees_with_the_bytes_walk_where_the_text_round_trips() {
    const NAMES: [&[u8]; 8] = [b"a", b"b", b"\xc3\xa9", b"caf\xe9", b"l", b"..", b".", b""];
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let path_of = |state: &mut u64, names: usize, absolute: bool| -> Vec<u8> {
        let mut path = if absolute { b"/w".to_vec() } else { Vec::new() };
        for i in 0..1 + xorshift(state, 4) {
            if absolute || i > 0 {
                path.push(b'/');
            }
            path.extend_from_slice(NAMES[xorshift(state, names)]);
        }
        path
    };
    for case in 0..3_000 {
        let mut fs = MemFs::new(Flavour::Posix);
        for _ in 0..1 + xorshift(&mut state, 6) {
            let at = path_of(&mut state, 5, true);
            let node = match xorshift(&mut state, 3) {
                0 => Node::Dir,
                1 => Node::File(Vec::new()),
                _ => {
                    let absolute = xorshift(&mut state, 2) == 0;
                    Node::Link(path_of(&mut state, NAMES.len(), absolute))
                }
            };
            fs.insert(&at, node);
        }
        let absolute = xorshift(&mut state, 3) > 0;
        let bytes = path_of(&mut state, NAMES.len(), absolute);
        let cwd: &[u8] = [&b"/w"[..], b"/w/a", b"/w/\xc3\xa9"][xorshift(&mut state, 3)];
        let text = surrogateescape(&bytes);
        let cwd_text = surrogateescape(cwd);
        let walked = realpath(&fs, Flavour::Posix, &bytes, cwd).unwrap();
        let found = host_realpath(&fs, Flavour::Posix, &text, &mut || Some(cwd_text.clone()));
        assert_eq!(
            found,
            Ok(Some(surrogateescape(&walked))),
            "case {case}: {:?} in {:?} over {:?}",
            String::from_utf8_lossy(&bytes),
            String::from_utf8_lossy(cwd),
            fs.nodes
        );
    }
}

#[cfg(unix)]
mod live {
    use super::*;
    use bettermemory_core::config::report::SystemFs;
    use bettermemory_core::fsdata::StdFs;
    use bettermemory_core::git_read_budget::Scope;
    use bettermemory_core::git_run::{GitProcess, Spawned};
    use bettermemory_core::gitconfig::paths::Machine;
    use bettermemory_core::gitconfig::remotes::{self, Inputs, Sources};
    use bettermemory_core::gitconfig::stamped::{
        machine_config_reads, Key, StampedReads, FRESH_SECONDS,
    };
    use bettermemory_core::gitfile_rule::discovery::Rule;
    use bettermemory_core::gitfile_rule::follow::{fsencode, NoRecords};
    use bettermemory_core::gitfile_rule::format::GitFacts;
    use bettermemory_core::gitfile_rule::gitdir::Ctx;
    use bettermemory_core::githead::discovery::{Env as HeadEnv, Host};
    use bettermemory_core::gitsystem::ask::Env;
    use bettermemory_core::identity::{Published, ENV_WORKSPACE};
    use bettermemory_core::origin_capture::{std_monotonic, std_wall, Live};
    use bettermemory_core::origin_git::{Context, Counts, OriginRunner, RepositoryFiles};
    use bettermemory_core::origin_gitfiles::root::{ConfigMemo, NotADirectorySeen};
    use bettermemory_core::origin_match::OriginMatcher;
    use std::cell::Cell;
    use std::ffi::OsString;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::MetadataExt;
    use std::process::Command;
    use std::sync::atomic::AtomicI64;

    fn os(value: &[u32]) -> OsString {
        OsString::from_vec(fsencode(value).unwrap())
    }

    /// The git on PATH, each run counted.
    struct LocalGit {
        runs: usize,
    }

    impl GitProcess for LocalGit {
        fn run(
            &mut self,
            argv: &[PyStr],
            cwd: Option<&[u32]>,
            env: &Env,
            _: Option<&[u8]>,
            _: f64,
        ) -> Spawned {
            self.runs += 1;
            let done = Command::new(os(&argv[0]))
                .args(argv[1..].iter().map(|arg| os(arg)))
                .current_dir(os(cwd.unwrap()))
                .env_clear()
                .envs(env.iter().map(|(k, v)| (os(k), os(v))))
                .output();
            match done {
                Ok(done) => Spawned::Exited {
                    returncode: i64::from(done.status.code().unwrap()),
                    stdout: done.stdout,
                    stderr: done.stderr,
                },
                Err(e) => Spawned::NotFound(cps(&e.to_string())),
            }
        }
    }

    /// A scratch folder in the system's temporary directory, removed on
    /// drop, and its path with every link resolved.
    struct Folder(std::path::PathBuf, std::path::PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let made = std::env::temp_dir().join(format!(
                "bettermemory-origin-capture-{name}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            std::fs::create_dir_all(made.join("home")).unwrap();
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

    type LiveReads<'a, 'r> = Live<'a, 'r, StdFs, StdFs, NoRecords, StdFs>;

    const NULL: &str = "/dev/null";

    /// `body` over the production reads in `real`, git's discovery bounded
    /// by `GIT_CEILING_DIRECTORIES` at the folder's parent (in the runner's
    /// environment and discovery's), so a temporary directory inside some
    /// checkout changes nothing; `workspace` is what the environment gives
    /// for `BETTERMEMORY_WORKSPACE`, `global` the file `GIT_CONFIG_GLOBAL`
    /// names. Answers what `body` did and how many times git ran.
    fn with_live<T>(
        real: &std::path::Path,
        workspace: Option<PyStr>,
        global: &str,
        clock: &dyn Fn() -> f64,
        body: impl FnOnce(&mut LiveReads<'_, '_>) -> T,
    ) -> (T, usize) {
        let root = real.as_os_str().as_bytes();
        let home = real.join("home");
        let ceiling = real.parent().unwrap().to_str().unwrap().to_owned();
        let path = std::env::var("PATH").unwrap_or_default();
        let env: Env = [
            ("PATH", path.as_str()),
            ("HOME", home.to_str().unwrap()),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", global),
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
                git_config_global: Some(global.as_bytes().to_vec()),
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
        let mut process = LocalGit { runs: 0 };
        let mut seen = NotADirectorySeen::new();
        let mut counts = Counts::default();
        let scope = Scope::default();
        let global = AtomicI64::new(0);
        let mut runner = OriginRunner::new(
            Context {
                flavour: Flavour::Posix,
                scope: &scope,
                clock: &std_monotonic,
                env: &env,
                global_unanswered: &global,
                first_not_a_directory: &mut seen,
            },
            &mut process,
            &mut files,
            &mut counts,
        );
        let published = Published::default();
        let config_fs = SystemFs {
            home: Some(home.to_str().unwrap().to_owned()),
            cwd: Some(real.to_str().unwrap().to_owned()),
        };
        let mut stamped = StampedReads::default();
        let mut environ =
            |name: &str| -> Option<PyStr> { workspace.clone().filter(|_| name == ENV_WORKSPACE) };
        let cwd_text = text(real);
        let mut getcwd = || Some(cwd_text.clone());
        let answer = body(&mut Live {
            published: &published,
            environ: &mut environ,
            config_fs: &config_fs,
            getcwd: &mut getcwd,
            monotonic: clock,
            wall: &std_wall,
            rule: &rule,
            host: &host,
            head_env: &head_env,
            stamped: &mut stamped,
            inputs: &inputs,
            darwin: cfg!(target_os = "macos"),
            runner: &mut runner,
        });
        drop(runner);
        (answer, process.runs)
    }

    #[test]
    fn the_production_reads_answer_a_folder_outside_any_repository() {
        let folder = Folder::new("outside");
        let real = &folder.1;
        let cwd_text = text(real);
        let cache = Mutex::new(OriginCache::default());
        let matcher = OriginMatcher::new();
        let (_, runs) = with_live(real, None, NULL, &std_monotonic, |live| {
            // The folder is spelled through a link where the system's
            // temporary folder is one (macOS's /var): realpath resolves it.
            let spelled = text(&folder.0);
            let found = capture(Some(&spelled), None, live, &cache, &matcher).unwrap();
            assert_eq!(found.origin.cwd, Some(cwd_text.clone()));
            assert_eq!(found.origin.worktree_root, None, "no repository");
            assert_eq!((found.origin.repo, found.origin.branch), (None, None));
            assert!(!found.git_indeterminate);
            assert!(cache.lock().unwrap().lookup(&cwd_text).is_some(), "kept");
            let again = capture(None, None, live, &cache, &matcher).unwrap();
            assert_eq!(again.origin.cwd, Some(cwd_text.clone()));
            assert_eq!(again.origin.source, Some(cps("process-cwd")));
        });
        assert_eq!(runs, 1, "the second capture is a hit");
    }

    /// The declared path is spelled by the host's `PosixPath`
    /// (`identity.workspace_declaration` under the reads' flavour).
    #[test]
    fn a_declared_workspace_is_spelled_by_the_posix_flavour() {
        let folder = Folder::new("declared");
        let real = &folder.1;
        std::fs::create_dir(real.join("sub")).unwrap();
        let declared = [text(real), cps("//sub/")].concat();
        let cache = Mutex::new(OriginCache::default());
        let (found, _) = with_live(real, Some(declared), NULL, &std_monotonic, |live| {
            capture(None, None, live, &cache, &OriginMatcher::new())
        });
        let found = found.unwrap();
        assert_eq!(found.origin.cwd, Some(text(&real.join("sub"))));
        assert_eq!(found.origin.source, Some(cps("env")));
        assert_eq!(found.origin.worktree_root, None);
    }

    /// `identity::workspace_declaration` declines a declared path
    /// holding a lone surrogate (a `BETTERMEMORY_WORKSPACE` of bytes that
    /// are no UTF-8), where the reference captures
    /// `Origin(cwd='/w/caf\udce9', source='env', ...)`: a gap of
    /// `identity`, recorded in the unit's README section.
    #[test]
    fn a_declared_workspace_holding_a_lone_surrogate_declines() {
        let folder = Folder::new("lone");
        let declared = [cps("/w/caf"), vec![0xDCE9]].concat();
        let cache = Mutex::new(OriginCache::default());
        let (found, runs) = with_live(&folder.1, Some(declared), NULL, &std_monotonic, |live| {
            capture(None, None, live, &cache, &OriginMatcher::new())
        });
        match found {
            Err(Error::Declaration(raised)) => assert_eq!(raised.class, "NotPorted"),
            other => panic!("not the declaration's decline: {other:?}"),
        }
        assert_eq!(runs, 0);
    }

    /// `host_realpath` over the host's file system: a name spelled by the
    /// escapes of its UTF-8 bytes keeps that text, through `capture` too.
    #[test]
    fn the_host_file_system_keeps_a_names_escaped_text() {
        let folder = Folder::new("escaped");
        let real = &folder.1;
        std::fs::create_dir(real.join("\u{e9}")).unwrap();
        std::os::unix::fs::symlink("\u{e9}", real.join("l")).unwrap();
        let escaped = [text(real), cps("/"), vec![0xDCC3, 0xDCA9]].concat();
        let realpath = |path: &[u32], cwd: Option<PyStr>| {
            host_realpath(&StdFs, Flavour::Posix, path, &mut || cwd.clone()).unwrap()
        };
        assert_eq!(realpath(&escaped, None), Some(escaped.clone()));
        let through = [escaped.clone(), cps("/../l")].concat();
        assert_eq!(realpath(&through, None), Some(text(&real.join("\u{e9}"))));
        let nul = [text(real), vec![0], cps("x")].concat();
        assert_eq!(realpath(&nul, None), None, "a NUL is ValueError");
        let lone = [text(real), cps("/"), vec![0xD800]].concat();
        assert_eq!(realpath(&lone, None), None, "unencodable");
        assert_eq!(realpath(&cps("a/b"), None), None, "getcwd raised");
        let in_real = realpath(&cps("a/../b"), Some(text(real)));
        assert_eq!(in_real, Some(text(&real.join("b"))));

        let cache = Mutex::new(OriginCache::default());
        let (found, _) = with_live(real, None, NULL, &std_monotonic, |live| {
            capture(Some(&escaped), None, live, &cache, &OriginMatcher::new())
        });
        let found = found.unwrap();
        assert_eq!(
            found.origin.cwd,
            Some(escaped.clone()),
            "not the decoded name"
        );
        assert!(cache.lock().unwrap().lookup(&escaped).is_some());
    }

    /// `Live::signature` reads the machine config with the clock's time:
    /// a read marked fresh under `FRESH_SECONDS` before is reused as
    /// kept, its file not asked; one marked longer before is stamped
    /// again, and the file, changed since, read again.
    #[test]
    fn the_signature_reads_the_machine_config_at_the_clocks_time() {
        let folder = Folder::new("stamps");
        let real = &folder.1;
        let repo = real.join("repo");
        let global = real.join("gitconfig");
        std::fs::write(&global, "[user]\n\tname = a\n").unwrap();
        let made = Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", real.join("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &global)
            .status()
            .unwrap();
        assert!(made.success());
        let start = text(&repo);
        let git_dir = repo.join(".git").as_os_str().as_bytes().to_vec();
        let now = Cell::new(0.0);
        let clock = || now.get();
        let marks = |reads: &StampedReads| -> Vec<(Key, u64)> {
            reads
                .kept()
                .into_iter()
                .map(|(k, m)| (k.clone(), m))
                .collect()
        };
        let named = global.to_str().unwrap();
        let ((), _) = with_live(real, None, named, &clock, |live| {
            for (i, (later, reused)) in [(0.5, true), (FRESH_SECONDS, false)]
                .into_iter()
                .enumerate()
            {
                live.stamped.clear();
                let inputs = live.inputs;
                machine_config_reads(&mut *live.stamped, &StdFs, inputs, &git_dir, &mut || 5.0)
                    .unwrap();
                let before = marks(&*live.stamped);
                assert_eq!(before.len(), 1, "the global config, read once");
                std::fs::write(&global, format!("[user]\n\tname = {}\n", "b".repeat(i + 2)))
                    .unwrap();
                now.set(5.0 + later);
                let signature = live.signature(&start, true).unwrap();
                assert!(signature.extra.is_some(), "the signature of a repository");
                // The repository's own config is read beside it; the
                // machine's keeps its mark where it was reused.
                let after = marks(&*live.stamped);
                let mark = after.iter().find(|(k, _)| *k == before[0].0).map(|e| e.1);
                assert_eq!(
                    mark == Some(before[0].1),
                    reused,
                    "{later} seconds later: {before:?}, then {after:?}"
                );
            }
        });
    }
}
