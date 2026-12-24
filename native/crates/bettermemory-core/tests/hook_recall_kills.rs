//! Cases a plausible wrong port of the recall hooks' turn fails: the
//! order of `_prompt_turn`'s gates over a scripted host, the words
//! remembered whole, the lines of a caller admitted nothing, the re-mint
//! on every answer past the admission, the envelopes' patterns, the
//! `where` of a caller and a `Path`'s spelling; and, over the live tools,
//! a prompt the hook saw letting a following write's words read as
//! checked (`said_checked`).

mod common;
#[cfg(unix)]
mod hook_recall_support;

use bettermemory_core::location_answer::Exchange;
use bettermemory_core::owner_probe::{envelope_pattern, owner_text, probe_text};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::recall::turn::{
    brief_head, caller_where, prompt_turn, resolution_failed_line, Admitted, BriefFront, Front,
    Resolved, TurnHost,
};
use bettermemory_core::recall_hook::posix_path_text;
use bettermemory_core::recall_prompt::PyException;
use bettermemory_core::store::caller::{Resolution, Surface};
use bettermemory_core::unicode::{cps, to_string};

/// A scripted host: what each call answers, and the calls in order.
struct Host {
    resolved: Resolved,
    admitted: Admitted,
    capture_raises: bool,
    calls: Vec<String>,
    remembered: Vec<(PyStr, PyStr)>,
}

impl Host {
    fn new(resolved: Resolved) -> Host {
        Host {
            resolved,
            admitted: Admitted {
                nothing: None,
                in_project: true,
            },
            capture_raises: false,
            calls: Vec::new(),
            remembered: Vec::new(),
        }
    }
}

impl TurnHost for Host {
    type Caller = &'static str;
    fn resolve(&mut self) -> Result<Resolved, PyException> {
        self.calls.push("resolve".into());
        Ok(self.resolved.clone())
    }
    fn remember(&mut self, checkout: &[u32], words: &[u32]) {
        self.calls.push("remember".into());
        self.remembered.push((checkout.to_vec(), words.to_vec()));
    }
    fn admission(
        &mut self,
        surface: Surface,
        _: Option<&Resolution>,
    ) -> Result<Admitted, PyException> {
        self.calls.push(format!("admission {}", surface.name()));
        Ok(self.admitted.clone())
    }
    fn capture_caller(&mut self) -> Result<&'static str, PyException> {
        self.calls.push("capture".into());
        if self.capture_raises {
            return Err(PyException {
                class: "OSError".into(),
                message: Vec::new(),
            });
        }
        Ok("caller")
    }
}

fn resolution(checkout: Option<&str>) -> Resolution {
    Resolution {
        outcome: cps("silent"),
        project: Some(cps("P001")),
        checkout: checkout.map(cps),
        rule: cps("r"),
        proposal: None,
        candidates: Vec::new(),
        witnesses: Vec::new(),
        chain: Vec::new(),
        tenant: None,
        lines: Vec::new(),
        rows: Vec::new(),
        remint_token: false,
    }
}

fn turn(host: &mut Host, mode: &str, prompt: &str) -> Front<&'static str> {
    prompt_turn(host, Some(&cps(mode)), &cps(prompt), &cps("s1"), None).expect("a turn")
}

fn answer(front: Front<&'static str>) -> (String, usize, Option<PyValue>) {
    match front {
        Front::Answer(r) => (to_string(&r.stdout).unwrap(), r.chars, r.membership),
        Front::Turn(_) => panic!("an answer"),
    }
}

#[test]
fn a_mode_that_is_neither_resolves_nothing() {
    for mode in ["off", "Project", "", "everywhere "] {
        let mut host = Host::new(Resolved::Resolution(resolution(Some("K001"))));
        let (stdout, _, _) = answer(turn(&mut host, mode, "how do I"));
        assert!(stdout.is_empty());
        assert!(host.calls.is_empty(), "{mode}: {:?}", host.calls);
    }
    let mut host = Host::new(Resolved::Raised);
    let got = prompt_turn(&mut host, None, &cps("hi"), &cps("s1"), None).unwrap();
    assert!(matches!(got, Front::Answer(_)) && host.calls.is_empty());
}

#[test]
fn a_composed_prompt_is_never_resolved_or_remembered() {
    for prompt in [
        "<task-notification>x</task-notification>",
        "\n  <command-name>/x</command-name>",
        "<system-reminder>only</system-reminder>",
        "<system-reminder>never closed",
        "   ",
    ] {
        let mut host = Host::new(Resolved::Resolution(resolution(Some("K001"))));
        answer(turn(&mut host, "project", prompt));
        assert!(host.calls.is_empty(), "{prompt:?}: {:?}", host.calls);
    }
}

