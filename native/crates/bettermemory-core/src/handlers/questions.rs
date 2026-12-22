//! `handlers/questions.py`: the agent's declarations over a live call.
//! `answer_question` answers an open membership question, `separate` on the
//! agent's own judgement and `join` only on the user's words;
//! `join_project` merges a project the user names into the caller's
//! checkout's; `unjoin_project` undoes a merge.
//!
//! The words are checked against what the prompt hook saw
//! ([`GuardDeps::words_seen`]). Where it saw none for the checkout, the
//! quote is taken as given and the reply says so (`tethered` false).

use std::collections::BTreeSet;

use crate::control_tokens::folded_quote;
use crate::live::caller::{model_failure, settled};
use crate::live::guard::Guard;
use crate::live::host::{LiveModel, Undeclared};
use crate::live::{dict, failure, value_error, Call};
use crate::location_host::forget;
use crate::membership::caller::Machine;
use crate::membership::{Error, Membership, Result2};
use crate::membership_lines::{self as lines, run_in};
use crate::membership_records::outcomes::{Declaration, Declared};
use crate::membership_records::records::{
    Proposal, FILE_CONTRADICTION, FIRST_SIGHT, OPEN, SUBPROJECT_CONTRADICTION,
};
use crate::pyvalue::{PyStr, PyValue};
use crate::standing_guard::GuardDeps;
use crate::store::caller::GLOBAL;
use crate::store::membership::membership_log;
use crate::store::membership_binding::MembershipBinding;
use crate::store::write::WriteError;
use crate::tool_handlers::Failure;
use crate::unicode::{cps, is_space, py_strip};

type Model = Membership<MembershipBinding>;

fn is(text: &[u32], word: &str) -> bool {
    text.iter().copied().eq(word.chars().map(u32::from))
}

/// The texts of `parts` as one.
macro_rules! line {
    ($($part:expr),+ $(,)?) => {{
        let mut out = PyStr::new();
        $(out.extend(AsPoints::points(&$part));)+
        out
    }};
}

/// A part of a line: a literal or a text of the store's.
trait AsPoints {
    fn points(&self) -> PyStr;
}

impl AsPoints for &str {
    fn points(&self) -> PyStr {
        cps(self)
    }
}

impl AsPoints for PyStr {
    fn points(&self) -> PyStr {
        self.clone()
    }
}

/// What a lookup answers, None where it raises KeyError.
fn found<T>(answer: Result2<T, WriteError>) -> Result<Option<T>, Failure> {
    match answer {
        Ok(v) => Ok(Some(v)),
        Err(Error::Raised(r)) if r.class == "KeyError" => Ok(None),
        Err(e) => Err(model_failure(e)),
    }
}

/// `model.canonical(id) or id`.
fn canon(model: &mut Model, id: &[u32]) -> Result<PyStr, Failure> {
    let canon = model.canonical(Some(id)).map_err(model_failure)?;
    Ok(canon
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| id.to_vec()))
}

/// `_named(model, project_id)`: a project as a reply or a refusal names
/// it, its name quoted and its id.
fn named(model: &mut Model, id: Option<&[u32]>) -> Result<PyStr, Failure> {
    let Some(id) = id else {
        return Ok(cps("no project"));
    };
    if is(id, GLOBAL) {
        return Ok(cps(GLOBAL));
    }
    let canon = canon(model, id)?;
    Ok(match found(model.project(&canon))? {
        Some(project) => lines::named(&project.name, &canon),
        None => canon,
    })
}

/// One declaration's call: the model it runs on and where it stands.
struct Declaring<'a> {
    call: Call<'a>,
    model: LiveModel,
    /// The caller's checkout.
    mine: Option<PyStr>,
}

impl<'a> Declaring<'a> {
    /// `_caller(deps)`, the turn taken first.
    fn new(call: Call<'a>) -> Result<Self, Failure> {
        let origin = call.capture_origin()?;
        let caller = call.resolve_caller(&origin)?;
        settled(&caller.kept)?;
        let mine = caller.resolution().checkout.clone();
        let policy = call.deps.config.get("membership", "write_token").as_bool();
        let session = call
            .published
            .current_harness_session()
            .map(<[u32]>::to_vec);
        let binding = call.deps.store.binding.clone();
        let model = call
            .tools
            .host
            .declaring(binding, policy, session)
            .map_err(|e| match e {
                Undeclared::NoCwd => failure::raised("FileNotFoundError", &[]),
                Undeclared::Machine(text) => failure::raised("OSError", &text),
                Undeclared::Model(e) => model_failure(e),
            })?;
        Ok(Declaring { call, model, mine })
    }

    /// A read of the model.
    fn on<T>(&self, read: impl FnOnce(&mut Model) -> T) -> T {
        read(&mut self.model.model.borrow_mut())
    }

