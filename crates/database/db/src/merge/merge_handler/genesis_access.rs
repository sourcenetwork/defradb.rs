//! The read access a verified, signed document genesis grants when this node
//! registers the document for the first time. The host opts a collection in
//! through the document projection's genesis access hook; the model is
//! `proofs/tla/GenesisReadAccess.tla` with `proofs/lean/EnrollmentGenesis.lean`.

use datastore::multistore::GenesisReadAccess;
use identity::Did;

/// Reads the immutable genesis field identified by its name.
pub trait ReadGenesisField<'value, Value>: FnOnce(&str) -> Option<&'value Value>
where
    Value: ?Sized + 'value,
{
}

impl<'value, Value, Callback> ReadGenesisField<'value, Value> for Callback
where
    Value: ?Sized + 'value,
    Callback: FnOnce(&str) -> Option<&'value Value> + ?Sized,
{
}

/// The relation an initial reader is granted.
pub const GENESIS_READER_RELATION: &str = "reader";

/// The reader a genesis asks for, before the first-registration guard.
/// `immutable_field` returns a field's encoded value only when the genesis
/// holds it as immutable; `receiver` is this node's DID. An address that is
/// absent, mutable or not a CBOR string names nobody.
pub fn genesis_reader<'value, F>(
    access: Option<GenesisReadAccess>,
    immutable_field: F,
    receiver: Option<&Did>,
) -> Option<Did>
where
    F: ReadGenesisField<'value, [u8]>,
{
    match access? {
        GenesisReadAccess::Public => Some(Did::wildcard()),
        GenesisReadAccess::AddressedBy(field) => {
            let address: String = ciborium::from_reader(immutable_field(field)?).ok()?;
            receiver
                .filter(|receiver| receiver.as_str() == address)
                .cloned()
        }
    }
}
