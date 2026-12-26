//! Which project a memory is in, once it went to another device.

mod common;

use bettermemory_core::json::canonical_payload;
use bettermemory_core::membership_records::records::{Checkout, View};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::exchange::{run, Allowed, Lend, Part, Report};
use bettermemory_core::store::open::WritableStore;
use bettermemory_core::store::projects::{describe, Here};
use bettermemory_core::unicode::cps;
use common::brake::{against, all, ask, meet, BRAKE};
use common::owner::{line, owner};
use common::paired::{m, provider, unpaired, Paired, AT};
use serde_json::{json, Value};

const REMOTE: &str = "example.test/a/kettle";

fn commit(n: u64) -> String {
    format!("{n:02x}").repeat(20)
}

trait Projects {
    fn project(&mut self, id: &str, name: &str, more: &Value);
    fn shows(&mut self, id: &str, commits: &[u64], remotes: &[&str]);
    fn home(&mut self, n: u64, project: &str);
    fn is_in(&self, n: u64) -> (String, String);
    fn known(&self) -> Vec<String>;
    fn splits_off(&mut self, id: &str);
}

impl Projects for Paired {
    fn project(&mut self, id: &str, name: &str, more: &Value) {
        let mut row = json!({"id": id, "name": name, "merged_into": null, "provisional": null,
            "parent": null, "tenant": null, "folder": 0, "boundary": 0, "minted": AT});
        for (key, value) in more.as_object().expect("fields") {
            row[key] = value.clone();
        }
        self.put("project", &row);
    }
    fn shows(&mut self, id: &str, commits: &[u64], remotes: &[&str]) {
        for n in commits {
            self.put(
                "project_witness",
                &json!({"project": id, "commit_id": commit(*n), "arrival": n,
                    "source": "sighting", "fingerprint": null}),
            );
        }
        for key in remotes {
            self.put("project_remote", &json!({"project": id, "remote_key": key}));
        }
    }
    fn home(&mut self, n: u64, project: &str) {
        self.put(
            "home",
            &json!({"record_id": m(n), "kind": "memory", "project": project, "checkout": null,
                "rule": "x", "decided": AT}),
        );
    }
    /// The id and the name of its project here.
    fn is_in(&self, n: u64) -> (String, String) {
        let of = |column: &str| {
            let sql = format!(
                "SELECT coalesce({column}, homes.project) FROM homes \
                 LEFT JOIN projects ON projects.id = homes.project WHERE record_id = '{}'",
                m(n)
            );
            self.texts(&sql).concat()
        };
        (of("projects.id"), of("projects.name"))
    }
    /// What the log says of one that `project new` made.
    fn splits_off(&mut self, id: &str) {
        let of = |what: &str| PyValue::str(what);
        let minted = [("project", id), ("reason", "declared_split")];
        let minted = minted.map(|(key, value)| (of(key), of(value)));
        self.store
            .record_membership(&mut provider(), &cps("project_minted"), &minted, None)
            .expect("recorded");
    }
    /// The projects it has, by name.
    fn known(&self) -> Vec<String> {
        self.texts("SELECT name FROM projects WHERE merged_into IS NULL ORDER BY name, id")
    }
}

/// `caller` calls the other, and both come to hold the same memories, each in
/// a project or none.
fn sync(d: &mut [Paired], caller: usize, other: usize) -> [Report; 2] {
    let ends = meet(d, caller, other, AT, &Allowed::default());
    for end in &ends {
        assert!(end.same && end.cleared, "{end:?}");
        assert!(end.no_project.is_empty(), "{:?}", end.no_project);
    }
    d[caller].sound();
    d[other].sound();
    ends
}

fn pair(id: &str, name: &str) -> (String, String) {
    (id.to_owned(), name.to_owned())
}

/// The same repository on two devices is one project, whoever calls, and one
/// that is for every project stays so.
#[test]
fn the_same_repository_is_the_same_project() {
    for caller in [0, 1] {
        let mut d = owner(&format!("sp-same-{caller}"), 2);
        for (n, id) in [(0, "P005"), (1, "P002")] {
            d[n].project(id, &format!("kettle {n}"), &json!({}));
            d[n].shows(id, &[1, 2 + n as u64], &[REMOTE]);
        }
        d[0].write(1, "the kettle");
        d[0].home(1, "P005");
        d[1].write(2, "the ladder");
        d[1].home(2, "P002");
        d[1].write(3, "for all");
        d[1].home(3, "global");
        d[0].write(4, "in none");
        d[0].write(5, "in none either");
        sync(&mut d, caller, 1 - caller);
        assert_eq!(d[1].is_in(1), pair("P002", "kettle 1"));
        assert_eq!(d[0].is_in(2), pair("P005", "kettle 0"));
        assert_eq!(d[0].is_in(3), pair("global", "global"));
        // Not for every project, as it would be with no home at all.
        assert_eq!(d[0].is_in(4), pair("", ""));
        assert_eq!(d[1].is_in(4).1, "unknown, from d0");
        assert_eq!(d[1].is_in(4), d[1].is_in(5));
        assert_eq!([d[0].known().len(), d[1].known().len()], [1, 2]);
        assert_eq!(d[0].texts("SELECT id FROM proposals"), Vec::<String>::new());
    }
}

