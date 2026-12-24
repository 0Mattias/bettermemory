//! `brief_hook::brief_past_resolution` over a scripted host: each gate of
//! `session_brief` past the resolution on its own, with the reference's
//! answer. A wrong build fails here: a brief after a resume or a compact,
//! a switch read after the count, the count read before the caller, a
//! segment row beside a recorded brief or after a startup, the notice
//! after the lead lines, the lines joined otherwise, the chars of the
//! text before its lead, a remint lost, the admitted-nothing row without
//! its fields or its note, the caller bound after the row, the compact's
//! and the subagent's fields, and the source read as given.

use bettermemory_core::brief_hook::{
    brief_past_resolution, delivery_membership, opened_by, segment_compaction, BriefHost, Fields,
    Start,
};
use bettermemory_core::brief_select::BriefSelection;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::recall::choose::HookResult;
use bettermemory_core::recall::turn::Admitted;
use bettermemory_core::recall_prompt::PyException;
use bettermemory_core::recall_settle::{Key, RecorderSpec, SegmentView};
use bettermemory_core::recall_state::Subagent;
use bettermemory_core::store::caller::Resolution;
use bettermemory_core::unicode::{cps, to_string};

fn now() -> DateTime {
    DateTime::from_unix_micros_utc(1_766_000_000_000_000).unwrap()
}

fn view(segment: i128, marker: Option<&str>) -> SegmentView {
    SegmentView {
        segment: PyValue::int(segment),
        started_at: now(),
        shown: Default::default(),
        deliveries: 0,
        shown_by: Default::default(),
        settled: Default::default(),
        review_roots: Default::default(),
        marker: marker.map(cps),
    }
}

/// What the host was asked, in order.
#[derive(Default)]
struct Host {
    lines: Vec<&'static str>,
    opened: bool,
    marker: Option<&'static str>,
    on: bool,
    count: i64,
    nothing: Option<&'static str>,
    in_project: bool,
    notice: &'static str,
    asked: Vec<String>,
    rows: Vec<(String, Fields, Option<PyStr>)>,
}

impl Host {
    fn new() -> Host {
        Host {
            on: true,
            ..Host::default()
        }
    }
}

impl BriefHost for Host {
    fn lead_lines(&mut self, _: Option<&Resolution>) -> Result<Vec<PyStr>, PyException> {
        self.asked.push("lines".into());
        Ok(self.lines.iter().map(|l| cps(l)).collect())
    }
    fn open_segment(&mut self, _: &Start<'_>) -> Result<(SegmentView, bool), PyException> {
        self.asked.push("open".into());
        Ok((view(3, self.marker), self.opened))
    }
    fn session_brief_on(&self) -> bool {
        self.on
    }
    fn telemetry(&self) -> bool {
        true
    }
    fn caller_root(&mut self) -> Result<Option<PyStr>, PyException> {
        self.asked.push("caller".into());
        Ok(Some(cps("/w")))
    }
    fn count_memories(&mut self) -> Result<i64, PyException> {
        self.asked.push("count".into());
        Ok(self.count)
    }
    fn admission(&mut self, _: Option<&Resolution>) -> Result<Admitted, PyException> {
        self.asked.push("admission".into());
        Ok(Admitted {
            nothing: self.nothing.map(cps),
            in_project: self.in_project,
        })
    }
    fn ulid(&mut self) -> Result<PyStr, PyException> {
        Ok(cps("01KAAAAAAAAAAAAAAAAAAAAAAA"))
    }
    fn record(
        &mut self,
        spec: &RecorderSpec<'_>,
        kind: &str,
        fields: Fields,
    ) -> Result<(), PyException> {
        self.asked.push(format!("record {kind}"));
        self.rows.push((
            kind.to_owned(),
            fields,
            spec.worktree_root.map(<[u32]>::to_vec),
        ));
        Ok(())
    }
    fn bind_transcript(&mut self, _: &Key) {
        self.asked.push("bind".into());
    }
    fn note_shown(&mut self, _: &Key, _: DateTime, event_id: &[u32]) {
        self.asked
            .push(format!("note {}", to_string(event_id).unwrap()));
    }
    fn select_brief(
        &mut self,
        _: &[u32],
        _: Option<&Resolution>,
        _: &DateTime,
    ) -> Result<BriefSelection, PyException> {
        self.asked.push("project".into());
        Err(PyException {
            class: "NotImplementedError".into(),
            message: cps("past"),
        })
    }
    fn orphan_notice(&mut self) -> Result<PyStr, PyException> {
        Ok(cps(self.notice))
    }
}

