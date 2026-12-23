//! `path_history.py`: whether a path was in a checkout's tree at HEAD or a
//! commit it descends from, read from the object files. The drift read asks
//! it of a body citation whose file and folder are both absent
//! (`skip::once_tracked`).
//!
//! The folders read are kept in a [`FolderMemo`] the caller owns, by the
//! commit HEAD names, as the reference keeps them registered with
//! `_caches`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use crate::fsdata::Fs;
use crate::gitconfig::legacy::Stamp;
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::discovery::Rule;
use crate::gitfile_rule::follow::Records;
use crate::gitfile_rule::gitdir::Failure;
use crate::githead::discovery::stamp;
use crate::githead::signature::CtxRefs;
use crate::githead::{head_sha, GitDir};
use crate::gitobjects::files::reader::{Fault, MAX_OBJECT_BYTES};
use crate::gitobjects::files::{ObjectReader, Stop};

use super::skip::joined;

/// `WALK_LIMIT`: at most this many commits are read, HEAD the first.
pub const WALK_LIMIT: usize = 512;
/// `_ENTRY_LIMIT`: the trees of one folder are read until they gave this
/// many entries.
pub const ENTRY_LIMIT: usize = 1 << 17;
/// `_FOLDERS_CAP`: the memo holds the folders of this many heads.
pub const FOLDERS_CAP: usize = 4;

/// `_Folder`: each name a folder held, with the distinct trees it had
/// there, newest first.
pub type Folder = HashMap<Vec<u8>, Vec<String>>;

/// One head's folders, by the names down to each.
type Folders = HashMap<Vec<Vec<u8>>, Arc<Folder>>;

/// `_Key`: the common directory, HEAD's commit, and the stamps of the
/// repository's `shallow` file and pack folder, which a fetch of a missing
/// part of the history moves.
type Key = (Vec<u8>, String, Option<Stamp>, Option<Stamp>);

/// `_FOLDERS`: [`Key`] to the folders read, least recently used first.
#[derive(Clone, Debug, Default)]
pub struct FolderMemo {
    held: Vec<(Key, Folders)>,
}

impl FolderMemo {
    /// `_clear_folders()`.
    pub fn clear(&mut self) {
        self.held.clear();
    }

    /// The heads held, least recently used first.
    pub fn heads(&self) -> Vec<&str> {
        self.held.iter().map(|(key, _)| key.1.as_str()).collect()
    }

