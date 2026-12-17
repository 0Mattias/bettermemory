//! Cases a plausible wrong reading of a `commondir` (ENG-342) or of a pin
//! record (ENG-337) fails, over `MemFs` (POSIX flavour).
//!
//! - A file git dies on keeps the reference's answer: never None where the
//!   reference names a directory, and never the git directory as its own
//!   common directory where the reference trusts the one named.
//! - A file git reads as naming a directory answers it, the reference's
//!   spelling kept where both name one object (an ordinary worktree
//!   reached through a linked folder keeps its bytes).
//! - Every row of `gitfile_trust.jsonl` that states a difference is not
//!   answered as the reference answers it.
//! - A pin record that is a FIFO, a device or a folder is no record (on
//!   disk); a regular one reads as before.

#![cfg(unix)]

mod common;

use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::gitdir_pin::{body, name, pins_dir, Store};
use bettermemory_core::gitfile_rule::gitdir::{git_common, Ctx, Failure};
use bettermemory_core::gitfile_rule::trust::{
    common_of, commondir, foreign_commondir, is_git_directory,
};
use bettermemory_core::location::leaves::PinStore;
use common::jsonl;
use serde_json::{json, Value};

const R: &str = "/r";
const HEAD: &[u8] = b"ref: refs/heads/main\n";

fn at(rel: &str) -> Vec<u8> {
    format!("{R}/{rel}").into_bytes()
}

fn repo(fs: &mut MemFs, rel: &str) {
    fs.insert(&at(&format!("{rel}/objects")), Node::Dir);
    fs.insert(&at(&format!("{rel}/refs")), Node::Dir);
    fs.insert(&at(&format!("{rel}/HEAD")), Node::File(HEAD.to_vec()));
}

/// `main` with a worktree `main/worktrees/<name>` per text, `evil/main`
/// and `fold/main` repositories, `lnk -> evil/sub` and `lfold -> fold`.
fn world(texts: &[(&str, &[u8])]) -> MemFs {
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(R.as_bytes(), Node::Dir);
    for rel in ["main", "evil/main", "fold/main"] {
        repo(&mut fs, rel);
    }
    fs.insert(&at("evil/sub"), Node::Dir);
    fs.insert(&at("lnk"), Node::Link(b"evil/sub".to_vec()));
    fs.insert(&at("lfold"), Node::Link(b"fold".to_vec()));
    fs.insert(
        &at("fold/main/worktrees/wt/HEAD"),
        Node::File(HEAD.to_vec()),
    );
    fs.insert(
        &at("fold/main/worktrees/wt/commondir"),
        Node::File(b"../..\n".to_vec()),
    );
    for (name, text) in texts {
        fs.insert(
            &at(&format!("main/worktrees/{name}/HEAD")),
            Node::File(HEAD.to_vec()),
        );
        fs.insert(
            &at(&format!("main/worktrees/{name}/commondir")),
            Node::File(text.to_vec()),
        );
    }
    fs
}

fn ctx(fs: &MemFs) -> Ctx<'_, MemFs> {
    Ctx {
        fs,
        flavour: Flavour::Posix,
        cwd: R.as_bytes(),
    }
}

/// Texts git dies on (by this build's reading of git) whose reference
/// answer names `main`, which the worktree is registered under.
fn dying() -> Vec<(&'static str, Vec<u8>)> {
    let mut over = b"../..".to_vec();
    over.resize((1 << 16) + 1, b'/');
    let mut past = b"../..".to_vec();
    past.resize((1 << 20) + 1, b'/');
    vec![
        ("lead", b" ../..".to_vec()),
        ("ws", b"  ../..  \t\n\n".to_vec()),
        ("midmiss", b"../nothing/../..".to_vec()),
        ("over", over),
        ("past", past),
    ]
}

#[test]
fn where_git_dies_the_reference_answer_stands() {
    let texts = dying();
    let borrowed: Vec<(&str, &[u8])> = texts.iter().map(|(n, t)| (*n, t.as_slice())).collect();
    let fs = world(&borrowed);
    let ctx = ctx(&fs);
    for (name, _) in &texts {
        let git_dir = at(&format!("main/worktrees/{name}"));
        assert_eq!(
            git_common(&ctx, &git_dir),
            Err(Failure::Unsettled),
            "{name}"
        );
        // Never None where the reference names a directory.
        assert_eq!(commondir(&ctx, &git_dir), Ok(Some(at("main"))), "{name}");
        // Never the git directory as its own common directory where the
        // reference trusts the one named.
        assert_eq!(
            common_of(&ctx, &git_dir, None),
            Ok((at("main"), true)),
            "{name}"
        );
        assert_eq!(is_git_directory(&ctx, &git_dir, None), Ok(true), "{name}");
        assert_eq!(foreign_commondir(&ctx, &git_dir), Ok(None), "{name}");
    }
}

