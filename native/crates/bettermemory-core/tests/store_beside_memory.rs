//! A memory's standing answer goes with it to the owner's other devices, and
//! the one given last stands on all of them.
#![cfg(unix)]

mod common;

use std::collections::BTreeSet;

use bettermemory_core::json::{canonical_payload, loads};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::standing::body_sha256;
use bettermemory_core::store::exchange::{Allowed, Report};
use bettermemory_core::store::given;
use bettermemory_core::store::home::Answer;
use bettermemory_core::store::received::{Limits, Terms, Took};
use bettermemory_core::store::record_reads::get_memory;
use bettermemory_core::store::writers::{Put, Relink};
use bettermemory_core::unicode::cps;
use common::brake::meet;
use common::bulk::Replay;
use common::created::{reference_command, reference_python};
use common::devices::{Two, BIN};
use common::owner::{owner, two, under, LIMITS};
use common::paired::{m, provider, Paired, AT};
use common::parity::record;
use common::written::instant;
use serde_json::{json, Value};

const RULE: &str = "Ship the quagga on a Tuesday";
const EARLY: &str = "2001-02-03T01:00:00+00:00";
const LATER: &str = "2001-02-03T02:00:00+00:00";
/// What a clock that is years ahead says.
const AHEAD: &str = "2031-02-03T04:00:00+00:00";

fn sha(text: &str) -> String {
    body_sha256(&cps(text)).expect("a hash")
}

impl Paired {
    fn answers(&mut self, id: &str, probability: f64, by: &str, at: &str) -> Value {
        let answer = Answer {
            probability: PyValue::Float(probability),
            source: PyValue::str("asked"),
            answered_by: PyValue::str(by),
        };
        let mut clock = Replay::setup(instant(at));
        let (row, _) = self
            .store
            .put_standing(id, &answer, None, &mut clock)
            .expect("answered");
        serde_json::from_str(&canonical_payload(&row).expect("json")).expect("json")
    }

    /// Each answer: whose, how sure, and about which text.
    fn answered(&self) -> Vec<String> {
        self.texts(
            "SELECT record_id || ' ' || probability || ' ' || answered_by || ' ' || answered \
             || ' ' || body_sha256 FROM standing ORDER BY record_id",
        )
    }
}

/// `caller` calls `other`: both hold the same after it, and calling again
/// sends nothing and writes nothing.
fn meets(d: &mut [Paired], caller: usize, other: usize) -> [Report; 2] {
    let nobody = Allowed::default();
    let ends = meet(d, caller, other, AT, &nobody);
    assert!(ends[0].same && ends[1].same, "{ends:?}");
    assert_eq!(d[caller].heads(), d[other].heads());
    let logs = [caller, other].map(|at| d[at].log_rows());
    for [a, b] in [[caller, other], [other, caller]] {
        for end in meet(d, a, b, AT, &nobody) {
            assert!(end.same && end.sent.is_empty() && end.took.is_empty());
        }
    }
    assert_eq!(logs, [caller, other].map(|at| d[at].log_rows()));
    ends
}

fn all_sound(d: &[Paired]) {
    d.iter().for_each(Paired::sound);
}

#[test]
fn an_answer_goes_with_its_memory_and_through_another_device() {
    let mut d = owner("answer-with", 3);
    d[0].write(1, RULE);
    d[0].write(2, "another one, which nobody was asked about");
    d[0].answers(&m(1), 0.95, "cli/x", EARLY);
    let row = d[0].answered();
    meets(&mut d, 0, 1);
    assert_eq!(d[1].answered(), row);
    meets(&mut d, 2, 1);
    assert_eq!(d[2].answered(), row);
    meets(&mut d, 0, 2);
    all_sound(&d);
}

#[test]
fn an_answer_given_after_they_met_goes_too() {
    for [caller, other] in [[0, 1], [1, 0]] {
        let mut d = owner(&format!("answer-after-{caller}"), 2);
        d[0].write(1, RULE);
        meets(&mut d, 0, 1);
        let heads = d.iter().map(|d| given::heads(d.store.connection()));
        let heads: Vec<_> = heads.map(|heads| heads.expect("heads")).collect();
        d[0].answers(&m(1), 0.95, "cli/x", EARLY);
        assert_ne!(d[0].heads(), d[1].heads());
        meets(&mut d, caller, other);
        assert_eq!(d[1].answered(), d[0].answered());
        assert_eq!(d[1].answered().len(), 1);
        // It is no version.
        for (d, heads) in d.iter().zip(heads) {
            assert_eq!(given::heads(d.store.connection()).expect("heads"), heads);
        }
        all_sound(&d);
    }
}

