//! Inputs a plausible wrong port of `origin_pathspecs` answers otherwise
//! than the reference: the root kept as `.`, a missing claim dropped
//! instead of resolved without the strict read, a link loop or a file with
//! parts after it resolved, `os.path.expanduser`'s rule where
//! `Path.expanduser` raises, a backslash read as a separator, a part's
//! surrogate escapes decoded where the reference keeps them, a relative
//! root read below another folder than the one the path is joined onto,
//! a root `os.fsencode` cannot encode read, None and an empty list
//! collapsed, the root read from the caller's folder, the Windows
//! flavour's decline moved before the skip of an empty path or after the
//! expansion of `~`, the stream of more than 256 commits asked (for the
//! root too), a pin missing from or moved in the argv, the standard input
//! or the timeout not the reference's, the root encoded otherwise than
//! the flavour encodes it, the headers left quoted and an empty stream
//! read as no answer.

use bettermemory_core::commit_anchors::PathHost;
use bettermemory_core::fsdata::realpath::Unresolved;
#[cfg(unix)]
use bettermemory_core::fsdata::StdFs;
use bettermemory_core::fsdata::{Flavour, Fs, MemFs, Node, PyErr};
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::git_run::{GitProcess, Spawned};
use bettermemory_core::gitfile_rule::discovery::Reading;
use bettermemory_core::gitfile_rule::gitdir::Failure;
use bettermemory_core::githead::discovery::Found;
use bettermemory_core::githead::GitDir;
use bettermemory_core::gitsystem::ask::{Env, PINS};
use bettermemory_core::origin_git::{self, Context, Counts, Files, OriginRunner};
use bettermemory_core::origin_gitfiles::root::NotADirectorySeen;
use bettermemory_core::origin_history::{Cut, AS_STORED_CONFIG, DEVNULL};
use bettermemory_core::origin_pathspecs::{
    anchor_paths, commit_patch_stream, resolve_repo_pathspecs, PathReads,
};
use bettermemory_core::origin_reach::{Error, Reads};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verify_candidates::scan::UserHome;
use std::collections::VecDeque;
use std::sync::atomic::AtomicI64;

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// One git process the runner started: its words after git's pins and the
/// as-stored config, its standard input, its timeout and its folder.
#[derive(Debug)]
struct Asked {
    words: Vec<String>,
    stdin: Option<Vec<u8>>,
    timeout: f64,
    cwd: Option<PyStr>,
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
            cwd: cwd.map(<[u32]>::to_vec),
        });
        let (returncode, out) = self.replies.pop_front().expect("a scripted reply");
        Spawned::Exited {
            returncode,
            stdout: out.into_bytes(),
            stderr: b"fatal: scripted\n".to_vec(),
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

/// The reads `repo_toplevel` makes beside git, of the flavour given: the
/// root resolves to itself.
struct Root(Flavour);
impl Reads for Root {
    fn flavour(&self) -> Flavour {
        self.0
    }
    fn find_gitdir(&mut self, _: &[u8]) -> Option<Found> {
        unreachable!()
    }
    fn head_sha(&mut self, _: &GitDir) -> Option<String> {
        unreachable!()
    }
    fn config_moves_worktree(&mut self, _: &GitDir) -> Result<bool, Error> {
        unreachable!()
    }
    fn machine_config_dies(&mut self, _: &[u8]) -> Result<bool, Error> {
        unreachable!()
    }
    fn spelled_as_git(&mut self, _: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        unreachable!()
    }
    fn resolve(&mut self, path: &[u8]) -> Result<Vec<u8>, Unresolved> {
        Ok(path.to_vec())
    }
    fn cuts(&mut self, _: &[u8]) -> Result<Option<Cut>, Error> {
        unreachable!()
    }
}

/// Runs `f` over a runner answering `replies` in turn; gives its answer,
/// the processes asked and the calling thread's failed calls.
fn with<T>(
    replies: &[(i64, &str)],
    f: impl FnOnce(&mut OriginRunner<'_>) -> T,
) -> (T, Vec<Asked>, i64) {
    with_flavour(Flavour::Posix, replies, f)
}

/// [`with`] over a runner of the flavour given.
fn with_flavour<T>(
    flavour: Flavour,
    replies: &[(i64, &str)],
    f: impl FnOnce(&mut OriginRunner<'_>) -> T,
) -> (T, Vec<Asked>, i64) {
    let mut proc = Proc {
        replies: replies.iter().map(|(c, o)| (*c, (*o).to_owned())).collect(),
        asked: vec![],
    };
    let (scope, global, env) = (Scope::default(), AtomicI64::new(0), Env::new());
    let (mut seen, mut counts, mut files) = (NotADirectorySeen::new(), Counts::default(), Agree);
    let mut runner = OriginRunner::new(
        Context {
            flavour,
            scope: &scope,
            clock: &|| 0.,
            env: &env,
            global_unanswered: &global,
            first_not_a_directory: &mut seen,
        },
        &mut proc,
        &mut files,
        &mut counts,
    );
    let answer = f(&mut runner);
    let failed = runner.failed_git_calls();
    drop(runner);
    assert!(proc.replies.is_empty(), "every reply read");
    (answer, proc.asked, failed)
}

/// A repository at `/repo` with a file, a folder, a link to the folder, a
/// dangling link, a loop and `caf\u{e9}.txt`; a link to it from `/alias`
/// and a home at `/u/me`.
fn tree() -> MemFs {
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(b"/repo/a.txt", Node::File(b"a\n".to_vec()));
    fs.insert(
        "/repo/caf\u{e9}.txt".as_bytes(),
        Node::File(b"c\n".to_vec()),
    );
    fs.insert(b"/alias", Node::Link(b"/repo".to_vec()));
    fs.insert(b"/repo/dir/b.txt", Node::File(b"b\n".to_vec()));
    fs.insert(b"/repo/link-dir", Node::Link(b"dir".to_vec()));
    fs.insert(b"/repo/dangling", Node::Link(b"nowhere".to_vec()));
    fs.insert(b"/repo/loop", Node::Link(b"loop".to_vec()));
    fs.insert(b"/u/me", Node::Dir);
    fs
}

/// `anchor_paths` over [`tree`] below `/repo`, with `home` for `~` and a
/// user `me` whose home is the repository.
fn specs(home: Option<&str>, paths: &[&str]) -> Result<Vec<String>, Error> {
    let owned: Vec<PyStr> = paths.iter().map(|p| cps(p)).collect();
    let found = anchor(&tree(), home, &owned, "/repo")?;
    Ok(found.iter().map(|s| to_string(s).unwrap()).collect())
}

/// `anchor_paths` over `fs` below `root`, the process's folder `/`, with
/// `home` for `~` and a user `me` whose home is the repository.
fn anchor(
    fs: &MemFs,
    home: Option<&str>,
    paths: &[PyStr],
    root: &str,
) -> Result<Vec<PyStr>, Error> {
    let host = PathHost {
        nt: false,
        cwd: Ok(cps("/")),
    };
    let mut lookup = |name: &[u32]| match to_string(name).as_deref() {
        Some("me") => UserHome::Found(cps("/repo/")),
        _ => UserHome::Unknown,
    };
    let home = home.map(cps);
    let mut reads = PathReads {
        fs,
        host: &host,
        home: home.as_deref(),
        lookup: &mut lookup,
    };
    anchor_paths(
        &mut reads,
        paths.iter().map(|p| Some(p.as_slice())),
        &cps(root),
    )
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn the_root_itself_is_never_a_pathspec() {
    let root = [
        ".",
        "./",
        "/repo",
        "/repo/",
        "//repo",
        "dir/..",
        "/repo/dir/..",
        "link-dir/..",
    ];
    assert_eq!(specs(None, &root), Ok(vec![]));
    assert_eq!(specs(None, &["", "a.txt", "."]), Ok(strings(&["a.txt"])));
}

#[test]
fn a_missing_claim_still_anchors() {
    let missing = ["gone.txt", "gone/deeper.txt", "dir/gone.txt"];
    assert_eq!(specs(None, &missing), Ok(strings(&missing)));
    // A dangling link anchors at the name it points to.
    assert_eq!(specs(None, &["dangling"]), Ok(strings(&["nowhere"])));
}

#[test]
fn a_loop_or_a_file_with_parts_after_it_is_dropped() {
    let refused = ["loop", "loop/x", "a.txt/x", "a.txt/../dir/b.txt"];
    assert_eq!(specs(None, &refused), Ok(vec![]));
    assert_eq!(
        specs(None, &["link-dir/b.txt"]),
        Ok(strings(&["dir/b.txt"]))
    );
}

#[test]
fn the_home_is_expanded_by_paths_rule() {
    // `Path` drops a leading `.` part first, so its first part is `~`.
    let home = ["~/a.txt", "./~/a.txt", "~me/dir/b.txt", "~", "~me"];
    assert_eq!(
        specs(Some("/repo"), &home),
        Ok(strings(&["a.txt", "a.txt", "dir/b.txt"]))
    );
    // No such user, no home known, a home that starts with `~`: the
    // RuntimeError drops the path where `os.path`'s rule would keep it.
    assert_eq!(
        specs(Some("/repo"), &["~nouser/a.txt", "~~/a.txt"]),
        Ok(vec![])
    );
    assert_eq!(specs(None, &["~/a.txt"]), Ok(vec![]));
    assert_eq!(specs(Some("~other"), &["~/a.txt"]), Ok(vec![]));
    // An empty home is `/`; a relative one is read below the root.
    assert_eq!(specs(Some(""), &["~/a.txt"]), Ok(vec![]));
    assert_eq!(
        specs(Some("dir"), &["~/b.txt"]),
        Ok(strings(&["dir/b.txt"]))
    );
    // Only a relative path's first part expands.
    assert_eq!(
        specs(Some("/repo"), &["/~/a.txt", "dir/~"]),
        Ok(strings(&["dir/~"]))
    );
}

#[test]
fn a_backslash_is_part_of_a_posix_name_and_order_is_kept() {
    let given = ["dir\\b.txt", "a.txt", "dir/b.txt", "a.txt", "/repo/a.txt"];
    let want = ["dir\\b.txt", "a.txt", "dir/b.txt", "a.txt", "a.txt"];
    assert_eq!(specs(None, &given), Ok(strings(&want)));
}

/// `head`, the escapes `\udcc3\udca9` (the bytes of `\u{e9}` in UTF-8)
/// and `tail`.
fn escaped(head: &str, tail: &str) -> PyStr {
    [cps(head), vec![0xDCC3, 0xDCA9], cps(tail)].concat()
}

#[test]
fn a_part_keeps_the_spelling_the_claimed_path_gives_it() {
    // The reference's `realpath` and `relative_to_root` hold `str`: a part
    // the claimed path names keeps its code points, surrogate escapes
    // whose bytes spell UTF-8 among them, and a part a link names is
    // `os.fsdecode`'s. The file `caf\u{e9}.txt` is found either way.
    let given = [
        escaped("", ""),
        cps("\u{e9}"),
        escaped("caf", ".txt"),
        cps("caf\u{e9}.txt"),
        escaped("link-dir/", ""),
        escaped("/repo/caf", ".txt"),
        escaped("dir/", "/../b.txt"),
    ];
    let want = [
        escaped("", ""),
        cps("\u{e9}"),
        escaped("caf", ".txt"),
        cps("caf\u{e9}.txt"),
        escaped("dir/", ""),
        escaped("caf", ".txt"),
        cps("dir/b.txt"),
    ];
    let found = anchor(&tree(), None, &given, "/repo").unwrap();
    assert_eq!(found, want);
    // Not re-decoded from the bytes.
    assert_ne!(found[0], cps("\u{e9}"));
    assert_ne!(found[2], cps("caf\u{e9}.txt"));
    // Anchored through a parent that is the root on disk (the root given
    // through a link), the part below it keeps its spelling too.
    let found = anchor(&tree(), None, &given[2..3], "/alias");
    assert_eq!(found, Ok(vec![escaped("caf", ".txt")]));
    // The root is compared as text: below a root that is not there, the
    // same bytes spelled otherwise do not anchor (its `stat` raises),
    // while the root's own spelling anchors without a `stat`.
    let other = [escaped("/gone/caf", "/x")];
    assert_eq!(anchor(&tree(), None, &other, "/gone/caf\u{e9}"), Ok(vec![]));
    let same = [cps("/gone/caf\u{e9}/x")];
    assert_eq!(
        anchor(&tree(), None, &same, "/gone/caf\u{e9}"),
        Ok(vec![cps("x")])
    );
}

/// `anchor_paths` of `paths` below the relative root `root`, with
/// `os.getcwd()` answering `cwd`.
fn relative<F: Fs>(fs: &F, cwd: Result<&str, PyErr>, paths: &[&str], root: &str) -> Vec<String> {
    let host = PathHost {
        nt: false,
        cwd: cwd.map(cps),
    };
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let mut reads = PathReads {
        fs,
        host: &host,
        home: None,
        lookup: &mut lookup,
    };
    let owned: Vec<PyStr> = paths.iter().map(|p| cps(p)).collect();
    let found = anchor_paths(&mut reads, owned.iter().map(|p| Some(&p[..])), &cps(root));
    found
        .unwrap()
        .iter()
        .map(|s| to_string(s).unwrap())
        .collect()
}

#[test]
fn a_relative_root_is_read_below_the_folder_the_path_is_joined_onto() {
    // `realpath` joins `repo/a.txt` onto `os.getcwd()`, and
    // `relative_to_root` reads `repo` below the same folder: `/w`, not
    // the file system's own idea of a relative path (`/repo` in memory).
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(b"/w/repo/a.txt", Node::File(b"a\n".to_vec()));
    fs.insert(b"/w/repo/dir/b.txt", Node::File(b"b\n".to_vec()));
    let found = relative(&fs, Ok("/w"), &["a.txt", "/w/repo/dir/b.txt", "."], "repo");
    assert_eq!(found, strings(&["a.txt", "dir/b.txt"]));
    // A root that is not there drops every path, a missing one too.
    let found = relative(&fs, Ok("/w"), &["gone.txt", "/w/nothing/x"], "nothing");
    assert_eq!(found, Vec::<String>::new());
    // `os.getcwd()` raising drops a path it would join.
    assert_eq!(
        relative(&tree(), Err(PyErr::FileNotFound), &["a.txt"], "repo"),
        Vec::<String>::new()
    );
}

/// On POSIX only: off it `StdFs`'s `stat` gives no device or inode, so
/// `samestat` is not ported there (and the Windows flavour declines first).
#[cfg(unix)]
#[test]
fn a_relative_root_is_read_below_the_process_folder_on_disk() {
    // The process's own folder, as `cargo test` sets it (the package).
    let here = std::env::current_dir().unwrap();
    let here = here.to_str().unwrap();
    let found = relative(&StdFs, Ok(here), &["common/mod.rs"], "tests");
    assert_eq!(found, strings(&["common/mod.rs"]));
    // Where `os.getcwd()` raises, `os.stat` of the relative root still
    // reads the process's folder, so an absolute path anchors.
    let absolute = format!("{here}/tests/common/mod.rs");
    let found = relative(&StdFs, Err(PyErr::Os), &[&absolute], "tests");
    assert_eq!(found, strings(&["common/mod.rs"]));
}

#[test]
fn a_root_fsencode_refuses_drops_every_path_and_fails_the_stream() {
    // `os.stat` of the root (or `lstat` of a path below it) raises
    // UnicodeEncodeError, a ValueError, for every path.
    let root = [cps("/x"), vec![0xD800]].concat();
    let fs = tree();
    let paths = [cps("/repo/a.txt"), cps("a.txt"), cps("/x")];
    let host = PathHost {
        nt: false,
        cwd: Ok(cps("/")),
    };
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let mut reads = PathReads {
        fs: &fs,
        host: &host,
        home: None,
        lookup: &mut lookup,
    };
    let found = anchor_paths(&mut reads, paths.iter().map(|p| Some(&p[..])), &root);
    assert_eq!(found, Ok(vec![]));
    // The stream's `os.fsencode` of the folder raises before git runs.
    let specs = [cps("a.txt")];
    let (found, asked, _) = with(&[], |r| {
        commit_patch_stream(
            r,
            &mut Root(Flavour::Posix),
            Some(&b"/repo"[..]),
            &[cps(A)],
            &specs,
            Some(&root),
        )
    });
    assert_eq!(found, Err(Error::Git(origin_git::Error::UnicodeEncode)));
    assert_eq!(asked.len(), 0);
}

#[test]
fn the_stream_under_the_windows_flavour_encodes_the_root_with_surrogatepass() {
    // `os.fsencode` on Windows carries a lone surrogate (`surrogatepass`),
    // so git runs in the folder as given; the argv is the build's
    // (`DEVNULL` follows the build target, not the flavour).
    let root = [cps("C:\\r"), vec![0xD800]].concat();
    let specs = [cps("a.txt")];
    let reply = "\u{1}aaaa\n\ndiff --git \"a/q\\\"t\" \"b/q\\\"t\"\n";
    let (found, asked, _) = with_flavour(Flavour::Windows, &[(0, reply)], |r| {
        commit_patch_stream(
            r,
            &mut Root(Flavour::Windows),
            Some(&b"C:\\repo"[..]),
            &[cps(A)],
            &specs,
            Some(&root),
        )
    });
    assert_eq!(
        found,
        Ok(Some(cps("\u{1}aaaa\n\ndiff --git a/q\"t b/q\"t")))
    );
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].cwd.as_deref(), Some(&root[..]));
    assert_eq!(asked[0].words, reference_argv());
    let stdin = format!("{A}\n--\na.txt\n");
    assert_eq!(asked[0].stdin.as_deref(), Some(stdin.as_bytes()));
}

#[test]
fn the_windows_flavour_declines_a_path_it_would_read() {
    let fs = tree();
    let host = PathHost {
        nt: true,
        cwd: Ok(cps("C:\\")),
    };
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let mut reads = PathReads {
        fs: &fs,
        host: &host,
        home: None,
        lookup: &mut lookup,
    };
    let none: [Option<&[u32]>; 0] = [];
    assert_eq!(anchor_paths(&mut reads, none, &cps("C:\\repo")), Ok(vec![]));
    let given = cps("a.txt");
    let found = anchor_paths(&mut reads, [None, Some(&given[..])], &cps("C:\\repo"));
    assert_eq!(found, Err(Error::NotPorted));
    // An empty path is skipped before the decline, as the reference skips
    // it before its `try`.
    let empty = cps("");
    let skipped = anchor_paths(&mut reads, [None, Some(&empty[..])], &cps("C:\\repo"));
    assert_eq!(skipped, Ok(vec![]));
    // The decline comes before `~` is expanded, whatever the home.
    let home = cps("~/a.txt");
    for known in [None, Some(cps("C:\\Users\\me"))] {
        let mut lookup = |_: &[u32]| UserHome::Unknown;
        let mut reads = PathReads {
            fs: &fs,
            host: &host,
            home: known.as_deref(),
            lookup: &mut lookup,
        };
        let found = anchor_paths(&mut reads, [Some(&home[..])], &cps("C:\\repo"));
        assert_eq!(found, Err(Error::NotPorted));
    }
}

/// `resolve_repo_pathspecs` with the root asked of git where `toplevel`
/// is None.
fn resolve(
    replies: &[(i64, &str)],
    cwd: Option<&[u8]>,
    paths: &[&str],
    toplevel: Option<&str>,
) -> (Option<Vec<String>>, Vec<String>) {
    let fs = tree();
    let host = PathHost {
        nt: false,
        cwd: Ok(cps("/")),
    };
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let owned: Vec<PyStr> = paths.iter().map(|p| cps(p)).collect();
    let top = toplevel.map(cps);
    let (found, asked, _) = with(replies, |r| {
        let mut reads = PathReads {
            fs: &fs,
            host: &host,
            home: None,
            lookup: &mut lookup,
        };
        let given = owned.iter().map(|p| Some(p.as_slice()));
        let mut root = Root(Flavour::Posix);
        resolve_repo_pathspecs(r, &mut root, &mut reads, cwd, given, top.as_deref()).unwrap()
    });
    let found = found.map(|f| f.iter().map(|s| to_string(s).unwrap()).collect());
    (
        found,
        asked.into_iter().map(|a| a.words.join(" ")).collect(),
    )
}

#[test]
fn none_and_an_empty_list_are_kept_apart() {
    assert_eq!(
        resolve(&[], None, &["a.txt"], Some("/repo")),
        (None, vec![])
    );
    // Git answers and nothing anchors: an empty list, not None.
    let outside = resolve(&[], Some(&b"/elsewhere"[..]), &["/u/me/x"], Some("/repo"));
    assert_eq!(outside, (Some(vec![]), vec![]));
    // Git cannot answer: None, however the paths would anchor.
    let refused = resolve(&[(128, "")], Some(&b"/repo"[..]), &["a.txt"], None);
    assert_eq!(refused, (None, strings(&["rev-parse --show-toplevel"])));
}

#[test]
fn the_root_is_git_s_not_the_caller_s_folder() {
    let found = resolve(
        &[(0, "/repo\n")],
        Some(&b"/repo/dir"[..]),
        &["a.txt", "b.txt"],
        None,
    );
    assert_eq!(
        found,
        (
            Some(strings(&["a.txt", "b.txt"])),
            strings(&["rev-parse --show-toplevel"])
        )
    );
    // A given root is not asked of git, wherever the caller sits.
    let given = resolve(&[], Some(&b"/nowhere"[..]), &["a.txt"], Some("/repo/"));
    assert_eq!(given, (Some(strings(&["a.txt"])), vec![]));
}

/// The reference's argv after `git` and its pins, spelled out.
fn reference_argv() -> Vec<String> {
    let devnull = format!("-O{DEVNULL}");
    let words = [
        "-c",
        "diff.noprefix=false",
        "-c",
        "diff.srcPrefix=a/",
        "-c",
        "diff.dstPrefix=b/",
        "-c",
        "diff.mnemonicPrefix=false",
        "-c",
        "core.quotePath=false",
        "-c",
        "diff.interHunkContext=0",
        "-c",
        "core.precomposeUnicode=false",
        "log",
        "--text",
        "--ignore-submodules=none",
        devnull.as_str(),
        "--no-walk=unsorted",
        "-p",
        "--no-color",
        "--no-textconv",
        "--no-ext-diff",
        "-U0",
        "--format=\u{1}%H",
        "--stdin",
    ];
    strings(&words)
}

/// `commit_patch_stream` below `/repo` (or with the root asked of git).
fn stream(
    replies: &[(i64, &str)],
    shas: &[PyStr],
    specs: &[&str],
    toplevel: Option<&str>,
) -> (Option<String>, Vec<Asked>, i64) {
    let specs: Vec<PyStr> = specs.iter().map(|s| cps(s)).collect();
    let top = toplevel.map(cps);
    let (found, asked, failed) = with(replies, |r| {
        commit_patch_stream(
            r,
            &mut Root(Flavour::Posix),
            Some(&b"/repo"[..]),
            shas,
            &specs,
            top.as_deref(),
        )
        .unwrap()
    });
    (found.map(|s| to_string(&s).unwrap()), asked, failed)
}

#[test]
fn the_stream_is_asked_with_every_pin_in_order() {
    let reply = format!("\u{1}{A}\n\ndiff --git a/a.txt b/a.txt\n");
    let (found, asked, _) = stream(
        &[(0, &reply)],
        &[cps(A), cps(B)],
        &["a.txt", "d/"],
        Some("/repo"),
    );
    assert_eq!(
        found,
        Some(format!("\u{1}{A}\n\ndiff --git a/a.txt b/a.txt"))
    );
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].words, reference_argv());
    let stdin = format!("{A}\n{B}\n--\na.txt\nd/\n");
    assert_eq!(asked[0].stdin.as_deref(), Some(stdin.as_bytes()));
    assert_eq!(asked[0].timeout, 5.0);
}

