//! Hostile input for `origin_patch`: listings and checks of tens of
//! thousands of lines (time within a small multiple, linear in the
//! lines), a line of a megabyte of fields, sizes at every integer
//! boundary and of 4,300 digits, lines of nothing but a mark or a colon,
//! NULs and lone CRs, and ten thousand windows through the memo's cap
//! (its tables stay bounded). No input panics, in debug or release.

mod timing;

use bettermemory_core::fsdata::realpath::Unresolved;
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::git_run::{GitProcess, Spawned};
use bettermemory_core::gitconfig::legacy::Stamp;
use bettermemory_core::gitfile_rule::discovery::Reading;
use bettermemory_core::gitfile_rule::gitdir::Failure;
use bettermemory_core::githead::discovery::Found;
use bettermemory_core::githead::GitDir;
use bettermemory_core::gitsystem::ask::{Env, PINS};
use bettermemory_core::origin_git::{self, Context, Counts, Files, OriginRunner};
use bettermemory_core::origin_gitfiles::root::NotADirectorySeen;
use bettermemory_core::origin_history::{Cut, Guard, Key, AS_STORED_CONFIG};
use bettermemory_core::origin_patch::{
    listed, local_patch_window, too_large, Effects, Error, KeyReads, Memo, MEMO_CAP,
};
use bettermemory_core::origin_reach::{self, Reads};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use std::collections::VecDeque;
use std::sync::atomic::AtomicI64;

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// One git process: its words after the pins, its standard input and
/// its folder.
#[derive(Debug)]
#[allow(dead_code)]
struct Asked {
    words: Vec<String>,
    stdin: Vec<u8>,
    timeout: f64,
}

