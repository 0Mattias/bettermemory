//! Cases a plausible wrong ladder fails: the plan keeping the last pair
//! met for a view, the prefetch reading the first pair of a repeated
//! live key or moving it to its last place, the re-key taking the root
//! object for the checkout's own, the plan giving `_rung_two` no
//! history where the caller has one or reading a stale project cache,
//! the prefetch reading a batch reader in place of the reader it is
//! given, and a batch reader's short answer kept in part.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
#[path = "common/membership_rung.rs"]
mod rung;

use std::collections::BTreeSet;
use std::sync::Arc;

use bettermemory_core::capture::location::Location;
use bettermemory_core::membership::ladder::{Pair, Unread};
use bettermemory_core::membership::{Error, LivenessSeam, Result2};
use bettermemory_core::membership_records::records::{Checkout, HistoryReader, View};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;
use bettermemory_core::witness_questions::AnsweredLiveness;
use common::membership_rows::{dec, field, lines, list, name};

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn cases() -> Vec<PyValue> {
    let all = lines("membership_ladder.jsonl");
    let bases = field(&all[0], "base").clone();
    all[1..].iter().map(|c| heal::expand(c, &bases)).collect()
}

fn first(f: &str, pred: impl Fn(&PyValue) -> bool) -> PyValue {
    cases()
        .into_iter()
        .find(|c| name(field(c, "f")) == f && pred(c))
        .expect("a case")
}

fn put(v: &PyValue, key: &str, value: PyValue) -> PyValue {
    let PyValue::Dict(items) = v else {
        panic!("a dict")
    };
    let mut items: Vec<_> = items
        .iter()
        .filter(|(k, _)| k != &s(key))
        .cloned()
        .collect();
    items.push((s(key), value));
    PyValue::Dict(items)
}

fn triple(id: &str, path: &str, branch: Option<&str>) -> PyValue {
    PyValue::List(vec![s(id), s(path), branch.map_or(PyValue::None, s)])
}

#[test]
fn the_plan_keeps_the_first_pair_met_for_a_view() {
    let held = PyValue::Dict(vec![(
        s("held"),
        PyValue::List(vec![PyValue::List(vec![s("K1"), s("other")])]),
    )]);
    let case = first("plan", |c| {
        c.get("planned")
            .is_some_and(|p| dec(p) == held || p == &held)
            && list(field(c, "o")).len() == 1
    });
    let (o, _, _) = ladder::run(&case);
    assert_eq!(
        o,
        PyValue::List(vec![triple("K1", "/w/old", None)]),
        "{case:?}"
    );
}

#[test]
fn a_repeated_live_key_reads_its_last_pair_at_its_first_place() {
    let base = first("prefetch", |c| c.get("reader").is_none());
    let pairs = PyValue::List(vec![
        triple("K1", "/a", Some("first")),
        triple("K2", "/c", None),
        triple("K1", "/a", Some("last")),
    ]);
    let one = put(&base, "pairs", pairs.clone());
    let (_, _, reads) = ladder::run(&one);
    let reads = format!("{reads:?}");
    assert!(reads.contains(&format!("{:?}", s("last"))), "{reads}");
    assert!(!reads.contains(&format!("{:?}", s("first"))), "{reads}");
    let many = put(&one, "reader", s("many"));
    let (_, _, reads) = ladder::run(&many);
    let want = PyValue::List(vec![PyValue::List(vec![
        s("many"),
        PyValue::List(vec![
            PyValue::List(vec![s("K1"), s("last"), s("/a")]),
            PyValue::List(vec![s("K2"), PyValue::None, s("/c")]),
        ]),
    ])]);
    assert_eq!(reads, want);
}

#[test]
fn no_live_map_reads_nothing() {
    let case = first("prefetch", |c| c.get("live") == Some(&PyValue::None));
    let (_, _, reads) = ladder::run(&case);
    assert_eq!(reads, PyValue::List(Vec::new()));
}

#[test]
fn the_rekey_takes_the_location_object_not_the_root_object() {
    let case = first("rekey", |c| field(c, "o") != &PyValue::None);
    let (o, calls, _) = ladder::run(&case);
    assert_eq!(o.get("object_inode"), None, "spelled as pairs");
    let row = dec(&o);
    assert_eq!(row.get("object_inode"), Some(&s("77")));
    assert_eq!(row.get("kind"), Some(&s("primary")));
    let text = format!("{calls:?}");
    assert!(
        text.contains(&format!("{:?}", s("checkout_rekeyed"))),
        "{text}"
    );
}

