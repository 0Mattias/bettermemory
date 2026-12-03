//! `match_stmt` of CPython 3.13.13's grammar (a `match` line ending in
//! `:`, its `case` blocks and their patterns), as `ast.parse(source)` in
//! `claims.check_claim` (`claims.py` 672) and `symbols._all_names`
//! (`symbols.py` 480-507) read it: [`super::compound`] dispatches the
//! head here and reads the block of `case` heads and each case's block.
//! The patterns are read by one loop over an explicit stack of the
//! brackets, or-patterns and class argument lists open: nothing recurses.

use super::compound::{Branch, Open, INDENTED};
use super::stmt::{STATEMENT_PASS, SUBJECT, SUBJECT_STAR};
use super::*;

// Where each slot lies past its statement's place, read off the
// interpreter by bisection on a `-` chain (`pysyntax_match_kills` pins
// each boundary pair).
/// The case heads lie at the `match` statement's own place.
const CASES: i32 = -INDENTED;
/// A guard (`'if' named_expression`): `match x:` then `case 1 if ` + `-` *
/// 5967 + `x: pass` parses, one more overflows; each case alike.
const GUARD: i32 = 2;
/// A case's block on its head's line (`case 1: ` + `-` * 5964 + `x`), an
/// indented one [`INDENTED`] further.
const CASE_LINE: i32 = 5;
/// The most calls a bracket level of patterns adds (6 to 10 read for each
/// form, a later element and a keyword), and the most a pattern's leaf
/// lies past its case head's place.
const LEVEL: i32 = 12;
const LEAF: i32 = 20;
/// A string pattern's slot as the case's first pattern, and the most a
/// later element, an alternative or a mapping key adds to it (6, a second
/// key). The reference reads `case f'{` + `-` * 5950 + `x}': pass`; the
/// expression layer's own bound on an f-string's field declines it from
/// 5,932.
const STRING: i32 = 5;
const LATER: i32 = 6;

/// A pattern construct being read, which the loop of
/// [`Parser::patterns`] resumes with each pattern it completes. Each
/// starts where the cursor was when it opened, so a pattern in a group
/// starts at the group's parenthesis, which the group's node leaves out.
enum Pat {
    /// A sequence's elements, its start, whether a comma was read, and
    /// its closing bracket: none for a case's `patterns` (an open sequence
    /// once a comma is read), else `]` or `)`, which may close a group.
    Seq(Vec<u32>, u32, bool, Option<&'static str>),
    /// An or-pattern's alternatives and its start.
    Or(Vec<u32>, u32),
    /// A mapping's keys and values, and its start.
    Map([Vec<u32>; 2], u32),
    /// A class pattern's class and positional patterns, its keyword
    /// patterns, their names, its start, and whether a positional pattern
    /// follows a keyword.
    Class([Vec<u32>; 2], Vec<Box<[u32]>>, u32, bool),
}

/// What the loop reads next: a sequence's element (a star pattern
/// allowed) or a `pattern`, a closed pattern (an or-pattern's
/// alternative), or what to do with a complete pattern.
enum Want {
    Elem(bool),
    Closed,
    Got(u32),
}

impl Parser<'_> {
    /// The head of the `match` statement at the cursor up to its `:`,
    /// whose block of `case` heads [`super::compound`] reads. Where
    /// `match_stmt` fails before its block (a subject that is none, no
    /// `:` after it, anything after the `:`), the line is read as
    /// `simple_stmts`, which refuses it as [`Parser::line`] answers.
    pub(super) fn match_stmt(&mut self) -> Res<Open> {
        let (start, pos, end, grouped) = (self.t(0).start as u32, self.pos, self.end, self.grouped);
        self.bump();
        match self.subject_expr() {
            Ok(s) if self.is(0, ":") && self.t(1).kind == Kind::Newline => {
                self.bump();
                let first = Branch::new(start, vec![s]);
                Ok(Open::new("Match", self.place, CASES, first))
            }
            // What the failed reading built no tree holds.
            _ => {
                (self.pos, self.end, self.grouped) = (pos, end, grouped);
                self.frames.clear();
                self.line(&mut Vec::new())?;
                syntax()
            }
        }
    }

