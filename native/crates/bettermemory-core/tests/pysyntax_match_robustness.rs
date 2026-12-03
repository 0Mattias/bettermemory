//! The `match` statement of `pysyntax::module_expr::parse_module_blocks`
//! over hostile input: 49 nested `match` statements with a `-` chain at
//! the pinned boundary and patterns 200 brackets deep on a 64 KiB thread
//! (nothing recurses), 100,000 cases, alternatives, elements, class
//! arguments and mapping entries in time linear in the source, a million
//! operators in a subject and a guard, and token soups and every
//! truncation of a deep module without a panic.

mod timing;

use bettermemory_core::pysyntax::module_expr::{parse_module_blocks, ExprError, C_RECURSION_LIMIT};

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

/// `parse_module_blocks` on a thread with a 64 KiB stack.
fn small_stack(text: String) -> Result<usize, ExprError> {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || parse_module_blocks(&cps(&text)).map(|t| t.nodes.len()))
        .unwrap()
        .join()
        .unwrap()
}

/// A `match` and a guarded `case` a level, `tail` in the innermost case's
/// block: the module and its innermost place. A case's indented block lies
/// 8 calls past its `match`'s place.
fn nested(levels: usize, tail: &str) -> (String, usize) {
    let mut lines = Vec::new();
    for k in 0..levels {
        lines.push(format!("{}match x{k}:", " ".repeat(2 * k)));
        lines.push(format!("{}case [a{k}, *b] if c:", " ".repeat(2 * k + 1)));
    }
    lines.push(format!("{}{tail}", " ".repeat(2 * levels)));
    (lines.join("\n") + "\n", 8 * levels)
}

#[test]
fn forty_nine_levels_of_match_need_no_stack() {
    for levels in [1, 2, 3, 4, 10, 49] {
        let n = 5969 - nested(levels, "").1;
        let at = |k: usize| nested(levels, &format!("{}x", "-".repeat(k))).0;
        // A tree about 5,970 deep: `ast2obj` converts it where the C
        // recursion limit is 10,000 and raises RecursionError under
        // Windows' 3,000 and 1,000.
        let deep = if C_RECURSION_LIMIT >= 10_000 {
            None
        } else {
            Some(ExprError::Refused("recursion"))
        };
        assert_eq!(small_stack(at(n)).err(), deep, "{levels}");
        assert_eq!(
            small_stack(at(n + 1)),
            Err(ExprError::Refused("stack")),
            "{levels}"
        );
    }
    assert!(small_stack(nested(49, "pass").0).is_ok());
    // The tokenizer's 100 levels.
    assert!(small_stack(nested(50, "pass").0).is_err());
}

#[test]
fn patterns_two_hundred_brackets_deep_need_no_stack() {
    for (open, close) in [
        ("[", "]"),
        ("(", ")"),
        ("{1: ", "}"),
        ("C(", ")"),
        ("C(k=", ")"),
        ("(", ",)"),
        ("[x, ", "]"),
        ("(1 | ", ")"),
    ] {
        let at = |d: usize, levels: usize| {
            let p = format!("{}x{}", open.repeat(d), close.repeat(d));
            small_stack(
                nested(
                    levels,
                    &format!("match y:\n{}case {p}: pass", " ".repeat(2 * levels + 1)),
                )
                .0,
            )
        };
        assert!(at(200, 0).is_ok(), "{open:?}");
        assert_eq!(
            at(201, 0),
            Err(ExprError::Refused("too many nested parentheses")),
            "{open:?}"
        );
        // Deep in the module the reference reads it too, and the port
        // reads it or declines it.
        let deep = at(200, 49);
        assert!(
            matches!(deep, Ok(_) | Err(ExprError::Declined("stack bound"))),
            "{open:?}: {deep:?}"
        );
    }
}

