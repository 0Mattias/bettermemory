//! Every row of `location_remotes_live.jsonl`: `gitsystem.Sources` as the
//! remotes' reads take it (`location::remotes_live::remotes_sources` and
//! `release`), checked through what each reader makes of it: the system
//! files, a `%(prefix)/` path, `_spellings`' version test and each
//! release `is_at_least` is asked. A path whose bytes do not spell it
//! declines.

mod common;

use bettermemory_core::fsdata::Flavour;
use bettermemory_core::gitconfig::paths::{code_points, interpolate, Machine};
use bettermemory_core::gitconfig::remotes::{system_configs, Env};
use bettermemory_core::gitconfig::KEEPS_SPACES_SINCE;
use bettermemory_core::gitfile_rule::format::GitFacts;
use bettermemory_core::gitsystem::record::{Natural, Sources};
use bettermemory_core::location::remotes_live::{release, remotes_sources};
use common::parity::Ledger;
use common::{jsonl, text_field};
use serde_json::{json, Value};

const FILE: &str = "location_remotes_live.jsonl";
const RELEASES: [(u32, u32); 5] = [(2, 42), (2, 44), (2, 45), (2, 48), (2, 54)];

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

fn record(row: &Value) -> Sources {
    let text = |v: &Value| v.is_object().then(|| text_field(v, "t"));
    let flag = |name: &str| row["flags"][name].as_bool();
    Sources {
        own: row["own"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| text_field(t, "t"))
            .collect(),
        system: text(&row["system"]),
        prefix: text(&row["prefix"]),
        hasconfig: flag("hasconfig"),
        legacy: flag("legacy"),
        resets: flag("resets"),
        compat_differ: None,
        version: row["version"]
            .as_array()
            .map(|v| [0, 1, 2].map(|i| Natural::from_digits(v[i].as_str().unwrap()).unwrap())),
    }
}

/// The row's fields as the port answers them (only `ok` and `al` where
/// the conversion declines).
fn answer(row: &Value) -> Value {
    let rec = record(row);
    let facts = GitFacts {
        release: release(&rec),
        reads_compat: None,
    };
    let al: Vec<Option<bool>> = RELEASES.iter().map(|&r| facts.is_at_least(r)).collect();
    let Ok(sources) = remotes_sources(Flavour::Posix, &rec) else {
        return json!({ "ok": false, "al": al });
    };
    let listed = |env: &Env| -> Vec<Value> {
        system_configs(env, &sources)
            .iter()
            .map(|p| shown(&code_points(p)))
            .collect()
    };
    let named = Env {
        git_config_system: Some(b"/named".to_vec()),
        ..Env::default()
    };
    let none = |_: &[u8]| None;
    let machine = Machine {
        flavour: Flavour::Posix,
        home: None,
        profile: None,
        user_home: &none,
    };
    let ip = match interpolate(
        &machine,
        b"%(prefix)/etc/gitconfig",
        sources.prefix.as_deref(),
    ) {
        Err(_) => json!("overflow"),
        Ok(None) => Value::Null,
        Ok(Some(p)) => shown(&code_points(&p)),
    };
    json!({
        "ok": true,
        "al": al,
        "sc": listed(&Env::default()),
        "sn": listed(&named),
        "ip": ip,
        "lt": sources.version.map(|(a, b, _)| (a, b) < KEEPS_SPACES_SINCE),
    })
}

#[test]
fn location_remotes_live_every_row() {
    let lines = jsonl(FILE);
    let rows = &lines[1..];
    assert_eq!(lines[0]["cases"].as_u64(), Some(rows.len() as u64));
    assert!(!rows.is_empty());
    let ledger = Ledger::new("golden_location_remotes_live", FILE);
    let mut failures = Vec::new();
    let mut declined = 0;
    for (i, row) in rows.iter().enumerate() {
        let got = answer(row);
        let want: serde_json::Map<String, Value> = got
            .as_object()
            .unwrap()
            .keys()
            .map(|k| (k.clone(), row[k].clone()))
            .collect();
        if got != Value::Object(want) {
            failures.push(format!("#{i}: native {got} reference {row}"));
        }
        declined += usize::from(row["ok"] == false);
    }
    assert!(declined > 0, "no row declines");
    ledger.settle(rows.len(), &failures);
}
