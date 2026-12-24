//! The recall hooks' turn under hostile input: megabyte prompts of
//! envelopes, surrogates and whitespace, a caller with 100,000 lines,
//! paths of a megabyte of separators; no panic, and the envelope removal
//! and the turn in linear time where the envelopes close.

mod timing;

use bettermemory_core::owner_probe::{owner_text, probe_text};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::recall::turn::{prompt_turn, Admitted, Front, Resolved, TurnHost};
use bettermemory_core::recall_hook::posix_path_text;
use bettermemory_core::recall_prompt::PyException;
use bettermemory_core::store::caller::{Resolution, Surface};
use bettermemory_core::unicode::cps;

struct Host {
    resolved: Resolved,
    nothing: bool,
    remembered: usize,
}

impl TurnHost for Host {
    type Caller = ();
    fn resolve(&mut self) -> Result<Resolved, PyException> {
        Ok(self.resolved.clone())
    }
    fn remember(&mut self, _: &[u32], words: &[u32]) {
        self.remembered = words.len();
    }
    fn admission(&mut self, _: Surface, _: Option<&Resolution>) -> Result<Admitted, PyException> {
        Ok(Admitted {
            nothing: self.nothing.then(|| cps("indeterminate")),
            in_project: true,
        })
    }
    fn capture_caller(&mut self) -> Result<(), PyException> {
        Ok(())
    }
}

fn resolution() -> Resolution {
    Resolution {
        outcome: cps("silent"),
        project: Some(cps("P001")),
        checkout: Some(cps("K001")),
        rule: cps("r"),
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

fn closed(n: usize) -> PyStr {
    cps(&"w <system-reminder a=1>x\ny</system-reminder> ".repeat(n))
}

#[test]
fn megabyte_prompts_answer_without_panic() {
    let hostile: Vec<PyStr> = vec![
        closed(25_000),
        cps(&"<pasted_content/>".repeat(60_000)),
        vec![0xD800; 1 << 20],
        cps(&" \u{3000}\t".repeat(300_000)),
        cps(&"<system-reminder".repeat(500)),
        cps(&format!("words {}", "\u{1f600}".repeat(500_000))),
    ];
    for prompt in hostile {
        let mut host = Host {
            resolved: Resolved::Resolution(resolution()),
            nothing: false,
            remembered: 0,
        };
        let got = prompt_turn(&mut host, Some(&cps("project")), &prompt, &cps("s"), None);
        match got.expect("an answer") {
            Front::Answer(r) => assert!(r.stdout.is_empty()),
            Front::Turn(t) => assert!(t.query.len() <= 2_000 && host.remembered > 0),
        }
    }
}

#[test]
fn a_caller_with_many_lines_is_said_whole() {
    let mut res = resolution();
    res.lines = (0..100_000).map(|i| cps(&format!("line {i}"))).collect();
    let mut host = Host {
        resolved: Resolved::Resolution(res),
        nothing: true,
        remembered: 0,
    };
    let Front::Answer(r) =
        prompt_turn(&mut host, Some(&cps("project")), &cps("w"), &cps("s"), None).unwrap()
    else {
        panic!("an answer")
    };
    assert_eq!(r.chars, r.stdout.len());
    assert_eq!(
        r.stdout.iter().filter(|&&c| c == u32::from(b'\n')).count(),
        99_999
    );
}

#[test]
fn paths_of_a_megabyte_are_spelled() {
    for text in [
        "/".repeat(1 << 20),
        "./".repeat(1 << 19),
        format!("//{}", "a/".repeat(1 << 19)),
    ] {
        let got = posix_path_text(&cps(&text));
        assert!(!got.is_empty());
    }
}

#[test]
fn closed_envelopes_are_removed_in_linear_time() {
    let (small, large) = (closed(500), closed(5_000));
    timing::grows_within(
        "probe_text: 500 and 5,000 closed envelopes",
        timing::TENFOLD,
        &mut || timing::once(|| probe_text(&small, false).unwrap()),
        &mut || timing::once(|| probe_text(&large, false).unwrap()),
    );
    let (small, large) = (closed(500), closed(5_000));
    timing::grows_within(
        "owner_text: 500 and 5,000 closed envelopes",
        timing::TENFOLD,
        &mut || timing::once(|| owner_text(&small, true).unwrap()),
        &mut || timing::once(|| owner_text(&large, true).unwrap()),
    );
}
