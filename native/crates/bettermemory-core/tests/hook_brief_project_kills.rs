//! `brief_select::select_brief` over scripted reads and the brief of a
//! caller in a project over a scripted host: each rule of `_select_brief`,
//! `brief_layout` and `_print_brief` on its own, with the reference's
//! answer. A wrong build fails here: a rule's id left in the recent list,
//! an excluded id asked of the admission, a rule read under the brief's
//! admission or a memory under the rules' view, history, held, lapsed or
//! open contradictions kept, a rule asked whether it lapsed or was
//! contradicted, a contradiction answered by a later update still
//! withholding, outside rows kept, the newest read once only or past a
//! short read, the recent list's fill counted over the probe's pool or over
//! records with no opening, a slot's record among the recent ones, another
//! project's value before the caller's own, a hunch as a value, one rule
//! printed twice, the wrong copy of it kept or its repeats lost, a rule
//! nobody answered for before an answered one, more than eight suppressed
//! names or reasons asked past them, the payload without its resolution,
//! a probe read without a transcript, an id that found no room claimed or
//! omitted, the claim's omitted ids lost, a row for nothing shown and
//! nothing omitted, the row's keys out of order, the state kept past a
//! row's raise, and the marks dropped.

mod common;

use std::collections::{HashMap, HashSet};

use bettermemory_core::brief_hook::{brief_past_resolution, BriefHost, Fields, Start};
use bettermemory_core::brief_select::{
    brief_layout, select_brief, suppressed_payload, BriefSelection, SelectReads, Under, BRIEF_WORK,
    SUPPRESSED_NAMED,
};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::recall::turn::Admitted;
use bettermemory_core::recall_brief::{Item, Layout, HEADER, LABELS};
use bettermemory_core::recall_prompt::PyException;
use bettermemory_core::recall_settle::{Key, RecorderSpec, SegmentView};
use bettermemory_core::records::Memory;
use bettermemory_core::store::caller::Resolution;
use bettermemory_core::store::pool::POOL_SIZE;
use bettermemory_core::unicode::{cps, to_string};
use common::written;

fn id(n: u32) -> PyStr {
    cps(&format!("01JA{n:022}"))
}

fn memory(n: u32) -> Memory {
    let text = format!(
        "{{\"id\":\"{}\",\"created\":\"2026-01-01T00:00:00Z\",\"updated\":\"2026-01-02T00:00:00Z\",\
         \"scopes\":[\"ops\"],\"confidence\":\"high\",\"source\":\"inferred\",\"body\":\"record {n}\"}}",
        to_string(&id(n)).unwrap()
    );
    Memory::from_payload(&written::payload(&text)).expect("a valid record")
}

/// Record `n` with the body, the slot, the last change (a day of January)
/// and the repeats given.
fn record(n: u32, body: &str, key: Option<&str>, day: u32, repeats: u32) -> Memory {
    let mut m = memory(n);
    m.fields.body = cps(body);
    if let Some(key) = key {
        m.fields.scopes = vec![cps("ops"), cps(&format!("key:{key}"))];
    }
    m.fields.updated = at(&format!("2026-01-{day:02}T00:00:00Z"));
    m.corroborations = repeats.to_string();
    m
}

fn at(text: &str) -> DateTime {
    DateTime::from_isoformat(&cps(text)).unwrap()
}

/// The store and admission, scripted; what was asked, in order.
#[derive(Default)]
struct Reads {
    standing: Vec<u32>,
    /// The rules nobody answered for.
    worded: Vec<u32>,
    /// The records in a slot, newest first.
    keyed: Vec<u32>,
    /// The slots' records whose home is not the caller's own project.
    around: HashSet<u32>,
    /// The rules written outside any project.
    everywhere: HashSet<u32>,
    /// The records that are not `memory(n)`.
    written: HashMap<u32, Memory>,
    lapsed: HashSet<u32>,
    /// The records `pool("", size)` reads, newest first.
    newest: Vec<u32>,
    /// The probe's pool.
    probed: Vec<u32>,
    refused: HashSet<u32>,
    unverified: bool,
    outside: HashSet<u32>,
    history: HashSet<u32>,
    held: HashSet<u32>,
    contradicted: HashMap<u32, &'static str>,
    rows: Vec<u32>,
    asked: Vec<String>,
}

fn n_of(id: &[u32]) -> u32 {
    to_string(id).unwrap()[4..].parse().unwrap()
}

impl Reads {
    fn get(&self, n: u32) -> Memory {
        self.written.get(&n).cloned().unwrap_or_else(|| memory(n))
    }
    fn write(&mut self, records: impl IntoIterator<Item = Memory>) {
        for m in records {
            self.written.insert(n_of(&m.fields.id), m);
        }
    }
}

fn numbers(ids: &[PyStr]) -> Vec<u32> {
    ids.iter().map(|i| n_of(i)).collect()
}

