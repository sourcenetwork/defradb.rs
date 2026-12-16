//! Taking a policy bundle from a peer in, in one transaction: revisions
//! first, then version records, then operations, each kind once what it
//! follows is held. Nothing here is fetched; a record whose history is not
//! in the bundle or the store waits for a bundle that carries it.

use std::sync::Arc;

use acp::ZanzibarStore as _;
use cid::Cid;
use storage::corekv::Store;

use super::bundle::{PolicyBundle, ReceivedBundle};
use crate::access::dac::revision::{
    held_chain, holds_policy, policy_id, put_revision, PolicyRevision,
};
use crate::access::relationships::{
    bind_first_block, created_of, judge_again, keep_first_block, read_first_block, record,
    ActionBody, Created, OperationBlocks, Stores,
};
use crate::collection::identity::{held_versions, put_version, CollectionVersionRecord};
use crate::database::DB;
use crate::{Error, Result};

/// A record's CID and why it is refused.
type Rejection = (String, String);

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Take in `bundle`, sent by a peer: what it stored, what waits, and
    /// what it refused.
    pub async fn receive_policy_bundle(
        self: &Arc<Self>,
        bundle: PolicyBundle,
    ) -> Result<ReceivedBundle> {
        let requests = self.owed.requests.clone();
        let db = Arc::clone(self);
        self.transact_db(move |txn| {
            let (bundle, requests, db) = (bundle.clone(), requests.clone(), db.clone());
            Box::pin(async move {
                let systemstore = txn.systemstore()?;
                let blockstore = txn.blockstore()?;
                let policy = bundle.policy_id.as_str();
                let mut received = ReceivedBundle {
                    policy_arrived: !holds_policy(&systemstore, policy).await?,
                    ..ReceivedBundle::default()
                };
                take_revisions(&db, &txn, &bundle, &mut received).await?;
                received.policy_arrived &= holds_policy(&systemstore, policy).await?;
                take_versions(&db, &systemstore, &blockstore, &bundle, &mut received).await?;
                if !holds_policy(&systemstore, policy).await? {
                    return Ok(received);
                }
                let stores = Stores::of(&systemstore);
                if !received.revisions_stored.is_empty() || !received.versions_stored.is_empty() {
                    judge_again(&stores, policy)
                        .await
                        .map_err(|e| Error::Other(e.to_string()))?;
                    crate::access::documents::owed::owe_judgements(
                        &systemstore,
                        policy,
                        Some(&requests),
                    )
                    .await
                    .map_err(|e| Error::Other(e.to_string()))?;
                }
                take_first_blocks(&db, &stores, &bundle, &mut received).await?;
                let operations: Vec<OperationBlocks> =
                    bundle.operations.iter().cloned().map(Into::into).collect();
                let recorded = record(&stores, policy, &operations, None, Some(&requests))
                    .await
                    .map_err(|e| Error::Other(e.to_string()))?;
                for cid in &recorded.stored {
                    if let Some(object) = created_by(&stores, policy, cid).await? {
                        received.created.push(object);
                    }
                }
                received.operations_stored = recorded.stored;
                received.rejected.extend(recorded.rejected);
                Ok(received)
            })
        })
        .await
    }
}

/// Bind the documents whose bare first blocks came with their creates, so
/// those creates are judged against their creator. A block whose collection
/// the node does not hold, or that is not of this policy, binds nothing and
/// its create waits.
async fn take_first_blocks<S>(
    db: &DB<S>,
    stores: &Stores,
    bundle: &PolicyBundle,
    received: &mut ReceivedBundle,
) -> Result<()>
where
    S: Store + 'static,
{
    let policy = bundle.policy_id.as_str();
    let failed = |e: crate::access::relationships::RelationshipError| Error::Other(e.to_string());
    let node = db.node_did().map(|did| did.to_string());
    for first in &bundle.first_blocks {
        let (doc_id, signer, version) = match read_first_block(first, node.as_deref()) {
            Ok(read) => read,
            Err(reason) => {
                received.rejected.push(("<first block>".to_owned(), reason));
                continue;
            }
        };
        let Some(collection) = db.get_collection_by_version_id(&version)? else {
            continue;
        };
        if db.judged_policy(&collection).as_deref() != Some(policy) {
            continue;
        }
        if created_of(stores, policy, &doc_id)
            .await
            .map_err(failed)?
            .is_some()
        {
            continue;
        }
        bind_first_block(
            stores,
            policy,
            &doc_id,
            &signer,
            &Created {
                collection: collection.collection_id().to_owned(),
                links: None,
            },
        )
        .await
        .map_err(failed)?;
        keep_first_block(stores, policy, &doc_id, first)
            .await
            .map_err(failed)?;
    }
    Ok(())
}

