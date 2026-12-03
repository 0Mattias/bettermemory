//! Every case of `pysyntax_typeparams.jsonl` (gated on the Python release)
//! against `pysyntax::module_expr::parse_module_blocks`, row by row as
//! `common/pysyntax_expr.rs` (`check_block`) compares them, with each
//! statement's, handler's, `arg`'s, `keyword`'s and type parameter's
//! identifier and span (`marks`), and the sweep by count and digest. The
//! spelling is the generator's (`tests/contract/gen_pysyntax_typeparams.py`).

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

/// The classes of `ast.stmt` the port builds.
const STATEMENTS: &[&str] = &[
    "FunctionDef",
    "AsyncFunctionDef",
    "ClassDef",
    "Return",
    "Delete",
    "Assign",
    "TypeAlias",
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
];

fn ident(v: &[u32]) -> String {
    v.iter().map(|&c| char::from_u32(c).unwrap()).collect()
}

/// Each statement, handler, `arg`, `keyword` and type parameter in
/// preorder: its class, its identifier and its span as
/// `line:column-line:column`, columns in code points of the translated
/// line (`gen_pysyntax_definition._marks`).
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
                | "TypeVar"
                | "ParamSpec"
                | "TypeVarTuple"
        );
        if named || STATEMENTS.contains(&node.kind) {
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

const LEAVES: &[&str] = &["x", "int", "'s'", "None", "y.z", "a[0]", "f()"];
const EXPRS: &[&str] = &[
    "-$",
    "$ | $",
    "$ if $ else $",
    "lambda: $",
    "f(k=$)",
    "($, $)",
    "(a := $)",
    "list[$]",
];
const PARAMS: &[&str] = &[
    "T",
    "T: $",
    "T = $",
    "T: $ = $",
    "*Ts",
    "*Ts = *$",
    "*Ts = $",
    "**P",
    "**P = $",
    "*Ts: $",
    "**P: $",
    "T: ($, $)",
];
const SIMPLE: &[&str] = &[
    "$",
    "x = $",
    "pass",
    "type XL = $",
    "type X = $",
    "type = $",
    "type($)",
    "type.x = $",
    "return $",
];
const EDITS: &[&str] = &[
    "[", "]", ",", "*", "**", ":", "=", "type ", "def ", "class ", "(", ")", "\n", "    ", "x", " ",
];

/// The generator's `sweep_cases`.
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

    fn expr(&mut self, depth: u32) -> String {
        if depth == 0 || self.draw().is_multiple_of(3) {
            return self.pick(LEAVES).to_string();
        }
        let template = self.pick(EXPRS);
        self.fill(template, depth - 1)
    }

    fn params(&mut self) -> String {
        let n = self.draw() % 4;
        if n == 0 {
            return String::new();
        }
        let items: Vec<String> = (0..n)
            .map(|_| {
                let template = self.pick(PARAMS);
                self.fill(template, 1)
            })
            .collect();
        let comma = if self.draw().is_multiple_of(4) {
            ","
        } else {
            ""
        };
        format!("[{}{comma}]", items.join(", "))
    }

    fn fill(&mut self, template: &str, depth: u32) -> String {
        let mut out = String::new();
        for c in template.chars() {
            match c {
                '$' => out.push_str(&self.expr(depth)),
                'L' => out.push_str(&self.params()),
                c => out.push(c),
            }
        }
        out
    }

    fn block(&mut self, depth: u32, indent: &str) -> Vec<String> {
        let mut lines = Vec::new();
        for _ in 0..1 + self.draw() % 2 {
            lines.extend(self.statement(depth, indent));
        }
        lines
    }

    fn branch(&mut self, head: &str, depth: u32, indent: &str) -> Vec<String> {
        if depth == 3 || self.draw().is_multiple_of(3) {
            let template = self.pick(SIMPLE);
            return vec![format!("{indent}{head} {}", self.fill(template, 2))];
        }
        let mut lines = vec![format!("{indent}{head}")];
        lines.extend(self.block(depth + 1, &format!("{indent}    ")));
        lines
    }

    fn statement(&mut self, depth: u32, indent: &str) -> Vec<String> {
        let kind = self.draw() % 7;
        if depth == 3 || kind == 0 {
            let template = self.pick(SIMPLE);
            return vec![format!("{indent}{}", self.fill(template, 2))];
        }
        match kind {
            4 => {
                let head = format!("if {}:", self.expr(1));
                return self.branch(&head, depth, indent);
            }
            5 => {
                let mut lines = self.branch("try:", depth, indent);
                lines.extend(self.branch("except:", depth, indent));
                return lines;
            }
            6 => {
                let mut lines = vec![format!("{indent}match {}:", self.expr(1))];
                lines.extend(self.branch("case _:", depth, &format!("{indent}    ")));
                return lines;
            }
            _ => {}
        }
        let mut lines = if self.draw().is_multiple_of(3) {
            vec![format!("{indent}@{}", self.expr(1))]
        } else {
            Vec::new()
        };
        let head = if kind == 3 {
            // The generator draws the bases before the parameters.
            let bases = if self.draw().is_multiple_of(2) {
                format!("({})", self.expr(1))
            } else {
                String::new()
            };
            format!("class C{}{bases}:", self.params())
        } else {
            let asynced = if kind == 2 { "async " } else { "" };
            let params = self.params();
            let (a, r) = (self.expr(1), self.expr(1));
            format!("{asynced}def f{params}(a: {a}) -> {r}:")
        };
        lines.extend(self.branch(&head, depth, indent));
        lines
    }
}

pub fn sweep_cases(count: usize) -> Vec<String> {
    let mut g = Sweep(0xA54F_F53A_5F1D_36F1);
    (0..count)
        .map(|_| {
            let mut lines = g.block(0, "");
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
            let mut body = lines.join("\n") + "\n";
            if edit == 0 {
                let at = g.draw() % (body.len() + 1);
                body.insert_str(at, g.pick(EDITS));
            } else if edit == 1 {
                let at = g.draw() % body.len();
                body.remove(at);
            }
            body
        })
        .collect()
}

/// One sweep source's answer line (`gen_pysyntax_typeparams._line`).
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
        Err(e) => panic!("declined {}: {e:?}", ident(t)),
    }
}

fn sweep(row: &Value) {
    assert_eq!(row["sweep"], "typeparams_templates");
    let answers: Vec<String> = sweep_cases(10_000)
        .iter()
        .map(|s| line(&s.chars().map(u32::from).collect::<Vec<_>>()))
        .collect();
    assert_eq!(answers.len() as u64, row["count"].as_u64().unwrap());
    let h = common::hex(&Sha256::digest(answers.join("\n").as_bytes()));
    assert_eq!(h, row["sha256"].as_str().unwrap(), "digest");
}

fn case(row: &Value, n: &mut Counts) {
    assert!(row.get("want").is_none(), "a declined row");
    check_block(row, n);
    if let Some(want) = row.get("marks") {
        let t = text(&row["t"]);
        let tree = parse_module_blocks(&t).expect("accepted");
        assert_eq!(marks(&tree, &t), want.as_str().unwrap(), "marks");
    }
}

#[test]
fn pysyntax_typeparams_every_case() {
    let name = "pysyntax_typeparams.jsonl";
    let rows = jsonl(name);
    let mut ledger = Ledger::new("pysyntax_typeparams_every_case", name);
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
            accepted > 150 && refused > 100,
            "accepted {accepted}, refused {refused}"
        );
        assert_eq!(statements + band_declined, 0, "a row declined");
    }
    ledger.finish(rows.len());
}
