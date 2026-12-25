//! Cases a plausible wrong `scope_match::detect` fails, each answer the
//! reference's (read from `scope_match.py` and checked against it), with
//! the wrong reading named in each test:
//!
//! - the home read before the empty body returns;
//! - pass 2 run after five matches, or without skipping pass 1's
//!   suggestions;
//! - the scopes walked unsorted, or a scope listed twice read twice;
//! - the stoplist compared without `str.lower`;
//! - a candidate inside a declared root's span kept, or a span read with a
//!   strict bound at its start;
//! - the next search from a candidate's start;
//! - the name's walk folding, bounding or separating otherwise than the
//!   engine's build of its pattern, on random names and bodies.
//! - the alias tried before the root as stored;
//! - the probe asked where no lowered declared root equals the candidate;
//! - the suggested scopes in insertion order;
//! - the cap read before the push;
//! - a None from the digest kept, so no scan follows;
//! - the digest's group counts read as one each;
//! - the bare `projects:` dropped as a root key;
//! - a record that lists a scope twice counted once;
//! - an empty cwd counted;
//! - the name read after the last `:`, or a name of three skipped.

#![cfg(unix)]

use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::records::{Confidence, Memory, Origin, RecordFields, Source};
use bettermemory_core::scope_match::detect::{
    collect_project_roots, detect_scope_mismatch, name_spans, name_spans_by_engine,
    project_name_matches, project_root_matches, project_scopes_and_roots, ComputedScopes, Found,
    ScopeGroup, ScopeMemoKey, ScopeStore, ScopesAndRoots,
};
use bettermemory_core::scope_match::{
    EntryKind, ScopeError, ScopeMismatchEntry, ScopeMismatchReport,
};

fn cps(t: &str) -> PyStr {
    t.chars().map(u32::from).collect()
}

fn all(ts: &[&str]) -> Vec<PyStr> {
    ts.iter().map(|t| cps(t)).collect()
}

fn pairs(p: &[(&str, &str)]) -> Vec<(PyStr, PyStr)> {
    p.iter().map(|(a, b)| (cps(a), cps(b))).collect()
}

const HOME: &str = "/hd/u";

/// `detect_scope_mismatch` with a probe answering True for `folds`: the
/// report and the paths probed, in order.
fn detect(
    body: &str,
    declared: &[&str],
    scopes: &[&str],
    roots: &[(&str, &str)],
    home: Option<&str>,
    folds: &[&str],
) -> (Result<ScopeMismatchReport, ScopeError>, Vec<String>) {
    let mut log = Vec::new();
    let home = home.map(cps);
    let got = {
        let mut probe = |p: &[u32]| {
            let spelled: String = p.iter().map(|&c| char::from_u32(c).unwrap()).collect();
            let answer = folds.contains(&spelled.as_str());
            log.push(spelled);
            Ok::<bool, ScopeError>(answer)
        };
        detect_scope_mismatch(
            &cps(body),
            &all(declared),
            &all(scopes),
            &pairs(roots),
            home.as_deref(),
            &mut probe,
        )
    };
    (got, log)
}

/// The suggested scope and evidence of each match.
fn hits(report: &ScopeMismatchReport) -> Vec<(EntryKind, String, String)> {
    report
        .matches
        .iter()
        .map(|m| {
            let t = |x: &[u32]| x.iter().map(|&c| char::from_u32(c).unwrap()).collect();
            (m.kind, t(&m.evidence), t(&m.suggested_scope))
        })
        .collect()
}

fn never(_: &[u32]) -> Result<bool, ScopeError> {
    Ok(false)
}

#[test]
fn an_empty_body_reads_no_home() {
    // Wrong: the declared roots' spans (and so the home) read first.
    let (got, log) = detect(
        "",
        &["projects:a"],
        &["projects:a"],
        &[("projects:a", "/w/a")],
        None,
        &[],
    );
    assert_eq!(got, Ok(ScopeMismatchReport::default()));
    assert!(log.is_empty());
    // A non-empty body that needs the home raises; one that does not answers.
    let (got, _) = detect(
        "x",
        &["projects:a"],
        &[],
        &[("projects:a", "/w/a")],
        None,
        &[],
    );
    assert!(matches!(got, Err(ScopeError::Home(_))), "{got:?}");
    let (got, _) = detect("see foo", &[], &["projects:foo"], &[], None, &[]);
    assert_eq!(got.unwrap().matches.len(), 1);
}

