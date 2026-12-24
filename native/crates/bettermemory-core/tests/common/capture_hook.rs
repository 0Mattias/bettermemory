//! The stand-ins `capture_hook`'s tests run over, as
//! `tests/contract/gen_capture_hook.py` builds them: `_Store` (the log
//! rows, `record_capture` with its guard, `batch()` taking back what its
//! body wrote when it raises), the patched clock, ULIDs and token bytes,
//! and the scripted `_origin_for` and `project_scopes_and_roots`.

use bettermemory_core::capture_batch::store::{
    CaptureEffects, CaptureRows, CaptureStore, Guard, StoreError,
};
use bettermemory_core::capture_batch::TOKEN_BYTES;
use bettermemory_core::capture_hook::{BatchedCaptures, StopReads};
use bettermemory_core::daemon_hooks::PyException;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::json;
use bettermemory_core::log::LogRow;
use bettermemory_core::pyvalue::{PyError, PyStr, PyValue};
use bettermemory_core::unicode::{cps, to_string};
use serde_json::Value;

/// `log.CAPTURE_KINDS`.
pub const KINDS: [&str; 5] = [
    "capture_open",
    "capture_member",
    "capture_close",
    "capture_undo",
    "capture_relations",
];

/// The generator's `ROW_TS` and `CLOCK`.
pub const ROW_TS: &str = "2026-11-15T10:05:00.000Z";
pub const CLOCK: &str = "2026-11-15T10:10:00+00:00";

pub fn clock() -> DateTime {
    DateTime::from_isoformat(&cps(CLOCK)).unwrap()
}

/// `_Store`.
#[derive(Default)]
pub struct Store {
    pub rows: Vec<LogRow>,
    pub written: Vec<LogRow>,
    pub batches: usize,
}

impl Store {
    /// The rows `[seq, ts, session, kind, payload]` of the fixture.
    pub fn of(log: &Value) -> Store {
        let rows = log
            .as_array()
            .unwrap()
            .iter()
            .map(|r| LogRow {
                seq: r[0].as_i64().unwrap(),
                ts: r[1].as_str().unwrap().to_owned(),
                session: r[2].as_str().map(str::to_owned),
                kind: r[3].as_str().unwrap().to_owned(),
                payload: r[4].as_str().unwrap().to_owned(),
                prev_mac: String::new(),
                mac: String::new(),
            })
            .collect();
        Store {
            rows,
            ..Store::default()
        }
    }

    /// The rows written, as the fixture spells them.
    pub fn written_json(&self, root: &str) -> Value {
        Value::Array(
            self.written
                .iter()
                .map(|r| {
                    serde_json::json!([
                        r.seq,
                        r.ts,
                        r.session,
                        r.kind,
                        r.payload.replace(root, "<root>")
                    ])
                })
                .collect(),
        )
    }
}

impl CaptureRows for Store {
    fn capture_rows(&mut self, kinds: &[&str]) -> Result<Vec<LogRow>, StoreError> {
        Ok(self
            .rows
            .iter()
            .filter(|r| KINDS.contains(&r.kind.as_str()) && kinds.contains(&r.kind.as_str()))
            .cloned()
            .collect())
    }
}

impl CaptureStore for Store {
    fn record_capture(
        &mut self,
        kind: &str,
        payload: PyValue,
        session: Option<&[u32]>,
        ts: Option<&str>,
        guard: Option<&mut Guard<'_>>,
    ) -> Result<LogRow, StoreError> {
        assert!(KINDS.contains(&kind));
        if let Some(guard) = guard {
            guard(self)?;
        }
        let seq = self.rows.last().map_or(0, |r| r.seq) + 1;
        let row = LogRow {
            seq,
            ts: ts.unwrap_or(ROW_TS).to_owned(),
            session: session.map(|s| to_string(s).unwrap()),
            kind: kind.to_owned(),
            payload: json::canonical_payload(&payload)?,
            prev_mac: String::new(),
            mac: String::new(),
        };
        self.rows.push(row.clone());
        self.written.push(row.clone());
        Ok(row)
    }

    fn events_since(&mut self, _: &DateTime) -> Result<Vec<PyValue>, StoreError> {
        Ok(Vec::new())
    }

    fn as_rows(&mut self) -> &mut dyn CaptureRows {
        self
    }
}

impl BatchedCaptures for Store {
    fn batch(
        &mut self,
        body: &mut dyn FnMut(&mut dyn CaptureStore) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        self.batches += 1;
        let (rows, written) = (self.rows.len(), self.written.len());
        let out = body(self);
        if out.is_err() {
            self.rows.truncate(rows);
            self.written.truncate(written);
        }
        out
    }

    fn as_store(&mut self) -> &mut dyn CaptureStore {
        self
    }
}

/// The patched `utcnow`, `generate_ulid` and `secrets.token_bytes`.
pub struct Fx {
    pub clock: DateTime,
    pub draws: [usize; 3],
}

impl Default for Fx {
    fn default() -> Self {
        Fx {
            clock: clock(),
            draws: [0; 3],
        }
    }
}

impl CaptureEffects for Fx {
    fn utcnow(&mut self) -> DateTime {
        self.draws[0] += 1;
        self.clock
    }
    fn generate_ulid(&mut self) -> PyStr {
        self.draws[1] += 1;
        cps(&format!("01KCAPTURE{:016}", self.draws[1]))
    }
    fn token_bytes(&mut self) -> [u8; TOKEN_BYTES] {
        self.draws[2] += 1;
        [0x11 * self.draws[2] as u8; TOKEN_BYTES]
    }
    fn local_to_utc(&mut self, _: &DateTime) -> Result<DateTime, StoreError> {
        Err(PyError::OverflowError.into())
    }
}

