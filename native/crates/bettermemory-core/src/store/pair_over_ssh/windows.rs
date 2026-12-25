//! Where a device waits to be added on Windows: a port of this machine alone.
//!
//! Any user of the machine can call there, and can listen on a port that
//! somebody has left. So the note beside the keys, a directory that only its
//! user gets into, has a secret as well, and each side shows that it knows
//! it, in an HMAC with a label of its own over a random number of the
//! caller's. The caller goes first. Whoever does not know the secret is hung
//! up on without a word, and is told to nobody.

use std::collections::{HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use super::socket::{is_locked, locked};
use crate::lexicon::hex;
use crate::log::hmac_sha256;

/// The line between one that waits and one that calls.
pub type Line = TcpStream;

type Secret = Zeroizing<[u8; 32]>;

const OF_THE_CALLER: &[u8] = b"bettermemory join: the caller\n";
const OF_THE_LISTENER: &[u8] = b"bettermemory join: the listener\n";

/// A random number and the HMAC over it.
const PROOF: usize = 64;

/// How long one who calls has to show that it knows the secret, and how long
/// it waits to be shown the same.
const TO_PROVE: Duration = Duration::from_secs(2);
const TO_ANSWER: Duration = Duration::from_secs(5);

/// How many can be at it. One more, and the first of them is hung up on: who
/// knows the secret shows it at once.
const UNPROVEN: usize = 32;

/// How often those are looked at.
const A_LOOK: Duration = Duration::from_millis(5);

/// The file that says where the store with `store_id` waits to be added, and
/// the one that whoever waits has locked: a file that is locked cannot be read
/// here.
fn notes(keys_dir: &Path, store_id: &str) -> [PathBuf; 2] {
    ["join", "join.lock"].map(|of| keys_dir.join(format!("{store_id}.{of}")))
}

fn random() -> io::Result<Secret> {
    let mut random = Zeroizing::new([0; 32]);
    getrandom::fill(&mut *random).map_err(io::Error::other)?;
    Ok(random)
}

fn port(port: u16) -> SocketAddr {
    (Ipv4Addr::LOCALHOST, port).into()
}

/// The place of one that waits, given up with this.
pub(super) struct Place {
    port: u16,
    secret: Secret,
    note: File,
    _lock: File,
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = self.note.set_len(0);
    }
}

impl Place {
    /// Take the place of the store with `store_id`, and hear who calls there.
    pub(super) fn taken(keys_dir: &Path, store_id: &str) -> io::Result<(Place, Calls)> {
        let open = |path| {
            let mut how = File::options();
            how.create(true).truncate(false).read(true).write(true);
            how.open(path)
        };
        let [note, lock] = notes(keys_dir, store_id);
        let lock = open(lock)?;
        locked(&lock)?;
        let note = open(note)?;
        // What one left that was killed.
        note.set_len(0)?;
        let listener = TcpListener::bind(port(0))?;
        let place = Place {
            port: listener.local_addr()?.port(),
            secret: random()?,
            note,
            _lock: lock,
        };
        let calls = Calls {
            listener,
            secret: place.secret.clone(),
            unproven: VecDeque::new(),
            heard: HashSet::new(),
        };
        Ok((place, calls))
    }

    /// Say in the note where it is, and the secret.
    pub(super) fn told(&mut self) -> io::Result<()> {
        self.note.set_len(0)?;
        self.note.rewind()?;
        let secret = Zeroizing::new(hex(&*self.secret));
        let note = Zeroizing::new(format!("{} {}\n", self.port, *secret));
        self.note.write_all(note.as_bytes())
    }

    /// Call here, for whoever hears the calls to look up. Was that heard?
    pub(super) fn wakes(&self) -> bool {
        TcpStream::connect(port(self.port)).is_ok()
    }
}

/// One who has not shown yet that it knows the secret, and what it said.
struct Unproven {
    line: TcpStream,
    said: Vec<u8>,
    until: Instant,
}

/// Those who call.
pub(super) struct Calls {
    listener: TcpListener,
    secret: Secret,
    unproven: VecDeque<Unproven>,
    /// The random numbers of those who came in. What one has said lets nobody
    /// else in.
    heard: HashSet<[u8; 32]>,
}

