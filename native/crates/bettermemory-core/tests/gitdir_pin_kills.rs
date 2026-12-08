//! Cases a plausible wrong `gitdir_pin` write side fails: the temporary
//! file's cleanup, the link's three outcomes, one write and a swallowed
//! fsync, the previous record's own file, the file kept per git
//! directory, a stat without device or inode, the Windows flavour, the
//! state directory unknown, `pathlib`'s spelling of the folder and its
//! parents, the store under `record_working_tree`, the read bound at
//! `_MAX_BYTES + 1`, and `writable` where a stat fails for a reason that
//! is not absence (D1, on disk) and where it is (a loop, a file), and
//! the store's `put_text` writing the texts it is given.

#![cfg(unix)]

mod gitdir_pin_support;

use std::path::Path;

use bettermemory_core::fsdata::{Flavour, PyErr, StdFs};
use bettermemory_core::gitdir_pin::{
    body, body_text, create, name, pins_dir, put, writable, Store,
};
use bettermemory_core::gitfile_rule::follow::{PinPaths, Records};
use bettermemory_core::gitfile_rule::gitdir::{Ctx, Failure};
use bettermemory_core::location::leaves::{record_working_tree, PinStore, Recorded};
use gitdir_pin_support::{bytes, err, open_up, scratch, Rigged};

fn ctx<'a>(fs: &'a Rigged, cwd: &'a [u8]) -> Ctx<'a, Rigged> {
    Ctx {
        fs,
        flavour: Flavour::Posix,
        cwd,
    }
}

fn token() -> [u8; 6] {
    [0xab, 0xcd, 0xef, 0x01, 0x23, 0x45]
}

/// A scratch root with a git directory `g` and the state folder's path.
fn setup(tag: &str) -> (std::path::PathBuf, Vec<u8>, Vec<u8>) {
    let root = scratch(tag);
    std::fs::create_dir(root.join("g")).expect("git dir");
    let state = bytes(&root.join("state"));
    let git = bytes(&root.join("g"));
    (root, state, git)
}

fn target(root: &Path) -> std::path::PathBuf {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(root.join("g")).expect("git dir");
    root.join("state/gitdir-pins")
        .join(name(meta.dev(), meta.ino()))
}

fn done(root: &Path) {
    open_up(root);
    let _ = std::fs::remove_dir_all(root);
}

fn put_with(fs: &Rigged, root: &Path, state: &[u8], git: &[u8], previous: Option<&[u8]>) -> bool {
    let cwd = bytes(root);
    put(
        &ctx(fs, &cwd),
        Some(state),
        git,
        b"/t",
        previous,
        &mut token,
    )
    .expect("an answer")
}

#[test]
fn a_temporary_name_taken_is_left_alone() {
    let (root, state, git) = setup("temp-taken");
    let fs = Rigged::failing(vec![("create_temp", err(PyErr::FileExists, "EEXIST"))]);
    assert!(!put_with(&fs, &root, &state, &git, None));
    assert!(
        !fs.calls().iter().any(|c| c.starts_with("unlink")),
        "{:?}",
        fs.calls()
    );
    assert!(!target(&root).exists());
    done(&root);
}

#[test]
fn a_name_taken_at_the_link_is_no_exclusive_create() {
    let (root, state, git) = setup("link-taken");
    let fs = Rigged::failing(vec![("link", err(PyErr::FileExists, "EEXIST"))]);
    // No record there: the read finds none and the name is overwritten.
    assert!(put_with(&fs, &root, &state, &git, None));
    let calls = fs.calls();
    assert!(
        !calls.iter().any(|c| c == "create_target TARGET"),
        "{calls:?}"
    );
    assert!(calls.iter().any(|c| c == "atomic TARGET"), "{calls:?}");
    assert!(calls.iter().any(|c| c == "unlink TEMP"), "{calls:?}");
    done(&root);
}

