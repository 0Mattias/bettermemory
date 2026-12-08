//! Cases a plausible wrong `repository_history_readers` fails: a raise
//! answered as an empty set or with another class or text, a query made
//! after the raise, a lossy commit conversion that makes an id askable,
//! a decline taken for a raise, and the `TallyHistory` impl answering
//! otherwise than the inherent methods over `repository_history.jsonl`.

mod common;

use bettermemory_core::fsdata::{Flavour, MemFs, Node, PyErr};
use bettermemory_core::gitobjects::files::reader::Fault;
use bettermemory_core::gitobjects::files::Stop;
use bettermemory_core::gitobjects::Raised as ObjectRaised;
use bettermemory_core::membership::history::TallyHistory;
use bettermemory_core::membership::Error;
use bettermemory_core::repository_history_readers::{
    fault_error, fingerprint_of, fsencode_refusal, overflow_text, parents_of, spawn_refusal,
    ReaderDeclined, Spawn, NUL_TEXT, SEEK_TAKES_LONG_LONG, SPAWN,
};
use bettermemory_core::unicode::cps;
use common::repository_history_readers::{self as rr, answer, error, Declined};
use serde_json::{json, Value};

fn mapped(fault: Fault) -> Value {
    error(fault_error::<Declined>(fault))
}

#[test]
fn each_fault_maps_to_the_reference_class_and_text() {
    assert_eq!(SEEK_TAKES_LONG_LONG, cfg!(windows));
    assert_eq!(
        overflow_text(false),
        "Python int too large to convert to C long"
    );
    assert_eq!(overflow_text(true), "int too big to convert");
    assert_eq!(
        mapped(Fault::Overflow),
        json!({"raise": "OverflowError", "message": overflow_text(cfg!(windows))})
    );
    assert_eq!(
        mapped(Fault::Key(5)),
        json!({"raise": "KeyError", "message": "5"})
    );
    assert_eq!(
        mapped(Fault::Key(0)),
        json!({"raise": "KeyError", "message": "0"})
    );
    assert_eq!(
        mapped(Fault::Stop(Stop::Raised(PyErr::Value))),
        json!({"raise": "ValueError", "message": NUL_TEXT})
    );
    assert_eq!(NUL_TEXT, "lstat: embedded null character in path");
    assert_eq!(
        mapped(Fault::Stop(Stop::NotPorted)),
        json!({"declined": true})
    );
    assert_eq!(
        fault_error::<Declined>(Fault::Stop(Stop::NotPorted)),
        Error::Store(Declined::from(ReaderDeclined))
    );
    assert_eq!(
        mapped(Fault::Raised(ObjectRaised::IndexError)),
        json!({"raise": "IndexError", "message": "index out of range"})
    );
    // The fixed texts the README states for faults that do not arise:
    // `Fault` carries no sizes or counts.
    assert_eq!(
        mapped(Fault::Raised(ObjectRaised::StructError)),
        json!({
            "raise": "error",
            "message": "unpack_from requires a buffer of at least 4 bytes for unpacking 4 bytes"
        })
    );
    assert_eq!(
        mapped(Fault::Raised(ObjectRaised::ValueError)),
        json!({
            "raise": "ValueError",
            "message": "Exceeds the limit (4300 digits) for integer string conversion"
        })
    );
    for class in [PyErr::Os, PyErr::Permission, PyErr::FileNotFound] {
        assert_eq!(
            mapped(Fault::Stop(Stop::Raised(class))),
            json!({"raise": class.name(), "message": ""})
        );
    }
}

fn file(path: &str, data: &[u8]) -> (Vec<u8>, Node) {
    (path.as_bytes().to_vec(), Node::File(data.to_vec()))
}

/// The NUL alternates case of the POSIX file, in memory: the raise is
/// ValueError with `os.lstat`'s text, then the state the raise left
/// answers without raising again.
#[test]
fn a_nul_alternates_entry_raises_then_answers_from_the_state_left() {
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(b"/m/g/objects/pack", Node::Dir);
    let (p, n) = file("/m/g/objects/info/alternates", b"x\0y\n");
    fs.insert(&p, n);
    let h = rr::history(&fs, Flavour::Posix, "/m/g");
    let t: &dyn TallyHistory<Declined> = &h;
    let id = cps(&"ab".repeat(20));
    let first = t.holds(std::slice::from_ref(&id));
    assert_eq!(
        first.map_err(error),
        Err(json!({"raise": "ValueError", "message": NUL_TEXT}))
    );
    // Nothing was asked after the raise: git was not run.
    assert_eq!(h.with_run(|g| g.runs), 0);
    assert_eq!(t.holds(&[id]).map_err(error), Ok(Default::default()));
}

