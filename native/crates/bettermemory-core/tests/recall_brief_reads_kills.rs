//! Cases a plausible wrong implementation of `recall_brief`'s transcript
//! reads answers differently from the reference: each states what the
//! reference answers and the slip it catches.

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::recall::compact::TranscriptLeaves;
use bettermemory_core::recall_brief::transcript_reads::st_mtime;
use bettermemory_core::recall_brief::TranscriptReads;
use bettermemory_core::recall_prompt::PyException;
use bettermemory_core::recall_state::Subagent;
use bettermemory_core::transcript::CompactMarker;
use bettermemory_core::verify_candidates::scan::UserHome;
use common::recall_brief_fs::BriefFs;

const AT: &str = "2026-10-19T12:00:00+00:00";
/// `AT` in nanoseconds since the epoch.
const AT_NS: i128 = 1_792_411_200_000_000_000;

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn dt(s: &str) -> DateTime {
    DateTime::from_isoformat(&cps(s)).unwrap()
}

/// A stamp `secs` after `AT` as Claude Code writes it.
fn z(secs: i64) -> String {
    let base = dt(AT);
    let moved = base.minus_micros(-i128::from(secs) * 1_000_000).unwrap();
    moved.isoformat().replace("+00:00", "Z")
}

fn conv(secs: i64, extra: &str) -> String {
    format!(
        "{{\"type\":\"user\",\"timestamp\":\"{}\"{extra}}}\n",
        z(secs)
    )
}

fn boundary(secs: i64, uuid: &str) -> String {
    format!(
        "{{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"timestamp\":\"{}\",\"uuid\":\"{uuid}\"}}\n",
        z(secs)
    )
}

fn with<T>(fs: &BriefFs, call: impl FnOnce(&mut TranscriptReads<'_, '_, BriefFs>) -> T) -> T {
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let mut reads = TranscriptReads {
        fs,
        flavour: bettermemory_core::fsdata::Flavour::Posix,
        home: None,
        lookup: &mut lookup,
    };
    call(&mut reads)
}

fn went(lines: &str, at: &str, opened_on: Option<&str>) -> Result<bool, PyException> {
    let mut fs = BriefFs::new();
    fs.file("/s.jsonl", lines.as_bytes().to_vec(), AT_NS);
    let o = opened_on.map(cps);
    with(&fs, |r| {
        r.session_went_on(Some(&cps("/s.jsonl")), &dt(at), o.as_deref())
    })
}

type Found = Option<(Subagent, CompactMarker)>;

fn subagent(fs: &BriefFs, at: &str) -> Result<Found, PyException> {
    with(fs, |r| {
        r.subagent_marker_near(Some(&cps("/s.jsonl")), &dt(at))
    })
}

fn agent_of(found: &Found) -> Option<String> {
    found.as_ref().map(|(s, _)| {
        s.agent_id
            .iter()
            .map(|&c| char::from_u32(c).unwrap())
            .collect()
    })
}

#[test]
fn the_stamp_is_compared_by_instant_not_by_fields() {
    // 09:00:00-03:00 is 12:00:00Z: a row at 12:01:01Z went on. Fields
    // compared would read 12:01:01 against 09:01:00 at either offset.
    assert_eq!(
        went(&conv(61, ""), "2026-10-19T09:00:00-03:00", None),
        Ok(true)
    );
    assert_eq!(
        went(&conv(59, ""), "2026-10-19T15:00:00+03:00", None),
        Ok(false)
    );
}

#[test]
fn the_window_is_strictly_past() {
    // `stamp > at + 60 s`: a row at exactly +60 s has not gone on.
    assert_eq!(went(&conv(60, ""), AT, None), Ok(false));
    assert_eq!(went(&conv(61, ""), AT, None), Ok(true));
}

#[test]
fn the_newest_marker_is_read_only_after_the_conversation_went_on() {
    // A naive `at`: the marker read would raise TypeError on the
    // boundary's aware stamp; the reference never reads it, since no row
    // of the conversation carries a stamp.
    let lines = format!("{}{}", boundary(0, "k"), "{\"type\":\"user\"}\n");
    assert_eq!(went(&lines, "2026-10-19T12:00:00", None), Ok(false));
}

#[test]
fn an_unhashable_type_raises() {
    let lines = format!("{}{{\"type\":[\"user\"]}}\n", conv(120, ""));
    assert_eq!(
        went(&lines, AT, None).map_err(|e| e.class),
        Err("TypeError".into())
    );
    let lines = format!(
        "{}{{\"type\":{{\"a\":1}},\"isSidechain\":true}}\n",
        conv(120, "")
    );
    assert_eq!(
        went(&lines, AT, None).map_err(|e| e.class),
        Err("TypeError".into())
    );
}