#[test]
fn a_refused_link_creates_the_name_itself() {
    let (root, state, git) = setup("link-refused");
    let fs = Rigged::failing(vec![("link", err(PyErr::Os, "EXDEV"))]);
    assert!(put_with(&fs, &root, &state, &git, None));
    let calls = fs.calls();
    assert!(
        calls.iter().any(|c| c == "create_target TARGET"),
        "{calls:?}"
    );
    assert_eq!(
        std::fs::read(target(&root)).expect("record"),
        body(&git, b"/t")
    );
    let left: Vec<_> = std::fs::read_dir(root.join("state/gitdir-pins"))
        .expect("dir")
        .collect();
    assert_eq!(left.len(), 1, "the temporary file is removed");
    done(&root);
}

#[test]
fn a_value_error_at_the_link_is_no_fallback() {
    let (root, state, git) = setup("link-value");
    let fs = Rigged::failing(vec![("link", bettermemory_core::fsdata::OsError::value())]);
    assert!(!put_with(&fs, &root, &state, &git, None));
    assert!(!fs.calls().iter().any(|c| c == "create_target TARGET"));
    done(&root);
}

#[test]
fn one_write_however_short() {
    let (root, state, git) = setup("short");
    let fs = Rigged {
        short: Some(5),
        ..Rigged::default()
    };
    assert!(put_with(&fs, &root, &state, &git, None));
    assert_eq!(std::fs::read(target(&root)).expect("record"), b"{\"for");
    assert_eq!(fs.calls().iter().filter(|c| *c == "write ").count(), 1);
    done(&root);
}

#[test]
fn a_failed_fsync_still_writes_and_a_failed_close_does_not() {
    let (root, state, git) = setup("fsync");
    let fs = Rigged::failing(vec![("fsync", err(PyErr::Os, "EIO"))]);
    assert!(put_with(&fs, &root, &state, &git, None));
    done(&root);
    let (root, state, git) = setup("close");
    let fs = Rigged::failing(vec![("close", err(PyErr::Os, "EIO"))]);
    assert!(!put_with(&fs, &root, &state, &git, None));
    assert!(!target(&root).exists());
    assert!(fs.calls().iter().any(|c| c == "unlink TEMP"));
    done(&root);
}

#[test]
fn a_previous_record_is_written_at_its_own_file() {
    let (root, state, _) = setup("previous");
    let fs = Rigged::default();
    let other = bytes(&root.join("state/gitdir-pins/other.json"));
    // The git directory is gone: no stat is made where a previous record
    // names the file.
    let missing = bytes(&root.join("missing"));
    assert!(put_with(&fs, &root, &state, &missing, Some(&other)));
    assert_eq!(
        std::fs::read(root.join("state/gitdir-pins/other.json")).expect("record"),
        body(&missing, b"/t")
    );
    assert_eq!(
        std::fs::read_dir(root.join("state/gitdir-pins"))
            .expect("dir")
            .count(),
        1
    );
    done(&root);
}

#[test]
fn the_folder_is_made_before_a_previous_record_is_written() {
    let (root, state, git) = setup("ensure-first");
    let fs = Rigged::failing(vec![("ensure", err(PyErr::Permission, "EACCES"))]);
    let file = bytes(&target(&root));
    assert!(!put_with(&fs, &root, &state, &git, Some(&file)));
    assert!(!fs.calls().iter().any(|c| c.starts_with("atomic")));
    done(&root);
}

fn record_text(git: &[u8], tree: &[u8]) -> Vec<u8> {
    body(git, tree)
}