/// The Windows flavour's `realpath` is not ported: the tally declines,
/// it does not raise and does not answer an empty set.
#[test]
fn the_windows_flavour_declines() {
    let mut fs = MemFs::new(Flavour::Windows);
    fs.insert(b"C:\\m\\g\\objects\\pack", Node::Dir);
    let h = rr::history(&fs, Flavour::Windows, "C:\\m\\g");
    let t: &dyn TallyHistory<Declined> = &h;
    let id = cps(&"ab".repeat(20));
    assert_eq!(
        t.holds(std::slice::from_ref(&id)),
        Err(Error::Store(Declined))
    );
    assert_eq!(h.with_run(|g| g.runs), 0);
}

/// A commit holding a lone surrogate crosses as U+FFFD: never askable,
/// never held, never read, and git is not asked where the reader is
/// complete. A conversion that dropped the surrogate would make the
/// remaining 40 hex characters a held id.
#[test]
fn a_non_scalar_commit_is_held_nowhere() {
    let rows = common::jsonl("repository_history_readers.jsonl");
    let case = &rows[1];
    assert_eq!(case["name"], "a loose repository");
    let fs = common::gitobjects_reader::mem_tree(case, b"/m");
    let h = rr::history(&fs, Flavour::Posix, "/m/g");
    let t: &dyn TallyHistory<Declined> = &h;
    let held = case["a"][0][0].as_str().unwrap().to_owned();
    assert_eq!(held.len(), 40);
    let mut odd = vec![0xD800];
    odd.extend(cps(&held));
    let mut swapped = cps(&held);
    swapped[0] = 0xDC00;
    for id in [&odd, &swapped] {
        assert_eq!(t.holds(std::slice::from_ref(id)), Ok(Default::default()));
        assert_eq!(
            t.holds_objects(std::slice::from_ref(id)),
            Ok(Default::default())
        );
        assert_eq!(t.fingerprint(id), Ok(None));
        assert_eq!(t.parents(id), Ok(Vec::new()));
    }
    // The id itself is held, so the surrogate alone made the difference.
    assert_eq!(
        t.holds(&[cps(&held)]).map(|s| s.len()),
        Ok(1),
        "the id without its surrogate is held"
    );
    assert_eq!(h.with_run(|g| g.runs), 0);
}

/// Every step of `repository_history.jsonl` over its scripted reader and
/// git: the four tally questions through `TallyHistory`, each answer and
/// git call equal to the inherent method's, a raise as its class.
#[test]
fn tally_history_answers_as_the_inherent_methods() {
    use common::repository_history::{answer as inherent, history};
    let rows = common::jsonl("repository_history.jsonl");
    let mut asked = 0;
    for case in &rows[1..] {
        let a = history(case);
        let b = history(case);
        for step in case["s"].as_array().unwrap() {
            let method = step[0].as_str().unwrap();
            let want = inherent(&a, method, &step[1]);
            let got = if matches!(
                method,
                "holds" | "holds_objects" | "fingerprint" | "parents"
            ) {
                asked += 1;
                let got = answer(&b, method, &step[1]);
                match got.get("raise") {
                    Some(class) => json!({ "raised": class }),
                    None => got,
                }
            } else {
                inherent(&b, method, &step[1])
            };
            assert_eq!(got, want, "case {} step {step}", case["name"]);
            let qa = a.with_run(|r| std::mem::take(&mut r.events));
            let qb = b.with_run(|r| std::mem::take(&mut r.events));
            assert_eq!(qa, qb, "case {} step {step}: git calls", case["name"]);
        }
    }
    assert!(asked > 20, "only {asked} tally questions replayed");
}