impl SelectReads for Reads {
    fn rule_ids(&mut self) -> Result<(Vec<PyStr>, Vec<PyStr>), PyException> {
        self.asked.push("rules".into());
        let ids = |of: &[u32]| of.iter().map(|n| id(*n)).collect();
        Ok((ids(&self.standing), ids(&self.worded)))
    }
    fn light_by_ids(&mut self, ids: &[PyStr], ranks: bool) -> Result<Vec<Memory>, PyException> {
        self.asked.push(format!("light {:?} {ranks}", numbers(ids)));
        Ok(ids.iter().map(|i| self.get(n_of(i))).collect())
    }
    fn delivered(&mut self, memories: &[Memory]) -> Result<Option<Vec<Memory>>, PyException> {
        self.asked.push(format!("delivered {}", memories.len()));
        Ok((!self.unverified).then(|| memories.to_vec()))
    }
    fn outside_withheld(&mut self, ids: &[PyStr]) -> Result<HashSet<PyStr>, PyException> {
        Ok(ids
            .iter()
            .filter(|i| self.outside.contains(&n_of(i)))
            .cloned()
            .collect())
    }
    fn pool(&mut self, query: &[u32], size: usize) -> Result<Vec<Memory>, PyException> {
        self.asked
            .push(format!("pool {:?} {size}", to_string(query).unwrap()));
        let from = if query.is_empty() || query.iter().all(|c| *c == 32) {
            &self.newest
        } else {
            &self.probed
        };
        Ok(from.iter().take(size).map(|n| self.get(*n)).collect())
    }
    fn prime(&mut self, _: &[PyStr]) -> Result<(), PyException> {
        Ok(())
    }
    fn admits_id(&mut self, id: &[u32]) -> Result<bool, PyException> {
        self.asked.push(format!("admits {}", n_of(id)));
        Ok(!self.refused.contains(&n_of(id)))
    }
    fn in_force(
        &mut self,
        ids: &[PyStr],
        under: Under,
    ) -> Result<HashMap<PyStr, (bool, bool)>, PyException> {
        self.asked
            .push(format!("in force {under:?} {:?}", numbers(ids)));
        Ok(ids
            .iter()
            .map(|i| {
                let n = n_of(i);
                (
                    i.clone(),
                    (self.history.contains(&n), self.held.contains(&n)),
                )
            })
            .collect())
    }
    fn lapsed(&mut self, memories: &[Memory]) -> Result<HashSet<PyStr>, PyException> {
        let ids = memories.iter().map(|m| m.fields.id.clone());
        let ids: Vec<PyStr> = ids.collect();
        self.asked.push(format!("lapsed {:?}", numbers(&ids)));
        Ok(ids
            .into_iter()
            .filter(|i| self.lapsed.contains(&n_of(i)))
            .collect())
    }
    fn keyed(&mut self) -> Result<Vec<PyStr>, PyException> {
        Ok(self.keyed.iter().map(|n| id(*n)).collect())
    }
    fn own(&mut self, id: &[u32]) -> Result<bool, PyException> {
        Ok(!self.around.contains(&n_of(id)))
    }
    fn everywhere(&mut self, ids: &[PyStr]) -> Result<HashSet<PyStr>, PyException> {
        Ok(ids
            .iter()
            .filter(|i| self.everywhere.contains(&n_of(i)))
            .cloned()
            .collect())
    }
    fn contradicted_at(&mut self, ids: &[PyStr]) -> Result<HashMap<PyStr, DateTime>, PyException> {
        Ok(ids
            .iter()
            .filter_map(|i| self.contradicted.get(&n_of(i)).map(|t| (i.clone(), at(t))))
            .collect())
    }
    fn brief_rows(&mut self) -> Result<Vec<PyStr>, PyException> {
        Ok(self.rows.iter().map(|n| id(*n)).collect())
    }
    fn suppressed_reason(&mut self, id: &[u32]) -> Result<&'static str, PyException> {
        self.asked.push(format!("reason {}", n_of(id)));
        Ok("other_project")
    }
    fn ranked(
        &mut self,
        memories: &[Memory],
        _: &[u32],
        limit: usize,
        under: Under,
    ) -> Result<Vec<Memory>, PyException> {
        self.asked
            .push(format!("ranked {under:?} {} {limit}", memories.len()));
        Ok(memories.iter().take(limit).cloned().collect())
    }
}

fn ns(memories: &[Memory]) -> Vec<u32> {
    memories.iter().map(|m| n_of(&m.fields.id)).collect()
}

