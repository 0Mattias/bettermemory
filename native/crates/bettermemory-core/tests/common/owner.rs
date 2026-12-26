//! One owner's devices, each a store of its own on this machine, and an
//! exchange between two of them with nothing in the way.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use bettermemory_core::json::{canonical_payload, loads};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::beside;
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::exchange::{run, Allowed, Broken, Part, Report};
use bettermemory_core::store::given;
use bettermemory_core::store::projects::{self, describe, Here};
use bettermemory_core::store::received::{Limits, Terms, Took};
use bettermemory_core::sync::device::PublicKey;
use bettermemory_core::sync::devices::Devices;
use bettermemory_core::unicode::cps;

use super::paired::{provider, unpaired, Paired};

pub const LIMITS: Limits = Limits {
    max_content_bytes: 2000,
    max_scopes: 8,
    // The clock of these stores stands still, so a day has no end.
    max_forgotten: 0,
};

/// What one device sends another.
#[derive(Clone, Default)]
pub struct Sent {
    pub forgets: Vec<PyValue>,
    pub memories: Vec<PyValue>,
    /// Who sends, and the projects and homes of these memories, where they have
    /// any.
    pub homes: Option<(PublicKey, Vec<PyValue>, PyValue)>,
}

/// `n` devices on one list, which the first started.
pub fn owner(name: &str, n: usize) -> Vec<Paired> {
    let mut stores: Vec<Paired> = (0..n).map(|i| unpaired(&format!("{name}-{i}"))).collect();
    let mut list = Devices::started(&stores[0].key, "d0").expect("a list");
    for (i, other) in stores.iter().enumerate().skip(1) {
        let name = format!("d{i}");
        list = list
            .with(&stores[0].key, &name, other.key.public())
            .expect("added");
    }
    for store in &mut stores {
        store
            .store
            .keep_devices(&mut provider(), &list, None)
            .expect("paired");
    }
    stores
}

impl Paired {
    /// Everything another device that has `heads` lacks.
    pub fn gives(&mut self, heads: &BTreeMap<String, String>) -> Sent {
        self.store
            .track_versions(&mut provider(), None)
            .expect("tracked");
        let conn = self.store.connection();
        let mine = beside::stands(conn).expect("heads");
        let lacking = mine
            .iter()
            .filter(|(id, head)| heads.get(*id) != Some(head));
        let ids: Vec<String> = lacking.map(|(id, _)| id.clone()).collect();
        let own = self.key.public();
        let of = describe(conn, own, &ids, false).expect("described");
        let homes = match (&of.projects, &of.homes) {
            (PyValue::List(projects), PyValue::Dict(homes)) if !homes.is_empty() => {
                Some((own, projects.clone(), of.homes.clone()))
            }
            _ => None,
        };
        Sent {
            homes,
            forgets: given::forgets(conn)
                .expect("forgets")
                .into_values()
                .collect(),
            memories: ids
                .iter()
                .filter_map(|id| given::memory(conn, id).expect("read"))
                .collect(),
        }
    }

    /// The version each memory stands at, with the hash of what stands
    /// beside it where something does.
    pub fn heads(&self) -> BTreeMap<String, String> {
        beside::stands(self.store.connection()).expect("heads")
    }

    /// Take `sent`, as text went over a wire, and say what became of each
    /// memory by its id.
    pub fn takes(&mut self, sent: &Sent) -> BTreeMap<String, Took> {
        let wire = |rows: &[PyValue]| -> Vec<PyValue> {
            rows.iter()
                .map(|row| loads(&cps(&canonical_payload(row).expect("json"))).expect("json"))
                .collect()
        };
        let (forgotten, _) = self
            .store
            .take_forgets(
                &mut provider(),
                &wire(&sent.forgets),
                Terms::of(LIMITS, Some("sync")),
            )
            .expect("forgets");
        assert_eq!(forgotten.refused, Vec::<String>::new());
        assert!(forgotten.cleared);
        let memories = wire(&sent.memories);
        let here = Here::default();
        let homes = sent.homes.as_ref();
        let terms = Terms {
            from: homes.map(|(from, _, _)| *from),
            projects: homes.map(|(_, projects, homes)| projects::Sent {
                projects,
                homes,
                from: "it",
                here: &here,
            }),
            ..Terms::of(LIMITS, Some("sync"))
        };
        let (took, _) = self
            .store
            .take_memories(&mut provider(), &memories, terms)
            .expect("memories");
        assert!(took.cleared);
        memories
            .iter()
            .map(|m| match m.get("memory_id") {
                Some(PyValue::Str(id)) => id.iter().filter_map(|c| char::from_u32(*c)).collect(),
                _ => String::new(),
            })
            .zip(took.memories)
            .collect()
    }

    /// Every memory as it travels, by id.
    pub fn all(&mut self) -> BTreeMap<String, String> {
        let conn = self.store.connection();
        given::heads(conn)
            .expect("heads")
            .keys()
            .filter_map(|id| {
                let sent = given::memory(conn, id).expect("read")?;
                let content = sent.get("content").expect("content");
                Some((id.clone(), canonical_payload(content).expect("json")))
            })
            .collect()
    }

    pub fn forgotten(&self) -> BTreeSet<String> {
        given::forgets(self.store.connection())
            .expect("forgets")
            .into_keys()
            .collect()
    }

