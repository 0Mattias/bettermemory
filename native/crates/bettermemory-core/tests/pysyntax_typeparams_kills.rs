//! Cases a plausible wrong reading of type parameters and the `type`
//! statement fails (`pysyntax::module_expr::parse_module_blocks` and
//! `parse_module`): a bound read on `*Ts` or `**P`, `type` read as a
//! keyword where no NAME and `=` or `[` follow it, a TypeVar's name
//! counted as a bound Name, the alias's name not counted, an empty list
//! accepted, a default on `**P` or defaults out of order refused, a
//! starred default taken off `*Ts`, the type parameters out of `ast`'s
//! field order or placed at their name, the second pass's reading of an
//! alias's parameters as a subscript dropped, and each slot's stack offset
//! by one. Each answer is CPython 3.13.13's.

mod common;
#[path = "common/pysyntax_expr.rs"]
mod expr;

use bettermemory_core::pysyntax::module_expr::{
    parse_module, parse_module_blocks, Ctx, ExprError, Node, Tree, C_RECURSION_LIMIT,
};
use expr::{names, shape};

const NONE: &str = "\u{ff2e}\u{ff4f}\u{ff4e}\u{ff45}";
const SYNTAX: Option<ExprError> = Some(ExprError::Refused("syntax"));
const VALUE: Option<ExprError> = Some(ExprError::Refused("value"));

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn read(s: &str) -> Result<Tree, ExprError> {
    parse_module_blocks(&cps(s))
}

fn tree(s: &str) -> Tree {
    read(s).unwrap_or_else(|e| panic!("{s:?}: {e:?}"))
}

fn all<'t>(t: &'t Tree, kind: &str) -> Vec<&'t Node> {
    t.nodes.iter().filter(|n| n.kind == kind).collect()
}

fn ident(n: &Node) -> String {
    let name = n.name.as_deref().unwrap_or_default();
    name.iter().map(|&c| char::from_u32(c).unwrap()).collect()
}

#[test]
fn a_bound_on_a_type_var_tuple_or_a_param_spec_is_refused() {
    for s in [
        "def f[*Ts: int](): pass",
        "def f[**P: int](): pass",
        "class C[*Ts: a]: pass",
        "type X[*Ts: a] = 1",
        "def f[T, *Ts: (a, b)](): pass",
    ] {
        assert_eq!(read(s).err(), SYNTAX, "{s:?}");
    }
    // The first pass raises there itself: the bound's constant is its
    // ValueError, and nothing the second pass would raise earlier (a
    // `match` line's subject it refuses) comes first, nor a later
    // unexpected indent.
    assert_eq!(read(&format!("def f[*Ts: {NONE}](): pass")).err(), VALUE);
    assert_eq!(
        read(&format!("match(x)\ndef f[*Ts: {NONE}](): pass")).err(),
        VALUE
    );
    assert_eq!(read("match(x)\ndef f[*Ts: a](): pass").err(), SYNTAX);
    assert_eq!(read("def f[*Ts: a](): pass\n  y\n").err(), SYNTAX);
    // A bound alone after a TypeVar is read.
    assert!(read("def f[T: int](): pass").is_ok());
}