    /// `subject_expr`: `star_named_expression ',' star_named_expressions?`
    /// as a Tuple, else `named_expression`, each element at [`SUBJECT`]'s
    /// slot as [`Parser::match_subject`] reads it.
    fn subject_expr(&mut self) -> Res<u32> {
        let mut items: Vec<u32> = Vec::new();
        loop {
            let at = SUBJECT[items.len().min(2)];
            let start = self.t(0).start as u32;
            items.push(if self.eat("*") {
                let v = self.slot(Seq::One(BITOR), at + SUBJECT_STAR)?;
                self.mk_ctx("Starred", start, &[v])
            } else {
                self.slot(Seq::One(NAMED), at)?
            });
            if !self.eat(",") {
                break;
            }
            if self.is(0, ":") {
                return Ok(self.mk_ctx("Tuple", self.start(items[0]), &items));
            }
        }
        match items[..] {
            [one] if self.kind(one) != "Starred" => Ok(one),
            [_] => syntax(),
            _ => Ok(self.mk_ctx("Tuple", self.start(items[0]), &items)),
        }
    }

    /// `"case" patterns guard? ':'` at the cursor, a statement in a
    /// `match` block: anything else there is refused. Its block is read
    /// as any block.
    pub(super) fn case_head(&mut self) -> Res<Open> {
        if !self.soft("case") {
            return syntax();
        }
        let start = self.t(0).start as u32;
        self.bump();
        self.placed = self.placed.max(self.place + LEAF);
        let mut head = vec![self.patterns()?];
        if self.kw(0) == Some("if") {
            self.bump();
            head.push(self.slot(Seq::One(NAMED), GUARD)?);
        }
        self.colon()?;
        let first = Branch::new(start, head);
        Ok(Open::new("match_case", self.place, CASE_LINE, first))
    }

    /// Whether the operator `s` is at the cursor, bumped past if so.
    fn eat(&mut self, s: &str) -> bool {
        let at = self.is(0, s);
        if at {
            self.bump();
        }
        at
    }

    /// The bracket levels open on `stack`, each a level of the parser's
    /// descent.
    fn levels(stack: &[Pat]) -> i32 {
        let open = |p: &&Pat| matches!(p, Pat::Map(..) | Pat::Class(..) | Pat::Seq(.., Some(_)));
        stack.iter().filter(open).count() as i32
    }

    /// `p` opened on `stack`: declined (`stack bound`) where the most its
    /// level may lie past the case head's place comes within
    /// [`STATEMENT_PASS`] of `MAXSTACK`.
    fn open(&mut self, stack: &mut Vec<Pat>, p: Pat) -> Res<()> {
        let at = LEAF + (Self::levels(stack) + 1) * LEVEL;
        if BASE + self.place + at + STATEMENT_PASS > MAXSTACK {
            return Err(ExprError::Declined("stack bound"));
        }
        stack.push(p);
        Ok(())
    }

    /// A case's `patterns`: an open sequence (`MatchSequence`) or one
    /// `pattern`. A ValueError the second pass alone reads (in a class
    /// pattern's positional patterns after a keyword) is answered as
    /// [`Parser::second_value`] says.
    fn patterns(&mut self) -> Res<u32> {
        let mut stack = vec![Pat::Seq(Vec::new(), self.t(0).start as u32, false, None)];
        let mut want = Want::Elem(true);
        loop {
            let start = self.t(0).start as u32;
            let step = match want {
                Want::Elem(true) if self.eat("*") => self.capture(true).map(|name| {
                    let n = self.mk("MatchStar", start, &[]);
                    self.tree.nodes[n as usize].name = name;
                    Ok(Want::Got(n))
                }),
                Want::Elem(_) => {
                    let or = Pat::Or(Vec::new(), start);
                    self.open(&mut stack, or).map(|()| Ok(Want::Closed))
                }
                Want::Closed => self.closed(&mut stack).map(Ok),
                Want::Got(n) => self.resume(&mut stack, n),
            };
            let late = |p: &Pat| matches!(p, Pat::Class(.., true));
            want = match step {
                Ok(Ok(w)) => w,
                Ok(Err(done)) => return Ok(done),
                Err(ExprError::Refused("value")) if stack.iter().any(late) => {
                    let legacy = self.legacy_before();
                    return Err(self.second_value(legacy));
                }
                Err(e) => return Err(e),
            };
        }
    }

