//! The read access a verified, signed document genesis grants when this node
//! registers the document for the first time. The host's opt-in through the
//! document projection chooses only that initial reader; a signing local
//! provider registers every signed protected genesis that names an owner
//! under its verified signer. A genesis that states it has no owner registers
//! nobody. The model is `proofs/tla/GenesisReadAccess.tla` with
//! `proofs/lean/EnrollmentGenesis.lean`.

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
            let mut data = immutable_field(&field)?;
            let address: String = ciborium::from_reader(&mut data).ok()?;
            receiver
                .filter(|receiver| receiver.as_str() == address)
                .cloned()
        }
    }
}

/// The reader a creator grants for its own genesis when its provider cannot
/// join the create's transaction. Receivers share that provider and cannot
/// grant themselves, so the creator stages what the addressed node would
/// have granted itself (`creator_matches_addressed_receiver` in
/// `proofs/lean/EnrollmentGenesis.lean`). `address` returns the created
/// document's addressed field only when the collection holds it immutable;
/// an address that is not a DID (the wildcard included) names nobody
/// (`isDid` in the same Lean file).
pub fn creator_reader<'value, F>(access: Option<GenesisReadAccess>, address: F) -> Option<Did>
where
    F: ReadGenesisField<'value, str>,
{
    match access? {
        GenesisReadAccess::Public => Some(Did::wildcard()),
        GenesisReadAccess::AddressedBy(field) => Did::new(address(&field)?).ok(),
    }
}

/// Register a signed genesis's author as owner and, only when this is the
/// document's first registration here, grant the initial `reader`. A genesis
/// that arrives again finds the document registered and grants nothing, so a
/// revocation by the owner stands.
pub async fn register_signed_genesis(
    acp: &dyn acp::DocumentACP,
    signer: &Did,
    policy_id: &str,
    resource: &str,
    doc_id: &str,
    reader: Option<&Did>,
) -> crate::Result<()> {
    let initial_reader = match reader {
        Some(reader)
            if !acp
                .is_doc_registered(policy_id, resource, doc_id)
                .await
                .map_err(crate::Error::DocumentAcp)? =>
        {
            Some(reader)
        }
        _ => None,
    };
    // Only a provider that registers in the merge's transaction, the local
    // engine, registers here; it ignores derived relationships.
    acp.register_doc_object(signer, policy_id, resource, doc_id, &[])
        .await
        .map_err(crate::Error::DocumentAcp)?;
    if let Some(reader) = initial_reader {
        acp.add_actor_relationship(
            signer,
            reader,
            policy_id,
            resource,
            doc_id,
            GENESIS_READER_RELATION,
            &[],
        )
        .await
        .map_err(crate::Error::DocumentAcp)?;
    }
    Ok(())
}
