//! The live remotes read of a capture: `location_git.py`'s `_rewrites`
//! (512-620) with its `_sources_once` (273-283), `_asked_branch`'s ask of
//! git (447-476), `read_remotes` (798-831) with `location.remote_key` as
//! its key, and `config_unchanged` (834-847), over the ported reads of
//! [`crate::gitconfig`].
//!
//! The reference asks `gitsystem.sources()` only where a read needs it
//! (a `%(prefix)/` path, a `hasconfig:` condition, `_machine_configs` past
//! GIT_CONFIG_NOSYSTEM, `_spellings`' `legacy`, `resets` and `version`),
//! and the branch only where the files do not settle an `onbranch:`
//! condition. Every read before the first such call is the same whatever
//! the answer, so the reads run with [`Sources::default`] and no branch;
//! where they mark [`Consulted`] the sources are asked, where they stop
//! at [`NotPortedWhy::AskedBranch`] the branch is, whichever came first,
//! and the reads run again with the answer. A raise of either ask passes
//! out as the reference's exception, its class (`Declined`).
//!
//! The repository's format is judged first (`_repository_paths`, through
//! `gitfile_rule.reads_worktree_config`), once, and its own calls of
//! `gitsystem.sources()` (`_git_is_at_least`, `_reads_compat`) are made
//! there, each a call of its own and never through `_sources_once`: the
//! release and the compatibility answer are not inputs, so no caller can
//! ask them before the reference does or where it does not.

use std::cell::RefCell;

use crate::capture::remote::{remote_key, RemoteKey};
use crate::fsdata::realpath::Unresolved;
use crate::fsdata::{Flavour, Fs};
use crate::git_calls::RunRaised;
use crate::gitconfig::legacy::Files;
use crate::gitconfig::paths::{code_points, Machine};
use crate::gitconfig::remotes::{
    dirs_absolute, repository_paths_asking, system_consults, Env, Inputs, NotPortedWhy, Sources,
};
use crate::gitconfig::spellings::{read_remotes, rewrites_consulting};
use crate::gitconfig::stamped::config_unchanged;
use crate::gitconfig::tree::{Branch, Consulted};
use crate::gitfile_rule::follow::fsencode;
use crate::gitfile_rule::format::GitFacts;
use crate::githead::RefFs;
use crate::gitsystem::ask::Declined as AskDeclined;
use crate::gitsystem::record::{self, Natural, Refused};
use crate::gitsystem::sources::Fault;
use crate::location::capture::{Declined, Remotes};
use crate::location::leaves::local_key;
use crate::location_git::SourcesOnce;
use crate::pyvalue::PyStr;

/// What the reads take besides the two asks: the home and flavour, the
/// environment and the working directory `realpath` reads. What the git
/// on PATH reads of a format is asked ([`remotes_live`]'s `sources`),
/// not given.
pub struct Given<'a> {
    pub machine: &'a Machine<'a>,
    pub env: Env,
    pub cwd: Vec<u8>,
}

/// What the reads after `_repository_paths` are handed as the git's
/// format facts: none of them reads it
/// ([`crate::gitconfig::remotes::gather_consulting`]).
const UNREAD: GitFacts = GitFacts {
    release: None,
    reads_compat: None,
};

impl Given<'_> {
    fn inputs(&self, sources: Sources, asked_branch: Option<Branch>) -> Inputs<'_> {
        Inputs {
            machine: self.machine,
            env: self.env.clone(),
            sources,
            git: UNREAD,
            cwd: self.cwd.clone(),
            asked_branch,
        }
    }
}

fn not_ported(what: &str) -> Declined {
    Declined(format!("not ported: {what}"))
}

/// A path text as the OS is handed it, where its bytes decode back to the
/// same text (`os.fsdecode`), so the bytes stand for it in every file
/// named and every text that spells it. Under the Windows flavour a text
/// holding a surrogate is refused: `os.fsencode` there passes it through.
fn path_bytes(flavour: Flavour, text: &[u32]) -> Result<Vec<u8>, Declined> {
    let surrogate = |c: &u32| (0xD800..=0xDFFF).contains(c);
    let bytes = match flavour {
        Flavour::Windows if text.iter().any(surrogate) => None,
        _ => fsencode(text).filter(|b| code_points(b) == text),
    };
    bytes.ok_or_else(|| not_ported("a path git names that its bytes do not spell"))
}

