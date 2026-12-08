//! Block signature verification, gated by the caller's read access.
//!
//! Every entry point checks document ACP as `caller_identity`, honouring
//! the DAC bypass of the request it serves (`RequestContext::dac_bypass`).

use std::sync::Arc;

use defra_core::RequestContext;
use storage::corekv::Store;

use crate::database::DB;
use crate::txn::DbTxn;

/// [`verified_block_signer_did_as`] in [`RequestContext::ambient`].
pub async fn verified_block_signer_did<S>(
    database: &Arc<DB<S>>,
    document_acp: &dyn acp::DocumentACP,
    cid_str: &str,
    caller_identity: &acp::Identity,
) -> crate::Result<String>
where
    S: Store,
{
    verified_block_signer_did_as(
        &RequestContext::ambient(),
        database,
        document_acp,
        cid_str,
        caller_identity,
    )
    .await
}

/// Verify a block's embedded signature and return the signer's DID.
///
/// The public key and algorithm are read from the signed block's signature
/// header. The DID is returned only after the signature has been verified over
/// the canonical DAG-CBOR block bytes.
pub async fn verified_block_signer_did_as<S>(
    context: &RequestContext,
    database: &Arc<DB<S>>,
    document_acp: &dyn acp::DocumentACP,
    cid_str: &str,
    caller_identity: &acp::Identity,
) -> crate::Result<String>
where
    S: Store,
{
    let txn = database
        .new_txn(true)
        .await
        .map_err(|e| format!("failed to create transaction: {}", e))?;

    Ok(verified_block_signer_did_with_txn(
        database,
        document_acp,
        &txn,
        cid_str,
        caller_identity,
        context.dac_bypass(),
    )
    .await?)
}

/// [`authorized_signed_block_bytes_as`] in [`RequestContext::ambient`].
pub async fn authorized_signed_block_bytes<S>(
    database: &Arc<DB<S>>,
    document_acp: &dyn acp::DocumentACP,
    cid_str: &str,
    caller_identity: &acp::Identity,
) -> crate::Result<(Vec<u8>, Vec<u8>)>
where
    S: Store,
{
    authorized_signed_block_bytes_as(
        &RequestContext::ambient(),
        database,
        document_acp,
        cid_str,
        caller_identity,
    )
    .await
}

/// Load one authorized signed block and its detached signature block as
/// canonical DAG-CBOR bytes. Remote clients use this to verify CID integrity
/// and authorship locally instead of trusting a server-side yes/no verdict.
pub async fn authorized_signed_block_bytes_as<S>(
    context: &RequestContext,
    database: &Arc<DB<S>>,
    document_acp: &dyn acp::DocumentACP,
    cid_str: &str,
    caller_identity: &acp::Identity,
) -> crate::Result<(Vec<u8>, Vec<u8>)>
where
    S: Store,
{
    let txn = database
        .new_txn(true)
        .await
        .map_err(|e| format!("failed to create transaction: {}", e))?;
    authorized_signed_block_bytes_in_txn_as(
        context,
        database,
        document_acp,
        &txn,
        cid_str,
        caller_identity,
    )
    .await
}

/// [`authorized_signed_block_bytes_as`] at `txn`'s view: a block the
/// transaction wrote and has not committed is found, with the same checks.
pub async fn authorized_signed_block_bytes_in_txn_as<S>(
    context: &RequestContext,
    database: &Arc<DB<S>>,
    document_acp: &dyn acp::DocumentACP,
    txn: &DbTxn<S>,
    cid_str: &str,
    caller_identity: &acp::Identity,
) -> crate::Result<(Vec<u8>, Vec<u8>)>
where
    S: Store,
{
    check_signature_access(context, database, txn).await?;
    let (_, _, block_bytes, signature_bytes) = load_authorized_block_signature(
        database,
        document_acp,
        txn,
        cid_str,
        caller_identity,
        context.dac_bypass(),
    )
    .await?;
    Ok((block_bytes, signature_bytes))
}

/// Go's `VerifySignature` node check: the caller `context` names needs the
/// `verify-signature` node permission, read at `txn`, before any block is.
async fn check_signature_access<S>(
    context: &RequestContext,
    database: &DB<S>,
    txn: &DbTxn<S>,
) -> crate::Result<()>
where
    S: Store,
{
    let systemstore = txn
        .systemstore()
        .map_err(|e| format!("failed to get systemstore: {}", e))?;
    database
        .check_node_access_in_txn(
            context,
            systemstore.sibling(storage::namespace::Namespace::Acpstore),
            acp::nac::NodePermission::SignatureVerify,
        )
        .await
}