    /// The construct on top of `stack` takes the pattern `n` and reads
    /// what follows it: what to read next, or the case's whole pattern.
    fn resume(&mut self, stack: &mut Vec<Pat>, n: u32) -> Res<Result<Want, u32>> {
        let next = |w| Ok(Ok(w));
        match stack.pop().expect("a pattern") {
            Pat::Or(mut alts, start) => {
                alts.push(n);
                if self.eat("|") {
                    stack.push(Pat::Or(alts, start));
                    return next(Want::Closed);
                }
                let mut v = match alts[..] {
                    [one] => one,
                    _ => self.mk("MatchOr", start, &alts),
                };
                if self.kw(0) == Some("as") {
                    self.bump();
                    // `invalid_as_pattern` reads an `expression` after `as`
                    // where no NAME follows.
                    if !self.name(0) {
                        let at = LEAF + Self::levels(stack) * LEVEL;
                        self.read_on(|p| p.run(Seq::One(EXPR), at))?;
                        return syntax();
                    }
                    let name = self.capture(false)?;
                    v = self.mk("MatchAs", start, &[v]);
                    self.tree.nodes[v as usize].name = name;
                }
                next(Want::Got(v))
            }
            Pat::Seq(mut items, start, mut comma, close) => {
                items.push(n);
                let more = self.eat(",") && {
                    comma = true;
                    match close {
                        Some(c) => !self.is(0, c),
                        None => !self.is(0, ":") && self.kw(0) != Some("if"),
                    }
                };
                if more {
                    stack.push(Pat::Seq(items, start, comma, close));
                    return next(Want::Elem(true));
                }
                if close.is_some_and(|c| !self.eat(c)) {
                    return syntax();
                }
                // A group, or `patterns`' second alternative: the pattern
                // itself, a star refused.
                let v = if !comma && close != Some("]") {
                    if self.kind(items[0]) == "MatchStar" {
                        return syntax();
                    }
                    items[0]
                } else {
                    self.mk("MatchSequence", start, &items)
                };
                match close {
                    None => Ok(Err(v)),
                    Some(_) => next(Want::Got(v)),
                }
            }
            Pat::Map(mut kids, start) => {
                kids[1].push(n);
                let close = !self.eat(",") || self.is(0, "}");
                stack.push(Pat::Map(kids, start));
                if close {
                    return self.mapping_end(stack, None).map(Ok);
                }
                self.entry(stack).map(Ok)
            }
            Pat::Class(mut kids, names, start, late) => {
                kids[usize::from(names.len() > kids[1].len())].push(n);
                let end = !self.eat(",") || self.is(0, ")");
                // `invalid_class_pattern` refuses once it has read
                // `','.pattern+` after the keywords.
                if late && end {
                    return syntax();
                }
                if end {
                    if !self.eat(")") {
                        return syntax();
                    }
                    let v = self.mk("MatchClass", start, &kids.concat());
                    self.tree.nodes[v as usize].name = Some(names.join(&u32::from(b',')).into());
                    return next(Want::Got(v));
                }
                stack.push(Pat::Class(kids, names, start, late));
                if late {
                    return next(Want::Elem(false));
                }
                self.argument(stack).map(Ok)
            }
        }
    }

    /// `closed_pattern` at the cursor, in `literal_pattern`,
    /// `capture_pattern`, `wildcard_pattern`, `value_pattern`,
    /// `group_pattern`, `sequence_pattern`, `mapping_pattern` and
    /// `class_pattern`'s order: a NAME is an identifier once read,
    /// whatever follows it.
    fn closed(&mut self, stack: &mut Vec<Pat>) -> Res<Want> {
        let start = self.t(0).start as u32;
        if let Some(v) = self.literal(stack)? {
            return Ok(Want::Got(self.mk("MatchValue", start, &[v])));
        }
        let (kind, name) = if let Some(k @ ("None" | "True" | "False")) = self.kw(0) {
            self.bump();
            ("MatchSingleton", Some(k.chars().map(u32::from).collect()))
        } else if self.soft("_") {
            self.bump();
            ("MatchAs", None)
        } else if self.name(0) {
            let id = self.ident()?;
            if self.is(0, ".") || self.is(0, "(") || self.is(0, "=") {
                return self.value_or_class(stack, start, id);
            }
            ("MatchAs", Some(id))
        } else {
            return self.opening(stack, start);
        };
        let n = self.mk(kind, start, &[]);
        self.tree.nodes[n as usize].name = name;
        Ok(Want::Got(n))
    }

