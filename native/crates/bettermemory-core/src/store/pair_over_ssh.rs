//! Pairing two devices over SSH ([`super::pairing`]).
//!
//! The owner has to say yes at both screens, and a program that `sshd`
//! starts has none. So the device to add waits at its own keyboard
//! ([`Waiting`]), on a socket that a file beside its keys tells of. The
//! admin calls it as it would to sync ([`add`]), and `bettermemory sync
//! answer` there passes the line on to the one that waits ([`waiting`],
//! [`bridge`]). A key that may run that one command is enough, and it can
//! pair nothing that nobody waits for.
//!
//! What the two of them share a line over is each system's own ([`place`]).

use std::time::Duration;

use super::exchange::Lend;
use super::met;
use super::over_ssh::{talked, Why};
use super::pairing::{self, Added, Ask, Names, Words};
use super::tracked::Unchecked;
use crate::sync::ssh::{Ssh, Target};
use crate::sync::timed::{Patience, Waits};

#[cfg_attr(windows, path = "pair_over_ssh/windows.rs")]
#[cfg_attr(not(windows), path = "pair_over_ssh/posix.rs")]
mod place;

pub use place::{waiting, Line};
pub use socket::{bridge, Waiting};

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
    let ended = talked(ssh, target, |link| {
        let mut ask = Asked {
            ask: &mut *ask,
            waits: link.waits(),
            shown: false,
            told: |_| {},
        };
        pairing::add(store, link, names, &mut ask).map_err(|why| Box::new((why, ())))
    });
    if let Ok(added) = &ended {
        if let Some(device) = added.devices.listed().find(|d| d.name == names.other) {
            let of = target.to_string();
            // The next sync there finds it out as well.
            let _ = store.lend(|store, _| met::found(store.connection(), device.key, &of));
        }
    }
    ended.map_err(|ended| Box::new(ended.0))
}

mod socket {
    use std::collections::VecDeque;
    use std::fs::{File, TryLockError};
    use std::io::{self, Read, Write};
    use std::net::Shutdown;
    use std::path::Path;
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use super::super::exchange::{Lend, Stopped};
    use super::super::pairing::{self, Added, Ask};
    use super::place::{Caller, Calls, Line as Stream, Place};
    use super::{Asked, Now};
    use crate::pyvalue::PyValue;
    use crate::sync::timed::{Patience, Timed};
    use crate::sync::wire::{self, WireError};

    fn lost(e: io::Error) -> Stopped {
        Stopped::Wire(WireError::Lost(e))
    }

    /// Lock the file that one who waits has locked. Whoever looks at it has it
    /// for a moment as well.
    pub(super) fn locked(file: &File) -> io::Result<()> {
        for _ in 0..20 {
            match file.try_lock() {
                Ok(()) => return Ok(()),
                Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
                Err(TryLockError::Error(e)) => return Err(e),
            }
        }
        let why = "it waits already, in another window";
        Err(io::Error::new(io::ErrorKind::AddrInUse, why))
    }

    /// Has somebody who waits locked `file`? It is let go of when that is
    /// closed.
    pub(super) fn is_locked(file: &File) -> bool {
        matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock))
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
        callers: VecDeque<Stream>,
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

        fn next(&self) -> Stream {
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
        fn turn_away(self: &Arc<Self>, caller: Stream, why: &'static str) {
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

        fn mind(self: &Arc<Self>, mut calls: Calls) {
            loop {
                let came = calls.next();
                let mut line = self.line();
                if line.closed {
                    return;
                }
                // Let in while nobody else can be, they stand as they came.
                let came = came.and_then(|came| came.map(Caller::let_in).transpose());
                match came {
                    Ok(None) => {}
                    Ok(Some(caller)) if line.asking || line.callers.len() == IN_LINE => {
                        let why = if line.asking { BUSY } else { FULL };
                        drop(line);
                        self.turn_away(caller, why);
                    }
                    Ok(Some(caller)) => {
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
    fn said_to(mut caller: Stream, why: &str) {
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
        place: Place,
    }

    impl Drop for Waiting {
        fn drop(&mut self) {
            self.door.line().closed = true;
            // Whoever minds the door hears one more, and sees that.
            let woken = self.place.wakes();
            if let Some(minds) = self.minds.take().filter(|_| woken) {
                let _ = minds.join();
            }
            self.door.line().callers.clear();
        }
    }

    impl Waiting {
        pub fn at(keys_dir: &Path, store_id: &str) -> io::Result<Waiting> {
            let (place, calls) = Place::taken(keys_dir, store_id)?;
            let mut waiting = Waiting {
                door: Arc::default(),
                minds: None,
                place,
            };
            let door = Arc::clone(&waiting.door);
            let minds = thread::Builder::new().spawn(move || door.mind(calls))?;
            waiting.minds = Some(minds);
            waiting.place.told()?;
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
                let line = |stream: &Stream| {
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

    /// Pass on what comes `from` the caller to the one that `waits`, and what
    /// that one says `to` the caller, until it is done.
    pub fn bridge(
        mut waits: Stream,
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