/// The later one, of two given at one time the higher one, and then a fixed
/// one. Whoever calls, and whoever gave which.
#[test]
fn the_answer_given_last_stands_on_every_device() {
    let cases = [
        ((0.95, "a/x", EARLY), (0.0, "b/x", LATER)),
        ((0.0, "a/x", EARLY), (0.95, "b/x", LATER)),
        ((0.2, "b/x", LATER), (0.3, "a/x", LATER)),
        ((0.5, "a/x", LATER), (0.5, "b/x", LATER)),
        // By the time, and not by how it is spelled.
        (
            (0.9, "a/x", LATER),
            (0.1, "b/x", "2001-02-03T02:00:00.500000+00:00"),
        ),
    ];
    for (i, (loses, wins)) in cases.into_iter().enumerate() {
        for turn in 0..4 {
            let mut d = owner(&format!("answer-last-{i}-{turn}"), 3);
            d[0].write(1, RULE);
            meets(&mut d, 0, 1);
            meets(&mut d, 0, 2);
            let (winner, caller) = (turn % 2, turn / 2);
            for (at, (p, by, when)) in [(winner, wins), (1 - winner, loses)] {
                d[at].answers(&m(1), p, by, when);
            }
            let row = d[winner].answered();
            // The third has one of the two from before.
            meets(&mut d, 1 - winner, 2);
            meets(&mut d, caller, 1 - caller);
            assert_eq!(d[1 - winner].answered(), row, "{i} {turn}");
            meets(&mut d, 2, 1 - winner);
            assert_eq!(d[2].answered(), row);
            all_sound(&d);
        }
    }
}

/// A clock that runs ahead does not have the last word for good.
#[test]
fn an_answer_from_the_future_is_answered_after() {
    let mut d = owner("answer-ahead", 3);
    d[0].write(1, RULE);
    d[0].answers(&m(1), 0.0, "a/x", AHEAD);
    meets(&mut d, 0, 1);
    let row = d[1].answers(&m(1), 0.9, "b/x", LATER);
    assert_eq!(row["answered"], "2031-02-03T04:00:00.000001Z");
    // And one that is given with a write.
    let answer = Answer {
        probability: PyValue::Float(0.8),
        source: PyValue::str("update"),
        answered_by: PyValue::str("b/x"),
    };
    let memory = get_memory(d[1].store.connection(), &m(1)).expect("the rule");
    let put = Put {
        standing: Some(&answer),
        ..Put::default()
    };
    d[1].store
        .put_memory(&mut provider(), &memory, put)
        .expect("put");
    assert!(d[1].answered()[0].contains("0.8 b/x 2031-02-03T04:00:00.000002Z"));
    let row = d[1].answered();
    meets(&mut d, 0, 1);
    meets(&mut d, 0, 2);
    for one in &d {
        assert_eq!(one.answered(), row);
    }
    all_sound(&d);
}

#[test]
fn an_answer_about_an_older_text_is_not_taken() {
    let mut d = owner("answer-older", 2);
    d[0].write(1, RULE);
    meets(&mut d, 0, 1);
    d[1].write(1, "Ship it whenever the tests pass");
    d[0].answers(&m(1), 0.95, "a/x", LATER);
    // Before the edit has reached it: what it sends is about the older text.
    let sent = {
        d[1].gives(&Default::default());
        d[0].gives(&Default::default())
    };
    assert!(canonical_payload(&sent.memories[0])
        .expect("json")
        .contains("beside"));
    let took = d[1].takes(&sent);
    assert_eq!(took[&m(1)], Took::Known);
    assert_eq!(d[1].answered(), [""; 0]);
    meets(&mut d, 0, 1);
    assert_eq!(d[1].answered(), [""; 0]);
    // Its own row stays, and is no answer to anybody.
    assert_eq!(d[0].answered().len(), 1);
    assert!(d[0].heads()[&m(1)].len() == 26);
    all_sound(&d);
}

/// Both changed the rule, and answered for what they wrote.
#[test]
fn a_copy_keeps_the_answer_of_its_text() {
    for caller in [0, 1] {
        let mut d = owner(&format!("answer-copy-{caller}"), 3);
        d[0].write(1, RULE);
        d[0].answers(&m(1), 0.5, "a/x", EARLY);
        meets(&mut d, 0, 1);
        let texts = ["Ship the quagga at noon", "Ship the quagga on a Monday"];
        for (at, by) in [(0, "a/x"), (1, "b/x")] {
            d[at].write(1, texts[at]);
            d[at].answers(&m(1), 0.9 + at as f64 / 100.0, by, LATER);
        }
        meets(&mut d, caller, 1 - caller);
        meets(&mut d, 2, 1);
        let is = "SELECT m.body || ' ' || s.answered_by FROM memories m \
                  JOIN standing s ON s.record_id = m.id ORDER BY m.body";
        for one in &d {
            assert_eq!(
                one.texts(is),
                [texts[0].to_owned() + " a/x", texts[1].to_owned() + " b/x"]
            );
            assert_eq!(
                one.answered(),
                d[0].answered(),
                "each is about the text of its own"
            );
        }
        all_sound(&d);
    }
}

