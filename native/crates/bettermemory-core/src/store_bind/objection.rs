//! [`StoreReads`] as `ObjectionStore` and as `ShowStore`.

use super::errors::{self, family, BindError};
use super::StoreReads;
use crate::datetime::DateTime;
use crate::handlers::show::{ShowLinks, ShowStore};
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Memory;
use crate::response_objections::{
    AdmissionError, Admit, Edge, LinkMap, ObjectionStore, ReadError as Family,
};
use crate::response_trust::Row;
use crate::store::index_reads::{links_for_many, RawLinkMap};
use crate::store::record_reads::{self, ReadError};
use crate::store::{event_reads, reads, SqlValue};
use crate::unicode;

/// The class an `ObjectionStore` read answers where this build declines.
const DECLINED: &str = "native:not_ported";

/// What `records_linking_to` raises: its own read, or the admit filter's.
enum Linking {
    Read(ReadError),
    Admit(AdmissionError),
}

impl From<ReadError> for Linking {
    fn from(e: ReadError) -> Linking {
        Linking::Read(e)
    }
}

impl From<AdmissionError> for Linking {
    fn from(e: AdmissionError) -> Linking {
        Linking::Admit(e)
    }
}

/// A stored link value as the reference's tuple holds it, where a
/// [`PyValue`] holds it: a BLOB (`bytes`) is not.
fn py(v: SqlValue) -> Option<PyValue> {
    match v {
        SqlValue::Null => Some(PyValue::None),
        SqlValue::Integer(i) => Some(PyValue::Int(i.to_string())),
        SqlValue::Real(f) => Some(PyValue::Float(f)),
        SqlValue::Text(t) => Some(PyValue::Str(unicode::cps(&t))),
        SqlValue::Blob(_) => None,
    }
}

fn text(v: SqlValue) -> Option<PyStr> {
    match v {
        SqlValue::Text(t) => Some(unicode::cps(&t)),
        _ => None,
    }
}

/// A link row as the objections read it: type and other id texts, the
/// note a text or None.
fn edge((kind, other, note): (SqlValue, SqlValue, SqlValue)) -> Option<Edge> {
    let note = match note {
        SqlValue::Null => None,
        v => Some(text(v)?),
    };
    Some((text(kind)?, text(other)?, note))
}

fn event_row(event: &PyValue) -> Option<Row> {
    match event {
        PyValue::Dict(items) => Some(items.clone()),
        _ => None,
    }
}

impl StoreReads<'_, '_> {
    /// A bound error by its family; a decline is kept for
    /// [`StoreReads::take_declined`].
    fn objection(&mut self, e: BindError) -> Family {
        match e {
            BindError::Raised { class, .. } => family(&class),
            BindError::NotPorted(what) => self.decline(what),
        }
    }

    fn decline(&mut self, what: String) -> Family {
        self.declined.get_or_insert(what);
        Family::Other(DECLINED.to_owned())
    }

    fn links(&self, ids: &[PyStr]) -> Result<RawLinkMap, BindError> {
        links_for_many(self.conn, ids).map_err(|e| errors::record(e, self.conn, None))
    }

    fn load(&self, id: &[u32]) -> Result<Memory, BindError> {
        record_reads::load_one(self.conn, id).map_err(|e| errors::record(e, self.conn, Some(id)))
    }
}

impl ObjectionStore for StoreReads<'_, '_> {
    fn links_for_many(&mut self, ids: &[PyStr]) -> Result<LinkMap, Family> {
        let map = self.links(ids).map_err(|e| self.objection(e))?;
        let mut out = LinkMap::with_capacity(map.len());
        for (id, (outbound, inbound)) in map {
            let outbound: Option<Vec<Edge>> = outbound.into_iter().map(edge).collect();
            let inbound: Option<Vec<Edge>> = inbound.into_iter().map(edge).collect();
            match outbound.zip(inbound) {
                Some(rows) => out.push((id, rows)),
                None => return Err(self.decline("a link value that is not text".to_owned())),
            }
        }
        Ok(out)
    }