#[test]
fn the_file_read_is_kept_per_git_directory() {
    let root = scratch("per-git");
    for g in ["g1", "g2"] {
        std::fs::create_dir(root.join(g)).expect("git dir");
    }
    let state = bytes(&root.join("state"));
    let (g1, g2) = (bytes(&root.join("g1")), bytes(&root.join("g2")));
    let fs = Rigged::default();
    let cwd = bytes(&root);
    let store = Store::new(ctx(&fs, &cwd), Some(state.clone()), token);
    assert!(store.put(&g1, b"/t1", None));
    let pin = store.recorded(&g1).expect("a reading").expect("a record");
    let file1 = store.file_of(&g1).expect("kept");
    // A put for another git directory, with g1's record as previous, names
    // its own file and leaves g1's alone.
    assert!(store.put(&g2, b"/t2", Some(&pin)));
    assert_eq!(
        std::fs::read(Path::new(std::str::from_utf8(&file1).unwrap())).unwrap(),
        record_text(&g1, b"/t1")
    );
    let pin2 = store.recorded(&g2).expect("a reading").expect("a record");
    assert_eq!(
        pin2.tree,
        b"/t2".iter().map(|&b| u32::from(b)).collect::<Vec<_>>()
    );
    assert_ne!(store.file_of(&g2), Some(file1));
    done(&root);
}

#[test]
fn a_record_whose_git_directory_is_another_object_is_none_and_not_kept() {
    let (root, state, git) = setup("not-same");
    std::fs::create_dir(root.join("h")).expect("other");
    std::fs::create_dir_all(root.join("state/gitdir-pins")).expect("dir");
    std::fs::write(target(&root), record_text(&bytes(&root.join("h")), b"/t")).expect("record");
    let fs = Rigged::default();
    let cwd = bytes(&root);
    let store = Store::new(ctx(&fs, &cwd), Some(state), token);
    assert_eq!(store.recorded(&git).expect("a reading"), None);
    assert_eq!(store.file_of(&git), None);
    done(&root);
}

#[test]
fn a_stat_without_device_or_inode_declines() {
    let (root, state, git) = setup("no-identity");
    let fs = Rigged {
        no_identity: true,
        ..Rigged::default()
    };
    let cwd = bytes(&root);
    let store = Store::new(ctx(&fs, &cwd), Some(state.clone()), token);
    assert_eq!(store.recorded(&git), Err(Failure::NotPorted));
    let st = bettermemory_core::fsdata::Fs::stat(&fs, &git).expect("stat");
    assert_eq!(store.record(&st), None);
    assert!(!store.put(&git, b"/t", None));
    assert!(!put_with(&fs, &root, &state, &git, None));
    assert!(!fs.calls().iter().any(|c| c.starts_with("create")));
    done(&root);
}

#[test]
fn the_windows_flavour_declines() {
    let (root, state, git) = setup("windows");
    let fs = Rigged::default();
    let cwd = bytes(&root);
    let windows = Ctx {
        fs: &fs,
        flavour: Flavour::Windows,
        cwd: &cwd,
    };
    let answer = put(&windows, Some(&state), &git, b"/t", None, &mut token);
    assert_eq!(answer, Err(Failure::NotPorted));
    assert_eq!(writable(&windows, Some(&state)), Err(Failure::NotPorted));
    let store = Store::new(
        Ctx {
            fs: &fs,
            flavour: Flavour::Windows,
            cwd: &cwd,
        },
        Some(state),
        token,
    );
    assert_eq!(store.recorded(&git), Err(Failure::NotPorted));
    assert!(!store.put(&git, b"/t", None));
    assert!(fs.calls().is_empty(), "{:?}", fs.calls());
    done(&root);
}

#[test]
fn an_unknown_state_directory_is_nothing_written() {
    let (root, _, git) = setup("no-state");
    let fs = Rigged::default();
    let cwd = bytes(&root);
    let c = ctx(&fs, &cwd);
    assert_eq!(put(&c, None, &git, b"/t", None, &mut token), Ok(false));
    assert_eq!(writable(&c, None), Ok(false));
    let store = Store::new(ctx(&fs, &cwd), None, token);
    assert_eq!(store.recorded(&git), Ok(None));
    assert!(fs.calls().is_empty());
    done(&root);
}

#[test]
fn the_folder_is_spelled_as_pathlib_spells_it() {
    assert_eq!(pins_dir(b"/a//b/./"), b"/a/b/gitdir-pins");
    assert_eq!(pins_dir(b"//a"), b"//a/gitdir-pins");
    assert_eq!(pins_dir(b"///a"), b"/a/gitdir-pins");
    assert_eq!(pins_dir(b""), b"gitdir-pins");
    assert_eq!(pins_dir(b"./x/"), b"x/gitdir-pins");
    assert_eq!(pins_dir(b"a/../b"), b"a/../b/gitdir-pins");
}

