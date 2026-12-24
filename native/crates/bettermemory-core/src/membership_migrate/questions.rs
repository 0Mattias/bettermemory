//! The migration's `legacy` questions (`membership_migrate.py`), unit
//! membership_migrate-3b: `_Run._legacy_questions`, `_record_counts` and
//! `_restate`.

use std::collections::BTreeSet;

use super::helpers::basename;
use super::leaves::Decision;
use super::report::LegacyQuestion;
use super::rootless::view_path;
use super::roots::{is, raised, s};
use super::run::{not_ported, py, truthy, Run};
use super::LEGACY_REASON;
use crate::location_witness::py_eq;
use crate::membership::proposals::{Line, Opening};
use crate::membership::queries::ProjectFileId;
use crate::membership::{column, MembershipStore, Query, Result2};
use crate::membership_lines::line_legacy;
use crate::membership_records::records::{Proposal, LEGACY};
use crate::pyvalue::{py_int, py_str_limited, PyStr, PyValue};
use crate::session::OrderedMap;
use crate::unicode::cps;

type Items = Vec<(PyValue, PyValue)>;

fn evidence<E>(pr: &Proposal) -> Result2<&Items, E> {
    match &pr.evidence {
        PyValue::Dict(items) => Ok(items),
        _ => Err(raised("AttributeError")),
    }
}

/// `ev.get(key) or None`.
fn given<'e>(ev: &'e PyValue, key: &str) -> Option<&'e PyValue> {
    ev.get(key).filter(|v| truthy(v))
}

/// `int(ev.get(key) or 0)`.
fn number<E>(ev: &PyValue, key: &str) -> Result2<i64, E> {
    let Some(v) = given(ev, key) else {
        return Ok(0);
    };
    match &py_int(v).map_err(py)? {
        PyValue::Int(digits) => digits
            .parse()
            .map_err(|_| not_ported("an int past 64 bits")),
        _ => unreachable!("int() answers an int"),
    }
}

/// `ev[key] = value`: in place where it is there, else at the end.
fn set(ev: &mut Items, key: &str, value: PyValue) {
    let key = PyValue::str(key);
    match ev.iter_mut().rev().find(|(k, _)| *k == key) {
        Some((_, held)) => *held = value,
        None => ev.push((key, value)),
    }
}