#[test]
fn a_rules_id_leaves_the_recent_list_and_is_never_asked_of_the_admission() {
    let mut reads = Reads {
        standing: vec![1],
        newest: vec![1, 2, 3],
        refused: [3].into(),
        ..Reads::default()
    };
    let got = select_brief(&mut reads, &[]).unwrap();
    assert_eq!(ns(&got.standing), [1]);
    assert_eq!(ns(&got.work), [2]);
    assert_eq!(got.ranked_by, "recency");
    assert!(!reads.asked.contains(&"admits 1".to_owned()));
    // A blank probe's pool is the newest: one read.
    let pools: Vec<_> = reads
        .asked
        .iter()
        .filter(|a| a.starts_with("pool"))
        .collect();
    assert_eq!(pools, [&format!("pool \"\" {POOL_SIZE}")]);
    // The rules under their view, as many as there are.
    assert!(reads.asked.contains(&"ranked Rules 1 1".to_owned()));
    assert!(reads
        .asked
        .contains(&format!("ranked Brief 1 {BRIEF_WORK}")));
    assert!(reads.asked.contains(&"light [1] true".to_owned()));
    assert!(reads.asked.contains(&"in force Rules [1]".to_owned()));
    assert!(reads.asked.contains(&"in force Brief [2]".to_owned()));
    // A rule neither lapses nor is held by a contradiction.
    assert!(reads.asked.contains(&"lapsed [2]".to_owned()));
}

#[test]
fn a_rule_in_force_is_kept_whatever_contradicts_it_and_a_replaced_one_is_not() {
    let mut reads = Reads {
        standing: vec![1, 2],
        worded: vec![3, 4],
        history: [2].into(),
        held: [4].into(),
        lapsed: [1].into(),
        contradicted: [(3, "2026-01-03T00:00:00Z")].into(),
        ..Reads::default()
    };
    let got = select_brief(&mut reads, &[]).unwrap();
    assert_eq!(ns(&got.standing), [1, 3]);
    assert!(got.work.is_empty());
}

#[test]
fn answered_rules_come_first_then_the_repeated_and_the_ones_from_elsewhere_last() {
    let mut reads = Reads {
        standing: vec![1, 2, 3, 6],
        worded: vec![4, 5],
        everywhere: [2, 6].into(),
        ..Reads::default()
    };
    reads.write([
        record(1, "one", None, 2, 0),
        record(2, "two", None, 2, 0),
        record(3, "three", None, 2, 1),
        record(4, "four", None, 2, 9),
        record(5, "five", None, 2, 0),
        record(6, "six", None, 2, 4),
    ]);
    let got = select_brief(&mut reads, &[]).unwrap();
    assert_eq!(ns(&got.standing), [3, 1, 4, 5, 6, 2]);
    assert_eq!(got.everywhere, [id(2), id(6)].into());
    let said: HashMap<PyStr, i64> = [(id(3), 2), (id(4), 10), (id(6), 5)].into();
    assert_eq!(got.said, said);
    assert!(got.varied.is_empty());
    // Each list is ranked with room for every rule.
    assert!(reads.asked.contains(&"ranked Rules 4 6".to_owned()));
    assert!(reads.asked.contains(&"ranked Rules 2 6".to_owned()));
}

/// What `_merged` keeps of two records that hold one rule, asked both ways
/// round.
fn kept(one: Memory, two: Memory, script: impl Fn() -> Reads) -> (Vec<u32>, BriefSelection) {
    let ids = [n_of(&one.fields.id), n_of(&two.fields.id)];
    let mut answers = Vec::new();
    for turn in [ids, [ids[1], ids[0]]] {
        let mut reads = script();
        reads.write([one.clone(), two.clone()]);
        if reads.worded.is_empty() {
            reads.standing = turn.to_vec();
        }
        let got = select_brief(&mut reads, &[]).unwrap();
        answers.push((ns(&got.standing), got));
    }
    assert_eq!(answers[0], answers[1]);
    answers.remove(0)
}

#[test]
fn of_two_records_that_hold_one_rule_one_is_kept_and_the_repeats_with_it() {
    let rule = "Never plan in files.\n\nWhy: they rot.";
    let same = "never  PLAN\n in files.\n\nWhy: nobody reads them.";
    // The project's before the one from elsewhere, though it was said less.
    let (ids, got) = kept(
        record(1, rule, None, 9, 3),
        record(2, same, None, 2, 0),
        || Reads {
            everywhere: [1].into(),
            ..Reads::default()
        },
    );
    assert_eq!(ids, [2]);
    assert_eq!(got.said, [(id(2), 4)].into());
    assert_eq!(got.varied, [id(2)].into());
    assert!(got.everywhere.is_empty());
    // The answered one before the one that only reads as a rule.
    let (ids, _) = kept(
        record(1, rule, None, 9, 3),
        record(2, same, None, 2, 0),
        || Reads {
            standing: vec![2],
            worded: vec![1],
            ..Reads::default()
        },
    );
    assert_eq!(ids, [2]);
    // The one said more often, then the newer, then the greater id; the
    // same words spaced otherwise hold nothing more.
    let (ids, got) = kept(
        record(1, "Ship small.", None, 2, 2),
        record(2, " Ship\tsmall. ", None, 9, 1),
        Reads::default,
    );
    assert_eq!(ids, [1]);
    assert_eq!(got.said, [(id(1), 3)].into());
    assert!(got.varied.is_empty());
    let (ids, got) = kept(
        record(1, "Ship small.", None, 9, 0),
        record(2, "ship small.", None, 2, 0),
        Reads::default,
    );
    assert_eq!(ids, [1]);
    assert!(got.said.is_empty());
    assert_eq!(got.varied, [id(1)].into(), "the case is not folded here");
    let (ids, _) = kept(
        record(1, "Ship small.", None, 2, 0),
        record(2, "Ship small.", None, 2, 0),
        Reads::default,
    );
    assert_eq!(ids, [2]);
}

