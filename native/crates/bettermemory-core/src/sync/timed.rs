//! A stream that gives up: what an exchange reads from and writes to, with
//! a limit on how long the other device may be silent and on the whole.
//!
//! A pipe cannot be read with a time limit on every system this runs on, so
//! a thread does the reading and another the writing, and the exchange waits
//! for them no longer than it may. A thread that is stuck in a read or a
//! write is left behind; it ends when its pipe closes, which whoever opened
//! the pipe sees to ([`super::ssh::Link`] kills the program at its other
//! end, and `sync answer` ends its process).

use std::fmt;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// The most bytes that go over in one read, and in one write. A long message
/// goes in many, so a slow line is not a silent one. A write is over when all
/// of it was taken, so it is the smaller: with 4 KiB, a line that carries 35
/// bytes a second is not given up in the 2 minutes of [`Patience`].
const PIECE: usize = 64 * 1024;
const WRITTEN: usize = 4 * 1024;

/// How many pieces wait to be read. Past it the other side has to wait.
const WAITING: usize = 4;

/// The slowest line that is not taken for a silent one, in bytes a second.
/// What was written here can still be on its way: `ssh` takes a megabyte at
/// once and sends it on as fast as the line goes, and the other device has
/// nothing to say before it has all of it.
const SLOWEST: usize = 1024;

/// How long the other device is waited for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Patience {
    /// With no byte going either way. It has to be longer than a device
    /// takes to do what one message asks, and to wait for its store. A
    /// second more is waited for each [`SLOWEST`] bytes that were sent since
    /// something came.
    pub silence: Duration,
    /// For everything, however busy the line is.
    pub whole: Duration,
}

impl Default for Patience {
    fn default() -> Patience {
        Patience {
            silence: Duration::from_secs(120),
            whole: Duration::from_secs(60 * 60),
        }
    }
}

/// Which limit was reached, and how long it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeUp {
    Silence(Duration),
    Whole(Duration),
}

impl TimeUp {
    /// The limit `error` tells of, if it tells of one.
    pub fn of(error: &io::Error) -> Option<TimeUp> {
        error.get_ref()?.downcast_ref().copied()
    }
}

impl fmt::Display for TimeUp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TimeUp::Silence(of) => {
                write!(f, "the other device was silent for {}", spelled(*of))
            }
            TimeUp::Whole(of) => write!(f, "it took longer than {}", spelled(*of)),
        }
    }
}

impl std::error::Error for TimeUp {}

fn spelled(time: Duration) -> String {
    match time.as_secs() {
        s if s >= 120 && s % 60 == 0 => format!("{} minutes", s / 60),
        1 => "1 second".to_owned(),
        0 => format!("{} milliseconds", time.as_millis()),
        s => format!("{s} seconds"),
    }
}

/// The [`Patience`] of a line, which can change while the line is in use: a
/// person takes longer to answer than a program.
#[derive(Clone, Debug)]
pub struct Waits(Arc<[AtomicU64; 2]>);

impl Waits {
    fn of(patience: Patience) -> Waits {
        let waits = Waits(Arc::default());
        waits.set(patience);
        waits
    }

    pub fn set(&self, Patience { silence, whole }: Patience) {
        for (at, time) in self.0.iter().zip([silence, whole]) {
            let ms = u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
            at.store(ms, Ordering::Relaxed);
        }
    }

    fn get(&self) -> Patience {
        let [silence, whole] = &*self.0;
        let time = |at: &AtomicU64| Duration::from_millis(at.load(Ordering::Relaxed));
        Patience {
            silence: time(silence),
            whole: time(whole),
        }
    }
}

/// The two ends of a line to another device, as one stream.
pub struct Timed {
    from: Receiver<io::Result<Vec<u8>>>,
    /// What came and was not read yet.
    waiting: Vec<u8>,
    at: usize,
    to: Option<SyncSender<Vec<u8>>>,
    /// Says of each piece whether it was written.
    written: Receiver<io::Result<()>>,
    waits: Waits,
    started: Instant,
    heard: bool,
    /// How many bytes were written since something came.
    unanswered: usize,
}

