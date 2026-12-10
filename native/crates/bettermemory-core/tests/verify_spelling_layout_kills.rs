//! Cases a plausible wrong port of `verify_spelling.py` or
//! `verify_layout.py` fails: the parser's MemoryError let out (never the
//! empty set), its undecided second pass read as the empty set, a
//! tokenizer's refusal after deep brackets never the empty set where the
//! second pass may run out of stack, a tokenizer's refusal after prefix
//! operators asked for where CPython's parser asks for it, a `del` target
//! read at the second pass's depths, the discovery rule's NotPorted and a
//! codec past UTF-8 and Latin-1 as gaps (never answers), the cookie's
//! aliases of the two, its tab and its twelve-character window, the
//! anchor's own spelling chosen only where its tree holds it (never on
//! dates), an anchor never reading the pairs, a capped spec declined
//! where no form is found, the column
//! and line of an assignment read over the folded source, the framing of
//! the batch read byte for byte, a failure noted per path with a missing
//! blob, and `git_bool` reading `int()` as Python does.

mod common;

use bettermemory_core::fsdata::Flavour;
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::gitfile_rule::gitdir::Failure;
use bettermemory_core::gitsystem::ask::Env;
use bettermemory_core::origin_git::{Context, Counts, OriginRunner};
use bettermemory_core::origin_gitfiles::root::NotADirectorySeen;
use bettermemory_core::origin_patch::{Effects, Held, Memo};
use bettermemory_core::pysyntax::module_expr::{parse_module_blocks, ExprError};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;
use bettermemory_core::verify::weak::Spelling;
use bettermemory_core::verify_layout::{
    decode, read_blobs, single_line_assignments, Decoded, LayoutError,
};
use bettermemory_core::verify_spelling::{git_bool, literal_pathspecs, Spelled};
use common::verify_spelling_layout::{run_row, Agree, NoKeys, Proc, Root};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicI64;

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const X1: &str = "0000000000000000000000000000000000000011";
const X2: &str = "0000000000000000000000000000000000000012";

fn names(found: &BTreeSet<PyStr>) -> Vec<String> {
    found
        .iter()
        .map(|n| String::from_utf8(n.iter().map(|&c| c as u8).collect()).unwrap())
        .collect()
}

fn assigned(source: &str) -> Vec<String> {
    names(&single_line_assignments(source.as_bytes()).unwrap())
}

#[test]
fn the_parser_stack_is_a_memory_error_let_out() {
    let source = format!("x = 1\ny = {}1\n", "-".repeat(6000));
    assert_eq!(
        parse_module_blocks(&cps(&source)).err(),
        Some(ExprError::Refused("stack"))
    );
    assert_eq!(
        single_line_assignments(source.as_bytes()),
        Err(LayoutError::MemoryError)
    );
}

#[test]
fn an_undecided_second_pass_is_the_empty_set() {
    let source = "print -x\nif 1:\nx = 1\n";
    assert_eq!(
        parse_module_blocks(&cps(source)).err(),
        Some(ExprError::Declined("second pass"))
    );
    assert_eq!(
        single_line_assignments(source.as_bytes()),
        Ok(BTreeSet::new())
    );
}

/// `b'[' * n + tail`.
fn deep(n: usize, tail: &[u8]) -> Vec<u8> {
    [b"[".repeat(n), tail.to_vec()].concat()
}