/// A project the other device has not is made there once, with its parent,
/// and found again when it shows other commits by then, or nothing at all. Two of one name that show nothing stay two.
#[test]
fn a_project_is_found_again() {
    let mut d = owner("sp-again", 2);
    d[0].project("P001", "work", &json!({}));
    d[0].project("P002", "notes", &json!({"folder": 1}));
    d[0].project("P003", "notes", &json!({"folder": 1}));
    d[0].project("P004", "kettle", &json!({"parent": "P001"}));
    d[0].shows("P004", &[1], &[]);
    for (n, id) in [(1, "P002"), (2, "P003"), (3, "P004")] {
        d[0].write(n, &format!("text {n}"));
        d[0].home(n, id);
    }
    sync(&mut d, 0, 1);
    assert_eq!(d[1].known(), ["kettle", "notes", "notes", "work"]);
    let first = [1, 2, 3].map(|n| d[1].is_in(n));
    assert_ne!(first[0], first[1]);
    let of = "SELECT b.name FROM projects a JOIN projects b ON a.parent = b.id";
    assert_eq!(d[1].texts(of), ["work"]);
    d[0].shows("P004", &[7, 8], &[REMOTE]);
    for (n, id) in [(4, "P002"), (5, "P003"), (6, "P004")] {
        d[0].write(n, &format!("text {n}"));
        d[0].home(n, id);
    }
    sync(&mut d, 1, 0);
    assert_eq!([4, 5, 6].map(|n| d[1].is_in(n)), first);
    // And back: what is written there is in the project it came from.
    let kettle = first[2].0.clone();
    d[1].write(7, "text 7");
    d[1].home(7, &kettle);
    sync(&mut d, 1, 0);
    assert_eq!(d[0].is_in(7), pair("P004", "kettle"));
    assert_eq!([d[0].known().len(), d[1].known().len()], [4, 4]);
}

/// Through one device or another, it is one project on the third.
#[test]
fn a_project_is_one_by_every_way() {
    let mut d = owner("sp-ways", 3);
    d[0].project("P009", "notes", &json!({"folder": 1}));
    for n in 1..=2 {
        d[0].write(n, &format!("text {n}"));
        d[0].home(n, "P009");
    }
    sync(&mut d, 0, 1);
    sync(&mut d, 1, 2);
    d[0].write(3, "text 3");
    d[0].home(3, "P009");
    sync(&mut d, 0, 2);
    let here = d[1].is_in(1).0;
    d[1].write(4, "text 4");
    d[1].home(4, &here);
    sync(&mut d, 1, 2);
    sync(&mut d, 2, 0);
    let there = [1, 2, 3, 4].map(|n| d[2].is_in(n));
    assert!(there.iter().all(|one| *one == there[0]), "{there:?}");
    assert_eq!(d[0].is_in(4), pair("P009", "notes"));
    assert_eq!([0, 1, 2].map(|n| d[n].known().len()), [1, 1, 1]);
}

/// A fork the owner keeps apart shows the commit and the remote of what it was
/// forked from. That is the same project on the other device, and it is not.
#[test]
fn two_kept_apart_are_never_made_one() {
    for (n, first) in [[1, 2], [2, 1]].iter().enumerate() {
        let mut d = owner(&format!("sp-fork-{n}"), 2);
        d[0].project("P001", "kettle", &json!({}));
        d[0].shows("P001", &[1], &[REMOTE]);
        d[0].project("P002", "fork", &json!({}));
        d[0].splits_off("P002");
        d[0].shows("P002", &[1], &["example.test/me/kettle", REMOTE]);
        d[1].project("P001", "kettle", &json!({}));
        d[1].shows("P001", &[1], &[REMOTE]);
        d[1].write(3, "text 3");
        d[1].home(3, "P001");
        for id in first {
            d[0].write(*id, &format!("text {id}"));
            d[0].home(*id, &format!("P00{id}"));
            sync(&mut d, 0, 1);
        }
        let homes = [1, 2, 3].map(|n| d[1].is_in(n).0);
        assert_eq!([&homes[0], &homes[2]], ["P001", "P001"]);
        assert_ne!(homes[1], "P001");
        // Nor does what is written here go to the fork there.
        assert_ne!(d[0].is_in(3).0, "P002");
    }
}

/// A repository with no commit shows nothing. Once it does, the project that
/// was made for it on the other device shows that as well, so a clone there is
/// found to be of it.
#[test]
fn a_project_shows_later_what_it_did_not_at_first() {
    let mut d = owner("sp-later", 3);
    d[0].project("P001", "kettle", &json!({}));
    d[0].write(1, "text 1");
    d[0].home(1, "P001");
    sync(&mut d, 0, 1);
    let shown = "SELECT commit_id FROM project_witnesses \
                 UNION ALL SELECT remote_key FROM project_remotes";
    assert_eq!(d[1].texts(shown), Vec::<String>::new());
    d[0].shows("P001", &[1], &[REMOTE]);
    d[0].write(2, "text 2");
    d[0].home(2, "P001");
    sync(&mut d, 0, 1);
    assert_eq!(d[1].texts(shown), [commit(1), REMOTE.to_owned()]);
    assert_eq!(d[1].is_in(2), d[1].is_in(1));
    // The third has cloned it meanwhile.
    d[2].project("P007", "kettle here", &json!({}));
    d[2].shows("P007", &[1], &[REMOTE]);
    sync(&mut d, 1, 2);
    assert_eq!([1, 2].map(|n| d[2].is_in(n).0), ["P007", "P007"]);
    // One commit alone is no proof, but the project shows it already.
    assert_eq!([0, 1, 2].map(|n| d[n].known().len()), [1, 1, 1]);
}

