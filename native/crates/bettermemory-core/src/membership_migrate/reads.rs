//! The raw reads `_Run` makes on `store.conn` (`membership_migrate.py`
//! 675-686, 708-783, 1820-1826): the reference's SQL text run as it is,
//! each value handed over as Python's `sqlite3` hands it over.
//!
//! [`RunReads`] is the seam: [`MembershipBinding`] answers it over its
//! connection (inside the held transaction where one is open), and a test
//! double answers it from a script.

use rusqlite::types::{ToSqlOutput, Value, ValueRef};
use rusqlite::ToSql;

use crate::float_repr;
use crate::membership_lines::Raised;
use crate::pyvalue::PyStr;
use crate::store::caller::bytes_repr;
use crate::store::membership_binding::MembershipBinding;
use crate::store::upgrade::sqlite_class;
use crate::unicode::cps;

/// A SQLite value as `sqlite3` returns it: None, int, float, str or
/// bytes.
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Null,
    Int(i64),
    Real(f64),
    Text(PyStr),
    Blob(Vec<u8>),
}

impl Cell {
    /// `str(value)`: an int in decimal, a float as its repr, bytes as
    /// `b'...'`, NULL as `None`.
    pub fn py_str(&self) -> PyStr {
        match self {
            Cell::Null => cps("None"),
            Cell::Int(i) => cps(&i.to_string()),
            Cell::Real(f) => cps(&float_repr::repr(*f)),
            Cell::Text(t) => t.clone(),
            Cell::Blob(b) => cps(&bytes_repr(b)),
        }
    }

    /// The text, where the value is a `str`.
    pub fn text(&self) -> Option<&PyStr> {
        match self {
            Cell::Text(t) => Some(t),
            _ => None,
        }
    }
}

/// What a raw read raises: `sqlite3`'s class for SQLite's own failure,
/// and OperationalError for a text that is not UTF-8, at its row.
pub type Each<'a> = dyn FnMut(Vec<Cell>) -> Result<(), Raised> + 'a;

/// The connection `_Run` reads with `store.conn.execute(sql, params)`.
pub trait RunReads {
    /// Each row `sql` selects with `params` bound, handed to `each` in
    /// the order SQLite yields it; a row past one `each` raises at is not
    /// read.
    fn each_row(&self, sql: &str, params: &[Cell], each: &mut Each<'_>) -> Result<(), Raised>;
}

fn raised(class: &'static str) -> Raised {
    Raised {
        class,
        message: String::new(),
    }
}

fn cell(v: ValueRef<'_>) -> Result<Cell, Raised> {
    Ok(match v {
        ValueRef::Null => Cell::Null,
        ValueRef::Integer(i) => Cell::Int(i),
        ValueRef::Real(f) => Cell::Real(f),
        ValueRef::Text(b) => Cell::Text(cps(
            std::str::from_utf8(b).map_err(|_| raised("OperationalError"))?
        )),
        ValueRef::Blob(b) => Cell::Blob(b.to_vec()),
    })
}

impl ToSql for Cell {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::Owned(match self {
            Cell::Null => Value::Null,
            Cell::Int(i) => Value::Integer(*i),
            Cell::Real(f) => Value::Real(*f),
            Cell::Text(t) => Value::Text(
                crate::unicode::to_string(t)
                    .ok_or_else(|| rusqlite::Error::ToSqlConversionFailure("a surrogate".into()))?,
            ),
            Cell::Blob(b) => Value::Blob(b.clone()),
        }))
    }
}

fn sqlite(e: &rusqlite::Error) -> Raised {
    raised(sqlite_class(e))
}

impl RunReads for MembershipBinding {
    fn each_row(&self, sql: &str, params: &[Cell], each: &mut Each<'_>) -> Result<(), Raised> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare(sql).map_err(|e| sqlite(&e))?;
            let width = stmt.column_count();
            let mut rows = stmt
                .query(rusqlite::params_from_iter(params))
                .map_err(|e| sqlite(&e))?;
            while let Some(row) = rows.next().map_err(|e| sqlite(&e))? {
                let mut out = Vec::with_capacity(width);
                for i in 0..width {
                    out.push(cell(row.get_ref(i).map_err(|e| sqlite(&e))?)?);
                }
                each(out)?;
            }
            Ok(())
        })
    }
}
