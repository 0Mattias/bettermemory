//! Does the store's file hold text where no row is? (`store_unused.py`)
//!
//! SQLite overwrites what a delete frees (`PRAGMA secure_delete`), but not
//! the copies it can leave in the unused part of a page when it moves rows
//! between pages. To rewrite the whole file after each forget (`VACUUM`) is
//! certain and keeps every other writer out for seconds in a large store,
//! and almost never is there a copy. So [`trees_with_text`] reads the file
//! first, page by page, and names the tables and indexes with text in the
//! unused part of one of their pages.
//!
//! What a page can hold beside its rows, by the SQLite file format: the gap
//! between the list of its cells and the first of them, where a list that
//! got shorter leaves its numbers, and the blocks that deleted cells left;
//! the rest of the last page of a row too long for one page; the pages of
//! the freelist. An earlier build freed pages without clearing them, so a
//! `thorough` look reads the rest of a long row as well.
//!
//! The file is read as it stands: the caller sees to it that nothing of the
//! store is in the write-ahead log and nobody writes to the file meanwhile.

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io;
use std::path::Path;

/// How many bytes one read of the walk over the file takes.
const CHUNK: usize = 1 << 20;

const TABLE_LEAF: u8 = 13;
const TABLE_INNER: u8 = 5;
const INDEX_LEAF: u8 = 10;
const INDEX_INNER: u8 = 2;

/// The log's indexes by MAC and by time. A forget leaves both in the log, and
/// these are the indexes with the most splits.
const NUMBERS: [&str; 2] = ["log_by_mac", "log_by_ts"];

/// What [`trees_with_text`] calls a page that belongs to no tree.
pub(super) const FREE: &str = "";

/// `_WORDS`: is `byte` a letter, or part of one that is not ASCII? The list
/// of a page's cells has two bytes for each, below the page size, so none of
/// its numbers begins with one.
fn is_word(byte: u8) -> bool {
    byte >= 0x20 && byte != 0x7f
}

/// `_LETTERS`: the same for a page of row numbers, whose bytes over 0x7F are
/// numbers.
fn is_letter(byte: u8) -> bool {
    (0x20..0x7f).contains(&byte)
}

/// `_NO_NUMBER`: the same for an index in [`NUMBERS`].
fn is_no_number(byte: u8) -> bool {
    is_word(byte)
        && !matches!(byte, b'0'..=b'9' | b'a'..=b'f' | b'-' | b'+' | b':' | b'.' | b'T' | b'Z')
}

/// Do four bytes in a row of `part` read so?
fn has_text(part: &[u8], reads: fn(u8) -> bool) -> bool {
    part.windows(4).any(|four| four.iter().copied().all(reads))
}

fn u16_at(page: &[u8], at: usize) -> usize {
    usize::from(page[at]) << 8 | usize::from(page[at + 1])
}

fn u32_at(page: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([page[at], page[at + 1], page[at + 2], page[at + 3]])
}

/// The store's file for reading. Closing any descriptor on a file drops every
/// POSIX lock the process holds on it, those of its SQLite connections among
/// them, and another process could then delete the write-ahead log under
/// them. So the first one opened stays open for as long as the process runs,
/// one for each file. Windows has no such rule, and there an open file could
/// not be replaced.
#[cfg(unix)]
fn opened(path: &Path) -> io::Result<std::sync::Arc<File>> {
    use std::os::unix::fs::MetadataExt;
    use std::sync::{Arc, Mutex, PoisonError};

    type Kept = Mutex<Vec<((u64, u64), Arc<File>)>>;
    static KEPT: Kept = Mutex::new(Vec::new());

    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    let found = std::fs::metadata(path)?;
    let key = (found.dev(), found.ino());
    if let Some((_, file)) = kept.iter().find(|(at, _)| *at == key) {
        return Ok(file.clone());
    }
    let file = Arc::new(File::open(path)?);
    // Kept before anything can fail: it cannot be closed any more.
    kept.push((key, file.clone()));
    let is = file.metadata()?;
    let last = kept.last_mut().map(|(at, _)| at);
    if let Some(at) = last {
        *at = (is.dev(), is.ino());
    }
    Ok(file)
}

