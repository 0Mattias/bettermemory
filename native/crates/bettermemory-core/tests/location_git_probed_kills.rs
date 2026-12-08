//! `location_git::probed_binding`, the closure `location_discovery::discover`
//! takes, answers every `probed` query of `githead_discovery.jsonl` (POSIX
//! only) as the fixture's reference does, over the case's tree in memory.
//! A binding that drops the device, swaps the environment or starts from
//! another folder fails a query.

#![cfg(unix)]

mod common;

use bettermemory_core::fsdata::{Flavour, Fs};
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::location_git::probed_binding;
use common::githead_discovery::{env_of, failure, replaced, unspelled, world, MEM_ROOT};
use common::jsonl;
use serde_json::{json, Value};

fn b(data: &[u8]) -> String {
    if data
        .iter()
        .all(|&c| (0x20..0x7f).contains(&c) && c != b'\\')
    {
        return format!("={}", std::str::from_utf8(data).expect("ASCII"));
    }
    common::hex(data)
}

fn under(path: &[u8], root: &str) -> bool {
    let root = root.as_bytes();
    path == root || (path.starts_with(root) && path.get(root.len()) == Some(&b'/'))
}

#[test]
fn the_binding_answers_every_probed_query() {
    let lines = jsonl("githead_discovery.jsonl");
    let root = MEM_ROOT;
    let mut checked = 0;
    for (i, case) in lines[1..].iter().enumerate() {
        let fs = world(case);
        let env = env_of(case, root);
        let ctx = Ctx {
            fs: &fs,
            flavour: Flavour::Posix,
            cwd: root.as_bytes(),
        };
        for q in case["q"].as_array().unwrap() {
            let query = unspelled(q["p"].as_str().unwrap());
            let Some(raw) = query.strip_prefix(b"P:") else {
                continue;
            };
            let args: Vec<Vec<u8>> = raw
                .split(|&c| c == b'|')
                .map(|a| replaced(a, b"<root>", root.as_bytes()))
                .collect();
            let flags: &[u8] = args.get(1).map_or(b"", Vec::as_slice);
            let device = match flags {
                b"d" => Some(fs.stat(&args[0]).unwrap().dev.unwrap()),
                b"0" => Some(0),
                _ => None,
            };
            let mut seen = Vec::new();
            let mut past = false;
            let mut shown = serde_json::Map::new();
            match probed_binding(&ctx, &env)(&args[0], device) {
                Err(e) => {
                    shown.insert("e".into(), failure(e));
                }
                Ok(walk) => {
                    for d in walk {
                        match d {
                            Ok(d) if under(&d, root) => {
                                seen.push(json!(b(&replaced(&d, root.as_bytes(), b"<scratch>"))));
                            }
                            Ok(_) => past = true,
                            Err(e) => {
                                shown.insert("e".into(), failure(e));
                                break;
                            }
                        }
                    }
                }
            }
            shown.insert("y".into(), json!(seen));
            shown.insert("past".into(), json!(past));
            assert_eq!(Value::Object(shown), q["v"], "#{i}: {}", q["p"]);
            checked += 1;
        }
    }
    assert!(checked > 0, "no probed query");
}
