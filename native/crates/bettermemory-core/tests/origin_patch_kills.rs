//! Inputs a plausible wrong port of `origin_patch` answers otherwise than
//! the reference: the bound read as `>=`, a size past `u64` wrapped, a
//! sum that overflows, a blob read twice counted once, a blob the clone
//! lacks summed or failing the bound, a commit whose blob is missing
//! dropped from both the stream and the counted set, the stream asked
//! over lowered or reordered commits, a typechange left out of the
//! deleted paths, a gitlink's or an all-zero oid read as a blob, a
//! malformed mark or change line skipped where the reference declines the
//! whole listing, `cat-file`'s input unsorted or repeated, a superscript
//! size read as a number, a non-ASCII blob sent to git, a failure kept in
//! a memo, a memo keyed on the commits' case, the argv out of order, a
//! root encoded otherwise than the flavour encodes it, and the clearer
//! not registered.

use bettermemory_core::caches;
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
use bettermemory_core::origin_history::{Cut, Guard, Key, AS_STORED_CONFIG, DEVNULL};
use bettermemory_core::origin_patch::{
    changes_args, clear_memo, held, listed, local_patch_window, patch_memo, too_large, Effects,
    Error, KeyReads, Memo, CLEAR_KEY, MAX_PATCH_STREAM_BYTES,
};
use bettermemory_core::origin_reach::{self, Reads};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verify::weak::PatchWindow;
use std::collections::VecDeque;
use std::sync::atomic::AtomicI64;

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const C: &str = "cccccccccccccccccccccccccccccccccccccccc";
const Z: &str = "0000000000000000000000000000000000000000";
const X1: &str = "1111111111111111111111111111111111111111";
const X2: &str = "2222222222222222222222222222222222222222";
const X3: &str = "3333333333333333333333333333333333333333";

/// One git process: its words after the pins, its standard input and
/// its folder.
#[derive(Debug)]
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

/// Runs `f` over the scripted git answering `replies`, keys `keys` and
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
    assert!(proc.replies.is_empty(), "every reply read");
    (answer, proc.asked)
}

fn mark(sha: &str) -> String {
    format!("\u{1}{sha}\n")
}

fn ch(m1: &str, m2: &str, o1: &str, o2: &str, status: &str, path: &str) -> String {
    format!(":{m1} {m2} {o1} {o2} {status}\t{path}\n")
}

/// `too_large` over one commit changing `x` from X1 to X2 and another
/// changing `y` from X1 to X3, with `sizes` answered by `cat-file`.
fn large(sizes: &str) -> bool {
    let listing = [
        mark(A),
        ch("100644", "100644", X1, X2, "M", "x"),
        mark(B),
        ch("100644", "100644", X1, X3, "M", "y"),
    ]
    .concat();
    let memo = Memo::new();
    let (answer, _) = with(
        Flavour::Posix,
        None,
        &memo,
        &[Some(&listing), Some(sizes)],
        |fx| {
            too_large(
                fx,
                Some(b"w"),
                &shas(&[A, B]),
                &[cps("x")],
                Some(&cps("top")),
            )
        },
    );
    answer.unwrap()
}

#[test]
fn the_bound_is_strictly_past_the_most_and_sums_each_read() {
    let max = MAX_PATCH_STREAM_BYTES;
    // X1 is read by both commits: counted twice.
    let at = format!("{X1} blob {}\n{X2} blob {}\n{X3} blob 0\n", 1, max - 2);
    assert!(!large(&at));
    let past = format!("{X1} blob {}\n{X2} blob {}\n{X3} blob 0\n", 1, max - 1);
    assert!(large(&past));
    // A blob the clone lacks is not summed.
    let lacking = format!("{X1} missing\n{X2} blob {max}\n");
    assert!(!large(&lacking));
}

#[test]
fn no_size_wraps_and_no_sum_overflows() {
    // 2**64 + 1, which a u64 reads as 1 after wrapping.
    assert!(large(&format!("{X2} blob 18446744073709551617\n")));
    // Past u128 itself.
    assert!(large(&format!("{X2} blob {}\n", "9".repeat(45))));
    let near = u128::MAX - 1;
    assert!(large(&format!("{X1} blob {near}\n{X2} blob {near}\n")));
}

