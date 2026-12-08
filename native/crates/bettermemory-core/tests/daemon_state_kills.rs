//! Cases a plausible wrong `daemon_state` fails: the folded match (its
//! normalization, its full case folding, its device and inode test), the
//! walk's error order, the cache, the digest of a canonical path, the
//! state file's checks, the pid guard, and the write's temporary file and
//! rename over a scripted machine. They run over `MemFs` and a scripted
//! `StateFs`, so they run on every platform.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};

use bettermemory_core::config::{Flavour as ConfigFlavour, Locations, ManagedSource};
use bettermemory_core::daemon_state::{
    canonical_store_path, file_for, name_stem, read_state_file, remove_state, resolve_state_dir,
    write_state, Host, StateError, StateFile, StateFs,
};
use bettermemory_core::fsdata::{
    Access, Flavour, Fs, Kind, MemFile, MemFs, Node, OsError, PyErr, Stat, StatResult,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;
use bettermemory_core::verify_candidates::scan::UserHome;

/// `MemFs` whose listings leave out some names, as a volume that folds
/// case lists only the spelling it stores while every spelling reaches it.
struct Folding {
    inner: MemFs,
    hidden: Vec<Vec<u8>>,
}

impl Fs for Folding {
    type File = MemFile;
    fn open(&self, path: &[u8]) -> Result<MemFile, PyErr> {
        self.inner.open(path)
    }
    fn fstat(&self, file: &mut MemFile) -> Result<Stat, PyErr> {
        self.inner.fstat(file)
    }
    fn read(&self, file: &mut MemFile, max: usize) -> Result<Vec<u8>, PyErr> {
        self.inner.read(file, max)
    }
    fn access(&self, path: &[u8], mode: Access) -> Result<bool, PyErr> {
        self.inner.access(path, mode)
    }
    fn open_no_follow(&self, path: &[u8]) -> Result<MemFile, OsError> {
        self.inner.open_no_follow(path)
    }
    fn lstat(&self, path: &[u8]) -> Result<Kind, PyErr> {
        self.inner.lstat(path)
    }
    fn readlink(&self, path: &[u8]) -> Result<Vec<u8>, PyErr> {
        self.inner.readlink(path)
    }
    fn stat(&self, path: &[u8]) -> Result<StatResult, OsError> {
        self.inner.stat(path)
    }
    fn lstat_result(&self, path: &[u8]) -> Result<StatResult, OsError> {
        self.inner.lstat_result(path)
    }
    fn listdir(&self, path: &[u8]) -> Result<Vec<Vec<u8>>, OsError> {
        let mut names = self.inner.listdir(path)?;
        names.retain(|n| !self.hidden.contains(n));
        Ok(names)
    }
}

/// `/data/<stored>` a file, `/data/<asked>` another name of it that the
/// listing leaves out; `others` more files.
fn folding(stored: &str, asked: &str, others: &[&str]) -> Folding {
    let mut inner = MemFs::new(Flavour::Posix);
    inner.insert(b"/data", Node::Dir);
    inner.insert(
        format!("/data/{stored}").as_bytes(),
        Node::File(b"x".to_vec()),
    );
    inner.insert(
        format!("/data/{asked}").as_bytes(),
        Node::Hard(format!("/data/{stored}").into_bytes()),
    );
    for other in others {
        inner.insert(format!("/data/{other}").as_bytes(), Node::File(Vec::new()));
    }
    Folding {
        inner,
        hidden: vec![asked.as_bytes().to_vec()],
    }
}

fn host<F: Fs>(fs: &F) -> Host<'_, F> {
    Host {
        fs,
        flavour: Flavour::Posix,
        cwd: b"/",
        cached: false,
    }
}

fn canon<F: Fs>(fs: &F, store: &str) -> Result<String, StateError> {
    canonical_store_path(&host(fs), &cps(store))
        .map(|p| String::from_iter(p.iter().map(|&c| char::from_u32(c).unwrap())))
}

