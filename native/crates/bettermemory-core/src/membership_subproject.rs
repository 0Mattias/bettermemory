//! The subprojects of the resolution ladder (`membership_resolve.py`
//! 1459-1563), unit mressub: `_subproject_line` (a part's question's
//! line, built from the question's id), `_nested_answer` (the latest
//! answered `join:` of the checkout's subproject questions about a
//! folder) and `_subproject` (the nested project files minted, bound,
//! flagged or questioned at a sighting, the parent answered and the
//! lines), with `Location.nested_files` (`membership_records.py`
//! 516-527) as the free function [`nested_files`].
//!
//! The methods are an inherent block of [`Membership`] kept outside
//! `src/membership/` and `src/membership_resolve/`, so the later
//! `_caller` binding (`mresrepo`) reaches `subproject` by its pinned
//! signature. No file is read, no path is resolved and no regular
//! expression is used.

use std::ops::ControlFlow;
use std::rc::Rc;

use crate::capture::location::{Location, ProjectFileRef};
use crate::capture::paths::{inside, norm};
use crate::capture::Kind;
use crate::membership::ladder::payload_of;
use crate::membership::proposals::{Line, Opening};
use crate::membership::queries::ProjectFileId;
use crate::membership::shared_heal::{log_each, MembershipLog};
use crate::membership::{Error, Membership, Query, Result2};
use crate::membership_lines::{line_subproject, Raised};
use crate::membership_records::paths::{basename, same_path};
use crate::membership_records::records::{
    Proposal, ANSWERED, COPIED_PART, SUBPROJECT_CONTRADICTION,
};
use crate::membership_rows::proposal_from;
use crate::pyvalue::{py_str_limited, PyError, PyStr, PyValue};
use crate::unicode::{cps, to_string};

/// The prefix of an accepted subproject answer.
const JOIN: &str = "join:";

/// `ValueError`'s text where `str()` of an int passes the digit limit.
const INT_DIGITS: &str = "Exceeds the limit (4300 digits) for integer string conversion; \
                          use sys.set_int_max_str_digits() to increase the limit";

/// `Location.nested_files`: the project files strictly inside the
/// repository, between the cwd and the root, nearest first; none for a
/// folder location or a location without a root.
pub fn nested_files(loc: &Location) -> Vec<&ProjectFileRef> {
    let Some(root) = &loc.root else {
        return Vec::new();
    };
    if loc.kind == Some(Kind::Folder) {
        return Vec::new();
    }
    loc.files
        .iter()
        .filter(|f| !same_path(&f.dir, root) && inside(&f.dir, root))
        .collect()
}

