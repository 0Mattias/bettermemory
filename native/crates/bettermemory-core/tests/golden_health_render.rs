//! Every row of `health_render.jsonl` against unit health_render-1:
//! `render_text`'s whole text and the SHA-256 of `render_json` for each
//! hand report (built by `common::health_report::report_of` from
//! `gen_health_model._report_in`'s spelling), and the sweep of drawn
//! reports by count and digest, drawn here by the generator's rule
//! (`draw_report`, each even draw's skipped entries given their repo as
//! `worktree_root`).

mod common;

use bettermemory_core::health_model as hm;
use bettermemory_core::health_render::{render_json, render_text, HealthRenderError};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode;
use common::health_report::{draw_report, report_of, texts, Draw};
use common::{assert_count, jsonl, text_field};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const NAME: &str = "health_render.jsonl";

fn sha(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn text_answer(a: &Result<String, HealthRenderError>) -> Value {
    match a {
        Ok(text) => json!({ "v": text }),
        Err(e) => json!({ "x": e.name() }),
    }
}

fn json_answer(a: &Result<String, HealthRenderError>) -> Value {
    match a {
        Ok(text) => json!({ "sha256": sha(text) }),
        Err(e) => json!({ "x": e.name() }),
    }
}

/// The generator's `sweep_report`.
fn sweep_report(d: &mut Draw, i: usize, t: &[Vec<u32>]) -> hm::HealthReport {
    let mut report = draw_report(d, i, t);
    if i.is_multiple_of(2) {
        if let Some(x) = report.cross_repo_drift.as_mut() {
            for skip in &mut x.skipped {
                let repo = skip.get("repo").cloned().expect("a drawn repo");
                if let PyValue::Dict(items) = skip {
                    items.push((PyValue::str("worktree_root"), repo));
                }
            }
        }
    }
    report
}

fn line(a: Result<String, HealthRenderError>) -> String {
    match a {
        Ok(mut text) => {
            assert_eq!(text.pop(), Some('\n'), "a final newline");
            text
        }
        Err(e) => format!("!{}", e.name()),
    }
}

#[test]
fn health_render_every_row() {
    let lines = jsonl(NAME);
    let header = &lines[0];
    let count = header["count"].as_u64().expect("count") as usize;
    assert_eq!(lines.len(), count + 2, "{NAME}: header, rows, the sweep");
    assert_eq!(header["row_cap"], json!(20));
    let mut failures = Vec::new();
    let (mut checked, mut raised, mut whole) = (0, 0, 0);
    for (n, row) in lines[1..=count].iter().enumerate() {
        assert_eq!(row["k"], "render");
        let report = report_of(&row["in"]);
        let text = render_text(&report);
        let json_text = render_json(&report);
        let got_text = text_answer(&text);
        let want_text = match row["text"].get("x") {
            Some(_) => row["text"].clone(),
            None => {
                json!({ "v": unicode::to_string(&text_field(&row["text"], "v")).expect("no surrogate") })
            }
        };
        if row["text"].get("x").is_some() {
            raised += 1;
        }
        if got_text != want_text {
            failures.push(format!(
                "row {n} ({}): text\n want {want_text}\n got  {got_text}",
                row["case"]
            ));
        }
        if json_answer(&json_text) != row["json"] {
            failures.push(format!(
                "row {n} ({}): json {} got {}",
                row["case"],
                row["json"],
                json_answer(&json_text)
            ));
        }
        if let Some(want) = row.get("json_text") {
            whole += 1;
            assert_eq!(
                json_text.as_deref().ok(),
                want.as_str(),
                "row {n}: json text"
            );
        }
        checked += 1;
    }
    assert!(
        failures.is_empty(),
        "{} differences:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(raised > 0, "the file pins the raising rows");
    assert!(whole > 0, "the file pins a whole json text");
    assert_count(NAME, checked, count);
}

#[test]
fn health_render_sweep() {
    let lines = jsonl(NAME);
    let count = lines[0]["count"].as_u64().expect("count") as usize;
    let s = &lines[count + 1];
    assert_eq!(s["k"], "sweep");
    let n = s["count"].as_u64().expect("count") as usize;
    assert!(n > 0, "an empty sweep");
    let t = texts();
    let mut d = Draw(s["seed"].as_u64().expect("seed"));
    let (mut text_lines, mut json_lines) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for i in 0..n {
        let report = sweep_report(&mut d, i, &t);
        text_lines.push(line(render_text(&report)));
        json_lines.push(line(render_json(&report)));
    }
    let raised = |v: &[String]| v.iter().filter(|l| l.starts_with('!')).count() as u64;
    assert_eq!(
        raised(&text_lines),
        s["text_raised"].as_u64().expect("count")
    );
    assert_eq!(
        raised(&json_lines),
        s["json_raised"].as_u64().expect("count")
    );
    assert!(
        raised(&text_lines) < n as u64,
        "the sweep renders most reports"
    );
    assert_eq!(
        Some(sha(&text_lines.join("\n")).as_str()),
        s["text_sha256"].as_str(),
        "text sweep"
    );
    assert_eq!(
        Some(sha(&json_lines.join("\n")).as_str()),
        s["json_sha256"].as_str(),
        "json sweep"
    );
}