#[test]
fn a_component_is_spelled_as_its_folder_lists_it() {
    let fs = folding("Memory.SQLite", "memory.sqlite", &[]);
    assert_eq!(
        canon(&fs, "/data/memory.sqlite"),
        Ok("/data/Memory.SQLite".into())
    );
}

#[test]
fn the_fold_is_nfc_then_full_case_folding() {
    // NFD listed, NFC asked: equal only after normalization.
    let fs = folding("e\u{301}t\u{e9}", "\u{e9}te\u{301}", &[]);
    assert_eq!(
        canon(&fs, "/data/\u{e9}te\u{301}"),
        Ok("/data/e\u{301}t\u{e9}".into())
    );
    // `casefold` maps ß to ss, which `lower` does not.
    let fs = folding("STRASSE", "stra\u{df}e", &[]);
    assert_eq!(canon(&fs, "/data/stra\u{df}e"), Ok("/data/STRASSE".into()));
    // U+0390 folds to U+03B9 U+0308 U+0301 and U+03AA U+0301 to U+03CA
    // U+0301: unequal after NFC, equal after NFD, so the asked name stays.
    let fs = folding("\u{3aa}\u{301}", "\u{390}", &[]);
    assert_eq!(canon(&fs, "/data/\u{390}"), Ok("/data/\u{390}".into()));
}

#[test]
fn a_folded_name_of_another_file_is_not_taken() {
    // `A` folds as `a` does but is another file: the spelling is kept.
    let mut fs = folding("b", "a", &["A"]);
    fs.inner.insert(b"/data/a", Node::File(b"other".to_vec()));
    assert_eq!(canon(&fs, "/data/a"), Ok("/data/a".into()));
    // Of two folded names, the one that is the same file.
    let fs = folding("MEMORY", "memory", &["Memory"]);
    assert_eq!(canon(&fs, "/data/memory"), Ok("/data/MEMORY".into()));
}

#[test]
fn a_name_reaching_nothing_and_a_folder_not_listed_keep_the_rest() {
    let fs = folding("Memory", "memory", &[]);
    assert_eq!(
        canon(&fs, "/data/none/memory"),
        Ok("/data/none/memory".into())
    );
    let mut fs = folding("Memory", "memory", &[]);
    fs.inner.set_mode(b"/data", 0o300);
    assert_eq!(canon(&fs, "/data/memory"), Ok("/data/memory".into()));
}

#[test]
fn the_first_component_os_lstat_refuses_decides_the_error() {
    let fs = MemFs::new(Flavour::Posix);
    let raw = |text: &[u32]| canonical_store_path(&host(&fs), text);
    let nul_then_surrogate = [47, 97, 0, 47, 0xD800];
    assert_eq!(raw(&nul_then_surrogate), Err(StateError::Value));
    let surrogate_then_nul = [47, 0xD800, 47, 97, 0];
    assert_eq!(raw(&surrogate_then_nul), Err(StateError::Encode));
    // In one component the encoding is checked before the NUL.
    assert_eq!(raw(&[47, 97, 0, 0xD800, 47, 109]), Err(StateError::Encode));
    assert_eq!(raw(&[47, 0xD800, 0, 47, 109]), Err(StateError::Encode));
    // An escaped byte encodes and is kept as spelled.
    let escaped = [47, 120, 47, 0xDCFF];
    assert_eq!(raw(&escaped), Ok(escaped.to_vec()));
}

#[test]
fn the_windows_flavour_declines() {
    let fs = MemFs::new(Flavour::Windows);
    let host = Host {
        fs: &fs,
        flavour: Flavour::Windows,
        cwd: b"C:\\",
        cached: false,
    };
    assert_eq!(
        canonical_store_path(&host, &cps("C:\\m")),
        Err(StateError::NotPorted)
    );
}

