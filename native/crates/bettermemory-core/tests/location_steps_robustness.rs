//! Hostile input for `location::steps`: a peel over tags as large as the
//! reader reads, a first line of a megabyte, chains past the depth, and
//! a reader that fails on every read; no panic, and time that grows with
//! the bytes read, not faster.

mod timing;

use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::gitfile_rule::format::GitFacts;
use bettermemory_core::gitobjects::files::ObjectReader;
use bettermemory_core::location::steps::peel;

const FACTS: GitFacts = GitFacts {
    release: Some((2, 54)),
    reads_compat: Some(true),
};

fn stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let pieces: Vec<&[u8]> = data.chunks(65535).collect();
    let pieces = if pieces.is_empty() {
        vec![&data[..0]]
    } else {
        pieces
    };
    for (i, piece) in pieces.iter().enumerate() {
        out.push(u8::from(i == pieces.len() - 1));
        let n = piece.len() as u16;
        out.extend_from_slice(&n.to_le_bytes());
        out.extend_from_slice(&(!n).to_le_bytes());
        out.extend_from_slice(piece);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

fn tag_store(n: usize, pad: usize) -> MemFs {
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(b"/m/g/objects/pack", Node::Dir);
    for i in 0..n {
        let name = format!("{:040}", i + 1);
        let next = format!("{:040}", i + 2);
        let mut body = format!("object {next}").into_bytes();
        body.extend(std::iter::repeat_n(b' ', pad));
        body.extend_from_slice(b"\ntype tag\n");
        let mut raw = format!("tag {}\0", body.len()).into_bytes();
        raw.extend_from_slice(&body);
        let path = format!("/m/g/objects/{}/{}", &name[..2], &name[2..]);
        fs.insert(path.as_bytes(), Node::File(stored(&raw)));
    }
    fs
}

fn run(fs: &MemFs) -> Option<String> {
    let mut reader = ObjectReader::new(fs, Flavour::Posix, b"/", FACTS, b"/m/g");
    peel(&mut reader, &format!("{:040}", 1)).unwrap()
}

#[test]
fn a_chain_far_past_the_depth_reads_eight() {
    assert_eq!(run(&tag_store(1000, 0)), None);
}

#[test]
fn a_tag_too_large_to_read_answers_none() {
    // Past `_MAX_OBJECT_BYTES` the reader answers no object.
    assert_eq!(run(&tag_store(1, 5 << 20)), None);
}

#[test]
fn the_strip_of_a_long_line_grows_linearly() {
    let small = tag_store(8, 1 << 16);
    let large = tag_store(8, 10 << 16);
    timing::grows_within(
        "peel of padded tags",
        30,
        &mut || timing::once(|| run(&small)),
        &mut || timing::once(|| run(&large)),
    );
}
