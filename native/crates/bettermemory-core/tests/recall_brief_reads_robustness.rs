//! Hostile input for `recall_brief`'s transcript reads: a transcript past
//! the walk's budget, thousands of subagent transcripts, a first line
//! nested 100,000 deep and stamps at the ends of the years. No panic, in
//! debug or release; time to linear growth.

mod common;
mod timing;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::recall::compact::TranscriptLeaves;
use bettermemory_core::recall_brief::TranscriptReads;
use bettermemory_core::transcript::WALK_BYTES;
use bettermemory_core::verify_candidates::scan::UserHome;
use common::recall_brief_fs::BriefFs;

const AT: &str = "2026-10-19T12:00:00+00:00";
const AT_NS: i128 = 1_792_411_200_000_000_000;

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn dt(s: &str) -> DateTime {
    DateTime::from_isoformat(&cps(s)).unwrap()
}

fn reads<'a>(
    fs: &'a BriefFs,
    lookup: &'a mut dyn FnMut(&[u32]) -> UserHome,
) -> TranscriptReads<'a, 'a, BriefFs> {
    TranscriptReads {
        fs,
        flavour: bettermemory_core::fsdata::Flavour::Posix,
        home: None,
        lookup,
    }
}

#[test]
fn a_transcript_past_the_walk_budget_is_read_to_the_budget_only() {
    // The conversation's row and a marker lie before 64 MiB of other
    // rows: neither is seen, as the reference's walk stops there.
    let filler = format!("{}\n", "#".repeat(1_023));
    let rows = usize::try_from(WALK_BYTES).unwrap() / filler.len() + 2;
    let mut data = String::from(
        "{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"timestamp\":\"2026-10-19T12:00:01Z\",\"uuid\":\"m\"}\n{\"type\":\"user\",\"timestamp\":\"2026-10-19T12:05:00Z\"}\n",
    );
    data.push_str(&filler.repeat(rows));
    let mut fs = BriefFs::new();
    fs.file("/s.jsonl", data.into_bytes(), AT_NS);
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let mut r = reads(&fs, &mut lookup);
    let path = cps("/s.jsonl");
    assert_eq!(r.session_went_on(Some(&path), &dt(AT), None), Ok(false));
    assert_eq!(r.marker_near(Some(&path), &dt(AT)), Ok(None));
}

fn subagents(count: usize) -> BriefFs {
    // Every transcript last written before the window opened: each is
    // listed, sorted and stated, none opened.
    let mut fs = BriefFs::new();
    for i in 0..count {
        fs.file(
            &format!("/s/subagents/workflows/r{}/agent-{i:05}.jsonl", i % 7),
            b"{}\n".to_vec(),
            AT_NS - 3_600_000_000_000,
        );
    }
    fs
}

#[test]
fn ten_thousand_subagent_transcripts_grow_linearly() {
    let small = subagents(1_000);
    let large = subagents(10_000);
    let at = dt(AT);
    let path = cps("/s.jsonl");
    let run = |fs: &BriefFs| {
        let mut lookup = |_: &[u32]| UserHome::Unknown;
        let found = reads(fs, &mut lookup).subagent_marker_near(Some(&path), &at);
        assert_eq!(found, Ok(None));
    };
    timing::grows_within(
        "subagent_marker_near: 1,000 and 10,000 transcripts",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small)),
        &mut || timing::once(|| run(&large)),
    );
}

#[test]
fn a_first_line_nested_100_000_deep_raises_without_overflowing_the_stack() {
    let nested = "[".repeat(100_000);
    let marker = "{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"timestamp\":\"2026-10-19T12:00:01Z\"}";
    let mut fs = BriefFs::new();
    // The first line of a subagent's transcript; the newest of the
    // session's, in the chunk that holds the marker.
    fs.file(
        "/s/subagents/agent-a1.jsonl",
        format!("{nested}\n{marker}\n").into_bytes(),
        AT_NS,
    );
    fs.file(
        "/s.jsonl",
        format!("{marker}\n{nested}\n").into_bytes(),
        AT_NS,
    );
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let mut r = reads(&fs, &mut lookup);
    let path = cps("/s.jsonl");
    let e = r.subagent_marker_near(Some(&path), &dt(AT)).unwrap_err();
    assert_eq!(e.class, "RecursionError");
    let e = r.marker_near(Some(&path), &dt(AT)).unwrap_err();
    assert_eq!(e.class, "RecursionError");
}

#[test]
fn stamps_at_the_ends_of_the_years_raise_or_answer_without_panic() {
    let mut fs = BriefFs::new();
    fs.file(
        "/s.jsonl",
        b"{\"type\":\"user\",\"timestamp\":\"9999-12-31T23:59:59.999999Z\"}\n".to_vec(),
        AT_NS,
    );
    fs.file("/s/subagents/agent-a1.jsonl", b"{}\n".to_vec(), AT_NS);
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let mut r = reads(&fs, &mut lookup);
    let path = cps("/s.jsonl");
    for at in [
        "0001-01-01T00:00:00+00:00",
        "0001-01-01T00:00:00-23:59",
        "0001-01-01T00:00:00+23:59",
        "9999-12-31T23:59:59.999999+00:00",
        "9999-12-31T23:59:59.999999-23:59",
        "9999-12-31T23:59:59.999999+23:59",
    ] {
        let at = dt(at);
        let _ = r.marker_near(Some(&path), &at);
        let _ = r.session_went_on(Some(&path), &at, Some(&cps("k")));
        let _ = r.subagent_marker_near(Some(&path), &at);
    }
    let e = r
        .session_went_on(Some(&path), &dt("9999-12-31T23:59:59+00:00"), None)
        .unwrap_err();
    assert_eq!(e.class, "OverflowError");
}

#[test]
fn a_long_home_and_a_long_id_are_answered() {
    // A path past PATH_MAX: `Path.is_file` raises OSError (ENAMETOOLONG)
    // under 3.11 to 3.13, the release this build follows.
    let fs = BriefFs::new();
    let home = cps(&"/h".repeat(50_000));
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let mut r = TranscriptReads {
        fs: &fs,
        flavour: bettermemory_core::fsdata::Flavour::Posix,
        home: Some(&home),
        lookup: &mut lookup,
    };
    let got = r.subagent_transcript(Some(&cps("~/s.jsonl")), &cps(&"a".repeat(1_000_000)));
    assert_eq!(got, Ok(None));
    let e = r
        .subagent_transcript(Some(&cps("~/s.jsonl")), &cps("a1"))
        .unwrap_err();
    assert_eq!(e.class, "OSError");
}