#[test]
fn more_than_256_commits_ask_no_git() {
    let many = vec![cps(A); 257];
    let (found, asked, _) = stream(&[], &many, &["a.txt"], Some("/repo"));
    assert_eq!((found, asked.len()), (None, 0));
    // With no root given, not even the root is asked: the bound comes
    // first (the scripted git has no reply to give).
    let (found, asked, _) = stream(&[], &many, &["a.txt"], None);
    assert_eq!((found, asked.len()), (None, 0));
    let (found, asked, _) = stream(&[(0, "\u{1}x")], &many[..256], &["a.txt"], Some("/repo"));
    assert_eq!((found.as_deref(), asked.len()), (Some("\u{1}x"), 1));
    let lines = asked[0]
        .stdin
        .as_ref()
        .unwrap()
        .split(|&b| b == b'\n')
        .count();
    assert_eq!(lines, 256 + 2 + 1);
}

#[test]
fn an_empty_stream_is_an_answer_and_a_failure_is_none() {
    assert_eq!(
        stream(&[(0, "\n \n")], &[cps(A)], &["a.txt"], Some("/repo")).0,
        Some(String::new())
    );
    let (found, _, failed) = stream(&[(0, "")], &[cps(A)], &["a.txt"], Some("/repo"));
    assert_eq!((found.as_deref(), failed), (Some(""), 0));
    let (found, _, failed) = stream(&[(128, "")], &[cps(A)], &["a.txt"], Some("/repo"));
    assert_eq!((found, failed), (None, 1));
}