#[test]
fn the_cache_keeps_an_answer_by_the_store_text_alone() {
    let first = folding("Memory", "memory", &[]);
    let second = folding("MEMORY", "memory", &[]);
    let cached = |fs: &Folding, store: &str| {
        let host = Host {
            fs,
            flavour: Flavour::Posix,
            cwd: b"/",
            cached: true,
        };
        canonical_store_path(&host, &cps(store)).unwrap()
    };
    let store = "/data/./memory";
    assert_eq!(cached(&first, store), cps("/data/Memory"));
    // The folder renamed since: the process keeps the first answer.
    assert_eq!(cached(&second, store), cps("/data/Memory"));
    // Sixty-four other stores push it out; it is read again.
    for i in 0..64 {
        cached(&second, &format!("/data/./{i}"));
    }
    assert_eq!(cached(&second, store), cps("/data/MEMORY"));
    // Each use makes an entry the most recent: sixty-four others later it
    // still answers from the first walk.
    let kept = "/data//memory";
    cached(&first, kept);
    for i in 0..64 {
        cached(&second, &format!("/data/./again{i}"));
        assert_eq!(cached(&second, kept), cps("/data/Memory"));
    }
}

#[test]
fn the_digest_is_sha256_of_utf8_its_first_sixteen_digits() {
    assert_eq!(name_stem(&cps("/")).unwrap(), "daemon-8a5edab282632443");
    // UTF-8, not UTF-16 or Latin-1.
    assert_eq!(
        name_stem(&cps(
            "/nonexistent-bm-fixture/m\u{e9}m/\u{6587}/memory.sqlite"
        ))
        .unwrap(),
        "daemon-c60534ab2fc04aad"
    );
    // A lone surrogate is UnicodeEncodeError, never the digest of its
    // `surrogateescape` byte.
    assert_eq!(name_stem(&[47, 0xDCFF]), Err(StateError::Encode));
}

#[test]
fn the_siblings_share_the_state_file_s_stem() {
    let fs = MemFs::new(Flavour::Posix);
    let names: Vec<PyStr> = [
        StateFile::State,
        StateFile::Log,
        StateFile::Lock,
        StateFile::SpawnLock,
    ]
    .into_iter()
    .map(|w| file_for(&host(&fs), &cps("s//t/"), &cps("/"), w).unwrap())
    .collect();
    let want = ["json", "log", "lock", "spawn.lock"]
        .map(|s| cps(&format!("s/t/daemon-8a5edab282632443.{s}")));
    assert_eq!(names, want);
    let here = file_for(&host(&fs), &cps("."), &cps("/"), StateFile::State).unwrap();
    assert_eq!(here, cps("daemon-8a5edab282632443.json"));
}

/// A scripted machine for the state file.
#[derive(Default)]
struct Script {
    files: BTreeMap<Vec<u8>, Vec<u8>>,
    reads: BTreeMap<Vec<u8>, OsError>,
    dir_error: Option<OsError>,
    open_error: Option<OsError>,
    write_error: Option<OsError>,
    unlink_error: Option<OsError>,
    replace_errors: VecDeque<OsError>,
    win32: bool,
    calls: RefCell<Vec<String>>,
}

impl Script {
    fn log(&self, call: String) {
        self.calls.borrow_mut().push(call);
    }
    fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }
}

fn text(path: &[u8]) -> String {
    String::from_utf8_lossy(path).into_owned()
}

impl StateFs for Script {
    type File = Vec<u8>;
    fn owner_only_dir(&mut self, path: &[u8]) -> Result<(), OsError> {
        self.log(format!("dir {}", text(path)));
        self.dir_error.map_or(Ok(()), Err)
    }
    fn open_new(&mut self, path: &[u8]) -> Result<Vec<u8>, OsError> {
        self.log(format!("open {}", text(path)));
        if let Some(e) = self.open_error {
            return Err(e);
        }
        self.files.insert(path.to_vec(), Vec::new());
        Ok(path.to_vec())
    }
    fn write_synced(&mut self, file: Vec<u8>, data: &[u8]) -> Result<(), OsError> {
        self.log(format!("write {}", text(&file)));
        if let Some(e) = self.write_error {
            return Err(e);
        }
        self.files.insert(file, data.to_vec());
        Ok(())
    }
    fn unlink(&mut self, path: &[u8]) -> Result<(), OsError> {
        self.log(format!("unlink {}", text(path)));
        if let Some(e) = self.unlink_error {
            return Err(e);
        }
        self.files
            .remove(path)
            .map(drop)
            .ok_or(OsError::new(PyErr::FileNotFound, "ENOENT"))
    }
    fn replace(&mut self, src: &[u8], dst: &[u8]) -> Result<(), OsError> {
        self.log(format!("replace {} {}", text(src), text(dst)));
        if let Some(e) = self.replace_errors.pop_front() {
            return Err(e);
        }
        let data = self.files.remove(src).expect("the source");
        self.files.insert(dst.to_vec(), data);
        Ok(())
    }
    fn read(&mut self, path: &[u8]) -> Result<Vec<u8>, OsError> {
        if let Some(e) = self.reads.get(path) {
            return Err(*e);
        }
        self.files
            .get(path)
            .cloned()
            .ok_or(OsError::new(PyErr::FileNotFound, "ENOENT"))
    }
    fn win32(&self) -> bool {
        self.win32
    }
    fn sleep(&mut self, seconds: f64) {
        self.log(format!("sleep {seconds}"));
    }
}

