//! A plain folder's resolution (`membership_resolve.py` 1569-1804), unit
//! mresfolder: `_resolve_folder` (a folder project's checkout found by
//! its object, asked about, minted at first sight, declared, re-keyed or
//! joined on F and C), `_asked_folder` (the folder checkout an open
//! first-sight question names), `_declared_folder` and `_declared_dirs`
//! (the folders a declaration bound the project file in).
//!
//! The methods are an inherent block of [`Membership`] kept outside
//! `src/membership/`, so the later `SightRungs` binding (`mresrepo`)
//! finds `resolve_folder` here. `_ask` and `_caller` are the caller's
//! [`SightRungs`]. Two effects are arguments ([`FolderReads`]): rung two
//! (`_by_object(loc)`, which needs `loc.history` and `_shared_remint`
//! the caller holds) and the spelling `prefetch_declared` kept for a
//! declared folder in the open liveness span (the reference's
//! `self._live[(_DECLARED, folder)]`), whose storage is the later unit
//! mresprefetch's. `_DIR_PATHS` is a [`Flavour`]: the host's in
//! `resolve_folder` and `declared_folder`, any in their `_in` forms.

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::rc::Rc;

use crate::capture::location::{Location, ObjectKey, Sameness};
use crate::fsdata::Flavour;
use crate::json;
use crate::location_witness::py_eq;
use crate::membership::ladder::key_dict;
use crate::membership::shared_heal::{log_each, MembershipLog};
use crate::membership::sight::{Ask, Call, SightResult, SightRungs, Witnesses};
use crate::membership::vocab::{B, C, CONTENT_MATCH, F, GLOBAL, GLOBAL_OUTCOME, NEW, SILENT};
use crate::membership::{Error, Membership, Result2};
use crate::membership_lines::{line_new_folder, Raised, WORDS};
use crate::membership_records::paths::{basename, dir_key, same_path};
use crate::membership_records::records::{manifest_match, Checkout, FIRST_SIGHT, FOLDER};
use crate::membership_records::same_number;
use crate::membership_rows::{root_file, signature};
use crate::pyvalue::{PyStr, PyValue};
use crate::store::caller::Resolution;
use crate::unicode::{cps, to_string};

/// `_DECLARED` (1785): the key under which `prefetch_declared` keeps a
/// declared folder's spelling beside the views' liveness.
pub const DECLARED: &str = "declared_dir";

/// `_by_object(loc)`: the checkout rung two continues, how aside.
pub type ByObject<'a, S> = &'a mut dyn FnMut(
    &mut Membership<S>,
    &Location,
) -> Result2<
    Option<Checkout>,
    <S as crate::membership::MembershipStore>::Error,
>;

/// The spelling `prefetch_declared` kept for a declared folder in the
/// open liveness span; None outside a span or where none was kept.
pub type Declared<'a> = &'a dyn Fn(&[u32]) -> Option<PyStr>;

/// What `_resolve_folder` reads past the store.
pub struct FolderReads<'a, S: MembershipLog> {
    pub by_object: ByObject<'a, S>,
    pub declared: Declared<'a>,
}

fn s(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

fn is(text: &[u32], word: &str) -> bool {
    text.iter().copied().eq(word.chars().map(u32::from))
}

/// `loc.root or loc.cwd`.
fn here(loc: &Location) -> &PyStr {
    match &loc.root {
        Some(r) if !r.is_empty() => r,
        _ => &loc.cwd,
    }
}

fn key(k: Option<&ObjectKey>) -> PyValue {
    k.map_or(PyValue::None, key_dict)
}

/// `"+".join(sorted(codes))` after `head`.
fn rule_of(head: &str, codes: &BTreeSet<PyStr>) -> PyStr {
    let parts: Vec<PyStr> = codes.iter().cloned().collect();
    let mut rule = cps(head);
    rule.extend(parts.join(&u32::from(b'+')));
    rule
}

fn word_f() -> &'static str {
    WORDS.iter().find(|(k, _)| *k == F).map_or("", |(_, w)| *w)
}

