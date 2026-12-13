//! Faults a plausible `handler_host` has: the published caller not
//! passed to the recorder's capture closure, `capture_origin` called with
//! a cwd or a source, an entry of the class table swapped, the
//! declaration not consulted before the capture, a capture that does not
//! go through the process's cache, and the declaration builder reading
//! no published caller or naming its raise wrongly.

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::config::{self, report::SystemFs};
use bettermemory_core::event_recorder::{EventActor, EventSink, PyException, Recorder};
use bettermemory_core::fsdata::realpath::Unresolved;
use bettermemory_core::fsdata::{Flavour, OsError, PyErr};
use bettermemory_core::git_calls::RunRaised;
use bettermemory_core::gitconfig::remotes::NotPortedWhy;
use bettermemory_core::gitfile_rule::gitdir::Failure;
use bettermemory_core::githead::signature::{First, Signature};
use bettermemory_core::gitsystem::answers;
use bettermemory_core::handler_host::{
    capture_caller_over, capture_origin_over, declaration, raised, worktree_of, NOT_PORTED,
};
use bettermemory_core::identity::{Caller, Published, Workspace, ENV_WORKSPACE};
use bettermemory_core::origin_cache::{CaptureSignature, SignatureError};
use bettermemory_core::origin_capture::{CaptureReads, Error};
use bettermemory_core::origin_git::{self, Remote, Root};
use bettermemory_core::origin_gitfiles::root::RootFault;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;

/// Scripted reads: a declaration or none, `pcwd` the process directory,
/// every root the directory itself, each read logged by name.
struct Reads {
    decl: Option<(PyStr, PyStr)>,
    pcwd: PyStr,
    root_raises: Option<Error>,
    log: Vec<&'static str>,
}

impl Reads {
    fn new(decl: Option<&str>, pcwd: &str) -> Reads {
        Reads {
            decl: decl.map(|d| (cps(d), cps("env"))),
            pcwd: cps(pcwd),
            root_raises: None,
            log: Vec::new(),
        }
    }
}

impl CaptureReads for Reads {
    fn declaration(&mut self) -> Result<Option<(PyStr, PyStr)>, Error> {
        self.log.push("decl");
        Ok(self.decl.clone())
    }
    fn process_cwd(&mut self) -> Result<Option<PyStr>, Error> {
        Ok(Some(self.pcwd.clone()))
    }
    fn realpath(&mut self, path: &[u32]) -> Result<Option<PyStr>, Error> {
        Ok(Some(path.to_vec()))
    }
    fn flavour(&self) -> Flavour {
        Flavour::Posix
    }
    fn monotonic(&mut self) -> f64 {
        5.0
    }
    fn wall(&mut self) -> f64 {
        5.0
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
        self.log.push("root");
        if let Some(e) = self.root_raises.clone() {
            return Err(e);
        }
        Ok((Some(cwd.to_vec()), false, None))
    }
    fn remote_url_and_alternates(&mut self, _: &[u32]) -> Result<Remote, Error> {
        Ok((None, Vec::new(), false))
    }
    fn branch(&mut self, _: &[u32]) -> Result<Option<PyStr>, Error> {
        Ok(None)
    }
}

struct NoSink;

impl EventSink for NoSink {
    fn record_event(
        &mut self,
        _: &[u32],
        _: PyValue,
        _: EventActor,
        _: Option<bool>,
        _: Option<u32>,
        _: Option<f64>,
        _: Vec<(PyStr, PyValue)>,
    ) -> Result<(), PyException> {
        Ok(())
    }
}

fn recorder<C>(declared: bool, capture: C) -> Recorder<NoSink, C>
where
    C: FnMut(&Published) -> Result<Option<PyStr>, PyException>,
{
    Recorder {
        store: NoSink,
        session_id: cps("s"),
        enabled: true,
        worktree_root: Some(cps("/k/own")),
        attribution: vec![],
        triggered_from: vec![],
        secret_spans: Box::new(|_| Vec::new()),
        declaration: Box::new(move |_: &Published| {
            Ok(declared.then(|| (cps("/k/declared"), cps("env"))))
        }),
        capture_worktree: capture,
        warn: Box::new(|_| Ok(())),
    }
}

#[test]
fn the_recorder_passes_the_request_published_caller_to_the_capture() {
    let published = Published::default();
    let at = &published as *const Published as usize;
    let seen = Rc::new(RefCell::new(Vec::new()));
    let kept = seen.clone();
    let mut rec = recorder(true, move |p: &Published| {
        kept.borrow_mut().push(p as *const Published as usize);
        Ok(Some(cps("/k/root")))
    });
    assert_eq!(
        rec.worktree_for_request(&published),
        Ok(Some(cps("/k/root")))
    );
    assert_eq!(
        *seen.borrow(),
        vec![at],
        "the request's own published caller"
    );
}