const STATE: &str = "/st/daemon-8a5edab282632443.json";
const TMP: &str = "/st/daemon-8a5edab282632443.json.7.tmp";

fn state(store: &str) -> PyValue {
    PyValue::Dict(vec![
        (PyValue::Str(cps("store")), PyValue::Str(cps(store))),
        (PyValue::Str(cps("b")), PyValue::Str(cps("\u{e9}"))),
        (PyValue::Str(cps("a")), PyValue::Int("1".into())),
    ])
}

fn write(script: &mut Script, value: &PyValue) -> Result<PyStr, StateError> {
    let fs = MemFs::new(Flavour::Posix);
    write_state(&host(&fs), script, &cps("/st/"), value, 7)
}

#[test]
fn a_write_is_sorted_ascii_json_renamed_into_place() {
    let mut script = Script::default();
    assert_eq!(write(&mut script, &state("/")), Ok(cps(STATE)));
    assert_eq!(
        script.files.get(STATE.as_bytes()).map(Vec::as_slice),
        Some(&b"{\"a\": 1, \"b\": \"\\u00e9\", \"store\": \"/\"}"[..])
    );
    assert_eq!(
        script.calls(),
        [
            "dir /st".to_owned(),
            format!("open {TMP}"),
            format!("write {TMP}"),
            format!("replace {TMP} {STATE}"),
        ]
    );
}

#[test]
fn a_failed_open_removes_nothing_and_a_failed_write_removes_the_temporary_file() {
    let eacces = OsError::new(PyErr::Permission, "EACCES");
    let mut script = Script {
        open_error: Some(eacces),
        ..Script::default()
    };
    assert_eq!(write(&mut script, &state("/")), Err(StateError::Os(eacces)));
    assert!(!script.calls().iter().any(|c| c.starts_with("unlink")));
    let eio = OsError::new(PyErr::Os, "EIO");
    let mut script = Script {
        write_error: Some(eio),
        ..Script::default()
    };
    assert_eq!(write(&mut script, &state("/")), Err(StateError::Os(eio)));
    assert_eq!(script.calls().last(), Some(&format!("unlink {TMP}")));
    assert!(script.files.is_empty());
    // An unlink that fails otherwise than missing raises in its place.
    let mut script = Script {
        write_error: Some(eio),
        unlink_error: Some(eacces),
        ..Script::default()
    };
    assert_eq!(write(&mut script, &state("/")), Err(StateError::Os(eacces)));
}

#[test]
fn a_value_json_refuses_removes_the_temporary_file_after_the_open() {
    let mut value = state("/");
    let PyValue::Dict(items) = &mut value else {
        unreachable!()
    };
    items.push((PyValue::Int("1".into()), PyValue::None));
    let mut script = Script::default();
    assert_eq!(write(&mut script, &value), Err(StateError::Type));
    assert_eq!(
        script.calls(),
        [
            "dir /st".to_owned(),
            format!("open {TMP}"),
            format!("unlink {TMP}")
        ]
    );
}

