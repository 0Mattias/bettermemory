//! How a memory is filed once two devices filed it apart: its scopes, its
//! links, how sure it is and its kind.
//!
//! These are no words of it, so where one device wrote the memory anew and
//! another put a scope on it, or both put one, it stays one memory
//! ([`super::merge`]) and gets what both did ([`both`]). What each did is told
//! by what the two came from, where the store that settles them still has
//! that.

use std::cmp::Ordering;

use crate::datetime::DateTime;
use crate::erasure::with_field;
use crate::pyvalue::PyValue;
use crate::unicode::cps;

/// The scope that says which slot a memory fills. It fills one.
const SLOT: &str = "key:";

fn updated(content: &PyValue) -> Option<i128> {
    match content.get("updated") {
        Some(PyValue::Str(at)) => DateTime::from_isoformat(at).ok()?.instant_us(),
        _ => None,
    }
}

/// What a content without a field is taken to say of it.
static NOTHING: PyValue = PyValue::None;

fn of<'a>(content: &'a PyValue, name: &str) -> &'a PyValue {
    content.get(name).unwrap_or(&NOTHING)
}

fn items<'a>(content: &'a PyValue, name: &str) -> &'a [PyValue] {
    match content.get(name) {
        Some(PyValue::List(items)) => items,
        _ => &[],
    }
}

/// What both devices did to one value, of which `later` was filed later.
fn one<'a>(was: Option<&'a PyValue>, later: &'a PyValue, earlier: &'a PyValue) -> &'a PyValue {
    match was {
        Some(was) if was == later => earlier,
        _ => later,
    }
}

/// What both did to a list of which `name` names each: all that either has,
/// less what one of them took out. What the later one has comes first.
fn list<T: PartialEq>(
    was: Option<&[PyValue]>,
    (later, earlier): (&[PyValue], &[PyValue]),
    name: impl Fn(&PyValue) -> T,
) -> Vec<PyValue> {
    let named = |items: &[PyValue], one: &T| items.iter().find(|item| name(item) == *one).cloned();
    let mut out: Vec<PyValue> = Vec::new();
    for item in later.iter().chain(earlier) {
        let is = name(item);
        if named(&out, &is).is_some() {
            continue;
        }
        let before = was.and_then(|was| named(was, &is));
        match (named(later, &is), named(earlier, &is)) {
            (Some(later), Some(earlier)) => {
                out.push(one(before.as_ref(), &later, &earlier).clone());
            }
            _ if before.is_none() => out.push(item.clone()),
            _ => {}
        }
    }
    out
}

/// `stands`, the content that stands of a memory, filed as both devices did
/// it: this one and the one that says `other`. `was` is what both came from.
/// The same whichever of the two devices asks.
pub fn both(was: Option<&PyValue>, stands: &PyValue, other: &PyValue, most_scopes: i64) -> PyValue {
    let is_later = updated(stands).cmp(&updated(other)) != Ordering::Less;
    let (later, earlier) = if is_later {
        (stands, other)
    } else {
        (other, stands)
    };
    let mut out = stands.clone();
    for name in ["category", "confidence"] {
        let value = one(
            was.map(|was| of(was, name)),
            of(later, name),
            of(earlier, name),
        );
        out = with_field(&out, name, value.clone());
    }
    let scopes = |of| items(of, "scopes");
    let mut filed = list(
        was.map(scopes),
        (scopes(later), scopes(earlier)),
        PyValue::clone,
    );
    let is_slot = |scope: &PyValue| matches!(scope, PyValue::Str(s) if s.starts_with(&cps(SLOT)));
    let mut slots = 0;
    filed.retain(|scope| {
        slots += usize::from(is_slot(scope));
        !is_slot(scope) || slots == 1
    });
    // A memory with more than may be is taken by no device.
    if most_scopes > 0 && i64::try_from(filed.len()).is_ok_and(|n| n > most_scopes) {
        filed = scopes(later).to_vec();
    }
    out = with_field(&out, "scopes", PyValue::List(filed));
    let links = |of| items(of, "links");
    let ends = |link: &PyValue| (of(link, "type").clone(), of(link, "target_id").clone());
    let linked = list(was.map(links), (links(later), links(earlier)), ends);
    out = with_field(&out, "links", PyValue::List(linked));
    with_field(&out, "updated", of(later, "updated").clone())
}
