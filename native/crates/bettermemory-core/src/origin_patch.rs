//! `origin_patch.py` whole (see the README's "A claim-drift window's patch
//! over the local commits"):
//!
//! - [`MAX_PATCH_STREAM_BYTES`] and [`too_large`] (reference lines
//!   100-250): whether the blobs a window's patch reads, as the clone holds
//!   them, sum past the bound, kept per process under the head and the
//!   history's guard (`_READ`, [`read_key`]);
//! - [`local_patch_window`] (272-318): the patch over the commits whose
//!   blobs are local, and what the trees say of the rest, as
//!   `verify::weak::PatchWindow`;
//! - [`listed`] (321-350): the window's changes ([`changes`], `git log
//!   --raw`) and the blobs among them the clone holds ([`held`], `git
//!   cat-file --batch-check`), kept per process under the common
//!   directory and the stamps of what decides them (`_MEMO`,
//!   [`memo_key`]).
//!
//! Git runs through [`OriginRunner`]; the root, where no caller gives
//! one, is `origin_reach::repo_toplevel`'s; the files the two keys read
//! come through [`KeyReads`] ([`HostKeys`] over the ported readers, or a
//! script); the two tables are a [`Memo`], [`patch_memo`] for the
//! process.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use crate::caches;
use crate::claims::COMMIT_MARK;
use crate::fsdata::{Flavour, Fs};
use crate::gitconfig::legacy::Stamp;
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::discovery::Rule;
use crate::gitfile_rule::follow::Records;
use crate::gitfile_rule::hostpath;
use crate::githead::discovery::{stamp, Env as HeadEnv, Host, Owners};
use crate::githead::RefFs;
use crate::gitsystem::record::surrogateescape;
use crate::origin_dates::is_full_commit_sha;
use crate::origin_git::{self, OriginRunner, Output};
use crate::origin_gitfiles::attrs::gitdir_at_root;
use crate::origin_gitfiles::unquote_c_path;
use crate::origin_history::{
    history_guard, located_key, log_stdin, Guard, HistoryEnv, Key, AS_STORED_DIFF, AS_STORED_PATHS,
};
use crate::origin_pathspecs::commit_patch_stream;
use crate::origin_reach::{self, repo_toplevel, Reads};
use crate::pyvalue::{int_from_str, PyStr, PyValue};
use crate::response_write::{fsencode_as, FsEncoding};
use crate::unicode::{cps, is_digit, is_space, lower};
use crate::verify::weak::{PatchWindow, Set, MAX_PATCH_STREAM_COMMITS};

/// `MAX_PATCH_STREAM_BYTES`: the most bytes of blob one patch reads.
pub const MAX_PATCH_STREAM_BYTES: u128 = 32 * 1024 * 1024;
/// `_MEMO_CAP`: the most entries each of the two tables keeps.
pub const MEMO_CAP: usize = 256;
/// `_GITLINK`: the mode of a gitlink, whose object no patch reads.
const GITLINK: &str = "160000";
/// `_STAMPED`: what decides a listing, below the common directory.
const STAMPED: [&[&str]; 4] = [
    &["objects", "pack"],
    &["objects", "info", "alternates"],
    &["config"],
    &["shallow"],
];

/// What the reference lets out of these functions, or where the port
/// declines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// What `repo_toplevel`, the runner, `_unquote_c_path` or
    /// `commit_patch_stream` lets out.
    Reach(origin_reach::Error),
    /// `_held`'s `encode("ascii")` of a blob `_changes` kept with a
    /// character past ASCII (UnicodeEncodeError; git never prints one).
    BlobNotAscii,
    /// `_held`'s `int()` of a size `str.isdigit` accepts and `int`
    /// refuses: a digit that is no decimal (a superscript), or more than
    /// 4,300 digits (ValueError; git never prints one).
    SizeNotInt,
}

impl From<origin_reach::Error> for Error {
    fn from(error: origin_reach::Error) -> Error {
        Error::Reach(error)
    }
}

impl From<origin_git::Error> for Error {
    fn from(error: origin_git::Error) -> Error {
        Error::Reach(origin_reach::Error::Git(error))
    }
}

