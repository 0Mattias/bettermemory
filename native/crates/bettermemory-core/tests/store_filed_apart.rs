//! Two devices that change a memory without writing its words: a scope, a
//! link, how sure it is. It stays one memory, and old words and removed
//! memories stay gone.
#![cfg(unix)]

mod common;

use bettermemory_core::store::received::Limits;
use bettermemory_core::store::writers::{Put, Relink};
use common::bulk;
use common::owner::{owner, sync, two, under, LIMITS};
use common::paired::{m, provider, Paired};
use serde_json::{json, Value};

const WORDS: &str = "The billing service listens on port 8080";

/// How a memory is filed, and when.
struct Filed<'a> {
    scopes: &'a [&'a str],
    links: &'a [(&'a str, u64, &'a str)],
    confidence: &'a str,
    hour: u32,
}

impl Default for Filed<'_> {
    fn default() -> Self {
        Filed {
            scopes: &["shop"],
            links: &[],
            confidence: "high",
            hour: 0,
        }
    }
}

impl Paired {
    fn files(&mut self, n: u64, body: &str, filed: &Filed<'_>) {
        let links: Vec<Value> = filed
            .links
            .iter()
            .map(|(kind, to, note)| json!({"type": kind, "target_id": m(*to), "note": note}))
            .collect();
        let record = json!({"id": m(n), "body": body, "scopes": filed.scopes,
            "confidence": filed.confidence, "source": "explicit-statement", "links": links,
            "created": "2001-01-01T00:00:00+00:00",
            "updated": format!("2001-01-01T{:02}:00:00+00:00", filed.hour)});
        let put = Put {
            session: Some("s1"),
            ..Put::default()
        };
        self.store
            .put_memory(&mut provider(), &bulk::memory(&record), put)
            .expect("put");
    }

    fn removes(&mut self, n: u64) {
        self.store
            .tombstone(&mut provider(), &m(n), "not true any more", None, None)
            .expect("removed");
    }

    fn active(&self) -> Vec<String> {
        self.texts("SELECT body || ' ' || scopes_json FROM memories ORDER BY id")
    }

    fn column(&self, name: &str) -> Vec<String> {
        self.texts(&format!("SELECT {name} FROM memories ORDER BY id"))
    }
}

/// Two devices that hold the memories `1..=n` with [`WORDS`].
fn both(name: &str, n: u64) -> Vec<Paired> {
    let mut d = owner(name, 2);
    for n in 1..=n {
        d[0].files(n, WORDS, &Filed::default());
    }
    meets(&mut d);
    d
}

/// Both hold the same afterwards, and calling again changes nothing.
fn meets(d: &mut [Paired]) {
    let ends = sync(d, 0, 1);
    assert!(ends.iter().all(|end| end.same), "{ends:?}");
    let (heads, stands) = (d[0].heads(), d[0].all());
    assert_eq!((&heads, &stands), (&d[1].heads(), &d[1].all()));
    for end in sync(d, 1, 0) {
        assert!(end.same && end.sent.is_empty() && end.took.is_empty());
    }
    assert_eq!((heads, stands), (d[0].heads(), d[0].all()));
    d.iter().for_each(Paired::sound);
}

#[test]
fn old_words_do_not_come_back_with_another_scope() {
    // Which side wins a tie is drawn, so more than one is tried.
    let mut d = both("filed-words", 6);
    for n in 1..=6 {
        d[0].files(
            n,
            "It listens on port 9090",
            &Filed {
                hour: 1,
                ..Filed::default()
            },
        );
        let scopes = &["store"];
        d[1].files(
            n,
            WORDS,
            &Filed {
                scopes,
                hour: 2,
                ..Filed::default()
            },
        );
    }
    meets(&mut d);
    for d in &d {
        assert_eq!(d.active(), vec!["It listens on port 9090 [\"store\"]"; 6]);
        assert!(d.texts("SELECT id FROM conflicts").is_empty());
    }
}

#[test]
fn a_removal_stands_against_another_scope() {
    let mut d = both("filed-removed", 4);
    for n in 1..=4 {
        d[0].removes(n);
        let scopes = &["store"];
        d[1].files(
            n,
            WORDS,
            &Filed {
                scopes,
                hour: 2,
                ..Filed::default()
            },
        );
    }
    meets(&mut d);
    for d in &d {
        assert!(d.active().is_empty());
        let scopes = d.texts("SELECT scopes_json FROM tombstones");
        assert_eq!(scopes, vec!["[\"store\"]"; 4]);
    }
}

#[test]
fn one_memory_gets_the_scopes_and_links_of_both() {
    let mut d = both("filed-both", 3);
    d[0].files(
        1,
        WORDS,
        &Filed {
            scopes: &["shop", "billing"],
            links: &[("extends", 2, "the port")],
            hour: 1,
            ..Filed::default()
        },
    );
    d[1].files(
        1,
        WORDS,
        &Filed {
            scopes: &["ports"],
            links: &[("extends", 3, "")],
            confidence: "low",
            hour: 2,
        },
    );
    meets(&mut d);
    for d in &d {
        let first = |name: &str| d.column(name)[0].clone();
        assert_eq!(d.column("id").len(), 3);
        // `shop` was taken out on one of them.
        assert_eq!(first("scopes_json"), "[\"ports\", \"billing\"]");
        assert_eq!(first("confidence"), "low");
        assert!(first("updated").starts_with("2001-01-01T02"));
        let links: Value = serde_json::from_str(&first("links_json")).expect("json");
        let to: Vec<&Value> = links
            .as_array()
            .expect("a list")
            .iter()
            .map(|l| &l["target_id"])
            .collect();
        assert_eq!(to, [&json!(m(3)), &json!(m(2))]);
    }
}

