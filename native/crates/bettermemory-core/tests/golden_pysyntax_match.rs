//! Every case of `pysyntax_match.jsonl` (gated on the Python release)
//! against `pysyntax::module_expr::parse_module_blocks`, row by row as
//! `common/pysyntax_expr.rs` (`check_block`) compares them, with each
//! statement's, handler's, `arg`'s, `keyword`'s and pattern's identifier
//! and span (`marks`), and the sweep by count and digest. The spelling is
//! the generator's (`tests/contract/gen_pysyntax_match.py`).

mod common;
#[path = "common/pysyntax_expr.rs"]
mod expr;

use bettermemory_core::pysyntax::module_expr::{parse_module_blocks, ExprError, Tree};
use bettermemory_core::pysyntax::module_lex::module_tokens;
use common::jsonl;
use common::parity::Ledger;
use expr::{check_block, ids, names, refused_as, shape, text, Counts};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The classes of `ast.stmt` and `ast.pattern` the port builds.
const MARKED: &[&str] = &[
    "FunctionDef",
    "AsyncFunctionDef",
    "ClassDef",
    "Return",
    "Delete",
    "Assign",
    "AugAssign",
    "AnnAssign",
    "For",
    "AsyncFor",
    "While",
    "If",
    "With",
    "AsyncWith",
    "Match",
    "Raise",
    "Try",
    "TryStar",
    "Assert",
    "Import",
    "ImportFrom",
    "Global",
    "Nonlocal",
    "Expr",
    "Pass",
    "Break",
    "Continue",
    "TypeAlias",
    "MatchValue",
    "MatchSingleton",
    "MatchSequence",
    "MatchMapping",
    "MatchClass",
    "MatchStar",
    "MatchAs",
    "MatchOr",
];

fn ident(v: &[u32]) -> String {
    v.iter().map(|&c| char::from_u32(c).unwrap()).collect()
}

/// Each statement, handler, `arg`, `keyword` and pattern in preorder: its
/// class, its identifier (a capture's name for `MatchAs` and `MatchStar`)
/// and its span as `line:column-line:column`, columns in code points of
/// the translated line (`_marks`).
pub fn marks(t: &Tree, source: &[u32]) -> String {
    let src = module_tokens(source).expect("tokens").source;
    let starts: Vec<usize> = std::iter::once(0)
        .chain(
            src.iter()
                .enumerate()
                .filter(|c| *c.1 == 0x0A)
                .map(|c| c.0 + 1),
        )
        .collect();
    let at = |off: u32| {
        let line = starts.partition_point(|&s| s <= off as usize);
        format!("{line}:{}", off as usize - starts[line - 1])
    };
    let mut out = Vec::new();
    let mut stack: Vec<u32> = t.body.iter().rev().copied().collect();
    while let Some(n) = stack.pop() {
        let node = &t.nodes[n as usize];
        let named = matches!(
            node.kind,
            "FunctionDef"
                | "AsyncFunctionDef"
                | "ClassDef"
                | "ExceptHandler"
                | "arg"
                | "keyword"
                | "MatchAs"
                | "MatchStar"
                | "TypeVar"
                | "ParamSpec"
                | "TypeVarTuple"
        );
        if named || MARKED.contains(&node.kind) {
            let name = match (&node.name, named) {
                (Some(v), true) => ident(v),
                _ => String::new(),
            };
            out.push(format!(
                "{} {name} {}-{}",
                node.kind,
                at(node.start),
                at(node.end)
            ));
        }
        stack.extend(t.kids(n).iter().rev());
    }
    out.join(";")
}

const LEAVES: &[&str] = &[
    "x", "_", "1", "-1.5", "1 - 2j", "'s'", "b'b'", "f'{y}'", "None", "a.b", "C()", "*r",
    "\u{ff58}",
];
const FORMS: &[&str] = &[
    "$ | $",
    "$ as z",
    "[$, $]",
    "($, $)",
    "($)",
    "[$]",
    "[]",
    "{1: $}",
    "{'k': $, **rest}",
    "{a.b: $}",
    "C($)",
    "C($, k=$)",
    "a.C(k=$)",
    "[$, *s]",
    "$, $",
];
const SUBJECTS: &[&str] = &["x", "x, y", "*x, y", "(w := x)", "f(x)", "x.y"];
const GUARDS: &[&str] = &["", "", " if g", " if (w := 1)", " if v := 2"];
const SIMPLE: &[&str] = &["pass", "y = 1", "a.b = c", "return", "f(k=1)"];
const EDITS: &[&str] = &[
    ":", ",", "|", "*", "**", "(", ")", "[", "]", "{", "}", "=", " as ", " if ", "case ", "match ",
    "_", "\n", "    ", "x", " ",
];

/// The generator's `sweep_cases`, draw for draw.
struct Sweep(u64);

