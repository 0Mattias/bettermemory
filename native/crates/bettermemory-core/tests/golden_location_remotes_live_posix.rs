//! Every case of `location_remotes_live_posix.jsonl`, POSIX only: a
//! capture's remotes read live (`location::remotes_live::remotes_live`)
//! and a kept capture's config check (`config_unchanged_live`) over the
//! case's tree in memory (`MemFs`, `githead::MemFs`), the sources and the
//! branch asked through counting closures, against the reference's
//! `read_remotes` and `config_unchanged` with `gitsystem.sources` and
//! `run_git` patched and counted.

#![cfg(unix)]

mod common;

use std::cell::Cell;

use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::git_calls::RunRaised;
use bettermemory_core::gitconfig::legacy::file_stamp;
use bettermemory_core::gitconfig::paths::{code_points, Machine};
use bettermemory_core::gitconfig::remotes::Env;
use bettermemory_core::gitconfig::tree::Branch;
use bettermemory_core::githead;
use bettermemory_core::gitsystem::ask::Declined as AskDeclined;
use bettermemory_core::gitsystem::record::{Natural, Sources};
use bettermemory_core::gitsystem::sources::Fault;
use bettermemory_core::location::capture::Declined;
use bettermemory_core::location::remotes_live::{config_unchanged_live, remotes_live, Given};
use common::parity::Ledger;
use common::{jsonl, text_field};
use serde_json::{json, Map, Value};

const FILE: &str = "location_remotes_live_posix.jsonl";
const ROOT: &str = "/<scratch>";

fn cases() -> Vec<Value> {
    let lines = jsonl(FILE);
    let cases = lines[1..].to_vec();
    assert_eq!(lines[0]["cases"].as_u64(), Some(cases.len() as u64));
    assert!(!cases.is_empty());
    cases
}

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

/// A text as the fixture writes it: `{"t": text}`, or its code points.
fn shown(text: &[u32]) -> Value {
    match text
        .iter()
        .map(|&c| char::from_u32(c))
        .collect::<Option<String>>()
    {
        Some(s) => json!({ "t": s }),
        None => json!({ "t_cps": text }),
    }
}

/// `text.replace(<root>, "<scratch>")`.
fn label(text: &[u32]) -> Value {
    let (root, to) = (cps(ROOT), cps("<scratch>"));
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        if text[i..].starts_with(&root) {
            out.extend_from_slice(&to);
            i += root.len();
        } else {
            out.push(text[i]);
            i += 1;
        }
    }
    shown(&out)
}

/// `@` at the start of a value is the case's directory.
fn at(value: &str) -> String {
    match value.strip_prefix('@') {
        Some(rest) => format!("{ROOT}{rest}"),
        None => value.to_owned(),
    }
}

fn worlds(case: &Value) -> (MemFs, githead::MemFs) {
    let mut fs = MemFs::new(Flavour::Posix);
    let mut refs = githead::MemFs::new(githead::Flavour::Posix);
    fs.insert(ROOT.as_bytes(), Node::Dir);
    fs.insert(format!("{ROOT}/hm").as_bytes(), Node::Dir);
    for (rel, data) in case["f"].as_object().unwrap() {
        let parts: Vec<&str> = rel.split('/').collect();
        for i in 1..parts.len() {
            let dir = parts[..i].join("/");
            fs.insert(format!("{ROOT}/{dir}").as_bytes(), Node::Dir);
            refs.insert(
                format!("{}/{dir}", &ROOT[1..]).as_bytes(),
                githead::fs::Node::Dir,
            );
        }
        let bytes = data.as_str().unwrap().as_bytes().to_vec();
        fs.insert(
            format!("{ROOT}/{rel}").as_bytes(),
            Node::File(bytes.clone()),
        );
        refs.insert(
            format!("{}/{rel}", &ROOT[1..]).as_bytes(),
            githead::fs::Node::File(bytes),
        );
    }
    (fs, refs)
}

