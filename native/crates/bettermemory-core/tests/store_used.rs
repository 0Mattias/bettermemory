//! A memory that is used on one of its owner's devices does not go quiet on
//! the others: the day of its last use reaches them, and nothing else of it.
#![cfg(unix)]

mod common;

use bettermemory_core::store::exchange::{Allowed, Report};
use bettermemory_core::store::given;
use bettermemory_core::store::used::{days, Days, MOST_DAYS};
use bettermemory_core::store::writers::{Put, Relink, Verify};
use common::brake::{against, all, answers, ask, meet_apart};
use common::bulk::{memory, Replay};
use common::created::{reference_command, reference_python};
use common::moves::{ORCHARD, QUARRY};
use common::owner::{in_batches, owner, two};
use common::paired::{m, provider, Paired};
use common::parity::record;
use common::written::instant;
use serde_json::{json, Value};

/// A time on a day in March 2001. The memories are of the first of January.
fn march(day: u32) -> String {
    format!("2001-03-{day:02}T09:00:00+00:00")
}

fn day(day: u32) -> String {
    march(day)[..10].to_owned()
}

impl Paired {
    fn opens(&mut self, n: u64, at: &str) {
        self.event_at("show", &json!({"id": m(n)}), at);
    }

    /// The day on which each memory was used last, as it is told in March.
    fn days(&self) -> Days {
        days(self.store.connection(), &day(31)).expect("days")
    }

    fn renewed(&self) -> Vec<String> {
        self.texts("SELECT payload FROM log WHERE kind = 'renewed' ORDER BY seq")
    }
}

/// `caller` calls `other`, each by its own clock. Then both know the same days,
/// no memory has another version, and calling again writes nothing.
fn meets(d: &mut [Paired], [caller, other]: [usize; 2], at: [&str; 2]) -> [Report; 2] {
    let nobody = Allowed::default();
    let ends = meet_apart(d, [caller, other], at, &nobody, 1 << 20);
    assert!(ends[0].same && ends[1].same, "{ends:?}");
    let logs = [caller, other].map(|n| d[n].log_rows());
    let back = [at[1], at[0]];
    for (ends, at) in [([caller, other], at), ([other, caller], back)] {
        for end in meet_apart(d, ends, at, &nobody, 1 << 20) {
            assert!(end.same && end.sent.is_empty() && end.took.is_empty());
        }
    }
    assert_eq!(logs, [caller, other].map(|n| d[n].log_rows()));
    for n in [caller, other] {
        d[n].sound();
    }
    ends
}

fn holding(name: &str, n: usize) -> Vec<Paired> {
    let mut d = owner(name, n);
    for n in 1..=3 {
        d[0].write(n, &format!("kettle {n}"));
    }
    for other in 1..n {
        meets(&mut d, [0, other], [&march(1); 2]);
    }
    d
}

#[test]
fn a_use_counts_on_every_device() {
    let at = march(9);
    for ends in [[0, 1], [1, 0]] {
        let mut d = holding(&format!("used-{}", ends[0]), 3);
        let heads = |d: &Paired| given::heads(d.store.connection()).expect("heads");
        let before = heads(&d[0]);
        d[0].opens(1, &march(8));
        d[0].event_at("use", &json!({"ids": [m(2)], "outcome": "applied"}), &at);
        let ended = meets(&mut d, ends, [&at; 2]);
        // No memory went for it.
        assert!(ended.iter().all(|end| end.sent.is_empty()), "{ended:?}");
        meets(&mut d, [2, 1], [&at; 2]);
        for one in &d {
            assert_eq!(one.days(), [(m(1), day(8)), (m(2), day(9))].into());
            assert_eq!(heads(one), before);
        }
        // Nothing but the day.
        let said: Vec<Value> = d[2]
            .renewed()
            .iter()
            .map(|row| serde_json::from_str(row).expect("json"))
            .collect();
        let row = |n, at| json!({"id": m(n), "day": day(at)});
        assert_eq!(said, [row(1, 8), row(2, 9)]);
    }
}

