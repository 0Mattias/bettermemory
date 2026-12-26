//! What a hit carries of its memory's text (`handlers.search._attach_texts`):
//! a short text whole, in rank order, while the search has room for it; a
//! part marked `cut`; and the text `expand_top` inlined held to one answer.

mod common;

use bettermemory_core::answer_size::{ANSWER_TEXT_BYTES, WHOLE_HIT_CHARS};
use bettermemory_core::handlers::search_request::hits::attach_texts;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::records::Memory;
use bettermemory_core::response_trust::{get, Row};
use bettermemory_core::unicode::{cps, py_strip};
use common::response_leaf::memory;

fn held(n: u64, body: &str) -> Memory {
    let mut m = memory(n, &[]);
    m.fields.body = cps(body);
    m
}

fn hit(m: &Memory, snippet: &str) -> Row {
    vec![
        (PyValue::str("id"), PyValue::Str(m.fields.id.clone())),
        (PyValue::str("snippet"), PyValue::str(snippet)),
    ]
}

#[test]
fn a_short_text_comes_whole_and_a_longer_one_is_marked_cut() {
    let whole = "w".repeat(WHOLE_HIT_CHARS);
    let memories = [
        held(1, &format!("{whole}\n")),
        held(2, &format!("{whole}w")),
        held(3, "short"),
    ];
    let mut rows = vec![
        hit(&memories[0], "...w"),
        hit(&memories[1], "...w"),
        hit(&memories[2], "short"),
    ];
    let given = attach_texts(&mut rows, &memories);
    assert_eq!(given, [memories[0].fields.id.clone()]);
    assert_eq!(get(&rows[0], "snippet"), Some(&PyValue::str(&whole)));
    assert_eq!(get(&rows[0], "cut"), None);
    assert_eq!(get(&rows[1], "snippet"), Some(&PyValue::str("...w")));
    assert_eq!(get(&rows[1], "cut"), Some(&PyValue::Bool(true)));
    assert_eq!(rows[2], hit(&memories[2], "short"));
}

#[test]
fn one_search_carries_no_more_than_its_room_and_fills_it_in_rank_order() {
    // Ten of 600 characters are 6,000; the next is past it, and so is a
    // shorter one after that.
    let body = "w".repeat(600);
    let mut memories: Vec<Memory> = (1..=11).map(|n| held(n, &body)).collect();
    memories.push(held(12, "a few words that were cut"));
    let mut rows: Vec<Row> = memories.iter().map(|m| hit(m, "w...")).collect();
    assert_eq!(attach_texts(&mut rows, &memories).len(), 10);
    let cut: Vec<bool> = rows.iter().map(|r| get(r, "cut").is_some()).collect();
    assert_eq!(cut, [vec![false; 10], vec![true; 2]].concat());
}

#[test]
fn the_text_expanded_on_the_top_hit_is_held_to_one_answer() {
    let memories = [held(1, &"word ".repeat(20_000)), held(2, "a few words")];
    let mut rows = vec![hit(&memories[0], "word..."), hit(&memories[1], "a...")];
    rows[0].push((
        PyValue::str("body"),
        PyValue::Str(memories[0].fields.body.clone()),
    ));
    assert!(attach_texts(&mut rows, &memories).is_empty());
    let Some(PyValue::Str(body)) = get(&rows[0], "body") else {
        panic!("a text");
    };
    assert_eq!(body.len(), ANSWER_TEXT_BYTES);
    assert!(py_strip(&memories[0].fields.body).starts_with(py_strip(body)));
    assert!(get(&rows[0], "part").is_some());
    // The expanded text took the room of the later ones.
    assert_eq!(get(&rows[1], "cut"), Some(&PyValue::Bool(true)));
}