/// A history that holds one commit.
struct Holds(&'static str);

impl<E> HistoryReader<E> for Holds {
    fn holds(&self, commits: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        Ok(commits
            .iter()
            .filter(|c| **c == cps(self.0))
            .cloned()
            .collect())
    }
    fn holds_objects(&self, _: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        Ok(BTreeSet::new())
    }
    fn fingerprint(&self, _: &[u32]) -> Result2<Option<PyStr>, E> {
        Ok(None)
    }
    fn parents(&self, _: &[u32]) -> Result2<Vec<PyStr>, E> {
        Ok(Vec::new())
    }
    fn reachable_among(
        &self,
        _: &[PyStr],
    ) -> Result2<
        (
            std::collections::BTreeMap<PyStr, BTreeSet<PyStr>>,
            Option<bool>,
        ),
        E,
    > {
        Ok((Default::default(), Some(false)))
    }
    fn blobs(&self, _: &[u32]) -> Result2<Vec<PyStr>, E> {
        Ok(Vec::new())
    }
}

#[test]
fn the_plan_gives_rung_two_its_history() {
    // K1 has no token and its last HEAD is not the sighting's: rung two
    // continues it only where the history holds that HEAD.
    let base = first("plan", |c| {
        list(field(c, "o")) == [triple("K1", "/w/old", None)] && c.get("planned").is_none()
    });
    let mut tables = field(&base, "tables").clone();
    if let PyValue::Dict(items) = &mut tables {
        for (k, v) in items.iter_mut() {
            if k == &s("checkouts") {
                let row = dec(&list(v)[0]);
                let row = put(
                    &put(&row, "object_birth", PyValue::None),
                    "last_head",
                    s("abc"),
                );
                *v = PyValue::List(vec![common::membership_rows::enc(&row)]);
            }
        }
    }
    let case = put(&base, "tables", tables);
    let loc = ladder::location(&put(field(&case, "loc"), "h", s("def")));
    let pairs = |history: Option<&dyn HistoryReader<PyStr>>| {
        let (mut m, _, _) = ladder::model(&case);
        let mut remint = |_: &Checkout, _: &Location, _: Option<&PyStr>| Ok(false);
        let mut planned =
            |_: &mut ladder::Model, _: &[PyStr], _: &Location, _: Option<&Checkout>| {
                Ok::<_, Error<PyStr>>((Vec::new(), Vec::new()))
            };
        m.liveness_plan(&loc, history, &mut remint, &mut planned)
            .into_iter()
            .map(|(k, v)| (k.id.clone(), v.path))
            .collect::<Vec<_>>()
    };
    assert_eq!(pairs(Some(&Holds("abc"))), vec![(cps("K1"), cps("/w/old"))]);
    assert_eq!(pairs(None), Vec::new());
}

/// The pairs of the views /a and /b of K1 and /c of K2 in a prefetch
/// case's tables.
fn three_pairs(case: &PyValue) -> Vec<Pair> {
    let tables = common::membership_core::tables_of(field(case, "tables"));
    ["/a", "/b", "/c"]
        .iter()
        .map(|p| {
            let kid = if *p == "/c" { "K2" } else { "K1" };
            let k = ladder::from_tables(&tables, &s(kid), &PyValue::None);
            let v = k
                .views
                .iter()
                .find(|v| v.path == cps(p))
                .expect("a view")
                .clone();
            (Arc::new(k), v)
        })
        .collect()
}

#[test]
fn the_witness_exchange_reads_through_the_prefetch() {
    let case = first("prefetch", |c| c.get("reader").is_none());
    let pairs = three_pairs(&case);
    let answers = PyValue::Dict(vec![(
        s("views"),
        PyValue::Dict(vec![(s("/b"), s("gone"))]),
    )]);
    let answered = AnsweredLiveness::new(&answers).expect("answers");
    let (mut m, _, _) = ladder::model(&case);
    let (got, held) = m.liveness_held(|m| {
        let got = m.prefetch_liveness_with(&pairs, &answered);
        (got, ladder::live_paths(m))
    });
    assert_eq!(held, vec![(cps("/b"), cps("gone"))]);
    let Err(Unread::Need(need)) = got else {
        panic!("{got:?}")
    };
    let views = format!("{:?}", need.question.get("views"));
    assert!(views.contains(&format!("{:?}", s("/a"))) && views.contains(&format!("{:?}", s("/c"))));
}

#[test]
fn the_given_reader_is_read_on_a_model_with_a_batch_reader() {
    // A model built with the default liveness and its batch reader, read
    // through the witness exchange's liveness with no answers: every view
    // is a question, and the batch reader is not asked.
    let case = put(
        &first("prefetch", |c| c.get("reader").is_none()),
        "reader",
        s("many"),
    );
    let pairs = three_pairs(&case);
    let answers = PyValue::Dict(vec![(s("views"), PyValue::Dict(Vec::new()))]);
    let answered = AnsweredLiveness::new(&answers).expect("answers");
    let (mut m, reads, _) = ladder::model(&case);
    let (got, held) = m.liveness_held(|m| {
        let got = m.prefetch_liveness_with(&pairs, &answered);
        (got, ladder::live_paths(m))
    });
    assert_eq!(held, Vec::new());
    assert!(reads.borrow().is_empty(), "{:?}", reads.borrow());
    let Err(Unread::Need(need)) = got else {
        panic!("{got:?}")
    };
    let views = format!("{:?}", need.question.get("views"));
    for p in ["/a", "/b", "/c"] {
        assert!(views.contains(&format!("{:?}", s(p))), "{views}");
    }
}

#[test]
fn a_batch_reader_answering_too_few_states_raises_and_keeps_nothing() {
    // `zip(keys, states, strict=True)`: a batch reader that answers one
    // state fewer than the views it was given raises ValueError before
    // any state is kept.
    let case = first("prefetch", |c| c.get("reader").is_none());
    let pairs = three_pairs(&case);
    let short = |n: usize| LivenessSeam::Default {
        one: Box::new(|_: &Checkout, _: &View| cps("live")),
        many: Box::new(move |p: &[(&Checkout, &View)]| {
            vec![Some(cps("live")); p.len().saturating_sub(n)]
        }),
    };
    let mut m = ladder::model_with(&case, short(1));
    let (got, held) = m.liveness_held(|m| {
        let got = m.prefetch_liveness(&pairs);
        (got, ladder::live_paths(m))
    });
    let Err(Unread::Raised(r)) = got else {
        panic!("{got:?}")
    };
    assert_eq!(r.class, "ValueError");
    assert_eq!(held, Vec::new());
    let mut m = ladder::model_with(&case, short(0));
    let held = m.liveness_held(|m| {
        m.prefetch_liveness(&pairs).expect("every state");
        ladder::live_paths(m)
    });
    assert_eq!(held.len(), 3, "{held:?}");
}

#[test]
fn the_plan_reads_the_projects_anew() {
    // The root file is bound to P2, which P3 absorbs after the model read
    // its projects: the plan reads P3's checkouts, as the reference's
    // reset of `_projects` makes it.
    let case = first("plan", |c| {
        format!("{:?}", field(c, "loc")).contains(&format!("{:?}", s("F1")))
            && list(field(c, "o")).len() == 2
            && c.get("loc").and_then(|l| l.get("kind")).is_none()
    });
    let want = field(&case, "o").clone();
    let merged = |merged_into: PyValue| {
        let mut tables = common::membership_core::tables_of(field(&case, "tables"));
        for row in tables.get_mut("projects").expect("projects") {
            if row.get("id") == Some(&s("P2")) {
                if let PyValue::Dict(items) = row {
                    for (k, v) in items.iter_mut() {
                        if k == &s("merged_into") {
                            *v = merged_into.clone();
                        }
                    }
                }
            }
        }
        tables
    };
    let (mut m, _, _) = ladder::model(&case);
    m.store().heal.inner.0.borrow_mut().tables = merged(PyValue::None);
    let ids: Vec<PyStr> = m
        .projects()
        .expect("projects")
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert!(ids.contains(&cps("P2")));
    m.store().heal.inner.0.borrow_mut().tables = merged(s("P3"));
    let loc = ladder::location(field(&case, "loc"));
    let mut remint = |_: &Checkout, _: &Location, _: Option<&PyStr>| Ok(false);
    let mut planned = |_: &mut ladder::Model, _: &[PyStr], _: &Location, _: Option<&Checkout>| {
        Ok::<_, Error<PyStr>>((Vec::new(), Vec::new()))
    };
    let got: Vec<PyValue> = m
        .liveness_plan(&loc, None, &mut remint, &mut planned)
        .iter()
        .map(|(k, v)| {
            PyValue::List(vec![
                PyValue::Str(k.id.clone()),
                PyValue::Str(v.path.clone()),
                PyValue::None,
            ])
        })
        .collect();
    assert_eq!(PyValue::List(got), want);
}
