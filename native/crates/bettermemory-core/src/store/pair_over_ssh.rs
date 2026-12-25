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
use super::met;
use super::over_ssh::{why_of, Why};
use super::pairing::{self, Added, Ask, Names, Words};
use super::tracked::Unchecked;
use crate::sync::ssh::{Ssh, Target};
use crate::sync::timed::{Patience, Waits};

#[cfg(unix)]
pub use socket::{bridge, waiting, Waiting};

/// How long the other device is waited for once a person there compares the
/// words.
const A_PERSON: Patience = Patience {
    silence: Duration::from_secs(15 * 60),
    whole: Duration::from_secs(60 * 60),
};

/// How long one that calls is, before there are words to compare: it is a
/// program, and others may be waiting behind it.
pub const A_CALLER: Patience = Patience {
    silence: Duration::from_secs(20),
    whole: Duration::from_secs(30),
};

/// Where a pairing has come to.
enum Now {
    /// The owner is asked about the words.
    Words,
    /// It is done, and what may follow is this device's own.
    Paired,
}

/// The owner, whether they were shown any words, and who is `told` where the
/// pairing has come to.
struct Asked<'a, A, F> {
    ask: &'a mut A,
    waits: Option<Waits>,
    shown: bool,
    told: F,
}

impl<A: Ask, F: FnMut(Now)> Ask for Asked<'_, A, F> {
    fn same(&mut self, words: &Words) -> bool {
        self.shown = true;
        if let Some(waits) = &self.waits {
            waits.set(A_PERSON);
        }
        (self.told)(Now::Words);
        self.ask.same(words)
    }

    fn vouch(&mut self, unchecked: &Unchecked) -> bool {
        (self.told)(Now::Paired);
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
        waits: link.waits(),
        shown: false,
        told: |_| {},
    };
    let ended = pairing::add(store, &mut link, names, &mut ask);
    let closed = link.end();
    if let Ok(added) = &ended {
        if let Some(device) = added.devices.listed().find(|d| d.name == names.other) {
            let of = target.to_string();
            // The next sync there finds it out as well.
            let _ = store.lend(|store, _| met::found(store.connection(), device.key, &of));
        }
    }
    ended.map_err(|why| Box::new(why_of(why, closed)))
}

#[cfg(unix)]
mod socket {
    use std::collections::VecDeque;
    use std::ffi::OsString;
    use std::fs::{self, File, TryLockError};
    use std::io::{self, Read, Seek, Write};
    use std::net::Shutdown;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use super::super::exchange::{Lend, Stopped};
    use super::super::pairing::{self, Added, Ask};
    use super::{Asked, Now};
    use crate::lexicon::hex;
    use crate::pyvalue::PyValue;
    use crate::sync::timed::{Patience, Timed};
    use crate::sync::wire::{self, WireError};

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

    /// About the longest that the path of a socket can be before its name.
    const LONGEST: usize = 100;

    /// Lock the note. Whoever looks at it has it for a moment as well.
    fn locked(note: &File) -> io::Result<()> {
        for _ in 0..20 {
            match note.try_lock() {
                Ok(()) => return Ok(()),
                Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
                Err(TryLockError::Error(e)) => return Err(e),
            }
        }
        let why = "it waits already, in another window";
        Err(io::Error::new(io::ErrorKind::AddrInUse, why))
    }

    /// Is `place` a directory that nobody but the owner of `keys_dir` gets
    /// into? Where such directories are, others can make some too.
    fn is_own(place: &Path, keys_dir: &Path) -> bool {
        let of = |path| fs::symlink_metadata(path).ok();
        let (Some(place), Some(keys)) = (of(place), of(keys_dir)) else {
            return false;
        };
        place.is_dir() && place.uid() == keys.uid() && place.mode() & 0o077 == 0
    }

    /// What those who call are told while the owner is asked about another, or
    /// that one is waited for.
    const BUSY: &str = "it is busy with another call; answer that there, or stop it with Ctrl-C \
                        and run `bettermemory device join` again, and then add it again";

    /// How many callers wait for their turn, and what the next one is told.
    const IN_LINE: usize = 8;
    const FULL: &str = "too many are calling it; try again in a minute";

    /// How many are told so at one time.
    const LEAVING: usize = 32;

    /// How long one that is turned away has to hear it.
    const A_MOMENT: Duration = Duration::from_millis(500);

    /// Those who call, in the order they came.
    #[derive(Default)]
    struct Line {
        callers: VecDeque<UnixStream>,
        /// Is the owner asked about one of them? Then the others hear of it
        /// at once, and not when that is over.
        asking: bool,
        closed: bool,
        /// How many are turned away right now.
        leaving: usize,
    }

    /// The door, which somebody minds while the owner is busy.
    #[derive(Default)]
    struct Door(Mutex<Line>, Condvar);

    impl Door {
        fn line(&self) -> MutexGuard<'_, Line> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
        }

        fn next(&self) -> UnixStream {
            let mut line = self.line();
            loop {
                if let Some(caller) = line.callers.pop_front() {
                    return caller;
                }
                line = self.1.wait(line).unwrap_or_else(PoisonError::into_inner);
            }
        }

        fn asks(self: &Arc<Self>, asking: bool) {
            let mut line = self.line();
            line.asking = asking;
            if asking {
                let others = std::mem::take(&mut line.callers);
                drop(line);
                for one in others {
                    self.turn_away(one, BUSY);
                }
            }
        }

