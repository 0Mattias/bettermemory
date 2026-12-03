//! Cases a plausible wrong reading of the `match` statement fails
//! (`pysyntax::module_expr::parse_module_blocks`): a block on the head's
//! line, a line other than `case` in the block, a complex literal with a
//! wrong part, `_` as a target or a mapping's rest, a positional class
//! argument after a keyword, a keyword named `_` read after a positional
//! one, a star outside a sequence, an open sequence's trailing comma
//! before a guard refused, an irrefutable pattern before the last case
//! refused, a capture read as a bound `Name`, a walrus target in the
//! subject, a guard or a pattern's string not bound, a group read as a
//! sequence, `_` read as a name, a constant identifier's ValueError raised
//! where the reference raises a SyntaxError or the reverse, a pattern's
//! span started at its first alternative and not at the `(` before it,
//! each slot's stack offset by one, and the pattern bound and a string
//! pattern's decline point moved. Each answer is CPython 3.13.13's, and
//! each decline point is the port's own.

mod common;
#[path = "common/pysyntax_expr.rs"]
mod expr;

use bettermemory_core::pysyntax::module_expr::{
    parse_module_blocks, ExprError, Node, Tree, C_RECURSION_LIMIT,
};
use expr::{ids, names};

const NONE: &str = "\u{ff2e}\u{ff4f}\u{ff4e}\u{ff45}";
const SYNTAX: Option<ExprError> = Some(ExprError::Refused("syntax"));
const VALUE: Option<ExprError> = Some(ExprError::Refused("value"));

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn read(s: &str) -> Result<Tree, ExprError> {
    parse_module_blocks(&cps(s))
}

fn case(p: &str) -> String {
    format!("match x:\n    case {p}: pass\n")
}

fn all<'t>(t: &'t Tree, kind: &str) -> Vec<&'t Node> {
    t.nodes.iter().filter(|n| n.kind == kind).collect()
}

/// A tree about 5,970 deep: `ast2obj` converts it where the C recursion
/// limit is 10,000 (POSIX) and raises RecursionError under Windows' 3,000
/// (x64) and 1,000 (arm64).
fn deep_answer() -> Option<ExprError> {
    if C_RECURSION_LIMIT >= 10_000 {
        None
    } else {
        Some(ExprError::Refused("recursion"))
    }
}

#[test]
fn a_match_needs_its_block_of_cases() {
    for s in [
        "match x: case 1: pass\n",
        "match x:\n    pass\n",
        "match x:\n    case 1: pass\n    x = 1\n",
        "case x: pass\n",
        "match x\n    case 1: pass\n",
        "match *x:\n    case 1: pass\n",
        "match x, y\n",
    ] {
        assert_eq!(read(s).err(), SYNTAX, "{s:?}");
    }
    for s in ["match x:\n", "match x:\npass\n"] {
        assert!(read(s).is_err(), "{s:?}");
    }
    for s in [
        "match *x, y:\n    case 1: pass\n",
        "match x,:\n    case 1: pass\n",
        "match = 1\n",
        "match(x)\n",
        "match[x]\n",
        "match.x: int\n",
    ] {
        assert!(read(s).is_ok(), "{s:?}");
    }
    assert!(all(&read("match = 1\n").unwrap(), "Match").is_empty());
}

#[test]
fn each_pattern_is_read_or_refused_as_the_reference_does() {
    for p in [
        "1 + 2",
        "1j + 1",
        "1j + 2j",
        "1 - -2j",
        "-x",
        "x as _",
        "{**_}",
        "{**rest, 1: x}",
        "C(k=1, x)",
        "*x",
        "(*x)",
        "_.x",
        "_()",
        "'a'.b",
        "{a: 1}",
        "b'x' 'y'",
        "x := 1",
        "lambda: 1",
        "await x",
        "[x for x in y]",
        "C(*a)",
        "C(**k)",
        "C(a=*b)",
        "{1}",
        "x if *y",
        "x if y, z",
        "x if yield",
    ] {
        assert_eq!(read(&case(p)).err(), SYNTAX, "{p:?}");
    }
    for p in [
        "1 + 2j",
        "-1 - 2.5j",
        "-1j",
        "- 1",
        "_ as x",
        "(1 as x)",
        "{**rest}",
        "{**rest,}",
        "C(x, k=1)",
        "C(k=1, k=2)",
        "*x,",
        "[*x]",
        "*x, *y",
        "(*x,)",
        "_ | x",
        "x | 1",
        "{a.b: 1}",
        "{None: 1}",
        "{-1: x}",
        "{f'x': 1}",
        "{'a' 'b': 1}",
        "f'a' 'b'",
        "{1: _, **r}",
        "{}",
        "{1: 1, 1: 2}",
        "[x] | (y)",
        "x if y := 1",
        "x if lambda: 1",
        "x if await y",
        "a, if b",
        "*a, if b",
        "a, b, if b",
        "a, if (c := b)",
    ] {
        assert!(read(&case(p)).is_ok(), "{p:?}");
    }
}

