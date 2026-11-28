//! `origin_pathspecs` over inputs no fixture names, and its cost.
//!
//! - Random claimed paths over a tree of folders, files and links (to a
//!   folder, to the root's parent, to `/`, dangling, a loop, a chain), with
//!   random homes: no panic, and each answer is a relative path of named
//!   parts (no empty, `.` or `..` part), at most one per claimed path, the
//!   same when asked twice.
//! - Random commit and pathspec lists against a scripted git: git is asked
//!   exactly when the reference asks it, with the standard input
//!   `log_stdin` writes, and the answer is the reply as `_git` trims it.
//! - Hostile paths: thousands of parts, `..` a hundred thousand times, a
//!   part of a megabyte, NULs and lone surrogates.
//! - Ten times the claimed paths cost under sixty times the time, and so
//!   does ten times the stream.

mod timing;

use bettermemory_core::commit_anchors::PathHost;
use bettermemory_core::fsdata::realpath::Unresolved;
use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::git_run::{GitProcess, Spawned};
use bettermemory_core::gitfile_rule::discovery::Reading;
use bettermemory_core::gitfile_rule::gitdir::Failure;
use bettermemory_core::githead::discovery::Found;
use bettermemory_core::githead::GitDir;
use bettermemory_core::gitsystem::ask::{Env, PINS};
use bettermemory_core::origin_git::{self, Context, Counts, Files, OriginRunner};
use bettermemory_core::origin_gitfiles::root::NotADirectorySeen;
use bettermemory_core::origin_history::{Cut, AS_STORED_CONFIG};
use bettermemory_core::origin_pathspecs::{
    anchor_paths, commit_patch_stream, patch_stream_args, PathReads,
};
use bettermemory_core::origin_reach::{Error, Reads};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;
use bettermemory_core::verify_candidates::scan::UserHome;
use std::sync::atomic::AtomicI64;

/// A small linear congruential generator: the same cases on every run.
struct Seq(u64);
impl Seq {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[(self.next() % items.len() as u64) as usize]
    }
}

fn tree() -> MemFs {
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(b"/repo/a.txt", Node::File(b"a\n".to_vec()));
    fs.insert(b"/repo/dir/b.txt", Node::File(b"b\n".to_vec()));
    fs.insert(b"/repo/dir/deep/c.txt", Node::File(b"c\n".to_vec()));
    fs.insert(b"/repo/link-dir", Node::Link(b"dir".to_vec()));
    fs.insert(b"/repo/up", Node::Link(b"..".to_vec()));
    fs.insert(b"/repo/top", Node::Link(b"/".to_vec()));
    fs.insert(b"/repo/back", Node::Link(b"/repo/dir/..".to_vec()));
    fs.insert(b"/repo/dangling", Node::Link(b"nowhere/x".to_vec()));
    fs.insert(b"/repo/loop", Node::Link(b"loop".to_vec()));
    fs.insert(b"/repo/chain1", Node::Link(b"chain2".to_vec()));
    fs.insert(b"/repo/chain2", Node::Link(b"dir/deep".to_vec()));
    fs.insert(b"/u/me/x", Node::File(b"x\n".to_vec()));
    fs
}

fn anchor(fs: &MemFs, home: Option<&[u32]>, paths: &[Option<PyStr>]) -> Result<Vec<PyStr>, Error> {
    let host = PathHost {
        nt: false,
        cwd: Ok(cps("/")),
    };
    let mut lookup = |name: &[u32]| {
        if name == cps("me").as_slice() {
            UserHome::Found(cps("/repo/dir/"))
        } else if name.contains(&0) {
            UserHome::Refused
        } else {
            UserHome::Unknown
        }
    };
    let mut reads = PathReads {
        fs,
        host: &host,
        home,
        lookup: &mut lookup,
    };
    anchor_paths(
        &mut reads,
        paths.iter().map(Option::as_deref),
        &cps("/repo"),
    )
}

fn relative_named(spec: &[u32]) -> bool {
    !spec.is_empty()
        && spec[0] != u32::from(b'/')
        && spec
            .split(|&c| c == u32::from(b'/'))
            .all(|p| !p.is_empty() && p != [46] && p != [46, 46])
}