#[test]
fn five_names_leave_no_room_for_pass_two() {
    // Wrong: pass 2 run whatever the count (it would add a sixth, since a
    // pass reads the cap only after a push).
    let scopes = [
        "projects:aaa",
        "projects:bbb",
        "projects:ccc",
        "projects:ddd",
        "projects:eee",
    ];
    let (got, _) = detect(
        "aaa bbb ccc ddd eee /w/r/x",
        &[],
        &scopes,
        &[("projects:r", "/w/r")],
        Some(HOME),
        &[],
    );
    let got = got.unwrap();
    assert_eq!(got.matches.len(), 5);
    assert!(got.matches.iter().all(|m| m.kind == EntryKind::ProjectName));
    // Four names leave room for one root.
    let (got, _) = detect(
        "aaa bbb ccc ddd /w/r/x /w/q/x",
        &[],
        &scopes[..4],
        &[("projects:r", "/w/r"), ("projects:q", "/w/q")],
        Some(HOME),
        &[],
    );
    let kinds: Vec<EntryKind> = got.unwrap().matches.iter().map(|m| m.kind).collect();
    assert_eq!(kinds.len(), 5);
    assert_eq!(kinds[4], EntryKind::ProjectRoot);
    assert_eq!(
        hits(
            &detect(
                "aaa bbb ccc ddd /w/r/x /w/q/x",
                &[],
                &scopes[..4],
                &[("projects:r", "/w/r"), ("projects:q", "/w/q")],
                Some(HOME),
                &[]
            )
            .0
            .unwrap()
        )[4]
        .2,
        "projects:q"
    );
}

#[test]
fn pass_two_skips_what_pass_one_suggested() {
    // Wrong: the root pass not reading the suggested set.
    let (got, _) = detect(
        "see foo at /w/foo/x",
        &[],
        &["projects:foo"],
        &[("projects:foo", "/w/foo")],
        Some(HOME),
        &[],
    );
    let got = got.unwrap();
    assert_eq!(got.matches.len(), 1);
    assert_eq!(got.matches[0].kind, EntryKind::ProjectName);
}

#[test]
fn the_scopes_are_walked_sorted_and_once() {
    // Wrong: the scopes in the order given, so the cap keeps others.
    let scopes = [
        "projects:fff",
        "projects:eee",
        "projects:ddd",
        "projects:ccc",
        "projects:bbb",
        "projects:aaa",
    ];
    let (got, _) = detect(
        "fff eee ddd ccc bbb aaa",
        &[],
        &scopes,
        &[],
        Some(HOME),
        &[],
    );
    let got = hits(&got.unwrap());
    let names: Vec<&str> = got.iter().map(|h| h.2.as_str()).collect();
    assert_eq!(
        names,
        [
            "projects:aaa",
            "projects:bbb",
            "projects:ccc",
            "projects:ddd",
            "projects:eee"
        ]
    );
    // Wrong: a scope listed twice matched twice.
    let (got, _) = detect(
        "see foo",
        &[],
        &["projects:foo", "projects:foo"],
        &[],
        Some(HOME),
        &[],
    );
    assert_eq!(got.unwrap().matches.len(), 1);
}

#[test]
fn the_stoplist_is_read_lowered() {
    // Wrong: `DOCS` compared as written.
    let (got, _) = detect(
        "see DOCS and Docs",
        &[],
        &["projects:DOCS", "projects:Docs"],
        &[],
        Some(HOME),
        &[],
    );
    assert!(got.unwrap().matches.is_empty());
    // And only whole: `docss` is not `docs`.
    let (got, _) = detect("see docss", &[], &["projects:docss"], &[], Some(HOME), &[]);
    assert_eq!(got.unwrap().matches.len(), 1);
}

