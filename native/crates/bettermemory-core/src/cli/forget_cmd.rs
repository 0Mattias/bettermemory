//! `bettermemory sync forget ID...` and `sync prune --older-than DAYS`: a
//! forget that every paired device hears of.
//!
//! The Python build cannot sign one, so in a paired store it hands its own
//! forgets and prunes here (`native_program.py`), with `--json`, the store it
//! has open and where that store's keys are. By hand both go to the store the
//! owner's settings choose, as `sync now` does. In a store that is not paired
//! they do what the Python build does itself.

use std::path::PathBuf;

use super::sync_cmd::{
    counted, ended, failed, memories, open, open_at, words, BROKE_OFF, DONE, NOT_SO,
};
use crate::argparse::Outcome;
use crate::json;
use crate::pyvalue::{PyStr, PyValue};
use crate::store::forget::Residue;
use crate::store::key_directory::os_path;
use crate::store::over_ssh::Opened;
use crate::store::prune::Pruned;
use crate::store::writers::RecordWriteError;
use crate::unicode;

const USAGE: &str = "\
usage: bettermemory sync forget ID...
       bettermemory sync prune --older-than DAYS [--dry-run]
";

/// What both can be given beside their own words.
#[derive(Default)]
struct Asked {
    ids: Vec<String>,
    older_than: Option<u32>,
    dry_run: bool,
    missing_ok: bool,
    /// The row of the log the one memory was read at, by its MAC.
    read_at: Option<String>,
    json: bool,
    session: Option<String>,
    place: Option<(PathBuf, PathBuf)>,
}

/// None for words that are not how it is asked.
fn asked(argv: &[PyStr]) -> Option<Asked> {
    let mut out = Asked::default();
    let (mut store, mut keys) = (None, None);
    let mut plain = words(argv).into_iter().zip(argv);
    while let Some((word, _)) = plain.next() {
        match word.as_str() {
            "--json" => out.json = true,
            "--dry-run" => out.dry_run = true,
            "--missing-ok" => out.missing_ok = true,
            "--older-than" => out.older_than = Some(plain.next()?.0.parse().ok()?),
            "--read-at" => out.read_at = Some(plain.next()?.0),
            "--session" => out.session = Some(plain.next()?.0),
            "--store" => store = Some(os_path(plain.next()?.1).ok()?),
            "--keys" => keys = Some(os_path(plain.next()?.1).ok()?),
            word if word.is_empty() || word.starts_with('-') => return None,
            _ => out.ids.push(word),
        }
    }
    out.place = match (store, keys) {
        (Some(store), Some(keys)) => Some((store, keys)),
        (None, None) => None,
        _ => return None,
    };
    Some(out)
}

