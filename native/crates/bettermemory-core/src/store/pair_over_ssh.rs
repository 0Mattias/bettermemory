//! Pairing two devices over SSH ([`super::pairing`]).
//!
//! The owner has to say yes at both screens, and a program that `sshd`
//! starts has none. So the device to add waits at its own keyboard
//! ([`Waiting`]), on a socket that a file beside its keys tells of. The admin calls it as it
//! would to sync ([`add`]), and `bettermemory sync answer` there passes the
//! line on to the one that waits ([`waiting`], [`bridge`]). A key that may
//! run that one command is enough, and it can pair nothing that nobody
//! waits for.

use super::exchange::Lend;
use super::over_ssh::{why_of, Why};
use super::pairing::{self, Added, Names};
use crate::sync::ssh::{Ssh, Target};
use crate::sync::timed::Patience;

#[cfg(unix)]
pub use socket::{bridge, waiting, Waiting};

/// How long a person may take to compare the words.
pub fn patience() -> Patience {
    Patience {
        silence: std::time::Duration::from_secs(15 * 60),
        whole: std::time::Duration::from_secs(60 * 60),
    }
}

/// Add the device that waits at `target` ([`pairing::add`]). `ssh` has ended
/// when this returns.
pub fn add(
    store: &mut impl Lend,
    ssh: &Ssh,
    target: &Target,
    names: Names<'_>,
    ask: &mut impl pairing::Ask,
) -> Result<Added, Box<Why>> {
    let mut link = ssh.call(target).map_err(Why::NoSsh)?;
    let ended = pairing::add(store, &mut link, names, ask);
    let closed = link.end();
    ended.map_err(|why| Box::new(why_of(why, closed)))
}

#[cfg(unix)]
mod socket {
    use std::ffi::OsString;
    use std::fs;
    use std::io::{self, Read, Write};
    use std::net::Shutdown;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::thread;

    use super::super::exchange::{Lend, Stopped};
    use super::super::pairing::{self, Added, Ask, Words};
    use super::super::tracked::Unchecked;
    use crate::lexicon::hex;
    use crate::sync::timed::{Patience, Timed};
    use crate::sync::wire::WireError;

    fn lost(e: io::Error) -> Stopped {
        Stopped::Wire(WireError::Lost(e))
    }

    /// The file that says where the store with `store_id` waits to be added.
    /// Nobody else gets into the directory of its keys, so what it says is
    /// this owner's. The socket itself is elsewhere, as its path can be about
    /// a hundred bytes long and no longer.
    fn note(keys_dir: &Path, store_id: &str) -> PathBuf {
        keys_dir.join(format!("{store_id}.join"))
    }

    /// A device that waits to be added. It stops with this.
    pub struct Waiting {
        listener: UnixListener,
        /// A directory of its own, with nothing but the socket in it.
        place: PathBuf,
        note: PathBuf,
    }

    impl Drop for Waiting {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.note);
            let _ = fs::remove_file(self.place.join(SOCKET));
            let _ = fs::remove_dir(&self.place);
        }
    }

    const SOCKET: &str = "s";

    impl Waiting {
        pub fn at(keys_dir: &Path, store_id: &str) -> io::Result<Waiting> {
            if waiting(keys_dir, store_id).is_some() {
                let why = "it waits already, in another window";
                return Err(io::Error::new(io::ErrorKind::AddrInUse, why));
            }
            let mut random = [0; 8];
            getrandom::fill(&mut random).map_err(io::Error::other)?;
            let place = std::env::temp_dir().join(format!("bm-{}", hex(&random)));
            fs::DirBuilder::new().mode(0o700).create(&place)?;
            let socket = place.join(SOCKET);
            let listener = UnixListener::bind(&socket).inspect_err(|_| {
                let _ = fs::remove_dir(&place);
            })?;
            let note = note(keys_dir, store_id);
            let waiting = Waiting {
                listener,
                place,
                note,
            };
            fs::write(&waiting.note, socket.as_os_str().as_bytes())?;
            Ok(waiting)
        }

        /// Be added by the device that calls ([`pairing::join`]). A line
        /// that ends before there were words to compare is not the last.
        pub fn join(
            &self,
            store: &mut impl Lend,
            patience: Patience,
            ask: &mut impl Ask,
        ) -> Result<Added, Stopped> {
            let mut ask = Asked { ask, shown: false };
            loop {
                let (stream, _) = self.listener.accept().map_err(lost)?;
                let line = |stream: &UnixStream| {
                    Timed::over(stream.try_clone()?, stream.try_clone()?, patience)
                };
                let mut line = line(&stream).map_err(lost)?;
                let joined = pairing::join(store, &mut line, &mut ask);
                // The threads of the line have it open too.
                let _ = stream.shutdown(Shutdown::Both);
                match joined {
                    Err(Stopped::Wire(_)) if !ask.shown => {}
                    joined => return joined,
                }
            }
        }
    }

    /// The owner, and whether there was anything to ask them.
    struct Asked<'a, A> {
        ask: &'a mut A,
        shown: bool,
    }

    impl<A: Ask> Ask for Asked<'_, A> {
        fn same(&mut self, words: &Words) -> bool {
            self.shown = true;
            self.ask.same(words)
        }

        fn vouch(&mut self, unchecked: &Unchecked) -> bool {
            self.ask.vouch(unchecked)
        }
    }

    /// The line to the one that waits for this store to be added, if one does.
    pub fn waiting(keys_dir: &Path, store_id: &str) -> Option<UnixStream> {
        let place = fs::read(note(keys_dir, store_id)).ok()?;
        UnixStream::connect(OsString::from_vec(place)).ok()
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