#[test]
fn a_relative_state_directory_walks_up_to_the_working_directory() {
    let root = scratch("relative");
    let fs = Rigged::default();
    let cwd = bytes(&root);
    // `rel/state/gitdir-pins`, `rel/state`, `rel` are absent; `.` is the
    // working directory, which takes writes.
    assert_eq!(writable(&ctx(&fs, &cwd), Some(b"rel/state")), Ok(true));
    done(&root);
}

#[test]
fn a_file_two_captures_race_for_is_the_first_one_s() {
    let (root, state, git) = setup("race");
    let fs = Rigged::default();
    assert!(put_with(&fs, &root, &state, &git, None));
    let cwd = bytes(&root);
    let second = put(
        &ctx(&fs, &cwd),
        Some(&state),
        &git,
        b"/other",
        None,
        &mut token,
    );
    assert_eq!(second, Ok(false));
    assert_eq!(std::fs::read(target(&root)).unwrap(), body(&git, b"/t"));
    done(&root);
}

#[test]
fn create_answers_false_where_the_name_is_taken() {
    let root = scratch("create");
    std::fs::write(root.join("n.json"), b"x").expect("taken");
    let dir = bytes(&root);
    assert_eq!(create(&StdFs, &dir, "n.json", b"data", token()), Ok(false));
    assert_eq!(std::fs::read(root.join("n.json")).unwrap(), b"x");
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    assert_eq!(create(&StdFs, &dir, "m.json", b"data", token()), Ok(true));
    assert_eq!(std::fs::read(root.join("m.json")).unwrap(), b"data");
    done(&root);
}

fn git_dir(path: &Path) {
    for d in ["objects", "refs"] {
        std::fs::create_dir_all(path.join(d)).expect("git dir");
    }
    std::fs::write(path.join("HEAD"), b"ref: refs/heads/main\n").expect("HEAD");
    std::fs::write(
        path.join("config"),
        b"[core]\n\trepositoryformatversion = 0\n",
    )
    .expect("config");
}

#[test]
fn record_working_tree_over_the_live_store() {
    let root = scratch("capture");
    let sep = root.join("sep.git");
    git_dir(&sep);
    for tree in ["a", "b"] {
        std::fs::create_dir(root.join(tree)).expect("tree");
        let text = format!("gitdir: {}\n", sep.display());
        std::fs::write(root.join(tree).join(".git"), text).expect(".git");
    }
    let (sep_b, a, b) = (bytes(&sep), bytes(&root.join("a")), bytes(&root.join("b")));
    let fs = Rigged::default();
    let cwd = bytes(&root);
    let capture = |tree: &[u8]| {
        let store = Store::new(ctx(&fs, &cwd), Some(bytes(&root.join("state"))), token);
        let c = ctx(&fs, &cwd);
        let r = record_working_tree(&c, &StdFs, &store, &sep_b, tree).expect("an answer");
        let pin: Option<PinPaths> = store.recorded(&sep_b).expect("a reading");
        (r, pin.map(|p| p.tree))
    };
    let cps = |b: &[u8]| b.iter().map(|&c| u32::from(c)).collect::<Vec<u32>>();
    assert_eq!(capture(&a), (Recorded::First, Some(cps(&a))));
    assert_eq!(capture(&a), (Recorded::Kept, Some(cps(&a))));
    assert_eq!(capture(&b), (Recorded::Elsewhere, Some(cps(&a))));
    // The recorded tree's `.git` gone: the next folder followed is recorded
    // over the previous record, in its own file.
    std::fs::remove_file(root.join("a/.git")).expect("gone");
    assert_eq!(capture(&b), (Recorded::Kept, Some(cps(&b))));
    assert_eq!(
        std::fs::read_dir(root.join("state/gitdir-pins"))
            .unwrap()
            .count(),
        1
    );
    done(&root);
}