/// A raise stops the question where the reference's exception unwinds:
/// the incomplete reader's git is never asked after it (the script holds
/// no answer, and running it would fail the case).
#[test]
fn a_raise_is_handed_back_before_any_further_query() {
    use common::repository_history::history;
    for (method, raise) in [
        ("holds", "has_many:*"),
        ("holds_objects", "has_many:*"),
        ("fingerprint", "read:*"),
        ("parents", "read:*"),
    ] {
        let case = json!({"r": {"c": false, "x": [raise]}, "g": [], "s": []});
        let h = history(&case);
        let arg = if method.starts_with("holds") {
            json!(["ab".repeat(20)])
        } else {
            json!("ab".repeat(20))
        };
        assert_eq!(
            answer(&h, method, &arg),
            json!({"raise": "ValueError", "message": ""}),
            "{method}"
        );
        assert!(h.with_run(|r| r.events.is_empty()), "{method} ran git");
    }
}

/// The offset of 2**63 is a raise for every read of that commit, again on
/// a second ask (`parents` caches nothing it could not read), while
/// `holds` answers it held.
#[test]
fn an_offset_of_2_to_the_63_raises_each_time_it_is_read() {
    let rows = common::jsonl("repository_history_readers_platform.jsonl");
    let case = &rows[1];
    assert_eq!(case["name"], "a commit listed at offset 2**63");
    let (got, calls) = rr::run(case);
    let overflow = json!({"raise": "OverflowError", "message": overflow_text(cfg!(windows))});
    assert_eq!(got[1], overflow);
    assert_eq!(got[2], overflow);
    assert_eq!(got[3], overflow);
    assert_eq!(got[0].as_array().unwrap().len(), 2);
    assert_eq!(got[4].as_array().unwrap().len(), 1);
    assert!(got[5].is_string());
    assert!(calls.is_empty());
}

/// D1: for each row that carries the reference's answer, this build's
/// answer is not it (a common directory holding a NUL raises with
/// `os.lstat`'s text, the reference with `os.stat`'s), and the steps
/// after the raise agree.
#[test]
fn d1_rows_answer_otherwise_than_the_reference() {
    let rows = common::jsonl("repository_history_readers.jsonl");
    let mut seen = 0;
    for case in rows[1..].iter().filter(|c| c.get("reference").is_some()) {
        let (got, _) = rr::run(case);
        assert_ne!(
            Value::Array(got.clone()),
            case["reference"],
            "{}",
            case["name"]
        );
        assert_eq!(case["difference"], "D1");
        assert_eq!(
            got[0],
            json!({"raise": "ValueError", "message": NUL_TEXT}),
            "{}",
            case["name"]
        );
        assert_eq!(
            case["reference"][0],
            json!({"raise": "ValueError", "message": "stat: embedded null character in path"})
        );
        assert_eq!(&got[1..], &case["reference"].as_array().unwrap()[1..]);
        seen += 1;
    }
    assert_eq!(seen, 1);
}

/// `os.fsencode`'s refusal as CPython 3.11 to 3.14 word it (read off the
/// reference): a surrogate it cannot escape alone, a run of two, an
/// escapable prefix passed over, and text that encodes.
#[test]
fn fsencode_refusal_words_the_reference_error() {
    let one = |c: u32, at: usize| {
        format!("'utf-8' codec can't encode character '\\u{c:04x}' in position {at}: surrogates not allowed")
    };
    let mut odd = vec![0xD800];
    odd.extend(cps(&"a".repeat(39)));
    assert_eq!(fsencode_refusal(&odd), Some(one(0xD800, 0)));
    assert_eq!(fsencode_refusal(&[0xDFFF]), Some(one(0xDFFF, 0)));
    assert_eq!(fsencode_refusal(&[0xDCFF, 0xDD00]), Some(one(0xDD00, 1)));
    assert_eq!(
        fsencode_refusal(&[0x61, 0xDC80, 0xD800, 0x62]),
        Some(one(0xD800, 2))
    );
    assert_eq!(
        fsencode_refusal(&[0x61, 0xD800, 0xDC80, 0x62]),
        Some(
            "'utf-8' codec can't encode characters in position 1-2: surrogates not allowed"
                .to_owned()
        )
    );
    assert_eq!(
        fsencode_refusal(&[0xDC7F, 0xDC80]),
        Some(
            "'utf-8' codec can't encode characters in position 0-1: surrogates not allowed"
                .to_owned()
        )
    );
    assert_eq!(fsencode_refusal(&[0xDC80, 0xDC7F]), Some(one(0xDC7F, 1)));
    assert_eq!(
        fsencode_refusal(&[0x78, 0xD800, 0x79, 0xDBFF]),
        Some(one(0xD800, 1))
    );
    assert_eq!(fsencode_refusal(&[0xDC80, 0xDCFF, 0x61]), None);
    assert_eq!(fsencode_refusal(&cps("abc\u{FFFD}")), None);
    assert_eq!(fsencode_refusal(&[]), None);
}

