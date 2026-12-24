//! Pairing two devices over SSH ([`super::pairing`]).
//!
//! The owner has to say yes at both screens, and a program that `sshd`
//! starts has none. So the device to add waits at its own keyboard
//! ([`Waiting`]), on a socket that a file beside its keys tells of. The
//! admin calls it as it would to sync ([`add`]), and `bettermemory sync
//! answer` there passes the line on to the one that waits ([`waiting`],
//! [`bridge`]). A key that may run that one command is enough, and it can
//! pair nothing that nobody waits for.

use std::time::Duration;

use super::exchange::Lend;
use super::over_ssh::{why_of, Why};
use super::pairing::{self, Added, Ask, Names, Words};
use super::tracked::Unchecked;
use crate::sync::ssh::{Ssh, Target};
use crate::sync::timed::{Patience, Silence};

#[cfg(unix)]
pub use socket::{bridge, waiting, Waiting};

/// How long the other device may be silent once a person there compares the
/// words.
const A_PERSON: Duration = Duration::from_secs(15 * 60);

/// How long one that calls may be, before there are words to compare: it is
/// a program, and others may be waiting behind it.
pub const A_CALLER: Patience = Patience {
    silence: Duration::from_secs(20),
    whole: Duration::from_secs(60 * 60),
};

/// The owner, whether they were shown any words, and what is not to go on
/// while they are asked.
struct Asked<'a, A, W> {
    ask: &'a mut A,
    silence: Option<Silence>,
    shown: bool,
    waiting: Option<W>,
}

impl<A: Ask, W> Ask for Asked<'_, A, W> {
    fn same(&mut self, words: &Words) -> bool {
        self.shown = true;
        if let Some(silence) = &self.silence {
            silence.set(A_PERSON);
        }
        self.ask.same(words)
    }

    fn vouch(&mut self, unchecked: &Unchecked) -> bool {
        // The two are paired by now, and a sync needs nobody who waits.
        self.waiting = None;
        self.ask.vouch(unchecked)
    }
}

/// Add the device that waits at `target` ([`pairing::add`]). `ssh` has ended
/// when this returns.
pub fn add(
    store: &mut impl Lend,
    ssh: &Ssh,
    target: &Target,
    names: Names<'_>,
    ask: &mut impl Ask,
) -> Result<Added, Box<Why>> {
    let ended = |why| Box::new(Why::Ended(why, String::new()));
    pairing::can_add(store, names).map_err(ended)?;
    let mut link = ssh.call(target).map_err(Why::NoSsh)?;
    let mut ask = Asked {
        ask,
        silence: link.silence(),
        shown: false,
        waiting: None::<()>,
    };
    let ended = pairing::add(store, &mut link, names, &mut ask);
    let closed = link.end();
    ended.map_err(|why| Box::new(why_of(why, closed)))
}

#[cfg(unix)]
mod socket {
    use std::ffi::OsString;
    use std::fs::{self, File, TryLockError};
    use std::io::{self, Read, Seek, Write};
    use std::net::Shutdown;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::thread;

    use super::super::exchange::{Lend, Stopped};
    use super::super::pairing::{self, Added, Ask};
    use super::Asked;
    use crate::lexicon::hex;
    use crate::sync::timed::{Patience, Timed};
    use crate::sync::wire::WireError;

    fn lost(e: io::Error) -> Stopped {
        Stopped::Wire(WireError::Lost(e))
    }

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

    /// Is `place` a directory that nobody but the owner of `keys_dir` gets
    /// into? Where such directories are, others can make some too.
    fn is_own(place: &Path, keys_dir: &Path) -> bool {
        let of = |path| fs::symlink_metadata(path).ok();
        let (Some(place), Some(keys)) = (of(place), of(keys_dir)) else {
            return false;
        };
        place.is_dir() && place.uid() == keys.uid() && place.mode() & 0o077 == 0
    }

    /// A device that waits to be added. It stops with this.
    pub struct Waiting {
        listener: UnixListener,
        /// A directory of its own, with nothing but the socket in it.
        place: PathBuf,
        note: File,
    }

    impl Drop for Waiting {
        fn drop(&mut self) {
            let _ = self.note.set_len(0);
            cleared(&self.place);
        }
    }

    fn cleared(place: &Path) {
        let _ = fs::remove_file(place.join(SOCKET));
        let _ = fs::remove_dir(place);
    }