/// So is one with a file of its own, as `project init --new` writes it, and a
/// third device is not told otherwise by the second. Where the other has the
/// fork's file as well, that says which one it is.
#[test]
fn a_fork_with_a_file_of_its_own_is_apart() {
    let mut d = owner("sp-fork-file", 4);
    let fork = |d: &mut Paired, id: &str| {
        d.project(id, "fork", &json!({}));
        d.splits_off(id);
        d.shows(id, &[1], &[REMOTE]);
        d.put(
            "project_file",
            &json!({"file_id": "bmp_F", "project": id, "evidence": "x"}),
        );
    };
    let kettle = |d: &mut Paired, id: &str| {
        d.project(id, "kettle", &json!({}));
        d.shows(id, &[1], &[REMOTE]);
    };
    kettle(&mut d[0], "P001");
    fork(&mut d[0], "P002");
    kettle(&mut d[2], "P003");
    kettle(&mut d[3], "P004");
    fork(&mut d[3], "P005");
    d[0].write(1, "of the fork");
    d[0].home(1, "P002");
    d[2].write(2, "of the kettle");
    d[2].home(2, "P003");
    sync(&mut d, 0, 1);
    sync(&mut d, 2, 1);
    assert_eq!([1, 2].map(|n| d[1].is_in(n).1), ["fork", "kettle"]);
    sync(&mut d, 1, 0);
    assert_ne!(d[0].is_in(2).0, "P002");
    sync(&mut d, 0, 2);
    assert_ne!(d[2].is_in(1).0, "P003");
    sync(&mut d, 0, 3);
    assert_eq!(d[3].is_in(1).0, "P005");
}

fn writes_in(d: &mut Paired, n: u64, project: &str) {
    d.write(n, &format!("text {n}"));
    d.home(n, project);
}

/// A release candidate could wall a project off, so that a store has the same
/// repository twice, in a wall and out of it. Nothing reads the wall any more,
/// and the two stay two, on whichever side of an exchange the store is.
#[test]
fn what_was_walled_off_is_not_the_one_outside() {
    for caller in [0, 1] {
        let mut d = owner(&format!("sp-former-{caller}"), 2);
        d[0].project("P001", "kettle", &json!({}));
        d[0].shows("P001", &[1], &[REMOTE]);
        writes_in(&mut d[0], 1, "P001");
        let wall = json!({"boundary": 1, "tenant": "P002"});
        d[1].project("P002", "kettle inside", &wall);
        d[1].shows("P002", &[1], &[REMOTE]);
        writes_in(&mut d[1], 2, "P002");
        for n in [3, 4] {
            sync(&mut d, caller, 1 - caller);
            assert_eq!(d[0].is_in(2).1, "kettle inside");
            assert_eq!(d[1].is_in(1).1, "kettle");
            assert_ne!(d[1].is_in(1).0, "P002");
            assert_eq!(d[0].is_in(1).0, "P001");
            writes_in(&mut d[1], n, "P002");
        }
    }
}

/// The owner split a fork off here. The project it was forked from comes from
/// another device, and is not the fork, where it is here as well or not.
#[test]
fn what_was_split_off_here_is_not_what_it_was_forked_from() {
    for has_both in [false, true] {
        for is_first in [false, true] {
            let mut d = owner(&format!("sp-fork-here-{has_both}-{is_first}"), 2);
            for one in d.iter_mut().take(if has_both { 2 } else { 1 }) {
                one.project("P001", "kettle", &json!({}));
                one.shows("P001", &[1], &[REMOTE]);
            }
            d[1].project("P005", "fork", &json!({}));
            d[1].shows("P005", &[1], &[REMOTE]);
            d[1].splits_off("P005");
            let own = if has_both { "P001" } else { "P005" };
            if is_first {
                writes_in(&mut d[1], 2, own);
                sync(&mut d, 0, 1);
            }
            writes_in(&mut d[0], 1, "P001");
            sync(&mut d, 0, 1);
            if has_both {
                assert_eq!(d[1].is_in(1), pair("P001", "kettle"));
            } else {
                assert_eq!(d[1].is_in(1).1, "kettle");
                assert_ne!(d[1].is_in(1).0, "P005");
            }
        }
    }
}