#[test]
fn the_words_remembered_are_whole_and_only_for_a_checkout() {
    let long = "w".repeat(2_500);
    let mut host = Host::new(Resolved::Resolution(resolution(Some("K001"))));
    let Front::Turn(t) = turn(&mut host, "project", &long) else {
        panic!("a turn")
    };
    assert_eq!(t.query.len(), 2_000, "the probe's query is cut");
    assert_eq!(
        host.remembered,
        vec![(cps("K001"), cps(&long))],
        "kept whole"
    );
    assert_eq!(
        host.calls,
        ["resolve", "remember", "admission prompt_recall", "capture"]
    );
    let mut host = Host::new(Resolved::Resolution(resolution(None)));
    turn(&mut host, "project", "words");
    assert!(host.remembered.is_empty());
    let mut host = Host::new(Resolved::Raised);
    host.admitted.nothing = Some(cps("no_resolution"));
    answer(turn(&mut host, "project", "words"));
    assert!(host.remembered.is_empty());
}

#[test]
fn the_words_are_the_owner_text_not_the_prompt() {
    let mut host = Host::new(Resolved::Resolution(resolution(Some("K001"))));
    turn(
        &mut host,
        "project",
        "<system-reminder>r</system-reminder> hi <pasted_content x/> there",
    );
    assert_eq!(host.remembered[0].1, cps("  hi   there"));
}

#[test]
fn an_exchange_answers_before_anything_else() {
    let question = PyValue::Dict(vec![(PyValue::str("location"), PyValue::Bool(true))]);
    let mut host = Host::new(Resolved::Asked(Exchange {
        question: question.clone(),
    }));
    let (stdout, chars, membership) = answer(turn(&mut host, "project", "words"));
    assert_eq!((stdout.as_str(), chars), ("", 0));
    assert_eq!(
        membership,
        Some(PyValue::Dict(vec![(PyValue::str("ask"), question.clone())]))
    );
    assert_eq!(host.calls, ["resolve"]);
    let mut host = Host::new(Resolved::Asked(Exchange { question }));
    let BriefFront::Answer(r) = brief_head(&mut host).unwrap() else {
        panic!("an answer")
    };
    assert_eq!(r.surface, cps("session_brief"));
    let mut host = Host::new(Resolved::Asked(Exchange {
        question: PyValue::int(3),
    }));
    let raised = prompt_turn(&mut host, Some(&cps("project")), &cps("w"), &cps("s"), None);
    assert_eq!(raised.unwrap_err().class, "TypeError", "dict(3) raises");
}

#[test]
fn admitted_nothing_says_the_lines_counted_in_code_points() {
    let mut res = resolution(Some("K001"));
    res.lines = vec![cps("bettermemory: caf\u{e9}"), cps("\u{1f600} two")];
    res.remint_token = true;
    let mut host = Host::new(Resolved::Resolution(res));
    host.admitted.nothing = Some(cps("indeterminate"));
    let (stdout, chars, membership) = answer(turn(&mut host, "project", "words"));
    assert_eq!(stdout, "bettermemory: caf\u{e9}\n\u{1f600} two");
    assert_eq!(chars, 24, "code points, not UTF-16 units (25) or bytes");
    assert_eq!(membership, None, "the re-mint is set after this answer");
    assert!(!host.calls.contains(&"capture".to_owned()));
}

#[test]
fn outside_a_project_the_capture_still_runs_and_the_remint_rides() {
    let mut res = resolution(Some("K001"));
    res.remint_token = true;
    let mut host = Host::new(Resolved::Resolution(res.clone()));
    host.admitted.in_project = false;
    let (_, _, membership) = answer(turn(&mut host, "project", "words"));
    assert_eq!(
        membership,
        Some(PyValue::Dict(vec![(
            PyValue::str("remint"),
            PyValue::Bool(true)
        )]))
    );
    assert_eq!(host.calls.last().unwrap(), "capture");
    let mut host = Host::new(Resolved::Resolution(res.clone()));
    host.admitted.in_project = false;
    host.capture_raises = true;
    let raised = prompt_turn(&mut host, Some(&cps("project")), &cps("w"), &cps("s"), None);
    assert_eq!(raised.unwrap_err().class, "OSError");
    let mut host = Host::new(Resolved::Resolution(res));
    host.admitted.in_project = false;
    let Front::Turn(t) = turn(&mut host, "everywhere", "words") else {
        panic!("everywhere probes outside a project")
    };
    assert_eq!(t.surface, Surface::SearchUnscoped);
    assert!(t.empty.membership.is_some());
    assert_eq!(t.key, (cps("claude-code"), cps("s1")));
}

#[test]
fn the_harness_names_the_key() {
    let mut host = Host::new(Resolved::Resolution(resolution(Some("K001"))));
    let got = prompt_turn(
        &mut host,
        Some(&cps("project")),
        &cps("w"),
        &cps("s9"),
        Some(&cps("codex")),
    );
    let Ok(Front::Turn(t)) = got else {
        panic!("a turn")
    };
    assert_eq!(t.key, (cps("codex"), cps("s9")));
}

