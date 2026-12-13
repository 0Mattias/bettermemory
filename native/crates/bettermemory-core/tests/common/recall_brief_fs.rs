//! A file system as data for `recall_brief`'s transcript reads: folders,
//! files with their bytes and modification times, and symbolic links,
//! over `fsdata::MemFs`. Its `stat` answers the `mtime_ns` set for the
//! file a path resolves to (links followed), and its `listdir` answers
//! names in reverse order, so a read that does not sort what it lists
//! fails. Files are read through `open`, `read` and `seek`. A path set
//! with [`BriefFs::deny`] answers EACCES from `stat` (links followed),
//! as a link into a folder the process may not search does, while
//! `lstat` still finds it.
//!
//! A tree is built from a fixture row of `gen_recall_brief_reads` with
//! [`BriefFs::build`], `@` standing for the root (the empty path here).

use std::collections::{BTreeMap, BTreeSet};

use bettermemory_core::fsdata::{
    Access, Flavour, Fs, Kind, MemFs, Node, OsError, PyErr, Refused, Stat, StatResult,
};
use serde_json::Value;

pub struct BriefFs {
    pub mem: MemFs,
    /// `mtime_ns` by the inode `MemFs` answers for a file.
    mtimes: BTreeMap<u64, i128>,
    /// Paths whose `stat` answers PermissionError (EACCES).
    denied: BTreeSet<Vec<u8>>,
}

impl Default for BriefFs {
    fn default() -> Self {
        BriefFs::new()
    }
}

impl BriefFs {
    pub fn new() -> BriefFs {
        BriefFs {
            mem: MemFs::new(Flavour::Posix),
            mtimes: BTreeMap::new(),
            denied: BTreeSet::new(),
        }
    }

    pub fn dir(&mut self, path: &str) {
        self.mem.insert(path.as_bytes(), Node::Dir);
    }

    pub fn file(&mut self, path: &str, data: Vec<u8>, mtime_ns: i128) {
        self.mem.insert(path.as_bytes(), Node::File(data));
        let ino = self
            .mem
            .lstat_result(path.as_bytes())
            .ok()
            .and_then(|st| st.ino)
            .expect("an inode");
        self.mtimes.insert(ino, mtime_ns);
    }

    /// `stat(path)` answers PermissionError (EACCES) from now on.
    pub fn deny(&mut self, path: &str) {
        self.denied.insert(path.as_bytes().to_vec());
    }

    pub fn link(&mut self, path: &str, target: &str) {
        self.mem
            .insert(path.as_bytes(), Node::Link(target.as_bytes().to_vec()));
    }

    /// The tree of a fixture row (`t`), `@` read as the root.
    pub fn build(tree: Option<&Value>) -> BriefFs {
        let mut fs = BriefFs::new();
        let Some(entries) = tree.and_then(Value::as_array) else {
            return fs;
        };
        let at = |v: &Value| v.as_str().expect("a text").replace('@', "");
        for e in entries {
            let e = e.as_array().expect("an entry");
            match e[0].as_str().expect("a kind") {
                "d" => fs.dir(&at(&e[1])),
                "f" => fs.file(&at(&e[1]), content(&e[2]), mtime(&e[3])),
                "l" => fs.link(&at(&e[1]), &at(&e[2])),
                "n" => {
                    let count = e[2].as_u64().expect("a count");
                    for i in 0..count {
                        let name = format!("{}{i:03}{}", at(&e[1]), at(&e[3]));
                        fs.file(&name, content(&e[4]), mtime(&e[5]));
                    }
                }
                other => panic!("an unknown entry {other}"),
            }
        }
        fs
    }
}

fn mtime(v: &Value) -> i128 {
    i128::from(v.as_i64().expect("an mtime"))
}

/// A content's pieces: a text, `[text, count]` or `{"h": hex}`.
pub fn content(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    for piece in v.as_array().expect("pieces") {
        match piece {
            Value::String(s) => out.extend_from_slice(s.as_bytes()),
            Value::Array(rep) => {
                let unit = rep[0].as_str().expect("a unit").as_bytes();
                for _ in 0..rep[1].as_u64().expect("a count") {
                    out.extend_from_slice(unit);
                }
            }
            Value::Object(h) => out.extend(super::unhex(h["h"].as_str().expect("hex"))),
            other => panic!("an unknown piece {other}"),
        }
    }
    out
}

type File = <MemFs as Fs>::File;

impl Fs for BriefFs {
    type File = File;

    fn open(&self, path: &[u8]) -> Result<File, PyErr> {
        self.mem.open(path)
    }

    fn open_waiting(&self, path: &[u8]) -> Result<File, PyErr> {
        self.mem.open_waiting(path)
    }

    fn open_result(&self, path: &[u8]) -> Result<File, OsError> {
        self.mem.open_result(path)
    }

    fn fstat(&self, file: &mut File) -> Result<Stat, PyErr> {
        self.mem.fstat(file)
    }

    fn read(&self, file: &mut File, max: usize) -> Result<Vec<u8>, PyErr> {
        self.mem.read(file, max)
    }

    fn access(&self, path: &[u8], mode: Access) -> Result<bool, PyErr> {
        self.mem.access(path, mode)
    }

    fn open_no_follow(&self, path: &[u8]) -> Result<File, OsError> {
        self.mem.open_no_follow(path)
    }

    fn lstat(&self, path: &[u8]) -> Result<Kind, PyErr> {
        self.mem.lstat(path)
    }

    fn readlink(&self, path: &[u8]) -> Result<Vec<u8>, PyErr> {
        self.mem.readlink(path)
    }

    fn stat(&self, path: &[u8]) -> Result<StatResult, OsError> {
        if self.denied.contains(path) {
            return Err(OsError::new(PyErr::Permission, "EACCES"));
        }
        let mut st = self.mem.stat(path)?;
        if let Some(&ns) = st.ino.and_then(|ino| self.mtimes.get(&ino)) {
            st.mtime_ns = ns;
        }
        Ok(st)
    }

    fn lstat_result(&self, path: &[u8]) -> Result<StatResult, OsError> {
        self.mem.lstat_result(path)
    }

    fn listdir(&self, path: &[u8]) -> Result<Vec<Vec<u8>>, OsError> {
        let mut names = self.mem.listdir(path)?;
        names.reverse();
        Ok(names)
    }

    fn rewind(&self, file: &mut File) -> Result<(), Refused> {
        self.mem.rewind(file)
    }

    fn seek(&self, file: &mut File, offset: u64) -> Result<(), Refused> {
        self.mem.seek(file, offset)
    }
}