impl Sweep {
    fn draw(&mut self) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize
    }

    fn pick(&mut self, items: &[&'static str]) -> &'static str {
        items[self.draw() % items.len()]
    }

    fn pattern(&mut self, depth: u32) -> String {
        if depth == 0 || self.draw().is_multiple_of(3) {
            return self.pick(LEAVES).to_string();
        }
        let mut out = String::new();
        for c in self.pick(FORMS).chars() {
            if c == '$' {
                out.push_str(&self.pattern(depth - 1));
            } else {
                out.push(c);
            }
        }
        out
    }

    fn case(&mut self, depth: u32, indent: &str) -> Vec<String> {
        let p = self.pattern(2);
        let guard = self.pick(GUARDS);
        let head = format!("{indent}case {p}{guard}:");
        if depth == 1 || self.draw().is_multiple_of(3) {
            return vec![format!("{head} {}", self.pick(SIMPLE))];
        }
        let mut lines = vec![head];
        for _ in 0..1 + self.draw() % 2 {
            lines.extend(self.statement(depth + 1, &format!("{indent}    ")));
        }
        lines
    }

    fn statement(&mut self, depth: u32, indent: &str) -> Vec<String> {
        if depth == 2 || self.draw().is_multiple_of(3) {
            return vec![format!("{indent}{}", self.pick(SIMPLE))];
        }
        let mut lines = vec![format!("{indent}match {}:", self.pick(SUBJECTS))];
        for _ in 0..1 + self.draw() % 3 {
            lines.extend(self.case(depth, &format!("{indent}    ")));
        }
        lines
    }
}

pub fn sweep_cases(count: usize) -> Vec<String> {
    let mut g = Sweep(0xBB67_AE85_84CA_A73B);
    (0..count)
        .map(|_| {
            let mut lines = Vec::new();
            for _ in 0..1 + g.draw() % 2 {
                lines.extend(g.statement(0, ""));
            }
            let edit = g.draw() % 12;
            if edit == 2 {
                let at = g.draw() % lines.len();
                lines[at] = format!("    {}", lines[at]);
            } else if edit == 3 {
                let at = g.draw() % lines.len();
                if let Some(rest) = lines[at].strip_prefix("    ") {
                    lines[at] = rest.to_string();
                }
            }
            let mut body: Vec<char> = (lines.join("\n") + "\n").chars().collect();
            if edit == 0 {
                let at = g.draw() % (body.len() + 1);
                let piece: Vec<char> = g.pick(EDITS).chars().collect();
                body.splice(at..at, piece);
            } else if edit == 1 {
                let at = g.draw() % body.len();
                body.remove(at);
            }
            body.into_iter().collect()
        })
        .collect()
}

/// One sweep source's answer line (`gen_pysyntax_match._line`).
fn line(t: &[u32]) -> String {
    match parse_module_blocks(t) {
        Ok(tree) => {
            let mut parts: Vec<String> = names(&tree).iter().map(|l| l.join(",")).collect();
            parts.push(ids(&tree));
            parts.push(shape(&tree));
            parts.push(marks(&tree, t));
            parts.join("|")
        }
        Err(ExprError::Refused(k)) => match refused_as(k) {
            "IndentationError" | "TabError" if module_tokens(t).is_err() => {
                "E SyntaxError".to_string()
            }
            class => format!("E {class}"),
        },
        Err(ExprError::Declined("statement")) => "D".to_string(),
        Err(e) => panic!("declined {}: {e:?}", ident(t)),
    }
}

fn sweep(row: &Value) {
    assert_eq!(row["sweep"], "match_templates");
    let answers: Vec<String> = sweep_cases(4000)
        .iter()
        .map(|s| line(&s.chars().map(u32::from).collect::<Vec<_>>()))
        .collect();
    assert_eq!(answers.len() as u64, row["count"].as_u64().unwrap());
    let h = common::hex(&Sha256::digest(answers.join("\n").as_bytes()));
    assert_eq!(h, row["sha256"].as_str().unwrap(), "digest");
}

fn case(row: &Value, n: &mut Counts) {
    check_block(row, n);
    if let Some(want) = row.get("marks") {
        let t = text(&row["t"]);
        let tree = parse_module_blocks(&t).expect("accepted");
        assert_eq!(marks(&tree, &t), want.as_str().unwrap(), "marks");
    }
}

#[test]
fn pysyntax_match_every_case() {
    let name = "pysyntax_match.jsonl";
    let rows = jsonl(name);
    let mut ledger = Ledger::new("pysyntax_match_every_case", name);
    let mut n = Counts::default();
    for (i, row) in rows.iter().enumerate() {
        let label = format!("{name}:{}", i + 1);
        if i == 0 {
            ledger.case(label, || {
                assert_eq!(row["python"], "3.13.13");
                assert!(row.get("declined").is_none(), "declined: {row}");
                assert_eq!(row["rows"].as_u64().unwrap() as usize, rows.len() - 1);
            });
        } else if row.get("sweep").is_some() {
            ledger.case(label, || sweep(row));
        } else {
            let short: String = row["t"].to_string().chars().take(120).collect();
            ledger.case(format!("{label} {short}"), || case(row, &mut n));
        }
    }
    if ledger.strict() {
        let Counts {
            accepted,
            refused,
            statements,
            band_declined,
            ..
        } = n;
        eprintln!(
            "accepted {accepted}, refused {refused}, declined {statements}, \
             band declined {band_declined}"
        );
        assert!(
            accepted > 80 && refused > 150,
            "accepted {accepted}, refused {refused}"
        );
        // Nothing is declined: type parameters and `type` statements are
        // read since unit claims-5c2d.
        assert_eq!(statements, 0, "declined {statements}");
        assert_eq!(band_declined, 0, "a row declined");
    }
    ledger.finish(rows.len());
}
