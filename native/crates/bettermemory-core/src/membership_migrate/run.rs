//! `_Run`'s state, its store reads, its homes and its report
//! (`membership_migrate.py` 622-802, 978-1004, 1817-1868), unit
//! membership_migrate-2a. The probes, the resolutions and the steps of
//! `run` are later units' `impl` blocks over the same state.
//!
//! `_put` and `_event` write through the store handle (`model.store()`),
//! as the reference's `self.store.put_membership` and
//! `self.store.record_membership` do: no `_jsonable` pass, and the
//! model's row list untouched. The raw SQL the reference runs on
//! `store.conn` goes through [`RunReads`], its text unchanged.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::ControlFlow;
use std::rc::Rc;

use sha2::{Digest, Sha256};

use super::helpers::{json_list, origin, shas};
use super::leaves::{Decision, Live, Probe, Record};
use super::reads::{Cell, RunReads};
use super::report::{LegacyQuestion, MigrationTotals, RootDecision, RootlessHome};
use super::{MIGRATED, RECORD_KINDS, RECORD_TABLES, RULE_PREFIX};
use crate::capture::paths::norm;
use crate::datetime::{DateError, DateTime};
use crate::json;
use crate::machine::MachineIdentity;
use crate::membership::shared_heal::{log_each, MembershipLog};
use crate::membership::vocab::GLOBAL;
use crate::membership::{
    column, key_error, str_of, Error, LivenessSeam, Membership, MembershipStore, Options, Query,
    Result2,
};
use crate::membership_lines::Raised;
use crate::membership_records::records::{Checkout, UNRESOLVED};
use crate::pyvalue::{py_int, PyError, PyStr, PyValue};
use crate::session::OrderedMap;
use crate::store::caller::Resolution;
use crate::unicode::cps;

/// `now`, shared by the model's stamps and the run's.
pub type Now = Rc<dyn Fn() -> DateTime>;
/// A `Counter[str]`: a missing key reads 0 and is not inserted.
pub type Counter = OrderedMap<PyStr, i64>;
/// A `finer` key: the cwd, and the home D4 found for it.
pub type FinerKey = (PyStr, PyStr, Option<PyStr>);
/// The checkouts no probe finds of each project, with their remotes.
pub type Away = OrderedMap<PyStr, Vec<(PyStr, BTreeSet<PyStr>)>>;

/// `_Run`: one migration over one store, inside the caller's
/// transaction. Every field of the reference's `__init__`.
pub struct Run<S: MembershipStore> {
    pub identity: MachineIdentity,
    pub machine: PyStr,
    pub now: Now,
    pub write_token: bool,
    pub strict: bool,
    pub model: Membership<S>,
    pub stamp: PyStr,
    pub decided: OrderedMap<PyStr, Decision>,
    pub live: OrderedMap<PyStr, Live<S::Error>>,
    pub live_complete: bool,
    /// The project with no live checkout at each address (`_left`).
    pub left: Option<BTreeMap<PyStr, PyStr>>,
    /// The checkouts no probe finds of each project that has none live, with
    /// the remotes each had (`_away`).
    pub away: Option<Away>,
    pub remint: Vec<PyStr>,
    pub rootless: Vec<RootlessHome>,
    pub questions: Vec<LegacyQuestion>,
    pub homes_by_rule: Counter,
    pub homed: Counter,
    /// A `defaultdict(Counter)`: reading a root inserts it.
    pub per_root: OrderedMap<PyStr, Counter>,
    pub resolved_cwd: OrderedMap<PyStr, Option<Resolution>>,
    pub finer: OrderedMap<FinerKey, Option<Resolution>>,
    pub passed_over: OrderedMap<(PyStr, Option<PyStr>), (FinerKey, Option<PyStr>)>,
    pub probed: OrderedMap<(PyStr, bool), Probe>,
}

fn raise<T, E>(class: &'static str) -> Result2<T, E> {
    Err(Error::Raised(Raised {
        class,
        message: String::new(),
    }))
}

fn py<E>(e: PyError) -> Error<E> {
    Error::Raised(class(e))
}