#[test]
fn sizes_isdigit_accepts_and_int_refuses_raise() {
    let memo = Memo::new();
    let listing = [mark(A), ch("100644", "100644", X1, X2, "M", "x")].concat();
    for size in ["\u{b2}", &"1".repeat(4301)] {
        let sizes = format!("{X1} blob {size}\n");
        let (answer, _) = with(
            Flavour::Posix,
            None,
            &memo,
            &[Some(&listing), Some(&sizes)],
            |fx| too_large(fx, Some(b"w"), &shas(&[A]), &[cps("x")], Some(&cps("top"))),
        );
        assert_eq!(answer, Err(Error::SizeNotInt));
    }
    // An Arabic-Indic three is a decimal digit: `int` reads it.
    let (answer, _) = with(
        Flavour::Posix,
        None,
        &memo,
        &[Some(&listing), Some(&format!("{X1} blob \u{663}\n"))],
        |fx| listed(fx, &cps("top"), &shas(&[A]), &[cps("x")]),
    );
    assert_eq!(answer.unwrap().unwrap().1[&cps(X1)], 3);
}

#[test]
fn a_blob_past_ascii_raises_before_git_is_asked() {
    let memo = Memo::new();
    let listing = [
        mark(A),
        ch("100644", "100644", X1, &"\u{e9}".repeat(40), "M", "x"),
    ]
    .concat();
    let (answer, asked) = with(Flavour::Posix, None, &memo, &[Some(&listing)], |fx| {
        listed(fx, &cps("top"), &shas(&[A]), &[cps("x")])
    });
    assert_eq!(answer.unwrap_err(), Error::BlobNotAscii);
    assert_eq!(asked.len(), 1);
}

fn window(replies: &[Option<&str>], given: &[&str]) -> (Option<PatchWindow>, Vec<Asked>) {
    let memo = Memo::new();
    let (answer, asked) = with(Flavour::Posix, None, &memo, replies, |fx| {
        local_patch_window(fx, Some(b"w"), &shas(given), &[cps("x")], Some(&cps("top")))
    });
    (answer.unwrap(), asked)
}

const WINDOW: &str = concat!(
    "\u{1}aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n",
    ":100644 100644 1111111111111111111111111111111111111111 2222222222222222222222222222222222222222 M\tx\n",
    "\u{1}bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\n",
    ":000000 100644 0000000000000000000000000000000000000000 3333333333333333333333333333333333333333 A\ty\n",
    "\u{1}cccccccccccccccccccccccccccccccccccccccc\n",
    ":100644 000000 1111111111111111111111111111111111111111 0000000000000000000000000000000000000000 D\tz\n",
    ":100644 120000 2222222222222222222222222222222222222222 3333333333333333333333333333333333333333 T\tln\n",
);

#[test]
fn a_commit_whose_blob_is_missing_is_counted_and_never_dropped() {
    let held = format!("{X1} blob 1\n{X2} blob 2\n{X3} missing\n");
    let upper = A.to_uppercase();
    let (found, asked) = window(
        &[Some(WINDOW), Some(&held), Some("diff\n")],
        &[C, &upper, B],
    );
    let found = found.unwrap();
    let names = |set: &std::collections::BTreeSet<PyStr>| {
        set.iter()
            .map(|s| to_string(s).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&found.counted), [B, C]);
    assert_eq!(names(&found.touched), ["ln", "y", "z"]);
    assert_eq!(names(&found.deleted), ["ln", "z"]);
    assert_eq!(to_string(&found.stream).unwrap(), "diff");
    // The stream is over the local commits alone, in their given case.
    let stdin = String::from_utf8(asked[2].stdin.clone()).unwrap();
    assert_eq!(stdin, format!("{upper}\n--\nx\n"));
    // `cat-file` reads each blob once, sorted.
    assert_eq!(asked[1].stdin, format!("{X1}\n{X2}\n{X3}\n").into_bytes());
    assert_eq!(asked[1].words, ["cat-file", "--batch-check"]);
    assert_eq!(asked[1].timeout, 5.0);
}