/// What the reference counts as a use, and what renews a memory by its record.
#[test]
fn what_renews_a_memory_is_told_and_nothing_else() {
    let mut d = holding("used-kinds", 2);
    for n in 4..=9 {
        d[0].write(n, &format!("kettle {n}"));
    }
    let at = march(9);
    let clock = || Replay::setup(instant(&at));
    d[0].store
        .mark_verified(&mut clock(), &m(1), Verify::default())
        .expect("verified");
    d[0].store
        .record_corroboration(&mut clock(), &m(2), Some("s2"))
        .expect("said again");
    let used = |n: u64, outcome: &str| json!({"ids": [m(n)], "outcome": outcome});
    let auto = json!({"ids": [m(6)], "outcome": "applied", "auto": true});
    let by_hook = json!({"ids": [m(4)], "outcome": "applied", "auto": false});
    for (kind, fields) in [
        ("use", used(3, "corrected")),
        ("use", by_hook),
        ("use", used(5, "ignored")),
        ("use", auto),
        ("search", json!({"returned": [m(7)]})),
        ("prompt_recall", json!({"shown_ids": [m(8)]})),
    ] {
        d[0].event_at(kind, &fields, &at);
    }
    meets(&mut d, [0, 1], [&at; 2]);
    let is: Days = (1..=4).map(|n| (m(n), day(9))).collect();
    assert_eq!(d[1].days(), is);
    // A check made there says nothing of the files here.
    let checked = "SELECT id FROM memories WHERE last_verified_at IS NOT NULL \
                   OR last_corroborated IS NOT NULL OR corroborations != 0";
    assert_eq!(d[1].texts(checked), [""; 0]);
}

/// The latest day stands, whoever says it, and one use a day is told once.
#[test]
fn of_two_uses_the_later_day_stands() {
    let mut d = holding("used-later", 3);
    d[0].opens(1, &march(5));
    d[1].opens(1, &march(7));
    d[0].opens(2, &march(6));
    let at = march(8);
    meets(&mut d, [0, 1], [&at; 2]);
    let both: Days = [(m(1), day(7)), (m(2), day(6))].into();
    assert_eq!([d[0].days(), d[1].days()], [both.clone(), both.clone()]);
    assert_eq!([d[0].renewed().len(), d[1].renewed().len()], [1, 1]);
    // The third was away, and heard of neither.
    d[2].opens(1, &march(4));
    meets(&mut d, [2, 0], [&at; 2]);
    assert_eq!(d[2].days(), both);
    for hour in [10, 11, 12] {
        d[0].opens(1, &format!("2001-03-08T{hour}:00:00+00:00"));
        meets(&mut d, [0, 1], [&march(9); 2]);
    }
    assert_eq!(d[1].renewed().len(), 2);
    assert_eq!(d[0].renewed().len(), 1);
}

/// A clock that is ahead keeps no memory past today, and what it says is told
/// once its day has come.
#[test]
fn no_day_is_past_today() {
    for [caller, other] in [[0, 1], [1, 0]] {
        let mut d = holding(&format!("used-ahead-{caller}"), 2);
        d[0].opens(1, &march(20));
        let at = |n: usize, today: u32| if n == 0 { march(20) } else { march(today) };
        let clocks = |today| [at(caller, today), at(other, today)];
        for today in [9, 10] {
            let [one, two] = clocks(today);
            meets(&mut d, [caller, other], [&one, &two]);
            assert_eq!(d[1].days(), [(m(1), day(today))].into());
        }
        assert_eq!(d[1].renewed().len(), 2);
        let [one, two] = clocks(25);
        meets(&mut d, [caller, other], [&one, &two]);
        assert_eq!(d[1].days(), [(m(1), day(20))].into());
    }
}

/// A use that no lifetime reaches back to is not told, nor one on the day of
/// the memory's last change.
#[test]
fn an_old_use_is_not_told() {
    let mut d = holding("used-old", 2);
    d[0].opens(1, "2001-01-01T23:00:00+00:00");
    d[0].opens(2, "2001-01-02T01:00:00+00:00");
    d[0].opens(3, "2001-01-03T01:00:00+00:00");
    let last = "2001-04-03T01:00:00+00:00";
    assert_eq!(MOST_DAYS, 90);
    let told = days(d[0].store.connection(), "2001-04-02").expect("days");
    let of = |n: u64| (m(n), format!("2001-01-0{n}"));
    assert_eq!(told, [of(2), of(3)].into());
    meets(&mut d, [0, 1], [last; 2]);
    let row = json!({"id": m(3), "day": "2001-01-03"});
    let said: Vec<Value> = d[1]
        .renewed()
        .iter()
        .map(|row| serde_json::from_str(row).expect("json"))
        .collect();
    assert_eq!(said, [row]);
}

