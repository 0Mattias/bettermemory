//! `store_unfinished.py`: a store file beside bettermemory 8 files that
//! never took their import. A release candidate before the staged import
//! left one of two files when it was stopped: one half made
//! ([`half_made`]), which nothing opens, or a whole store with no record
//! ([`never_imported`]), which read as it is has lost every memory. An
//! owner's opener takes neither, and names the migration.
//!
//! Built for POSIX, as `refuse_unmigrated_v8` is.

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use rusqlite::Connection;

use super::admission::schema_texts;
use super::schema::{holds_v8_files, v8_memory_name};
use super::StoreFile;
use crate::fsdata::StdFs;
use crate::json;
use crate::mirror_format::{EPISODES_DIR, TOMBSTONE_DIR};
use crate::pyvalue::PyValue;
use crate::unicode::{cps, to_string};

/// `_ROW_TABLES`: the tables a store's creation or an import writes a row
/// into.
const ROW_TABLES: [&str; 5] = ["meta", "log", "memories", "tombstones", "episodes"];
/// `_FRONTMATTER_READ`.
const FRONTMATTER_READ: u64 = 4096;
/// `_ID_LENGTH`.
const ID_LENGTH: usize = 26;

fn tables(conn: &Connection) -> rusqlite::Result<HashSet<String>> {
    conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?
        .query_map([], |r| r.get(0))?
        .collect()
}

/// `_own_tables()`: every table a store's creation makes.
fn own_tables() -> &'static HashSet<String> {
    static OWN: OnceLock<HashSet<String>> = OnceLock::new();
    OWN.get_or_init(|| {
        let conn = Connection::open_in_memory().expect("a database in memory");
        for text in schema_texts() {
            conn.execute_batch(text).expect("the store's own schema");
        }
        tables(&conn).expect("the store's own tables")
    })
}

fn has_row(conn: &Connection, table: &str) -> rusqlite::Result<bool> {
    conn.prepare(&format!("SELECT 1 FROM {table} LIMIT 1"))?
        .exists([])
}

/// `half_made(path)`: whether the file is a store whose creation was
/// stopped before its first commit: no table but a store's own, and no row
/// in one that keeps records. What cannot be read is not one. Writes
/// nothing.
pub fn half_made(path: &Path) -> bool {
    let Ok(file) = StoreFile::open_without_lock(path) else {
        return false;
    };
    let conn = file.connection();
    let read = || -> rusqlite::Result<bool> {
        let there = tables(conn)?;
        if !there.is_subset(own_tables()) {
            return Ok(false);
        }
        for table in ROW_TABLES.into_iter().filter(|t| there.contains(*t)) {
            if has_row(conn, table)? {
                return Ok(false);
            }
        }
        Ok(true)
    };
    read().unwrap_or(false)
}

/// `bytes.splitlines()`: lines ended by `\n`, `\r` or both.
fn split_lines(head: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let mut rest = head;
    while !rest.is_empty() {
        let Some(end) = rest.iter().position(|b| matches!(b, b'\n' | b'\r')) else {
            lines.push(rest);
            break;
        };
        lines.push(&rest[..end]);
        let both = rest[end..].starts_with(b"\r\n");
        rest = &rest[end + 1 + usize::from(both)..];
    }
    lines
}

/// `bytes.strip()`'s white space, the vertical tab among it.
fn space(b: &u8) -> bool {
    b.is_ascii_whitespace() || *b == 0x0B
}

fn trimmed(text: &[u8], drop: impl Fn(&u8) -> bool) -> &[u8] {
    let start = text.iter().position(|b| !drop(b)).unwrap_or(text.len());
    let end = text.iter().rposition(|b| !drop(b)).map_or(start, |n| n + 1);
    &text[start..end]
}

/// `_names_an_id(page)`: whether a markdown file 8.x did not name is one of
/// its memories all the same, its frontmatter holding an `id` like those
/// 8.x makes.
fn names_an_id(page: &Path) -> bool {
    let mut head = Vec::new();
    let read = fs::File::open(page).and_then(|f| f.take(FRONTMATTER_READ).read_to_end(&mut head));
    if read.is_err() {
        return false;
    }
    let rule = |line: &[u8]| line.starts_with(b"---") && line[3..].iter().all(space);
    let mut lines = split_lines(&head).into_iter();
    if !lines.next().is_some_and(rule) {
        return false;
    }
    for line in lines {
        if rule(line) {
            return false;
        }
        if let Some(named) = line.strip_prefix(b"id:") {
            let named = trimmed(trimmed(named, space), |b| matches!(b, b'\'' | b'"'));
            return named.len() == ID_LENGTH && named.iter().all(u8::is_ascii_alphanumeric);
        }
    }
    false
}

