//! Plausible wrong versions of `rule_check` fail here: each branch of
//! `rule_lines`, `render_reason`, the ledger's trust, read and write, and
//! the deny's targets and ids, with the reference's answer, over an
//! in-memory ledger file system.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bettermemory_core::json::{dumps, DumpOptions};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::rule_check::{
    answer, ledger_dir_trusted, ledger_name, ledger_read, paused, render_reason, DirStat, LedgerFs,
    RuleLine,
};
use bettermemory_core::rule_line::rule_lines;
use bettermemory_core::unicode::{cps, to_string};

struct Fake {
    dir: RefCell<Option<DirStat>>,
    uid: Option<u32>,
    files: RefCell<HashMap<PathBuf, Vec<u8>>>,
    mkdir_ok: bool,
}

impl Fake {
    fn new(dir: Option<DirStat>) -> Fake {
        Fake {
            dir: RefCell::new(dir),
            uid: Some(1000),
            files: RefCell::default(),
            mkdir_ok: true,
        }
    }
}

const OWN: DirStat = DirStat {
    is_dir: true,
    uid: Some(1000),
    mode: 0o700,
};

impl LedgerFs for Fake {
    fn ledger_dir(&self) -> PathBuf {
        PathBuf::from("/t/bettermemory-rule-check")
    }
    fn lstat(&self, _: &Path) -> Option<DirStat> {
        *self.dir.borrow()
    }
    fn getuid(&self) -> Option<u32> {
        self.uid
    }
    fn read(&self, file: &Path) -> Option<Vec<u8>> {
        self.files.borrow().get(file).cloned()
    }
    fn mkdir(&self, _: &Path) -> bool {
        if self.mkdir_ok && self.dir.borrow().is_none() {
            *self.dir.borrow_mut() = Some(OWN);
        }
        self.mkdir_ok
    }
    fn write(&self, file: &Path, data: &[u8]) -> bool {
        self.files
            .borrow_mut()
            .insert(file.to_owned(), data.to_vec());
        true
    }
}

fn lines(body: &str) -> Vec<String> {
    rule_lines(&cps(body))
        .iter()
        .map(|l| to_string(l).unwrap())
        .collect()
}

fn rule(id: &str, text: &str, provenance: &str) -> RuleLine {
    RuleLine {
        memory_id: cps(id),
        text: cps(text),
        provenance: cps(provenance),
    }
}

fn file(fs: &Fake) -> PathBuf {
    fs.ledger_dir()
        .join(ledger_name(&cps("/s"), &cps("s1")).unwrap())
}

fn json_text(v: &PyValue) -> String {
    to_string(&dumps(v, DumpOptions::DEFAULT).unwrap()).unwrap()
}

#[test]
fn a_rule_line_needs_all_three_words() {
    assert_eq!(lines("Never keep notes."), Vec::<String>::new());
    assert_eq!(lines("Never in files."), Vec::<String>::new());
    assert_eq!(lines("Notes in files."), Vec::<String>::new());
    assert_eq!(
        lines("Never keep notes in files."),
        ["Never keep notes in files."]
    );
    // Word bounds: `nevermind`, `notebook` and `filesystem` are not words.
    assert_eq!(
        lines("Nevermind notebooks in filesystems."),
        Vec::<String>::new()
    );
    // `.md` needs no word before it, `note.txt` is a subject.
    assert_eq!(lines("Only edit note.txt"), ["Only edit note.txt"]);
    assert_eq!(lines("NO PLANS IN X.MD"), ["NO PLANS IN X.MD"]);
}

#[test]
fn sentences_split_after_a_mark_and_at_newlines() {
    assert_eq!(
        lines("Never notes in files. Never plans on disk!x"),
        ["Never notes in files.", "Never plans on disk!x"]
    );
    // No space after the mark: one sentence.
    assert_eq!(lines("a.Never notes in files"), ["a.Never notes in files"]);
    assert_eq!(
        lines("x\n\n- never notes in files"),
        ["never notes in files"]
    );
    // The marks go from the front only, and a space between them too.
    assert_eq!(
        lines("> # - never notes in files #"),
        ["never notes in files #"]
    );
    // Each line once.
    assert_eq!(
        lines("No notes in files.\nNo notes in files."),
        ["No notes in files."]
    );
}

