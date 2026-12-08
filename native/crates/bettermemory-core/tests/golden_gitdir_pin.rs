//! Every case of `gitdir_pin.jsonl`: a record's file name (`_name`), by
//! row and over the sweep's digest; the bytes `put` writes; and
//! `writable` where a stat fails with EACCES or ENAMETOOLONG (stated
//! difference D1, over a `MemFs` whose folders lack search permission,
//! one reached through a link, and a path past the limit).

mod common;

use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::gitdir_pin::{body, body_text, name, writable};
use bettermemory_core::gitfile_rule::follow::fsencode;
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::gitsystem::record::surrogateescape;
use common::{assert_count, jsonl, text_field, unhex};
use serde_json::Value;
use sha2::{Digest, Sha256};

const FILE: &str = "gitdir_pin.jsonl";
const MUL: u64 = 6364136223846793005;
const ADD: u64 = 1442695040888963407;

fn u64_of(value: &Value) -> u64 {
    value.as_str().expect("decimal").parse().expect("a u64")
}

/// The sweep's pairs: per device, `per` inodes `x_k >> (k % 64)`.
pub fn sweep(devs: &[u64], per: usize) -> Vec<(u64, u64)> {
    let mut out = Vec::with_capacity(devs.len() * per);
    for &dev in devs {
        let mut x: u64 = 0;
        for k in 0..per {
            out.push((dev, x >> (k % 64)));
            x = x.wrapping_mul(MUL).wrapping_add(ADD);
        }
    }
    out
}

fn d1_tree(row: &Value) -> MemFs {
    let mut fs = MemFs::new(Flavour::Posix);
    for entry in row["dirs"].as_array().expect("dirs") {
        let path = entry[0].as_str().expect("a path").as_bytes();
        fs.insert(path, Node::Dir);
        let mode = u32::from_str_radix(entry[1].as_str().expect("mode"), 8).expect("octal");
        fs.set_mode(path, mode);
    }
    let none = Vec::new();
    for entry in row["links"].as_array().unwrap_or(&none) {
        let path = entry[0].as_str().expect("a path").as_bytes();
        let target = entry[1].as_str().expect("a target").as_bytes().to_vec();
        fs.insert(path, Node::Link(target));
    }
    fs.path_max = row["path_max"].as_u64().expect("path_max") as usize;
    fs
}

#[test]
fn every_row_answers_as_the_reference() {
    let lines = jsonl(FILE);
    let header = &lines[0];
    let rows = &lines[1..];
    assert_eq!(header["count"].as_u64(), Some(rows.len() as u64));
    let stated = header["stated_differences"]
        .as_object()
        .expect("differences");
    let (mut checked, mut differing) = (0, 0);
    for row in rows {
        match row["k"].as_str().expect("a kind") {
            "name" => {
                let got = name(u64_of(&row["dev"]), u64_of(&row["ino"]));
                assert_eq!(got, row["r"].as_str().expect("a name"), "{row}");
            }
            "names" => {
                let devs: Vec<u64> = row["devs"]
                    .as_array()
                    .expect("devs")
                    .iter()
                    .map(u64_of)
                    .collect();
                let per = row["per"].as_u64().expect("per") as usize;
                let pairs = sweep(&devs, per);
                let mut digest = Sha256::new();
                for &(dev, ino) in &pairs {
                    digest.update(name(dev, ino).as_bytes());
                    digest.update(b"\n");
                }
                let hex: String = digest
                    .finalize()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                assert_eq!(Some(pairs.len() as u64), row["count"].as_u64());
                assert_eq!(hex, row["sha256"].as_str().expect("a digest"));
            }
            "body" => {
                let (git_dir, tree) = (text_field(row, "git_dir"), text_field(row, "tree"));
                let want = match row.get("r_hex") {
                    Some(hex) => unhex(hex.as_str().expect("hex")),
                    None => row["r"].as_str().expect("a body").as_bytes().to_vec(),
                };
                assert_eq!(body_text(&git_dir, &tree), want, "{row}");
                // Over bytes, where each text is the decoding of its bytes.
                if let (Some(g), Some(t)) = (fsencode(&git_dir), fsencode(&tree)) {
                    if surrogateescape(&g) == git_dir && surrogateescape(&t) == tree {
                        assert_eq!(body(&g, &t), want, "{row}");
                    }
                }
            }
            "writable" => {
                let fs = d1_tree(row);
                let ctx = Ctx {
                    fs: &fs,
                    flavour: Flavour::Posix,
                    cwd: b"/",
                };
                let state = row["state"].as_str().expect("state").as_bytes();
                let got = writable(&ctx, Some(state)).expect("an answer, never a raise");
                assert_eq!(Value::Bool(got), row["r"], "{row}");
            }
            other => panic!("a kind this test reads: {other}"),
        }
        if let Some(id) = row.get("difference") {
            let id = id.as_str().expect("an id");
            assert!(stated.contains_key(id), "{id} is not in the header");
            differing += 1;
        }
        checked += 1;
    }
    assert!(
        stated.is_empty() || differing > 0,
        "the header names a difference no row carries"
    );
    assert_count(FILE, checked, rows.len());
}
