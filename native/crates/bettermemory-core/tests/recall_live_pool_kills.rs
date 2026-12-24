//! `recall_settle::live_pool` over a real store: the production pool less
//! the lapsed records, and the one wider pool drawn where they filled the
//! first. A wrong build fails here: a lapsed record left in, a pool with
//! none drawn twice, one that held every match or enough live ones drawn
//! again, the wide pool narrower than 800 rows or drawn a third time, and
//! what a hook could not read taken for no lapsed record.

mod common;
mod pool_memo;

use std::collections::HashSet;

use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::recall_prompt::PyException;
use bettermemory_core::recall_settle::live_pool::{live_pool, WIDE_POOL};
use bettermemory_core::records::Memory;
use bettermemory_core::store::docfreq::DocFreqMemo;
use bettermemory_core::store::pool::{Filters, PoolReader, MAX_SEARCH_RESULTS, POOL_SIZE};
use bettermemory_core::store::StoreFile;
use bettermemory_core::unicode::{cps, to_string};
use pool_memo::{store, Digest, PoolStore};

const ENOUGH: usize = MAX_SEARCH_RESULTS as usize;

/// The live records of the pool drawn, and how many records each draw asked
/// about, where a record is lapsed as `gone` says of its place in the
/// order drawn.
fn drawn(s: &PoolStore, query: &str, gone: impl Fn(usize) -> bool) -> (Vec<String>, Vec<usize>) {
    let file = StoreFile::open(&s.file).expect("open");
    let memo = DocFreqMemo::new();
    let pools = PoolReader::with_memo(&file, &memo);
    let mut asked = Vec::new();
    let mut lapsed = |memories: &[Memory]| -> Result<HashSet<PyStr>, PyException> {
        asked.push(memories.len());
        let places = memories.iter().enumerate();
        Ok(places
            .filter(|(at, _)| gone(*at))
            .map(|(_, m)| m.fields.id.clone())
            .collect())
    };
    let (live, pool) = live_pool(&pools, query, &Filters::default(), &mut lapsed).unwrap();
    let all: Vec<String> = pool.ids().iter().map(|i| (*i).to_owned()).collect();
    assert_eq!(all.len(), *asked.last().unwrap());
    let live: Vec<String> = live
        .iter()
        .map(|m| to_string(&m.fields.id).unwrap())
        .collect();
    let want: Vec<String> = all
        .into_iter()
        .enumerate()
        .filter(|(at, _)| !gone(*at))
        .map(|(_, id)| id)
        .collect();
    assert_eq!(live, want, "the live ones, in the pool's order");
    (live, asked)
}

fn ops(_: i64) -> Vec<String> {
    vec!["ops".to_owned()]
}

#[test]
fn a_pool_the_lapsed_filled_is_drawn_once_more() {
    let s = store(1_000, 1, &ops, Digest::Gone);
    for query in ["postgres", ""] {
        // None lapsed: one draw.
        let (live, asked) = drawn(&s, query, |_| false);
        assert_eq!((live.len(), asked), (POOL_SIZE, vec![POOL_SIZE]));
        // A search's widest result is left: one draw. One fewer: two.
        let (live, asked) = drawn(&s, query, |at| at >= ENOUGH);
        assert_eq!((live.len(), asked), (ENOUGH, vec![POOL_SIZE]));
        let (_, asked) = drawn(&s, query, |at| at + 1 >= ENOUGH);
        assert_eq!(asked, [POOL_SIZE, WIDE_POOL]);
        let (live, asked) = drawn(&s, query, |at| at < POOL_SIZE);
        assert_eq!(asked, [POOL_SIZE, WIDE_POOL]);
        assert_eq!(live.len(), WIDE_POOL - POOL_SIZE);
        // Every one of them: no third draw.
        let (live, asked) = drawn(&s, query, |_| true);
        assert_eq!((live.len(), asked), (0, vec![POOL_SIZE, WIDE_POOL]));
    }
    // A query that matches one record has no more to draw.
    let (live, asked) = drawn(&s, "w7", |_| true);
    assert_eq!((live.len(), asked), (0, vec![1]));
}

#[test]
fn what_the_lifetimes_raise_is_raised() {
    let s = store(3, 1, &ops, Digest::Gone);
    let file = StoreFile::open(&s.file).expect("open");
    let memo = DocFreqMemo::new();
    let pools = PoolReader::with_memo(&file, &memo);
    let mut lapsed = |_: &[Memory]| {
        Err(PyException {
            class: "OperationalError".into(),
            message: cps("disk"),
        })
    };
    let got = live_pool(&pools, "postgres", &Filters::default(), &mut lapsed);
    assert_eq!(got.err().unwrap().class, "OperationalError");
}
