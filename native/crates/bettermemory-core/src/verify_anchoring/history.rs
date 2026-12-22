//! `path_history.py`: whether a path was in a checkout's tree at a commit
//! HEAD has been on, read from HEAD's reflog and the object files. The
//! drift read asks it of a body citation whose file and folder are both
//! absent (`skip::once_tracked`).
//!
//! The root trees read are kept in a [`RootsMemo`] the caller owns, on the
//! reflog's stamp, as the reference keeps them registered with `_caches`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::fsdata::Fs;
use crate::gitconfig::legacy::Stamp;
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::discovery::Rule;
use crate::gitfile_rule::follow::Records;
use crate::gitfile_rule::gitdir::Failure;
use crate::githead::discovery::stamp;
use crate::githead::GitDir;
use crate::gitobjects::files::reader::{Fault, MAX_OBJECT_BYTES};
use crate::gitobjects::files::{ObjectReader, Stop};

use super::skip::{joined, read_bytes};

/// `_DENSE`: the newest entries of the reflog that are all read.
pub const DENSE: usize = 8;
/// `_LOG_TAIL_BYTES`: the bytes of a reflog read, from its end.
pub const LOG_TAIL_BYTES: usize = 1 << 20;
/// `_ROOTS_CAP`: the memo holds the root trees of this many reflogs.
pub const ROOTS_CAP: usize = 4;

/// A root tree by entry name: the entry's object name.
type Root = HashMap<Vec<u8>, String>;

/// `_ROOTS`: reflog path to (stamp, root trees), least recently used first.
#[derive(Clone, Debug, Default)]
pub struct RootsMemo {
    held: Vec<(Vec<u8>, Stamp, Arc<Vec<Root>>)>,
}

impl RootsMemo {
    /// `_clear_roots()`.
    pub fn clear(&mut self) {
        self.held.clear();
    }

    /// The keys, least recently used first.
    pub fn keys(&self) -> Vec<&[u8]> {
        self.held.iter().map(|(k, _, _)| k.as_slice()).collect()
    }
}

/// `probe_positions(count)`: the first [`DENSE`] entries, each power of
/// two after them, and the last.
pub fn probe_positions(count: usize) -> Vec<usize> {
    let mut positions: Vec<usize> = (0..count.min(DENSE)).collect();
    let mut step = DENSE;
    while step < count {
        positions.push(step);
        step *= 2;
    }
    if count > 0 && positions.last() != Some(&(count - 1)) {
        positions.push(count - 1);
    }
    positions
}

/// The object name `line` starts with, 40 to 64 lowercase hex digits and
/// the space after them, and what follows it.
fn name_at(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = line
        .iter()
        .position(|b| !matches!(b, b'0'..=b'9' | b'a'..=b'f'))?;
    ((40..=64).contains(&end) && line[end] == b' ').then(|| (&line[..end], &line[end + 1..]))
}

/// `_heads(log)`: the commits a reflog names, newest first.
pub fn heads(log: &[u8]) -> Vec<String> {
    let mut names: Vec<&[u8]> = Vec::new();
    for line in log.split(|&b| b == b'\n') {
        let Some((old, rest)) = name_at(line) else {
            continue;
        };
        let Some((new, _)) = name_at(rest) else {
            continue;
        };
        if names.is_empty() {
            names.push(old);
        }
        if names.last() != Some(&new) {
            names.push(new);
        }
    }
    names
        .iter()
        .rev()
        .filter(|n| n.iter().any(|&b| b != b'0'))
        .map(|n| String::from_utf8_lossy(n).into_owned())
        .collect()
}

/// The last [`LOG_TAIL_BYTES`] of the log, from a line's start.
fn tail(log: &[u8]) -> &[u8] {
    if log.len() <= LOG_TAIL_BYTES {
        return log;
    }
    let cut = &log[log.len() - LOG_TAIL_BYTES..];
    match cut.iter().position(|&b| b == b'\n') {
        Some(i) => &cut[i + 1..],
        None => &[],
    }
}

/// Why the read gave no answer: a raise, which the reference answers False
/// for (`_UNREAD`), or a decline of the Windows flavour.
enum Ended {
    Quiet,
    Out(Failure),
}

