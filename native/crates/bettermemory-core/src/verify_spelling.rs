//! `verify_spelling.py` whole (see the README's "The spellings a claim's
//! path is read under and the literal floor"):
//!
//! - [`git_bool`] (reference lines 35-46): a boolean environment value as
//!   git reads it;
//! - [`literal_pathspecs`] (49-67): the names spelled `:(literal)`, the
//!   value of `GIT_LITERAL_PATHSPECS` given;
//! - [`Spelled`] (70-85): the spellings each spec is read under, as
//!   `verify::weak::Spelling`;
//! - [`spelled`] (88-149), [`held`] (`_held`, 152-186) and `_changed`
//!   (189-200): which spellings a claim's path is read under, from one
//!   `cat-file --batch-check` under the anchor's tree or HEAD, and on
//!   dates past the spellings bound from the author-date pairs reader
//!   ([`PairsReader`], given).

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::claims::{lone_surrogate, spellings_capped, stored_spellings};
use crate::datetime::DateTime;
use crate::fsdata::Flavour;
use crate::origin_dates::is_full_commit_sha;
use crate::origin_git::{self, OriginRunner, Output};
use crate::origin_history::AS_STORED_PATHS;
use crate::origin_reach::{self, repo_toplevel, Reads};
use crate::pyvalue::{int_from_str, PyStr, PyValue};
use crate::response_write::{fsencode_as, FsEncoding};
use crate::unicode::{cps, is_space, lower};
use crate::verify::weak::{LiteralPathspecs, Spelling};

/// `git_bool(value)`: unset or empty is false; `true`, `yes`, `on` (after
/// `str.strip` and `str.lower`) and a nonzero `int()` are true.
pub fn git_bool(value: Option<&[u32]>) -> bool {
    let Some(value) = value else {
        return false;
    };
    let word = match value.iter().position(|&c| !is_space(c)) {
        None => Vec::new(),
        Some(start) => {
            let end = value.iter().rposition(|&c| !is_space(c)).unwrap_or(start) + 1;
            lower(&value[start..end])
        }
    };
    if ["true", "yes", "on"].iter().any(|w| word == cps(w)) {
        return true;
    }
    match int_from_str(&word) {
        Ok(PyValue::Int(ref text)) => text.bytes().any(|b| b.is_ascii_digit() && b != b'0'),
        _ => false,
    }
}

/// `literal_pathspecs(names)`: each name with the `:(literal)` magic, or
/// the names as they stand where `env`, the value of
/// `GIT_LITERAL_PATHSPECS`, is true as [`git_bool`] reads it.
pub fn literal_pathspecs(names: &[PyStr], env: Option<&[u32]>) -> Vec<PyStr> {
    if git_bool(env) {
        return names.to_vec();
    }
    let magic = cps(":(literal)");
    names
        .iter()
        .map(|name| [&magic[..], name].concat())
        .collect()
}

/// `Spelled`: the spellings of each spec in `chosen` (a spec not in it
/// has its own alone), and whether a spec past the spellings bound was
/// found in none of its forms.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spelled {
    pub chosen: BTreeMap<PyStr, Vec<PyStr>>,
    pub declined: bool,
}

impl Spelling for Spelled {
    fn of(&self, spec: &[u32]) -> Vec<PyStr> {
        match self.chosen.get(spec) {
            Some(forms) => forms.clone(),
            None => vec![spec.to_vec()],
        }
    }
    fn declined(&self) -> bool {
        self.declined
    }
}

/// `origin_dates.commit_author_sha_pairs_touching_pathspecs(cwd,
/// pathspecs, toplevel=)`: the `(author instant, sha)` pairs, ascending,
/// of the commits touching `pathspecs`; None where git did not answer.
/// With `toplevel` None the reader resolves the root itself.
pub trait PairsReader {
    fn pairs(
        &mut self,
        runner: &mut OriginRunner<'_>,
        reads: &mut dyn Reads,
        cwd: &[u32],
        pathspecs: &[PyStr],
        toplevel: Option<&[u32]>,
    ) -> Result<Option<Vec<(DateTime, PyStr)>>, origin_reach::Error>;
}

/// What `spelled` reads beside its arguments: git, the reads
/// `repo_toplevel` takes, the literal-pathspec closure and the pairs.
pub struct SpellGit<'a, 'r> {
    pub runner: &'a mut OriginRunner<'r>,
    pub reads: &'a mut dyn Reads,
    pub literal: LiteralPathspecs<'a>,
    pub pairs: &'a mut dyn PairsReader,
}

/// A path as `subprocess` hands it to the system under `flavour`.
pub(crate) fn encoded(flavour: Flavour, text: &[u32]) -> Result<Vec<u8>, origin_git::Error> {
    let encoding = match flavour {
        Flavour::Posix => FsEncoding::SurrogateEscape,
        Flavour::Windows => FsEncoding::SurrogatePass,
    };
    fsencode_as(text, encoding).ok_or(origin_git::Error::UnicodeEncode)
}