#[test]
fn type_is_a_keyword_only_before_a_name_and_an_equals_or_a_bracket() {
    for (s, want) in [
        ("type = 1", "Module(Assign(Name(Store),Constant))"),
        ("type(x)", "Module(Expr(Call(Name(Load),Name(Load))))"),
        (
            "type.x = 1",
            "Module(Assign(Attribute(Name(Load),Store),Constant))",
        ),
        (
            "type[X] = 1",
            "Module(Assign(Subscript(Name(Load),Name(Load),Store),Constant))",
        ),
        (
            "type: int = 1",
            "Module(AnnAssign(Name(Store),Name(Load),Constant))",
        ),
        ("type X = 1", "Module(TypeAlias(Name(Store),Constant))"),
        (
            "type type = type",
            "Module(TypeAlias(Name(Store),Name(Load)))",
        ),
        ("type match = 1", "Module(TypeAlias(Name(Store),Constant))"),
    ] {
        assert_eq!(shape(&tree(s)), want, "{s:?}");
        let simple = parse_module(&cps(s)).unwrap_or_else(|e| panic!("{s:?}: {e:?}"));
        assert_eq!(shape(&simple), want, "{s:?}");
    }
    let [all_names, top] = names(&tree("type = 1"));
    assert_eq!((all_names, top), (vec!["type".into()], vec!["type".into()]));
    // `type` and a name with anything else after it is no statement; a
    // keyword is no name.
    for s in [
        "type X",
        "type X: int = 1",
        "type if = 1",
        "type X += 1",
        "type x.y = 1",
    ] {
        assert_eq!(read(s).err(), SYNTAX, "{s:?}");
    }
    // `type_alias` makes the name an identifier whatever follows it.
    for s in [
        format!("type {NONE}"),
        format!("type {NONE}: int"),
        format!("x; type {NONE}"),
        format!("type {NONE} = 1"),
    ] {
        assert_eq!(read(&s).err(), VALUE, "{s:?}");
        assert_eq!(parse_module(&cps(&s)).err(), VALUE, "{s:?}");
    }
}

#[test]
fn a_type_parameters_name_is_no_bound_name() {
    let t = tree("def f[T: (a := int), *Ts, **P = k.attr](x: T) -> T: pass");
    let [all_names, top] = names(&t);
    assert_eq!(all_names, ["a", "attr", "f", "x"]);
    // `_top_level_names` stops at the definition, its parameters too.
    assert_eq!(top, ["f"]);
    let params: Vec<String> = ["TypeVar", "TypeVarTuple", "ParamSpec"]
        .iter()
        .flat_map(|k| all(&t, k))
        .map(ident)
        .collect();
    assert_eq!(params, ["T", "Ts", "P"]);
    assert!(all(&t, "Name")
        .iter()
        .all(|n| ident(n) != "T" || n.ctx != Ctx::Store));
}

#[test]
fn the_aliases_name_is_a_bound_name() {
    let t = tree("type X[T: (b := 1)] = (c := T)\nif x:\n    type Y = int\n");
    let [all_names, top] = names(&t);
    assert_eq!(all_names, ["X", "Y", "b", "c"]);
    assert_eq!(top, ["X", "Y", "b", "c"]);
    // In a definition the alias is no top-level name.
    let [all_names, top] = names(&tree("def f(): type Z = int"));
    assert_eq!(
        (all_names, top),
        (vec!["Z".into(), "f".into()], vec!["f".into()])
    );
    // An alias is no assignment: the first literal assignment of `X` is
    // the `X = 2` after it.
    let t = tree("type X = 1\nX = 2\n");
    assert_eq!(
        shape(&t),
        "Module(TypeAlias(Name(Store),Constant),Assign(Name(Store),Constant))"
    );
}

#[test]
fn an_empty_list_is_refused() {
    for s in [
        "def f[](): pass",
        "class C[]: pass",
        "type X[] = 1",
        "def f[,](): pass",
        "def f[T,,](): pass",
        "def f[T U](): pass",
        "def f[1](): pass",
        "def f[T][U](): pass",
    ] {
        assert_eq!(read(s).err(), SYNTAX, "{s:?}");
    }
    assert!(read("def f[T,](): pass").is_ok());
}

#[test]
fn defaults_on_every_form_and_in_any_order_are_read() {
    for (s, want) in [
        (
            "def f[**P = int](): pass",
            "Module(FunctionDef(arguments,Pass,ParamSpec(Name(Load))))",
        ),
        (
            "def f[T = int, U](): pass",
            "Module(FunctionDef(arguments,Pass,TypeVar(Name(Load)),TypeVar))",
        ),
        (
            "def f[*Ts = *a](): pass",
            "Module(FunctionDef(arguments,Pass,TypeVarTuple(Starred(Name(Load),Load))))",
        ),
        (
            "def f[*Ts = a](): pass",
            "Module(FunctionDef(arguments,Pass,TypeVarTuple(Name(Load))))",
        ),
        (
            "def f[T: a = b](): pass",
            "Module(FunctionDef(arguments,Pass,TypeVar(Name(Load),Name(Load))))",
        ),
    ] {
        assert_eq!(shape(&tree(s)), want, "{s:?}");
    }
    // A starred default is a TypeVarTuple's alone.
    for s in [
        "def f[T = *a](): pass",
        "def f[**P = *a](): pass",
        "def f[T: *a](): pass",
    ] {
        assert_eq!(read(s).err(), SYNTAX, "{s:?}");
    }
}