#[test]
fn the_declaration_is_consulted_before_any_capture() {
    let calls = Rc::new(RefCell::new(0));
    let counted = calls.clone();
    let mut rec = recorder(false, move |_: &Published| {
        *counted.borrow_mut() += 1;
        Ok(Some(cps("/k/root")))
    });
    let published = Published::default();
    assert_eq!(
        rec.worktree_for_request(&published),
        Ok(Some(cps("/k/own")))
    );
    assert_eq!(
        *calls.borrow(),
        0,
        "no declaration: the recorder's own root"
    );
}

#[test]
fn worktree_of_answers_the_root_and_names_the_raise() {
    let mut reads = Reads::new(Some("/k/worktree-of"), "/k/proc");
    let mut ok = worktree_of(|_: &Published| capture_origin_over(&mut reads));
    assert_eq!(ok(&Published::default()), Ok(Some(cps("/k/worktree-of"))));
    let mut failing = Reads::new(Some("/k/worktree-of-raise"), "/k/proc");
    failing.root_raises = Some(Error::Git(origin_git::Error::Run(RunRaised::ReadDeadline)));
    let mut bad = worktree_of(|_: &Published| capture_origin_over(&mut failing));
    let e = bad(&Published::default()).unwrap_err();
    assert_eq!(
        (e.class.as_str(), e.message.is_empty()),
        ("ReadDeadline", true)
    );
}

#[test]
fn capture_origin_passes_no_cwd_and_no_source() {
    // No declaration: the process directory, labelled as such, the
    // declaration asked first.
    let mut reads = Reads::new(None, "/k/no-cwd-proc");
    let found = capture_origin_over(&mut reads).unwrap();
    assert_eq!(found.origin.cwd, Some(cps("/k/no-cwd-proc")));
    assert_eq!(found.origin.source, Some(cps("process-cwd")));
    assert_eq!(reads.log.first(), Some(&"decl"));
    // A declaration names the directory and the source.
    let mut reads = Reads::new(Some("/k/no-cwd-decl"), "/k/no-cwd-proc2");
    let found = capture_origin_over(&mut reads).unwrap();
    assert_eq!(found.origin.cwd, Some(cps("/k/no-cwd-decl")));
    assert_eq!(found.origin.source, Some(cps("env")));
}

#[test]
fn capture_caller_of_a_cwd_reads_no_declaration() {
    let mut reads = Reads::new(Some("/k/caller-decl"), "/k/caller-proc");
    let found = capture_caller_over(Some(&cps("/k/caller-posted")), &mut reads).unwrap();
    assert_eq!(found.origin.cwd, Some(cps("/k/caller-posted")));
    assert_eq!(found.origin.source, Some(cps("process-cwd")));
    assert!(!reads.log.contains(&"decl"));
    let mut reads = Reads::new(Some("/k/caller-decl2"), "/k/caller-proc");
    let found = capture_caller_over(None, &mut reads).unwrap();
    assert_eq!(found.origin.source, Some(cps("env")));
}

#[test]
fn captures_go_through_the_process_cache() {
    let mut reads = Reads::new(Some("/k/cached"), "/k/proc");
    capture_origin_over(&mut reads).unwrap();
    let mut again = Reads::new(Some("/k/cached"), "/k/proc");
    capture_origin_over(&mut again).unwrap();
    assert_eq!(reads.log, ["decl", "root"]);
    assert_eq!(
        again.log,
        ["decl"],
        "a hit in the process's cache runs no probe"
    );
    let mut caller = Reads::new(None, "/k/proc");
    capture_caller_over(Some(&cps("/k/cached")), &mut caller).unwrap();
    assert_eq!(
        caller.log,
        Vec::<&str>::new(),
        "capture_caller shares the cache"
    );
}

fn class_text(error: Error) -> (String, String) {
    let e = raised(&error);
    (
        e.class,
        String::from_utf8(e.message.iter().map(|&c| c as u8).collect()).unwrap(),
    )
}

