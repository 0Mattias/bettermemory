//! Type parameter lists and the `type` statement of CPython 3.13.13's
//! grammar (`type_params`, `type_param_seq`, `type_param`,
//! `type_param_bound`, `type_param_default`, `type_param_starred_default`,
//! `invalid_type_params`, `invalid_type_param` and `type_alias`), as
//! `ast.parse(source)` in `claims.check_claim` (`claims.py` 672) and
//! `symbols._all_names` (`symbols.py` 480-507) read them: a list after a
//! definition's or a class's name ([`super::definition`]) or an alias's
//! name, and the alias itself, which [`super::stmt`]'s `simple` reads
//! where `type` and a NAME open a statement and `=` or `[` follows. A
//! TypeVar's, a ParamSpec's and a TypeVarTuple's name is the node's
//! identifier and no `Name`, so it joins no names list; the alias's name
//! is a `Name` in Store context.

use super::*;

// Where each slot lies past its statement's place, read off the
// interpreter by bisection on a `-` chain (`def f[T: ` + `-` * 5965 +
// `x](): pass` parses, one more overflows) and pinned by no depth row.
/// A TypeVar's bound and default, and a ParamSpec's default, in the
/// first parameter; each later parameter's lie one call further.
const BOUND: i32 = 4;
const LATER_PARAM: i32 = 1;
/// A TypeVarTuple's default (`star_expression`) past a TypeVar's: an
/// expression one call further, the operand of a starred one (`'*'
/// bitwise_or`) four calls nearer.
const STAR_DEFAULT: i32 = 1;
const STARRED_DEFAULT: i32 = -4;
/// An alias's value (`'=' expression`), one call before a statement's
/// own expression.
const ALIAS_VALUE: i32 = -1;

