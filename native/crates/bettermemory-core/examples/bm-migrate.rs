//! `bm-migrate <store file> <keys dir> <state dir> <machine> <now> [--dry-run]
//! [--no-token] [--strict]`: run the membership migration on a store as its
//! owner opens it, and print ONE JSON object: ``report`` (`to_dict`) and
//! ``lines``, or ``error``. `<machine>` is a JSON object: the machine's
//! ``id``, ``facts`` and ``predecessor``. `<now>` is an ISO 8601 time, the run's clock.
//!
//! A tool for `tools/migrate_differential.py`, which hands it a copy: it
//! writes to the store it is given.

#[cfg(unix)]
fn main() {
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::rc::Rc;
    use std::sync::Arc;

    use bettermemory_core::datetime::parse_event_ts;
    use bettermemory_core::gitsystem::record::surrogateescape;
    use bettermemory_core::json;
    use bettermemory_core::live::host::{Environment, Host};
    use bettermemory_core::live::migrate::Switches;
    use bettermemory_core::machine::{MachineFacts, MachineIdentity};
    use bettermemory_core::pyvalue::PyValue;
    use bettermemory_core::store::create::System;
    use bettermemory_core::store::membership_binding::MembershipBinding;
    use bettermemory_core::store::open::open_for_writing_mut;
    use bettermemory_core::unicode::cps;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let [file, keys, state, machine, now, flags @ ..] = &args[..] else {
        eprintln!("usage: bm-migrate <store> <keys dir> <state dir> <machine> <now> [flags]");
        std::process::exit(2);
    };
    let flag = |name: &str| flags.iter().any(|f| f == name);
    let now = parse_event_ts(&cps(now)).expect("an ISO 8601 time");
    let mut provider = System {
        engine_version: "9.0.0".into(),
    };
    let store = open_for_writing_mut(Path::new(file), Path::new(keys), &mut provider)
        .expect("the store opens for its owner");
    let binding = MembershipBinding::new(store, Box::new(provider));
    let host = Host::new(
        Environment::of_process(),
        Some(surrogateescape(Path::new(state).as_os_str().as_bytes())),
        Arc::new(|logger, line| eprintln!("{logger}: {}", json::utf8_text(line))),
    );
    let machine = json::loads(&cps(machine)).expect("the machine as JSON");
    let text = |key: &str| match machine.get(key) {
        Some(PyValue::Str(t)) => Some(t.clone()),
        _ => None,
    };
    let identity = MachineIdentity {
        id: text("id").expect("the machine's id"),
        facts: MachineFacts::from_dict(machine.get("facts").unwrap_or(&PyValue::None))
            .expect("the machine's facts")
            .expect("facts that are an object"),
        predecessor: text("predecessor"),
        minted: false,
        cloned: false,
        facts_updated: false,
        recorded: None,
    };
    let ran = host.migrate(
        binding,
        &identity,
        Switches {
            dry_run: flag("--dry-run"),
            write_token: !flag("--no-token"),
            strict: flag("--strict"),
            now: Rc::new(move || now),
        },
    );
    let out = match ran {
        Ok(report) => vec![
            (PyValue::str("report"), report.to_dict()),
            (
                PyValue::str("lines"),
                PyValue::List(report.lines().into_iter().map(PyValue::Str).collect()),
            ),
        ],
        Err(e) => vec![(PyValue::str("error"), PyValue::str(&format!("{e:?}")))],
    };
    let text = json::dumps(&PyValue::Dict(out), json::DumpOptions::DEFAULT).expect("JSON");
    println!("{}", json::utf8_text(&text));
}

#[cfg(not(unix))]
fn main() {
    eprintln!("bm-migrate: POSIX only");
    std::process::exit(2);
}