#[test]
fn a_candidate_inside_a_declared_span_is_skipped() {
    // Wrong: the first candidate taken, so the evidence is the path's.
    let body = format!("/w/foo/child/x {} and then foo", "y".repeat(40));
    let (got, _) = detect(
        &body,
        &["projects:child"],
        &["projects:foo"],
        &[("projects:child", "/w/foo/child")],
        Some(HOME),
        &[],
    );
    let got = hits(&got.unwrap());
    assert_eq!(got.len(), 1);
    assert!(got[0].1.ends_with("and then foo"), "{got:?}");
    assert!(got[0].1.starts_with("..."), "{got:?}");
    // A span ending where the candidate ends holds it.
    let (got, _) = detect(
        "see /w/foo",
        &["projects:c"],
        &["projects:foo"],
        &[("projects:c", "/w/foo")],
        Some(HOME),
        &[],
    );
    assert!(got.unwrap().matches.is_empty());
    // A span starting where the candidate starts holds it too (a root that
    // does not start with `/`, which `origin.cwd` admits).
    for (body, root) in [("foo/x/y", "foo/x"), ("foo/c", "foo/c")] {
        let (got, _) = detect(
            body,
            &["projects:c"],
            &["projects:foo"],
            &[("projects:c", root)],
            Some(HOME),
            &[],
        );
        assert!(got.unwrap().matches.is_empty(), "{body}");
    }
}

#[test]
fn the_name_search_resumes_at_a_candidate_end() {
    // Wrong: the next search from a candidate's start plus one, so a
    // candidate overlapping one inside a declared span is taken;
    // `finditer` resumes at the candidate's end.
    let (got, _) = detect(
        "/r/a:a:a x",
        &["projects:c"],
        &["projects:a:a"],
        &[("projects:c", "/r/a:a")],
        Some(HOME),
        &[],
    );
    assert!(got.unwrap().matches.is_empty());
}

/// xorshift64*, as the generators draw.
struct Rng(u64);

impl Rng {
    fn next(&mut self, bound: u64) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D) % bound
    }

    fn pick(&mut self, from: &[u32]) -> u32 {
        from[self.next(from.len() as u64) as usize]
    }
}

/// What a name holds: the grammar's letters, digits, `-` and `:`, code
/// points `re.escape` escapes, and cased ones whose IGNORECASE folds reach
/// past ASCII (no scope the grammar admits holds those, but the pass reads
/// any name).
const NAME_CPS: &str = "abksiz09--:._ #\u{e9}\u{17f}\u{131}\u{130}\u{3c3}\u{df}\u{10400}";

/// What a body holds besides the name: each boundary class's edges past
/// ASCII (the Kelvin sign, the long s, the dotted and dotless i), `.`
/// before a space and before a letter, Unicode whitespace; and two lone
/// surrogates ([`LONE`]).
const BODY_CPS: &str = "aAbBkK\u{212a}sS\u{17f}iI\u{130}\u{131}z09-_..:  \n\u{3000}\u{a0}\u{85}\u{e9}\u{c9}\u{3c3}\u{3a3}\u{3c2}\u{df}/\u{10428}";
const LONE: [u32; 2] = [0xD800, 0xDFFF];

/// A spelling of `c` that IGNORECASE may take for it.
fn respell(rng: &mut Rng, c: u32) -> u32 {
    let other: &[u32] = match char::from_u32(c) {
        Some('-') => &['-' as u32, '_' as u32, '.' as u32, ' ' as u32],
        Some('k') => &['K' as u32, 0x212A],
        Some('s') => &['S' as u32, 0x17F],
        Some('i') => &['I' as u32, 0x130, 0x131],
        Some('\u{3c3}') => &[0x3A3, 0x3C2],
        Some('\u{e9}') => &[0xC9],
        Some('\u{10400}') => &[0x1_0428],
        Some(ch) if ch.is_ascii_lowercase() => &[ch.to_ascii_uppercase() as u32],
        _ => &[],
    };
    if other.is_empty() || rng.next(2) == 0 {
        c
    } else {
        rng.pick(other)
    }
}