/// The object `cid` creates, when it is a held create.
async fn created_by(stores: &Stores, policy_id: &str, cid: &Cid) -> Result<Option<String>> {
    let Some(bytes) = stores
        .systemstore
        .get_parts(format!("/acp/rel/{policy_id}/op/{cid}").as_bytes(), &[])
        .await
        .map_err(Error::from)?
    else {
        return Ok(None);
    };
    let held: crate::access::relationships::HeldOperation =
        serde_ipld_dagcbor::from_slice(&bytes).map_err(|e| Error::Serialization(e.to_string()))?;
    Ok(match held.action {
        ActionBody::Create(create) => Some(create.object),
        _ => None,
    })
}

/// Why a record signed by `signer` that names `owner` is refused, if it is:
/// only the owner signs its records; a node signing for a caller attests,
/// and peers do not take attestations.
fn attested(kind: &str, cid: &Cid, owner: &str, signer: &str) -> Option<String> {
    (owner != signer).then(|| {
        format!(
            "{kind} {cid} is refused: it names {owner} as its owner but is signed by {signer}, and a peer takes only records their owner signed"
        )
    })
}

async fn take_revisions<S>(
    db: &DB<S>,
    txn: &crate::txn::DbTxn<S>,
    bundle: &PolicyBundle,
    received: &mut ReceivedBundle,
) -> Result<()>
where
    S: Store + 'static,
{
    let systemstore = txn.systemstore()?;
    let blockstore = txn.blockstore()?;
    let policy = bundle.policy_id.as_str();
    let mut pending: Vec<(Cid, Vec<u8>, PolicyRevision)> = Vec::new();
    for bytes in &bundle.revisions {
        let (revision, cid) = match decode_revision(bytes) {
            Ok(decoded) => decoded,
            Err(rejection) => {
                received.rejected.push(rejection);
                continue;
            }
        };
        match revision.signer() {
            Err(e) => received.rejected.push((
                cid.to_string(),
                format!("policy revision {cid} is refused: {e}"),
            )),
            Ok(signer) => match attested("policy revision", &cid, &revision.body.owner, &signer) {
                Some(reason) => received.rejected.push((cid.to_string(), reason)),
                None => pending.push((cid, bytes.to_vec(), revision)),
            },
        }
    }
    loop {
        let chain = held_chain(&systemstore, &blockstore, policy).await?;
        let mut progress = false;
        let mut still = Vec::new();
        for (cid, bytes, revision) in pending {
            if chain
                .as_ref()
                .is_some_and(|chain| chain.revisions.contains_key(&cid))
            {
                continue;
            }
            let outcome = judge_revision(policy, &cid, &revision, chain.as_ref());
            match outcome {
                Revision::Waits => still.push((cid, bytes, revision)),
                Revision::Refused(reason) => received.rejected.push((cid.to_string(), reason)),
                Revision::Taken => {
                    put_revision(&systemstore, &blockstore, policy, &cid, &bytes).await?;
                    if revision.body.follows.is_none() {
                        keep_engine_policy(db, txn, policy, &revision.body.definition).await?;
                    }
                    received.revisions_stored.push(cid);
                    progress = true;
                }
            }
        }
        pending = still;
        if !progress || pending.is_empty() {
            break;
        }
    }
    received
        .waiting
        .extend(pending.into_iter().map(|(cid, _, _)| cid));
    Ok(())
}