impl<S: MembershipStore> Run<S> {
    /// `_legacy_questions(by_root)`: for each decided root of `roots` with
    /// rule ``none`` or ``ambiguous``, those told apart after the others:
    /// the counts of its project's open question written again where they
    /// changed, else a question in the live checkout that holds the most of
    /// its commits, where the overlap is worth one.
    pub fn legacy_questions(
        &mut self,
        file: ProjectFileId<'_>,
        roots: &BTreeSet<PyStr>,
    ) -> Result2<(), S::Error> {
        let mut open: OrderedMap<PyStr, Proposal> = OrderedMap::default();
        for pr in self.model.pending(file)? {
            evidence(&pr)?;
            if is(&pr.kind, LEGACY) && is(&pr.reason, LEGACY_REASON) {
                if let Some(PyValue::Str(project)) = pr.evidence.get("unresolved_project") {
                    open.insert(project.clone(), pr);
                }
            }
        }
        let decided = self.decided.iter().map(|(root, d)| (root, d));
        let apart = self
            .apart
            .iter()
            .flat_map(|(root, ends)| ends.iter().map(move |(d, _)| (root, d)));
        let ends: Vec<(PyStr, Decision)> = decided
            .chain(apart)
            .filter(|(root, d)| {
                (is(&d.rule, "none") || is(&d.rule, "ambiguous")) && roots.contains(*root)
            })
            .map(|(root, d)| (root.clone(), d.clone()))
            .collect();
        for (root, d) in ends {
            let (memories, episodes) = self.record_counts(&d.project)?;
            if let Some(known) = open.get(&d.project).cloned() {
                self.restate(&known, memories, episodes)?;
                continue;
            }
            // `sorted(held.items(), key=lambda kv: (-kv[1], kv[0]))[0]`
            let most = d
                .held
                .iter()
                .min_by(|(k, n), (l, m)| m.cmp(n).then_with(|| k.cmp(l)))
                .map(|(k, n)| (k.clone(), *n));
            let (Some((at, held)), Some(checkout), true) = (most, &d.checkout, d.asks) else {
                continue;
            };
            let k = self.model.checkout(&at)?;
            let project = self.canon(&k.project)?;
            let place = match self.live.get(&at) {
                Some(live) => live.path.clone(),
                None => view_path(&k),
            };
            let (name, project_name) = (basename(&root), self.name(&project)?);
            let line = |question: &[u32]| {
                line_legacy(
                    &name,
                    memories,
                    episodes,
                    &root,
                    held,
                    &project_name,
                    &project,
                    Some(d.recorded),
                    Some(question),
                )
            };
            let n = |v: i64| PyValue::int(i128::from(v));
            let evidence = vec![
                ("unresolved_project", s(&d.project)),
                ("unresolved_checkout", s(checkout)),
                ("path", s(&root)),
                ("memories", n(memories)),
                ("episodes", n(episodes)),
                ("held", n(held)),
                ("recorded", n(d.recorded)),
                ("rule", s(&d.rule)),
            ];
            let evidence = evidence
                .into_iter()
                .map(|(k, v)| (PyValue::str(k), v))
                .collect();
            let pr = self.model.open_proposal(&Opening {
                checkout: Some(at.clone()),
                kind: cps(LEGACY),
                candidates: vec![project.clone()],
                evidence,
                reason: cps(LEGACY_REASON),
                line: Line::Of(&line),
                distinct: Some(cps("unresolved_project")),
            })?;
            open.insert(d.project.clone(), pr.clone());
            let shown = self.model.restated(&pr, file)?.line;
            self.questions.push(LegacyQuestion {
                proposal: pr.id,
                checkout: at,
                at: place,
                legacy_project: d.project,
                root,
                line: shown,
            });
        }
        Ok(())
    }

    /// `_record_counts(project)`: the memories and the other records homed
    /// in `project`.
    fn record_counts(&mut self, project: &[u32]) -> Result2<(i64, i64), S::Error> {
        let query = Query {
            where_: Some(vec![(cps("project"), s(project))]),
            ..Query::default()
        };
        let rows = self.model.read("homes", &query)?;
        let mut memories = 0;
        for row in &rows {
            if *column(row, "kind")? == PyValue::str("memory") {
                memories += 1;
            }
        }
        Ok((memories, rows.len() as i64 - memories))
    }

    /// `_restate(pr, memories, episodes)`: the question's line and evidence
    /// with these counts, nothing where it has them.
    fn restate(&mut self, pr: &Proposal, memories: i64, episodes: i64) -> Result2<(), S::Error> {
        let old = &pr.evidence;
        let mut ev = evidence(pr)?.clone();
        let counts = [("memories", memories), ("episodes", episodes)];
        let same = |(key, n): &(&str, i64)| {
            py_eq(
                old.get(key).unwrap_or(&PyValue::None),
                &PyValue::int(i128::from(*n)),
            )
        };
        if counts.iter().all(same) {
            return Ok(());
        }
        for (key, n) in counts {
            set(&mut ev, key, PyValue::int(i128::from(n)));
        }
        let project = pr.candidates.first().cloned().unwrap_or_default();
        let path = match given(old, "path") {
            Some(v) => py_str_limited(v).map_err(py)?,
            None => PyStr::new(),
        };
        let line = line_legacy(
            &basename(&path),
            memories,
            episodes,
            &path,
            number(old, "held")?,
            &self.name(&project)?,
            &project,
            Some(number(old, "recorded")?),
            Some(&pr.id),
        );
        self.model.restate_proposal(&pr.id, &line, &ev)?;
        Ok(())
    }
}