/// The scripted `_origin_for` and `project_scopes_and_roots`, with their
/// calls as the fixture lists them.
pub struct Reads {
    pub root: String,
    pub wt: Value,
    pub roots: Vec<(PyStr, PyStr)>,
    pub roots_raise: Option<String>,
    pub calls: Vec<Value>,
}

impl Reads {
    pub fn of(row: &Value, root: &str) -> Reads {
        let fill = |v: &Value| cps(&v.as_str().unwrap().replace("<root>", root));
        Reads {
            root: root.to_owned(),
            wt: row["wt"].clone(),
            roots: row["roots"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| (fill(&p[0]), fill(&p[1])))
                .collect(),
            roots_raise: row["roots_raise"].as_str().map(str::to_owned),
            calls: Vec::new(),
        }
    }
}

impl StopReads for Reads {
    fn worktree_root(&mut self, cwd: &[u32]) -> Result<Option<PyStr>, PyException> {
        let text = to_string(cwd).unwrap().replace(&self.root, "<root>");
        self.calls.push(serde_json::json!(["origin", text]));
        if let Some(class) = self.wt["raise"].as_str() {
            return Err(PyException {
                class: class.to_owned(),
                message: cps("x"),
            });
        }
        Ok(self.wt["root"]
            .as_str()
            .map(|r| cps(&r.replace("<root>", &self.root))))
    }

    fn project_roots(&mut self) -> Result<Vec<(PyStr, PyStr)>, PyException> {
        self.calls.push(serde_json::json!(["roots"]));
        if let Some(class) = &self.roots_raise {
            return Err(PyException {
                class: class.clone(),
                message: cps("'r'"),
            });
        }
        Ok(self.roots.clone())
    }
}

/// `_hex`'s segments as bytes.
pub fn segments(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    for seg in v.as_array().unwrap() {
        let piece = super::unhex(seg[0].as_str().unwrap());
        for _ in 0..seg[1].as_u64().unwrap() {
            out.extend_from_slice(&piece);
        }
    }
    out
}

static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A fresh empty folder, links resolved, removed on drop.
pub struct Scratch(pub std::path::PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn scratch(name: &str) -> Scratch {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "capture-hook-{}-{}-{name}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(std::fs::canonicalize(&dir).unwrap())
}

/// A JSON value of the fixture as the reference's value, `<root>` filled.
pub fn py(v: &Value, root: &str) -> PyValue {
    let text = v.to_string().replace("<root>", root);
    json::loads(&cps(&text)).unwrap()
}

/// What one `stop` row's `on_stop` answered, as the fixture spells it:
/// `[o, e, w, calls, draws]`, with the instruction's index into
/// `instructions`.
#[cfg(unix)]
pub fn run_stop(
    row: &Value,
    header: &Value,
    on_stop: impl FnOnce(
        &bettermemory_core::capture_hook::CaptureSettings,
        &mut Store,
        &mut bettermemory_core::capture_hook::Sides<'_>,
        &PyValue,
        Option<&DateTime>,
    ) -> Result<Option<bettermemory_core::daemon_hooks::StopStep>, PyException>,
) -> Value {
    use bettermemory_core::capture_hook::files::OnFs;
    use bettermemory_core::capture_hook::{CaptureSettings, Sides};
    use bettermemory_core::fsdata::StdFs;
    use bettermemory_core::owner_probe::probe;
    use bettermemory_core::verify_candidates::scan::UserHome;

    let dir = scratch("stop");
    let root = dir.0.to_str().unwrap().to_owned();
    std::fs::create_dir_all(dir.0.join("t")).unwrap();
    let t = &header["transcripts"][row["t"].as_u64().unwrap() as usize];
    std::fs::write(
        dir.0.join("t").join(row["tn"].as_str().unwrap()),
        segments(t),
    )
    .unwrap();
    let cfg = &row["cfg"];
    let settings = CaptureSettings {
        stop_checkpoint: cfg["stop_checkpoint"].as_bool().unwrap(),
        checkpoint_tokens: i128::from(cfg["checkpoint_tokens"].as_i64().unwrap()),
        daily_cap: i128::from(cfg["daily_cap"].as_i64().unwrap()),
    };
    let mut store = Store::of(&row["log"]);
    let mut fx = Fx::default();
    let mut reads = Reads::of(row, &root);
    let lookup = |_: &[u32]| UserHome::Unknown;
    let mut files = OnFs {
        fs: &StdFs,
        cwd: root.as_bytes(),
        home: None,
        lookup: &lookup,
    };
    let payload = py(&row["p"], &root);
    let now = row["now"]
        .as_str()
        .map(|n| DateTime::from_isoformat(&cps(n)).unwrap());
    let got = {
        let mut sides = Sides {
            fx: &mut fx,
            files: &mut files,
            reads: &mut reads,
            probe: &probe,
        };
        on_stop(&settings, &mut store, &mut sides, &payload, now.as_ref())
    };
    let instructions = header["instructions"].as_array().unwrap();
    let (o, e) = match got {
        Ok(None) => (Value::Null, Value::Null),
        Ok(Some(step)) => {
            let index = step.instruction.map(|i| {
                let text = to_string(&i).unwrap().replace(&root, "<root>");
                instructions
                    .iter()
                    .position(|x| x.as_str() == Some(&text))
                    .map_or(Value::String(text), |p| serde_json::json!(p))
            });
            (
                serde_json::json!([
                    to_string(&step.action).unwrap(),
                    to_string(&step.batch).unwrap(),
                    index
                ]),
                Value::Null,
            )
        }
        Err(e) => (Value::Null, serde_json::json!(e.class)),
    };
    let mut calls = reads.calls;
    calls.push(serde_json::json!(["batches", store.batches]));
    serde_json::json!([o, e, store.written_json(&root), calls, fx.draws])
}