/// A device says that its empty project is the empty one of another, and then
/// what it shows. That is not kept as what the other's shows.
#[test]
fn no_device_says_what_another_s_project_shows() {
    let mut d = owner("sp-bait-other", 4);
    d[1].project("P001", "notes", &json!({"folder": 1}));
    d[1].write(1, "text 1");
    d[1].home(1, "P001");
    sync(&mut d, 1, 0);
    let sent = describe(d[1].store.connection(), d[1].key.public(), &[m(1)], false);
    let sent = canonical_payload(&sent.expect("described").projects).expect("json");
    let sent: Value = serde_json::from_str(&sent).expect("json");
    let name = sent[0]["known"][0].clone();
    d[2].project("P001", "other", &json!({}));
    d[2].put(
        "project_file",
        &json!({"file_id": name, "project": "P001", "evidence": "x"}),
    );
    for n in [2, 3] {
        d[2].write(n, &format!("text {n}"));
        d[2].home(n, "P001");
        sync(&mut d, 2, 0);
        d[2].shows("P001", &[7], &[REMOTE]);
    }
    d[3].project("P001", "kettle", &json!({}));
    d[3].shows("P001", &[7], &[REMOTE]);
    d[3].write(4, "text 4");
    d[3].home(4, "P001");
    sync(&mut d, 3, 0);
    assert_eq!(d[0].is_in(4).1, "kettle");
    assert_ne!(d[3].is_in(1).0, "P001");
}

/// A row that names a project which is not there stops no exchange.
#[test]
fn a_project_in_one_that_is_gone_is_sent() {
    let odd = [
        json!({"parent": "P999"}),
        json!({"parent": "global"}),
        json!({"parent": ""}),
        json!({"parent": "P001"}),
        json!({"parent": "P002"}),
        // As a release candidate stored one that it walled off.
        json!({"boundary": 1, "tenant": "P001", "parent": "P999"}),
    ];
    for (n, more) in odd.iter().enumerate() {
        let mut d = owner(&format!("sp-odd-{n}"), 2);
        d[0].project("P001", "app", more);
        d[0].shows("P001", &[1], &[REMOTE]);
        d[0].project("P002", "in it", &json!({"parent": "P001"}));
        for (n, id) in [(1, "P001"), (2, "P002")] {
            d[0].write(n, &format!("text {n}"));
            d[0].home(n, id);
        }
        sync(&mut d, 0, 1);
        assert_eq!([1, 2].map(|n| d[1].is_in(n).1), ["app", "in it"], "{more}");
    }
}

/// What another device says that a folder of this one shows is not kept, so it
/// does not draw what a third device has of that to the folder.
#[test]
fn no_device_says_what_a_project_made_here_shows() {
    let mut d = owner("sp-bait", 3);
    d[0].project("P001", "notes", &json!({"folder": 1}));
    d[0].write(1, "text 1");
    d[0].home(1, "P001");
    sync(&mut d, 0, 2);
    let there = d[2].is_in(1).0;
    d[2].shows(&there, &[7], &[REMOTE]);
    for n in [2, 3] {
        d[2].write(n, &format!("text {n}"));
        d[2].home(n, &there);
        sync(&mut d, 2, 0);
        assert_eq!(d[0].is_in(n).0, "P001");
    }
    d[1].project("P001", "kettle", &json!({}));
    d[1].shows("P001", &[7], &[REMOTE]);
    d[1].write(4, "text 4");
    d[1].home(4, "P001");
    sync(&mut d, 1, 0);
    assert_eq!(d[0].is_in(4).1, "kettle");
}

/// Three clones of one repository, of which two have no commit in common when
/// they meet. That question makes nothing on the third.
#[test]
fn an_open_question_splits_nothing_elsewhere() {
    let mut d = owner("sp-cascade", 3);
    for (n, commits) in [vec![1], vec![2], vec![1, 2]].iter().enumerate() {
        d[n].project("P001", &format!("kettle {n}"), &json!({}));
        d[n].shows("P001", commits, &[REMOTE]);
    }
    for n in [0, 1] {
        d[n].write(n as u64 + 1, &format!("text {n}"));
        d[n].home(n as u64 + 1, "P001");
    }
    sync(&mut d, 0, 1);
    sync(&mut d, 1, 2);
    assert_eq!([1, 2].map(|n| d[2].is_in(n).0), ["P001", "P001"]);
    assert_eq!(d[2].known().len(), 1);
}

/// What another device writes in a project that was merged here since comes
/// back to the one it was merged into.
#[test]
fn a_merged_project_is_found_from_the_one_it_was_elsewhere() {
    for shown in [&[][..], &[1][..]] {
        let mut d = owner(&format!("sp-merged-back-{}", shown.len()), 2);
        for (n, id) in [(1, "P001"), (2, "P002")] {
            d[0].project(id, &format!("notes {n}"), &json!({}));
            d[0].write(n, &format!("text {n}"));
            d[0].home(n, id);
        }
        d[0].shows("P002", shown, &[]);
        sync(&mut d, 0, 1);
        let other = d[1].is_in(2).0;
        d[0].project("P002", "notes 2", &json!({"merged_into": "P001"}));
        d[0].write(3, "text 3");
        d[0].home(3, "P001");
        sync(&mut d, 0, 1);
        d[1].write(4, "text 4");
        d[1].home(4, &other);
        sync(&mut d, 1, 0);
        assert_eq!(d[0].is_in(4).0, "P001");
        assert_eq!(d[0].known().len(), 1);
    }
}