#[test]
fn an_abbreviated_commit_stays_in_the_stream_as_the_reference_keeps_it() {
    let held = format!("{X1} blob 1\n{X2} blob 2\n{X3} missing\n");
    let (found, asked) = window(&[Some(WINDOW), Some(&held), Some("s\n")], &["bbbbbbb", A]);
    assert!(found.unwrap().counted.contains(&cps(B)));
    let stdin = String::from_utf8(asked[2].stdin.clone()).unwrap();
    assert_eq!(stdin, format!("bbbbbbb\n{A}\n--\nx\n"));
}

#[test]
fn every_commit_counted_asks_no_stream_and_a_failed_stream_declines() {
    let held = format!("{X1} missing\n");
    let (found, asked) = window(&[Some(WINDOW), Some(&held)], &[A, B, C]);
    assert_eq!(found.unwrap().stream, PyStr::new());
    assert_eq!(asked.len(), 2);
    let held = format!("{X1} blob 1\n{X2} blob 2\n{X3} missing\n");
    let (found, _) = window(&[Some(WINDOW), Some(&held), None], &[A, B, C]);
    assert_eq!(found, None);
    let all = format!("{X1} blob 1\n{X2} blob 2\n{X3} blob 3\n");
    let (found, asked) = window(&[Some(WINDOW), Some(&all)], &[A, B, C]);
    assert_eq!((found, asked.len()), (None, 2));
}

fn listing_of(raw: &str, sizes: Option<&str>) -> Option<Vec<(String, String, Vec<String>)>> {
    let memo = Memo::new();
    let replies: Vec<Option<&str>> = std::iter::once(Some(raw)).chain(sizes.map(Some)).collect();
    let (answer, _) = with(Flavour::Posix, None, &memo, &replies, |fx| {
        listed(fx, &cps("top"), &shas(&[A]), &[cps("x")])
    });
    answer.unwrap().map(|found| {
        found
            .0
            .values()
            .flatten()
            .map(|c| {
                (
                    to_string(&c.path).unwrap(),
                    to_string(&c.status).unwrap(),
                    c.blobs.iter().map(|b| to_string(b).unwrap()).collect(),
                )
            })
            .collect()
    })
}

#[test]
fn gitlinks_and_zero_oids_are_no_blobs() {
    let raw = [
        mark(A),
        ch("000000", "160000", Z, X1, "A", "sub"),
        ch("160000", "100644", X1, X2, "T", "sub2"),
        ch("100644", "100644", "00", X3, "R100", "r"),
    ]
    .concat();
    let found = listing_of(&raw, Some("")).unwrap();
    assert_eq!(
        found,
        [
            ("sub".into(), "A".into(), vec![]),
            ("sub2".into(), "T".into(), vec![X2.to_owned()]),
            ("r".into(), "R".into(), vec![X3.to_owned()]),
        ]
    );
}

#[test]
fn a_malformed_mark_or_change_declines_the_whole_listing() {
    let good = ch("100644", "100644", X1, X2, "M", "x");
    for raw in [
        [mark(A), mark(&"a".repeat(39))].concat(),
        [mark(A), mark(&"g".repeat(40))].concat(),
        [mark(A), format!(":100644 100644 {X1} {X2}\tx\n")].concat(),
        [mark(A), format!(":100644 100644 {X1} {X2} M x\n")].concat(),
        [mark(A), ch("100644", "100644", X1, X2, "M", "")].concat(),
    ] {
        assert_eq!(listing_of(&raw, None), None, "{raw:?}");
    }
    // Change lines before any mark, and other lines, are skipped.
    let raw = [good.clone(), "junk\n".into(), mark(A), good].concat();
    let found = listing_of(&raw, Some("")).unwrap();
    assert_eq!(found.len(), 1);
}

#[test]
fn a_quoted_path_is_unquoted_only_where_it_decodes() {
    let raw = [
        mark(A),
        ch("100644", "100644", X1, X2, "M", "\"caf\\303\\251\""),
        ch("100644", "100644", X1, X2, "M", "\"a\"b\""),
        ch("100644", "100644", X1, X2, "M", "\"\""),
    ]
    .concat();
    let paths: Vec<String> = listing_of(&raw, Some(""))
        .unwrap()
        .into_iter()
        .map(|c| c.0)
        .collect();
    assert_eq!(paths, ["caf\u{e9}", "\"a\"b\"", "\"\""]);
}