/// A record padded with spaces to `_MAX_BYTES + 1` bytes: read whole it is
/// past the bound and no record, so `recorded` finds none and `put`
/// replaces it (a read of `_MAX_BYTES` would find a record standing).
#[test]
fn a_record_one_byte_past_the_read_bound_is_no_record() {
    let (root, state, git) = setup("bound");
    std::fs::create_dir_all(root.join("state/gitdir-pins")).expect("dir");
    let mut padded = record_text(&git, b"/other");
    padded.resize((1 << 16) + 1, b' ');
    std::fs::write(target(&root), &padded).expect("padded");
    let fs = Rigged::default();
    let cwd = bytes(&root);
    let store = Store::new(ctx(&fs, &cwd), Some(state), token);
    assert_eq!(store.recorded(&git).expect("a reading"), None);
    assert_eq!(store.file_of(&git), None);
    assert!(store.put(&git, b"/t", None));
    assert_eq!(
        std::fs::read(target(&root)).unwrap(),
        record_text(&git, b"/t")
    );
    done(&root);
}

/// D1: the state directory reached through a link into a folder without
/// search permission. Every stat below the link fails EACCES, so no
/// record can be written there: False, where 3.14 walks up to the
/// folder holding the link and answers True, and 3.11 to 3.13 raise
/// PermissionError. The same on macOS and Linux (`stat` asks search
/// permission of every folder on the way, links followed).
#[test]
fn a_state_directory_behind_an_unsearchable_link_is_not_writable() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("unsearchable");
    std::fs::create_dir_all(root.join("s")).expect("s");
    std::fs::create_dir_all(root.join("r/x/state")).expect("r");
    std::os::unix::fs::symlink(root.join("r/x"), root.join("s/link")).expect("link");
    std::fs::set_permissions(root.join("r"), std::fs::Permissions::from_mode(0o600)).expect("mode");
    // The superuser searches any folder: nothing to show there.
    if std::fs::metadata(root.join("r/x")).is_err() {
        let fs = Rigged::default();
        let cwd = bytes(&root);
        let state = bytes(&root.join("s/link/state"));
        assert_eq!(writable(&ctx(&fs, &cwd), Some(&state)), Ok(false));
        assert!(!put_with(&fs, &root, &state, &bytes(&root.join("s")), None));
        // The folder holding the link answers for itself.
        let above = bytes(&root.join("s/state"));
        assert_eq!(writable(&ctx(&fs, &cwd), Some(&above)), Ok(true));
    }
    done(&root);
}

/// D1: the records' folder's path reaches the system's path limit and
/// its state directory's does not. The stat fails ENAMETOOLONG and every
/// put fails at the folder, so False, where 3.14 answers True from the
/// state directory and 3.11 to 3.13 raise OSError. The limit is the
/// host's (PATH_MAX: 1,024 bytes on macOS, 4,096 on Linux, the length
/// with its NUL).
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn a_records_folder_past_the_path_limit_is_not_writable() {
    let path_max: usize = if cfg!(target_os = "macos") {
        1024
    } else {
        4096
    };
    let root = scratch("toolong");
    let mut state = root.clone();
    // The state directory's path is 6 bytes short of the limit; the
    // records' folder's (12 bytes more) is past it.
    let mut remaining = path_max - 6 - state.as_os_str().len();
    while remaining > 202 {
        state.push("d".repeat(200));
        remaining -= 201;
    }
    state.push("e".repeat(remaining - 1));
    assert_eq!(state.as_os_str().len(), path_max - 6);
    std::fs::create_dir_all(&state).expect("a long state directory");
    let fs = Rigged::default();
    let cwd = bytes(&root);
    let state = bytes(&state);
    assert_eq!(writable(&ctx(&fs, &cwd), Some(&state)), Ok(false));
    std::fs::create_dir(root.join("g")).expect("git dir");
    assert!(!put_with(&fs, &root, &state, &bytes(&root.join("g")), None));
    done(&root);
}

