use serde_json::Value;

use crate::error::{QueryError, Result};

/// Error code for a select that cannot retain its next result row.
pub const RESULT_MEMORY_EXCEEDED: &str = "RESULT_MEMORY_EXCEEDED";

fn debit(remaining: &mut usize, bytes: usize) -> Result<()> {
    *remaining = remaining
        .checked_sub(bytes)
        .ok_or(QueryError::ResultMemoryExceeded)?;
    Ok(())
}

/// Charge storage behind an inline JSON value. The container pays for the
/// value itself, including spare array slots and estimated map overhead.
pub fn debit_result_payload(remaining: &mut usize, value: &Value) -> Result<()> {
    match value {
        Value::String(s) => debit(remaining, s.capacity()),
        Value::Array(items) => {
            debit(remaining, items.capacity() * size_of::<Value>())?;
            items
                .iter()
                .try_for_each(|item| debit_result_payload(remaining, item))
        }
        Value::Object(fields) => {
            for (name, field) in fields {
                debit(
                    remaining,
                    name.capacity() + 4 * size_of::<(String, Value)>(),
                )?;
                debit_result_payload(remaining, field)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub(crate) struct ResultRows {
    rows: Vec<Value>,
    remaining: Option<usize>,
}

impl ResultRows {
    pub(crate) fn new(remaining: Option<usize>) -> Self {
        Self {
            rows: Vec::new(),
            remaining,
        }
    }

    pub(crate) fn push(&mut self, row: Value) -> Result<()> {
        if let Some(remaining) = &mut self.remaining {
            debit_result_payload(remaining, &row)?;
            let capacity = self.rows.capacity();
            if self.rows.len() == capacity {
                // Bound geometric growth before reserving, even if only one
                // more slot fits. Never let push grow a bounded vector.
                let slots = capacity.max(4).min(*remaining / size_of::<Value>());
                if slots == 0 {
                    return Err(QueryError::ResultMemoryExceeded);
                }
                self.rows
                    .try_reserve_exact(slots)
                    .map_err(|_| QueryError::ResultMemoryExceeded)?;
                debit(
                    remaining,
                    (self.rows.capacity() - capacity) * size_of::<Value>(),
                )?;
            }
        }
        self.rows.push(row);
        Ok(())
    }

    pub(crate) fn into_rows(self) -> Vec<Value> {
        self.rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_slot_fits_without_unbudgeted_growth() {
        let mut rows = ResultRows::new(Some(5 * size_of::<Value>()));
        for _ in 0..5 {
            rows.push(Value::Null).unwrap();
        }
        assert!(matches!(
            rows.push(Value::Null),
            Err(QueryError::ResultMemoryExceeded)
        ));
        assert_eq!(rows.into_rows().capacity(), 5);
    }
}