#[test]
fn a_tokenizer_refusal_after_deep_brackets_is_never_the_empty_set() {
    // CPython 3.13.13 raises MemoryError on each: its parser's first pass
    // stops before the refused token (or at `$`, an OP token), and its
    // second pass runs out of stack. This port declines the band where
    // that pass may run out.
    for source in [
        deep(188, b"$"),
        deep(190, b"?"),
        [b"X = 1\n".as_slice(), &deep(188, b"$")].concat(),
        [b"x = ".as_slice(), &deep(190, b"?")].concat(),
        [b"None += ".as_slice(), &deep(190, b"'abc")].concat(),
        [b"f() = ".as_slice(), &deep(201, &b"]".repeat(201))].concat(),
        [b"f() = ".as_slice(), &deep(190, b"\xff")].concat(),
    ] {
        let answer = single_line_assignments(&source);
        assert!(
            matches!(
                answer,
                Err(LayoutError::MemoryError | LayoutError::NotPorted)
            ),
            "{:?}: {answer:?}",
            String::from_utf8_lossy(&source[..12])
        );
    }
    assert_eq!(
        single_line_assignments(&deep(188, b"$")),
        Err(LayoutError::NotPorted)
    );
    // Below the band the refusal is the SyntaxError.
    assert_eq!(
        single_line_assignments(&deep(150, b"$")),
        Ok(BTreeSet::new())
    );
    // A token the tokenizer refuses where the first pass asks for it ends
    // the parse: no second pass (CPython 3.13.13: SyntaxError).
    for source in [
        deep(201, b""),
        deep(190, b"'abc"),
        deep(190, b"\xff"),
        deep(1 << 20, b""),
    ] {
        assert_eq!(single_line_assignments(&source), Ok(BTreeSet::new()));
    }
    // The first pass's own MemoryError before a refused token stands.
    let source = format!("x = 1\ny = {}1 'abc\n", "-".repeat(6000));
    assert_eq!(
        parse_module_blocks(&cps(&source)).err(),
        Some(ExprError::Refused("stack"))
    );
    assert_eq!(
        single_line_assignments(source.as_bytes()),
        Err(LayoutError::MemoryError)
    );
}

/// `prefix + op * n + tail`.
fn run_of(prefix: &str, op: &str, n: usize, tail: &[u8]) -> Vec<u8> {
    [prefix.as_bytes(), op.repeat(n).as_bytes(), tail].concat()
}

#[test]
fn a_tokenizer_refusal_after_prefix_operators_is_asked_where_cpython_asks() {
    // CPython 3.13.13 asks for the token after a run of prefix operators
    // in the rule that takes its operand (`factor`, five calls short of
    // the atom; `inversion`, nineteen): its tokenizer's SyntaxError (the
    // empty set) stands up to the count given, and one more operator is
    // the parser's MemoryError. The leaf `x` overflows at 5970 either way.
    for (prefix, op, last, tail) in [
        ("", "-", 5974, b"'abc".as_slice()),
        ("x = ", "~", 5972, b"1__0"),
        ("X = 1\n", "-", 5974, b"\xff"),
        ("", "not ", 5988, b"'abc"),
        ("x = ", "not ", 5986, b"\\\n"),
        ("", "x if x else ", 5970, b"'abc"),
    ] {
        assert_eq!(
            single_line_assignments(&run_of(prefix, op, last, tail)),
            Ok(BTreeSet::new()),
            "{prefix:?} {op:?} * {last}"
        );
        assert_eq!(
            single_line_assignments(&run_of(prefix, op, last + 1, tail)),
            Err(LayoutError::MemoryError),
            "{prefix:?} {op:?} * {}",
            last + 1
        );
    }
    for (op, last) in [("-", 5969), ("not ", 5969)] {
        assert_eq!(
            single_line_assignments(&run_of("", op, last, b"x")),
            Ok(BTreeSet::new())
        );
        assert_eq!(
            single_line_assignments(&run_of("", op, last + 1, b"x")),
            Err(LayoutError::MemoryError)
        );
    }
}

