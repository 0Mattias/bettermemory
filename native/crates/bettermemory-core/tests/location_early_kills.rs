//! Cases a plausible wrong `location_early` fails: the closures fit
//! `location_resolve::caller`'s hands as they are, the views are chosen
//! by first sighting and never by device, a view path that does not
//! encode is passed over as gone by the real `earliest_naming` (never a
//! decline), a text spelled otherwise than its bytes decode keeps its
//! spelling in the record and in `view_path`, and `_machineless` keys its
//! location as `view_path` spells the cwd.

mod common;
mod location_early_support;
mod location_resolve_support;

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::capture::location::Location;
use bettermemory_core::capture::{Capture, State};
use bettermemory_core::checkout_token::Lineage;
use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::gitfile_rule::bounded::Hung;
use bettermemory_core::gitfile_rule::follow::{fsencode, PinPaths};
use bettermemory_core::gitfile_rule::gitdir::{Ctx, Failure};
use bettermemory_core::gitsystem::record::surrogateescape;
use bettermemory_core::location_early::{
    earlier_tree, earliest_naming_text, machineless, realpath_text, view_path_live,
};
use bettermemory_core::location_probe::Declined;
use bettermemory_core::location_resolve::{
    caller, CallerModel, Capturer, Hands, Machineless, Policy, Process, RecordHome, Request,
    TokenWriter,
};
use bettermemory_core::machine::MachineIdentity;
use bettermemory_core::membership_records::records::Checkout;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::store::caller::Resolution;
use bettermemory_core::unicode::cps;
use location_early_support::{
    capture, checkout, res, run_earlier, run_machineless, Fail, Log, Pins,
};
use serde_json::{json, Value};

/// A model with `checkouts()` and `machine`, as `Membership` has them.
struct Model {
    machine: PyStr,
    held: Vec<Checkout>,
    log: Log,
}

impl Model {
    fn checkouts(&self) -> Result<Vec<Checkout>, Fail> {
        self.log.borrow_mut().push(json!(["checkouts"]));
        Ok(self.held.clone())
    }
}

impl CallerModel for Model {
    type Error = Fail;
    fn record_machine(&mut self, _: &MachineIdentity) -> Result<(), Fail> {
        Ok(())
    }
    fn resolve(&mut self, loc: &Location, _: Option<&[u32]>, _: bool) -> Result<Resolution, Fail> {
        self.log
            .borrow_mut()
            .push(json!(["resolve", loc.cwd.len()]));
        Ok(res(&json!({"o": "silent", "p": "p", "c": "k0"})))
    }
    fn session_resolution(
        &mut self,
        _: &Location,
        _: &Resolution,
        _: &[u32],
    ) -> Result<Option<Resolution>, Fail> {
        Ok(None)
    }
    fn unresolved_home(&mut self, _: &Location, _: Option<&[u32]>) -> Result<RecordHome, Fail> {
        panic!("not asked")
    }
    fn add_witness(
        &mut self,
        _: &[u32],
        _: &[u32],
        _: &[u32],
        _: Option<&[u32]>,
    ) -> Result<(), Fail> {
        Ok(())
    }
}

/// A capture cache answering a kept-apart tree's first record.
struct Captures {
    log: Log,
}

impl Capturer for Captures {
    fn capture(&mut self, cwd: &[u32], _: bool, _: f64, use_cache: bool) -> Capture {
        self.log
            .borrow_mut()
            .push(json!(["capture", cwd.len(), use_cache]));
        capture(&json!({"tr": true, "g": "/g/wt", "key": ["5", "100", "77"], "root": "/later"}))
    }
    fn forget(&mut self, _: &[u32]) {
        self.log.borrow_mut().push(json!(["forget"]));
    }
}

fn request(identity: Option<MachineIdentity>) -> Request {
    Request {
        store_path: cps("/s"),
        policy: Policy {
            write_token: false,
            strict: false,
        },
        cwd: Some(cps("/later")),
        session: Some(cps("s1")),
        identity,
        budget: 0.3,
    }
}

fn remint(_: &[u32], _: bool, _: bool, _: Option<Lineage>) -> (Option<PyStr>, PyStr) {
    (None, cps("n/a"))
}

