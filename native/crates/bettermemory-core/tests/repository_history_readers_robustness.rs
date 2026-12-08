//! Hostile input for `RepositoryHistory` over the real object reader,
//! asked through `TallyHistory`: many ids, long and non-scalar ids,
//! the large offset at its integer bounds. No panic in debug or
//! release, and time grows as the reference's does.

mod common;
mod timing;

use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::membership::history::TallyHistory;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;
use common::repository_history_readers::{history, Declined};

fn repo() -> MemFs {
    let rows = common::jsonl("repository_history_readers.jsonl");
    common::gitobjects_reader::mem_tree(&rows[2], b"/m")
}

fn ids(n: usize) -> Vec<PyStr> {
    (0..n)
        .map(|i| match i % 4 {
            0 => cps(&format!("{i:040x}")),
            1 => cps(&format!("{i:07x}")),
            2 => cps(&format!("{i:040X}")),
            _ => {
                let mut v = cps(&format!("{i:039x}"));
                v.insert(0, 0xD800 + (i as u32 % 0x800));
                v
            }
        })
        .collect()
}

fn holds(fs: &MemFs, asked: &[PyStr]) -> usize {
    let h = history(fs, Flavour::Posix, "/m/g");
    let t: &dyn TallyHistory<Declined> = &h;
    t.holds(asked).unwrap().len() + t.holds_objects(asked).unwrap().len()
}

#[test]
fn many_ids_grow_linearly() {
    let fs = repo();
    let small = ids(500);
    let large = ids(5_000);
    timing::grows_within(
        "holds and holds_objects: 500 and 5,000 ids over a pack",
        timing::TENFOLD,
        &mut || timing::once(|| holds(&fs, &small)),
        &mut || timing::once(|| holds(&fs, &large)),
    );
    assert_eq!(holds(&fs, &small), 0);
}

#[test]
fn long_and_odd_ids_answer_nothing() {
    let fs = repo();
    let h = history(&fs, Flavour::Posix, "/m/g");
    let t: &dyn TallyHistory<Declined> = &h;
    let long = cps(&"a".repeat(1 << 20));
    let surrogates: PyStr = (0..(1 << 16)).map(|i| 0xD800 + (i % 0x800)).collect();
    let past = vec![0x11_0000, u32::MAX, 0];
    for id in [&long, &surrogates, &past, &Vec::new()] {
        assert!(t.holds(std::slice::from_ref(id)).unwrap().is_empty());
        assert!(t
            .holds_objects(std::slice::from_ref(id))
            .unwrap()
            .is_empty());
        assert_eq!(t.fingerprint(id).unwrap(), None);
        assert!(t.parents(id).unwrap().is_empty());
    }
}

#[test]
fn large_offsets_at_their_bounds() {
    // The pack of the platform file's overflow case, its large offset
    // moved to each bound: below 2**63 the read misses, from it it raises.
    let rows = common::jsonl("repository_history_readers_platform.jsonl");
    let case = &rows[1];
    let mut fs = common::gitobjects_reader::mem_tree(case, b"/m");
    let idx_path = b"/m/g/objects/pack/p.idx".to_vec();
    let idx = case["t"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e[1] == "g/objects/pack/p.idx")
        .map(|e| common::gitobjects_files::spelled(&e[2]))
        .expect("the case's index");
    let far = case["s"][1][1].as_str().unwrap().to_owned();
    let table = idx.len() - 40 - 8;
    for (offset, raises) in [
        ((1u64 << 63) - 1, false),
        (1u64 << 63, true),
        (u64::MAX, true),
        (0, false),
    ] {
        let mut data = idx.clone();
        data[table..table + 8].copy_from_slice(&offset.to_be_bytes());
        fs.insert(&idx_path, Node::File(data));
        let h = history(&fs, Flavour::Posix, "/m/g");
        let t: &dyn TallyHistory<Declined> = &h;
        assert_eq!(
            t.fingerprint(&cps(&far)).is_err(),
            raises,
            "offset {offset}"
        );
        assert_eq!(t.holds(&[cps(&far)]).unwrap().len(), 1, "offset {offset}");
    }
}