    fn named(&self, id: Option<&[u32]>) -> Result<PyStr, Failure> {
        self.on(|m| named(m, id))
    }

    fn canon(&self, id: &[u32]) -> Result<PyStr, Failure> {
        self.on(|m| canon(m, id))
    }

    /// The id of the project file at a view's root.
    fn file(&self, view: &[u32]) -> Result<Option<PyStr>, std::io::Error> {
        Machine::<WriteError>::file(&self.model.machine, view)
    }

    /// `_principal()`.
    fn principal(&self) -> PyStr {
        match self.call.published.current_harness_session() {
            Some(session) if !session.is_empty() => line!["agent:", session.to_vec()],
            _ => cps("agent:mcp"),
        }
    }

    /// `model.declare(decl)`, then `location.forget()`.
    fn declare(&self, decl: &Declaration) -> Result<Declared, Failure> {
        // No declaration here names a directory.
        let done = self.on(|m| m.declare(decl, &mut |path| Ok(path.to_vec())));
        let done = done.map_err(model_failure)?;
        forget(None);
        Ok(done)
    }

    /// `_question(model, qid, checkout)`.
    fn question(&self, qid: Option<&PyStr>) -> Result<Proposal, Failure> {
        if let Some(qid) = qid {
            let Some(asked) = found(self.on(|m| m.proposal(qid)))? else {
                return Err(Failure::Value(line!["no question ", qid.clone()]));
            };
            if !is(&asked.state, OPEN) {
                return Err(Failure::Value(line![
                    "question ",
                    qid.clone(),
                    " is already answered (",
                    asked.answer.unwrap_or_else(|| cps("None")),
                    ")"
                ]));
            }
            return Ok(asked);
        }
        let Some(mine) = &self.mine else {
            return Err(value_error(
                "no question named and the caller stands in no checkout; pass `id`",
            ));
        };
        self.on(|m| m.pending(&|view| self.file(view)))
            .map_err(model_failure)?
            .into_iter()
            .find(|p| p.checkout.as_ref() == Some(mine) && !is(&p.kind, SUBPROJECT_CONTRADICTION))
            .ok_or_else(|| {
                Failure::Value(line![
                    "no open question in checkout ",
                    mine.clone(),
                    "; pass `id`"
                ])
            })
    }

    /// `_tether(deps, model, checkouts, said, what)`: the user's words a
    /// join rests on, as its row keeps them, and whether the hook saw them.
    fn tether(
        &self,
        checkouts: &[&PyStr],
        said: Option<&PyStr>,
        what: PyStr,
    ) -> Result<(PyStr, bool), Failure> {
        let Some(said) = said.filter(|s| !py_strip(s).is_empty()) else {
            return Err(Failure::Value(line![
                what,
                " merges two projects and rests on the user's words: pass `said` quoting the \
prompt in which the user said so, or answer `separate`"
            ]));
        };
        let words: Vec<&[u32]> = said
            .split(|&c| is_space(c))
            .filter(|w| !w.is_empty())
            .collect();
        let quote = words.join(&[u32::from(b' ')][..]);
        let kept = folded_quote(&quote);
        let mut wide: Vec<PyStr> = Vec::new();
        for checkout in checkouts {
            let same = self.on(|m| m.same_repository(checkout));
            for one in same.map_err(model_failure)? {
                if !wide.contains(&one) {
                    wide.push(one);
                }
            }
        }
        let mut seen = Guard::new(self.call);
        wide.retain(|k| seen.words_seen(k));
        if wide.is_empty() {
            return Ok((kept, false));
        }
        if wide.iter().any(|k| seen.words_hold(k, &quote)) {
            return Ok((kept, true));
        }
        Err(value_error(
            "`said` is not in any prompt the hook saw in this checkout (the last twenty, \
whitespace and case folded, eight characters or more): quote the user's words as they typed them, \
or answer `separate`",
        ))
    }

    /// `_reversal(done_rows, deps)`: how to undo the merge a join wrote.
    fn reversal(&self, rows: &[i64]) -> Result<PyValue, Failure> {
        let Some(first) = rows.iter().min() else {
            return Ok(PyValue::None);
        };
        let kinds = [PyValue::str("project_merged")];
        let logged = self
            .call
            .deps
            .store
            .binding
            .with_connection(|c| membership_log(c, Some(&kinds), first - 1, None))
            .map_err(failure::write)?;
        for row in logged.iter().filter(|r| rows.contains(&r.seq)) {
            let payload = crate::json::loads(&cps(&row.payload))
                .map_err(|_| failure::raised("JSONDecodeError", &[]))?;
            if let Some(PyValue::Str(project)) = payload.get("project") {
                if !project.is_empty() {
                    return Ok(PyValue::Str(unjoin_call(project)));
                }
            }
        }
        Ok(PyValue::None)
    }