#[test]
fn earlier_tree_is_the_hands_closure_as_it_is() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let pins = Pins {
        log: log.clone(),
        pin: None,
        put: true,
    };
    let held = vec![checkout(
        0,
        &json!({"key": ["9", "100", "77"], "v": [["m1", "/first", "2026-01-01", 0]]}),
    )];
    let mut captures = Captures { log: log.clone() };
    let process = Process::default();
    let req = request(Some(location_resolve_support::identity("m1")));
    let l = log.clone();
    let hands = Hands {
        open_machine: || -> Result<MachineIdentity, ()> { panic!("an identity is given") },
        capturer: &mut captures,
        new_model: |id: &MachineIdentity, _: Option<&[u32]>, _: Option<TokenWriter<'_>>| {
            Ok(Model {
                machine: id.id.clone(),
                held,
                log: l,
            })
        },
        remint,
        earlier_tree: |m: &Model, cap: &Capture| {
            earlier_tree(
                || m.checkouts(),
                &m.machine,
                cap,
                |views: &[PyStr], tree: Option<&[u32]>, _: &[u32]| {
                    assert_eq!(views, [cps("/first")]);
                    assert_eq!(tree, Some(cps("/later").as_slice()));
                    Ok(Some(views[0].clone()))
                },
                &pins,
            )
        },
        machineless: |_: Machineless<'_, ()>| -> Result<_, Fail> { panic!("a machine") },
        _model: std::marker::PhantomData,
    };
    let got = caller(&process, &req, None, hands).unwrap();
    assert_eq!(got.resolution.checkout, Some(cps("k0")));
    let calls = log.borrow().clone();
    assert_eq!(
        calls,
        vec![
            json!(["capture", 6, true]),
            json!(["checkouts"]),
            json!(["recorded", "/g/wt"]),
            json!(["put", "/g/wt", "/first", null]),
            json!(["forget"]),
            json!(["capture", 6, false]),
            json!(["resolve", 2]),
        ]
    );
}

#[test]
fn machineless_is_the_hands_closure_as_it_is() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let mut captures = Captures { log: log.clone() };
    let process = Process::default();
    let req = request(None);
    let l = log.clone();
    let hands = Hands {
        open_machine: || -> Result<MachineIdentity, &'static str> { Err("no state") },
        capturer: &mut captures,
        new_model: |_: &MachineIdentity, _: Option<&[u32]>, _: Option<TokenWriter<'_>>| {
            Err(Fail::Raised)
        },
        remint,
        earlier_tree: |_: &Model, _: &Capture| -> Result<bool, Fail> { panic!("no capture") },
        machineless: |m: Machineless<'_, &'static str>| {
            let text = cps(m.error);
            machineless(
                m,
                &text,
                |p: &[u32]| Ok([cps("/v"), p.to_vec()].concat()),
                |_: Option<&[u32]>| {
                    Ok(Model {
                        machine: cps("<no machine>"),
                        held: vec![],
                        log: l,
                    })
                },
                &process,
                false,
            )
        },
        _model: std::marker::PhantomData,
    };
    let got = caller(&process, &req, None, hands).unwrap();
    assert_eq!(got.location.cwd, cps("/v/later"));
    assert_eq!(got.location.machine, cps("<no machine>"));
    assert_eq!(
        got.location.detail,
        cps("this machine's state directory could not be opened: no state")
    );
    assert_eq!(got.location.state, State::Indeterminate);
    assert!(got.history.is_none());
    // No capture was made: the machine failed first.
    assert_eq!(log.borrow().clone(), vec![json!(["resolve", 8])]);
}

fn case_of(ks: Value, nm: Value) -> Value {
    json!({
        "k": "earlier",
        "cap": {"tr": true, "g": "/g/wt", "key": ["5", "100", "77"], "root": "/w"},
        "ks": ks, "nm": nm, "put": true,
    })
}

fn named(got: &Value) -> Value {
    got["calls"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c[0] == "naming")
        .map_or(Value::Null, |c| c[1].clone())
}