#[test]
fn a_slots_value_is_the_projects_own_then_the_newest() {
    let mut reads = Reads {
        standing: vec![7],
        // The store's order: newest first.
        keyed: vec![7, 1, 2, 3, 4, 5, 6],
        around: [1].into(),
        refused: [3].into(),
        outside: [5].into(),
        lapsed: [6].into(),
        newest: vec![1, 2, 8],
        ..Reads::default()
    };
    let mut hunch = record(4, "maybe", Some("ci"), 6, 0);
    hunch.fields.category = Some(bettermemory_core::records::Category::Hunch);
    reads.write([
        record(1, "around", Some("release"), 9, 0),
        record(2, "own", Some("release"), 8, 0),
        record(3, "refused", Some("ci"), 7, 0),
        hunch,
        record(5, "waits", Some("ci"), 5, 0),
        record(6, "lapsed", Some("mine"), 4, 0),
        record(7, "a rule", Some("freeze"), 10, 0),
    ]);
    let got = select_brief(&mut reads, &[]).unwrap();
    assert_eq!(ns(&got.standing), [7]);
    assert_eq!(ns(&got.work), [2, 8], "no slot's record is a recent one");
    assert_eq!(got.values, [id(2)].into());
    assert!(reads
        .asked
        .contains(&"light [1, 2, 4, 5, 6] false".to_owned()));
    assert!(!reads.asked.contains(&"admits 7".to_owned()));
    // The slots are shown newest first, whoever holds them.
    let mut reads = Reads {
        keyed: vec![3, 2, 1],
        around: [2, 3].into(),
        ..Reads::default()
    };
    reads.write([
        record(1, "one", Some("a"), 1, 0),
        record(2, "two", Some("b"), 2, 0),
        record(3, "three", Some("c"), 3, 0),
    ]);
    assert_eq!(ns(&select_brief(&mut reads, &[]).unwrap().work), [3, 2, 1]);
}

#[test]
fn a_record_with_no_opening_gives_its_place_and_does_not_fill_the_list() {
    let size = POOL_SIZE as u32;
    let long = "x".repeat(700);
    // The first read holds seven that can be shown: read wider.
    let mut reads = Reads {
        newest: (1..=size * 2).collect(),
        ..Reads::default()
    };
    reads.write((8..=size).map(|n| record(n, &long, None, 2, 0)));
    let got = select_brief(&mut reads, &[]).unwrap();
    assert_eq!(ns(&got.work), [1, 2, 3, 4, 5, 6, 7, size + 1]);
    let ranked: Vec<_> = reads
        .asked
        .iter()
        .filter(|a| a.starts_with("ranked Brief"))
        .cloned()
        .collect();
    let opened = size * 2 - (size - 7);
    assert_eq!(
        ranked,
        [
            format!("ranked Brief {} {BRIEF_WORK}", size * 2),
            format!("ranked Brief {opened} {BRIEF_WORK}"),
        ]
    );
}

#[test]
fn an_unverified_store_shows_nothing_and_reads_no_pool() {
    let mut reads = Reads {
        standing: vec![1],
        newest: vec![2],
        unverified: true,
        ..Reads::default()
    };
    let got = select_brief(&mut reads, &cps("words")).unwrap();
    assert_eq!(
        got,
        BriefSelection {
            ranked_by: "probe",
            ..BriefSelection::default()
        }
    );
    assert!(!reads.asked.iter().any(|a| a.starts_with("pool")));
}

#[test]
fn history_held_outside_lapsed_and_open_contradictions_leave_the_work_list() {
    let mut reads = Reads {
        standing: vec![9],
        newest: vec![1, 2, 3, 4, 5, 6, 7, 9],
        lapsed: [7].into(),
        history: [1].into(),
        held: [2].into(),
        outside: [3, 9].into(),
        // After the record's update: open. Before it: answered.
        contradicted: [(4, "2026-01-03T00:00:00Z"), (5, "2026-01-01T00:00:00Z")].into(),
        ..Reads::default()
    };
    let got = select_brief(&mut reads, &[]).unwrap();
    assert!(
        got.standing.is_empty(),
        "a rule written after an outside call is withheld"
    );
    assert_eq!(ns(&got.work), [5, 6]);
}

