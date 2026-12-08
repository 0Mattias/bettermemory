//! `gitdir_pin_write_posix.jsonl` has no case off POSIX: it lays out
//! trees with modes and links and reads the C library's errors.
//! `golden_gitdir_pin_write_posix.rs`, `gitdir_pin_kills.rs` and the
//! disk cases of `gitdir_pin_robustness.rs` run on POSIX only; here the
//! gap is recorded, and the Windows flavour's decline is pinned: the
//! record store's paths are not resolved there (`fsdata`'s Windows
//! flavour ports no `realpath`, ENG-124), so `put` and `writable` answer
//! `NotPorted` and the live store reads no record and writes none. On
//! Windows the codes every release reads as nothing there (21, 123,
//! 1921) are pinned to walk on in `writable` (difference D1's absent
//! set), over a file system whose `stat` raises the code given.

#![cfg(not(unix))]

mod common;

use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::gitdir_pin::{put, writable, Store};
use bettermemory_core::gitfile_rule::gitdir::{Ctx, Failure};
use bettermemory_core::location::leaves::PinStore;

#[test]
fn the_posix_write_fixture_has_no_case_here() {
    common::parity::record(
        "golden_gitdir_pin_write_posix",
        "gitdir_pin_write_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture lays out modes and links; the Windows flavour declines".to_owned()],
    );
}

#[test]
fn the_windows_flavour_declines() {
    let ctx = Ctx {
        fs: &StdFs,
        flavour: Flavour::Windows,
        cwd: br"C:\w",
    };
    let state: &[u8] = br"C:\w\state";
    let answer = put(&ctx, Some(state), br"C:\w\g", br"C:\w", None, &mut || {
        [0; 6]
    });
    assert_eq!(answer, Err(Failure::NotPorted));
    assert_eq!(writable(&ctx, Some(state)), Err(Failure::NotPorted));
    let store = Store::new(ctx, Some(state.to_vec()), || [0; 6]);
    assert_eq!(store.recorded(br"C:\w\g"), Err(Failure::NotPorted));
    assert!(!store.put(br"C:\w\g", br"C:\w", None));
}

/// A file system whose `stat` of the records' folder fails with the raw
/// Windows code given (as `StdFs` builds it from the `io::Error`), and
/// whose state directory stats as a folder that takes writes.
#[cfg(windows)]
struct Raising(i32);

#[cfg(windows)]
impl bettermemory_core::fsdata::Fs for Raising {
    type File = bettermemory_core::fsdata::StdFile;

    fn open(&self, path: &[u8]) -> Result<Self::File, bettermemory_core::fsdata::PyErr> {
        StdFs.open(path)
    }
    fn fstat(
        &self,
        file: &mut Self::File,
    ) -> Result<bettermemory_core::fsdata::Stat, bettermemory_core::fsdata::PyErr> {
        StdFs.fstat(file)
    }
    fn read(
        &self,
        file: &mut Self::File,
        max: usize,
    ) -> Result<Vec<u8>, bettermemory_core::fsdata::PyErr> {
        StdFs.read(file, max)
    }
    fn access(
        &self,
        _path: &[u8],
        _mode: bettermemory_core::fsdata::Access,
    ) -> Result<bool, bettermemory_core::fsdata::PyErr> {
        Ok(true)
    }
    fn open_no_follow(
        &self,
        path: &[u8],
    ) -> Result<Self::File, bettermemory_core::fsdata::OsError> {
        StdFs.open_no_follow(path)
    }
    fn lstat(
        &self,
        path: &[u8],
    ) -> Result<bettermemory_core::fsdata::Kind, bettermemory_core::fsdata::PyErr> {
        StdFs.lstat(path)
    }
    fn readlink(&self, path: &[u8]) -> Result<Vec<u8>, bettermemory_core::fsdata::PyErr> {
        StdFs.readlink(path)
    }
    fn stat(
        &self,
        path: &[u8],
    ) -> Result<bettermemory_core::fsdata::StatResult, bettermemory_core::fsdata::OsError> {
        if path.ends_with(b"gitdir-pins") {
            let error = std::io::Error::from_raw_os_error(self.0);
            return Err(bettermemory_core::fsdata::Numbered::of_io(&error).error);
        }
        Ok(bettermemory_core::fsdata::StatResult {
            kind: bettermemory_core::fsdata::Kind::Directory,
            mode: Some(0o40777),
            ino: None,
            dev: None,
            size: 0,
            mtime_ns: 0,
            ctime_ns: None,
            flags: 0,
            file_attributes: 0x10,
            reparse_tag: None,
        })
    }
    fn lstat_result(
        &self,
        path: &[u8],
    ) -> Result<bettermemory_core::fsdata::StatResult, bettermemory_core::fsdata::OsError> {
        self.stat(path)
    }
    fn listdir(&self, path: &[u8]) -> Result<Vec<Vec<u8>>, bettermemory_core::fsdata::OsError> {
        StdFs.listdir(path)
    }
}

/// D1's absent set on Windows: a stat of the records' folder that fails
/// with ERROR_NOT_READY (21), ERROR_INVALID_NAME (123) or
/// ERROR_CANT_RESOLVE_FILENAME (1921) reads as nothing there under every
/// release (`pathlib._abc._IGNORED_WINERRORS`; 3.14's `Path.exists`
/// reads every OSError so), and the state directory above answers.
/// ERROR_ACCESS_DENIED (5) is not absent and answers False (D1). The
/// ctx is POSIX-spelled: the Windows flavour declines before any stat.
#[cfg(windows)]
#[test]
fn the_windows_codes_every_release_ignores_walk_on() {
    for (code, answer) in [(21, true), (123, true), (1921, true), (5, false)] {
        let fs = Raising(code);
        let ctx = Ctx {
            fs: &fs,
            flavour: Flavour::Posix,
            cwd: b"/w",
        };
        assert_eq!(writable(&ctx, Some(b"/w/state")), Ok(answer), "code {code}");
    }
}
