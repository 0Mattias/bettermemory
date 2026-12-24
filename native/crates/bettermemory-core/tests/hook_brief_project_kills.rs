//! `brief_select::select_brief` over scripted reads and the brief of a
//! caller in a project over a scripted host: each rule of `_select_brief`
//! and `_print_brief` on its own, with the reference's answer. A wrong
//! build fails here: standing ids left in the work list, an excluded id
//! asked of the admission, history, held or open contradictions kept,
//! a contradiction answered by a later update still withholding, outside
//! rows kept, the newest read once only or past a short read, the work
//! list's fill counted over the probe's pool, more than eight suppressed
//! names or reasons asked past them, the payload without its resolution,
//! a probe read without a transcript, the claim's omitted ids lost, a row
//! for nothing shown and nothing omitted, the row's keys out of order, the
//! state kept past a row's raise, and the marks dropped.

mod common;

use std::collections::{HashMap, HashSet};

use bettermemory_core::brief_hook::{brief_past_resolution, BriefHost, Fields, Start};
use bettermemory_core::brief_select::{
    select_brief, suppressed_payload, SelectReads, BRIEF_STANDING, BRIEF_WORK, SUPPRESSED_NAMED,
};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::recall::turn::Admitted;
use bettermemory_core::recall_brief::BriefSelection;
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

fn at(text: &str) -> DateTime {
    DateTime::from_isoformat(&cps(text)).unwrap()
}

/// The store and admission, scripted; what was asked, in order.
#[derive(Default)]
struct Reads {
    standing: Vec<u32>,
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

impl SelectReads for Reads {
    fn standing_ids(&mut self) -> Result<Vec<PyStr>, PyException> {
        self.asked.push("standing".into());
        Ok(self.standing.iter().map(|n| id(*n)).collect())
    }
    fn light_by_ids(&mut self, ids: &[PyStr]) -> Result<Vec<Memory>, PyException> {
        Ok(ids.iter().map(|i| memory(n_of(i))).collect())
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
        Ok(from.iter().take(size).map(|n| memory(*n)).collect())
    }
    fn prime(&mut self, _: &[PyStr]) -> Result<(), PyException> {
        Ok(())
    }
    fn admits_id(&mut self, id: &[u32]) -> Result<bool, PyException> {
        self.asked.push(format!("admits {}", n_of(id)));
        Ok(!self.refused.contains(&n_of(id)))
    }
    fn in_force(&mut self, ids: &[PyStr]) -> Result<HashMap<PyStr, (bool, bool)>, PyException> {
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
        limit: i64,
    ) -> Result<Vec<Memory>, PyException> {
        self.asked
            .push(format!("ranked {} {limit}", memories.len()));
        Ok(memories.iter().take(limit as usize).cloned().collect())
    }
}

fn ns(memories: &[Memory]) -> Vec<u32> {
    memories.iter().map(|m| n_of(&m.fields.id)).collect()
}

#[test]
fn standing_ids_leave_the_work_list_and_are_never_asked_of_the_admission() {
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
    assert!(reads.asked.contains(&format!("ranked 1 {BRIEF_STANDING}")));
    assert!(reads.asked.contains(&format!("ranked 1 {BRIEF_WORK}")));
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
fn history_held_outside_and_open_contradictions_leave_the_work_list() {
    let mut reads = Reads {
        standing: vec![9],
        newest: vec![1, 2, 3, 4, 5, 6, 9],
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
        "an outside standing record is withheld"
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
        Ok((view(), false))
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
        self.asked.push("claim".into());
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
        work: vec![memory(2), memory(3)],
        ranked_by: "probe",
        ..BriefSelection::default()
    }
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
        shown: [2].into(),
        pairs: vec![(id(3), id(9), cps("cf-0123456789abcdefgh"))],
        ..Host::default()
    };
    let path = cps("/t.jsonl");
    let got = brief_past_resolution(&mut host, &start(Some(&path)), Some(&resolution())).unwrap();
    let text = to_string(&got.stdout).unwrap();
    assert!(text.contains("In force:\n"), "{text}");
    assert!(!text.contains("record 2"), "{text}");
    assert!(
        text.ends_with("record 3 [disputed: cf-0123456789ab]"),
        "{text}"
    );
    assert_eq!(got.ids, [id(1), id(3)]);
    assert_eq!(got.chars, text.chars().count());
    assert_eq!(got.event_id, Some(cps("01KAAAAAAAAAAAAAAAAAAAAAAA")));
    assert_eq!(
        host.asked[2..],
        ["pairs", "claim", "bind", "record session_brief"]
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
    assert_eq!(*get(fields, "omitted"), list(&[2]));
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
    let mut host = Host {
        selection: selection(),
        shown: [1, 2, 3].into(),
        ..Host::default()
    };
    let got = brief_past_resolution(&mut host, &start(None), Some(&resolution())).unwrap();
    assert!(got.stdout.is_empty());
    assert_eq!(got.event_id, Some(cps("01KAAAAAAAAAAAAAAAAAAAAAAA")));
    let fields = &host.rows[0].1;
    assert_eq!(*get(fields, "ids"), list(&[]));
    assert_eq!(*get(fields, "omitted"), list(&[1, 2, 3]));
    assert_eq!(*get(fields, "rc3_admitted"), list(&[]));
    assert_eq!(*get(fields, "chars"), PyValue::int(0));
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