/// Forgetting takes the day away on both, and no other device brings it back.
#[test]
fn what_is_forgotten_was_used_on_no_day() {
    let mut d = holding("used-forgotten", 3);
    let at = march(9);
    d[0].opens(1, &at);
    meets(&mut d, [0, 1], [&at; 2]);
    meets(&mut d, [1, 2], [&at; 2]);
    d[0].store
        .forget(&mut provider(), &[m(1)], Relink::default(), None)
        .expect("forgotten");
    // Used once more, where nobody has heard of it.
    d[2].opens(1, &march(10));
    let at = march(10);
    meets(&mut d, [2, 1], [&at; 2]);
    meets(&mut d, [1, 0], [&at; 2]);
    meets(&mut d, [0, 2], [&at; 2]);
    for one in &d {
        assert!(!one.days().contains_key(&m(1)));
        let named = one.renewed();
        assert!(named.iter().all(|row| !row.contains(&m(1))), "{named:?}");
    }
}

/// A removed memory is used on no day, and one that comes back is as it was.
#[test]
fn a_restored_memory_has_its_day() {
    let mut d = holding("used-restored", 2);
    d[0].opens(1, &march(5));
    d[0].store
        .tombstone(&mut provider(), &m(1), "stale", None, None)
        .expect("removed");
    let at = march(9);
    meets(&mut d, [0, 1], [&at; 2]);
    assert_eq!(d[1].renewed(), [""; 0]);
    d[1].store
        .restore(&mut provider(), &m(1), None, Relink::default())
        .expect("restored");
    meets(&mut d, [1, 0], [&at; 2]);
    assert_eq!([d[0].days(), d[1].days()], [d[0].days(), d[0].days()]);
    assert_eq!(d[1].days(), [(m(1), day(5))].into());
}

/// The line breaks anywhere: nothing is half said, and the next one says it.
#[test]
fn a_broken_line_says_it_the_next_time() {
    let mut d = holding("used-broken", 2);
    d[0].opens(1, "2001-02-02T01:00:00+00:00");
    d[1].opens(2, "2001-02-02T01:00:00+00:00");
    let both: Days = [1, 2].map(|n| (m(n), "2001-02-02".to_owned())).into();
    let mut broke = 0;
    for bytes in (0..12_000).step_by(150) {
        let (a, b) = two(&mut d, 0, 1);
        let ends = in_batches(a, b, bytes, 1 << 20);
        broke += usize::from(ends[0].0.is_err());
        for one in &d {
            one.sound();
            let known = one.days();
            assert!(known.iter().all(|(id, day)| both.get(id) == Some(day)));
        }
    }
    assert!(broke > 10, "{broke}");
    assert_eq!([d[0].days(), d[1].days()], [both.clone(), both]);
    assert_eq!([d[0].renewed().len(), d[1].renewed().len()], [1, 1]);
}