/// `positional_patterns` reads `_` as the wildcard, which no lookahead
/// guards, so a keyword named `_` right after a positional pattern leaves
/// the `=` to no alternative; after a keyword, `keyword_patterns` reads it.
#[test]
fn a_wildcard_keyword_after_a_positional_pattern_is_refused() {
    for p in [
        "C(1, _=2)",
        "C(x, _=2)",
        "C(_, _=2)",
        "C(x, _=2, k=3)",
        "[C(y, _=2)]",
        "C(1,\n   _=2)",
        "C(D(1), _=2)",
        "C(1, _ =2)",
    ] {
        assert_eq!(read(&case(p)).err(), SYNTAX, "{p:?}");
    }
    // Refused at the `=`, before the constant's identifier is read.
    assert_eq!(read(&case(&format!("C(1, _={NONE})"))).err(), SYNTAX);
    for p in [
        "C(_=1)",
        "C(_=1, k=2)",
        "C(_=1, _=2)",
        "C(k=1, _=2)",
        "C(1, k=2, _=3)",
        "C(1, _)",
        "C(1, _, k=2)",
        "C(1, x=2)",
    ] {
        assert!(read(&case(p)).is_ok(), "{p:?}");
    }
}

/// An irrefutable pattern before the last case is the compiler's fault,
/// not the parser's: `ast.parse` reads the module.
#[test]
fn an_irrefutable_pattern_before_the_last_case_is_read() {
    for p in ["x", "_", "(y)", "z as w", "_ as y", "1 | x", "\u{ff58}"] {
        let s = format!("match x:\n    case {p}: pass\n    case 1: pass\n");
        let t = read(&s).unwrap_or_else(|e| panic!("{p:?}: {e:?}"));
        assert_eq!(all(&t, "match_case").len(), 2, "{p:?}");
    }
}

#[test]
fn a_constant_identifier_raises_where_the_reference_raises() {
    for s in [
        case(NONE),
        case(&format!("C(k=1, a.{NONE})")),
        case(&format!("C(k=1, {NONE})")),
        case(&format!("C({NONE}=1)")),
        case(&format!("x if {NONE}")),
        format!("match.{NONE}:\n"),
        format!("match x.{NONE}:\n    case 1: pass\n"),
    ] {
        assert_eq!(read(&s).err(), VALUE, "{s:?}");
    }
    // The string is read and the `.` after it refused before the name.
    assert_eq!(read(&case(&format!("'a'.{NONE}"))).err(), SYNTAX);
}

#[test]
fn a_capture_is_a_pattern_name_and_a_walrus_a_bound_name() {
    let t = read("match y:\n    case [x, *r] | {'k': r, **x} as z: pass\n").unwrap();
    assert!(all(&t, "Name")
        .iter()
        .all(|n| n.name.as_deref() == Some(&[0x79][..])));
    assert_eq!(
        ids(&t),
        "MatchAs z;MatchAs x;MatchStar r;MatchMapping x;MatchAs r"
    );
    let t = read(
        "match (a := 1), *b:\n    case f'{(z := 2)}' if (g := 3): c = 4\n    case _: d.e = 5\n",
    )
    .unwrap();
    assert_eq!(names(&t)[0], ["a", "c", "e", "g", "z"]);
    assert_eq!(names(&t)[1], ["a", "c", "g", "z"]);
    let t = read("match x:\n    case None | True as t: pass\n    case a.b.C(k=_): pass\n").unwrap();
    assert_eq!(
        ids(&t),
        "MatchAs t;MatchSingleton None;MatchSingleton True;MatchClass k;MatchAs "
    );
}

#[test]
fn a_parenthesised_pattern_is_a_group_and_a_comma_makes_a_sequence() {
    for (p, kind) in [
        ("(x)", "MatchAs"),
        ("((x))", "MatchAs"),
        ("(1 | 2)", "MatchOr"),
        ("(x,)", "MatchSequence"),
        ("()", "MatchSequence"),
        ("[x]", "MatchSequence"),
        ("[]", "MatchSequence"),
        ("x,", "MatchSequence"),
        ("a.b", "MatchValue"),
        ("x", "MatchAs"),
    ] {
        let t = read(&case(p)).unwrap();
        let at = t.nodes.iter().position(|n| n.kind == "match_case").unwrap();
        let pattern = t.kids(at as u32)[0];
        assert_eq!(t.nodes[pattern as usize].kind, kind, "{p:?}");
    }
}

#[test]
fn a_pattern_starts_at_the_bracket_before_it() {
    // `case` is on the second line, which starts at offset 9.
    let t = read("match x:\n    case (a) | b if c: pass\n").unwrap();
    let or = all(&t, "MatchOr")[0];
    let a = all(&t, "MatchAs")[0];
    assert_eq!((or.start, or.end), (18, 25));
    assert_eq!((a.start, a.end), (19, 20));
}

/// Each slot's sources and the most `-` the reference reads there.
const BOUNDS: &[(&str, &str, usize)] = &[
    ("match x:\n case 1 if ", "x: pass\n", 5967),
    ("match ", "x:\n case 1: pass\n", 5968),
    ("match x:\n case 1: ", "x\n", 5964),
    ("match x:\n case 1:\n  ", "x\n", 5961),
    ("match x:\n case 1:\n  if ", "x: pass\n", 5962),
    ("match x:\n case 1: pass\n case 2 if ", "x: pass\n", 5967),
    ("match x, y, ", "z:\n case 1: pass\n", 5965),
];