/// A part of `git version` as `u32`, a larger one as `u32::MAX`: every
/// reader compares it with a release below that, so the answer is the
/// unbounded int's.
fn part(n: &Natural) -> u32 {
    n.as_str().parse().unwrap_or(u32::MAX)
}

/// `gitsystem.Sources` as the reads take it: each path through
/// `os.fsencode`, the version's parts saturated at `u32::MAX`. A path
/// whose bytes do not spell it declines (a record `gitsystem` wrote holds
/// only decoded texts).
pub fn remotes_sources(flavour: Flavour, found: &record::Sources) -> Result<Sources, Declined> {
    let path = |p: &PyStr| path_bytes(flavour, p);
    Ok(Sources {
        own: found.own.iter().map(path).collect::<Result<_, _>>()?,
        system: found.system.as_ref().map(path).transpose()?,
        prefix: found.prefix.as_ref().map(path).transpose()?,
        hasconfig: found.hasconfig,
        legacy: found.legacy,
        resets: found.resets,
        version: found
            .version
            .as_ref()
            .map(|v| (part(&v[0]), part(&v[1]), part(&v[2]))),
    })
}

/// `Sources.version[:2]`, saturated as [`remotes_sources`] saturates it:
/// what `gitsystem.is_at_least` compares.
pub fn release(found: &record::Sources) -> Option<(u32, u32)> {
    found.version.as_ref().map(|v| (part(&v[0]), part(&v[1])))
}

/// What one answer of `gitsystem.sources()` says of the format's reading:
/// `is_at_least` from its version ([`release`]), `reads_compat` its
/// `compat_differ`.
pub fn facts(found: &record::Sources) -> GitFacts {
    GitFacts {
        release: release(found),
        reads_compat: found.compat_differ,
    }
}

/// The class a raise of `gitsystem.sources()` carries.
fn fault(f: Fault) -> Declined {
    match f {
        Fault::Refused(Refused::Raises(e)) => Declined(e.name().to_owned()),
        Fault::Declined(AskDeclined::Raised(class)) => Declined(class.to_owned()),
        Fault::Refused(Refused::NotPorted) | Fault::Declined(AskDeclined::NotPorted) => {
            not_ported("the answer of gitsystem.sources")
        }
    }
}

fn why(w: NotPortedWhy) -> Declined {
    match w {
        NotPortedWhy::Raised => Declined("ValueError".to_owned()),
        other => not_ported(&format!("the remotes' reads ({other:?})")),
    }
}

/// `git symbolic-ref -q HEAD` as `_head_branch` asks it. A raise of
/// [`RunRaised::Other`] (a ValueError) declines: `_head_branch` catches
/// a ValueError where its ask sits inside its `try` (HEAD not read, a
/// chain past git's depth) and asks again, stamping the lists twice, but
/// not where the ask is its `except` clause's.
fn ask_branch(
    branch: &mut impl FnMut(&[u32]) -> Result<Branch, RunRaised>,
    git_dir: &[u32],
) -> Result<Branch, Declined> {
    branch(git_dir).map_err(|e| match e {
        RunRaised::ReadDeadline => Declined("ReadDeadline".to_owned()),
        RunRaised::AssertionError => Declined("AssertionError".to_owned()),
        RunRaised::Other => not_ported("a raise git's runner lets through"),
    })
}