#[test]
fn where_git_dies_on_an_empty_or_unreadable_file_the_answer_is_none() {
    let mut fs = world(&[("zero", b""), ("lock", b"../..")]);
    fs.set_mode(&at("main/worktrees/lock/commondir"), 0o000);
    fs.insert(&at("main/worktrees/dir/HEAD"), Node::File(HEAD.to_vec()));
    fs.insert(&at("main/worktrees/dir/commondir"), Node::Dir);
    fs.insert(&at("main/worktrees/fifo/HEAD"), Node::File(HEAD.to_vec()));
    fs.insert(&at("main/worktrees/fifo/commondir"), Node::Fifo);
    let ctx = ctx(&fs);
    for name in ["zero", "lock", "dir", "fifo"] {
        let git_dir = at(&format!("main/worktrees/{name}"));
        assert_eq!(
            git_common(&ctx, &git_dir),
            Err(Failure::Unsettled),
            "{name}"
        );
        assert_eq!(commondir(&ctx, &git_dir), Ok(None), "{name}");
        assert_eq!(
            common_of(&ctx, &git_dir, None),
            Ok((git_dir.clone(), false)),
            "{name}"
        );
    }
}

#[test]
fn no_file_is_none() {
    let mut fs = world(&[]);
    fs.insert(&at("main/worktrees/none/HEAD"), Node::File(HEAD.to_vec()));
    let ctx = ctx(&fs);
    let git_dir = at("main/worktrees/none");
    assert_eq!(git_common(&ctx, &git_dir), Ok((git_dir.clone(), false)));
    assert_eq!(commondir(&ctx, &git_dir), Ok(None));
}

#[test]
fn an_ordinary_worktree_keeps_the_reference_bytes() {
    let fs = world(&[
        ("wt", b"../..\n"),
        ("crlf", b"../..\r\n"),
        ("dots", b"../../../main/./"),
    ]);
    let ctx = ctx(&fs);
    // git resolves through the link; the reference's spelling names the
    // same object and stands.
    let linked = at("lfold/main/worktrees/wt");
    assert_eq!(git_common(&ctx, &linked), Ok((at("fold/main"), true)));
    assert_eq!(commondir(&ctx, &linked), Ok(Some(at("lfold/main"))));
    assert_eq!(common_of(&ctx, &linked, None), Ok((at("lfold/main"), true)));
    // A relative git directory keeps its relative spelling.
    assert_eq!(
        commondir(&ctx, b"lfold/main/worktrees/wt"),
        Ok(Some(b"lfold/main".to_vec()))
    );
    for name in ["wt", "crlf", "dots"] {
        let git_dir = at(&format!("main/worktrees/{name}"));
        assert_eq!(commondir(&ctx, &git_dir), Ok(Some(at("main"))), "{name}");
        assert_eq!(
            common_of(&ctx, &git_dir, None),
            Ok((at("main"), true)),
            "{name}"
        );
    }
}

#[test]
fn a_link_before_dotdot_names_the_directory_git_uses() {
    let fs = world(&[
        ("lk", b"../../../lnk/../main"),
        ("lkabs", b"/r/lnk/../main"),
    ]);
    let ctx = ctx(&fs);
    for name in ["lk", "lkabs"] {
        let git_dir = at(&format!("main/worktrees/{name}"));
        // The reference trusts `main` (`<lnk>/..` read lexically); git
        // uses `evil/main`, under which this worktree is not registered.
        assert_eq!(
            commondir(&ctx, &git_dir),
            Ok(Some(at("evil/main"))),
            "{name}"
        );
        assert_eq!(
            common_of(&ctx, &git_dir, None),
            Ok((git_dir.clone(), false)),
            "{name}"
        );
        assert_eq!(
            foreign_commondir(&ctx, &git_dir),
            Ok(Some(at("evil/main"))),
            "{name}"
        );
        assert_eq!(is_git_directory(&ctx, &git_dir, None), Ok(false), "{name}");
    }
}