#[test]
fn each_slot_overflows_where_the_reference_does() {
    for &(head, tail, n) in BOUNDS {
        let at = |k: usize| read(&format!("{head}{}{tail}", "-".repeat(k))).err();
        assert_eq!(at(n), deep_answer(), "{head:?} {n}");
        assert_eq!(
            at(n + 1),
            Some(ExprError::Refused("stack")),
            "{head:?} {}",
            n + 1
        );
    }
}

/// A pattern's f-string field, the most `-` the reference reads there,
/// and the fewest the port declines (`stack bound`): an alternative, a
/// sequence's element and a mapping's key lie further than the first
/// pattern, and a bracket level further again.
const STRINGS: &[(&str, &str, usize, usize)] = &[
    ("match x:\n case f'{", "x}': pass\n", 5950, 5932),
    ("match x:\n case 1 | f'{", "x}': pass\n", 5949, 5926),
    ("match x:\n case {f'{", "x}': 1}: pass\n", 5945, 5914),
    ("match x:\n case [f'{", "x}']: pass\n", 5941, 5914),
];

#[test]
fn a_pattern_string_near_the_stack_is_declined() {
    let bound = Some(ExprError::Declined("stack bound"));
    for &(head, tail, n, d) in STRINGS {
        let at = |k: usize| read(&format!("{head}{}{tail}", "-".repeat(k))).err();
        assert_eq!(at(n - 60), deep_answer(), "{head:?}");
        assert_eq!(at(d - 1), deep_answer(), "{head:?} {}", d - 1);
        for k in [d, n, n + 1, n + 100] {
            assert_eq!(at(k), bound, "{head:?} {k}");
        }
    }
}

/// A string pattern first in its case: its f-string field is read to
/// 5,931 `-` and declined from 5,932 (the reference reads to 5,950).
#[test]
fn a_first_string_pattern_is_declined_from_its_bound() {
    let at = |k: usize| {
        read(&format!(
            "match x:\n case f'{{{}x}}': pass\n",
            "-".repeat(k)
        ))
        .err()
    };
    assert_eq!(at(5931), deep_answer());
    assert_eq!(at(5932), Some(ExprError::Declined("stack bound")));
}

/// A pattern 150 brackets deep in the block of the last `elif` of a chain:
/// the reference parses it after 4,622 `elif`s and overflows after 4,623;
/// the port reads it to 4,120 and declines (`stack bound`) from 4,121.
#[test]
fn a_pattern_deep_in_an_elif_chain_is_declined_before_the_stack() {
    let at = |k: usize| {
        read(&format!(
            "if a: pass\n{}elif a:\n match x:\n  case {}x{}: pass\n",
            "elif a: pass\n".repeat(k),
            "[".repeat(150),
            "]".repeat(150)
        ))
        .err()
    };
    let bound = Some(ExprError::Declined("stack bound"));
    assert_eq!(at(4120), deep_answer());
    assert_eq!(at(4121), bound);
    assert_eq!(at(4623), bound);
}

/// Sources refused for syntax after a case head and the fewest `-` the
/// port declines them from (`stack bound`): the case head's patterns
/// count 20 past its place for the second pass's estimate, and an
/// `expression` after `as` lies past the brackets open. The reference
/// refuses each with a SyntaxError on both sides of the boundary (`case y
/// as ` + `-` * k + `x` to 5,958, a MemoryError from 5,959).
const REFUSED: &[(&str, &str, usize)] = &[
    ("match x:\n case 1:\n  ", "x y\n", 5911),
    ("match x:\n case 1: ", "x y\n", 5905),
    ("match x:\n case y as ", "x: pass\n", 5905),
    ("match x:\n case [y as ", "x]: pass\n", 5867),
];

#[test]
fn a_refused_source_after_a_case_head_is_declined_from_its_bound() {
    for &(head, tail, d) in REFUSED {
        let at = |k: usize| read(&format!("{head}{}{tail}", "-".repeat(k))).err();
        assert_eq!(at(d - 1), SYNTAX, "{head:?} {}", d - 1);
        assert_eq!(
            at(d),
            Some(ExprError::Declined("stack bound")),
            "{head:?} {d}"
        );
    }
}

/// A constant's identifier among a class pattern's positional patterns
/// after a keyword is the second pass's ValueError, and a legacy `print`
/// line before it is the second pass's SyntaxError first (the reference
/// raises SyntaxError): declined (`second pass`), as `stmt` declines a
/// ValueError past a legacy line.
#[test]
fn a_late_class_argument_after_a_legacy_print_is_declined() {
    let s = format!("print -x\nmatch y:\n case C(k=1, a.{NONE}): pass\n");
    assert_eq!(read(&s).err(), Some(ExprError::Declined("second pass")));
    let s = format!("match y:\n case C(k=1, a.{NONE}): pass\n");
    assert_eq!(read(&s).err(), VALUE);
}
