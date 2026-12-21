//! A typed cause shared by cloneable adapter errors.

use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct CapturedCause<Cause>
where
    Cause: std::error::Error + 'static,
{
    #[source]
    source: Arc<Cause>,
    message: String,
    case: std::mem::Discriminant<Cause>,
}

impl<Cause> CapturedCause<Cause>
where
    Cause: std::error::Error + 'static,
{
    #[cfg(any(test, feature = "pinc"))]
    pub(crate) fn new(source: Cause) -> Self {
        let message = source.to_string();
        Self {
            case: std::mem::discriminant(&source),
            source: Arc::new(source),
            message,
        }
    }

    pub fn cause(&self) -> &Cause {
        &self.source
    }
}

impl<Cause> Clone for CapturedCause<Cause>
where
    Cause: std::error::Error + 'static,
{
    fn clone(&self) -> Self {
        Self {
            source: Arc::clone(&self.source),
            message: self.message.clone(),
            case: self.case,
        }
    }
}

impl<Cause> PartialEq for CapturedCause<Cause>
where
    Cause: std::error::Error + 'static,
{
    fn eq(&self, other: &Self) -> bool {
        self.case == other.case && self.message == other.message
    }
}

impl<Cause> Eq for CapturedCause<Cause> where Cause: std::error::Error + 'static {}

#[cfg(test)]
mod tests {
    use super::CapturedCause;

    #[derive(Debug, thiserror::Error)]
    enum SampleCause {
        #[error("response timeout")]
        ResponseTimeout,
        #[error("connection closed")]
        ConnectionClosed,
    }

    #[test]
    fn cloning_retains_the_original_typed_cause() {
        let failure = CapturedCause::new(SampleCause::ResponseTimeout);
        let cloned = failure.clone();
        assert!(std::ptr::eq(failure.cause(), cloned.cause()));
        assert!(matches!(cloned.cause(), SampleCause::ResponseTimeout));
        assert_eq!(failure, cloned);
        assert_eq!(failure.to_string(), "response timeout");
        assert_ne!(failure, CapturedCause::new(SampleCause::ConnectionClosed));
    }
}