#[cfg(not(unix))]
fn opened(path: &Path) -> io::Result<std::sync::Arc<File>> {
    File::open(path).map(std::sync::Arc::new)
}

#[cfg(unix)]
fn read_at(file: &File, into: &mut [u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, into, offset)
}

#[cfg(not(unix))]
fn read_at(mut file: &File, into: &mut [u8], offset: u64) -> io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(into)
}

struct Pages {
    file: std::sync::Arc<File>,
    size: usize,
    /// How many there are, by the file's header.
    count: u32,
}

/// The names among `roots` (each table and index with its root page) that
/// have text in the unused part of a page, [`FREE`] for a page of none. None
/// where the file is not laid out as a store is, and nothing can be said.
pub(super) fn trees_with_text(
    path: &Path,
    roots: &[(String, u32)],
    thorough: bool,
) -> io::Result<Option<BTreeSet<String>>> {
    let file = opened(path)?;
    let mut head = [0_u8; 100];
    match read_at(&file, &mut head, 0) {
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        other => other?,
    }
    let size = u16_at(&head, 16);
    // A larger page has numbers in its list that read as letters, and the
    // others hold what this does not know.
    let is_known = matches!(size, 4096 | 8192) && head[20] == 0 && u32_at(&head, 52) == 0;
    if !head.starts_with(b"SQLite format 3\0") || !is_known {
        return Ok(None);
    }
    let pages = Pages {
        file,
        size,
        count: u32_at(&head, 28),
    };
    let mut found: Vec<(u32, bool)> = Vec::new();
    let mut chunk = vec![0; CHUNK / size * size];
    let mut number = 0_u32;
    while number < pages.count {
        let left = (pages.count - number) as usize;
        let part = (left * size).min(chunk.len());
        let chunk = &mut chunk[..part];
        read_at(&pages.file, chunk, u64::from(number) * size as u64)?;
        for page in chunk.chunks_exact(size) {
            number += 1;
            let start = if number == 1 { 100 } else { 0 };
            let unused = unused_text(page, start);
            // The rest of a long row is text whatever index it is in.
            if thorough && pages.has_long_tail(page, start)? {
                found.push((number, true));
            } else if let Some(is_named) = unused {
                found.push((number, is_named));
            }
        }
    }
    let mut out = BTreeSet::new();
    if pages.free_with_text(u32_at(&head, 32))? {
        out.insert(FREE.to_owned());
    }
    if !found.is_empty() {
        let owners = pages.owners(roots)?;
        for (number, is_no_number) in found {
            let name = owners.get(&number).map_or(FREE, String::as_str);
            if is_no_number || !NUMBERS.contains(&name) {
                out.insert(name.to_owned());
            }
        }
    }
    Ok(Some(out))
}

/// `_unused`: is there text in the unused parts of a tree's page, and more
/// than an index in [`NUMBERS`] has? None for no text, and for a page that is
/// none's.
fn unused_text(page: &[u8], start: usize) -> Option<bool> {
    let kind = page[start];
    if !matches!(kind, TABLE_LEAF | TABLE_INNER | INDEX_LEAF | INDEX_INNER) {
        return None;
    }
    let reads = if kind == TABLE_INNER {
        is_letter
    } else {
        is_word
    };
    let (mut has, mut more) = (false, false);
    let mut look = |part: &[u8]| {
        if has_text(part, reads) {
            has = true;
            more |= has_text(part, is_no_number);
        }
    };
    let listed = start + if kind > TABLE_INNER { 8 } else { 12 } + 2 * u16_at(page, start + 3);
    look(
        page.get(listed..u16_at(page, start + 5))
            .unwrap_or_default(),
    );
    let mut block = u16_at(page, start + 1);
    while block > 0 && block + 4 <= page.len() {
        let (following, size) = (u16_at(page, block), u16_at(page, block + 2));
        look(page.get(block + 4..block + size).unwrap_or_default());
        // In order of place, or the page is damaged.
        block = if following > block { following } else { 0 };
    }
    has.then_some(more)
}

/// SQLite's number of one to nine bytes at `at`, and where it ends.
fn number_at(page: &[u8], mut at: usize) -> Option<(u64, usize)> {
    let mut value = 0_u64;
    for _ in 0..8 {
        let byte = *page.get(at)?;
        at += 1;
        value = value << 7 | u64::from(byte & 0x7f);
        if byte < 0x80 {
            return Some((value, at));
        }
    }
    Some((value << 8 | u64::from(*page.get(at)?), at + 1))
}