/// [`verified_block_signer_did_in_txn_as`] in [`RequestContext::ambient`].
pub async fn verified_block_signer_did_in_txn<S>(
    database: &Arc<DB<S>>,
    document_acp: &dyn acp::DocumentACP,
    txn: &DbTxn<S>,
    cid_str: &str,
    caller_identity: &acp::Identity,
) -> crate::Result<String>
where
    S: Store,
{
    verified_block_signer_did_in_txn_as(
        &RequestContext::ambient(),
        database,
        document_acp,
        txn,
        cid_str,
        caller_identity,
    )
    .await
}

/// Verify a block visible inside an active transaction and return its signer DID.
pub async fn verified_block_signer_did_in_txn_as<S>(
    context: &RequestContext,
    database: &Arc<DB<S>>,
    document_acp: &dyn acp::DocumentACP,
    txn: &DbTxn<S>,
    cid_str: &str,
    caller_identity: &acp::Identity,
) -> crate::Result<String>
where
    S: Store,
{
    Ok(verified_block_signer_did_with_txn(
        database,
        document_acp,
        txn,
        cid_str,
        caller_identity,
        context.dac_bypass(),
    )
    .await?)
}

pub(crate) async fn verified_block_signer_did_with_txn<S>(
    database: &Arc<DB<S>>,
    document_acp: &dyn acp::DocumentACP,
    txn: &DbTxn<S>,
    cid_str: &str,
    caller_identity: &acp::Identity,
    dac_bypass: bool,
) -> Result<String, String>
where
    S: Store,
{
    let (block, signature, _, _) = load_authorized_block_signature(
        database,
        document_acp,
        txn,
        cid_str,
        caller_identity,
        dac_bypass,
    )
    .await?;
    verified_signature_signer_did(&block, &signature).map_err(|error| error.to_string())
}

pub fn verified_signature_signer_did(
    block: &defra_core::block::Block,
    signature: &defra_core::block::Signature,
) -> crate::Result<String> {
    let signature_identity = std::str::from_utf8(&signature.header.identity)
        .map_err(|e| format!("signature identity is not valid UTF-8: {}", e))?;
    let key_type = match signature.header.sig_type {
        defra_core::block::SignatureType::ES256K => crypto::KeyType::Secp256k1,
        defra_core::block::SignatureType::ES256 => crypto::KeyType::Secp256r1,
        defra_core::block::SignatureType::EdDSA => crypto::KeyType::Ed25519,
        defra_core::block::SignatureType::BLSAugV1 => crypto::KeyType::Bls12381,
        defra_core::block::SignatureType::MlDsa65 => crypto::KeyType::MlDsa65,
    };
    let public_key = crypto::public_key_from_string(key_type, signature_identity)
        .map_err(|e| format!("invalid signature identity: {}", e))?;

    verify_signature_bytes(block, signature, public_key.as_ref())?;
    Ok(public_key
        .did()
        .map_err(|e| format!("failed to derive signer DID: {}", e))?)
}

/// [`verify_block_signature_as`] in [`RequestContext::ambient`].
pub async fn verify_block_signature<S>(
    database: &Arc<DB<S>>,
    document_acp: &dyn acp::DocumentACP,
    cid_str: &str,
    public_key_hex: &str,
    key_type: crypto::KeyType,
    caller_identity: &acp::Identity,
) -> crate::Result<()>
where
    S: Store,
{
    verify_block_signature_as(
        &RequestContext::ambient(),
        database,
        document_acp,
        cid_str,
        public_key_hex,
        key_type,
        caller_identity,
    )
    .await
}

/// Verify the signature of a block.
///
/// Loads a block from the blockstore by CID, checks that it has a signature,
/// loads the signature block, and verifies the signature using the provided
/// public key.
///
/// Also checks document-level ACP permission (Read) if the block has a delta
/// with collection_version_id.
pub async fn verify_block_signature_as<S>(
    context: &RequestContext,
    database: &Arc<DB<S>>,
    document_acp: &dyn acp::DocumentACP,
    cid_str: &str,
    public_key_hex: &str,
    key_type: crypto::KeyType,
    caller_identity: &acp::Identity,
) -> crate::Result<()>
where
    S: Store,
{
    let txn = database
        .new_txn(true)
        .await
        .map_err(|e| format!("failed to create transaction: {}", e))?;

    verify_block_signature_with_txn(
        context,
        database,
        document_acp,
        &txn,
        cid_str,
        public_key_hex,
        key_type,
        caller_identity,
    )
    .await
}

