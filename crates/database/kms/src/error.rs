//! Error types for the KMS.

use thiserror::Error;

#[derive(Debug, Clone, Error)]
#[non_exhaustive]
pub enum Error {
    /// Returned when a requested DEK cannot be found in any local KeyStore or
    /// via any KeyTransport.
    #[error("key unavailable")]
    KeyUnavailable,

    /// A peer request lacks the hybrid encryption key.
    #[error("ML-KEM-768 key required")]
    HybridKeyRequired,

    /// A peer key envelope value of another version or shape than the
    /// version 2 X-Wing envelope, the version 1 format included.
    #[error("X-Wing key envelope version 2 required")]
    UnsupportedEnvelope,

    /// An AccessPolicy denied the release. `reason` carries a human-readable
    /// explanation suitable for debug logs (not for end users).
    #[error("access denied: {reason}")]
    AccessDenied {
        reason: String,
        #[source]
        source: Option<std::sync::Arc<acp::Error>>,
    },

    #[error("internal invariant violated: acp backend: {0}")]
    AcpBackend(#[source] std::sync::Arc<acp::Error>),

    /// No KeyTransport is configured, so remote fetch is impossible.
    #[error("no transport configured")]
    NoTransport,

    /// A wire message (request or reply) failed to decode.
    #[error("wire decode failed: {0}")]
    WireDecode(String),

    /// A wire message (request or reply) failed to encode.
    #[error("wire encode failed: {0}")]
    WireEncode(String),

    /// A cryptographic operation (wrap, unwrap, sign, verify) failed.
    #[error("crypto failure: {0}")]
    Crypto(String),

    /// A KeyStore backend (memory, keyring, enclave, threshold) failed.
    #[error("storage failure: {0}")]
    Storage(String),

    /// An operation is not supported by the current KMS configuration
    /// (e.g. threshold reshare on a memory store).
    #[error("unsupported operation: {0}")]
    Unsupported(&'static str),

    /// An internal invariant was violated. Indicates a bug in the KMS itself.
    #[error("internal invariant violated: {0}")]
    Internal(String),

    /// A request to peers ended without an answer: its deadline passed, the
    /// network runtime stopped, or it failed in a way no retry fixes.
    #[error("key request to peers failed: {0}")]
    Remote(String),
}

impl From<acp::Error> for Error {
    fn from(source: acp::Error) -> Self {
        crate::nac_dac_policy::classify_acp_error(source)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_renders_each_variant() {
        assert_eq!(Error::KeyUnavailable.to_string(), "key unavailable");
        assert_eq!(
            Error::AccessDenied {
                reason: "no read grant".into(),
                source: None
            }
            .to_string(),
            "access denied: no read grant"
        );
    }
}

#[cfg(test)]
mod acp_causes {
    use super::Error;

    #[test]
    fn denial_classification_keeps_its_typed_cause_when_cloned() {
        let error = Error::from(acp::Error::PermissionDenied("read".into()));
        assert!(
            matches!(&error, Error::AccessDenied { source: Some(cause), .. }
            if matches!(cause.as_ref(), acp::Error::PermissionDenied(_)))
        );
        assert_eq!(error.to_string(), "access denied: permission denied: read");
        assert_eq!(
            std::error::Error::source(&error).unwrap().to_string(),
            "permission denied: read"
        );
        let cloned = error.clone();
        let (
            Error::AccessDenied {
                source: Some(first),
                ..
            },
            Error::AccessDenied {
                source: Some(second),
                ..
            },
        ) = (&error, &cloned)
        else {
            panic!("denial keeps its ACP cause");
        };
        assert!(std::sync::Arc::ptr_eq(first, second));
    }

    #[test]
    fn a_backend_failure_keeps_its_internal_context_and_typed_cause() {
        let error = Error::from(acp::Error::Storage("offline".into()));
        assert!(matches!(&error, Error::AcpBackend(cause)
            if matches!(cause.as_ref(), acp::Error::Storage(_))));
        assert_eq!(
            error.to_string(),
            "internal invariant violated: acp backend: storage error: offline"
        );
        assert_eq!(
            std::error::Error::source(&error).unwrap().to_string(),
            "storage error: offline"
        );
    }
}