impl Calls {
    /// The next one who knows the secret. None where somebody called and is
    /// yet to show it.
    pub(super) fn next(&mut self) -> io::Result<Option<Caller>> {
        // Where there is nobody to look at, it waits for the next one.
        self.listener.set_nonblocking(!self.unproven.is_empty())?;
        match self.listener.accept() {
            Ok((line, _)) => {
                line.set_nonblocking(true)?;
                if self.unproven.len() == UNPROVEN {
                    self.unproven.pop_front();
                }
                self.unproven.push_back(Unproven {
                    line,
                    said: Vec::new(),
                    until: Instant::now() + TO_PROVE,
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(A_LOOK),
            // One that hung up before it was heard.
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
            Err(e) => return Err(e),
        }
        let mut at = 0;
        while let Some(one) = self.unproven.get_mut(at) {
            match one.hears() {
                Ok(false) => at += 1,
                Err(_) => drop(self.unproven.remove(at)),
                Ok(true) => {
                    let one = self.unproven.remove(at);
                    if let Some(caller) = one.and_then(|one| self.proven(one)) {
                        return Ok(Some(caller));
                    }
                }
            }
        }
        Ok(None)
    }

    fn proven(&mut self, one: Unproven) -> Option<Caller> {
        let (number, shown) = one.said.split_at(32);
        let is = hmac_sha256(&*self.secret, &[OF_THE_CALLER, number]);
        if !bool::from(is.as_slice().ct_eq(shown)) || !self.heard.insert(number.try_into().ok()?) {
            return None;
        }
        Some(Caller {
            line: one.line,
            answer: hmac_sha256(&*self.secret, &[OF_THE_LISTENER, number]),
        })
    }
}

impl Unproven {
    /// Take what has come. Is that all it has to say? An error where it is
    /// gone, or its time is up.
    fn hears(&mut self) -> io::Result<bool> {
        let mut some = [0; PROOF];
        while self.said.len() < PROOF {
            match self.line.read(&mut some[self.said.len()..]) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    let at = self.said.len();
                    self.said.extend_from_slice(&some[at..at + n]);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() != io::ErrorKind::WouldBlock => return Err(e),
                Err(_) if Instant::now() > self.until => {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                Err(_) => return Ok(false),
            }
        }
        Ok(true)
    }
}

/// One who calls and knows the secret.
pub(super) struct Caller {
    line: TcpStream,
    answer: [u8; 32],
}

impl Caller {
    /// Show it that this one knows the secret too. The line has carried
    /// nothing yet, so it takes that at once.
    pub(super) fn let_in(mut self) -> io::Result<Line> {
        self.line.set_nonblocking(false)?;
        self.line.set_nodelay(true)?;
        self.line.set_write_timeout(Some(TO_PROVE))?;
        self.line.write_all(&self.answer)?;
        self.line.set_write_timeout(None)?;
        Ok(self.line)
    }
}

/// The line to the one that waits for this store to be added, if one does.
pub fn waiting(keys_dir: &Path, store_id: &str) -> Option<Line> {
    let [note, lock] = notes(keys_dir, store_id);
    if !is_locked(&File::open(lock).ok()?) {
        return None;
    }
    let note = Zeroizing::new(fs::read_to_string(note).ok()?);
    let (at, secret) = note.strip_suffix('\n')?.split_once(' ')?;
    calls(port(at.parse().ok()?), &unhex(secret)?).ok()
}

/// Call the one that waits at `at`, if that is who knows `secret`.
fn calls(at: SocketAddr, secret: &Secret) -> io::Result<Line> {
    let mut line = TcpStream::connect_timeout(&at, TO_ANSWER)?;
    line.set_nodelay(true)?;
    let number = random()?;
    let shown = hmac_sha256(&**secret, &[OF_THE_CALLER, &*number]);
    line.set_write_timeout(Some(TO_ANSWER))?;
    line.write_all(&[*number, shown].concat())?;
    let until = Instant::now() + TO_ANSWER;
    let (mut answer, mut at) = ([0; 32], 0);
    while at < answer.len() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        line.set_read_timeout(Some(left))?;
        at += match line.read(&mut answer[at..])? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            n => n,
        };
    }
    let is = hmac_sha256(&**secret, &[OF_THE_LISTENER, &*number]);
    if !bool::from(is.ct_eq(&answer)) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    line.set_write_timeout(None)?;
    line.set_read_timeout(None)?;
    Ok(line)
}

fn unhex(text: &str) -> Option<Secret> {
    let mut out = Zeroizing::new([0; 32]);
    let digits = text.as_bytes();
    if digits.len() != 2 * out.len() {
        return None;
    }
    for (byte, two) in out.iter_mut().zip(digits.chunks(2)) {
        let of = |digit: u8| char::from(digit).to_digit(16);
        *byte = u8::try_from(of(two[0])? << 4 | of(two[1])?).ok()?;
    }
    Some(out)
}