/// `spelled(cwd, specs, toplevel=, anchor=, since=)`.
pub fn spelled(
    git: &mut SpellGit<'_, '_>,
    cwd: &[u32],
    specs: &[PyStr],
    toplevel: Option<&[u32]>,
    anchor: Option<&[u32]>,
    since: Option<&DateTime>,
) -> Result<Spelled, origin_reach::Error> {
    let mut seen = HashSet::new();
    let variant: Vec<&PyStr> = specs
        .iter()
        .filter(|spec| seen.insert(*spec))
        .filter(|spec| stored_spellings(spec).len() > 1 || spellings_capped(spec))
        .collect();
    if variant.is_empty() {
        return Ok(Spelled::default());
    }
    let capped: Vec<&PyStr> = variant
        .iter()
        .copied()
        .filter(|spec| spellings_capped(spec))
        .collect();
    if anchor.is_none() && capped.is_empty() {
        let chosen = variant
            .iter()
            .map(|spec| ((*spec).clone(), stored_spellings(spec)))
            .collect();
        return Ok(Spelled {
            chosen,
            declined: false,
        });
    }
    let flavour = git.reads.flavour();
    let toplevel = match toplevel {
        Some(given) => Some(given.to_vec()),
        None => {
            let at = encoded(flavour, cwd)?;
            repo_toplevel(git.runner, git.reads, Some(&at))?
        }
    };
    let looked_at = if anchor.is_some() { &variant } else { &capped };
    let mut looked = BTreeSet::new();
    for spec in looked_at {
        if spellings_capped(spec) {
            looked.extend(stored_spellings(spec));
        } else {
            looked.insert((*spec).clone());
        }
    }
    let head = cps("HEAD");
    let tree = anchor.unwrap_or(&head);
    let held = match &toplevel {
        None => None,
        Some(top) => held(git.runner, flavour, top, tree, &looked)?,
    };
    let mut chosen = BTreeMap::new();
    let mut declined = false;
    for spec in variant {
        let forms = stored_spellings(spec);
        let choice = if anchor.is_some() && held.as_ref().is_some_and(|h| h.contains(spec)) {
            vec![spec.clone()]
        } else if !spellings_capped(spec)
            || held
                .as_ref()
                .is_some_and(|h| forms.iter().any(|form| h.contains(form)))
            || (anchor.is_none() && changed(git, cwd, &forms, toplevel.as_deref(), since)?)
        {
            forms
        } else {
            declined = true;
            Vec::new()
        };
        chosen.insert(spec.clone(), choice);
    }
    Ok(Spelled { chosen, declined })
}

/// `_held(toplevel, rev, names)`: the names among `names` whose
/// `<rev>:<name>` git's `cat-file --batch-check=%(objectname)` answers
/// with a full hash, asked in code point order; a name holding a line
/// break or a lone surrogate is not asked. None where git did not answer
/// or answered another count of lines. A `rev` that UTF-8 cannot encode
/// is the reference's UnicodeEncodeError.
pub fn held(
    runner: &mut OriginRunner<'_>,
    flavour: Flavour,
    toplevel: &[u32],
    rev: &[u32],
    names: &BTreeSet<PyStr>,
) -> Result<Option<BTreeSet<PyStr>>, origin_git::Error> {
    let asked: Vec<&PyStr> = names
        .iter()
        .filter(|name| !name.contains(&10) && !name.contains(&13) && lone_surrogate(name).is_none())
        .collect();
    if asked.is_empty() {
        return Ok(Some(BTreeSet::new()));
    }
    let mut text = Vec::new();
    for name in &asked {
        text.extend_from_slice(rev);
        text.push(u32::from(b':'));
        text.extend_from_slice(name);
        text.push(10);
    }
    let stdin: String = text
        .iter()
        .map(|&c| char::from_u32(c).ok_or(origin_git::Error::UnicodeEncode))
        .collect::<Result<_, _>>()?;
    let at = encoded(flavour, toplevel)?;
    let mut args: Vec<PyStr> = AS_STORED_PATHS.iter().map(|w| cps(w)).collect();
    args.push(cps("cat-file"));
    args.push(cps("--batch-check=%(objectname)"));
    let options = Output {
        timeout: 5.0,
        empty_ok: true,
        stdin: Some(stdin.as_bytes()),
        ..Output::default()
    };
    let Some(raw) = runner.output(&at, &args, options)? else {
        return Ok(None);
    };
    let lines: Vec<&[u32]> = raw.split(|&c| c == 10).collect();
    if lines.len() != asked.len() {
        return Ok(None);
    }
    Ok(Some(
        asked
            .into_iter()
            .zip(lines)
            .filter(|(_, line)| is_full_commit_sha(line))
            .map(|(name, _)| name.clone())
            .collect(),
    ))
}

/// `_changed(cwd, names, toplevel, since)`: whether the last pair the
/// reader answers over `names` made literal is later than `since` (a
/// naive `since` read as UTC). The reader builds every instant from
/// `%at`, so each is aware; a naive one would be read as UTC.
fn changed(
    git: &mut SpellGit<'_, '_>,
    cwd: &[u32],
    names: &[PyStr],
    toplevel: Option<&[u32]>,
    since: Option<&DateTime>,
) -> Result<bool, origin_reach::Error> {
    let Some(since) = since else {
        return Ok(false);
    };
    let since = since.assume_utc().instant_us();
    let pathspecs = (git.literal)(names);
    let pairs = git
        .pairs
        .pairs(git.runner, git.reads, cwd, &pathspecs, toplevel)?;
    Ok(pairs
        .as_ref()
        .and_then(|p| p.last())
        .is_some_and(|(when, _)| when.assume_utc().instant_us() > since))
}