#[test]
fn the_envelopes_are_the_references_patterns() {
    assert_eq!(
        to_string(&envelope_pattern("system-reminder")).unwrap(),
        r"<system\-reminder\b[^>]*?(?:/>|>.*?</system\-reminder\s*>)"
    );
    assert_eq!(
        to_string(&envelope_pattern("pasted_content")).unwrap(),
        r"<pasted_content\b[^>]*?(?:/>|>.*?</pasted_content\s*>)"
    );
    let probe = |t: &str| to_string(&probe_text(&cps(t), true).unwrap()).unwrap();
    assert_eq!(probe("a<System-Reminder>x\ny</SYSTEM-reminder\n>b"), "a b");
    assert_eq!(
        probe("a<system-reminderx>x</system-reminderx>b"),
        "a<system-reminderx>x</system-reminderx>b"
    );
    assert_eq!(probe("<pasted_content/>a<pasted_content />b"), " a b");
    assert_eq!(
        probe("<system-reminder>1</system-reminder><system-reminder>2</system-reminder>"),
        "  "
    );
    // Lazy: the first closer ends the block.
    assert_eq!(
        probe("<system-reminder>1</system-reminder>k</system-reminder>"),
        " k</system-reminder>"
    );
    // Tag order: an artifact view inside a reminder goes with the reminder.
    assert_eq!(
        probe(
            "<system-reminder><artifact-view-context>v</artifact-view-context></system-reminder>z"
        ),
        " z"
    );
    let astral = "\u{1f600}".repeat(2_001);
    assert_eq!(probe_text(&cps(&astral), true).unwrap().len(), 2_000);
    assert_eq!(probe_text(&cps(&astral), false).unwrap().len(), 2_001);
    assert_eq!(owner_text(&cps("  \u{3000}"), true).unwrap(), None);
}

#[test]
fn where_a_caller_stands() {
    let declared = || Some(cps("/declared"));
    assert_eq!(
        caller_where(Some(&cps("/c")), Some(&cps("/o")), declared),
        Some(cps("/c"))
    );
    assert_eq!(
        caller_where(None, Some(&cps("/o")), declared),
        Some(cps("/o"))
    );
    assert_eq!(
        caller_where(None, Some(&[]), declared),
        Some(cps("/declared"))
    );
    assert_eq!(caller_where(None, None, || None), None);
}

#[test]
fn a_paths_spelling_is_posixpaths() {
    for (given, want) in [
        ("/a/b", "/a/b"),
        ("/a//b/./c/", "/a/b/c"),
        ("//a/b", "//a/b"),
        ("///a", "/a"),
        ("a/../b", "a/../b"),
        ("./", "."),
        ("/", "/"),
        ("//", "//"),
    ] {
        assert_eq!(
            to_string(&posix_path_text(&cps(given))).unwrap(),
            want,
            "{given}"
        );
    }
}

#[test]
fn the_warning_names_the_class() {
    let line = resolution_failed_line(&PyException {
        class: "OperationalError".into(),
        message: cps("locked"),
    });
    assert_eq!(
        to_string(&line).unwrap(),
        "membership resolution failed: OperationalError: locked"
    );
}

/// A prompt the hook saw in the checkout lets a write's words read as
/// checked: the guard that decides `said_checked` reads the notes the
/// prompt recall's body filled, through the tools' `HeardReads`.
#[cfg(unix)]
#[test]
fn a_prompt_seen_makes_the_words_checked() {
    use bettermemory_core::identity::Published;
    use bettermemory_core::live::guard::Guard;
    use bettermemory_core::live::Call;
    use bettermemory_core::standing_guard::read_words;
    use hook_recall_support::{call, open, World};

    let world = World::new("heard");
    let root = world.text();
    // The guard resolves the tools' own caller where the process stands.
    std::env::set_current_dir(world.0.join("alpha")).unwrap();
    let opened = open(&world, &serde_json::json!({}));
    let words = |said: &str| {
        let published = Published::default();
        opened
            .tools
            .with_deps(|deps, _| {
                let call = Call {
                    deps,
                    tools: &opened.tools,
                    published: &published,
                };
                let mut guard = Guard::new(call);
                Ok(read_words(
                    &mut guard,
                    Some(&cps("K001")),
                    Some(&cps(said)),
                    &cps("said"),
                ))
            })
            .unwrap()
    };
    // Before any prompt nothing was seen: the words are taken unchecked.
    let before = words("indent recipes with tabs").unwrap().unwrap();
    assert!(!before.checked);
    let prompt = serde_json::json!({
        "fn": "prompt", "session_id": "s1", "cwd": "alpha",
        "prompt": "<system-reminder>r</system-reminder>Please indent   recipes with tabs, always.",
    });
    let got = call(&opened, &prompt, &root);
    assert_eq!(
        got.unwrap_err().class,
        "NotImplementedError",
        "past the turn"
    );
    let after = words("indent recipes with tabs").unwrap().unwrap();
    assert!(after.checked, "the prompt holds the quote");
    let unseen = words("never typed by anyone");
    assert!(
        unseen.is_err(),
        "a quote the prompts do not hold is refused"
    );
}
