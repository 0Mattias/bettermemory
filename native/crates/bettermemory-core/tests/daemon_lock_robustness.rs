//! Hostile input for `daemon_lock`: a million store files with repeats
//! (taken in linear time, each lock path once), a 1 MB store path, and
//! pids at and past every bound, as digits by the megabyte. Scripted file
//! systems, so these run on every platform.

mod timing;

use std::time::Duration;

use bettermemory_core::daemon_lock::{daemon_locks, pid_alive, LockFs, PidError, Processes};
use bettermemory_core::daemon_state::{Host, StateFs};
use bettermemory_core::fsdata::{Flavour, MemFs, Numbered, OsError};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;

/// Every lock free; opens counted.
#[derive(Default)]
struct Free(usize);

impl LockFs for Free {
    type File = ();
    fn make_dirs(&mut self, _dir: &[u8]) -> Result<(), Numbered> {
        Ok(())
    }
    fn open_append(&mut self, _path: &[u8]) -> Result<(), Numbered> {
        self.0 += 1;
        Ok(())
    }
    fn lock(&mut self, _file: &()) -> Result<(), OsError> {
        Ok(())
    }
    fn unlock(&mut self, _file: &()) -> Result<(), OsError> {
        Ok(())
    }
}

struct Folder;

impl StateFs for Folder {
    type File = ();
    fn owner_only_dir(&mut self, _path: &[u8]) -> Result<(), OsError> {
        Ok(())
    }
    fn open_new(&mut self, _path: &[u8]) -> Result<(), OsError> {
        unreachable!()
    }
    fn write_synced(&mut self, _file: (), _data: &[u8]) -> Result<(), OsError> {
        unreachable!()
    }
    fn unlink(&mut self, _path: &[u8]) -> Result<(), OsError> {
        unreachable!()
    }
    fn replace(&mut self, _src: &[u8], _dst: &[u8]) -> Result<(), OsError> {
        unreachable!()
    }
    fn read(&mut self, _path: &[u8]) -> Result<Vec<u8>, OsError> {
        unreachable!()
    }
    fn win32(&self) -> bool {
        false
    }
    fn sleep(&mut self, _seconds: f64) {}
}

/// `n` store files cycling over 50 names.
fn stores(n: usize) -> Vec<PyStr> {
    (0..n)
        .map(|i| cps(&format!("/m/s{}.sqlite", i % 50)))
        .collect()
}

/// Takes the locks of `list`: the opens made.
fn take(list: &[PyStr]) -> usize {
    let fs = MemFs::new(Flavour::Posix);
    let host = Host {
        fs: &fs,
        flavour: Flavour::Posix,
        cwd: b"/",
        cached: true,
    };
    let mut lfs = Free::default();
    let block = daemon_locks(
        &host,
        &mut Folder,
        &mut lfs,
        &cps("/state"),
        list,
        "key rotate",
    )
    .expect("no raise");
    assert_eq!(block.reason, None);
    let held = block.held();
    drop(block);
    assert_eq!(lfs.0, held);
    held
}

#[test]
fn a_million_store_files_with_repeats_take_each_lock_once() {
    assert_eq!(take(&stores(1_000_000)), 100);
}

#[test]
fn many_store_files_take_linear_time() {
    let small = stores(20_000);
    let large = stores(200_000);
    timing::grows_within(
        "daemon_locks over repeated store files",
        timing::TENFOLD,
        &mut || timing::once(|| take(&small)),
        &mut || timing::once(|| take(&large)),
    );
}

#[test]
fn a_one_megabyte_store_path_is_taken() {
    let mut long = cps("/m/");
    long.extend(std::iter::repeat_n(u32::from(b'x'), 1 << 20));
    let list = vec![long.clone(), long];
    timing::ends_within("a 1 MB store path", Duration::from_secs(20), &mut || {
        timing::wall(|| assert_eq!(take(&list), 2))
    });
}

struct Alive;

impl Processes for Alive {
    fn kill_zero(&mut self, _pid: i32) -> Result<(), Numbered> {
        Ok(())
    }
    fn still_active(&mut self, _pid: u32) -> bool {
        true
    }
    fn win32(&self) -> bool {
        false
    }
}

#[test]
fn pids_at_and_past_every_bound() {
    let int = |t: String| PyValue::Int(t);
    let mut p = Alive;
    assert_eq!(pid_alive(&mut p, &int(i32::MAX.to_string())), Ok(true));
    assert_eq!(
        pid_alive(&mut p, &int(i64::MAX.to_string())),
        Err(PidError::Overflow)
    );
    assert_eq!(
        pid_alive(&mut p, &int(u64::MAX.to_string())),
        Err(PidError::Overflow)
    );
    assert_eq!(pid_alive(&mut p, &int(i64::MIN.to_string())), Ok(false));
    let huge = "9".repeat(1 << 20);
    assert_eq!(
        pid_alive(&mut p, &int(huge.clone())),
        Err(PidError::Overflow)
    );
    assert_eq!(pid_alive(&mut p, &int(format!("-{huge}"))), Ok(false));
    assert_eq!(
        pid_alive(&mut p, &PyValue::Str(cps("1"))),
        Err(PidError::Type)
    );
    assert_eq!(pid_alive(&mut p, &PyValue::None), Err(PidError::Type));
}
