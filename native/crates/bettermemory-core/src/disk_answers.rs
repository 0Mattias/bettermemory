//! `disk_answers.py`: whether the disk that holds a path says anything
//! about it, waited on for a moment. A stat below a network mount whose
//! server went away blocks for as long as the mount was told to wait, and
//! the search that made it with it.
//!
//! A path outside the folders that answered a moment ago is looked at on a
//! thread of its own, one folder after the other from the top. Where that
//! takes longer than the wait, the folder it stands at is known to be
//! silent, and nothing below it is asked again while the look still waits
//! there. The look ends when the disk answers, and the silence with it.
//!
//! The reference keeps its looks on `location_reads`' board, so that two
//! callers of one path share one; here each has its own, and the answers
//! are the same.

use std::collections::HashMap;
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// `NOT_READABLE`: the disk refused to say.
pub const NOT_READABLE: &str = "not_readable";
/// `NO_ANSWER`: the disk said nothing.
pub const NO_ANSWER: &str = "no_answer";
/// `WAIT_SECONDS`.
pub const WAIT: Duration = Duration::from_secs(1);
/// `_ANSWERED_SECONDS`.
const ANSWERED: Duration = Duration::from_secs(5);
/// `_ANSWERED_FOLDERS`.
const ANSWERED_FOLDERS: usize = 1024;

/// `os.stat(path)`, as far as whether it raised.
type Stat = dyn Fn(&[u8]) -> bool + Send + Sync;

#[derive(Default)]
struct State {
    answered: HashMap<Vec<u8>, Instant>,
    /// The looks still waiting, by the folder each stands at.
    silent: HashMap<Vec<u8>, u64>,
    looks: u64,
}

/// One process's memory of what answers. Clones share it.
#[derive(Clone)]
pub struct Disks {
    state: Arc<Mutex<State>>,
    stat: Arc<Stat>,
    wait: Duration,
}

/// The folder a look stands at, empty when it ended.
type Look = Arc<Mutex<Vec<u8>>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `os.path.dirname(path)`.
fn dirname(path: &[u8]) -> &[u8] {
    let head = &path[..path.iter().rposition(|&b| b == b'/').map_or(0, |i| i + 1)];
    match head.iter().rposition(|&b| b != b'/') {
        Some(end) => &head[..=end],
        None => head,
    }
}

/// `_with_folders(path)`: `path` and every folder above it, the top first.
fn with_folders(path: &[u8]) -> Vec<&[u8]> {
    let mut out = vec![path];
    let mut at = path;
    loop {
        let above = dirname(at);
        if above.is_empty() || above == at {
            out.reverse();
            return out;
        }
        out.push(above);
        at = above;
    }
}

impl State {
    fn has_answered(&self, folder: &[u8], now: Instant) -> bool {
        self.answered
            .get(folder)
            .is_some_and(|&at| now.duration_since(at) < ANSWERED)
    }
}

impl Disks {
    pub fn new(stat: Arc<Stat>, wait: Duration) -> Disks {
        Disks {
            state: Arc::default(),
            stat,
            wait,
        }
    }

    /// `answers(path)`. A path that is not absolute is not asked for.
    pub fn answers(&self, path: &[u8]) -> bool {
        if path.first() != Some(&b'/') {
            return true;
        }
        let now = Instant::now();
        let (steps, number) = {
            let mut state = lock(&self.state);
            let name = &path[path.iter().rposition(|&b| b == b'/').map_or(0, |i| i + 1)..];
            // A file is no mount: its folder's answer is the file's.
            if state.silent.is_empty()
                && state.has_answered(dirname(path), now)
                && (name.contains(&b'.') || state.has_answered(path, now))
            {
                return true;
            }
            let steps = with_folders(path);
            if steps
                .iter()
                .any(|folder| state.silent.contains_key(*folder))
            {
                return false;
            }
            let steps: Vec<Vec<u8>> = steps
                .into_iter()
                .filter(|folder| !state.has_answered(folder, now))
                .map(<[u8]>::to_vec)
                .collect();
            if steps.is_empty() {
                return true;
            }
            state.looks += 1;
            (steps, state.looks)
        };
        let look = Look::default();
        let (done, answered) = channel();
        let (disks, walked) = (self.clone(), Arc::clone(&look));
        let started = std::thread::Builder::new()
            .name("bettermemory-probe".into())
            .spawn(move || {
                disks.walk(&steps, number, &walked);
                // The caller may have gone on without this look.
                let _ = done.send(());
            });
        if started.is_err() {
            return true;
        }
        if answered.recv_timeout(self.wait) != Err(RecvTimeoutError::Timeout) {
            return true;
        }
        let mut state = lock(&self.state);
        let at = lock(&look);
        if !at.is_empty() {
            state.silent.insert(at.clone(), number);
        }
        false
    }