fn class(e: PyError) -> Raised {
    Raised {
        class: e.name(),
        message: String::new(),
    }
}

fn not_ported<E>(what: &str) -> Error<E> {
    Error::Raised(Raised {
        class: "NotPorted",
        message: what.into(),
    })
}

/// A Python int past `i64` is declined, as unit 1 declines a count.
fn count<E>(n: i128) -> Result2<i64, E> {
    i64::try_from(n).map_err(|_| not_ported("an int past 64 bits"))
}

fn bump<E>(counter: &mut Counter, key: &[u32]) -> Result2<(), E> {
    let n = counter.get_or_insert_default(key.to_vec());
    *n = count(i128::from(*n) + 1)?;
    Ok(())
}

/// `counter[key]`.
pub fn tally(counter: &Counter, key: &str) -> i64 {
    counter.get(&cps(key)).copied().unwrap_or(0)
}

/// `_origin(value)` of a column: a `str` read by `json.loads`, bytes
/// decoded as `json.loads` decodes them, anything else None.
fn origin_of(c: &Cell) -> Result<Option<Vec<(PyValue, PyValue)>>, Raised> {
    match c {
        Cell::Text(t) => origin(&PyValue::Str(t.clone())).map_err(class),
        Cell::Blob(b) if !b.is_empty() => match json::loads_bytes(b) {
            Ok(mut v) => Ok(match &mut v {
                PyValue::Dict(d) => Some(std::mem::take(d)),
                _ => None,
            }),
            Err(json::LoadError::Recursion) => Err(class(PyError::RecursionError)),
            Err(_) => Ok(None),
        },
        _ => Ok(None),
    }
}

/// `_shas([value])`.
fn shas_of(c: &Cell) -> BTreeSet<PyStr> {
    match c {
        Cell::Text(t) => shas(&[PyValue::Str(t.clone())]),
        _ => BTreeSet::new(),
    }
}

/// `_shas(_json_list(value))`.
fn listed(c: &Cell) -> Result<BTreeSet<PyStr>, Raised> {
    Ok(match c {
        Cell::Text(t) => shas(&json_list(&PyValue::Str(t.clone())).map_err(class)?),
        _ => BTreeSet::new(),
    })
}

/// Python's `<` of two ints in canonical decimal.
fn int_cmp(a: &str, b: &str) -> Ordering {
    let (na, ma) = a.strip_prefix('-').map_or((false, a), |m| (true, m));
    let (nb, mb) = b.strip_prefix('-').map_or((false, b), |m| (true, m));
    let magnitude = ma.len().cmp(&mb.len()).then_with(|| ma.cmp(mb));
    match (na, nb) {
        (false, false) => magnitude,
        (true, true) => magnitude.reverse(),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
    }
}

/// Python's truth value of a JSON value.
fn truthy(v: &PyValue) -> bool {
    match v {
        PyValue::None | PyValue::Bool(false) => false,
        PyValue::Int(t) => t != "0",
        PyValue::Float(f) => *f != 0.0,
        PyValue::Str(s) => !s.is_empty(),
        PyValue::List(x) | PyValue::Tuple(x) => !x.is_empty(),
        PyValue::Dict(x) => !x.is_empty(),
        _ => true,
    }
}

/// The digest's encoding of one value: its type and its value, so two
/// rows encode alike exactly when `repr` spells them alike.
fn encode(h: &mut Sha256, c: &Cell) {
    match c {
        Cell::Null => h.update(b"N"),
        Cell::Int(i) => {
            h.update(b"I");
            h.update(i.to_be_bytes());
        }
        Cell::Real(f) => {
            h.update(b"F");
            h.update(f.to_bits().to_be_bytes());
        }
        Cell::Text(t) => {
            h.update(b"T");
            h.update((t.len() as u64).to_be_bytes());
            for cp in t {
                h.update(cp.to_be_bytes());
            }
        }
        Cell::Blob(b) => {
            h.update(b"B");
            h.update((b.len() as u64).to_be_bytes());
            h.update(b);
        }
    }
}