#[test]
fn the_name_walk_answers_as_the_engine() {
    // Wrong: a literal compared without its fold, a boundary read on the
    // wrong side or past the body, a `-` read as itself only, a search
    // resumed elsewhere than `finditer` resumes it.
    let mut rng = Rng(0x005C_0BED_E7EC_7A1C);
    let name_cps = cps(NAME_CPS);
    let mut body_cps = cps(BODY_CPS);
    body_cps.extend(LONE);
    let (mut spans, mut long) = (0usize, 0usize);
    for draw in 0..6_000 {
        let n = if draw % 600 == 599 {
            long += 1;
            if long == 1 {
                4_084
            } else {
                1_000 + rng.next(3_085)
            }
        } else {
            rng.next(9)
        };
        let name: PyStr = (0..n).map(|_| rng.pick(&name_cps)).collect();
        let mut body: PyStr = Vec::new();
        for _ in 0..rng.next(7) {
            if rng.next(3) == 0 {
                let run = rng.next(4);
                body.extend((0..run).map(|_| rng.pick(&body_cps)));
            } else {
                let cited: PyStr = name.iter().map(|&c| respell(&mut rng, c)).collect();
                body.extend(cited);
                if rng.next(4) == 0 {
                    body.pop();
                }
            }
        }
        let got = name_spans(&name, &body);
        assert_eq!(
            Ok(got.clone()),
            name_spans_by_engine(&name, &body),
            "{name:?} in {body:?}"
        );
        spans += got.len();
    }
    assert_eq!(long, 10);
    assert!(spans > 3_000, "{spans} spans");
}

#[test]
fn the_root_as_stored_comes_before_its_alias() {
    // Wrong: the alias searched first, so the evidence starts at `~`.
    let body = format!("see ~/p/x {} and /hd/u/p/y", "z".repeat(40));
    let (got, _) = detect(
        &body,
        &[],
        &[],
        &[("projects:p", "/hd/u/p")],
        Some(HOME),
        &[],
    );
    let got = hits(&got.unwrap());
    assert!(got[0].1.ends_with("and /hd/u/p/y"), "{got:?}");
    // The alias alone matches, and its cover is read contracted.
    let (got, _) = detect(
        "see ~/p/c/x",
        &["projects:c"],
        &[],
        &[("projects:c", "/hd/u/p/c"), ("projects:p", "/hd/u/p")],
        Some(HOME),
        &[],
    );
    assert!(got.unwrap().matches.is_empty());
    let (got, _) = detect(
        "see ~/p/d/x",
        &["projects:c"],
        &[],
        &[("projects:c", "/hd/u/p/c"), ("projects:p", "/hd/u/p")],
        Some(HOME),
        &[],
    );
    assert_eq!(got.unwrap().matches.len(), 1);
}

#[test]
fn the_probe_is_asked_only_for_a_re_cased_declared_root() {
    // Wrong: the probe asked of every candidate root.
    let (got, log) = detect(
        "see /w/b/x",
        &["projects:a"],
        &[],
        &[("projects:a", "/w/a"), ("projects:b", "/w/b")],
        Some(HOME),
        &["/w/b"],
    );
    assert_eq!(got.unwrap().matches.len(), 1);
    assert!(log.is_empty(), "{log:?}");
    // Asked of the candidate's own spelling where its lowered fold is a
    // declared one's: True skips it.
    let (got, log) = detect(
        "see /W/A/x",
        &["projects:a"],
        &[],
        &[("projects:a", "/w/a"), ("projects:b", "/W/A")],
        Some(HOME),
        &["/W/A"],
    );
    assert!(got.unwrap().matches.is_empty());
    assert!(log.contains(&"/W/A".to_owned()), "{log:?}");
    // The identical root of another scope is skipped without a probe.
    let (got, log) = detect(
        "see /w/a/x",
        &["projects:a"],
        &[],
        &[("projects:a", "/w/a"), ("projects:b", "/w/a")],
        Some(HOME),
        &[],
    );
    assert!(got.unwrap().matches.is_empty());
    assert!(log.is_empty(), "{log:?}");
}

#[test]
fn the_suggested_scopes_are_sorted() {
    // Wrong: insertion order, pass 1's first.
    let (got, _) = detect(
        "zeta then /w/alpha/x",
        &[],
        &["projects:zeta"],
        &[("projects:alpha", "/w/alpha")],
        Some(HOME),
        &[],
    );
    let got = got.unwrap();
    assert_eq!(
        got.suggested_scopes,
        all(&["projects:alpha", "projects:zeta"])
    );
    assert_eq!(got.matches[0].kind, EntryKind::ProjectName);
}

fn entry(scope: &str) -> ScopeMismatchEntry {
    ScopeMismatchEntry {
        kind: EntryKind::ProjectRoot,
        evidence: cps("e"),
        suggested_scope: cps(scope),
    }
}