/// `Change`: one path a commit's diff changed, as `--raw` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: PyStr,
    /// The status letter's first character (`D`, `T`, `M`, ...).
    pub status: PyStr,
    /// The blobs the diff reads, lowered: no gitlink, no all-zero oid.
    pub blobs: Vec<PyStr>,
}

/// The changes per commit (a lowered full hash).
pub type Changes = BTreeMap<PyStr, Vec<Change>>;
/// The size of each blob the clone holds. A size past `u128` is held as
/// `u128::MAX`: every reader compares it with a bound or sums it, and
/// such a size is past every bound, as the reference's unbounded `int` is.
pub type Held = BTreeMap<PyStr, u128>;
/// `_Listed`: the changes and the blobs held, shared as the reference
/// shares its value.
pub type Listed = Arc<(Changes, Held)>;
/// `_MemoKey`: the common directory's text, the four stamps, the lowered
/// commits and the pathspecs.
pub type MemoKey = (PyStr, [Option<Stamp>; 4], Vec<PyStr>, Vec<PyStr>);
/// `_ReadKey`: the root and head, the history's guard, the lowered
/// commits and the pathspecs.
pub type ReadKey = (Key, Guard, Vec<PyStr>, Vec<PyStr>);

/// The file reads of the two keys.
pub trait KeyReads {
    /// `_memo_key`'s reads at `toplevel`: the common directory
    /// `gitdir_at`, else `locate(walk=False)` where no variable moves
    /// discovery, settles, as text, and the stamps of `_STAMPED` below
    /// it; None where no repository is read or a stamp fails.
    fn memo_parts(&mut self, toplevel: &[u32]) -> Option<(PyStr, [Option<Stamp>; 4])>;
    /// `origin_history.located_key(toplevel)`.
    fn located_key(&mut self, toplevel: &[u32]) -> Option<Key>;
    /// `origin_history.history_guard(Path(root))`.
    fn history_guard(&mut self, root: &[u32]) -> Option<Guard>;
}

/// [`KeyReads`] over the ported readers: discovery through the
/// membership rule, the owner check through [`Host`], HEAD through a
/// [`RefFs`], `_HISTORY_ENV` as given. A text the flavour cannot encode
/// reads no repository (`gitdir_at` and `locate` catch the ValueError).
pub struct HostKeys<'a, F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> {
    pub rule: &'a Rule<'a, F, A, R>,
    pub host: &'a Host<'a, O>,
    pub env: &'a HeadEnv,
    pub history: &'a HistoryEnv,
    pub refs: &'a dyn RefFs,
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> HostKeys<'_, F, A, R, O> {
    fn bytes(&self, text: &[u32]) -> Option<Vec<u8>> {
        encode(self.rule.ctx.flavour, text)
    }
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> KeyReads
    for HostKeys<'_, F, A, R, O>
{
    fn memo_parts(&mut self, toplevel: &[u32]) -> Option<(PyStr, [Option<Stamp>; 4])> {
        let at = self.bytes(toplevel)?;
        let found = gitdir_at_root(self.rule, self.host, self.env, &at)?;
        let common = &found.gd.commondir;
        let flavour = self.rule.ctx.flavour;
        let mut stamps = [None; 4];
        for (slot, parts) in stamps.iter_mut().zip(STAMPED) {
            let path = parts.iter().fold(common.clone(), |path, part| {
                hostpath::join(flavour, &path, part.as_bytes())
            });
            *slot = stamp(self.rule.ctx, &path, true).ok()?;
        }
        Some((surrogateescape(common), stamps))
    }
    fn located_key(&mut self, toplevel: &[u32]) -> Option<Key> {
        let at = self.bytes(toplevel)?;
        located_key(self.rule, self.env, self.refs, &at)
    }
    fn history_guard(&mut self, root: &[u32]) -> Option<Guard> {
        let at = self.bytes(root)?;
        history_guard(self.rule, self.host, self.env, self.history, &at)
    }
}

/// An `OrderedDict`: each entry found by its key's hash, with its place
/// in the order (a running number); `order` holds the keys by place,
/// oldest first.
struct Ordered<K, V> {
    slots: HashMap<Arc<K>, (u64, V)>,
    order: BTreeMap<u64, Arc<K>>,
    next: u64,
}