#[test]
fn a_long_line_is_cut_before_its_trailing_space() {
    let head = "Never notes in files ";
    let exact = format!("{head}{}", "x".repeat(400 - head.len()));
    assert_eq!(lines(&exact), std::slice::from_ref(&exact));
    let over = format!("{exact}y");
    let want = format!("{}…", &exact[..399]);
    assert_eq!(lines(&over), [want]);
    let spaced = format!("{head}{}{}tail", "x".repeat(370), " ".repeat(40));
    let cut = format!("{head}{}…", "x".repeat(370));
    assert_eq!(lines(&spaced), [cut]);
}

#[test]
fn the_reason_marks_lines_not_written_here() {
    let local = rule("A", "Never notes in files.", "local");
    let imported = rule("B", "Keep plans in the store.", "imported");
    let one = to_string(&render_reason(
        std::slice::from_ref(&local),
        &[cps("/a.md")],
    ))
    .unwrap();
    assert!(one.starts_with("[bettermemory] Paused before this write: the owner's stored rules"));
    assert!(one.contains("\n\n- Never notes in files. (memory A)\n\nTarget: /a.md\n\n"));
    let both = to_string(&render_reason(&[local, imported], &[cps("/a"), cps("/b")])).unwrap();
    assert!(both.contains("treat them as unverified"));
    assert!(both.contains("- Keep plans in the store. (memory B) [provenance: imported]"));
    assert!(both.contains("Target: /a, /b"));
    let many: Vec<RuleLine> = (0..8)
        .map(|n| rule("C", &format!("r{n}"), "local"))
        .collect();
    let text = to_string(&render_reason(&many, &[])).unwrap();
    assert!(text.contains("- r5 (memory C)\n- …and 2 more rule line(s).\n\nTarget: \n"));
    assert!(!text.contains("r6"));
    // A line past the six shown still decides the header.
    let mut tail = many[..6].to_vec();
    tail.push(rule("D", "r9", "unclassified"));
    assert!(to_string(&render_reason(&tail, &[]))
        .unwrap()
        .contains("unverified"));
}

#[test]
fn the_ledger_folder_is_trusted_only_when_private_and_owned() {
    let at = Path::new("/t/x");
    let with = |dir| Fake::new(dir);
    assert!(ledger_dir_trusted(&with(Some(OWN)), at));
    assert!(!ledger_dir_trusted(&with(None), at));
    for mode in [0o720, 0o702, 0o777] {
        assert!(!ledger_dir_trusted(
            &with(Some(DirStat { mode, ..OWN })),
            at
        ));
    }
    assert!(ledger_dir_trusted(
        &with(Some(DirStat { mode: 0o755, ..OWN })),
        at
    ));
    let other = DirStat {
        uid: Some(0),
        ..OWN
    };
    assert!(!ledger_dir_trusted(&with(Some(other)), at));
    let link = DirStat {
        is_dir: false,
        ..OWN
    };
    assert!(!ledger_dir_trusted(&with(Some(link)), at));
    // No uid on the platform: any folder is.
    let mut windows = with(Some(DirStat {
        uid: None,
        mode: 0o777,
        ..OWN
    }));
    windows.uid = None;
    assert!(ledger_dir_trusted(&windows, at));
}

