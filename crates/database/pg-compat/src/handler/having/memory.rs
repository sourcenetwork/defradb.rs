//! The working memory one HAVING statement may hold.

use pgwire::error::{PgWireError, PgWireResult};
use serde_json::Value;

use super::super::pg_error;

// A hash map keeps spare buckets; charge four for each live entry, as joins do.
const BUCKETS: usize = 4;

/// What a statement may still retain, in bytes. Input pages borrow what is
/// left; groups, DISTINCT sets and result rows spend it.
pub(super) struct Budget(pub usize);

impl Budget {
    pub fn exceeded() -> PgWireError {
        pg_error("54000", "HAVING working memory limit exceeded".into())
    }

    pub fn debit(&mut self, bytes: usize) -> PgWireResult<()> {
        self.0 = self.0.checked_sub(bytes).ok_or_else(|| {
            tracing::warn!(
                remaining = self.0,
                requested = bytes,
                "HAVING working memory limit exceeded"
            );
            Self::exceeded()
        })?;
        Ok(())
    }

    /// Charge one retained value: its slot and what it owns.
    pub fn value(&mut self, value: &Value) -> PgWireResult<()> {
        self.debit(size_of::<Value>())?;
        query::limits::debit_result_payload(&mut self.0, value).map_err(|_| Self::exceeded())
    }

    /// Retain `next` in place of `prior`, giving back what `prior` held.
    pub fn replace(&mut self, prior: Option<&Value>, next: &Value) -> PgWireResult<()> {
        let held = prior.and_then(Value::as_str).map_or(0, str::len);
        self.0 += held;
        self.debit(next.as_str().map_or(0, str::len))
    }

    /// Charge one hash map entry and the values it owns.
    pub fn entry<T>(&mut self, values: &[Value]) -> PgWireResult<()> {
        self.debit(BUCKETS * (size_of::<T>() + 1))?;
        values.iter().try_for_each(|value| self.value(value))
    }
}