#[test]
fn the_newest_are_read_four_times_wider_until_the_work_list_fills_or_runs_out() {
    let size = POOL_SIZE;
    // A full first read whose records are all refused: read wider.
    let mut newest: Vec<u32> = (1..=(size as u32 * 4 + 3)).collect();
    newest.reverse();
    let refused: HashSet<u32> = newest.iter().copied().filter(|n| *n > 5).collect();
    let mut reads = Reads {
        newest,
        refused,
        ..Reads::default()
    };
    let got = select_brief(&mut reads, &[]).unwrap();
    assert_eq!(ns(&got.work), [5, 4, 3, 2, 1]);
    let pools: Vec<_> = reads
        .asked
        .iter()
        .filter(|a| a.starts_with("pool"))
        .cloned()
        .collect();
    assert_eq!(
        pools,
        [
            format!("pool \"\" {size}"),
            format!("pool \"\" {}", size * 4),
            format!("pool \"\" {}", size * 16),
        ]
    );
    // A probe: its pool and then the newest, and the probe's own hits do
    // not count toward the fill.
    let mut reads = Reads {
        probed: (100_000..100_010).collect(),
        newest: (1..=size as u32).collect(),
        refused: (1..=size as u32).collect(),
        ..Reads::default()
    };
    let got = select_brief(&mut reads, &cps("make")).unwrap();
    assert_eq!(got.ranked_by, "probe");
    assert_eq!(ns(&got.work), (100_000..100_008).collect::<Vec<_>>());
    let pools: Vec<_> = reads
        .asked
        .iter()
        .filter(|a| a.starts_with("pool"))
        .cloned()
        .collect();
    assert_eq!(
        pools,
        [
            format!("pool \"make\" {size}"),
            format!("pool \"\" {size}"),
            format!("pool \"\" {}", size * 4),
        ]
    );
}

#[test]
fn eight_fresh_records_stop_the_read() {
    let size = POOL_SIZE;
    let mut reads = Reads {
        newest: (1..=(size as u32 * 2)).collect(),
        ..Reads::default()
    };
    select_brief(&mut reads, &cps("x")).unwrap();
    let pools = reads.asked.iter().filter(|a| a.starts_with("pool")).count();
    assert_eq!(pools, 2, "the probe's pool and one read of the newest");
}

#[test]
fn an_empty_selection_names_the_first_eight_withheld_and_counts_them_all() {
    let mut reads = Reads {
        newest: vec![1],
        refused: (1..=20).filter(|n| *n != 4).collect(),
        rows: (1..=20).collect(),
        ..Reads::default()
    };
    let got = select_brief(&mut reads, &[]).unwrap();
    let named: Vec<u32> = got.suppressed.iter().map(|(i, _)| n_of(i)).collect();
    assert_eq!(named, [1, 2, 3, 5, 6, 7, 8, 9]);
    assert_eq!(named.len(), SUPPRESSED_NAMED);
    assert_eq!(got.candidates, 19);
    assert_eq!(
        reads
            .asked
            .iter()
            .filter(|a| a.starts_with("reason"))
            .count(),
        SUPPRESSED_NAMED
    );
    let resolution = resolution();
    let payload = suppressed_payload(Some(&resolution), &got).unwrap();
    let PyValue::Dict(items) = &payload else {
        panic!("a dict")
    };
    let keys: Vec<String> = items
        .iter()
        .map(|(k, _)| match k {
            PyValue::Str(k) => to_string(k).unwrap(),
            _ => panic!(),
        })
        .collect();
    assert_eq!(
        keys,
        [
            "surface",
            "checkout",
            "caller_rule",
            "suppressed",
            "candidates"
        ]
    );
    assert_eq!(items[0].1, PyValue::str("session_brief"));
    assert_eq!(items[4].1, PyValue::int(19));
    assert_eq!(suppressed_payload(None, &got), None);
    assert_eq!(
        suppressed_payload(Some(&resolution), &BriefSelection::default()),
        None
    );
}

// -- the print over a scripted host -----------------------------------------

fn resolution() -> Resolution {
    Resolution {
        outcome: cps("silent"),
        project: Some(cps("P001")),
        checkout: Some(cps("K001")),
        rule: cps("r1"),
        proposal: None,
        candidates: Vec::new(),
        witnesses: Vec::new(),
        chain: Vec::new(),
        tenant: None,
        lines: Vec::new(),
        rows: Vec::new(),
        remint_token: false,
    }
}

