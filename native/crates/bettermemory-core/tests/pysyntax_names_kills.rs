//! Cases a plausible wrong reader of a module's names fails: a definition
//! inside another or under an `if` is no binding of the module's body; the
//! first of two assignments stands; a value over several lines of a
//! bracket outside its span; annotated, chained and unpacking assignments
//! are none; the two name sets part at a definition's body and at a
//! lambda; a parse that fails is told apart from one this port declines.

use bettermemory_core::claims::oracle::ModuleBindings;
use bettermemory_core::pysyntax::names::ParsedModules;
use bettermemory_core::symbols::ModuleNames;
use bettermemory_core::unicode::cps;

fn text(v: &[u32]) -> String {
    v.iter().map(|&c| char::from_u32(c).unwrap()).collect()
}

fn defs(source: &str) -> Vec<String> {
    let found = ParsedModules::default().bindings(&cps(source)).unwrap();
    found.defs.iter().map(|d| text(d)).collect()
}

fn assigns(source: &str) -> Vec<(String, Option<String>)> {
    let modules = ParsedModules::default();
    let found = modules.bindings(&cps(source)).unwrap();
    assert!(!modules.declined());
    let one =
        |(name, value): &(Vec<u32>, Option<Vec<u32>>)| (text(name), value.as_deref().map(text));
    found.assigns.iter().map(one).collect()
}

/// `(top_level, anywhere)`, each joined by spaces.
fn names(source: &str) -> (String, String) {
    let (top, all) = ParsedModules::default().names(&cps(source)).unwrap();
    let joined = |set: std::collections::BTreeSet<Vec<u32>>| {
        set.iter().map(|n| text(n)).collect::<Vec<_>>().join(" ")
    };
    (joined(top), joined(all))
}

#[test]
fn only_the_modules_own_definitions_bind() {
    let source = "def a():\n    def b(): pass\nasync def c(): pass\n\
                  @d\nclass E:\n    def f(self): pass\nif x:\n    def g(): pass\n";
    assert_eq!(defs(source), ["a", "c", "E"]);
}

#[test]
fn the_first_plain_assignment_of_a_name_is_its_value() {
    let source = "A = 1\nA = 2\nB: int = 3\nC = D = 4\nE, F = 5, 6\ng.h = 7\n\
                  I = A + 1\nif A:\n    J = 8\n";
    let want = [("A", Some("1")), ("I", None)];
    let want: Vec<_> = want
        .iter()
        .map(|(n, v)| (n.to_string(), v.map(str::to_owned)))
        .collect();
    assert_eq!(assigns(source), want);
}

#[test]
fn a_value_is_read_whole_over_its_lines() {
    for (source, want) in [
        ("X = ('a'\n     'b')\n", "'ab'"),
        ("X = (  # why\n  1\n)\n", "1"),
        ("X = 1, 2\n", "(1, 2)"),
        ("X = (1,)\n", "(1,)"),
        ("X = {'b': {4, 3},\n 'a': None}", "{'a': None, 'b': {3, 4}}"),
        ("X = '''a\nb'''\n", "'a\\nb'"),
        ("X = -1; Y = 2\n", "-1"),
        ("X = 'h\u{e9}'\n", "'h\u{e9}'"),
    ] {
        assert_eq!(assigns(source)[0].1.as_deref(), Some(want), "{source:?}");
    }
    assert_eq!(assigns("X = f'a'\n")[0].1, None);
    assert_eq!(assigns("X = *a, 1\n")[0].1, None);
}

#[test]
fn the_two_name_sets_part_at_a_scope() {
    let source = "import os.path, sys as s\nfrom a.b import c as d, e\n\
                  if t:\n    u = 1\nfor v in w: pass\n\
                  def f(g, *h, i=1, **j):\n    k = 1\n    return l.m(n=o)\n\
                  p = lambda q: (r := q)\n\
                  try: pass\nexcept E as x: pass\n\
                  class C(metaclass=M):\n    y = 1\n";
    let (top, all) = names(source);
    assert_eq!(top, "C d e f os p s u v");
    assert_eq!(all, "C d e f g h i j k m metaclass n os p q r s u v x y");
}

#[test]
fn a_source_that_does_not_parse_is_no_declined_one() {
    let modules = ParsedModules::default();
    assert!(modules.bindings(&cps("def broken(:\n")).is_none());
    assert!(modules.names(&cps("x = '\0'\n")).is_none());
    // `ast.parse` of a str reads no byte-order mark.
    assert!(modules.bindings(&cps("\u{feff}x = 1\n")).is_none());
    assert!(!modules.declined());
    // MemoryError, which the reference does not catch.
    let deep = format!("{}x\n", "-".repeat(7000));
    assert!(modules.bindings(&cps(&deep)).is_none());
    assert!(modules.declined());
}
