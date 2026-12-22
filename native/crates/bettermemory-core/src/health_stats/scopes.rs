//! The typo check behind health's `rare_scopes` bucket (`health_stats.py`:
//! `_scope_typo_neighbor`, `_rare_scopes`, `_edit_distance_within`).
//!
//! The reference finds each singleton's neighbours through an index of
//! deleted characters, which gives the pairwise predicate's answer in less
//! Python. Here every singleton is compared with every scope whose length
//! is within two of its own and whose characters could be two edits away:
//! a length and a bit mask settle most pairs before the predicate runs.

use std::collections::HashMap;

use crate::pyvalue::PyStr;

const COLON: u32 = 0x3A;
/// `_TWO_EDIT_MIN_TAIL` and `_SUBSTITUTION_MIN_TAIL`: rule 4's lengths.
const TWO_EDIT_MIN_TAIL: usize = 6;
const SUBSTITUTION_MIN_TAIL: usize = 4;

/// The text after the first colon, the whole scope when it has none.
fn name_part(scope: &[u32]) -> &[u32] {
    match scope.iter().position(|&c| c == COLON) {
        Some(at) => &scope[at + 1..],
        None => scope,
    }
}

/// `_SIBLING_SUFFIX_RE.sub("", tail)`: the tail less a trailing run of
/// digits with the `v` and the hyphen or underscore before it. A scope's
/// digits are ASCII (`models._SCOPE_RE`).
fn stem(tail: &[u32]) -> &[u32] {
    let digit = |c: &u32| (0x30..=0x39).contains(c);
    let mut end = tail.len() - tail.iter().rev().take_while(|c| digit(c)).count();
    if end == tail.len() {
        return tail;
    }
    if end > 0 && tail[end - 1] == u32::from(b'v') {
        end -= 1;
    }
    if end > 0 && [u32::from(b'-'), u32::from(b'_')].contains(&tail[end - 1]) {
        end -= 1;
    }
    &tail[..end]
}

/// Both scopes from their first segment that differs: past the segments
/// they share, a scope that ends there being empty.
fn tails<'a>(a: &'a [u32], b: &'a [u32]) -> (&'a [u32], &'a [u32]) {
    let (mut a, mut b) = (a, b);
    loop {
        let end = |s: &[u32]| s.iter().position(|&c| c == COLON).unwrap_or(s.len());
        let (i, j) = (end(a), end(b));
        if a[..i] != b[..j] {
            return (a, b);
        }
        match (i == a.len(), j == b.len()) {
            (false, false) => (a, b) = (&a[i + 1..], &b[j + 1..]),
            (true, false) => return (&[], &b[j + 1..]),
            (false, true) => return (&a[i + 1..], &[]),
            (true, true) => return (&[], &[]),
        }
    }
}

/// `_edit_distance_within(a, b, max_dist)`: whether the Levenshtein
/// distance is at most `max_dist`, over the band of cells that near the
/// diagonal.
pub fn edit_distance_within(a: &[u32], b: &[u32], max_dist: usize) -> bool {
    let (a, b) = if a.len() > b.len() { (b, a) } else { (a, b) };
    if b.len() - a.len() > max_dist {
        return false;
    }
    if a == b {
        return true;
    }
    let (width, over) = (2 * max_dist + 1, max_dist + 1);
    // Row i holds column j at index j - i + max_dist.
    let mut prev = vec![over; width];
    for (d, cell) in prev.iter_mut().enumerate().skip(max_dist) {
        if d - max_dist <= a.len() {
            *cell = d - max_dist;
        }
    }
    for (i, cb) in b.iter().enumerate().map(|(i, c)| (i + 1, c)) {
        let mut curr = vec![over; width];
        for d in 0..width {
            let Some(j) = (i + d).checked_sub(max_dist).filter(|j| *j <= a.len()) else {
                continue;
            };
            curr[d] = if j == 0 {
                i.min(over)
            } else {
                let mut value = prev[d] + usize::from(a[j - 1] != *cb);
                if d + 1 < width {
                    value = value.min(prev[d + 1] + 1);
                }
                if d >= 1 {
                    value = value.min(curr[d - 1] + 1);
                }
                value
            };
        }
        if curr.iter().all(|v| *v > max_dist) {
            return false;
        }
        prev = curr;
    }
    prev[a.len() + max_dist - b.len()] <= max_dist
}

/// `_scope_typo_neighbor(scope, other)`: whether one looks like a typo of
/// the other. An equal name part across a namespace always does; else the
/// tails past the shared segments are compared, siblings by a successor
/// suffix left out, within two edits from six characters, one below that,
/// and below four only by an inserted or deleted character.
pub fn scope_typo_neighbor(scope: &[u32], other: &[u32]) -> bool {
    if name_part(scope) == name_part(other) {
        return true;
    }
    let (a, b) = tails(scope, other);
    if stem(a) == stem(b) {
        return false;
    }
    let shorter = a.len().min(b.len());
    if shorter >= TWO_EDIT_MIN_TAIL {
        return edit_distance_within(a, b, 2);
    }
    if shorter < SUBSTITUTION_MIN_TAIL && a.len() == b.len() {
        return false;
    }
    edit_distance_within(a, b, 1)
}

/// The characters a scope holds, one bit each (two may share one).
fn mask(scope: &[u32]) -> u64 {
    scope.iter().fold(0, |m, c| m | 1 << (c % 64))
}

/// `_rare_scopes(scope_counts, exempt)`: the scopes counted once, not
/// exempt, with a typo neighbour among all the scopes, sorted.
pub fn rare_scopes(counts: &[(PyStr, i64)], exempt: &[PyStr]) -> Vec<PyStr> {
    let mut names: HashMap<&[u32], usize> = HashMap::new();
    let mut by_len: HashMap<usize, Vec<(u64, &[u32])>> = HashMap::new();
    for (scope, _) in counts {
        *names.entry(name_part(scope)).or_default() += 1;
        by_len
            .entry(scope.len())
            .or_default()
            .push((mask(scope), scope));
    }
    let has_neighbor = |scope: &PyStr| {
        if names[name_part(scope)] > 1 {
            return true;
        }
        let own = mask(scope);
        // An edit takes at most one character out of a scope and brings at
        // most one in, so two of them move at most four bits.
        (scope.len().saturating_sub(2)..=scope.len() + 2)
            .filter_map(|len| by_len.get(&len))
            .flatten()
            .any(|(m, other)| {
                (m ^ own).count_ones() <= 4
                    && *other != scope.as_slice()
                    && scope_typo_neighbor(scope, other)
            })
    };
    let mut out: Vec<PyStr> = counts
        .iter()
        .filter(|(scope, n)| *n == 1 && !exempt.contains(scope) && has_neighbor(scope))
        .map(|(scope, _)| scope.clone())
        .collect();
    out.sort();
    out
}