impl<S: MembershipStore> Run<S> {
    /// `_Run(store, identity, now=, write_token=, strict=)` over a model
    /// already built: the stamp is `now()` in UTC, read once.
    pub fn new(
        model: Membership<S>,
        identity: MachineIdentity,
        now: Now,
        write_token: bool,
        strict: bool,
    ) -> Result2<Self, S::Error> {
        let stamp = match now().to_utc() {
            Some(Ok(dt)) => cps(&dt.isoformat_utc()),
            Some(Err(DateError::OverflowError)) => return raise("OverflowError"),
            Some(Err(DateError::ValueError)) => return raise("ValueError"),
            None => return Err(not_ported("a naive now is local time")),
        };
        Ok(Run {
            machine: identity.id.clone(),
            identity,
            now,
            write_token,
            strict,
            model,
            stamp,
            decided: OrderedMap::default(),
            live: OrderedMap::default(),
            left: None,
            away: None,
            live_complete: false,
            remint: Vec::new(),
            rootless: Vec::new(),
            questions: Vec::new(),
            homes_by_rule: OrderedMap::default(),
            homed: OrderedMap::default(),
            per_root: OrderedMap::default(),
            resolved_cwd: OrderedMap::default(),
            finer: OrderedMap::default(),
            passed_over: OrderedMap::default(),
            probed: OrderedMap::default(),
        })
    }

    /// The reference's construction: `mb.Membership(store, identity.id,
    /// now=now)` with the liveness given, no token writer and no session.
    pub fn open(
        store: S,
        identity: MachineIdentity,
        now: Now,
        liveness: LivenessSeam,
        write_token: bool,
        strict: bool,
    ) -> Result2<Self, S::Error> {
        let shared = Rc::clone(&now);
        let options = Options {
            liveness,
            token_writer: None,
            now: Box::new(move || shared()),
            session: None,
        };
        let model = Membership::new(store, identity.id.clone(), options);
        Run::new(model, identity, now, write_token, strict)
    }

    /// `_put(kind, row)`: the store's own write, with no session.
    pub fn put(&mut self, kind: &str, row: &PyValue) -> Result2<(), S::Error> {
        let store = self.model.store();
        store
            .put_membership(&cps(kind), row, None)
            .map_err(Error::Store)?;
        if kind == "project" {
            // The model reads the projects once; this write is not its own.
            self.model.forget_projects();
        }
        Ok(())
    }

    /// `_event(kind, **payload)`: the payload as given, in keyword order.
    pub fn event(&self, kind: &str, payload: Vec<(&str, PyValue)>) -> Result2<(), S::Error> {
        let dict = PyValue::Dict(
            payload
                .into_iter()
                .map(|(k, v)| (PyValue::str(k), v))
                .collect(),
        );
        let store = self.model.store();
        store
            .record_membership(&cps(kind), &dict, None)
            .map_err(Error::Store)?;
        Ok(())
    }

    /// `_canon(project)`: the merges followed, or `project` where that is
    /// None or empty.
    pub fn canon(&mut self, project: &[u32]) -> Result2<PyStr, S::Error> {
        Ok(match self.model.canonical(Some(project))? {
            Some(c) if !c.is_empty() => c,
            _ => project.to_vec(),
        })
    }

    /// `_name(project)`: the canonical project's name, `project` itself
    /// where a KeyError is raised on the way.
    pub fn name(&mut self, project: &[u32]) -> Result2<PyStr, S::Error> {
        if project == cps(GLOBAL).as_slice() {
            return Ok(cps(GLOBAL));
        }
        let found = self
            .canon(project)
            .and_then(|id| self.model.project(&id).map(|p| p.name));
        match found {
            Err(Error::Raised(r)) if r.class == "KeyError" => Ok(project.to_vec()),
            other => other,
        }
    }