fn view() -> SegmentView {
    SegmentView {
        segment: PyValue::int(3),
        started_at: at("2026-01-05T00:00:00Z"),
        shown: Default::default(),
        deliveries: 0,
        shown_by: Default::default(),
        settled: Default::default(),
        review_roots: Default::default(),
        marker: None,
    }
}

#[derive(Default)]
struct Host {
    selection: BriefSelection,
    /// What the segment had shown when it was read.
    viewed: HashSet<u32>,
    /// What it has shown when the claim asks.
    shown: HashSet<u32>,
    pairs: Vec<(PyStr, PyStr, PyStr)>,
    raise_row: bool,
    asked: Vec<String>,
    rows: Vec<(String, Fields)>,
}

impl BriefHost for Host {
    fn lead_lines(&mut self, _: Option<&Resolution>) -> Result<Vec<PyStr>, PyException> {
        Ok(Vec::new())
    }
    fn open_segment(&mut self, _: &Start<'_>) -> Result<(SegmentView, bool), PyException> {
        let mut view = view();
        view.shown = self.viewed.iter().map(|n| id(*n)).collect();
        Ok((view, false))
    }
    fn session_brief_on(&self) -> bool {
        true
    }
    fn telemetry(&self) -> bool {
        true
    }
    fn caller_root(&mut self) -> Result<Option<PyStr>, PyException> {
        Ok(None)
    }
    fn count_memories(&mut self) -> Result<i64, PyException> {
        Ok(1)
    }
    fn admission(&mut self, _: Option<&Resolution>) -> Result<Admitted, PyException> {
        Ok(Admitted {
            nothing: None,
            in_project: true,
        })
    }
    fn ulid(&mut self) -> Result<PyStr, PyException> {
        Ok(cps("01KAAAAAAAAAAAAAAAAAAAAAAA"))
    }
    fn record(
        &mut self,
        _: &RecorderSpec<'_>,
        kind: &str,
        fields: Fields,
    ) -> Result<(), PyException> {
        self.asked.push(format!("record {kind}"));
        if self.raise_row {
            return Err(PyException {
                class: "OperationalError".into(),
                message: cps("disk"),
            });
        }
        self.rows.push((kind.to_owned(), fields));
        Ok(())
    }
    fn bind_transcript(&mut self, _: &Key) {
        self.asked.push("bind".into());
    }
    fn note_shown(&mut self, _: &Key, _: DateTime, _: &[u32]) {}
    fn orphan_notice(&mut self) -> Result<PyStr, PyException> {
        Ok(PyStr::new())
    }
    fn owner_words(&mut self, path: &[u32]) -> Result<PyStr, PyException> {
        self.asked
            .push(format!("words {}", to_string(path).unwrap()));
        Ok(cps("tabs"))
    }
    fn select_brief(
        &mut self,
        probe: &[u32],
        _: Option<&Resolution>,
        _: &DateTime,
    ) -> Result<BriefSelection, PyException> {
        self.asked
            .push(format!("select {}", to_string(probe).unwrap()));
        Ok(self.selection.clone())
    }
    fn record_suppressed(&mut self, session: &[u32], _: PyValue) -> Result<(), PyException> {
        self.asked
            .push(format!("suppressed {}", to_string(session).unwrap()));
        Ok(())
    }
    fn pending_conflict_pairs(&mut self) -> Result<Vec<(PyStr, PyStr, PyStr)>, PyException> {
        self.asked.push("pairs".into());
        Ok(self.pairs.clone())
    }
    fn claim_brief(
        &mut self,
        _: &Key,
        standing: &[PyStr],
        work: &[PyStr],
        _: DateTime,
        _: &[u32],
    ) -> Result<(Vec<PyStr>, Vec<PyStr>, PyValue), PyException> {
        self.asked
            .push(format!("claim {:?} {:?}", numbers(standing), numbers(work)));
        let unseen = |ids: &[PyStr]| {
            ids.iter()
                .filter(|i| !self.shown.contains(&n_of(i)))
                .cloned()
                .collect()
        };
        Ok((unseen(standing), unseen(work), PyValue::int(7)))
    }
    fn forget(&mut self, _: &Key) {
        self.asked.push("forget".into());
    }
    fn rc3_admitted(&mut self, memories: &[Memory]) -> Result<Vec<PyStr>, PyException> {
        Ok(memories
            .iter()
            .take(1)
            .map(|m| m.fields.id.clone())
            .collect())
    }
}

fn start(transcript: Option<&[u32]>) -> Start<'_> {
    Start {
        key: (cps("claude-code"), cps("s1")),
        opened_by: "startup",
        agent: None,
        transcript_path: transcript,
        now: at("2026-01-05T00:00:00Z"),
    }
}

fn keys(fields: &Fields) -> Vec<String> {
    fields
        .iter()
        .map(|(k, _)| match k {
            PyValue::Str(k) => to_string(k).unwrap(),
            _ => panic!(),
        })
        .collect()
}