#[test]
fn bytes_git_keeps_are_kept() {
    let fs = world(&[
        ("tab", b"../..\t"),
        ("nbsp", b"../..\xc2\xa0"),
        ("leadx", b" x"),
        ("ff", b"../..\xff"),
        ("space", b" \n"),
        ("nl", b"\n"),
    ]);
    let ctx = ctx(&fs);
    let want: [(&str, &[u8]); 6] = [
        ("tab", b"/r/main/worktrees/..\t"),
        ("nbsp", b"/r/main/worktrees/..\xc2\xa0"),
        ("leadx", b"/r/main/worktrees/leadx/ x"),
        ("ff", b"/r/main/worktrees/..\xff"),
        ("space", b"/r/main/worktrees/space/ "),
        ("nl", b"/r/main/worktrees/nl"),
    ];
    for (name, dir) in want {
        let git_dir = at(&format!("main/worktrees/{name}"));
        assert_eq!(commondir(&ctx, &git_dir), Ok(Some(dir.to_vec())), "{name}");
        // Not registered under what git names: the git directory is its own.
        assert_eq!(
            common_of(&ctx, &git_dir, None),
            Ok((git_dir.clone(), false)),
            "{name}"
        );
    }
}

/// The `n`, `c`, `F` and `i` answers of one query of the trust fixture,
/// in its spelling, over the case's tree at `/<scratch>`.
fn fixture_answer(fs: &MemFs, op: &str, args: &[Vec<u8>]) -> Value {
    let root = "/<scratch>";
    let ctx = Ctx {
        fs,
        flavour: Flavour::Posix,
        cwd: root.as_bytes(),
    };
    let spell = |p: &[u8]| {
        let text = p.to_vec();
        let mut out = Vec::new();
        let mut rest = &text[..];
        while !rest.is_empty() {
            if rest.starts_with(root.as_bytes()) {
                out.extend_from_slice(b"<scratch>");
                rest = &rest[root.len()..];
            } else {
                out.push(rest[0]);
                rest = &rest[1..];
            }
        }
        if out.iter().all(|&c| (0x20..0x7f).contains(&c) && c != b'\\') {
            json!(format!("={}", String::from_utf8(out).unwrap()))
        } else {
            json!(common::hex(&out))
        }
    };
    let env = args.get(1).map(Vec::as_slice);
    let p = &args[0];
    match op {
        "n" => json!(commondir(&ctx, p).unwrap().map(|d| spell(&d))),
        "F" => json!(foreign_commondir(&ctx, p).unwrap().map(|d| spell(&d))),
        "c" => {
            let (c, n) = common_of(&ctx, p, env).unwrap();
            json!([spell(&c), n])
        }
        "i" => json!(is_git_directory(&ctx, p, env).unwrap()),
        other => panic!("op {other}"),
    }
}

fn fixture_world(case: &Value) -> MemFs {
    let root = "/<scratch>";
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(root.as_bytes(), Node::Dir);
    let path = |rel: &str| format!("{root}/{rel}").into_bytes();
    for (rel, value) in case["f"].as_object().unwrap() {
        let data = match value {
            Value::Object(map) if map.contains_key("hex") => {
                common::unhex(map["hex"].as_str().unwrap())
            }
            Value::Object(map) => {
                let mut out = map
                    .get("p")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .as_bytes()
                    .to_vec();
                out.extend(
                    map["x"]
                        .as_str()
                        .unwrap()
                        .repeat(usize::try_from(map["n"].as_u64().unwrap()).unwrap())
                        .into_bytes(),
                );
                out
            }
            other => other.as_str().unwrap().replace("<root>", root).into_bytes(),
        };
        fs.insert(&path(rel), Node::File(data));
    }
    if let Some(Value::Array(dirs)) = case.get("d") {
        for d in dirs {
            fs.insert(&path(d.as_str().unwrap()), Node::Dir);
        }
    }
    if let Some(Value::Object(links)) = case.get("l") {
        for (rel, to) in links {
            let target = to.as_str().unwrap().replace("<root>", root);
            fs.insert(&path(rel), Node::Link(target.into_bytes()));
        }
    }
    if let Some(Value::Object(modes)) = case.get("m") {
        for (rel, m) in modes {
            fs.set_mode(
                &path(rel),
                u32::from_str_radix(m.as_str().unwrap(), 8).unwrap(),
            );
        }
    }
    fs
}