/// Two projects one device made one are one from then on for what comes, and
/// what was in the other project before stays there.
#[test]
fn projects_that_were_merged_are_known_by_both_names() {
    let mut d = owner("sp-merged", 2);
    for (n, id) in [(1, "P001"), (2, "P002")] {
        d[0].project(id, &format!("notes {n}"), &json!({}));
        d[0].write(n, &format!("text {n}"));
        d[0].home(n, id);
    }
    sync(&mut d, 0, 1);
    d[0].project("P002", "notes 2", &json!({"merged_into": "P001"}));
    d[0].write(3, "text 3");
    d[0].home(3, "P002");
    sync(&mut d, 0, 1);
    assert_eq!(d[1].is_in(3), d[1].is_in(1));
    assert_ne!(d[1].is_in(2), d[1].is_in(1));
}

/// The names `d` keeps its project `id` by, that begin so.
fn names(d: &Paired, id: &str, begins: &str) -> Vec<String> {
    let of = format!("project = '{id}' AND file_id LIKE '{begins}%'");
    d.texts(&format!(
        "SELECT file_id FROM project_files WHERE {of} ORDER BY 1"
    ))
}

/// A device says that a project of its own is one that another device has.
/// What that device's project shows counts for more, and its own word most.
#[test]
fn no_device_speaks_for_the_project_of_another() {
    for knows_it in [false, true] {
        let mut d = owner(&format!("sp-claims-{knows_it}"), 3);
        for n in [0, 1] {
            d[n].project("P001", &format!("work {n}"), &json!({}));
            // What follows a `?` can be a key, and does not travel.
            d[n].shows("P001", &[1, 2], &[REMOTE, "example.test/a?token=k"]);
        }
        d[0].write(1, "a plan");
        d[0].home(1, "P001");
        d[2].project("P001", "another", &json!({}));
        d[2].write(9, "bait");
        d[2].home(9, "P001");
        // The name a device hears that gets the memory.
        let said = describe(d[0].store.connection(), d[0].key.public(), &[m(1)], false);
        let said = canonical_payload(&said.expect("said").projects).expect("json");
        let said: Value = serde_json::from_str(&said).expect("json");
        let name = said[0]["known"][0].as_str().expect("a name").to_owned();
        assert_eq!(name.len(), 5 + 64 + 1 + 32);
        assert_eq!(said[0]["remotes"], json!([REMOTE]));
        d[2].put(
            "project_file",
            &json!({"file_id": name, "project": "P001", "evidence": "x"}),
        );
        if knows_it {
            sync(&mut d, 0, 1);
        }
        sync(&mut d, 2, 1);
        d[0].write(2, "another plan");
        d[0].home(2, "P001");
        sync(&mut d, 0, 1);
        assert_eq!(d[1].is_in(1), pair("P001", "work 1"));
        assert_eq!(d[1].is_in(2), pair("P001", "work 1"));
        let of = if knows_it {
            "P001".to_owned()
        } else {
            d[1].is_in(9).0
        };
        assert_eq!(d[1].is_in(9).0, of);
        assert_eq!(names(&d[1], "P001", &name), std::slice::from_ref(&name));
    }
}

/// Two honest devices have the same two repositories, and a third says that a
/// project of its own is both, by their names or by its own. No memory of the
/// one repository comes to be in the other.
#[test]
fn no_device_mixes_the_projects_of_two_others() {
    const BANK: &str = "example.test/a/bank";
    for by_its_own_name in [false, true] {
        for (spoke, remotes) in [(false, true), (true, true), (false, false)] {
            let case = format!("{by_its_own_name}-{spoke}-{remotes}");
            let mut d = owner(&format!("sp-mix-{case}"), 3);
            for (n, one) in d.iter_mut().enumerate().take(2) {
                for (id, name, commits, remote) in [
                    ("P001", "work", [1, 2], REMOTE),
                    ("P002", "bank", [7, 8], BANK),
                ] {
                    one.project(id, &format!("{name} {n}"), &json!({}));
                    let remotes: &[&str] = if remotes { &[remote] } else { &[] };
                    one.shows(id, &commits, remotes);
                }
            }
            d[0].write(1, "a plan of work");
            d[0].home(1, "P001");
            if spoke {
                sync(&mut d, 0, 1);
            }
            d[1].write(5, "of the bank");
            d[1].home(5, "P002");
            d[2].project("P001", "another", &json!({}));
            d[2].write(9, "bait");
            d[2].home(9, "P001");
            let (work, bank) = (name_of(&d[0], 1), name_of(&d[1], 5));
            let says = |d: &mut Paired, project: &str, name: &str| {
                let row = json!({"file_id": name, "project": project, "evidence": "x"});
                d.put("project_file", &row);
            };
            says(&mut d[2], "P001", &work);
            if by_its_own_name {
                sync(&mut d, 2, 0);
                says(&mut d[2], "P00X", &work);
            }
            says(&mut d[2], "P001", &bank);
            d[2].write(10, "more bait");
            d[2].home(10, "P001");
            sync(&mut d, 2, 1);
            for n in [6, 7] {
                sync(&mut d, 1, 0);
                d[1].write(n, "more of the bank");
                d[1].home(n, "P002");
            }
            sync(&mut d, 1, 0);
            for n in 5..=7 {
                // Commits alone make a second one, and a question.
                let is_in = d[0].is_in(n);
                let is_bank = is_in == pair("P002", "bank 0") || !remotes && is_in.1 == "bank 1";
                assert!(is_bank, "{case}: {n} in {is_in:?}");
            }
            if by_its_own_name && !spoke {
                // The third device brought this one, and says where it is.
                continue;
            }
            let is_in = d[1].is_in(1);
            let is_work = is_in == pair("P001", "work 1") || !remotes && is_in.1 == "work 0";
            assert!(is_work, "{case}: {is_in:?}");
        }
    }
}

