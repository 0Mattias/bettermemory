//! `memory_verify` as the tool is called (`handlers/verify.py` 783-793,
//! unit h_verify-2k): the arguments as JSON gave them, each of any type.
//!
//! The served tool validates its arguments before the handler runs
//! (pydantic, unit mcp_args), so the handler's own type checks answer
//! only a call that skipped that. They are reproduced here all the same,
//! in the reference's order: `_check_verify_args` refuses a `note` that
//! is no `str` and each list that is no list of `str`; `load_one` raises
//! TypeError for an `id` that is no `str`; a `path_mode` that is none of
//! the three texts is refused once the read site is known; and `claims`
//! is refused by `_validate_declared_claims` where the claims step runs,
//! unless it is false (`if claims`), which declares no claim and clears
//! the stored ones as an empty list does.

use super::handler::{checked, Args, Steps};
use super::Arg;
use crate::pyvalue::{type_name, PyStr, PyValue};
use crate::tool_handlers::forwarders::VerifyArgs;
use crate::unicode::cps;

/// The TypeError `Store.load_one` raises for an id that is no `str`
/// (its pattern's `fullmatch`): the message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdType(pub PyStr);

/// A list of `str`, or what it is instead.
fn texts(value: &PyValue) -> Arg<Vec<PyStr>> {
    match value {
        PyValue::None => Arg::Absent,
        PyValue::List(items) => items
            .iter()
            .map(|item| match item {
                PyValue::Str(text) => Some(text.clone()),
                _ => None,
            })
            .collect::<Option<Vec<PyStr>>>()
            .map_or(Arg::WrongType, Arg::Given),
        _ => Arg::WrongType,
    }
}

fn borrowed(arg: &Arg<Vec<PyStr>>) -> Arg<&[PyStr]> {
    match arg {
        Arg::Absent => Arg::Absent,
        Arg::Given(list) => Arg::Given(list),
        Arg::WrongType => Arg::WrongType,
    }
}

fn given(arg: &Arg<Vec<PyStr>>) -> Option<&[PyStr]> {
    match arg {
        Arg::Given(list) => Some(list),
        _ => None,
    }
}

/// `bool(value)`.
fn truth(value: &PyValue) -> bool {
    match value {
        PyValue::None => false,
        PyValue::Bool(b) => *b,
        PyValue::Int(digits) => digits != "0",
        PyValue::Float(f) => *f != 0.0,
        PyValue::Str(text) | PyValue::Path(text) => !text.is_empty(),
        PyValue::DateTime(_) => true,
        PyValue::Tuple(items) | PyValue::List(items) => !items.is_empty(),
        PyValue::Dict(pairs) => !pairs.is_empty(),
    }
}

/// `memory_verify(deps, **arguments)`: the response, or the stale
/// payload.
pub fn memory_verify<T: Steps>(steps: &mut T, args: &VerifyArgs) -> Result<PyValue, T::Error>
where
    T::Error: From<IdType>,
{
    steps.advance_turn()?;
    let note = match &args.note {
        PyValue::None => Arg::Absent,
        PyValue::Str(text) => Arg::Given(text.as_slice()),
        _ => Arg::WrongType,
    };
    let lists = [
        texts(&args.verified_paths),
        texts(&args.verified_commits),
        texts(&args.verified_versions),
        texts(&args.verified_absent_paths),
    ];
    steps.check_args(note, [0, 1, 2, 3].map(|i| borrowed(&lists[i])))?;
    let PyValue::Str(id) = &args.id else {
        return Err(IdType(cps(&format!(
            "expected string or bytes-like object, got '{}'",
            type_name(&args.id)
        )))
        .into());
    };
    // `if claims`: a false value of any type is the empty list.
    let (claims, mistyped) = match texts(&args.claims) {
        Arg::Absent => (None, false),
        Arg::Given(list) => (Some(list), false),
        Arg::WrongType if truth(&args.claims) => (None, true),
        Arg::WrongType => (Some(Vec::new()), false),
    };
    // A mode that is no `str` equals none of the three.
    let path_mode: &[u32] = match &args.path_mode {
        PyValue::Str(text) => text,
        _ => &[],
    };
    checked(
        steps,
        id,
        Args {
            note: match note {
                Arg::Given(text) => Some(text),
                _ => None,
            },
            verified_paths: given(&lists[0]),
            verified_commits: given(&lists[1]),
            verified_versions: given(&lists[2]),
            verified_absent_paths: given(&lists[3]),
            claims: claims.as_deref(),
            path_mode,
        },
        mistyped,
        None,
    )
}