impl Timed {
    /// Read `from` and write `to`, from now on for as long as `patience`
    /// says.
    pub fn over(
        from: impl Read + Send + 'static,
        to: impl Write + Send + 'static,
        patience: Patience,
    ) -> io::Result<Timed> {
        let (piece, from_there) = sync_channel(WAITING);
        let (to_there, pieces) = sync_channel(1);
        let (done, written) = sync_channel(1);
        thread::Builder::new().spawn(move || read_all(from, &piece))?;
        thread::Builder::new().spawn(move || write_all(to, &pieces, &done))?;
        Ok(Timed {
            from: from_there,
            waiting: Vec::new(),
            at: 0,
            to: Some(to_there),
            written,
            waits: Waits::of(patience),
            started: Instant::now(),
            heard: false,
            unanswered: 0,
        })
    }

    /// What says how long it waits.
    pub fn waits(&self) -> Waits {
        self.waits.clone()
    }

    /// Did anything at all come?
    pub fn heard(&self) -> bool {
        self.heard
    }

    /// Close the writing half, by which the other side sees that this one
    /// is done.
    pub fn hang_up(&mut self) {
        self.to = None;
    }

    /// How long to wait now, for no longer than `silence`, and what it means when that is over.
    fn left(&self, silence: Duration) -> io::Result<(Duration, TimeUp)> {
        let whole = self.waits.get().whole;
        let left = whole.saturating_sub(self.started.elapsed());
        if left.is_zero() {
            // Also where there is something to read: a device that never
            // stops talking has a limit too.
            Err(up(TimeUp::Whole(whole)))
        } else if left < silence {
            Ok((left, TimeUp::Whole(whole)))
        } else {
            Ok((silence, TimeUp::Silence(silence)))
        }
    }
}

fn read_all(mut from: impl Read, piece: &SyncSender<io::Result<Vec<u8>>>) {
    let mut buffer = vec![0; PIECE];
    loop {
        let read = match from.read(&mut buffer) {
            Ok(0) => return,
            Ok(n) => Ok(buffer[..n].to_vec()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => Err(e),
        };
        let ends = read.is_err();
        // Nobody reads any more: the exchange is over.
        if piece.send(read).is_err() || ends {
            return;
        }
    }
}

fn write_all(mut to: impl Write, pieces: &Receiver<Vec<u8>>, done: &SyncSender<io::Result<()>>) {
    for piece in pieces {
        let wrote = to.write_all(&piece).and_then(|()| to.flush());
        let ends = wrote.is_err();
        if done.send(wrote).is_err() || ends {
            return;
        }
    }
}

fn up(limit: TimeUp) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, limit)
}

impl Read for Timed {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if self.at == self.waiting.len() {
            let under_way = Duration::from_secs((self.unanswered / SLOWEST) as u64);
            let (wait, limit) = self.left(self.waits.get().silence + under_way)?;
            self.waiting = match self.from.recv_timeout(wait) {
                Ok(piece) => piece?,
                Err(RecvTimeoutError::Disconnected) => return Ok(0),
                Err(RecvTimeoutError::Timeout) => return Err(up(limit)),
            };
            self.at = 0;
            self.heard = true;
            self.unanswered = 0;
        }
        let n = into.len().min(self.waiting.len() - self.at);
        into[..n].copy_from_slice(&self.waiting[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

impl Write for Timed {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let piece = &bytes[..bytes.len().min(WRITTEN)];
        let gone = || io::Error::from(io::ErrorKind::BrokenPipe);
        let to = self.to.as_ref().ok_or_else(gone)?;
        // The writer holds none: each write waits until it is done, and one
        // that failed or was given up on is the last.
        to.try_send(piece.to_vec()).map_err(|_| gone())?;
        let (wait, limit) = self.left(self.waits.get().silence)?;
        let wrote = match self.written.recv_timeout(wait) {
            Ok(wrote) => wrote,
            Err(RecvTimeoutError::Disconnected) => Err(gone()),
            Err(RecvTimeoutError::Timeout) => Err(up(limit)),
        };
        if wrote.is_err() {
            self.hang_up();
        }
        self.unanswered += piece.len();
        wrote.map(|()| piece.len())
    }

    /// Each piece was flushed when it was written.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
