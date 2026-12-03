//! Type parameters and the `type` statement of
//! `pysyntax::module_expr::parse_module_blocks` over hostile input: bounds
//! and defaults 200 brackets deep on a 64 KiB thread (nothing recurses), a
//! million operators in each slot, 100,000 type parameters in one list and
//! 10,000 aliases in time linear in the source, and token soups and every
//! truncation of a generic module without a panic.

mod timing;

use bettermemory_core::pysyntax::module_expr::{parse_module, parse_module_blocks, ExprError};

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

/// Each slot a type parameter list holds: (head, tail) around it.
const SLOTS: &[(&str, &str)] = &[
    ("def f[T: ", "](): pass\n"),
    ("def f[T = ", "](): pass\n"),
    ("def f[A, T: ", "](): pass\n"),
    ("def f[*Ts = ", "](): pass\n"),
    ("def f[*Ts = *", "](): pass\n"),
    ("def f[**P = ", "](): pass\n"),
    ("class C[T: ", "]: pass\n"),
    ("type X[T: ", "] = 1\n"),
    ("type X = ", "\n"),
    ("if x:\n    type X[T = ", "] = 1\n"),
];

#[test]
fn bounds_two_hundred_brackets_deep_need_no_stack() {
    for &(head, tail) in SLOTS {
        for (open, close) in [("(", ")"), ("[", "]"), ("f(", ")"), ("{", "}")] {
            let at = |d: usize| {
                small_stack(format!(
                    "{head}{}x{}{tail}",
                    open.repeat(d),
                    close.repeat(d)
                ))
            };
            // The tokenizer's 200 brackets, the list's own `[` among them.
            let most = 200 - head.matches('[').count();
            assert!(at(most).is_ok(), "{head:?} {open:?}");
            assert_eq!(
                at(most + 1),
                Err(ExprError::Refused("too many nested parentheses")),
                "{head:?} {open:?}"
            );
        }
    }
}

#[test]
fn a_million_operators_in_a_slot_need_no_stack() {
    for &(head, tail) in SLOTS {
        let text = format!("{head}{}x{tail}", "-".repeat(1_000_000));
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
fn a_100000_parameter_list_is_linear() {
    grows("def: 10,000 and 100,000 type parameters", |n| {
        let params: Vec<String> = (0..n)
            .map(|k| match k % 3 {
                0 => format!("T{k}: int = str"),
                1 => format!("*Ts{k} = *a"),
                _ => format!("**P{k} = b"),
            })
            .collect();
        format!("def f[{}](): pass\n", params.join(", "))
    });
    grows("type: 10,000 and 100,000 type parameters", |n| {
        let params: Vec<String> = (0..n).map(|k| format!("T{k}")).collect();
        format!("type X[{}] = 1\n", params.join(", "))
    });
}

#[test]
fn ten_thousand_aliases_are_linear() {
    // 1,000 and 10,000 aliases, each with a list, a bound and a default.
    let make = |n: usize| cps(&"type X[T: int = str, *Ts] = dict[T, *Ts]\n".repeat(n));
    let (small, large) = (make(1_000), make(10_000));
    let tree = parse_module_blocks(&large).expect("read");
    assert_eq!(tree.body.len(), 10_000);
    assert!(parse_module(&large).is_ok());
    timing::grows_within(
        "type: 1,000 and 10,000 aliases",
        timing::TENFOLD,
        &mut || timing::once(|| parse_module_blocks(&small).unwrap()),
        &mut || timing::once(|| parse_module_blocks(&large).unwrap()),
    );
}

/// A generic module of every form, nested.
const MODULE: &str = concat!(
    "@d\n",
    "class C[T: (int, str) = int, *Ts = *tuple[int], **P = [int]](Base[T]):\n",
    "    type X[U: T = T] = dict[U, *Ts]\n",
    "    def f[V = int](self, a: V, *b: *Ts) -> V:\n",
    "        try:\n",
    "            type Y = (lambda: V)\n",
    "        except E as e:\n",
    "            match a:\n",
    "                case [x, *y] if (z := 1):\n",
    "                    type Z[W: (q := 2)] = W\n",
    "        return a\n",
    "async def g[**Q, *Us](*a: *Us): type = 1; type(x); type.x = 2\n",
);

#[test]
fn every_truncation_of_a_generic_module_is_answered() {
    assert!(parse_module_blocks(&cps(MODULE)).is_ok());
    let text = cps(MODULE);
    for k in 0..=text.len() {
        let _ = parse_module_blocks(&text[..k]);
        let _ = parse_module(&text[..k]);
        // A character dropped, too.
        let mut dropped = text.clone();
        if k < dropped.len() {
            dropped.remove(k);
            let _ = parse_module_blocks(&dropped);
        }
    }
}

#[test]
fn token_soups_are_answered() {
    let tokens = [
        "type", "X", "T", "[", "]", ",", "*", "**", ":", "=", "def", "class", "(", ")", "\n",
        "    ", "pass", "lambda", "not", "1", " ", "@", "match", "case",
    ];
    let mut state: u64 = 0x5BE0_CD19_137E_2179;
    for _ in 0..20_000 {
        let mut s = String::new();
        for _ in 0..12 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            s.push_str(tokens[(state >> 33) as usize % tokens.len()]);
            s.push(' ');
        }
        let _ = parse_module_blocks(&cps(&s));
        let _ = parse_module(&cps(&s));
    }
}