fn s(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

/// `str(value)` for an evidence value, Python's raise kept by its class.
fn py_text<E>(value: &PyValue) -> Result2<PyStr, E> {
    py_str_limited(value).map_err(|e| {
        let message = match e {
            PyError::ValueError if matches!(value, PyValue::Int(_)) => INT_DIGITS.to_string(),
            _ => String::new(),
        };
        Error::Raised(Raised {
            class: e.name(),
            message,
        })
    })
}

/// The three names `_subproject_line` reads, each read as
/// `self.project(id).name` reads it.
struct Names {
    bound: PyStr,
    base: PyStr,
    parent: PyStr,
}

impl<S: MembershipLog> Membership<S> {
    /// `_subproject_line(f, bound, base, parent)` (1459-1475): the line
    /// of a part's question for the question id `q`.
    pub fn subproject_line(
        &mut self,
        f: &ProjectFileRef,
        bound: &[u32],
        base: &[u32],
        parent: &[u32],
        q: &[u32],
    ) -> Result2<PyStr, S::Error> {
        let n = self.subproject_names(bound, base, parent)?;
        Ok(line_of(f, bound, &n, q))
    }

    fn subproject_names(
        &mut self,
        bound: &[u32],
        base: &[u32],
        parent: &[u32],
    ) -> Result2<Names, S::Error> {
        Ok(Names {
            bound: self.project(bound)?.name,
            base: self.project(base)?.name,
            parent: self.project(parent)?.name,
        })
    }

    /// `_nested_answer(checkout_id, directory)` (1478-1497): the answer
    /// past `join:` of the latest answered subproject question of the
    /// checkout whose evidence `dir` (through `str()`) is the folder,
    /// latest by `(len(id), id)`; None where there is none.
    pub fn nested_answer(
        &mut self,
        checkout_id: &[u32],
        directory: &[u32],
    ) -> Result2<Option<PyStr>, S::Error> {
        let rows = self.read(
            "proposals",
            &Query {
                where_: Some(vec![
                    (cps("checkout"), s(checkout_id)),
                    (cps("kind"), PyValue::str(SUBPROJECT_CONTRADICTION)),
                ]),
                ..Query::default()
            },
        )?;
        let (answered, join) = (cps(ANSWERED), cps(JOIN));
        let empty = PyValue::str("");
        let mut latest: Option<(usize, PyStr, PyStr)> = None;
        for row in &rows {
            let pr = proposal_from(row).map_err(Error::Raised)?;
            let Some(answer) = pr.answer.as_ref() else {
                continue;
            };
            if pr.state != answered || !answer.starts_with(&join) {
                continue;
            }
            let dir = py_text(pr.evidence.get("dir").unwrap_or(&empty))?;
            if !same_path(&dir, directory) {
                continue;
            }
            let later = latest
                .as_ref()
                .is_none_or(|(n, id, _)| (pr.id.len(), &pr.id) > (*n, id));
            if later {
                latest = Some((pr.id.len(), pr.id.clone(), answer[join.len()..].to_vec()));
            }
        }
        Ok(latest.map(|(_, _, a)| a))
    }

    /// `_subproject(loc, k, pid)` (1500-1563): the nested project files,
    /// outermost first, each flagged where an accepted answer names its
    /// binding or its binding's chain holds the base, minted and bound
    /// where unbound, or questioned (one open subproject question per
    /// checkout) where bound outside the chain, which stops the walk.
    /// Answers the parent where it differs from `pid`, and the lines.
    pub fn subproject(
        &mut self,
        loc: &Location,
        k: &crate::membership_records::records::Checkout,
        pid: &[u32],
        file: ProjectFileId<'_>,
    ) -> Result2<(Option<PyStr>, Vec<PyStr>), S::Error> {
        let nested = nested_files(loc);
        if nested.is_empty() || loc.kind == Some(Kind::Folder) {
            return Ok((None, Vec::new()));
        }
        let mut parent = pid.to_vec();
        let mut base = pid.to_vec();
        let mut lines: Vec<PyStr> = Vec::new();
        for f in nested.into_iter().rev() {
            let accepted = self.nested_answer(&k.id, &f.dir)?;
            let bound = self.file_binding_read(&f.id)?;
            if let (Some(a), Some(b)) = (&accepted, &bound) {
                if *b == self.canon(a)? {
                    lines.extend(self.file_flag(f, b)?);
                    parent = b.clone();
                    base = b.clone();
                    continue;
                }
            }
            let Some(bound) = bound else {
                let name = if f.name.is_empty() {
                    basename(&f.dir)
                } else {
                    f.name.clone()
                };
                let tenant = self.project(&parent)?.tenant;
                let sp = self.mint_project(
                    &name,
                    &cps("nested_file"),
                    None,
                    Some(parent.clone()),
                    tenant,
                    false,
                    false,
                )?;
                let mut evidence = cps("nested file ");
                evidence.extend_from_slice(&f.path);
                evidence.extend(cps(" in checkout "));
                evidence.extend_from_slice(&k.id);
                self.bind_file(
                    &f.id,
                    &sp.id,
                    &evidence,
                    f.boundary,
                    Some(&k.id),
                    Some(&f.dir),
                )?;
                parent = sp.id;
                continue;
            };
            let mut original = None;
            if self.chain_of(Some(&bound))?.contains(&base) {
                original = self.copied_from(f, loc, file)?;
                let one = match &original {
                    None => true,
                    Some(o) => self.said_one_part(&f.id, &f.dir, o)?,
                };
                if one {
                    lines.extend(self.file_flag(f, &bound)?);
                    parent = bound;
                    continue;
                }
            }
            let kind = cps(SUBPROJECT_CONTRADICTION);
            if !self
                .open_proposals(Some(&k.id))?
                .iter()
                .any(|x| x.kind == kind)
            {
                self.ask_subproject(f, k, &bound, &base, &parent, original)?;
            }
            break;
        }
        let answer = (parent != pid).then_some(parent);
        Ok((answer, lines))
    }

    /// The `_open_proposal` call of `_subproject`. The line's names are
    /// read before the call, from the projects the walk has just read;
    /// where one is missing, the reference raises its KeyError from
    /// inside `_open_proposal` once the open questions are read and the
    /// id minted, so those two store calls are made first here too.
    fn ask_subproject(
        &mut self,
        f: &ProjectFileRef,
        k: &crate::membership_records::records::Checkout,
        bound: &[u32],
        base: &[u32],
        parent: &[u32],
        original: Option<PyStr>,
    ) -> Result2<(), S::Error> {
        let names = match self.subproject_names(bound, base, parent) {
            Ok(n) => n,
            Err(e) => {
                self.open_proposals(Some(&k.id))?;
                self.store
                    .next_membership_id("proposals", "Q")
                    .map_err(Error::Store)?;
                return Err(e);
            }
        };
        let line = |q: &[u32]| line_of(f, bound, &names, q);
        let kind = cps(SUBPROJECT_CONTRADICTION);
        let (key, reason) = match &original {
            None => ("file", kind.clone()),
            Some(_) => ("copied_file", cps(COPIED_PART)),
        };
        let mut evidence = vec![
            (PyValue::str(key), s(&f.id)),
            (PyValue::str("dir"), s(&f.dir)),
            (PyValue::str("path"), s(&f.path)),
            (PyValue::str("parent"), s(parent)),
            (PyValue::str("name"), s(&f.name)),
        ];
        evidence.extend(original.map(|o| (PyValue::str("original"), PyValue::Str(o))));
        let opening = Opening {
            checkout: Some(k.id.clone()),
            kind,
            candidates: vec![bound.to_vec()],
            evidence,
            reason,
            line: Line::Of(&line),
            distinct: None,
        };
        self.open_proposal_with(&opening, None)?;
        Ok(())
    }
}

impl<S: MembershipLog> Membership<S> {
    /// `_copied_from(f, loc)`: the folder of this checkout that a part was
    /// bound in, where `f` in another folder is a copy of its file.
    fn copied_from(
        &mut self,
        f: &ProjectFileRef,
        loc: &Location,
        file: ProjectFileId<'_>,
    ) -> Result2<Option<PyStr>, S::Error> {
        let Some(here) = loc.root.as_ref().filter(|r| !r.is_empty()) else {
            return Ok(None);
        };
        if loc.machine != self.machine || !self.reads_here() {
            return Ok(None);
        }
        let row = self.read(
            "project_files",
            &Query {
                where_: Some(vec![(cps("file_id"), s(&f.id))]),
                ..Query::default()
            },
        )?;
        if let Some(PyValue::Str(said)) = row.first().and_then(|r| r.get("evidence")) {
            let nested = [cps("nested file "), f.path.clone(), cps(" in ")].concat();
            let declared = [cps(" in "), f.dir.clone()].concat();
            if said.starts_with(&nested) || said.ends_with(&declared) {
                return Ok(None);
            }
        }
        let mut place: Option<(PyStr, PyStr)> = None;
        let log = Rc::clone(&self.store);
        let id = to_string(&f.id).unwrap_or_default();
        log_each(&*log, Some(&["project_file_bound"]), None, |row| {
            if row.payload.contains(&id) {
                let payload = payload_of(&row.payload)?;
                let ours = matches!(payload.get("file_id"), Some(PyValue::Str(x)) if *x == f.id);
                if let (true, Some(PyValue::Str(at)), Some(PyValue::Str(dir))) =
                    (ours, payload.get("checkout"), payload.get("dir"))
                {
                    place = Some((at.clone(), dir.clone()));
                }
            }
            Ok(ControlFlow::Continue(()))
        })?;
        let Some((at, folder)) = place else {
            return Ok(None);
        };
        let views = match self.checkout(&at) {
            Ok(k) => k.views,
            Err(Error::Raised(e)) if e.class == "KeyError" => return Ok(None),
            Err(e) => return Err(e),
        };
        let Some(root) = views.iter().find(|v| inside(&folder, &v.path)) else {
            return Ok(None);
        };
        let mut original = norm(here);
        original.extend_from_slice(&norm(&folder)[norm(&root.path).len()..]);
        let copy = !same_path(&original, &f.dir) && id_in(file, &original).as_ref() == Some(&f.id);
        Ok(copy.then_some(original))
    }

    /// `_copy_is_gone(pr)`: whether the question is about a copied part's
    /// file that no longer is one.
    pub(crate) fn copy_is_gone(&self, pr: &Proposal, file: ProjectFileId<'_>) -> bool {
        if pr.reason != cps(COPIED_PART) || !self.reads_here() {
            return false;
        }
        let text = |key: &str| match pr.evidence.get(key) {
            Some(PyValue::Str(t)) => Some(t.clone()),
            _ => None,
        };
        let wanted = text("copied_file");
        ["dir", "original"]
            .iter()
            .any(|at| text(at).and_then(|folder| id_in(file, &folder)) != wanted)
    }
}

impl<S: MembershipLog> Membership<S> {
    /// `_said_one_part(file_id, copy, original)`: whether a join answered in
    /// some checkout that the part in `original` and the copy of its project
    /// file in `copy` are one.
    fn said_one_part(
        &mut self,
        file_id: &[u32],
        copy: &[u32],
        original: &[u32],
    ) -> Result2<bool, S::Error> {
        let (here, bound) = (apart(copy, original), self.file_binding_read(file_id)?);
        let rows = self.read(
            "proposals",
            &Query {
                where_: Some(vec![
                    (cps("kind"), PyValue::str(SUBPROJECT_CONTRADICTION)),
                    (cps("state"), PyValue::str(ANSWERED)),
                ]),
                ..Query::default()
            },
        )?;
        let join = cps(JOIN);
        for row in &rows {
            let pr = proposal_from(row).map_err(Error::Raised)?;
            let Some(part) = pr.answer.as_ref().and_then(|a| a.strip_prefix(&join[..])) else {
                continue;
            };
            if pr.reason != cps(COPIED_PART)
                || !matches!(pr.evidence.get("copied_file"), Some(PyValue::Str(x)) if x == file_id)
                || Some(self.canon(part)?) != bound
            {
                continue;
            }
            let at = |key: &str| py_text(pr.evidence.get(key).unwrap_or(&PyValue::None));
            if apart(&at("dir")?, &at("original")?) == here {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether the open question `pr` is about a copied part of which that
    /// was said since in another checkout.
    pub(crate) fn copy_is_one_part(&mut self, pr: &Proposal) -> Result2<bool, S::Error> {
        if pr.reason != cps(COPIED_PART) {
            return Ok(false);
        }
        let at = |key: &str| py_text(pr.evidence.get(key).unwrap_or(&PyValue::None));
        self.said_one_part(&at("copied_file")?, &at("dir")?, &at("original")?)
    }
}

/// `_said_one_part`'s `apart`: the names of two folders from where their
/// paths part.
fn apart(a: &[u32], b: &[u32]) -> (Vec<PyStr>, Vec<PyStr>) {
    let names = |path: &[u32]| -> Vec<PyStr> {
        let spelled = norm(path);
        let posix = spelled.first() == Some(&u32::from(b'/'));
        spelled
            .split(|&c| c == u32::from(b'/') || (!posix && c == u32::from(b'\\')))
            .map(<[u32]>::to_vec)
            .collect()
    };
    let (one, two) = (names(a), names(b));
    let same = one.iter().zip(&two).take_while(|(x, y)| x == y).count();
    (one[same..].to_vec(), two[same..].to_vec())
}

/// `_file_id_in(folder)`: None too where the read fails.
fn id_in(file: ProjectFileId<'_>, folder: &[u32]) -> Option<PyStr> {
    file(folder).ok().flatten()
}

fn line_of(f: &ProjectFileRef, bound: &[u32], n: &Names, q: &[u32]) -> PyStr {
    line_subproject(
        &f.path,
        &n.bound,
        bound,
        &n.base,
        &n.parent,
        &f.dir,
        Some(q),
    )
}
