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
    fn records(&mut self, kind: &str, fields: &[(&str, &str)]);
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
                "WITH RECURSIVE at(id) AS (SELECT project FROM homes WHERE record_id = '{}' \
                 UNION SELECT p.merged_into FROM at JOIN projects p ON p.id = at.id \
                 WHERE p.merged_into IS NOT NULL) SELECT coalesce({column}, at.id) FROM at \
                 LEFT JOIN projects ON projects.id = at.id WHERE projects.merged_into IS NULL",
                m(n)
            );
            self.texts(&sql).concat()
        };
        (of("projects.id"), of("projects.name"))
    }
    /// What the log says of one that `project new` made.
    fn splits_off(&mut self, id: &str) {
        self.records(
            "project_minted",
            &[("project", id), ("reason", "declared_split")],
        );
    }
    fn records(&mut self, kind: &str, fields: &[(&str, &str)]) {
        let of = |what: &str| PyValue::str(what);
        let fields: Vec<_> = fields
            .iter()
            .map(|(key, value)| (of(key), of(value)))
            .collect();
        self.store
            .record_membership(&mut provider(), &cps(kind), &fields, None)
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

/// A project the other device has not is made there once, with its parent and
/// its boundary, and found again when it shows other commits by then, or
/// nothing at all. Two of one name that show nothing stay two.
#[test]
fn a_project_is_found_again() {
    let mut d = owner("sp-again", 2);
    d[0].project("P001", "work", &json!({"boundary": 1, "tenant": "P001"}));
    d[0].project("P002", "notes", &json!({"folder": 1}));
    d[0].project("P003", "notes", &json!({"folder": 1}));
    d[0].project(
        "P004",
        "kettle",
        &json!({"parent": "P001", "tenant": "P001"}),
    );
    d[0].shows("P004", &[1], &[]);
    for (n, id) in [(1, "P002"), (2, "P003"), (3, "P004")] {
        d[0].write(n, &format!("text {n}"));
        d[0].home(n, id);
    }
    sync(&mut d, 0, 1);
    assert_eq!(d[1].known(), ["kettle", "notes", "notes", "work"]);
    let first = [1, 2, 3].map(|n| d[1].is_in(n));
    assert_ne!(first[0], first[1]);
    let of = "SELECT coalesce(b.name || b.boundary, 'none') || (a.tenant IS b.id) \
              FROM projects a JOIN projects b ON a.parent = b.id";
    assert_eq!(d[1].texts(of), ["work11"]);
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

/// The rows a workspace with a boundary has, and a repository in it. That has
/// no parent: only its tenant says where it is.
fn workspace(d: &mut Paired, [work, app]: [&str; 2]) {
    let wall = json!({"folder": 1, "boundary": 1, "tenant": work});
    d.project(work, "work", &wall);
    d.put(
        "project_file",
        &json!({"file_id": "bmp_W", "project": work, "evidence": "x"}),
    );
    d.project(app, "app", &json!({"tenant": work}));
    d.shows(app, &[1], &[REMOTE]);
}

/// A repository in a workspace with a boundary is the same one on the other
/// device, and never one that shows the same outside of it.
#[test]
fn a_repository_in_a_boundary_is_found_in_it() {
    for caller in [0, 1] {
        let mut d = owner(&format!("sp-wall-{caller}"), 2);
        workspace(&mut d[0], ["P001", "P002"]);
        d[1].project("P001", "app outside", &json!({}));
        d[1].shows("P001", &[1], &[REMOTE]);
        workspace(&mut d[1], ["P002", "P003"]);
        for (n, (at, home)) in (1..).zip([(0, "P002"), (1, "P003"), (0, "P001"), (1, "P001")]) {
            d[at].write(n, &format!("text {n}"));
            d[at].home(n, home);
        }
        sync(&mut d, caller, 1 - caller);
        assert_eq!(d[1].is_in(1), pair("P003", "app"));
        assert_eq!(d[0].is_in(2), pair("P002", "app"));
        assert_eq!(d[1].is_in(3), pair("P002", "work"));
        // What is outside there is outside here.
        let outside = "SELECT coalesce(tenant, 'none') FROM projects WHERE name = 'app outside'";
        assert_eq!(d[0].texts(outside), ["none"]);
        assert_eq!(d[0].is_in(4).1, "app outside");
        assert_eq!([d[0].known().len(), d[1].known().len()], [3, 3]);
    }
}

/// Where the other device has neither, both are made, one in the other, and
/// what comes later is found in it, by its evidence too.
#[test]
fn a_boundary_comes_with_what_is_in_it() {
    let mut d = owner("sp-wall-new", 3);
    workspace(&mut d[0], ["P001", "P002"]);
    d[0].write(1, "text 1");
    d[0].home(1, "P002");
    sync(&mut d, 0, 1);
    let around = "SELECT b.name || b.boundary FROM projects a \
                  JOIN projects b ON a.tenant = b.id WHERE a.name = 'app'";
    assert_eq!(d[1].texts(around), ["work1"]);
    // A third has its own of both, and hears of them from the second.
    workspace(&mut d[2], ["P004", "P005"]);
    sync(&mut d, 1, 2);
    assert_eq!(d[2].is_in(1), pair("P005", "app"));
    d[2].write(2, "text 2");
    d[2].home(2, "P005");
    sync(&mut d, 2, 0);
    assert_eq!(d[0].is_in(2), pair("P002", "app"));
    assert_eq!([0, 1, 2].map(|n| d[n].known().len()), [2, 2, 2]);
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

/// A boundary that is declared after the first exchange holds on the other
/// device from the next one on, where nobody was in the project there.
#[test]
fn a_boundary_that_comes_later_holds_everywhere() {
    let mut d = owner("sp-wall-later", 2);
    d[0].project("P001", "work", &json!({"folder": 1}));
    d[0].project("P002", "app", &json!({}));
    d[0].shows("P002", &[1], &[REMOTE]);
    for (n, id) in [(1, "P001"), (2, "P002")] {
        d[0].write(n, &format!("text {n}"));
        d[0].home(n, id);
    }
    sync(&mut d, 0, 1);
    let wall = json!({"folder": 1, "boundary": 1, "tenant": "P001"});
    d[0].project("P001", "work", &wall);
    d[0].project("P002", "app", &json!({"tenant": "P001"}));
    d[0].project("P003", "app two", &json!({"tenant": "P001"}));
    for (n, id) in [(3, "P002"), (4, "P003")] {
        d[0].write(n, &format!("text {n}"));
        d[0].home(n, id);
    }
    sync(&mut d, 0, 1);
    let inside = "SELECT a.name FROM projects a JOIN projects b \
                  ON a.tenant = b.id AND b.name = 'work' AND b.boundary = 1 ORDER BY 1";
    assert_eq!(d[1].texts(inside), ["app", "app two", "work"]);
    assert_eq!(d[1].is_in(3), d[1].is_in(2));
}

/// One device puts its clone in a boundary. What the others have of the same
/// repository stays outside, on a device that has it from both as well, and
/// what comes from inside is apart from it.
#[test]
fn no_boundary_takes_what_others_have() {
    for is_first in [true, false] {
        let mut d = owner(&format!("sp-wall-others-{is_first}"), 4);
        for (n, id) in [(1, "P001"), (2, "P001"), (3, "P009")] {
            d[n].project(id, "kettle", &json!({}));
            d[n].shows(id, &[1], &[REMOTE]);
            d[n].write(n as u64, &format!("text {n}"));
            d[n].home(n as u64, id);
        }
        sync(&mut d, 1, 0);
        if is_first {
            sync(&mut d, 2, 0);
        }
        let wall = json!({"folder": 1, "boundary": 1, "tenant": "P002"});
        d[2].project("P002", "private", &wall);
        d[2].project("P001", "kettle", &json!({"tenant": "P002"}));
        d[2].write(4, "text 4");
        d[2].home(4, "P001");
        sync(&mut d, 2, 0);
        let tenant = |d: &Paired, n: u64| {
            d.texts(&format!(
                "SELECT coalesce(b.name, 'none') FROM homes JOIN projects a ON a.id = project \
                 LEFT JOIN projects b ON b.id = a.tenant WHERE record_id = '{}'",
                m(n)
            ))
        };
        assert_eq!(
            [1, 4].map(|n| tenant(&d[0], n).concat()),
            ["none", "private"]
        );
        for _ in 0..2 {
            sync(&mut d, 0, 3);
            sync(&mut d, 1, 0);
            sync(&mut d, 2, 0);
        }
        for n in [0, 3] {
            assert_eq!(
                [1, 3, 4].map(|m| tenant(&d[n], m).concat()),
                ["none", "none", "private"]
            );
        }
        assert_eq!(d[3].is_in(1), pair("P009", "kettle"));
        assert_eq!(d[1].is_in(3), pair("P001", "kettle"));
    }
}

/// The third device has the folder by way of the second when its own device
/// puts it in a boundary, and it hears that from there.
#[test]
fn a_boundary_holds_where_the_project_came_by_another() {
    let mut d = owner("sp-wall-heard", 3);
    d[0].project("P001", "notes", &json!({"folder": 1}));
    d[0].write(1, "text 1");
    d[0].home(1, "P001");
    sync(&mut d, 0, 1);
    sync(&mut d, 1, 2);
    d[0].project(
        "P002",
        "work",
        &json!({"folder": 1, "boundary": 1, "tenant": "P002"}),
    );
    d[0].project("P001", "notes", &json!({"folder": 1, "tenant": "P002"}));
    d[0].write(2, "text 2");
    d[0].home(2, "P001");
    let around = "SELECT b.name FROM homes JOIN projects a ON a.id = project \
                  JOIN projects b ON b.id = a.tenant AND b.boundary = 1 \
                  WHERE record_id = '01M00000000000000000000002'";
    for n in [2, 1] {
        sync(&mut d, 0, n);
        assert_eq!(d[n].texts(around), ["work"]);
    }
    // What is written there comes back into it.
    let there = d[2].is_in(2).0;
    d[2].write(3, "text 3");
    d[2].home(3, &there);
    sync(&mut d, 2, 0);
    assert_eq!(d[0].is_in(3), pair("P001", "notes"));
}

/// The folder that is a boundary on one device is none on the other. What is
/// in it there is no repository here without a question.
#[test]
fn a_wall_that_is_none_here_joins_nothing() {
    let mut d = owner("sp-wall-none", 2);
    workspace(&mut d[0], ["P001", "P002"]);
    d[0].project("P003", "app outside", &json!({}));
    d[0].shows("P003", &[1], &[REMOTE]);
    d[1].project("P001", "work", &json!({"folder": 1}));
    d[1].put(
        "project_file",
        &json!({"file_id": "bmp_W", "project": "P001", "evidence": "x"}),
    );
    d[1].project("P002", "app at home", &json!({}));
    d[1].shows("P002", &[1], &[REMOTE]);
    for (n, id) in [(1, "P002"), (2, "P003")] {
        d[0].write(n, &format!("text {n}"));
        d[0].home(n, id);
    }
    sync(&mut d, 0, 1);
    assert_eq!(d[1].is_in(1).1, "app");
    assert_eq!(d[1].is_in(2), pair("P002", "app at home"));
}

/// The boundary that the project of a memory is in here.
fn wall(d: &Paired, n: u64) -> String {
    let sql = format!(
        "SELECT coalesce(b.name, 'none') FROM projects a \
         LEFT JOIN projects b ON b.id = a.tenant WHERE a.id = '{}'",
        d.is_in(n).0
    );
    d.texts(&sql).concat()
}

/// The folder of [`workspace`] where it is no boundary.
fn plain_folder(d: &mut Paired, id: &str) {
    d.project(id, "work", &json!({"folder": 1}));
    d.put(
        "project_file",
        &json!({"file_id": "bmp_W", "project": id, "evidence": "x"}),
    );
}

fn writes_in(d: &mut Paired, n: u64, project: &str) {
    d.write(n, &format!("text {n}"));
    d.home(n, project);
}

/// The clone goes into a boundary on one of three devices that know of each
/// other's. What is written outside stays outside, whoever brings it.
#[test]
fn what_is_outside_comes_into_no_boundary_by_name() {
    for first in [0, 1] {
        let mut d = owner(&format!("sp-wall-out-{first}"), 3);
        for (n, one) in d.iter_mut().enumerate() {
            one.project("P002", &format!("app {n}"), &json!({}));
            one.shows("P002", &[1], &[REMOTE]);
        }
        writes_in(&mut d[0], 1, "P002");
        writes_in(&mut d[1], 2, "P002");
        sync(&mut d, 0, 1);
        workspace(&mut d[0], ["P001", "P002"]);
        writes_in(&mut d[1], 4, "P002");
        sync(&mut d, 0, 1);
        assert_eq!([2, 4].map(|n| wall(&d[0], n)), ["work", "none"]);
        sync(&mut d, 2, first);
        sync(&mut d, 2, 1 - first);
        assert_eq!(d[2].is_in(4).0, "P002", "{first}");
    }
}

/// The boundary is a plain folder on the second device. What is in it comes
/// into no clone there or on a third one, not where it showed nothing at
/// first, and not where the clones were one before.
#[test]
fn a_wall_that_is_none_here_is_told_to_nobody_as_a_clone() {
    for showed_nothing in [false, true] {
        let mut d = owner(&format!("sp-wall-none-{showed_nothing}"), 3);
        plain_folder(&mut d[1], "P001");
        d[2].project("P007", "app outside", &json!({}));
        d[2].shows("P007", &[1], &[REMOTE]);
        d[0].project("P002", "app", &json!({}));
        if showed_nothing {
            let work = json!({"folder": 1, "boundary": 1, "tenant": "P001"});
            d[0].project("P001", "work", &work);
            d[0].put(
                "project_file",
                &json!({"file_id": "bmp_W", "project": "P001", "evidence": "x"}),
            );
            d[0].project("P002", "app", &json!({"tenant": "P001"}));
        } else {
            d[1].project("P002", "app there", &json!({}));
            d[1].shows("P002", &[1], &[REMOTE]);
            d[0].shows("P002", &[1], &[REMOTE]);
        }
        writes_in(&mut d[0], 1, "P002");
        sync(&mut d, 0, 1);
        if showed_nothing {
            d[0].shows("P002", &[1], &[REMOTE]);
        } else {
            assert_eq!(d[1].is_in(1), pair("P002", "app there"));
            workspace(&mut d[0], ["P001", "P002"]);
        }
        for n in [2, 3] {
            writes_in(&mut d[0], n, "P002");
            sync(&mut d, 0, 1);
        }
        let there = d[1].is_in(2);
        assert_ne!(there, pair("P002", "app there"));
        assert_eq!(d[1].is_in(3), there);
        sync(&mut d, 1, 2);
        assert_ne!(d[2].is_in(2), pair("P007", "app outside"));
    }
}

/// The same, and the owner says that it is the clone here, or works in what
/// was made for it. It is that from then on, by whatever way it comes, and
/// nobody is asked again.
#[test]
fn what_the_owner_did_with_a_wall_that_is_none_here_stays() {
    for is_asked in [false, true] {
        let mut d = owner(&format!("sp-wall-said-{is_asked}"), 3);
        workspace(&mut d[0], ["P001", "P002"]);
        plain_folder(&mut d[1], "P001");
        if is_asked {
            d[1].project("P002", "app there", &json!({}));
            d[1].shows("P002", &[1], &[REMOTE]);
        }
        writes_in(&mut d[0], 1, "P002");
        sync(&mut d, 0, 1);
        let made = d[1].is_in(1);
        assert_eq!(made.1, "app");
        let is_it = if is_asked {
            let of = format!("SELECT tenant FROM projects WHERE id = '{}'", made.0);
            let into = json!({"merged_into": "P002", "tenant": d[1].texts(&of).concat()});
            d[1].project(&made.0, "app", &into);
            pair("P002", "app there")
        } else {
            writes_in(&mut d[1], 9, &made.0);
            made
        };
        for n in [2, 3, 4, 5] {
            d[0].shows("P002", &[n + 10], &[]);
            writes_in(&mut d[0], n, "P002");
            if n % 2 == 0 {
                sync(&mut d, 0, 2);
                sync(&mut d, 2, 1);
            } else {
                sync(&mut d, 0, 1);
            }
            assert_eq!(d[1].is_in(n), is_it, "{is_asked} {n}");
        }
        assert_eq!(d[1].known().len(), 3);
    }
}

/// The folder of [`workspace`] by another name, as a boundary or not.
fn folder(d: &mut Paired, [id, name, file]: [&str; 3], more: &Value) {
    let mut row = json!({"folder": 1});
    for (key, value) in more.as_object().expect("fields") {
        row[key] = value.clone();
    }
    d.project(id, name, &row);
    d.put(
        "project_file",
        &json!({"file_id": file, "project": id, "evidence": "x"}),
    );
}

/// A repository goes from one client's folder to another's, which is a plain
/// one on the second device. What is written there is never in the first one.
#[test]
fn a_wall_that_is_none_here_is_not_another_one() {
    let mut d = owner("sp-wall-other", 2);
    let one = json!({"boundary": 1, "tenant": "P001"});
    let two = json!({"boundary": 1, "tenant": "P002"});
    folder(&mut d[0], ["P001", "one", "bmp_1"], &one);
    folder(&mut d[1], ["P001", "one", "bmp_1"], &json!({}));
    for one in &mut d {
        folder(one, ["P002", "two", "bmp_2"], &two);
    }
    for (n, tenant) in [(1, "P002"), (2, "P001"), (3, "P002"), (4, "P001")] {
        d[0].project("P003", "app", &json!({"tenant": tenant}));
        d[0].shows("P003", &[1], &[REMOTE]);
        writes_in(&mut d[0], n, "P003");
        sync(&mut d, 0, 1);
    }
    let walls = [1, 2, 3, 4].map(|n| wall(&d[1], n));
    assert_eq!(walls, ["two", "one", "two", "one"]);
    assert_eq!(d[1].is_in(2), d[1].is_in(4));
}

/// The plain folder is itself in a boundary that both have. A repository in
/// it is not without a question the one that is only in the outer one here.
#[test]
fn a_wall_that_is_none_here_can_be_in_another() {
    let mut d = owner("sp-wall-nested", 2);
    let outer = json!({"boundary": 1, "tenant": "P001"});
    for one in &mut d {
        folder(one, ["P001", "outer", "bmp_O"], &outer);
    }
    let inner = json!({"boundary": 1, "tenant": "P002", "parent": "P001"});
    folder(&mut d[0], ["P002", "inner", "bmp_I"], &inner);
    let inner = json!({"tenant": "P001", "parent": "P001"});
    folder(&mut d[1], ["P002", "inner", "bmp_I"], &inner);
    d[0].project("P003", "app", &json!({"tenant": "P002"}));
    d[1].project("P003", "app there", &json!({"tenant": "P001"}));
    for one in &mut d {
        one.shows("P003", &[1], &[REMOTE]);
    }
    for n in [1, 2] {
        writes_in(&mut d[0], n, "P003");
        sync(&mut d, 0, 1);
        assert_eq!(d[1].is_in(n).1, "app");
        assert_eq!(wall(&d[1], n), "inner");
    }
    assert_eq!(d[1].is_in(1), d[1].is_in(2));
}

/// The folder becomes a boundary here as well, once memories came from in it.
/// They are in it then, beside a clone that is outside.
#[test]
fn a_wall_that_was_none_here_takes_what_came_from_in_it() {
    for is_known in [false, true] {
        let mut d = owner(&format!("sp-wall-then-{is_known}"), 2);
        d[0].project("P002", "app", &json!({}));
        d[1].project("P002", "app there", &json!({}));
        for one in &mut d {
            one.shows("P002", &[1], &[REMOTE]);
        }
        if is_known {
            writes_in(&mut d[0], 1, "P002");
            sync(&mut d, 0, 1);
        }
        workspace(&mut d[0], ["P001", "P002"]);
        plain_folder(&mut d[1], "P001");
        writes_in(&mut d[0], 2, "P002");
        sync(&mut d, 0, 1);
        assert_eq!(wall(&d[1], 2), "work");
        let work = json!({"folder": 1, "boundary": 1, "tenant": "P001"});
        d[1].project("P001", "work", &work);
        for n in [3, 4] {
            writes_in(&mut d[0], n, "P002");
            sync(&mut d, 0, 1);
        }
        let walls = [2, 3, 4].map(|n| wall(&d[1], n));
        assert_eq!(walls, ["work", "work", "work"], "{is_known}");
        assert_eq!(d[1].is_in(4), d[1].is_in(3));
    }
}

/// The project came by a hub before it was in a boundary. Whoever tells of
/// that first, what is written from then on is in one project.
#[test]
fn a_boundary_that_a_hub_tells_of_as_well_has_one_project() {
    for is_here in [false, true] {
        for hub_first in [false, true] {
            let mut d = owner(&format!("sp-wall-hub-{is_here}-{hub_first}"), 3);
            d[0].project("P002", "app", &json!({}));
            d[0].shows("P002", &[1], &[REMOTE]);
            writes_in(&mut d[0], 1, "P002");
            sync(&mut d, 0, 2);
            sync(&mut d, 2, 1);
            workspace(&mut d[0], ["P001", "P002"]);
            plain_folder(&mut d[1], "P009");
            if is_here {
                let work = json!({"folder": 1, "boundary": 1, "tenant": "P009"});
                d[1].project("P009", "work", &work);
            }
            for n in 2..6 {
                writes_in(&mut d[0], n, "P002");
                if (n % 2 == 0) == hub_first {
                    sync(&mut d, 0, 2);
                    sync(&mut d, 2, 1);
                } else {
                    sync(&mut d, 0, 1);
                }
            }
            let there = [3, 4, 5].map(|n| d[1].is_in(n));
            let of = d[1].is_in(2);
            assert_eq!(there, [of.clone(), of.clone(), of], "{is_here} {hub_first}");
            assert_eq!(wall(&d[1], 5), "work");
        }
    }
}

/// The other device's clone was outside when it was told of, and is in the
/// boundary by now, as the clone here is. It is that one, also once its remote
/// has another address. Where only the commits say it, the owner is asked.
#[test]
fn a_clone_that_comes_into_the_boundary_is_the_one_in_it() {
    for shows in [&[REMOTE][..], &[]] {
        let mut d = owner(&format!("sp-wall-clone-{}", shows.len()), 2);
        workspace(&mut d[1], ["P001", "P002"]);
        d[1].project("P002", "app there", &json!({"tenant": "P001"}));
        d[0].project("P002", "app", &json!({}));
        d[0].shows("P002", &[1], shows);
        writes_in(&mut d[0], 1, "P002");
        sync(&mut d, 0, 1);
        let outside = d[1].is_in(1);
        let work = json!({"folder": 1, "boundary": 1, "tenant": "P001"});
        folder(&mut d[0], ["P001", "work", "bmp_W"], &work);
        d[0].project("P002", "app", &json!({"tenant": "P001"}));
        writes_in(&mut d[0], 2, "P002");
        sync(&mut d, 0, 1);
        let is_it = d[1].is_in(2);
        if shows.is_empty() {
            assert_ne!(is_it, outside);
            assert_eq!(is_it.1, "app");
        } else {
            assert_eq!(is_it, pair("P002", "app there"));
            let row = [("project", "P002"), ("remote_key", REMOTE)];
            let row = row.map(|(key, value)| (PyValue::str(key), PyValue::str(value)));
            d[0].store
                .delete_membership(&mut provider(), &cps("project_remote"), &row, None)
                .expect("deleted");
            d[0].shows("P002", &[], &["other.test/b/kettle"]);
        }
        for n in [3, 4] {
            writes_in(&mut d[0], n, "P002");
            sync(&mut d, 0, 1);
            assert_eq!(
                (d[1].is_in(n), wall(&d[1], n)),
                (is_it.clone(), "work".into())
            );
        }
        assert_eq!(wall(&d[1], 1), "none");
    }
}

/// Two that share their first commit go into a boundary together. Each comes
/// into it as the one it was, also beside a clone of the first here.
#[test]
fn what_goes_into_a_boundary_together_stays_two() {
    for is_here in [false, true] {
        let mut d = owner(&format!("sp-wall-both-{is_here}"), 2);
        let other = "example.test/a/teapot";
        for (id, name, remote) in [("P002", "kettle", REMOTE), ("P003", "teapot", other)] {
            d[0].project(id, name, &json!({}));
            d[0].shows(id, &[1], &[remote]);
        }
        writes_in(&mut d[0], 1, "P002");
        writes_in(&mut d[0], 2, "P003");
        sync(&mut d, 0, 1);
        let work = json!({"boundary": 1, "tenant": "P001"});
        folder(&mut d[0], ["P001", "work", "bmp_W"], &work);
        if is_here {
            let work = json!({"boundary": 1, "tenant": "P008"});
            folder(&mut d[1], ["P008", "work", "bmp_W"], &work);
            d[1].project("P009", "kettle there", &json!({"tenant": "P008"}));
            d[1].shows("P009", &[1], &[REMOTE]);
        }
        for (id, name) in [("P002", "kettle"), ("P003", "teapot")] {
            d[0].project(id, name, &json!({"tenant": "P001"}));
        }
        writes_in(&mut d[0], 3, "P002");
        writes_in(&mut d[0], 4, "P003");
        sync(&mut d, 0, 1);
        let kettle = if is_here { "kettle there" } else { "kettle" };
        assert_eq!([3, 4].map(|n| d[1].is_in(n).1), [kettle, "teapot"]);
        assert_eq!([3, 4].map(|n| wall(&d[1], n)), ["work", "work"]);
        assert_eq!(d[1].is_in(4), d[1].is_in(2), "{is_here}");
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
            // Nor is it one with the other here, since nothing says which of
            // the two it is. The owner is asked.
            assert_eq!(d[1].is_in(1).1, "kettle");
            assert!(!["P001", "P005"].contains(&d[1].is_in(1).0.as_str()));
        }
    }
}

/// A clone was asked about when it was first seen, and the owner answered that
/// it is another one. Later it shows what the first one does as well, as a fork
/// does that fetches from what it was forked from. It is none of the others on
/// another device either, whoever tells of which one first.
#[test]
fn what_the_owner_answered_is_another_one_is_apart() {
    for (way, answered) in WAYS_APART {
        for is_first in [false, true] {
            let mut d = owner(&format!("sp-answer-{way}-{is_first}"), 3);
            for one in &mut d[..2] {
                one.project("P001", "kettle", &json!({}));
                one.shows("P001", &[1], &[REMOTE]);
            }
            d[0].project("P002", "fork", &json!({}));
            answered(&mut d[0], "P002", "P001");
            d[0].shows("P002", &[1], &["example.test/b/kettle", REMOTE]);
            writes_in(&mut d[0], 1, "P002");
            writes_in(&mut d[1], 2, "P001");
            sync(&mut d, usize::from(is_first), usize::from(!is_first));
            assert_eq!(d[0].is_in(2), pair("P001", "kettle"), "{way}");
            assert_eq!(d[1].is_in(1).1, "fork", "{way}");
            assert_ne!(d[1].is_in(1).0, "P001", "{way}");
            // Nor on one that hears of it from the second.
            d[2].project("P007", "kettle", &json!({}));
            d[2].shows("P007", &[1], &[REMOTE]);
            sync(&mut d, 1, 2);
            assert_eq!(d[2].is_in(2), pair("P007", "kettle"), "{way}");
            assert_eq!(d[2].is_in(1).1, "fork", "{way}");
        }
    }
}

/// One that was told apart and shows another remote only is still the same
/// as its other clones, and nobody is asked.
#[test]
fn what_was_answered_is_still_one_with_its_own_clones() {
    for (way, answered) in WAYS_APART {
        let mut d = owner(&format!("sp-answer-clone-{way}"), 2);
        for one in &mut d {
            one.project("P001", "kettle", &json!({}));
            one.shows("P001", &[1], &[REMOTE]);
            one.project("P002", "fork", &json!({}));
            answered(one, "P002", "P001");
            one.shows("P002", &[1], &["example.test/b/kettle"]);
        }
        writes_in(&mut d[0], 1, "P002");
        writes_in(&mut d[0], 2, "P001");
        sync(&mut d, 0, 1);
        assert_eq!([1, 2].map(|n| d[1].is_in(n).0), ["P002", "P001"], "{way}");
    }
}

const FORKED: &str = "example.test/b/kettle";

/// A clone of a fork is the fork, and one of what it was forked from is that,
/// whichever of the two the owner was asked about, and wherever they were told
/// apart. A clone with the remotes of both can be either, so it is none, and
/// the owner is asked.
#[test]
fn a_clone_goes_to_the_one_of_two_that_it_is_of() {
    let clones: [(&[&str], [bool; 2]); 3] = [
        (&[FORKED], [false, true]),
        (&[REMOTE], [true, false]),
        (&[FORKED, REMOTE], [false, false]),
    ];
    let ways = WAYS_APART.iter().copied().chain([SPLIT_OFF]);
    for ((way, answered), fork) in ways.flat_map(|way| [(way, "P001"), (way, "P002")]) {
        for ((shows, is_it), both) in clones.map(|c| [(c, true), (c, false)]).concat() {
            let of = format!("{way}, the fork is {fork}, {shows:?}, {both}");
            let mut d = owner("sp-clone", 3);
            let origin = if fork == "P001" { "P002" } else { "P001" };
            d[0].project(origin, "kettle", &json!({}));
            d[0].shows(origin, &[1], &[REMOTE]);
            d[0].project(fork, "fork", &json!({}));
            answered(&mut d[0], "P002", "P001");
            d[0].shows(fork, &[1], &[FORKED, REMOTE]);
            d[1].project("P007", "mine", &json!({}));
            d[1].shows("P007", &[1], shows);
            // What is in no memory is not spoken of.
            if both || is_it[0] {
                writes_in(&mut d[0], 1, origin);
            }
            if both || is_it[1] {
                writes_in(&mut d[0], 2, fork);
            }
            writes_in(&mut d[1], 3, "P007");
            sync(&mut d, 0, 1);
            let is = d[0].is_in(3).0;
            assert_eq!([is == origin, is == fork], is_it, "{of}: {is}");
            let there = [1, 2].map(|n| d[1].is_in(n).0 == "P007");
            assert_eq!(there, is_it, "{of}");
            if !both && is_it == [false, false] {
                // Nobody was told of the two.
                continue;
            }
            // One that hears of it from the second, and was not told of it by
            // the first, takes none for the other.
            for (clone, id) in [(REMOTE, "P008"), (FORKED, "P009")] {
                d[2].project(id, "third", &json!({}));
                d[2].shows(id, &[1], &[clone]);
            }
            writes_in(&mut d[2], 4, "P008");
            writes_in(&mut d[2], 5, "P009");
            sync(&mut d, 1, 2);
            assert_ne!(d[2].is_in(1).0, "P009", "{of}");
            assert_ne!(d[2].is_in(2).0, "P008", "{of}");
            assert_ne!(d[1].is_in(4).0, d[1].is_in(5).0, "{of}");
            let wrong = [
                is_it[1] && d[1].is_in(4).0 == "P007",
                is_it[0] && d[1].is_in(5).0 == "P007",
            ];
            assert_eq!(wrong, [false, false], "{of}");
        }
    }
}

/// The fork is told apart when the original is one project on both devices
/// already, and the clone there has got the remote of the fork as well.
#[test]
fn a_fork_told_apart_later_joins_nothing_that_is_the_original() {
    for is_heard in [false, true] {
        let mut d = owner("sp-fork-later", 2);
        for (at, id) in [(0, "P001"), (1, "P007")] {
            d[at].project(id, "kettle", &json!({}));
            d[at].shows(id, &[1], &[REMOTE]);
        }
        writes_in(&mut d[0], 1, "P001");
        if is_heard {
            writes_in(&mut d[1], 2, "P007");
        }
        sync(&mut d, 0, 1);
        assert_eq!(d[1].is_in(1).0, "P007");
        d[1].shows("P007", &[1], &[FORKED]);
        d[0].project("P002", "fork", &json!({}));
        d[0].splits_off("P002");
        d[0].shows("P002", &[1], &[FORKED, REMOTE]);
        writes_in(&mut d[0], 3, "P002");
        writes_in(&mut d[1], 4, "P007");
        sync(&mut d, 0, 1);
        assert_ne!(d[1].is_in(3).0, "P007", "{is_heard}");
        assert_eq!(d[0].is_in(4).0, "P001", "{is_heard}");
        sync(&mut d, 0, 1);
    }
}

/// `project new` leaves the remotes of the fork with the project that its
/// checkout was in before. Then nothing tells the two apart, and one that
/// comes is neither.
#[test]
fn two_that_were_split_and_show_the_same_take_nothing() {
    // Where a clone of each is here, those tell the two apart.
    for (shows, is_here) in [
        (&[FORKED, REMOTE][..], false),
        (&[REMOTE], false),
        (&[FORKED], false),
        (&[FORKED, REMOTE], true),
        (&[REMOTE], true),
        (&[FORKED], true),
    ] {
        let mut d = owner("sp-split-same", 2);
        if is_here {
            is_a_clone_of(&mut d[0], ["K001", "P001", "/w/kettle"], &[REMOTE]);
            is_a_clone_of(&mut d[0], ["K002", "P002", "/w/fork"], &[FORKED, REMOTE]);
        }
        for id in ["P001", "P002"] {
            d[0].project(id, "kettle", &json!({}));
            d[0].shows(id, &[1], &[FORKED, REMOTE]);
        }
        d[0].splits_off("P002");
        d[1].project("P007", "mine", &json!({}));
        d[1].shows("P007", &[1], shows);
        writes_in(&mut d[0], 1, "P001");
        writes_in(&mut d[0], 2, "P002");
        writes_in(&mut d[1], 3, "P007");
        sync(&mut d, 0, 1);
        let is_one = is_here && shows.len() == 1;
        let it = [is_one && shows == [REMOTE], is_one && shows == [FORKED]];
        let there = [1, 2].map(|n| d[1].is_in(n).0 == "P007");
        assert_eq!(there, it, "{shows:?}, {is_here}");
        let is = d[0].is_in(3).0;
        assert_eq!(
            [is == "P001", is == "P002"],
            it,
            "{shows:?}, {is_here}: {is}"
        );
    }
}

/// Two that the owner told apart and joined again are one like any other, on
/// all devices, whichever of them stands and wherever they were told apart.
#[test]
fn two_that_were_joined_again_are_one_like_any_other() {
    let ways = WAYS_APART.iter().copied().chain([SPLIT_OFF]);
    for ((way, answered), stays) in ways.flat_map(|way| [(way, "P001"), (way, "P002")]) {
        for was_told in [false, true] {
            let of = format!("{way}, {stays}, {was_told}");
            let mut d = owner("sp-joined-again", 3);
            for (id, remotes) in [("P001", &[REMOTE][..]), ("P002", &[FORKED, REMOTE])] {
                d[0].project(id, "kettle", &json!({}));
                d[0].shows(id, &[1], remotes);
            }
            answered(&mut d[0], "P002", "P001");
            writes_in(&mut d[0], 1, "P001");
            writes_in(&mut d[0], 2, "P002");
            if was_told {
                sync(&mut d, 0, 1);
                assert!(told_apart(&d[1]) > 0, "{of}");
            }
            let goes = if stays == "P001" { "P002" } else { "P001" };
            d[0].project(goes, "kettle", &json!({"merged_into": stays}));
            writes_in(&mut d[0], 3, stays);
            sync(&mut d, 0, 1);
            // What told them apart before stays with the one that is no more,
            // for when the two are parted.
            assert!(was_told || told_apart(&d[1]) == 0, "{of}");
            for (at, n) in [(2, 5), (1, 6)] {
                d[at].project("P009", "mine", &json!({}));
                d[at].shows("P009", &[1], &[REMOTE]);
                writes_in(&mut d[at], n, "P009");
            }
            sync(&mut d, 0, 2);
            assert_eq!(d[0].is_in(5).0, stays, "{of}");
            assert_eq!([1, 2, 3].map(|n| d[2].is_in(n).0), ["P009"; 3], "{of}");
        }
    }
}

/// How many names say here what tells two apart elsewhere.
fn told_apart(d: &Paired) -> usize {
    let of = "SELECT file_id FROM project_files WHERE file_id LIKE 'apart:%'";
    d.texts(of).len()
}

/// A repository in a folder of this machine is told to nobody, also not as
/// what tells two apart, and what a device says of a project takes the place
/// of what it said before.
#[test]
fn what_tells_two_apart_is_kept_up_and_names_no_path() {
    let mut d = owner("sp-apart-path", 2);
    let path = "local:/home/me/clients/acme/kettle.git";
    for (id, remotes) in [("P001", &[REMOTE, path][..]), ("P002", &[FORKED, REMOTE])] {
        d[0].project(id, "kettle", &json!({}));
        d[0].shows(id, &[1], remotes);
    }
    d[0].splits_off("P002");
    writes_in(&mut d[0], 1, "P001");
    writes_in(&mut d[0], 2, "P002");
    sync(&mut d, 0, 1);
    let of = "SELECT file_id FROM project_files WHERE file_id LIKE 'apart:%'";
    let said = |d: &Paired| -> Vec<String> {
        let all = d.texts(of).into_iter();
        let mut all: Vec<String> = all
            .map(|name| {
                name.split_once(' ')
                    .map_or(String::new(), |(_, of)| of.to_owned())
            })
            .collect();
        all.sort();
        all
    };
    let (alone, beside) = (format!("alone {FORKED}"), format!("beside {FORKED}"));
    assert_eq!(said(&d[1]), ["", "", &alone, &beside]);
    assert!(!d[1]
        .texts("SELECT payload FROM log")
        .concat()
        .contains("clients"));
    d[0].shows("P001", &[1], &[FORKED]);
    d[0].shows("P002", &[1], &["example.test/c/kettle"]);
    writes_in(&mut d[0], 3, "P001");
    writes_in(&mut d[0], 4, "P002");
    sync(&mut d, 0, 1);
    let c = "example.test/c/kettle";
    assert_eq!(
        said(&d[1]),
        ["", "", &format!("alone {c}"), &format!("beside {c}")]
    );
}

/// Nobody is asked about two that what was said tells apart.
#[test]
fn what_is_told_apart_is_not_asked_about() {
    let mut d = owner("sp-apart-asked", 2);
    d[0].project("P001", "kettle", &json!({}));
    d[0].shows("P001", &[1], &[REMOTE]);
    d[0].project("P002", "fork", &json!({}));
    d[0].splits_off("P002");
    d[0].shows("P002", &[1], &[FORKED, REMOTE]);
    d[1].project("P007", "mine", &json!({}));
    d[1].shows("P007", &[1], &[REMOTE]);
    is_open_at(&mut d[1], ["K001", "P007", "/w/there"]);
    writes_in(&mut d[0], 1, "P001");
    writes_in(&mut d[0], 2, "P002");
    sync(&mut d, 0, 1);
    assert_eq!(d[1].is_in(1).0, "P007");
    assert_eq!(d[1].texts("SELECT id FROM proposals"), Vec::<String>::new());
}

/// Two that show the same and were told apart by an answer: nothing says which
/// of them a clone elsewhere is of, so it is neither, and the owner is asked.
#[test]
fn a_clone_of_two_that_show_the_same_is_asked_about() {
    for (way, answered) in WAYS_APART {
        let mut d = owner(&format!("sp-clone-same-{way}"), 2);
        for id in ["P001", "P002"] {
            d[0].project(id, "kettle", &json!({}));
            d[0].shows(id, &[1], &[REMOTE]);
        }
        answered(&mut d[0], "P002", "P001");
        d[1].project("P007", "mine", &json!({}));
        d[1].shows("P007", &[1], &[REMOTE]);
        writes_in(&mut d[0], 1, "P001");
        writes_in(&mut d[0], 2, "P002");
        writes_in(&mut d[1], 3, "P007");
        sync(&mut d, 0, 1);
        let is_apart = |id: String| !matches!(id.as_str(), "P001" | "P002" | "P007");
        assert!(is_apart(d[0].is_in(3).0), "{way}");
        assert!(
            [1, 2].map(|n| d[1].is_in(n).0).into_iter().all(is_apart),
            "{way}"
        );
    }
}

type Answered = fn(&mut Paired, &str, &str);

const SPLIT_OFF: (&str, Answered) = ("split", |d, id, _| d.splits_off(id));

/// How the owner says that a project is not the other: at its first sight, of
/// one that came from elsewhere, or by taking the two apart again.
const WAYS_APART: [(&str, Answered); 3] = [
    ("seen", |d, id, other| {
        answers_new(d, "first_sight", &json!({}), other);
        d.records(
            "resolution_new",
            &[("project", id), ("proposal", "pr_1"), ("principal", "user")],
        );
    }),
    ("came", |d, id, other| {
        answers_new(d, "import", &json!({"imported_project": id}), other);
    }),
    ("parted", |d, id, other| {
        d.records("project_unmerged", &[("project", id), ("was_into", other)]);
    }),
];

fn answers_new(d: &mut Paired, kind: &str, evidence: &Value, other: &str) {
    d.put(
        "proposal",
        &json!({"id": "pr_1", "checkout": "k_1", "kind": kind, "candidates_json": [other],
            "evidence_json": evidence, "reason": "x",
            "line": "Q", "state": "answered", "answer": "new", "answered_by": "x",
            "signature_json": null, "opened": AT}),
    );
}

/// A folder becomes a boundary on its own device. What somebody was in here,
/// or what a third device has as well, is in that folder and stays outside.
#[test]
fn a_boundary_takes_nothing_in_that_others_are_in() {
    for is_here in [false, true] {
        let mut d = owner(&format!("sp-wall-inner-{is_here}"), 3);
        d[0].project("P001", "mono", &json!({"folder": 1}));
        d[0].project("P002", "part", &json!({"parent": "P001"}));
        d[0].shows("P002", &[1], &[REMOTE]);
        d[0].project("P003", "alone", &json!({"parent": "P001"}));
        writes_in(&mut d[0], 1, "P002");
        writes_in(&mut d[0], 5, "P003");
        sync(&mut d, 0, 1);
        let part = d[1].is_in(1).0;
        if is_here {
            writes_in(&mut d[1], 2, &part);
        } else {
            d[2].project("P009", "part", &json!({}));
            d[2].shows("P009", &[1], &[REMOTE]);
            writes_in(&mut d[2], 2, "P009");
            sync(&mut d, 2, 1);
            assert_eq!(d[1].is_in(2).0, part);
        }
        let mono = json!({"folder": 1, "boundary": 1, "tenant": "P001"});
        d[0].project("P001", "mono", &mono);
        for (id, name) in [("P002", "part"), ("P003", "alone")] {
            let inner = json!({"parent": "P001", "tenant": "P001"});
            d[0].project(id, name, &inner);
        }
        writes_in(&mut d[0], 3, "P002");
        sync(&mut d, 0, 1);
        let walls = [2, 3, 5].map(|n| wall(&d[1], n));
        assert_eq!(walls, ["none", "mono", "mono"], "{is_here}");
    }
}

/// A project that shows nothing goes from one boundary to another and back,
/// and is one project in each.
#[test]
fn a_project_is_one_in_each_boundary() {
    let mut d = owner("sp-wall-two", 2);
    for (id, name) in [("P001", "one"), ("P002", "two")] {
        let row = json!({"folder": 1, "boundary": 1, "tenant": id});
        d[0].project(id, name, &row);
    }
    for (n, tenant) in [(1, "P001"), (2, "P002"), (3, "P001"), (4, "P002")] {
        d[0].project("P003", "app", &json!({"tenant": tenant}));
        writes_in(&mut d[0], n, "P003");
        sync(&mut d, 0, 1);
    }
    let walls = [1, 2, 3, 4].map(|n| wall(&d[1], n));
    assert_eq!(walls, ["one", "two", "one", "two"]);
    assert_eq!(d[1].known(), ["app", "app", "one", "two"]);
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
        json!({"tenant": "P999"}),
        json!({"parent": "P999"}),
        json!({"tenant": "global"}),
        json!({"parent": "", "tenant": ""}),
        json!({"boundary": 1, "tenant": "P001", "parent": "P999"}),
        json!({"parent": "P001"}),
        json!({"tenant": "P001"}),
        json!({"parent": "P002", "tenant": "P002"}),
    ];
    for (n, more) in odd.iter().enumerate() {
        let mut d = owner(&format!("sp-odd-{n}"), 2);
        d[0].project("P001", "app", more);
        d[0].shows("P001", &[1], &[REMOTE]);
        d[0].project(
            "P002",
            "in it",
            &json!({"parent": "P001", "tenant": "P001"}),
        );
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

/// Somebody was in the project here when it came to be in a boundary on its
/// own device, and nothing it shows has changed. It is another one here then.
#[test]
fn a_boundary_holds_where_somebody_was_in_the_project() {
    let mut d = owner("sp-wall-checkout", 2);
    d[0].project("P001", "kettle", &json!({}));
    d[0].shows("P001", &[1], &[REMOTE]);
    d[0].write(1, "text 1");
    d[0].home(1, "P001");
    sync(&mut d, 0, 1);
    let there = d[1].is_in(1).0;
    d[1].put(
        "checkout",
        &json!({"id": "K001", "project": there, "machine": "M1", "kind": "primary",
            "object_device": null, "object_inode": null, "object_birth": null,
            "common_device": null, "common_inode": null, "common_birth": null,
            "git_dir": null, "token": null, "token_status": "absent", "stamps_json": [],
            "last_head": null, "branch": null, "remotes_json": [], "manifest_json": null,
            "legacy": 0, "retired": 0, "registered": AT, "unresolved_json": null}),
    );
    let wall = json!({"folder": 1, "boundary": 1, "tenant": "P002"});
    d[0].project("P002", "private", &wall);
    d[0].project("P001", "kettle", &json!({"tenant": "P002"}));
    d[0].write(2, "text 2");
    d[0].home(2, "P001");
    sync(&mut d, 0, 1);
    let around = |d: &Paired, n: u64| {
        let project = d.is_in(n).0;
        d.texts(&format!(
            "SELECT coalesce(b.name, 'none') FROM projects a \
             LEFT JOIN projects b ON b.id = a.tenant WHERE a.id = '{project}'"
        ))
    };
    assert_eq!(
        [1, 2].map(|n| around(&d[1], n).concat()),
        ["none", "private"]
    );
    // And there is one of each from then on.
    d[0].write(3, "text 3");
    d[0].home(3, "P001");
    sync(&mut d, 0, 1);
    assert_eq!(d[1].is_in(3), d[1].is_in(2));
}

/// Two projects that one device made one are one on the other, under either of
/// their names there, with what was in them before.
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
    assert_eq!([2, 3].map(|n| d[1].is_in(n)), [1, 1].map(|n| d[1].is_in(n)));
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
fn is_open_at(d: &mut Paired, clone: [&str; 3]) {
    is_a_clone_of(d, clone, &[]);
}

/// The same with the remotes that the clone has now.
fn is_a_clone_of(d: &mut Paired, [checkout, id, path]: [&str; 3], remotes: &[&str]) {
    d.put(
        "checkout",
        &json!({"id": checkout, "project": id, "machine": "M1", "kind": "primary",
            "object_device": null, "object_inode": null, "object_birth": null,
            "common_device": null, "common_inode": null, "common_birth": null,
            "git_dir": null, "token": null, "token_status": "absent", "stamps_json": [],
            "last_head": null, "branch": null, "remotes_json": remotes, "manifest_json": null,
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

/// A repository that is a boundary itself, by the file in it.
fn walled(d: &mut Paired, id: &str) {
    let wall = json!({"boundary": 1, "tenant": id});
    d.project(id, "kettle", &wall);
    d.shows(id, &[1], &[REMOTE]);
    d.put(
        "project_file",
        &json!({"file_id": "bmp_K", "project": id, "evidence": "x"}),
    );
}

/// A clone of it here that the file has not reached, with a part of its own,
/// and somebody is in it.
fn clone_without_the_file(d: &mut Paired) {
    d.project("P005", "kettle here", &json!({}));
    d.shows("P005", &[1], &[REMOTE]);
    d.project("P006", "lid", &json!({"parent": "P005"}));
    d.project("P007", "ladder", &json!({}));
    is_open_at(d, ["K001", "P005", "/w/there"]);
    for (n, id) in [(11, "P005"), (12, "P006"), (13, "P007")] {
        writes_in(d, n, id);
    }
}

/// The questions here that are open, and the checkout each is asked in.
fn asked(d: &Paired) -> Vec<String> {
    d.texts("SELECT checkout FROM proposals WHERE state = 'open' ORDER BY id")
}

/// The file came to the clone and says that it is a boundary, with its part.
fn gets_the_file(d: &mut Paired) {
    walled(d, "P005");
    d.project(
        "P005",
        "kettle here",
        &json!({"boundary": 1, "tenant": "P005"}),
    );
    d.project("P006", "lid", &json!({"parent": "P005", "tenant": "P005"}));
}

/// A repository is a boundary on one device, and the clone on the other has
/// not got the file yet that says so. What comes from it waits behind a
/// boundary of its own, and the owner is asked once. The clone stays what it
/// is. Once it has the file, what comes is in the clone, and what came before
/// as soon as the owner says it. So it is where the boundary is made after the
/// first exchange, and on a third device.
#[test]
fn what_is_behind_a_boundary_waits_for_the_file() {
    for is_later in [false, true] {
        for is_said in [false, true] {
            let mut d = owner(&format!("sp-own-wall-{is_later}-{is_said}"), 3);
            clone_without_the_file(&mut d[1]);
            clone_without_the_file(&mut d[2]);
            d[0].project("P001", "kettle", &json!({}));
            d[0].shows("P001", &[1], &[REMOTE]);
            let here = pair("P005", "kettle here");
            if is_later {
                writes_in(&mut d[0], 1, "P001");
                sync(&mut d, 0, 1);
                assert_eq!(d[1].is_in(1), here);
            }
            walled(&mut d[0], "P001");
            for n in [2, 3] {
                writes_in(&mut d[0], n, "P001");
                sync(&mut d, 0, 1);
                sync(&mut d, 1, 2);
            }
            for one in &d[1..] {
                assert_eq!(
                    [2, 3, 11, 12, 13].map(|n| wall(one, n)),
                    ["kettle", "kettle", "none", "none", "none"]
                );
                assert_eq!(one.is_in(2), one.is_in(3));
                assert_eq!(asked(one), ["K001"], "{is_later} {is_said}");
            }
            assert_eq!(d[0].is_in(11), pair("P001", "kettle"));
            let waits = d[1].is_in(2).0;
            if is_said {
                let into = json!({"merged_into": "P005", "boundary": 1, "tenant": waits});
                d[1].project(&waits, "kettle", &into);
            }
            gets_the_file(&mut d[1]);
            for n in [4, 5] {
                writes_in(&mut d[0], n, "P001");
                sync(&mut d, 0, 1);
            }
            let is_it = if is_said { "P005" } else { "none" };
            assert_eq!(merged(&d[1], &waits), is_it);
            assert_eq!([4, 5].map(|n| d[1].is_in(n)), [here.clone(), here]);
            assert_eq!(wall(&d[1], 4), "kettle here");
            let kettles = "SELECT id FROM projects WHERE merged_into IS NULL AND boundary";
            assert_eq!(d[1].texts(kettles).len(), 2 - usize::from(is_said));
            assert_eq!(asked(&d[1]), ["K001"]);
        }
    }
}

/// The owner says that what waits is not the clone here. The file changes
/// nothing about that.
#[test]
fn what_the_owner_kept_apart_stays_apart() {
    let mut d = owner("sp-own-wall-new", 2);
    clone_without_the_file(&mut d[1]);
    walled(&mut d[0], "P001");
    writes_in(&mut d[0], 1, "P001");
    sync_at_home(&mut d);
    let waits = d[1].is_in(1);
    let of = "SELECT id FROM proposals";
    let id = d[1].texts(of).concat();
    let evidence = json!({"imported_project": waits.0});
    d[1].put(
        "proposal",
        &json!({"id": id, "checkout": "K001", "kind": "import", "candidates_json": ["P005"],
            "evidence_json": evidence, "reason": "x", "line": "x", "state": "answered",
            "answer": "new", "answered_by": "x", "signature_json": null, "opened": AT}),
    );
    gets_the_file(&mut d[1]);
    writes_in(&mut d[0], 2, "P001");
    sync(&mut d, 0, 1);
    assert_eq!(d[1].is_in(2), waits);
}

/// The owner joined the two, and then took the boundary away here. It stays
/// so, and what comes is in the clone, by way of a third device as well.
#[test]
fn a_boundary_that_was_taken_away_here_stays_away() {
    let mut d = owner("sp-own-wall-lifted", 3);
    clone_without_the_file(&mut d[1]);
    walled(&mut d[0], "P001");
    writes_in(&mut d[0], 1, "P001");
    sync(&mut d, 0, 1);
    let waits = d[1].is_in(1).0;
    let into = json!({"merged_into": "P005", "boundary": 1, "tenant": waits});
    d[1].project(&waits, "kettle", &into);
    gets_the_file(&mut d[1]);
    d[1].project("P005", "kettle here", &json!({}));
    d[1].project("P006", "lid", &json!({"parent": "P005"}));
    for (n, way) in [(2, 0), (3, 2), (4, 0)] {
        writes_in(&mut d[0], n, "P001");
        if way != 0 {
            sync(&mut d, 0, way);
        }
        sync(&mut d, way, 1);
        assert_eq!(d[1].is_in(n), pair("P005", "kettle here"));
        assert_eq!([n, 11, 12].map(|n| wall(&d[1], n)), ["none"; 3]);
    }
}

/// The folder is a boundary there and a plain one here, with a clone in it.
/// What is in it there is found from nowhere outside here, and in the clone
/// once the folder is a boundary here.
#[test]
fn what_is_in_a_folder_waits_with_it() {
    let mut d = owner("sp-own-wall-folder", 2);
    workspace(&mut d[0], ["P001", "P002"]);
    plain_folder(&mut d[1], "P001");
    is_open_at(&mut d[1], ["K001", "P001", "/w/there"]);
    d[1].project("P002", "app here", &json!({}));
    d[1].shows("P002", &[1], &[REMOTE]);
    is_open_at(&mut d[1], ["K002", "P002", "/w/there/app"]);
    writes_in(&mut d[1], 11, "P002");
    for (n, id) in [(1, "P001"), (2, "P002")] {
        writes_in(&mut d[0], n, id);
    }
    sync_at_home(&mut d);
    let waits = [1, 2].map(|n| d[1].is_in(n));
    assert_ne!(waits[0].0, "P001");
    assert_eq!([1, 2, 11].map(|n| wall(&d[1], n)), ["work", "work", "none"]);
    assert_eq!(asked(&d[1]), ["K001"]);
    workspace(&mut d[1], ["P001", "P002"]);
    writes_in(&mut d[0], 3, "P002");
    sync(&mut d, 0, 1);
    assert_eq!(d[1].is_in(3), pair("P002", "app"));
    assert_eq!([0, 1].map(|n| merged(&d[1], &waits[n].0)), ["none"; 2]);
}

fn has_file(d: &mut Paired, id: &str, file: &str) {
    d.put(
        "project_file",
        &json!({"file_id": file, "project": id, "evidence": "x"}),
    );
}

/// The project that `id` was merged into.
fn merged(d: &Paired, id: &str) -> String {
    let of = "SELECT coalesce(merged_into, 'none') FROM projects WHERE id";
    d.texts(&format!("{of} = '{id}'")).concat()
}

/// Another has a copy of the file in something else, which is here as well or
/// only told of. What comes is in neither, whatever that one shows.
#[test]
fn a_copy_of_the_file_joins_nothing() {
    for (is_here, shows) in [(true, &[][..]), (false, &[]), (false, &[77])] {
        let mut d = owner(&format!("sp-own-wall-copy-{is_here}-{}", shows.len()), 3);
        clone_without_the_file(&mut d[1]);
        let wall_of = json!({"folder": 1, "boundary": 1, "tenant": "P020"});
        for one in &mut d[if is_here { 1 } else { 2 }..] {
            one.project("P020", "sheets", &wall_of);
            one.shows("P020", shows, &[]);
            has_file(one, "P020", "bmp_K");
            writes_in(one, 31, "P020");
        }
        if !is_here {
            sync(&mut d, 2, 1);
        }
        walled(&mut d[0], "P001");
        writes_in(&mut d[0], 1, "P001");
        sync(&mut d, 0, 1);
        let waits = d[1].is_in(1);
        if !shows.is_empty() {
            d[2].shows("P020", &[1], &[]);
        }
        writes_in(&mut d[2], 32, "P020");
        sync(&mut d, 2, 1);
        writes_in(&mut d[0], 2, "P001");
        sync(&mut d, 0, 1);
        assert_eq!(d[1].is_in(2), waits, "{is_here} {shows:?}");
        assert_eq!(merged(&d[1], &waits.0), "none");
    }
}

/// The clone here shares the remote only, so that no commit says that the copy
/// is another one. What comes stays where it waited, and is in the clone once
/// that has the file.
#[test]
fn a_copy_of_the_file_takes_nothing_that_waited() {
    let mut d = owner("sp-own-wall-other", 2);
    d[1].project("P005", "kettle here", &json!({}));
    d[1].shows("P005", &[2], &[REMOTE]);
    walled(&mut d[0], "P001");
    writes_in(&mut d[0], 1, "P001");
    sync(&mut d, 0, 1);
    let waits = d[1].is_in(1);
    let wall_of = json!({"boundary": 1, "tenant": "P020"});
    d[1].project("P020", "other client", &wall_of);
    d[1].shows("P020", &[77], &["example.test/b/other"]);
    has_file(&mut d[1], "P020", "bmp_K");
    for n in [2, 3] {
        writes_in(&mut d[0], n, "P001");
        sync(&mut d, 0, 1);
        assert_eq!(d[1].is_in(n), waits);
    }
}

/// A boundary that names no file waits as well, and what a plain clone says is
/// in the clone here.
#[test]
fn a_boundary_with_no_file_waits_as_well() {
    let mut d = owner("sp-own-wall-no-file", 3);
    for at in [1, 2] {
        clone_without_the_file(&mut d[at]);
    }
    let wall_of = json!({"boundary": 1, "tenant": "P001"});
    d[0].project("P001", "kettle", &wall_of);
    d[0].shows("P001", &[1], &[REMOTE]);
    writes_in(&mut d[0], 1, "P001");
    sync(&mut d, 0, 1);
    writes_in(&mut d[2], 2, "P005");
    sync(&mut d, 2, 1);
    assert_eq!([1, 2].map(|n| wall(&d[1], n)), ["kettle", "none"]);
    assert_eq!(d[1].is_in(2).0, "P005");
    assert_eq!(asked(&d[1]), ["K001"]);
}

/// The owner joined what waited with the clone, and took the two apart again.
/// Then the file changes nothing.
#[test]
fn what_the_owner_took_apart_stays_apart() {
    let mut d = owner("sp-own-wall-undo", 2);
    clone_without_the_file(&mut d[1]);
    walled(&mut d[0], "P001");
    writes_in(&mut d[0], 1, "P001");
    sync(&mut d, 0, 1);
    let waits = d[1].is_in(1).0;
    let into = json!({"merged_into": "P005", "boundary": 1, "tenant": waits});
    d[1].project(&waits, "kettle", &into);
    gets_the_file(&mut d[1]);
    writes_in(&mut d[0], 2, "P001");
    sync(&mut d, 0, 1);
    assert_eq!(d[1].is_in(2).0, "P005");
    d[1].project(&waits, "kettle", &json!({"boundary": 1, "tenant": waits}));
    let row = [
        ("project", waits.as_str()),
        ("was_into", "P005"),
        ("evidence", "x"),
    ];
    let row = row.map(|(key, value)| (PyValue::str(key), PyValue::str(value)));
    d[1].store
        .record_membership(&mut provider(), &cps("project_unmerged"), &row, None)
        .expect("recorded");
    writes_in(&mut d[0], 3, "P001");
    sync(&mut d, 0, 1);
    assert_eq!(d[1].is_in(3).0, waits);
}

/// A part with a file of its own waited with the repository, and what comes is
/// in the part here once that is a boundary, as it is where the file came
/// first. So it is where the owner joined the two repositories.
#[test]
fn a_part_is_the_part_here_once_the_file_came() {
    for (waits, is_said) in [(false, false), (true, false), (true, true)] {
        let mut d = owner(&format!("sp-own-wall-part-{waits}-{is_said}"), 2);
        walled(&mut d[0], "P001");
        let inner = json!({"parent": "P001", "tenant": "P001"});
        d[0].project("P002", "lid", &inner);
        has_file(&mut d[0], "P002", "bmp_L");
        clone_without_the_file(&mut d[1]);
        has_file(&mut d[1], "P006", "bmp_L");
        if waits {
            for (n, id) in [(1, "P001"), (2, "P002")] {
                writes_in(&mut d[0], n, id);
            }
            sync(&mut d, 0, 1);
            assert_eq!(wall(&d[1], 2), "kettle");
        }
        gets_the_file(&mut d[1]);
        if is_said {
            let [root, lid] = [1, 2].map(|n| d[1].is_in(n).0);
            let into = json!({"merged_into": "P005", "boundary": 1, "tenant": root});
            d[1].project(&root, "kettle", &into);
            let moved = json!({"parent": root, "tenant": "P005"});
            d[1].project(&lid, "lid", &moved);
        }
        for (n, id) in [(3, "P002"), (4, "P001"), (5, "P002")] {
            writes_in(&mut d[0], n, id);
            sync(&mut d, 0, 1);
        }
        let there = [3, 4, 5].map(|n| d[1].is_in(n).0);
        assert_eq!(there, ["P006", "P005", "P006"], "{waits} {is_said}");
    }
}

/// A fork is behind a boundary as the repository here is, and gets the remote
/// of that. The two stay two: only what waited looks for another project.
#[test]
fn a_fork_in_a_boundary_stays_a_fork() {
    let mut d = owner("sp-own-wall-fork", 2);
    for (at, id, name, file) in [(0, "P001", "fork", "bmp_F"), (1, "P005", "kettle", "bmp_K")] {
        let wall_of = json!({"boundary": 1, "tenant": id});
        d[at].project(id, name, &wall_of);
        has_file(&mut d[at], id, file);
    }
    d[0].shows("P001", &[1], &["example.test/me/kettle"]);
    d[1].shows("P005", &[1], &[REMOTE]);
    is_open_at(&mut d[1], ["K001", "P005", "/w/there"]);
    writes_in(&mut d[0], 1, "P001");
    sync(&mut d, 0, 1);
    let fork = d[1].is_in(1);
    assert_eq!(fork.1, "fork");
    d[0].shows("P001", &[], &[REMOTE]);
    writes_in(&mut d[0], 2, "P001");
    sync(&mut d, 0, 1);
    assert_eq!(d[1].is_in(2), fork);
    assert_eq!(merged(&d[1], &fork.0), "none");
}

/// Two devices have the folder and the clone in it, and what they have waited.
/// Whoever speaks first once the folder is a boundary here, both are the clone.
#[test]
fn two_that_waited_find_the_one_clone() {
    let mut d = owner("sp-own-wall-both", 3);
    for at in [0, 2] {
        workspace(&mut d[at], ["P001", "P002"]);
    }
    plain_folder(&mut d[1], "P001");
    d[1].project("P002", "app here", &json!({}));
    d[1].shows("P002", &[1], &[REMOTE]);
    writes_in(&mut d[0], 1, "P002");
    sync(&mut d, 0, 1);
    workspace(&mut d[1], ["P001", "P002"]);
    for (n, at) in [(2, 2), (3, 0), (4, 2), (5, 0)] {
        writes_in(&mut d[at], n, "P002");
        sync(&mut d, at, 1);
    }
    assert_eq!([2, 3, 4, 5].map(|n| d[1].is_in(n).0), ["P002"; 4]);
}

/// The part is a boundary itself, and neither is one here. Each waits for its
/// own file, which is the part's here when it comes, and nobody else's.
#[test]
fn a_boundary_in_one_that_waits_does_as_well() {
    let mut d = owner("sp-own-wall-nested", 2);
    walled(&mut d[0], "P001");
    let inner = json!({"parent": "P001", "boundary": 1, "tenant": "P002"});
    d[0].project("P002", "lid", &inner);
    has_file(&mut d[0], "P002", "bmp_L");
    clone_without_the_file(&mut d[1]);
    for (n, id) in [(1, "P001"), (2, "P002")] {
        writes_in(&mut d[0], n, id);
    }
    sync(&mut d, 0, 1);
    assert_eq!([1, 2].map(|n| wall(&d[1], n)), ["kettle", "lid"]);
    let files = "SELECT file_id FROM project_files WHERE file_id LIKE 'bmp%'";
    assert_eq!(d[1].texts(files), Vec::<String>::new());
    gets_the_file(&mut d[1]);
    let inner = json!({"parent": "P005", "boundary": 1, "tenant": "P006"});
    d[1].project("P006", "lid", &inner);
    has_file(&mut d[1], "P006", "bmp_L");
    for n in [3, 4] {
        writes_in(&mut d[0], n, "P002");
        sync(&mut d, 0, 1);
        assert_eq!(d[1].is_in(n).0, "P006");
    }
}

/// The clone was only seen at another commit. The file and the remote say it.
#[test]
fn what_waits_needs_no_commit_in_common() {
    let mut d = owner("sp-own-wall-remote", 2);
    d[1].project("P005", "kettle here", &json!({}));
    d[1].shows("P005", &[2], &[REMOTE]);
    is_open_at(&mut d[1], ["K001", "P005", "/w/there"]);
    walled(&mut d[0], "P001");
    writes_in(&mut d[0], 1, "P001");
    sync(&mut d, 0, 1);
    assert_eq!(wall(&d[1], 1), "kettle");
    let wall_of = json!({"boundary": 1, "tenant": "P005"});
    d[1].project("P005", "kettle here", &wall_of);
    has_file(&mut d[1], "P005", "bmp_K");
    writes_in(&mut d[0], 2, "P001");
    sync(&mut d, 0, 1);
    assert_eq!(d[1].is_in(2).0, "P005");
}

/// Two repositories come from one template, with one file. Each waits by
/// itself, and what a plain clone elsewhere says is in the clone here.
#[test]
fn two_with_one_file_wait_apart() {
    let mut d = owner("sp-own-wall-two", 4);
    const PAN: &str = "example.test/a/pan";
    for (id, name, at, remote) in [("P005", "kettle", 1, REMOTE), ("P006", "pan", 7, PAN)] {
        d[1].project(id, name, &json!({}));
        d[1].shows(id, &[at], &[remote]);
    }
    walled(&mut d[0], "P001");
    let wall_of = json!({"boundary": 1, "tenant": "P001"});
    d[2].project("P001", "pan there", &wall_of);
    d[2].shows("P001", &[7], &[PAN]);
    has_file(&mut d[2], "P001", "bmp_K");
    d[3].project("P001", "kettle plain", &json!({}));
    d[3].shows("P001", &[1], &[REMOTE]);
    for n in 0..3 {
        for from in [0, 2, 3] {
            writes_in(&mut d[from], 1 + n + 10 * from as u64, "P001");
            sync(&mut d, from, 1);
        }
    }
    let of = |n: u64| [1, 2, 3].map(|at| d[1].is_in(at + 10 * n).0);
    assert!(of(0).iter().all(|one| *one == of(0)[0]));
    assert!(of(2).iter().all(|one| *one == of(2)[0]));
    assert_eq!([wall(&d[1], 1), wall(&d[1], 21)], ["kettle", "pan there"]);
    assert_eq!(of(3), ["P005"; 3]);
}

/// No device says that one is in a boundary that is none.
#[test]
fn a_boundary_that_is_none_costs_the_project() {
    let mut d = owner("sp-no-wall", 2);
    d[0].project("P001", "work", &json!({"folder": 1}));
    d[0].project("P002", "app", &json!({"tenant": "P001"}));
    writes_in(&mut d[0], 1, "P002");
    sync(&mut d, 0, 1);
    assert_eq!(
        (d[1].is_in(1).1, wall(&d[1], 1)),
        ("app".into(), "none".into())
    );
}

/// A memory whose project is described badly is taken, into a project for
/// what is from there.
#[test]
fn a_bad_description_costs_the_project_only() {
    let mut d = unpaired("sp-bad");
    d.write(1, "the kettle");
    let name = |key: &str, tag: &str| format!("sync:{}:{}", key.repeat(64), tag.repeat(32));
    let good = json!({"name": "notes", "known": [name("a", "1")], "file_ids": [], "witnesses": [],
        "remotes": [], "folder": false, "boundary": false, "parent": null, "wall": null,
        "apart": null});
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
        (with("wall", json!(0)), json!(0)),
        (with("wall", json!(3)), json!(0)),
        (with("wall", json!("0")), json!(0)),
        (with("apart", json!(false)), json!(0)),
        (with("apart", json!({"alone": []})), json!(0)),
        (with("apart", json!({"alone": [7], "beside": []})), json!(0)),
        (
            with("apart", json!({"alone": [], "beside": [long]})),
            json!(0),
        ),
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