    /// The folders of `key`, moved to the end.
    fn folders(&mut self, key: Key) -> &mut Folders {
        let entry = match self.held.iter().position(|(k, _)| *k == key) {
            Some(at) => self.held.remove(at),
            None => (key, Folders::new()),
        };
        if self.held.len() >= FOLDERS_CAP {
            self.held.remove(0);
        }
        let last = self.held.len();
        self.held.push(entry);
        &mut self.held[last].1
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

/// `_root_trees(reader, head, limit)`: the distinct root trees of `head`
/// and the commits it descends from, breadth first through every parent,
/// over at most `limit` commits.
fn root_trees<F: Fs + ?Sized>(
    reader: &mut ObjectReader<'_, F>,
    head: &str,
    limit: usize,
) -> Result<Vec<String>, Fault> {
    let mut trees = Vec::new();
    let mut listed: HashSet<String> = HashSet::new();
    let mut seen: HashSet<String> = HashSet::from([head.to_owned()]);
    let mut todo = VecDeque::from([head.to_owned()]);
    for _ in 0..limit {
        let Some(sha) = todo.pop_front() else {
            break;
        };
        let Some(commit) = reader.commit(&sha, MAX_OBJECT_BYTES)? else {
            continue;
        };
        if listed.insert(commit.tree.clone()) {
            trees.push(commit.tree);
        }
        for parent in commit.parents {
            if seen.insert(parent.clone()) {
                todo.push_back(parent);
            }
        }
    }
    Ok(trees)
}

/// `_folder(reader, trees, entries)`: what the folder whose trees are
/// `trees` held, read in their order until `entries` entries were met.
fn folder<F: Fs + ?Sized>(
    reader: &mut ObjectReader<'_, F>,
    trees: &[String],
    entries: usize,
) -> Result<Folder, Fault> {
    let mut held: HashMap<Vec<u8>, (HashSet<String>, Vec<String>)> = HashMap::new();
    let mut left = entries;
    for sha in trees {
        if left == 0 {
            break;
        }
        let listed = reader.tree(sha, MAX_OBJECT_BYTES)?.unwrap_or_default();
        left = left.saturating_sub(listed.len());
        for entry in listed {
            let (seen, below) = held.entry(entry.name).or_default();
            if entry.mode & 0o170_000 == 0o040_000 && seen.insert(entry.sha.clone()) {
                below.push(entry.sha);
            }
        }
    }
    Ok(held
        .into_iter()
        .map(|(name, (_, below))| (name, below))
        .collect())
}

/// `_root_trees` of the repository `found` names, over at most `limit`
/// commits, for the fixture; none where HEAD names no commit.
pub fn walked<F: Fs, A: Answers + ?Sized, R: Records + ?Sized>(
    rule: &Rule<'_, F, A, R>,
    found: &GitDir,
    limit: usize,
) -> Option<Vec<String>> {
    let ctx = rule.ctx;
    let head = head_sha(&CtxRefs(ctx), found)?;
    let mut reader = ObjectReader::new(ctx.fs, ctx.flavour, ctx.cwd, *rule.git, &found.commondir);
    root_trees(&mut reader, &head, limit).ok()
}

fn read<F: Fs, A: Answers + ?Sized, R: Records + ?Sized>(
    rule: &Rule<'_, F, A, R>,
    found: &GitDir,
    parts: &[Vec<u8>],
    memo: &mut FolderMemo,
) -> Result<bool, Ended> {
    if parts.is_empty() {
        return Ok(false);
    }
    let ctx = rule.ctx;
    let Some(head) = head_sha(&CtxRefs(ctx), found) else {
        return Ok(false);
    };
    let shallow = stamp(ctx, &joined(&found.commondir, b"shallow"), true)?;
    let objects = joined(&found.commondir, b"objects");
    let packs = stamp(ctx, &joined(&objects, b"pack"), true)?;
    let folders = memo.folders((found.commondir.clone(), head.clone(), shallow, packs));
    let mut reader = ObjectReader::new(ctx.fs, ctx.flavour, ctx.cwd, *rule.git, &found.commondir);
    let mut trees: Option<Vec<String>> = None;
    for (depth, part) in parts.iter().enumerate() {
        let above = &parts[..depth];
        let held = match folders.get(above) {
            Some(held) => Arc::clone(held),
            None => {
                let from = match trees.take() {
                    Some(from) => from,
                    None => root_trees(&mut reader, &head, WALK_LIMIT)?,
                };
                let held = Arc::new(folder(&mut reader, &from, ENTRY_LIMIT)?);
                folders.insert(above.to_vec(), Arc::clone(&held));
                held
            }
        };
        let Some(below) = held.get(part) else {
            return Ok(false);
        };
        trees = Some(below.clone());
    }
    Ok(true)
}

/// `in_past_head(found, parts)`: whether the path of `parts`, below the
/// working tree's root, was in the tree of HEAD or of one of the commits
/// read behind it. Err only for the Windows flavour.
pub fn in_past_head<F: Fs, A: Answers + ?Sized, R: Records + ?Sized>(
    rule: &Rule<'_, F, A, R>,
    found: &GitDir,
    parts: &[Vec<u8>],
    memo: &mut FolderMemo,
) -> Result<bool, Failure> {
    match read(rule, found, parts, memo) {
        Ok(held) => Ok(held),
        Err(Ended::Quiet) => Ok(false),
        Err(Ended::Out(e)) => Err(e),
    }
}
