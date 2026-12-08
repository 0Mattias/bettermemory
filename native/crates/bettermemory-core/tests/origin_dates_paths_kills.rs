//! Inputs a plausible wrong port of `origin_dates::paths` answers otherwise
//! than the reference: a failed log read as a phantom, the argv, standard
//! input or timeout not the reference's, the root asked though one is
//! given, a cut never checked answered as complete (ENG-233's case) or
//! that check asked of the classifying reader, the checked cut compared
//! for equality instead of inclusion, the cut not read again after the
//! log, the stamps not compared, an unread stamp passed, a check made
//! where no shallow file is named, a TREESAME merge counted, the pairs
//! sorted by hash or unstably, the classifying reader's lines split on
//! line feeds alone, the Windows flavour's decline or a NUL's ValueError
//! swallowed, the Windows flavour's files read as naming no shallow file,
//! an error of the cut check read as held, and a key's root encoded
//! otherwise than `os.fsencode`.

use bettermemory_core::fsdata::realpath::Unresolved;
use bettermemory_core::fsdata::{Flavour, MemFs, Node, OsError};
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::git_run::{GitProcess, Spawned};
use bettermemory_core::gitfile_rule::bounded::Hung;
use bettermemory_core::gitfile_rule::discovery::{Reading, Rule};
use bettermemory_core::gitfile_rule::follow::NoRecords;
use bettermemory_core::gitfile_rule::format::GitFacts;
use bettermemory_core::gitfile_rule::gitdir::{Ctx, Failure};
use bettermemory_core::githead::discovery::{Env as HeadEnv, Found, Host, Owners};
use bettermemory_core::githead::signature::CtxRefs;
use bettermemory_core::githead::GitDir;
use bettermemory_core::gitsystem::ask::{Env, PINS};
use bettermemory_core::origin_dates::memo::{Place, ShallowHold};
use bettermemory_core::origin_dates::paths::{self as p, Asks, HostFiles, ShallowFiles};
use bettermemory_core::origin_git::{self, Context, Counts, Files, OriginRunner};
use bettermemory_core::origin_gitfiles::facts::{Held, HoldFault};
use bettermemory_core::origin_gitfiles::root::NotADirectorySeen;
use bettermemory_core::origin_history::{Cut, Key, TimestampsMemo, AS_STORED_CONFIG};
use bettermemory_core::origin_reach::{Error, Reads};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use std::collections::VecDeque;
use std::sync::atomic::AtomicI64;
use std::sync::Arc;

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const C: &str = "cccccccccccccccccccccccccccccccccccccccc";
const H: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

/// One process the runner started: its words after the pins and the
/// as-stored config, its standard input, its timeout and its folder.
#[derive(Debug)]
struct Asked {
    words: Vec<String>,
    stdin: Option<Vec<u8>>,
    timeout: f64,
    cwd: String,
}

struct Proc {
    replies: VecDeque<(i64, String)>,
    asked: Vec<Asked>,
}
impl GitProcess for Proc {
    fn run(
        &mut self,
        argv: &[PyStr],
        cwd: Option<&[u32]>,
        _: &Env,
        stdin: Option<&[u8]>,
        timeout: f64,
    ) -> Spawned {
        let skip = 1 + PINS.len() + AS_STORED_CONFIG.len();
        self.asked.push(Asked {
            words: argv[skip..].iter().map(|a| to_string(a).unwrap()).collect(),
            stdin: stdin.map(<[u8]>::to_vec),
            timeout,
            cwd: to_string(cwd.unwrap()).unwrap(),
        });
        let (returncode, out) = self.replies.pop_front().expect("a scripted reply");
        Spawned::Exited {
            returncode,
            stdout: out.into_bytes(),
            stderr: Vec::new(),
        }
    }
}