#[test]
fn the_folder_is_made_before_the_store_is_read() {
    let eacces = OsError::new(PyErr::Permission, "EACCES");
    let mut script = Script {
        dir_error: Some(eacces),
        ..Script::default()
    };
    let no_store = PyValue::Dict(Vec::new());
    assert_eq!(write(&mut script, &no_store), Err(StateError::Os(eacces)));
    let mut script = Script::default();
    assert_eq!(write(&mut script, &no_store), Err(StateError::Key));
    let five = PyValue::Dict(vec![(PyValue::Str(cps("store")), PyValue::Int("5".into()))]);
    assert_eq!(write(&mut script, &five), Err(StateError::Type));
}

#[test]
fn a_failed_rename_removes_the_temporary_file() {
    // D1: the reference leaves `<name>.<pid>.tmp`; the rename's error is
    // raised as the reference raises it.
    let eisdir = OsError::new(PyErr::IsADirectory, "EISDIR");
    let mut script = Script {
        replace_errors: VecDeque::from([eisdir]),
        ..Script::default()
    };
    assert_eq!(write(&mut script, &state("/")), Err(StateError::Os(eisdir)));
    assert!(script.files.is_empty(), "{:?}", script.files.keys());
    let calls = script.calls();
    assert_eq!(calls[calls.len() - 2], format!("replace {TMP} {STATE}"));
    assert_eq!(calls[calls.len() - 1], format!("unlink {TMP}"));
    // An unlink that fails otherwise than missing raises in its place, as
    // the reference's except clause does for the steps before.
    let eacces = OsError::new(PyErr::Permission, "EACCES");
    let mut script = Script {
        replace_errors: VecDeque::from([eisdir]),
        unlink_error: Some(eacces),
        ..Script::default()
    };
    assert_eq!(write(&mut script, &state("/")), Err(StateError::Os(eacces)));
}

#[test]
fn only_windows_tries_a_refused_rename_again() {
    let eacces = OsError::new(PyErr::Permission, "EACCES");
    let refusals = |n| VecDeque::from(vec![eacces; n]);
    let mut posix = Script {
        replace_errors: refusals(1),
        ..Script::default()
    };
    assert_eq!(write(&mut posix, &state("/")), Err(StateError::Os(eacces)));
    let mut windows = Script {
        replace_errors: refusals(4),
        win32: true,
        ..Script::default()
    };
    assert_eq!(write(&mut windows, &state("/")), Ok(cps(STATE)));
    let sleeps: Vec<String> = windows
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("sleep"))
        .collect();
    assert_eq!(
        sleeps,
        ["sleep 0.01", "sleep 0.02", "sleep 0.04", "sleep 0.08"]
    );
    let mut spent = Script {
        replace_errors: refusals(5),
        win32: true,
        ..Script::default()
    };
    assert_eq!(write(&mut spent, &state("/")), Err(StateError::Os(eacces)));
    let eexist = OsError::new(PyErr::FileExists, "EEXIST");
    let mut other = Script {
        replace_errors: VecDeque::from([eexist]),
        win32: true,
        ..Script::default()
    };
    assert_eq!(write(&mut other, &state("/")), Err(StateError::Os(eexist)));
    assert!(!other.calls().iter().any(|c| c.starts_with("sleep")));
}

fn read(data: &[u8]) -> Result<Option<PyValue>, StateError> {
    let mut script = Script::default();
    script.files.insert(b"/s.json".to_vec(), data.to_vec());
    read_state_file(&mut script, &cps("/s.json"))
}

const GOOD: &str = r#""port": 1, "token": "t", "version": 1, "store": 1, "started": 1"#;

#[test]
fn a_state_file_s_pid_and_port_are_ints_a_bool_among_them() {
    let with_pid = |pid: &str| read(format!("{{\"pid\": {pid}, {GOOD}}}").as_bytes());
    assert!(with_pid("true").unwrap().is_some());
    assert!(with_pid("12345678901234567890123").unwrap().is_some());
    for refused in ["1.0", "\"1\"", "null", "[]", "NaN"] {
        assert_eq!(with_pid(refused), Ok(None), "{refused}");
    }
    assert_eq!(
        read(format!("{{\"pid\": 1, {GOOD}, \"token\": \"\"}}").as_bytes()),
        Ok(None)
    );
    assert_eq!(read(b"\xef\xbb\xbf{}"), Ok(None));
    assert_eq!(
        read(format!("{{\"pid\": 1, {}}}", &GOOD[..GOOD.len() - 14]).as_bytes()),
        Ok(None)
    );
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    assert_eq!(read(deep.as_bytes()), Err(StateError::Recursion));
}