    /// The refusal of a `separate` that only a project file can make.
    fn separate_refused(&self, asked: &Proposal) -> Result<Option<PyStr>, Failure> {
        let (id, place) = (asked.id.clone(), run_in(None, Some(&asked.id)));
        if is(&asked.kind, SUBPROJECT_CONTRADICTION) {
            let folder = match asked.evidence.get("dir") {
                Some(PyValue::Str(folder)) => Some(folder.as_slice()),
                _ => None,
            };
            return Ok(Some(line![
                "question ",
                id,
                " is about a folder's project file; a part of its own writes a file: \
bettermemory project init --new ",
                run_in(folder, Some(&asked.id))
            ]));
        }
        if is(&asked.kind, FILE_CONTRADICTION) {
            return Ok(Some(line![
                "question ",
                id,
                " is about the checkout's project file; keep the checkout's project with a fresh \
file: bettermemory project init --rebind (",
                place.clone(),
                "); a project of its own: bettermemory project init --new (",
                place,
                ")"
            ]));
        }
        let elsewhere = is(&asked.kind, FIRST_SIGHT)
            && self
                .on(|m| m.filed_elsewhere(asked, &|view| self.file(view)))
                .map_err(model_failure)?;
        Ok(elsewhere.then(|| {
            line![
                "question ",
                id,
                ": the checkout's project file is bound to another project; a project of its own \
writes a fresh file: bettermemory project init --new (",
                place,
                ")"
            ]
        }))
    }

    /// The project a join of `asked` names: `target`, or the only one the
    /// question offers.
    fn chosen(&self, asked: &Proposal, target: Option<&PyStr>) -> Result<PyStr, Failure> {
        let mut offered: BTreeSet<PyStr> = BTreeSet::new();
        for candidate in &asked.candidates {
            offered.insert(self.canon(candidate)?);
        }
        if let Some(PyValue::Str(imported)) = asked.evidence.get("imported_project") {
            offered.insert(self.canon(imported)?);
        }
        let Some(target) = target.filter(|t| !t.is_empty()) else {
            if offered.len() != 1 {
                return Err(Failure::Value(line![
                    "question ",
                    asked.id.clone(),
                    format!(" names {} projects; pass `target`", offered.len()).as_str()
                ]));
            }
            return Ok(offered.pop_first().expect("one"));
        };
        let chosen = self.canon(target)?;
        if offered.contains(&chosen) {
            return Ok(chosen);
        }
        let named = offered
            .iter()
            .map(|id| self.named(Some(id)))
            .collect::<Result<Vec<_>, _>>()?;
        Err(Failure::Value(line![
            "question ",
            asked.id.clone(),
            " does not offer ",
            self.named(Some(&chosen))?,
            "; it names ",
            named.join(&cps(", ")[..])
        ]))
    }
}

fn unjoin_call(project: &[u32]) -> PyStr {
    line![
        "memory_admin(action=\"unjoin_project\", id=\"",
        project.to_vec(),
        "\")"
    ]
}

fn opt(value: Option<PyStr>) -> PyValue {
    value.map_or(PyValue::None, PyValue::Str)
}

/// `answer_question(deps, id=, answer=, target=, said=)`.
pub fn answer_question(
    call: Call<'_>,
    id: Option<&PyStr>,
    answer: Option<&PyStr>,
    target: Option<&PyStr>,
    said: Option<&PyStr>,
) -> Result<PyValue, Failure> {
    let state = call.state();
    call.advance(&state, None)?;
    let separate = match answer {
        Some(a) if is(a, "separate") => true,
        Some(a) if is(a, "join") => false,
        _ => {
            return Err(value_error(
                "action=\"answer_question\" takes `answer` \"separate\" or \"join\"",
            ))
        }
    };
    let on = Declaring::new(call)?;
    let asked = on.question(id)?;
    let Some(checkout) = asked.checkout.clone() else {
        return Err(Failure::Value(line![
            "question ",
            asked.id,
            " is on no checkout"
        ]));
    };
    if separate {
        if let Some(refusal) = on.separate_refused(&asked)? {
            return Err(Failure::Value(refusal));
        }
        let done = on.declare(&Declaration {
            checkout: Some(checkout.clone()),
            proposal: Some(asked.id.clone()),
            ..Declaration::new(cps("new"), on.principal())
        })?;
        let said = line![
            "question ",
            asked.id.clone(),
            " answered: separate; checkout ",
            checkout,
            " is project ",
            on.named(done.project.as_deref())?,
            "; nothing moved"
        ];
        return Ok(dict(vec![
            ("question", PyValue::Str(asked.id)),
            ("answer", PyValue::str("separate")),
            ("project", opt(done.project)),
            ("line", PyValue::Str(said)),
            ("tethered", PyValue::None),
        ]));
    }
    let chosen = on.chosen(&asked, target)?;
    let stood: Vec<&PyStr> = [Some(&checkout), on.mine.as_ref()]
        .into_iter()
        .flatten()
        .filter(|k| !k.is_empty())
        .collect();
    let what = line!["question ", asked.id.clone(), "'s join"];
    let (quote, tethered) = on.tether(&stood, said, what)?;
    let done = on.declare(&Declaration {
        checkout: Some(checkout.clone()),
        proposal: Some(asked.id.clone()),
        target: Some(chosen.clone()),
        said: Some(quote.clone()),
        ..Declaration::new(cps("join"), on.principal())
    })?;
    let told = line![
        "question ",
        asked.id.clone(),
        " answered: join ",
        on.named(Some(&chosen))?,
        "; checkout ",
        checkout,
        " is project ",
        on.named(done.project.as_deref())?
    ];
    Ok(dict(vec![
        ("question", PyValue::Str(asked.id)),
        ("answer", PyValue::Str(line!["join:", chosen])),
        ("project", opt(done.project)),
        ("line", PyValue::Str(told)),
        ("said", PyValue::Str(quote)),
        ("tethered", PyValue::Bool(tethered)),
        ("reversal", on.reversal(&done.rows)?),
    ]))
}

