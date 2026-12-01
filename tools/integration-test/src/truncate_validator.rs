use async_trait::async_trait;
use query::access_hooks::{WriteRequest, WriteValidator};
use query::mapper::MutationType;

pub struct TruncateValidator(pub bool);

#[async_trait]
impl WriteValidator for TruncateValidator {
    async fn validate_write(&self, request: &WriteRequest<'_>) -> Result<(), String> {
        if request.kind != MutationType::Truncate {
            return Ok(());
        }
        assert!(!workers::on_worker());
        assert!(request.doc_ids.is_empty());
        assert!(request.create_input.is_empty());
        assert!(request.update_input.is_empty());
        assert!(request.update_ops.is_empty());
        assert_eq!(request.collection.name, "Notes");
        if self.0 {
            Ok(())
        } else {
            Err("truncate refused by application".into())
        }
    }
}