struct Agree;
impl Files for Agree {
    fn reading(&mut self, _: &[u8]) -> Result<Option<Reading>, origin_git::Error> {
        Ok(None)
    }
    fn stat_dir(&self, _: &[u8]) -> Result<bool, Failure> {
        Ok(true)
    }
    fn refused_root(&mut self, _: &[u8]) -> Result<(Option<Vec<u8>>, bool), origin_git::Error> {
        unreachable!()
    }
    fn agrees(&mut self, _: &[u8], _: &[u8]) -> Result<bool, origin_git::Error> {
        Ok(true)
    }
    fn resolve(&mut self, _: &[u8]) -> Result<Vec<u8>, Unresolved> {
        unreachable!()
    }
}

/// The files' pair `toplevel_and_head_from_files` reads (None: no
/// repository), a root resolving to itself.
struct Pair(Option<(&'static str, &'static str)>);
impl Reads for Pair {
    fn flavour(&self) -> Flavour {
        Flavour::Posix
    }
    fn find_gitdir(&mut self, _: &[u8]) -> Option<Found> {
        let (root, _) = self.0?;
        Some(Found {
            gd: GitDir {
                gitdir: b"G".to_vec(),
                commondir: b"G".to_vec(),
            },
            worktree_root: root.as_bytes().to_vec(),
        })
    }
    fn head_sha(&mut self, _: &GitDir) -> Option<String> {
        self.0.map(|(_, head)| head.to_owned())
    }
    fn config_moves_worktree(&mut self, _: &GitDir) -> Result<bool, Error> {
        Ok(false)
    }
    fn machine_config_dies(&mut self, _: &[u8]) -> Result<bool, Error> {
        Ok(false)
    }
    fn spelled_as_git(&mut self, root: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        Ok(Some(root.to_vec()))
    }
    fn resolve(&mut self, path: &[u8]) -> Result<Vec<u8>, Unresolved> {
        Ok(path.to_vec())
    }
    fn cuts(&mut self, _: &[u8]) -> Result<Option<Cut>, Error> {
        unreachable!()
    }
}

/// The cut check's files: a shallow file at `S` (or none), the cuts read
/// in turn, the hold's answer and the stamps' check.
struct Sf {
    shallow: bool,
    cuts: VecDeque<Result<Option<Cut>, Failure>>,
    hold: Result<(), HoldFault>,
    dirs: bool,
    log: Vec<&'static str>,
}
impl Sf {
    fn new(shallow: bool, cuts: Vec<Result<Option<Cut>, Failure>>) -> Sf {
        Sf {
            shallow,
            cuts: cuts.into(),
            hold: Ok(()),
            dirs: true,
            log: Vec::new(),
        }
    }
}
impl ShallowFiles for Sf {
    fn shallow_file(&mut self, _: &[u8], _: bool) -> Result<Option<Vec<u8>>, Failure> {
        self.log.push("shallow");
        Ok(self.shallow.then(|| b"S".to_vec()))
    }
    fn cuts_in(&mut self, _: &[u8]) -> Result<Option<Cut>, Failure> {
        self.log.push("cuts_in");
        self.cuts.pop_front().expect("a scripted cut")
    }
    fn hold_directory(&mut self, path: &[u8], held: &mut Held) -> Result<(), HoldFault> {
        self.log.push("hold");
        held.insert(path.to_vec(), (1, 2));
        self.hold.clone()
    }
    fn directories_held(&mut self, _: &Held) -> bool {
        self.log.push("dirs");
        self.dirs
    }
    fn located_key(&mut self, _: &[u8]) -> Option<Key> {
        self.log.push("located");
        None
    }
}

fn cut(names: &[&str]) -> Option<Cut> {
    Some(names.iter().map(|n| cps(n)).collect())
}

fn c(names: &[&str]) -> Result<Option<Cut>, Failure> {
    Ok(cut(names))
}

fn memo(entries: &[(&str, &str, &[&str])]) -> TimestampsMemo<()> {
    let mut memo = TimestampsMemo::new();
    for (root, head, names) in entries {
        let key = (cps(root), cps(head));
        assert!(memo.remember(&key, Arc::new(Vec::new()), None, cut(names).unwrap()));
    }
    memo
}