fn decode_revision(bytes: &[u8]) -> std::result::Result<(PolicyRevision, Cid), Rejection> {
    let cid = defra_core::block::generate_cid_from_bytes(bytes).map_err(|e| {
        (
            "<undecodable>".to_owned(),
            format!("a policy revision is refused: {e}"),
        )
    })?;
    let revision = PolicyRevision::decode(bytes).map_err(|e| {
        (
            cid.to_string(),
            format!("policy revision {cid} is refused: {e}"),
        )
    })?;
    Ok((revision, cid))
}

enum Revision {
    Taken,
    Waits,
    Refused(String),
}

/// Whether the revision `cid` of `policy` can be stored on top of `chain`.
fn judge_revision(
    policy: &str,
    cid: &Cid,
    revision: &PolicyRevision,
    chain: Option<&crate::access::dac::revision::PolicyChain>,
) -> Revision {
    let refused =
        |reason: String| Revision::Refused(format!("policy revision {cid} is refused: {reason}"));
    if !revision.body.is_well_formed() {
        return refused("it is neither a genesis nor a revision following one".to_owned());
    }
    let parsed = match crate::access::dac::parse(&revision.body.definition) {
        Ok(parsed) => parsed,
        Err(e) => return refused(format!("invalid policy: {e}")),
    };
    match (revision.body.follows, &revision.body.nonce) {
        (None, Some(nonce)) => {
            if policy_id(cid, nonce) != policy {
                return refused(format!("it is the genesis of another policy than {policy}"));
            }
            match acp::policy_shape::check_revision(&[], &parsed) {
                Ok(()) => Revision::Taken,
                Err(e) => refused(format!("invalid policy: {e}")),
            }
        }
        (Some(follows), _) => {
            if revision.body.policy.as_deref() != Some(policy) {
                return refused(format!("it does not name policy {policy}"));
            }
            let Some(chain) = chain else {
                return Revision::Waits;
            };
            if revision.body.owner != chain.owner() {
                return refused(format!(
                    "it is signed by {}, but the owner of policy {policy} is {}",
                    revision.body.owner,
                    chain.owner()
                ));
            }
            let Some(history) = chain.history(&follows) else {
                return Revision::Waits;
            };
            let earlier: std::result::Result<Vec<_>, String> = history
                .iter()
                .map(|held| crate::access::dac::parse(&held.body.definition))
                .collect();
            let earlier = match earlier {
                Ok(earlier) => earlier,
                Err(e) => return refused(format!("an earlier revision does not parse: {e}")),
            };
            let earlier: Vec<_> = earlier.iter().collect();
            match acp::policy_shape::check_revision(&earlier, &parsed) {
                Ok(()) => Revision::Taken,
                Err(e) => refused(format!("invalid policy: {e}")),
            }
        }
        (None, None) => refused("it is neither a genesis nor a revision following one".to_owned()),
    }
}

/// Keep the body of a received genesis for the permission engine, as
/// publishing one does.
async fn keep_engine_policy<S>(
    db: &DB<S>,
    txn: &crate::txn::DbTxn<S>,
    policy_id: &str,
    definition: &str,
) -> Result<()>
where
    S: Store + 'static,
{
    let Some(policies) = db.dac_policies() else {
        return Ok(());
    };
    if !policies.joins_transactions() {
        return Ok(());
    }
    let policy =
        crate::access::relationships::engine_policy(policy_id, definition).map_err(Error::Other)?;
    acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore()?)
        .store_policy_with_options(&policy, &crate::access::dac::engine_options())
        .await
        .map_err(|e| Error::Other(e.to_string()))
}