impl Parser<'_> {
    /// `type_params` at the `[` the cursor is at, up to and with its `]`:
    /// the TypeVar, ParamSpec and TypeVarTuple nodes in order, each slot
    /// `at` calls past the statement's place, and whether the second pass
    /// refuses the list read as an alias's subscript ([`Subscript`]). An
    /// empty list, a missing name, a bound on `*Ts` or `**P`, a starred
    /// default on anything but `*Ts` and anything but `,` or `]` after a
    /// parameter are refused. Defaults in any order parse: only the
    /// compiler refuses a parameter without one after one with one.
    pub(super) fn type_params(&mut self, at: i32) -> Res<(Vec<u32>, bool)> {
        self.bump();
        let (mut params, mut reading) = (Vec::new(), Subscript::ReadOn);
        loop {
            let later = i32::from(!params.is_empty()) * LATER_PARAM;
            // `invalid_type_params`: `'[' ']'` is refused, and so is a
            // missing name (`'[' ',' ...`).
            let (n, read) = self.type_param(at + later)?;
            params.push(n);
            if reading == Subscript::ReadOn {
                reading = read;
            }
            if self.is(0, ",") {
                self.bump();
                if !self.is(0, "]") {
                    continue;
                }
            }
            if !self.is(0, "]") {
                return syntax();
            }
            self.bump();
            return Ok((params, reading == Subscript::Refused));
        }
    }

    /// One `type_param`: `NAME [':' expression] ['=' expression]`, `'*'
    /// NAME ['=' star_expression]` or `'**' NAME ['=' expression]`, and how
    /// the second pass reads it as an element of an alias's subscript. A
    /// bound after `*Ts` or `**P` is refused by the first pass itself once
    /// it has read the bound's `expression` (an alternative of
    /// `type_param` whose action raises), so no second pass follows: a
    /// constant's identifier in that bound is the first pass's ValueError.
    fn type_param(&mut self, at: i32) -> Res<(u32, Subscript)> {
        let start = self.t(0).start as u32;
        let kind = if self.is(0, "**") {
            "ParamSpec"
        } else if self.is(0, "*") {
            "TypeVarTuple"
        } else {
            "TypeVar"
        };
        if kind != "TypeVar" {
            self.bump();
        }
        if !self.name(0) {
            return syntax();
        }
        let id = self.ident()?;
        let mut kids = Vec::new();
        let mut read = match kind {
            "ParamSpec" => Subscript::Ended,
            _ => Subscript::ReadOn,
        };
        if self.is(0, ":") {
            self.bump();
            if kind != "TypeVar" {
                self.slot(Seq::One(EXPR), at + BOUND)?;
                self.forced = true;
                return syntax();
            }
            kids.push(self.slot(Seq::One(EXPR), at + BOUND)?);
            // The slice `T: bound` is read, and a `=` after it ends it.
            read = if self.is(0, "=") {
                Subscript::Ended
            } else {
                Subscript::ReadOn
            };
        }
        if self.is(0, "=") {
            self.bump();
            let starred = self.is(0, "*");
            let opens_operand = !matches!(self.kw(0), Some("not" | "lambda"));
            if read == Subscript::ReadOn {
                read = match kind {
                    // `invalid_named_expression`: `NAME '=' bitwise_or`
                    // with no `=` or `:=` after it.
                    "TypeVar" if opens_operand => Subscript::Refused,
                    // `invalid_starred_expression`: `'*' expression '='
                    // expression`.
                    "TypeVarTuple" if !starred => Subscript::Refused,
                    _ => Subscript::Ended,
                };
            }
            kids.push(if kind != "TypeVarTuple" {
                self.slot(Seq::One(EXPR), at + BOUND)?
            } else if starred {
                let star = self.t(0).start as u32;
                self.bump();
                let v = self.slot(Seq::One(BITOR), at + BOUND + STARRED_DEFAULT)?;
                self.mk_ctx("Starred", star, &[v])
            } else {
                self.slot(Seq::One(EXPR), at + BOUND + STAR_DEFAULT)?
            });
        }
        let n = self.mk(kind, start, &kids);
        self.tree.nodes[n as usize].name = Some(id);
        Ok((n, read))
    }

    /// `type_alias` at `type`, `at` calls past the line's place: `"type"
    /// NAME [type_params] '=' expression`, its name a `Name` in Store
    /// context, then its parameters and its value in `ast`'s field order.
    pub(super) fn type_alias(&mut self, start: u32, at: i32) -> Res<u32> {
        self.bump();
        let at_name = self.t(0).start as u32;
        let id = self.ident()?;
        let legacy = ["print", "exec"].iter().any(|w| same(&id, w));
        let name = self.mk("Name", at_name, &[]);
        let node = &mut self.tree.nodes[name as usize];
        (node.ctx, node.name) = (Ctx::Store, Some(id));
        let mut kids = vec![name];
        if self.is(0, "[") {
            let (params, refused) = self.type_params(at)?;
            // `invalid_legacy_expression` at `print` or `exec`: its
            // `star_expressions` reads the list as a list display where
            // every parameter is a bare `T` or `*Ts`.
            let display = params
                .iter()
                .all(|&n| self.kind(n) != "ParamSpec" && self.tree.kids(n).is_empty());
            kids.extend(params);
            // The second pass raises there, before anything it reads later.
            self.match_head |= refused || (legacy && display);
        }
        if !self.is(0, "=") {
            return syntax();
        }
        self.bump();
        kids.push(self.slot(Seq::One(EXPR), at + ALIAS_VALUE)?);
        Ok(self.mk("TypeAlias", start, &kids))
    }
}

/// How the second pass reads a type parameter as an element of an
/// alias's subscript: on a line `type X[...] = ...`,
/// `invalid_legacy_expression` reads `NAME star_expressions` from `type`,
/// so `X[...]` is read as `slices` with the error rules, element by
/// element. A bare TypeVar, one with a bound alone and a bare TypeVarTuple
/// are read on; a TypeVar `T = d` is refused where `d` opens a
/// `bitwise_or` (not with `not` or `lambda`), a TypeVarTuple `*Ts = d`
/// where `d` is not starred; anything else ends the reading.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Subscript {
    ReadOn,
    Ended,
    Refused,
}