impl<K, V> Default for Ordered<K, V> {
    fn default() -> Self {
        Ordered {
            slots: HashMap::new(),
            order: BTreeMap::new(),
            next: 0,
        }
    }
}

impl<K: Hash + Eq, V: Clone> Ordered<K, V> {
    /// `get(key)`, moved to the end where held.
    fn recall(&mut self, key: &K) -> Option<V> {
        let (at, value) = self.slots.get_mut(key)?;
        let value = value.clone();
        if let Some(held) = self.order.remove(at) {
            *at = self.next;
            self.order.insert(self.next, held);
            self.next += 1;
        }
        Some(value)
    }

    /// `self[key] = value` (a key already held keeps its place, unless
    /// `to_end`), then the oldest evicted past `cap`.
    fn store(&mut self, key: K, value: V, to_end: bool, cap: usize) {
        if self.slots.contains_key(&key) {
            if to_end {
                self.recall(&key);
            }
            if let Some(slot) = self.slots.get_mut(&key) {
                slot.1 = value;
            }
        } else {
            let key = Arc::new(key);
            self.order.insert(self.next, key.clone());
            self.slots.insert(key, (self.next, value));
            self.next += 1;
        }
        while self.slots.len() > cap {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            self.slots.remove(&*oldest);
        }
    }

    fn clear(&mut self) {
        self.slots.clear();
        self.order.clear();
    }

    fn keys(&self) -> Vec<K>
    where
        K: Clone,
    {
        self.order.values().map(|key| (**key).clone()).collect()
    }
}

#[derive(Default)]
struct Tables {
    listed: Ordered<MemoKey, Listed>,
    read: Ordered<ReadKey, u128>,
}

/// `_MEMO` and `_READ` behind `_MEMO_LOCK`: each look-up-and-touch and
/// each insert-and-evict is atomic.
pub struct Memo {
    cap: usize,
    tables: Mutex<Tables>,
}

impl Default for Memo {
    fn default() -> Self {
        Self::new()
    }
}

impl Memo {
    /// Two tables bounded at [`MEMO_CAP`].
    pub fn new() -> Self {
        Self::with_cap(MEMO_CAP)
    }