#[test]
fn the_year_bounds_raise_overflow() {
    let e = went(&conv(1, ""), "9999-12-31T23:59:30+00:00", None).unwrap_err();
    assert_eq!(e.class, "OverflowError");
    let lines = "{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"timestamp\":\"0001-01-01T00:05:00Z\",\"uuid\":\"k\"}\n{\"type\":\"user\",\"timestamp\":\"0001-01-01T00:20:00Z\"}\n";
    let e = went(lines, "0001-01-01T00:09:00+00:00", Some("j")).unwrap_err();
    assert_eq!(e.class, "OverflowError");
    // `opened_on` decides first: no subtraction, no overflow.
    assert_eq!(
        went(lines, "0001-01-01T00:09:00+00:00", Some("k")),
        Ok(true)
    );
    let mut fs = BriefFs::new();
    fs.dir("/s/subagents");
    let e = subagent(&fs, "0001-01-01T00:00:30+00:00").unwrap_err();
    assert_eq!(e.class, "OverflowError");
}

#[test]
fn a_nested_line_raises_recursion_error() {
    let nested = "[".repeat(20_000);
    let lines = format!("{}{nested}\n", conv(120, ""));
    assert_eq!(
        went(&lines, AT, None).map_err(|e| e.class),
        Err("RecursionError".into())
    );
    let mut fs = BriefFs::new();
    fs.file(
        "/s/subagents/agent-a1.jsonl",
        format!("{nested}\n{}", boundary(5, "m")).into_bytes(),
        AT_NS,
    );
    assert_eq!(
        subagent(&fs, AT).map_err(|e| e.class),
        Err("RecursionError".into())
    );
}

/// `count` transcripts, the one at `marked` with a marker; all the others
/// are longer than it with `longer`, else shorter.
fn many(count: usize, marked: usize, longer: bool) -> BriefFs {
    let mut fs = BriefFs::new();
    for i in 0..count {
        let mut body = conv(0, "");
        if i == marked {
            body.push_str(&boundary(5, "m"));
        } else if longer {
            body.push_str(&conv(0, &format!(",\"x\":\"{}\"", "y".repeat(1_000))));
        }
        fs.file(
            &format!("/s/subagents/agent-{i:03}.jsonl"),
            body.into_bytes(),
            AT_NS,
        );
    }
    fs
}

#[test]
fn at_most_sixty_four_transcripts_are_read() {
    // The largest ones: the last by name is read when it is among them, and
    // the first by name is not when 64 are longer.
    let found = |count, marked, longer| {
        let fs = many(count, marked, longer);
        agent_of(&subagent(&fs, AT).unwrap())
    };
    assert_eq!(found(65, 64, false), Some("064".into()));
    assert_eq!(found(65, 0, true), None);
    assert_eq!(found(64, 0, true), Some("000".into()));
}

#[test]
fn paths_are_ordered_by_parts_not_by_text() {
    // "a" sorts before "a-b" by parts; by text "a-b/" sorts first, since
    // '-' is below '/'. Equal sizes and equal distances keep the first.
    let mut fs = BriefFs::new();
    fs.file(
        "/s/subagents/workflows/a-b/agent-x1.jsonl",
        boundary(5, "b").into_bytes(),
        AT_NS,
    );
    fs.file(
        "/s/subagents/workflows/a/agent-x2.jsonl",
        boundary(-5, "a").into_bytes(),
        AT_NS,
    );
    assert_eq!(agent_of(&subagent(&fs, AT).unwrap()), Some("x2".into()));
    let got = with(&fs, |r| {
        r.subagent_transcript(Some(&cps("/s.jsonl")), &cps("x1"))
    });
    assert_eq!(
        got.unwrap(),
        Some(cps("/s/subagents/workflows/a-b/agent-x1.jsonl"))
    );
}

#[test]
fn an_empty_agent_type_is_none() {
    let mut fs = BriefFs::new();
    fs.file(
        "/s/subagents/agent-a1.jsonl",
        boundary(5, "m").into_bytes(),
        AT_NS,
    );
    fs.file(
        "/s/subagents/agent-a1.meta.json",
        b"{\"agentType\":\"\"}".to_vec(),
        AT_NS,
    );
    let (sub, _) = subagent(&fs, AT).unwrap().unwrap();
    assert_eq!(sub.agent_type, None);
    assert_eq!(sub.found_by, cps("transcript"));
}

#[test]
fn a_name_agent_id_refuses_is_skipped_per_file() {
    let mut fs = BriefFs::new();
    for name in ["agent-_x", "agent-", "agent-x.y"] {
        fs.file(
            &format!("/s/subagents/{name}.jsonl"),
            boundary(1, "m").into_bytes(),
            AT_NS,
        );
    }
    assert_eq!(agent_of(&subagent(&fs, AT).unwrap()), None);
    fs.file(
        "/s/subagents/agent-ok.jsonl",
        boundary(9, "m").into_bytes(),
        AT_NS,
    );
    assert_eq!(agent_of(&subagent(&fs, AT).unwrap()), Some("ok".into()));
}