/// A ruling on a pair writes a link. Ruled on both devices, again and again,
/// it is still two memories.
#[test]
fn a_ruling_on_both_devices_makes_no_copies() {
    let mut d = both("filed-ruled", 2);
    for round in 1..4 {
        for (i, note) in ["one is old", "these disagree"].iter().enumerate() {
            let note = format!("{note} {round}");
            let links: &[_] = &[("contradicts", 2, note.as_str())];
            let hour = 2 * round + u32::try_from(i).expect("small");
            d[i].files(
                1,
                WORDS,
                &Filed {
                    links,
                    hour,
                    ..Filed::default()
                },
            );
        }
        meets(&mut d);
        for d in &d {
            assert_eq!(d.column("id").len(), 2);
            assert!(d.column("links_json")[0].contains(&format!("these disagree {round}")));
        }
    }
}

#[test]
fn a_memory_fills_one_slot() {
    let mut d = both("filed-slot", 1);
    let slots: [&[&str]; 2] = [&["shop", "key:port"], &["shop", "key:billing-port"]];
    for (i, scopes) in slots.into_iter().enumerate() {
        let hour = 2 - u32::try_from(i).expect("small");
        d[i].files(
            1,
            WORDS,
            &Filed {
                scopes,
                hour,
                ..Filed::default()
            },
        );
    }
    meets(&mut d);
    for d in &d {
        assert_eq!(d.column("scopes_json"), ["[\"shop\", \"key:port\"]"]);
    }
}

/// More than the limit for one memory, together: no device would take it.
#[test]
fn no_more_scopes_than_a_memory_may_have() {
    let mut d = both("filed-many", 1);
    for (i, of) in ["a", "b"].iter().enumerate() {
        let scopes: Vec<String> = (0..6).map(|n| format!("{of}{n}")).collect();
        let scopes: Vec<&str> = scopes.iter().map(String::as_str).collect();
        let hour = 1 + u32::try_from(i).expect("small");
        d[i].files(
            1,
            WORDS,
            &Filed {
                scopes: &scopes,
                hour,
                ..Filed::default()
            },
        );
    }
    meets(&mut d);
    for d in &d {
        assert_eq!(
            d.column("scopes_json"),
            ["[\"b0\", \"b1\", \"b2\", \"b3\", \"b4\", \"b5\"]"]
        );
    }
}

/// A removal of a text that is over the limits of today is taken where the
/// text is, but not with more scopes than may be.
#[test]
fn a_text_over_the_limits_is_still_removed() {
    let mut d = both("filed-over", 1);
    let limits = Limits {
        max_content_bytes: 30,
        ..LIMITS
    };
    d[0].removes(1);
    let (a, b) = two(&mut d, 0, 1);
    for (ended, _) in under(a, b, usize::MAX, 1 << 20, [LIMITS, limits]) {
        assert!(ended.expect("it ends well").same);
    }
    assert!(d[1].active().is_empty());
    d.iter().for_each(Paired::sound);
}

/// A link was taken out by an edit, and later its memory is forgotten. No
/// salt is left that a guess at the link's note could be tested with, and the
/// words are the same text still.
#[test]
fn no_guess_at_a_note_can_be_tested() {
    let mut d = both("filed-note", 2);
    let links: &[_] = &[("extends", 2, "the quagga knows why")];
    d[0].files(
        1,
        WORDS,
        &Filed {
            links,
            hour: 1,
            ..Filed::default()
        },
    );
    meets(&mut d);
    d[0].files(
        1,
        WORDS,
        &Filed {
            hour: 2,
            ..Filed::default()
        },
    );
    meets(&mut d);
    let salts = |d: &Paired| {
        d.texts(&format!(
            "SELECT CAST(length(salt) AS TEXT) FROM versions WHERE memory_id = '{}' AND salt IS NOT NULL ORDER BY 1",
            m(1)
        ))
    };
    assert!(salts(&d[0]).iter().all(|n| n == "128"));
    d[0].store
        .forget(&mut provider(), &[m(2)], Relink::default(), None)
        .expect("forgotten");
    meets(&mut d);
    for d in &d {
        let left = salts(d);
        assert_eq!(left.iter().filter(|n| *n == "128").count(), 1, "{left:?}");
        let logged = d.texts(
            "SELECT coalesce(json_extract(payload, '$.version.salt'), '') FROM log WHERE kind = 'version_put'",
        );
        assert_eq!(logged.iter().filter(|salt| salt.len() == 128).count(), 1);
    }
    // It is one text still: a new scope there does not lose to a removal here
    // and brings nothing back.
    d[0].removes(1);
    let scopes = &["store"];
    d[1].files(
        1,
        WORDS,
        &Filed {
            scopes,
            hour: 3,
            ..Filed::default()
        },
    );
    meets(&mut d);
    assert!(d.iter().all(|d| d.active().is_empty()));
}