#[test]
fn a_state_file_path_that_cannot_be_encoded_is_no_state() {
    // `Path.read_text` raises UnicodeEncodeError, a ValueError, which the
    // reference answers None; an escaped byte encodes and is read.
    let mut script = Script::default();
    let data = format!("{{\"pid\": 1, {GOOD}}}");
    script
        .files
        .insert(b"/\xff.json".to_vec(), data.into_bytes());
    let path = |c: u32| [47, c, 46, 106, 115, 111, 110];
    assert!(read_state_file(&mut script, &path(0xDCFF))
        .unwrap()
        .is_some());
    assert_eq!(read_state_file(&mut script, &path(0xD800)), Ok(None));
    assert_eq!(read_state_file(&mut script, &path(0xDBFF)), Ok(None));
}

#[test]
fn the_pid_guard_compares_as_python_does() {
    let fs = MemFs::new(Flavour::Posix);
    let host = host(&fs);
    let run = |pid_text: &str, pid: Option<i64>| {
        let mut script = Script::default();
        let content = format!("{{\"pid\": {pid_text}, {GOOD}}}");
        script
            .files
            .insert(STATE.as_bytes().to_vec(), content.into_bytes());
        remove_state(&host, &mut script, &cps("/st"), &cps("/"), pid).unwrap();
        !script.files.contains_key(STATE.as_bytes())
    };
    assert!(run("true", Some(1)));
    assert!(!run("true", Some(2)));
    assert!(run("false", Some(0)));
    assert!(run("-0", Some(0)));
    assert!(!run("7", Some(-7)));
    assert!(!run("18446744073709551623", Some(7)));
    assert!(run("7", None));
    // A malformed file names no pid: it is removed.
    assert!(run("\"7\"", Some(8)));
}

fn locations(flavour: ConfigFlavour) -> Locations {
    Locations {
        user_config: String::new(),
        managed: ManagedSource::File(String::new()),
        default_keys_dir: String::new(),
        default_state_dir: "C:/state\\dir\\".to_owned(),
        system_dirs: Vec::new(),
        flavour,
    }
}

#[test]
fn a_user_s_home_comes_from_the_lookup_and_its_refusal_raises() {
    let posix = locations(ConfigFlavour::Posix);
    let mut found = |name: &[u32]| {
        assert_eq!(name, cps("someone").as_slice());
        UserHome::Found(cps("/u/someone//"))
    };
    assert_eq!(
        resolve_state_dir(Some(&cps("~someone/./x")), &posix, None, &mut found),
        Ok(cps("/u/someone/x"))
    );
    let mut refused = |_: &[u32]| UserHome::Refused;
    assert_eq!(
        resolve_state_dir(Some(&cps("~a/x")), &posix, None, &mut refused),
        Err(StateError::Value)
    );
    // No home known: `~` stays, and pathlib raises.
    let mut unknown = |_: &[u32]| UserHome::Unknown;
    assert_eq!(
        resolve_state_dir(Some(&cps("~")), &posix, None, &mut unknown),
        Err(StateError::NoHome)
    );
    let windows = locations(ConfigFlavour::Windows);
    assert_eq!(
        resolve_state_dir(None, &windows, None, &mut unknown),
        Ok(cps("C:\\state\\dir"))
    );
    assert_eq!(
        resolve_state_dir(Some(&cps("D:/a//b")), &windows, None, &mut unknown),
        Ok(cps("D:\\a\\b"))
    );
    assert_eq!(
        resolve_state_dir(Some(&cps("~/x")), &windows, None, &mut unknown),
        Err(StateError::NotPorted)
    );
}