fn sources_of(so: &Value) -> Result<Sources, Fault> {
    let Some(so) = so.as_object() else {
        return Err(Fault::Declined(AskDeclined::Raised("PermissionError")));
    };
    let text = |v: &Value| v.as_str().map(|s| cps(&at(s)));
    Ok(Sources {
        own: so["own"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(text)
            .collect(),
        system: text(&so["system"]),
        prefix: text(&so["prefix"]),
        hasconfig: so["hasconfig"].as_bool(),
        legacy: so["legacy"].as_bool(),
        resets: so["resets"].as_bool(),
        compat_differ: None,
        version: so["version"]
            .as_array()
            .map(|v| [0, 1, 2].map(|i| Natural::from_digits(&v[i].to_string()).unwrap())),
    })
}

fn answer(case: &Value) -> Value {
    let (fs, refs) = worlds(case);
    let k = &case["in"];
    let var = |name: &str| {
        k["env"]
            .get(name)
            .and_then(Value::as_str)
            .map(|v| at(v).into_bytes())
    };
    let none = |_: &[u8]| None;
    let machine = Machine {
        flavour: Flavour::Posix,
        home: var("HOME"),
        profile: None,
        user_home: &none,
    };
    let given = Given {
        machine: &machine,
        env: Env {
            git_config_nosystem: var("GIT_CONFIG_NOSYSTEM"),
            ..Env::default()
        },
        cwd: ROOT.as_bytes().to_vec(),
    };
    let (ns, nb) = (Cell::new(0), Cell::new(0));
    let sources = || {
        ns.set(ns.get() + 1);
        sources_of(&k["so"])
    };
    let branch = |gd: &[u32]| {
        assert_eq!(gd, cps(&format!("{ROOT}/repo/.git")));
        nb.set(nb.get() + 1);
        match &k["ab"] {
            Value::Null => Ok(Branch::Elsewhere),
            Value::String(s) if s == "ReadDeadline" => Err(RunRaised::ReadDeadline),
            Value::String(s) => Ok(Branch::Name(s.as_bytes().to_vec())),
            other => panic!("ab {other}"),
        }
    };
    let common_dir = format!("{ROOT}/repo/.git");
    let mut out = Map::new();
    let stamped = case["k"] == "rw";
    if stamped {
        let mut base = text_field(&k["base"], "t");
        if base.first() == Some(&u32::from(b'@')) {
            base.splice(0..1, cps(ROOT));
        }
        let cd = cps(&common_dir);
        match remotes_live(&fs, &refs, &given, &cd, &cd, &base, sources, branch) {
            Ok((remotes, files)) => {
                let list = |l: &[Vec<u32>]| l.iter().map(|t| label(t)).collect::<Vec<_>>();
                out.insert("ky".into(), json!(list(&remotes.keys)));
                out.insert("al".into(), json!(list(&remotes.aliases)));
                out.insert("ot".into(), json!(list(&remotes.others)));
                out.insert("nm".into(), json!(list(&remotes.sources)));
                out.insert(
                    "dc".into(),
                    remotes.declined.as_deref().map_or(Value::Null, label),
                );
                let fl: Vec<Value> = files.iter().map(|(p, _)| label(&code_points(p))).collect();
                out.insert("fl".into(), json!(fl));
            }
            Err(Declined(why)) => {
                out.insert("r".into(), json!(why));
            }
        }
    } else {
        let config = format!("{common_dir}/config").into_bytes();
        let files = vec![(config.clone(), file_stamp(&fs, &config).unwrap())];
        let named: Vec<Vec<u8>> = k["cs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| at(p.as_str().unwrap()).into_bytes())
            .collect();
        match config_unchanged_live(&fs, &given, &named, &files, sources) {
            Ok(same) => out.insert("u".into(), json!(same)),
            Err(Declined(why)) => out.insert("r".into(), json!(why)),
        };
    }
    out.insert("ns".into(), json!(ns.get()));
    out.insert("nb".into(), json!(nb.get()));
    if ns.get() > 0 {
        out.insert("st".into(), json!(stamped));
    }
    Value::Object(out)
}

#[test]
fn location_remotes_live_every_case_in_memory() {
    let cases = cases();
    let ledger = Ledger::new("golden_location_remotes_live_posix", FILE);
    let mut failures = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let got = answer(case);
        if got != case["r"] {
            failures.push(format!("#{i}: native {got} reference {}", case["r"]));
        }
    }
    ledger.settle(cases.len(), &failures);
}