#[test]
fn the_listing_argv_is_the_references() {
    let words: Vec<String> = changes_args()
        .iter()
        .map(|a| to_string(a).unwrap())
        .collect();
    let devnull = format!("-O{DEVNULL}");
    assert_eq!(
        words,
        [
            "-c",
            "core.quotePath=false",
            "-c",
            "log.follow=false",
            "-c",
            "core.precomposeUnicode=false",
            "log",
            "--text",
            "--ignore-submodules=none",
            &devnull,
            "--no-walk=unsorted",
            "--raw",
            "--no-renames",
            "--no-abbrev",
            "--no-color",
            "--format=\u{1}%H",
            "--stdin",
        ]
    );
}

#[test]
fn failures_are_never_kept_and_keys_read_the_commits_lowered() {
    let memo = Memo::new();
    let held = format!("{X1} blob 1\n{X2} blob 2\n{X3} blob 3\n");
    let ask = |replies: &[Option<&str>], given: &str| {
        with(Flavour::Posix, Some(1), &memo, replies, |fx| {
            too_large(
                fx,
                Some(b"w"),
                &shas(&[given]),
                &[cps("x")],
                Some(&cps("top")),
            )
        })
    };
    let (answer, asked) = ask(&[None], A);
    assert_eq!((answer, asked.len()), (Ok(false), 1));
    let (answer, asked) = ask(&[Some(WINDOW), None], A);
    assert_eq!((answer, asked.len()), (Ok(false), 2));
    assert!(memo.memo_keys().is_empty() && memo.read_keys().is_empty());
    let (answer, asked) = ask(&[Some(WINDOW), Some(&held)], A);
    assert_eq!((answer, asked.len()), (Ok(false), 2));
    // The sum is read back under the commits lowered.
    let (answer, asked) = ask(&[], &A.to_uppercase());
    assert_eq!((answer, asked.len()), (Ok(false), 0));
    assert_eq!(memo.read_keys().len(), 1);
    assert_eq!(memo.memo_keys().len(), 1);
}

#[test]
fn too_many_commits_ask_nothing() {
    let memo = Memo::new();
    let many: Vec<PyStr> = vec![cps(A); 257];
    let (answer, asked) = with(Flavour::Posix, Some(1), &memo, &[], |fx| {
        too_large(fx, Some(b"w"), &many, &[cps("x")], None)
    });
    assert_eq!((answer, asked.len()), (Ok(false), 0));
}

#[test]
fn the_root_is_encoded_as_the_flavour_encodes_it() {
    let memo = Memo::new();
    let root: PyStr = [cps("r"), vec![0xD800]].concat();
    let (answer, asked) = with(Flavour::Posix, None, &memo, &[], |fx| {
        held(fx.runner, Flavour::Posix, &root, [&cps(X1)])
    });
    assert_eq!(
        answer,
        Err(Error::Reach(origin_reach::Error::Git(
            origin_git::Error::UnicodeEncode
        )))
    );
    assert!(asked.is_empty());
    let (answer, asked) = with(
        Flavour::Windows,
        None,
        &memo,
        &[Some(&format!("{X1} blob 4\n"))],
        |fx| held(fx.runner, Flavour::Windows, &root, [&cps(X1)]),
    );
    assert_eq!(answer.unwrap().unwrap()[&cps(X1)], 4);
    assert_eq!(asked.len(), 1);
}

#[test]
fn the_process_memo_clears_through_the_registry() {
    let memo = patch_memo();
    assert!(caches::keys().contains(&CLEAR_KEY));
    let (answer, _) = with(
        Flavour::Posix,
        Some(42),
        memo,
        &[Some(WINDOW), Some("")],
        |fx| {
            too_large(
                fx,
                Some(b"w"),
                &shas(&[A]),
                &[cps("kills-registry")],
                Some(&cps("top")),
            )
        },
    );
    assert_eq!(answer, Ok(false));
    assert!(!memo.read_keys().is_empty());
    caches::clear_all();
    assert!(memo.read_keys().is_empty() && memo.memo_keys().is_empty());
    clear_memo();
}