fn start(source: &'static str, agent: Option<Subagent>) -> Start<'static> {
    Start {
        key: (cps("claude-code"), cps("s1")),
        opened_by: source,
        agent,
        transcript_path: None,
        now: now(),
    }
}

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

fn get<'a>(fields: &'a Fields, key: &str) -> Option<&'a PyValue> {
    fields
        .iter()
        .find(|(k, _)| *k == PyValue::str(key))
        .map(|(_, v)| v)
}

fn out(result: &HookResult) -> String {
    to_string(&result.stdout).unwrap()
}

#[test]
fn the_source_reads_as_a_startup_unless_it_is_one_of_four() {
    for (given, read) in [
        (Some("clear"), "clear"),
        (Some("compact"), "compact"),
        (Some("resume"), "resume"),
        (Some("startup"), "startup"),
        (Some("Clear"), "startup"),
        (Some(""), "startup"),
        (None, "startup"),
    ] {
        let given = given.map(cps);
        assert_eq!(opened_by(given.as_deref()), read);
    }
}

#[test]
fn no_brief_after_a_resume_or_a_compact_and_none_with_the_switch_off() {
    for source in ["resume", "compact"] {
        let mut host = Host {
            count: 1,
            in_project: true,
            ..Host::new()
        };
        let got = brief_past_resolution(&mut host, &start(source, None), Some(&resolution()));
        assert_eq!(got.unwrap().event_id, None, "{source}");
        assert!(!host.asked.iter().any(|a| a == "count" || a == "admission"));
    }
    let mut host = Host {
        on: false,
        count: 1,
        ..Host::new()
    };
    brief_past_resolution(&mut host, &start("startup", None), None).unwrap();
    assert_eq!(host.asked, ["lines", "open"]);
}

#[test]
fn the_caller_is_read_before_the_count_and_an_empty_store_shows_nothing() {
    let mut host = Host::new();
    let got = brief_past_resolution(&mut host, &start("startup", None), None).unwrap();
    assert_eq!(host.asked, ["lines", "open", "caller", "count"]);
    assert_eq!(got, bettermemory_core::brief_hook::empty());
}

#[test]
fn a_caller_outside_a_project_is_shown_nothing_and_one_inside_goes_on() {
    let mut host = Host {
        count: 2,
        ..Host::new()
    };
    let got = brief_past_resolution(&mut host, &start("startup", None), Some(&resolution()));
    assert_eq!(got.unwrap().event_id, None);
    assert!(host.rows.is_empty());
    let mut host = Host {
        count: 2,
        in_project: true,
        ..Host::new()
    };
    let got = brief_past_resolution(&mut host, &start("clear", None), Some(&resolution()));
    assert_eq!(got.unwrap_err().class, "NotImplementedError");
    assert_eq!(host.asked.last().unwrap(), "project");
    assert!(host.rows.is_empty(), "a raise records no segment row");
}

#[test]
fn a_caller_admitted_nothing_gets_its_row_its_note_and_no_segment_row() {
    let mut host = Host {
        count: 1,
        nothing: Some("indeterminate"),
        ..Host::new()
    };
    let got = brief_past_resolution(&mut host, &start("clear", None), None).unwrap();
    assert_eq!(
        got.event_id.as_deref().map(|e| to_string(e).unwrap()),
        Some("01KAAAAAAAAAAAAAAAAAAAAAAA".to_owned())
    );
    assert_eq!(got.stdout, Vec::<u32>::new());
    assert_eq!(
        host.asked[host.asked.len() - 3..],
        [
            "bind",
            "record session_brief",
            "note 01KAAAAAAAAAAAAAAAAAAAAAAA"
        ]
    );
    assert_eq!(host.rows.len(), 1);
    let (kind, fields, root) = &host.rows[0];
    assert_eq!(kind, "session_brief");
    assert_eq!(root.as_deref(), Some(&cps("/w")[..]));
    let want = [
        ("source", PyValue::str("clear")),
        ("segment", PyValue::int(3)),
        ("ids", PyValue::List(Vec::new())),
        ("chars", PyValue::int(0)),
        ("omitted", PyValue::List(Vec::new())),
        (
            "membership",
            PyValue::str("admitted nothing: indeterminate"),
        ),
        ("rc3_admitted", PyValue::List(Vec::new())),
        ("checkout", PyValue::None),
        ("membership_rule", PyValue::str("indeterminate")),
        ("rule", PyValue::str("rs-v9")),
        ("harness", PyValue::str("claude-code")),
        ("session_id", PyValue::str("s1")),
    ];
    for (key, value) in want {
        assert_eq!(get(fields, key), Some(&value), "{key}");
    }
    assert_eq!(get(fields, "transcript_path"), None);
}