    impl Waiting {
        pub fn at(keys_dir: &Path, store_id: &str) -> io::Result<Waiting> {
            let mut note = File::options()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .mode(0o600)
                .open(note(keys_dir, store_id))?;
            note.try_lock().map_err(|e| match e {
                TryLockError::WouldBlock => {
                    let why = "it waits already, in another window";
                    io::Error::new(io::ErrorKind::AddrInUse, why)
                }
                TryLockError::Error(e) => e,
            })?;
            // What one left that was killed.
            let mut before = Vec::new();
            note.read_to_end(&mut before)?;
            let before = PathBuf::from(OsString::from_vec(before));
            if let Some(place) = before.parent().filter(|place| is_own(place, keys_dir)) {
                cleared(place);
            }
            let mut random = [0; 8];
            getrandom::fill(&mut random).map_err(io::Error::other)?;
            let place = std::env::temp_dir().join(format!("bm-{}", hex(&random)));
            fs::DirBuilder::new().mode(0o700).create(&place)?;
            let socket = place.join(SOCKET);
            let listener = UnixListener::bind(&socket).inspect_err(|_| cleared(&place))?;
            let mut waiting = Waiting {
                listener,
                place,
                note,
            };
            waiting.note.set_len(0)?;
            waiting.note.rewind()?;
            waiting.note.write_all(socket.as_os_str().as_bytes())?;
            Ok(waiting)
        }

        /// Be added by the device that calls ([`pairing::join`]). A call that
        /// ends before there were words to compare is not the last, and
        /// `missed` is told why it ended.
        pub fn join(
            self,
            store: &mut impl Lend,
            patience: Patience,
            ask: &mut impl Ask,
            mut missed: impl FnMut(&Stopped),
        ) -> Result<Added, Stopped> {
            let mut ask = Asked {
                ask,
                silence: None,
                shown: false,
                waiting: Some(self),
            };
            loop {
                let gone = || lost(io::ErrorKind::NotConnected.into());
                let waiting = ask.waiting.as_ref().ok_or_else(gone)?;
                let (stream, _) = waiting.listener.accept().map_err(lost)?;
                let line = |stream: &UnixStream| {
                    Timed::over(stream.try_clone()?, stream.try_clone()?, patience)
                };
                let mut line = line(&stream).map_err(lost)?;
                ask.silence = Some(line.silence());
                let joined = pairing::join(store, &mut line, &mut ask);
                // The threads of the line have it open too.
                let _ = stream.shutdown(Shutdown::Both);
                match joined {
                    Err(Stopped::Store(e)) => return Err(e.into()),
                    Err(why) if !ask.shown => missed(&why),
                    joined => return joined,
                }
            }
        }
    }

    /// The line to the one that waits for this store to be added, if one does.
    pub fn waiting(keys_dir: &Path, store_id: &str) -> Option<UnixStream> {
        let mut note = File::open(note(keys_dir, store_id)).ok()?;
        // Whoever waits has it locked. It is let go of when this returns.
        match note.try_lock_shared() {
            Err(TryLockError::WouldBlock) => {}
            _ => return None,
        }
        let mut socket = Vec::new();
        note.read_to_end(&mut socket).ok()?;
        let socket = PathBuf::from(OsString::from_vec(socket));
        socket.parent().filter(|place| is_own(place, keys_dir))?;
        UnixStream::connect(socket).ok()
    }

    /// Pass on what comes `from` the caller to the one that `waits`, and what
    /// that one says `to` the caller, until it is done.
    pub fn bridge(
        mut waits: UnixStream,
        from: impl Read + Send + 'static,
        to: impl Write,
    ) -> io::Result<()> {
        let mut there = waits.try_clone()?;
        thread::Builder::new().spawn(move || {
            let _ = pass(from, &mut there);
            let _ = there.shutdown(Shutdown::Write);
        })?;
        pass(&mut waits, to)
    }

    /// Everything as it comes: whoever gets it waits for it.
    fn pass(mut from: impl Read, mut to: impl Write) -> io::Result<()> {
        let mut buffer = [0; 4096];
        loop {
            match from.read(&mut buffer) {
                Ok(0) => return Ok(()),
                Ok(n) => {
                    to.write_all(&buffer[..n])?;
                    to.flush()?;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}