/// Do `work` on the store that is asked for, and end as `asked` wants it said.
fn on_the_store<T>(
    asked: &Asked,
    version: &str,
    work: impl FnOnce(&mut Opened) -> Result<T, RecordWriteError>,
    in_json: impl FnOnce(&T) -> Vec<(&'static str, PyValue)>,
    told: impl FnOnce(&T) -> String,
    is_through: impl FnOnce(&T) -> bool,
) -> Outcome {
    let mut logged = String::new();
    let store = match &asked.place {
        Some((path, keys)) => open_at(path, keys, version),
        None => open(version, &mut logged),
    };
    let done = match store {
        Ok(mut store) => work(&mut store).map_err(|e| (BROKE_OFF, e.class(), said(&e))),
        Err(no) => Err((no.code, "NotOpened".to_owned(), no.why)),
    };
    match done {
        Ok(done) => {
            let said = match asked.json {
                true => line(in_json(&done)),
                false => told(&done),
            };
            let code = if is_through(&done) { DONE } else { BROKE_OFF };
            ended(code, &said, &logged)
        }
        Err((code, class, why)) if asked.json => {
            let refused = [("refused", class), ("why", why)];
            let refused = refused.map(|(name, text)| (name, PyValue::str(&text)));
            ended(code, &line(refused.into()), &logged)
        }
        Err((code, _, why)) => ended(code, "", &format!("{logged}bettermemory: {why}\n")),
    }
}

fn said(e: &RecordWriteError) -> String {
    match e {
        RecordWriteError::Raised { class, message } => {
            let message = unicode::to_string(message).unwrap_or_default();
            match *class {
                "NotFoundError" => format!("there is no memory {message}"),
                _ => message,
            }
        }
        e => e.to_string(),
    }
}

/// One line of JSON.
fn line(fields: Vec<(&'static str, PyValue)>) -> String {
    let fields = fields.into_iter().map(|(name, v)| (PyValue::str(name), v));
    let text = json::canonical_payload(&PyValue::Dict(fields.collect()));
    text.unwrap_or_default() + "\n"
}

fn strings<'a>(all: impl IntoIterator<Item = &'a String>) -> PyValue {
    PyValue::List(all.into_iter().map(|one| PyValue::str(one)).collect())
}

/// Said where another program kept the store's files from being cleared.
const NOT_CLEARED: &str = "\
Another program is reading this store, so some of what was forgotten is still
in its files. The next forget or sync clears it.
";

/// What kept the store's files from being cleared, but another program.
fn failed_to_clear(residue: &Residue) -> PyValue {
    match residue {
        Residue::Failed(why) => PyValue::str(why),
        _ => PyValue::None,
    }
}

fn not_cleared(residue: &Residue) -> String {
    match residue {
        Residue::Cleared => String::new(),
        Residue::Failed(why) => format!(
            "The store's file could not be cleared of what was forgotten ({why}), so some of it \
             is still there. The next forget or sync tries again.\n"
        ),
        Residue::Pending | Residue::Held => NOT_CLEARED.to_owned(),
    }
}

/// `sync forget` with `argv` after it.
pub(super) fn forget(argv: &[PyStr], version: &str) -> Outcome {
    let Some(asked) = asked(argv) else {
        return ended(NOT_SO, "", USAGE);
    };
    let too_many = asked.read_at.is_some() && (asked.ids.len() != 1 || asked.missing_ok);
    if asked.ids.is_empty() || asked.dry_run || asked.older_than.is_some() || too_many {
        return ended(NOT_SO, "", USAGE);
    }
    on_the_store(
        &asked,
        version,
        |store| {
            let session = asked.session.as_deref();
            let done = match &asked.read_at {
                Some(at) => store.forget_read_at(&asked.ids[0], at, session)?,
                None => store.forget(&asked.ids, asked.missing_ok, session)?,
            };
            Ok((done, store.has_others()))
        },
        |(done, _)| {
            vec![
                ("cleared", PyValue::Bool(done.residue.cleared())),
                ("failed", failed_to_clear(&done.residue)),
                ("forgotten", strings(&done.ids)),
                ("rows", PyValue::int(done.rows as i128)),
                ("unlinked", strings(&done.unlinked)),
            ]
        },
        |(done, has_others)| {
            let mut out = format!("{} forgotten for good.\n", memories(done.ids.len()));
            if *has_others {
                let them = if done.ids.len() == 1 { "it" } else { "them" };
                out.push_str(&format!(
                    "Your other devices forget {them} when they sync next.\n"
                ));
            }
            out.push_str(&not_cleared(&done.residue));
            out
        },
        |_| true,
    )
}

/// `sync prune` with `argv` after it.
pub(super) fn prune(argv: &[PyStr], version: &str) -> Outcome {
    let Some(asked) = asked(argv) else {
        return ended(NOT_SO, "", USAGE);
    };
    let days = match asked.older_than {
        Some(days) if asked.ids.is_empty() && !asked.missing_ok && asked.read_at.is_none() => days,
        _ => return ended(NOT_SO, "", USAGE),
    };
    if days == 0 {
        return failed(NOT_SO, "--older-than takes a number of days, 1 or more");
    }
    on_the_store(
        &asked,
        version,
        |store| store.prune(days, asked.dry_run, asked.session.as_deref()),
        |done| {
            vec![
                ("beside", strings(&done.beside)),
                ("cleared", PyValue::Bool(done.residue.cleared())),
                ("failed", failed_to_clear(&done.residue)),
                ("forgotten", strings(&done.ids)),
                (
                    "stopped",
                    done.stopped
                        .as_ref()
                        .map_or(PyValue::None, |why| PyValue::str(why)),
                ),
                ("unheard", strings(&done.unheard)),
                ("apart", strings(&done.apart)),
                ("waits_for", strings(&done.waits_for)),
            ]
        },
        |done| told_of_prune(done, days, asked.dry_run),
        |done| done.stopped.is_none(),
    )
}

fn told_of_prune(done: &Pruned, days: u32, dry_run: bool) -> String {
    let ago = format!(
        "removed more than {} ago",
        counted(days as usize, "day", "days")
    );
    let kept = done.unheard.len() + done.beside.len();
    let mut out = match (done.ids.len(), kept) {
        (0, 0) => format!("No memory was {ago}.\n"),
        (0, _) => String::new(),
        (n, _) if dry_run => format!("Would forget {} for good, {ago}:\n", memories(n)),
        (n, _) => format!("{} forgotten for good, {ago}:\n", memories(n)),
    };
    for id in &done.ids {
        out.push_str(&format!("  {id}\n"));
    }
    if !done.unheard.is_empty() {
        let devices: Vec<&str> = done.waits_for.iter().map(String::as_str).collect();
        out.push_str(&format!(
            "{} {ago} {}, since not every device has heard of that from this one: {}. Sync with \
             each of them from here, and prune again, or prune on a device that syncs with all \
             of them.\n",
            memories(done.unheard.len()),
            if done.unheard.len() == 1 {
                "stays"
            } else {
                "stay"
            },
            devices.join(", ")
        ));
        for name in &done.apart {
            out.push_str(&format!(
                "The last sync with {name} left the two apart, and until one does not, nothing \
                 removed since counts as heard there. A sync with it says which memories it \
                 could not bring over, and why.\n"
            ));
        }
    }
    if !done.beside.is_empty() {
        out.push_str(&format!(
            "{} {ago} {}, since forgetting {} would also take the other side of a conflict \
             between your devices, which was not removed.\n",
            memories(done.beside.len()),
            if done.beside.len() == 1 {
                "stays"
            } else {
                "stay"
            },
            if done.beside.len() == 1 { "it" } else { "them" }
        ));
    }
    if let Some(why) = &done.stopped {
        out.push_str(&format!(
            "It stopped before it was through: {why}. Run it again for the rest.\n"
        ));
    }
    out.push_str(&not_cleared(&done.residue));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unicode::cps;

    fn of(words: &[&str]) -> Option<Asked> {
        asked(&words.iter().map(|word| cps(word)).collect::<Vec<_>>())
    }

    #[test]
    fn what_is_not_known_is_not_passed_over() {
        for words in [
            &["--forse", "A"][..],
            &["-n"],
            &["--older-than"],
            &["--older-than", "-1"],
            &["--older-than", "x"],
            &["--store", "/a", "A"],
            &["--keys", "/a", "A"],
            &["", "A"],
        ] {
            assert!(of(words).is_none(), "{words:?}");
        }
        let asked = of(&["A", "--store", "/s", "B", "--keys", "/k", "--json"]).expect("asked");
        assert_eq!(asked.ids, ["A", "B"]);
        assert_eq!(asked.place, Some(("/s".into(), "/k".into())));
        assert!(asked.json && !asked.missing_ok && !asked.dry_run);
    }
}