/// The entries of `directory`; None where it cannot be listed.
fn children(directory: &Path) -> Option<Vec<PathBuf>> {
    let read = fs::read_dir(directory).ok()?;
    read.map(|entry| entry.ok().map(|e| e.path())).collect()
}

fn name_of(path: &Path) -> &[u8] {
    path.file_name().map_or(b"", |n| n.as_bytes())
}

/// Whether some entry of `directory` ends in `suffix`.
fn any_named(directory: &Path, suffix: &[u8]) -> bool {
    children(directory)
        .is_some_and(|found| found.iter().any(|page| name_of(page).ends_with(suffix)))
}

/// `_records_waiting(directory)`: whether it holds a bettermemory 8 record:
/// a memory, a removed one or a journal entry.
fn records_waiting(directory: &Path) -> bool {
    let Some(found) = children(directory) else {
        return false;
    };
    // `Path.suffix`: a name that is dots alone before it has none.
    let page = |path: &&PathBuf| {
        name_of(path)
            .strip_suffix(b".md")
            .is_some_and(|stem| stem.iter().any(|b| *b != b'.'))
    };
    if found
        .iter()
        .filter(page)
        .any(|p| v8_memory_name(name_of(p)) || names_an_id(p))
    {
        return true;
    }
    any_named(&directory.join(TOMBSTONE_DIR), b".tombstone.md")
        || children(&directory.join(EPISODES_DIR))
            .is_some_and(|days| days.iter().any(|day| any_named(day, b".md")))
}

/// `imported_directories(conn)`: the 8.x directories whose import has
/// committed into a store, as its `migrate_v8` rows name them.
fn imported_directories(conn: &Connection) -> rusqlite::Result<HashSet<String>> {
    let mut rows = conn.prepare("SELECT payload FROM log WHERE kind = 'migrate_v8'")?;
    let mut found = HashSet::new();
    for text in rows.query_map([], |r| r.get::<_, String>(0))? {
        let source =
            json::loads(&cps(&text?))
                .ok()
                .and_then(|payload| match payload.get("source") {
                    Some(PyValue::Str(source)) => to_string(source),
                    _ => None,
                });
        found.extend(source);
    }
    Ok(found)
}

/// `never_imported(store)`: whether the store at `path`, open as `conn`,
/// holds no record, 8.x records are beside it, and no migration has ever
/// brought in that directory.
pub fn never_imported(conn: &Connection, path: &Path) -> rusqlite::Result<bool> {
    for table in ["memories", "tombstones", "episodes"] {
        if has_row(conn, table)? {
            return Ok(false);
        }
    }
    let directory = parent(path);
    if !holds_v8_files(&StdFs, directory.as_os_str().as_bytes()) || !records_waiting(&directory) {
        return Ok(false);
    }
    let resolved = fs::canonicalize(&directory).unwrap_or(directory);
    // A name that is not UTF-8 is in no row this can read.
    let resolved = String::from_utf8(resolved.into_os_string().into_vec()).unwrap_or_default();
    Ok(!imported_directories(conn)?.contains(&resolved))
}

/// Whether what an opener met at `path` is a half-made store beside 8.x
/// files (`refuse_half_made`).
pub fn left_half_made(path: &Path) -> bool {
    holds_v8_files(&StdFs, parent(path).as_os_str().as_bytes()) && half_made(path)
}

fn parent(path: &Path) -> PathBuf {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_owned(),
        _ => PathBuf::from("."),
    }
}

/// `unfinished_error(path)`: the refusal of the store file, naming the way
/// on.
pub fn unfinished_error(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    format!(
        "{} holds a bettermemory 8 store, and {} beside it holds none of it: its import did \
         not finish; run `bettermemory migrate v8` to finish it (with the Claude Code plugin, \
         `uvx bettermemory@latest migrate v8`, or `uvx bettermemory==X migrate v8` for a release \
         candidate X); the 8.x files are left as they are",
        parent(path).display(),
        name.to_string_lossy(),
    )
}