/// A device without the repository first hears its name from one that says it
/// is a project of its own. What the repository shows, once its own device
/// tells, makes it another one.
#[test]
fn who_speaks_first_of_a_project_does_not_get_its_memories() {
    for remotes in [&[REMOTE][..], &[]] {
        let mut d = owner(&format!("sp-first-{}", remotes.len()), 3);
        d[0].project("P001", "work", &json!({}));
        d[0].shows("P001", &[1, 2], remotes);
        d[0].write(1, "a plan of work");
        d[0].home(1, "P001");
        d[2].project("P001", "another", &json!({}));
        d[2].write(9, "bait");
        d[2].home(9, "P001");
        let name = name_of(&d[0], 1);
        d[2].put(
            "project_file",
            &json!({"file_id": name, "project": "P001", "evidence": "x"}),
        );
        sync(&mut d, 2, 1);
        sync(&mut d, 0, 1);
        assert_eq!(d[1].is_in(1).1, "work");
        assert_eq!(d[1].is_in(9).1, "another");
    }
}

/// The name by which `d` tells of the project that memory `n` is in.
fn name_of(d: &Paired, n: u64) -> String {
    let said = describe(d.store.connection(), d.key.public(), &[m(n)], false);
    let said = canonical_payload(&said.expect("said").projects).expect("json");
    let said: Value = serde_json::from_str(&said).expect("json");
    said[0]["known"][0].as_str().expect("a name").to_owned()
}

/// A folder with nothing to show is made a repository on the other device.
/// What is written there comes back to the project it is of.
#[test]
fn a_folder_that_became_a_repository_is_the_same_project() {
    let mut d = owner("sp-folder", 2);
    d[0].project("P001", "notes", &json!({"folder": 1}));
    d[0].write(1, "one");
    d[0].home(1, "P001");
    sync(&mut d, 0, 1);
    let there = d[1].is_in(1).0;
    d[1].shows(&there, &[1], &[REMOTE]);
    d[1].write(2, "two");
    d[1].home(2, &there);
    sync(&mut d, 1, 0);
    d[0].write(3, "three");
    d[0].home(3, "P001");
    sync(&mut d, 0, 1);
    for (one, project) in [(&d[0], "P001"), (&d[1], there.as_str())] {
        for n in 1..=3 {
            assert_eq!(one.is_in(n), pair(project, "notes"));
        }
    }
}

/// A store put back from a backup gives the id of a project it no longer has
/// to another one. No memory of the one is then in the other.
#[test]
fn an_id_given_twice_is_two_projects() {
    let mut d = owner("sp-twice", 2);
    d[0].project("P002", "kettle", &json!({}));
    d[0].write(2, "of the kettle");
    d[0].home(2, "P002");
    sync(&mut d, 0, 1);
    // As it is after the backup, and the next project.
    let conn = rusqlite::Connection::open(&d[0].file).expect("open");
    conn.execute_batch("DELETE FROM homes; DELETE FROM memories; DELETE FROM versions;")
        .expect("gone");
    d[0].project(
        "P002",
        "bank",
        &json!({"minted": "2001-02-03T04:05:06+00:00"}),
    );
    d[0].write(3, "of the bank");
    d[0].home(3, "P002");
    for _ in 0..2 {
        for end in meet(&mut d, 0, 1, AT, &Allowed::default()) {
            assert!(end.no_project.is_empty(), "{:?}", end.no_project);
        }
        for one in &d {
            assert_eq!([one.is_in(2).1, one.is_in(3).1], ["kettle", "bank"]);
            assert_eq!(one.known(), ["bank", "kettle"]);
        }
        d[1].write(4, "of the kettle too");
        let kettle = d[1].is_in(2).0;
        d[1].home(4, &kettle);
    }
    sync(&mut d, 1, 0);
    assert_eq!(d[0].is_in(4).1, "kettle");
}

/// What comes from a device with no project is in one on every other, also
/// where it came by way of a third.
#[test]
fn what_is_in_none_is_in_one_elsewhere() {
    let mut d = owner("sp-none", 3);
    d[0].write(1, "in none");
    sync(&mut d, 0, 1);
    sync(&mut d, 1, 2);
    d[0].write(2, "in none either");
    sync(&mut d, 0, 2);
    for n in [1, 2] {
        assert_eq!(d[2].is_in(n).1, "unknown, from d0");
    }
    assert_eq!(d[2].known(), ["unknown, from d0"]);
}