/// Runs `f` over a runner answering `replies` in turn; gives its answer,
/// the processes asked and the failed calls.
fn with<T, P: ShallowFiles>(
    replies: &[(i64, &str)],
    files: &mut P,
    memo: &TimestampsMemo<()>,
    pair: Option<(&'static str, &'static str)>,
    f: impl FnOnce(&mut Asks<'_, '_, (), P>) -> T,
) -> (T, Vec<Asked>, i64) {
    let mut process = Proc {
        replies: replies.iter().map(|(c, o)| (*c, (*o).to_owned())).collect(),
        asked: Vec::new(),
    };
    let mut agree = Agree;
    let mut counts = Counts::default();
    let mut seen = NotADirectorySeen::new();
    let (scope, global, env) = (Scope::default(), AtomicI64::new(0), Env::new());
    let mut runner = OriginRunner::new(
        Context {
            flavour: Flavour::Posix,
            scope: &scope,
            clock: &|| 0.,
            env: &env,
            global_unanswered: &global,
            first_not_a_directory: &mut seen,
        },
        &mut process,
        &mut agree,
        &mut counts,
    );
    let mut reads = Pair(pair);
    let mut asks = Asks {
        runner: &mut runner,
        reads: &mut reads,
        files,
        memo,
    };
    let out = f(&mut asks);
    let failed = runner.failed_git_calls();
    drop(runner);
    assert!(process.replies.is_empty(), "replies left");
    (out, process.asked, failed)
}

fn specs() -> Vec<PyStr> {
    vec![cps("a.txt")]
}

fn ts<P: ShallowFiles>(a: &mut Asks<'_, '_, (), P>) -> Result<Option<usize>, Error> {
    p::commit_author_timestamps_touching_pathspecs(a, Some(b"R"), &specs(), Some(&cps("T")))
        .map(|d| d.map(|d| d.len()))
}

fn paths<P: ShallowFiles>(a: &mut Asks<'_, '_, (), P>) -> Result<Option<bool>, Error> {
    p::paths_in_history(a, Some(b"R"), &specs(), Some(&cps("T")))
}

const ONE: &str = "\u{1}100\na.txt\n";

#[test]
fn a_failed_log_is_none_and_a_clean_empty_one_is_empty() {
    let none = memo(&[]);
    let mut f = Sf::new(false, vec![]);
    assert_eq!(with(&[(128, "")], &mut f, &none, None, ts).0, Ok(None));
    assert_eq!(with(&[(0, "")], &mut f, &none, None, ts).0, Ok(Some(0)));
    assert_eq!(with(&[(1, "")], &mut f, &none, None, paths).0, Ok(None));
    assert_eq!(
        with(&[(0, "")], &mut f, &none, None, paths).0,
        Ok(Some(false))
    );
    // Records that frame to nothing are a clean empty log too.
    let merges = "\u{1}100\n\u{1}200\n";
    assert_eq!(with(&[(0, merges)], &mut f, &none, None, ts).0, Ok(Some(0)));
}

#[test]
fn the_argv_stdin_and_timeout_are_the_references() {
    let none = memo(&[]);
    let mut f = Sf::new(false, vec![]);
    let (_, asked, _) = with(&[(0, ONE)], &mut f, &none, None, |a| {
        p::commit_author_sha_pairs_touching_pathspecs(
            a,
            Some(b"R"),
            &[cps("a.txt"), [cps("d"), vec![0xDCFF]].concat()],
            Some(&cps("T")),
        )
    });
    assert_eq!(asked.len(), 1, "no root is asked where one is given");
    let words = [
        "-c",
        "core.precomposeUnicode=false",
        "log",
        "--format=\u{1}%at %H",
        "--stdin",
        "--full-history",
        "--text",
        "--ignore-submodules=none",
        if cfg!(windows) {
            "-Onul"
        } else {
            "-O/dev/null"
        },
        "--no-renames",
        "-c",
        "--name-only",
    ];
    assert_eq!(asked[0].words, words);
    assert_eq!(
        asked[0].stdin.as_deref(),
        Some(&b"HEAD\n--\na.txt\nd\xff\n"[..])
    );
    assert_eq!(asked[0].timeout, 5.0);
    assert_eq!(asked[0].cwd, "T");
}