#[test]
fn views_go_by_first_sighting_before_order() {
    // Sorting by order first would put `/late` (order 0) before `/early`.
    let ks = json!([{"key": ["5", "100", "77"], "v": [
        ["m1", "/late", "2026-05", 0], ["m1", "/early", "2026-01", 7]
    ]}]);
    assert_eq!(
        named(&run_earlier(&case_of(ks, Value::Null))),
        json!(["/early", "/late"])
    );
}

#[test]
fn views_are_found_on_any_device_and_never_by_device() {
    // The capture's device is 5; a checkout recorded on device 9 with the
    // same inode and birth is the same git directory after a remount, and
    // one on device 5 with another inode is not.
    let ks = json!([
        {"key": ["9", "100", "77"], "v": [["m1", "/remounted", "2026", 0]]},
        {"key": ["5", "101", "77"], "v": [["m1", "/same-device", "2026", 0]]},
        {"key": ["5", "100", "70"], "v": [["m1", "/reused-inode", "2026", 0]]}
    ]);
    assert_eq!(
        named(&run_earlier(&case_of(ks, Value::Null))),
        json!(["/remounted"])
    );
}

#[test]
fn only_this_machines_views_are_given() {
    let ks = json!([{"key": ["5", "100", "77"], "v": [
        ["m2", "/theirs", "2020", 0], ["m1", "/ours", "2026", 1]
    ]}]);
    assert_eq!(
        named(&run_earlier(&case_of(ks, Value::Null))),
        json!(["/ours"])
    );
}

#[test]
fn first_seen_compares_by_code_point_not_utf16() {
    let ks = json!([{"key": ["5", "100", "77"], "v": [
        ["m1", "/astral", "\u{1f600}", 0], ["m1", "/bmp", "\u{ff61}", 1]
    ]}]);
    assert_eq!(
        named(&run_earlier(&case_of(ks, Value::Null))),
        json!(["/bmp", "/astral"])
    );
}

#[test]
fn texts_that_do_not_encode_reach_naming_as_given() {
    // `_earlier_tree` hands the store's texts on as they are: a view, a
    // root or a git directory that does not encode is `earliest_naming`'s
    // to read (its `_view` reads such a view as gone).
    for (root, git_dir, path) in [
        (json!("/w"), json!("/g"), json!({"cps": [47, 0xd800]})),
        (json!({"cps": [47, 0xdbff]}), json!("/g"), json!("/v")),
        (json!("/w"), json!({"cps": [47, 0xdc7f]}), json!("/v")),
    ] {
        let c = json!({
            "cap": {"tr": true, "g": git_dir, "key": ["5", "100", "77"], "root": root},
            "ks": [{"key": ["5", "100", "77"], "v": [["m1", path, "2026", 0]]}],
            "nm": null,
        });
        let got = run_earlier(&c);
        assert_eq!(
            got,
            json!({"calls": [["checkouts"], ["naming", [path], root, git_dir]], "a": false}),
            "{c}"
        );
    }
}

#[test]
fn a_git_dir_that_does_not_encode_declines_before_the_store() {
    // No capture spells one; were a tree named for it, the record store,
    // which is asked by the encoded path, is not asked.
    let c = json!({
        "cap": {"tr": true, "g": {"cps": [47, 0xdc7f]}, "key": ["5", "100", "77"], "root": "/w"},
        "ks": [{"key": ["5", "100", "77"], "v": [["m1", "/v", "2026", 0]]}],
        "nm": "/v", "put": true,
    });
    let got = run_earlier(&c);
    assert_eq!(got["a"], "declined");
    assert_eq!(got["calls"].as_array().unwrap().len(), 2, "{got}");
}

#[test]
fn naming_and_record_errors_pass_out() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let pins = Pins {
        log: log.clone(),
        pin: None,
        put: true,
    };
    let cap = capture(&json!({"tr": true, "g": "/g", "key": ["5", "1", null], "root": "/w"}));
    let got: Result<bool, Fail> = earlier_tree(
        || Ok(vec![]),
        &cps("m1"),
        &cap,
        |_: &[PyStr], _: Option<&[u32]>, _: &[u32]| Err(Failure::Value),
        &pins,
    );
    assert_eq!(got, Err(Fail::Failure(Failure::Value)));
    assert!(log.borrow().is_empty());
    let pin = Some(PinPaths {
        git_dir: cps("/g"),
        tree: cps("/old"),
    });
    let pins = Pins {
        log: log.clone(),
        pin,
        put: false,
    };
    let got: Result<bool, Fail> = earlier_tree(
        || Ok(vec![]),
        &cps("m1"),
        &cap,
        |_: &[PyStr], _: Option<&[u32]>, _: &[u32]| Ok(Some(cps("/new"))),
        &pins,
    );
    assert_eq!(got, Ok(false));
    assert_eq!(
        log.borrow().last().unwrap(),
        &json!(["put", "/g", "/new", ["/g", "/old"]])
    );
}