#[test]
fn an_old_file_is_skipped_at_its_float_mtime() {
    // `st_mtime < (at - 60 s).timestamp()`, in doubles: a microsecond
    // short of the window's opening is skipped, the opening itself kept.
    let open = AT_NS - 60_000_000_000;
    for (mtime, kept) in [(open, true), (open - 1_000, false)] {
        let mut fs = BriefFs::new();
        fs.file(
            "/s/subagents/agent-a1.jsonl",
            boundary(5, "m").into_bytes(),
            mtime,
        );
        assert_eq!(agent_of(&subagent(&fs, AT).unwrap()).is_some(), kept);
    }
    assert_eq!(st_mtime(1_500_000_000), 1.5);
    assert_eq!(st_mtime(-500_000_000), -0.5);
}

#[test]
fn a_naive_at_declines_the_subagent_read() {
    // The reference reads a naive `at` in local time (`timestamp()`).
    let mut fs = BriefFs::new();
    fs.dir("/s/subagents");
    let e = subagent(&fs, "2026-10-19T12:00:00").unwrap_err();
    assert_eq!(e.class, "NotPorted");
}

#[test]
fn the_windows_flavour_declines_a_path_and_answers_none_without_one() {
    use bettermemory_core::fsdata::{Flavour, MemFs};
    let fs = MemFs::new(Flavour::Windows);
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let mut reads = TranscriptReads {
        fs: &fs,
        flavour: Flavour::Windows,
        home: None,
        lookup: &mut lookup,
    };
    let path = cps("C:\\s.jsonl");
    let e = reads.marker_near(Some(&path), &dt(AT)).unwrap_err();
    assert_eq!(e.class, "NotPorted");
    let e = reads
        .subagent_transcript(Some(&path), &cps("a1"))
        .unwrap_err();
    assert_eq!(e.class, "NotPorted");
    assert_eq!(reads.subagent_marker_near(None, &dt(AT)), Ok(None));
    assert_eq!(reads.session_went_on(Some(&[]), &dt(AT), None), Ok(false));
}

#[test]
fn a_listed_name_whose_stat_is_refused_raises() {
    // The workflow glob keeps `agent-abc.jsonl` because `lstat` finds the
    // link; `is_file` then raises PermissionError from `stat`, as the
    // reference does for a link into a folder it may not search. A glob
    // that tested the name with `stat` would drop it and answer the
    // direct path.
    let mut fs = BriefFs::new();
    fs.link(
        "/s/subagents/workflows/a/agent-abc.jsonl",
        "/locked/agent-abc.jsonl",
    );
    fs.deny("/s/subagents/workflows/a/agent-abc.jsonl");
    let got = with(&fs, |r| {
        r.subagent_transcript(Some(&cps("/s.jsonl")), &cps("abc"))
    });
    assert_eq!(got.unwrap_err().class, "PermissionError");
}

#[test]
fn a_false_sidechain_row_is_conversation() {
    // `isSidechain is True` passes over only the bool true: a row with
    // false is the newest conversation row and decides.
    assert_eq!(
        went(
            &format!("{}{}", conv(10, ""), conv(120, ",\"isSidechain\":false")),
            AT,
            None
        ),
        Ok(true)
    );
}

fn refusing(
    fs: &BriefFs,
    call: impl FnOnce(&mut TranscriptReads<'_, '_, BriefFs>) -> Result<(), PyException>,
) -> String {
    let mut lookup = |_: &[u32]| UserHome::Refused;
    let mut reads = TranscriptReads {
        fs,
        flavour: bettermemory_core::fsdata::Flavour::Posix,
        home: None,
        lookup: &mut lookup,
    };
    call(&mut reads).unwrap_err().class
}

#[test]
fn an_unencodable_text_raises_unicode_encode_error() {
    // `os.scandir` and `pwd.getpwnam` encode before they look for a NUL:
    // a surrogate outside U+DC80..U+DCFF raises UnicodeEncodeError, a NUL
    // alone ValueError.
    let fs = BriefFs::new();
    let surrogate: Vec<u32> = [cps("/a"), vec![0xD800], cps("b.jsonl")].concat();
    let got = with(&fs, |r| {
        r.subagent_transcript(Some(&surrogate), &cps("abc"))
    });
    assert_eq!(got.unwrap_err().class, "UnicodeEncodeError");
    let nul: Vec<u32> = [cps("/a"), vec![0], cps("b.jsonl")].concat();
    let got = with(&fs, |r| r.subagent_transcript(Some(&nul), &cps("abc")));
    assert_eq!(got.unwrap_err().class, "ValueError");
    for (name, class) in [
        (vec![0xD800], "UnicodeEncodeError"),
        (vec![0xD800, 0], "UnicodeEncodeError"),
        (vec![0], "ValueError"),
    ] {
        let path: Vec<u32> = [cps("~"), name, cps("/x.jsonl")].concat();
        let got = refusing(&fs, |r| r.marker_near(Some(&path), &dt(AT)).map(|_| ()));
        assert_eq!(got, class);
    }
}