impl From<Failure> for Ended {
    fn from(e: Failure) -> Ended {
        match e {
            Failure::NotPorted => Ended::Out(Failure::NotPorted),
            _ => Ended::Quiet,
        }
    }
}

impl From<Fault> for Ended {
    fn from(e: Fault) -> Ended {
        match e {
            Fault::Stop(Stop::NotPorted) => Ended::Out(Failure::NotPorted),
            _ => Ended::Quiet,
        }
    }
}

/// `_roots(found, reader)`: the root trees of the commits
/// [`probe_positions`] picks, each distinct tree once, newest first.
fn roots<F: Fs, A: Answers + ?Sized, R: Records + ?Sized>(
    rule: &Rule<'_, F, A, R>,
    found: &GitDir,
    reader: &mut ObjectReader<'_, F>,
    memo: &mut RootsMemo,
) -> Result<Arc<Vec<Root>>, Ended> {
    let ctx = rule.ctx;
    let path = joined(&joined(&found.gitdir, b"logs"), b"HEAD");
    let Some(current) = stamp(ctx, &path, true)? else {
        return Ok(Arc::default());
    };
    if let Some(at) = memo
        .held
        .iter()
        .position(|(k, s, _)| *k == path && *s == current)
    {
        let entry = memo.held.remove(at);
        let answer = Arc::clone(&entry.2);
        memo.held.push(entry);
        return Ok(answer);
    }
    let log = read_bytes(ctx, &path)?;
    let names = heads(tail(&log));
    let mut seen: HashSet<String> = HashSet::new();
    let mut trees: Vec<Root> = Vec::new();
    for at in probe_positions(names.len()) {
        let Some(commit) = reader.commit(&names[at], MAX_OBJECT_BYTES)? else {
            continue;
        };
        if seen.contains(&commit.tree) {
            continue;
        }
        if let Some(entries) = reader.tree(&commit.tree, MAX_OBJECT_BYTES)? {
            trees.push(entries.into_iter().map(|e| (e.name, e.sha)).collect());
            seen.insert(commit.tree);
        }
    }
    let answer = Arc::new(trees);
    if stamp(ctx, &path, true)? == Some(current) {
        memo.held.retain(|(k, _, _)| *k != path);
        memo.held.push((path, current, Arc::clone(&answer)));
        while memo.held.len() > ROOTS_CAP {
            memo.held.remove(0);
        }
    }
    Ok(answer)
}

fn read<F: Fs, A: Answers + ?Sized, R: Records + ?Sized>(
    rule: &Rule<'_, F, A, R>,
    found: &GitDir,
    parts: &[Vec<u8>],
    memo: &mut RootsMemo,
) -> Result<bool, Ended> {
    let Some((first, rest)) = parts.split_first() else {
        return Ok(false);
    };
    let ctx = rule.ctx;
    let mut reader = ObjectReader::new(ctx.fs, ctx.flavour, ctx.cwd, *rule.git, &found.commondir);
    let mut below: BTreeSet<String> = roots(rule, found, &mut reader, memo)?
        .iter()
        .filter_map(|root| root.get(first).cloned())
        .collect();
    for part in rest {
        let mut held = BTreeSet::new();
        for sha in &below {
            let entries = reader.tree(sha, MAX_OBJECT_BYTES)?.unwrap_or_default();
            held.extend(
                entries
                    .into_iter()
                    .filter(|e| e.name == *part)
                    .map(|e| e.sha),
            );
        }
        below = held;
    }
    Ok(!below.is_empty())
}

/// `in_past_head(found, parts)`: whether the path of `parts`, below the
/// working tree's root, was in the tree of one of the commits read of
/// HEAD's reflog. Err only for the Windows flavour.
pub fn in_past_head<F: Fs, A: Answers + ?Sized, R: Records + ?Sized>(
    rule: &Rule<'_, F, A, R>,
    found: &GitDir,
    parts: &[Vec<u8>],
    memo: &mut RootsMemo,
) -> Result<bool, Failure> {
    match read(rule, found, parts, memo) {
        Ok(held) => Ok(held),
        Err(Ended::Quiet) => Ok(false),
        Err(Ended::Out(e)) => Err(e),
    }
}