    /// `_home(rec, project, checkout, rule)`: one `home` row stamped with
    /// the run's stamp, then the counters.
    pub fn home(
        &mut self,
        rec: &Record,
        project: &[u32],
        checkout: Option<&[u32]>,
        rule: &[u32],
    ) -> Result2<(), S::Error> {
        let mut full = cps(RULE_PREFIX);
        full.extend_from_slice(rule);
        let row = PyValue::Dict(vec![
            (PyValue::str("record_id"), PyValue::Str(rec.id.clone())),
            (PyValue::str("kind"), PyValue::Str(rec.kind.clone())),
            (PyValue::str("project"), PyValue::Str(project.to_vec())),
            (
                PyValue::str("checkout"),
                checkout.map_or(PyValue::None, |k| PyValue::Str(k.to_vec())),
            ),
            (PyValue::str("rule"), PyValue::Str(full.clone())),
            (PyValue::str("decided"), PyValue::Str(self.stamp.clone())),
        ]);
        self.put("home", &row)?;
        bump(&mut self.homes_by_rule, &full)?;
        bump(&mut self.homed, &rec.table)
    }

    /// `_prior()`: `dict(_decisions())`, the last decision for a path kept
    /// in the place of the first.
    pub fn prior(&self) -> Result2<OrderedMap<PyStr, PyValue>, S::Error>
    where
        S: MembershipLog,
    {
        let mut out = OrderedMap::default();
        for (path, d) in self.decisions()? {
            out.insert(path, d);
        }
        Ok(out)
    }

