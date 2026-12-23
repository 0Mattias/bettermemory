//! Which project a memory is in, once it went to another device.

mod common;

use bettermemory_core::membership_records::records::{Checkout, View};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::exchange::{run, Allowed, Lend, Part, Report};
use bettermemory_core::store::open::WritableStore;
use bettermemory_core::store::projects::Here;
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
        d[1].put(
            "checkout",
            &json!({"id": id, "project": "P001", "machine": "M1", "kind": "primary",
                "object_device": null, "object_inode": null, "object_birth": null,
                "common_device": null, "common_inode": null, "common_birth": null,
                "git_dir": null, "token": null, "token_status": "absent", "stamps_json": [],
                "last_head": null, "branch": null, "remotes_json": [], "manifest_json": null,
                "legacy": 0, "retired": 0, "registered": AT, "unresolved_json": null}),
        );
        d[1].put(
            "checkout_view",
            &json!({"checkout": id, "machine": "M1", "path": path, "first_seen": AT,
                "last_seen": AT, "seen_order": 1}),
        );
    }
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
    assert_eq!(d[1].is_in(1).1, "kettle");
    let asked =
        d[1].texts("SELECT checkout || kind || state || candidates_json || line FROM proposals");
    assert_eq!(asked.len(), 1);
    assert!(
        asked[0].starts_with("K002importopen[\"P001\"]"),
        "{asked:?}"
    );
    assert!(asked[0].contains("from \"d0\""), "{asked:?}");
    d[1].sound();
}

/// A memory whose project is described badly is taken, into a project for
/// what is from there.
#[test]
fn a_bad_description_costs_the_project_only() {
    let mut d = unpaired("sp-bad");
    d.write(1, "the kettle");
    let good = json!({"name": "notes", "known": ["sync:x:P1"], "file_ids": [], "witnesses": [],
        "remotes": [], "folder": false, "boundary": false, "parent": null});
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
        (with("known", json!(["sync:x:"])), json!(0)),
        (with("known", Value::Null), json!(0)),
        (with("file_ids", json!(["sync:y:P1"])), json!(0)),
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