/// [`verify_block_signature_in_txn_as`] in [`RequestContext::ambient`].
pub async fn verify_block_signature_in_txn<S>(
    database: &Arc<DB<S>>,
    document_acp: &dyn acp::DocumentACP,
    txn: &DbTxn<S>,
    cid_str: &str,
    public_key_hex: &str,
    key_type: crypto::KeyType,
    caller_identity: &acp::Identity,
) -> crate::Result<()>
where
    S: Store,
{
    verify_block_signature_in_txn_as(
        &RequestContext::ambient(),
        database,
        document_acp,
        txn,
        cid_str,
        public_key_hex,
        key_type,
        caller_identity,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn verify_block_signature_in_txn_as<S>(
    context: &RequestContext,
    database: &Arc<DB<S>>,
    document_acp: &dyn acp::DocumentACP,
    txn: &DbTxn<S>,
    cid_str: &str,
    public_key_hex: &str,
    key_type: crypto::KeyType,
    caller_identity: &acp::Identity,
) -> crate::Result<()>
where
    S: Store,
{
    verify_block_signature_with_txn(
        context,
        database,
        document_acp,
        txn,
        cid_str,
        public_key_hex,
        key_type,
        caller_identity,
    )
    .await
}

/// Verify at one view: NAC, the block read and document ACP all decide at
/// `txn`. NAC goes first, as in Go's `VerifySignature`.
#[allow(clippy::too_many_arguments)]
async fn verify_block_signature_with_txn<S>(
    context: &RequestContext,
    database: &Arc<DB<S>>,
    document_acp: &dyn acp::DocumentACP,
    txn: &DbTxn<S>,
    cid_str: &str,
    public_key_hex: &str,
    key_type: crypto::KeyType,
    caller_identity: &acp::Identity,
) -> crate::Result<()>
where
    S: Store,
{
    check_signature_access(context, database, txn).await?;
    let pub_key = crypto::public_key_from_string(key_type, public_key_hex)
        .map_err(|e| format!("invalid public key: {}", e))?;
    let dac_bypass = context.dac_bypass();

    let (block, signature, _, _) = load_authorized_block_signature(
        database,
        document_acp,
        txn,
        cid_str,
        caller_identity,
        dac_bypass,
    )
    .await?;

    let sig_identity = std::str::from_utf8(&signature.header.identity)
        .map_err(|e| format!("signature identity is not valid UTF-8: {}", e))?;
    if sig_identity != public_key_hex {
        return Err("signature was created by a different key".to_owned().into());
    }

    Ok(verify_signature_bytes(
        &block,
        &signature,
        pub_key.as_ref(),
    )?)
}

async fn load_authorized_block_signature<S>(
    database: &Arc<DB<S>>,
    document_acp: &dyn acp::DocumentACP,
    txn: &DbTxn<S>,
    cid_str: &str,
    caller_identity: &acp::Identity,
    dac_bypass: bool,
) -> Result<
    (
        defra_core::block::Block,
        defra_core::block::Signature,
        Vec<u8>,
        Vec<u8>,
    ),
    String,
>
where
    S: Store,
{
    let blockstore = txn
        .blockstore()
        .map_err(|e| format!("failed to get blockstore: {}", e))?;
    let systemstore = txn
        .systemstore()
        .map_err(|e| format!("failed to get systemstore: {}", e))?;
    let parsed_cid: cid::Cid = cid_str.parse().map_err(|e| format!("invalid CID: {}", e))?;
    let block_bytes = blockstore
        .get(&parsed_cid.to_bytes())
        .await
        .map_err(|e| format!("failed to load block: {}", e))?
        // Go's blockstore words a missing block as `ipld: could not find <cid>`.
        .ok_or_else(|| format!("ipld: could not find {}", cid_str))?;
    blockstore::verify_block_cid(&parsed_cid, &block_bytes)
        .map_err(|e| format!("block CID verification failed: {}", e))?;

    let block = defra_core::block::Block::from_dag_cbor(&block_bytes)
        .map_err(|e| format!("failed to decode block: {}", e))?;
    let sig_cid = block.signature.ok_or("block has no signature")?;
    let sig_bytes = blockstore
        .get(&sig_cid.to_bytes())
        .await
        .map_err(|e| format!("failed to load signature block: {}", e))?
        .ok_or_else(|| format!("signature block not found: {}", sig_cid))?;
    blockstore::verify_block_cid(&sig_cid, &sig_bytes)
        .map_err(|e| format!("signature block CID verification failed: {}", e))?;
    let signature = defra_core::block::Signature::from_dag_cbor(&sig_bytes)
        .map_err(|e| format!("failed to decode signature block: {}", e))?;

    // Check document/collection-level ACP permission (Read) if the block has
    // collection metadata. The collection resolves at `txn`'s view first, as
    // Go's `GetCollections` does at the caller's: a protected collection the
    // transaction created is in neither the process cache nor the stored
    // versions until it commits, and a block whose collection is unknown here
    // is served without a check.
    if let Some(collection_version_id) = block.delta.collection_version_id() {
        let in_txn = crate::definition::loader::get_collection_by_version_id(
            &systemstore,
            collection_version_id,
        )
        .await
        .map_err(|e| format!("failed to get collection: {}", e))?;
        let collection = match in_txn {
            Some(collection) => Some(collection),
            None => database
                .get_collection_by_version_id_full(collection_version_id)
                .await
                .map_err(|e| format!("failed to get collection: {}", e))?
                .map(|collection| collection.schema().clone()),
        };
        if let Some(mut collection) = collection {
            // A `@chunk` collection has no policy. Its blocks are part of the parent's
            // history, so the parent's policy decides, even for a deleted parent.
            let mut owners_override = None;
            if collection.chunk_of.is_some() {
                let owners =
                    crate::docid::map::resolve_block_doc_ids(&systemstore, &parsed_cid, &block)
                        .await
                        .map_err(|e| format!("failed to resolve block owners: {}", e))?
                        .unwrap_or_default();
                let parents =
                    crate::chunk::access::history_parents(database, txn, &collection, &owners)
                        .await
                        .map_err(|e| format!("failed to resolve chunk parents: {}", e))?;
                if parents.is_empty() {
                    return Err("missing permission: the chunk's parent is not known here".into());
                }
                collection = crate::chunk::access::parent_collection(database, &collection)
                    .map_err(|e| format!("failed to get collection: {}", e))?
                    .ok_or_else(|| {
                        format!(
                            "missing permission: no parent collection chunks {}",
                            collection.name
                        )
                    })?
                    .schema()
                    .clone();
                owners_override = Some(parents);
            }
            let collection = &collection;
            let effective_policy = database
                .effective_policy_for_version(collection)
                .map_err(|e| format!("failed to get collection policy: {}", e))?;
            if let Some(policy) = &effective_policy {
                // Field blocks can be shared across documents, so allow if the
                // caller can read any owner. An ownerless document block is
                // denied; only non-document blocks use collection-level access.
                let owning_doc_ids = match owners_override {
                    Some(parents) => parents,
                    None => {
                        crate::docid::map::resolve_block_doc_ids(&systemstore, &parsed_cid, &block)
                            .await
                            .map_err(|e| format!("failed to resolve block owners: {}", e))?
                            .ok_or_else(|| "missing permission".to_string())?
                    }
                };

                // Decide at the view the block was read at. A remote provider
                // cannot join the transaction and stays at the network edge.
                let bound = document_acp
                    .bind_transaction(systemstore.sibling(storage::namespace::Namespace::Acpstore));
                let checker = acp::read_access::DirectChecker {
                    acp: bound.as_deref().unwrap_or(document_acp),
                    identity: caller_identity,
                };

                let candidates = if owning_doc_ids.is_empty() {
                    vec![String::new()]
                } else {
                    owning_doc_ids
                };

                // The NAC `bypass-dac` privilege reads every block, the first
                // check of the read rule on every path.
                let mut has_permission = caller_identity.is_authenticated() && dac_bypass;
                if !has_permission {
                    for doc_id in &candidates {
                        if acp::read_access::check_doc_read_access(
                            &checker,
                            &policy.id,
                            &policy.resource_name,
                            &collection.collection_id,
                            collection.is_branchable,
                            doc_id,
                        )
                        .await
                        .map_err(|e| format!("ACP check failed: {}", e))?
                        {
                            has_permission = true;
                            break;
                        }
                    }
                }

                if !has_permission {
                    return Err("missing permission".to_string());
                }
            }
        }
    }

    Ok((block, signature, block_bytes.to_vec(), sig_bytes.to_vec()))
}

fn verify_signature_bytes(
    block: &defra_core::block::Block,
    signature: &defra_core::block::Signature,
    public_key: &dyn crypto::PublicKey,
) -> Result<(), String> {
    let mut block_to_verify = block.clone();
    block_to_verify.signature = None;
    let signed_bytes = block_to_verify
        .to_dag_cbor()
        .map_err(|e| format!("failed to serialize block for verification: {}", e))?;

    if signature.header.sig_type == defra_core::block::SignatureType::BLSAugV1
        && public_key.key_type() != crypto::KeyType::Bls12381
    {
        return Err("augmented BLS requires a BLS public key".into());
    }
    let valid = public_key
        .verify(&signed_bytes, &signature.value)
        .map_err(|e| format!("signature verification error: {e}"))?;

    if !valid {
        return Err("signature verification failed".to_string());
    }

    Ok(())
}