#[test]
fn the_root_is_asked_only_without_one() {
    let none = memo(&[]);
    let mut f = Sf::new(false, vec![]);
    let (r, asked, _) = with(&[(128, "")], &mut f, &none, None, |a| {
        p::paths_in_history(a, Some(b"R"), &specs(), None)
    });
    assert_eq!(r, Ok(None));
    assert_eq!(asked[0].words, ["rev-parse", "--show-toplevel"]);
    assert_eq!(asked[0].cwd, "R");
    assert!(f.log.is_empty(), "no file is read without a root");
}

#[test]
fn a_cut_never_checked_declines_counting_but_not_classifying() {
    let none = memo(&[]);
    let mut f = Sf::new(true, vec![c(&[A]), c(&[A])]);
    let (r, _, failed) = with(&[(0, ONE)], &mut f, &none, None, ts);
    assert_eq!((r, failed), (Ok(None), 1));
    assert!(f.log.contains(&"located"));
    let mut f = Sf::new(true, vec![c(&[A]), c(&[A])]);
    let (r, _, failed) = with(&[(0, "\u{1}x\na\n")], &mut f, &none, None, |a| {
        p::paths_in_history(a, Some(b"R"), &specs(), Some(&cps("T")))
    });
    // A value that is no hash declines; a hash under the same cut is true.
    assert_eq!((r, failed), (Ok(None), 1));
    let mut f = Sf::new(true, vec![c(&[A]), c(&[A])]);
    let hashed = format!("\u{1}{A}\na\n");
    let (r, _, failed) = with(&[(0, &hashed)], &mut f, &none, None, paths);
    assert_eq!((r, failed), (Ok(Some(true)), 0));
    assert!(!f.log.contains(&"located"), "classifying needs no history");
}

#[test]
fn a_checked_cut_holds_a_subset() {
    let wider = memo(&[("T", H, &[A, B])]);
    let mut f = Sf::new(true, vec![c(&[A]), c(&[A])]);
    let pair = Some(("T", H));
    assert_eq!(with(&[(0, ONE)], &mut f, &wider, pair, ts).0, Ok(Some(1)));
    let other = memo(&[("T", H, &[B])]);
    let mut f = Sf::new(true, vec![c(&[A]), c(&[A])]);
    assert_eq!(with(&[(0, ONE)], &mut f, &other, pair, ts).0, Ok(None));
    // An empty cut needs no checked history at all.
    let mut f = Sf::new(true, vec![c(&[]), c(&[])]);
    assert_eq!(
        with(&[(0, ONE)], &mut f, &memo(&[]), None, ts).0,
        Ok(Some(1))
    );
    assert!(!f.log.contains(&"located"));
}

#[test]
fn the_cut_is_read_again_after_the_log() {
    let checked = memo(&[("T", H, &[A, B])]);
    let mut f = Sf::new(true, vec![c(&[A]), c(&[A, B])]);
    let (r, _, failed) = with(&[(0, ONE)], &mut f, &checked, Some(("T", H)), ts);
    assert_eq!((r, failed), (Ok(None), 1));
    assert_eq!(
        f.log,
        ["shallow", "cuts_in", "shallow", "hold", "cuts_in"],
        "a moved cut declines before the checked one is looked up"
    );
    // A phantom read under a moved cut is no phantom.
    let mut f = Sf::new(true, vec![c(&[]), c(&[A])]);
    assert_eq!(with(&[(0, "")], &mut f, &checked, None, ts).0, Ok(None));
}

#[test]
fn the_stamps_are_compared_after_the_log() {
    let none = memo(&[]);
    let mut f = Sf::new(true, vec![c(&[]), c(&[])]);
    f.dirs = false;
    let (r, _, failed) = with(&[(0, ONE)], &mut f, &none, None, ts);
    assert_eq!((r, failed), (Ok(None), 1));
    let mut f = Sf::new(true, vec![c(&[]), c(&[])]);
    f.hold = Err(HoldFault::NotPorted);
    let (r, _, failed) = with(&[(0, ONE)], &mut f, &none, None, ts);
    assert_eq!((r, failed), (Ok(None), 1));
    assert!(!f.log.contains(&"dirs"), "an unread stamp is no hold");
}