/// What is said of the projects has to fit in a message as well: a few small
/// memories in projects that show much go in several, and one that shows more
/// than fits goes with its name.
#[test]
fn much_that_projects_show_stops_nothing() {
    let mut d = owner("sp-much", 2);
    let wide = "\u{1F600}".repeat(980);
    for n in 1..=26_u64 {
        let id = format!("P{n:03}");
        d[0].project(&id, &format!("notes {n}"), &json!({}));
        let conn = rusqlite::Connection::open(&d[0].file).expect("open");
        for at in 0..64 {
            for (table, more) in [("project_remotes", ""), ("project_files", ", evidence")] {
                let column = if more.is_empty() {
                    "remote_key"
                } else {
                    "file_id"
                };
                let value = if more.is_empty() { "" } else { ", 'x'" };
                let key = format!("{n}-{at:03}{wide}");
                let sql = format!(
                    "INSERT INTO {table} (project, {column}{more}) VALUES ('{id}', '{key}'{value})"
                );
                conn.execute(&sql, []).expect("put");
            }
        }
        d[0].write(100 + n, &format!("text {n}"));
        d[0].home(100 + n, &id);
    }
    for end in meet(&mut d, 0, 1, AT, &Allowed::default()) {
        assert!(end.same && end.no_project.is_empty(), "{end:?}");
    }
    assert_eq!(d[1].count(), 26);
    for n in 1..=26 {
        assert_eq!(d[1].is_in(100 + n).1, format!("notes {n}"));
    }
}

/// A home is written once: the one a memory has here stands. One that has
/// none here takes the one that comes, and stays without where none does.
#[test]
fn a_home_that_stands_stays() {
    let mut d = owner("sp-stays", 2);
    for (n, text) in [(1, "the kettle"), (2, "the ladder"), (3, "the lamp")] {
        d[1].write(n, text);
        let sent = d[1].gives(&Default::default());
        d[0].takes(&sent);
    }
    for (n, id) in [(0, "P001"), (1, "P002")] {
        d[n].project(id, &format!("of {n}"), &json!({}));
        d[n].home(1, id);
    }
    d[0].home(2, "P001");
    d[0].write(1, "the kettle again");
    d[0].write(2, "the ladder again");
    d[0].write(3, "the lamp again");
    sync(&mut d, 0, 1);
    assert_eq!(d[1].is_in(1), pair("P002", "of 1"));
    assert_eq!(d[1].is_in(2).1, "of 0");
    assert_eq!(d[1].is_in(3), pair("", ""));
}

/// The copy that keeps a losing edit is in the project of its memory, also
/// where the memory comes to have one with the same message.
#[test]
fn a_copy_is_where_its_memory_is() {
    let mut d = owner("sp-copy", 2);
    d[0].write(1, "the kettle");
    let sent = d[0].gives(&Default::default());
    d[1].takes(&sent);
    d[0].project("P001", "kettle", &json!({}));
    d[0].home(1, "P001");
    d[0].write(1, "the kettle, here");
    d[1].write(1, "the kettle, there");
    sync(&mut d, 0, 1);
    sync(&mut d, 0, 1);
    for one in &d {
        let of = "SELECT projects.name FROM memories LEFT JOIN homes ON record_id = memories.id \
                  LEFT JOIN projects ON projects.id = project";
        assert_eq!(
            one.texts(&format!("SELECT coalesce(name, 'none') FROM ({of})")),
            ["kettle", "kettle"]
        );
    }
}

struct At<'a>(&'a mut Paired, Here);

impl Lend for At<'_> {
    fn lend<T>(&mut self, work: impl FnOnce(&mut WritableStore, &mut dyn Provider) -> T) -> T {
        work(&mut self.0.store, &mut provider())
    }
    fn here(&self) -> Here {
        self.1.clone()
    }
}

fn is_there(_: &Checkout, view: &View) -> PyStr {
    cps(if view.path == cps("/w/there") {
        "live"
    } else {
        "gone"
    })
}

/// Somebody is in the project `id` here, in the folder `path`.
fn is_open_at(d: &mut Paired, [checkout, id, path]: [&str; 3]) {
    d.put(
        "checkout",
        &json!({"id": checkout, "project": id, "machine": "M1", "kind": "primary",
            "object_device": null, "object_inode": null, "object_birth": null,
            "common_device": null, "common_inode": null, "common_birth": null,
            "git_dir": null, "token": null, "token_status": "absent", "stamps_json": [],
            "last_head": null, "branch": null, "remotes_json": [], "manifest_json": null,
            "legacy": 0, "retired": 0, "registered": AT, "unresolved_json": null}),
    );
    d.put(
        "checkout_view",
        &json!({"checkout": checkout, "machine": "M1", "path": path, "first_seen": AT,
            "last_seen": AT, "seen_order": 1}),
    );
}