impl<S: MembershipLog> Membership<S> {
    /// `_resolve_folder(loc, enclosing, tenant)` (1569-1707) with the
    /// host's `_DIR_PATHS`.
    pub fn resolve_folder(
        &mut self,
        rungs: &mut dyn SightRungs<S>,
        loc: &Location,
        enclosing: &[PyStr],
        tenant: Option<&[u32]>,
        reads: FolderReads<'_, S>,
    ) -> SightResult<Resolution, S::Error> {
        self.resolve_folder_in(Flavour::host(), rungs, loc, enclosing, tenant, reads)
    }

    /// `_resolve_folder` with `dir_paths` as `_DIR_PATHS`.
    pub fn resolve_folder_in(
        &mut self,
        dir_paths: Flavour,
        rungs: &mut dyn SightRungs<S>,
        loc: &Location,
        enclosing: &[PyStr],
        tenant: Option<&[u32]>,
        reads: FolderReads<'_, S>,
    ) -> SightResult<Resolution, S::Error> {
        let Some(f) = root_file(loc).cloned() else {
            return Ok(Resolution {
                outcome: cps(GLOBAL_OUTCOME),
                project: Some(cps(GLOBAL)),
                checkout: None,
                rule: cps("outside_repository"),
                proposal: None,
                candidates: Vec::new(),
                witnesses: Vec::new(),
                chain: enclosing.to_vec(),
                tenant: tenant.map(<[u32]>::to_vec),
                lines: Vec::new(),
                rows: Vec::new(),
                remint_token: false,
            });
        };
        let mut found = (reads.by_object)(self, loc)?;
        if found.is_none() {
            found = self.asked_folder(loc)?;
        }
        if let Some(k) = found.filter(|k| is(&k.kind, FOLDER)) {
            let mut k = self.touch_view(k, loc)?;
            if loc.manifest.is_some() && loc.manifest != k.manifest {
                k = self.put_checkout(Checkout {
                    manifest: loc.manifest.clone(),
                    ..k
                })?;
            }
            return self.call_silent(
                rungs,
                &k,
                loc,
                &cps("folder_object"),
                enclosing,
                tenant,
                None,
            );
        }
        let Some(bound) = self.file_binding_read(&f.id)? else {
            let name = if f.name.is_empty() {
                basename(here(loc))
            } else {
                f.name.clone()
            };
            let p = self.mint_project(
                &name,
                &cps("folder_file_first_sight"),
                None,
                enclosing.first().cloned(),
                tenant.map(<[u32]>::to_vec),
                true,
                false,
            )?;
            let mut evidence = cps("first sight of ");
            evidence.extend_from_slice(&f.path);
            self.bind_file(&f.id, &p.id, &evidence, f.boundary, None, Some(&f.dir))?;
            let k = self.register(loc, &p.id, &cps("new_folder"))?;
            self.event(
                "resolution_new",
                vec![
                    ("checkout", s(&k.id)),
                    ("project", s(&p.id)),
                    ("reused_path", PyValue::Bool(false)),
                ],
            )?;
            let lines = [line_new_folder(here(loc), &p.name, &p.id)];
            return rungs.caller(
                self,
                &k,
                loc,
                Call {
                    rule: &cps("new_folder"),
                    outcome: NEW,
                    enclosing,
                    tenant,
                    lines: &lines,
                    proposal: None,
                    candidates: &[],
                    witnesses: None,
                },
            );
        };
        if self.declared_folder_in(dir_paths, &f.id, &bound, loc, reads.declared)? {
            let k = self.register(loc, &bound, &cps("declared_folder"))?;
            self.event(
                "resolution_joined",
                vec![
                    ("checkout", s(&k.id)),
                    ("project", s(&bound)),
                    (
                        "witnesses",
                        PyValue::List(vec![PyValue::str(F), PyValue::str("declaration")]),
                    ),
                ],
            )?;
            return self.call_silent(
                rungs,
                &k,
                loc,
                &cps("declared_folder"),
                enclosing,
                tenant,
                None,
            );
        }
        let mut codes: BTreeSet<PyStr> = BTreeSet::from([cps(F)]);
        let mut rekey: Option<Checkout> = None;
        for kk in self.checkouts_of(&bound)? {
            if !is(&kk.kind, FOLDER) || kk.machine != loc.machine {
                continue;
            }
            if manifest_match(loc.manifest.as_ref(), kk.manifest.as_ref()) >= CONTENT_MATCH {
                codes.insert(cps(C));
            }
            let at_path = kk.views.iter().any(|v| same_path(&v.path, here(loc)));
            if at_path && self.live_view(&kk).is_none() {
                codes.insert(cps(B));
                rekey = Some(kk);
            }
        }
        let witnesses: Witnesses = vec![(bound.clone(), codes.iter().cloned().collect())];
        let bp = self.project(&bound)?;
        let expected = if bp.boundary {
            match bp.parent.as_ref().filter(|p| !p.is_empty()) {
                Some(parent) => {
                    let canon = self.canon(parent)?;
                    self.project(&canon)?.tenant
                }
                None => None,
            }
        } else {
            bp.tenant.clone()
        };
        if expected.as_deref() != tenant {
            return rungs.ask(
                self,
                loc,
                Ask {
                    pids: std::slice::from_ref(&bound),
                    witnesses: &witnesses,
                    reason: &cps("boundary"),
                    evidence: &cps("a project of another boundary"),
                    enclosing,
                    tenant,
                    lines: &[],
                },
            );
        }
        if let Some(r) = rekey
            .as_ref()
            .filter(|r| same_number(r.object_key.as_ref(), loc.object_key.as_ref()))
        {
            let k = self.touch_view(r.clone(), loc)?;
            return self.call_silent(
                rungs,
                &k,
                loc,
                &cps("folder_object"),
                enclosing,
                tenant,
                None,
            );
        }
        if let Some(r) = rekey {
            let old = r.object_key.clone();
            let r = self.put_checkout(Checkout {
                object_key: loc.object_key.clone(),
                ..r
            })?;
            self.event(
                "checkout_rekeyed",
                vec![
                    ("checkout", s(&r.id)),
                    ("path", loc.root.as_deref().map_or(PyValue::None, s)),
                    ("old_object", key(old.as_ref())),
                    ("new_object", key(loc.object_key.as_ref())),
                    ("evidence", PyValue::str("file and same path")),
                ],
            )?;
            let rule = rule_of("rekeyed:", &codes);
            return self.call_silent(rungs, &r, loc, &rule, enclosing, tenant, None);
        }
        if codes.len() >= 2 {
            let rule = rule_of("join:", &codes);
            let k = self.register(loc, &bound, &rule)?;
            self.event(
                "resolution_joined",
                vec![
                    ("checkout", s(&k.id)),
                    ("project", s(&bound)),
                    (
                        "witnesses",
                        PyValue::List(codes.iter().map(|c| s(c)).collect()),
                    ),
                ],
            )?;
            return self.call_silent(rungs, &k, loc, &rule, enclosing, tenant, Some(&witnesses));
        }
        let mut evidence = cps(word_f());
        evidence.extend(cps(" and none of its files"));
        rungs.ask(
            self,
            loc,
            Ask {
                pids: std::slice::from_ref(&bound),
                witnesses: &witnesses,
                reason: &cps("one_witness"),
                evidence: &evidence,
                enclosing,
                tenant,
                lines: &[],
            },
        )
    }