#[test]
fn random_paths_answer_relative_named_parts() {
    let fs = tree();
    let mut parts: Vec<PyStr> = [
        "a.txt", "dir", "b.txt", "deep", "c.txt", "..", ".", "", "~", "~me", "~no", "link-dir",
        "up", "top", "back", "dangling", "loop", "chain1", "x", "repo", "u", " ", "a\\b", "\u{0}",
        "\u{e9}", "~\u{0}",
    ]
    .iter()
    .map(|p| cps(p))
    .collect();
    // An escaped byte, which encodes, and a lone surrogate, which does not.
    parts.extend([vec![0xDC80], vec![0xD800]]);
    let homes: [Option<PyStr>; 5] = [
        None,
        Some(cps("/repo")),
        Some(cps("")),
        Some(cps("dir")),
        Some(cps("~x")),
    ];
    let mut seq = Seq(7);
    for _ in 0..3_000 {
        let count = seq.next() % 6;
        let mut paths = Vec::new();
        for _ in 0..count {
            if seq.next().is_multiple_of(9) {
                paths.push(None);
                continue;
            }
            let mut path = PyStr::new();
            if seq.next().is_multiple_of(3) {
                path.push(u32::from(b'/'));
            }
            for at in 0..=seq.next() % 5 {
                if at > 0 {
                    path.push(u32::from(b'/'));
                }
                let part: &PyStr = seq.pick(&parts);
                path.extend_from_slice(part);
            }
            paths.push(Some(path));
        }
        let home = seq.pick(&homes).as_deref();
        let found = anchor(&fs, home, &paths).expect("the POSIX flavour answers");
        assert!(found.len() <= paths.iter().flatten().count(), "{paths:?}");
        for spec in &found {
            assert!(relative_named(spec), "{spec:?} from {paths:?}");
        }
        assert_eq!(anchor(&fs, home, &paths), Ok(found));
    }
}

#[test]
fn hostile_paths_never_panic() {
    let mut fs = tree();
    let many: PyStr = cps(&"a/".repeat(3_000));
    let ups: PyStr = cps(&"../".repeat(100_000));
    let wide: PyStr = cps(&"w".repeat(1 << 20));
    let nul = cps("dir/\u{0}/b.txt");
    let lone = vec![u32::from(b'd'), 0xD800, u32::from(b'x')];
    let escaped = vec![u32::from(b'd'), 0xDCFF];
    let given: Vec<Option<PyStr>> = [&many, &ups, &wide, &nul, &lone, &escaped]
        .into_iter()
        .map(|p| Some(p.clone()))
        .collect();
    let found = anchor(&fs, None, &given).unwrap();
    // The missing parts anchor; the parents climb to `/`; the megabyte
    // part, the NUL and the lone surrogate are dropped; the escaped byte
    // names a missing file below the root.
    assert_eq!(
        found.len(),
        2,
        "{:?}",
        found.iter().map(Vec::len).collect::<Vec<_>>()
    );
    assert_eq!(found[0].len(), many.len() - 1);
    assert_eq!(found[1], escaped);
    // With no bound on a path's length the long walks still end; a part
    // past `NAME_MAX` is still ENAMETOOLONG, which drops it.
    fs.path_max = usize::MAX;
    let found = anchor(&fs, None, &given[..3]).unwrap();
    assert_eq!(
        found.iter().map(Vec::len).collect::<Vec<_>>(),
        [many.len() - 1]
    );
}

/// One git process: the words after the pins and the standard input.
type Asked = (Vec<PyStr>, Option<Vec<u8>>);

