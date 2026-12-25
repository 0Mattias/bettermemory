//! Where a device waits to be added on POSIX: a Unix socket, in a directory
//! that nobody else gets into.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use super::socket::{is_locked, locked};
use crate::lexicon::hex;

/// The line between one that waits and one that calls.
pub type Line = UnixStream;

/// The file that says where the store with `store_id` waits to be added.
/// The one that waits has it locked, so one that was killed waits no
/// more, and the file stays, empty, for the next. Nobody else gets into
/// the directory of the keys, so what it says is this owner's. The socket
/// itself is elsewhere, as its path can be about a hundred bytes long and
/// no longer.
fn note(keys_dir: &Path, store_id: &str) -> PathBuf {
    keys_dir.join(format!("{store_id}.join"))
}

const SOCKET: &str = "s";

/// About the longest that the path of a socket can be before its name.
const LONGEST: usize = 100;

/// Is `place` a directory that nobody but the owner of `keys_dir` gets
/// into? Where such directories are, others can make some too.
fn is_own(place: &Path, keys_dir: &Path) -> bool {
    let of = |path| fs::symlink_metadata(path).ok();
    let (Some(place), Some(keys)) = (of(place), of(keys_dir)) else {
        return false;
    };
    place.is_dir() && place.uid() == keys.uid() && place.mode() & 0o077 == 0
}

fn cleared(place: &Path) {
    let _ = fs::remove_file(place.join(SOCKET));
    let _ = fs::remove_dir(place);
}

/// The place of one that waits, given up with this.
pub(super) struct Place {
    /// A directory of its own, with nothing but the socket in it.
    place: PathBuf,
    note: File,
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = self.note.set_len(0);
        cleared(&self.place);
    }
}

impl Place {
    /// Take the place of the store with `store_id`, and hear who calls there.
    pub(super) fn taken(keys_dir: &Path, store_id: &str) -> io::Result<(Place, Calls)> {
        let mut note = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(note(keys_dir, store_id))?;
        locked(&note)?;
        // What one left that was killed.
        let mut before = Vec::new();
        note.read_to_end(&mut before)?;
        let before = PathBuf::from(OsString::from_vec(before));
        if let Some(place) = before.parent().filter(|place| is_own(place, keys_dir)) {
            cleared(place);
        }
        let mut random = [0; 8];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let name = format!("bm-{}", hex(&random));
        let mut place = std::env::temp_dir().join(&name);
        if place.as_os_str().len() + SOCKET.len() > LONGEST {
            place = Path::new("/tmp").join(name);
        }
        fs::DirBuilder::new().mode(0o700).create(&place)?;
        let listener = UnixListener::bind(place.join(SOCKET)).inspect_err(|_| cleared(&place))?;
        Ok((Place { place, note }, Calls(listener)))
    }

    /// Say in the note where it is.
    pub(super) fn told(&mut self) -> io::Result<()> {
        self.note.set_len(0)?;
        self.note.rewind()?;
        let socket = self.place.join(SOCKET);
        self.note.write_all(socket.as_os_str().as_bytes())
    }

    /// Call here, for whoever hears the calls to look up. Was that heard?
    pub(super) fn wakes(&self) -> bool {
        UnixStream::connect(self.place.join(SOCKET)).is_ok()
    }
}

/// Those who call.
pub(super) struct Calls(UnixListener);

impl Calls {
    /// The next one, whenever that is.
    pub(super) fn next(&mut self) -> io::Result<Option<Caller>> {
        self.0.accept().map(|(line, _)| Some(Caller(line)))
    }
}

/// One who calls. Who can reach the socket is this owner.
pub(super) struct Caller(UnixStream);

impl Caller {
    pub(super) fn let_in(self) -> io::Result<Line> {
        Ok(self.0)
    }
}

/// The line to the one that waits for this store to be added, if one does.
pub fn waiting(keys_dir: &Path, store_id: &str) -> Option<Line> {
    let mut note = File::open(note(keys_dir, store_id)).ok()?;
    if !is_locked(&note) {
        return None;
    }
    let mut socket = Vec::new();
    note.read_to_end(&mut socket).ok()?;
    let socket = PathBuf::from(OsString::from_vec(socket));
    socket.parent().filter(|place| is_own(place, keys_dir))?;
    UnixStream::connect(socket).ok()
}