/// Every byte string decodes (surrogateescape) to a text that encodes
/// back to it: a path `view_path` spells from the OS never declines.
#[test]
fn a_path_from_os_bytes_always_encodes() {
    let fs = MemFs::new(Flavour::Posix);
    let mut seed: u64 = 0x5eed_1234;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for n in 0..4000 {
        let len = (next() % 24) as usize;
        let mut bytes = vec![b'/'];
        bytes.extend((0..len).map(|_| (next() % 256) as u8).filter(|&b| b != 0));
        let text = surrogateescape(&bytes);
        assert!(text
            .iter()
            .all(|&c| !(0xd800..0xdc80).contains(&c) && !(0xdd00..0xe000).contains(&c)));
        assert_eq!(fsencode(&text).as_deref(), Some(bytes.as_slice()), "#{n}");
        let view = view_path_live(&fs, Flavour::Posix, Some(b"/c"), &text).unwrap();
        assert!(fsencode(&view).is_some(), "#{n}");
    }
    for c in 0xd800u32..0xe000 {
        let encodes = fsencode(&[u32::from(b'/'), c]).is_some();
        assert_eq!(encodes, (0xdc80..0xdd00).contains(&c), "{c:x}");
    }
}

#[test]
fn view_path_of_text_that_does_not_encode() {
    let fs = MemFs::new(Flavour::Posix);
    let p = [cps("rel/"), vec![0xd800], cps("/./y/")].concat();
    let cwd = b"/c\xff";
    let got = view_path_live(&fs, Flavour::Posix, Some(cwd), &p).unwrap();
    let want = [
        cps("/c"),
        vec![0xdcff],
        cps("/rel/"),
        vec![0xd800],
        cps("/y"),
    ]
    .concat();
    assert_eq!(got, want);
    // No working directory: the path as given (the reference's `real =
    // path`), without its trailing separator (`rstrip`).
    let got = view_path_live(&fs, Flavour::Posix, None, &p).unwrap();
    assert_eq!(got, [cps("rel/"), vec![0xd800], cps("/./y")].concat());
    let root = [cps("//"), vec![0xd800], cps("/..//")].concat();
    assert_eq!(
        view_path_live(&fs, Flavour::Posix, None, &root).unwrap(),
        cps("//")
    );
    assert_eq!(
        view_path_live(&fs, Flavour::Windows, None, &cps("C:\\w")),
        Err(Declined::NotPorted)
    );
    assert_eq!(
        view_path_live(
            &fs,
            Flavour::Windows,
            None,
            &[cps("C:\\w"), vec![0xd800]].concat()
        ),
        Err(Declined::NotPorted)
    );
}

#[test]
fn machineless_keys_on_the_view_spelling_and_declines_before_the_model() {
    let c = json!({
        "cwd": "/w/./x//", "session": "s", "text": "t", "err": [2, "t"],
    });
    let got = run_machineless(&c);
    assert_eq!(got["loc"]["cwd"], "/real/w/./x//");
    assert_eq!(got["calls"][0], json!(["vp", "/w/./x//"]));
    let process = Process::default();
    let made = std::cell::Cell::new(false);
    let given = Machineless {
        cwd: Some(&[47, 0xd800][..]),
        session: None,
        error: (),
        stand: None,
    };
    let got = machineless(
        given,
        &cps("t"),
        |_: &[u32]| Err(Declined::NotPorted),
        |_: Option<&[u32]>| {
            made.set(true);
            Ok(Model {
                machine: cps("<no machine>"),
                held: vec![],
                log: Rc::new(RefCell::new(Vec::new())),
            })
        },
        &process,
        false,
    );
    assert!(matches!(got, Err(Fail::Declined(Declined::NotPorted))));
    assert!(!made.get());
}