#[test]
fn the_headers_come_back_unquoted() {
    let quoted = concat!(
        "\u{1}aaaa\n\ndiff --git \"a/q\\\"t\" \"b/q\\\"t\"\n",
        "--- \"a/q\\\"t\"\n+++ \"b/q\\\"t\"\n@@ -1 +1 @@\n-x\n+++ \"b/kept\"\n",
    );
    let (found, _, _) = stream(&[(0, quoted)], &[cps(A)], &["q\"t"], Some("/repo"));
    let want = concat!(
        "\u{1}aaaa\n\ndiff --git a/q\"t b/q\"t\n",
        "--- a/q\"t\n+++ b/q\"t\n@@ -1 +1 @@\n-x\n+++ \"b/kept\"",
    );
    assert_eq!(found.as_deref(), Some(want));
}

#[test]
fn what_log_stdin_refuses_is_refused_after_the_root() {
    for bad in [cps("-x"), cps(""), cps("a\nb"), vec![0xD800]] {
        let (found, asked, _) = stream(&[(0, "/repo\n")], &[bad], &["a.txt"], None);
        assert_eq!(found, None);
        let words: Vec<_> = asked.iter().map(|a| a.words.join(" ")).collect();
        assert_eq!(words, strings(&["rev-parse --show-toplevel"]));
    }
    let (found, asked, _) = stream(&[], &[cps(A)], &["a\rb"], Some("/repo"));
    assert_eq!((found, asked.len()), (None, 0));
    // No commit, no pathspec or no root asks nothing more.
    assert_eq!(stream(&[], &[], &["a.txt"], None).1.len(), 0);
    assert_eq!(stream(&[], &[cps(A)], &[], None).1.len(), 0);
    let (found, asked, _) = stream(&[(128, "")], &[cps(A)], &["a.txt"], None);
    assert_eq!((found, asked.len()), (None, 1));
}