    /// `_caller(k, loc, rule, SILENT, enclosing, tenant, witnesses=...)`.
    #[allow(clippy::too_many_arguments)]
    fn call_silent(
        &mut self,
        rungs: &mut dyn SightRungs<S>,
        k: &Checkout,
        loc: &Location,
        rule: &[u32],
        enclosing: &[PyStr],
        tenant: Option<&[u32]>,
        witnesses: Option<&Witnesses>,
    ) -> SightResult<Resolution, S::Error> {
        rungs.caller(
            self,
            k,
            loc,
            Call {
                rule,
                outcome: SILENT,
                enclosing,
                tenant,
                lines: &[],
                proposal: None,
                candidates: &[],
                witnesses,
            },
        )
    }

    /// `_asked_folder(loc)` (1710-1752): the first folder checkout at the
    /// location's object on its machine whose object key birth time
    /// cannot tell from it, seen at this path on this machine, with an
    /// open first-sight question on the signature the location shows now.
    pub fn asked_folder(&mut self, loc: &Location) -> Result2<Option<Checkout>, S::Error> {
        let (Some(key), Some(_)) = (loc.object_key.as_ref(), root_file(loc)) else {
            return Ok(None);
        };
        let asked = signature(loc);
        let at = vec![
            (cps("machine"), s(&loc.machine)),
            (cps("object_device"), s(&key.device)),
            (cps("object_inode"), s(&key.inode)),
        ];
        for k in self.checkouts_where(Some(at), None)? {
            let unproven = k
                .object_key
                .as_ref()
                .is_some_and(|own| own.compare(Some(key)) == Sameness::Unproven);
            if !is(&k.kind, FOLDER)
                || !unproven
                || !k
                    .views_on(&loc.machine)
                    .iter()
                    .any(|v| same_path(&v.path, here(loc)))
            {
                continue;
            }
            let open = self.open_proposals(Some(&k.id))?;
            if open.iter().any(|pr| {
                is(&pr.kind, FIRST_SIGHT)
                    && pr
                        .signature
                        .as_ref()
                        .is_some_and(|sig| py_eq(&PyValue::Tuple(sig.clone()), &asked))
            }) {
                return Ok(Some(k));
            }
        }
        Ok(None)
    }