#[test]
fn machineless_without_a_cwd_is_no_cwd_and_never_asks_view_path() {
    let process = Process::default();
    let given = Machineless {
        cwd: None,
        session: Some(&[115][..]),
        error: (),
        stand: None,
    };
    let got = machineless(
        given,
        &cps(""),
        |_: &[u32]| -> Result<PyStr, Declined> { panic!("view_path asked") },
        |_: Option<&[u32]>| -> Result<Model, Fail> {
            Ok(Model {
                machine: cps("<no machine>"),
                held: vec![],
                log: Rc::new(RefCell::new(Vec::new())),
            })
        },
        &process,
        true,
    )
    .unwrap();
    assert_eq!(got.location.cwd, cps("<no working directory>"));
    assert_eq!(
        got.location.detail,
        cps("this machine's state directory could not be opened: ")
    );
    assert_eq!(got.location.session, Some(cps("s")));
}

/// A git directory kept apart at `/sep.git`, named by the `.git` files of
/// `/fine`, `/w`, the folder whose name is the bytes of `é`, and
/// `/real/é` (reached through the link `/lnk`).
fn kept_apart() -> MemFs {
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(
        b"/sep.git/HEAD",
        Node::File(b"ref: refs/heads/main\n".to_vec()),
    );
    fs.insert(b"/sep.git/objects", Node::Dir);
    fs.insert(b"/sep.git/refs", Node::Dir);
    fs.insert(
        b"/sep.git/config",
        Node::File(b"[core]\n\trepositoryformatversion = 0\n".to_vec()),
    );
    for at in ["/fine", "/w", "/\u{e9}", "/real/\u{e9}"] {
        fs.insert(
            format!("{at}/.git").as_bytes(),
            Node::File(b"gitdir: /sep.git\n".to_vec()),
        );
    }
    fs.insert(b"/lnk", Node::Link(b"/real".to_vec()));
    fs
}

/// `/\udcc3\udca9`: the folder `é` spelled by its bytes' escapes.
fn escaped(prefix: &str) -> PyStr {
    [cps(prefix), vec![0xdcc3, 0xdca9]].concat()
}

/// `_earlier_tree` with the real `earliest_naming` over `fs`: its answer
/// and the tree `put` is given.
fn earlier_on(fs: &MemFs, hung: &Hung, views: &[PyStr]) -> (Result<bool, Fail>, Value) {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let pins = Pins {
        log: log.clone(),
        pin: None,
        put: true,
    };
    let v: Vec<Value> = views
        .iter()
        .enumerate()
        .map(|(i, p)| json!(["m1", location_early_support::tj(p), "2026", i]))
        .collect();
    let held = vec![checkout(0, &json!({"key": ["5", "100", "77"], "v": v}))];
    let cap =
        capture(&json!({"tr": true, "g": "/sep.git", "key": ["5", "100", "77"], "root": "/w"}));
    let ctx = Ctx {
        fs,
        flavour: Flavour::Posix,
        cwd: b"/",
    };
    let got = earlier_tree(
        || Ok(held),
        &cps("m1"),
        &cap,
        |v: &[PyStr], t: Option<&[u32]>, g: &[u32]| earliest_naming_text(&ctx, hung, v, t, g),
        &pins,
    );
    let put = log
        .borrow()
        .iter()
        .find(|c| c[0] == "put")
        .map_or(Value::Null, |c| c[2].clone());
    (got, put)
}

#[test]
fn a_view_that_does_not_encode_is_passed_over_as_gone() {
    let fs = kept_apart();
    let hung = Hung::default();
    let bad = [cps("/bad"), vec![0xd800]].concat();
    let (fine, gone) = (cps("/fine"), cps("/gone"));
    for views in [
        vec![fine.clone(), bad.clone()],
        vec![bad.clone(), fine.clone()],
    ] {
        assert_eq!(earlier_on(&fs, &hung, &views), (Ok(true), json!("/fine")));
    }
    assert_eq!(
        earlier_on(&fs, &hung, &[gone, bad.clone()]),
        (Ok(false), Value::Null)
    );
    assert_eq!(
        earlier_on(&fs, &hung, std::slice::from_ref(&bad)),
        (Ok(false), Value::Null)
    );
    // Even where it does not answer: it is never read.
    let hung = Hung([fsencode(&cps("/fine")).unwrap()].into_iter().collect());
    assert_eq!(
        earlier_on(&fs, &hung, &[bad, fine]),
        (Ok(true), json!("/fine"))
    );
}