    /// How often `word` stands in the bytes of the store's files.
    pub fn holds(&self, word: &str) -> usize {
        std::fs::read_dir(&self.c)
            .expect("the store's folder")
            .map(|e| e.expect("an entry").path())
            .filter(|p| p.is_file())
            .map(|p| {
                let bytes = std::fs::read(&p).expect("read");
                let of = word.as_bytes();
                bytes.windows(of.len()).filter(|w| *w == of).count()
            })
            .sum()
    }
}

/// Send what `from` has to `to`, and say what became of each memory.
pub fn send(from: &mut Paired, to: &mut Paired) -> BTreeMap<String, Took> {
    let sent = from.gives(&to.heads());
    to.takes(&sent)
}

/// Two of `devices`, to exchange between.
pub fn two(devices: &mut [Paired], a: usize, b: usize) -> (&mut Paired, &mut Paired) {
    assert!(a < b);
    let (left, right) = devices.split_at_mut(b);
    (&mut left[a], &mut right[0])
}

/// Both ways at once: each sends what it had before the other's arrived.
pub fn exchange(devices: &mut [Paired], a: usize, b: usize) {
    let (a, b) = two(devices, a, b);
    // Forgets go first in both directions.
    let (from_a, from_b) = (a.gives(&b.heads()), b.gives(&a.heads()));
    let only = |sent: &Sent| Sent {
        forgets: sent.forgets.clone(),
        ..Sent::default()
    };
    a.takes(&only(&from_b));
    b.takes(&only(&from_a));
    // Again where one of them had to keep a text of its own beside a memory,
    // and the other had that copy already, and where each said for itself how
    // a memory is filed that both had filed.
    for _ in 0..3 {
        let (from_a, from_b) = (a.gives(&b.heads()), b.gives(&a.heads()));
        a.takes(&from_b);
        b.takes(&from_a);
        if a.heads() == b.heads() {
            break;
        }
    }
}

/// One end of a line between two devices on this machine. It breaks after
/// it has carried as many bytes as it is given.
pub struct End {
    to: Sender<Vec<u8>>,
    from: Receiver<Vec<u8>>,
    waiting: Vec<u8>,
    left: Arc<AtomicUsize>,
    /// All that this end wrote.
    pub wrote: Vec<u8>,
}

/// Both ends of a line that breaks after `bytes`, whoever wrote them.
pub fn line(bytes: usize) -> (End, End) {
    let left = Arc::new(AtomicUsize::new(bytes));
    let ((to_b, from_a), (to_a, from_b)) = (channel(), channel());
    let end = |to, from| End {
        to,
        from,
        waiting: Vec::new(),
        left: left.clone(),
        wrote: Vec::new(),
    };
    (end(to_b, from_b), end(to_a, from_a))
}

impl Write for End {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let left = self.left.load(Ordering::SeqCst);
        let n = bytes.len().min(left);
        if n == 0 && !bytes.is_empty() {
            // What is on its way arrives, and then nothing does.
            self.to = channel().0;
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.left.store(left - n, Ordering::SeqCst);
        self.wrote.extend(&bytes[..n]);
        self.to
            .send(bytes[..n].to_vec())
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for End {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if self.waiting.is_empty() {
            let Ok(bytes) = self.from.recv() else {
                return Ok(0);
            };
            self.waiting = bytes;
        }
        let n = into.len().min(self.waiting.len());
        into[..n].copy_from_slice(&self.waiting[..n]);
        self.waiting.drain(..n);
        Ok(n)
    }
}

pub type Ended = Result<Report, Box<Broken>>;

/// `a` calls `b` over a line that breaks after `bytes`: how it ended on
/// each, and what each wrote.
pub fn sync_over(a: &mut Paired, b: &mut Paired, bytes: usize) -> [(Ended, Vec<u8>); 2] {
    in_batches(a, b, bytes, 1024 * 1024)
}

/// [`sync_over`] with messages of about `batch` bytes.
pub fn in_batches(
    a: &mut Paired,
    b: &mut Paired,
    bytes: usize,
    batch: usize,
) -> [(Ended, Vec<u8>); 2] {
    under(a, b, bytes, batch, [LIMITS; 2])
}

/// [`in_batches`], each of the two with limits of its own.
pub fn under(
    a: &mut Paired,
    b: &mut Paired,
    bytes: usize,
    batch: usize,
    limits: [Limits; 2],
) -> [(Ended, Vec<u8>); 2] {
    let (mut one, mut other) = line(bytes);
    std::thread::scope(|scope| {
        let answers = scope.spawn(move || {
            let mut clock = provider();
            let store = &mut (&mut b.store, &mut clock as &mut dyn Provider);
            let nobody = Allowed::default();
            let part = Part::Answerer;
            let ended = run(store, &mut other, limits[1], part, &nobody, batch);
            (ended, std::mem::take(&mut other.wrote))
        });
        let mut clock = provider();
        let store = &mut (&mut a.store, &mut clock as &mut dyn Provider);
        let nobody = Allowed::default();
        let ended = run(store, &mut one, limits[0], Part::Caller, &nobody, batch);
        let wrote = std::mem::take(&mut one.wrote);
        // The other end hears that this one is gone.
        drop(one);
        [(ended, wrote), answers.join().expect("it answers")]
    })
}

/// `a` calls `b`, and it goes well.
pub fn sync(devices: &mut [Paired], a: usize, b: usize) -> [Report; 2] {
    let (left, right) = two(devices, a.min(b), a.max(b));
    let (caller, answerer) = if a < b { (left, right) } else { (right, left) };
    sync_over(caller, answerer, usize::MAX).map(|(ended, _)| ended.expect("it ends well"))
}