#[test]
fn type_parameters_follow_ast_field_order_and_spans() {
    // FunctionDef: args, body, decorator_list, returns, type_params.
    assert_eq!(
        shape(&tree("@d\ndef f[T](a) -> r: pass")),
        "Module(FunctionDef(arguments(arg),Pass,Name(Load),Name(Load),TypeVar))"
    );
    // ClassDef: bases, keywords, body, decorator_list, type_params.
    assert_eq!(
        shape(&tree("@d\nclass C[T](b, k=1): pass")),
        "Module(ClassDef(Name(Load),keyword(Constant),Pass,Name(Load),TypeVar))"
    );
    // TypeAlias: name, type_params, value.
    assert_eq!(
        shape(&tree("type X[T] = T")),
        "Module(TypeAlias(Name(Store),TypeVar,Name(Load)))"
    );
    // Each starts at its `*` or `**` and ends after its last part.
    let t = tree("def f[A: x = y, *Bs = *z, **C](): pass");
    let span = |k: &str| {
        let n = all(&t, k)[0];
        (n.start, n.end)
    };
    assert_eq!(span("TypeVar"), (6, 14));
    assert_eq!(span("TypeVarTuple"), (16, 24));
    assert_eq!(span("ParamSpec"), (26, 29));
    let t = tree("x; type X[T] = 1");
    let alias = all(&t, "TypeAlias")[0];
    assert_eq!((alias.start, alias.end), (3, 16));
}

/// The second pass reads an alias's `X[...]` as a subscript with its error
/// rules: an element `T = d` or `*Ts = d` there is its SyntaxError, which
/// comes before an unexpected indent or a ValueError it reads later.
#[test]
fn an_aliases_parameters_are_read_again_as_a_subscript() {
    for s in [
        "type X[T = a] = 1\n  y\n",
        "type X[*Ts = a] = 1\n  y\n",
        "type X[T: a, *Ts = (a, b)] = 1\n  y\n",
        "if x:\n    type X[T = 1] = 1\n      y\n",
    ] {
        assert_eq!(read(s).err(), SYNTAX, "{s:?}");
    }
    assert_eq!(
        read(&format!("type X[T = a] = 1\nf() = {NONE}\n")).err(),
        SYNTAX
    );
    // Elements the reading stops at, or reads past, leave the indent.
    let indent = Some(ExprError::Refused("indent"));
    for s in [
        "type X[T] = 1\n  y\n",
        "type X[T: a] = 1\n  y\n",
        "type X[T: a = b] = 1\n  y\n",
        "type X[T = not a] = 1\n  y\n",
        "type X[T = lambda: a] = 1\n  y\n",
        "type X[*Ts = *a] = 1\n  y\n",
        "type X[**P = a] = 1\n  y\n",
        "type X[**P, T = a] = 1\n  y\n",
        "def f[T = a](): pass\n  y\n",
        "class C[*Ts = a]: pass\n  y\n",
    ] {
        assert_eq!(read(s).err(), indent, "{s:?}");
    }
    assert_eq!(read(&format!("type X[T] = 1\nf() = {NONE}\n")).err(), VALUE);
}