#[test]
fn each_pass_reads_the_cap_after_a_push() {
    // Wrong: the cap read before the push, so five found take none.
    let five = || Found {
        matches: vec![entry("projects:z"); 5],
        suggested: [cps("projects:z")].into_iter().collect(),
    };
    let mut found = five();
    project_name_matches(
        &cps("aaa bbb"),
        &[],
        &all(&["projects:aaa", "projects:bbb"]),
        &[],
        &mut found,
        Some(&cps(HOME)),
        &mut never,
    )
    .unwrap();
    assert_eq!(found.matches.len(), 6);
    let mut found = five();
    project_root_matches(
        &cps("/w/q/x /w/r/x"),
        &[],
        &pairs(&[("projects:q", "/w/q"), ("projects:r", "/w/r")]),
        &mut found,
        Some(&cps(HOME)),
        &mut never,
    )
    .unwrap();
    assert_eq!(found.matches.len(), 6);
    // The root pass skips a scope the found set already suggests.
    let mut found = Found {
        matches: Vec::new(),
        suggested: [cps("projects:q")].into_iter().collect(),
    };
    project_root_matches(
        &cps("/w/q/x /w/r/x"),
        &[],
        &pairs(&[("projects:q", "/w/q"), ("projects:r", "/w/r")]),
        &mut found,
        Some(&cps(HOME)),
        &mut never,
    )
    .unwrap();
    assert_eq!(found.matches.len(), 1);
    assert_eq!(found.matches[0].suggested_scope, cps("projects:r"));
}

#[test]
fn the_name_follows_the_first_colon_and_needs_three_code_points() {
    // Wrong: after the last `:`, so `bar` would match.
    let (got, _) = detect("see bar", &[], &["projects:foo:bar"], &[], Some(HOME), &[]);
    assert!(got.unwrap().matches.is_empty());
    let (got, _) = detect(
        "see foo:bar",
        &[],
        &["projects:foo:bar"],
        &[],
        Some(HOME),
        &[],
    );
    assert_eq!(got.unwrap().matches.len(), 1);
    // Wrong: `< 4` or `<= 3`.
    let (got, _) = detect(
        "abc ab",
        &[],
        &["projects:ab", "projects:abc"],
        &[],
        Some(HOME),
        &[],
    );
    assert_eq!(
        hits(&got.unwrap())
            .iter()
            .map(|h| h.2.clone())
            .collect::<Vec<_>>(),
        ["projects:abc"]
    );
    // A dash in the name takes `_` and `.`; the boundaries hold.
    for (body, hit) in [
        ("the data_pipeline job", true),
        ("the data.pipeline job", true),
        ("the datapipeline job", false),
        ("ends foo.", true),
        ("see foo.bar", false),
        (".foo", false),
        ("/foo", true),
    ] {
        let scope = if body.contains("pipeline") {
            "projects:data-pipeline"
        } else {
            "projects:foo"
        };
        let (got, _) = detect(body, &[], &[scope], &[], Some(HOME), &[]);
        assert_eq!(got.unwrap().has_mismatch(), hit, "{body}");
    }
}

fn record(scopes: &[&str], cwd: Option<&str>) -> Memory {
    let at = DateTime::from_isoformat(&cps("2024-03-01T12:00:00+00:00")).expect("an isoformat");
    Memory {
        fields: RecordFields {
            id: cps("01J00000000000000000000000"),
            created: at,
            updated: at,
            scopes: all(scopes),
            confidence: Confidence::MEMBERS[0].1,
            source: Source::MEMBERS[0].1,
            body: cps("b"),
            origin: Some(Origin {
                cwd: cwd.map(cps),
                repo: None,
                branch: None,
                worktree_root: None,
                source: None,
            }),
            actor: None,
            last_verified_at: None,
            category: None,
            verified_paths: Vec::new(),
            verified_commits: Vec::new(),
            verified_versions: Vec::new(),
            verified_absent_paths: Vec::new(),
            verified_path_targets: None,
            verified_absent_path_targets: None,
            claims: Vec::new(),
            verified_head: None,
            verified_blobs: None,
            valid_until: None,
        },
        links: Vec::new(),
        corroborations: "0".to_owned(),
        last_corroborated: None,
    }
}

/// A store with a digest (`groups`), or none, and its records; it keeps
/// what the reference's memo keeps and logs each call.
struct Store {
    groups: Option<Vec<ScopeGroup>>,
    records: Vec<Memory>,
    held: Option<ScopesAndRoots>,
    log: Vec<&'static str>,
}