#[test]
fn a_del_target_is_read_where_the_second_pass_reads_it() {
    // `del -x` is no target: the first pass reads no further, and
    // `invalid_del_stmt` reads the operators again with the second pass's
    // error rules. CPython 3.13.13 raises SyntaxError up to the count given
    // and MemoryError from one more: a number and `...` lie as deep as a
    // name there, a string two calls deeper (an f-string with no field
    // six, one with a field seven or more), a token no operand opens with
    // (`lambda` and `not` after `-` among them) one call short, the token
    // after a tokenizer refusal seven calls short of a `-` run's atom and
    // twenty-two of a `not` run's. This port declines the band below,
    // where that pass may run out of stack, and never answers MemoryError
    // there.
    for (op, last, tail) in [
        ("-", 5963, b"1".as_slice()),
        ("-", 5963, b"x"),
        ("-", 5963, b"..."),
        ("-", 5961, b"'s'"),
        ("-", 5957, b"f'x'"),
        ("-", 5964, b"$"),
        ("-", 5964, b"lambda: x"),
        ("-", 5964, b"not x"),
        ("-", 5970, b"'abc"),
        ("-", 5970, b"1__0"),
        ("not ", 5963, b"x"),
        ("not ", 5985, b"'abc"),
    ] {
        let below = single_line_assignments(&run_of("del ", op, last, tail));
        assert!(
            matches!(below, Ok(ref s) if s.is_empty()) || below == Err(LayoutError::NotPorted),
            "{op:?} * {last} + {tail:?}: {below:?}"
        );
        assert_eq!(
            single_line_assignments(&run_of("del ", op, last + 1, tail)),
            Err(LayoutError::MemoryError),
            "{op:?} * {} + {tail:?}",
            last + 1
        );
    }
    assert_eq!(
        single_line_assignments(&run_of("del ", "-", 5957, b"f'{x}'")),
        Err(LayoutError::MemoryError)
    );
}

#[test]
fn the_aliases_of_utf8_and_latin1_are_read() {
    for name in ["utf8", "UTF8", "u8", "utf", "cp65001", "_utf8", "utf--8"] {
        let source = format!("# coding: {name}\nX = 1\n");
        assert_eq!(assigned(&source), ["X"], "{name}");
        // The codec reads the whole source: a byte it does not read is a
        // SyntaxError, in a comment too.
        let bad = [source.as_bytes(), b"# \xff\n"].concat();
        assert_eq!(decode(&bad), Decoded::Syntax, "{name}");
    }
    for name in [
        "latin1",
        "Latin_1",
        "l1",
        "iso8859-1",
        "iso8859.1",
        "cp819",
        "8859",
        "latin",
        "ISO_8859-1-1987",
    ] {
        let source = [format!("# coding: {name}\nX = '").as_bytes(), b"\xe9'\n"].concat();
        assert_eq!(
            names(&single_line_assignments(&source).unwrap()),
            ["X"],
            "{name}"
        );
    }
    // A BOM beside an alias is the tokenizer's SyntaxError.
    assert_eq!(
        decode(b"\xef\xbb\xbf# coding: utf8\nx = 1\n"),
        Decoded::Syntax
    );
    // `get_coding_spec` skips a tab after the colon.
    assert_eq!(
        names(&single_line_assignments(b"# coding:\tlatin-1\nX = '\xe9'\n").unwrap()),
        ["X"]
    );
}

#[test]
fn a_codec_past_utf8_and_latin1_is_a_gap() {
    for source in [
        "# coding: cp1252\nx = 1\n",
        "# coding: ascii\nx = 1\n",
        "\n# coding=bogus\nx = 1\n",
        // `get_normal_name` reads twelve characters: past them the name is
        // the codec's to look up, which knows none of these.
        "# coding: iso-latin-1x\nx = 1\n",
        "# coding: latin.1\nx = 1\n",
        "# coding: utf8.x\nx = 1\n",
    ] {
        assert_eq!(decode(source.as_bytes()), Decoded::NotPorted, "{source:?}");
        assert_eq!(
            single_line_assignments(source.as_bytes()),
            Err(LayoutError::NotPorted)
        );
    }
    // A BOM beside any other cookie is the tokenizer's SyntaxError.
    assert_eq!(
        decode(b"\xef\xbb\xbf# coding: cp1252\nx = 1\n"),
        Decoded::Syntax
    );
    // A cookie after code on line 1 is not one.
    assert_eq!(assigned("x = 1 # coding: cp1252\n"), ["x"]);
    assert_eq!(assigned("x = 1\n# coding: cp1252\ny = 2\n"), ["x", "y"]);
}

