//! The stand-ins `capture_batch::store`'s tests run over: the store of
//! `tests/contract/gen_capture_batch_store.py` (`_Store`) and its
//! patched clock, ULIDs and token bytes.

#![allow(dead_code)]

use bettermemory_core::capture_batch::store::{
    CaptureEffects, CaptureRows, CaptureStore, Guard, StoreError,
};
use bettermemory_core::capture_batch::TOKEN_BYTES;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::json;
use bettermemory_core::log::LogRow;
use bettermemory_core::pyvalue::{PyError, PyStr, PyValue};
use bettermemory_core::unicode::cps;

/// The capture kinds (`log.CAPTURE_KINDS`).
pub const KINDS: [&str; 5] = [
    "capture_open",
    "capture_member",
    "capture_close",
    "capture_undo",
    "capture_relations",
];

/// The generator's `ROW_TS`.
pub const ROW_TS: &str = "2026-11-15T10:05:00.000Z";

pub fn log_row(seq: i64, ts: &str, session: Option<&str>, kind: &str, payload: &str) -> LogRow {
    LogRow {
        seq,
        ts: ts.to_string(),
        session: session.map(str::to_string),
        kind: kind.to_string(),
        payload: payload.to_string(),
        prev_mac: String::new(),
        mac: String::new(),
    }
}

/// `_Store`: rows in seq order, events, and what was written and asked.
#[derive(Default)]
pub struct FakeStore {
    pub rows: Vec<LogRow>,
    pub events: Vec<PyValue>,
    pub written: Vec<LogRow>,
    pub since: Vec<String>,
    /// How many `capture_rows` calls were made.
    pub reads: usize,
}

impl FakeStore {
    pub fn new(rows: Vec<LogRow>) -> Self {
        FakeStore {
            rows,
            ..FakeStore::default()
        }
    }
}

impl CaptureRows for FakeStore {
    fn capture_rows(&mut self, kinds: &[&str]) -> Result<Vec<LogRow>, StoreError> {
        self.reads += 1;
        Ok(self
            .rows
            .iter()
            .filter(|r| KINDS.contains(&r.kind.as_str()) && kinds.contains(&r.kind.as_str()))
            .cloned()
            .collect())
    }
}

impl CaptureStore for FakeStore {
    fn record_capture(
        &mut self,
        kind: &str,
        payload: PyValue,
        session: Option<&[u32]>,
        ts: Option<&str>,
        guard: Option<&mut Guard<'_>>,
    ) -> Result<LogRow, StoreError> {
        assert!(KINDS.contains(&kind), "{kind} is not a capture kind");
        if let Some(guard) = guard {
            guard(self)?;
        }
        let seq = self.rows.last().map_or(0, |r| r.seq) + 1;
        let text = json::canonical_payload(&payload)?;
        let session = session.map(|s| bettermemory_core::unicode::to_string(s).expect("UTF-8"));
        let row = LogRow {
            seq,
            ts: ts.unwrap_or(ROW_TS).to_string(),
            session,
            kind: kind.to_string(),
            payload: text,
            prev_mac: String::new(),
            mac: String::new(),
        };
        self.rows.push(row.clone());
        self.written.push(row.clone());
        Ok(row)
    }

    fn events_since(&mut self, since: &DateTime) -> Result<Vec<PyValue>, StoreError> {
        self.since.push(since.isoformat());
        Ok(self.events.clone())
    }

    fn as_rows(&mut self) -> &mut dyn CaptureRows {
        self
    }
}

/// The patched `utcnow`, `generate_ulid` and `secrets.token_bytes`, with
/// their draws counted and listed in the order they came, and a local zone
/// at a fixed offset.
pub struct FakeFx {
    pub clock: DateTime,
    pub draws: [usize; 3],
    /// Every draw in order: "utcnow", "generate_ulid", "token_bytes".
    pub order: Vec<&'static str>,
    pub local_offset_us: i64,
}

impl FakeFx {
    pub fn new(clock: DateTime, local_offset_seconds: i64) -> Self {
        FakeFx {
            clock,
            draws: [0; 3],
            order: Vec::new(),
            local_offset_us: local_offset_seconds * 1_000_000,
        }
    }
}

impl CaptureEffects for FakeFx {
    fn utcnow(&mut self) -> DateTime {
        self.draws[0] += 1;
        self.order.push("utcnow");
        self.clock
    }

    fn generate_ulid(&mut self) -> PyStr {
        self.draws[1] += 1;
        self.order.push("generate_ulid");
        cps(&format!("01KCAPTURE{:016}", self.draws[1]))
    }

    fn token_bytes(&mut self) -> [u8; TOKEN_BYTES] {
        self.draws[2] += 1;
        self.order.push("token_bytes");
        [0x11 * self.draws[2] as u8; TOKEN_BYTES]
    }

    /// The fixed zone, as CPython on POSIX reads it: `ValueError` for a
    /// wall time on 0001-01-01 or 9999-12-31 (its probes a day either
    /// side leave the years 1 to 9999), an answer on every day between,
    /// `OverflowError` for a UTC time past the calendar.
    fn local_to_utc(&mut self, naive: &DateTime) -> Result<DateTime, StoreError> {
        let first_day = naive.year == 1 && naive.month == 1 && naive.day == 1;
        let last_day = naive.year == 9999 && naive.month == 12 && naive.day == 31;
        if first_day || last_day {
            return Err(PyError::ValueError.into());
        }
        let aware = DateTime {
            offset_us: Some(self.local_offset_us),
            ..*naive
        };
        match aware.to_utc() {
            Some(Ok(utc)) => Ok(utc),
            _ => Err(PyError::OverflowError.into()),
        }
    }
}