#[test]
fn the_record_keeps_the_spelling_of_the_view() {
    let fs = kept_apart();
    let none = Hung::default();
    // Its `.git` names the git directory: `realpath` over the text keeps
    // each part it reads that is no link, and resolves a link.
    assert_eq!(
        earlier_on(&fs, &none, &[escaped("/")]),
        (Ok(true), json!({"cps": [47, 0xdcc3, 0xdca9]}))
    );
    let through = earlier_on(&fs, &none, &[escaped("/lnk/")]);
    assert_eq!(
        through,
        (Ok(true), location_early_support::tj(&escaped("/real/")))
    );
    // It does not answer: the view as the store spells it.
    let hung = Hung([b"/\xc3\xa9".to_vec()].into_iter().collect());
    assert_eq!(
        earlier_on(&fs, &hung, &[escaped("/")]),
        (Ok(true), json!({"cps": [47, 0xdcc3, 0xdca9]}))
    );
    // The decoded spelling is its own text.
    assert_eq!(
        earlier_on(&fs, &none, &[cps("/\u{e9}")]),
        (Ok(true), json!("/\u{e9}"))
    );
}

#[test]
fn view_path_keeps_a_spelling_its_bytes_do_not_decode_to() {
    let mut fs = kept_apart();
    fs.insert(b"/elink", Node::Link(b"\xc3\xa9".to_vec()));
    let cases = [
        (escaped("/"), escaped("/")),
        (escaped("/nowhere/"), escaped("/nowhere/")),
        (
            [escaped("/nowhere/"), cps("/")].concat(),
            escaped("/nowhere/"),
        ),
        (escaped("/lnk/"), escaped("/real/")),
        (escaped("/lnk/../"), escaped("/")),
        // A link's target is read decoded.
        (escaped("/elink/"), escaped("/\u{e9}/")),
    ];
    for (given, want) in cases {
        assert_eq!(
            view_path_live(&fs, Flavour::Posix, None, &given),
            Ok(want),
            "{given:x?}"
        );
    }
    let rel = [cps("x/"), vec![0xdcf0, 0xdc9f, 0xdc98, 0xdc80]].concat();
    assert_eq!(
        view_path_live(&fs, Flavour::Posix, Some(b"/c"), &rel),
        Ok([cps("/c/"), rel.clone()].concat())
    );
    assert_eq!(view_path_live(&fs, Flavour::Posix, None, &rel), Ok(rel));
    // The decoded spelling resolves as the bytes do.
    assert_eq!(
        view_path_live(&fs, Flavour::Posix, None, &cps("/lnk/\u{e9}")),
        Ok(cps("/real/\u{e9}"))
    );
}

#[test]
fn realpath_text_walks_links_loops_and_parents_as_posixpath() {
    // Answers read from CPython 3.13.13's `posixpath.realpath` over a
    // tree on disk with these links.
    let mut fs = kept_apart();
    fs.insert(b"/loop1", Node::Link(b"loop2".to_vec()));
    fs.insert(b"/loop2", Node::Link(b"loop1".to_vec()));
    let cases = [
        // A link met again is the folder it resolved to (`seen`).
        (escaped("/lnk/../lnk/"), escaped("/real/")),
        (escaped("/loop1/../lnk/"), escaped("/real/")),
        // A loop stands as the path reached.
        (escaped("/loop1/"), escaped("/loop1/")),
        // `..` at the root is the root.
        (cps("/.."), cps("/")),
        ([escaped("/"), cps("/../..")].concat(), cps("/")),
    ];
    for (given, want) in cases {
        assert_eq!(realpath_text(&fs, &given, None), Some(want), "{given:x?}");
    }
}