#[test]
fn latin1_reads_every_byte_as_its_code_point() {
    let found = single_line_assignments(b"# -*- coding: iso_8859_1 -*-\nn\xe9 = 1\n").unwrap();
    assert_eq!(found, BTreeSet::from([vec![0x6E, 0xE9]]));
    // Without the cookie the byte is not UTF-8: a SyntaxError.
    assert_eq!(single_line_assignments(b"n\xe9 = 1\n"), Ok(BTreeSet::new()));
}

#[test]
fn bytes_utf8_does_not_read_are_read_past_only_in_a_comment() {
    assert_eq!(
        names(&single_line_assignments(b"x = 1 # \xff\ny = 2\n").unwrap()),
        ["x", "y"]
    );
    assert!(single_line_assignments(b"x = '\xff'\ny = 2\n")
        .unwrap()
        .is_empty());
    assert!(single_line_assignments(b"\xff\nx = 1\n")
        .unwrap()
        .is_empty());
}

#[test]
fn the_column_and_lines_are_read_over_the_folded_source() {
    assert_eq!(assigned("x = 1; y = 2\n"), ["x"]);
    assert_eq!(assigned("x = 1\n\x0cy = 2\n"), ["x"]);
    assert_eq!(assigned("x = 1\r\ny = (\r\n2)\r\nz = 3"), ["x", "z"]);
    assert_eq!(assigned("x = 1\ry = (\r2)\rz = 3\r"), ["x", "z"]);
    // The first assignment of a name decides it, a later one does not.
    assert_eq!(assigned("x = (\n1)\nx = 2\n"), Vec::<String>::new());
    assert_eq!(assigned("x = 1\nx = (\n2)\n"), ["x"]);
    // Nested and compound statements are not the module's.
    assert_eq!(
        assigned("if 1:\n    x = 1\ndef f():\n    y = 1\n"),
        Vec::<String>::new()
    );
    // One Name target alone.
    assert_eq!(assigned("x = y = 1\n(z) = 1\nw.a = 1\n"), ["z"]);
}

#[test]
fn git_bool_reads_int_as_python_does() {
    let yes = |s: &str| git_bool(Some(&cps(s)));
    assert!(yes(" Yes\t") && yes("\u{ff11}") && yes("1_0") && yes("-1"));
    assert!(!yes("0_0") && !yes("1__0") && !yes("0x1") && !yes("") && !git_bool(None));
    assert!(yes(&"1".repeat(4300)) && !yes(&"1".repeat(4301)));
    assert_eq!(
        literal_pathspecs(&[cps("a")], Some(&cps("0"))),
        [cps(":(literal)a")]
    );
    assert_eq!(literal_pathspecs(&[cps("a")], Some(&cps("on"))), [cps("a")]);
}

#[test]
fn spelled_of_an_unchosen_spec_is_its_own_spelling() {
    let mut chosen = BTreeMap::new();
    chosen.insert(cps("b"), vec![]);
    let spell = Spelled {
        chosen,
        declined: true,
    };
    assert_eq!(spell.of(&cps("a")), [cps("a")]);
    assert!(spell.of(&cps("b")).is_empty());
    assert!(spell.declined());
}

fn spelled_row(specs: Value, anchor: Value, g: Value) -> Value {
    json!({"k": "spelled", "cwd": "w", "specs": specs, "top": "top", "anchor": anchor,
           "since": null, "found": null, "env": null, "g": g, "pairs": []})
}