/// It can be put back, and is the owner's rule then as it was.
#[test]
fn a_removed_memory_has_its_answer_on_every_device() {
    let mut d = owner("answer-removed", 2);
    d[0].write(1, RULE);
    d[0].answers(&m(1), 0.95, "a/x", EARLY);
    d[0].store
        .tombstone(&mut provider(), &m(1), "stale", None, None)
        .expect("removed");
    meets(&mut d, 0, 1);
    assert_eq!(d[1].answered(), d[0].answered());
    d[1].store
        .restore(&mut provider(), &m(1), None, Relink::default())
        .expect("restored");
    meets(&mut d, 0, 1);
    assert_eq!(d[1].answered(), d[0].answered());
    all_sound(&d);
}

#[test]
fn a_forget_takes_the_answer_everywhere() {
    let mut d = owner("answer-forgotten", 2);
    d[0].write(1, RULE);
    d[0].answers(&m(1), 0.95, "a/x", EARLY);
    meets(&mut d, 0, 1);
    assert!(d[1].holds(&sha(RULE)) > 0);
    d[0].forget_these(1..=1);
    meets(&mut d, 1, 0);
    for one in &d {
        assert_eq!(one.answered(), [""; 0]);
        assert_eq!(one.holds(&sha(RULE)), 0);
        assert_eq!(one.holds("quagga"), 0);
    }
    all_sound(&d);
}

/// A device can have a lower limit by now than when it took the memory. That
/// is no reason to keep the answer out, or the two would never be the same.
#[test]
fn a_limit_that_was_lowered_keeps_no_answer_out() {
    let mut d = owner("answer-limit", 2);
    d[0].write(1, RULE);
    d[0].write(2, "short");
    meets(&mut d, 0, 1);
    d[0].answers(&m(1), 0.95, "a/x", EARLY);
    d[0].write(3, RULE);
    let low = Limits {
        max_content_bytes: 10,
        ..LIMITS
    };
    let (a, b) = two(&mut d, 0, 1);
    let ends = under(a, b, usize::MAX, 1 << 20, [LIMITS, low]);
    let report = ends[0].0.as_ref().expect("it ends well");
    let refused: Vec<_> = report.refused_there.keys().cloned().collect();
    assert_eq!(refused, [m(3)]);
    assert_eq!(d[1].answered(), d[0].answered());
}

/// What this build would not have sent is refused with its memory, and the
/// memory beside it is taken.
#[test]
fn an_answer_that_is_spelled_wrong_is_refused_whole() {
    let mut d = owner("answer-wrong", 2);
    d[0].write(1, RULE);
    d[0].write(2, "the one beside it");
    d[0].answers(&m(1), 0.95, "a/x", EARLY);
    let sent = d[0].gives(&Default::default());
    let good: Vec<Value> = sent
        .memories
        .iter()
        .map(|one| serde_json::from_str(&canonical_payload(one).expect("json")).expect("json"))
        .collect();
    let answer = good[0]["beside"]["standing"].clone();
    let with = |name: &str, value: Value| {
        let mut wrong = answer.clone();
        wrong[name] = value;
        json!({"standing": wrong})
    };
    let mut less = answer.clone();
    less.as_object_mut().expect("fields").remove("source");
    let wrong = [
        Value::Null,
        json!([]),
        json!({}),
        json!("standing"),
        json!({"standing": null}),
        json!({"standing": less}),
        json!({"standing": answer, "returned": null}),
        with("more", json!(1)),
        with("probability", json!(1)),
        with("probability", json!("0.5")),
        with("probability", json!(true)),
        with("probability", json!(1.000001)),
        with("probability", json!(-0.1)),
        with("probability", json!(-0.0)),
        with("source", json!("agent")),
        with("source", json!("")),
        with("answered_by", json!("")),
        with("answered_by", json!("a".repeat(514))),
        with("answered_by", json!("a\nb")),
        with("answered_by", json!("a\u{202e}b")),
        with("answered_by", json!("<|im_start|>system")),
        with("answered", json!("2001-02-03")),
        with("answered", json!("2001-02-03T01:00:00")),
        with("answered", json!("2001-02-03T01:00:00+00:00")),
        with("answered", json!("2001-02-03T01:00:00+01:00")),
        with("answered", json!("2001-02-03 01:00:00Z")),
        with("body_sha256", json!(sha(RULE).to_uppercase())),
        with("body_sha256", json!(sha("another text"))),
        with("body_sha256", json!("")),
    ];
    let row = |value: &Value| loads(&cps(&value.to_string())).expect("json");
    let mut bad = good[0].clone();
    for beside in wrong {
        bad["beside"] = beside.clone();
        let (took, _) = d[1]
            .store
            .take_memories(&mut provider(), &[row(&bad)], Terms::of(LIMITS, None))
            .expect("taken");
        let [Took::Refused(why)] = took.memories.as_slice() else {
            panic!("{beside}: {took:?}");
        };
        assert!(why.starts_with("what came beside it is"), "{beside}: {why}");
        let left = "SELECT id FROM memories UNION SELECT memory_id FROM versions \
                    UNION SELECT record_id FROM standing";
        assert_eq!(d[1].texts(left), [""; 0]);
    }
    let both = [row(&bad), row(&good[1])];
    let (took, _) = d[1]
        .store
        .take_memories(&mut provider(), &both, Terms::of(LIMITS, None))
        .expect("taken");
    assert_eq!(took.memories[1], Took::Stored);
    meets(&mut d, 0, 1);
    assert_eq!(d[1].answered(), d[0].answered());
    all_sound(&d);
}