    fn load_one(&mut self, id: &[u32]) -> Result<Memory, Family> {
        self.load(id).map_err(|e| self.objection(e))
    }

    fn records_linking_to(
        &mut self,
        ids: &[PyStr],
        admit: Option<Admit<'_>>,
    ) -> Result<Vec<Memory>, Family> {
        match record_reads::records_linking_to::<AdmissionError, Linking>(self.conn, ids, admit) {
            Ok(found) => Ok(found),
            Err(Linking::Admit(AdmissionError(class))) => Err(family(&class)),
            Err(Linking::Read(e)) => {
                let e = errors::record(e, self.conn, None);
                Err(self.objection(e))
            }
        }
    }

    fn scopes_for(&mut self, ids: &[PyStr]) -> Result<Vec<(PyStr, Vec<PyStr>)>, Family> {
        let texts: Option<Vec<String>> = ids.iter().map(|id| unicode::to_string(id)).collect();
        let Some(texts) = texts else {
            return Err(family("UnicodeEncodeError"));
        };
        match reads::scopes_for(self.conn, &texts) {
            Ok(found) => Ok(found
                .into_iter()
                .map(|(id, scopes)| (unicode::cps(&id), scopes))
                .collect()),
            Err(e) => Err(self.objection(errors::scopes(e))),
        }
    }

    fn open_conflict_pairs(&mut self) -> Result<Vec<(PyStr, PyStr, PyStr)>, Family> {
        let read = crate::use_reads::open_conflict_pairs(self.conn);
        let pairs = read.map_err(|e| self.objection(errors::event(e)))?;
        Ok(pairs
            .into_iter()
            .map(|(a, b, pair)| (unicode::cps(&a), unicode::cps(&b), unicode::cps(&pair)))
            .collect())
    }

    fn negative_uses(&mut self, since: &DateTime) -> Result<Vec<Row>, Family> {
        let read = self.uses.negative_uses(self.conn, since, self.local_offset);
        let events = read.map_err(|e| self.objection(errors::event(e)))?;
        match events.iter().map(|e| event_row(e)).collect() {
            Some(rows) => Ok(rows),
            None => Err(self.decline("an event that is not a dict".to_owned())),
        }
    }

    fn events_of_kinds(
        &mut self,
        kinds: &[&str],
        since: &DateTime,
        naming: Option<&[PyStr]>,
    ) -> Result<Vec<Row>, Family> {
        let kinds: Vec<PyStr> = kinds.iter().map(|k| unicode::cps(k)).collect();
        let read =
            event_reads::events_of_kinds(self.conn, &kinds, since, naming, self.local_offset);
        if let Some(e) = read.error {
            return Err(self.objection(errors::event(e)));
        }
        match read.items.iter().map(event_row).collect() {
            Some(rows) => Ok(rows),
            None => Err(self.decline("an event that is not a dict".to_owned())),
        }
    }
}

impl ShowStore for StoreReads<'_, '_> {
    type Error = BindError;

    fn load_one(&mut self, id: &[u32]) -> Result<Memory, BindError> {
        self.load(id)
    }

    fn links_with_status(&mut self, id: &str) -> Result<ShowLinks, BindError> {
        let ids = [unicode::cps(id)];
        let map = self.links(&ids)?;
        let rows = map.into_iter().next().map(|(_, (_, inbound))| inbound);
        let mut inbound = Vec::new();
        for (kind, source, note) in rows.into_iter().flatten() {
            match (py(kind), py(source), py(note)) {
                (Some(k), Some(s), Some(n)) => inbound.push((k, s, n)),
                _ => {
                    return Err(BindError::NotPorted(
                        "a link value that is bytes".to_owned(),
                    ))
                }
            }
        }
        let trust = match self.trust {
            None => None,
            Some(reader) => reader
                .trust_rows(&[id])
                .map_err(errors::provenance)?
                .and_then(|rows| rows.into_iter().find(|(k, _)| k == id).map(|(_, row)| row)),
        };
        Ok(ShowLinks { inbound, trust })
    }

    fn can_verify(&mut self) -> bool {
        self.can_verify
    }
}
