//! The brief of a caller in a project under hostile input: a store whose
//! newest records the admission refuses, read wider to its end in time
//! linear in the records; ids holding lone surrogates and huge bodies
//! through the selection; and, over a real store, transcripts of a
//! megabyte of owner words, lone surrogates, NUL and rows that are not
//! JSON, each answering without a panic.

mod common;
mod timing;

use std::collections::{HashMap, HashSet};

use bettermemory_core::brief_select::{brief_layout, select_brief, SelectReads, Under};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::recall_brief::CEILING;
use bettermemory_core::recall_prompt::PyException;
use bettermemory_core::records::Memory;
use bettermemory_core::unicode::{cps, to_string};
use common::written;

fn memory(n: usize, body: &str) -> Memory {
    let text = format!(
        "{{\"id\":\"01JA{n:022}\",\"created\":\"2026-01-01T00:00:00Z\",\
         \"updated\":\"2026-01-02T00:00:00Z\",\"scopes\":[\"ops\"],\"confidence\":\"high\",\
         \"source\":\"inferred\",\"body\":\"{body}\"}}"
    );
    Memory::from_payload(&written::payload(&text)).expect("a valid record")
}

/// `count` records newest first, every one but the last `admitted` refused,
/// beside the rules and the records of a slot given.
#[derive(Default)]
struct Wide {
    rules: Vec<Memory>,
    values: Vec<Memory>,
    records: Vec<Memory>,
    admitted: HashSet<PyStr>,
}

impl Wide {
    fn new(count: usize, admitted: usize) -> Wide {
        let records: Vec<Memory> = (0..count).rev().map(|n| memory(n, "b")).collect();
        let admitted = records
            .iter()
            .rev()
            .take(admitted)
            .map(|m| m.fields.id.clone())
            .collect();
        Wide {
            records,
            admitted,
            ..Wide::default()
        }
    }
}

impl SelectReads for Wide {
    fn rule_ids(&mut self) -> Result<(Vec<PyStr>, Vec<PyStr>), PyException> {
        let ids = |of: &[Memory]| of.iter().map(|m| m.fields.id.clone()).collect();
        Ok((ids(&self.rules), Vec::new()))
    }
    fn light_by_ids(&mut self, ids: &[PyStr], _: bool) -> Result<Vec<Memory>, PyException> {
        let of = self.rules.iter().chain(&self.values);
        let wanted: HashSet<&PyStr> = ids.iter().collect();
        Ok(of
            .filter(|m| wanted.contains(&m.fields.id))
            .cloned()
            .collect())
    }
    fn lapsed(&mut self, _: &[Memory]) -> Result<HashSet<PyStr>, PyException> {
        Ok(HashSet::new())
    }
    fn keyed(&mut self) -> Result<Vec<PyStr>, PyException> {
        Ok(self.values.iter().map(|m| m.fields.id.clone()).collect())
    }
    fn own(&mut self, _: &[u32]) -> Result<bool, PyException> {
        Ok(true)
    }
    fn everywhere(&mut self, _: &[PyStr]) -> Result<HashSet<PyStr>, PyException> {
        Ok(HashSet::new())
    }
    fn delivered(&mut self, memories: &[Memory]) -> Result<Option<Vec<Memory>>, PyException> {
        Ok(Some(memories.to_vec()))
    }
    fn outside_withheld(&mut self, _: &[PyStr]) -> Result<HashSet<PyStr>, PyException> {
        Ok(HashSet::new())
    }
    fn pool(&mut self, _: &[u32], size: usize) -> Result<Vec<Memory>, PyException> {
        Ok(self.records.iter().take(size).cloned().collect())
    }
    fn prime(&mut self, _: &[PyStr]) -> Result<(), PyException> {
        Ok(())
    }
    fn admits_id(&mut self, id: &[u32]) -> Result<bool, PyException> {
        Ok(self.admitted.contains(id))
    }
    fn in_force(
        &mut self,
        ids: &[PyStr],
        _: Under,
    ) -> Result<HashMap<PyStr, (bool, bool)>, PyException> {
        Ok(ids.iter().map(|i| (i.clone(), (false, false))).collect())
    }
    fn contradicted_at(&mut self, _: &[PyStr]) -> Result<HashMap<PyStr, DateTime>, PyException> {
        Ok(HashMap::new())
    }
    fn brief_rows(&mut self) -> Result<Vec<PyStr>, PyException> {
        Ok(self.records.iter().map(|m| m.fields.id.clone()).collect())
    }
    fn suppressed_reason(&mut self, _: &[u32]) -> Result<&'static str, PyException> {
        Ok("other_project")
    }
    fn ranked(
        &mut self,
        memories: &[Memory],
        _: &[u32],
        limit: usize,
        _: Under,
    ) -> Result<Vec<Memory>, PyException> {
        Ok(memories.iter().take(limit).cloned().collect())
    }
}

#[test]
fn a_store_refused_to_its_end_is_read_in_linear_time() {
    timing::grows_within(
        "select_brief: 5,000 and 50,000 records, three admitted",
        timing::TENFOLD,
        &mut || {
            let mut reads = Wide::new(5_000, 3);
            timing::once(|| assert_eq!(select_brief(&mut reads, &[]).unwrap().work.len(), 3))
        },
        &mut || {
            let mut reads = Wide::new(50_000, 3);
            timing::once(|| assert_eq!(select_brief(&mut reads, &[]).unwrap().work.len(), 3))
        },
    );
}