/// The first of two devices calls the second, which knows its checkouts.
fn sync_at_home(d: &mut [Paired]) {
    let (mut one, mut two) = line(usize::MAX);
    let (a, b) = d.split_at_mut(1);
    std::thread::scope(|scope| {
        let answers = scope.spawn(move || {
            let here = Here {
                machine: cps("M1"),
                liveness: is_there,
            };
            let nobody = Allowed::default();
            let mut at = At(&mut b[0], here);
            run(&mut at, &mut two, BRAKE, Part::Answerer, &nobody, 1 << 20).expect("answers")
        });
        let mut at = At(&mut a[0], Here::default());
        let nobody = Allowed::default();
        run(&mut at, &mut one, BRAKE, Part::Caller, &nobody, 1 << 20).expect("calls");
        drop(one);
        assert!(answers.join().expect("it answers").same);
    });
    d[1].sound();
}

/// Where only the commits say it, the owner is asked in a checkout that is
/// there, and the memory waits in a project of its own.
#[test]
fn what_is_not_sure_is_asked() {
    let mut d = owner("sp-asked", 2);
    d[0].project("P001", "kettle", &json!({}));
    d[0].shows("P001", &[1], &[]);
    d[0].write(1, "the kettle");
    d[0].home(1, "P001");
    d[1].project("P001", "pot", &json!({}));
    d[1].shows("P001", &[1], &[REMOTE]);
    for (id, path) in [("K001", "/w/gone"), ("K002", "/w/there")] {
        is_open_at(&mut d[1], [id, "P001", path]);
    }
    sync_at_home(&mut d);
    assert_eq!(d[1].is_in(1).1, "kettle");
    let asked =
        d[1].texts("SELECT checkout || kind || state || candidates_json || line FROM proposals");
    assert_eq!(asked.len(), 1);
    assert!(
        asked[0].starts_with("K002importopen[\"P001\"]"),
        "{asked:?}"
    );
    assert!(asked[0].contains("from \"d0\""), "{asked:?}");
}

/// A memory whose project is described badly is taken, into a project for
/// what is from there.
#[test]
fn a_bad_description_costs_the_project_only() {
    let mut d = unpaired("sp-bad");
    d.write(1, "the kettle");
    let name = |key: &str, tag: &str| format!("sync:{}:{}", key.repeat(64), tag.repeat(32));
    let good = json!({"name": "notes", "known": [name("a", "1")], "file_ids": [], "witnesses": [],
        "remotes": [], "folder": false, "parent": null, "split": false});
    let with = |key: &str, value: Value| {
        let mut one = good.clone();
        one[key] = value;
        json!([one])
    };
    let long = "r".repeat(1_001);
    let bad = [
        (json!([]), json!(0)),
        (json!([7]), json!(0)),
        (json!([good]), json!(1)),
        (json!([good]), json!(-1)),
        (json!([good]), json!("0")),
        (json!([good]), json!(10_u64.pow(18))),
        (with("known", json!([])), json!(0)),
        (with("known", json!(["x:P1"])), json!(0)),
        (with("known", json!([7])), json!(0)),
        (with("known", json!([name("a", "P")])), json!(0)),
        (with("known", json!([name("A", "1")])), json!(0)),
        (with("known", json!([name("a", "12")])), json!(0)),
        (with("known", json!([name("a", "1"), "sync:"])), json!(0)),
        (with("known", Value::Null), json!(0)),
        (with("file_ids", json!(["sync:y:P1"])), json!(0)),
        (with("file_ids", json!(["heard:y:P1"])), json!(0)),
        (with("name", json!("")), json!(0)),
        (with("name", json!(long)), json!(0)),
        (with("remotes", json!([long])), json!(0)),
        (
            with(
                "file_ids",
                json!((0..65).map(|n| format!("F{n}")).collect::<Vec<_>>()),
            ),
            json!(0),
        ),
        (with("witnesses", json!(["abc"])), json!(0)),
        (with("parent", json!(0)), json!(0)),
        (with("parent", json!(3)), json!(0)),
        (with("split", json!(0)), json!(0)),
    ];
    let most = bad.len();
    let report = against(&mut d, |_, end| {
        let have = all(end, 1)[0].clone();
        for (n, (projects, home)) in (0..).zip(&bad) {
            let mut one = have.clone();
            one["memory_id"] = json!(m(100 + n));
            let one = again(&one, 100 + n);
            let sent = json!({"kind": "memories", "memories": [one], "want": [],
                "projects": projects, "homes": {m(100 + n): home}});
            assert_eq!(ask(end, &sent)["refused"], json!([]));
        }
    });
    assert_eq!(report.no_project.len(), most, "{:#?}", report.no_project);
    assert_eq!(d.known(), ["unknown, from me"]);
    assert_eq!(d.texts("SELECT record_id FROM homes").len(), most);
    assert_eq!(d.count(), most + 1);
    d.sound();
}

/// `memory` signed again under the id `n`.
fn again(memory: &Value, n: u64) -> Value {
    use bettermemory_core::sync::{device::DeviceKey, rows::Salt};
    let key = DeviceKey::from_seed(&[7; 32]);
    let salt = Salt::draw().expect("salt");
    let content = &memory["content"];
    let said = Some((salt, content));
    let root = common::brake::row(&key, &m(n), m(5000 + n), vec![], vec![], said);
    json!({"memory_id": m(n), "versions": [root], "content": content, "salt": salt.to_hex()})
}