fn refused(text: &str) -> Value {
    json!({"raise": "UnicodeEncodeError", "message": text})
}

/// Where the reader is incomplete, a commit the spawn refuses raises
/// UnicodeEncodeError from `fingerprint` and `parents`, every time, and git
/// is not run; where the spawn takes it (Windows), git is asked once per
/// question and answers nothing. A commit whose surrogates the spawn
/// escapes reaches git on every host. A complete reader never asks git.
#[test]
fn a_commit_the_spawn_refuses_raises_where_the_reader_is_incomplete() {
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(b"/m/g", Node::Dir);
    let mut odd = vec![0xD800];
    odd.extend(cps(&"a".repeat(39)));
    let text = fsencode_refusal(&odd).unwrap();

    let h = rr::history(&fs, Flavour::Posix, "/m/g");
    for _ in 0..2 {
        assert_eq!(
            fingerprint_of::<_, _, _, Declined>(&h, &odd, Spawn::Posix).map_err(error),
            Err(refused(&text))
        );
        assert_eq!(
            parents_of::<_, _, _, Declined>(&h, &odd, Spawn::Posix).map_err(error),
            Err(refused(&text))
        );
    }
    assert_eq!(h.with_run(|g| g.runs), 0);
    let t: &dyn TallyHistory<Declined> = &h;
    let host = if cfg!(unix) {
        Err(refused(&text))
    } else {
        Ok(Value::Null)
    };
    assert_eq!(
        t.fingerprint(&odd).map_err(error).map(|_| Value::Null),
        host
    );

    // The spawn takes it: git runs with the text the inherent method
    // sees, and its None stands.
    let h = rr::history(&fs, Flavour::Posix, "/m/g");
    assert_eq!(
        fingerprint_of::<_, _, _, Declined>(&h, &odd, Spawn::Windows),
        Ok(None)
    );
    assert_eq!(
        parents_of::<_, _, _, Declined>(&h, &odd, Spawn::Windows),
        Ok(Vec::new())
    );
    let sent = format!("\u{FFFD}{}", "a".repeat(39));
    let want = json!([["cat-file", "commit", sent], null]);
    assert_eq!(h.with_run(|g| g.calls.clone()), vec![want.clone(), want]);

    // Escapable surrogates only: git is asked as the reference asks it.
    let h = rr::history(&fs, Flavour::Posix, "/m/g");
    let escaped: Vec<u32> = (0..40).map(|i| 0xDC80 + i).collect();
    assert_eq!(
        fingerprint_of::<_, _, _, Declined>(&h, &escaped, Spawn::Posix),
        Ok(None)
    );
    assert_eq!(h.with_run(|g| g.runs), 1);

    // A complete reader answers nothing and never asks git.
    let rows = common::jsonl("repository_history_readers.jsonl");
    let full = common::gitobjects_reader::mem_tree(&rows[1], b"/m");
    let h = rr::history(&full, Flavour::Posix, "/m/g");
    assert_eq!(
        fingerprint_of::<_, _, _, Declined>(&h, &odd, Spawn::Posix),
        Ok(None)
    );
    assert_eq!(
        parents_of::<_, _, _, Declined>(&h, &odd, Spawn::Posix),
        Ok(Vec::new())
    );
    assert_eq!(h.with_run(|g| g.runs), 0);
}

/// The reader's raise comes before the spawn's refusal: a common
/// directory holding a NUL raises its ValueError first, then the
/// incomplete reader it left refuses the commit.
#[test]
fn the_reader_raises_before_the_spawn_refuses() {
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(b"/m/g", Node::Dir);
    let h = rr::history(&fs, Flavour::Posix, "/m/g\0x");
    let mut odd = vec![0xD800];
    odd.extend(cps(&"a".repeat(39)));
    assert_eq!(
        fingerprint_of::<_, _, _, Declined>(&h, &odd, Spawn::Posix).map_err(error),
        Err(json!({"raise": "ValueError", "message": NUL_TEXT}))
    );
    assert_eq!(
        fingerprint_of::<_, _, _, Declined>(&h, &odd, Spawn::Posix).map_err(error),
        Err(refused(&fsencode_refusal(&odd).unwrap()))
    );
    assert_eq!(h.with_run(|g| g.runs), 0);
}