struct Proc {
    reply: Option<(i64, String)>,
    asked: Vec<Asked>,
}
impl GitProcess for Proc {
    fn run(
        &mut self,
        argv: &[PyStr],
        _: Option<&[u32]>,
        _: &Env,
        stdin: Option<&[u8]>,
        _: f64,
    ) -> Spawned {
        let skip = 1 + PINS.len() + AS_STORED_CONFIG.len();
        self.asked
            .push((argv[skip..].to_vec(), stdin.map(<[u8]>::to_vec)));
        let (returncode, out) = self.reply.take().expect("one reply");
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

struct NoReads;
impl Reads for NoReads {
    fn flavour(&self) -> Flavour {
        Flavour::Posix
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
    fn resolve(&mut self, _: &[u8]) -> Result<Vec<u8>, Unresolved> {
        unreachable!()
    }
    fn cuts(&mut self, _: &[u8]) -> Result<Option<Cut>, Error> {
        unreachable!()
    }
}

/// `commit_patch_stream` below `/repo` over a git answering `reply`; the
/// answer and the processes asked.
fn stream(reply: (i64, String), shas: &[PyStr], specs: &[PyStr]) -> (Option<PyStr>, Vec<Asked>) {
    let mut proc = Proc {
        reply: Some(reply),
        asked: vec![],
    };
    let (scope, global, env) = (Scope::default(), AtomicI64::new(0), Env::new());
    let (mut seen, mut counts, mut files) = (NotADirectorySeen::new(), Counts::default(), Agree);
    let mut runner = OriginRunner::new(
        Context {
            flavour: Flavour::Posix,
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
    let top = cps("/repo");
    let at = b"/repo".as_slice();
    let found = commit_patch_stream(&mut runner, &mut NoReads, Some(at), shas, specs, Some(&top));
    drop(runner);
    (found.expect("a scripted git answers"), proc.asked)
}

/// What `log_stdin` writes, built here from its rule: None for an empty
/// element, a line break, a revision starting with `-`, or a surrogate
/// `surrogateescape` cannot carry.
fn expected_stdin(shas: &[PyStr], specs: &[PyStr]) -> Option<Vec<u8>> {
    let dashes = cps("--");
    let lines: Vec<&PyStr> = shas.iter().chain([&dashes]).chain(specs).collect();
    if lines
        .iter()
        .any(|l| l.is_empty() || l.contains(&10) || l.contains(&13))
        || shas.iter().any(|s| s[0] == u32::from(b'-'))
    {
        return None;
    }
    let mut out = Vec::new();
    for line in lines {
        for &c in line {
            match c {
                0xDC80..=0xDCFF => out.push((c - 0xDC00) as u8),
                _ => out.extend(char::from_u32(c)?.to_string().bytes()),
            }
        }
        out.push(b'\n');
    }
    Some(out)
}

#[test]
fn random_commit_lists_ask_git_as_the_reference_does() {
    let a = cps(&"a".repeat(40));
    let names: Vec<PyStr> = vec![
        a.clone(),
        cps(&"b".repeat(64)),
        cps("-x"),
        cps(""),
        cps("a\nb"),
        cps("c\rd"),
        vec![0xDC80, 0x61],
        vec![0xD800],
        cps("HEAD~1"),
    ];
    let specs_pool: Vec<PyStr> = vec![cps("a.txt"), cps(""), cps("d/"), cps("x\ny"), cps("\u{e9}")];
    let replies = [
        "",
        "\n",
        "\u{1}x\n+y\n",
        "--- \"a/q\\\"\"\n",
        "@@ -1 +1 @@\n-\"\n+\"",
        "\u{1}\n\n\n",
    ];
    let mut seq = Seq(11);
    for round in 0..2_000 {
        let count = match round % 7 {
            0 => 256 + (seq.next() % 3) as usize,
            _ => (seq.next() % 5) as usize,
        };
        let shas: Vec<PyStr> = (0..count)
            .map(|_| match seq.next() % 4 {
                0 => seq.pick(&names).clone(),
                _ => a.clone(),
            })
            .collect();
        let specs: Vec<PyStr> = (0..seq.next() % 3)
            .map(|_| seq.pick(&specs_pool).clone())
            .collect();
        let text = (*seq.pick(&replies)).to_owned();
        let code = if seq.next().is_multiple_of(5) { 128 } else { 0 };
        let (found, asked) = stream((code, text.clone()), &shas, &specs);
        let stdin = (!shas.is_empty() && !specs.is_empty() && shas.len() <= 256)
            .then(|| expected_stdin(&shas, &specs))
            .flatten();
        match stdin {
            None => assert_eq!((found, asked.len()), (None, 0), "{shas:?} {specs:?}"),
            Some(stdin) => {
                assert_eq!(asked, vec![(patch_stream_args(), Some(stdin))]);
                assert_eq!(found.is_some(), code == 0, "{text:?}");
            }
        }
    }
}

#[test]
fn ten_times_the_paths_cost_under_sixty_times_the_time() {
    let fs = tree();
    let pool = [
        "a.txt",
        "dir/b.txt",
        "link-dir/deep/c.txt",
        "gone",
        "/repo/up/x",
        "loop",
    ];
    let paths = |n: usize| -> Vec<Option<PyStr>> {
        (0..n).map(|i| Some(cps(pool[i % pool.len()]))).collect()
    };
    let (small, large) = (paths(2_000), paths(20_000));
    timing::grows_within(
        "anchor_paths: 2,000 and 20,000 claimed paths",
        timing::TENFOLD,
        &mut || timing::once(|| anchor(&fs, None, &small).unwrap()),
        &mut || timing::once(|| anchor(&fs, None, &large).unwrap()),
    );
}

#[test]
fn ten_times_the_stream_cost_under_sixty_times_the_time() {
    let part = "diff --git \"a/q\\\"t\" \"b/q\\\"t\"\n--- \"a/q\\\"t\"\n+++ \"b/q\\\"t\"\n\
                @@ -1,2 +1,2 @@\n-x\n-y\n+\"z\"\n+w\n";
    let (small, large) = (part.repeat(2_000), part.repeat(20_000));
    let shas = [cps(&"a".repeat(40))];
    let specs = [cps("q\"t")];
    let check = |text: &String| {
        let (found, _) = stream((0, text.clone()), &shas, &specs);
        assert!(found.is_some());
    };
    check(&small);
    timing::grows_within(
        "commit_patch_stream: 2,000 and 20,000 quoted sections",
        timing::TENFOLD,
        &mut || timing::once(|| stream((0, small.clone()), &shas, &specs)),
        &mut || timing::once(|| stream((0, large.clone()), &shas, &specs)),
    );
}