    /// `_declared_folder(file_id, project_id, loc)` (1755-1782) with the
    /// host's `_DIR_PATHS`.
    pub fn declared_folder(
        &mut self,
        file_id: &[u32],
        project_id: &[u32],
        loc: &Location,
        declared: Declared<'_>,
    ) -> Result2<bool, S::Error> {
        self.declared_folder_in(Flavour::host(), file_id, project_id, loc, declared)
    }

    /// `_declared_folder` with `dir_paths` as `_DIR_PATHS`: false where
    /// the project has a checkout; else whether a declared folder, as
    /// stored or as `declared` spells it, is the location's folder.
    pub fn declared_folder_in(
        &mut self,
        dir_paths: Flavour,
        file_id: &[u32],
        project_id: &[u32],
        loc: &Location,
        declared: Declared<'_>,
    ) -> Result2<bool, S::Error> {
        if !self.checkouts_of(project_id)?.is_empty() {
            return Ok(false);
        }
        let at = dir_key(dir_paths, here(loc));
        for folder in self.declared_dirs(file_id)? {
            if dir_key(dir_paths, &folder) == at {
                return Ok(true);
            }
            if declared(&folder).is_some_and(|read| dir_key(dir_paths, &read) == at) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `_declared_dirs(file_id)` (1788-1804): the stored folders of the
    /// `project_file_bound` rows a declaration wrote for the file, in log
    /// order. A row whose raw payload does not hold the id is passed over
    /// unread; a payload `json.loads` refuses raises by its class.
    pub fn declared_dirs(&mut self, file_id: &[u32]) -> Result2<Vec<PyStr>, S::Error> {
        let mut out = Vec::new();
        let store = Rc::clone(&self.store);
        // A Rust string holds no lone surrogate, so an id with one is in
        // no payload; `str::contains` searches in linear time.
        let needle = to_string(file_id);
        log_each(&*store, Some(&["project_file_bound"]), None, |row| {
            if !needle
                .as_ref()
                .is_some_and(|n| row.payload.contains(n.as_str()))
            {
                return Ok(ControlFlow::Continue(()));
            }
            let payload = json::loads_detailed(&cps(&row.payload)).map_err(|e| {
                Error::Raised(Raised {
                    class: e.name(),
                    message: String::new(),
                })
            })?;
            if !matches!(payload, PyValue::Dict(_)) {
                return Ok(ControlFlow::Continue(()));
            }
            let named = matches!(payload.get("file_id"), Some(PyValue::Str(id)) if id == file_id);
            let declaration = match payload.get("evidence") {
                Some(PyValue::Str(e)) => e.starts_with(&cps("declaration:")),
                _ => false,
            };
            if let (true, true, Some(PyValue::Str(dir))) = (named, declaration, payload.get("dir"))
            {
                out.push(dir.clone());
            }
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(out)
    }
}