struct Proc {
    replies: VecDeque<Option<String>>,
    asked: Vec<Asked>,
}
impl GitProcess for Proc {
    fn run(
        &mut self,
        argv: &[PyStr],
        _: Option<&[u32]>,
        _: &Env,
        stdin: Option<&[u8]>,
        timeout: f64,
    ) -> Spawned {
        let skip = 1 + PINS.len() + AS_STORED_CONFIG.len();
        self.asked.push(Asked {
            words: argv[skip..].iter().map(|a| to_string(a).unwrap()).collect(),
            stdin: stdin.unwrap_or_default().to_vec(),
            timeout,
        });
        let reply = self.replies.pop_front().expect("a scripted reply");
        Spawned::Exited {
            returncode: if reply.is_some() { 0 } else { 128 },
            stdout: reply.unwrap_or_default().into_bytes(),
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
    fn config_moves_worktree(&mut self, _: &GitDir) -> Result<bool, origin_reach::Error> {
        unreachable!()
    }
    fn machine_config_dies(&mut self, _: &[u8]) -> Result<bool, origin_reach::Error> {
        unreachable!()
    }
    fn spelled_as_git(&mut self, _: &[u8]) -> Result<Option<Vec<u8>>, origin_reach::Error> {
        unreachable!()
    }
    fn resolve(&mut self, path: &[u8]) -> Result<Vec<u8>, Unresolved> {
        Ok(path.to_vec())
    }
    fn cuts(&mut self, _: &[u8]) -> Result<Option<Cut>, origin_reach::Error> {
        unreachable!()
    }
}

/// Keys that always settle (`Some(n)`: stamp and guard `n`) or never.
struct Keys(Option<i128>);
impl KeyReads for Keys {
    fn memo_parts(&mut self, _: &[u32]) -> Option<(PyStr, [Option<Stamp>; 4])> {
        self.0
            .map(|n| (cps("common"), [Some([n, 0, 0, 0, 0]), None, None, None]))
    }
    fn located_key(&mut self, _: &[u32]) -> Option<Key> {
        self.0.map(|_| (cps("R"), cps("H")))
    }
    fn history_guard(&mut self, _: &[u32]) -> Option<Guard> {
        self.0.map(|n| {
            (
                [Some([n, 0, 0, 0, 0]), None, None, None, None],
                [None, None, None, None],
            )
        })
    }
}

fn shas(names: &[&str]) -> Vec<PyStr> {
    names.iter().map(|s| cps(s)).collect()
}

/// Runs `f` over the scripted git answering `replies` (some left unread
/// where a malformed listing declines), keys `keys` and
/// `memo`, under `flavour`; gives its answer and the processes asked.
fn with<T>(
    flavour: Flavour,
    keys: Option<i128>,
    memo: &Memo,
    replies: &[Option<&str>],
    f: impl FnOnce(&mut Effects<'_, '_>) -> T,
) -> (T, Vec<Asked>) {
    let mut proc = Proc {
        replies: replies.iter().map(|r| r.map(str::to_owned)).collect(),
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
    let (mut root, mut keys) = (Root(flavour), Keys(keys));
    let answer = f(&mut Effects {
        runner: &mut runner,
        git_reads: &mut root,
        keys: &mut keys,
        memo,
    });
    drop(runner);
    (answer, proc.asked)
}

fn oid(i: usize) -> String {
    format!("{i:040x}")
}

/// A listing of one commit changing `n` paths, each from blob `2i+1` to
/// blob `2i+2`, and `cat-file`'s answer for all of them (every fourth
/// missing).
fn window(n: usize) -> (String, String) {
    let mut listing = format!("\u{1}{A}\n");
    let mut sizes = String::new();
    for i in 0..n {
        let (old, new) = (oid(2 * i + 1), oid(2 * i + 2));
        listing.push_str(&format!(":100644 100644 {old} {new} M\tp/{i}\n"));
        sizes.push_str(&format!("{old} blob {i}\n"));
        if i % 4 == 0 {
            sizes.push_str(&format!("{new} missing\n"));
        } else {
            sizes.push_str(&format!("{new} blob 7\n"));
        }
    }
    (listing, sizes)
}

fn list(raw: &str, sizes: &str) -> Result<Option<usize>, Error> {
    let memo = Memo::new();
    let (answer, _) = with(
        Flavour::Posix,
        None,
        &memo,
        &[Some(raw), Some(sizes)],
        |fx| listed(fx, &cps("top"), &shas(&[A]), &[cps("x")]),
    );
    answer.map(|found| found.map(|l| l.1.len()))
}

#[test]
fn a_listing_and_check_of_many_lines_is_linear() {
    let (small, large) = (window(2_000), window(20_000));
    assert_eq!(list(&small.0, &small.1), Ok(Some(3_500)));
    timing::grows_within(
        "listed: 2,000 and 20,000 changes",
        timing::TENFOLD,
        &mut || timing::once(|| list(&small.0, &small.1)),
        &mut || timing::once(|| list(&large.0, &large.1)),
    );
}

#[test]
fn a_window_of_many_lines_is_linear() {
    let (small, large) = (window(2_000), window(20_000));
    let run = |w: &(String, String)| {
        let memo = Memo::new();
        let (answer, _) = with(
            Flavour::Posix,
            None,
            &memo,
            &[Some(&w.0), Some(&w.1)],
            |fx| local_patch_window(fx, Some(b"w"), &shas(&[A]), &[cps("x")], Some(&cps("top"))),
        );
        answer.unwrap().unwrap().touched.len()
    };
    assert_eq!(run(&small), 2_000);
    timing::grows_within(
        "local_patch_window: 2,000 and 20,000 changes",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small)),
        &mut || timing::once(|| run(&large)),
    );
}

#[test]
fn a_line_of_a_megabyte_of_fields_and_odd_lines_do_not_panic() {
    let fields = " x".repeat(500_000);
    let raw = format!("\u{1}{A}\n:{fields}\tpath\n");
    assert_eq!(list(&raw, ""), Ok(Some(0)));
    let raw = format!(
        "\u{1}{A}\n:100644 100644 {} {} M\t{}\n",
        oid(1),
        oid(2),
        "p".repeat(1 << 20)
    );
    assert_eq!(list(&raw, &format!("{} blob 1\n", oid(1))), Ok(Some(1)));
    for raw in [
        "\u{1}\n".to_owned(),
        ":\n".to_owned(),
        format!("\u{1}{A}\n:\n"),
        format!("\u{1}{A}\n:\t\n"),
        format!("\u{1}{A}\r\n:100644 100644 {} {} M\tx\r\n", oid(1), oid(2)),
        format!(
            "\u{1}{A}\n:100644 100644 {} {} \u{0}\tx\u{0}\n",
            oid(1),
            oid(2)
        ),
        "\u{1}\u{1}\u{1}\n".to_owned(),
        "\n\n\n".to_owned(),
    ] {
        let _ = list(&raw, &format!("{} blob 1\n", oid(1)));
    }
}

#[test]
fn sizes_at_every_integer_boundary() {
    let raw = format!("\u{1}{A}\n:100644 100644 {} {} M\tx\n", oid(1), oid(2));
    let held = |size: &str| {
        let memo = Memo::new();
        let sizes = format!("{} blob {size}\n", oid(1));
        let (answer, _) = with(
            Flavour::Posix,
            None,
            &memo,
            &[Some(&raw), Some(&sizes)],
            |fx| listed(fx, &cps("top"), &shas(&[A]), &[cps("x")]),
        );
        answer.map(|found| found.unwrap().1[&cps(&oid(1))])
    };
    assert_eq!(held("0"), Ok(0));
    assert_eq!(held(&u64::MAX.to_string()), Ok(u128::from(u64::MAX)));
    assert_eq!(held(&u128::MAX.to_string()), Ok(u128::MAX));
    assert_eq!(
        held("340282366920938463463374607431768211456"),
        Ok(u128::MAX)
    );
    assert_eq!(held(&"9".repeat(4300)), Ok(u128::MAX));
    assert_eq!(held(&format!("{}1", "0".repeat(4299))), Ok(1));
    assert_eq!(held(&"0".repeat(4301)), Err(Error::SizeNotInt));
    let many: String = (0..1_000)
        .map(|i| format!("{} blob {}\n", oid(i), "7".repeat(4300)))
        .collect();
    let _ = list(&raw, &many);
}

/// Keys that settle per window: stamp and guard `n`.
struct Window(i128);
impl KeyReads for Window {
    fn memo_parts(&mut self, _: &[u32]) -> Option<(PyStr, [Option<Stamp>; 4])> {
        Some((
            cps("common"),
            [Some([self.0, 0, 0, 0, 0]), None, None, None],
        ))
    }
    fn located_key(&mut self, _: &[u32]) -> Option<Key> {
        Some((cps("R"), cps("H")))
    }
    fn history_guard(&mut self, _: &[u32]) -> Option<Guard> {
        Some((
            [Some([self.0, 0, 0, 0, 0]), None, None, None, None],
            [None, None, None, None],
        ))
    }
}

#[test]
fn ten_thousand_windows_keep_the_memo_bounded() {
    let memo = Memo::new();
    let raw = format!("\u{1}{A}\n:100644 100644 {} {} M\tx\n", oid(1), oid(2));
    let sizes = format!("{} blob 1\n", oid(1));
    let ask = |n: usize| {
        let mut proc = Proc {
            replies: [Some(raw.clone()), Some(sizes.clone())].into(),
            asked: vec![],
        };
        let (scope, global, env) = (Scope::default(), AtomicI64::new(0), Env::new());
        let (mut seen, mut counts, mut files) =
            (NotADirectorySeen::new(), Counts::default(), Agree);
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
        let (mut root, mut keys) = (Root(Flavour::Posix), Window(n as i128));
        let mut fx = Effects {
            runner: &mut runner,
            git_reads: &mut root,
            keys: &mut keys,
            memo: &memo,
        };
        too_large(
            &mut fx,
            Some(b"w"),
            &shas(&[A]),
            &[cps(&format!("p{n}"))],
            Some(&cps("top")),
        )
        .unwrap()
    };
    for n in 0..10_000 {
        assert!(!ask(n));
    }
    assert_eq!(memo.memo_keys().len(), MEMO_CAP);
    assert_eq!(memo.read_keys().len(), MEMO_CAP);
    let last = &memo.read_keys()[MEMO_CAP - 1];
    assert_eq!(to_string(&last.3[0]).unwrap(), "p9999");
}
