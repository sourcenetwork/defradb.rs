//! A permission check's typed failure and stable comparison message.

use crate::HttpError;

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct PermissionFailure {
    #[source]
    source: HttpError,
    message: String,
}

impl PermissionFailure {
    pub fn cause(&self) -> &HttpError {
        &self.source
    }
}

impl From<HttpError> for PermissionFailure {
    fn from(source: HttpError) -> Self {
        Self {
            message: source.to_string(),
            source,
        }
    }
}

impl From<String> for PermissionFailure {
    fn from(message: String) -> Self {
        Self::from(HttpError::Operation(message))
    }
}

impl From<&str> for PermissionFailure {
    fn from(message: &str) -> Self {
        Self::from(message.to_owned())
    }
}

impl PartialEq for PermissionFailure {
    fn eq(&self, other: &Self) -> bool {
        // PermissionCheck previously compared its failure messages.
        self.message == other.message
    }
}

impl Eq for PermissionFailure {}

#[cfg(test)]
mod tests {
    use super::PermissionFailure;
    use crate::router::{NodePermission, PermissionCheck};
    use crate::HttpError;
    use std::sync::Arc;

    #[test]
    fn clones_keep_the_typed_cause_and_prior_message_equality() {
        let source = Arc::new(db::Error::DatabaseClosed);
        let message = source.to_string();
        let failure = PermissionFailure::from(HttpError::Database(Arc::clone(&source)));
        let cloned = failure.clone();
        assert!(
            matches!(cloned.cause(), HttpError::Database(cause) if Arc::ptr_eq(cause, &source))
        );
        assert_eq!(
            PermissionCheck::Failed(NodePermission::CollectionGet, failure),
            PermissionCheck::Failed(NodePermission::CollectionGet, message.into()),
        );
    }
}