#[test]
fn no_stated_row_answers_as_the_reference() {
    let lines = jsonl("gitfile_trust.jsonl");
    let mut seen = 0;
    for case in &lines[1..] {
        let stated: Vec<&Value> = case["q"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|q| q.get("reference").is_some())
            .collect();
        if stated.is_empty() {
            continue;
        }
        let fs = fixture_world(case);
        for q in stated {
            let raw = q["p"].as_str().unwrap();
            let query = match raw.strip_prefix('=') {
                Some(text) => text.as_bytes().to_vec(),
                None => common::unhex(raw),
            };
            let colon = query.iter().position(|&c| c == b':').unwrap();
            let op = std::str::from_utf8(&query[..colon]).unwrap();
            let args: Vec<Vec<u8>> = query[colon + 1..]
                .split(|&c| c == b'|')
                .map(|a| {
                    String::from_utf8_lossy(a)
                        .replace("<root>", "/<scratch>")
                        .into_bytes()
                })
                .collect();
            let got = fixture_answer(&fs, op, &args);
            assert_ne!(got, q["reference"], "{q}");
            assert_eq!(got, q["v"], "{q}");
            seen += 1;
        }
    }
    assert!(seen > 0, "no row states a difference");
}

/// A scratch folder holding a git directory `g` and its pin record under
/// `state` made by `make` (on disk: `MemFs` has no pin store).
fn pin_world(make: impl FnOnce(&std::path::Path)) -> (std::path::PathBuf, Vec<u8>, Vec<u8>) {
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("bm-pin-kills-{}-{n}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let dir = std::fs::canonicalize(&dir).unwrap();
    let g = dir.join("g");
    std::fs::create_dir_all(g.join("objects")).unwrap();
    std::fs::create_dir_all(g.join("refs")).unwrap();
    std::fs::write(g.join("HEAD"), HEAD).unwrap();
    let state = dir.join("state");
    let pins = std::path::PathBuf::from(
        String::from_utf8(pins_dir(state.to_str().unwrap().as_bytes())).unwrap(),
    );
    std::fs::create_dir_all(&pins).unwrap();
    let st = std::fs::metadata(&g).unwrap();
    make(&pins.join(name(st.dev(), st.ino())));
    let (g, state) = (
        g.to_str().unwrap().as_bytes().to_vec(),
        state.to_str().unwrap().as_bytes().to_vec(),
    );
    (dir, g, state)
}

fn disk_ctx() -> Ctx<'static, bettermemory_core::fsdata::StdFs> {
    Ctx {
        fs: &bettermemory_core::fsdata::StdFs,
        flavour: Flavour::Posix,
        cwd: b"/",
    }
}

/// The record's read on its own thread: one that waits fails the test
/// after 20 seconds (and is released by a writer).
fn recorded_soon(record: &std::path::Path, g: Vec<u8>, state: Vec<u8>) -> Option<Vec<u32>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let store = Store::new(disk_ctx(), Some(state), || [0u8; 6]);
        let _ = tx.send(store.recorded(&g).expect("an answer").map(|p| p.tree));
    });
    match rx.recv_timeout(std::time::Duration::from_secs(20)) {
        Ok(found) => found,
        Err(_) => {
            let _ = std::fs::OpenOptions::new().write(true).open(record);
            panic!("the pin record's read waited");
        }
    }
}

/// What makes a pin record's file.
type Maker = dyn Fn(&std::path::Path);

#[test]
fn a_pin_record_that_is_not_a_regular_file_is_no_record() {
    let fifo = |p: &std::path::Path| {
        assert!(std::process::Command::new("mkfifo")
            .arg(p)
            .status()
            .unwrap()
            .success());
    };
    let null = |p: &std::path::Path| std::os::unix::fs::symlink("/dev/null", p).unwrap();
    let folder = |p: &std::path::Path| std::fs::create_dir(p).unwrap();
    let makers: [(&str, &Maker); 3] =
        [("fifo", &fifo), ("null device", &null), ("folder", &folder)];
    for (label, make) in makers {
        let mut record = std::path::PathBuf::new();
        let (dir, g, state) = pin_world(|p| {
            record = p.to_path_buf();
            make(p);
        });
        assert_eq!(recorded_soon(&record, g, state), None, "{label}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_regular_pin_record_reads_as_before() {
    let mut record = std::path::PathBuf::new();
    let (dir, g, state) = pin_world(|p| {
        record = p.to_path_buf();
        let g = p.ancestors().nth(3).unwrap().join("g");
        let tree = p.ancestors().nth(3).unwrap().join("tree");
        std::fs::write(
            p,
            body(
                g.to_str().unwrap().as_bytes(),
                tree.to_str().unwrap().as_bytes(),
            ),
        )
        .unwrap();
    });
    let tree: Vec<u8> = recorded_soon(&record, g, state)
        .expect("the record")
        .iter()
        .map(|&c| u8::try_from(c).unwrap())
        .collect();
    assert_eq!(tree, [dir.to_str().unwrap().as_bytes(), b"/tree"].concat());
    std::fs::remove_dir_all(dir).unwrap();
}