    /// `_decisions()`: every decision this machine's earlier runs recorded,
    /// with its normalized path, the oldest first.
    pub fn decisions(&self) -> Result2<Vec<(PyStr, PyValue)>, S::Error>
    where
        S: MembershipLog,
    {
        let mut out = Vec::new();
        let machine = PyValue::Str(self.machine.clone());
        log_each(self.model.store(), Some(&[MIGRATED]), None, |row| {
            let payload = match json::loads(&cps(&row.payload)) {
                Ok(v) => v,
                Err(PyError::RecursionError) => return raise("RecursionError"),
                Err(_) => return Ok(ControlFlow::Continue(())),
            };
            if !matches!(payload, PyValue::Dict(_)) || payload.get("machine") != Some(&machine) {
                return Ok(ControlFlow::Continue(()));
            }
            match payload.get("roots") {
                Some(PyValue::List(items)) => {
                    for d in items {
                        if let Some(PyValue::Str(path)) = d.get("path") {
                            out.push((norm(path), d.clone()));
                        }
                    }
                }
                Some(v @ (PyValue::Int(_) | PyValue::Float(_) | PyValue::Bool(true))) => {
                    if truthy(v) {
                        return raise("TypeError");
                    }
                }
                _ => {}
            }
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(out)
    }

    /// `_known_view(path)`: the first checkout `_seen_at(path)` yields.
    pub fn known_view(&mut self, path: &[u32]) -> Result2<Option<Checkout>, S::Error> {
        for kid in self.views_at(path)? {
            let seen = self.model.checkout(&kid)?;
            if seen.kind != cps(UNRESOLVED) {
                return Ok(Some(seen));
            }
        }
        Ok(None)
    }

    /// The checkouts of this machine's views at `path`, greatest `(seen_order,
    /// checkout)` first: what `_seen_at(path)` reads one by one, passing over
    /// an unresolved one.
    pub(super) fn views_at(&mut self, path: &[u32]) -> Result2<Vec<PyStr>, S::Error> {
        let mut orders: Vec<(String, PyStr)> = Vec::new();
        for v in self.model.read("checkout_views", &self.view_query(path))? {
            let seen = match &py_int(column(&v, "seen_order")?).map_err(py)? {
                PyValue::Int(digits) => digits.clone(),
                _ => unreachable!("int() answers an int"),
            };
            orders.push((seen, str_of(column(&v, "checkout")?)?));
        }
        orders.sort_by(|(s, k), (t, l)| int_cmp(t, s).then_with(|| l.cmp(k)));
        Ok(orders.into_iter().map(|(_, k)| k).collect())
    }

    /// The least `seen_order` of this machine's views at `path`, None where
    /// it has none.
    pub(super) fn least_order_at(&mut self, path: &[u32]) -> Result2<Option<i64>, S::Error> {
        let mut least: Option<i64> = None;
        for v in self.model.read("checkout_views", &self.view_query(path))? {
            let PyValue::Int(digits) = &py_int(column(&v, "seen_order")?).map_err(py)? else {
                unreachable!("int() answers an int");
            };
            let order: i64 = digits
                .parse()
                .map_err(|_| not_ported("an int past 64 bits"))?;
            least = Some(least.map_or(order, |l| l.min(order)));
        }
        Ok(least)
    }

    fn view_query(&self, path: &[u32]) -> Query {
        Query {
            where_: Some(vec![
                (cps("machine"), PyValue::Str(self.machine.clone())),
                (cps("path"), PyValue::Str(norm(path))),
            ]),
            ..Query::default()
        }
    }

    /// `_remotes()`: each project's remote keys, by canonical project.
    pub fn remotes(&mut self) -> Result2<OrderedMap<PyStr, BTreeSet<PyStr>>, S::Error> {
        let mut out: OrderedMap<PyStr, BTreeSet<PyStr>> = OrderedMap::default();
        for row in self.model.read("project_remotes", &Query::default())? {
            let project = self.canon(&str_of(column(&row, "project")?)?)?;
            let key = str_of(column(&row, "remote_key")?)?;
            out.get_or_insert_default(project).insert(key);
        }
        Ok(out)
    }

    /// `_root_report(root)`.
    pub fn root_report(&mut self, root: &[u32]) -> Result2<RootDecision, S::Error> {
        let Some(d) = self.decided.get(&root.to_vec()).cloned() else {
            return key_error(root);
        };
        let n = self.per_root.get_or_insert_default(root.to_vec()).clone();
        let mut rule = cps(RULE_PREFIX);
        rule.extend_from_slice(&d.rule);
        Ok(RootDecision {
            path: root.to_vec(),
            state: d.state,
            project: self.canon(&d.project)?,
            project_name: self.name(&d.project)?,
            checkout: d.checkout,
            rule,
            memories: tally(&n, "memories"),
            episodes: tally(&n, "episodes"),
            tombstones: tally(&n, "tombstones"),
            recorded: d.recorded,
            held: d.held.iter().map(|(k, v)| (k.clone(), *v)).collect(),
        })
    }
}

impl<S: MembershipStore + RunReads> Run<S> {
    fn each(
        &self,
        sql: &str,
        params: &[Cell],
        mut each: impl FnMut(Vec<Cell>) -> Result<(), Raised>,
    ) -> Result2<(), S::Error> {
        self.model
            .store()
            .each_row(sql, params, &mut each)
            .map_err(Error::Raised)
    }

    /// `_count(table)`: the witnesses as the model reads them, every other
    /// table by `COUNT(*)`.
    pub fn count(&mut self, table: &str) -> Result2<i64, S::Error> {
        if table == "project_witnesses" {
            return count(self.model.witness_commits(None)?.len() as i128);
        }
        let mut n = None;
        self.each(&format!("SELECT COUNT(*) FROM {table}"), &[], |row| {
            n.get_or_insert(row.into_iter().next());
            Ok(())
        })?;
        match n.flatten() {
            Some(Cell::Int(i)) => Ok(i),
            _ => Err(not_ported("a count that is not an int")),
        }
    }

    /// `_last_seq()`: `MAX(seq)`, 0 for an empty log.
    pub fn last_seq(&self) -> Result2<i64, S::Error> {
        let mut n = Cell::Null;
        self.each("SELECT MAX(seq) FROM log", &[], |row| {
            n = row.into_iter().next().unwrap_or(Cell::Null);
            Ok(())
        })?;
        match n {
            Cell::Null => Ok(0),
            Cell::Int(i) => Ok(i),
            _ => Err(not_ported("a seq that is not an int")),
        }
    }

    /// `_digest(table)`: equal for two reads exactly when every row is the
    /// same by type and value, in rowid order. Its hex is not the
    /// reference's; it never leaves the run.
    pub fn digest(&self, table: &str) -> Result2<String, S::Error> {
        let mut h = Sha256::new();
        self.each(
            &format!("SELECT * FROM {table} ORDER BY rowid"),
            &[],
            |row| {
                h.update(b"R");
                h.update((row.len() as u64).to_be_bytes());
                row.iter().for_each(|c| encode(&mut h, c));
                Ok(())
            },
        )?;
        Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
    }

    /// `_unhomed()`: every record of the three tables without a home row,
    /// in rowid order, with the commits its own row recorded.
    pub fn unhomed(&self) -> Result2<Vec<Record>, S::Error> {
        let mut out = Vec::new();
        for (table, kind) in RECORD_TABLES {
            let columns = if kind == "memory" {
                "id, origin_json, created, updated, verified_head, verified_commits_json"
            } else {
                "id, origin_json, created, created, NULL, NULL"
            };
            let sql = format!(
                "SELECT {columns} FROM {table} t WHERE NOT EXISTS \
                 (SELECT 1 FROM homes h WHERE h.record_id = t.id) ORDER BY rowid"
            );
            self.each(&sql, &[], |row| {
                let mut rec = Record::new(
                    row[0].py_str(),
                    cps(kind),
                    cps(table),
                    origin_of(&row[1])?,
                    row[2].py_str(),
                    row[3].py_str(),
                );
                rec.strong.extend(shas_of(&row[4]));
                rec.weak.extend(listed(&row[5])?);
                out.push(rec);
                Ok(())
            })?;
        }
        Ok(out)
    }

    /// `_evidence(records)`: each memory's commits its verifications rows
    /// and the log's `verify` rows recorded, added to its sets.
    pub fn evidence(&self, records: &mut [Record]) -> Result2<(), S::Error> {
        let mut mine: HashMap<PyStr, usize> = HashMap::new();
        for (i, r) in records.iter().enumerate() {
            if r.kind == cps("memory") {
                mine.insert(r.id.clone(), i);
            }
        }
        if mine.is_empty() {
            return Ok(());
        }
        for sql in [
            "SELECT memory_id, verified_head, verified_commits_json FROM verifications",
            "SELECT json_extract(payload, '$.id'), json_extract(payload, \
             '$.verified_head'), json_extract(payload, '$.verified_commits') \
             FROM log WHERE kind = 'verify'",
        ] {
            self.each(sql, &[], |row| {
                if let Some(&i) = mine.get(&row[0].py_str()) {
                    records[i].strong.extend(shas_of(&row[1]));
                    records[i].weak.extend(listed(&row[2])?);
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    /// `_moves()`: each change of a memory's root between its consecutive
    /// `memory_put` rows, counted by `(from, to)` in the order first met.
    pub fn moves(&self) -> Result2<OrderedMap<(PyStr, PyStr), i64>, S::Error> {
        let mut roots: OrderedMap<PyStr, Vec<Option<PyStr>>> = OrderedMap::default();
        self.each(
            "SELECT json_extract(payload, '$.memory.id'), json_extract(payload, \
             '$.memory.origin.worktree_root') FROM log WHERE kind = 'memory_put' \
             ORDER BY seq",
            &[],
            |row| {
                if let Cell::Text(id) = &row[0] {
                    let root = row[1].text().filter(|r| !r.is_empty()).map(|r| norm(r));
                    roots.get_or_insert_default(id.clone()).push(root);
                }
                Ok(())
            },
        )?;
        let mut moves: OrderedMap<(PyStr, PyStr), i64> = OrderedMap::default();
        for (_, seq) in roots.iter() {
            for pair in seq.windows(2) {
                if let (Some(a), Some(b)) = (&pair[0], &pair[1]) {
                    if !a.is_empty() && !b.is_empty() && a != b {
                        *moves.get_or_insert_default((a.clone(), b.clone())) += 1;
                    }
                }
            }
        }
        Ok(moves)
    }

    /// `_totals(before, counts, seq)`: what the run added since `counts`
    /// and `seq` were read, and the records rewritten since `before`.
    pub fn totals(
        &mut self,
        before: &OrderedMap<PyStr, String>,
        counts: &Counter,
        seq: i64,
    ) -> Result2<MigrationTotals, S::Error> {
        let mut changed: HashMap<&'static str, HashSet<PyStr>> = HashMap::new();
        let mut params = vec![Cell::Int(seq)];
        params.extend(RECORD_KINDS.iter().map(|k| Cell::Text(cps(k))));
        self.each(
            "SELECT kind, COALESCE(json_extract(payload, '$.memory.id'), \
             json_extract(payload, '$.tombstone.id'), json_extract(payload, \
             '$.episode.id'), json_extract(payload, '$.id')) FROM log WHERE seq > ? \
             AND kind IN (?,?,?,?,?,?)",
            &params,
            |row| {
                let kind = row[0].py_str();
                let head = kind
                    .iter()
                    .rposition(|&c| c == u32::from(b'_'))
                    .map_or(&kind[..], |i| &kind[..i]);
                let table = match crate::unicode::to_string(head).as_deref() {
                    Some("memory") => "memories",
                    Some("tombstone") => "tombstones",
                    _ => "episodes",
                };
                changed.entry(table).or_default().insert(row[1].py_str());
                Ok(())
            },
        )?;
        let mut rewritten = [0i64; 3];
        for (i, (table, _)) in RECORD_TABLES.iter().enumerate() {
            let now = self.digest(table)?;
            let Some(was) = before.get(&cps(table)) else {
                return key_error(&cps(table));
            };
            let ids = changed.get(table).map_or(0, HashSet::len);
            rewritten[i] = if now == *was {
                0
            } else {
                count(ids.max(1) as i128)?
            };
        }
        let grown = |run: &mut Self, table: &str, key: &str| -> Result2<i64, S::Error> {
            let now = run.count(table)?;
            let Some(&was) = counts.get(&cps(key)) else {
                return key_error(&cps(key));
            };
            count(i128::from(now) - i128::from(was))
        };
        Ok(MigrationTotals {
            projects: grown(self, "projects", "projects")?,
            checkouts: grown(self, "checkouts", "checkouts")?,
            views: grown(self, "checkout_views", "checkout_views")?,
            memory_homes: tally(&self.homed, "memories"),
            tombstone_homes: tally(&self.homed, "tombstones"),
            episode_homes: tally(&self.homed, "episodes"),
            witnesses: grown(self, "project_witnesses", "project_witnesses")?,
            proposals: grown(self, "proposals", "proposals")?,
            log_rows: count(i128::from(self.last_seq()?) - i128::from(seq))?,
            memories_rewritten: rewritten[0],
            tombstones_rewritten: rewritten[1],
            episodes_rewritten: rewritten[2],
        })
    }
}

/// The pure parts the POSIX-only fixture tests reach only through a
/// store: here they run on every target.
#[cfg(test)]
mod tests {
    use super::{encode, int_cmp, Cell};
    use sha2::{Digest, Sha256};
    use std::cmp::Ordering;

    #[test]
    fn ints_order_as_python_ints() {
        let order = ["-50", "-7", "-5", "-1", "0", "3", "9", "10", "99"];
        for (i, a) in order.iter().enumerate() {
            for (j, b) in order.iter().enumerate() {
                assert_eq!(int_cmp(a, b), i.cmp(&j), "{a} against {b}");
            }
        }
        assert_eq!(
            int_cmp("-9223372036854775808", "9223372036854775807"),
            Ordering::Less
        );
    }

    #[test]
    fn a_value_is_hashed_with_its_type() {
        let hash = |c: &Cell| {
            let mut h = Sha256::new();
            encode(&mut h, c);
            h.finalize()
        };
        let one = 1.0f64.to_bits().cast_signed();
        assert_ne!(hash(&Cell::Int(one)), hash(&Cell::Real(1.0)));
        assert_ne!(hash(&Cell::Text(vec![0x31])), hash(&Cell::Blob(vec![0x31])));
        assert_ne!(hash(&Cell::Real(0.0)), hash(&Cell::Real(-0.0)));
        assert_eq!(hash(&Cell::Int(one)), hash(&Cell::Int(one)));
    }
}
