//! Faults a plausible port of `origin.capture` could have that the
//! golden rows alone might let through, each failing a test here.

use std::cell::RefCell;
use std::sync::{Mutex, PoisonError, TryLockError};

use bettermemory_core::caches;
use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::gitfile_rule::follow::fsencode;
use bettermemory_core::githead::signature::{First, Signature};
use bettermemory_core::origin_cache::{CaptureSignature, OriginCache, OriginEntry};
use bettermemory_core::origin_capture::{
    capture, capture_caller, clear_origin_cache, host_realpath, process_origin_cache, CaptureReads,
    Error, Registry, CLEAR_KEY,
};
use bettermemory_core::origin_git::{Remote, Root};
use bettermemory_core::origin_model::CapturedOrigin;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};

fn sig(token: &str) -> CaptureSignature {
    CaptureSignature {
        base: Signature {
            first: First::GitDir(token.as_bytes().to_vec()),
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

fn s(text: &str) -> PyStr {
    cps(text)
}

fn spell(text: &[u32]) -> String {
    to_string(text).unwrap()
}

type Hook<'c> = Box<dyn FnMut(&Mutex<OriginCache>, &[u32]) + 'c>;

/// Scripted reads: each read logged as a word and its arguments; every
/// read checks the cache is not locked.
struct Fake<'c> {
    cache: &'c Mutex<OriginCache>,
    decl: Option<(PyStr, PyStr)>,
    pcwd: Option<PyStr>,
    real: Option<Option<PyStr>>,
    t: (f64, f64),
    sigs: Vec<&'static str>,
    root: Option<Root>,
    remote: Remote,
    branch: Option<PyStr>,
    moves: Option<&'static str>,
    unknown: bool,
    count: u64,
    calls: Vec<String>,
    on_signature: Option<Hook<'c>>,
}

impl<'c> Fake<'c> {
    fn new(cache: &'c Mutex<OriginCache>) -> Self {
        Fake {
            cache,
            decl: None,
            pcwd: Some(s("/w/proc")),
            real: None,
            t: (100.0, 1000.0),
            sigs: vec!["s"],
            root: None,
            remote: (None, Vec::new(), false),
            branch: None,
            moves: None,
            unknown: false,
            count: 0,
            calls: Vec::new(),
            on_signature: None,
        }
    }
    fn note(&mut self, call: String) {
        // Poisoned but free is not held.
        assert!(
            !matches!(self.cache.try_lock(), Err(TryLockError::WouldBlock)),
            "the cache is held across {call}"
        );
        self.calls.push(call);
    }
    fn moved(&mut self, probe: &str) {
        if self.moves == Some(probe) {
            self.count += 1;
        }
    }
    fn called(&self, word: &str) -> usize {
        self.calls
            .iter()
            .filter(|c| c.split(' ').next() == Some(word))
            .count()
    }
}

impl CaptureReads for Fake<'_> {
    fn declaration(&mut self) -> Result<Option<(PyStr, PyStr)>, Error> {
        self.note("decl".into());
        Ok(self.decl.clone())
    }
    fn workspace_unknown(&self) -> bool {
        self.unknown
    }
    fn process_cwd(&mut self) -> Result<Option<PyStr>, Error> {
        self.note("cwd".into());
        Ok(self.pcwd.clone())
    }
    fn realpath(&mut self, path: &[u32]) -> Result<Option<PyStr>, Error> {
        self.note(format!("real {}", spell(path)));
        Ok(self.real.clone().unwrap_or_else(|| Some(path.to_vec())))
    }
    fn flavour(&self) -> Flavour {
        Flavour::Posix
    }
    fn monotonic(&mut self) -> f64 {
        self.note("mono".into());
        self.t.0
    }
    fn wall(&mut self) -> f64 {
        self.note("wall".into());
        self.t.1
    }
    fn signature(&mut self, start: &[u32], reuse: bool) -> Result<CaptureSignature, Error> {
        self.note(format!("sig {} {reuse}", spell(start)));
        if let Some(hook) = self.on_signature.as_mut() {
            hook(self.cache, start);
        }
        let token = if self.sigs.len() > 1 {
            self.sigs.remove(0)
        } else {
            self.sigs[0]
        };
        Ok(sig(token))
    }
    fn unanswered(&mut self) -> u64 {
        self.note("count".into());
        self.count
    }
    fn probe_worktree_root(&mut self, cwd: &[u32]) -> Result<Root, Error> {
        self.note(format!("root {}", spell(cwd)));
        self.moved("root");
        Ok(self
            .root
            .clone()
            .unwrap_or((Some(cwd.to_vec()), false, None)))
    }
    fn remote_url_and_alternates(&mut self, cwd: &[u32]) -> Result<Remote, Error> {
        self.note(format!("remote {}", spell(cwd)));
        self.moved("remote");
        Ok(self.remote.clone())
    }
    fn branch(&mut self, cwd: &[u32]) -> Result<Option<PyStr>, Error> {
        self.note(format!("branch {}", spell(cwd)));
        self.moved("branch");
        Ok(self.branch.clone())
    }
}

#[derive(Default)]
struct Calls(RefCell<Vec<(PyStr, Vec<PyStr>)>>);

impl Registry for Calls {
    fn register(&self, repo: PyStr, alternates: Vec<PyStr>) {
        self.0.borrow_mut().push((repo, alternates));
    }
}

fn at(cache: &Mutex<OriginCache>, key: &str) -> Option<OriginEntry> {
    let held = cache.lock().unwrap_or_else(PoisonError::into_inner);
    held.lookup(&s(key)).cloned()
}

fn explicit(fake: &mut Fake<'_>, key: &str, calls: &Calls) -> CapturedOrigin {
    let cache = fake.cache;
    capture(Some(&s(key)), None, fake, cache, calls).unwrap()
}

#[test]
fn an_unknown_workspace_never_becomes_the_process_s_folder() {
    let cache = Mutex::new(OriginCache::default());
    let calls = Calls::default();
    let mut fake = Fake::new(&cache);
    fake.unknown = true;
    let got = capture(None, None, &mut fake, &cache, &calls).unwrap();
    assert_eq!(got.origin.cwd, None);
    assert_eq!(got.origin.source, Some(s("header")));
    assert_eq!(fake.calls, ["decl"]);
    // Asked only where nothing is declared and no folder is given.
    explicit(&mut fake, "/w/r", &calls);
    fake.decl = Some((s("/w/d"), s("env")));
    let got = capture(None, None, &mut fake, &cache, &calls).unwrap();
    assert_eq!(got.origin.cwd, Some(s("/w/d")));
}

#[test]
fn the_entry_is_read_before_the_signature() {
    let cache = Mutex::new(OriginCache::default());
    let calls = Calls::default();
    // Another capture keeps the directory while this one reads its
    // signature: read before, the entry is absent, so this capture asks
    // the machine's config afresh and probes.
    let mut first = Fake::new(&cache);
    explicit(&mut first, "/w/r", &calls);
    let kept = at(&cache, "/w/r").unwrap();
    cache.lock().unwrap().clear();
    let mut fake = Fake::new(&cache);
    fake.on_signature = Some(Box::new(move |cache, start| {
        let mut held = cache.lock().unwrap();
        if held.lookup(start).is_none() {
            held.remember(start.to_vec(), kept.clone());
        }
    }));
    explicit(&mut fake, "/w/r", &calls);
    assert_eq!(fake.calls[3], "sig /w/r true");
    assert_eq!(fake.called("root"), 1, "{:?}", fake.calls);
}

#[test]
fn a_declaration_replaces_a_passed_source() {
    let cache = Mutex::new(OriginCache::default());
    let mut fake = Fake::new(&cache);
    fake.decl = Some((s("/w/decl"), s("header")));
    let found = capture(None, Some(s("env")), &mut fake, &cache, &Calls::default()).unwrap();
    assert_eq!(found.origin.source, Some(s("header")));
    assert_eq!(found.origin.cwd, Some(s("/w/decl")));
}

#[test]
fn an_undeclared_capture_keeps_a_passed_source() {
    let cache = Mutex::new(OriginCache::default());
    let mut fake = Fake::new(&cache);
    let found = capture(None, Some(s("roots")), &mut fake, &cache, &Calls::default()).unwrap();
    assert_eq!(found.origin.source, Some(s("roots")));
    let mut fake = Fake::new(&cache);
    let found = capture(None, None, &mut fake, &cache, &Calls::default()).unwrap();
    assert_eq!(found.origin.source, Some(s("process-cwd")));
}

#[test]
fn an_explicit_cwd_keeps_a_missing_source_and_asks_no_declaration() {
    let cache = Mutex::new(OriginCache::default());
    let mut fake = Fake::new(&cache);
    fake.decl = Some((s("/w/decl"), s("header")));
    let found = explicit(&mut fake, "/w/x", &Calls::default());
    assert_eq!(found.origin.source, None);
    assert_eq!(found.origin.cwd, Some(s("/w/x")));
    assert_eq!(fake.called("decl"), 0);
}

#[test]
fn capture_caller_labels_an_explicit_cwd_only() {
    let cache = Mutex::new(OriginCache::default());
    let mut fake = Fake::new(&cache);
    fake.decl = Some((s("/w/decl"), s("header")));
    let found = capture_caller(Some(&s("/w/hook")), &mut fake, &cache, &Calls::default());
    assert_eq!(found.unwrap().origin.source, Some(s("process-cwd")));
    let mut fake = Fake::new(&cache);
    fake.decl = Some((s("/w/decl"), s("header")));
    let found = capture_caller(None, &mut fake, &cache, &Calls::default()).unwrap();
    assert_eq!(found.origin.source, Some(s("header")));
}

#[test]
fn a_hit_never_refreshes_its_entry() {
    let cache = Mutex::new(OriginCache::default());
    let calls = Calls::default();
    let mut fake = Fake::new(&cache);
    explicit(&mut fake, "/w/r", &calls);
    let mut fake = Fake::new(&cache);
    fake.t = (400.0, 1300.0);
    explicit(&mut fake, "/w/r", &calls);
    assert_eq!(fake.called("root"), 0, "a hit");
    let entry = at(&cache, "/w/r").unwrap();
    assert_eq!((entry.captured_at, entry.captured_wall), (100.0, 1000.0));
    let mut fake = Fake::new(&cache);
    fake.t = (700.0, 1600.0);
    explicit(&mut fake, "/w/r", &calls);
    assert_eq!(
        fake.called("root"),
        1,
        "the entry expired from its first clocks"
    );
}

#[test]
fn an_entry_of_600_seconds_is_no_hit() {
    for t in [
        (700.0, 1000.0),
        (100.0, 1600.0),
        (99.0, 1000.0),
        (100.0, 999.0),
    ] {
        let cache = Mutex::new(OriginCache::default());
        let calls = Calls::default();
        explicit(&mut Fake::new(&cache), "/w/r", &calls);
        let mut fake = Fake::new(&cache);
        fake.t = t;
        explicit(&mut fake, "/w/r", &calls);
        assert_eq!(fake.called("root"), 1, "{t:?} misses");
        assert_eq!(
            fake.calls[3], "sig /w/r false",
            "an entry, if stale, is no reuse"
        );
    }
    let cache = Mutex::new(OriginCache::default());
    let calls = Calls::default();
    explicit(&mut Fake::new(&cache), "/w/r", &calls);
    let mut fake = Fake::new(&cache);
    fake.t = (699.9, 1599.9);
    explicit(&mut fake, "/w/r", &calls);
    assert_eq!(
        fake.called("root"),
        0,
        "599.9 seconds on both clocks is a hit"
    );
}

#[test]
fn a_hit_takes_this_calls_source_and_registers_the_entrys_alternates() {
    let cache = Mutex::new(OriginCache::default());
    let calls = Calls::default();
    let mut fake = Fake::new(&cache);
    fake.remote = (Some(s("https://h/o/r")), vec![s("gh:o/r")], false);
    fake.branch = Some(s("main"));
    capture(Some(&s("/w/r")), Some(s("env")), &mut fake, &cache, &calls).unwrap();
    let mut fake = Fake::new(&cache);
    let found = explicit(&mut fake, "/w/r", &calls);
    assert_eq!(fake.called("root"), 0, "a hit");
    assert_eq!(found.origin.source, None);
    assert_eq!(found.origin.repo, Some(s("https://h/o/r")));
    assert_eq!(found.origin.branch, Some(s("main")));
    assert_eq!(found.repo_url_alternates, vec![s("gh:o/r")]);
    let registered = calls.0.borrow();
    assert_eq!(registered.len(), 2, "registered on the miss and on the hit");
    assert_eq!(registered[1], (s("https://h/o/r"), vec![s("gh:o/r")]));
}

#[test]
fn the_kept_copy_keeps_the_private_fields() {
    let cache = Mutex::new(OriginCache::default());
    let mut fake = Fake::new(&cache);
    fake.remote = (
        Some(s("https://h/o/r")),
        vec![s("gh:o/r"), s("git@h:o/r")],
        false,
    );
    let found = explicit(&mut fake, "/w/r", &Calls::default());
    let entry = at(&cache, "/w/r").unwrap();
    assert_eq!(entry.origin, found);
    assert_eq!(entry.origin.repo_url_alternates, entry.alternates);
    assert_eq!(entry.alternates.len(), 2);
}

#[test]
fn an_indeterminate_root_asks_no_remote_and_is_never_kept() {
    let cache = Mutex::new(OriginCache::default());
    let mut fake = Fake::new(&cache);
    fake.root = Some((Some(s("/w/r")), true, Some(s("fatal: refused"))));
    let found = explicit(&mut fake, "/w/r", &Calls::default());
    assert_eq!((fake.called("remote"), fake.called("branch")), (0, 0));
    assert_eq!(
        fake.called("count"),
        1,
        "the keep test stops at indeterminate"
    );
    assert_eq!(fake.called("sig"), 1);
    assert!(found.git_indeterminate);
    assert_eq!(found.git_refusal, Some(s("fatal: refused")));
    assert_eq!(found.origin.worktree_root, Some(s("/w/r")));
    assert!(at(&cache, "/w/r").is_none());
}

#[test]
fn no_root_asks_no_remote_and_is_kept() {
    let cache = Mutex::new(OriginCache::default());
    let mut fake = Fake::new(&cache);
    fake.root = Some((None, false, None));
    explicit(&mut fake, "/w/n", &Calls::default());
    assert_eq!((fake.called("remote"), fake.called("branch")), (0, 0));
    assert!(at(&cache, "/w/n").is_some());
}

#[test]
fn an_unread_remote_is_indeterminate_and_the_branch_still_asked() {
    let cache = Mutex::new(OriginCache::default());
    let mut fake = Fake::new(&cache);
    fake.remote = (None, Vec::new(), true);
    fake.branch = Some(s("main"));
    let found = explicit(&mut fake, "/w/r", &Calls::default());
    assert_eq!(fake.called("branch"), 1);
    assert_eq!(found.origin.branch, Some(s("main")));
    assert!(found.git_indeterminate);
    assert!(
        at(&cache, "/w/r").is_none(),
        "an unread remote is never kept"
    );
}

#[test]
fn a_moved_count_reads_no_second_signature_and_keeps_nothing() {
    for probe in ["root", "remote", "branch"] {
        let cache = Mutex::new(OriginCache::default());
        let mut fake = Fake::new(&cache);
        fake.moves = Some(probe);
        explicit(&mut fake, "/w/r", &Calls::default());
        assert_eq!(fake.called("count"), 2);
        assert_eq!(fake.called("sig"), 1, "{probe}: the count moved first");
        assert!(at(&cache, "/w/r").is_none());
    }
}

#[test]
fn a_moved_signature_keeps_nothing() {
    let cache = Mutex::new(OriginCache::default());
    let mut fake = Fake::new(&cache);
    fake.sigs = vec!["s", "u"];
    explicit(&mut fake, "/w/r", &Calls::default());
    assert_eq!(fake.calls.last().unwrap(), "sig /w/r false");
    assert!(at(&cache, "/w/r").is_none());
}

#[test]
fn a_nul_and_a_deleted_cwd_answer_an_empty_origin() {
    let cache = Mutex::new(OriginCache::default());
    let mut fake = Fake::new(&cache);
    let with_nul = [s("/w/a"), vec![0], s("b")].concat();
    let found = capture(
        Some(&with_nul),
        Some(s("env")),
        &mut fake,
        &cache,
        &Calls::default(),
    );
    let found = found.unwrap();
    assert_eq!(found.origin.source, Some(s("env")));
    assert_eq!(found.origin.cwd, None);
    assert!(
        fake.calls.is_empty(),
        "no realpath, no clock: {:?}",
        fake.calls
    );
    let mut fake = Fake::new(&cache);
    fake.pcwd = None;
    let found = capture(None, None, &mut fake, &cache, &Calls::default()).unwrap();
    assert_eq!(found, {
        let mut empty = CapturedOrigin::default();
        empty.origin.source = Some(s("process-cwd"));
        empty
    });
    let mut fake = Fake::new(&cache);
    fake.real = Some(None);
    let found = explicit(&mut fake, "/w/x", &Calls::default());
    assert_eq!(found, CapturedOrigin::default());
}

#[test]
fn the_resolved_path_is_spelled_as_path_spells_it() {
    let cache = Mutex::new(OriginCache::default());
    for (real, key) in [
        ("/w//a/./b/", "/w/a/b"),
        ("//w/a", "//w/a"),
        ("///w/a", "/w/a"),
    ] {
        let mut fake = Fake::new(&cache);
        fake.real = Some(Some(s(real)));
        let found = explicit(&mut fake, "/w/link", &Calls::default());
        assert_eq!(found.origin.cwd, Some(s(key)));
        assert!(at(&cache, key).is_some());
    }
    let mut fake = Fake::new(&cache);
    fake.pcwd = Some(s("/w//p/"));
    capture(None, None, &mut fake, &cache, &Calls::default()).unwrap();
    assert_eq!(fake.calls[2], "real /w/p");
}

#[test]
fn eviction_follows_insertion_not_use() {
    let cache = Mutex::new(OriginCache::default());
    let calls = Calls::default();
    for i in 0..257 {
        explicit(&mut Fake::new(&cache), &format!("/w/d{i}"), &calls);
    }
    assert!(at(&cache, "/w/d0").is_none());
    let mut fake = Fake::new(&cache);
    explicit(&mut fake, "/w/d1", &calls);
    assert_eq!(fake.called("root"), 0, "a hit");
    explicit(&mut Fake::new(&cache), "/w/d0", &calls);
    assert!(
        at(&cache, "/w/d1").is_none(),
        "the hit did not make d1 newest"
    );
    assert!(at(&cache, "/w/d2").is_some());
}

#[test]
fn a_rootless_capture_is_kept_only_when_every_probe_answered() {
    let cache = Mutex::new(OriginCache::default());
    // A directory git could not read: no root, indeterminate.
    let mut fake = Fake::new(&cache);
    fake.root = Some((None, true, None));
    let found = explicit(&mut fake, "/w/gone", &Calls::default());
    assert!(found.git_indeterminate);
    assert_eq!(found.origin.worktree_root, None);
    assert!(at(&cache, "/w/gone").is_none(), "indeterminate: never kept");
    // No root, the root probe unable to run (the count moved).
    let mut fake = Fake::new(&cache);
    fake.root = Some((None, true, None));
    fake.moves = Some("root");
    explicit(&mut fake, "/w/gone", &Calls::default());
    assert!(at(&cache, "/w/gone").is_none(), "unanswered: never kept");
    let mut fake = Fake::new(&cache);
    fake.root = Some((None, false, None));
    fake.moves = Some("root");
    let found = explicit(&mut fake, "/w/gone", &Calls::default());
    assert!(!found.git_indeterminate);
    assert!(
        at(&cache, "/w/gone").is_none(),
        "the count moved: never kept"
    );
    // No root, the signature moved between the two reads.
    let mut fake = Fake::new(&cache);
    fake.root = Some((None, false, None));
    fake.sigs = vec!["s", "u"];
    explicit(&mut fake, "/w/gone", &Calls::default());
    assert!(
        at(&cache, "/w/gone").is_none(),
        "a moved signature: never kept"
    );
}

/// The process's cache in one test: no other test of this binary
/// touches it.
#[test]
fn the_process_cache_is_registered_cleared_and_whole_after_a_panic() {
    let cache = process_origin_cache();
    assert_eq!(CLEAR_KEY, "origin._clear_origin_cache");
    assert!(
        caches::keys().contains(&CLEAR_KEY),
        "registered on first use"
    );
    let calls = Calls::default();
    explicit(&mut Fake::new(cache), "/w/k", &calls);
    assert!(at(cache, "/w/k").is_some());
    caches::clear_all();
    assert!(at(cache, "/w/k").is_none(), "caches::clear_all empties it");
    explicit(&mut Fake::new(cache), "/w/k", &calls);
    assert!(at(cache, "/w/k").is_some());
    clear_origin_cache();
    assert!(at(cache, "/w/k").is_none(), "clear_origin_cache empties it");

    explicit(&mut Fake::new(cache), "/w/k", &calls);
    let panicked = std::thread::spawn(|| {
        let _held = process_origin_cache().lock();
        panic!("a panic while the cache is held");
    })
    .join();
    assert!(panicked.is_err());
    assert!(cache.is_poisoned());
    let mut fake = Fake::new(cache);
    let found = explicit(&mut fake, "/w/k", &calls);
    assert_eq!(fake.called("root"), 0, "a hit from the whole cache");
    assert_eq!(found.origin.cwd, Some(s("/w/k")));
    explicit(&mut Fake::new(cache), "/w/m", &calls);
    assert!(
        at(cache, "/w/m").is_some(),
        "remembered under a poisoned lock"
    );
    clear_origin_cache();
    assert!(at(cache, "/w/k").is_none() && at(cache, "/w/m").is_none());
}

/// `host_realpath` over a tree in memory, as 3.13.13's `posixpath`
/// walks a `str`: every answer below is the reference's (read with
/// `os.lstat` and `os.readlink` scripted over the same tree, and the
/// escaped spellings over a real one).
mod realpath {
    use super::*;
    use bettermemory_core::fsdata::{Kind, PyErr};

    const P: Flavour = Flavour::Posix;

    fn tree(entries: &[(&[u32], Node)]) -> MemFs {
        let mut fs = MemFs::new(P);
        for (path, node) in entries {
            fs.insert(&fsencode(path).unwrap(), node.clone());
        }
        fs
    }

    fn link(target: &[u32]) -> Node {
        Node::Link(fsencode(target).unwrap())
    }

    fn real(fs: &MemFs, path: &[u32], cwd: Option<&str>) -> Option<PyStr> {
        host_realpath(fs, P, path, &mut || cwd.map(s)).unwrap()
    }

    /// `é` spelled by its UTF-8 bytes' escapes.
    fn escaped(head: &str, tail: &str) -> PyStr {
        [s(head), vec![0xDCC3, 0xDCA9], s(tail)].concat()
    }

    #[test]
    fn a_name_whose_escapes_are_utf_8_keeps_its_text() {
        let path = escaped("/w/", "");
        assert_eq!(real(&tree(&[]), &path, None), Some(path.clone()));
        let fs = tree(&[(&s("/w/\u{e9}"), Node::Dir)]);
        assert_eq!(real(&fs, &path, None), Some(path.clone()), "not /w/\u{e9}");
        let relative = escaped("", "");
        assert_eq!(
            real(&fs, &relative, Some("/w/p")),
            Some(escaped("/w/p/", ""))
        );
    }

    #[test]
    fn a_link_named_through_its_escapes_is_followed() {
        let fs = tree(&[(&s("/w/\u{e9}"), link(&s("/w/v"))), (&s("/w/v"), Node::Dir)]);
        assert_eq!(real(&fs, &escaped("/w/", "/x"), None), Some(s("/w/v/x")));
    }

    #[test]
    fn the_links_seen_are_keyed_by_their_text() {
        // Entered through the escaped spelling, the loop is walked once
        // more before it is seen: the reference stops at /w/b, where a
        // walk keyed by bytes stops at /w/é.
        let fs = tree(&[
            (&s("/w/\u{e9}"), link(&s("b"))),
            (&s("/w/b"), link(&s("\u{e9}"))),
        ]);
        assert_eq!(real(&fs, &escaped("/w/", ""), None), Some(s("/w/b")));
        assert_eq!(real(&fs, &s("/w/\u{e9}"), None), Some(s("/w/\u{e9}")));
    }

    #[test]
    fn a_links_target_is_decoded_as_fsdecode_decodes_it() {
        let mut fs = MemFs::new(P);
        fs.insert(b"/w/l", Node::Link(b"caf\xe9".to_vec()));
        let answer = [s("/w/caf"), vec![0xDCE9]].concat();
        assert_eq!(real(&fs, &s("/w/l"), None), Some(answer));
    }

    #[test]
    fn a_relative_path_is_read_against_getcwd() {
        let fs = tree(&[]);
        assert_eq!(real(&fs, &s("a/b"), None), None, "getcwd raised");
        assert_eq!(real(&fs, &s("a/../b"), Some("/w/p")), Some(s("/w/p/b")));
        assert_eq!(real(&fs, &s("../../../x"), Some("/w/p")), Some(s("/x")));
        assert_eq!(
            real(&fs, &s("/w/x"), None),
            Some(s("/w/x")),
            "asks no getcwd"
        );
    }

    #[test]
    fn an_unencodable_or_nul_path_is_none() {
        let fs = tree(&[]);
        let lone = [s("/w/"), vec![0xD800]].concat();
        assert_eq!(host_realpath(&fs, P, &lone, &mut || None), Ok(None));
        let high = [s("/w/"), vec![0xDC7F]].concat();
        assert_eq!(host_realpath(&fs, P, &high, &mut || None), Ok(None));
        let nul = [s("/w/a"), vec![0], s("b")].concat();
        assert_eq!(host_realpath(&fs, P, &nul, &mut || None), Ok(None));
        // An escape POSIX's surrogateescape takes: a byte of its own.
        let byte = [s("/w/caf"), vec![0xDCE9]].concat();
        assert_eq!(real(&fs, &byte, None), Some(byte.clone()));
    }

    #[test]
    fn links_parents_and_files_on_the_way() {
        let fs = tree(&[
            (&s("/w/l"), link(&s("/w/v/a"))),
            (&s("/w/v/a"), Node::Dir),
            (&s("/w/s/a"), link(&s("../v"))),
            (&s("/w/f"), Node::File(Vec::new())),
        ]);
        assert_eq!(real(&fs, &s("/w/l/../x"), None), Some(s("/w/v/x")));
        assert_eq!(real(&fs, &s("/w/s/a/y"), None), Some(s("/w/v/y")));
        assert_eq!(real(&fs, &s("/w/f/x"), None), Some(s("/w/f/x")));
        assert_eq!(real(&fs, &s("//w/./l/"), None), Some(s("/w/v/a")));
    }

    #[test]
    fn a_working_directory_without_a_separator_meets_str_rindex() {
        let fs = tree(&[]);
        assert_eq!(real(&fs, &s("x"), Some("")), Some(s("/x")));
        assert_eq!(real(&fs, &s(".."), Some("")), None, "rindex raised");
    }

    /// A file system on which `/w/l` is a link to `lstat` and gone to
    /// `readlink` (replaced between the two reads); nothing else exists.
    struct Raced;

    impl bettermemory_core::fsdata::Fs for Raced {
        type File = ();
        fn open(&self, _: &[u8]) -> Result<(), PyErr> {
            unreachable!("only lstat and readlink are read")
        }
        fn fstat(&self, _: &mut ()) -> Result<bettermemory_core::fsdata::Stat, PyErr> {
            unreachable!()
        }
        fn read(&self, _: &mut (), _: usize) -> Result<Vec<u8>, PyErr> {
            unreachable!()
        }
        fn access(&self, _: &[u8], _: bettermemory_core::fsdata::Access) -> Result<bool, PyErr> {
            unreachable!()
        }
        fn open_no_follow(&self, _: &[u8]) -> Result<(), bettermemory_core::fsdata::OsError> {
            unreachable!()
        }
        fn lstat(&self, path: &[u8]) -> Result<Kind, PyErr> {
            match path {
                b"/w/l" => Ok(Kind::Link),
                _ => Err(PyErr::FileNotFound),
            }
        }
        fn readlink(&self, _: &[u8]) -> Result<Vec<u8>, PyErr> {
            Err(PyErr::FileNotFound)
        }
        fn stat(
            &self,
            _: &[u8],
        ) -> Result<bettermemory_core::fsdata::StatResult, bettermemory_core::fsdata::OsError>
        {
            unreachable!()
        }
        fn lstat_result(
            &self,
            _: &[u8],
        ) -> Result<bettermemory_core::fsdata::StatResult, bettermemory_core::fsdata::OsError>
        {
            unreachable!()
        }
        fn listdir(&self, _: &[u8]) -> Result<Vec<Vec<u8>>, bettermemory_core::fsdata::OsError> {
            unreachable!()
        }
    }

    /// `os.readlink` raising an OSError after `os.lstat` saw a link is
    /// ignored as the `lstat`'s own would be: newpath stands and the walk
    /// goes on (the reference answers `/w/l/x`, `/w/l` and `/w/y`).
    #[test]
    fn a_link_gone_before_its_readlink_stands_as_named() {
        let found = |path: &str| host_realpath(&Raced, P, &s(path), &mut || None);
        assert_eq!(found("/w/l/x"), Ok(Some(s("/w/l/x"))));
        assert_eq!(found("/w/l"), Ok(Some(s("/w/l"))));
        assert_eq!(found("/w/l/../y"), Ok(Some(s("/w/y"))));
    }

    #[test]
    fn the_windows_flavour_declines() {
        let fs = MemFs::new(Flavour::Windows);
        let found = host_realpath(&fs, Flavour::Windows, &s("C:\\w"), &mut || None);
        assert!(matches!(found, Err(Error::NotPorted(_))), "{found:?}");
    }
}
