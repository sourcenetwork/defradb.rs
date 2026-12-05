use async_trait::async_trait;
use query::access_hooks::{WriteRequest, WriteValidator};
use query::error::QueryError;
use query::mapper::MutationType;
use serde_json::Value;
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct TruncateValidator {
    accept: bool,
    expected_filters: Vec<Value>,
    next_filter: AtomicUsize,
}

impl TruncateValidator {
    pub fn new(accept: bool, expected_filters: &[Value]) -> Self {
        Self {
            accept,
            expected_filters: expected_filters.to_vec(),
            next_filter: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl WriteValidator for TruncateValidator {
    async fn validate_write(&self, request: &WriteRequest<'_>) -> query::Result<()> {
        if request.kind != MutationType::Truncate {
            return Ok(());
        }
        assert!(!workers::on_worker());
        assert!(request.doc_ids.is_empty());
        assert!(request.create_input.is_empty());
        assert!(request.update_input.is_empty());
        assert!(request.update_ops.is_empty());
        assert_eq!(request.collection.name, "Notes");
        if !self.expected_filters.is_empty() {
            let index = self.next_filter.fetch_add(1, Ordering::Relaxed);
            let actual = request.truncate_filter.map_or(Value::Null, |filter| {
                Value::Object(filter.conditions().clone())
            });
            if self.expected_filters.get(index) != Some(&actual) {
                return Err(QueryError::execution(format!(
                    "unexpected truncate filter at call {index}: {actual}"
                )));
            }
        }
        if self.accept {
            Ok(())
        } else {
            Err(QueryError::execution("truncate refused by application"))
        }
    }
}