/// `read_remotes(common_dir, git_dir, lambda u: remote_key(u, base))`:
/// the keys, the alias keys, the machine's config files named and why the
/// files do not settle the remotes, with the config files read, stamped.
/// `sources` is `gitsystem.sources`: asked once at each call the format's
/// judgement makes (`_git_is_at_least`, `_reads_compat`), first, and then
/// at most once more through `_sources_once`; `branch` is the git half of
/// `_asked_branch`. A directory that is not absolute declines before
/// anything is asked. A local key is [`local_key`]'s; where it
/// raises, the reference's `read_remotes` raises (its class), and under
/// the Windows flavour every repository with a local remote declines.
#[allow(clippy::too_many_arguments)]
pub fn remotes_live<F: Fs>(
    fs: &F,
    refs: &dyn RefFs,
    given: &Given,
    common_dir: &[u32],
    git_dir: &[u32],
    base: &[u32],
    mut sources: impl FnMut() -> Result<record::Sources, Fault>,
    mut branch: impl FnMut(&[u32]) -> Result<Branch, RunRaised>,
) -> Result<(Remotes, Files), Declined> {
    let flavour = given.machine.flavour;
    let common = path_bytes(flavour, common_dir)?;
    let gd = path_bytes(flavour, git_dir)?;
    if !dirs_absolute(flavour, &common, &gd) {
        return Err(why(NotPortedWhy::RelativeGitDir));
    }
    let own = {
        let mut ask = || sources().map(|found| facts(&found));
        repository_paths_asking(fs, flavour, &common, &gd, &mut ask).map_err(fault)?
    };
    let mut once = SourcesOnce::new(&mut sources);
    let mut converted: Option<Sources> = None;
    let mut asked: Option<Branch> = None;
    let found = loop {
        let consulted = Consulted::default();
        let inputs = given.inputs(converted.clone().unwrap_or_default(), asked.clone());
        let run = rewrites_consulting(fs, refs, &common, &gd, &inputs, own.clone(), &consulted);
        if consulted.get() && converted.is_none() {
            let answer = once.sources().map_err(fault)?;
            converted = Some(remotes_sources(flavour, answer)?);
            continue;
        }
        match run {
            Err(NotPortedWhy::AskedBranch) if asked.is_none() => {
                asked = Some(ask_branch(&mut branch, git_dir)?);
            }
            other => break other.map_err(why)?,
        }
    };
    let kept: RefCell<Option<Unresolved>> = RefCell::new(None);
    let key = |url: &[u32]| -> Option<PyStr> {
        if kept.borrow().is_some() {
            return None;
        }
        match remote_key(Some(url))? {
            RemoteKey::Hosted(k) => Some(k),
            local => match local_key(fs, flavour, &given.cwd, &local, Some(base)) {
                Ok(k) => k,
                Err(e) => {
                    *kept.borrow_mut() = Some(e);
                    None
                }
            },
        }
    };
    let keyed = read_remotes(found, &key);
    match kept.into_inner() {
        Some(Unresolved::Raised(e)) => return Err(Declined(e.name().to_owned())),
        Some(Unresolved::NotPorted) => {
            return Err(not_ported("a local remote key under the Windows flavour"))
        }
        None => {}
    }
    let remotes = Remotes {
        keys: keyed.keys,
        aliases: keyed.aliases,
        others: keyed.others,
        sources: keyed.sources.iter().map(|p| code_points(p)).collect(),
        files: keyed.files.clone(),
        declined: keyed.declined.as_deref().map(code_points),
    };
    Ok((remotes, keyed.files))
}

/// `config_unchanged(cap)`, `config_sources` and `config_files` the
/// capture's: `sources_unstamped` (`gitsystem.sources(stamp=False)`) is
/// asked only where the capture named machine files and
/// `_system_configs` gets past GIT_CONFIG_NOSYSTEM. A raise passes out.
pub fn config_unchanged_live<F: Fs>(
    fs: &F,
    given: &Given,
    config_sources: &[Vec<u8>],
    config_files: &Files,
    mut sources_unstamped: impl FnMut() -> Result<record::Sources, Fault>,
) -> Result<bool, Declined> {
    let sources = if !config_sources.is_empty() && system_consults(&given.env) {
        remotes_sources(given.machine.flavour, &sources_unstamped().map_err(fault)?)?
    } else {
        Sources::default()
    };
    config_unchanged(
        fs,
        &given.inputs(sources, None),
        config_sources,
        config_files,
    )
    .map_err(why)
}