    /// A sequence's or a mapping's bracket at the cursor, opened.
    fn opening(&mut self, stack: &mut Vec<Pat>, start: u32) -> Res<Want> {
        let close = match () {
            _ if self.eat("(") => ")",
            _ if self.eat("[") => "]",
            _ if self.eat("{") => "}",
            _ => return syntax(),
        };
        if close == "}" {
            self.open(stack, Pat::Map(Default::default(), start))?;
            if self.is(0, "}") {
                return self.mapping_end(stack, None);
            }
            return self.entry(stack);
        }
        if self.eat(close) {
            return Ok(Want::Got(self.mk("MatchSequence", start, &[])));
        }
        self.open(stack, Pat::Seq(Vec::new(), start, false, Some(close)))?;
        Ok(Want::Elem(true))
    }

    /// A value or class pattern from its first NAME `id`: `name_or_attr`,
    /// then a class's arguments after `(`, or no `.`, `(` or `=` after it.
    fn value_or_class(&mut self, stack: &mut Vec<Pat>, start: u32, id: Box<[u32]>) -> Res<Want> {
        let v = self.name_or_attr(start, id)?;
        if self.eat("(") {
            if self.eat(")") {
                return Ok(Want::Got(self.mk("MatchClass", start, &[v])));
            }
            let class = Pat::Class([vec![v], Vec::new()], Vec::new(), start, false);
            self.open(stack, class)?;
            return self.argument(stack);
        }
        if self.kind(v) == "Name" || self.is(0, "=") {
            return syntax();
        }
        Ok(Want::Got(self.mk("MatchValue", start, &[v])))
    }

    /// `name_or_attr` from its first NAME `id`: a Name, or the Attribute
    /// of its last `'.' NAME`.
    fn name_or_attr(&mut self, start: u32, id: Box<[u32]>) -> Res<u32> {
        let mut v = self.named("Name", start, &[], Some(id));
        while self.eat(".") {
            if !self.name(0) {
                return syntax();
            }
            let id = self.ident()?;
            v = self.named("Attribute", start, &[v], Some(id));
        }
        Ok(v)
    }

    /// `pattern_capture_target` after `as`, `*` or `**`: a NAME other than
    /// `_` that no `.`, `(` or `=` follows; with `wild`, `_` is the
    /// wildcard, which names nothing.
    fn capture(&mut self, wild: bool) -> Res<Option<Box<[u32]>>> {
        if self.soft("_") && wild {
            self.bump();
            return Ok(None);
        }
        if self.soft("_") || !self.name(0) {
            return syntax();
        }
        let id = self.ident()?;
        if self.is(0, ".") || self.is(0, "(") || self.is(0, "=") {
            return syntax();
        }
        Ok(Some(id))
    }

    /// Whether the token `k` on is a NUMBER, and if so whether a real one.
    fn numeric(&self, k: usize) -> Option<bool> {
        match self.t(k).kind {
            Kind::Lex(Tok::Int(_) | Tok::Float(_)) => Some(true),
            Kind::Lex(Tok::Imag(_)) => Some(false),
            _ => None,
        }
    }

    /// The NUMBER, `None`, `True` or `False` at the cursor as a Constant.
    fn constant(&mut self) -> u32 {
        let start = self.t(0).start as u32;
        self.bump();
        self.mk("Constant", start, &[])
    }

    /// A `literal_pattern`'s or `literal_expr`'s value at the cursor, if
    /// a number or a string opens it: `signed_number` that no `+` or `-`
    /// follows, `complex_number` (a real part `_PyPegen_ensure_real`
    /// takes, then an imaginary one `_PyPegen_ensure_imaginary` takes),
    /// or `strings`.
    fn literal(&mut self, stack: &[Pat]) -> Res<Option<u32>> {
        if matches!(
            self.t(0).kind,
            Kind::Lex(Tok::Str(_) | Tok::Bytes(_)) | Kind::FStringStart
        ) {
            return self.strings(stack).map(Some);
        }
        let (start, minus) = (self.t(0).start as u32, self.is(0, "-"));
        let Some(real) = self.numeric(usize::from(minus)) else {
            return Ok(None);
        };
        if minus {
            self.bump();
        }
        let mut v = self.constant();
        if minus {
            let o = self.op_node("USub");
            v = self.mk("UnaryOp", start, &[o, v]);
        }
        let op = match () {
            _ if self.eat("+") => "Add",
            _ if self.eat("-") => "Sub",
            _ => return Ok(Some(v)),
        };
        let o = self.op_node(op);
        if !real || self.numeric(0) != Some(false) {
            return syntax();
        }
        let imag = self.constant();
        Ok(Some(self.mk("BinOp", start, &[v, o, imag])))
    }