async fn take_versions<S>(
    db: &DB<S>,
    systemstore: &datastore::NamespaceView,
    blockstore: &datastore::NamespaceView,
    bundle: &PolicyBundle,
    received: &mut ReceivedBundle,
) -> Result<()>
where
    S: Store + 'static,
{
    let policy = bundle.policy_id.as_str();
    let mut pending: Vec<(Cid, Vec<u8>, CollectionVersionRecord)> = Vec::new();
    for bytes in &bundle.versions {
        let Ok(cid) = defra_core::block::generate_cid_from_bytes(bytes) else {
            received.rejected.push((
                "<undecodable>".to_owned(),
                "a collection version is refused: it is not a block".to_owned(),
            ));
            continue;
        };
        let record = match CollectionVersionRecord::decode(bytes) {
            Ok(record) => record,
            Err(e) => {
                received.rejected.push((
                    cid.to_string(),
                    format!("collection version {cid} is refused: {e}"),
                ));
                continue;
            }
        };
        match record.signer() {
            Err(e) => received.rejected.push((
                cid.to_string(),
                format!("collection version {cid} is refused: {e}"),
            )),
            Ok(signer) => match attested("collection version", &cid, &record.body.owner, &signer) {
                Some(reason) => received.rejected.push((cid.to_string(), reason)),
                None if record.body.policy != policy => received.rejected.push((
                    cid.to_string(),
                    format!(
                        "collection version {cid} is refused: it does not name policy {policy}"
                    ),
                )),
                None => pending.push((cid, bytes.to_vec(), record)),
            },
        }
    }
    let chain = held_chain(systemstore, blockstore, policy).await?;
    loop {
        let mut progress = false;
        let mut still = Vec::new();
        for (cid, bytes, record) in pending {
            let held = held_versions(systemstore, blockstore, &record.body.collection).await?;
            if held.contains_key(&cid) {
                continue;
            }
            match judge_version(db, &cid, &record, &held, chain.as_ref()) {
                Revision::Waits => still.push((cid, bytes, record)),
                Revision::Refused(reason) => received.rejected.push((cid.to_string(), reason)),
                Revision::Taken => {
                    put_version(systemstore, blockstore, &record, &cid, &bytes).await?;
                    received.versions_stored.push(cid);
                    progress = true;
                }
            }
        }
        pending = still;
        if !progress || pending.is_empty() {
            break;
        }
    }
    received
        .waiting
        .extend(pending.into_iter().map(|(cid, _, _)| cid));
    Ok(())
}

/// Whether the version record `cid` can be stored beside `held`, the
/// records of its collection the node holds.
fn judge_version<S>(
    db: &DB<S>,
    cid: &Cid,
    record: &CollectionVersionRecord,
    held: &rapidhash::RapidHashMap<Cid, CollectionVersionRecord>,
    chain: Option<&crate::access::dac::revision::PolicyChain>,
) -> Revision
where
    S: Store + 'static,
{
    let refused = |reason: String| {
        Revision::Refused(format!("collection version {cid} is refused: {reason}"))
    };
    let body = &record.body;
    let Some(chain) = chain else {
        return Revision::Waits;
    };
    if !chain.revisions.contains_key(&body.revision) {
        return Revision::Waits;
    }
    if chain.chain.void().contains(&body.revision) {
        return refused(format!(
            "it is on revision {} of policy {}, which lost a fork",
            body.revision, body.policy
        ));
    }
    match body.follows {
        None => {
            // The collection ID commits to its owner, policy and resource,
            // which only the collection's definition shows: a first version
            // waits for the node to hold it and must agree with it.
            let Some(collection) = db
                .collections
                .peek(|cache| cache.by_id(&body.collection).cloned())
            else {
                return Revision::Waits;
            };
            let Some(policy) = collection.schema().policy.as_ref() else {
                return refused(format!("collection {} has no policy", body.collection));
            };
            if policy.id != body.policy
                || policy.resource_name != body.resource
                || policy.owner.as_deref() != Some(body.owner.as_str())
            {
                return refused(format!(
                    "collection {} is defined with another policy, resource or owner",
                    body.collection
                ));
            }
            Revision::Taken
        }
        Some(follows) => {
            let Some(first) = held.values().find(|held| held.body.follows.is_none()) else {
                return Revision::Waits;
            };
            if !held.contains_key(&follows) {
                return Revision::Waits;
            }
            if first.body.owner != body.owner {
                return refused(format!(
                    "it is signed by {}, but the owner of collection {} is {}",
                    body.owner, body.collection, first.body.owner
                ));
            }
            Revision::Taken
        }
    }
}
