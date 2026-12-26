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
        let mut left = usize::MAX;
        if let Some(prior) = prior {
            query::limits::debit_result_payload(&mut left, prior).map_err(|_| Self::exceeded())?;
        }
        self.0 += usize::MAX - left;
        query::limits::debit_result_payload(&mut self.0, next).map_err(|_| Self::exceeded())
    }

    /// Charge one hash map entry and the values it owns.
    pub fn entry<T>(&mut self, values: &[Value]) -> PgWireResult<()> {
        self.debit(BUCKETS * (size_of::<T>() + 1))?;
        values.iter().try_for_each(|value| self.value(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[mantra_macros::req_test("defra.postgres.aggregate.having.memory")]
    fn a_kept_extreme_pays_for_its_whole_value() {
        let large = json!({"k": "x".repeat(100_000)});
        assert!(Budget(4096).replace(None, &large).is_err());
        // Replacing it gives back exactly what it held.
        let mut budget = Budget(200_000);
        budget.replace(None, &large).unwrap();
        assert!(budget.0 < 100_000);
        budget.replace(Some(&large), &1.into()).unwrap();
        let mut plain = Budget(200_000);
        plain.replace(None, &1.into()).unwrap();
        assert_eq!(budget.0, plain.0);
    }
}