    /// `strings` at the cursor, read by the expression layer as a primary
    /// at the most its slot may lie past the case head's place. The layer
    /// sees the module's end in place of the token after the strings, so
    /// a trailer after them (`'a'.b(...)`, `'a'[...]`) is left to the
    /// pattern reader, which refuses it at its first token whatever it
    /// holds, as `literal_pattern` reads no further. A stack refusal is
    /// declined (`stack bound`), as the slot is the most.
    fn strings(&mut self, stack: &[Pat]) -> Res<u32> {
        let (mut k, mut open) = (self.pos, 0u32);
        while k < self.toks.len() {
            match self.m.tokens[self.toks[k] as usize].kind {
                Kind::FStringStart => open += 1,
                Kind::FStringEnd => open -= 1,
                Kind::Lex(Tok::Str(_) | Tok::Bytes(_)) => {}
                _ if open > 0 => {}
                _ => break,
            }
            k += 1;
        }
        let first = matches!(stack, [Pat::Seq(items, ..), Pat::Or(alts, _)]
            if items.is_empty() && alts.is_empty());
        let at = STRING + if first { 0 } else { LATER } + Self::levels(stack) * LEVEL;
        let last = self.toks[self.toks.len() - 1];
        let after = std::mem::replace(&mut self.toks[k], last);
        let read = self.run(Seq::One(PRIMARY), at);
        self.toks[k] = after;
        match read {
            Ok(v) if matches!(self.kind(v), "Constant" | "JoinedStr") => Ok(v),
            Err(ExprError::Refused("stack")) => Err(ExprError::Declined("stack bound")),
            Err(e @ ExprError::Refused("value")) => Err(e),
            Err(e @ ExprError::Declined(_)) => Err(e),
            _ => syntax(),
        }
    }

    /// The next entry of the mapping on top of `stack` at the cursor:
    /// `'**' NAME` and the mapping's end, or a key (`literal_expr`, or a
    /// dotted name with one `.` at least) and its `:`, whose pattern the
    /// loop reads next.
    fn entry(&mut self, stack: &mut Vec<Pat>) -> Res<Want> {
        if self.eat("**") {
            let rest = self.capture(false)?;
            self.eat(",");
            return self.mapping_end(stack, rest);
        }
        let start = self.t(0).start as u32;
        let key = match self.literal(stack)? {
            Some(v) => v,
            None if matches!(self.kw(0), Some("None" | "True" | "False")) => self.constant(),
            None if self.name(0) => {
                let id = self.ident()?;
                let v = self.name_or_attr(start, id)?;
                if self.kind(v) == "Name" {
                    return syntax();
                }
                v
            }
            None => return syntax(),
        };
        self.colon()?;
        if let Some(Pat::Map(kids, _)) = stack.last_mut() {
            kids[0].push(key);
        }
        Ok(Want::Elem(false))
    }

    /// The mapping on top of `stack` closed by `}` at the cursor, with its
    /// `**` capture `rest`.
    fn mapping_end(&mut self, stack: &mut Vec<Pat>, rest: Option<Box<[u32]>>) -> Res<Want> {
        let Some(Pat::Map(kids, start)) = stack.pop() else {
            unreachable!("a mapping");
        };
        if !self.eat("}") {
            return syntax();
        }
        let n = self.mk("MatchMapping", start, &kids.concat());
        self.tree.nodes[n as usize].name = rest;
        Ok(Want::Got(n))
    }

    /// The next argument of the class pattern on top of `stack` at the
    /// cursor: `NAME '=' pattern`, or a positional pattern. One after a
    /// keyword is refused: the first pass's `keyword_pattern` reads its
    /// NAME, if any, and the second pass's `invalid_class_pattern` reads
    /// the positional patterns from it (`late`). A keyword named `_` right
    /// after a positional pattern is refused: `positional_patterns` reads
    /// the `_` as the wildcard, which no lookahead guards, and no
    /// alternative goes on at its `=`.
    fn argument(&mut self, stack: &mut [Pat]) -> Res<Want> {
        let Some(Pat::Class(kids, names, _, late)) = stack.last_mut() else {
            unreachable!("a class pattern");
        };
        if self.name(0) && self.is(1, "=") {
            if names.is_empty() && kids[0].len() > 1 && self.soft("_") {
                return syntax();
            }
            names.push(self.ident()?);
            self.bump();
        } else if !names.is_empty() {
            if self.name(0) && self.constant_name() {
                return Err(ExprError::Refused("value"));
            }
            *late = true;
        }
        Ok(Want::Elem(false))
    }
}