#[test]
fn a_new_segment_without_a_brief_records_its_row() {
    for (source, rows) in [("clear", 1), ("compact", 1), ("startup", 0), ("resume", 0)] {
        let mut host = Host::new();
        brief_past_resolution(&mut host, &start(source, None), None).unwrap();
        assert_eq!(host.rows.len(), rows, "{source}");
        if rows == 1 {
            let fields = &host.rows[0].1;
            assert_eq!(host.rows[0].0, "segment_opened");
            assert_eq!(get(fields, "segment"), Some(&PyValue::int(3)));
            assert_eq!(get(fields, "source"), Some(&PyValue::str(source)));
        }
    }
}

#[test]
fn the_compact_and_the_subagent_ride_on_the_row() {
    let agent = Subagent::from_payload(Some(&cps("a1")), Some(&cps("Explore")));
    let got = segment_compaction("compact", true, &view(1, Some("m")), agent.as_ref());
    let keys: Vec<String> = got
        .iter()
        .map(|(k, _)| match k {
            PyValue::Str(k) => to_string(k).unwrap(),
            _ => panic!("a str key"),
        })
        .collect();
    assert_eq!(keys, ["marker", "agent_id", "agent_from", "agent_type"]);
    assert_eq!(got[0].1, PyValue::str("m"));
    let got = segment_compaction("compact", true, &view(1, None), None);
    assert_eq!(got, vec![(PyValue::str("marker"), PyValue::None)]);
    let got = segment_compaction("compact", false, &view(1, Some("m")), None);
    assert_eq!(
        got,
        vec![(PyValue::str("marker_absent"), PyValue::Bool(true))]
    );
    assert!(segment_compaction("clear", true, &view(1, Some("m")), None).is_empty());
}

#[test]
fn the_membership_fields_name_the_rule_or_what_admitted_nothing() {
    let admitted = |nothing: Option<&str>| Admitted {
        nothing: nothing.map(cps),
        in_project: false,
    };
    let r = resolution();
    let got = delivery_membership(Some(&r), &admitted(None));
    assert_eq!(got[0].1, PyValue::str("K001"));
    assert_eq!(got[1].1, PyValue::str("r1"));
    let got = delivery_membership(Some(&r), &admitted(Some("deferred")));
    assert_eq!(got[1].1, PyValue::str("deferred"));
    let got = delivery_membership(None, &admitted(None));
    assert_eq!(
        got,
        vec![
            (PyValue::str("checkout"), PyValue::None),
            (
                PyValue::str("membership_rule"),
                PyValue::str("no_resolution")
            ),
        ]
    );
}

#[test]
fn the_notice_leads_the_lines_and_the_lines_lead_the_text() {
    let mut host = Host {
        lines: vec!["one", "two"],
        notice: "lost",
        ..Host::new()
    };
    let got = brief_past_resolution(&mut host, &start("startup", None), None).unwrap();
    assert_eq!(out(&got), "lost\none\ntwo");
    assert_eq!(got.chars, "lost\none\ntwo".len());
    let mut host = Host {
        notice: "lost",
        ..Host::new()
    };
    let got = brief_past_resolution(&mut host, &start("startup", None), None).unwrap();
    assert_eq!((out(&got).as_str(), got.chars), ("lost", 4));
    let mut host = Host {
        lines: vec![""],
        ..Host::new()
    };
    let got = brief_past_resolution(&mut host, &start("startup", None), None).unwrap();
    assert_eq!((out(&got).as_str(), got.chars), ("", 0));
}

#[test]
fn a_remint_rides_on_whatever_is_answered() {
    let mut r = resolution();
    r.remint_token = true;
    let mut host = Host {
        lines: vec!["one"],
        ..Host::new()
    };
    let got = brief_past_resolution(&mut host, &start("startup", None), Some(&r)).unwrap();
    assert_eq!(
        got.membership,
        Some(PyValue::Dict(vec![(
            PyValue::str("remint"),
            PyValue::Bool(true)
        )]))
    );
    let mut host = Host::new();
    let got = brief_past_resolution(&mut host, &start("startup", None), Some(&r)).unwrap();
    assert!(got.membership.is_some());
    let mut host = Host::new();
    let got = brief_past_resolution(&mut host, &start("startup", None), Some(&resolution()));
    assert_eq!(got.unwrap().membership, None);
}

#[test]
fn a_control_token_in_a_lead_line_is_named_and_counted() {
    let mut host = Host {
        lines: vec!["a <|im_start|> b"],
        ..Host::new()
    };
    let got = brief_past_resolution(&mut host, &start("startup", None), None).unwrap();
    assert_eq!(got.chars, got.stdout.len());
    assert!(!out(&got).contains("<|im_start|>"));
}