#[test]
fn the_anchor_s_own_spelling_is_chosen_only_where_its_tree_holds_it() {
    let nfc = "caf\u{e9}.py";
    let nfd = "cafe\u{301}.py";
    let hash = |n: u8| format!("{:040x}", n);
    // Under an anchor each spec is asked in its own spelling alone.
    let (answer, calls, _) = run_row(&spelled_row(json!([nfc]), json!(A), json!([hash(1)])));
    assert_eq!(answer["chosen"], json!([[nfc, [nfc]]]));
    assert_eq!(calls[0][3], json!(format!("{A}:{nfc}\n")));
    let missing = json!([format!("{A}:{nfc} missing\n")]);
    let (answer, _, _) = run_row(&spelled_row(json!([nfc]), json!(A), missing));
    assert_eq!(answer["chosen"], json!([[nfc, [nfc, nfd]]]));
    // Another count of lines is no answer: every spelling.
    let two = json!([format!("{}\n{}\n", hash(1), hash(2))]);
    let (answer, _, _) = run_row(&spelled_row(json!([nfc]), json!(A), two));
    assert_eq!(answer["chosen"], json!([[nfc, [nfc, nfd]]]));
}

#[test]
fn on_dates_a_held_capped_spec_reads_every_form() {
    let capped = format!("{}\u{e9}.py", "\u{e9}/".repeat(6));
    let nfd = format!("{}e\u{301}.py", "e\u{301}/".repeat(6));
    let held = format!("{}\n", "1".repeat(40));
    // HEAD holds the spec's own spelling: on dates both forms are read.
    let (answer, calls, _) = run_row(&spelled_row(
        json!([capped]),
        Value::Null,
        json!([format!("HEAD:{nfd} missing\n{held}")]),
    ));
    assert_eq!(answer["declined"], json!(false));
    let forms = answer["chosen"][0][1].as_array().unwrap();
    assert!(
        forms.contains(&json!(capped)) && forms.contains(&json!(nfd)),
        "{answer}"
    );
    assert_eq!(calls.as_array().unwrap().len(), 1);
}

#[test]
fn an_anchor_never_reads_the_pairs() {
    let capped = format!("{}\u{e9}.py", "\u{e9}/".repeat(6));
    let mut row = spelled_row(json!([capped]), json!(A), json!(["x\nx\n"]));
    row["since"] = json!("2001-02-03T04:05:06+00:00");
    // No pairs answer is scripted: a call fails the row.
    let (answer, calls, _) = run_row(&row);
    assert_eq!(answer, json!({"chosen": [[capped, []]], "declined": true}));
    assert!(
        calls.as_array().unwrap().iter().all(|c| c[0] != "pairs"),
        "{calls}"
    );
}

#[test]
fn a_capped_spec_found_in_no_form_declines() {
    let capped = format!("{}\u{e9}.py", "\u{e9}/".repeat(6));
    let (answer, calls, _) = run_row(&spelled_row(
        json!([capped]),
        Value::Null,
        json!(["x\nx\n"]),
    ));
    assert_eq!(answer, json!({"chosen": [[capped, []]], "declined": true}));
    assert_eq!(calls[0][0], "g");
}

fn floor_row(g: Value, blob: Value, refusal: Value) -> Value {
    json!({"k": "floor", "cwd": "w", "top": "top", "found": null, "shas": [A],
           "specs": ["a.py", "b.py"], "pathspecs": [":(literal)a.py"],
           "claims": [["literal", "a.py", "X"], ["literal", "b.py", "X"]], "spell": [],
           "g": g, "blob": blob, "refusal": refusal})
}

fn window() -> String {
    format!(
        "\x01{A}\n:100644 100644 {X1} {X2} M\ta.py\n:000000 100644 {z} {X1} A\tb.py\n",
        z = "0".repeat(40)
    )
}

