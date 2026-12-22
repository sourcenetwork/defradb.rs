//! Per-frame write authorization for updates to protected documents.

use super::hook::CompositeFrame;
use super::*;

/// What the write check says about a frame it does not let through.
pub(crate) enum Refusal {
    /// The frame's outcome, as the hook gave it.
    Outcome(MergeOutcome),
    /// A signed frame the provider refused: it waits, parked by its
    /// document, for that document's relationships to change.
    Parked(MergeOutcome),
}

impl Refusal {
    pub(crate) fn into_outcome(self) -> MergeOutcome {
        match self {
            Self::Outcome(outcome) | Self::Parked(outcome) => outcome,
        }
    }
}

impl DbMergeHandler {
    /// Judge one composite by its own signature. Ancestors loaded from the
    /// blockstore and composites linked from a collection block arrive with
    /// the carrier's metadata, whose signer says nothing about this block.
    pub(crate) async fn check_protected_update(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CompositeDeltaPayload,
        doc_id: &str,
        collection: &CollectionVersion,
        view: Option<datastore::NamespaceView>,
        is_restore: bool,
    ) -> std::result::Result<Option<Refusal>, MergeError> {
        if block.heads.as_deref().is_none_or(<[Cid]>::is_empty) {
            return Ok(None);
        }
        self.check_signed_update(
            cid,
            block,
            payload.status,
            doc_id,
            collection,
            view,
            is_restore,
        )
        .await
    }

    /// Judge `block` by its own signature as a change with `status` to
    /// `doc_id` of `collection`. A peer's chunk is judged this way as an
    /// update to its parent.
    pub(crate) async fn check_signed_update(
        &self,
        cid: &Cid,
        block: &Block,
        status: u8,
        doc_id: &str,
        collection: &CollectionVersion,
        view: Option<datastore::NamespaceView>,
        is_restore: bool,
    ) -> std::result::Result<Option<Refusal>, MergeError> {
        let Some(hook) = self.composite_merge_hook() else {
            return Ok(None);
        };
        if view.is_none() && hook.supports_transactions() {
            // Local authorization is evaluated below in the mutation snapshot.
            return Ok(None);
        }
        if collection.policy.is_none() || !hook.guards_protected_updates() {
            return Ok(None);
        }
        let scoped = view.and_then(|view| hook.bind_transaction(view));
        let hook = scoped.as_ref().unwrap_or(hook);

        let signer = frame_signer(
            cid,
            self.verify_block_signature_merge(cid, block, &[]).await,
        );
        let outcome = hook
            .on_protected_update(
                doc_id,
                collection,
                CompositeFrame {
                    is_genesis: false,
                    is_restore,
                    status,
                    signer: signer.as_ref(),
                },
            )
            .await?;
        // A frame that names nobody names nobody a grant could ever cover:
        // its refusal is final. The hook judged the same `signer`.
        Ok(outcome.map(|outcome| match outcome {
            MergeOutcome::Rejected { reason }
                if signer.is_some() && hook.parks_refusals(collection) =>
            {
                Refusal::Parked(MergeOutcome::retryable_skip(format!("parked: {reason}")))
            }
            outcome => Refusal::Outcome(outcome),
        }))
    }

    /// A Local ACP receiver can hold a signed protected replica that predates
    /// owner registration, or was restored before its relationships. Register
    /// the owner named by its stored genesis before judging a later frame, in
    /// its own transaction so a refusal of the later frame cannot roll the
    /// registration back. A stored genesis that states it has no owner remains
    /// public.
    pub(crate) async fn recover_local_owner_before_update(
        &self,
        block: &Block,
        doc_id: &str,
        collection_id: Option<&str>,
        is_restore: bool,
    ) -> std::result::Result<Option<MergeOutcome>, MergeError> {
        if is_restore {
            return Ok(None);
        }
        if block.heads.as_deref().is_none_or(<[Cid]>::is_empty) {
            return Ok(None);
        }
        let CrdtDelta::Composite(payload) = &block.delta else {
            return Ok(None);
        };
        let Some(collection) = self
            .block_collection(&payload.collection_version_id, collection_id)
            .await?
        else {
            return Ok(None);
        };
        let collection = collection.schema();
        let Some(provider) = self.db.document_acp().cloned() else {
            return Ok(None);
        };
        let Some(policy) = collection.policy.as_ref() else {
            return Ok(None);
        };
        if !provider.supports_transactions() || provider.is_foreign_policy(&policy.id) {
            return Ok(None);
        }
        if collection.is_branchable && collection.collection_id == doc_id {
            return Ok(None);
        }

        let txn = self.db.new_txn(true).await.map_err(MergeError::Database)?;
        let view = txn.acpstore().map_err(MergeError::Database)?;
        let Some(reader) = provider.bind_read_transaction(view.clone()) else {
            drop(view);
            txn.discard().map_err(MergeError::Database)?;
            return Ok(None);
        };
        let registration = reader
            .document_registration(&policy.id, &policy.resource_name, doc_id)
            .await
            .map_err(|error| {
                MergeError::MergeFailed(format!("ACP registration lookup failed: {error}"))
            })?;
        let branch_registered = collection.is_branchable
            && reader
                .is_doc_registered(&policy.id, &policy.resource_name, &collection.collection_id)
                .await
                .map_err(|error| {
                    MergeError::MergeFailed(format!("ACP registration lookup failed: {error}"))
                })?;
        if registration != acp::DocumentRegistration::Public || branch_registered {
            drop(reader);
            drop(view);
            txn.discard().map_err(MergeError::Database)?;
            return Ok(None);
        }

        let stored = self.stored_genesis(doc_id, &view).await?;
        drop(reader);
        drop(view);
        txn.discard().map_err(MergeError::Database)?;
        let Some((genesis_cid, genesis)) = stored else {
            return Ok(None);
        };
        if genesis.states_no_owner() {
            return Ok(None);
        }
        let signer = match self
            .verify_block_signature_merge(&genesis_cid, &genesis, &[])
            .await
        {
            Ok(Some(signer)) => identity::Did::new(signer).ok(),
            _ => None,
        };
        let Some(signer) = signer else {
            return Ok(Some(MergeOutcome::rejected(
                MergeOutcome::UNSIGNED_UNDER_LOCAL_POLICY,
            )));
        };

        let policy_id = policy.id.clone();
        let resource = policy.resource_name.clone();
        let doc_id = doc_id.to_owned();
        let collection_id = collection.collection_id.clone();
        let branchable = collection.is_branchable;
        self.db
            .transact_db(move |txn| {
                let provider = Arc::clone(&provider);
                let signer = signer.clone();
                let (policy_id, resource, doc_id) =
                    (policy_id.clone(), resource.clone(), doc_id.clone());
                let collection_id = collection_id.clone();
                Box::pin(async move {
                    let acpstore = txn.acpstore()?;
                    let Some(scoped) = provider.bind_transaction(acpstore) else {
                        return Ok(());
                    };
                    if scoped
                        .document_registration(&policy_id, &resource, &doc_id)
                        .await
                        .map_err(crate::Error::DocumentAcp)?
                        != acp::DocumentRegistration::Public
                    {
                        return Ok(());
                    }
                    if branchable
                        && scoped
                            .is_doc_registered(&policy_id, &resource, &collection_id)
                            .await
                            .map_err(crate::Error::DocumentAcp)?
                    {
                        return Ok(());
                    }
                    super::genesis_access::register_signed_genesis(
                        &*scoped, &signer, &policy_id, &resource, &doc_id, None,
                    )
                    .await
                })
            })
            .await
            .map_err(MergeError::Database)?;
        Ok(None)
    }