/// A definition's or a class's name is never read as an expression, so a
/// `print` or `exec` there is no legacy statement; an alias's is, and the
/// second pass refuses `print[...]` read from `type` where its list is a
/// list display (every parameter a bare `T` or `*Ts`).
#[test]
fn a_generic_print_or_exec_is_a_legacy_statement_only_as_an_alias_list_display() {
    let indent = Some(ExprError::Refused("indent"));
    for s in [
        "def print[T](): pass\n  y\n",
        "class print[T]: pass\n  y\n",
        "async def exec[T](): pass\n  y\n",
        "def exec[*Ts](): pass\n  y\n",
        "type print[**P] = 1\n  y\n",
        "type exec[T: int] = 1\n  y\n",
        "type print[T: (a)] = 1\n  y\n",
        "type print[T, **P] = 1\n  y\n",
        "type print[*Ts = *a] = 1\n  y\n",
        "type print = 1\n  y\n",
        "def print(): pass\n  y\n",
    ] {
        assert_eq!(read(s).err(), indent, "{s:?}");
    }
    for s in [
        "type print[T] = 1\n  y\n",
        "type print[*Ts] = 1\n  y\n",
        "type print[T,] = 1\n  y\n",
        "type print[T, *Ts] = 1\n  y\n",
        "type exec[T] = 1\n  y\n",
        "type print[T = int] = 1\n  y\n",
    ] {
        assert_eq!(read(s).err(), SYNTAX, "{s:?}");
    }
    assert!(read("type print[T] = 1\nx = 1\n").is_ok());
    // A legacy `print` after the definition still counts: the reference
    // raises its SyntaxError there, which the port declines.
    assert_eq!(
        read("def print[T](): pass\nprint [x]\n  y\n").err(),
        Some(ExprError::Declined("second pass"))
    );
}

/// A TypeVarTuple's starred default is `'*' bitwise_or`: `**` opens none.
#[test]
fn a_starred_default_opens_with_one_star_only() {
    for s in [
        "def f[*Ts = **a](): pass",
        "class C[*Ts = **a]: pass",
        "type X[*Ts = **a] = 1",
        "def f[T, *Ts = **a](): pass",
    ] {
        assert_eq!(read(s).err(), SYNTAX, "{s:?}");
    }
    assert!(read("def f[*Ts = *a](): pass").is_ok());
}

/// A bound on `*Ts` or `**P` is the first pass's own SyntaxError, so no
/// second pass follows and its depth decides nothing: past a line deep
/// enough for that pass to overflow (`def f(:` there is a MemoryError),
/// the answer stays a SyntaxError.
#[test]
fn a_bound_on_a_variadic_parameter_has_no_second_pass() {
    let deep = format!("x = {}x\n", "-".repeat(5966));
    for tail in ["def f[*Ts: a](): pass", "def f[**P: a](): pass"] {
        assert_eq!(read(&format!("{deep}{tail}")).err(), SYNTAX, "{tail:?}");
    }
}

/// Each slot's last source the parser's stack holds and the first it
/// refuses, bisected over the interpreter.
#[test]
fn each_slot_lies_where_the_interpreter_puts_it() {
    for (head, tail, n) in [
        ("def f[T: ", "x](): pass\n", 5965),
        ("def f[T=", "x](): pass\n", 5965),
        ("def f[*Ts=", "x](): pass\n", 5964),
        ("def f[*Ts=*", "x](): pass\n", 5969),
        ("def f[**P=", "x](): pass\n", 5965),
        ("def f[A, T: ", "x](): pass\n", 5964),
        ("def f[A, *Ts=*", "x](): pass\n", 5968),
        ("class C[T: ", "x]: pass\n", 5965),
        ("type X = ", "x\n", 5970),
        ("x; type X = ", "x\n", 5968),
        ("type X[T: ", "x] = 1\n", 5965),
        ("def f():\n    type X = ", "x\n", 5963),
    ] {
        let at = |k: usize| read(&format!("{head}{}{tail}", "-".repeat(k)));
        // A tree about 5,970 deep: `ast2obj` converts it where the C
        // recursion limit is 10,000.
        let deep = if C_RECURSION_LIMIT >= 10_000 {
            None
        } else {
            Some(ExprError::Refused("recursion"))
        };
        assert_eq!(at(n).err(), deep, "{head:?}");
        assert_eq!(
            at(n + 1).err(),
            Some(ExprError::Refused("stack")),
            "{head:?}"
        );
    }
}
