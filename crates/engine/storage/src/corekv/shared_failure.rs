use std::mem::Discriminant;

/// An original error with immutable comparison facts, shared through Arc.
#[derive(Debug, thiserror::Error)]
#[error("{source}")]
pub struct SharedFailure<Cause, Facts>
where
    Cause: std::error::Error + 'static,
    Facts: std::fmt::Debug,
{
    #[source]
    source: Cause,
    facts: Facts,
}

impl<Cause, Facts> SharedFailure<Cause, Facts>
where
    Cause: std::error::Error + 'static,
    Facts: std::fmt::Debug,
{
    pub(crate) fn new(source: Cause, facts: Facts) -> Self {
        Self { source, facts }
    }

    pub fn cause(&self) -> &Cause {
        &self.source
    }
}

impl<Cause, Facts> PartialEq for SharedFailure<Cause, Facts>
where
    Cause: std::error::Error + 'static,
    Facts: std::fmt::Debug + PartialEq,
{
    fn eq(&self, other: &Self) -> bool {
        self.facts == other.facts
    }
}

impl<Cause, Facts> Eq for SharedFailure<Cause, Facts>
where
    Cause: std::error::Error + 'static,
    Facts: std::fmt::Debug + Eq,
{
}

pub type CidFailure =
    SharedFailure<cid::Error, (Discriminant<cid::Error>, Option<super::IoFailure>)>;
pub type RetryPayloadFailure =
    SharedFailure<defra_core::Error, (Discriminant<defra_core::Error>, String)>;
/// A store backup operation's failure; two are equal when their texts are.
#[cfg(not(target_arch = "wasm32"))]
pub type StoreBackupFailure = SharedFailure<crate::backends::regolith::StoreBackupError, String>;
/// A piece store refusal shared with its typed cause, equal by its kind and text.
pub type PieceFailure = SharedFailure<
    crate::stores::piece_store::PieceError,
    (Discriminant<crate::stores::piece_store::PieceError>, String),
>;
/// A value range read refusal shared with its typed cause, equal by its kind and text.
pub type RangeFailure = SharedFailure<
    crate::stores::piece_range::RangeError,
    (Discriminant<crate::stores::piece_range::RangeError>, String),
>;

#[cfg(test)]
mod tests {
    use crate::corekv::Error;

    #[test]
    fn cloned_cid_failures_keep_the_same_typed_cause() {
        let failure = Error::from(cid::Error::ParsingError);
        let cloned = failure.clone();
        assert_eq!(failure, cloned);
        let (Error::Cid(left), Error::Cid(right)) = (failure, cloned) else {
            panic!("CID parsing failures keep their typed cause")
        };
        assert!(std::ptr::eq(left.cause(), right.cause()));
        assert!(matches!(left.cause(), cid::Error::ParsingError));
    }

    #[test]
    fn cid_io_equality_uses_the_frozen_kind_and_message() {
        let make = |kind, message| Error::from(cid::Error::Io(std::io::Error::new(kind, message)));
        let first = make(std::io::ErrorKind::UnexpectedEof, "truncated CID");
        assert_eq!(
            first,
            make(std::io::ErrorKind::UnexpectedEof, "truncated CID")
        );
        assert_ne!(
            first,
            make(std::io::ErrorKind::InvalidData, "truncated CID")
        );
        assert_ne!(first, make(std::io::ErrorKind::UnexpectedEof, "other CID"));
    }
    #[test]
    fn malformed_public_merge_keys_return_the_storage_error() {
        let error = crate::keys::blockstore::ToMergeIndexKey::from_bytes(b"x").unwrap_err();
        assert_eq!(error.to_string(), "Failed to parse multihash");
        let Error::Cid(cause) = error else {
            panic!("the storage crate owns key decode failures")
        };
        assert!(matches!(cause.cause(), cid::Error::ParsingError));
    }
}