#[test]
fn a_million_operators_in_a_slot_need_no_stack() {
    for (head, tail) in [
        ("match ", "x:\n case 1: pass\n"),
        ("match x:\n case 1 if ", "x: pass\n"),
        ("match x:\n case 1: ", "x\n"),
        ("match x:\n case f'{", "x}': pass\n"),
        ("match x:\n case {1: f'{", "x}'}: pass\n"),
    ] {
        let text = format!("{head}{}{tail}", "-".repeat(1_000_000));
        let answer = small_stack(text);
        assert!(
            matches!(
                answer,
                Err(ExprError::Refused("stack") | ExprError::Declined("stack bound"))
            ),
            "{head:?}: {answer:?}"
        );
    }
}

fn grows(name: &str, make: impl Fn(usize) -> String) {
    let (small, large) = (cps(&make(10_000)), cps(&make(100_000)));
    assert!(parse_module_blocks(&large).is_ok(), "{name}");
    timing::grows_within(
        name,
        timing::TENFOLD,
        &mut || timing::once(|| parse_module_blocks(&small).unwrap()),
        &mut || timing::once(|| parse_module_blocks(&large).unwrap()),
    );
}

#[test]
fn a_100000_case_match_is_linear() {
    grows("match: 10,000 and 100,000 cases", |n| {
        format!(
            "match x:\n{}",
            "    case [a, *b] | {'k': C(d, e=f)} if g: h = 1\n".repeat(n)
        )
    });
}

#[test]
fn a_100000_alternative_pattern_is_linear() {
    grows("match: 10,000 and 100,000 alternatives", |n| {
        format!(
            "match x:\n    case {}y: pass\n",
            "a.b | -1 | 'c' | ".repeat(n)
        )
    });
}

#[test]
fn a_100000_element_sequence_is_linear() {
    grows("match: 10,000 and 100,000 sequence elements", |n| {
        format!(
            "match x:\n    case [{}*y]: pass\n",
            "a, 1 + 2j, None, ".repeat(n)
        )
    });
}

#[test]
fn a_100000_argument_class_pattern_is_linear() {
    grows("match: 10,000 and 100,000 class arguments", |n| {
        let kw: String = (0..n).map(|k| format!("k{k}=v, ")).collect();
        format!("match x:\n    case a.C({}{kw}): pass\n", "y, ".repeat(n))
    });
}

#[test]
fn a_100000_entry_mapping_is_linear() {
    grows("match: 10,000 and 100,000 mapping entries", |n| {
        let entries: String = (0..n).map(|k| format!("{k}: v, ")).collect();
        format!("match x:\n    case {{{entries}**r}}: pass\n")
    });
}

#[test]
fn a_100000_match_module_is_linear() {
    grows("match: 10,000 and 100,000 sibling statements", |n| {
        "match (w := x), *y:\n    case (1 | 2) as z if w:\n        match z:\n            case _: pass\n"
            .repeat(n / 10)
    });
}

const SOUP: &[&str] = &[
    "x",
    "_",
    "1",
    "1j",
    "'s'",
    "f'{",
    "}'",
    "None",
    "(",
    ")",
    "[",
    "]",
    "{",
    "}",
    ",",
    ":",
    ";",
    ".",
    "*",
    "**",
    "|",
    "-",
    "+",
    "=",
    ":=",
    "as",
    "if",
    "match",
    "case",
    "pass",
    "\n",
    "\n    ",
    "\n        ",
    "\n\t",
    " ",
    "\u{ff2e}\u{ff4f}\u{ff4e}\u{ff45}",
];

#[test]
fn token_soups_and_truncations_do_not_panic() {
    let mut state: u64 = 0x3C6E_F372_FE94_F82B;
    let mut draw = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize
    };
    for _ in 0..20_000 {
        let n = 1 + draw() % 30;
        let body: String = (0..n).map(|_| SOUP[draw() % SOUP.len()]).collect();
        let _ = parse_module_blocks(&cps(&body));
        let _ = parse_module_blocks(&cps(&format!("match x:\n case {body}")));
    }
    let whole = cps(&nested(
        20,
        "match a, *b:\n case {1: [c, *d], **e} | F(g, h=-1 + 2j) as i if (j := k): l",
    )
    .0);
    for k in 0..=whole.len() {
        let _ = parse_module_blocks(&whole[..k]);
    }
}