impl ScopeStore for Store {
    fn digest_scope_groups(&mut self) -> Option<Vec<ScopeGroup>> {
        self.log.push("groups");
        self.groups.clone()
    }

    fn digest_memo(
        &mut self,
        _key: &ScopeMemoKey,
        compute: &mut dyn FnMut(&mut Self) -> ComputedScopes,
    ) -> ComputedScopes {
        self.log.push("memo");
        if let Some(held) = &self.held {
            return Ok(Some(held.clone()));
        }
        let answer = compute(self)?;
        self.held.clone_from(&answer);
        Ok(answer)
    }

    fn load_all(&mut self) -> Vec<Memory> {
        self.log.push("load_all");
        self.records.clone()
    }
}

#[test]
fn no_digest_scans_the_records_every_time() {
    // Wrong: an empty answer computed where the digest is not available,
    // which the memo then keeps and no scan follows.
    let mut store = Store {
        groups: None,
        records: vec![record(&["projects:a"], Some("/w/a"))],
        held: None,
        log: Vec::new(),
    };
    let home = cps(HOME);
    for _ in 0..2 {
        let (scopes, roots) =
            project_scopes_and_roots(&mut store, Some(&home), &mut never).unwrap();
        assert_eq!(scopes.into_iter().collect::<Vec<_>>(), all(&["projects:a"]));
        assert_eq!(roots, pairs(&[("projects:a", "/w/a")]));
    }
    assert_eq!(
        store.log,
        ["memo", "groups", "load_all", "memo", "groups", "load_all"]
    );
}

#[test]
fn the_group_counts_weigh_the_roots() {
    // Wrong: each group counted once, so `/w/x` (two groups) would win.
    let g = |scopes: &[&str], cwd: &str, n: u64| (all(scopes), cps(cwd), n);
    let mut store = Store {
        groups: Some(vec![
            g(&["projects:a"], "/w/x", 1),
            g(&["projects:a", "t"], "/w/x", 1),
            g(&["projects:a", "u"], "/w/y", 5),
            g(&["projects:", "projects:b"], "/w/z", 1),
            g(&["projects:c"], "", 4),
        ]),
        records: Vec::new(),
        held: None,
        log: Vec::new(),
    };
    let (scopes, roots) =
        project_scopes_and_roots(&mut store, Some(&cps(HOME)), &mut never).unwrap();
    // The bare prefix is a root key, never a scope; an empty cwd counts no
    // root but keeps the scope.
    assert_eq!(
        scopes.into_iter().collect::<Vec<_>>(),
        all(&["projects:a", "projects:b", "projects:c"])
    );
    assert_eq!(
        roots,
        pairs(&[
            ("projects:a", "/w/y"),
            ("projects:", "/w/z"),
            ("projects:b", "/w/z")
        ])
    );
    // Kept: the second call computes nothing.
    project_scopes_and_roots(&mut store, Some(&cps(HOME)), &mut never).unwrap();
    assert_eq!(store.log, ["memo", "groups", "memo"]);
}

#[test]
fn the_records_count_each_listing() {
    // Wrong: a scope listed twice in one record counted once (a tie, and
    // the first counted would win).
    let records = [
        record(&["projects:a"], Some("/w/x")),
        record(&["projects:a", "projects:a"], Some("/w/y")),
        record(&["projects:"], Some("/w/z")),
        record(&["projects:b"], Some("")),
        record(&["projects:b"], None),
    ];
    let roots = collect_project_roots(&records, Some(&cps(HOME)), &mut never).unwrap();
    assert_eq!(
        roots,
        pairs(&[("projects:a", "/w/y"), ("projects:", "/w/z")])
    );
}

#[test]
fn an_empty_cwd_counts_no_root() {
    // Wrong: an empty `origin.cwd` counted as a directory, so it can be
    // the most common and stand as the scope's root.
    let home = cps(HOME);
    let alone = [record(&["projects:b"], Some(""))];
    let none = collect_project_roots(&alone, Some(&home), &mut never).unwrap();
    assert!(none.is_empty());
    let records = [
        record(&["projects:b"], Some("")),
        record(&["projects:b"], Some("")),
        record(&["projects:b"], Some("/w/b")),
    ];
    let roots = collect_project_roots(&records, Some(&home), &mut never).unwrap();
    assert_eq!(roots, pairs(&[("projects:b", "/w/b")]));
}
