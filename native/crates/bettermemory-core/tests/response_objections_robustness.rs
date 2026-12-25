//! `response_objections` over inputs no fixture holds: many links, many
//! ids, bounds at the integer edges and long texts. No panic, and the
//! cost grows linearly with the links.

mod common;
mod timing;

use bettermemory_core::admission::EveryRecord;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::Memory;
use bettermemory_core::response_objections::{
    attach_link_annotations, contradicting_ids, Admit, Edge, LinkBounds, LinkMap,
    ObjectionAdmission, ObjectionStore, ReadError,
};
use bettermemory_core::response_trust::Row;
use common::response_objections::{cps, memory};
use serde_json::json;

/// A store answering a fixed link map, every load, and every scope.
struct Big {
    map: LinkMap,
    fail_links: bool,
    template: Memory,
}

impl ObjectionStore for Big {
    fn open_conflict_pairs(&mut self) -> Result<Vec<(PyStr, PyStr, PyStr)>, ReadError> {
        Ok(Vec::new())
    }

    fn links_for_many(&mut self, _ids: &[PyStr]) -> Result<LinkMap, ReadError> {
        if self.fail_links {
            return Err(ReadError::Sqlite);
        }
        Ok(self.map.clone())
    }

    fn load_one(&mut self, id: &[u32]) -> Result<Memory, ReadError> {
        let mut m = self.template.clone();
        m.fields.id = id.to_vec();
        Ok(m)
    }

    fn records_linking_to(
        &mut self,
        ids: &[PyStr],
        admit: Option<Admit<'_>>,
    ) -> Result<Vec<Memory>, ReadError> {
        if let Some(admit) = admit {
            admit(ids).map_err(|e| ReadError::Other(e.0))?;
        }
        Ok(Vec::new())
    }

    fn scopes_for(&mut self, ids: &[PyStr]) -> Result<Vec<(PyStr, Vec<PyStr>)>, ReadError> {
        Ok(ids.iter().map(|i| (i.clone(), vec![cps("s")])).collect())
    }

    fn negative_uses(&mut self, _since: &DateTime) -> Result<Vec<Row>, ReadError> {
        Ok(Vec::new())
    }

    fn events_of_kinds(
        &mut self,
        _kinds: &[&str],
        _since: &DateTime,
        _naming: Option<&[PyStr]>,
    ) -> Result<Vec<Row>, ReadError> {
        Ok(Vec::new())
    }
}

fn big(hits: usize, links: usize, note_len: usize) -> Big {
    let note = Some(vec![u32::from(b'n'); note_len]);
    let edges: Vec<Edge> = (0..links)
        .map(|i| {
            let kind = if i % 2 == 0 {
                "contradicts"
            } else {
                "supersedes"
            };
            (
                cps(kind),
                cps(&format!("o{}", i % (links / 2 + 1))),
                note.clone(),
            )
        })
        .collect();
    let map = (0..hits)
        .map(|h| (cps(&format!("h{h}")), (edges.clone(), edges.clone())))
        .collect();
    Big {
        map,
        fail_links: false,
        template: memory(&json!(["t", ["s"], "Body. More.", []])),
    }
}

fn hits(n: usize) -> Vec<PyStr> {
    (0..n).map(|h| cps(&format!("h{h}"))).collect()
}

fn rows(n: usize) -> Vec<Row> {
    (0..n)
        .map(|h| vec![(PyValue::str("id"), PyValue::str(&format!("h{h}")))])
        .collect()
}

#[test]
fn bounds_at_the_integer_edges() {
    for (per, total) in [
        (i64::MAX, i64::MAX),
        (i64::MIN, i64::MIN),
        (0, i64::MAX),
        (i64::MAX, 0),
    ] {
        let mut store = big(3, 50, 1);
        let mut out = rows(3);
        let bounds = LinkBounds {
            max_per_hit: per,
            max_total: total,
        };
        let mut all = EveryRecord;
        let got = attach_link_annotations(
            &mut out,
            &hits(3),
            &[],
            &mut store,
            Some(&mut all),
            &[],
            bounds,
        );
        assert!(got.is_ok());
        if per <= 0 || total <= 0 {
            assert!(out.iter().all(|r| r.len() == 1));
        }
    }
}

#[test]
fn a_long_note_and_many_hits_do_not_panic() {
    // A note of a million characters on each of two links.
    let mut store = big(1, 2, 1_000_000);
    let mut out = rows(1);
    let got = attach_link_annotations(
        &mut out,
        &hits(1),
        &[],
        &mut store,
        None,
        &[],
        LinkBounds::default(),
    );
    assert!(got.is_ok());
    assert_eq!(out[0].len(), 3);
    // Two hundred hits of twenty links each.
    let mut store = big(200, 20, 8);
    let mut out = rows(200);
    let got = attach_link_annotations(
        &mut out,
        &hits(200),
        &[],
        &mut store,
        None,
        &[cps("s")],
        LinkBounds::default(),
    );
    // Every target is in the excluded scope: nothing is set.
    assert!(got.is_ok());
    assert!(out.iter().all(|r| r.len() == 1));
    let got = contradicting_ids(&mut store, &hits(200), None, &[], None).unwrap();
    assert_eq!(got.len(), 200);
}

#[test]
fn the_fallback_over_many_candidates() {
    let ids: Vec<PyStr> = (0..20_000).map(|i| cps(&format!("h{i}"))).collect();
    let mems: Vec<Memory> = (0..20_000)
        .map(|i| {
            memory(&json!([
                format!("h{i}"),
                ["s"],
                "B.",
                [["contradicts", format!("h{}", (i + 1) % 20_000), null]]
            ]))
        })
        .collect();
    let mut store = big(0, 0, 0);
    store.fail_links = true;
    let mut out = rows(20_000);
    let mut all = EveryRecord;
    let got = attach_link_annotations(
        &mut out,
        &ids,
        &mems,
        &mut store,
        Some(&mut all),
        &[],
        LinkBounds::default(),
    );
    assert_eq!(got.map(|m| m.len()), Ok(20_000));
}

#[test]
fn ten_thousand_links_cost_linear_time() {
    let run = |links: usize| {
        let mut store = big(4, links, 4);
        let mut out = rows(4);
        let mut all = EveryRecord;
        let got = attach_link_annotations(
            &mut out,
            &hits(4),
            &[],
            &mut store,
            Some(&mut all),
            &[],
            LinkBounds::default(),
        );
        let map = got.expect("an answer");
        contradicting_ids(
            &mut store,
            &hits(4),
            Some(&mut all as &mut dyn ObjectionAdmission),
            &[],
            Some(&map),
        )
        .expect("an answer")
    };
    timing::grows_within(
        "attach_link_annotations and contradicting_ids: 1,000 and 10,000 links",
        timing::TENFOLD,
        &mut || timing::once(|| run(1_000)),
        &mut || timing::once(|| run(10_000)),
    );
}