#[test]
fn no_shallow_file_checks_nothing() {
    let none = memo(&[]);
    let mut f = Sf::new(false, vec![]);
    assert_eq!(with(&[(0, ONE)], &mut f, &none, None, ts).0, Ok(Some(1)));
    assert_eq!(f.log, ["shallow", "shallow"]);
}

#[test]
fn a_merge_with_no_names_is_not_counted() {
    struct Quiet(i64);
    impl bettermemory_core::origin_dates::OriginGit for Quiet {
        fn git(&mut self, _: &[u8], _: &[PyStr], _: f64, _: bool, _: bool) -> Option<PyStr> {
            None
        }
        fn git_result(
            &mut self,
            _: &[u8],
            _: &[PyStr],
            _: f64,
        ) -> Option<bettermemory_core::origin_dates::GitResult> {
            None
        }
        fn counts(&self) -> (i64, i64) {
            (0, 0)
        }
        fn note_failed(&mut self) {
            self.0 += 1;
        }
    }
    let mut q = Quiet(0);
    let raw = cps("\u{1}a\n\u{1}b\nx\n\u{1}c\n\n");
    assert_eq!(p::touching_records(&mut q, &raw), Some(cps("b")));
    assert_eq!(p::touching_records(&mut q, &cps("x\n\u{1}a\ny")), None);
    assert_eq!(p::touching_records(&mut q, &cps("\u{1}\nx")), None);
    assert_eq!(
        p::touching_records(&mut q, &cps("\u{1}\n\u{1}a\nx")),
        Some(cps("a"))
    );
    assert_eq!(q.0, 2);
}

#[test]
fn pairs_sort_stably_by_instant() {
    let none = memo(&[]);
    let mut f = Sf::new(false, vec![]);
    let log = format!("\u{1}200 {C}\nx\n\u{1}100 {A}\ny\n\u{1}200 {B}\nz\n");
    let (r, _, _) = with(&[(0, &log)], &mut f, &none, None, |a| {
        p::commit_author_sha_pairs_touching_pathspecs(a, Some(b"R"), &specs(), Some(&cps("T")))
    });
    let shas: Vec<String> = r
        .unwrap()
        .unwrap()
        .iter()
        .map(|(_, sha)| to_string(sha).unwrap())
        .collect();
    assert_eq!(shas, [A, C, B]);
}

#[test]
fn classifying_splits_lines_as_splitlines() {
    let none = memo(&[]);
    let mut f = Sf::new(false, vec![]);
    for (log, want) in [
        (format!("\u{1}{A}\u{b}{B}\na\n"), Some(true)),
        (format!("\u{1}{A}\u{2028}\na\n"), Some(true)),
        (format!("\u{1}{A}\u{b}\u{b}{B}\na\n"), None),
    ] {
        assert_eq!(with(&[(0, &log)], &mut f, &none, None, paths).0, Ok(want));
    }
}

#[test]
fn the_cut_check_lets_out_its_errors() {
    let none = memo(&[]);
    let mut f = Sf::new(true, vec![Err(Failure::NotPorted)]);
    assert_eq!(with(&[], &mut f, &none, None, ts).0, Err(Error::NotPorted));
    let mut f = Sf::new(true, vec![Err(Failure::Value)]);
    assert_eq!(
        with(&[], &mut f, &none, None, ts).0,
        Err(Error::Files(Failure::Value))
    );
    let mut f = Sf::new(true, vec![c(&[]), Err(Failure::Value)]);
    assert_eq!(
        with(&[(0, ONE)], &mut f, &none, None, paths).0,
        Err(Error::Files(Failure::Value))
    );
}

/// Every path is the running user's.
struct Mine;
impl Owners for Mine {
    fn owner_uid(&self, _: &[u8], _: bool) -> Result<u32, OsError> {
        Ok(0)
    }
}

const GIT: GitFacts = GitFacts {
    release: Some((2, 54)),
    reads_compat: Some(true),
};