fn get<'a>(fields: &'a Fields, key: &str) -> &'a PyValue {
    &fields
        .iter()
        .find(|(k, _)| *k == PyValue::str(key))
        .unwrap()
        .1
}

fn list(ns: &[u32]) -> PyValue {
    PyValue::List(ns.iter().map(|n| PyValue::Str(id(*n))).collect())
}

fn selection() -> BriefSelection {
    BriefSelection {
        standing: vec![memory(1)],
        work: vec![record(4, "red", Some("ci"), 2, 0), memory(2), memory(3)],
        ranked_by: "probe",
        values: [id(4)].into(),
        ..BriefSelection::default()
    }
}

#[test]
fn the_layout_hands_each_record_on_with_what_is_known_of_it() {
    let given = BriefSelection {
        standing: vec![
            record(1, "Never.\n\nWhy: x.", None, 2, 0),
            record(2, "Always.", None, 2, 0),
            memory(5),
        ],
        work: vec![
            record(3, "red.\n\nNext: docs.", Some("ci"), 2, 0),
            record(4, "One is short. Two is too. Three.", None, 2, 0),
        ],
        everywhere: [id(2)].into(),
        said: [(id(1), 3)].into(),
        varied: [id(2)].into(),
        values: [id(3)].into(),
        ..BriefSelection::default()
    };
    let item = |n: u32, text: &str| Item {
        id: id(n),
        text: cps(text),
        short: PyStr::new(),
        more: false,
        name: PyStr::new(),
        said: 1,
        disputed: false,
    };
    let lists = [
        vec![Item {
            short: cps("Never."),
            said: 3,
            ..item(1, "Never.\n\nWhy: x.")
        }],
        vec![Item {
            short: cps("Always."),
            more: true,
            disputed: true,
            ..item(2, "Always.")
        }],
        vec![Item {
            name: cps("ci"),
            ..item(3, "red.\n\nNext: docs.")
        }],
        vec![item(4, "One is short. Two is too.")],
    ];
    let want: Layout =
        bettermemory_core::recall_brief::lay_out([&lists[0], &lists[1], &lists[2], &lists[3]])
            .unwrap();
    let got = brief_layout(&given, &[id(2), id(9)].into(), &[id(5)].into()).unwrap();
    assert_eq!(got, want);
    assert_eq!(numbers(&got.ids()), [1, 2, 3, 4]);
}

#[test]
fn the_probe_is_read_only_from_a_transcript() {
    let mut host = Host::default();
    brief_past_resolution(&mut host, &start(None), Some(&resolution())).unwrap();
    assert_eq!(host.asked[0], "select ");
    let path = cps("/t.jsonl");
    let mut host = Host::default();
    brief_past_resolution(&mut host, &start(Some(&path)), Some(&resolution())).unwrap();
    assert_eq!(host.asked[..2], ["words /t.jsonl", "select tabs"]);
    let empty = cps("");
    let mut host = Host::default();
    brief_past_resolution(&mut host, &start(Some(&empty)), Some(&resolution())).unwrap();
    assert_eq!(host.asked[0], "select ");
}

#[test]
fn an_empty_selection_records_its_suppressed_row_only_when_it_withheld() {
    let mut host = Host::default();
    let got = brief_past_resolution(&mut host, &start(None), Some(&resolution())).unwrap();
    assert_eq!(got.event_id, None);
    assert_eq!(host.asked, ["select "]);
    let mut host = Host {
        selection: BriefSelection {
            suppressed: vec![(id(1), "global")],
            candidates: 1,
            ..BriefSelection::default()
        },
        ..Host::default()
    };
    brief_past_resolution(&mut host, &start(None), Some(&resolution())).unwrap();
    assert_eq!(host.asked, ["select ", "suppressed s1"]);
    assert!(host.rows.is_empty());
}