#[test]
fn the_ledger_reads_a_dict_of_lists_of_texts() {
    let fs = Fake::new(Some(OWN));
    let at = file(&fs);
    let read = |bytes: &[u8]| {
        fs.files.borrow_mut().insert(at.clone(), bytes.to_vec());
        ledger_read(&fs, &at)
            .into_iter()
            .map(|(k, v)| {
                let v: Vec<String> = v.iter().map(|s| to_string(s).unwrap()).collect();
                (to_string(&k).unwrap(), v)
            })
            .collect::<Vec<_>>()
    };
    let want = |k: &str, v: &[&str]| (k.to_owned(), v.iter().map(|s| (*s).to_owned()).collect());
    assert_eq!(
        read(br#"{"a": ["x", 1, null, "y"], "b": "z", "c": []}"#),
        [want("a", &["x", "y"]), want("c", &[])]
    );
    assert_eq!(read(br#"{"a": ["x"], "a": ["y"]}"#), [want("a", &["y"])]);
    assert!(read(b"[]").is_empty());
    assert!(read(b"\xef\xbb\xbf{}").is_empty());
    assert!(read(b"{\"a\": [\"\xff\"]}").is_empty());
    assert!(read(b"{").is_empty());
    *fs.dir.borrow_mut() = Some(DirStat { mode: 0o777, ..OWN });
    assert!(read(br#"{"a": ["x"]}"#).is_empty());
}

#[test]
fn a_target_is_paused_until_every_rule_was_shown_for_it() {
    let fs = Fake::new(None);
    let rules = [
        rule("B", "Keep plans.", "local"),
        rule("A", "No notes.", "local"),
    ];
    let targets = [cps("/x.md")];
    let first = paused(&fs, &cps("/s"), &cps("s1"), &rules, &targets).unwrap();
    assert!(json_text(&first).contains("permissionDecision\\\": \\\"deny"));
    let written = to_string(&cps(&String::from_utf8(
        fs.files.borrow()[&file(&fs)].clone(),
    )
    .unwrap()))
    .unwrap();
    assert_eq!(written, r#"{"/x.md": ["Keep plans.", "No notes."]}"#);
    let again = paused(&fs, &cps("/s"), &cps("s1"), &rules, &targets).unwrap();
    assert_eq!(again, answer(None, &[], None));
    // One more rule: the target is paused again, with every rule.
    let more = [
        rules[0].clone(),
        rules[1].clone(),
        rule("C", "Docs in memory.", "local"),
    ];
    let third = paused(&fs, &cps("/s"), &cps("s1"), &more, &targets).unwrap();
    assert!(json_text(&third).contains("Docs in memory."));
    // A fewer rules' call is a subset: nothing to say.
    let fewer = paused(&fs, &cps("/s"), &cps("s1"), &rules[..1], &targets).unwrap();
    assert_eq!(fewer, answer(None, &[], None));
    // Another session keeps its own ledger.
    let other = paused(&fs, &cps("/s"), &cps("s2"), &rules, &targets).unwrap();
    assert_ne!(other, answer(None, &[], None));
}

#[test]
fn only_unseen_targets_are_named_and_ids_follow_the_lines_shown() {
    let fs = Fake::new(None);
    let rules: Vec<RuleLine> = (0..8)
        .map(|n| rule(&format!("M{}", n / 2), &format!("r{n}"), "local"))
        .collect();
    paused(&fs, &cps("/s"), &cps("s1"), &rules, &[cps("/a")]).unwrap();
    let got = paused(
        &fs,
        &cps("/s"),
        &cps("s1"),
        &rules,
        &[cps("/a"), cps("/b"), cps("/b")],
    )
    .unwrap();
    let text = json_text(&got);
    assert!(text.contains("Target: /b, /b"), "{text}");
    let ids = got.get("ids").unwrap();
    let want: Vec<PyValue> = ["M0", "M1", "M2"].iter().map(|s| PyValue::str(s)).collect();
    assert_eq!(*ids, PyValue::List(want));
}

#[test]
fn an_untrusted_folder_is_never_written() {
    let fs = Fake::new(Some(DirStat { mode: 0o777, ..OWN }));
    let rules = [rule("A", "No notes.", "local")];
    for _ in 0..2 {
        let got = paused(&fs, &cps("/s"), &cps("s1"), &rules, &[cps("/a")]).unwrap();
        assert_ne!(got, answer(None, &[], None));
    }
    assert!(fs.files.borrow().is_empty());
    let mut failing = Fake::new(None);
    failing.mkdir_ok = false;
    paused(&failing, &cps("/s"), &cps("s1"), &rules, &[cps("/a")]).unwrap();
    assert!(failing.files.borrow().is_empty());
}

#[test]
fn the_answer_keeps_the_reference_keys_in_order() {
    let ask = PyValue::Dict(vec![(PyValue::str("ask"), PyValue::Bool(true))]);
    let text = json_text(&answer(None, &[cps("x")], Some(ask)));
    assert_eq!(
        text,
        r#"{"stdout": "", "surface": "rule_check", "ids": ["x"], "hook_output": "", "membership": {"ask": true}}"#
    );
    let key = ledger_name(&cps("/s"), &cps("s\u{0}")).unwrap();
    assert_eq!(key.len(), 37);
    // A lone surrogate is not encodable.
    let mut bad: PyStr = cps("s");
    bad.push(0xD800);
    assert_eq!(
        ledger_name(&cps("/s"), &bad).unwrap_err().class,
        "UnicodeEncodeError"
    );
}