#[test]
fn nothing_admitted_names_eight_of_a_large_store() {
    let mut reads = Wide::new(20_000, 0);
    let got = select_brief(&mut reads, &cps("probe")).unwrap();
    assert_eq!(got.suppressed.len(), 8);
    assert_eq!(got.candidates, 20_000);
}

#[test]
fn hostile_ids_and_probes_select_without_panic() {
    let mut odd = memory(1, "b");
    odd.fields.id = vec![0xD800, 0, 0x10FFFF, u32::from(b'x')];
    let mut reads = Wide {
        records: vec![odd.clone(), memory(2, &"x".repeat(1 << 20))],
        admitted: [odd.fields.id.clone()].into(),
        ..Wide::default()
    };
    let probe: PyStr = [0xDC00, 0, 0x3000, 0x0A].repeat(100_000);
    let got = select_brief(&mut reads, &probe).unwrap();
    assert_eq!(got.work.len(), 1);
    assert_eq!(to_string(&got.work[0].fields.id), None);
}

/// Rules and values as the reference's own first sentence stands in them:
/// a tenth of them repeat another.
fn crowded(count: usize) -> Wide {
    let made = |n: usize, body: String| {
        let mut m = memory(n, "b");
        m.fields.body = cps(&body);
        m
    };
    let rules: Vec<Memory> = (0..count)
        .map(|n| made(n, format!("Rule {}: always.\n\nWhy: {n}.", n / 10 * 9)))
        .collect();
    let values: Vec<Memory> = (count..2 * count)
        .map(|n| {
            let mut m = made(n, format!("At step {n}."));
            m.fields.scopes = vec![cps(&format!("key:s{}", n / 2))];
            m
        })
        .collect();
    let admitted = values.iter().map(|m| m.fields.id.clone()).collect();
    Wide {
        rules,
        values,
        admitted,
        ..Wide::default()
    }
}

#[test]
fn many_rules_and_values_are_merged_and_laid_out_in_linear_time() {
    let run = |count: usize| {
        let mut reads = crowded(count);
        timing::once(|| {
            let got = select_brief(&mut reads, &[]).unwrap();
            assert_eq!(got.standing.len(), count / 10);
            assert_eq!(got.varied.len(), count / 10);
            assert_eq!(got.work.len(), count / 2);
            let none = HashSet::new();
            let layout = brief_layout(&got, &none, &none).unwrap();
            assert!(layout.text(None).len() <= CEILING);
            assert!(layout.left_out > 0);
        })
    };
    timing::grows_within(
        "select_brief and brief_layout: 1,000 and 10,000 rules and values",
        timing::TENFOLD,
        &mut || run(1_000),
        &mut || run(10_000),
    );
}

#[cfg(unix)]
mod hook_recall_support;

#[cfg(unix)]
mod hook_brief_project_support;

#[cfg(unix)]
mod live {
    use super::hook_brief_project_support::{run_brief, seed};
    use super::hook_recall_support::{open, World};
    use bettermemory_core::unicode::to_string;
    use serde_json::json;

    #[test]
    fn hostile_transcripts_over_a_real_store_answer_without_panic() {
        let world = World::new("brief-project-robust");
        let opened = open(&world, &json!({}));
        let mut ids = Vec::new();
        for content in [
            "Makefiles indent recipes with tabs.",
            "Deploys read hosts.txt.",
        ] {
            let given = json!({"at": "alpha", "content": content, "scopes": ["infra"]});
            ids.push(seed(&world, &opened.tools, &given, &ids));
        }
        let path = world.0.join("t.jsonl");
        let huge = "tabs ".repeat(250_000);
        let bodies: Vec<Vec<u8>> = vec![
            format!("{}\n", json!({"type": "user", "message": {"role": "user", "content": huge}}))
                .into_bytes(),
            b"{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"\\ud800 tabs \\u0000\"}}\n"
                .to_vec(),
            b"\"user\" not json {{{\n\xff\xfe\"user\"\n".to_vec(),
            vec![b'\n'; 1 << 20],
        ];
        for (n, body) in bodies.iter().enumerate() {
            std::fs::write(&path, body).unwrap();
            let call = json!({"session_id": format!("s{n}"), "cwd": "alpha"});
            let got = run_brief(&world, &opened, &call, path.to_str()).expect("an answer");
            let text = to_string(&got.stdout).unwrap();
            assert!(text.contains("Recent:"), "{n}: {text}");
        }
        // A transcript path that names no file and one through a NUL read
        // no words; a `~user` with no home raises as `Path.expanduser` does.
        for named in ["/nowhere/t.jsonl", "bad\0path"] {
            let call = json!({"session_id": named, "cwd": "alpha"});
            run_brief(&world, &opened, &call, Some(named)).expect("an answer");
        }
        let named = "~nobody-here/t.jsonl";
        let call = json!({"session_id": "s-home", "cwd": "alpha"});
        let got = run_brief(&world, &opened, &call, Some(named));
        assert_eq!(got.unwrap_err().class, "RuntimeError");
        drop(opened);
        std::env::set_current_dir(std::env::temp_dir()).unwrap();
    }
}