    /// Two tables bounded at `cap` (the reference's cap patched, for
    /// tests).
    pub fn with_cap(cap: usize) -> Self {
        Memo {
            cap,
            tables: Mutex::new(Tables::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Tables> {
        self.tables.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `_clear_memo`.
    pub fn clear(&self) {
        let mut t = self.lock();
        t.listed.clear();
        t.read.clear();
    }

    /// `_MEMO`'s keys, least recently used first.
    pub fn memo_keys(&self) -> Vec<MemoKey> {
        self.lock().listed.keys()
    }

    /// `_READ`'s keys, least recently used first.
    pub fn read_keys(&self) -> Vec<ReadKey> {
        self.lock().read.keys()
    }
}

/// The key `_clear_memo` is registered under with [`caches`].
pub const CLEAR_KEY: &str = "origin_patch._clear_memo";

static PATCH_MEMO: LazyLock<Memo> = LazyLock::new(|| {
    caches::register(CLEAR_KEY, clear_memo);
    Memo::new()
});

/// The process's one memo, registered with [`caches`] on first use.
pub fn patch_memo() -> &'static Memo {
    &PATCH_MEMO
}

/// `_clear_memo`.
pub fn clear_memo() {
    PATCH_MEMO.clear();
}

/// What these functions read beside the window: git, the reads
/// `repo_toplevel` and the stream take, the keys' files and the memo.
pub struct Effects<'a, 'r> {
    pub runner: &'a mut OriginRunner<'r>,
    pub git_reads: &'a mut dyn Reads,
    pub keys: &'a mut dyn KeyReads,
    pub memo: &'a Memo,
}

fn encode(flavour: Flavour, text: &[u32]) -> Option<Vec<u8>> {
    let encoding = match flavour {
        Flavour::Posix => FsEncoding::SurrogateEscape,
        Flavour::Windows => FsEncoding::SurrogatePass,
    };
    fsencode_as(text, encoding)
}

fn lowered(shas: &[PyStr]) -> Vec<PyStr> {
    shas.iter().map(|sha| lower(sha)).collect()
}

/// The early declines and the root both public functions share: None
/// where `cwd` is None, no commit or pathspec is named, more than
/// [`MAX_PATCH_STREAM_COMMITS`] are, or no root is found.
fn root_of(
    fx: &mut Effects<'_, '_>,
    cwd: Option<&[u8]>,
    shas: &[PyStr],
    pathspecs: &[PyStr],
    toplevel: Option<&[u32]>,
) -> Result<Option<PyStr>, Error> {
    let Some(cwd) = cwd.filter(|_| !shas.is_empty() && !pathspecs.is_empty()) else {
        return Ok(None);
    };
    if shas.len() > MAX_PATCH_STREAM_COMMITS {
        return Ok(None);
    }
    match toplevel {
        Some(given) => Ok(Some(given.to_vec())),
        None => Ok(repo_toplevel(fx.runner, fx.git_reads, Some(cwd))?),
    }
}

/// `too_large(cwd, shas, pathspecs, toplevel=)`: whether the held sizes
/// of every change's blobs sum past [`MAX_PATCH_STREAM_BYTES`]; false
/// where git could not list or check them. The sum is kept in `_READ`
/// under [`read_key`], read uncached where it is None.
pub fn too_large(
    fx: &mut Effects<'_, '_>,
    cwd: Option<&[u8]>,
    shas: &[PyStr],
    pathspecs: &[PyStr],
    toplevel: Option<&[u32]>,
) -> Result<bool, Error> {
    let Some(toplevel) = root_of(fx, cwd, shas, pathspecs, toplevel)? else {
        return Ok(false);
    };
    let key = read_key(fx.keys, &toplevel, shas, pathspecs);
    if let Some(key) = &key {
        if let Some(kept) = fx.memo.lock().read.recall(key) {
            return Ok(kept > MAX_PATCH_STREAM_BYTES);
        }
    }
    let Some(listed) = listed(fx, &toplevel, shas, pathspecs)? else {
        return Ok(false);
    };
    let (changes, held) = &*listed;
    let read = changes
        .values()
        .flatten()
        .flat_map(|change| &change.blobs)
        .fold(0u128, |sum, blob| {
            sum.saturating_add(held.get(blob).copied().unwrap_or(0))
        });
    if let Some(key) = key {
        fx.memo.lock().read.store(key, read, true, fx.memo.cap);
    }
    Ok(read > MAX_PATCH_STREAM_BYTES)
}

/// `_read_key(toplevel, shas, pathspecs)`: None where the files settle no
/// head or no guard.
pub fn read_key(
    keys: &mut dyn KeyReads,
    toplevel: &[u32],
    shas: &[PyStr],
    pathspecs: &[PyStr],
) -> Option<ReadKey> {
    let located = keys.located_key(toplevel)?;
    let guard = keys.history_guard(&located.0)?;
    Some((located, guard, lowered(shas), pathspecs.to_vec()))
}

/// `local_patch_window(cwd, shas, pathspecs, toplevel=)`: the stream over
/// the commits whose blobs are all held (in the given case and order),
/// the commits counted, and the paths they touched and deleted (status
/// `D` or `T`); None where git could not list or check the blobs, every
/// blob is held, or the stream over the local commits fails.
pub fn local_patch_window(
    fx: &mut Effects<'_, '_>,
    cwd: Option<&[u8]>,
    shas: &[PyStr],
    pathspecs: &[PyStr],
    toplevel: Option<&[u32]>,
) -> Result<Option<PatchWindow>, Error> {
    let Some(toplevel) = root_of(fx, cwd, shas, pathspecs, toplevel)? else {
        return Ok(None);
    };
    let Some(listed) = listed(fx, &toplevel, shas, pathspecs)? else {
        return Ok(None);
    };
    let (changes, held) = &*listed;
    let counted: Set = changes
        .iter()
        .filter(|(_, found)| {
            found
                .iter()
                .flat_map(|change| &change.blobs)
                .any(|blob| !held.contains_key(blob))
        })
        .map(|(sha, _)| sha.clone())
        .collect();
    if counted.is_empty() {
        return Ok(None);
    }
    let local: Vec<PyStr> = shas
        .iter()
        .filter(|sha| !counted.contains(&lower(sha)))
        .cloned()
        .collect();
    let mut stream = PyStr::new();
    if !local.is_empty() {
        let streamed = commit_patch_stream(
            fx.runner,
            fx.git_reads,
            cwd,
            &local,
            pathspecs,
            Some(&toplevel),
        )?;
        let Some(streamed) = streamed else {
            return Ok(None);
        };
        stream = streamed;
    }
    let mine: Vec<&Change> = counted.iter().flat_map(|sha| &changes[sha]).collect();
    let deleted = |c: &&&Change| c.status == [u32::from(b'D')] || c.status == [u32::from(b'T')];
    Ok(Some(PatchWindow {
        stream,
        touched: mine.iter().map(|c| c.path.clone()).collect(),
        deleted: mine
            .iter()
            .filter(deleted)
            .map(|c| c.path.clone())
            .collect(),
        counted,
    }))
}

/// `_listed(toplevel, shas, pathspecs)`: the window's changes and the
/// blobs among them the clone holds, from the memo where [`memo_key`]
/// holds; None where git did not answer, which is not kept.
pub fn listed(
    fx: &mut Effects<'_, '_>,
    toplevel: &[u32],
    shas: &[PyStr],
    pathspecs: &[PyStr],
) -> Result<Option<Listed>, Error> {
    let key = memo_key(fx.keys, toplevel, shas, pathspecs);
    if let Some(key) = &key {
        if let Some(kept) = fx.memo.lock().listed.recall(key) {
            return Ok(Some(kept));
        }
    }
    let flavour = fx.git_reads.flavour();
    let Some(changes) = changes(fx.runner, flavour, toplevel, shas, pathspecs)? else {
        return Ok(None);
    };
    let blobs: BTreeSet<&PyStr> = changes.values().flatten().flat_map(|c| &c.blobs).collect();
    let held = if blobs.is_empty() {
        Held::new()
    } else {
        match held(fx.runner, flavour, toplevel, blobs)? {
            Some(held) => held,
            None => return Ok(None),
        }
    };
    let listed = Arc::new((changes, held));
    if let Some(key) = key {
        fx.memo
            .lock()
            .listed
            .store(key, listed.clone(), false, fx.memo.cap);
    }
    Ok(Some(listed))
}

/// `_memo_key(toplevel, shas, pathspecs)`: None where no repository is
/// read at `toplevel` or a stamp fails.
pub fn memo_key(
    keys: &mut dyn KeyReads,
    toplevel: &[u32],
    shas: &[PyStr],
    pathspecs: &[PyStr],
) -> Option<MemoKey> {
    let (common, stamps) = keys.memo_parts(toplevel)?;
    Some((common, stamps, lowered(shas), pathspecs.to_vec()))
}

/// `_changes`' git arguments, in the reference's order.
pub fn changes_args() -> Vec<PyStr> {
    let mark = char::from_u32(COMMIT_MARK).unwrap_or('\u{1}');
    let mut out: Vec<PyStr> = ["-c", "core.quotePath=false", "-c", "log.follow=false"]
        .iter()
        .chain(AS_STORED_PATHS.iter())
        .chain(["log"].iter())
        .chain(AS_STORED_DIFF.iter())
        .chain(
            [
                "--no-walk=unsorted",
                "--raw",
                "--no-renames",
                "--no-abbrev",
                "--no-color",
            ]
            .iter(),
        )
        .map(|w| cps(w))
        .collect();
    out.push(cps(&format!("--format={mark}%H")));
    out.push(cps("--stdin"));
    out
}

/// `str.split()`: runs of `str.isspace` characters separate the fields.
fn fields(text: &[u32]) -> Vec<&[u32]> {
    text.split(|&c| is_space(c))
        .filter(|f| !f.is_empty())
        .collect()
}

fn run(
    runner: &mut OriginRunner<'_>,
    flavour: Flavour,
    toplevel: &[u32],
    args: &[PyStr],
    stdin: &[u8],
) -> Result<Option<PyStr>, Error> {
    let at = encode(flavour, toplevel).ok_or(origin_git::Error::UnicodeEncode)?;
    let options = Output {
        timeout: 5.0,
        empty_ok: true,
        stdin: Some(stdin),
        ..Output::default()
    };
    Ok(runner.output(&at, args, options)?)
}

/// `_changes(toplevel, shas, pathspecs)`: the paths each commit changed
/// under the pathspecs, with the blobs its diff reads; None where
/// `log_stdin` refuses an element, git does not answer, a mark's hash is
/// not a full one, or a change line has fewer than five fields or no
/// path.
pub fn changes(
    runner: &mut OriginRunner<'_>,
    flavour: Flavour,
    toplevel: &[u32],
    shas: &[PyStr],
    pathspecs: &[PyStr],
) -> Result<Option<Changes>, Error> {
    let Some(stdin) = log_stdin(shas, pathspecs) else {
        return Ok(None);
    };
    let Some(raw) = run(runner, flavour, toplevel, &changes_args(), &stdin)? else {
        return Ok(None);
    };
    let (colon, tab, quote) = (u32::from(b':'), u32::from(b'\t'), u32::from(b'"'));
    let mut changes = Changes::new();
    let mut current: Option<PyStr> = None;
    for line in raw.split(|&c| c == 10) {
        if line.first() == Some(&COMMIT_MARK) {
            let sha = lower(crate::claims::strip(&line[1..]));
            if !is_full_commit_sha(&sha) {
                return Ok(None);
            }
            changes.entry(sha.clone()).or_default();
            current = Some(sha);
            continue;
        }
        let Some(sha) = current.as_ref().filter(|_| line.first() == Some(&colon)) else {
            continue;
        };
        let (meta, path) = match line.iter().position(|&c| c == tab) {
            Some(at) => (&line[..at], &line[at + 1..]),
            None => (line, &line[line.len()..]),
        };
        let fields = fields(&meta[1..]);
        if fields.len() < 5 || path.is_empty() {
            return Ok(None);
        }
        let mut path = path.to_vec();
        if path.first() == Some(&quote) && path.last() == Some(&quote) {
            let unquoted = unquote_c_path(&path).map_err(origin_reach::Error::Unquote)?;
            if let Some(unquoted) = unquoted.filter(|u| !u.is_empty()) {
                path = unquoted;
            }
        }
        let blobs = fields[0..2]
            .iter()
            .zip(&fields[2..4])
            .filter(|(mode, oid)| **mode != cps(GITLINK) && oid.iter().any(|&c| c != 0x30))
            .map(|(_, oid)| lower(oid))
            .collect();
        let status = fields[4][..1].to_vec();
        if let Some(found) = changes.get_mut(sha) {
            found.push(Change {
                path,
                status,
                blobs,
            });
        }
    }
    Ok(Some(changes))
}

/// `_held(toplevel, blobs)`: the blobs among `blobs` the clone holds,
/// with their sizes, from one `cat-file --batch-check` over the blobs in
/// sorted order; a line of three fields whose type is `blob` and whose
/// size `str.isdigit` accepts names one (the last such line of a blob
/// wins). None where git did not answer.
pub fn held<'b>(
    runner: &mut OriginRunner<'_>,
    flavour: Flavour,
    toplevel: &[u32],
    blobs: impl IntoIterator<Item = &'b PyStr>,
) -> Result<Option<Held>, Error> {
    let sorted: BTreeSet<&PyStr> = blobs.into_iter().collect();
    let mut stdin = Vec::new();
    for blob in sorted {
        for &c in blob {
            stdin.push(
                u8::try_from(c)
                    .ok()
                    .filter(u8::is_ascii)
                    .ok_or(Error::BlobNotAscii)?,
            );
        }
        stdin.push(b'\n');
    }
    let args = [cps("cat-file"), cps("--batch-check")];
    let Some(raw) = run(runner, flavour, toplevel, &args, &stdin)? else {
        return Ok(None);
    };
    let mut held = Held::new();
    for line in raw.split(|&c| c == 10) {
        let fields = fields(line);
        if fields.len() == 3 && fields[1] == cps("blob") && fields[2].iter().all(|&c| is_digit(c)) {
            let size = match int_from_str(fields[2]) {
                Ok(PyValue::Int(ref text)) => text.parse::<u128>().unwrap_or(u128::MAX),
                _ => return Err(Error::SizeNotInt),
            };
            held.insert(lower(fields[0]), size);
        }
    }
    Ok(Some(held))
}