    /// `_walk(steps, look)`: each folder asked in turn, to the first that
    /// raises.
    fn walk(&self, steps: &[Vec<u8>], number: u64, look: &Look) {
        for folder in steps {
            self.step(folder, number, look);
            if !(self.stat)(folder) {
                break;
            }
            let mut state = lock(&self.state);
            if state.answered.len() >= ANSWERED_FOLDERS {
                state.answered.clear();
            }
            state.answered.insert(folder.clone(), Instant::now());
        }
        self.step(b"", number, look);
    }

    /// The look `number` leaves the folder it stood at, which so answered,
    /// for `folder`.
    fn step(&self, folder: &[u8], number: u64, look: &Look) {
        let mut state = lock(&self.state);
        let mut at = lock(look);
        if state.silent.get(&*at) == Some(&number) {
            state.silent.remove(&*at);
        }
        at.clear();
        at.extend_from_slice(folder);
    }
}

/// [`Disks::answers`] of this machine's disks, for `StdFs`.
pub fn answers(path: &[u8]) -> bool {
    static MACHINE: OnceLock<Disks> = OnceLock::new();
    let machine = MACHINE.get_or_init(|| {
        let stat = |path: &[u8]| crate::fsdata::Fs::stat(&crate::fsdata::StdFs, path).is_ok();
        Disks::new(Arc::new(stat), WAIT)
    });
    machine.answers(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Condvar;

    type Gate = Arc<(Mutex<bool>, Condvar)>;

    /// Disks of which `/nas` says nothing until the gate opens.
    fn disks() -> (Disks, Gate, Arc<Mutex<Vec<String>>>) {
        let gate: Gate = Arc::default();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let (held, said) = (Arc::clone(&gate), Arc::clone(&asked));
        let stat = move |path: &[u8]| {
            if path.starts_with(b"/nas") {
                lock(&said).push(String::from_utf8_lossy(path).into_owned());
                let open = lock(&held.0);
                drop(held.1.wait_while(open, |open| !*open));
            }
            path != b"/gone"
        };
        let disks = Disks::new(Arc::new(stat), Duration::from_millis(100));
        (disks, gate, asked)
    }

    #[test]
    fn a_silent_folder_is_asked_once_until_it_answers() {
        let (disks, gate, asked) = disks();
        assert!(!disks.answers(b"/nas/films/a.mkv"));
        assert!(!disks.answers(b"/nas/films/b.mkv"));
        assert!(!disks.answers(b"/nas"));
        assert_eq!(*lock(&asked), ["/nas"]);
        assert!(disks.answers(b"/home/me/x.py"));
        *lock(&gate.0) = true;
        gate.1.notify_all();
        let late = Instant::now() + Duration::from_secs(10);
        while !disks.answers(b"/nas/films/b.mkv") {
            assert!(Instant::now() < late, "the answer was never read");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn what_is_not_there_has_answered() {
        let (disks, _, _) = disks();
        assert!(disks.answers(b"/gone/a.py"));
        assert!(disks.answers(b"relative/a.py"));
    }

    #[test]
    fn folders_are_listed_from_the_top() {
        let want: [&[u8]; 4] = [b"/", b"/a", b"/a/b", b"/a/b/c.py"];
        assert_eq!(with_folders(b"/a/b/c.py"), want);
        assert_eq!(with_folders(b"/"), [b"/"]);
    }
}