/// The project `id` names, as the refusals of the two actions spell it.
fn project_id<'v>(id: Option<&'v PyStr>, needs: &str) -> Result<&'v PyStr, Failure> {
    id.filter(|i| !py_strip(i).is_empty())
        .ok_or_else(|| value_error(needs))
}

fn no_project(id: &PyStr) -> Failure {
    Failure::Value(line!["no project ", id.clone()])
}

/// `join_project(deps, id=, said=)`.
pub fn join_project(
    call: Call<'_>,
    id: Option<&PyStr>,
    said: Option<&PyStr>,
) -> Result<PyValue, Failure> {
    let state = call.state();
    call.advance(&state, None)?;
    let id = project_id(
        id,
        "action=\"join_project\" needs `id`, the project to merge",
    )?;
    let on = Declaring::new(call)?;
    let Some(mine) = on.mine.clone() else {
        return Err(value_error(
            "the caller stands in no checkout; nothing to merge into",
        ));
    };
    let project = found(on.on(|m| m.project(id)))?.ok_or_else(|| no_project(id))?;
    let src = on.canon(&project.id)?;
    let own = on.on(|m| m.checkout(&mine)).map_err(model_failure)?.project;
    let into = on.canon(&own)?;
    // Named before the merge: once it is merged, `src` resolves to `into`
    // and the line would name the same project twice.
    let merged_name = on.named(Some(&src))?;
    if src == into {
        let told = line![merged_name, " is already this checkout's project"];
        return Ok(dict(vec![
            ("project", PyValue::Str(into)),
            ("line", PyValue::Str(told)),
            ("tethered", PyValue::None),
        ]));
    }
    let what = line!["joining ", merged_name.clone()];
    let (quote, tethered) = on.tether(&[&mine], said, what)?;
    on.declare(&Declaration {
        checkout: Some(mine.clone()),
        target: Some(src.clone()),
        said: Some(quote.clone()),
        ..Declaration::new(cps("absorb"), on.principal())
    })?;
    let told = line![
        merged_name,
        " is merged into ",
        on.named(Some(&into))?,
        "; its records are delivered here from now on"
    ];
    Ok(dict(vec![
        ("project", PyValue::Str(into)),
        ("merged", PyValue::Str(src.clone())),
        ("line", PyValue::Str(told)),
        ("said", PyValue::Str(quote)),
        ("tethered", PyValue::Bool(tethered)),
        ("reversal", PyValue::Str(unjoin_call(&src))),
    ]))
}

/// `unjoin_project(deps, id=)`.
pub fn unjoin_project(call: Call<'_>, id: Option<&PyStr>) -> Result<PyValue, Failure> {
    let state = call.state();
    call.advance(&state, None)?;
    let id = project_id(
        id,
        "action=\"unjoin_project\" needs `id`, the merged project",
    )?;
    let on = Declaring::new(call)?;
    let project = found(on.on(|m| m.project(id)))?.ok_or_else(|| no_project(id))?;
    let Some(was) = project.merged_into else {
        return Err(Failure::Value(line![
            on.named(Some(&project.id))?,
            " is not merged into another project"
        ]));
    };
    on.declare(&Declaration {
        target: Some(project.id.clone()),
        ..Declaration::new(cps("unjoin"), on.principal())
    })?;
    let told = line![
        lines::named(&project.name, &project.id),
        " is a project of its own again, no longer merged into ",
        on.named(Some(&was))?
    ];
    Ok(dict(vec![
        ("project", PyValue::Str(project.id)),
        ("was_into", PyValue::Str(was)),
        ("line", PyValue::Str(told)),
    ]))
}