#[test]
fn every_entry_of_the_class_table() {
    use origin_git::Error as G;
    let nul = "lstat: embedded null character in path";
    let spawn_nul = if cfg!(unix) {
        "embedded null byte"
    } else {
        "embedded null character"
    };
    let table: Vec<(Error, &str, &str)> = vec![
        (
            Error::Declaration(config::no_home()),
            "RuntimeError",
            "Could not determine home directory.",
        ),
        (
            Error::Git(G::Run(RunRaised::ReadDeadline)),
            "ReadDeadline",
            "",
        ),
        (
            Error::Git(G::Run(RunRaised::AssertionError)),
            "AssertionError",
            "",
        ),
        (
            Error::Git(G::Run(RunRaised::Other)),
            "ValueError",
            spawn_nul,
        ),
        (Error::Git(G::Files(Failure::Unsettled)), "_Unsettled", ""),
        (
            Error::Git(G::Files(Failure::Os(OsError::new(
                PyErr::Permission,
                "EACCES",
            )))),
            "PermissionError",
            "",
        ),
        (
            Error::Git(G::Files(Failure::Os(OsError::new(PyErr::Os, "ELOOP")))),
            "OSError",
            "",
        ),
        (Error::Git(G::Files(Failure::Value)), "ValueError", nul),
        (
            Error::Git(G::Files(Failure::Raised("RecursionError"))),
            "RecursionError",
            "",
        ),
        (
            Error::Git(G::RefusedRoot(RootFault::Value)),
            "ValueError",
            nul,
        ),
        (
            Error::Git(G::Resolve(Unresolved::Raised(PyErr::Value))),
            "ValueError",
            nul,
        ),
        (
            Error::Git(G::Resolve(Unresolved::Raised(PyErr::Permission))),
            "PermissionError",
            "",
        ),
        (
            Error::Git(G::Decode(answers::Raised::UnicodeDecodeError)),
            "UnicodeDecodeError",
            "",
        ),
        (
            Error::Git(G::Decode(answers::Raised::ValueError)),
            "ValueError",
            "",
        ),
        (Error::Git(G::UnicodeEncode), "UnicodeEncodeError", ""),
        (
            Error::Signature(SignatureError::Discovery("RecursionError")),
            "RecursionError",
            "",
        ),
    ];
    for (error, class, text) in table {
        assert_eq!(
            class_text(error.clone()),
            (class.to_owned(), text.to_owned()),
            "{error:?}"
        );
    }
    // The declaration's decline keeps its own class; every read this
    // build does not have is NotPorted.
    let decline = config::Raised {
        class: "NotPorted",
        message: "a declared workspace holding a lone surrogate".to_owned(),
    };
    assert_eq!(class_text(Error::Declaration(decline)).0, NOT_PORTED);
    for error in [
        Error::Git(G::Files(Failure::NotPorted)),
        Error::Git(G::RefusedRoot(RootFault::NotPorted)),
        Error::Git(G::Resolve(Unresolved::NotPorted)),
        Error::Signature(SignatureError::Filesystem),
        Error::Signature(SignatureError::Configuration(NotPortedWhy::Stamp)),
        Error::NotPorted("realpath under the Windows flavour"),
    ] {
        let (class, text) = class_text(error.clone());
        assert_eq!(class, NOT_PORTED, "{error:?}");
        assert!(!text.is_empty(), "a decline says what it is: {error:?}");
    }
}

#[test]
fn the_declaration_builder_reads_the_published_caller_and_names_its_raise() {
    let fs = || SystemFs {
        home: None,
        cwd: Some("/k".to_owned()),
    };
    let mut none = declaration(|_| None, || Some(cps("/k")), fs(), config::Flavour::Posix);
    assert_eq!(none(&Published::default()), Ok(None));
    // A published caller whose header declared its workspace: read from
    // the caller, the environment silent.
    let mut published = Published::default();
    let _ = published.publish(Caller {
        workspace: Workspace {
            path: Some(cps("/k/hd")),
            source: cps("header"),
        },
        ..Caller::default()
    });
    assert_eq!(none(&published), Ok(Some((cps("/k/hd"), cps("header")))));
    let env = |name: &str| (name == ENV_WORKSPACE).then(|| cps("/k/ws"));
    let mut declared = declaration(env, || Some(cps("/k")), fs(), config::Flavour::Posix);
    assert_eq!(
        declared(&Published::default()),
        Ok(Some((cps("/k/ws"), cps("env"))))
    );
    let home = |name: &str| (name == ENV_WORKSPACE).then(|| cps("~/ws"));
    let mut homeless = declaration(home, || Some(cps("/k")), fs(), config::Flavour::Posix);
    let e = homeless(&Published::default()).unwrap_err();
    assert_eq!(e.class, "RuntimeError");
    assert_eq!(e.message, cps("Could not determine home directory."));
}