/// The spawn's refusal of an argument on each host, as read off the
/// reference on POSIX (3.13) and from CPython's source on Windows: on
/// POSIX the argument is encoded whole first, so a surrogate it cannot
/// escape is refused wherever it stands, and then a NUL in the encoding
/// is; on Windows only a NUL is refused, worded by
/// `PyUnicode_AsWideCharString`.
#[test]
fn spawn_refusal_words_each_hosts_error() {
    assert_eq!(
        SPAWN,
        if cfg!(unix) {
            Spawn::Posix
        } else {
            Spawn::Windows
        }
    );
    let null_byte = Some(("ValueError", "embedded null byte".to_owned()));
    let null_char = Some(("ValueError", "embedded null character".to_owned()));
    let nul = cps("0123456789abc\0def0123456789abcdef01234567");
    assert_eq!(spawn_refusal(&nul, Spawn::Posix), null_byte);
    assert_eq!(spawn_refusal(&[0], Spawn::Posix), null_byte);
    assert_eq!(spawn_refusal(&nul, Spawn::Windows), null_char);
    let after = [0x61, 0, 0xD800];
    let before = [0x61, 0xD800, 0];
    for arg in [&after[..], &before[..]] {
        assert_eq!(
            spawn_refusal(arg, Spawn::Posix),
            fsencode_refusal(arg).map(|t| ("UnicodeEncodeError", t))
        );
        assert!(fsencode_refusal(arg).is_some());
        assert_eq!(spawn_refusal(arg, Spawn::Windows), null_char);
    }
    assert_eq!(spawn_refusal(&[0xDC80, 0, 0x65], Spawn::Posix), null_byte);
    assert_eq!(spawn_refusal(&[0xD800, 0x61], Spawn::Windows), None);
    assert_eq!(spawn_refusal(&cps("abc"), Spawn::Posix), None);
    assert_eq!(spawn_refusal(&cps("abc"), Spawn::Windows), None);
    assert_eq!(spawn_refusal(&[], Spawn::Posix), None);
}

/// Where the reader is incomplete, a commit holding a NUL raises the
/// spawn's ValueError from `fingerprint` and `parents`, every time, on
/// each host with its own text, and git is not run; a complete reader
/// answers None and () without git.
#[test]
fn a_commit_holding_a_nul_raises_where_the_reader_is_incomplete() {
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(b"/m/g", Node::Dir);
    let nul = cps("0123456789abc\0def0123456789abcdef01234567");
    let upper = cps(&format!("ABC\0{}", "D".repeat(36)));
    for (host, text) in [
        (Spawn::Posix, "embedded null byte"),
        (Spawn::Windows, "embedded null character"),
    ] {
        let want = json!({"raise": "ValueError", "message": text});
        let h = rr::history(&fs, Flavour::Posix, "/m/g");
        for commit in [&nul, &nul, &upper] {
            assert_eq!(
                fingerprint_of::<_, _, _, Declined>(&h, commit, host).map_err(error),
                Err(want.clone())
            );
            assert_eq!(
                parents_of::<_, _, _, Declined>(&h, commit, host).map_err(error),
                Err(want.clone())
            );
        }
        assert_eq!(h.with_run(|g| g.runs), 0);
    }
    let h = rr::history(&fs, Flavour::Posix, "/m/g");
    let t: &dyn TallyHistory<Declined> = &h;
    let text = if cfg!(unix) {
        "embedded null byte"
    } else {
        "embedded null character"
    };
    assert_eq!(
        t.parents(&nul).map_err(error),
        Err(json!({"raise": "ValueError", "message": text}))
    );
    assert_eq!(h.with_run(|g| g.runs), 0);

    let rows = common::jsonl("repository_history_readers.jsonl");
    let full = common::gitobjects_reader::mem_tree(&rows[1], b"/m");
    let h = rr::history(&full, Flavour::Posix, "/m/g");
    for host in [Spawn::Posix, Spawn::Windows] {
        assert_eq!(
            fingerprint_of::<_, _, _, Declined>(&h, &nul, host),
            Ok(None)
        );
        assert_eq!(
            parents_of::<_, _, _, Declined>(&h, &nul, host),
            Ok(Vec::new())
        );
    }
    assert_eq!(h.with_run(|g| g.runs), 0);
}