    /// The stored genesis reached through `doc_id`'s current composite head.
    async fn stored_genesis(
        &self,
        doc_id: &str,
        view: &datastore::NamespaceView,
    ) -> std::result::Result<Option<(Cid, Block)>, MergeError> {
        let systemstore = view.sibling(storage::namespace::Namespace::Systemstore);
        let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, doc_id)
            .await
            .map_err(MergeError::Database)?
        else {
            return Ok(None);
        };
        let headstore = view.sibling(storage::namespace::Namespace::Headstore);
        let prefix =
            storage::keys::headstore::HeadstoreDocKey::field_prefix(doc_ref.doc_short_id, "C");
        let prefix_len = prefix.len();
        let mut iter = crate::block::heads::document::iterator(
            &headstore,
            storage::corekv::IterOptions::new().with_prefix(prefix),
        )
        .await
        .map_err(|error| MergeError::Storage(error.to_string()))?;
        let mut cid = None;
        while let Some(pair) = iter
            .next()
            .await
            .map_err(|error| MergeError::Storage(error.to_string()))?
        {
            let Ok(cid_str) = std::str::from_utf8(&pair.key[prefix_len..]) else {
                continue;
            };
            if let Ok(head) = Cid::try_from(cid_str) {
                cid = Some(head);
                break;
            }
        }
        iter.close()
            .await
            .map_err(|error| MergeError::Storage(error.to_string()))?;
        let Some(mut current) = cid else {
            return Ok(None);
        };
        for depth in 0.. {
            self.ensure_merge_depth_merge(&current, depth)?;
            let bytes = self
                .cached_block_bytes(&current)
                .await
                .map_err(|error| MergeError::Storage(error.to_string()))?
                .ok_or_else(|| MergeError::Storage(format!("block {current} not found")))?;
            let block = Block::from_dag_cbor(&bytes)
                .map_err(|error| MergeError::BlockDecode(error.to_string()))?;
            match block.heads.as_deref().and_then(<[Cid]>::first) {
                Some(parent) => current = *parent,
                None => return Ok(Some((current, block))),
            }
        }
        unreachable!("the depth check ends the walk")
    }
}

/// Whom a frame is judged as signed by: the DID its own signature names.
/// A signature that fails to verify, or that names something other than a
/// DID, names nobody, so the frame is judged as unsigned and its refusal is
/// final; the root's own verification failure is already refused at
/// dispatch.
fn frame_signer(
    cid: &Cid,
    verified: std::result::Result<Option<String>, MergeError>,
) -> Option<identity::Did> {
    match verified {
        Ok(Some(signer)) => identity::Did::new(signer)
            .inspect_err(|error| tracing::debug!(%cid, %error, "Composite signer is not a DID"))
            .ok(),
        Ok(None) => None,
        Err(error) => {
            tracing::debug!(%cid, %error, "Composite signature did not verify");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cid() -> Cid {
        Cid::default()
    }

    /// A verified signer that is not a DID names nobody, as an unsigned
    /// frame does, so its refusal is final rather than parked.
    #[test]
    fn a_signer_that_is_not_a_did_is_judged_unsigned() {
        assert_eq!(frame_signer(&cid(), Ok(Some("not-a-did".into()))), None);
        assert_eq!(frame_signer(&cid(), Ok(None)), None);
        assert_eq!(
            frame_signer(
                &cid(),
                Err(MergeError::SignatureVerificationFailed {
                    cid: cid(),
                    reason: "bad".into(),
                })
            ),
            None
        );
        assert_eq!(
            frame_signer(&cid(), Ok(Some("did:key:z6Mkowner".into()))),
            Some(identity::Did::new("did:key:z6Mkowner").unwrap())
        );
    }
}