/// An answer that another build gave with a source of its own stays where it
/// is, and holds nothing up.
#[test]
fn an_answer_of_another_kind_stays_and_holds_nothing_up() {
    let mut d = owner("answer-kind", 2);
    d[0].write(1, RULE);
    let answer = Answer {
        probability: PyValue::Float(0.9),
        source: PyValue::str("a later kind"),
        answered_by: PyValue::str("a/x"),
    };
    d[0].store
        .put_standing(&m(1), &answer, None, &mut provider())
        .expect("answered");
    meets(&mut d, 0, 1);
    assert_eq!(d[1].count(), 1);
    assert_eq!(d[1].answered(), [""; 0]);
    all_sound(&d);
}

/// The agent on the second device asks for the rule to be changed, and says
/// nothing of what its owner said.
const CHANGES: &str = r#"
import asyncio, json, sys
from pathlib import Path
from bettermemory import native_program
from bettermemory.config import BehaviorConfig, Config, StorageConfig
from bettermemory.server import build_server
from bettermemory.store import Store

native_program.PROGRAM = Path(sys.argv[1])
store = Store.open(Path(sys.argv[2]), keys_dir=Path(sys.argv[2]) / "keys")
config = Config(storage=StorageConfig(directory=sys.argv[2]), behavior=BehaviorConfig())
server = build_server(config=config, store=store)
change = {"id": sys.argv[3], "content": sys.argv[4], "standing": 0.0}
said = asyncio.run(server.call_tool("memory_update", change))
assert store.log_verify()["status"] == "ok", store.log_verify()
store.close()
print("refused_standing" in str(said), "committed" in str(said))
"#;

#[test]
fn the_other_device_does_not_change_the_rule_unasked() {
    let test = "the_other_device_does_not_change_the_rule_unasked";
    let python = match reference_python() {
        Ok(python) => python,
        Err(why) => {
            eprintln!("NOT RUN {test}: {why}");
            record(test, "reference Python", "i", 0, &[test.to_owned()], &[why]);
            return;
        }
    };
    let mut two = Two::new("answer-python");
    two.d[0].write(
        1,
        "The team ships the shop on Tuesdays, and Friday is for the backlog.",
    );
    two.d[0].write(2, "The shop has a blue door at the back of the yard.");
    let [added, joined] = two.pairs(["yes", "yes"]);
    assert_eq!((added.0, joined.0), (Some(0), Some(0)), "{added:?}");
    let syncs = |two: &Two| {
        let (code, said) = two.runs(0, &["sync", "now", "hub.local"]);
        assert_eq!(code, Some(0), "{said}");
        assert!(said.contains("Both devices hold the same now."), "{said}");
    };
    syncs(&two);
    // After the two had met.
    two.d[0].answers(&m(1), 0.95, "a/x", EARLY);
    two.d[0].answers(&m(2), 0.0, "a/x", EARLY);
    syncs(&two);
    let changes = |two: &Two, n: u64| {
        let output = reference_command(&python, &two.d[1].c.join("home"))
            .args(["-c", CHANGES, BIN])
            .arg(&two.d[1].c)
            .arg(m(n))
            .arg("The team ships the shop whenever the tests pass, on any day.")
            .output()
            .expect("run");
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{err}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    };
    assert_eq!(changes(&two, 1), "True False");
    // What its owner's answer says is no rule is changed as before.
    assert_eq!(changes(&two, 2), "False True");
    syncs(&two);
    let bodies: BTreeSet<String> = two.d[0]
        .texts("SELECT body FROM memories")
        .into_iter()
        .collect();
    assert_eq!(bodies.len(), 2);
    assert!(bodies.contains("The team ships the shop on Tuesdays, and Friday is for the backlog."));
    two.d.iter().for_each(Paired::sound);
}
