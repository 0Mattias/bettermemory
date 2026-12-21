//! Cases a plausible wrong handling of the `hunch` category fails, each
//! with what the reference answers: the member itself (`models.Category`),
//! `standing.is_standing`, `ResponseBuilder.render_hit` and
//! `models.hunch_faded`.

use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::records::{Category, Memory};
use bettermemory_core::response_render::render_hit;
use bettermemory_core::search::outer::{hunch_faded, HUNCH_FADE_DAYS};
use bettermemory_core::search::SearchError;
use bettermemory_core::standing::is_standing;
use bettermemory_core::unicode::cps;

fn s(t: &str) -> PyValue {
    PyValue::str(t)
}

fn dict(items: &[(&str, PyValue)]) -> Vec<(PyValue, PyValue)> {
    items.iter().map(|(k, v)| (s(k), v.clone())).collect()
}

fn keys(row: &[(PyValue, PyValue)]) -> Vec<String> {
    row.iter()
        .map(|(k, _)| match k {
            PyValue::Str(t) => t.iter().filter_map(|&c| char::from_u32(c)).collect(),
            _ => panic!("a str key"),
        })
        .collect()
}

fn hit(extra: &[(&str, PyValue)]) -> Vec<(PyValue, PyValue)> {
    let mut r = dict(&[
        ("id", s("a")),
        ("snippet", s("s")),
        ("relevance", PyValue::Float(0.5)),
        ("staleness_verdict", s("fresh")),
        ("provenance", s("local")),
    ]);
    r.extend(dict(extra));
    r
}

/// A memory last changed at 2026-01-02T03:04:05Z.
fn memory(f: &[(&str, PyValue)]) -> Memory {
    let mut m = dict(&[
        ("id", s("01ARZ3NDEKTSV4RRFFQ69G5FAV")),
        ("created", s("2026-01-02T03:04:05Z")),
        ("updated", s("2026-01-02T03:04:05Z")),
        ("scopes", PyValue::List(vec![s("global")])),
        ("confidence", s("medium")),
        ("source", s("explicit-statement")),
        ("body", s("b")),
    ]);
    m.extend(dict(f));
    Memory::from_payload(&PyValue::Dict(m)).unwrap()
}

fn at(text: &str) -> DateTime {
    DateTime::from_isoformat(&cps(text)).expect("a datetime")
}

#[test]
fn the_category_has_a_fourth_member() {
    // `[c.value for c in Category]`: declaration order, the hunch last.
    let values: Vec<&str> = Category::MEMBERS.iter().map(|(v, _)| *v).collect();
    assert_eq!(values, ["fact", "user-inference", "ambient", "hunch"]);
    assert_eq!(Category::Hunch.value(), "hunch");
    let record = memory(&[("category", s("hunch"))]);
    assert_eq!(record.fields.category, Some(Category::Hunch));
}

#[test]
fn a_hunch_is_standing_under_no_answer() {
    let hunch = cps("hunch");
    for p in [None, Some(0.0), Some(0.3), Some(1.0), Some(2.0)] {
        assert!(!is_standing(Some(&hunch), p), "{p:?}");
    }
    // Compared as text: another spelling is no hunch, and its answer is
    // read as any category's is.
    assert!(is_standing(Some(&cps("Hunch")), Some(0.3)));
    assert!(is_standing(Some(&cps("hunch ")), Some(1.0)));
    assert!(!is_standing(Some(&cps("Hunch")), None));
    // The others stand as before.
    assert!(is_standing(Some(&cps("ambient")), None));
    assert!(is_standing(Some(&cps("fact")), Some(0.3)));
    assert!(!is_standing(Some(&cps("fact")), Some(0.0)));
}

#[test]
fn a_hit_names_the_category_of_a_hunch_alone() {
    let named = render_hit(&hit(&[("category", s("hunch"))])).unwrap();
    assert_eq!(
        keys(&named),
        [
            "id",
            "snippet",
            "relevance",
            "staleness_verdict",
            "category"
        ]
    );
    assert_eq!(named.last().map(|(_, v)| v), Some(&s("hunch")));
    for other in [
        s("fact"),
        s("ambient"),
        s("user-inference"),
        s("Hunch"),
        PyValue::None,
        PyValue::Int("3".to_owned()),
    ] {
        let row = render_hit(&hit(&[("category", other.clone())])).unwrap();
        assert_eq!(
            keys(&row),
            ["id", "snippet", "relevance", "staleness_verdict"],
            "{other:?}"
        );
    }
    // No key at all is no category.
    let bare = render_hit(&hit(&[])).unwrap();
    assert_eq!(
        keys(&bare),
        ["id", "snippet", "relevance", "staleness_verdict"]
    );
}

#[test]
fn the_category_sits_after_held_and_before_the_body() {
    let row = render_hit(&hit(&[
        ("use_token", s("t")),
        ("body", s("b")),
        ("category", s("hunch")),
        ("held", PyValue::Bool(true)),
    ]))
    .unwrap();
    assert_eq!(
        keys(&row),
        [
            "id",
            "snippet",
            "relevance",
            "staleness_verdict",
            "held",
            "category",
            "body",
            "use_token"
        ]
    );
}

#[test]
fn a_hunch_fades_past_the_horizon_and_not_at_it() {
    assert_eq!(HUNCH_FADE_DAYS, 30);
    let hunch = memory(&[("category", s("hunch"))]);
    // `now - updated > timedelta(days=30)`: strict, to the microsecond.
    for (now, faded) in [
        ("2026-01-02T03:04:05+00:00", false),
        ("2026-02-01T03:04:05+00:00", false),
        ("2026-02-01T03:04:05.000001+00:00", true),
        ("2027-01-02T03:04:05+00:00", true),
        // Before its last change: a negative difference.
        ("2025-01-02T03:04:05+00:00", false),
        // The instants are compared, whatever offset spells them.
        ("2026-02-01T05:04:05+02:00", false),
        ("2026-02-01T05:04:05.000001+02:00", true),
    ] {
        assert_eq!(hunch_faded(&hunch, &at(now)), Ok(faded), "{now}");
    }
}

#[test]
fn no_other_category_fades_and_its_dates_are_not_read() {
    let late = at("2036-01-02T03:04:05+00:00");
    let naive = at("2036-01-02T03:04:05");
    for category in ["fact", "user-inference", "ambient"] {
        let record = memory(&[("category", s(category))]);
        assert_eq!(hunch_faded(&record, &late), Ok(false), "{category}");
        // A naive `now` beside an aware `updated` is no error here.
        assert_eq!(hunch_faded(&record, &naive), Ok(false), "{category}");
    }
    let unset = memory(&[]);
    assert_eq!(hunch_faded(&unset, &late), Ok(false));
    assert_eq!(hunch_faded(&unset, &naive), Ok(false));
}

#[test]
fn a_hunch_against_a_naive_now_is_the_subtractions_type_error() {
    let hunch = memory(&[("category", s("hunch"))]);
    let naive = at("2036-01-02T03:04:05");
    assert_eq!(hunch_faded(&hunch, &naive), Err(SearchError::TypeError));
}