#[test]
fn the_brief_prints_records_and_omits_what_the_segment_showed() {
    let mut host = Host {
        selection: selection(),
        viewed: [2].into(),
        shown: [2, 4].into(),
        pairs: vec![(id(3), id(9), cps("cf-0123456789abcdefgh"))],
        ..Host::default()
    };
    let path = cps("/t.jsonl");
    let got = brief_past_resolution(&mut host, &start(Some(&path)), Some(&resolution())).unwrap();
    let text = to_string(&got.stdout).unwrap();
    // Record 4 was shown since the segment was read: the claim refuses it.
    let want = [
        HEADER,
        LABELS[0],
        "- record 1",
        LABELS[3],
        "- record 3 (disputed by another memory)",
    ];
    assert_eq!(text, want.join("\n"));
    assert_eq!(got.ids, [id(1), id(3)]);
    assert_eq!(got.chars, text.chars().count());
    assert_eq!(got.event_id, Some(cps("01KAAAAAAAAAAAAAAAAAAAAAAA")));
    assert_eq!(
        host.asked[2..],
        ["pairs", "claim [1] [4, 3]", "bind", "record session_brief"]
    );
    let (kind, fields) = &host.rows[0];
    assert_eq!(kind, "session_brief");
    assert_eq!(
        keys(fields),
        [
            "event_id",
            "session_id",
            "harness",
            "source",
            "segment",
            "ids",
            "chars",
            "standing",
            "work",
            "values",
            "left_out",
            "omitted",
            "probe_query",
            "ranked_by",
            "rc3_admitted",
            "checkout",
            "membership_rule",
            "rule",
            "transcript_path",
        ]
    );
    assert_eq!(
        *get(fields, "segment"),
        PyValue::int(7),
        "the claim's segment"
    );
    assert_eq!(*get(fields, "omitted"), list(&[4, 2]));
    assert_eq!(*get(fields, "values"), list(&[]));
    assert_eq!(*get(fields, "left_out"), PyValue::int(0));
    assert_eq!(*get(fields, "standing"), list(&[1]));
    assert_eq!(*get(fields, "work"), list(&[3]));
    assert_eq!(*get(fields, "rc3_admitted"), list(&[1]));
    assert_eq!(*get(fields, "ranked_by"), PyValue::str("probe"));
    assert_eq!(
        *get(fields, "chars"),
        PyValue::int(text.chars().count() as i128)
    );
    let PyValue::Dict(probe) = get(fields, "probe_query") else {
        panic!("redacted")
    };
    assert_eq!(probe.len(), 3);
}

#[test]
fn everything_shown_already_records_the_omitted_and_nothing_at_all_records_nothing() {
    // Shown before the segment was read, or between that and the claim.
    for (viewed, shown) in [(vec![1, 2, 3, 4], vec![]), (vec![], vec![1, 2, 3, 4])] {
        let mut host = Host {
            selection: selection(),
            viewed: viewed.into_iter().collect(),
            shown: shown.into_iter().collect(),
            ..Host::default()
        };
        let got = brief_past_resolution(&mut host, &start(None), Some(&resolution())).unwrap();
        assert!(got.stdout.is_empty());
        assert_eq!(got.event_id, Some(cps("01KAAAAAAAAAAAAAAAAAAAAAAA")));
        let fields = &host.rows[0].1;
        assert_eq!(*get(fields, "ids"), list(&[]));
        assert_eq!(*get(fields, "omitted"), list(&[1, 4, 2, 3]));
        assert_eq!(*get(fields, "rc3_admitted"), list(&[]));
        assert_eq!(*get(fields, "chars"), PyValue::int(0));
    }
    // A selection whose one text holds nothing prints and omits nothing.
    let mut host = Host {
        selection: BriefSelection {
            standing: vec![record(1, " \n", None, 2, 0)],
            ..BriefSelection::default()
        },
        ..Host::default()
    };
    let got = brief_past_resolution(&mut host, &start(None), Some(&resolution())).unwrap();
    assert_eq!(got.event_id, None);
    assert!(host.rows.is_empty());
}

#[test]
fn a_rule_that_finds_no_room_is_counted_and_neither_claimed_nor_omitted() {
    let sentence = |n: u32| format!("Rule {n}: {}.", "keep it ".repeat(120));
    let standing: Vec<Memory> = (1..=9)
        .map(|n| record(n, &sentence(n), None, 2, 0))
        .collect();
    let mut host = Host {
        selection: BriefSelection {
            standing,
            work: vec![record(20, "red", Some("ci"), 2, 0)],
            values: [id(20)].into(),
            ..BriefSelection::default()
        },
        ..Host::default()
    };
    let got = brief_past_resolution(&mut host, &start(None), Some(&resolution())).unwrap();
    let text = to_string(&got.stdout).unwrap();
    assert!(host
        .asked
        .contains(&"claim [1, 2, 3, 4, 5] [20]".to_owned()));
    assert!(text.contains("4 more rules did not fit"), "{text}");
    let fields = &host.rows[0].1;
    assert_eq!(*get(fields, "left_out"), PyValue::int(4));
    assert_eq!(*get(fields, "omitted"), list(&[]));
    assert_eq!(*get(fields, "values"), list(&[20]));
    assert_eq!(*get(fields, "ids"), list(&[1, 2, 3, 4, 5, 20]));
}

#[test]
fn a_row_that_cannot_land_drops_the_claim() {
    let mut host = Host {
        selection: selection(),
        raise_row: true,
        ..Host::default()
    };
    let got = brief_past_resolution(&mut host, &start(None), Some(&resolution()));
    assert_eq!(got.unwrap_err().class, "OperationalError");
    assert_eq!(host.asked.last().unwrap(), "forget");
}