/// The errors every release reads as nothing there walk on: a state
/// directory behind a link that loops (ELOOP) is answered from the folder
/// holding the link, and one under a regular file (ENOTDIR) from that
/// file, which `os.access` asks for write and search like a folder (True
/// for mode 0755, False for 0644). The reference answers so under 3.11,
/// 3.13 and 3.14 (read on macOS; `stat` gives ELOOP and ENOTDIR there and
/// on Linux alike), though `put` writes no record under any of them.
#[test]
fn a_loop_or_a_file_on_the_way_reads_as_absent() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("absent");
    std::os::unix::fs::symlink(root.join("loop"), root.join("loop")).expect("loop");
    for (name, mode) in [("x", 0o755), ("r", 0o644)] {
        std::fs::write(root.join(name), b"x").expect("file");
        std::fs::set_permissions(root.join(name), std::fs::Permissions::from_mode(mode))
            .expect("mode");
    }
    let fs = Rigged::default();
    let cwd = bytes(&root);
    for (state, answer) in [("loop/state", true), ("x/state", true), ("r/state", false)] {
        let state = bytes(&root.join(state));
        assert_eq!(writable(&ctx(&fs, &cwd), Some(&state)), Ok(answer));
    }
    done(&root);
}

/// `R/<rel>` as the reference's `str`, `rel` given as code points.
fn text_under(root: &Path, rel: &[u32]) -> Vec<u32> {
    let mut text: Vec<u32> = root
        .to_str()
        .expect("UTF-8 scratch")
        .chars()
        .map(u32::from)
        .collect();
    text.push(u32::from('/'));
    text.extend_from_slice(rel);
    text
}

/// The store's `put_text` writes the texts as given: `\udcc3\udca9` (the
/// bytes of `é` by their escapes) stays so in the record, where a store
/// writing from the bytes spells it `é`; a tree that does not encode
/// is written; a git directory that does not encode makes the records'
/// folder and writes nothing, and over a previous record writes nothing.
#[test]
fn the_store_writes_the_texts_it_is_given() {
    let (root, state, _) = setup("put-text");
    let fs = Rigged::default();
    let cwd = bytes(&root);
    let store = Store::new(ctx(&fs, &cwd), Some(state.clone()), token);
    let git = text_under(&root, &[u32::from('g')]);
    let escaped = text_under(&root, &[0xdcc3, 0xdca9]);
    assert!(store.put_text(&git, &escaped, None));
    let written = std::fs::read(target(&root)).expect("record");
    assert_eq!(written, body_text(&git, &escaped));
    let text = String::from_utf8(written).expect("ASCII");
    assert!(text.contains("\\udcc3\\udca9\"}"), "{text}");
    assert!(!text.contains("\\u00e9"), "{text}");
    // Over the record read back: its own file, the spelling kept.
    let pin = store
        .recorded(&bytes(&root.join("g")))
        .expect("a reading")
        .expect("a record");
    assert_eq!(pin.tree, escaped);
    let lone = text_under(&root, &[u32::from('t'), 0xd800]);
    assert!(store.put_text(&git, &lone, Some(&pin)));
    assert_eq!(
        std::fs::read(target(&root)).expect("record"),
        body_text(&git, &lone)
    );
    done(&root);

    let (root, state, _) = setup("put-text-git");
    let cwd = bytes(&root);
    let store = Store::new(ctx(&fs, &cwd), Some(state), token);
    let unencodable = text_under(&root, &[u32::from('g'), 0xd800]);
    let tree = text_under(&root, &[u32::from('t')]);
    assert!(!store.put_text(&unencodable, &tree, None));
    assert!(root.join("state/gitdir-pins").is_dir());
    assert_eq!(
        std::fs::read_dir(root.join("state/gitdir-pins"))
            .expect("dir")
            .count(),
        0
    );
    let pin = PinPaths {
        git_dir: unencodable.clone(),
        tree: tree.clone(),
    };
    assert!(!store.put_text(&unencodable, &tree, Some(&pin)));
    done(&root);
}