/// A listed device says no day past today, none of what is no memory of an
/// owner's here, and nothing that is spelled in another way.
#[test]
fn a_listed_device_says_days_and_nothing_else() {
    let said = |days: Value| json!({"kind": "beside", "days": days, "said": [], "projects": []});
    let mut d = owner("used-listed", 1).remove(0);
    d.write(1, "the kettle");
    against(&mut d, |_, end| {
        all(end, 1);
        for day in ["2001-02-01", "2001-02-03", "2001-02-02", "2001-02-03"] {
            ask(end, &said(json!({m(1): day, m(7): day})));
        }
    });
    // Each day once, and later ones only.
    assert_eq!(d.renewed().len(), 2);
    assert!(d.renewed().iter().all(|row| row.contains(&m(1))));
    d.sound();
    for (at, wrong) in [
        said(json!({m(1): "2001-02-04"})),
        said(json!({m(1): "2099-01-01"})),
        said(json!({m(1): "2000-02-01"})),
        said(json!({m(1): "2001-2-1"})),
        said(json!({m(1): "2001-02-30"})),
        said(json!({m(1): "2001-02-01T00:00:00Z"})),
        said(json!({m(1): 7})),
        said(json!({"a memory": "2001-02-01"})),
        said(json!([m(1)])),
        json!({"kind": "beside", "days": {}, "projects": []}),
        json!({"kind": "beside", "said": [], "projects": []}),
        json!({"kind": "beside", "days": {}, "said": []}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut d = owner(&format!("used-wrong-{at}"), 1).remove(0);
        d.write(1, "the kettle");
        assert_eq!(answers(&mut d, &wrong)["kind"], json!("stop"), "{wrong}");
        assert_eq!(d.renewed(), [""; 0], "{wrong}");
    }
}

/// What the greeting says of the day is no less than the rest.
#[test]
fn a_greeting_says_what_day_it_is() {
    let sent = |of: &[u8]| String::from_utf8_lossy(of).into_owned();
    let mut d = holding("used-greeting", 2);
    let (a, b) = two(&mut d, 0, 1);
    let [(one, asked), (other, said)] = in_batches(a, b, usize::MAX, 1 << 20);
    assert!(one.expect("well").same && other.expect("well").same);
    for wrote in [asked, said] {
        assert!(sent(&wrote).contains("\"today\":\"2001-02-03\""));
    }
}

/// What the reference says of three memories on the last of the given days: which
/// come up by themselves, and in which project the first is.
const READS: &str = r#"
import sys
from datetime import datetime
from pathlib import Path
from bettermemory import lifetimes
from bettermemory.membership import Membership
from bettermemory.store import Store

store = Store.open(Path(sys.argv[1]), keys_dir=Path(sys.argv[1]) / "keys")
active = {memory.id: memory for memory in store.load_all()}
memories = [active[one] for one in sys.argv[3:]]
now = datetime.fromisoformat(sys.argv[2])
lapsed = lifetimes.lapsed_ids(store, memories, now=now)
assert store.log_verify()["status"] == "ok", store.log_verify()
model = Membership(store, "")
[home] = store.membership_rows("homes", where={"record_id": memories[0].id})
where = model.project(model.canonical(home["project"])).name
print([int(m.id not in lapsed) for m in memories], where)
store.close()
"#;

/// Two devices, one that uses a memory and moves it and one that does neither,
/// give their agents the same answer.
#[test]
fn the_reference_reads_a_use_elsewhere() {
    let test = "the_reference_reads_a_use_elsewhere";
    let python = match reference_python() {
        Ok(python) => python,
        Err(why) => {
            eprintln!("NOT RUN {test}: {why}");
            record(test, "reference Python", "i", 0, &[test.to_owned()], &[why]);
            return;
        }
    };
    let mut d = owner("used-reference", 2);
    d.iter_mut().for_each(Paired::has_projects);
    for n in 1..=3 {
        d[0].is_of(n, QUARRY);
        // What nobody said in their own words does not come up for ever.
        let record = json!({"id": m(n), "body": format!("kettle {n}"), "scopes": ["global"],
            "confidence": "high", "source": "inferred",
            "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"});
        d[0].store
            .put_memory(&mut provider(), &memory(&record), Put::default())
            .expect("put");
    }
    meets(&mut d, [0, 1], [&march(1); 2]);
    d[0].opens(1, &march(20));
    d[0].opens(2, &march(9));
    d[0].renames(ORCHARD, "the trees", &march(20));
    d[0].moves(&m(1), ORCHARD, &march(20));
    meets(&mut d, [1, 0], [&march(21); 2]);
    // 90 days after each day, and all of them after the memories were written.
    for (now, comes_up) in [
        ("2001-03-31T00:00:00+00:00", "[1, 1, 1]"),
        ("2001-04-01T01:00:00+00:00", "[1, 1, 0]"),
        ("2001-06-07T23:00:00+00:00", "[1, 1, 0]"),
        ("2001-06-08T00:00:00+00:00", "[1, 0, 0]"),
        ("2001-06-19T00:00:00+00:00", "[0, 0, 0]"),
    ] {
        for one in &d {
            let output = reference_command(&python, &one.c.join("home"))
                .args(["-c", READS])
                .arg(&one.c)
                .arg(now)
                .args([1, 2, 3].map(m))
                .output()
                .expect("run");
            let err = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{err}");
            let said = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            assert_eq!(said, format!("{comes_up} the trees"), "{now}");
        }
    }
}