fn damaged() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "the store has no such page")
}

impl Pages {
    fn at(&self, number: u32) -> io::Result<Vec<u8>> {
        let mut page = vec![0; self.size];
        let before = number.checked_sub(1).ok_or_else(damaged)?;
        read_at(&self.file, &mut page, u64::from(before) * self.size as u64)?;
        Ok(page)
    }

    /// `_has_long_tail`: does a row of this page that goes on elsewhere leave
    /// something behind its end, in the last page it takes?
    fn has_long_tail(&self, page: &[u8], start: usize) -> io::Result<bool> {
        let kind = page[start];
        if !matches!(kind, TABLE_LEAF | INDEX_LEAF | INDEX_INNER) {
            return Ok(false);
        }
        let size = self.size;
        let held = match kind {
            TABLE_LEAF => size - 35,
            _ => (size - 12) * 64 / 255 - 23,
        };
        let least = (size - 12) * 32 / 255 - 23;
        let skip = if kind == INDEX_INNER { 4 } else { 0 };
        let listed = start + if skip > 0 { 12 } else { 8 };
        for cell in 0..u16_at(page, start + 3) {
            let at = u16_at(page, listed + 2 * cell) + skip;
            let (length, mut at) = number_at(page, at).ok_or_else(damaged)?;
            let length = usize::try_from(length).map_err(|_| damaged())?;
            if length <= held {
                continue;
            }
            if kind == TABLE_LEAF {
                at = number_at(page, at).ok_or_else(damaged)?.1;
            }
            let mut here = least + (length - least) % (size - 4);
            if here > held {
                here = least;
            }
            let mut left = length - here;
            if at + here + 4 > size {
                return Err(damaged());
            }
            let mut following = self.at(u32_at(page, at + here))?;
            while left > size - 4 {
                following = self.at(u32_at(&following, 0))?;
                left -= size - 4;
            }
            if following[4 + left..].iter().any(|byte| *byte != 0) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Does a page of the freelist, whose first one is `trunk`, hold more
    /// than that list? What this build frees it clears. A list that got
    /// shorter leaves its numbers behind, four bytes each, which begin with a
    /// zero in a file of less than 128 GB.
    fn free_with_text(&self, mut trunk: u32) -> io::Result<bool> {
        let mut seen = 0;
        while trunk > 0 && seen <= self.count {
            let page = self.at(trunk)?;
            let listed = u32_at(&page, 4);
            let end = 8 + 4 * listed as usize;
            if has_text(page.get(end..).ok_or_else(damaged)?, is_word) {
                return Ok(true);
            }
            for leaf in page[8..end].chunks_exact(4) {
                if self.at(u32_at(leaf, 0))?.iter().any(|byte| *byte != 0) {
                    return Ok(true);
                }
            }
            seen += 1 + listed;
            trunk = u32_at(&page, 0);
        }
        Ok(false)
    }

    /// Which tree each page is of. All leaves of a tree are as deep as each
    /// other, so only the first of a page's children is read to know whether
    /// they are.
    fn owners(&self, roots: &[(String, u32)]) -> io::Result<HashMap<u32, String>> {
        let mut out = HashMap::new();
        let is_inner = |page: &[u8], start: usize| matches!(page[start], TABLE_INNER | INDEX_INNER);
        for (name, root) in roots {
            let mut left = vec![*root];
            while let Some(number) = left.pop() {
                out.insert(number, name.clone());
                let page = self.at(number)?;
                let start = if number == 1 { 100 } else { 0 };
                if !is_inner(&page, start) {
                    continue;
                }
                let mut children = vec![u32_at(&page, start + 8)];
                for cell in 0..u16_at(&page, start + 3) {
                    let at = u16_at(&page, start + 12 + 2 * cell);
                    if at + 4 > page.len() {
                        return Err(damaged());
                    }
                    children.push(u32_at(&page, at));
                }
                if is_inner(&self.at(children[0])?, 0) {
                    left.extend(children);
                } else {
                    out.extend(children.into_iter().map(|child| (child, name.clone())));
                }
            }
        }
        Ok(out)
    }
}
