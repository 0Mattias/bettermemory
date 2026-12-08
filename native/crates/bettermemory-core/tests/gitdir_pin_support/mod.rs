//! A file system for the pin record tests: `StdFs`, each write-side call
//! logged, and any of them made to fail as the case says.

#![allow(dead_code)]

use std::cell::RefCell;
use std::path::Path;

use bettermemory_core::checkout_token::write::TokenFs;
use bettermemory_core::fsdata::{
    Access, Fs, Kind, OsError, PyErr, Stat, StatResult, StdFile, StdFs,
};
use bettermemory_core::gitdir_pin::PinFs;

/// What fails, by call name (`create_temp`, `create_target`, `write`,
/// `fsync`, `close`, `link`, `unlink`, `ensure`, `atomic`), and the
/// count `write` takes (all of it where None).
#[derive(Default)]
pub struct Rigged {
    pub fail: Vec<(&'static str, OsError)>,
    pub short: Option<usize>,
    /// A device and inode `stat` leaves out (None for both).
    pub no_identity: bool,
    pub log: RefCell<Vec<String>>,
}

pub fn err(class: PyErr, errno: &'static str) -> OsError {
    OsError::new(class, errno)
}

fn tail(path: &[u8]) -> String {
    let text = String::from_utf8_lossy(path);
    let name = text.rsplit('/').next().unwrap_or_default();
    if name.starts_with('.') && name.ends_with(".tmp") {
        "TEMP".to_owned()
    } else if name.ends_with(".json") {
        "TARGET".to_owned()
    } else {
        name.to_owned()
    }
}

impl Rigged {
    pub fn failing(fail: Vec<(&'static str, OsError)>) -> Rigged {
        Rigged {
            fail,
            ..Rigged::default()
        }
    }

    fn check(&self, call: &'static str, path: &[u8]) -> Result<(), OsError> {
        self.log.borrow_mut().push(format!("{call} {}", tail(path)));
        match self.fail.iter().find(|(c, _)| *c == call) {
            Some((_, e)) => Err(*e),
            None => Ok(()),
        }
    }

    pub fn calls(&self) -> Vec<String> {
        self.log.borrow().clone()
    }
}

impl Fs for Rigged {
    type File = StdFile;

    fn open(&self, path: &[u8]) -> Result<StdFile, PyErr> {
        StdFs.open(path)
    }
    fn open_waiting(&self, path: &[u8]) -> Result<StdFile, PyErr> {
        StdFs.open_waiting(path)
    }
    fn fstat(&self, file: &mut StdFile) -> Result<Stat, PyErr> {
        StdFs.fstat(file)
    }
    fn read(&self, file: &mut StdFile, max: usize) -> Result<Vec<u8>, PyErr> {
        StdFs.read(file, max)
    }
    fn access(&self, path: &[u8], mode: Access) -> Result<bool, PyErr> {
        StdFs.access(path, mode)
    }
    fn open_no_follow(&self, path: &[u8]) -> Result<StdFile, OsError> {
        StdFs.open_no_follow(path)
    }
    fn lstat(&self, path: &[u8]) -> Result<Kind, PyErr> {
        StdFs.lstat(path)
    }
    fn readlink(&self, path: &[u8]) -> Result<Vec<u8>, PyErr> {
        StdFs.readlink(path)
    }
    fn stat(&self, path: &[u8]) -> Result<StatResult, OsError> {
        let mut st = StdFs.stat(path)?;
        if self.no_identity {
            st.dev = None;
            st.ino = None;
        }
        Ok(st)
    }
    fn lstat_result(&self, path: &[u8]) -> Result<StatResult, OsError> {
        StdFs.lstat_result(path)
    }
    fn listdir(&self, path: &[u8]) -> Result<Vec<Vec<u8>>, OsError> {
        StdFs.listdir(path)
    }
    fn close(&self, file: StdFile) -> Result<(), OsError> {
        StdFs.close(file)
    }
}

impl TokenFs for Rigged {
    type Created = std::fs::File;

    fn mkdir(&self, path: &[u8]) -> Result<(), OsError> {
        StdFs.mkdir(path)
    }
    fn create_excl(&self, path: &[u8], mode: u32) -> Result<std::fs::File, OsError> {
        let call = if tail(path) == "TEMP" {
            "create_temp"
        } else {
            "create_target"
        };
        self.check(call, path)?;
        StdFs.create_excl(path, mode)
    }
    fn write_once(&self, file: &mut std::fs::File, data: &[u8]) -> Result<usize, OsError> {
        self.check("write", b"")?;
        let take = self.short.unwrap_or(data.len()).min(data.len());
        StdFs.write_once(file, &data[..take])
    }
    fn fsync_file(&self, file: &mut std::fs::File) -> Result<(), OsError> {
        self.check("fsync", b"")?;
        StdFs.fsync_file(file)
    }
    fn close_created(&self, file: std::fs::File) -> Result<(), OsError> {
        let answer = self.check("close", b"");
        StdFs.close_created(file)?;
        answer
    }
    fn link(&self, src: &[u8], dst: &[u8]) -> Result<(), OsError> {
        self.check("link", dst)?;
        StdFs.link(src, dst)
    }
    fn fsync_dir(&self, path: &[u8]) {
        StdFs.fsync_dir(path)
    }
    fn scandir_names(&self, path: &[u8]) -> Result<Vec<Vec<u8>>, OsError> {
        StdFs.scandir_names(path)
    }
    fn unlink(&self, path: &[u8]) -> Result<(), OsError> {
        self.check("unlink", path)?;
        StdFs.unlink(path)
    }
    fn utime_now(&self, path: &[u8]) -> Result<(), OsError> {
        StdFs.utime_now(path)
    }
    fn owner_uid(&self, path: &[u8]) -> Result<Option<u32>, OsError> {
        StdFs.owner_uid(path)
    }
}

impl PinFs for Rigged {
    fn ensure_dir(&self, path: &[u8]) -> Result<(), OsError> {
        self.check("ensure", path)?;
        StdFs.ensure_dir(path)
    }
    fn atomic_write(&self, path: &[u8], data: &[u8]) -> Result<(), OsError> {
        self.check("atomic", path)?;
        StdFs.atomic_write(path, data)
    }
}

/// A fresh scratch folder for one test, canonical (no link in it).
pub fn scratch(tag: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("bm-gitdir-pin-{tag}-{}", std::process::id()));
    open_up(&root);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("scratch");
    root.canonicalize().expect("scratch")
}

/// Every folder under `root` searchable and writable again, so it can be
/// removed.
pub fn open_up(root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = std::fs::symlink_metadata(root) else {
        return;
    };
    if meta.is_dir() {
        let _ = std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700));
        if let Ok(entries) = std::fs::read_dir(root) {
            for entry in entries.flatten() {
                open_up(&entry.path());
            }
        }
    }
}

pub fn bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}
