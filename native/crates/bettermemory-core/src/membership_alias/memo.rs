//! The memos of `membership_alias.py` (108-169): one process-wide lock
//! (`_LOCK`) over `_PASSED`, `_HOLDS`, `_DECLARED`, `_SCANNED` and
//! `_FIRST`, each an
//! insertion-ordered map bounded at [`KEPT`] with the oldest evicted
//! (`OrderedDict` with `popitem(last=False)`). `_SCANNED` and `_FIRST`
//! hold one map per open store, keyed by the store's memo identity; the
//! outer map is bounded at [`KEPT`] stores too, the oldest evicted, and
//! [`forget`] drops a store's maps when it closes (the reference's weak
//! keys drop them when the store object is collected).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;
use std::sync::{LazyLock, Mutex, MutexGuard};

use super::KEPT;
use crate::caches;
use crate::pyvalue::PyStr;

/// What `_FIRST` keeps for a project: the `project_minted` row's
/// sequence number, the last sequence number read, the first checkout
/// row's remotes once found.
pub type Found = (Option<i64>, i64, Option<BTreeSet<PyStr>>);
/// `_DECLARED`'s key: the store id, P and Q.
pub(crate) type Pair = (PyStr, PyStr, PyStr);
/// `_FIRST`'s inner key: the store id and the project.
pub(crate) type FirstKey = (PyStr, PyStr);
/// `_SCANNED`'s inner key: P, Q and the clones' ids.
pub(crate) type ScanKey = (PyStr, PyStr, BTreeSet<PyStr>);
/// `_PASSED`'s key, a sighting's evidence: the store id, the checkout's
/// id, its project, the tenant, HEAD, the sorted remote keys and the
/// sorted alias keys.
pub type Seen = (
    PyStr,
    PyStr,
    PyStr,
    Option<PyStr>,
    Option<PyStr>,
    Vec<PyStr>,
    Vec<PyStr>,
);
/// `_HOLDS`'s key: the sighting's evidence as [`Seen`], then Q.
pub type HeldKey = (
    PyStr,
    PyStr,
    PyStr,
    Option<PyStr>,
    Option<PyStr>,
    Vec<PyStr>,
    Vec<PyStr>,
    PyStr,
);

/// An `OrderedDict`: insertion order, a key set again keeping its place.
pub(crate) struct Kept<K, V> {
    next: u64,
    at: HashMap<K, (u64, V)>,
    order: BTreeMap<u64, K>,
}

impl<K: Hash + Eq + Clone, V> Default for Kept<K, V> {
    fn default() -> Self {
        Kept {
            next: 0,
            at: HashMap::new(),
            order: BTreeMap::new(),
        }
    }
}

impl<K: Hash + Eq + Clone, V> Kept<K, V> {
    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        self.at.get(key).map(|(_, v)| v)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.at.len()
    }

    /// The keys, oldest first.
    pub(crate) fn keys(&self) -> Vec<K> {
        self.order.values().cloned().collect()
    }

    /// `memo[key] = value`: a new key goes last, a known one keeps its
    /// place.
    pub(crate) fn set(&mut self, key: K, value: V) {
        if let Some(slot) = self.at.get_mut(&key) {
            slot.1 = value;
            return;
        }
        self.order.insert(self.next, key.clone());
        self.at.insert(key, (self.next, value));
        self.next += 1;
    }

    /// `memo.pop(key, None)`.
    pub(crate) fn pop(&mut self, key: &K) -> Option<V> {
        let (n, v) = self.at.remove(key)?;
        self.order.remove(&n);
        Some(v)
    }

    /// `memo.pop(key, None); memo[key] = value`, then the oldest evicted
    /// past [`KEPT`].
    pub(crate) fn renew(&mut self, key: K, value: V) {
        self.pop(&key);
        self.set(key, value);
        self.trim();
    }

    /// `while len(memo) > _KEPT: memo.popitem(last=False)`.
    pub(crate) fn trim(&mut self) {
        while self.at.len() > KEPT {
            let Some((_, key)) = self.order.pop_first() else {
                break;
            };
            self.at.remove(&key);
        }
    }

    /// `memo.setdefault(key, default)`, bounded as [`Kept::trim`].
    fn entry(&mut self, key: K) -> &mut V
    where
        V: Default,
    {
        if !self.at.contains_key(&key) {
            self.set(key.clone(), V::default());
            self.trim();
        }
        &mut self.at.get_mut(&key).expect("set above").1
    }
}

/// The memos under `_LOCK`.
#[derive(Default)]
pub(crate) struct Memos {
    pub(crate) passed: Kept<Seen, ()>,
    pub(crate) holds: Kept<HeldKey, ()>,
    pub(crate) declared: Kept<Pair, ()>,
    pub(crate) first: Kept<u64, Kept<FirstKey, Found>>,
    pub(crate) scanned: Kept<u64, Kept<ScanKey, i64>>,
}

/// The key `_clear` is registered under with [`caches`].
pub const CLEAR_KEY: &str = "membership_alias._clear";

static MEMOS: LazyLock<Mutex<Memos>> = LazyLock::new(|| {
    caches::register(CLEAR_KEY, clear);
    Mutex::default()
});