        /// Say `why` to `caller`. Nobody waits for that: a thread does it,
        /// and where many are at it already the line is only closed.
        fn turn_away(self: &Arc<Self>, caller: UnixStream, why: &'static str) {
            let mut line = self.line();
            if line.leaving == LEAVING {
                return;
            }
            line.leaving += 1;
            drop(line);
            let door = Arc::clone(self);
            let says = thread::Builder::new().spawn(move || {
                said_to(caller, why);
                door.line().leaving -= 1;
            });
            if says.is_err() {
                self.line().leaving -= 1;
            }
        }

        fn mind(self: &Arc<Self>, listener: &UnixListener) {
            loop {
                let came = listener.accept();
                let mut line = self.line();
                if line.closed {
                    return;
                }
                match came {
                    Ok((caller, _)) if line.asking || line.callers.len() == IN_LINE => {
                        let why = if line.asking { BUSY } else { FULL };
                        drop(line);
                        self.turn_away(caller, why);
                    }
                    Ok((caller, _)) => {
                        line.callers.push_back(caller);
                        self.1.notify_one();
                    }
                    // One that hung up before, or no more files to be had.
                    Err(_) => {
                        drop(line);
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        }
    }

    /// Say `why` to `caller`, who gets a moment to hear it.
    fn said_to(mut caller: UnixStream, why: &str) {
        let until = Instant::now() + A_MOMENT;
        let _ = caller.set_write_timeout(Some(A_MOMENT));
        let _ = caller.set_read_timeout(Some(A_MOMENT));
        let of = |(name, is)| (PyValue::str(name), PyValue::str(is));
        let stop = PyValue::Dict([("kind", "stop"), ("why", why)].map(of).to_vec());
        let said = wire::open(&mut caller).and_then(|()| wire::send(&mut caller, &stop));
        let _ = caller.shutdown(Shutdown::Write);
        // A line that is closed with something unread can lose what was said.
        let mut heard = [0; 4096];
        while said.is_ok() && Instant::now() < until {
            if !matches!(caller.read(&mut heard), Ok(1..)) {
                return;
            }
        }
    }

    /// A device that waits to be added. It stops with this.
    pub struct Waiting {
        door: Arc<Door>,
        minds: Option<JoinHandle<()>>,
        /// A directory of its own, with nothing but the socket in it.
        place: PathBuf,
        note: File,
    }

    impl Drop for Waiting {
        fn drop(&mut self) {
            self.door.line().closed = true;
            // Whoever minds the door hears one more, and sees that.
            let woken = UnixStream::connect(self.place.join(SOCKET)).is_ok();
            if let Some(minds) = self.minds.take().filter(|_| woken) {
                let _ = minds.join();
            }
            self.door.line().callers.clear();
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
            let socket = place.join(SOCKET);
            let listener = UnixListener::bind(&socket).inspect_err(|_| cleared(&place))?;
            let mut waiting = Waiting {
                door: Arc::default(),
                minds: None,
                place,
                note,
            };
            let door = Arc::clone(&waiting.door);
            let minds = thread::Builder::new().spawn(move || door.mind(&listener))?;
            waiting.minds = Some(minds);
            waiting.note.set_len(0)?;
            waiting.note.rewind()?;
            waiting.note.write_all(socket.as_os_str().as_bytes())?;
            Ok(waiting)
        }

        /// Be added by the device that calls ([`pairing::join`]). A call that
        /// ends before the owner answered is not the last, and `missed` is
        /// told why it ended, and whether the owner was asked. It has all of
        /// `patience` until there are words to compare.
        pub fn join(
            self,
            store: &mut impl Lend,
            patience: Patience,
            ask: &mut impl Ask,
            mut missed: impl FnMut(&Stopped, bool),
        ) -> Result<Added, Stopped> {
            let door = Arc::clone(&self.door);
            let mut waiting = Some(self);
            let mut ask = Asked {
                ask,
                waits: None,
                shown: false,
                told: |now| match now {
                    Now::Words => door.asks(true),
                    // A sync needs nobody who waits.
                    Now::Paired => waiting = None,
                },
            };
            loop {
                let stream = door.next();
                let line = |stream: &UnixStream| {
                    Timed::over(stream.try_clone()?, stream.try_clone()?, patience)
                };
                let mut line = match line(&stream) {
                    Ok(line) => line,
                    Err(e) => {
                        missed(&lost(e), false);
                        continue;
                    }
                };
                ask.waits = Some(line.waits());
                ask.shown = false;
                let joined = pairing::join(store, &mut line, &mut ask);
                // The threads of the line have it open too.
                let _ = stream.shutdown(Shutdown::Both);
                match joined {
                    // Nothing was kept of it, as the list comes last. A store
                    // that fails once it has the list says so to the next one
                    // as well.
                    Err(why)
                        if !ask.shown || matches!(why, Stopped::Wire(_) | Stopped::Store(_)) =>
                    {
                        missed(&why, ask.shown);
                    }
                    joined => return joined,
                }
                door.asks(false);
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
            // The caller is gone. Whoever waits may be asking about it still.
            thread::sleep(Duration::from_secs(5));
            let _ = there.shutdown(Shutdown::Both);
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