#[test]
fn a_root_is_encoded_with_surrogateescape() {
    // A repository at `/r\xff`: its shallow file is held through the key's
    // root text, `/r` and U+DCFF.
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(b"/r\xff", Node::Dir);
    fs.insert(b"/r\xff/.git", Node::Dir);
    fs.insert(b"/r\xff/.git/objects", Node::Dir);
    fs.insert(b"/r\xff/.git/refs", Node::Dir);
    fs.insert(
        b"/r\xff/.git/HEAD",
        Node::File(b"ref: refs/heads/trunk\n".to_vec()),
    );
    fs.insert(
        b"/r\xff/.git/config",
        Node::File(b"[core]\n\trepositoryformatversion = 0\n".to_vec()),
    );
    fs.insert(
        b"/r\xff/.git/shallow",
        Node::File(format!("{A}\n").into_bytes()),
    );
    let ctx = Ctx {
        fs: &fs,
        flavour: Flavour::Posix,
        cwd: b"/",
    };
    let rule = Rule {
        ctx: &ctx,
        answers: &Hung::default(),
        records: &NoRecords,
        env: None,
        git: &GIT,
    };
    let host = Host {
        euid: 0,
        owners: &Mine,
    };
    let env = HeadEnv::default();
    let refs = CtxRefs(&ctx);
    let mut files = HostFiles {
        rule: &rule,
        host: &host,
        env: &env,
        refs: &refs,
    };
    let root: PyStr = [cps("/r"), vec![0xDCFF]].concat();
    let held = files.hold(Place::Root(&root), false);
    let cwd = files.hold(Place::Cwd(b"/r\xff"), false);
    assert_eq!(held, cwd);
    let held = held.expect("a hold");
    assert_eq!(
        held.keys().collect::<Vec<_>>(),
        [&b"/r\xff/.git/shallow".to_vec()]
    );
    let lone: PyStr = [cps("/r"), vec![0xD800]].concat();
    assert_eq!(files.hold(Place::Root(&lone), false), None);
    let a: Cut = cut(&[A]).unwrap();
    assert!(files.shallow_held(Place::Root(&root), &a, Some(&held), false));
    assert!(!files.shallow_held(Place::Root(&root), &cut(&[B]).unwrap(), Some(&held), false));
    assert!(!files.shallow_held(Place::Root(&root), &a, None, false));
}