/// The memos, under the lock. A panic elsewhere while it was held leaves
/// them as they were: each change is whole before the lock is let go.
pub(crate) fn lock() -> MutexGuard<'static, Memos> {
    MEMOS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `_kept(memo, key)`.
pub(crate) fn kept<K: Hash + Eq + Clone>(memo: &Kept<K, ()>, key: &K) -> bool {
    memo.get(key).is_some()
}

/// `_keep(memo, key)`.
pub(crate) fn keep<K: Hash + Eq + Clone>(memo: &mut Kept<K, ()>, key: K) {
    memo.set(key, ());
    memo.trim();
}

/// `_clear`, registered with [`caches`] on the memos' first use.
pub fn clear() {
    let mut m = lock();
    m.passed = Kept::default();
    m.holds = Kept::default();
    m.declared = Kept::default();
    m.first = Kept::default();
    m.scanned = Kept::default();
}

/// Drops the memos of the store whose memo identity is `memo_id`, as the
/// reference's weak keys drop them when the store object is collected.
#[allow(dead_code)]
pub(crate) fn forget(memo_id: u64) {
    lock().forget(memo_id);
}

impl Memos {
    fn forget(&mut self, memo_id: u64) {
        self.first.pop(&memo_id);
        self.scanned.pop(&memo_id);
    }
}

/// `_FIRST.setdefault(store, OrderedDict()).get(key, (None, 0, None))`.
pub(crate) fn first_read(memo_id: u64, key: &FirstKey) -> Found {
    let mut m = lock();
    m.first
        .entry(memo_id)
        .get(key)
        .cloned()
        .unwrap_or((None, 0, None))
}

/// `_FIRST`'s entry renewed: popped and put back last, bounded.
pub(crate) fn first_put(memo_id: u64, key: FirstKey, kept: Found) {
    lock().first.entry(memo_id).renew(key, kept);
}

/// `_SCANNED.get(store, OrderedDict()).get(key, 0)`.
pub(crate) fn scanned_read(memo_id: u64, key: &ScanKey) -> i64 {
    let m = lock();
    m.scanned
        .get(&memo_id)
        .and_then(|inner| inner.get(key))
        .copied()
        .unwrap_or(0)
}

/// `_SCANNED`'s entry renewed: popped and put back last, bounded.
pub(crate) fn scanned_put(memo_id: u64, key: ScanKey, read: i64) {
    lock().scanned.entry(memo_id).renew(key, read);
}

/// What `_FIRST` keeps for the store `memo_id` and the key, without
/// changing it (for tests).
pub fn first_kept(memo_id: u64, store_id: &[u32], pid: &[u32]) -> Option<Found> {
    let m = lock();
    let inner = m.first.get(&memo_id)?;
    inner.get(&(store_id.to_vec(), pid.to_vec())).cloned()
}

/// What `_SCANNED` keeps for the store `memo_id` and the key, without
/// changing it (for tests).
pub fn scanned_kept(memo_id: u64, pid: &[u32], q: &[u32], at: &BTreeSet<PyStr>) -> Option<i64> {
    let m = lock();
    let inner = m.scanned.get(&memo_id)?;
    inner.get(&(pid.to_vec(), q.to_vec(), at.clone())).copied()
}

/// Whether `_DECLARED` keeps the pair (for tests).
pub fn declared_kept(store_id: &[u32], pid: &[u32], q: &[u32]) -> bool {
    kept(
        &lock().declared,
        &(store_id.to_vec(), pid.to_vec(), q.to_vec()),
    )
}

/// The sightings `_PASSED` keeps, oldest first (for tests).
pub fn passed_keys() -> Vec<Seen> {
    lock().passed.keys()
}

/// The sightings and projects `_HOLDS` keeps, oldest first (for tests).
pub fn holds_keys() -> Vec<HeldKey> {
    lock().holds.keys()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_keeps_place_renew_moves_last_trim_evicts_oldest() {
        let mut k: Kept<u32, u32> = Kept::default();
        for i in 0..(KEPT as u32) {
            k.set(i, i);
        }
        k.set(0, 7);
        k.set(KEPT as u32, 0);
        k.trim();
        assert_eq!(k.len(), KEPT);
        assert!(k.get(&0).is_none(), "a key set again keeps its place");
        k.renew(1, 9);
        k.set(KEPT as u32 + 1, 0);
        k.trim();
        assert_eq!(k.get(&1), Some(&9), "a renewed key moves last");
        assert!(k.get(&2).is_none());
    }

    #[test]
    fn forget_and_the_bound_on_stores() {
        // A memo set of the test's own: the process's is shared.
        let mut m = Memos::default();
        let key = (vec![0x53], vec![0x50]);
        m.first.entry(1).renew(key.clone(), (Some(1), 1, None));
        m.scanned
            .entry(1)
            .renew((vec![1], vec![2], BTreeSet::new()), 3);
        m.forget(1);
        assert!(m.first.get(&1).is_none() && m.scanned.get(&1).is_none());
        for id in 2..=(KEPT as u64 + 2) {
            m.first.entry(id).renew(key.clone(), (None, 1, None));
        }
        assert_eq!(m.first.len(), KEPT);
        assert!(m.first.get(&2).is_none(), "the oldest store evicted");
        assert!(m.first.get(&3).is_some());
    }
}