#[test]
fn a_failure_is_noted_for_each_path_with_a_missing_blob() {
    let held = format!("{X1} missing\n{X2} missing\n");
    let row = floor_row(json!([window(), held, ""]), Value::Null, Value::Null);
    let (answer, _, failed) = run_row(&row);
    assert_eq!(answer["paths"], json!(["a.py", "b.py"]));
    assert_eq!(failed, 2);
}

#[test]
fn a_memory_error_in_a_blob_passes_out_of_the_floor() {
    let deep = format!("X = {}1\n", "-".repeat(6000));
    let held = format!("{X1} blob 6\n{X2} blob {}\n", deep.len());
    let out = format!("{X1} blob 6\nX = 1\n\n{X2} blob {}\n{deep}\n", deep.len());
    let row = floor_row(
        json!([window(), held]),
        json!({"rc": 0, "out": out}),
        Value::Null,
    );
    let (answer, _, _) = run_row(&row);
    assert_eq!(answer, json!({"raise": "MemoryError"}));
}

/// `read_blobs` over a scripted batch: the discovery rule's answer, then
/// the framing.
type Blobs = Result<Option<BTreeMap<PyStr, Vec<u8>>>, LayoutError>;

fn read(refusal: Result<bool, Failure>, out: &str) -> (Blobs, Value) {
    let log = Default::default();
    let mut proc = Proc {
        replies: Default::default(),
        found: Value::Null,
        blob: json!({"rc": 0, "out": out}),
        log: std::rc::Rc::clone(&log),
    };
    let (scope, global, env) = (Scope::default(), AtomicI64::new(0), Env::new());
    let (mut seen, mut counts, mut files) = (NotADirectorySeen::new(), Counts::default(), Agree);
    let mut runner = OriginRunner::new(
        Context {
            flavour: Flavour::Posix,
            scope: &scope,
            clock: &|| 0.,
            env: &env,
            global_unanswered: &global,
            first_not_a_directory: &mut seen,
        },
        &mut proc,
        &mut files,
        &mut counts,
    );
    let (mut root, mut keys, memo) = (Root, NoKeys, Memo::new());
    let mut fx = Effects {
        runner: &mut runner,
        git_reads: &mut root,
        keys: &mut keys,
        memo: &memo,
    };
    let blobs = BTreeSet::from([cps(X1)]);
    let sizes: Held = BTreeMap::from([(cps(X1), 6)]);
    let mut refused = |_: &[u32]| refusal;
    let found = read_blobs(&mut fx, &mut refused, &cps("top"), &blobs, &sizes);
    drop(runner);
    let calls = json!(*log.borrow());
    (found, calls)
}

#[test]
fn the_discovery_rule_not_ported_is_a_gap_before_git() {
    let (found, calls) = read(Err(Failure::NotPorted), "");
    assert_eq!(found, Err(LayoutError::NotPorted));
    assert_eq!(calls, json!([]));
    let (found, _) = read(Err(Failure::Unsettled), "");
    assert_eq!(found, Err(LayoutError::Discovery(Failure::Unsettled)));
    let (found, calls) = read(Ok(true), "");
    assert_eq!((found, calls), (Ok(None), json!([])));
}

#[test]
fn the_batch_is_framed_byte_for_byte() {
    let good = format!("{X1} blob 6\nX = 1\n\n");
    assert_eq!(
        read(Ok(false), &good).0,
        Ok(Some(BTreeMap::from([(cps(X1), b"X = 1\n".to_vec())])))
    );
    for bad in [
        format!("{X1} blob 5\nX = 1\n\n"),
        format!("{X1} blob 6\nX = 1\n"),
        format!("{X1} blob 6\nX = 1\n\n\n"),
        format!("{X1}  blob 6\nX = 1\n\n"),
        format!("{X1} blob 6\r\nX = 1\n\n"),
    ] {
        assert_eq!(read(Ok(false), &bad).0, Ok(None), "{bad:?}");
    }
}
