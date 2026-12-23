//! The session brief past the resolution under hostile input: 100,000
//! lead lines, a megabyte notice and session id, lone surrogates; and,
//! on POSIX, the daemon's body over a real store with transcript paths of
//! NUL, lone surrogates, a megabyte of separators and `~` users that do
//! not exist. No panic, and the lead assembled in linear time.

mod timing;

use bettermemory_core::brief_hook::{brief_past_resolution, BriefHost, Fields, Start};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::recall::choose::HookResult;
use bettermemory_core::recall::turn::Admitted;
use bettermemory_core::recall_prompt::PyException;
use bettermemory_core::recall_settle::{Key, RecorderSpec, SegmentView};
use bettermemory_core::store::caller::Resolution;
use bettermemory_core::unicode::cps;

fn now() -> DateTime {
    DateTime::from_unix_micros_utc(1_766_000_000_000_000).unwrap()
}

struct Host {
    lines: Vec<PyStr>,
    notice: PyStr,
}

impl BriefHost for Host {
    fn lead_lines(&mut self, _: Option<&Resolution>) -> Result<Vec<PyStr>, PyException> {
        Ok(self.lines.clone())
    }
    fn open_segment(&mut self, _: &Start<'_>) -> Result<(SegmentView, bool), PyException> {
        Ok((
            SegmentView {
                segment: PyValue::int(i128::from(i64::MAX)),
                started_at: now(),
                shown: Default::default(),
                deliveries: 0,
                shown_by: Default::default(),
                settled: Default::default(),
                review_roots: Default::default(),
                marker: Some(vec![0xD800; 1_000]),
            },
            true,
        ))
    }
    fn session_brief_on(&self) -> bool {
        true
    }
    fn telemetry(&self) -> bool {
        true
    }
    fn caller_root(&mut self) -> Result<Option<PyStr>, PyException> {
        Ok(Some(vec![0xDFFF; 10_000]))
    }
    fn count_memories(&mut self) -> Result<i64, PyException> {
        Ok(i64::MAX)
    }
    fn admission(&mut self, _: Option<&Resolution>) -> Result<Admitted, PyException> {
        Ok(Admitted {
            nothing: Some(vec![0xD800, 0, 0x10FFFF]),
            in_project: true,
        })
    }
    fn ulid(&mut self) -> Result<PyStr, PyException> {
        Ok(cps("01KAAAAAAAAAAAAAAAAAAAAAAA"))
    }
    fn record(&mut self, _: &RecorderSpec<'_>, _: &str, _: Fields) -> Result<(), PyException> {
        Ok(())
    }
    fn bind_transcript(&mut self, _: &Key) {}
    fn note_shown(&mut self, _: &Key, _: DateTime, _: &[u32]) {}
    fn project_brief(
        &mut self,
        _: &Start<'_>,
        _: Option<&Resolution>,
    ) -> Result<HookResult, PyException> {
        unreachable!("admitted nothing")
    }
    fn orphan_notice(&mut self) -> Result<PyStr, PyException> {
        Ok(self.notice.clone())
    }
}

fn start(session: &PyStr) -> Start<'_> {
    Start {
        key: (vec![0xD800; 1_000], session.clone()),
        opened_by: "clear",
        agent: None,
        transcript_path: Some(&session[..]),
        now: now(),
    }
}

fn lines(n: usize) -> Vec<PyStr> {
    (0..n)
        .map(|i| cps(&format!("bettermemory: line {i} <system-reminder>")))
        .collect()
}

#[test]
fn huge_and_hostile_leads_answer_without_panic() {
    let session: PyStr = [cps("s"), vec![0xDC00; 1_000_000]].concat();
    let mut host = Host {
        lines: lines(100_000),
        notice: vec![0xD800; 1_000_000],
    };
    let got = brief_past_resolution(&mut host, &start(&session), None).unwrap();
    assert!(got.stdout.len() > 2_000_000);
    assert_eq!(got.chars, got.stdout.len());
    assert!(got.event_id.is_some());
}

#[test]
fn the_lead_is_assembled_in_linear_time() {
    let session = cps("s1");
    let (small, large) = (lines(2_000), lines(20_000));
    timing::grows_within(
        "brief_past_resolution: 2,000 and 20,000 lead lines",
        timing::TENFOLD,
        &mut || {
            let mut host = Host {
                lines: small.clone(),
                notice: cps("n"),
            };
            timing::once(|| brief_past_resolution(&mut host, &start(&session), None).unwrap())
        },
        &mut || {
            let mut host = Host {
                lines: large.clone(),
                notice: cps("n"),
            };
            timing::once(|| brief_past_resolution(&mut host, &start(&session), None).unwrap())
        },
    );
}

#[cfg(unix)]
mod hook_recall_support;

#[cfg(unix)]
#[test]
fn hostile_transcript_paths_over_a_real_store_answer_without_panic() {
    use bettermemory_core::daemon_hooks::BriefArgs;
    use bettermemory_core::recall_hook::session_brief;
    use hook_recall_support::{open, World};

    let world = World::new("brief-robust");
    let root = world.text();
    std::env::set_current_dir(world.0.join("alpha")).unwrap();
    let opened = open(&world, &serde_json::json!({}));
    let log = |_: &str, _: &[u32]| {};
    let paths: Vec<PyStr> = vec![
        cps("a\0b"),
        vec![0xD800, 0x2F, 0xDFFF],
        vec![u32::from(b'/'); 1_000_000],
        cps("~nobody-such-user-here/t.jsonl"),
        cps("~"),
        cps(&format!("{root}/alpha")),
        Vec::new(),
    ];
    for (n, path) in paths.into_iter().enumerate() {
        for source in ["compact", "clear", "startup"] {
            let args = BriefArgs {
                session_id: cps(&format!("s{n}")),
                source: Some(cps(source)),
                harness: Some(vec![0xD800]),
                transcript_path: Some(path.clone()),
                agent_id: (n % 2 == 1).then(|| path.clone()),
                agent_type: None,
                cwd: Some(cps(&format!("{root}/alpha"))),
                posted: PyValue::Dict(Vec::new()),
            };
            let _ = session_brief(&opened.tools, &opened.heard, &log, &args);
        }
    }
    drop(opened);
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
}