/// A repository at `/w/r` (POSIX) or `C:\\r` (Windows) on branch `main` at
/// `A`, whose shallow file lists `A`; `f` gets its root and its files.
fn in_repository<T>(
    flavour: Flavour,
    f: impl FnOnce(&str, &mut HostFiles<'_, MemFs, Hung, NoRecords, Mine>) -> T,
) -> T {
    let (root, sep, cwd): (&str, &str, &[u8]) = match flavour {
        Flavour::Posix => ("/w/r", "/", b"/"),
        Flavour::Windows => ("C:\\r", "\\", b"C:\\"),
    };
    let at = |rest: &str| match rest {
        "" => root.as_bytes().to_vec(),
        rest => format!("{root}{sep}{}", rest.replace('/', sep)).into_bytes(),
    };
    let mut fs = MemFs::new(flavour);
    fs.insert(cwd, Node::Dir);
    if flavour == Flavour::Posix {
        fs.insert(b"/w", Node::Dir);
    }
    for dir in ["", ".git", ".git/objects", ".git/refs", ".git/refs/heads"] {
        fs.insert(&at(dir), Node::Dir);
    }
    fs.insert(
        &at(".git/HEAD"),
        Node::File(b"ref: refs/heads/main\n".to_vec()),
    );
    fs.insert(
        &at(".git/refs/heads/main"),
        Node::File(format!("{A}\n").into_bytes()),
    );
    fs.insert(
        &at(".git/config"),
        Node::File(b"[core]\n\trepositoryformatversion = 0\n".to_vec()),
    );
    fs.insert(
        &at(".git/shallow"),
        Node::File(format!("{A}\n").into_bytes()),
    );
    let ctx = Ctx {
        fs: &fs,
        flavour,
        cwd,
    };
    let rule = Rule {
        ctx: &ctx,
        answers: &Hung::default(),
        records: &NoRecords,
        env: None,
        git: &GIT,
    };
    let host = Host {
        euid: 0,
        owners: &Mine,
    };
    let env = HeadEnv::default();
    let refs = CtxRefs(&ctx);
    let mut files = HostFiles {
        rule: &rule,
        host: &host,
        env: &env,
        refs: &refs,
    };
    f(root, &mut files)
}

#[test]
fn the_windows_flavour_declines_every_reader() {
    // Under POSIX the shallow file is found and the cut, never checked
    // against a whole history, declines the counting readers with a
    // failure noted; the classifying reader checks the cut again and the
    // stamps. Under the Windows flavour discovery cannot say whether a
    // shallow file is named, so every reader declines before git runs
    // rather than answer an unchecked log.
    let none = memo(&[]);
    in_repository(Flavour::Posix, |root, files| {
        let top = cps(root);
        let (got, asked, failed) = with(&[(0, ONE)], files, &none, None, |a| {
            p::commit_author_timestamps_touching_pathspecs(a, Some(b"R"), &specs(), Some(&top))
                .map(|d| d.map(|d| d.len()))
        });
        assert_eq!((got, asked.len(), failed), (Ok(None), 1, 1));
        let (got, asked, failed) = with(
            &[(
                0,
                "\u{1}100 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\na.txt\n",
            )],
            files,
            &none,
            None,
            |a| {
                p::commit_author_sha_pairs_touching_pathspecs(a, Some(b"R"), &specs(), Some(&top))
                    .map(|d| d.map(|d| d.len()))
            },
        );
        assert_eq!((got, asked.len(), failed), (Ok(None), 1, 1));
        let (got, asked, failed) = with(
            &[(0, &format!("\u{1}{A}\na.txt\n"))],
            files,
            &none,
            None,
            |a| p::paths_in_history(a, Some(b"R"), &specs(), Some(&top)),
        );
        assert_eq!((got, asked.len(), failed), (Ok(Some(true)), 1, 0));
    });
    in_repository(Flavour::Windows, |root, files| {
        let top = cps(root);
        let (got, asked, failed) = with(&[], files, &none, None, |a| {
            p::commit_author_timestamps_touching_pathspecs(a, Some(b"R"), &specs(), Some(&top))
                .map(|d| d.map(|d| d.len()))
        });
        assert_eq!((got, asked.len(), failed), (Err(Error::NotPorted), 0, 0));
        let (got, asked, failed) = with(&[], files, &none, None, |a| {
            p::commit_author_sha_pairs_touching_pathspecs(a, Some(b"R"), &specs(), Some(&top))
                .map(|d| d.map(|d| d.len()))
        });
        assert_eq!((got, asked.len(), failed), (Err(Error::NotPorted), 0, 0));
        let (got, asked, failed) = with(&[], files, &none, None, |a| {
            p::paths_in_history(a, Some(b"R"), &specs(), Some(&top))
        });
        assert_eq!((got, asked.len(), failed), (Err(Error::NotPorted), 0, 0));
    });
}

#[test]
fn an_error_of_the_cut_check_reads_as_not_held() {
    // `shallow_held` lets out the error of `cuts_in`; the hold the
    // timestamps reader takes reads it as not held, so the dates it
    // guards are not kept.
    let a: Cut = cut(&[A]).unwrap();
    let mut f = Sf::new(true, vec![Err(Failure::Value)]);
    assert_eq!(
        p::shallow_held(&mut f, b"R", &a, Some(&Held::new()), false),
        Err(Failure::Value)
    );
    in_repository(Flavour::Windows, |root, files| {
        assert_eq!(
            p::shallow_held(files, root.as_bytes(), &a, Some(&Held::new()), false),
            Err(Failure::NotPorted)
        );
        assert!(!files.shallow_held(Place::Cwd(root.as_bytes()), &a, Some(&Held::new()), false));
        assert_eq!(files.hold(Place::Cwd(root.as_bytes()), false), None);
    });
    in_repository(Flavour::Posix, |root, files| {
        let held = files
            .hold(Place::Cwd(root.as_bytes()), false)
            .expect("a hold");
        assert!(files.shallow_held(Place::Cwd(root.as_bytes()), &a, Some(&held), false));
    });
}
