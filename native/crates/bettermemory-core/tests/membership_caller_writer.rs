//! The token writer a caller's resolution gives its model
//! (`membership::caller::writer_of` and `reminter`): the checkout's
//! lineage reaches the writer, a write over real files answers the token
//! and status, and a raise the write kept is the writer's `Err`.
//!
//! The reference's `write_token` is a closure of `_caller` and has no
//! fixture of its own; `checkout_token.remint` is pinned by
//! `checkout_token_remint.jsonl`.

#![cfg(unix)]

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::capture::location::ObjectKey;
use bettermemory_core::checkout_token::write::Machine;
use bettermemory_core::checkout_token::Lineage;
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::location_resolve::TokenWriter;
use bettermemory_core::membership::caller::{reminter, writer_of, WriteRaised};
use bettermemory_core::membership_lines::Raised;
use bettermemory_core::membership_records::records::Checkout;
use bettermemory_core::pyvalue::PyStr;

const TOK: &str = "0123456789ABCDEFGHJKMNPQRS";

fn cps(s: &str) -> PyStr {
    s.chars().map(u32::from).collect()
}

struct Real(std::time::Instant);

impl Machine for Real {
    fn euid(&mut self) -> u32 {
        // The owner of a file this process makes is its effective uid.
        use std::os::unix::fs::MetadataExt;
        let probe = std::env::temp_dir().join(format!("bm-writer-uid-{}", std::process::id()));
        std::fs::create_dir_all(&probe).expect("a scratch folder");
        std::fs::metadata(&probe).expect("its stat").uid()
    }
    fn win32(&self) -> bool {
        false
    }
    fn urandom(&mut self, count: usize) -> Vec<u8> {
        let mut out = vec![0u8; count];
        getrandom::fill(&mut out).expect("random bytes");
        out
    }
    fn monotonic(&mut self) -> f64 {
        self.0.elapsed().as_secs_f64()
    }
    fn sleep(&mut self, seconds: f64) {
        std::thread::sleep(std::time::Duration::from_secs_f64(seconds));
    }
}

fn checkout(token: Option<&str>, key: Option<(&str, &str)>) -> Checkout {
    Checkout {
        id: cps("K1"),
        project: cps("P1"),
        machine: cps("M"),
        kind: cps("primary"),
        object_key: key.map(|(d, i)| ObjectKey {
            device: cps(d),
            inode: cps(i),
            birth: None,
        }),
        common_object_key: None,
        git_dir: Some(cps("/w/r/.git")),
        token: token.map(cps),
        token_status: cps("written"),
        stamps: Vec::new(),
        last_head: None,
        branch: None,
        remotes: Vec::new(),
        manifest: None,
        legacy: false,
        retired: false,
        registered: cps("2026-01-01T00:00:00"),
        views: Vec::new(),
        sessions: Vec::new(),
        replaced_by: None,
        ticks: None,
    }
}

/// `write_token(k)` asks the writer with `k.lineage` and answers what it
/// answers.
#[test]
fn the_writer_is_asked_with_the_checkouts_lineage() {
    let seen: Rc<RefCell<Vec<Option<Lineage>>>> = Rc::default();
    let log = Rc::clone(&seen);
    let inner: TokenWriter<'static> = Box::new(move |lineage| {
        let first = log.borrow().is_empty();
        log.borrow_mut().push(lineage);
        first.then(|| (Some(cps(TOK)), cps("written")))
    });
    let writer = writer_of(inner, WriteRaised::default());
    let held = checkout(Some(TOK), Some(("7", "9")));
    assert_eq!(writer(&held), Ok(Some((Some(cps(TOK)), cps("written")))));
    assert_eq!(writer(&checkout(None, Some(("7", "9")))), Ok(None));
    let seen = seen.borrow();
    assert_eq!(seen.len(), 2);
    let lineage = seen[0].as_ref().expect("a token and a key give a lineage");
    assert_eq!(
        (&lineage.token, &lineage.device, &lineage.inode),
        (&cps(TOK), &cps("7"), &cps("9"))
    );
    assert!(seen[1].is_none());
}

/// A raise the write kept passes out as the writer's `Err`, whatever the
/// writer answered.
#[test]
fn a_kept_raise_is_the_writers_error() {
    let raised = WriteRaised::default();
    let slot = Rc::clone(&raised);
    let inner: TokenWriter<'static> = Box::new(move |_| {
        *slot.borrow_mut() = Some(Raised {
            class: "PermissionError",
            message: String::new(),
        });
        Some((None, PyStr::new()))
    });
    let writer = writer_of(inner, raised);
    let got = writer(&checkout(None, None));
    assert_eq!(got.expect_err("the raise").class, "PermissionError");
}

fn hand(
    raised: &WriteRaised,
) -> impl FnMut(&[u32], bool, bool, Option<Lineage>) -> (Option<PyStr>, PyStr) {
    reminter(
        StdFs,
        Flavour::Posix,
        b"/".to_vec(),
        Box::new(Real(std::time::Instant::now())),
        Rc::clone(raised),
    )
}

/// Over real files: a first write mints a token, the policy off skips,
/// and a bare repository is not written.
#[test]
fn a_remint_writes_the_token_file() {
    let root = std::env::temp_dir().join(format!("bm-writer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let git = root.join("r").join(".git");
    std::fs::create_dir_all(&git).expect("a git directory");
    let git_dir = cps(git.to_str().expect("UTF-8"));
    let raised = WriteRaised::default();
    let mut remint = hand(&raised);

    let (token, status) = remint(&git_dir, false, false, None);
    assert_eq!(token, None);
    assert!(status.starts_with(&cps("skipped")), "{status:?}");
    assert!(!git.join("info/bettermemory").exists());

    let (token, status) = remint(&git_dir, true, true, None);
    assert_eq!(token, None);
    assert!(status.starts_with(&cps("skipped")), "{status:?}");

    let (token, status) = remint(&git_dir, true, false, None);
    let token = token.expect("a token");
    assert_eq!(status, cps("written"));
    let file = std::fs::read_to_string(git.join("info/bettermemory")).expect("the token file");
    let written: String = token.iter().map(|&c| char::from(c as u8)).collect();
    assert_eq!(written.len(), 26);
    assert!(file.ends_with(&format!("{written}\n")), "{file:?}");
    assert!(raised.borrow().is_none());
    let _ = std::fs::remove_dir_all(&root);
}

/// A git directory this build cannot spell is kept as not ported, and a
/// NUL as the ValueError the reference raises.
#[test]
fn a_write_that_cannot_run_is_kept() {
    let raised = WriteRaised::default();
    let mut remint = hand(&raised);
    let got = remint(&[u32::from(b'/'), 0xD800], true, false, None);
    assert_eq!(got, (None, PyStr::new()));
    assert_eq!(raised.borrow().as_ref().map(|r| r.class), Some("NotPorted"));

    let raised = WriteRaised::default();
    let mut remint = hand(&raised);
    remint(&cps("/w/\0/.git"), true, false, None);
    assert_eq!(
        raised.borrow().as_ref().map(|r| r.class),
        Some("ValueError")
    );
}
